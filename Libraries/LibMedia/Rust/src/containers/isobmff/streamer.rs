/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::isobmff::box_types::FourCC;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::limits::MAX_METADATA_STRING_SIZE;
use crate::media_stream::{MediaStreamCursor, StreamInteger};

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

    pub fn read<T: StreamInteger>(&mut self) -> DecoderErrorOr<T> {
        let mut value = [0u8; 8];
        let value = &mut value[..T::SIZE];
        let start = self.stream_cursor.position();
        let count = self.stream_cursor.read_into(value)?;
        if count != T::SIZE {
            let size = self.stream_cursor.size();
            if let Some(size) = size
                && (start as u64 > size || T::SIZE as u64 > size.wrapping_sub(start as u64))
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
        Ok(T::from_big_endian_bytes(value))
    }

    pub fn read_four_cc(&mut self) -> DecoderErrorOr<FourCC> {
        Ok(FourCC::from_value(self.read::<u32>()?))
    }

    pub fn read_fixed_point_16_16(&mut self) -> DecoderErrorOr<f64> {
        Ok(f64::from(self.read::<u32>()?) / 65536.0)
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
