/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::limits::MAX_METADATA_STRING_SIZE;
use crate::media_stream::MediaStreamCursor;
use libipc_rust::wire::Utf8String;

const MATROSKA_TRACE_DEBUG: bool = false;

pub struct Streamer<'a> {
    stream_cursor: &'a mut dyn MediaStreamCursor,
}

impl<'a> Streamer<'a> {
    pub fn new(stream_cursor: &'a mut dyn MediaStreamCursor) -> Self {
        Self { stream_cursor }
    }

    pub fn read_string(&mut self) -> DecoderErrorOr<Utf8String> {
        let string_length = self.read_variable_size_integer()?;
        if string_length > MAX_METADATA_STRING_SIZE as u64 {
            return Err(DecoderError::corrupted("String element is too large"));
        }
        let string_data = self.read_raw_octets(string_length as usize)?;
        if string_data.is_empty() {
            return Ok(Utf8String::default());
        }
        let string_length = string_data
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(string_data.len());
        let string_value = Utf8String::from_bytes(string_data[..string_length].to_vec());
        let Ok(string_value) = string_value else {
            return Err(DecoderError::format(
                DecoderErrorCategory::Invalid,
                format_args!("String is not valid UTF-8"),
            ));
        };
        Ok(string_value)
    }

    pub fn read_octet(&mut self) -> DecoderErrorOr<u8> {
        let mut bytes = [0u8; 1];
        let bytes_read = self.stream_cursor.read_into(&mut bytes)?;
        if bytes_read != 1 {
            return Err(DecoderError::corrupted("Failed to read octet"));
        }
        Ok(bytes[0])
    }

    pub fn read_i16(&mut self) -> DecoderErrorOr<i16> {
        let high_byte = self.read_octet()?;
        let low_byte = self.read_octet()?;
        Ok(((i32::from(high_byte) << 8) | i32::from(low_byte)) as i16)
    }

    pub fn read_element_id(&mut self) -> DecoderErrorOr<u32> {
        let length_byte = self.read_octet()?;
        let length = length_byte.leading_zeros().wrapping_add(1);
        if length > 4 {
            return Err(DecoderError::corrupted("Element ID must be 4 bytes or less"));
        }
        let mut result = u32::from(length_byte);
        let mut bytes_left = length;
        loop {
            bytes_left = bytes_left.wrapping_sub(1);
            if bytes_left == 0 {
                break;
            }
            result <<= 8;
            result |= u32::from(self.read_octet()?);
        }

        Ok(result)
    }

    pub fn read_element_size(&mut self) -> DecoderErrorOr<Option<usize>> {
        let length_byte = self.read_octet()?;
        let length = length_byte.leading_zeros().wrapping_add(1);
        if length > 8 {
            return Err(DecoderError::corrupted("Element Data Size 8 bytes or less"));
        }

        let mut result = usize::from(length_byte);
        let mut bytes_left = length;
        loop {
            bytes_left = bytes_left.wrapping_sub(1);
            if bytes_left == 0 {
                break;
            }
            result <<= 8;
            result |= usize::from(self.read_octet()?);
        }

        let mask = 0xFFFFFFFFFFFFFFFFusize >> 64u32.wrapping_sub(7u32.wrapping_mul(length));
        result &= mask;

        if result == mask {
            return Ok(None);
        }

        Ok(Some(result))
    }

    pub fn read_variable_size_integer(&mut self) -> DecoderErrorOr<u64> {
        let length_byte = self.read_octet()?;
        let length = length_byte.leading_zeros().wrapping_add(1);
        if length > 8 {
            return Err(DecoderError::corrupted("VINT is too large"));
        }

        let mut bytes_left = length;
        let mut result = u64::from(length_byte) & (0xFFu64 >> length);
        loop {
            bytes_left = bytes_left.wrapping_sub(1);
            if bytes_left == 0 {
                break;
            }
            result <<= 8;
            result |= u64::from(self.read_octet()?);
        }
        Ok(result)
    }

    pub fn read_variable_size_signed_integer(&mut self) -> DecoderErrorOr<i64> {
        let length_byte = self.read_octet()?;
        let length = length_byte.leading_zeros().wrapping_add(1);
        if length > 8 {
            return Err(DecoderError::corrupted("VINT is too large"));
        }

        let mut bytes_left = length;
        let mut result = i64::from(length_byte) & (0xFFi64 >> length);
        loop {
            bytes_left = bytes_left.wrapping_sub(1);
            if bytes_left == 0 {
                break;
            }
            result <<= 8;
            result |= i64::from(self.read_octet()?);
        }
        result = result.wrapping_sub((1i64 << length.wrapping_mul(7).wrapping_sub(1)).wrapping_sub(1));
        Ok(result)
    }

    pub fn read_raw_octets(&mut self, num_octets: usize) -> DecoderErrorOr<Box<[u8]>> {
        self.stream_cursor.read_bytes(num_octets)
    }

    pub fn read_and_discard_octets(&mut self, num_octets: usize) -> DecoderErrorOr<()> {
        self.stream_cursor.read_and_discard(num_octets)
    }

    pub fn read_u64(&mut self) -> DecoderErrorOr<u64> {
        let integer_length = self.read_variable_size_integer()?;
        if integer_length == 0 {
            return Ok(0);
        }
        if integer_length > 8 {
            return Err(DecoderError::corrupted("Integer Element is too large"));
        }
        let mut result: u64 = 0;
        for _ in 0..integer_length {
            result <<= 8;
            result |= u64::from(self.read_octet()?);
        }
        Ok(result)
    }

    pub fn read_i64(&mut self) -> DecoderErrorOr<i64> {
        let integer_length = self.read_variable_size_integer()?;
        if integer_length == 0 {
            return Ok(0);
        }
        if integer_length > 8 {
            return Err(DecoderError::corrupted("Signed Integer Element is too large"));
        }
        let mut result: i64 = 0;
        for _ in 0..integer_length {
            result <<= 8;
            result |= i64::from(self.read_octet()?);
        }
        let shift = 64u64.wrapping_sub(integer_length.wrapping_mul(8)) as u32;
        result <<= shift;
        result >>= shift;
        Ok(result)
    }

    pub fn read_float(&mut self) -> DecoderErrorOr<f64> {
        let length = self.read_variable_size_integer()?;
        if length == 0 {
            return Ok(0.0);
        }
        if length != 4 && length != 8 {
            return Err(DecoderError::format(
                DecoderErrorCategory::Invalid,
                format_args!("Float size must be 4 or 8 bytes"),
            ));
        }

        let mut read_data: u64 = 0;
        for _ in 0..length {
            read_data = (read_data << 8u32).wrapping_add(u64::from(self.read_octet()?));
        }
        if length == 4 {
            return Ok(f64::from(f32::from_bits(read_data as u32)));
        }
        Ok(f64::from_bits(read_data))
    }

    pub fn read_unknown_element(&mut self) -> DecoderErrorOr<()> {
        let element_size = self.read_element_size()?;
        let Some(element_size) = element_size else {
            return Err(DecoderError::corrupted(
                "Cannot skip past an element with an unknown size",
            ));
        };
        if MATROSKA_TRACE_DEBUG {
            ak::dbgln!("Skipping unknown element of size {}.", element_size);
        }
        let Some(element_end) = self.position().checked_add(element_size) else {
            return Err(DecoderError::corrupted("Element extends past the representable size"));
        };
        self.seek_to_position(element_end)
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
