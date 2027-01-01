/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The idle periods of the event loop, step 5 of
//! https://html.spec.whatwg.org/multipage/webappapis.html#event-loop-processing-model

use core::cell::Cell;

use libjs_rust::api::Vm;

use crate::html::animation_frame_callbacks::has_animation_frame_callbacks;
use crate::html::timers::unsafe_shared_current_time;
use crate::html::visibility_state::VisibilityState;
use crate::html::window::{active_windows, windows_matching};
use crate::request_idle_callback::idle_callbacks::{has_idle_callbacks, start_an_idle_period};

unsafe extern "C" {
    /// How many tasks the event loop of the thread has run.
    safe fn web_html_event_loop_task_generation() -> u64;
    /// https://html.spec.whatwg.org/multipage/webappapis.html#last-render-opportunity-time
    safe fn web_html_event_loop_last_render_opportunity_time() -> f64;
}

#[derive(Default)]
struct IdlePeriods {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#last-idle-period-start-time
    last_idle_period_start_time: Cell<f64>,
    task_generation_of_last_idle_callback: Cell<u64>,
    idle_callback_requested_outside_idle_period: Cell<bool>,
    may_have_idle_callbacks: Cell<bool>,
}

thread_local! {
    static IDLE_PERIODS: IdlePeriods = IdlePeriods::default();
}

/// Notes that an idle callback was asked for.
// NB: A page that asks for an idle callback from a task or a rendering update does not keep the event loop busy by
//     doing so, so its callback need not wait for the last idle period's 50 ms to run out. One that an idle callback
//     or a reaction to it asks for does wait, or the two would run back to back.
pub(super) fn did_request_idle_callback() {
    IDLE_PERIODS.with(|periods| {
        periods.may_have_idle_callbacks.set(true);
        if web_html_event_loop_task_generation() != periods.task_generation_of_last_idle_callback.get() {
            periods.idle_callback_requested_outside_idle_period.set(true);
        }
    });
}

/// Notes that the running task runs an idle callback.
pub(super) fn will_run_idle_callback() {
    IDLE_PERIODS.with(|periods| {
        periods
            .task_generation_of_last_idle_callback
            .set(web_html_event_loop_task_generation());
    });
}

/// Starts an idle period of the event loop, which has no runnable task, if a window has idle callbacks to run in one,
/// and returns whether it did. `last_idle_period_ran_out` is whether the 50 ms of the last one are over.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_start_an_idle_period_if_due(last_idle_period_ran_out: bool) -> bool {
    const MINIMUM_TIME_BETWEEN_IDLE_PERIODS_IN_MS: f64 = 1.0;

    IDLE_PERIODS.with(|periods| {
        // NB: Delay the next idle period until the last one's 50 ms budget has elapsed. Callbacks registered during an
        //     idle period belong to the next one; immediately starting it lets self-scheduling callbacks spin
        //     continuously even when they have no work to do. A callback requested from anything but an idle callback
        //     starts an idle period right away (see did_request_idle_callback()).
        // NB: A callback that asks for the next one through a task still waits, as a page would otherwise spin while
        //     idle.
        if !periods.may_have_idle_callbacks.get()
            || !(last_idle_period_ran_out
                || periods.idle_callback_requested_outside_idle_period.get()
                    && unsafe_shared_current_time() - periods.last_idle_period_start_time.get()
                        >= MINIMUM_TIME_BETWEEN_IDLE_PERIODS_IN_MS)
        {
            return false;
        }

        let vm = Vm::of_this_thread();
        let windows = windows_matching(vm, |window, _| has_idle_callbacks(vm, window));
        // OPTIMIZATION: Nothing is looked at here again until an idle callback is asked for.
        periods.may_have_idle_callbacks.set(!windows.is_empty());

        // NB: The callbacks of a document that is hidden or not fully active, or whose page is frozen, wait for it to
        //     come back.
        let windows = windows_matching(vm, |window, document| {
            document.is_fully_active()
                && !document.page().is_frozen()
                && !matches!(document.visibility_state(), VisibilityState::Hidden)
                && has_idle_callbacks(vm, window)
        });
        if windows.is_empty() {
            return false;
        }
        periods.idle_callback_requested_outside_idle_period.set(false);

        // 1. Set this event loop's last idle period start time to the unsafe shared current time.
        periods.last_idle_period_start_time.set(unsafe_shared_current_time());

        // 2. Let computeDeadline be the following steps:
        // Implemented in compute_deadline()

        // 3. For each win of the same-loop windows for this event loop, perform the start an idle period algorithm for win with the following step: return the result of calling computeDeadline, coarsened given win's relevant settings object's cross-origin isolated capability. [REQUESTIDLECALLBACK]
        for window in windows.values().iter() {
            start_an_idle_period(vm, window);
        }
        true
    })
}

/// The steps of computeDeadline of the last idle period.
pub(super) fn compute_deadline(vm: &Vm) -> f64 {
    // 1. Let deadline be this event loop's last idle period start time plus 50.
    let deadline = IDLE_PERIODS.with(|periods| periods.last_idle_period_start_time.get()) + 50.0;

    // 2. Let hasPendingRenders be false.
    // 3. For each windowInSameLoop of the same-loop windows for this event loop:
    //    1. If windowInSameLoop's map of animation frame callbacks is not empty,
    //       or if the user agent believes that the windowInSameLoop might have pending rendering updates,
    //       set hasPendingRenders to true.
    //    FIXME: 2. Let timerCallbackEstimates be the result of getting the values of windowInSameLoop's map of active timers.
    //    FIXME: 3. For each timeoutDeadline of timerCallbackEstimates, if timeoutDeadline is less than deadline, set deadline to timeoutDeadline.
    let has_pending_renders = active_windows(vm).values().iter().any(has_animation_frame_callbacks);

    // 4. If hasPendingRenders is true, then:
    if has_pending_renders {
        // 1. Let nextRenderDeadline be this event loop's last render opportunity time plus (1000 divided by the current refresh rate).
        // FIXME: Hardcoded to 60Hz
        let next_render_deadline = web_html_event_loop_last_render_opportunity_time() + (1000.0 / 60.0);
        // 2. If nextRenderDeadline is less than deadline, then return nextRenderDeadline.
        if next_render_deadline < deadline {
            return next_render_deadline;
        }
    }

    // 5. Return deadline.
    deadline
}
