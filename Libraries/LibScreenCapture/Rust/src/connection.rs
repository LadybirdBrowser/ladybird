/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{screen_capture_client, screen_capture_server};
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};

#[cfg(test)]
pub(crate) mod scripted_peer;

pub(crate) type ServerConnection = Connection<screen_capture_client::Endpoint, screen_capture_server::Endpoint>;
pub(crate) type ServerDispatcherSlot = DispatcherSlot<screen_capture_client::Endpoint, screen_capture_server::Endpoint>;

pub(crate) type ServerEnd = ChannelEnd<{ screen_capture_server::ENDPOINT_MAGIC }>;

// Has Hub hand the client to the ScreenCaptureServer of this process. Hub drops it before a server is there, and if the
// server has taken up a client before. False if this thread has no way to reach Hub.
pub(crate) fn connect_to_server(client: ServerEnd) -> bool {
    #[cfg(not(test))]
    {
        browser::connect_to_server(client)
    }
    #[cfg(test)]
    {
        scripted_peer::connect_to_server(client)
    }
}

#[cfg(not(test))]
mod browser {
    use super::ServerEnd;
    use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};

    unsafe extern "C" {
        fn screen_capture_client_connect_to_server(client: FfiTransportHandle) -> bool;
    }

    pub(super) fn connect_to_server(client: ServerEnd) -> bool {
        let mut is_connecting = false;
        with_transport_handle_for_cpp(client.into(), |client| {
            // SAFETY: The handle owns what it names, and C++ takes it over.
            is_connecting = unsafe { screen_capture_client_connect_to_server(client) };
        });
        is_connecting
    }
}
