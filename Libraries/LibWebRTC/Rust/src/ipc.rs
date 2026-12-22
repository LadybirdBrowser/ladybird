/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The messages between the helper and the renderer it serves, and the transport that carries them.

use anyhow::{Result, anyhow};
use libipc_rust::wire::Utf8String;
use libipc_rust::{EndpointMessage, set_request_id};

pub use libipc_rust::transport::{ReceivedMessage, Transport};

/// Both ends of a new connection within this process.
pub fn create_paired_transports() -> std::io::Result<(Transport, Transport)> {
    let (local, handle) = Transport::create_paired()?;
    let remote = Transport::from_handle(handle)?;
    Ok((local, remote))
}

pub use libwebrtcclient_rust::TransceiverState;
pub use libwebrtcclient_rust::received_audio_reader::messages as received_audio;
pub use libwebrtcclient_rust::webrtc_client_client::Message as ClientMessage;
pub use libwebrtcclient_rust::webrtc_client_client::messages as client;
pub use libwebrtcclient_rust::webrtc_client_server::Message as ServerMessage;
pub use libwebrtcclient_rust::webrtc_client_server::messages as server;

/// Converts a C++ `String` to a Rust one, replacing any lone surrogates it carries.
pub fn to_string(string: Utf8String) -> String {
    String::from_utf8(string.into_bytes())
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

pub fn to_optional_string(string: Option<Utf8String>) -> Option<String> {
    string.map(to_string)
}

pub fn send<M: EndpointMessage>(transport: &Transport, request_id: u64, message: M) -> Result<()> {
    let (mut bytes, attachments) = message.encode_message().map_err(|error| anyhow!("{error:?}"))?;
    set_request_id(&mut bytes, request_id);
    transport.post_message(bytes, attachments)?;
    Ok(())
}
