/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Count UTF-16 units and decode up to 16 UTF-8 bytes at a time.
//! Longer runs can also use AVX2, with the same packing tables.

use super::super::sse::store_partial;
use super::{PACK, Shape, UNITS_AND_BMP, avx2};
use core::arch::x86_64::*;
use core::mem::MaybeUninit;

#[inline(always)]
fn partial(bytes: &[u8]) -> __m128i {
    debug_assert!(bytes.len() < 16);
    // SAFETY: SSE2 is always present on x86-64. Load at most eight
    // bytes at either end and zero the unused lanes.
    if let Some(first) = bytes.first_chunk::<8>() {
        if bytes.len() == 8 {
            return unsafe { _mm_loadl_epi64(first.as_ptr().cast()) };
        }
        let last = bytes.last_chunk::<8>().unwrap();
        let upper = u64::from_le_bytes(*last) >> ((16 - bytes.len()) * 8);
        unsafe { _mm_set_epi64x(upper as i64, i64::from_le_bytes(*first)) }
    } else {
        unsafe { _mm_cvtsi64_si128(i64::from_le_bytes(crate::Utf16String::short_string_bytes(bytes))) }
    }
}

// For an isolated non-ASCII sequence, widen the preceding run and
// decode just one code point. At most four of the first sixteen
// bytes are non-ASCII, so the first eight units fit even for exact
// output buffers. Overlap the two stores for prefixes of 9..15 bytes.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn decode_isolated_sequence<const ALLOW_SURROGATES: bool>(
    bytes: __m128i,
    mask: i32,
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<(usize, usize)> {
    let ascii = mask.trailing_zeros() as usize;
    // Keep using the vector decoder if there are high bytes beyond
    // this character's maximum width or another one follows closely.
    if mask >> ascii > 0xf || (input.len() >= 24 && !input[ascii + 4..ascii + 8].is_ascii()) {
        return None;
    }
    let dest = output.first_chunk_mut::<8>()?;
    // SAFETY: Both source and destination have eight lanes.
    unsafe { _mm_storeu_si128(dest.as_mut_ptr().cast(), _mm_cvtepu8_epi16(bytes)) };
    if ascii > 8 {
        let last = input[..ascii].last_chunk::<8>()?;
        let dest = output[..ascii].last_chunk_mut::<8>()?;
        // SAFETY: Load eight ASCII bytes and widen them into eight units.
        unsafe {
            let bytes = _mm_loadl_epi64(last.as_ptr().cast());
            _mm_storeu_si128(dest.as_mut_ptr().cast(), _mm_cvtepu8_epi16(bytes));
        }
    }
    let (width, units) = super::checked::decode_one::<ALLOW_SURROGATES>(&input[ascii..], &mut output[ascii..])?;
    Some((ascii + width, ascii + units))
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn widen_ascii_prefix(input: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    if input.len() < 64 {
        return 0;
    }
    if is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 is available and the input has at least 64 bytes.
        unsafe { avx2::widen_ascii(input, output) }
    } else {
        widen_ascii(input, output)
    }
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn checked_utf16<const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    assert!(input.len() <= output.len());
    let (consumed, prefix) = decode_ascii_runs::<ALLOW_SURROGATES>(input, output);
    let tail = &input[consumed..];
    if tail.is_empty() {
        return Some(prefix);
    }
    if tail.len() < 24 {
        return Some(prefix + super::checked::scalar_checked_utf16::<ALLOW_SURROGATES>(tail, &mut output[prefix..])?);
    }
    if !validate::<ALLOW_SURROGATES>(tail) {
        return None;
    }
    // SAFETY: The suffix is valid and there is room for each byte.
    Some(prefix + unsafe { decode_tail(tail, &mut output[prefix..]) })
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn widen_block(bytes: __m128i, dest: &mut [MaybeUninit<u16>; 16]) {
    // SAFETY: Both halves are within the 16-unit destination.
    unsafe {
        _mm_storeu_si128(dest.as_mut_ptr().cast(), _mm_cvtepu8_epi16(bytes));
        _mm_storeu_si128(
            dest.as_mut_ptr().add(8).cast(),
            _mm_unpackhi_epi8(bytes, _mm_setzero_si128()),
        );
    }
}

// Long ASCII runs with occasional multibyte characters can be
// validated and widened in a single pass. Stop on a character
// boundary before a denser run or a malformed sequence.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn decode_ascii_runs<const ALLOW_SURROGATES: bool>(input: &[u8], output: &mut [MaybeUninit<u16>]) -> (usize, usize) {
    let mut prefix = widen_ascii_prefix(input, output);
    let mut tail = &input[prefix..];
    while let Some((block, rest)) = tail.split_first_chunk::<16>() {
        // SAFETY: The input has at least 16 bytes.
        let bytes = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
        let mask = _mm_movemask_epi8(bytes);
        if mask != 0 {
            if mask.count_ones() > 4 {
                break;
            }
            let Some((consumed, units)) =
                decode_isolated_sequence::<ALLOW_SURROGATES>(bytes, mask, tail, &mut output[prefix..])
            else {
                break;
            };
            prefix += units;
            tail = &tail[consumed..];
            let ascii = widen_ascii_prefix(tail, &mut output[prefix..]);
            tail = &tail[ascii..];
            prefix += ascii;
            continue;
        }
        let dest = output[prefix..].first_chunk_mut::<16>().unwrap();
        widen_block(bytes, dest);
        // Widen an overlapping final block when the suffix is ASCII.
        if !rest.is_empty() && rest.len() < 16 {
            let last = tail.last_chunk::<16>().unwrap();
            // SAFETY: The final block contains 16 input bytes.
            let bytes = unsafe { _mm_loadu_si128(last.as_ptr().cast()) };
            if _mm_movemask_epi8(bytes) == 0 {
                let dest = output[prefix + rest.len()..].first_chunk_mut::<16>().unwrap();
                widen_block(bytes, dest);
                return (input.len(), prefix + tail.len());
            }
        }
        tail = rest;
        prefix += 16;
    }
    (input.len() - tail.len(), prefix)
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn validate<const ALLOW_SURROGATES: bool>(input: &[u8]) -> bool {
    let mut previous = _mm_setzero_si128();
    let mut invalid = previous;
    if input.len() >= 64 && is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 is available and the input has at least 64 bytes.
        return unsafe { avx2::validate::<ALLOW_SURROGATES>(input) };
    }
    let tables = const { super::checked::block::pair_tables(ALLOW_SURROGATES) };
    // SAFETY: Each row of the classifier has exactly 16 entries.
    let table = |i: usize| unsafe { _mm_loadu_si128(tables[i].as_ptr().cast()) };
    let mask = _mm_set1_epi8(15);
    let high = |v| _mm_and_si128(_mm_srli_epi16::<4>(v), mask);

    let pending = |previous| _mm_subs_epu8(previous, _mm_set_epi32(super::checked::block::MAX_COMPLETE, -1, -1, -1));
    let check = |previous, bytes, invalid| {
        let one = _mm_alignr_epi8::<15>(bytes, previous);
        let two = _mm_alignr_epi8::<14>(bytes, previous);
        let three = _mm_alignr_epi8::<13>(bytes, previous);
        let a = _mm_shuffle_epi8(table(0), high(one));
        let b = _mm_shuffle_epi8(table(1), _mm_and_si128(one, mask));
        let c = _mm_shuffle_epi8(table(2), high(bytes));
        let conditions = _mm_and_si128(_mm_and_si128(a, b), c);
        let from_three = _mm_subs_epu8(two, _mm_set1_epi8(0x60));
        let from_four = _mm_subs_epu8(three, _mm_set1_epi8(0x70));
        let pair = _mm_and_si128(_mm_or_si128(from_three, from_four), _mm_set1_epi8(-128));
        let errors = _mm_xor_si128(conditions, pair);

        _mm_or_si128(invalid, errors)
    };
    // One ASCII check covers four vectors. The previous vector
    // must end on a character boundary before the batch can be skipped.
    let (batches, mut tail) = input.as_chunks::<64>();

    for batch in batches {
        if batch.iter().fold(true, |ascii, b| ascii & b.is_ascii()) {
            invalid = _mm_or_si128(invalid, pending(previous));
            previous = _mm_setzero_si128();
            continue;
        }

        for block in batch.as_chunks::<16>().0 {
            // SAFETY: Each block contains a full vector.
            let bytes = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
            invalid = check(previous, bytes, invalid);
            previous = bytes;
        }
    }
    while !tail.is_empty() {
        let bytes = if let Some((block, rest)) = tail.split_first_chunk::<16>() {
            tail = rest;
            // SAFETY: The block is 16 bytes long.
            unsafe { _mm_loadu_si128(block.as_ptr().cast()) }
        } else {
            let last = partial(tail);
            tail = &[];
            last
        };
        if _mm_movemask_epi8(bytes) == 0 {
            invalid = _mm_or_si128(invalid, pending(previous));
        } else {
            invalid = check(previous, bytes, invalid);
        }
        previous = bytes;
    }
    invalid = _mm_or_si128(invalid, pending(previous));
    _mm_testz_si128(invalid, invalid) != 0
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn analyze(text: &[u8]) -> Shape {
    if text.len() <= 32 {
        let bytes = text;
        let mut length = text.len();
        let mut max = _mm_setzero_si128();
        let mut visit = |input, active: u32| {
            max = _mm_max_epu8(max, input);
            let continuation = _mm_movemask_epi8(_mm_cmplt_epi8(input, _mm_set1_epi8(-64))) as u32 & active;
            let supplementary = _mm_movemask_epi8(_mm_cmpeq_epi8(
                _mm_and_si128(input, _mm_set1_epi8(-16)),
                _mm_set1_epi8(-16),
            )) as u32
                & active;
            length = length + supplementary.count_ones() as usize - continuation.count_ones() as usize;
        };
        // Count any overlap only once. Zero padding affects neither mask.
        if let Some(first) = bytes.first_chunk::<16>() {
            // SAFETY: Both ends contain 16 bytes.
            visit(unsafe { _mm_loadu_si128(first.as_ptr().cast()) }, 0xffffu32);
            let last = bytes.last_chunk::<16>().unwrap();
            visit(
                unsafe { _mm_loadu_si128(last.as_ptr().cast()) },
                0xffffu32 << (32 - text.len()),
            );
        } else {
            visit(partial(bytes), 0xffffu32);
        }
        return Shape::new(text.len(), length, false, |limit| {
            let excess = _mm_subs_epu8(max, _mm_set1_epi8(limit as i8));
            _mm_testz_si128(excess, excess) == 0
        });
    }
    let (blocks, tail) = text.as_chunks::<16>();
    let (extra, mut max, mut widths, blocks) = if blocks.len() >= 8 && is_x86_feature_detected!("avx2") {
        // SAFETY: The CPU supports AVX2.
        let (extra, max, widths) = unsafe { avx2::analyze(blocks) };
        (extra, max, widths, &blocks[blocks.len() & !1..])
    } else {
        (0, _mm_setzero_si128(), _mm_setzero_si128(), blocks)
    };
    let mut total = _mm_setzero_si128();
    // SAFETY: There are 16 entries, one for each high nibble.
    let table = unsafe { _mm_loadu_si128(UNITS_AND_BMP.as_ptr().cast()) };
    let mut classify = |bytes| {
        let index = _mm_and_si128(_mm_srli_epi16::<4>(bytes), _mm_set1_epi8(15));
        let lanes = _mm_shuffle_epi8(table, index);
        max = _mm_max_epu8(max, bytes);
        lanes
    };
    // Reduce once per seven vectors. The low nibble holds at most 14 units.
    let (batches, remainder) = blocks.as_chunks::<7>();
    for group in batches {
        let mut lengths = _mm_setzero_si128();
        for block in group {
            // SAFETY: Each block contains 16 bytes.
            lengths = _mm_add_epi8(lengths, classify(unsafe { _mm_loadu_si128(block.as_ptr().cast()) }));
        }
        widths = _mm_or_si128(widths, lengths);
        total = _mm_add_epi64(
            total,
            _mm_sad_epu8(_mm_and_si128(lengths, _mm_set1_epi8(15)), _mm_setzero_si128()),
        );
    }
    let mut lengths = _mm_setzero_si128();
    for block in remainder {
        // SAFETY: Each block contains 16 bytes.
        lengths = _mm_add_epi8(lengths, classify(unsafe { _mm_loadu_si128(block.as_ptr().cast()) }));
    }

    if !tail.is_empty() {
        // SAFETY: The input has at least 16 bytes. Replace repeated
        // bytes with continuations, which count for zero units.
        let last = text.last_chunk::<16>().unwrap();
        let bytes = unsafe { _mm_loadu_si128(last.as_ptr().cast()) };
        let mask = _mm_cmpgt_epi8(
            _mm_set1_epi8(tail.len() as i8),
            _mm_setr_epi8(15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0),
        );
        lengths = _mm_add_epi8(lengths, classify(_mm_blendv_epi8(_mm_set1_epi8(-128), bytes, mask)));
    }
    widths = _mm_or_si128(widths, lengths);
    total = _mm_add_epi64(
        total,
        _mm_sad_epu8(_mm_and_si128(lengths, _mm_set1_epi8(15)), _mm_setzero_si128()),
    );
    let length = extra + (_mm_cvtsi128_si64(total) + _mm_extract_epi64::<1>(total)) as usize;
    let all_pairs = _mm_testz_si128(widths, _mm_set1_epi8(-16)) != 0;
    Shape::new(text.len(), length, all_pairs, |limit| {
        let excess = _mm_subs_epu8(max, _mm_set1_epi8(limit as i8));
        _mm_testz_si128(excess, excess) == 0
    })
}

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
fn store<T: Copy>(output: &mut [MaybeUninit<T>], position: &mut usize, value: __m128i, count: usize) {
    let slots = &mut output[*position..][..count];
    let bytes = core::mem::size_of_val(slots);
    assert!(bytes <= 16);
    // SAFETY: Only write the exact length of the selected output slice.
    unsafe { store_partial(slots.as_mut_ptr().cast(), value, bytes) };
    *position += count;
}

#[target_feature(enable = "sse4.1")]
#[inline]
fn copy_ascii(source: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut offset = 0;
    while offset < source.len() {
        let start = offset.min(source.len() - 64);
        let block = source[start..].first_chunk::<64>().unwrap();
        // SAFETY: The entire block is readable. Check the output
        // capacity before copying one unit per ASCII byte.
        unsafe {
            let [a, b, c, d] = [0, 16, 32, 48].map(|i| _mm_loadu_si128(block.as_ptr().add(i).cast()));
            if _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(c, d))) != 0 {
                break;
            }
            assert!(start + 64 <= output.len());
            let dest = output.as_mut_ptr().add(start);
            _mm_storeu_si128(dest.cast(), a);
            _mm_storeu_si128(dest.add(16).cast(), b);
            _mm_storeu_si128(dest.add(32).cast(), c);
            _mm_storeu_si128(dest.add(48).cast(), d);
        }
        offset = start + 64;
    }
    offset
}

/// # Safety
///
/// The input must be valid UTF-8 representing only Latin-1 characters.
/// The output must have room for one byte per character.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn decode_latin1(text: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut tail = text;
    let mut previous = _mm_setzero_si128();
    let mut written = 0;
    let compress = |bytes, previous, active: u32| {
        let from_upper = _mm_cmpeq_epi8(_mm_alignr_epi8::<15>(bytes, previous), _mm_set1_epi8(-61));
        let decoded = _mm_add_epi8(bytes, _mm_and_si128(from_upper, _mm_set1_epi8(64)));
        let leads = _mm_cmpeq_epi8(_mm_and_si128(bytes, _mm_set1_epi8(-2)), _mm_set1_epi8(-62));
        let keep = !(_mm_movemask_epi8(leads) as u32) & active;
        // SAFETY: A PACK row is 16 bytes. Its word i consists of the
        // indices 2*i and 2*i+1. Shift right by nine to recover i.
        let order = |mask: u8| _mm_srli_epi16::<9>(unsafe { _mm_loadu_si128(PACK[usize::from(mask)].as_ptr().cast()) });
        let lower = order(keep as u8);
        let upper = _mm_add_epi16(order((keep >> 8) as u8), _mm_set1_epi16(8));
        let indices = _mm_packus_epi16(lower, upper);
        let result = _mm_shuffle_epi8(decoded, indices);
        (result, (keep as u8).count_ones() as usize, keep.count_ones() as usize)
    };
    // SAFETY: Load 16 bytes. The last eight and at least eight more
    // bytes account for at least eight output characters. Overlap the
    // stores and leave any surplus slots for the following iteration.
    while tail.len() >= 24 {
        let input = unsafe { _mm_loadu_si128(tail.as_ptr().cast()) };
        if _mm_movemask_epi8(input) == 0 {
            if tail.len() >= 128 {
                // SAFETY: Dispatch to AVX2 only when supported.
                let copied = if is_x86_feature_detected!("avx2") {
                    unsafe { avx2::copy_ascii(tail, &mut output[written..]) }
                } else {
                    copy_ascii(tail, &mut output[written..])
                };
                if copied > 0 {
                    tail = &tail[copied..];
                    written += copied;
                    previous = input;
                    continue;
                }
            }
            unsafe {
                _mm_storeu_si128(output.as_mut_ptr().add(written).cast(), input);
            }
            written += 16;
        } else {
            if tail.len() >= 96 && is_x86_feature_detected!("avx2") {
                // SAFETY: Keep the block spanning any unfinished sequence
                // and pass the entire remaining destination.
                let (consumed, produced, last) = unsafe { avx2::decode_latin1(tail, &mut output[written..], previous) };
                tail = &tail[consumed..];
                written += produced;
                previous = last;
                continue;
            }
            let (result, count, length) = compress(input, previous, 0xffff);
            unsafe {
                let dest = output.as_mut_ptr().add(written);
                _mm_storel_epi64(dest.cast(), result);
                _mm_storel_epi64(dest.add(count).cast(), _mm_srli_si128::<8>(result));
            }
            written += length;
        }
        tail = &tail[16..];
        previous = input;
    }
    while !tail.is_empty() {
        let (bytes, byte_count) = if let Some(first) = tail.first_chunk::<16>() {
            // SAFETY: The chunk contains a full vector.
            (unsafe { _mm_loadu_si128(first.as_ptr().cast()) }, 16)
        } else {
            (partial(tail), tail.len())
        };
        if _mm_movemask_epi8(bytes) == 0 {
            store(output, &mut written, bytes, byte_count);
        } else {
            let (result, count, length) = compress(bytes, previous, (1 << byte_count) - 1);
            store(output, &mut written, result, count);
            if byte_count > 8 {
                store(output, &mut written, _mm_srli_si128::<8>(result), length - count);
            }
        }
        tail = &tail[byte_count..];
        previous = bytes;
    }
    written
}

#[target_feature(enable = "sse4.1")]
#[inline]
fn widen_ascii(source: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    let mut offset = 0;
    let last = source.len() - 64;
    while offset < source.len() {
        let start = offset.min(last);
        let block = source[start..].first_chunk::<64>().unwrap();
        // SAFETY: The entire block is readable. Check the output
        // capacity before copying one unit per ASCII byte.
        unsafe {
            let [a, b, c, d] = [0, 16, 32, 48].map(|i| _mm_loadu_si128(block.as_ptr().add(i).cast()));
            if _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(a, b), _mm_or_si128(c, d))) != 0 {
                break;
            }
            assert!(start + 64 <= output.len());
            for (i, data) in [a, b, c, d].into_iter().enumerate() {
                let dest = output.as_mut_ptr().add(start + 16 * i);
                _mm_storeu_si128(dest.cast(), _mm_cvtepu8_epi16(data));
                _mm_storeu_si128(dest.add(8).cast(), _mm_unpackhi_epi8(data, _mm_setzero_si128()));
            }
        }
        offset = start + 64;
    }
    offset
}

#[target_feature(enable = "ssse3,sse4.1")]
fn fixed(text: &[u8], output: &mut [MaybeUninit<u16>]) -> (usize, usize) {
    let continuations = |v| _mm_movemask_epi8(_mm_cmplt_epi8(v, _mm_set1_epi8(-64)));
    let mut tail = text;
    let mut produced = 0;
    // A repeating continuation mask proves a fixed stride except
    // for the last sequence, which might extend past the block.
    // SAFETY: Load full blocks and check the capacity for 16 units
    // before each pair of stores.
    match text[0] {
        0xc2..=0xdf => {
            while let Some(block) = tail.first_chunk::<32>() {
                let first = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
                let second = unsafe { _mm_loadu_si128(block.as_ptr().add(16).cast()) };
                if (continuations(first) ^ 0xaaaa) | (continuations(second) ^ 0xaaaa) != 0 || block[30] >= 0xe0 {
                    break;
                }
                // Multiply adjacent byte pairs by [64, 1] and remove
                // the UTF-8 markers 0xc0 * 64 + 0x80.
                let expand =
                    |input| _mm_sub_epi16(_mm_maddubs_epi16(input, _mm_set1_epi16(0x0140)), _mm_set1_epi16(0x3080));
                assert!(produced + 16 <= output.len());
                unsafe {
                    let dest = output.as_mut_ptr().add(produced);
                    _mm_storeu_si128(dest.cast(), expand(first));
                    _mm_storeu_si128(dest.add(8).cast(), expand(second));
                }
                produced += 16;
                tail = &tail[32..];
            }
        }
        0xe0..=0xef => {
            while let Some(block) = tail.first_chunk::<48>() {
                let first = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
                let second = unsafe { _mm_loadu_si128(block.as_ptr().add(16).cast()) };
                let third = unsafe { _mm_loadu_si128(block.as_ptr().add(32).cast()) };
                if (continuations(first) ^ 0x6db6) | (continuations(second) ^ 0xb6db) | (continuations(third) ^ 0xdb6d)
                    != 0
                    || block[45] >= 0xf0
                {
                    break;
                }
                // Gather the lead nibbles and multiply pairs of
                // continuation bytes as above. Their bias is 0x2080.
                let expand = |a, b| {
                    let prefix = _mm_or_si128(
                        _mm_shuffle_epi8(
                            a,
                            _mm_setr_epi8(0, -1, 3, -1, 6, -1, 9, -1, -1, -1, -1, -1, -1, -1, -1, -1),
                        ),
                        _mm_shuffle_epi8(
                            b,
                            _mm_setr_epi8(-1, -1, -1, -1, -1, -1, -1, -1, 4, -1, 7, -1, 10, -1, 13, -1),
                        ),
                    );
                    let rest = _mm_or_si128(
                        _mm_shuffle_epi8(
                            a,
                            _mm_setr_epi8(1, 2, 4, 5, 7, 8, 10, 11, -1, -1, -1, -1, -1, -1, -1, -1),
                        ),
                        _mm_shuffle_epi8(
                            b,
                            _mm_setr_epi8(-1, -1, -1, -1, -1, -1, -1, -1, 5, 6, 8, 9, 11, 12, 14, 15),
                        ),
                    );
                    let base = _mm_sub_epi16(_mm_slli_epi16::<12>(prefix), _mm_set1_epi16(0x2080));
                    _mm_add_epi16(base, _mm_maddubs_epi16(rest, _mm_set1_epi16(0x0140)))
                };
                assert!(produced + 16 <= output.len());
                unsafe {
                    let dest = output.as_mut_ptr().add(produced);
                    _mm_storeu_si128(dest.cast(), expand(first, _mm_alignr_epi8::<8>(second, first)));
                    _mm_storeu_si128(dest.add(8).cast(), expand(_mm_alignr_epi8::<8>(third, second), third));
                }
                produced += 16;
                tail = &tail[48..];
            }
        }
        _ => {}
    }
    (text.len() - tail.len(), produced)
}

/// # Safety
///
/// The input must be valid UTF-8 or WTF-8. The output must hold its
/// full UTF-16 encoding.
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) unsafe fn decode_utf16(text: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    // Look past a possible four-byte sequence at the start. Dense
    // multibyte text benefits from going straight to the full decoder.
    if text.len() >= 32 && (text[0].is_ascii() || text[4].is_ascii()) {
        let (consumed, prefix) = decode_ascii_runs::<true>(text, output);
        let tail = &text[consumed..];
        if tail.is_empty() {
            return prefix;
        }
        let output = &mut output[prefix..];
        if tail.len() <= 4 {
            return prefix + super::checked::scalar_checked_utf16::<true>(tail, output).unwrap();
        }
        // SAFETY: The suffix is valid and the destination has room.
        return prefix + unsafe { decode_tail(tail, output) };
    }
    // SAFETY: The caller guarantees valid input and sufficient capacity.
    unsafe { decode_tail(text, output) }
}

#[target_feature(enable = "ssse3,sse4.1,popcnt")]
unsafe fn decode_tail(text: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    let mut tail = text;
    let mut previous = _mm_setzero_si128();
    let mut written = 0;
    if tail.len() >= 64 && matches!(tail[0], 0xc2..=0xef) {
        let (used, units) = fixed(tail, output);
        tail = &tail[used..];
        written = units;
    }
    while !tail.is_empty() {
        let (bytes, byte_count) = if let Some(first) = tail.first_chunk::<16>() {
            // SAFETY: The chunk contains a full vector.
            (unsafe { _mm_loadu_si128(first.as_ptr().cast()) }, 16)
        } else {
            (partial(tail), tail.len())
        };
        let sign = _mm_movemask_epi8(bytes);
        if sign == 0 && tail.len() >= 64 {
            // An ASCII byte always starts a new character. A long
            // ASCII run can follow a dense non-ASCII prefix.
            let (consumed, units) = decode_ascii_runs::<true>(tail, &mut output[written..]);
            tail = &tail[consumed..];
            written += units;
            previous = _mm_setzero_si128();
            continue;
        }

        if sign != 0 && tail.len() >= 96 && is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 is available, the previous bytes are carried
            // across blocks, and the destination has room for all units.
            let (consumed, produced, last) = unsafe { avx2::decode_utf16(tail, &mut output[written..], previous) };
            tail = &tail[consumed..];
            written += produced;
            previous = last;
            continue;
        }
        tail = &tail[byte_count..];
        if sign == 0 {
            store(output, &mut written, _mm_cvtepu8_epi16(bytes), byte_count.min(8));
            if byte_count > 8 {
                store(
                    output,
                    &mut written,
                    _mm_unpackhi_epi8(bytes, _mm_setzero_si128()),
                    byte_count - 8,
                );
            }
            previous = bytes;
            continue;
        }
        let back_one = _mm_alignr_epi8::<15>(bytes, previous);
        let non_ascii = _mm_cmplt_epi8(bytes, _mm_setzero_si128());
        let mut low_byte = _mm_or_si128(
            _mm_and_si128(bytes, _mm_set1_epi8(0x3f)),
            _mm_and_si128(_mm_slli_epi16::<6>(back_one), _mm_set1_epi8(-64)),
        );
        low_byte = _mm_blendv_epi8(bytes, low_byte, non_ascii);
        let mut high_byte = _mm_and_si128(_mm_srli_epi16::<2>(back_one), _mm_set1_epi8(15));
        let active = (1u32 << byte_count) - 1;
        let category = |v, mask| _mm_cmpeq_epi8(_mm_and_si128(v, _mm_set1_epi8(mask)), _mm_set1_epi8(mask));
        let discard = _mm_or_si128(category(bytes, -64), category(back_one, -32));
        let keep = !(_mm_movemask_epi8(discard) as u32) & active;
        let back_two = _mm_alignr_epi8::<14>(bytes, previous);
        let triple = category(back_two, -32);
        high_byte = _mm_or_si128(
            high_byte,
            _mm_and_si128(triple, _mm_and_si128(_mm_slli_epi16::<4>(back_two), _mm_set1_epi8(-16))),
        );
        {
            let back_three = _mm_alignr_epi8::<13>(bytes, previous);
            let high_surrogate = category(back_two, -16);
            let low_surrogate = category(back_three, -16);
            if _mm_movemask_epi8(_mm_or_si128(high_surrogate, low_surrogate)) != 0 {
                high_byte = _mm_or_si128(high_byte, _mm_and_si128(low_surrogate, _mm_set1_epi8(0xdcu8 as i8)));
                let surrogate_low_byte = _mm_or_si128(
                    _mm_and_si128(_mm_srli_epi16::<4>(bytes), _mm_set1_epi8(3)),
                    _mm_and_si128(_mm_slli_epi16::<2>(back_one), _mm_set1_epi8(-4)),
                );
                low_byte = _mm_blendv_epi8(
                    low_byte,
                    _mm_add_epi8(surrogate_low_byte, _mm_set1_epi8(-64)),
                    high_surrogate,
                );
                let adjustment = _mm_cmpgt_epi8(back_one, _mm_set1_epi8(0x8fu8 as i8));
                let value = _mm_sub_epi8(back_two, adjustment);
                high_byte = _mm_blendv_epi8(high_byte, _mm_add_epi8(value, _mm_set1_epi8(-25)), high_surrogate);
            }
        }
        previous = bytes;
        high_byte = _mm_and_si128(high_byte, non_ascii);
        // SAFETY: Each packing table row has 16 bytes.
        let compact = |data, mask: u8| {
            _mm_shuffle_epi8(data, unsafe {
                _mm_loadu_si128(PACK[usize::from(mask)].as_ptr().cast())
            })
        };
        let first = compact(_mm_unpacklo_epi8(low_byte, high_byte), keep as u8);
        let second = compact(_mm_unpackhi_epi8(low_byte, high_byte), (keep >> 8) as u8);
        let left_length = (keep as u8).count_ones() as usize;
        let length = keep.count_ones() as usize;
        if tail.len() >= 24 {
            debug_assert!(written + left_length + 8 <= output.len());
            // SAFETY: The next 24 bytes alone require at least eight
            // more units. The next iteration overwrites any surplus.
            unsafe {
                let dest = output.as_mut_ptr().add(written);
                _mm_storeu_si128(dest.cast(), first);
                _mm_storeu_si128(dest.add(left_length).cast(), second);
            }
            written += length;
        } else {
            store(output, &mut written, first, left_length);
            if byte_count > 8 {
                store(output, &mut written, second, length - left_length);
            }
        }
    }
    written
}
