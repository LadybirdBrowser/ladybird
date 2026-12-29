/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Base64 for AK byte slices and strings. simdutf accepts both storage widths directly.

use crate::{
    CONTAINS_NON_ASCII, MAX_LENGTH_IN_CODE_UNITS, Utf16String, Utf16StringDataHeader, Utf16StringUnits, Utf16View,
    is_ascii, utf16_storage::StorageKind,
};
use core::mem::MaybeUninit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub enum Alphabet {
    Standard,
    Url,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub enum LastChunkHandling {
    Loose,
    Strict,
    StopBeforePartial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    ExtraBits,
    InputRemainder,
    InvalidCharacter,
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(match self {
            Self::ExtraBits => "Extra bits found at end of chunk",
            Self::InputRemainder => "Invalid trailing data",
            Self::InvalidCharacter => "Invalid base64 character",
        })
    }
}

impl std::error::Error for DecodeError {}

pub struct DecodeProgress {
    pub read: usize,
    pub written: usize,
    pub error: Option<DecodeError>,
}

// simdutf_c.h
#[repr(C)]
struct SimdutfResult {
    error: i32,
    count: usize,
}

unsafe extern "C" {
    fn simdutf_base64_valid_utf16(input: u16, alphabet: Alphabet) -> bool;
    fn simdutf_binary_to_base64(input: *const u8, len: usize, output: *mut MaybeUninit<u8>, options: u32) -> usize;
    fn simdutf_convert_utf16_to_latin1(input: *const u16, len: usize, output: *mut MaybeUninit<u8>) -> usize;
    fn simdutf_base64_to_binary_safe(
        input: *const u8,
        len: usize,
        output: *mut MaybeUninit<u8>,
        written: &mut usize,
        alphabet: Alphabet,
        handling: LastChunkHandling,
        decode_up_to_bad_char: bool,
    ) -> SimdutfResult;
    fn simdutf_base64_to_binary_safe_utf16(
        input: *const u16,
        len: usize,
        output: *mut MaybeUninit<u8>,
        written: &mut usize,
        alphabet: Alphabet,
        handling: LastChunkHandling,
        decode_up_to_bad_char: bool,
    ) -> SimdutfResult;
}

pub fn encoded_length(byte_count: usize, omit_padding: bool) -> Option<usize> {
    let tail = match byte_count % 3 {
        0 => 0,
        rest if omit_padding => rest + 1,
        _ => 4,
    };
    (byte_count / 3).checked_mul(4)?.checked_add(tail)
}

/// Writes exactly the requested number of ASCII bytes into the destination.
pub fn encode_into(input: &[u8], output: &mut [MaybeUninit<u8>], alphabet: Alphabet, omit_padding: bool) {
    assert_eq!(output.len(), encoded_length(input.len(), omit_padding).unwrap());
    let options = match (alphabet, omit_padding) {
        (Alphabet::Standard, false) => 0,
        (Alphabet::Url, true) => 1,
        (Alphabet::Standard, true) => 2,
        (Alphabet::Url, false) => 3,
    };
    // SAFETY: The slices are disjoint and the destination has exactly the required size.
    let written = unsafe { simdutf_binary_to_base64(input.as_ptr(), input.len(), output.as_mut_ptr(), options) };
    assert_eq!(written, output.len());
}

fn encode_wide_latin1(
    input: &[u16],
    output: &mut [MaybeUninit<u8>],
    alphabet: Alphabet,
    omit_padding: bool,
) -> Option<()> {
    // NB: Only btoa can have a wide input. Narrow whole triples on the stack so only the last chunk needs padding.
    let mut buffer = [MaybeUninit::uninit(); 3072];
    for (units, output) in input.chunks(buffer.len()).zip(output.chunks_mut(4096)) {
        // SAFETY: Each input code unit produces at most one byte.
        if unsafe { simdutf_convert_utf16_to_latin1(units.as_ptr(), units.len(), buffer.as_mut_ptr()) } != units.len() {
            return None;
        }
        // SAFETY: Conversion initialized one byte per code unit.
        encode_into(
            unsafe { buffer[..units.len()].assume_init_ref() },
            output,
            alphabet,
            omit_padding,
        );
    }
    Some(())
}

pub fn encode_to_string(input: &[u8], alphabet: Alphabet, omit_padding: bool) -> String {
    let mut output = String::new();
    append_to_string(&mut output, input, alphabet, omit_padding);
    output
}

pub fn append_to_string(output: &mut String, input: &[u8], alphabet: Alphabet, omit_padding: bool) {
    let length = encoded_length(input.len(), omit_padding).unwrap();
    output.reserve(length);
    // SAFETY: The encoder initializes exactly length additional bytes with ASCII, preserving UTF-8.
    unsafe {
        let bytes = output.as_mut_vec();
        encode_into(input, &mut bytes.spare_capacity_mut()[..length], alphabet, omit_padding);
        bytes.set_len(bytes.len() + length);
    }
}

/// Exact for valid input without whitespace.
pub fn decoded_capacity(input: Utf16View<'_>) -> usize {
    let length = input.len();
    let full = length / 4 * 3;
    match length % 4 {
        0 if length > 0 && input.unit(length - 1) == b'=' as u16 => {
            full - 1 - usize::from(input.unit(length - 2) == b'=' as u16)
        }
        0 => full,
        1 | 2 => full + 1,
        _ => full + 2,
    }
}

pub fn decode(input: Utf16View<'_>, alphabet: Alphabet, handling: LastChunkHandling) -> Result<Vec<u8>, DecodeError> {
    let mut bytes = Vec::with_capacity(decoded_capacity(input));
    let result = decode_into(input, bytes.spare_capacity_mut(), alphabet, handling);
    if let Some(error) = result.error {
        return Err(error);
    }
    // SAFETY: The decoder initialized the first written bytes.
    unsafe { bytes.set_len(result.written) };
    Ok(bytes)
}

// https://tc39.es/ecma262/#sec-frombase64
/// Decode complete chunks, including the valid prefix before a syntax error.
pub fn decode_into(
    input: Utf16View<'_>,
    output: &mut [MaybeUninit<u8>],
    alphabet: Alphabet,
    handling: LastChunkHandling,
) -> DecodeProgress {
    if output.is_empty() {
        return DecodeProgress {
            read: 0,
            written: 0,
            error: None,
        };
    }
    let mut written = output.len();
    // SAFETY: The input and destination are disjoint, and the in/out count bounds the writes.
    let result = unsafe {
        match input {
            Utf16View::Latin1(bytes) => simdutf_base64_to_binary_safe(
                bytes.as_ptr(),
                bytes.len(),
                output.as_mut_ptr(),
                &mut written,
                alphabet,
                handling,
                true,
            ),
            Utf16View::Utf16(units) => simdutf_base64_to_binary_safe_utf16(
                units.as_ptr(),
                units.len(),
                output.as_mut_ptr(),
                &mut written,
                alphabet,
                handling,
                true,
            ),
        }
    };
    let mut read = result.count;
    let mut error = match result.error {
        0 | 10 => None, // SUCCESS or OUTPUT_BUFFER_TOO_SMALL
        8 => Some(DecodeError::InputRemainder),
        9 => Some(DecodeError::ExtraBits),
        _ => Some(DecodeError::InvalidCharacter),
    };
    // NB: simdutf can inspect the next chunk before reporting a full destination.
    //     Only an error at the limit needs a second look at the input.
    let remaining = output.len() - written;
    let whitespace = |unit: u16| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_whitespace());
    if error.is_some() && remaining < 3 && written.is_multiple_of(3) {
        let mut symbols = input.code_units().enumerate().filter(|&(_, unit)| !whitespace(unit));
        read = if written == 0 {
            0
        } else {
            symbols.nth(written / 3 * 4 - 1).unwrap().0 + 1
        };
        // If remaining = 1 and chunkLength = 2, or if remaining = 2 and chunkLength = 3, then
        //     Return the Record { [[Read]]: read, [[Bytes]]: bytes, [[Error]]: none }.
        // SAFETY: The predicate accepts every code unit.
        if remaining == 0
            || (0..remaining + 2).all(|_| {
                symbols
                    .next()
                    .is_some_and(|(_, unit)| unsafe { simdutf_base64_valid_utf16(unit, alphabet) })
            })
        {
            error = None;
        }
    } else if remaining == 0 && written.is_multiple_of(3) {
        // NB: The last full chunk consumes no trailing whitespace.
        while read > 0 && whitespace(input.unit(read - 1)) {
            read -= 1;
        }
    }
    DecodeProgress { read, written, error }
}

/// Encode straight into the one-byte storage of an AK string.
pub fn encode(input: &[u8], alphabet: Alphabet, omit_padding: bool) -> Utf16String {
    encode_string(
        "",
        Utf16View::Latin1(input),
        "",
        alphabet,
        omit_padding,
        MAX_LENGTH_IN_CODE_UNITS,
    )
    .expect("Base64 output fits in a string")
}

/// HTML's btoa accepts one byte per code unit, including U+0080..U+00FF.
pub fn encode_latin1(input: &Utf16String) -> Option<Utf16String> {
    encode_string(
        "",
        input.as_units().into(),
        "",
        Alphabet::Standard,
        false,
        MAX_LENGTH_IN_CODE_UNITS,
    )
}

/// Include the surrounding ASCII text, e.g. a data URL prefix, in the same allocation.
pub fn encode_with_affixes(prefix: &str, input: &[u8], suffix: &str, max_length: usize) -> Option<Utf16String> {
    encode_string(
        prefix,
        Utf16View::Latin1(input),
        suffix,
        Alphabet::Standard,
        false,
        max_length,
    )
}

#[inline]
fn encode_string(
    prefix: &str,
    input: Utf16View<'_>,
    suffix: &str,
    alphabet: Alphabet,
    omit_padding: bool,
    max_length: usize,
) -> Option<Utf16String> {
    let encoded = encoded_length(input.len(), omit_padding)?;
    let length = prefix.len().checked_add(encoded)?.checked_add(suffix.len())?;
    if length > max_length.min(MAX_LENGTH_IN_CODE_UNITS) || !prefix.is_ascii() || !suffix.is_ascii() {
        return None;
    }
    let mut inline = [0; size_of::<usize>()];
    let string = (length >= inline.len()).then(|| Utf16String::create_uninitialized(length, StorageKind::Ascii));
    let storage = string.as_ref().map_or(inline.as_mut_ptr(), Utf16String::long_storage);
    // SAFETY: Both destinations have room for length bytes. The copies and the encoder
    // initialize the whole string with ASCII before it is published.
    let output = unsafe { crate::slice_from_raw_parts_mut(storage.cast(), length) };
    output[..prefix.len()].write_copy_of_slice(prefix.as_bytes());
    let (output, ending) = output[prefix.len()..].split_at_mut(encoded);
    ending.write_copy_of_slice(suffix.as_bytes());
    match input {
        Utf16View::Latin1(bytes) => encode_into(bytes, output, alphabet, omit_padding),
        Utf16View::Utf16(units) => encode_wide_latin1(units, output, alphabet, omit_padding)?,
    }
    Some(string.unwrap_or_else(|| Utf16String::from_short_ascii(inline, length)))
}

/// HTML's atob returns one code unit per decoded byte.
pub fn decode_to_latin1(input: &Utf16String) -> Option<Utf16String> {
    let input = match input.as_units() {
        Utf16StringUnits::Ascii(bytes) => Utf16View::Latin1(bytes),
        // NB: A whole Latin-1 string without the ASCII flag contains at least one invalid character.
        Utf16StringUnits::Latin1(_) => return None,
        Utf16StringUnits::Utf16(units) => Utf16View::Utf16(units),
    };
    let capacity = decoded_capacity(input);
    let mut inline = [0; size_of::<usize>()];
    let string = (capacity >= inline.len()).then(|| Utf16String::create_uninitialized(capacity, StorageKind::Ascii));
    let storage = string.as_ref().map_or(inline.as_mut_ptr(), Utf16String::long_storage);
    // SAFETY: The fresh allocation or inline buffer has at least capacity writable bytes.
    let output = unsafe { crate::slice_from_raw_parts_mut(storage.cast(), capacity) };
    let result = decode_into(input, output, Alphabet::Standard, LastChunkHandling::Loose);
    if result.error.is_some() {
        return None;
    }
    let Some(string) = string else {
        return Some(Utf16String::from_latin1_prefix(&inline, result.written));
    };
    // SAFETY: The decoder initialized the first written bytes.
    let bytes = unsafe { output[..result.written].assume_init_ref() };
    // NB: Preserve short strings and release excess space for whitespace-heavy input.
    if result.written < inline.len() || result.written < capacity / 2 {
        return Some(Utf16String::from_latin1(bytes));
    }
    // SAFETY: The allocation is still private. The prefix is initialized and no metadata has been cached.
    let header = unsafe { &mut *std::ptr::with_exposed_provenance_mut::<Utf16StringDataHeader>(string.raw_identity()) };
    header.length_in_code_units = result.written as u32;
    if !is_ascii(bytes) {
        *header.flags.get_mut() = CONTAINS_NON_ASCII;
    }
    Some(string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_whole_chunks_in_either_storage_width() {
        let wide = "Zm9vYmFy".encode_utf16().collect::<Vec<_>>();
        for input in [Utf16View::Latin1(b"Zm9vYmFy"), Utf16View::Utf16(&wide)] {
            for capacity in 0..=7 {
                let mut output = [MaybeUninit::new(0xff); 7];
                let result = decode_into(
                    input,
                    &mut output[..capacity],
                    Alphabet::Standard,
                    LastChunkHandling::Loose,
                );
                assert_eq!(result.error, None);
                assert_eq!((result.read, result.written), (capacity / 3 * 4, capacity / 3 * 3));
                // SAFETY: The entire buffer was initialized above.
                let bytes = unsafe { output.assume_init_ref() };
                assert_eq!(&bytes[..result.written], &b"foobar"[..result.written]);
                assert!(bytes[result.written..].iter().all(|&byte| byte == 0xff));
            }
        }
    }

    #[test]
    fn strict_errors() {
        for (input, error) in [
            ("Zh==", DecodeError::ExtraBits),
            ("Zm9va", DecodeError::InputRemainder),
            ("-", DecodeError::InvalidCharacter),
        ] {
            assert_eq!(
                decode(
                    Utf16View::Latin1(input.as_bytes()),
                    Alphabet::Standard,
                    LastChunkHandling::Strict
                ),
                Err(error)
            );
        }
    }
}
