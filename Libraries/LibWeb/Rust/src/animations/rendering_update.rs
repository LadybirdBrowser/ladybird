/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the animated style updates and the rendering updates of a document decide of the animations associated with
//! it.

use super::animated_style_updates::animations_of;
use super::animation::{AnimationCell, AnimationHandle, WaitsForUpdate};
use super::animation_effect::{AnimationUpdateContext, update_computed_properties};
use super::composite_order::composite_order;
use super::compositor_update::{
    next_throttled_animation_iteration_event_time, request_observation_sample, set_needs_animated_style_update,
};
use super::document_animations::{CssAnimationsBegin, DocumentAnimationSetKind, DocumentAnimations};
use super::effect::{EffectFlag, EffectHandle, ObservationSampleRequest};
use super::element_animations::ElementAnimations;
use super::ffi::{element_tree_order, run_procedure};
use super::host_effects::AnimationRoots;
use super::host_timing::FfiAnimationKind;
use super::throttling::{
    can_skip_per_frame_animation_tick, can_skip_per_frame_style_update, is_held_in_skipped_contents,
};
use super::timing::{AnimationPlayState, TimeValueType};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// Samples the effects whose animated style the next animated style update of `document` samples, in the composite order
/// of their animations, or, where `force_throttled`, those of every animation associated with it that is not idle,
/// and the idle ones that need it, skipping those that can skip their per-frame style update and that no observation
/// asked for unless `force_throttled`. `has_throttled` is whether an earlier update left a throttled effect unsampled.
/// Answers whether one is left unsampled now, or nothing where there were no effects to sample.
pub(super) fn sample_effects(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    force_throttled: bool,
    has_throttled: bool,
    context: &mut AnimationUpdateContext<'_, '_>,
) -> Option<bool> {
    let document_animations = animations_of(document);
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
        return None;
    }

    let has_requested_observation_sample = effects
        .iter()
        .any(|(_, effect)| effect.borrow().has_flag(EffectFlag::NeedsObservationSample));

    // A timeline script observed ahead of its current time in this task is sampled at that time too, so that a style
    // read agrees with the time script read, however many reads the task makes. Where an observation asked for the
    // sample, all of them are.
    let at_all_observed_times = force_throttled || has_requested_observation_sample;
    // NB: The animations of the effects stay alive for as long as the update holds them.
    Some(AnimationRoots::scope(|roots| {
        for (animation, _) in &effects {
            roots.keep_alive(animation);
        }
        let sampled = DocumentAnimations::at_observed_times(document_animations, at_all_observed_times, || {
            let sampled =
                sample_effects_in_composite_order(main_thread, effects, force_throttled, has_throttled, context);
            context.publish(main_thread);
            sampled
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
            run_procedure(main_thread, animation, |procedures| {
                procedures.leave_target_if_inert();
            });
        }
        sampled.has_throttled_animation_style_update
    }))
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

/// Asks for an observation sample of each effect of the animations associated with an element, whose lists
/// `element` are, on behalf of a read of its style or layout in the task of generation `task_generation`: those
/// the next animated style update of the document samples anyway, unless `is_updating_animated_style`, and those that
/// can skip their per-frame style update, after the current update where `is_updating_animated_style`, and once per
/// task otherwise.
pub(super) fn request_observation_samples(
    element: &ElementAnimations,
    document: NodeRef,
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
    let document = animations_of(document);
    for (animation, effect) in &effects {
        // NB: An effect that changed since it was last sampled, such as one script seeked after an earlier read in
        //     this task, is sampled for the read whether or not it can skip per-frame style updates now: the sample
        //     decides that again, from a layout that may have moved since.
        // SAFETY: The document is live, and the borrow ends before a sample is asked for.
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
            // SAFETY: As above.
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

#[unsafe(no_mangle)]
pub extern "C" fn animations_document_has_associated_animations(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    document_has_associated_animations(document)
}

/// Whether animations are associated with `document`.
pub(crate) fn document_has_associated_animations(document: NodeRef) -> bool {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }
        .set_mut(DocumentAnimationSetKind::Associated)
        .iter()
        .next()
        .is_some()
}

/// Whether a scroll timeline is associated with `document`, or an animation looked up the timelines its elements
/// declare by name.
pub(crate) fn has_scroll_timelines(document: NodeRef) -> bool {
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &*animations_of(document) };
    animations.named_timelines.is_some()
        || animations
            .timelines
            .iter()
            .any(|timeline| timeline.borrow().scroll().is_some())
}

/// What keeps the rendering updates of a document coming while its animations run.
pub(super) struct AnimationFramePump {
    /// The delay after which the next iteration event of a throttled CSS animation is due, where one is.
    pub(super) wakeup_delay: Option<f64>,
    /// Whether an animation needs the next rendering update.
    pub(super) request_frame: bool,
}

/// Decides how the running animations associated with a document of a monotonically increasing timeline keep its
/// rendering updates coming: by asking for the next where one needs main-thread painting or observable animation
/// events, or by waking up as the next iteration event of a throttled CSS animation is due, noting of each effect
/// whether a frame skipped its tick.
///
/// # Safety
/// `animations` must be what a live document knows of animations.
pub(super) unsafe fn frame_pump(animations: *mut DocumentAnimations) -> AnimationFramePump {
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
        return AnimationFramePump {
            wakeup_delay,
            request_frame: true,
        };
    }
    AnimationFramePump {
        wakeup_delay,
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

/// Runs the pending play tasks of the CSS animations and transitions associated with the timelines of `document` that
/// the style of a rendering update began, which the update makes ready once its style and layout are done.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_run_pending_css_play_tasks(
    document: EntryNode<'_>,
    ends_rendering_update: EndsRenderingUpdate,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    run_pending_css_play_tasks(&mut main_thread, document, ends_rendering_update);
}

pub(crate) fn run_pending_css_play_tasks(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    ends_rendering_update: EndsRenderingUpdate,
) {
    // NB: A play task resolves the animation's ready promise.
    with_temporary_execution_context(main_thread, document, |main_thread| {
        run_pending_css_play_tasks_of(main_thread, document, ends_rendering_update);
    });
}

fn run_pending_css_play_tasks_of(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    ends_rendering_update: EndsRenderingUpdate,
) {
    let animations = animations_of(document);
    // SAFETY: The document is live, and the borrow ends here.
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
        // SAFETY: The document is live, and the borrow ends here.
        unsafe { &mut *animations }.note_end_of_rendering_update();
        // SAFETY: The document is live.
        unsafe { DocumentAnimations::resume_animations_in_shown_contents(animations) };
    }
    // NB: Running a play task can run script, which the animations stay alive through.
    AnimationRoots::scope(|roots| {
        for animation in &pending {
            roots.keep_alive(animation);
        }
        for animation in &pending {
            run_procedure(main_thread, animation, |procedures| {
                procedures.run_pending_play_task_if_ready();
            });
        }
    });
}

/// Has the CSS animations that a task beside the last rendering update began, which wait for the next one, wait no more:
/// the style read that comes now would have created them.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_note_style_read(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }.note_style_read();
}

/// Has the CSS animations that are associated with `document` from now on begin with
/// the rendering update `begin` says, and answers which one they began with so far.
#[unsafe(no_mangle)]
pub extern "C" fn animations_document_set_css_animations_begin(
    document: EntryNode<'_>,
    begin: CssAnimationsBegin,
) -> CssAnimationsBegin {
    let (_, document) = document.enter();
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &mut *animations_of(document) };
    std::mem::replace(&mut animations.css_animations_begin, begin)
}

/// Whether an animation associated with a timeline of `document` has a rendering
/// update hold the tasks of the document until the whole of it has run: any, where the update did not take in the style
/// of the document, or else one the update makes ready or one the compositor runs, which the update's frame publishes.
pub(crate) fn timelines_hold_rendering_update_tasks(document: NodeRef, style_taken_in: bool) -> bool {
    // SAFETY: The document is live, and the borrow ends with this function.
    let animations = unsafe { &*animations_of(document) };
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
