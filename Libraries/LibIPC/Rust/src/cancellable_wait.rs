/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use crate::RequestCancellation;
use core::ffi::c_void;

/// How a wait fares with the `IPC::SyncRequestCanceller` of the calling thread.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancellableWaitStart {
    /// The thread has no canceller, so nothing can end the wait early.
    NoCancellerInstalled,
    /// The canceller cancels the wait until the wait is ended.
    MayWait,
    AlreadyCancelled,
}

unsafe extern "C" {
    /// Registers a wait that may start, which cancel(context) ends from any thread until the wait is ended.
    fn ladybird_ipc_begin_cancellable_wait(
        context: *mut c_void,
        cancel: unsafe extern "C" fn(context: *mut c_void),
    ) -> CancellableWaitStart;
    fn ladybird_ipc_end_cancellable_wait();
}

/// A wait for a response that whatever aborts the script of this thread cancels, as the peer may never answer. This is
/// for `Connection::request_cancellable()`.
// NB: The functions are inlined, so that only what waits like this needs the C++ side of LibIPC to link.
pub struct CancellableWait {
    cancellation: Box<RequestCancellation>,
    is_registered: bool,
}

impl CancellableWait {
    /// None if the thread's requests were cancelled already, as its script is being aborted.
    #[inline]
    pub fn begin(cancellation: RequestCancellation) -> Option<Self> {
        let mut wait = Self {
            cancellation: Box::new(cancellation),
            is_registered: false,
        };
        let context = (&raw const *wait.cancellation).cast_mut().cast::<c_void>();
        // SAFETY: The context lives until the wait ends, and cancel() may run on any thread.
        match unsafe { ladybird_ipc_begin_cancellable_wait(context, Self::cancel) } {
            CancellableWaitStart::NoCancellerInstalled => {}
            CancellableWaitStart::MayWait => wait.is_registered = true,
            CancellableWaitStart::AlreadyCancelled => return None,
        }
        Some(wait)
    }

    #[inline]
    unsafe extern "C" fn cancel(context: *mut c_void) {
        // SAFETY: The context is the cancellation of a wait that is registered, which keeps the cancellation alive.
        let cancellation = unsafe { &*context.cast::<RequestCancellation>() };
        cancellation.cancel();
    }
}

impl Drop for CancellableWait {
    #[inline]
    fn drop(&mut self) {
        if self.is_registered {
            // SAFETY: The thread registered this wait, and has not ended it.
            unsafe { ladybird_ipc_end_cancellable_wait() };
        }
    }
}
