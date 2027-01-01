/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::time::Duration;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::{WaitingSteps, run_pending_steps, run_restartable_timer, timer_steps};

type StepsOfCell = unsafe extern "C" fn(*mut c_void);

unsafe extern "C" {
    /// A timer that is not started, and runs `steps` with `cell`, which it keeps alive.
    fn web_platform_timer_create(cell: *mut c_void, steps: StepsOfCell, repeating: bool) -> *mut c_void;
    fn web_platform_timer_restart(timer: *mut c_void, nanoseconds: i64);
    fn web_platform_timer_stop(timer: *mut c_void);
}

#[derive(Clone, Trace)]
pub(crate) struct CppTimer(CppCell);

impl CppTimer {
    pub(crate) fn create_single_shot(vm: &Vm, milliseconds: u64, steps: impl WaitingSteps) -> Self {
        let timer = Self::create_not_started(timer_steps(vm, steps), run_pending_steps, false);
        timer.restart(Duration::from_milliseconds(milliseconds.cast_signed()));
        timer
    }

    /// A timer that is not started, and runs the steps each time it times out once restarted.
    pub(crate) fn create_restartable(steps: impl WaitingSteps) -> Self {
        let cell = timer_steps(Vm::of_this_thread(), steps);
        Self::create_not_started(cell, run_restartable_timer, false)
    }

    /// A timer that is not started, and runs the steps each time its interval passes once restarted, until it is
    /// stopped.
    pub(crate) fn create_repeating(steps: impl WaitingSteps) -> Self {
        let cell = timer_steps(Vm::of_this_thread(), steps);
        Self::create_not_started(cell, run_restartable_timer, true)
    }

    fn create_not_started(cell: *mut c_void, steps: StepsOfCell, repeating: bool) -> Self {
        // SAFETY: The cell is live and one that the steps take, and LibWeb returns a live timer.
        Self(unsafe { CppCell::from_raw(web_platform_timer_create(cell, steps, repeating)) })
    }

    pub(crate) fn restart(&self, delay: Duration) {
        // SAFETY: The timer is live.
        unsafe { web_platform_timer_restart(self.0.as_ptr(), delay.to_nanoseconds()) };
    }

    /// Stops the timer, which runs its steps again if it is restarted.
    pub(crate) fn stop(&self) {
        // SAFETY: The timer is live.
        unsafe { web_platform_timer_stop(self.0.as_ptr()) };
    }
}
