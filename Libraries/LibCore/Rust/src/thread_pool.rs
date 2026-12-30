/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The thread pool of the process, for programs that link LibThreading.

use std::ffi::c_void;

unsafe extern "C" {
    /// Runs `run` with the context on the thread pool of the process, see LibThreading/ThreadPool.h.
    fn ladybird_thread_pool_submit(context: *mut c_void, run: unsafe extern "C" fn(context: *mut c_void));
}

unsafe extern "C" fn run_work<Work: FnOnce()>(context: *mut c_void) {
    // SAFETY: The context is the work that submit() handed over, and this is called once.
    let work = unsafe { Box::from_raw(context.cast::<Work>()) };
    work();
}

pub fn submit<Work: FnOnce() + Send + 'static>(work: Work) {
    // SAFETY: run_work() takes the work over.
    unsafe { ladybird_thread_pool_submit(Box::into_raw(Box::new(work)).cast(), run_work::<Work>) };
}
