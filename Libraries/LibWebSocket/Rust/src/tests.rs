/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::header::Header;

use crate::websocket::{FRAGMENT_OVERHEAD, MAXIMUM_UNWRITTEN_MESSAGE_SIZE, MAXIMUM_UNWRITTEN_PONGS};
use crate::{CloseStatusCode, ConnectionInfo, Error, Event, ReadyState, WebSocket};

/// A WebSocket whose random bytes are the ones given, over and over.
fn websocket_with_random_bytes(connection: ConnectionInfo, random_bytes: &'static [u8]) -> WebSocket {
    WebSocket::with_random_source(
        connection,
        Box::new(move |bytes| {
            for (byte, random_byte) in bytes.iter_mut().zip(random_bytes.iter().cycle()) {
                *byte = *random_byte;
            }
        }),
    )
}

fn open_websocket() -> WebSocket {
    let mut websocket = websocket_with_random_bytes(ConnectionInfo::new("localhost", "/"), &[1, 2, 3, 4]);
    let key = websocket.opening_handshake_key();
    let accept = crate::handshake::accept_for_key(&key);
    let accept = std::str::from_utf8(&accept).unwrap();
    websocket.transport_connected_and_received_handshake_response(
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(websocket.ready_state(), ReadyState::Open);
    assert_eq!(websocket.poll_event(), Some(Event::ReadyStateChange(ReadyState::Open)));
    assert_eq!(websocket.poll_event(), Some(Event::Open));
    assert_eq!(websocket.poll_event(), None);
    websocket
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Message {
    is_text: bool,
    data: Vec<u8>,
}

#[derive(Default)]
struct ReceiveResult {
    messages: Vec<Message>,
    unfinished_message: Vec<u8>,
    transmitted: u64,
    transmitted_fragments: u64,
    error: Option<Error>,
    close_code: u16,
    close_reason: Vec<u8>,
    closed_cleanly: bool,
    closed: bool,
    sent_bytes: Vec<u8>,
}

impl ReceiveResult {
    fn update(&mut self, websocket: &mut WebSocket) {
        while let Some(event) = websocket.poll_event() {
            match event {
                Event::MessagePart {
                    is_text,
                    data,
                    is_final,
                } => {
                    self.unfinished_message.extend(data);
                    if is_final {
                        let data = std::mem::take(&mut self.unfinished_message);
                        self.messages.push(Message { is_text, data });
                    }
                }
                Event::MessageBytesTransmitted {
                    byte_count,
                    fragment_count,
                } => {
                    self.transmitted += byte_count;
                    self.transmitted_fragments += fragment_count;
                }
                Event::Error(error) => self.error = Some(error),
                Event::Close {
                    code,
                    reason,
                    was_clean,
                } => {
                    self.close_code = code;
                    self.close_reason = reason;
                    self.closed_cleanly = was_clean;
                }
                Event::ReadyStateChange(_) | Event::Subprotocol(_) | Event::Open => {}
            }
        }
        self.sent_bytes.extend(websocket.take_outgoing_bytes());
        self.closed = websocket.ready_state() == ReadyState::Closed;
    }
}

#[derive(PartialEq, Eq)]
enum CloseConnection {
    No,
    Yes,
}

fn receive_chunks(chunks: &[&[u8]], close_connection: CloseConnection) -> ReceiveResult {
    let mut websocket = open_websocket();
    for chunk in chunks {
        websocket.transport_received(chunk);
    }
    if close_connection == CloseConnection::Yes {
        websocket.transport_closed();
    }
    let mut result = ReceiveResult::default();
    result.update(&mut websocket);
    result
}

fn receive_frame(frame: &[u8]) -> ReceiveResult {
    receive_chunks(&[frame], CloseConnection::No)
}

fn receive_ping(payload_size: usize) -> ReceiveResult {
    let mut frame = vec![0x89];
    if payload_size > 125 {
        frame.push(126);
        frame.extend_from_slice(&(payload_size as u16).to_be_bytes());
    } else {
        frame.push(payload_size as u8);
    }
    frame.resize(frame.len() + payload_size, b'P');
    receive_frame(&frame)
}

fn assert_protocol_error(result: &ReceiveResult) {
    assert!(result.messages.is_empty());
    assert_eq!(result.error, Some(Error::ServerClosedSocket));
    assert_eq!(result.close_code, CloseStatusCode::ProtocolError as u16);
    assert!(result.closed);
}

fn assert_received_text(result: &ReceiveResult) {
    assert_eq!(result.messages.len(), 1);
    assert!(result.messages[0].is_text);
    assert_eq!(result.error, None);
    assert!(!result.closed);
}

#[test]
fn reserved_opcode_fails_connection() {
    let result = receive_frame(&[0x83, 0, 0x81, 1, b'A']);
    assert_protocol_error(&result);

    let control = receive_frame(&[0x8a, 0, 0x81, 1, b'A']);
    assert_received_text(&control);
}

#[test]
fn frame_length_with_most_significant_bit_set_fails_connection() {
    // 2^64 - 10 is the smallest length that, added to the 10 header bytes already consumed, wraps around to 0.
    let wrapping = receive_frame(&[0x82, 127, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xf6]);
    assert_protocol_error(&wrapping);

    // 2^63 is the smallest length with the bit set.
    let smallest = receive_frame(&[0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0]);
    assert_protocol_error(&smallest);
}

#[test]
fn frame_length_over_maximum_fails_connection() {
    // 2^63 - 1 is the longest length the protocol allows.
    let longest = receive_frame(&[0x82, 127, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    assert!(longest.messages.is_empty());
    assert_eq!(longest.error, Some(Error::ServerClosedSocket));
    assert_eq!(longest.close_code, CloseStatusCode::MessageTooBig as u16);
    assert!(longest.closed);

    // 2^31 is the shortest length over the maximum.
    let shortest = receive_frame(&[0x82, 127, 0, 0, 0, 0, 0x80, 0, 0, 0]);
    assert!(shortest.messages.is_empty());
    assert_eq!(shortest.error, Some(Error::ServerClosedSocket));
    assert_eq!(shortest.close_code, CloseStatusCode::MessageTooBig as u16);
    assert!(shortest.closed);

    // 2^31 - 1 is the maximum itself, so the connection stays open and waits for the payload.
    let control = receive_frame(&[0x82, 127, 0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]);
    assert!(control.messages.is_empty());
    assert_eq!(control.error, None);
    assert!(!control.closed);
}

#[test]
fn fragmented_message_over_maximum_fails_connection() {
    // A 1-byte first fragment and then a continuation frame of the maximum length make a message that's 1 byte over.
    let over = receive_frame(&[0x02, 1, 0xaa, 0x80, 127, 0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]);
    assert!(over.messages.is_empty());
    assert_eq!(over.error, Some(Error::ServerClosedSocket));
    assert_eq!(over.close_code, CloseStatusCode::MessageTooBig as u16);
    assert!(over.closed);

    // With a continuation frame that's 1 byte shorter, the message is the maximum itself, so the connection stays open
    // and waits for the payload.
    let control = receive_frame(&[0x02, 1, 0xaa, 0x80, 127, 0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xfe]);
    assert!(control.messages.is_empty());
    assert_eq!(control.error, None);
    assert!(!control.closed);
}

#[test]
fn frame_split_across_reads_is_delivered_intact() {
    // A 300-byte binary frame: the first read ends inside the extended length, and the second inside the payload.
    let mut frame = vec![0x82, 126];
    frame.extend_from_slice(&300u16.to_be_bytes());
    frame.extend((0..300).map(|i| i as u8));

    let result = receive_chunks(&[&frame[..3], &frame[3..104], &frame[104..]], CloseConnection::No);
    assert_eq!(result.error, None);
    assert!(!result.closed);
    assert_eq!(
        result.messages,
        [Message {
            is_text: false,
            data: frame[4..].to_vec(),
        }]
    );
}

fn part(is_text: bool, data: &[u8]) -> Event {
    Event::MessagePart {
        is_text,
        data: data.to_vec(),
        is_final: false,
    }
}

fn final_part(is_text: bool, data: &[u8]) -> Event {
    Event::MessagePart {
        is_text,
        data: data.to_vec(),
        is_final: true,
    }
}

#[test]
fn a_message_is_reported_in_parts_as_it_arrives() {
    let mut websocket = open_websocket();
    // The header of a 5-byte fragment, its data in two pieces, an empty fragment, a ping, and a last fragment.
    websocket.transport_received(&[0x02, 5]);
    assert_eq!(websocket.poll_event(), None);
    websocket.transport_received(b"ab");
    assert_eq!(websocket.poll_event(), Some(part(false, b"ab")));
    websocket.transport_received(b"cde\x00\x00\x89\x00\x80");
    assert_eq!(websocket.poll_event(), Some(part(false, b"cde")));
    assert_eq!(websocket.poll_event(), None);
    assert_eq!(websocket.take_outgoing_bytes()[0], 0x8a);
    websocket.transport_received(b"\x02fg\x81\x00");
    assert_eq!(websocket.poll_event(), Some(final_part(false, b"fg")));
    assert_eq!(websocket.poll_event(), Some(final_part(true, b"")));

    // The last fragment may be empty.
    websocket.transport_received(b"\x01\x01h\x80\x00");
    assert_eq!(websocket.poll_event(), Some(part(true, b"h")));
    assert_eq!(websocket.poll_event(), Some(final_part(true, b"")));
    assert_eq!(websocket.poll_event(), None);
}

#[test]
fn the_rest_of_a_message_is_dropped_after_our_close_frame() {
    let mut websocket = open_websocket();
    websocket.transport_received(b"\x82\x04ab");
    assert_eq!(websocket.poll_event(), Some(part(false, b"ab")));
    websocket.close(1000, b"");
    websocket.transport_received(b"cd\x81\x01A\x88\x02\x03\xe8");
    websocket.transport_closed();
    let mut result = ReceiveResult::default();
    result.update(&mut websocket);
    assert!(result.messages.is_empty());
    assert!(result.unfinished_message.is_empty());
    assert!(result.closed_cleanly);
}

#[test]
fn text_is_checked_across_the_parts_of_a_message() {
    let text = "a\u{e9}\u{20ac}\u{1f41e}".as_bytes();
    for first_split in 0..=text.len() {
        for second_split in first_split..=text.len() {
            let parts = [
                &text[..first_split],
                &text[first_split..second_split],
                &text[second_split..],
            ];
            let mut fragments = Vec::new();
            for (first_byte, part) in [0x01, 0x00, 0x80].into_iter().zip(parts) {
                fragments.extend_from_slice(&[first_byte, part.len() as u8]);
                fragments.extend_from_slice(part);
            }
            let result = receive_frame(&fragments);
            assert_eq!(result.error, None);
            assert_eq!(result.messages[0].data, text);
        }
    }

    // A message that ends within a character, and a character that the next fragment doesn't go on with.
    for frames in [
        &b"\x81\x02a\xc3"[..],
        b"\x01\x02a\xc3\x80\x00",
        b"\x01\x02a\xc3\x00\x01a",
    ] {
        let result = receive_frame(frames);
        assert!(result.messages.is_empty());
        assert_eq!(result.close_code, CloseStatusCode::InvalidPayload as u16);
        assert!(result.closed);
    }

    // The two halves of a character may be in binary messages of their own.
    let result = receive_frame(b"\x82\x01\xc3\x82\x01\xa9");
    assert_eq!(result.messages.len(), 2);
    assert_eq!(result.error, None);
}

#[test]
fn unexpected_fragments_fail_connection() {
    for frames in [&b"\x80\x01A"[..], b"\x01\x01A\x81\x01B"] {
        assert_protocol_error(&receive_frame(frames));
    }
}

#[test]
fn frame_header_split_after_first_byte_is_delivered_intact() {
    // The first read ends 1 byte into the frame's header.
    let frame = [0x81, 1, b'A'];
    let result = receive_chunks(&[&frame[..1], &frame[1..]], CloseConnection::No);
    assert_eq!(result.error, None);
    assert!(!result.closed);
    assert_eq!(result.messages.len(), 1);

    // The first read holds a whole frame, and 1 byte of the next frame's header.
    let frames = [0x81, 1, b'A', 0x81, 1, b'B'];
    let result = receive_chunks(&[&frames[..4], &frames[4..]], CloseConnection::No);
    assert_eq!(result.error, None);
    assert!(!result.closed);
    assert_eq!(result.messages.len(), 2);
}

#[test]
fn server_closing_connection_closes_websocket() {
    // The server closes the connection without a Close frame.
    let result = receive_chunks(&[], CloseConnection::Yes);
    assert!(result.closed);
    assert!(!result.closed_cleanly);
    assert_eq!(result.error, Some(Error::ServerClosedSocket));
    assert_eq!(result.close_code, CloseStatusCode::AbnormalClosure as u16);

    // The server closes the connection 1 byte into a frame's header.
    let result = receive_chunks(&[&[0x81]], CloseConnection::Yes);
    assert!(result.messages.is_empty());
    assert!(result.closed);
    assert!(!result.closed_cleanly);
    assert_eq!(result.close_code, CloseStatusCode::AbnormalClosure as u16);

    // The server closes the connection after a Close frame.
    let result = receive_chunks(&[&[0x88, 2, 0x03, 0xe8]], CloseConnection::Yes);
    assert!(result.closed);
    assert!(result.closed_cleanly);
    assert_eq!(result.error, None);
    assert_eq!(result.close_code, CloseStatusCode::Normal as u16);
}

#[test]
fn everything_received_at_once_is_read() {
    // Four 60 KiB binary frames that the transport received in one piece.
    const PAYLOAD_SIZE: usize = 60 * 1024;
    let mut frames = Vec::new();
    for _ in 0..4 {
        frames.extend_from_slice(&[0x82, 126]);
        frames.extend_from_slice(&(PAYLOAD_SIZE as u16).to_be_bytes());
        frames.resize(frames.len() + PAYLOAD_SIZE, 0);
    }

    let result = receive_frame(&frames);
    assert_eq!(result.error, None);
    assert!(!result.closed);
    assert_eq!(result.messages.len(), 4);
}

#[test]
fn ping_is_answered_only_while_open() {
    let mut websocket = open_websocket();

    let ping = [0x89, 0];
    websocket.transport_received(&ping);
    assert_eq!(websocket.take_outgoing_bytes(), [0x8a, 0x80, 1, 2, 3, 4]);

    websocket.close(1000, b"");
    assert_eq!(websocket.ready_state(), ReadyState::Closing);
    assert_eq!(websocket.take_outgoing_bytes()[0], 0x88);

    // A ping that arrives before the server's reply to our Close frame.
    websocket.transport_received(&ping);
    assert_eq!(websocket.ready_state(), ReadyState::Closing);
    assert!(!websocket.has_outgoing_bytes());
}

fn ping_with_number(number: u8) -> [u8; 3] {
    [0x89, 1, number]
}

/// The payloads of pongs that have one byte of payload each.
fn numbers_of_pongs(bytes: &[u8]) -> Vec<u8> {
    let (pongs, rest) = bytes.as_chunks::<7>();
    assert!(rest.is_empty());
    pongs
        .iter()
        .map(|pong| {
            assert_eq!(pong[..6], [0x8a, 0x81, 1, 2, 3, 4]);
            pong[6] ^ 1
        })
        .collect()
}

#[test]
fn pings_are_all_answered_while_the_transport_writes_the_pongs() {
    let mut websocket = open_websocket();
    for number in 0..100 {
        websocket.transport_received(&ping_with_number(number));
        let pong = websocket.take_outgoing_bytes();
        assert_eq!(numbers_of_pongs(&pong), [number]);
        websocket.transport_wrote(pong.len());
        assert!(!websocket.has_outgoing_bytes());
    }
}

#[test]
fn only_the_latest_of_the_pings_beyond_the_unwritten_pongs_is_answered() {
    let limit = MAXIMUM_UNWRITTEN_PONGS as u8;
    let mut websocket = open_websocket();
    for number in 0..100 {
        websocket.transport_received(&ping_with_number(number));
    }
    assert_eq!(
        numbers_of_pongs(&websocket.take_outgoing_bytes()),
        (0..limit).collect::<Vec<_>>()
    );

    // Part of a pong makes no room for another one.
    websocket.transport_wrote(6);
    assert!(!websocket.has_outgoing_bytes());
    websocket.transport_wrote(1);
    assert_eq!(numbers_of_pongs(&websocket.take_outgoing_bytes()), [99]);

    websocket.transport_received(&ping_with_number(100));
    assert!(!websocket.has_outgoing_bytes());
    websocket.transport_wrote(7 * MAXIMUM_UNWRITTEN_PONGS);
    assert_eq!(numbers_of_pongs(&websocket.take_outgoing_bytes()), [100]);
}

#[test]
fn a_waiting_ping_is_not_answered_after_a_close_frame() {
    let mut websocket = open_websocket();
    for number in 0..100 {
        websocket.transport_received(&ping_with_number(number));
    }
    websocket.close(1000, b"");
    let unwritten = websocket.take_outgoing_bytes();
    assert_eq!(unwritten[7 * MAXIMUM_UNWRITTEN_PONGS], 0x88);
    websocket.transport_wrote(unwritten.len());
    assert!(!websocket.has_outgoing_bytes());
}

#[test]
fn only_message_bytes_count_as_transmitted() {
    let mut websocket = open_websocket();
    let mut result = ReceiveResult::default();

    // A 5-byte message after a 2-byte header and a 4-byte mask, a 7-byte pong, and a 200-byte message after a 4-byte
    // header and the mask.
    websocket.send(b"hello", true, true);
    websocket.transport_received(&[0x89, 1, b'P']);
    websocket.send(&[b'x'; 200], true, true);

    websocket.transport_wrote(6);
    result.update(&mut websocket);
    assert_eq!(result.transmitted, 0);
    websocket.transport_wrote(3);
    result.update(&mut websocket);
    assert_eq!(result.transmitted, 3);
    websocket.transport_wrote(2 + 7 + 8);
    result.update(&mut websocket);
    assert_eq!(result.transmitted, 5);
    websocket.transport_wrote(150);
    result.update(&mut websocket);
    assert_eq!(result.transmitted, 155);
    websocket.transport_wrote(50);
    result.update(&mut websocket);
    assert_eq!(result.transmitted, 205);
    assert_eq!(result.sent_bytes.len(), 11 + 7 + 208);
}

#[test]
fn a_message_is_sent_in_fragments_with_control_frames_between_them() {
    let mut websocket = open_websocket();
    websocket.send(b"ab", true, false);
    websocket.transport_received(&[0x89, 0]);
    websocket.send(b"", true, false);
    websocket.send(b"c", true, true);
    websocket.send(b"d", false, true);

    let mut frames = Vec::new();
    let mut bytes = &websocket.take_outgoing_bytes()[..];
    while let [first_byte, second_byte, rest @ ..] = bytes {
        let length = usize::from(second_byte & 0x7f);
        frames.push((*first_byte, length));
        bytes = &rest[4 + length..];
    }
    assert_eq!(frames, [(0x01, 2), (0x8a, 0), (0x00, 0), (0x80, 1), (0x82, 1)]);
}

#[test]
fn a_close_that_loses_messages_is_not_clean() {
    for is_written in [false, true] {
        let mut websocket = open_websocket();
        websocket.send(b"message", true, true);
        if is_written {
            let size = websocket.take_outgoing_bytes().len();
            websocket.transport_wrote(size);
        }
        websocket.transport_received(&[0x88, 2, 0x03, 0xe8]);
        websocket.transport_closed();
        let mut result = ReceiveResult::default();
        result.update(&mut websocket);
        assert_eq!(result.close_code, CloseStatusCode::Normal as u16);
        assert_eq!(result.closed_cleanly, is_written);
    }
}

#[test]
fn fragments_take_up_room_until_they_are_written() {
    let mut websocket = open_websocket();
    let mut result = ReceiveResult::default();
    let empty_fragments = MAXIMUM_UNWRITTEN_MESSAGE_SIZE / FRAGMENT_OVERHEAD;
    for _ in 0..empty_fragments {
        assert!(websocket.has_room_for_fragment(0));
        websocket.send(b"", false, true);
    }
    assert!(!websocket.has_room_for_fragment(0));

    // An empty fragment is only its 6-byte header.
    websocket.transport_wrote(5);
    assert!(!websocket.has_room_for_fragment(0));
    websocket.transport_wrote(1);
    assert!(websocket.has_room_for_fragment(0));
    assert!(!websocket.has_room_for_fragment(1));
    result.update(&mut websocket);
    assert_eq!((result.transmitted, result.transmitted_fragments), (0, 1));

    let mut websocket = open_websocket();
    let largest = (MAXIMUM_UNWRITTEN_MESSAGE_SIZE - FRAGMENT_OVERHEAD) as usize;
    assert!(!websocket.has_room_for_fragment(largest + 1));
    assert!(websocket.has_room_for_fragment(largest));
    websocket.send(&vec![0; largest], false, true);
    websocket.transport_wrote(14 + 100);
    assert!(websocket.has_room_for_fragment(100 - FRAGMENT_OVERHEAD as usize));
    assert!(!websocket.has_room_for_fragment(101 - FRAGMENT_OVERHEAD as usize));
}

#[test]
fn oversized_ping_fails_connection() {
    let result = receive_ping(126);
    assert!(result.sent_bytes.is_empty());
    assert_protocol_error(&result);

    let control = receive_ping(125);
    assert!(!control.sent_bytes.is_empty());
    assert_eq!(control.error, None);
    assert!(!control.closed);
}

#[test]
fn masked_server_frame_fails_connection() {
    let result = receive_frame(&[0x81, 0x81, 1, 2, 3, 4, b'A' ^ 1]);
    assert_protocol_error(&result);

    let control = receive_frame(&[0x81, 1, b'A']);
    assert_received_text(&control);
}

#[test]
fn reserved_frame_bit_fails_connection() {
    let result = receive_frame(&[0xc1, 1, b'A']);
    assert_protocol_error(&result);

    let control = receive_frame(&[0x81, 1, b'A']);
    assert_received_text(&control);
}

#[test]
fn frames_after_a_close_frame_are_discarded() {
    // A Close frame with code 1000, a text message, and a Close frame with code 1001.
    let result = receive_chunks(
        &[&[0x88, 2, 0x03, 0xe8, 0x81, 1, b'A', 0x88, 2, 0x03, 0xe9]],
        CloseConnection::Yes,
    );
    assert!(result.messages.is_empty());
    assert!(result.closed);
    assert_eq!(result.close_code, 1000);
}

#[test]
fn invalid_close_reason_fails_connection() {
    let result = receive_frame(&[0x88, 3, 0x03, 0xe8, 0xff]);
    assert_eq!(result.error, Some(Error::ServerClosedSocket));
    assert_eq!(result.close_code, CloseStatusCode::InvalidPayload as u16);
    assert!(result.close_reason.is_empty());

    // The connection drops after the server's Close frame, which makes for a clean close.
    let mut websocket = open_websocket();
    websocket.transport_received(&[0x88, 3, 0x03, 0xe8, b'A']);
    assert_eq!(websocket.ready_state(), ReadyState::Closing);
    websocket.transport_failed();
    let mut control = ReceiveResult::default();
    control.update(&mut websocket);
    assert_eq!(control.error, None);
    assert_eq!(control.close_code, CloseStatusCode::Normal as u16);
    assert_eq!(control.close_reason, b"A");
    assert!(control.closed_cleanly);
}

#[test]
fn nonminimal_frame_length_fails_connection() {
    let result = receive_frame(&[0x81, 127, 0, 0, 0, 0, 0, 0, 0, 1, b'A']);
    assert_protocol_error(&result);

    let control = receive_frame(&[0x81, 1, b'A']);
    assert_received_text(&control);
}

#[test]
fn close_reason_with_lone_surrogate_fails_connection() {
    // ED A0 80 is what U+D800 would come out as, but UTF-8 has no encoding for a surrogate.
    let result = receive_frame(&[0x88, 5, 0x03, 0xe8, 0xed, 0xa0, 0x80]);
    assert_eq!(result.error, Some(Error::ServerClosedSocket));
    assert_eq!(result.close_code, CloseStatusCode::InvalidPayload as u16);
    assert!(result.closed);

    // U+FFFD takes 3 bytes too, and it's valid.
    let control = receive_frame(&[0x88, 5, 0x03, 0xe8, 0xef, 0xbf, 0xbd]);
    assert_eq!(control.error, None);
    assert!(!control.closed);
}

#[test]
fn empty_close_frame_has_no_status_and_is_answered_with_one() {
    let result = receive_chunks(&[&[0x88, 0]], CloseConnection::Yes);
    assert_eq!(result.close_code, CloseStatusCode::NoStatusReceived as u16);
    assert!(result.closed_cleanly);
    assert_eq!(result.error, None);
    // The reply is a masked Close frame without a payload.
    assert_eq!(result.sent_bytes.len(), 6);
    assert_eq!(result.sent_bytes[..2], [0x88, 0x80]);
}

fn connection_for_handshake() -> ConnectionInfo {
    let mut connection = ConnectionInfo::new("example.test:8080", "/chat?room=1");
    connection.origin = b"https://example.test".to_vec();
    connection.protocols = vec![b"chat".to_vec(), b"superchat".to_vec()];
    connection.headers = vec![Header::new("User-Agent", "Ladybird"), Header::new("X-Empty", "")];
    connection
}

#[test]
fn opening_handshake_upgrades_connection() {
    // NB: This is the nonce of the example in section 1.3, and the response below answers it.
    let mut websocket = websocket_with_random_bytes(connection_for_handshake(), b"the sample nonce");
    websocket.transport_connected();
    assert_eq!(websocket.ready_state(), ReadyState::Connecting);
    assert_eq!(websocket.poll_event(), None);
    assert_eq!(
        String::from_utf8(websocket.take_outgoing_bytes()).unwrap(),
        "GET /chat?room=1 HTTP/1.1\r\n\
         Host: example.test:8080\r\n\
         Accept: */*\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Origin: https://example.test\r\n\
         User-Agent: Ladybird\r\n\
         X-Empty:\r\n\
         Sec-WebSocket-Protocol: chat,superchat\r\n\
         \r\n"
    );

    // The response arrives in two pieces, and a frame follows it in the second one.
    let response = b"HTTP/1.1 101 Switching Protocols\r\n\
        upgrade: WebSocket\r\n\
        Connection: keep-alive, Upgrade\r\n\
        Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
        Sec-WebSocket-Protocol: superchat\r\n\
        \r\n\x81\x01A";
    websocket.transport_received(&response[..40]);
    assert_eq!(websocket.poll_event(), None);
    websocket.transport_received(&response[40..]);
    assert_eq!(websocket.poll_event(), Some(Event::Subprotocol(b"superchat".to_vec())));
    assert_eq!(websocket.poll_event(), Some(Event::ReadyStateChange(ReadyState::Open)));
    assert_eq!(websocket.poll_event(), Some(Event::Open));
    assert_eq!(websocket.poll_event(), Some(final_part(true, b"A")));
    assert_eq!(websocket.poll_event(), None);
    assert_eq!(websocket.subprotocol_in_use(), b"superchat");
}

#[test]
fn invalid_opening_handshake_response_fails_connection() {
    const ACCEPT: &str = "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
    let responses: [(&str, &[&str]); 5] = [
        ("200 OK", &[]),
        ("101 Switching Protocols", &["Connection: Upgrade", ACCEPT]),
        ("101 Switching Protocols", &["Upgrade: websocket", ACCEPT]),
        (
            "101 Switching Protocols",
            &[
                "Upgrade: websocket",
                "Connection: Upgrade",
                "Sec-WebSocket-Accept: AAAA",
            ],
        ),
        (
            "101 Switching Protocols",
            &[
                "Upgrade: websocket",
                "Connection: Upgrade",
                ACCEPT,
                "Sec-WebSocket-Protocol: other",
            ],
        ),
    ];
    for (status, headers) in responses {
        let mut response = format!("HTTP/1.1 {status}\r\n");
        for header in headers {
            response.push_str(header);
            response.push_str("\r\n");
        }
        response.push_str("\r\n");

        let mut websocket = websocket_with_random_bytes(connection_for_handshake(), b"the sample nonce");
        websocket.transport_connected();
        websocket.transport_received(response.as_bytes());
        let mut result = ReceiveResult::default();
        result.update(&mut websocket);
        assert_eq!(result.error, Some(Error::ConnectionUpgradeFailed));
        assert_eq!(result.close_code, CloseStatusCode::AbnormalClosure as u16);
        assert!(!result.closed_cleanly);
        assert!(result.closed);
    }
}

#[test]
fn sent_payloads_of_every_length_are_masked_with_the_whole_key() {
    for length in 0..40 {
        let payload: Vec<u8> = (0..length).collect();
        let mut websocket = open_websocket();
        websocket.take_outgoing_bytes();
        websocket.send(&payload, false, true);
        let frame = websocket.take_outgoing_bytes();
        assert_eq!(frame[1] & 0x80, 0x80);
        let (key, masked) = frame[2..].split_at(4);
        let unmasked: Vec<u8> = masked
            .iter()
            .zip(key.iter().cycle())
            .map(|(byte, key)| byte ^ key)
            .collect();
        assert_eq!(unmasked, payload);
    }
}
