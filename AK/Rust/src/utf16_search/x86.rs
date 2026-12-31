/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::mask_offset;
use core::arch::x86_64::*;

#[inline(always)]
fn scan_blocks<const REVERSE: bool, const N: usize, T>(
    heads: &[T],
    tails: &[T],
    check: impl Fn(&[T; N], &[T; N]) -> u64,
) -> Option<usize> {
    const { assert!(N == 64 || N == 32) }
    assert_eq!(heads.len(), tails.len());
    assert!(heads.len() >= N);
    let scan = |start: usize| {
        // SAFETY: Both slices have the same length and hold at least one
        // block. The two edge reads start at 0 or len - N. In the loops,
        // remaining is at most len and each group of one or four blocks
        // fits entirely in the remaining region. Arrays have T's alignment.
        debug_assert!(start <= heads.len() - N);
        unsafe {
            check(
                &*heads.as_ptr().add(start).cast::<[T; N]>(),
                &*tails.as_ptr().add(start).cast::<[T; N]>(),
            )
        }
    };
    let start = if REVERSE { heads.len() - N } else { 0 };
    if let Some(i) = mask_offset::<REVERSE>(scan(start)) {
        return Some(start + i);
    }
    // After the first block, test four masks per branch. Only revisit
    // individual blocks when we know the group contains a candidate.
    let mut remaining = heads.len() - N;
    while remaining >= 4 * N {
        let start = if REVERSE {
            remaining - 4 * N
        } else {
            heads.len() - remaining
        };
        let m0 = scan(start);
        let m1 = scan(start + N);
        let m2 = scan(start + 2 * N);
        let m3 = scan(start + 3 * N);
        if m0 | m1 | m2 | m3 != 0 {
            break;
        }
        remaining -= 4 * N;
    }
    while remaining >= N {
        let start = if REVERSE {
            remaining - N
        } else {
            heads.len() - remaining
        };
        if let Some(i) = mask_offset::<REVERSE>(scan(start)) {
            return Some(start + i);
        }
        remaining -= N;
    }
    if remaining == 0 {
        return None;
    }
    let start = if REVERSE { 0 } else { heads.len() - N };
    mask_offset::<REVERSE>(scan(start)).map(|i| start + i)
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn find_byte_avx2<const REVERSE: bool>(bytes: &[u8], byte: u8) -> Option<usize> {
    let needle = _mm256_set1_epi8(byte as i8);
    // SAFETY: Each input array contains a complete, possibly unaligned vector.
    let load = |a: &[u8; 32]| unsafe { _mm256_loadu_si256(a.as_ptr().cast()) };
    let equal = |input| _mm256_cmpeq_epi8(input, needle);
    let offset = |input| mask_offset::<REVERSE>(_mm256_movemask_epi8(equal(input)) as u32 as u64);
    let first = if REVERSE {
        bytes.last_chunk()
    } else {
        bytes.first_chunk()
    }
    .unwrap();
    if let Some(i) = offset(load(first)) {
        return Some(if REVERSE { bytes.len() - 32 + i } else { i });
    }
    // Aligned loads let LLVM fold each input into the compare even when
    // the rest of the crate was compiled without AVX2.
    // SAFETY: Every bit pattern is a valid __m256i. The input is initialized.
    let (leading, middle, trailing) = unsafe { bytes.align_to::<__m256i>() };
    // align_to is permitted to return a smaller middle slice. We cover
    // each unaligned edge with one full vector.
    if leading.len() > 32 || trailing.len() > 32 {
        return super::find_match::<_, REVERSE, 32>(bytes, bytes, |a, _| a == byte);
    }
    let mut remaining = middle;
    let mut start = leading.len();
    while remaining.len() >= 8 {
        let blocks = if REVERSE {
            remaining.last_chunk::<8>()
        } else {
            remaining.first_chunk::<8>()
        }
        .unwrap();
        let compare_four = |i: usize| {
            let left = _mm256_or_si256(equal(blocks[i]), equal(blocks[i + 1]));
            let right = _mm256_or_si256(equal(blocks[i + 2]), equal(blocks[i + 3]));
            _mm256_or_si256(left, right)
        };
        if _mm256_movemask_epi8(_mm256_or_si256(compare_four(0), compare_four(4))) != 0 {
            break;
        }
        if REVERSE {
            remaining = &remaining[..remaining.len() - 8];
        } else {
            remaining = &remaining[8..];
            start += 256;
        }
    }
    let mut blocks = remaining.iter().enumerate();
    let position = |(index, &block)| offset(block).map(|pos| start + index * 32 + pos);
    let at = if REVERSE {
        blocks.rev().find_map(position)
    } else {
        blocks.find_map(position)
    };
    if at.is_some() {
        return at;
    }
    if REVERSE {
        if leading.is_empty() {
            return None;
        }
        offset(load(bytes.first_chunk().unwrap()))
    } else {
        if trailing.is_empty() {
            return None;
        }
        offset(load(bytes.last_chunk().unwrap())).map(|i| bytes.len() - 32 + i)
    }
}

#[cfg_attr(not(target_feature = "avx512bw"), target_feature(enable = "avx512bw"))]
#[cfg_attr(target_feature = "avx512bw", inline(always))]
pub(super) unsafe fn find_bytes_avx512<const REVERSE: bool, const SINGLE: bool>(
    heads: &[u8],
    tails: &[u8],
    first: u8,
    second: u8,
) -> Option<usize> {
    let (tails, second) = if SINGLE { (heads, first) } else { (tails, second) };
    if heads.len() >= 64 {
        // SAFETY: Both arrays contain a complete 64-byte vector.
        let matching = |a: &[u8; 64], b: &[u8; 64]| unsafe {
            let left = _mm512_cmpeq_epi8_mask(_mm512_loadu_si512(a.as_ptr().cast()), _mm512_set1_epi8(first as i8));
            let right = _mm512_cmpeq_epi8_mask(_mm512_loadu_si512(b.as_ptr().cast()), _mm512_set1_epi8(second as i8));
            left & right
        };
        return scan_blocks::<REVERSE, 64, _>(heads, tails, matching);
    }

    assert_eq!(heads.len(), tails.len());
    let mask = (1u64 << heads.len()) - 1;
    // SAFETY: The mask enables exactly the lanes present in both
    // slices. Also filter the result when searching for zero.
    let equal = |units: &[u8], byte: u8| unsafe {
        let input = _mm512_maskz_loadu_epi8(mask, units.as_ptr().cast());
        _mm512_cmpeq_epi8_mask(input, _mm512_set1_epi8(byte as i8))
    };
    mask_offset::<REVERSE>(mask & equal(heads, first) & equal(tails, second))
}

#[cfg_attr(not(target_feature = "avx512bw"), target_feature(enable = "avx512bw"))]
#[cfg_attr(target_feature = "avx512bw", inline(always))]
pub(super) unsafe fn find_words_avx512<const REVERSE: bool, const SINGLE: bool>(
    heads: &[u16],
    tails: &[u16],
    first: u16,
    second: u16,
) -> Option<usize> {
    let (tails, second) = if SINGLE { (heads, first) } else { (tails, second) };
    if heads.len() >= 32 {
        // SAFETY: Both arrays contain a complete 64-byte vector.
        let matching = |a: &[u16; 32], b: &[u16; 32]| unsafe {
            let left = _mm512_cmpeq_epi16_mask(_mm512_loadu_si512(a.as_ptr().cast()), _mm512_set1_epi16(first as i16));
            let right =
                _mm512_cmpeq_epi16_mask(_mm512_loadu_si512(b.as_ptr().cast()), _mm512_set1_epi16(second as i16));
            u64::from(left & right)
        };
        return scan_blocks::<REVERSE, 32, _>(heads, tails, matching);
    }

    assert_eq!(heads.len(), tails.len());
    let mask = (1u32 << heads.len()) - 1;
    // SAFETY: The mask enables exactly the lanes present in both
    // slices. Also filter the result when searching for zero.
    let equal = |units: &[u16], word: u16| unsafe {
        let input = _mm512_maskz_loadu_epi16(mask, units.as_ptr().cast());
        _mm512_cmpeq_epi16_mask(input, _mm512_set1_epi16(word as i16))
    };
    mask_offset::<REVERSE>(u64::from(mask & equal(heads, first) & equal(tails, second)))
}
