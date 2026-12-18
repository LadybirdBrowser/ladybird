/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{screen_capture_client, screen_capture_server};
use libipc_rust::transport::Transport;
use libipc_rust::{Connection, DispatcherSlot};

#[cfg(test)]
pub(crate) mod scripted_peer;

pub(crate) type ServerConnection = Connection<screen_capture_client::Endpoint, screen_capture_server::Endpoint>;
pub(crate) type ServerDispatcherSlot = DispatcherSlot<screen_capture_client::Endpoint, screen_capture_server::Endpoint>;

// Gets the transport of the connection to the ScreenCaptureServer of this process from the transport factory of this
// thread, which asks Hub for it. Hub hands it out once for each server, and has none before a server is there.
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

#[cfg(not(test))]
mod browser {
    use core::ffi::c_void;
    use libipc_rust::transport::Transport;
    use libipc_rust::transport_handle_ffi::{FfiTransportHandle, fail_transport_request, request_transport_from_cpp};

    unsafe extern "C" {
        // Hands the transport that the transport factory of this thread gets to receive(), or the reason there is
        // none to fail(), before returning.
        fn screen_capture_client_request_transport(
            receiver: *mut c_void,
            receive: unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle),
            fail: unsafe extern "C" fn(receiver: *mut c_void, error: ak::Span<'_, u8>),
        );
    }

    unsafe extern "C" fn fail(receiver: *mut c_void, error: ak::Span<'_, u8>) {
        let error = std::io::Error::other(String::from_utf8_lossy(error.as_slice()).into_owned());
        // SAFETY: The receiver is the one that request_transport() lends for the call.
        unsafe { fail_transport_request(receiver, error) };
    }

    pub(super) fn request_transport() -> Result<Transport, String> {
        let transport = request_transport_from_cpp(|receiver, receive| {
            // SAFETY: The receiver outlives the call, which is the only time receive() or fail() writes it.
            unsafe { screen_capture_client_request_transport(receiver, receive, fail) };
        });
        match transport {
            Some(transport) => transport.map_err(|error| error.to_string()),
            None => Err("The screen capture server could not be reached".to_string()),
        }
    }
}
