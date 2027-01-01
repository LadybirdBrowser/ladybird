/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The bytes of values. Integers are in LEB128, seven bits in each byte and the lowest first, as most of them are
//! small. Everything else is in the byte order of the computer, as no other one reads the file.

use ak::{Utf16String, Utf16StringUnits};

use crate::Refusal;

#[derive(Default)]
pub struct ByteWriter {
    pub bytes: Vec<u8>,
}

/// How many bytes the code units take in a file.
pub fn size_of_text(text: Utf16StringUnits<'_>) -> usize {
    match text {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => size_of_val(units),
        Utf16StringUnits::Utf16(units) => size_of_val(units),
    }
}

impl ByteWriter {
    #[inline]
    pub fn byte(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub fn boolean(&mut self, value: bool) {
        self.byte(u8::from(value));
    }

    pub fn unsigned(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.byte(value as u8 | 0x80);
            value >>= 7;
        }
        self.byte(value as u8);
    }

    /// The sign goes into the lowest bit, so that small negative numbers are short as well.
    pub fn signed(&mut self, value: i64) {
        self.unsigned(((value << 1) ^ (value >> 63)) as u64);
    }

    pub fn double(&mut self, value: f64) {
        self.bytes.extend_from_slice(&value.to_ne_bytes());
    }

    pub fn length_and_bytes(&mut self, bytes: &[u8]) {
        self.unsigned(bytes.len() as u64);
        self.bytes.extend_from_slice(bytes);
    }

    pub fn name(&mut self, name: &str) {
        self.length_and_bytes(name.as_bytes());
    }

    /// The lowest bit of the length says whether a code unit takes two bytes.
    pub fn text(&mut self, text: Utf16StringUnits<'_>) {
        let length = (text.len() as u64) << 1;
        match text {
            Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                self.unsigned(length);
                self.bytes.extend_from_slice(units);
            }
            Utf16StringUnits::Utf16(units) => {
                self.unsigned(length | 1);
                self.bytes.extend(units.iter().copied().flat_map(u16::to_ne_bytes));
            }
        }
    }
}

/// The text of a file, still in its bytes.
pub(crate) enum TextBytes<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [[u8; 2]]),
}

/// What is left to read of a part of a file. A file may be damaged, so nothing is allocated for a length in it before
/// that many bytes are known to be there.
#[derive(Clone, Copy, Default)]
pub struct ByteReader<'a> {
    rest: &'a [u8],
}

impl<'a> ByteReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    pub fn is_at_end(&self) -> bool {
        self.rest.is_empty()
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Refusal> {
        let (taken, rest) = self.rest.split_at_checked(length).ok_or_else(Refusal::truncated)?;
        self.rest = rest;
        Ok(taken)
    }

    #[inline]
    pub fn byte(&mut self) -> Result<u8, Refusal> {
        let (&byte, rest) = self.rest.split_first().ok_or_else(Refusal::truncated)?;
        self.rest = rest;
        Ok(byte)
    }

    pub fn boolean(&mut self) -> Result<bool, Refusal> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Refusal::damaged("a flag is neither true nor false")),
        }
    }

    pub fn unsigned(&mut self) -> Result<u64, Refusal> {
        let mut value = 0;
        for shift in (0..u64::BITS).step_by(7) {
            let byte = self.byte()?;
            let bits = u64::from(byte & 0x7f);
            if bits << shift >> shift != bits {
                break;
            }
            value |= bits << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(Refusal::damaged("a number is too large"))
    }

    pub fn signed(&mut self) -> Result<i64, Refusal> {
        let value = self.unsigned()?;
        Ok((value >> 1) as i64 ^ -((value & 1) as i64))
    }

    /// A number that says which one of some things it is.
    pub fn index(&mut self) -> Result<u32, Refusal> {
        u32::try_from(self.unsigned()?).map_err(|_| Refusal::damaged("an index is too large"))
    }

    /// How many things follow, each of which takes a byte or more. So a damaged file can't ask for more memory than
    /// what there are bytes for.
    pub fn count(&mut self) -> Result<usize, Refusal> {
        usize::try_from(self.unsigned()?)
            .ok()
            .filter(|&count| count <= self.remaining())
            .ok_or_else(Refusal::truncated)
    }

    pub fn double(&mut self) -> Result<f64, Refusal> {
        let (&bytes, rest) = self.rest.split_first_chunk().ok_or_else(Refusal::truncated)?;
        self.rest = rest;
        Ok(f64::from_ne_bytes(bytes))
    }

    pub fn length_and_bytes(&mut self) -> Result<&'a [u8], Refusal> {
        let length = self.count()?;
        self.take(length)
    }

    pub fn name(&mut self) -> Result<&'a str, Refusal> {
        core::str::from_utf8(self.length_and_bytes()?).map_err(|_| Refusal::damaged("a name is not UTF-8"))
    }

    pub fn text(&mut self) -> Result<Utf16String, Refusal> {
        Ok(match self.text_bytes()? {
            TextBytes::Latin1(units) => Utf16String::from_latin1(units),
            TextBytes::Utf16(units) => Utf16String::from_utf16_ne_bytes(units),
        })
    }

    pub(crate) fn text_bytes(&mut self) -> Result<TextBytes<'a>, Refusal> {
        let header = self.unsigned()?;
        let length = usize::try_from(header >> 1).map_err(|_| Refusal::truncated())?;
        if length > ak::MAX_LENGTH_IN_CODE_UNITS {
            return Err(Refusal::damaged("a string is longer than strings can be"));
        }
        if header & 1 == 0 {
            return Ok(TextBytes::Latin1(self.take(length)?));
        }
        let (units, _) = self.take(length * 2)?.as_chunks();
        Ok(TextBytes::Utf16(units))
    }
}

#[cfg(test)]
mod tests;
