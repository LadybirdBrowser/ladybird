/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::isobmff::box_types::FourCC;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::limits::MAX_METADATA_STRING_SIZE;
use crate::media_stream::MediaStreamCursor;

fn string_from_utf8_with_replacement_character_dropping_byte_order_mark(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

pub struct Streamer<'a> {
    stream_cursor: &'a mut dyn MediaStreamCursor,
}

impl<'a> Streamer<'a> {
    pub fn new(stream_cursor: &'a mut dyn MediaStreamCursor) -> Self {
        Self { stream_cursor }
    }

    fn read_array<const N: usize>(&mut self) -> DecoderErrorOr<[u8; N]> {
        let mut value = [0u8; N];
        let start = self.stream_cursor.position();
        let count = self.stream_cursor.read_into(&mut value)?;
        if count != N {
            let size = self.stream_cursor.size();
            if let Some(size) = size
                && (start as u64 > size || N as u64 > size.wrapping_sub(start as u64))
            {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "Unexpected end of ISO BMFF stream",
                ));
            }
            // Non-blocking cursors return short reads when a range has not arrived (or was evicted).
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "ISO BMFF data is not available yet",
            ));
        }
        Ok(value)
    }

    pub fn read_u8(&mut self) -> DecoderErrorOr<u8> {
        self.read_array().map(u8::from_be_bytes)
    }

    pub fn read_u16(&mut self) -> DecoderErrorOr<u16> {
        self.read_array().map(u16::from_be_bytes)
    }

    pub fn read_u32(&mut self) -> DecoderErrorOr<u32> {
        self.read_array().map(u32::from_be_bytes)
    }

    pub fn read_u64(&mut self) -> DecoderErrorOr<u64> {
        self.read_array().map(u64::from_be_bytes)
    }

    pub fn read_i16(&mut self) -> DecoderErrorOr<i16> {
        self.read_array().map(i16::from_be_bytes)
    }

    pub fn read_i32(&mut self) -> DecoderErrorOr<i32> {
        self.read_array().map(i32::from_be_bytes)
    }

    pub fn read_i64(&mut self) -> DecoderErrorOr<i64> {
        self.read_array().map(i64::from_be_bytes)
    }

    pub fn read_four_cc(&mut self) -> DecoderErrorOr<FourCC> {
        Ok(FourCC::from_value(self.read_u32()?))
    }

    pub fn read_fixed_point_16_16(&mut self) -> DecoderErrorOr<f64> {
        Ok(f64::from(self.read_u32()?) / 65536.0)
    }

    pub fn read_null_terminated_string(&mut self, maximum_size: usize) -> DecoderErrorOr<String> {
        if maximum_size == 0 {
            return Ok(String::new());
        }
        if maximum_size > MAX_METADATA_STRING_SIZE {
            return Err(DecoderError::corrupted("String is too large"));
        }
        let bytes = self.read_bytes(maximum_size)?;
        let mut length = maximum_size;
        for (i, byte) in bytes.iter().enumerate() {
            if *byte == 0 {
                length = i;
                break;
            }
        }
        // Files in the wild hold names in legacy encodings, and a name is only metadata, so it must not fail the file.
        Ok(string_from_utf8_with_replacement_character_dropping_byte_order_mark(
            &bytes[..length],
        ))
    }

    pub fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        self.stream_cursor.read_bytes(size)
    }

    pub fn skip(&mut self, size: usize) -> DecoderErrorOr<()> {
        if size > i64::MAX as usize {
            return Err(DecoderError::corrupted("Cannot skip past the end of the stream"));
        }
        self.stream_cursor.skip(size as i64)
    }

    pub fn position(&self) -> usize {
        self.stream_cursor.position()
    }

    pub fn seek_to_position(&mut self, position: usize) -> DecoderErrorOr<()> {
        self.stream_cursor.seek_to_position(position)
    }

    pub fn cursor(&mut self) -> &mut dyn MediaStreamCursor {
        self.stream_cursor
    }
}
