/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::VecDeque;
use std::time::Duration;

use crate::connection_info::ConnectionInfo;
use crate::handshake;
use crate::message::Message;

// NB: The WebSocket protocol is defined by RFC 6455, found at https://datatracker.ietf.org/doc/html/rfc6455
//     In this file, section numbers refer to RFC 6455.

/// How long the peer gets to answer our Close frame. Whoever drives a [`WebSocket`] starts a timer of this length when
/// its ready state becomes [`ReadyState::Closing`], stops it when the ready state changes again, and calls
/// [`WebSocket::closing_handshake_timed_out`] when it fires.
pub const CLOSING_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest message we accept, in a single frame or in fragments.
const MAXIMUM_MESSAGE_SIZE: u64 = i32::MAX as u64;

/// How many pongs may wait for the transport to write them. Any further ping is answered once there is room again, and
/// then only the latest one is.
pub(crate) const MAXIMUM_UNWRITTEN_PONGS: usize = 16;

/// How much of the messages to send may wait for the transport to write it. Whoever provides them keeps the rest.
// NB: These must match Requests::WebSocket::MAXIMUM_UNWRITTEN_SIZE and FRAGMENT_OVERHEAD.
pub const MAXIMUM_UNWRITTEN_MESSAGE_SIZE: u64 = 1024 * 1024;
/// What a fragment counts for on top of its data, so that empty ones count too.
pub const FRAGMENT_OVERHEAD: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ReadyState {
    Connecting = 0,
    Open = 1,
    Closing = 2,
    Closed = 3,
}

// https://datatracker.ietf.org/doc/html/rfc6455#section-7.4.1
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum CloseStatusCode {
    Normal = 1000,
    GoingAway = 1001,
    ProtocolError = 1002,
    UnsupportedData = 1003,
    NoStatusReceived = 1005,
    AbnormalClosure = 1006,
    InvalidPayload = 1007,
    PolicyViolation = 1008,
    MessageTooBig = 1009,
    MissingExtension = 1010,
    UnexpectedCondition = 1011,
}

/// Why a connection failed. Clients of the service receive these as integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Error {
    CouldNotEstablishConnection = 0,
    ConnectionUpgradeFailed = 1,
    ServerClosedSocket = 2,
}

/// What a [`WebSocket`] reports to whoever drives it, in the order that it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    ReadyStateChange(ReadyState),
    /// The server chose this subprotocol in the opening handshake.
    Subprotocol(Vec<u8>),
    Open,
    Message(Message),
    /// This many bytes of sent messages have been written to the transport, frame headers aside, and with them the rest
    /// of this many fragments.
    MessageBytesTransmitted {
        byte_count: u64,
        fragment_count: u64,
    },
    Error(Error),
    /// The connection is over, and the transport is to be discarded once the outgoing bytes that remain have been
    /// offered to it.
    Close {
        code: u16,
        reason: Vec<u8>,
        was_clean: bool,
    },
}

/// Fills the whole buffer with bytes that whoever provides the data of messages cannot predict.
pub type RandomSource = Box<dyn FnMut(&mut [u8]) + Send>;

// As defined in section 5.2
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum OpCode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    ConnectionClose = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InternalState {
    EstablishingProtocolConnection,
    WaitingForServerHandshake,
    Open,
    Closing,
    Closed,
    Errored,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameResult {
    /// A frame was taken out of the buffered data.
    Processed,
    /// The rest of the frame has not arrived yet.
    Incomplete,
    /// The frame made the connection fail.
    Failed,
}

/// Where the data of a sent fragment lies among all the bytes passed to the transport, until it is written.
struct UnwrittenFragment {
    start: u64,
    end: u64,
}

const MASKING_KEY_POOL_SIZE: usize = 1024;

pub struct WebSocket {
    state: InternalState,
    connection: ConnectionInfo,
    random_source: RandomSource,
    /// Random bytes that masking keys are taken from, and how many of them have been used.
    masking_key_pool: [u8; MASKING_KEY_POOL_SIZE],
    masking_key_pool_offset: usize,

    websocket_key: String,
    subprotocol_in_use: Vec<u8>,

    /// Whether the server sent a Close frame, which may be one without a status code.
    has_received_close_frame: bool,
    last_close_code: u16,
    last_close_message: Vec<u8>,

    is_sending_message: bool,
    unwritten_fragments: VecDeque<UnwrittenFragment>,
    unwritten_message_size: u64,
    /// Where each pong that the transport has not written yet ends among all the bytes passed to the transport.
    unwritten_pong_ends: VecDeque<u64>,
    /// The payload of the latest ping that arrived with no room for its pong.
    unanswered_ping: Option<Vec<u8>>,
    bytes_passed_to_connection: u64,
    bytes_written: u64,

    buffered_data: Vec<u8>,
    buffered_data_offset: usize,
    fragmented_data_buffer: Vec<u8>,
    initial_fragment_opcode: OpCode,
    has_fragmented_message: bool,
    discards_incoming_messages: bool,
    /// How much of the payload of a discarded frame is still to arrive.
    incoming_size_to_discard: usize,

    outgoing_bytes: Vec<u8>,
    events: VecDeque<Event>,
}

impl WebSocket {
    /// Creates a WebSocket that is waiting for its transport to connect. It takes its random bytes from the operating
    /// system.
    pub fn new(connection: ConnectionInfo) -> Self {
        Self::with_random_source(
            connection,
            Box::new(|bytes| libcrypto_rust::fill_with_random(bytes).expect("the platform CSPRNG fills buffers")),
        )
    }

    pub fn with_random_source(connection: ConnectionInfo, random_source: RandomSource) -> Self {
        Self {
            state: InternalState::EstablishingProtocolConnection,
            connection,
            random_source,
            masking_key_pool: [0; MASKING_KEY_POOL_SIZE],
            masking_key_pool_offset: MASKING_KEY_POOL_SIZE,
            websocket_key: String::new(),
            subprotocol_in_use: Vec::new(),
            has_received_close_frame: false,
            last_close_code: CloseStatusCode::NoStatusReceived as u16,
            last_close_message: Vec::new(),
            is_sending_message: false,
            unwritten_fragments: VecDeque::new(),
            unwritten_message_size: 0,
            unwritten_pong_ends: VecDeque::new(),
            unanswered_ping: None,
            bytes_passed_to_connection: 0,
            bytes_written: 0,
            buffered_data: Vec::new(),
            buffered_data_offset: 0,
            fragmented_data_buffer: Vec::new(),
            initial_fragment_opcode: OpCode::Continuation,
            has_fragmented_message: false,
            discards_incoming_messages: false,
            incoming_size_to_discard: 0,
            outgoing_bytes: Vec::new(),
            events: VecDeque::new(),
        }
    }

    pub fn ready_state(&self) -> ReadyState {
        match self.state {
            InternalState::EstablishingProtocolConnection | InternalState::WaitingForServerHandshake => {
                ReadyState::Connecting
            }
            InternalState::Open => ReadyState::Open,
            InternalState::Closing => ReadyState::Closing,
            InternalState::Closed | InternalState::Errored => ReadyState::Closed,
        }
    }

    pub fn subprotocol_in_use(&self) -> &[u8] {
        &self.subprotocol_in_use
    }

    /// The next thing that happened, if any. Call this until it returns nothing after every other call.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// The bytes to write to the transport, in order, since the last call. Report how many of them the transport took
    /// with [`Self::transport_wrote`], which may be later and in pieces.
    pub fn take_outgoing_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.outgoing_bytes)
    }

    pub fn has_outgoing_bytes(&self) -> bool {
        !self.outgoing_bytes.is_empty()
    }

    /// The transport is connected to the server, which is waiting for our opening handshake.
    pub fn transport_connected(&mut self) {
        if self.state != InternalState::EstablishingProtocolConnection {
            return;
        }

        let key = self.opening_handshake_key().to_owned();
        let request = handshake::build_request(&self.connection, &key);
        self.set_state(InternalState::WaitingForServerHandshake);
        self.send_bytes(request);
    }

    /// The value of the `Sec-WebSocket-Key` header of the opening handshake, for a transport that sends the opening
    /// handshake itself.
    pub fn opening_handshake_key(&mut self) -> &str {
        if self.websocket_key.is_empty() {
            // 7. The request MUST include a header field with the name |Sec-WebSocket-Key|. The value of this header
            //    field MUST be a nonce consisting of a randomly selected 16-byte value that has been base64-encoded.
            let mut nonce = [0; 16];
            (self.random_source)(&mut nonce);
            self.websocket_key = handshake::key_for_nonce(&nonce);
        }
        &self.websocket_key
    }

    /// The transport is connected to the server, and has itself sent the opening handshake with the key from
    /// [`Self::opening_handshake_key`]. `response` is what the server answered, up to the end of its headers.
    pub fn transport_connected_and_received_handshake_response(&mut self, response: &[u8]) {
        if self.state != InternalState::EstablishingProtocolConnection {
            return;
        }
        self.set_state(InternalState::WaitingForServerHandshake);
        self.buffered_data.extend_from_slice(response);
        self.read_server_handshake();
        if self.state == InternalState::WaitingForServerHandshake {
            self.fail_connection(
                CloseStatusCode::AbnormalClosure,
                Error::ConnectionUpgradeFailed,
                "Server HTTP Handshake is incomplete",
            );
        }
    }

    /// The transport received these bytes from the server.
    pub fn transport_received(&mut self, bytes: &[u8]) {
        match self.state {
            // NB: Nothing is expected from the server before our opening handshake, nor after the connection is over.
            InternalState::EstablishingProtocolConnection | InternalState::Closed | InternalState::Errored => {}
            InternalState::WaitingForServerHandshake => {
                self.buffered_data.extend_from_slice(bytes);
                self.read_server_handshake();
                // Process any bytes that followed the opening handshake.
                self.read_frames();
            }
            InternalState::Open | InternalState::Closing => {
                // Compact once per read, rather than copying the remaining buffer after every small frame.
                if self.buffered_data_offset != 0 {
                    self.buffered_data.drain(..self.buffered_data_offset);
                    self.buffered_data_offset = 0;
                }
                let discarded_size = self.incoming_size_to_discard.min(bytes.len());
                self.incoming_size_to_discard -= discarded_size;
                self.buffered_data.extend_from_slice(&bytes[discarded_size..]);
                self.read_frames();
            }
        }
    }

    /// The transport wrote this many of the outgoing bytes to the connection, in order.
    pub fn transport_wrote(&mut self, byte_count: usize) {
        let written_before = self.bytes_written;
        self.bytes_written += byte_count as u64;

        let mut byte_count = 0;
        let mut fragment_count = 0;
        while let Some(fragment) = self.unwritten_fragments.front() {
            let start = fragment.start.max(written_before);
            let end = fragment.end.min(self.bytes_written);
            if end > start {
                byte_count += end - start;
            }
            if fragment.end > self.bytes_written {
                break;
            }
            fragment_count += 1;
            self.unwritten_fragments.pop_front();
        }

        self.unwritten_message_size -= byte_count + fragment_count * FRAGMENT_OVERHEAD;
        if byte_count > 0 || fragment_count > 0 {
            self.events.push_back(Event::MessageBytesTransmitted {
                byte_count,
                fragment_count,
            });
        }

        while self
            .unwritten_pong_ends
            .pop_front_if(|end| *end <= self.bytes_written)
            .is_some()
        {}
        if self.state == InternalState::Open
            && let Some(payload) = self.unanswered_ping.take()
        {
            self.answer_ping(payload);
        }
    }

    /// The server closed the connection, and everything it sent before that has been passed to
    /// [`Self::transport_received`].
    pub fn transport_closed(&mut self) {
        match self.state {
            InternalState::Closed | InternalState::Errored => {}
            // NB: A server that closes the connection instead of answering the opening handshake did not establish one.
            InternalState::EstablishingProtocolConnection | InternalState::WaitingForServerHandshake => {
                self.transport_failed();
            }
            InternalState::Open | InternalState::Closing => self.connection_ended(),
        }
    }

    /// The transport failed to connect, to read or to write.
    pub fn transport_failed(&mut self) {
        if matches!(self.state, InternalState::Closed | InternalState::Errored) {
            return;
        }
        if self.state == InternalState::Closing {
            return self.connection_ended();
        }
        self.fail_connection(
            CloseStatusCode::AbnormalClosure,
            Error::CouldNotEstablishConnection,
            "Connection error (underlying socket)",
        );
    }

    /// The ready state has been [`ReadyState::Closing`] for [`CLOSING_HANDSHAKE_TIMEOUT`].
    pub fn closing_handshake_timed_out(&mut self) {
        if self.state != InternalState::Closing {
            return;
        }
        // https://datatracker.ietf.org/doc/html/rfc6455#section-7.1.1
        // The client SHOULD wait for the server to close the connection but MAY close the connection at any time after
        // sending and receiving a Close message
        // NB: The closing handshake is complete once the server's Close frame has arrived, so the close is a clean one.
        if self.has_received_close_frame {
            return self.connection_ended();
        }
        self.fail_connection(
            CloseStatusCode::AbnormalClosure,
            Error::ServerClosedSocket,
            "Timed out waiting for the peer's close frame",
        );
    }

    pub fn unwritten_message_size(&self) -> u64 {
        self.unwritten_message_size
    }

    #[cfg(test)]
    pub(crate) fn buffered_size(&self) -> usize {
        self.buffered_data.capacity() + self.fragmented_data_buffer.capacity()
    }

    /// Drops the messages that the server sends from now on as they arrive, without buffering them.
    pub fn discard_incoming_messages(&mut self) {
        self.discards_incoming_messages = true;
        self.fragmented_data_buffer = Vec::new();
        self.read_frames();
        self.buffered_data.drain(..self.buffered_data_offset);
        self.buffered_data_offset = 0;
        self.buffered_data.shrink_to_fit();
        self.unwritten_fragments.shrink_to_fit();
        self.events.shrink_to_fit();
    }

    /// Whether a fragment with this much data fits in [`MAXIMUM_UNWRITTEN_MESSAGE_SIZE`], along with what the transport
    /// has not written yet.
    pub fn has_room_for_fragment(&self, size: usize) -> bool {
        self.unwritten_message_size + size as u64 + FRAGMENT_OVERHEAD <= MAXIMUM_UNWRITTEN_MESSAGE_SIZE
    }

    /// Sends the next fragment of a message, which may be all of it. `is_text` only matters for the first one.
    ///
    /// This can only be used if the ready state is [`ReadyState::Open`].
    pub fn send(&mut self, data: &[u8], is_text: bool, is_final_fragment: bool) {
        // Calling send on a socket that is not opened is not allowed
        assert!(self.state == InternalState::Open);
        // https://datatracker.ietf.org/doc/html/rfc6455#section-5.4
        // "A fragmented message consists of a single frame with the FIN bit clear and an opcode other than 0, followed
        // by zero or more frames with the FIN bit clear and the opcode set to 0, and terminated by a single frame with
        // the FIN bit set and an opcode of 0."
        let op_code = match (self.is_sending_message, is_text) {
            (true, _) => OpCode::Continuation,
            (false, true) => OpCode::Text,
            (false, false) => OpCode::Binary,
        };
        self.is_sending_message = !is_final_fragment;
        self.send_frame(op_code, data, is_final_fragment);
    }

    /// Fails the connection, as its server doesn't take the messages that are to be sent before it closes.
    pub fn give_up(&mut self) {
        self.fail_connection(
            CloseStatusCode::AbnormalClosure,
            Error::ServerClosedSocket,
            "The server stopped reading",
        );
    }

    /// Starts the closing handshake, or fails a connection that is not established yet. A `code` of
    /// [`CloseStatusCode::NoStatusReceived`] sends a Close frame that has neither a status code nor a reason.
    pub fn close(&mut self, code: u16, reason: &[u8]) {
        // Section 3.1: close(code, reason): https://websockets.spec.whatwg.org/#the-websocket-interface
        match self.state {
            // "If this's ready state is CLOSING (2) or CLOSED (3)
            // Do nothing."
            InternalState::Closed | InternalState::Errored | InternalState::Closing => {}
            InternalState::EstablishingProtocolConnection | InternalState::WaitingForServerHandshake => {
                // "If the WebSocket connection is not yet established [WSP]
                // Fail the WebSocket connection and set this's ready state to CLOSING (2)."
                self.set_state(InternalState::Closing);
                self.fail_connection(
                    CloseStatusCode::AbnormalClosure,
                    Error::CouldNotEstablishConnection,
                    "Closing connection that's not yet established",
                );
            }
            InternalState::Open => {
                // "If the WebSocket closing handshake has not yet been started [WSP]
                // Start the WebSocket closing handshake and set this's ready state to CLOSING (2)."
                let mut close_payload = Vec::new();
                if code != CloseStatusCode::NoStatusReceived as u16 {
                    // Section 5.5.1:
                    // > If there is a body, the first two bytes of the body MUST be a 2-byte unsigned integer (in
                    // > network byte order) representing a status code with value /code/ defined in Section 7.4.
                    close_payload.extend_from_slice(&code.to_be_bytes());
                    close_payload.extend_from_slice(reason);
                }
                self.send_frame(OpCode::ConnectionClose, &close_payload, true);
                self.set_state(InternalState::Closing);
            }
        }
    }

    fn read_server_handshake(&mut self) {
        match handshake::parse_response(&self.buffered_data, &self.connection, &self.websocket_key) {
            // If needed, we will keep reading the handshake when more bytes arrive.
            handshake::Response::Incomplete => {}
            handshake::Response::Accepted { length, subprotocol } => {
                self.buffered_data.drain(..length);
                if let Some(subprotocol) = subprotocol {
                    self.subprotocol_in_use.clone_from(&subprotocol);
                    self.events.push_back(Event::Subprotocol(subprotocol));
                }
                // Only the opening handshake needs this, and a page decides how large it is.
                self.connection = ConnectionInfo::default();
                self.set_state(InternalState::Open);
                self.notify_open();
            }
            handshake::Response::Rejected(reason) => {
                self.fail_connection(CloseStatusCode::AbnormalClosure, Error::ConnectionUpgradeFailed, reason);
            }
        }
    }

    fn read_frames(&mut self) {
        while !self.buffered_data.is_empty() && matches!(self.state, InternalState::Open | InternalState::Closing) {
            // https://datatracker.ietf.org/doc/html/rfc6455#section-1.4
            // "After sending a control frame indicating the connection should be closed, a peer does not send any
            // further data; after receiving a control frame indicating the connection should be closed, a peer
            // discards any further data received."
            if self.has_received_close_frame {
                self.buffered_data.clear();
                self.buffered_data_offset = 0;
                break;
            }

            if self.read_frame() != FrameResult::Processed {
                break;
            }
        }
    }

    fn read_frame(&mut self) -> FrameResult {
        let mut cursor = self.buffered_data_offset;

        // NB: Fewer than 2 bytes buffered only means the rest of the header hasn't arrived yet. It is
        //     transport_closed() that notices the server closing the connection.
        let Some(&[first_byte, second_byte]) = self.buffered_bytes(&mut cursor, 2) else {
            return FrameResult::Incomplete;
        };

        let op_code = match first_byte & 0x0f {
            0x0 => OpCode::Continuation,
            0x1 => OpCode::Text,
            0x2 => OpCode::Binary,
            0x8 => OpCode::ConnectionClose,
            0x9 => OpCode::Ping,
            0xa => OpCode::Pong,
            _ => {
                return self.fail_frame(CloseStatusCode::ProtocolError, "Server sent a reserved opcode");
            }
        };

        if first_byte & 0x70 != 0 {
            return self.fail_frame(CloseStatusCode::ProtocolError, "Server set a reserved frame bit");
        }

        let is_final_frame = first_byte & 0x80 != 0;
        let is_control_frame = first_byte & 0x08 != 0;
        let has_mask = second_byte & 0x80 != 0;
        // Section 5.1: a server MUST NOT mask any frames that it sends to the client
        if has_mask {
            return self.fail_frame(CloseStatusCode::ProtocolError, "Peer sent a frame with invalid masking");
        }

        // Parse the payload length.
        let payload_length_bits = second_byte & 0x7f;
        let payload_length = if payload_length_bits == 127 {
            // A code of 127 means that the next 8 bytes contains the payload length
            let Some(actual_bytes) = self.buffered_bytes(&mut cursor, 8) else {
                return FrameResult::Incomplete;
            };
            let full_payload_length =
                u64::from_be_bytes(actual_bytes.try_into().expect("the extended payload length is 8 bytes"));

            // https://datatracker.ietf.org/doc/html/rfc6455#section-5.2
            // "If 127, the following 8 bytes interpreted as a 64-bit unsigned integer (the most significant bit MUST
            // be 0) are the payload length."
            if full_payload_length > i64::MAX as u64 {
                return self.fail_frame(
                    CloseStatusCode::ProtocolError,
                    "Server sent a frame length with its most significant bit set",
                );
            }

            if full_payload_length > MAXIMUM_MESSAGE_SIZE {
                return self.fail_frame(CloseStatusCode::MessageTooBig, "Server sent a frame that's too long");
            }

            full_payload_length as usize
        } else if payload_length_bits == 126 {
            // A code of 126 means that the next 2 bytes contains the payload length
            let Some(actual_bytes) = self.buffered_bytes(&mut cursor, 2) else {
                return FrameResult::Incomplete;
            };
            usize::from(u16::from_be_bytes(
                actual_bytes.try_into().expect("the extended payload length is 2 bytes"),
            ))
        } else {
            usize::from(payload_length_bits)
        };

        if (payload_length_bits == 126 && payload_length < 126)
            || (payload_length_bits == 127 && payload_length < 65536)
        {
            return self.fail_frame(CloseStatusCode::ProtocolError, "Server used a non-minimal frame length");
        }

        if is_control_frame && (!is_final_frame || payload_length > 125) {
            return self.fail_frame(CloseStatusCode::ProtocolError, "Server sent an invalid control frame");
        }

        // A message that arrives in fragments gets the same limit as one that arrives in a single frame, so a server
        // can't make the fragment buffer grow without bound.
        if !is_control_frame && payload_length as u64 > MAXIMUM_MESSAGE_SIZE - self.fragmented_data_buffer.len() as u64
        {
            return self.fail_frame(CloseStatusCode::MessageTooBig, "Server sent a message that's too long");
        }

        if self.discards_incoming_messages && !is_control_frame {
            let arrived_size = payload_length.min(self.buffered_data.len() - cursor);
            self.incoming_size_to_discard = payload_length - arrived_size;
            self.buffered_data_offset = cursor + arrived_size;
            if self.buffered_data_offset == self.buffered_data.len() {
                self.buffered_data.clear();
                self.buffered_data_offset = 0;
            }
            return FrameResult::Processed;
        }

        // Wait until the whole payload has arrived before allocating anything for it, so a frame header on its own
        // can't make us allocate.
        let Some(payload_bytes) = self.buffered_bytes(&mut cursor, payload_length) else {
            return FrameResult::Incomplete;
        };
        let mut payload = payload_bytes.to_vec();

        self.buffered_data_offset = cursor;
        if cursor == self.buffered_data.len() {
            self.buffered_data.clear();
            self.buffered_data_offset = 0;
        }

        if !is_control_frame && (op_code == OpCode::Continuation) != self.has_fragmented_message {
            return self.fail_frame(CloseStatusCode::ProtocolError, "Peer sent an unexpected fragment");
        }

        match op_code {
            OpCode::ConnectionClose => {
                if payload.len() == 1 {
                    return self.fail_frame(CloseStatusCode::ProtocolError, "Peer sent a one-byte close payload");
                }
                if payload.len() > 1 {
                    self.last_close_code = u16::from_be_bytes([payload[0], payload[1]]);
                    if self.last_close_code < 1000
                        || self.last_close_code >= 5000
                        || matches!(self.last_close_code, 1004..=1006)
                        || (1015..3000).contains(&self.last_close_code)
                    {
                        return self
                            .fail_frame(CloseStatusCode::ProtocolError, "Peer sent an invalid close status code");
                    }
                    let close_message = &payload[2..];
                    // NB: UTF-8 has no encoding for a surrogate, so a reason that holds one isn't valid either.
                    if str::from_utf8(close_message).is_err() {
                        return self.fail_frame(CloseStatusCode::InvalidPayload, "");
                    }
                    self.last_close_message = close_message.to_vec();
                } else {
                    // https://datatracker.ietf.org/doc/html/rfc6455#section-7.1.5
                    // If this Close control frame contains no status code, _The WebSocket Connection Close Code_ is
                    // considered to be 1005.
                    self.last_close_code = CloseStatusCode::NoStatusReceived as u16;
                    self.last_close_message.clear();
                }
                self.has_received_close_frame = true;
                // NB: This answers the server's Close frame, unless it is the answer to ours. Either way, the server
                //     is the one to close the connection.
                let close_message = self.last_close_message.clone();
                self.close(self.last_close_code, &close_message);
                return FrameResult::Processed;
            }
            OpCode::Ping => {
                // https://datatracker.ietf.org/doc/html/rfc6455#section-5.5.2
                // "Upon receipt of a Ping frame, an endpoint MUST send a Pong frame in response, unless it already
                // received a Close frame."
                // AD-HOC: We also don't reply once we've sent a Close frame of our own.
                if self.state == InternalState::Open {
                    self.answer_ping(payload);
                }
                return FrameResult::Processed;
            }
            OpCode::Pong => {
                // We can safely ignore the pong
                return FrameResult::Processed;
            }
            OpCode::Continuation | OpCode::Text | OpCode::Binary => {}
        }

        let mut op_code = op_code;
        if !is_final_frame {
            if op_code != OpCode::Continuation {
                // First fragmented message
                self.initial_fragment_opcode = op_code;
                self.has_fragmented_message = true;
            }
            // First and next fragmented message
            self.fragmented_data_buffer.extend_from_slice(&payload);
            return FrameResult::Processed;
        }
        if op_code == OpCode::Continuation {
            // Last fragmented message
            self.fragmented_data_buffer.extend_from_slice(&payload);
            op_code = self.initial_fragment_opcode;
            payload = std::mem::take(&mut self.fragmented_data_buffer);
            self.has_fragmented_message = false;
        }
        if op_code == OpCode::Text && str::from_utf8(&payload).is_err() {
            return self.fail_frame(CloseStatusCode::InvalidPayload, "Peer sent invalid UTF-8 text");
        }
        // NB: Messages that arrive after we have sent a Close frame are dropped.
        if self.state != InternalState::Closing {
            self.events
                .push_back(Event::Message(Message::new(payload, op_code == OpCode::Text)));
        }
        FrameResult::Processed
    }

    /// The next `count` buffered bytes after `cursor`, which then moves past them, if that many have arrived.
    fn buffered_bytes(&self, cursor: &mut usize, count: usize) -> Option<&[u8]> {
        // NB: The cursor never passes the end of the buffered data, so this subtraction can't wrap, whereas
        //     cursor + count does, for a count near the top of the range of usize.
        if count > self.buffered_data.len() - *cursor {
            return None;
        }
        let bytes = &self.buffered_data[*cursor..*cursor + count];
        *cursor += count;
        Some(bytes)
    }

    fn fail_frame(&mut self, close_status_code: CloseStatusCode, reason: &str) -> FrameResult {
        self.fail_connection(close_status_code, Error::ServerClosedSocket, reason);
        FrameResult::Failed
    }

    fn answer_ping(&mut self, payload: Vec<u8>) {
        // https://datatracker.ietf.org/doc/html/rfc6455#section-5.5.3
        // "If an endpoint receives a Ping frame and has not yet sent Pong frame(s) in response to previous Ping
        // frame(s), the endpoint MAY elect to send a Pong frame for only the most recently processed Ping frame."
        if self.unwritten_pong_ends.len() == MAXIMUM_UNWRITTEN_PONGS {
            self.unanswered_ping = Some(payload);
            return;
        }
        self.send_frame(OpCode::Pong, &payload, true);
        self.unwritten_pong_ends.push_back(self.bytes_passed_to_connection);
    }

    fn send_frame(&mut self, op_code: OpCode, payload: &[u8], is_final_fragment: bool) {
        assert!(self.state == InternalState::Open);

        const FINAL_BIT: u8 = 0x80;
        let mut frame = Vec::with_capacity(1 + 9 + 4 + payload.len());
        frame.push(if is_final_fragment { FINAL_BIT } else { 0 } | op_code as u8);

        // Section 5.1: a client MUST mask all frames that it sends to the server
        const MASK_BIT: u8 = 0x80;
        if payload.len() > usize::from(u16::MAX) {
            // Send (the 'mask' flag + 127) + the 8-byte payload length
            frame.push(MASK_BIT | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        } else if payload.len() >= 126 {
            // Send (the 'mask' flag + 126) + the 2-byte payload length
            frame.push(MASK_BIT | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            // Send the mask flag + the payload in a single byte
            frame.push(MASK_BIT | payload.len() as u8);
        }

        // Section 10.3:
        // > Clients MUST choose a new masking key for each frame, using an algorithm
        // > that cannot be predicted by end applications that provide data
        // OPTIMIZATION: Keys are taken from a pool of random bytes that is refilled in one go, as asking the random
        //               source for 4 bytes costs about as much as asking it for the whole pool.
        if self.masking_key_pool_offset == MASKING_KEY_POOL_SIZE {
            (self.random_source)(&mut self.masking_key_pool);
            self.masking_key_pool_offset = 0;
        }
        let mut masking_key = [0; 4];
        masking_key.copy_from_slice(&self.masking_key_pool[self.masking_key_pool_offset..][..4]);
        self.masking_key_pool_offset += 4;
        frame.extend_from_slice(&masking_key);
        // OPTIMIZATION: The payload is copied in one go and then masked in place, 8 bytes at a time.
        let payload_start = frame.len();
        frame.extend_from_slice(payload);
        let wide_key = u64::from_ne_bytes([masking_key, masking_key].concat().try_into().unwrap());
        let (chunks, remainder) = frame[payload_start..].as_chunks_mut::<8>();
        for chunk in chunks {
            *chunk = (u64::from_ne_bytes(*chunk) ^ wide_key).to_ne_bytes();
        }
        for (byte, key_byte) in remainder.iter_mut().zip(masking_key.iter().cycle()) {
            *byte ^= key_byte;
        }

        let is_message_frame = matches!(op_code, OpCode::Text | OpCode::Binary | OpCode::Continuation);
        if is_message_frame {
            // A frame's data comes last.
            let end = self.bytes_passed_to_connection + frame.len() as u64;
            self.unwritten_fragments.push_back(UnwrittenFragment {
                start: end - payload.len() as u64,
                end,
            });
            self.unwritten_message_size += payload.len() as u64 + FRAGMENT_OVERHEAD;
        }
        self.send_bytes(frame);
    }

    fn send_bytes(&mut self, bytes: Vec<u8>) {
        self.bytes_passed_to_connection += bytes.len() as u64;
        // OPTIMIZATION: With nothing queued ahead of them, the bytes are moved instead of copied.
        if self.outgoing_bytes.is_empty() {
            self.outgoing_bytes = bytes;
        } else {
            self.outgoing_bytes.extend_from_slice(&bytes);
        }
    }

    /// The connection is over, with or without the server having sent a Close frame.
    fn connection_ended(&mut self) {
        // https://datatracker.ietf.org/doc/html/rfc6455#section-7.1.5
        // If _The WebSocket Connection is Closed_ and no Close control frame was received by the endpoint (such as
        // could occur if the underlying transport connection is lost), _The WebSocket Connection Close Code_ is
        // considered to be 1006.
        if !self.has_received_close_frame {
            return self.fail_connection(CloseStatusCode::AbnormalClosure, Error::ServerClosedSocket, "");
        }
        self.set_state(InternalState::Closed);
        // AD-HOC: By RFC 6455, any close after a closing handshake is clean, but this one isn't if it lost messages.
        let was_clean = self.unwritten_message_size == 0;
        self.notify_close(self.last_close_code, self.last_close_message.clone(), was_clean);
    }

    fn fail_connection(&mut self, close_status_code: CloseStatusCode, error: Error, reason: &str) {
        if matches!(self.state, InternalState::Closed | InternalState::Errored) {
            return;
        }
        self.set_state(InternalState::Errored);
        self.notify_error(error);
        self.notify_close(close_status_code as u16, reason.as_bytes().to_vec(), false);
    }

    fn notify_open(&mut self) {
        self.events.push_back(Event::Open);
    }

    fn notify_close(&mut self, code: u16, reason: Vec<u8>, was_clean: bool) {
        self.events.push_back(Event::Close {
            code,
            reason,
            was_clean,
        });
    }

    fn notify_error(&mut self, error: Error) {
        self.events.push_back(Event::Error(error));
    }

    fn set_state(&mut self, state: InternalState) {
        if self.state == state {
            return;
        }
        let old_ready_state = self.ready_state();
        self.state = state;

        let new_ready_state = self.ready_state();
        if old_ready_state != new_ready_state {
            self.events.push_back(Event::ReadyStateChange(new_ready_state));
        }
    }
}
