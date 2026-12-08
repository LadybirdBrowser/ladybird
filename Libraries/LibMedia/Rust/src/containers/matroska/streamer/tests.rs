/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::{MediaStream, MediaStreamCursorControl, NoMediaStreamCursorControl, StreamSeekMode};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use std::sync::Arc;

type Read = fn(&mut Streamer<'_>) -> DecoderErrorOr<u64>;

struct Case {
    name: String,
    bytes: Vec<u8>,
    read: Read,
    expected: u64,
}

const NO_ELEMENT_SIZE: u64 = u64::MAX;

fn read_element_id(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_element_id().map(u64::from)
}

fn read_element_size(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    Ok(streamer
        .read_element_size()?
        .map_or(NO_ELEMENT_SIZE, |size| size as u64))
}

fn read_variable_size_integer(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_variable_size_integer()
}

fn read_variable_size_signed_integer(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_variable_size_signed_integer().map(|value| value as u64)
}

fn read_i16(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_i16().map(|value| value as u64)
}

fn read_u64(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_u64()
}

fn read_i64(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_i64().map(|value| value as u64)
}

fn read_float(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u64> {
    streamer.read_float().map(f64::to_bits)
}

const TAIL_PATTERNS: [[u8; 7]; 4] = [
    [0x00; 7],
    [0xFF; 7],
    [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD],
    [0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32],
];
const FIRST_OCTET_PATTERNS: [u8; 4] = [0x00, 0xFF, 0x55, 0xAA];

fn big_endian_value(octets: &[u8]) -> u64 {
    octets.iter().fold(0, |value, &octet| (value << 8) | u64::from(octet))
}

// Every variable-length integer of the given lengths, as its octets with the length marker in place.
fn variable_length_integers(lengths: std::ops::RangeInclusive<usize>) -> Vec<Vec<u8>> {
    let mut integers = Vec::new();
    for length in lengths {
        for first_octet_pattern in FIRST_OCTET_PATTERNS {
            for tail_pattern in TAIL_PATTERNS {
                let marker = 0x80u8 >> (length - 1);
                let mut octets = vec![marker | (first_octet_pattern & (marker - 1))];
                octets.extend_from_slice(&tail_pattern[..length - 1]);
                integers.push(octets);
            }
        }
    }
    integers
}

fn value_bits_of_variable_length_integer(octets: &[u8]) -> u64 {
    let bit_count = 7 * octets.len();
    big_endian_value(octets) & (u64::MAX >> (64 - bit_count))
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();

    for octets in variable_length_integers(1..=4) {
        cases.push(Case {
            name: format!("element ID {octets:02x?}"),
            expected: big_endian_value(&octets),
            bytes: octets,
            read: read_element_id,
        });
    }

    for octets in variable_length_integers(1..=8) {
        let bit_count = 7 * octets.len();
        let value = value_bits_of_variable_length_integer(&octets);
        let unknown_size = u64::MAX >> (64 - bit_count);

        cases.push(Case {
            name: format!("element size {octets:02x?}"),
            expected: if value == unknown_size { NO_ELEMENT_SIZE } else { value },
            bytes: octets.clone(),
            read: read_element_size,
        });
        cases.push(Case {
            name: format!("variable-size integer {octets:02x?}"),
            expected: value,
            bytes: octets.clone(),
            read: read_variable_size_integer,
        });
        cases.push(Case {
            name: format!("variable-size signed integer {octets:02x?}"),
            expected: (value as i64).wrapping_sub((1i64 << (bit_count - 1)) - 1) as u64,
            bytes: octets,
            read: read_variable_size_signed_integer,
        });
    }

    for tail_pattern in TAIL_PATTERNS {
        cases.push(Case {
            name: format!("i16 {:02x?}", &tail_pattern[..2]),
            expected: i64::from(big_endian_value(&tail_pattern[..2]) as u16 as i16) as u64,
            bytes: tail_pattern[..2].to_vec(),
            read: read_i16,
        });
    }

    for length in 0..=8usize {
        for tail_pattern in TAIL_PATTERNS {
            for first_octet in FIRST_OCTET_PATTERNS {
                let mut octets = Vec::new();
                if length > 0 {
                    octets.push(first_octet);
                    octets.extend_from_slice(&tail_pattern[..length - 1]);
                }
                let value = big_endian_value(&octets);
                let mut bytes = vec![0x80 | length as u8];
                bytes.extend_from_slice(&octets);

                cases.push(Case {
                    name: format!("u64 {octets:02x?}"),
                    expected: value,
                    bytes: bytes.clone(),
                    read: read_u64,
                });

                let unused_bit_count = 64 - 8 * length as u32;
                let sign_extended_value = if length == 0 {
                    0
                } else {
                    ((value << unused_bit_count) as i64) >> unused_bit_count
                };
                cases.push(Case {
                    name: format!("i64 {octets:02x?}"),
                    expected: sign_extended_value as u64,
                    bytes: bytes.clone(),
                    read: read_i64,
                });

                let float_value = match length {
                    0 => Some(0.0),
                    4 => Some(f64::from(f32::from_bits(value as u32))),
                    8 => Some(f64::from_bits(value)),
                    _ => None,
                };
                if let Some(float_value) = float_value {
                    cases.push(Case {
                        name: format!("float {octets:02x?}"),
                        expected: float_value.to_bits(),
                        bytes,
                        read: read_float,
                    });
                }
            }
        }
    }

    cases
}

// Hands out a limited number of bytes for each read, and no bytes at all once it has run out.
struct ShortReadCursor<'a> {
    bytes: ReadonlyBytesCursor<'a>,
    size: usize,
    longest_read: usize,
    read_count: usize,
}

impl<'a> ShortReadCursor<'a> {
    fn new(data: &'a [u8], longest_read: usize) -> Self {
        Self {
            bytes: ReadonlyBytesCursor::new(data),
            size: data.len(),
            longest_read,
            read_count: 0,
        }
    }
}

impl MediaStreamCursor for ShortReadCursor<'_> {
    fn set_is_blocking(&mut self, _: bool) {}

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()> {
        self.bytes.seek(offset, mode)
    }

    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        self.read_count += 1;
        let size = bytes
            .len()
            .min(self.longest_read)
            .min(self.size - self.bytes.position());
        if size == 0 {
            return Ok(0);
        }
        self.bytes.read_into(&mut bytes[..size])
    }

    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        self.bytes.read_bytes(size)
    }

    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()> {
        self.bytes.read_and_discard(size)
    }

    fn position(&self) -> usize {
        self.bytes.position()
    }

    fn size(&self) -> Option<u64> {
        Some(self.size as u64)
    }

    fn blocking_size(&self) -> usize {
        self.size
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl> {
        Arc::new(NoMediaStreamCursorControl)
    }
}

// A description without the source location that some categories of error put in front of it.
fn description_of(error: &DecoderError) -> &str {
    let description = error.description();
    description
        .split_once("]: ")
        .map_or(description, |(_, description)| description)
}

fn assert_failure(
    case: &Case,
    result: DecoderErrorOr<u64>,
    category: DecoderErrorCategory,
    description: &str,
    position: usize,
    expected_position: usize,
) {
    let error = result.expect_err(&case.name);
    assert_eq!(error.category(), category, "{}", case.name);
    assert_eq!(description_of(&error), description, "{}", case.name);
    assert_eq!(position, expected_position, "{}", case.name);
}

#[test]
fn integers_of_every_length_are_read_whole() {
    for case in cases() {
        let mut cursor = ReadonlyBytesCursor::new(&case.bytes);
        let result = (case.read)(&mut Streamer::new(&mut cursor));
        assert_eq!(result.expect(&case.name), case.expected, "{}", case.name);
        assert_eq!(cursor.position(), case.bytes.len(), "{}", case.name);
    }
}

#[test]
fn integers_are_assembled_from_reads_that_come_up_short() {
    for case in cases() {
        for longest_read in 1..=3 {
            let mut cursor = ShortReadCursor::new(&case.bytes, longest_read);
            let result = (case.read)(&mut Streamer::new(&mut cursor));
            assert_eq!(result.expect(&case.name), case.expected, "{}", case.name);
            assert_eq!(cursor.position(), case.bytes.len(), "{}", case.name);
        }
    }
}

#[test]
fn the_octets_after_an_integers_first_are_read_at_once() {
    let read_count = |bytes: &[u8], read: Read| {
        let mut cursor = ShortReadCursor::new(bytes, usize::MAX);
        read(&mut Streamer::new(&mut cursor)).unwrap();
        cursor.read_count
    };

    assert_eq!(read_count(&[0x1A, 0x45, 0xDF, 0xA3], read_element_id), 2);
    assert_eq!(read_count(&[0x01, 1, 2, 3, 4, 5, 6, 7], read_element_size), 2);
    assert_eq!(read_count(&[0x01, 1, 2, 3, 4, 5, 6, 7], read_variable_size_integer), 2);
    assert_eq!(
        read_count(&[0x01, 1, 2, 3, 4, 5, 6, 7], read_variable_size_signed_integer),
        2
    );
    assert_eq!(read_count(&[0x81], read_variable_size_integer), 1);
    assert_eq!(read_count(&[1, 2], read_i16), 1);
    assert_eq!(read_count(&[0x88, 1, 2, 3, 4, 5, 6, 7, 8], read_u64), 2);
    assert_eq!(read_count(&[0x88, 1, 2, 3, 4, 5, 6, 7, 8], read_i64), 2);
    assert_eq!(read_count(&[0x88, 1, 2, 3, 4, 5, 6, 7, 8], read_float), 2);
}

#[test]
fn integers_cut_short_at_any_octet_fail_at_the_end_of_a_buffer() {
    for case in cases() {
        for size in 0..case.bytes.len() {
            let mut cursor = ReadonlyBytesCursor::new(&case.bytes[..size]);
            let result = (case.read)(&mut Streamer::new(&mut cursor));
            assert_failure(
                &case,
                result,
                DecoderErrorCategory::EndOfStream,
                "End of buffer",
                cursor.position(),
                size,
            );
        }
    }
}

#[test]
fn integers_cut_short_at_any_octet_fail_when_a_read_yields_nothing() {
    for case in cases() {
        for size in 0..case.bytes.len() {
            for longest_read in [1, 3, usize::MAX] {
                let mut cursor = ShortReadCursor::new(&case.bytes[..size], longest_read);
                let result = (case.read)(&mut Streamer::new(&mut cursor));
                assert_failure(
                    &case,
                    result,
                    DecoderErrorCategory::Corrupted,
                    "Failed to read octet",
                    cursor.position(),
                    size,
                );
            }
        }
    }
}

#[test]
fn integers_cut_short_at_any_octet_fail_on_a_stream_that_does_not_wait() {
    for case in cases() {
        for size in 0..case.bytes.len() {
            let stream = IncrementallyPopulatedStream::create_empty();
            if size > 0 {
                stream.add_chunk_at(0, &case.bytes[..size]);
            }
            let mut cursor = stream.create_cursor();
            cursor.set_is_blocking(false);

            let result = (case.read)(&mut Streamer::new(&mut *cursor));
            assert_failure(
                &case,
                result,
                DecoderErrorCategory::Corrupted,
                "Failed to read octet",
                cursor.position(),
                size,
            );

            stream.add_chunk_at(size as u64, &case.bytes[size..]);
            cursor.seek_to_position(0).unwrap();
            let result = (case.read)(&mut Streamer::new(&mut *cursor));
            assert_eq!(result.expect(&case.name), case.expected, "{}", case.name);
            assert_eq!(cursor.position(), case.bytes.len(), "{}", case.name);
        }
    }
}

#[test]
fn integers_cut_short_at_any_octet_fail_at_the_end_of_a_closed_stream() {
    for case in cases() {
        for size in 1..case.bytes.len() {
            let stream = IncrementallyPopulatedStream::create_from_data(&case.bytes[..size]);
            for is_blocking in [true, false] {
                let mut cursor = stream.create_cursor();
                cursor.set_is_blocking(is_blocking);
                let result = (case.read)(&mut Streamer::new(&mut *cursor));
                assert_failure(
                    &case,
                    result,
                    DecoderErrorCategory::EndOfStream,
                    "Blocking read reached end of stream",
                    cursor.position(),
                    size,
                );
            }
        }
    }
}

#[test]
fn integers_whose_first_octet_gives_no_valid_length_are_rejected() {
    let rejected: [(&[u8], Read, &str); 8] = [
        (&[0x08], read_element_id, "Element ID must be 4 bytes or less"),
        (&[0x00], read_element_id, "Element ID must be 4 bytes or less"),
        (&[0x00], read_element_size, "Element Data Size 8 bytes or less"),
        (&[0x00], read_variable_size_integer, "VINT is too large"),
        (&[0x00], read_variable_size_signed_integer, "VINT is too large"),
        (&[0x89], read_u64, "Integer Element is too large"),
        (&[0x89], read_i64, "Signed Integer Element is too large"),
        (&[0x83], read_float, "Float size must be 4 or 8 bytes"),
    ];
    for (bytes, read, description) in rejected {
        let mut data = bytes.to_vec();
        data.extend_from_slice(&[0xFF; 9]);
        let mut cursor = ReadonlyBytesCursor::new(&data);
        let error = read(&mut Streamer::new(&mut cursor)).unwrap_err();
        assert_eq!(description_of(&error), description);
        assert_eq!(cursor.position(), 1);
    }
}
