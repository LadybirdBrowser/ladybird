/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the animated style updates and the rendering updates of a document decide of the animations associated with
//! it.

use super::animation::{AnimationCell, AnimationHandle, WaitsForUpdate};
use super::animation_effect::{AnimationUpdateContext, update_computed_properties};
use super::composite_order::composite_order;
use super::compositor_update::{
    next_throttled_animation_iteration_event_time, request_observation_sample, set_needs_animated_style_update,
};
use super::document_animations::{CssAnimationsBegin, DocumentAnimationSetKind, DocumentAnimations};
use super::effect::{EffectFlag, EffectHandle, ObservationSampleRequest};
use super::element_animations::ElementAnimations;
use super::ffi::{
    AnimationRoots, FfiKeepAlive, HostEffectPerformer, element_tree_order, run_procedure,
    web_animation_perform_host_effect,
};
use super::host_timing::FfiAnimationKind;
use super::throttling::{
    can_skip_per_frame_animation_tick, can_skip_per_frame_style_update, is_held_in_skipped_contents,
};
use super::timeline_host::document_animations;
use super::timing::{AnimationPlayState, OptionalNumber, TimeValueType};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use std::ffi::c_void;

/// What sampling the effects that need an animated style update of a document found.
#[repr(C)]
pub struct FfiAnimatedStyleSampleOutcome {
    /// Whether there were any effects to sample.
    pub sampled: bool,
    /// Whether an effect that can skip its per-frame style update was left unsampled.
    pub has_throttled_animation_style_update: bool,
}

/// Samples the effects whose animated style the next animated style update of `document` samples, in the composite order
/// of their animations, or, where `force_throttled`, those of every animation associated with it that is not idle,
/// and the idle ones that need it, skipping those that can skip their per-frame style update and that no observation
/// asked for unless `force_throttled`. `has_throttled` is whether an earlier update left a throttled effect unsampled.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_sample_effects_needing_style_update(
    document: EntryNode<'_>,
    force_throttled: bool,
    has_throttled: bool,
) -> FfiAnimatedStyleSampleOutcome {
    let (mut main_thread, document) = document.enter();
    // SAFETY: The document is live, and the reference ends here.
    let document_animations = std::ptr::from_mut(unsafe { document_animations(document.as_host_pointer()) });
    let mut effects: Vec<(AnimationHandle, EffectHandle)> = Vec::new();
    {
        // SAFETY: As above, and the borrow ends before the effects are sampled.
        let animations = unsafe { &mut *document_animations };
        if force_throttled {
            for animation in animations.associated_animations() {
                let Some(effect) = animation.borrow().effect().cloned() else {
                    continue;
                };
                // NB: Dirty idle effects still need to remove their last sampled values after cancellation.
                //     One in skipped contents is sampled where script changed it, and keeps its last sample otherwise.
                if (animation.borrow().play_state() == AnimationPlayState::Idle
                    || is_held_in_skipped_contents(&animation))
                    && !animations.needing_animated_style_update().contains(&effect)
                {
                    continue;
                }
                effects.push((animation, effect));
            }
            animations.needing_animated_style_update().take_each(|_| {});
        } else {
            animations.needing_animated_style_update().take_each(|effect| {
                // NB: A canceled animation still needs to remove its last sampled values.
                if let Some(animation) = effect.borrow().associated_animation() {
                    effects.push((animation, effect.clone()));
                }
            });
        }
    }

    if effects.is_empty() {
        // A compositor-driven effect can remain throttled when every dirty effect was canceled before this sample.
        // Preserve the flag so a later style or geometry read can still request a current main-thread sample.
        return FfiAnimatedStyleSampleOutcome {
            sampled: false,
            has_throttled_animation_style_update: has_throttled,
        };
    }

    let has_requested_observation_sample = effects
        .iter()
        .any(|(_, effect)| effect.borrow().has_flag(EffectFlag::NeedsObservationSample));

    // A timeline script observed ahead of its current time in this task is sampled at that time too, so that a style
    // read agrees with the time script read, however many reads the task makes. Where an observation asked for the
    // sample, all of them are.
    let at_all_observed_times = force_throttled || has_requested_observation_sample;
    // NB: The animations of the effects stay alive for as long as the update holds them.
    let has_throttled_animation_style_update = AnimationRoots::scope(|roots| {
        for (animation, _) in &effects {
            roots.keep_alive(animation);
        }
        let sampled = DocumentAnimations::at_observed_times(document_animations, at_all_observed_times, || {
            AnimationUpdateContext::update(&mut main_thread, |main_thread, context| {
                sample_effects_in_composite_order(main_thread, effects, force_throttled, has_throttled, context)
            })
        });
        // OPTIMIZATION: A canceled transition stays associated with its target until the next rendering update finds
        //               the events due for it. Script that changes a style back and forth, and reads style or layout in
        //               between, cancels a transition each time, which no rendering update saw and no event is due for.
        //               The update above took what it had left in its target's style out, so it leaves the target now
        //               rather than pile up there. The last animation stays, as whether an element has any is style
        //               input, which the next read of the layout would have to take in.
        for animation in &sampled.canceled_without_events {
            if is_only_animation_of_target(animation) {
                continue;
            }
            run_procedure(animation, web_animation_perform_host_effect, |procedures| {
                procedures.leave_target_if_inert();
            });
        }
        sampled.has_throttled_animation_style_update
    });
    FfiAnimatedStyleSampleOutcome {
        sampled: true,
        has_throttled_animation_style_update,
    }
}

/// Whether no other animation is associated with the target of `animation`.
fn is_only_animation_of_target(animation: &AnimationHandle) -> bool {
    let target = animation
        .borrow()
        .effect()
        .and_then(|effect| effect.borrow().target_element());
    target.is_none_or(|element| {
        // SAFETY: The effect keeps its target alive.
        unsafe { NodeRef::from_cell_unchecked(element.cast()) }
            .element_animations()
            .is_none_or(|animations| animations.associated().len() <= 1)
    })
}

struct SampledEffects {
    /// Whether an effect that can skip its per-frame style update was left unsampled.
    has_throttled_animation_style_update: bool,
    /// The sampled transitions that were canceled before any animation frame saw them run.
    canceled_without_events: Vec<AnimationHandle>,
}

fn sample_effects_in_composite_order(
    main_thread: &MainThread<'_>,
    mut effects: Vec<(AnimationHandle, EffectHandle)>,
    force_throttled: bool,
    has_throttled: bool,
    context: &mut AnimationUpdateContext<'_, '_>,
) -> SampledEffects {
    let mut tree_order = element_tree_order();
    effects.sort_by(|(a, _), (b, _)| {
        if a.ptr_eq(b) {
            return std::cmp::Ordering::Equal;
        }
        composite_order(&a.borrow(), &b.borrow(), &mut tree_order)
    });

    let mut has_throttled_animation_style_update = !force_throttled && has_throttled;
    let mut canceled_without_events = Vec::new();
    for (animation, effect) in effects {
        let observation_sample_requested = effect.borrow_mut().set_flag(EffectFlag::NeedsObservationSample, false);
        if can_skip_per_frame_style_update(&effect) {
            has_throttled_animation_style_update = true;
            if !force_throttled && !observation_sample_requested {
                continue;
            }
        }
        // NB: An effect that skips its update may still have values in the style of its target.
        let updated = update_computed_properties(main_thread, &effect, context);
        if updated && animation.borrow().is_canceled_transition_without_events() {
            canceled_without_events.push(animation);
        }
    }
    SampledEffects {
        has_throttled_animation_style_update,
        canceled_without_events,
    }
}

/// A change of the sets of the effects a document's animated style updates sample.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum EffectSetsChange {
    /// Sets aside the effects the next animated style update samples while the transaction of a style update that
    /// flew drains.
    SetAside,
    /// Restores the effects set aside.
    Restore,
    /// Forgets the effects the next animated style update samples, and those to ask for an observation sample.
    Clear,
    /// Asks for an observation sample of each effect that asked for one while the animated style update that finishes
    /// ran.
    FinishUpdate,
}

/// Makes `change` to the sets of the effects the animated style updates of a document sample.
///
/// # Safety
/// `animations` must be what a live document knows of animations, which the host may reach as it is asked for
/// samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_animations_change_effect_sets(
    animations: *mut DocumentAnimations,
    change: EffectSetsChange,
) {
    // SAFETY: Guaranteed by the caller, and the borrow ends before the host is called.
    let document = unsafe { &mut *animations };
    match change {
        EffectSetsChange::SetAside => document.set_aside_effects_needing_animated_style_update(false),
        EffectSetsChange::Restore => document.set_aside_effects_needing_animated_style_update(true),
        EffectSetsChange::Clear => {
            document.needing_animated_style_update().take_each(|_| {});
            document
                .needing_animated_style_update_after_current_update()
                .take_each(|_| {});
        }
        EffectSetsChange::FinishUpdate => {
            let mut effects = Vec::new();
            document
                .needing_animated_style_update_after_current_update()
                .take_each(|effect| effects.push(effect.clone()));
            for effect in &effects {
                request_observation_sample(effect);
            }
        }
    }
}

/// Asks for an observation sample of each effect of the animations associated with an element, whose lists
/// `element` are, on behalf of a read of its style or layout in the task of generation `task_generation`: those
/// the next animated style update of the document samples anyway, unless `is_updating_animated_style`, and those that
/// can skip their per-frame style update, after the current update where `is_updating_animated_style`, and once per
/// task otherwise.
///
/// # Safety
/// `document` must be what the live document of the element knows of animations, which the host may reach as it is
/// asked for samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_element_animations_request_observation_samples(
    element: &ElementAnimations,
    document: *mut DocumentAnimations,
    is_updating_animated_style: bool,
    task_generation: u64,
) {
    let effects: Vec<(AnimationHandle, EffectHandle)> = element
        .associated()
        .iter()
        .filter_map(|animation| {
            let effect = animation.borrow().effect().cloned()?;
            Some((animation.clone(), effect))
        })
        .collect();
    for (animation, effect) in &effects {
        // NB: An effect that changed since it was last sampled, such as one script seeked after an earlier read in
        //     this task, is sampled for the read whether or not it can skip per-frame style updates now: the sample
        //     decides that again, from a layout that may have moved since.
        // SAFETY: Guaranteed by the caller; the borrow ends before the host is called.
        if !is_updating_animated_style
            && unsafe { &mut *document }
                .needing_animated_style_update()
                .contains(effect)
        {
            request_observation_sample(effect);
            continue;
        }
        if !can_skip_per_frame_style_update(effect) || is_held_in_skipped_contents(animation) {
            continue;
        }
        if is_updating_animated_style {
            // SAFETY: Guaranteed by the caller.
            unsafe { &mut *document }
                .needing_animated_style_update_after_current_update()
                .insert(effect);
            continue;
        }
        let request = effect.borrow_mut().request_observation_sample_in_task(task_generation);
        if request == ObservationSampleRequest::NewlyRequested {
            set_needs_animated_style_update(effect);
        }
    }
}

/// Something a document asks of the animations associated with it.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DocumentAnimationsQuery {
    /// The number of the animations associated with the document.
    AssociatedCount,
    /// Whether the associated effect of one of them can skip its per-frame style update, as one or zero.
    AnyCanSkipPerFrameStyleUpdate,
    /// Whether a scroll timeline is associated with the document, or an animation looked up the timelines its elements
    /// declare by name, as one or zero.
    AnyScrollTimeline,
}

/// Answers `query` of the animations associated with a document.
///
/// # Safety
/// `animations` must be what a live document knows of animations.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_animations_query(
    animations: *mut DocumentAnimations,
    query: DocumentAnimationsQuery,
) -> usize {
    // SAFETY: Guaranteed by the caller, and the borrow ends before the host is called.
    let document = unsafe { &mut *animations };
    match query {
        DocumentAnimationsQuery::AssociatedCount => {
            document.set_mut(DocumentAnimationSetKind::Associated).iter().count()
        }
        DocumentAnimationsQuery::AnyCanSkipPerFrameStyleUpdate => usize::from(
            document
                .set_mut(DocumentAnimationSetKind::Associated)
                .iter()
                .any(|animation| {
                    let effect = animation.borrow().effect().cloned();
                    effect.is_some_and(|effect| can_skip_per_frame_style_update(&effect))
                }),
        ),
        DocumentAnimationsQuery::AnyScrollTimeline => usize::from(
            document
                .timelines
                .iter()
                .any(|timeline| timeline.borrow().scroll().is_some())
                || document.named_timelines.is_some(),
        ),
    }
}

/// What keeps the rendering updates of a document coming while its animations run.
#[repr(C)]
pub struct FfiAnimationFramePump {
    /// The delay after which the next iteration event of a throttled CSS animation is due, where one is.
    pub wakeup_delay: OptionalNumber,
    /// Whether an animation needs the next rendering update.
    pub request_frame: bool,
}

/// Decides how the running animations associated with a document of a monotonically increasing timeline keep its
/// rendering updates coming: by asking for the next where one needs main-thread painting or observable animation
/// events, or by waking up as the next iteration event of a throttled CSS animation is due, noting of each effect
/// whether a frame skipped its tick.
///
/// # Safety
/// `animations` must be what a live document knows of animations.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_animations_frame_pump(
    animations: *mut DocumentAnimations,
) -> FfiAnimationFramePump {
    // SAFETY: Guaranteed by the caller, and the borrow ends before the host is called.
    let associated = unsafe { &mut *animations }.associated_animations();
    let mut wakeup_delay: Option<f64> = None;
    for animation in &associated {
        let effect = {
            let record = animation.borrow();
            if !record.has_monotonically_increasing_timeline() || record.play_state() != AnimationPlayState::Running {
                continue;
            }
            record.effect().cloned()
        };
        if let Some(effect) = effect {
            let is_held = is_held_in_skipped_contents(animation);
            if is_held {
                // SAFETY: Guaranteed by the caller, and the borrow ends here.
                unsafe { &mut *animations }.held_in_skipped_contents.insert(animation);
            }
            if is_held || can_skip_per_frame_animation_tick(&effect) {
                effect
                    .borrow_mut()
                    .set_flag(EffectFlag::PerFrameAnimationTickWasSkipped, true);
                continue;
            }
            effect
                .borrow_mut()
                .set_flag(EffectFlag::PerFrameAnimationTickWasSkipped, false);
            let state = animation.borrow().timing_state(None);
            if let Some(iteration_event_time) = next_throttled_animation_iteration_event_time(&state, &effect)
                && let Some(current_time) = state.current_time.get()
                && current_time.r#type == TimeValueType::Milliseconds
            {
                let delay = (iteration_event_time - current_time.value) / state.playback.playback_rate;
                if delay > 0.0 {
                    wakeup_delay = Some(wakeup_delay.map_or(delay, |earliest| earliest.min(delay)));
                    continue;
                }
            }
        }
        return FfiAnimationFramePump {
            wakeup_delay: wakeup_delay.into(),
            request_frame: true,
        };
    }
    FfiAnimationFramePump {
        wakeup_delay: wakeup_delay.into(),
        request_frame: false,
    }
}

/// Whether `animation` is a CSS animation or transition that the style of a rendering update began, which the update
/// makes ready once its style and layout are done. A transition the compositor may run is left out: the compositor runs
/// it while its play is pending, from the time of its style change event, which it also starts at once it is ready.
/// So is an animation on a scroll timeline, whose next update aligns its start time before its play runs.
fn rendering_update_makes_ready(animation: &AnimationCell) -> bool {
    let record = animation.borrow();
    let Some(effect) = record.effect() else {
        return false;
    };
    let playback = record.playback();
    (playback.has_pending_play_task || playback.has_pending_pause_task)
        && record.has_monotonically_increasing_timeline()
        && match record.ffi_kind() {
            FfiAnimationKind::CssAnimation => true,
            FfiAnimationKind::CssTransition => !effect.borrow().may_run_on_the_compositor(),
            _ => false,
        }
}

/// Whether the pending play tasks run as a rendering update ends, or as a style read beside it takes its style in.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EndsRenderingUpdate {
    No,
    Yes,
}

/// Runs the pending play tasks of the CSS animations and transitions associated with the timelines of a document whose
/// animations are `animations` that the style of a rendering update began, which the update makes ready once its style
/// and layout are done, having the host keep each alive through `keep_alive` with `context`.
///
/// # Safety
/// `animations` must be what a live document knows of animations, and `keep_alive` must keep alive an animation it is
/// handed with `context` for as long as the call lasts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn animations_document_run_pending_css_play_tasks(
    animations: *mut DocumentAnimations,
    ends_rendering_update: EndsRenderingUpdate,
    context: *mut c_void,
    keep_alive: FfiKeepAlive,
    perform: HostEffectPerformer,
) {
    // SAFETY: Guaranteed by the caller, and the borrow ends here.
    let timelines = unsafe { &*animations }.timelines.clone();
    let mut pending: Vec<AnimationHandle> = Vec::new();
    // NB: An animation with a pending task needs updates, so only those are looked at.
    for timeline in &timelines {
        pending.extend(
            timeline
                .associated_animations_needing_update()
                .into_iter()
                .filter(|animation| rendering_update_makes_ready(animation))
                .filter(|animation| {
                    matches!(
                        animation.borrow().waits_for_update,
                        WaitsForUpdate::No | WaitsForUpdate::EndOfNextOnly
                    )
                }),
        );
    }
    if ends_rendering_update == EndsRenderingUpdate::Yes {
        // SAFETY: Guaranteed by the caller, and the borrow ends here.
        unsafe { &mut *animations }.note_end_of_rendering_update();
        // SAFETY: Guaranteed by the caller.
        unsafe { DocumentAnimations::resume_animations_in_shown_contents(animations) };
    }
    for animation in &pending {
        // SAFETY: Guaranteed by the caller.
        unsafe { keep_alive(context, animation) };
    }
    for animation in &pending {
        run_procedure(animation, perform, |procedures| {
            procedures.run_pending_play_task_if_ready();
        });
    }
}

/// Has the CSS animations that a task beside the last rendering update began, which wait for the next one, wait no more:
/// the style read that comes now would have created them.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_note_style_read(animations: &mut DocumentAnimations) {
    animations.note_style_read();
}

/// Has the CSS animations that are associated with a document whose animations are `animations` from now on begin with
/// the rendering update `begin` says, and answers which one they began with so far.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_set_css_animations_begin(
    animations: &mut DocumentAnimations,
    begin: CssAnimationsBegin,
) -> CssAnimationsBegin {
    std::mem::replace(&mut animations.css_animations_begin, begin)
}

/// Whether an animation associated with a timeline of a document whose animations are `animations` has a rendering
/// update hold the tasks of the document until the whole of it has run: any, where the update did not take in the style
/// of the document, or else one the update makes ready or one the compositor runs, which the update's frame publishes.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_timelines_hold_rendering_update_tasks(
    animations: &DocumentAnimations,
    style_taken_in: bool,
) -> bool {
    animations.timelines.iter().any(|timeline| {
        timeline.associated_animations().borrow().iter().any(|animation| {
            !style_taken_in
                || rendering_update_makes_ready(&animation)
                || animation
                    .borrow()
                    .effect()
                    .is_some_and(|effect| effect.borrow().has_flag(EffectFlag::CompositorDriven))
        })
    })
}
