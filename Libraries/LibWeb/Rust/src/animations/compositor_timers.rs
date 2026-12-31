/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The timers that wake the main thread for the animations of a document that the compositor runs, or that are
//! throttled.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use ak::time::{Duration, MonotonicTime};

use super::animated_style_updates::animations_of;
use super::animation_frame::{pump_animation_frame, service_wakeup};
use crate::dom::bindings::{OnMainThread, node};
use crate::dom::document::current_high_resolution_time;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::weak_node::{NodeTimer, Repeats};
use crate::html::event_loop::task::run_in_scope_of_document;
use crate::stage::MayRunScript;

const OBSERVATION_INTERVAL_MS: i64 = 100;

#[derive(Default)]
pub(super) struct CompositorAnimationTimers {
    wakeup: OnceCell<NodeTimer>,
    /// When the wakeup timer times out, if it is active.
    wakeup_deadline: Cell<Option<MonotonicTime>>,
    observation: OnceCell<NodeTimer>,
}

impl CompositorAnimationTimers {
    fn stop_wakeup(&self) {
        if let Some(wakeup) = self.wakeup.get() {
            wakeup.timer.stop();
        }
        self.wakeup_deadline.set(None);
    }

    fn stop_observation(&self) {
        if let Some(observation) = self.observation.get() {
            observation.timer.stop();
        }
    }

    fn observation(&self, document: NodeRef) -> &NodeTimer {
        self.observation.get_or_init(|| {
            NodeTimer::new(
                document,
                OBSERVATION_INTERVAL_MS,
                Repeats::No,
                |_main_thread, document| {
                    pump_animation_frame(document);
                    timers_of(document).observation(document).timer.start();
                },
            )
        })
    }
}

fn timers_of(document: NodeRef) -> Rc<CompositorAnimationTimers> {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &*animations_of(document) }.compositor_timers.clone()
}

/// Has an animation of `document` that reaches an instant the main thread must see in `delay_ms` be seen then.
pub(super) fn schedule_wakeup(_main_thread: &mut MayRunScript<'_>, document: NodeRef, delay_ms: f64) {
    #[expect(clippy::cast_possible_truncation, reason = "the delay is clamped")]
    let delay_ms = delay_ms.clamp(1.0, f64::from(i32::MAX)).ceil() as i64;
    let delay = Duration::from_milliseconds(delay_ms);
    let deadline = MonotonicTime::now() + delay;
    let timers = timers_of(document);
    if (timers.wakeup_deadline.get()).is_some_and(|earlier_deadline| earlier_deadline <= deadline) {
        return;
    }

    timers.wakeup_deadline.set(Some(deadline));
    let wakeup = timers.wakeup.get_or_init(|| {
        NodeTimer::new(document, delay_ms, Repeats::No, |main_thread, document| {
            // Canceling a finite effect can leave this deadline armed. The single wake-up is harmless: it finds
            // nothing due and leaves the timer idle unless another effect supplies a deadline.
            timers_of(document).wakeup_deadline.set(None);
            // NB: The time origin of an SVG image document is that of its window while it is the window's document.
            run_in_scope_of_document(main_thread, document, |main_thread| {
                service_wakeup(main_thread, document, current_high_resolution_time(document));
            });
        })
    });
    wakeup.timer.restart_with_interval(delay);
}

/// Has `document` update its rendering now and then while the compositor runs an animation that changes what
/// intersection observers see, or stop that.
pub(super) fn set_observes_compositor_animations(document: NodeRef, observes: bool) {
    let timers = timers_of(document);
    if observes {
        timers.observation(document).timer.start();
    } else {
        timers.stop_observation();
    }
}

/// Lets the animations of `document` rest, as nothing renders it anymore.
pub(crate) fn stop_compositor_animation_timers(document: NodeRef) {
    let timers = timers_of(document);
    timers.stop_wakeup();
    timers.stop_observation();
}

/// Arms the timers of `document` for a time that no test runs for.
pub fn arm_compositor_animation_timers_for_testing(cx: impl OnMainThread, document: &NodeCell) {
    let main_thread = &mut MayRunScript::of(cx);
    let document = node(cx, document);
    stop_compositor_animation_timers(document);
    schedule_wakeup(main_thread, document, f64::from(i32::MAX));
    let timers = timers_of(document);
    let never = Duration::from_milliseconds(i32::MAX.into());
    timers.observation(document).timer.start_with_interval(never);
}

/// Wakes the animations of `document` as its timer does, at `frame_time_ms`.
pub fn fire_compositor_animation_wakeup_for_testing(cx: impl OnMainThread, document: &NodeCell, frame_time_ms: f64) {
    let main_thread = &mut MayRunScript::of(cx);
    let document = node(cx, document);
    timers_of(document).stop_wakeup();
    service_wakeup(main_thread, document, frame_time_ms);
}

/// Whether the wakeup timer of `document` is armed, and whether its observation timer is.
pub fn armed_compositor_animation_timers(cx: impl OnMainThread, document: &NodeCell) -> (bool, bool) {
    let timers = timers_of(node(cx, document));
    let is_armed = |timer: &OnceCell<NodeTimer>| timer.get().is_some_and(|timer| timer.timer.is_active());
    (is_armed(&timers.wakeup), is_armed(&timers.observation))
}
