/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::c_void;

use ak::error::Error;
use libaudio_rust::client_connection::ClientConnection;
use libipc_rust::transport::TransportCallback;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, request_transport_from_cpp};

use crate::rust_panic::abort_on_panic;
use libcore_rust::core_event_loop::CoreEventLoop;

unsafe extern "C" {
    // Asks the Browser for a connection to the AudioServer, and hands its transport to receive() before returning.
    // Nothing is handed over if the Browser connects none.
    fn web_audio_request_audio_server_transport(
        receiver: *mut c_void,
        receive: unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle),
    );
}

fn request_audio_server_transport(callback: TransportCallback) {
    let transport = request_transport_from_cpp(|receiver, receive| {
        // SAFETY: The receiver outlives the call, which is the only time receive() writes it.
        unsafe { web_audio_request_audio_server_transport(receiver, receive) };
    });
    callback(match transport {
        Some(transport) => transport.map_err(Error::from),
        None => Err(Error::from_string_literal(
            "The Browser did not connect an audio server",
        )),
    });
}

// The audio contexts of the process reach the AudioServer through the Browser. Called once, on the main thread, whose
// event loop the connection belongs to.
#[unsafe(no_mangle)]
pub extern "C" fn web_audio_install_audio_server_transport_factory() {
    abort_on_panic(|| {
        ClientConnection::set_transport_factory(
            &CoreEventLoop::current(),
            Some(Box::new(request_audio_server_transport)),
        );
    });
}

// Closes the connection that the audio contexts of the process play through, as an AudioServer crash would.
#[unsafe(no_mangle)]
pub extern "C" fn web_audio_disconnect_audio_server() {
    abort_on_panic(|| {
        if let Some(connection) = ClientConnection::established() {
            connection.shutdown();
        }
    });
}
