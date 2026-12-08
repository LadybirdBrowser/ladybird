/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{media_client, media_server};
use core::ffi::c_void;
use libipc_rust::transport::Transport;
use libipc_rust::{Connection, DispatcherSlot, RequestCancellation};

#[cfg(test)]
pub(crate) mod scripted_peer;

pub(crate) type ServerConnection = Connection<media_client::Endpoint, media_server::Endpoint>;
pub(crate) type ServerDispatcherSlot = DispatcherSlot<media_client::Endpoint, media_server::Endpoint>;

// Gets the transport of a new connection to a media server from the transport factory of this thread. The factory has
// the Browser connect it.
pub(crate) fn request_transport() -> Result<Transport, String> {
    #[cfg(not(test))]
    {
        browser::request_transport()
    }
    #[cfg(test)]
    {
        scripted_peer::request_transport()
    }
}

// How a wait for the server fares with the canceller of the calling thread's synchronous requests.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), expect(dead_code, reason = "C++ makes the values"))]
pub enum CancellableWaitStart {
    // The thread has no canceller, so nothing can end the wait early.
    NoCancellerInstalled,
    // The canceller cancels the wait until the wait is ended.
    MayWait,
    AlreadyCancelled,
}

#[cfg(not(test))]
use browser::{begin_cancellable_wait, end_cancellable_wait};
#[cfg(test)]
use scripted_peer::{begin_cancellable_wait, end_cancellable_wait};

// A wait for a response that whatever aborts the script of this thread cancels, as the server may never answer.
pub(crate) struct CancellableWait {
    cancellation: Box<RequestCancellation>,
    is_registered: bool,
}

impl CancellableWait {
    // None if the thread's requests were cancelled already, as its script is being aborted.
    pub(crate) fn begin(cancellation: RequestCancellation) -> Option<Self> {
        let mut wait = Self {
            cancellation: Box::new(cancellation),
            is_registered: false,
        };
        let context = (&raw const *wait.cancellation).cast_mut().cast::<c_void>();
        match begin_cancellable_wait(context, Self::cancel) {
            CancellableWaitStart::NoCancellerInstalled => {}
            CancellableWaitStart::MayWait => wait.is_registered = true,
            CancellableWaitStart::AlreadyCancelled => return None,
        }
        Some(wait)
    }

    unsafe extern "C" fn cancel(context: *mut c_void) {
        // SAFETY: The context is the cancellation of a wait that is registered, which keeps the cancellation alive.
        let cancellation = unsafe { &*context.cast::<RequestCancellation>() };
        cancellation.cancel();
    }
}

impl Drop for CancellableWait {
    fn drop(&mut self) {
        if self.is_registered {
            end_cancellable_wait();
        }
    }
}

#[cfg(not(test))]
mod browser {
    use super::CancellableWaitStart;
    use core::ffi::c_void;
    use libipc_rust::transport::Transport;
    use libipc_rust::transport_handle_ffi::{FfiTransportHandle, fail_transport_request, request_transport_from_cpp};

    unsafe extern "C" {
        // Hands the transport that the transport factory of this thread gets to receive(), or the reason there is
        // none to fail(), before returning.
        fn media_client_request_media_server_transport(
            receiver: *mut c_void,
            receive: unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle),
            fail: unsafe extern "C" fn(receiver: *mut c_void, error: ak::Span<'_, u8>),
        );

        // Registers a wait that may start, which cancel(context) ends from any thread until the wait is ended.
        fn media_client_begin_cancellable_wait(
            context: *mut c_void,
            cancel: unsafe extern "C" fn(context: *mut c_void),
        ) -> CancellableWaitStart;
        fn media_client_end_cancellable_wait();
    }

    pub(super) fn begin_cancellable_wait(
        context: *mut c_void,
        cancel: unsafe extern "C" fn(context: *mut c_void),
    ) -> CancellableWaitStart {
        // SAFETY: The caller keeps the context alive until it ends the wait, and cancel() may run on any thread.
        unsafe { media_client_begin_cancellable_wait(context, cancel) }
    }

    pub(super) fn end_cancellable_wait() {
        // SAFETY: The calling thread registered a wait that it has not ended.
        unsafe { media_client_end_cancellable_wait() };
    }

    unsafe extern "C" fn fail(receiver: *mut c_void, error: ak::Span<'_, u8>) {
        let error = std::io::Error::other(String::from_utf8_lossy(error.as_slice()).into_owned());
        // SAFETY: The receiver is the one that request_transport() lends for the call.
        unsafe { fail_transport_request(receiver, error) };
    }

    pub(super) fn request_transport() -> Result<Transport, String> {
        let transport = request_transport_from_cpp(|receiver, receive| {
            // SAFETY: The receiver outlives the call, which is the only time receive() or fail() writes it.
            unsafe { media_client_request_media_server_transport(receiver, receive, fail) };
        });
        match transport {
            Some(transport) => transport.map_err(|error| error.to_string()),
            None => Err("The media server could not be reached".to_string()),
        }
    }
}
