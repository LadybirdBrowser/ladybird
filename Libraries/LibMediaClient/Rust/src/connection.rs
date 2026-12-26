/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{media_client, media_server};
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};

#[cfg(test)]
pub(crate) mod scripted_peer;

pub(crate) type ServerConnection = Connection<media_client::Endpoint, media_server::Endpoint>;
pub(crate) type ServerDispatcherSlot = DispatcherSlot<media_client::Endpoint, media_server::Endpoint>;

pub(crate) type ServerEnd = ChannelEnd<{ media_server::ENDPOINT_MAGIC }>;

// Has the Browser hand the client to a media server that it launches, or drop it. False if this thread has no way to
// reach the Browser.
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
        fn media_client_connect_to_server(client: FfiTransportHandle) -> bool;
    }

    pub(super) fn connect_to_server(client: ServerEnd) -> bool {
        let mut is_connecting = false;
        with_transport_handle_for_cpp(client.into(), |client| {
            // SAFETY: The handle owns what it names, and C++ takes it over.
            is_connecting = unsafe { media_client_connect_to_server(client) };
        });
        is_connecting
    }
}
