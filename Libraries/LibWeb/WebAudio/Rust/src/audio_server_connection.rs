/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libaudio_rust::client_connection::ClientConnection;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};

use crate::rust_panic::abort_on_panic;
use libcore_rust::core_event_loop::CoreEventLoop;

unsafe extern "C" {
    // Has the Browser hand the client to the AudioServer.
    fn web_audio_connect_to_audio_server(client: FfiTransportHandle);
}

// The audio contexts of the process reach the AudioServer through the Browser. Called once, on the main thread, whose
// event loop the connection belongs to.
#[unsafe(no_mangle)]
pub extern "C" fn web_audio_install_audio_server_connector() {
    abort_on_panic(|| {
        ClientConnection::set_server_connector(
            &CoreEventLoop::current(),
            Some(Box::new(|client| {
                with_transport_handle_for_cpp(client.into(), |client| {
                    // SAFETY: The handle owns what it names, and C++ takes it over.
                    unsafe { web_audio_connect_to_audio_server(client) };
                });
            })),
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
