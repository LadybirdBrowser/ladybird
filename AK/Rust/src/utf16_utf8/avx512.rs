/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! 32 UTF-16 code units or 64 Latin-1 bytes at a time.

use super::{UnpairedSurrogate, scan::skip_surrogate_free_prefix};
use core::mem::MaybeUninit;
use std::arch::x86_64::*;

// Count one byte per code unit, plus one at U+0080 and another at U+0800.
// Two surrogates in a pair encode as four bytes together instead of six.
// An unpaired surrogate needs three bytes in both WTF-8 and lossy UTF-8.
#[derive(Default)]
struct Encoding {
    extra_bytes: usize,
    pairs: usize,
    pending_high: u32,
    unpaired: u32,
}

#[inline]
#[target_feature(enable = "avx512bw")]
fn surrogate_masks(units: __m512i) -> (u32, u32) {
    let prefix = _mm512_srli_epi16::<10>(units);
    let highs = _mm512_cmpeq_epi16_mask(prefix, _mm512_set1_epi16(0x36));
    let lows = _mm512_cmpeq_epi16_mask(prefix, _mm512_set1_epi16(0x37));
    (highs, lows)
}

impl Encoding {
    #[target_feature(enable = "avx512bw")]
    fn count(&mut self, units: __m512i) {
        let two = _mm512_cmpge_epu16_mask(units, _mm512_set1_epi16(0x80));
        let three = _mm512_cmpge_epu16_mask(units, _mm512_set1_epi16(0x800));
        self.extra_bytes += (two.count_ones() + three.count_ones()) as usize;

        // Compare low surrogates to the positions right after high ones.
        // Carry the last lane into the first lane of the next block.
        let (highs, lows) = surrogate_masks(units);
        let expected = highs << 1 | self.pending_high;
        self.pending_high = highs >> 31;
        self.unpaired |= expected ^ lows;
        self.pairs += (expected & lows).count_ones() as usize;
    }
}

#[inline]
#[target_feature(enable = "avx512bw")]
fn visit_blocks(units: &[u16], mut visit: impl FnMut(__m512i) -> bool) {
    let (blocks, tail) = units.as_chunks::<32>();
    for block in blocks {
        // SAFETY: Each block contains a full vector of 32 code units.
        if !visit(unsafe { _mm512_loadu_si512(block.as_ptr().cast()) }) {
            return;
        }
    }
    if !tail.is_empty() {
        let active = (1u32 << tail.len()) - 1;
        // SAFETY: Only lanes in the slice are read. Zero padding is ASCII.
        visit(unsafe { _mm512_maskz_loadu_epi16(active, tail.as_ptr().cast()) });
    }
}

#[inline]
#[target_feature(enable = "avx512bw")]
fn analyze(units: &[u16], policy: UnpairedSurrogate) -> Encoding {
    let mut encoding = Encoding::default();
    visit_blocks(units, |block| {
        encoding.count(block);
        policy != UnpairedSurrogate::Reject || encoding.unpaired == 0
    });
    encoding
}

#[target_feature(enable = "avx512bw")]
pub(super) fn validate(units: &[u16]) -> bool {
    let units = skip_surrogate_free_prefix(units);
    if units.is_empty() {
        return true;
    }
    let encoding = analyze(units, UnpairedSurrogate::Reject);
    encoding.unpaired | encoding.pending_high == 0
}

#[target_feature(enable = "avx512bw")]
pub(super) fn length(units: &[u16]) -> usize {
    let mut length = units.len();
    visit_blocks(units, |block| {
        let two = _mm512_cmpge_epu16_mask(block, _mm512_set1_epi16(0x80));
        let three = _mm512_cmpge_epu16_mask(block, _mm512_set1_epi16(0x800));
        // Both halves of a valid pair contribute two bytes each.
        let surrogates = _mm512_cmpeq_epi16_mask(_mm512_srli_epi16::<11>(block), _mm512_set1_epi16(0x1b));
        length += (two.count_ones() + (three & !surrogates).count_ones()) as usize;
        true
    });
    length
}

#[target_feature(enable = "avx512bw")]
pub(super) fn valid_prefix(units: &[u16]) -> usize {
    let start = skip_surrogate_free_prefix(units);
    let mut length = units.len() - start.len();
    let mut pending = 0;
    visit_blocks(start, |block| {
        let (highs, lows) = surrogate_masks(block);
        let expected = (highs << 1) | pending;
        let invalid = expected ^ lows;
        if invalid != 0 {
            let lane = invalid.trailing_zeros();
            length += lane as usize;
            length -= ((expected >> lane) & 1) as usize;
            pending = 0;
            return false;
        }
        pending = highs >> 31;
        length += 32;
        true
    });
    (length - pending as usize).min(units.len())
}

/// # Safety
///
/// `output` must be writable for `units.len()` non-overlapping code units.
#[target_feature(enable = "avx512bw")]
pub(super) unsafe fn repair(units: &[u16], output: *mut u16) {
    let repair = |input| {
        const fn order(first: i16) -> [i16; 32] {
            let mut out = [0; 32];
            let mut i = 0;
            while i < 32 {
                out[i] = if (first == 1 && i == 31) || (first == -1 && i == 0) {
                    i as i16
                } else {
                    first + i as i16
                };
                i += 1;
            }
            out
        }
        // High and low surrogates have identical top six bits except for
        // bit 10. Use it to select the adjacent lane to check. At an edge
        // the lane itself is a guaranteed mismatch.
        let direction = _mm512_test_epi16_mask(input, _mm512_set1_epi16(0x400));
        // SAFETY: Both index arrays contain 32 elements.
        let indices = _mm512_mask_blend_epi16(
            direction,
            unsafe { _mm512_loadu_si512(order(1).as_ptr().cast()) },
            unsafe { _mm512_loadu_si512(order(-1).as_ptr().cast()) },
        );
        let neighbor = _mm512_permutexvar_epi16(indices, input);
        let mismatch = _mm512_xor_si512(_mm512_xor_si512(input, neighbor), _mm512_set1_epi16(0x400));
        let surrogates = _mm512_cmpeq_epi16_mask(_mm512_srli_epi16::<11>(input), _mm512_set1_epi16(0x1b));
        let unpaired = surrogates & _mm512_cmpge_epu16_mask(mismatch, _mm512_set1_epi16(0x400));
        _mm512_mask_set1_epi16(input, unpaired, 0xfffdu16 as i16)
    };
    // Overlap by two code units. The last lane is lookahead for a high
    // surrogate. The first lane of the next block is lookbehind for a low
    // surrogate. Neither of those lanes is written by that block.
    let mut start = 0;
    let mut writable = u32::MAX;
    while units.len() - start > 32 {
        // SAFETY: Each block contains 32 readable and writable units.
        unsafe {
            let input = _mm512_loadu_si512(units.as_ptr().add(start).cast());
            _mm512_mask_storeu_epi16(output.add(start).cast(), writable & 0x7fff_ffff, repair(input));
        }
        start += 30;
        writable = !1;
    }
    let active = ((1u64 << (units.len() - start)) - 1) as u32;
    // SAFETY: Only remaining units are read and written. Zero padding
    // ensures a high surrogate in the last position has no partner.
    unsafe {
        let input = _mm512_maskz_loadu_epi16(active, units.as_ptr().add(start).cast());
        _mm512_mask_storeu_epi16(output.add(start).cast(), active & writable, repair(input));
    }
}

#[inline]
#[target_feature(enable = "avx512bw,avx512vbmi")]
pub(super) fn count_surrogate_pairs(units: &[u16]) -> usize {
    const fn indices() -> [u8; 64] {
        let mut array = [0; 64];
        let mut i = 0;
        while i < 64 {
            array[i] = 2 * i as u8 + 1;
            i += 1;
        }
        array
    }
    if units.len() <= 32 {
        if units.is_empty() {
            return 0;
        }
        let active = u32::MAX >> (32 - units.len());
        // SAFETY: The mask covers exactly the remaining units.
        let data = unsafe { _mm512_maskz_loadu_epi16(active, units.as_ptr().cast()) };
        let (highs, lows) = surrogate_masks(data);
        return (highs << 1 & lows).count_ones() as usize;
    }
    let mut count = 0;
    let mut previous = _mm512_setzero_si512();
    // SAFETY: The shuffle table contains exactly 64 bytes.
    let order = unsafe { _mm512_loadu_si512(indices().as_ptr().cast()) };
    let mut add = |first, second| {
        // Take each unit's upper byte and compare it with its predecessor.
        // A pair differs from D8 DC only in the low two bits of each byte.
        let high = _mm512_permutex2var_epi8(first, order, second);
        let prior = _mm512_alignr_epi8::<15>(high, _mm512_alignr_epi32::<12>(high, previous));
        let different = _mm512_or_si512(
            _mm512_xor_si512(prior, _mm512_set1_epi8(0xd8u8 as i8)),
            _mm512_xor_si512(high, _mm512_set1_epi8(0xdcu8 as i8)),
        );
        let pairs = _mm512_testn_epi8_mask(different, _mm512_set1_epi8(0xfcu8 as i8));
        count += pairs.count_ones() as usize;
        previous = high;
    };
    let mut tail = units;
    while tail.len() > 64 {
        // SAFETY: Each of the two vectors contains 32 readable units.
        unsafe {
            add(
                _mm512_loadu_si512(tail.as_ptr().cast()),
                _mm512_loadu_si512(tail.as_ptr().add(32).cast()),
            );
        }
        tail = &tail[64..];
    }
    let active = u64::MAX >> (64 - tail.len());
    // SAFETY: The mask covers exactly the remaining units. When
    // there are at most 32 the second load reads no memory.
    unsafe {
        add(
            _mm512_maskz_loadu_epi16(active as u32, tail.as_ptr().cast()),
            _mm512_maskz_loadu_epi16((active >> 32) as u32, tail.as_ptr().wrapping_add(32).cast()),
        );
    }
    count
}

/// # Safety
///
/// `output` must hold `keep.count_ones()` bytes from `position` onwards.
#[inline]
#[target_feature(enable = "avx512bw,avx512vbmi2,bmi2")]
unsafe fn pack(output: &mut [MaybeUninit<u8>], position: &mut usize, bytes: __m512i, keep: u64) {
    let packed = _mm512_maskz_compress_epi8(keep, bytes);
    let count = keep.count_ones() as usize;
    debug_assert!(*position + count <= output.len());
    // SAFETY: The low 'count' bits are set, and the slice has at least that much space left.
    unsafe {
        _mm512_mask_storeu_epi8(output.as_mut_ptr().add(*position).cast(), _pext_u64(keep, keep), packed);
    }
    *position += count;
}

#[inline]
#[target_feature(enable = "avx512bw")]
fn one_or_two_bytes(units: __m512i, non_ascii: u32) -> __m512i {
    let first = _mm512_srli_epi16::<6>(units);
    let last = _mm512_slli_epi16::<8>(units);
    _mm512_mask_add_epi16(
        units,
        non_ascii,
        _mm512_and_si512(_mm512_or_si512(first, last), _mm512_set1_epi16(0x3f1f)),
        _mm512_set1_epi16(0x80c0u16 as i16),
    )
}

// Every lane contributes a byte. Deposit one extra bit for each
// non-ASCII lane to retain its second byte.
#[inline]
#[target_feature(enable = "bmi2")]
fn pair_mask(non_ascii: u32) -> u64 {
    _pdep_u64(u64::from(non_ascii), 0xaaaa_aaaa_aaaa_aaaa) | 0x5555_5555_5555_5555
}

#[inline]
#[target_feature(enable = "avx512bw")]
fn last_two(units: __m512i, three: u32) -> __m512i {
    let first = _mm512_srli_epi16::<6>(units);
    let last = _mm512_slli_epi16::<8>(units);
    let bits = _mm512_and_si512(
        _mm512_mask_blend_epi8(0xaaaa_aaaa_aaaa_aaaa, first, last),
        _mm512_set1_epi16(0x3f3f),
    );
    let base = _mm512_mask_set1_epi16(_mm512_set1_epi16(0x80c0u16 as i16), three, 0x8080u16 as i16);
    _mm512_or_si512(base, bits)
}

#[target_feature(enable = "avx512bw")]
pub(super) fn latin1_length(bytes: &[u8]) -> usize {
    let mut length = bytes.len();
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        // SAFETY: Every block contains a full vector.
        let bytes = unsafe { _mm512_loadu_si512(block.as_ptr().cast()) };
        length += _mm512_movepi8_mask(bytes).count_ones() as usize;
    }
    if !tail.is_empty() {
        // SAFETY: The tail mask selects only bytes inside the slice.
        let bytes = unsafe { _mm512_maskz_loadu_epi8((1u64 << tail.len()) - 1, tail.as_ptr().cast()) };
        length += _mm512_movepi8_mask(bytes).count_ones() as usize;
    }
    length
}

// Interleave the selected halves of two byte vectors.
pub(super) const fn interleave_indices(offset: u8) -> [u8; 64] {
    let mut array = [0; 64];
    let mut i = 0;
    while i < 64 {
        array[i] = offset + i as u8 / 2 + (i as u8 % 2) * 64;
        i += 1;
    }
    array
}

/// # Safety
///
/// `output` must have room for the UTF-8 encoding of `bytes`.
#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2,avx512vl,bmi2")]
pub(super) unsafe fn latin1(mut bytes: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut length = 0;
    // Each half encodes to between 32 and 64 bytes. Store the
    // entire first vector and overwrite its unused suffix with
    // the exact number of bytes from the second.
    while bytes.len() >= 64 {
        // SAFETY: There are at least 64 readable and writable bytes.
        let data = unsafe { _mm512_loadu_si512(bytes.as_ptr().cast()) };
        let mask = _mm512_movepi8_mask(data);
        let dst = unsafe { output.as_mut_ptr().add(length) };
        if mask == 0 {
            unsafe { _mm512_storeu_si512(dst.cast(), data) };
        } else {
            let upper = _mm512_cmpge_epu8_mask(data, _mm512_set1_epi8(0xc0u8 as i8));
            let prefix = _mm512_mask_set1_epi8(_mm512_set1_epi8(0xc2u8 as i8), upper, 0xc3u8 as i8);
            let last = _mm512_mask_sub_epi8(data, upper, data, _mm512_set1_epi8(0x40));
            let compress = |order: __m512i, high: u64| {
                let pairs = _mm512_permutex2var_epi8(prefix, order, last);
                let keep = _pdep_u64(high, 0x5555_5555_5555_5555) | 0xaaaa_aaaa_aaaa_aaaa;
                (_mm512_maskz_compress_epi8(keep, pairs), keep)
            };
            // SAFETY: The index arrays hold 64 bytes. The first store
            // fits because each input contributes at least one byte.
            // PEXT selects exactly the kept bytes of the second.
            unsafe {
                let (left, _) = compress(_mm512_loadu_si512(interleave_indices(0).as_ptr().cast()), mask);
                let (right, keep) = compress(_mm512_loadu_si512(interleave_indices(32).as_ptr().cast()), mask >> 32);
                _mm512_storeu_si512(dst.cast(), left);
                let after = dst.add(32 + (mask as u32).count_ones() as usize);
                _mm512_mask_storeu_epi8(after.cast(), _pext_u64(keep, keep), right);
            }
            length += mask.count_ones() as usize;
        }
        length += 64;
        bytes = &bytes[64..];
    }
    let mut write = |bytes: __m256i, active: u64| {
        let units = _mm512_cvtepu8_epi16(bytes);
        let two = _mm256_movepi8_mask(bytes);
        let value = one_or_two_bytes(units, two);
        let keep = pair_mask(two) & active;
        // SAFETY: One byte per active lane plus one for each non-ASCII lane.
        unsafe { pack(output, &mut length, value, keep) };
    };
    if let Some((block, tail)) = bytes.split_first_chunk::<32>() {
        // SAFETY: The block contains exactly 32 bytes.
        write(unsafe { _mm256_loadu_si256(block.as_ptr().cast()) }, u64::MAX);
        bytes = tail;
    }
    if !bytes.is_empty() {
        // SAFETY: Mask out all lanes beyond the bytes.
        write(
            unsafe { _mm256_maskz_loadu_epi8((1u32 << bytes.len()) - 1, bytes.as_ptr().cast()) },
            (1u64 << (bytes.len() * 2)) - 1,
        );
    }
    length
}

#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2,avx512vl,bmi2")]
pub(super) fn append(output: &mut Vec<u8>, units: &[u16], policy: UnpairedSurrogate) -> Option<()> {
    let encoding = analyze(units, policy);
    let unpaired = (encoding.unpaired | encoding.pending_high) != 0;
    if policy == UnpairedSurrogate::Reject && unpaired {
        return None;
    }
    let length = units.len() + encoding.extra_bytes - 2 * encoding.pairs;
    super::reserve_bytes(output, length);
    // SAFETY: The analysis above counted the exact output length and
    // identified whether the input can contain any unpaired surrogates.
    let written = unsafe { encode(output.spare_capacity_mut(), units, unpaired.then_some(policy)) };
    assert_eq!(length, written);
    // SAFETY: The encoder initialized the first written bytes in spare capacity.
    unsafe { output.set_len(output.len() + written) };
    Some(())
}

/// # Safety
///
/// `output` must have space for the encoded text, counting three bytes
/// per unpaired surrogate. `None` requires well-formed UTF-16.
#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2,avx512vl,bmi2")]
pub(super) unsafe fn encode(
    output: &mut [MaybeUninit<u8>],
    units: &[u16],
    unpaired: Option<UnpairedSurrogate>,
) -> usize {
    const fn indices(offset: u8) -> [u8; 64] {
        let mut array = [0; 64];
        let mut i = 0;
        while i < 16 {
            let lane = offset + 2 * i as u8;
            array[4 * i] = lane;
            array[4 * i + 1] = 64 + lane;
            array[4 * i + 2] = 65 + lane;
            array[4 * i + 3] = lane + 1;
            i += 1;
        }
        array
    }
    let mut length = 0;
    let mut previous = _mm512_setzero_si512();
    let mut offset = 0;
    // Handle long runs of one- and two-byte characters in pairs of
    // vectors. A surrogate ends the run, so there is no lookbehind.
    // SAFETY: Load 64 units and leave at least 32 after them. Each
    // group contributes 32..64 bytes and the remaining units provide
    // space for overlapping stores. Later writes cover the excess.
    while units.len() - offset >= 96 {
        let input = unsafe { _mm512_loadu_si512(units.as_ptr().add(offset).cast()) };
        let next = unsafe { _mm512_loadu_si512(units.as_ptr().add(offset + 32).cast()) };
        let both = _mm512_or_si512(input, next);
        if _mm512_cmpge_epu16_mask(both, _mm512_set1_epi16(0x800)) != 0 {
            break;
        }
        let dest = unsafe { output.as_mut_ptr().add(length) };
        if _mm512_cmpge_epu16_mask(both, _mm512_set1_epi16(128)) == 0 {
            unsafe {
                _mm256_storeu_si256(dest.cast(), _mm512_cvtepi16_epi8(input));
                _mm256_storeu_si256(dest.add(32).cast(), _mm512_cvtepi16_epi8(next));
            }
            length += 64;
        } else {
            let compress = |units: __m512i| {
                let two = _mm512_cmpge_epu16_mask(units, _mm512_set1_epi16(128));
                let value = one_or_two_bytes(units, two);
                let keep = pair_mask(two);
                (_mm512_maskz_compress_epi8(keep, value), 32 + two.count_ones() as usize)
            };
            let (left, first) = compress(input);
            let (right, second) = compress(next);
            unsafe {
                _mm512_storeu_si512(dest.cast(), left);
                _mm512_storeu_si512(dest.add(first).cast(), right);
            }
            length += first + second;
        }
        offset += 64;
    }
    while units.len() > offset {
        let index = offset;
        // SAFETY: Either a full vector remains or the mask selects
        // exactly the remaining code units.
        let (input, count, active) = if units.len() - offset >= 32 {
            (
                unsafe { _mm512_loadu_si512(units.as_ptr().add(offset).cast()) },
                32,
                u32::MAX,
            )
        } else {
            let count = units.len() - offset;
            let active = (1u32 << count) - 1;
            (
                unsafe { _mm512_maskz_loadu_epi16(active, units.as_ptr().add(offset).cast()) },
                count,
                active,
            )
        };
        offset += count;
        let before = previous;
        previous = input;
        let non_ascii = _mm512_cmpge_epu16_mask(input, _mm512_set1_epi16(128));
        if non_ascii == 0 {
            debug_assert!(length + count <= output.len());
            // SAFETY: Each active lane contributes exactly one byte.
            unsafe {
                _mm256_mask_storeu_epi8(
                    output.as_mut_ptr().add(length).cast(),
                    active,
                    _mm512_cvtepi16_epi8(input),
                );
            }
            length += count;
            continue;
        }
        let mut three = _mm512_cmpge_epu16_mask(input, _mm512_set1_epi16(0x800));
        if three == 0 {
            let value = one_or_two_bytes(input, non_ascii);
            let keep = pair_mask(non_ascii) & (u64::MAX >> (64 - 2 * count));
            // SAFETY: Keep one or two bytes for each active unit.
            unsafe { pack(output, &mut length, value, keep) };
            continue;
        }
        let mut trailing = _mm512_mask_mov_epi16(input, non_ascii, last_two(input, three));
        let mut prefix_units = input;
        {
            let (mut highs, mut lows) = surrogate_masks(input);
            if (highs | lows) != 0 {
                let before = _mm512_alignr_epi8::<14>(input, _mm512_alignr_epi32::<12>(input, before));
                if let Some(policy) = unpaired {
                    let end = units
                        .get(index + 32)
                        .is_some_and(|&unit| crate::unicode_utils::is_utf16_low_surrogate(unit));
                    let expected = highs << 1
                        | u32::from(index > 0 && crate::unicode_utils::is_utf16_high_surrogate(units[index - 1]));
                    let pairs = highs & ((lows >> 1) | (u32::from(end) << 31));
                    let paired_lows = lows & expected;
                    if policy == UnpairedSurrogate::Replace {
                        let invalid = (highs ^ pairs) | (lows ^ paired_lows);
                        prefix_units = _mm512_mask_set1_epi16(input, invalid, 0xfffdu16 as i16);
                        trailing = _mm512_mask_set1_epi16(trailing, invalid, i16::from_le_bytes([0xbf, 0xbd]));
                    }
                    highs = pairs;
                    lows = paired_lows;
                }
                three &= !(highs | lows);
                // A pair emits two bytes from each lane, as in encode_scalar.
                // Adding 64 to the high surrogate accounts for U+10000. Use
                // two bits from the previous lane for the third output byte.
                let top = _mm512_add_epi16(input, _mm512_set1_epi16(64));
                let fields = _mm512_or_si512(_mm512_srli_epi16::<8>(top), _mm512_slli_epi16::<6>(top));
                let first = _mm512_or_si512(
                    _mm512_and_si512(fields, _mm512_set1_epi16(0x3f07)),
                    _mm512_set1_epi16(0x80f0u16 as i16),
                );
                trailing = _mm512_mask_mov_epi16(trailing, highs, first);
                let lowbits = _mm512_ternarylogic_epi64::<0xca>(
                    _mm512_set1_epi16(0x30),
                    _mm512_slli_epi16::<4>(before),
                    trailing,
                );
                trailing = _mm512_mask_mov_epi16(trailing, lows, lowbits);
            }
        }
        if three == 0 {
            let keep = pair_mask(non_ascii) & (u64::MAX >> (64 - 2 * count));
            // SAFETY: Each active non-ASCII lane, including each half of a pair, emits two bytes.
            unsafe { pack(output, &mut length, trailing, keep) };
        } else {
            let prefix = _mm512_maskz_add_epi16(three, _mm512_srli_epi16::<12>(prefix_units), _mm512_set1_epi16(0xe0));
            let mut expand = |order: __m512i, active: u64, overlap: bool| {
                let bytes = _mm512_permutex2var_epi8(prefix, order, trailing);
                let keep = _mm512_cmpge_epu8_mask(bytes, _mm512_set1_epi32(0x8080_0080u32 as i32)) & active;
                // SAFETY: Always keep the first payload byte. Keep the
                // optional prefix and last byte if their high bit is set.
                if overlap {
                    let packed = _mm512_maskz_compress_epi8(keep, bytes);
                    unsafe { _mm512_storeu_si512(output.as_mut_ptr().add(length).cast(), packed) };
                    length += keep.count_ones() as usize;
                } else {
                    unsafe { pack(output, &mut length, bytes, keep) };
                }
            };
            // SAFETY: Both shuffle tables are exactly one vector wide.
            let (left, right) = unsafe {
                (
                    _mm512_loadu_si512(indices(0).as_ptr().cast()),
                    _mm512_loadu_si512(indices(32).as_ptr().cast()),
                )
            };
            // Each half contributes at least 16 bytes. With another
            // 48 units left, even the second store fits in the output.
            if units.len() - offset >= 48 {
                expand(left, u64::MAX, true);
                expand(right, u64::MAX, true);
            } else if count == 32 {
                expand(left, u64::MAX, false);
                expand(right, u64::MAX, false);
            } else {
                expand(left, u64::MAX >> (64 - 4 * count.min(16)), false);
                if count > 16 {
                    expand(right, u64::MAX >> (64 - 4 * (count - 16)), false);
                }
            }
        }
    }
    length
}
