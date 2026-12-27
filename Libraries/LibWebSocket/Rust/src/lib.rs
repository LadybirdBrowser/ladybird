/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The client side of the WebSocket protocol (RFC 6455), without any I/O of its own.
//!
//! A [`WebSocket`] is a state machine. Whoever owns the transport tells it what the transport did, with the
//! `transport_*` methods, and then drains what the WebSocket wants done: the bytes to write to the transport, from
//! [`WebSocket::take_outgoing_bytes`], and the events to report, from [`WebSocket::poll_event`].

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

mod connection_info;
mod handshake;
mod message;
mod websocket;

#[cfg(test)]
mod tests;

pub use connection_info::ConnectionInfo;
pub use handshake::is_handshake_header;
pub use message::Message;
pub use websocket::{
    CLOSING_HANDSHAKE_TIMEOUT, CloseStatusCode, Error, Event, FRAGMENT_OVERHEAD, MAXIMUM_UNWRITTEN_MESSAGE_SIZE,
    RandomSource, ReadyState, WebSocket,
};
