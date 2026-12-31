/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the procedures of animations ask the host to do: settle promises, queue tasks and events, and invalidate
//! style. A procedure only records these, in the order its steps take them, and the host performs them once the
//! procedure has returned, holding no borrow of any record.

use super::animatable::{associate_with_animation, disassociate_from_animation};
use super::animated_style_updates::note_throttled_animation_style_update;
use super::animation::{AnimationHandle, AnimationRecordRef};
use super::animation_effect::recompute_style;
use super::compositor_timers::schedule_wakeup;
use super::effect::{AnimationEffectCell, EffectHandle};
use super::ffi::{invalidate_effect, publish_effect_timing};
use super::throttling::can_skip_per_frame_style_update;
use super::timing::TimeValue;
use crate::bindings_hooks::bindings_hooks;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::dom::document::observe_intersections_in_layout_in_flight_of;
use crate::dom::hooks::remove_task;
use crate::dom::node_ref::NodeRef;
use crate::stage::MayRunScript;
use crate::stage::ScriptHook;
use smallvec::SmallVec;
use std::ffi::c_void;
use std::ptr::NonNull;

crate::stage::main_thread_ffi_entries!(without_host);

/// The type of an `AnimationPlaybackEvent` a procedure queues.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackEventType {
    Finish,
    Cancel,
    Remove,
}

/// One thing a procedure asks of the object that script sees of an animation.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectEffect {
    /// https://www.w3.org/TR/web-animations-1/#current-ready-promise
    /// Let the current ready promise be a new promise in the relevant Realm of the animation.
    ReplaceReadyPromise,
    /// Resolve the current ready promise with the animation.
    ResolveReadyPromise,
    /// Reject the current ready promise with a DOMException named "AbortError", set its [[PromiseIsHandled]] internal
    /// slot to true, and let the current ready promise be a new resolved promise with the animation.
    RejectReadyPromise,
    /// https://www.w3.org/TR/web-animations-1/#current-finished-promise
    /// Let the current finished promise be a new promise in the relevant Realm of the animation.
    ReplaceFinishedPromise,
    /// Resolve the current finished promise with the animation.
    ResolveFinishedPromise,
    /// Reject the current finished promise with a DOMException named "AbortError", set its [[PromiseIsHandled]]
    /// internal slot to true, and let the current finished promise be a new promise.
    RejectFinishedPromise,
    /// Create an `AnimationPlaybackEvent` and append it to the pending animation event queue of the animation's
    /// document for timing, or queue a task to dispatch it at the animation without one. Its scheduled event time is
    /// `scheduled_timeline_time` converted to an origin-relative time, where the timeline can convert it.
    QueuePlaybackEvent {
        r#type: PlaybackEventType,
        current_time: Option<TimeValue>,
        timeline_time: Option<TimeValue>,
        scheduled_timeline_time: Option<TimeValue>,
    },
}

/// One thing a procedure asks the host to do for an animation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HostEffectKind {
    /// What the animation asks of its object.
    Object(ObjectEffect),
    /// Queue a task to run the finish notification steps of the animation, unless there is one queued already.
    QueueFinishNotificationTask,
    /// Cancel the queued task to run the finish notification steps of the animation, if any.
    CancelFinishNotificationTask,
    /// Invalidate the style the associated effect produces. `changes_plan` is whether this changes the animation as
    /// the last rendering update planned it for the render clock, rather than move it on in time, as a rendering
    /// update does.
    InvalidateEffect { changes_plan: bool },
    /// Forget how the last rendering update planned the animation for the render clock, as `InvalidateEffect` does
    /// where it changes the plan, but keep the style the associated effect produces, and only have the style engine
    /// take its new timing.
    InvalidateEffectPlan,
    /// Unless the style the associated effect produces can skip its update for this frame, which the host notes
    /// then, invalidate it as `InvalidateEffect` does without changing the plan, where `invalidate`.
    InvalidateUnlessThrottled { invalidate: bool },
    /// Associate the animation with `element`, the host's `DOM::Element` the animation's associated effect targets.
    AssociateWithTarget { element: NonNull<c_void> },
    /// Disassociate the animation from `element`, the host's `DOM::Element` that `effect`, the animation's associated
    /// effect, targeted.
    DisassociateFromTarget {
        element: NonNull<c_void>,
        effect: EffectHandle,
    },
    /// Recompute the style of the target of `effect`, which no longer applies as it did.
    RecomputeEffectStyle { effect: EffectHandle },
    /// Ask for a repaint of the target of the associated effect.
    RequestRepaint,
    /// Ask the document of the target of the associated effect for a rendering update in `delay` milliseconds, as
    /// the effect begins.
    ScheduleWakeup { delay: f64 },
}

/// What one procedure asks the host to do, in order. Most procedures ask for little or nothing, which needs no
/// allocation.
#[derive(Default)]
pub(crate) struct HostEffects(SmallVec<[(AnimationHandle, HostEffectKind); 4]>);

impl HostEffects {
    pub(crate) fn push(&mut self, animation: &AnimationHandle, kind: HostEffectKind) {
        self.0.push((animation.clone(), kind));
    }

    /// Appends what another procedure asks the host to do after this.
    pub(crate) fn extend(&mut self, other: HostEffects) {
        self.0.extend(other.0);
    }

    /// What the procedures asked for, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &(AnimationHandle, HostEffectKind)> {
        self.0.iter()
    }

    #[cfg(test)]
    pub(crate) fn kinds(&self) -> Vec<HostEffectKind> {
        self.0.iter().map(|(_, kind)| kind.clone()).collect()
    }
}

impl IntoIterator for HostEffects {
    type Item = (AnimationHandle, HostEffectKind);
    type IntoIter = smallvec::IntoIter<[(AnimationHandle, HostEffectKind); 4]>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

type StepsWithAnimationRoots<'a> = &'a mut dyn FnMut(AnimationRoots<'_>);

/// What the Rust bindings do for animations.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct AnimationHooks {
    /// Settles a promise of the object that script sees of the animation, or queues a playback event of it, where it
    /// has one.
    pub perform_object_effect: ScriptHook<fn(&AnimationRecordRef, ObjectEffect)>,
    /// Queues a task that runs the finish notification steps of the animation, and has the record note it.
    pub queue_finish_notification_task: fn(&AnimationRecordRef),
    /// Runs the steps with a temporary execution context of the relevant realm of the animation.
    pub with_temporary_execution_context: fn(&AnimationRecordRef, steps: &mut dyn FnMut()),
    /// Runs the steps with roots to keep animations alive in until they return.
    pub with_animation_roots: fn(steps: StepsWithAnimationRoots<'_>),
}

fn hooks() -> &'static AnimationHooks {
    &bindings_hooks().animations
}

/// Keeps animations alive for as long as a scope runs, since what the host performs for an animation can run the GC.
#[derive(Clone, Copy)]
pub struct AnimationRoots<'a>(&'a dyn Fn(AnimationRecordRef));

impl<'a> AnimationRoots<'a> {
    pub fn new(keep_alive: &'a dyn Fn(AnimationRecordRef)) -> Self {
        Self(keep_alive)
    }

    pub(crate) fn scope<R>(run: impl FnOnce(AnimationRoots<'_>) -> R) -> R {
        let mut run = Some(run);
        let mut result = None;
        (hooks().with_animation_roots)(&mut |roots| {
            result = Some((run.take().expect("the scope runs once"))(roots));
        });
        result.expect("the scope ran")
    }

    pub(super) fn keep_alive(self, animation: &AnimationHandle) {
        (self.0)(AnimationRecordRef::from_handle(animation.clone()));
    }
}

/// Runs `run` with a temporary execution context of the relevant realm of `animation`.
pub(super) fn in_execution_context(animation: &AnimationHandle, run: impl FnOnce()) {
    let mut run = Some(run);
    let animation = AnimationRecordRef::from_handle(animation.clone());
    (hooks().with_temporary_execution_context)(&animation, &mut || {
        (run.take().expect("the steps run once"))();
    });
}

/// Performs `effects`, in order, holding no borrow of any record.
pub(crate) fn perform_host_effects(main_thread: &mut MayRunScript<'_>, effects: HostEffects) {
    for (animation, kind) in effects {
        // NB: A procedure may name an animation that is no longer alive to the host, whose record the host only lets go
        //     of as it sweeps.
        if animation.is_alive() {
            perform(main_thread, animation, kind);
        }
    }
}

fn target_of(effect: &AnimationEffectCell) -> Option<NodeRef> {
    let target = effect.borrow().target_element()?;
    // SAFETY: The effect keeps its target alive.
    Some(unsafe { NodeRef::from_cell_unchecked(target.cast()) })
}

/// Notes that the animations of the target of `effect` are no longer as the last rendering update planned them, by
/// which the lanes of the render clock tick them.
fn note_plan_change(effect: &AnimationEffectCell) {
    if let Some(target) = target_of(effect)
        && let Some(host) = target.document_core().style_engine_host()
    {
        host.note_animation_change();
    }
}

fn perform(main_thread: &mut MayRunScript<'_>, animation: AnimationHandle, kind: HostEffectKind) {
    // SAFETY: The record of the animation keeps the element alive.
    let element_of = |element: NonNull<c_void>| unsafe { NodeRef::from_cell_unchecked(element.cast()) };
    let effect = animation.borrow().effect().cloned();
    let target = effect.as_deref().and_then(target_of);
    match kind {
        HostEffectKind::Object(effect) => {
            (hooks().perform_object_effect.get(main_thread))(&AnimationRecordRef::from_handle(animation), effect);
        }
        HostEffectKind::QueueFinishNotificationTask => {
            // NB: The record keeps the task, which is then not queued again.
            let is_queued = animation.borrow().finish_notification_task.is_some();
            if !is_queued {
                (hooks().queue_finish_notification_task)(&AnimationRecordRef::from_handle(animation));
            }
        }
        HostEffectKind::CancelFinishNotificationTask => {
            // NB: A canceled task is no longer queued, so a later finish notification task can be queued again.
            let task = animation.borrow_mut().finish_notification_task.take();
            if let Some(task) = task {
                remove_task(main_thread, task.0.get());
            }
        }
        HostEffectKind::InvalidateEffect { changes_plan } => {
            let Some(effect) = effect else {
                return;
            };
            if changes_plan {
                note_plan_change(&effect);
            }
            invalidate_effect(&effect);
        }
        HostEffectKind::InvalidateEffectPlan => {
            let Some(effect) = effect else {
                return;
            };
            note_plan_change(&effect);
            effect.borrow_mut().forget_what_the_host_concluded();
            if let Some(target) = target {
                publish_effect_timing(&animation, target);
            }
        }
        HostEffectKind::InvalidateUnlessThrottled { invalidate } => {
            let Some(effect) = effect else {
                return;
            };
            // NB: Whether the style update can be skipped is a question about the target's box.
            if let Some(target) = target {
                observe_intersections_in_layout_in_flight_of(main_thread, target.document());
            }
            if can_skip_per_frame_style_update(&effect) {
                if let Some(target) = target {
                    note_throttled_animation_style_update(target.document());
                }
            } else if invalidate {
                invalidate_effect(&effect);
            }
        }
        HostEffectKind::AssociateWithTarget { element } => {
            associate_with_animation(main_thread, element_of(element), &animation);
        }
        HostEffectKind::DisassociateFromTarget { element, effect } => {
            disassociate_from_animation(main_thread, element_of(element), &animation, &effect);
        }
        HostEffectKind::RecomputeEffectStyle { effect } => {
            // NB: Sampling the effect looks up its target's box.
            if let Some(target) = target_of(&effect) {
                observe_intersections_in_layout_in_flight_of(main_thread, target.document());
                recompute_style(main_thread, &effect);
            }
        }
        HostEffectKind::RequestRepaint => {
            if let Some(target) = target
                && target.style_node_id().is_some()
                && target.document_core().style_engine_host().is_some()
            {
                request_document_repaint(main_thread, target.document(), DisplayListInvalidation::No);
            }
        }
        HostEffectKind::ScheduleWakeup { delay } => {
            if let Some(target) = target {
                schedule_wakeup(main_thread, target.document(), delay);
            }
        }
    }
}
