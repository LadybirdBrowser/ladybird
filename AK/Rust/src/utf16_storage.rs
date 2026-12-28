/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// The storage of a long string: one byte per code unit, all of them ASCII or not, or two bytes per code unit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageKind {
    Ascii,
    Latin1,
    Utf16,
}

impl StorageKind {
    const WIDE_BITS: u64 = 0xff00_ff00_ff00_ff00;
    const NON_ASCII_BITS: u64 = 0xff80_ff80_ff80_ff80;

    #[inline]
    fn word(units: &[[u8; 2]; 4]) -> u64 {
        u64::from_ne_bytes(units.as_flattened().try_into().unwrap())
    }

    #[inline]
    fn from_bits(bits: u64) -> Self {
        if bits & Self::WIDE_BITS != 0 {
            Self::Utf16
        } else {
            Self::one_byte(bits & Self::NON_ASCII_BITS == 0)
        }
    }

    #[inline]
    pub(crate) fn for_utf16(units: &[u16]) -> Self {
        Self::for_utf16_ne_bytes(crate::utf16_copy::native_bytes(units))
    }

    #[inline]
    pub(crate) fn for_utf16_ne_bytes(units: &[[u8; 2]]) -> Self {
        let Some(last) = units.last_chunk::<4>() else {
            let bits = match units {
                [a, b, c] => u16::from_ne_bytes(*a) | u16::from_ne_bytes(*b) | u16::from_ne_bytes(*c),
                [a, b] => u16::from_ne_bytes(*a) | u16::from_ne_bytes(*b),
                [a] => u16::from_ne_bytes(*a),
                _ => 0,
            };
            return Self::from_bits(u64::from(bits));
        };
        // Cover up to eight units or reject one-byte storage early.
        let bits = Self::word(units.first_chunk().unwrap()) | Self::word(last);
        if units.len() <= 8 || bits & Self::WIDE_BITS != 0 {
            return Self::from_bits(bits);
        }
        Self::scan_utf16(units)
    }

    /// OR preserves exactly the two properties we need, whether any bits above bit 6
    /// or bit 7 are set. Reduce whole blocks at a time to allow SIMD and an early exit.
    #[inline]
    fn scan_utf16(units: &[[u8; 2]]) -> Self {
        #[inline(always)]
        fn reduce<const N: usize>(units: &[[u8; 2]; N]) -> u64 {
            const { assert!(N.is_multiple_of(4)) };
            units
                .as_chunks::<4>()
                .0
                .iter()
                .fold(0, |bits, units| bits | StorageKind::word(units))
        }

        #[inline(always)]
        fn ends<const N: usize>(units: &[[u8; 2]]) -> StorageKind {
            StorageKind::from_bits(reduce(units.first_chunk::<N>().unwrap()) | reduce(units.last_chunk::<N>().unwrap()))
        }

        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx512bw") {
            // SAFETY: The CPU supports AVX-512BW.
            return unsafe { Self::scan_avx512(units) };
        }
        if units.len() < 16 {
            return ends::<8>(units);
        }
        if units.len() < 32 {
            return ends::<16>(units);
        }
        if units.len() < 64 {
            return ends::<32>(units);
        }
        if units.len() < 128 {
            return ends::<64>(units);
        }
        if units.len() < 256 {
            return ends::<128>(units);
        }

        let mut bits = 0;
        let (blocks, tail) = units.as_chunks::<256>();
        for block in blocks {
            bits |= reduce(block);
            if bits & Self::WIDE_BITS != 0 {
                return Self::Utf16;
            }
        }
        if !tail.is_empty() {
            bits |= reduce(units.last_chunk::<256>().unwrap());
        }
        Self::from_bits(bits)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx512bw")]
    fn scan_avx512(units: &[[u8; 2]]) -> Self {
        use core::arch::x86_64::*;

        // Keep the OR in a vector across blocks. A mask test on each
        // u16 avoids a horizontal reduction to check the high bytes.
        let classify = |data| {
            if _mm512_test_epi16_mask(data, _mm512_set1_epi16(-256)) != 0 {
                Self::Utf16
            } else {
                Self::one_byte(_mm512_test_epi16_mask(data, _mm512_set1_epi16(0x80)) == 0)
            }
        };
        if units.len() <= 32 {
            let active = ((1u64 << units.len()) - 1) as u32;
            // SAFETY: Only read one lane for each code unit.
            return classify(unsafe { _mm512_maskz_loadu_epi16(active, units.as_ptr().cast()) });
        }

        #[inline]
        #[target_feature(enable = "avx512bw")]
        fn reduce<const N: usize>(block: &[[u8; 2]; N]) -> __m512i {
            const { assert!(N.is_multiple_of(32)) };
            let mut bits = _mm512_setzero_si512();
            for vector in block.as_chunks::<32>().0 {
                // SAFETY: Each block contains 32 code units.
                bits = _mm512_or_si512(bits, unsafe { _mm512_loadu_si512(vector.as_ptr().cast()) });
            }
            bits
        }

        #[inline]
        #[target_feature(enable = "avx512bw")]
        fn ends<const N: usize>(units: &[[u8; 2]]) -> __m512i {
            _mm512_or_si512(
                reduce(units.first_chunk::<N>().unwrap()),
                reduce(units.last_chunk::<N>().unwrap()),
            )
        }

        // Two overlapping blocks cover the entire input.
        if units.len() <= 64 {
            return classify(ends::<32>(units));
        }
        if units.len() <= 128 {
            return classify(ends::<64>(units));
        }
        if units.len() <= 256 {
            return classify(ends::<128>(units));
        }
        if units.len() <= 512 {
            return classify(ends::<256>(units));
        }

        let (blocks, tail) = units.as_chunks::<512>();
        let mut bits = _mm512_setzero_si512();
        for block in blocks {
            bits = _mm512_or_si512(bits, reduce(block));
            if _mm512_test_epi16_mask(bits, _mm512_set1_epi16(-256)) != 0 {
                return Self::Utf16;
            }
        }
        if !tail.is_empty() {
            bits = _mm512_or_si512(bits, reduce(units.last_chunk::<512>().unwrap()));
        }
        classify(bits)
    }

    pub(crate) fn one_byte(is_ascii: bool) -> Self {
        if is_ascii { Self::Ascii } else { Self::Latin1 }
    }
}

/// Check both ends of a byte slice before scanning the rest for non-ASCII bytes.
#[inline]
pub fn is_ascii(bytes: &[u8]) -> bool {
    let Some(first) = bytes.first_chunk::<8>() else {
        return bytes.is_ascii();
    };
    let ends = u64::from_ne_bytes(*first) | u64::from_ne_bytes(*bytes.last_chunk().unwrap());
    ends.to_ne_bytes().is_ascii() && (bytes.len() <= 16 || all_ascii_blocks(bytes))
}

fn all_ascii_blocks(bytes: &[u8]) -> bool {
    // Reduce a fixed-size block without short-circuiting so LLVM can use vector masks.
    #[inline(always)]
    fn ascii<const N: usize>(block: &[u8; N]) -> bool {
        block.iter().fold(true, |ascii, byte| ascii & byte.is_ascii())
    }

    #[inline(always)]
    fn ends<const N: usize>(bytes: &[u8]) -> bool {
        ascii(bytes.first_chunk::<N>().unwrap()) & ascii(bytes.last_chunk::<N>().unwrap())
    }

    // Above 16 bytes, cover short inputs with two overlapping loads.
    if bytes.len() < 32 {
        return ends::<16>(bytes);
    }
    if bytes.len() < 64 {
        return ends::<32>(bytes);
    }
    if bytes.len() < 128 {
        return ends::<64>(bytes);
    }

    // Align the main loop for large inputs to avoid crossing cache lines
    // on every load. The first vector covers the bytes we skip.
    let bytes = if bytes.len() >= 1024 {
        if !ascii(bytes.first_chunk::<64>().unwrap()) {
            return false;
        }
        let offset = bytes.as_ptr().align_offset(64).min(64);
        &bytes[offset..]
    } else {
        bytes
    };
    let (blocks, tail) = bytes.as_chunks::<512>();
    let (middle, tail) = tail.as_chunks::<128>();
    blocks.iter().all(ascii)
        && middle.iter().all(ascii)
        && (tail.is_empty() || ascii(bytes.last_chunk::<128>().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_width_accounts_for_every_code_unit() {
        let mut units = [0x7f; 2052];
        for length in (0..=263).chain([511, 512, 513, 767, 1023, 1024, 1025, 2049]) {
            let units = &mut units[3..][..length];
            assert!(StorageKind::for_utf16(units) == StorageKind::Ascii);
            for index in 0..length {
                for (unit, expected) in [
                    (0x80, StorageKind::Latin1),
                    (0xff, StorageKind::Latin1),
                    (0x100, StorageKind::Utf16),
                    (0xd800, StorageKind::Utf16),
                ] {
                    units[index] = unit;
                    assert!(StorageKind::for_utf16(units) == expected, "{index} of {length}");
                }
                units[index] = 0x7f;
            }
        }
    }

    #[test]
    fn ascii_detection_covers_unaligned_blocks_and_tails() {
        let mut bytes = [0x7f; 2112];
        for start in [0, 1, 3, 15, 63] {
            for length in (0..=129).chain([511, 512, 513, 641, 1023, 1024, 1025, 1029, 2049]) {
                let input = &mut bytes[start..][..length];
                assert!(is_ascii(input));
                for index in 0..length {
                    input[index] = 0x80;
                    assert!(!is_ascii(input));
                    input[index] = 0x7f;
                }
            }
        }
    }
}
