/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::time::Duration;
use libjs_rust::api::{EmbedderCell, Gc, Trace, Vm};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::{pending_steps, run_pending_steps};

unsafe extern "C" {
    /// A timer that is not started, and runs `steps` with `cell`, which it keeps alive, and `data`.
    fn web_platform_timer_create(
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, usize),
        data: usize,
        repeating: bool,
    ) -> *mut c_void;
    fn web_platform_timer_restart(timer: *mut c_void, nanoseconds: i64);
    fn web_platform_timer_stop(timer: *mut c_void);
}

#[derive(Clone, Trace)]
pub(crate) struct CppTimer(CppCell);

impl CppTimer {
    pub(crate) fn create_single_shot<C: Trace + Clone + 'static>(
        vm: &Vm,
        milliseconds: u64,
        captures: C,
        steps: fn(&Vm, C),
    ) -> Self {
        unsafe extern "C" fn run(cell: *mut c_void, _data: usize) {
            // SAFETY: The timer passes the cell it was created with, and keeps it alive.
            unsafe { run_pending_steps(cell) };
        }
        let cell = pending_steps(vm, captures, steps);
        // SAFETY: The cell is live, and LibWeb returns a live timer.
        let timer = Self(unsafe { CppCell::from_raw(web_platform_timer_create(cell, run, 0, false)) });
        timer.restart(Duration::from_milliseconds(milliseconds.cast_signed()));
        timer
    }

    /// A timer that is not started, and runs the steps with the cell each time it times out once restarted. The timer
    /// keeps the cell alive.
    pub(crate) fn create_restartable<T: 'static>(
        cell: Gc<EmbedderCell<T>>,
        steps: fn(&Vm, Gc<EmbedderCell<T>>),
    ) -> Self {
        Self::create_not_started(cell, steps, false)
    }

    /// A timer that is not started, and runs the steps with the cell each time its interval passes once restarted,
    /// until it is stopped. The timer keeps the cell alive.
    pub(crate) fn create_repeating<T: 'static>(cell: Gc<EmbedderCell<T>>, steps: fn(&Vm, Gc<EmbedderCell<T>>)) -> Self {
        Self::create_not_started(cell, steps, true)
    }

    fn create_not_started<T: 'static>(
        cell: Gc<EmbedderCell<T>>,
        steps: fn(&Vm, Gc<EmbedderCell<T>>),
        repeating: bool,
    ) -> Self {
        unsafe extern "C" fn run<T: 'static>(cell: *mut c_void, data: usize) {
            // SAFETY: The timer passes the cell and the steps it was created with, and keeps the cell alive.
            unsafe {
                let steps = core::mem::transmute::<usize, fn(&Vm, Gc<EmbedderCell<T>>)>(data);
                let cell = Gc::from_non_null(NonNull::new_unchecked(cell.cast::<EmbedderCell<T>>()));
                steps(crate::bindings::cpp_cell::vm_of_cell(cell.as_ptr().cast()), cell);
            }
        }
        // SAFETY: The cell is live, and LibWeb returns a live timer.
        Self(unsafe {
            CppCell::from_raw(web_platform_timer_create(
                cell.as_ptr().cast(),
                run::<T>,
                steps as usize,
                repeating,
            ))
        })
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
