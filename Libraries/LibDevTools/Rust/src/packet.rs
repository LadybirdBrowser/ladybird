/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Packets on a stream of bytes, such as a socket, each of which has its length in front.
//! <https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#packets>

use ak::parse_ascii_digits;

/// How many bytes a session takes and gives.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most that one packet from a client may have.
    pub incoming_packet_size: usize,
    /// The most that one packet to a client may have.
    pub outgoing_packet_size: usize,
    /// The most that a client may have been sent without having received it.
    pub unacknowledged_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            incoming_packet_size: 16 * 1024 * 1024,
            outgoing_packet_size: 64 * 1024 * 1024,
            unacknowledged_size: 128 * 1024 * 1024,
        }
    }
}

const MAXIMUM_LENGTH_DIGITS: usize = 20;

/// What a client sent is not a packet, or is too large for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPacket;

/// The packet as it goes on a stream.
pub fn frame(packet: &str) -> String {
    format!("{}:{packet}", packet.len())
}

/// Finds the packets in the bytes of a stream.
pub struct PacketReader {
    maximum_packet_size: usize,
    bytes: Vec<u8>,
    /// How much of `bytes` was given out already.
    consumed: usize,
}

impl PacketReader {
    pub fn new(limits: Limits) -> Self {
        Self {
            maximum_packet_size: limits.incoming_packet_size,
            bytes: Vec::new(),
            consumed: 0,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.drain(..self.consumed);
        self.consumed = 0;
        self.bytes.extend_from_slice(bytes);
    }

    /// The next packet, if all of it has come. Nothing can be read after an invalid packet.
    pub fn next_packet(&mut self) -> Result<Option<String>, InvalidPacket> {
        let bytes = self.bytes.get(self.consumed..).unwrap_or_default();
        let Some(colon) = bytes
            .iter()
            .take(MAXIMUM_LENGTH_DIGITS + 1)
            .position(|byte| *byte == b':')
        else {
            return if bytes.len() > MAXIMUM_LENGTH_DIGITS {
                Err(InvalidPacket)
            } else {
                Ok(None)
            };
        };
        let (length, packet) = bytes.split_at(colon);
        let length = parse_ascii_digits::<usize>(length, 10).ok_or(InvalidPacket)?;
        if length > self.maximum_packet_size {
            return Err(InvalidPacket);
        }
        let Some(packet) = packet.get(1..=length) else {
            return Ok(None);
        };
        let packet = std::str::from_utf8(packet).map_err(|_| InvalidPacket)?.to_owned();
        self.consumed += colon + 1 + length;
        Ok(Some(packet))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_come_in_any_pieces() {
        let stream = frame("{\"a\":1}") + &frame("") + &frame("\u{e9}");
        for piece_size in 1..stream.len() {
            let mut reader = PacketReader::new(Limits::default());
            let mut packets = Vec::new();
            for piece in stream.as_bytes().chunks(piece_size) {
                reader.push(piece);
                while let Some(packet) = reader.next_packet().unwrap() {
                    packets.push(packet);
                }
            }
            assert_eq!(packets, ["{\"a\":1}", "", "\u{e9}"]);
        }
    }

    #[test]
    fn invalid_packets_are_refused() {
        let read = |bytes: &[u8]| {
            let mut reader = PacketReader::new(Limits::default());
            reader.push(bytes);
            reader.next_packet()
        };
        assert_eq!(read(b"GET / HTTP/1.1"), Ok(None));
        assert_eq!(read(b"GET / HTTP/1.1\r\nHost: a"), Err(InvalidPacket));
        assert_eq!(read(b":{}"), Err(InvalidPacket));
        assert_eq!(read(b"-1:{}"), Err(InvalidPacket));
        assert_eq!(read(b"18446744073709551615:{}"), Err(InvalidPacket));
        assert_eq!(read(b"99999999999999999999:{}"), Err(InvalidPacket));
        assert_eq!(read(b"16777217:"), Err(InvalidPacket));
        assert_eq!(read(b"16777216:"), Ok(None));
        assert_eq!(read(b"2:\xff\xff"), Err(InvalidPacket));
        assert_eq!(read(b""), Ok(None));
    }
}
