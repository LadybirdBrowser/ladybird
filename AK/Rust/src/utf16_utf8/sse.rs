/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Encode one or two groups of four units with a byte shuffle. The
//! AVX2 encoder shares the packing tables and uses this for its tail.

use crate::utf16_pack::{THREE, TWO};
use core::mem::MaybeUninit;
use std::arch::x86_64::*;

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn pack<const WIDE: bool>(data: __m128i, mask: u8) -> (__m128i, usize) {
    let table = if WIDE { &THREE } else { &TWO };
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

// The block uses the same two bytes per surrogate as encode_scalar.
// The shuffled result contains one vector for one/two-byte text and
// two shorter vectors when there are wider code units.
#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn encode_block(units: __m128i, source: &[u16], index: usize) -> (__m128i, usize, __m128i, usize) {
    if _mm_testz_si128(units, _mm_set1_epi16(0xf800u16 as i16)) != 0 {
        let mask = _mm_movemask_epi8(_mm_packus_epi16(units, units));
        let (left, left_length) = pack::<false>(two(units), mask as u8);
        return (left, left_length, _mm_setzero_si128(), 0);
    }
    let zero = _mm_setzero_si128();
    let ascii = _mm_cmpeq_epi16(_mm_and_si128(units, _mm_set1_epi16(-128)), zero);
    let small = _mm_cmpeq_epi16(_mm_and_si128(units, _mm_set1_epi16(-2048)), zero);
    let base = _mm_or_si128(
        _mm_set1_epi16(0x8080u16 as i16),
        _mm_and_si128(small, _mm_set1_epi16(0x40)),
    );
    let last = _mm_slli_epi16::<8>(units);
    let first = _mm_and_si128(_mm_srli_epi16::<6>(units), _mm_set1_epi16(63));
    let bits = _mm_or_si128(_mm_and_si128(last, _mm_set1_epi16(0x3f00)), first);
    let mut payload = _mm_blendv_epi8(_mm_or_si128(bits, base), units, ascii);
    let prefix = _mm_or_si128(_mm_srli_epi16::<12>(units), _mm_set1_epi16(0xe0));
    let surrogate = _mm_cmpeq_epi16(_mm_srli_epi16::<11>(units), _mm_set1_epi16(0x1b));
    if _mm_movemask_epi8(surrogate) != 0 {
        let before = if index == 0 {
            _mm_slli_si128::<2>(units)
        } else {
            let previous = source[index - 1..].first_chunk::<8>().unwrap();
            // SAFETY: The chunk contains eight units starting one unit earlier.
            unsafe { _mm_loadu_si128(previous.as_ptr().cast()) }
        };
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
    let maskbits = _mm_blendv_epi8(ascii, _mm_or_si128(small, surrogate), _mm_set1_epi16(-256));
    let mask = !_mm_movemask_epi8(maskbits);
    if mask as u16 == u16::MAX {
        let (left, _) = pack::<true>(_mm_unpacklo_epi16(payload, prefix), 0xff);
        let (right, _) = pack::<true>(_mm_unpackhi_epi16(payload, prefix), 0xff);
        return (left, 12, right, 12);
    }
    let (left, left_length) = pack::<true>(_mm_unpacklo_epi16(payload, prefix), mask as u8);
    let (right, right_length) = pack::<true>(_mm_unpackhi_epi16(payload, prefix), (mask >> 8) as u8);
    (left, left_length, right, right_length)
}

/// # Safety
///
/// `units` must be valid UTF-16, `offset` in 0..=units.len(), and `output`
/// must hold the encoding from that offset, counting two bytes per surrogate.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn encode_tail(units: &[u16], output: &mut [MaybeUninit<u8>], mut offset: usize) -> usize {
    let mut dest = output.as_mut_ptr().cast::<u8>();
    // SAFETY: Each iteration reads 32 units, and writes 32 bytes only
    // when the entire block is ASCII.
    while units.len() - offset >= 32 {
        let p = unsafe { units.as_ptr().add(offset) };
        let (a, b, c, d) = unsafe {
            (
                _mm_loadu_si128(p.cast()),
                _mm_loadu_si128(p.add(8).cast()),
                _mm_loadu_si128(p.add(16).cast()),
                _mm_loadu_si128(p.add(24).cast()),
            )
        };
        if _mm_testz_si128(
            _mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(c, d)),
            _mm_set1_epi16(-128),
        ) == 0
        {
            break;
        }
        unsafe {
            _mm_storeu_si128(dest.cast(), _mm_packus_epi16(a, b));
            _mm_storeu_si128(dest.add(16).cast(), _mm_packus_epi16(c, d));
            dest = dest.add(32);
        }
        offset += 32;
    }
    // SAFETY: Each block contains eight units and produces at least
    // eight bytes. Update dest by the encoded length in each case.
    while units.len() - offset >= 8 {
        let input = unsafe { _mm_loadu_si128(units.as_ptr().add(offset).cast()) };
        if _mm_testz_si128(input, _mm_set1_epi16(-128)) != 0 {
            unsafe {
                _mm_storel_epi64(dest.cast(), _mm_packus_epi16(input, input));
                dest = dest.add(8);
            }
        } else {
            let (left, left_length, right, right_length) = encode_block(input, units, offset);
            // SAFETY: A packed vector represents at least four bytes.
            // Full 16-byte stores are in bounds if at least 12 more
            // units follow. Otherwise write only the packed bytes.
            if units.len() - offset >= 20 {
                unsafe {
                    _mm_storeu_si128(dest.cast(), left);
                    if right_length != 0 {
                        _mm_storeu_si128(dest.add(left_length).cast(), right);
                    }
                }
            } else {
                unsafe {
                    store_partial(dest, left, left_length);
                    if right_length != 0 {
                        store_partial(dest.add(left_length), right, right_length);
                    }
                }
            }
            dest = unsafe { dest.add(left_length + right_length) };
        }
        offset += 8;
    }
    // SAFETY: dest advanced by the encoded length within this buffer.
    let written = unsafe { dest.offset_from_unsigned(output.as_ptr().cast()) };
    written + super::encode_scalar(units, offset, &mut output[written..])
}

#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn surrogate_masks(first: &[u16; 8], second: &[u16; 8]) -> (u32, u32) {
    // SAFETY: Each array contains one full vector of code units.
    let first = unsafe { _mm_loadu_si128(first.as_ptr().cast()) };
    let second = unsafe { _mm_loadu_si128(second.as_ptr().cast()) };
    let tags = _mm_packus_epi16(_mm_srli_epi16::<10>(first), _mm_srli_epi16::<10>(second));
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
