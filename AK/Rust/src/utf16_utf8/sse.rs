/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Encode one or two groups of four units with a byte shuffle. The
//! AVX2 encoder shares the packing tables and uses this for its tail.

use crate::utf16_pack::{THREE, TWO, x86::pack_bytes};
use core::mem::MaybeUninit;
use std::arch::x86_64::*;

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn pack<const WIDE: bool>(data: __m128i, mask: u8) -> (__m128i, usize) {
    let table = if WIDE { THREE } else { TWO };
    // SAFETY: Each table entry has exactly 16 shuffle indices.
    let order = unsafe { _mm_loadu_si128(table[usize::from(mask)].as_ptr().cast()) };
    let packed = _mm_shuffle_epi8(data, order);
    (packed, (if WIDE { 4 } else { 8 }) + mask.count_ones() as usize)
}

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn two(units: __m128i) -> __m128i {
    let first = _mm_srli_epi16::<6>(units);
    let last = _mm_slli_epi16::<8>(units);
    let bits = _mm_and_si128(_mm_or_si128(first, last), _mm_set1_epi16(0x3f1f));
    let payload = _mm_or_si128(bits, _mm_set1_epi16(0x80c0u16 as i16));
    let non_ascii = _mm_cmpgt_epi16(units, _mm_set1_epi16(0x7f));
    _mm_blendv_epi8(units, payload, non_ascii)
}

/// # Safety
///
/// `count` must be at most 16 and `dest` writable for that many bytes.
#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn store_partial(dest: *mut u8, value: __m128i, count: usize) {
    debug_assert!(count <= 16);
    // SAFETY: Write the head and tail of the result, overlapping where
    // necessary. Neither store extends beyond the requested byte count.
    if count >= 8 {
        let order = _mm_add_epi8(
            _mm_set1_epi8((count - 8) as i8),
            _mm_setr_epi8(0, 1, 2, 3, 4, 5, 6, 7, 0, 0, 0, 0, 0, 0, 0, 0),
        );
        unsafe {
            _mm_storel_epi64(dest.cast(), value);
            _mm_storel_epi64(dest.add(count - 8).cast(), _mm_shuffle_epi8(value, order));
        }
    } else if count >= 4 {
        let bytes = _mm_cvtsi128_si64(value) as u64;
        unsafe {
            dest.cast::<u32>().write_unaligned(bytes as u32);
            dest.add(count - 4)
                .cast::<u32>()
                .write_unaligned((bytes >> ((count - 4) * 8)) as u32);
        }
    } else if count >= 2 {
        let bytes = _mm_cvtsi128_si32(value) as u32;
        // SAFETY: As above with two-byte stores.
        unsafe {
            dest.cast::<u16>().write_unaligned(bytes as u16);
            dest.add(count - 2)
                .cast::<u16>()
                .write_unaligned((bytes >> ((count - 2) * 8)) as u16);
        }
    } else if count == 1 {
        // SAFETY: Exactly one writable byte.
        unsafe { dest.write(_mm_cvtsi128_si32(value) as u8) };
    }
}

/// # Safety
///
/// `output` must hold the full UTF-8 encoding of `bytes`.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn latin1(mut bytes: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut dest = output.as_mut_ptr().cast::<u8>();
    // SAFETY: Read 16 bytes at a time. Each half produces 8 to 16
    // bytes, so leave at least eight more to cover the overlap of the
    // last full-width store with the next block.
    while bytes.len() >= 24 {
        let input = unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) };
        let mask = _mm_movemask_epi8(input);
        if mask == 0 {
            unsafe {
                _mm_storeu_si128(dest.cast(), input);
                dest = dest.add(16);
            }
            // SAFETY: After the first 16, read four more vectors and
            // copy them together only if all 64 bytes are ASCII.
            while bytes.len() >= 80 {
                let p = unsafe { bytes.as_ptr().add(16) };
                let (a, b, c, d) = unsafe {
                    (
                        _mm_loadu_si128(p.cast()),
                        _mm_loadu_si128(p.add(16).cast()),
                        _mm_loadu_si128(p.add(32).cast()),
                        _mm_loadu_si128(p.add(48).cast()),
                    )
                };
                if _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(c, d))) != 0 {
                    break;
                }
                unsafe {
                    _mm_storeu_si128(dest.cast(), a);
                    _mm_storeu_si128(dest.add(16).cast(), b);
                    _mm_storeu_si128(dest.add(32).cast(), c);
                    _mm_storeu_si128(dest.add(48).cast(), d);
                    dest = dest.add(64);
                }
                bytes = &bytes[64..];
            }
        } else {
            let first = _mm_cvtepu8_epi16(input);
            let second = _mm_unpackhi_epi8(input, _mm_setzero_si128());
            let (left, left_length) = pack::<false>(two(first), mask as u8);
            let (right, _) = pack::<false>(two(second), (mask >> 8) as u8);
            unsafe {
                _mm_storeu_si128(dest.cast(), left);
                _mm_storeu_si128(dest.add(left_length).cast(), right);
                dest = dest.add(16 + mask.count_ones() as usize);
            }
        }
        bytes = &bytes[16..];
    }
    // SAFETY: There are at least 16 bytes on both sides.
    if bytes.len() >= 16 {
        let input = unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) };
        if _mm_movemask_epi8(input) == 0 {
            unsafe {
                _mm_storeu_si128(dest.cast(), input);
                dest = dest.add(16);
            }
            bytes = &bytes[16..];
        }
    }
    // SAFETY: Exactly eight readable bytes. Store only the 8..=16 encoded bytes.
    while bytes.len() >= 8 {
        let input = unsafe { _mm_loadl_epi64(bytes.as_ptr().cast()) };
        let (packed, length) = pack::<false>(two(_mm_cvtepu8_epi16(input)), _mm_movemask_epi8(input) as u8);
        unsafe {
            store_partial(dest, packed, length);
            dest = dest.add(length);
        }
        bytes = &bytes[8..];
    }
    // SAFETY: dest advanced by the encoded length within this buffer.
    let written = unsafe { dest.offset_from_unsigned(output.as_ptr().cast()) };
    written + super::encode_latin1_scalar(bytes, &mut output[written..])
}

// Encode eight units including at least one three-byte character or
// surrogate. Each half produces 4..12 bytes. Return the two vectors,
// the length of the first and the total length, counting two bytes
// per surrogate as in encode_scalar.
#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn encode_block(units: __m128i, previous: __m128i) -> (__m128i, usize, __m128i, usize) {
    let zero = _mm_setzero_si128();
    let top = _mm_and_si128(units, _mm_set1_epi16(-2048));
    let small = _mm_cmpeq_epi16(top, zero);
    let surrogate = _mm_cmpeq_epi16(top, _mm_set1_epi16(0xd800u16 as i16));
    let short = _mm_or_si128(small, surrogate);
    let last = _mm_slli_epi16::<8>(units);
    let first = _mm_and_si128(_mm_srli_epi16::<6>(units), _mm_set1_epi16(63));
    let bits = _mm_or_si128(_mm_and_si128(last, _mm_set1_epi16(0x3f00)), first);
    let prefix = _mm_or_si128(_mm_srli_epi16::<12>(units), _mm_set1_epi16(0xe0));
    let mut payload = _mm_or_si128(bits, _mm_set1_epi16(0x8080u16 as i16));
    if _mm_testz_si128(short, short) != 0 {
        let (left, _) = pack::<true>(_mm_unpacklo_epi16(payload, prefix), 0xff);
        let (right, _) = pack::<true>(_mm_unpackhi_epi16(payload, prefix), 0xff);
        return (left, 12, right, 24);
    }
    let ascii = _mm_cmpeq_epi16(_mm_and_si128(units, _mm_set1_epi16(-128)), zero);
    // If the only short lanes are ASCII, the two presence bits
    // are identical. We can skip two-byte and surrogate handling.
    let maskbits = if _mm_testc_si128(ascii, short) != 0 {
        payload = _mm_blendv_epi8(payload, units, ascii);
        short
    } else {
        let base = _mm_and_si128(small, _mm_set1_epi16(0x40));
        payload = _mm_blendv_epi8(_mm_or_si128(payload, base), units, ascii);
        if _mm_testz_si128(surrogate, surrogate) == 0 {
            let before = _mm_alignr_epi8::<14>(units, previous);
            let low = _mm_cmpeq_epi16(_mm_srli_epi16::<10>(units), _mm_set1_epi16(0x37));
            let top = _mm_add_epi16(units, _mm_set1_epi16(64));
            let fields = _mm_or_si128(_mm_srli_epi16::<8>(top), _mm_slli_epi16::<6>(top));
            let head = _mm_or_si128(
                _mm_and_si128(fields, _mm_set1_epi16(0x3f07)),
                _mm_set1_epi16(0x80f0u16 as i16),
            );
            let tail = _mm_or_si128(
                _mm_andnot_si128(_mm_set1_epi16(0x30), payload),
                _mm_and_si128(_mm_set1_epi16(0x30), _mm_slli_epi16::<4>(before)),
            );
            payload = _mm_blendv_epi8(payload, _mm_blendv_epi8(head, tail, low), surrogate);
        }
        _mm_or_si128(ascii, _mm_and_si128(short, _mm_set1_epi16(-256)))
    };
    let mask = _mm_movemask_epi8(maskbits) ^ 0xffff;
    let (left, _) = pack::<true>(_mm_unpacklo_epi16(payload, prefix), mask as u8);
    let (right, _) = pack::<true>(_mm_unpackhi_epi16(payload, prefix), (mask >> 8) as u8);
    (
        left,
        4 + (mask & 255).count_ones() as usize,
        right,
        8 + mask.count_ones() as usize,
    )
}

/// # Safety
///
/// `units` must be valid UTF-16, `offset` in 0..=units.len(), and `output`
/// must hold the encoding from that offset, counting two bytes per surrogate.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn encode_tail(units: &[u16], output: &mut [MaybeUninit<u8>], offset: usize) -> usize {
    let mut dest = output.as_mut_ptr().cast::<u8>();
    let mut tail = &units[offset..];
    let mut previous = if offset == 0 {
        _mm_setzero_si128()
    } else {
        _mm_insert_epi16::<7>(_mm_setzero_si128(), i32::from(units[offset - 1]))
    };
    while tail.len() >= 8 {
        // SAFETY: Test and pack whole groups of 16 units. Check two
        // groups per iteration on long runs. Only write ASCII groups.
        while let Some((chunk, rest)) = tail.split_first_chunk::<32>() {
            let p = chunk.as_ptr();
            let [a, b, c, d] = [0, 8, 16, 24].map(|i| unsafe { _mm_loadu_si128(p.add(i).cast()) });
            let low = _mm_or_si128(a, b);
            let high = _mm_or_si128(c, d);
            if _mm_testz_si128(_mm_or_si128(low, high), _mm_set1_epi16(-128)) == 0 {
                if _mm_testz_si128(low, _mm_set1_epi16(-128)) != 0 {
                    unsafe {
                        _mm_storeu_si128(dest.cast(), pack_bytes(a, b));
                        dest = dest.add(16);
                    }
                    tail = &tail[16..];
                    previous = b;
                }
                break;
            }
            unsafe {
                _mm_storeu_si128(dest.cast(), pack_bytes(a, b));
                _mm_storeu_si128(dest.add(16).cast(), pack_bytes(c, d));
                dest = dest.add(32);
            }
            tail = rest;
            previous = _mm_setzero_si128();
        }
        // SAFETY: Each block contains eight units and produces at least
        // eight bytes. Update dest by the encoded length in each case.
        while tail.len() >= 8 {
            let input = unsafe { _mm_loadu_si128(tail.as_ptr().cast()) };
            let rest = &tail[8..];
            if _mm_testz_si128(input, _mm_set1_epi16(-128)) != 0 {
                unsafe {
                    _mm_storel_epi64(dest.cast(), pack_bytes(input, input));
                    dest = dest.add(8);
                }
                tail = rest;
                previous = input;
                break;
            }
            if _mm_testz_si128(input, _mm_set1_epi16(-2048)) != 0 {
                let mask = _mm_movemask_epi8(pack_bytes(input, input));
                let (bytes, length) = pack::<false>(two(input), mask as u8);
                // SAFETY: Each input unit produces at least one byte.
                unsafe {
                    if rest.len() >= 8 {
                        _mm_storeu_si128(dest.cast(), bytes);
                    } else {
                        store_partial(dest, bytes, length);
                    }
                    dest = dest.add(length);
                }
            } else {
                let (left, left_length, right, total) = encode_block(input, previous);
                // SAFETY: A packed vector represents at least four bytes.
                // Full 16-byte stores are in bounds if at least 12 more
                // units follow. Otherwise write only the packed bytes.
                if rest.len() >= 12 {
                    unsafe {
                        _mm_storeu_si128(dest.cast(), left);
                        _mm_storeu_si128(dest.add(left_length).cast(), right);
                    }
                } else {
                    unsafe {
                        store_partial(dest, left, left_length);
                        store_partial(dest.add(left_length), right, total - left_length);
                    }
                }
                dest = unsafe { dest.add(total) };
            }
            tail = rest;
            previous = input;
        }
    }
    // SAFETY: dest advanced by the encoded length within this buffer.
    let written = unsafe { dest.offset_from_unsigned(output.as_ptr().cast()) };
    written + super::encode_scalar(units, units.len() - tail.len(), &mut output[written..])
}

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn count_surrogate_pairs(input: &[u16]) -> usize {
    let (blocks, tail) = input.as_chunks::<16>();
    let masks = |block: &[u16; 16], previous| {
        let tags = surrogate_tags(block.first_chunk().unwrap(), block.last_chunk().unwrap());
        // A high followed by a low has tags 0x36, 0x37. Test both
        // alignments, including the last tag of the previous vector.
        let before = _mm_alignr_epi8::<15>(tags, previous);
        let even = _mm_cmpeq_epi16(tags, _mm_set1_epi16(0x3736));
        let odd = _mm_cmpeq_epi16(before, _mm_set1_epi16(0x3736));
        (tags, even, odd)
    };
    let zero = _mm_setzero_si128();
    let mut previous = zero;
    let mut sum = zero;
    let mut remaining = blocks;
    while !remaining.is_empty() {
        // Bound each byte accumulator to 255 increments before widening.
        let (batch, rest) = remaining.split_at(remaining.len().min(u8::MAX as usize));
        remaining = rest;
        let mut partial = zero;
        for block in batch {
            let (tags, even, odd) = masks(block, previous);
            previous = tags;
            // Pairs can't start in adjacent lanes. OR gives exactly one
            // all-ones word (two increments) for each pair.
            partial = _mm_sub_epi8(partial, _mm_or_si128(even, odd));
        }
        sum = _mm_add_epi64(sum, _mm_sad_epu8(partial, zero));
    }
    // SAFETY: The horizontal sums are two 64-bit integers.
    let counts: [u64; 2] = unsafe { core::mem::transmute(sum) };
    let mut count = counts.iter().sum::<u64>() as usize / 2;
    if !tail.is_empty() {
        // Count only pairs whose low surrogate is in the new lanes.
        let (_, even, odd) = masks(input.last_chunk().unwrap(), previous);
        let pairs = _mm_blendv_epi8(odd, even, _mm_set1_epi16(-256));
        let mask = _mm_movemask_epi8(pairs) as u32;
        count += (mask >> (16 - tail.len())).count_ones() as usize;
    }
    count
}

#[inline]
#[target_feature(enable = "sse2")]
fn surrogate_tags(first: &[u16; 8], second: &[u16; 8]) -> __m128i {
    // SAFETY: Each array contains one full vector of code units.
    let first = unsafe { _mm_loadu_si128(first.as_ptr().cast()) };
    let second = unsafe { _mm_loadu_si128(second.as_ptr().cast()) };
    _mm_packus_epi16(_mm_srli_epi16::<10>(first), _mm_srli_epi16::<10>(second))
}

#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn surrogate_masks(first: &[u16; 8], second: &[u16; 8]) -> (u32, u32) {
    let tags = surrogate_tags(first, second);
    let mask = |tag| _mm_movemask_epi8(_mm_cmpeq_epi8(tags, _mm_set1_epi8(tag))) as u32;
    (mask(0x36), mask(0x37))
}

#[inline]
#[target_feature(enable = "sse4.1")]
pub(super) fn repair(units: &[u16], dest: &mut [MaybeUninit<u16>]) {
    super::scan::repair_blocks::<8>(
        units,
        dest,
        |first, second| surrogate_masks(first, second),
        |input, mask| {
            let bits = _mm_set1_epi16(mask as i16);
            let indices = _mm_setr_epi16(1, 2, 4, 8, 16, 32, 64, 128);
            let good = _mm_cmpeq_epi16(_mm_and_si128(bits, indices), _mm_setzero_si128());
            // SAFETY: The input array and vector are the same size, with no padding.
            let vector = unsafe { _mm_loadu_si128(input.as_ptr().cast()) };
            let filtered = _mm_blendv_epi8(_mm_set1_epi16(0xfffdu16 as i16), vector, good);
            unsafe { core::mem::transmute::<_, [u16; 8]>(filtered) }
        },
    );
}
