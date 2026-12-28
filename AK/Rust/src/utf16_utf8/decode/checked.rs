/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Validate UTF-8 bytes and decode WTF-8 without ever constructing a
//! Rust str that could contain a surrogate. As in the JS parser, accept
//! adjacent surrogate encodings as well as individual lone surrogates.

use super::{BUFFER_SIZE, Validated};
use crate::{Utf16FlyString, Utf16String};
use core::mem::MaybeUninit;

/// Returns whether the input is well-formed UTF-8.
#[inline]
pub fn validate_utf8(input: &[u8]) -> bool {
    validate::<false>(input)
}

/// Like validate_utf8, but allow three-byte encodings of surrogate code units.
#[inline]
pub fn validate_wtf8(input: &[u8]) -> bool {
    validate::<true>(input)
}

#[inline]
fn validate<const ALLOW_SURROGATES: bool>(input: &[u8]) -> bool {
    // Skip long ASCII prefixes. The first non-ASCII block always
    // starts on a character boundary because its predecessor was ASCII.
    let (blocks, _) = input.as_chunks::<128>();
    let count = blocks
        .iter()
        .take_while(|block| block.iter().fold(true, |ok, b| ok & b.is_ascii()))
        .count();
    let input = &input[count * 128..];
    if input.is_empty() {
        return true;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx512vbmi") && is_x86_feature_detected!("avx512bw") {
            // SAFETY: Both AVX-512BW and VBMI are available.
            return unsafe { super::avx512::validate::<ALLOW_SURROGATES>(input) };
        }
        if super::super::has_sse4_1_with_popcnt() {
            // SAFETY: The CPU supports SSSE3, SSE4.1 and POPCNT.
            return unsafe { super::sse::validate::<ALLOW_SURROGATES>(input) };
        }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    {
        // SAFETY: NEON is enabled for this target.
        unsafe { super::neon::validate::<ALLOW_SURROGATES>(input) }
    }
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")))]
    {
        scalar::<ALLOW_SURROGATES>(input, |_| {}).is_some()
    }
}

/// Decode UTF-8 into individual UTF-16 code units, preserving surrogate
/// encodings. Returns None if any other malformed sequence is present.
pub fn utf16_from_wtf8(input: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::with_capacity(input.len());
    let length = checked_utf16::<true>(input, units.spare_capacity_mut())?;
    // SAFETY: On success, the decoder has initialized exactly this
    // prefix, at most one unit per input byte.
    unsafe { units.set_len(length) };
    Some(units)
}

#[inline]
pub(super) fn checked_utf16<const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    assert!(input.len() <= output.len());
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx512bw")
            && is_x86_feature_detected!("avx512vbmi")
            && is_x86_feature_detected!("avx512vbmi2")
        {
            // SAFETY: The CPU supports the variable byte shuffles and
            // compress operations used by this decoder.
            return unsafe { super::avx512::checked_utf16::<ALLOW_SURROGATES>(input, output) };
        }
        if (input.len() >= 24 || (input.len() >= 16 && input[0].is_ascii())) && super::super::has_sse4_1_with_popcnt() {
            // SAFETY: The CPU supports SSSE3, SSE4.1 and POPCNT.
            return unsafe { super::sse::checked_utf16::<ALLOW_SURROGATES>(input, output) };
        }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    if input.len() >= 16 {
        if !validate::<ALLOW_SURROGATES>(input) {
            return None;
        }
        // SAFETY: NEON is available and the validated input produces at
        // most one code unit per byte.
        return Some(unsafe { super::neon::decode_utf16(input, output) });
    }
    scalar_checked_utf16::<ALLOW_SURROGATES>(input, output)
}

impl Utf16String {
    /// Decode UTF-8 bytes, rejecting malformed sequences and encoded surrogates.
    #[inline]
    pub fn from_utf8_bytes(input: &[u8]) -> Option<Self> {
        Self::from_bytes::<false>(input)
    }

    /// Decode WTF-8, preserving lone surrogate code units.
    #[inline]
    pub fn from_wtf8(input: &[u8]) -> Option<Self> {
        Self::from_bytes::<true>(input)
    }

    #[inline]
    fn from_bytes<const ALLOW_SURROGATES: bool>(input: &[u8]) -> Option<Self> {
        if let Some(string) = Self::try_from_ascii(input) {
            return Some(string);
        }
        if input.len() > BUFFER_SIZE {
            // Compute the width and length before allocating for large
            // inputs, including those with lone surrogates.
            return validate::<ALLOW_SURROGATES>(input).then(|| Validated(input).to_non_ascii_string());
        }
        from_short_bytes::<ALLOW_SURROGATES, _>(input, Self::from_utf16)
    }
}

impl Utf16FlyString {
    /// Intern UTF-8 bytes, rejecting malformed sequences and encoded surrogates.
    #[inline]
    pub fn from_utf8_bytes(input: &[u8]) -> Option<Self> {
        Self::from_bytes::<false>(input)
    }

    /// Intern WTF-8, preserving lone surrogate code units.
    #[inline]
    pub fn from_wtf8(input: &[u8]) -> Option<Self> {
        Self::from_bytes::<true>(input)
    }

    #[inline]
    fn from_bytes<const ALLOW_SURROGATES: bool>(input: &[u8]) -> Option<Self> {
        if let Some(string) = Self::try_from_ascii(input) {
            return Some(string);
        }
        if input.len() > BUFFER_SIZE {
            let string = validate::<ALLOW_SURROGATES>(input).then(|| Validated(input).to_non_ascii_string())?;
            return Some(Self::from_utf16_string(&string));
        }
        from_short_bytes::<ALLOW_SURROGATES, _>(input, Self::from_utf16)
    }
}

// A fixed-size buffer lets us validate and decode in a single pass
// without allocating for a fly string hit.
fn from_short_bytes<const ALLOW_SURROGATES: bool, T>(input: &[u8], construct: impl FnOnce(&[u16]) -> T) -> Option<T> {
    let mut buffer = [MaybeUninit::uninit(); BUFFER_SIZE];
    // Avoid vector setup for inputs as small as a single code point.
    let length = if input.len() <= 4 {
        scalar_checked_utf16::<ALLOW_SURROGATES>(input, &mut buffer[..4])?
    } else {
        checked_utf16::<ALLOW_SURROGATES>(input, &mut buffer)?
    };
    // SAFETY: The decoder initialized the reported prefix.
    Some(construct(unsafe { buffer[..length].assume_init_ref() }))
}

#[inline]
pub(super) fn scalar_checked_utf16<const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    let mut written = 0;
    scalar::<ALLOW_SURROGATES>(input, |unit| {
        output[written].write(unit);
        written += 1;
    })?;
    Some(written)
}

#[inline]
fn scalar<const ALLOW_SURROGATES: bool>(mut input: &[u8], mut emit: impl FnMut(u16)) -> Option<()> {
    while !input.is_empty() {
        input = consume::<ALLOW_SURROGATES>(input, &mut emit)?;
    }
    Some(())
}

#[inline(always)]
fn consume<const ALLOW_SURROGATES: bool>(mut input: &[u8], mut emit: impl FnMut(u16)) -> Option<&[u8]> {
    let (&lead, rest) = input.split_first()?;
    let unit = match lead {
        0..=0x7f => {
            input = rest;
            u16::from(lead)
        }
        0xc2..=0xdf => {
            let (&b, tail) = rest.split_first()?;
            if b & 0xc0 != 0x80 {
                return None;
            }
            input = tail;
            u16::from(lead & 31) << 6 | u16::from(b & 63)
        }
        0xe0..=0xef => {
            let (&[b, c], tail) = rest.split_first_chunk()?;
            if (b & 0xc0 != 0x80)
                | (c & 0xc0 != 0x80)
                | ((lead == 0xe0) & (b < 0xa0))
                | ((!ALLOW_SURROGATES) & (lead == 0xed) & (b >= 0xa0))
            {
                return None;
            }
            input = tail;
            u16::from(lead & 15) << 12 | u16::from(b & 63) << 6 | u16::from(c & 63)
        }
        0xf0..=0xf4 => {
            let (&[b, c, d], tail) = rest.split_first_chunk()?;
            if (b & 0xc0 != 0x80)
                | (c & 0xc0 != 0x80)
                | (d & 0xc0 != 0x80)
                | ((lead == 0xf0) & (b < 0x90))
                | ((lead == 0xf4) & (b >= 0x90))
            {
                return None;
            }
            input = tail;
            let top = (u16::from(lead & 7) << 8) | (u16::from(b & 63) << 2) | u16::from((c >> 4) & 3);
            emit(0xd7c0 + top);
            0xdc00 | u16::from(c & 15) << 6 | u16::from(d & 63)
        }
        _ => return None,
    };
    emit(unit);
    Some(input)
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(super) fn decode_one<const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<(usize, usize)> {
    let mut written = 0;
    let rest = consume::<ALLOW_SURROGATES>(input, |unit| {
        output[written].write(unit);
        written += 1;
    })?;
    Some((input.len() - rest.len(), written))
}

#[cfg(any(
    test,
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
))]
pub(super) mod block {
    // At end of input or immediately before an ASCII run, a lead byte
    // in the last three positions may still need a continuation. A
    // saturating subtraction leaves just these unfinished sequences.
    #[cfg(target_arch = "x86_64")]
    pub(crate) const MAX_COMPLETE: i32 = i32::from_le_bytes([0xff, 0xef, 0xdf, 0xbf]);

    #[inline]
    pub(crate) fn complete<const N: usize>(bytes: &[u8]) -> bool {
        // A masked tail has a zero after the final byte which would
        // have failed a pending continuation check. Check the last
        // three positions explicitly for full blocks.
        if bytes.is_empty() || !bytes.len().is_multiple_of(N) {
            return true;
        }
        let &[a, b, c] = bytes.last_chunk().unwrap();
        (a < 0xf0) & (b < 0xe0) & (c < 0xc0)
    }

    // Compare adjacent bytes by intersecting three small tables indexed
    // by the two nibbles of the previous byte and the high nibble of
    // the current byte. Each bit selects an independent invalid pair.
    // The top bit records two consecutive continuations. That bit is
    // required exactly two bytes after E0..FF or three after F0..FF.
    // These are the only positions at which two continuation bytes
    // are allowed. A saturating subtraction of 0x60 or 0x70 puts
    // these two tests in bit 7, so one comparison checks both the
    // pair errors and the required sequence length.
    const CONT_AFTER_ASCII: u8 = 1;
    const MISSING_CONT: u8 = 2;
    const OVERLONG_TWO: u8 = 4;
    const OVERLONG_THREE: u8 = 8;
    const FOUR_LOW: u8 = 16;
    const FOUR_HIGH: u8 = 32;
    const SURROGATE: u8 = 64;
    const CONT_PAIR: u8 = 128;

    pub(crate) const fn pair_tables(allow_surrogates: bool) -> [[u8; 16]; 3] {
        let mut previous_high = [CONT_AFTER_ASCII; 16];
        let mut previous_low = [CONT_AFTER_ASCII | MISSING_CONT | CONT_PAIR; 16];
        let mut current_high = [MISSING_CONT; 16];
        let mut i = 0;
        while i < 16 {
            if i >= 8 && i <= 11 {
                previous_high[i] = CONT_PAIR;
                current_high[i] = CONT_AFTER_ASCII | OVERLONG_TWO | CONT_PAIR;
                current_high[i] |= if i < 10 {
                    OVERLONG_THREE
                } else if !allow_surrogates {
                    SURROGATE
                } else {
                    0
                };
                current_high[i] |= if i == 8 { FOUR_LOW } else { FOUR_HIGH };
            }
            // C0 and C1 cannot start a two-byte sequence.
            if i <= 1 {
                previous_low[i] |= OVERLONG_TWO;
            }
            // E0 requires A0..BF. ED A0..BF encodes a surrogate.
            if i == 0 {
                previous_low[i] |= OVERLONG_THREE;
            }
            if i == 13 {
                previous_low[i] |= SURROGATE;
            }
            // F0 requires 90..BF, F4 requires 80..8F and F5..FF
            // reject both ranges.
            if i == 0 || i >= 5 {
                previous_low[i] |= FOUR_LOW;
            }
            if i >= 4 {
                previous_low[i] |= FOUR_HIGH;
            }
            i += 1;
        }
        previous_high[12] = MISSING_CONT | OVERLONG_TWO;
        previous_high[13] = MISSING_CONT;
        previous_high[14] = MISSING_CONT | OVERLONG_THREE | SURROGATE;
        previous_high[15] = MISSING_CONT | FOUR_LOW | FOUR_HIGH;
        [previous_high, previous_low, current_high]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_recognize_all_adjacent_byte_pairs() {
        for allow_surrogates in [false, true] {
            let [high, low, current] = block::pair_tables(allow_surrogates);
            for a in 0..=u8::MAX {
                for b in 0..=u8::MAX {
                    let bits = high[usize::from(a >> 4)] & low[usize::from(a & 15)] & current[usize::from(b >> 4)];
                    let continuation = (0x80..=0xbf).contains(&b);
                    let valid_pair = match a {
                        0..=0x7f => !continuation,
                        0x80..=0xbf => true,
                        0xc0..=0xc1 | 0xf5..=0xff => false,
                        0xe0 => (0xa0..=0xbf).contains(&b),
                        0xed if !allow_surrogates => (0x80..=0x9f).contains(&b),
                        0xf0 => (0x90..=0xbf).contains(&b),
                        0xf4 => (0x80..=0x8f).contains(&b),
                        _ => continuation,
                    };
                    assert_eq!(bits & 0x7f == 0, valid_pair, "{a:x} {b:x}");
                    assert_eq!(bits & 0x80 != 0, (0x80..=0xbf).contains(&a) && continuation);
                }
            }
        }
    }

    fn check(input: &[u8]) {
        let mut units = Vec::new();
        let expected = scalar::<true>(input, |unit| units.push(unit)).map(|()| units);
        let utf8 = core::str::from_utf8(input);
        if let Ok(text) = utf8 {
            assert!(text.encode_utf16().eq(expected.as_deref().unwrap().iter().copied()));
        }
        assert_eq!(validate_utf8(input), utf8.is_ok());
        assert_eq!(validate_wtf8(input), expected.is_some());
        assert_eq!(utf16_from_wtf8(input), expected);
        #[cfg(ladybird_links_ak)]
        {
            let strict = utf8.ok().map(Utf16String::from_utf8);
            assert_eq!(Utf16String::from_utf8_bytes(input), strict);
            assert_eq!(
                Utf16FlyString::from_utf8_bytes(input),
                utf8.ok().map(Utf16FlyString::from_utf8)
            );
            let string = Utf16String::from_wtf8(input);
            let fly_string = Utf16FlyString::from_wtf8(input);
            assert_eq!(string.as_ref().map(|s| s.to_utf16()).as_deref(), expected.as_deref());
            assert_eq!(
                fly_string.as_ref().map(|s| s.to_utf16()).as_deref(),
                expected.as_deref()
            );
        }
        #[cfg(target_arch = "x86_64")]
        if crate::utf16_utf8::has_sse4_1_with_popcnt() {
            use super::super::sse;
            let mut buffer = vec![MaybeUninit::new(0xabcd); input.len() + 2];
            // SAFETY: Exercise the narrower vector path even on AVX-512
            // machines. The destination has one unit per input byte.
            unsafe {
                assert_eq!(sse::validate::<false>(input), utf8.is_ok());
                assert_eq!(sse::validate::<true>(input), expected.is_some());
                if let Some(expected) = &expected {
                    // SAFETY: The scalar decoder validated the input and
                    // determined its exact UTF-16 length.
                    let mut exact = vec![MaybeUninit::uninit(); expected.len()];
                    assert_eq!(sse::decode_utf16(input, &mut exact), expected.len());
                    assert_eq!(exact.assume_init_ref(), expected);
                }
                let strict = sse::checked_utf16::<false>(input, &mut buffer[1..=input.len()]);
                assert_eq!(strict.is_some(), utf8.is_ok());
                buffer.fill(MaybeUninit::new(0xabcd));
                let length = sse::checked_utf16::<true>(input, &mut buffer[1..=input.len()]);
                let output = buffer.assume_init_ref();
                assert_eq!(length.map(|n| &output[1..=n]), expected.as_deref());
                assert_eq!(output[0], 0xabcd);
                assert!(
                    output[1 + length.unwrap_or(input.len())..]
                        .iter()
                        .all(|&unit| unit == 0xabcd)
                );
            }
        }
    }

    #[test]
    fn isolated_surrogates_between_ascii_runs() {
        for offset in 0..=128 {
            let mut input = vec![b'a'; offset];
            input.extend_from_slice(b"\xed\xa0\x80");
            input.extend([b' '; 130]);
            check(&input);
        }
    }

    #[test]
    fn ascii_runs_after_non_ascii_sequences() {
        for offset in 0..128 {
            let mut input = "漢字".repeat(12).into_bytes();
            input.resize(input.len() + offset, b'a');
            for sequence in [&b"\xc3\xa9"[..], b"\xe0\xa0\x80", b"\xed\xa0\x80", b"\xf0\x90\x80\x80"] {
                let start = input.len();
                for length in 1..=sequence.len() {
                    input.extend_from_slice(&sequence[..length]);
                    input.extend([b' '; 258]);
                    check(&input);
                    input.truncate(start);
                }
            }
        }
    }

    #[test]
    fn validate_and_decode_across_block_boundaries() {
        check(b"");
        check(&b"\xed\xa0\x80".repeat(513));
        check(&b"\xed\xbf\xbf\xed\xa0\x80".repeat(257));
        check(&b"\xc3\xa9".repeat(310));
        check(&b"\xf0\x9f\x8d\x95".repeat(149));
        assert_eq!(utf16_from_wtf8(b"\xed\xa0\x80\xed\xbf\xbf").unwrap(), [0xd800, 0xdfff]);
        for offset in (0..=132).chain(508..=515) {
            for sample in [
                &b"\x00\x7f"[..],
                b"\xc2\x80",
                b"\xdf\xbf",
                b"\xe0\xa0\x80",
                b"\xed\x9f\xbf",
                b"\xed\xa0\x80",
                b"\xed\xbf\xbf",
                b"\xf0\x90\x80\x80",
                b"\xf4\x8f\xbf\xbf",
                b"\x80",
                b"\xc1\xbf",
                b"\xe0\x9f\xbf",
                b"\xf0\x8f\xbf\xbf",
                b"\xf4\x90\x80\x80",
                b"\xf5\x80\x80\x80",
                b"\xf0\x90\x80\xc2\x80",
                b"\xc2\x80\x80",
                b"\xff",
            ] {
                let mut input = vec![b'a'; offset];
                for &byte in sample {
                    input.push(byte);
                    check(&input);
                }
                input.extend([b' '; 130]);
                check(&input);
            }
        }
    }
}
