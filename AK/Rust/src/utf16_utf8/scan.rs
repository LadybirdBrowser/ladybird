/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Count and validate surrogate pairs without treating lone surrogates as pairs.

use super::Utf16View;
#[cfg(target_arch = "x86_64")]
use super::{avx2, avx512};
use core::mem::MaybeUninit;

// Most text has no surrogates. Skip whole blocks before tracking pairs.
// No pair can straddle the skipped prefix since it contains no high surrogate.
#[inline]
pub(super) fn skip_surrogate_free_prefix(mut units: &[u16]) -> &[u16] {
    if units.len() < 128 || units[0].wrapping_sub(0xd800) < 0x800 {
        return units;
    }
    while let Some((block, rest)) = units.split_first_chunk::<128>() {
        if (0..32).fold(false, |found, lane| {
            let [a, b, c, d] = [block[lane], block[lane + 32], block[lane + 64], block[lane + 96]]
                .map(|unit| unit.wrapping_sub(0xd800));
            found | (a.min(b).min(c.min(d)) < 0x800)
        }) {
            break;
        }
        units = rest;
    }
    units
}

/// Whether every surrogate belongs to a high-low pair.
pub fn validate_utf16(units: &[u16]) -> bool {
    if units.len() < 2 {
        return units
            .first()
            .is_none_or(|&unit| !crate::character_types::is_unicode_surrogate(u32::from(unit)));
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: The CPU supports AVX-512BW.
        return unsafe { avx512::validate(units) };
    }
    valid_prefix(units) == units.len()
}

#[inline(always)]
fn visit_surrogates(units: &[u16], mut visit: impl FnMut(usize, u32, u32) -> bool) {
    debug_assert!(units.len() >= 4);
    #[inline(always)]
    fn masks16(units: &[u16; 16]) -> (u32, u32) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: SSE2 is enabled for this build.
        unsafe {
            super::sse::surrogate_masks(units.first_chunk().unwrap(), units.last_chunk().unwrap())
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
        {
            // SAFETY: NEON is enabled for this build.
            unsafe { super::neon::surrogate_masks(units) }
        }
        #[cfg(not(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
        )))]
        {
            let mut highs = 0;
            let mut lows = 0;
            for (i, &unit) in units.iter().enumerate() {
                highs |= u32::from((unit & 0xfc00) == 0xd800) << i;
                lows |= u32::from((unit & 0xfc00) == 0xdc00) << i;
            }
            (highs, lows)
        }
    }
    #[inline(always)]
    fn masks(units: &[u16; 32]) -> (u32, u32) {
        #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
        // SAFETY: AVX2 is enabled for this build.
        unsafe {
            super::avx2::surrogate_masks(units.first_chunk().unwrap(), units.last_chunk().unwrap())
        }
        #[cfg(not(all(target_arch = "x86_64", target_feature = "avx2")))]
        {
            let (a, b) = masks16(units.first_chunk().unwrap());
            let (c, d) = masks16(units.last_chunk().unwrap());
            (a | (c << 16), b | (d << 16))
        }
    }
    let (blocks, tail) = units.as_chunks::<32>();
    for (i, block) in blocks.iter().enumerate() {
        let (highs, lows) = masks(block);
        if !visit(i * 32, highs, lows) {
            return;
        }
    }
    // Use overlapping loads for the final partial block, then place
    // both masks at their original offsets. The overlap is identical.
    if !tail.is_empty() {
        let (highs, lows) = if let Some(last) = units.last_chunk::<32>() {
            let (highs, lows) = masks(last);
            let shift = 32 - tail.len();
            (highs >> shift, lows >> shift)
        } else if let Some(first) = tail.first_chunk::<16>() {
            let (a, b) = masks16(first);
            if tail.len() == 16 {
                (a, b)
            } else {
                let (c, d) = masks16(tail.last_chunk().unwrap());
                let shift = tail.len() - 16;
                (a | (c << shift), b | (d << shift))
            }
        } else if let Some(first) = tail.first_chunk::<8>() {
            let mut block = [0u16; 16];
            block[..8].copy_from_slice(first);
            block[8..].copy_from_slice(tail.last_chunk::<8>().unwrap());
            let (highs, lows) = masks16(&block);
            let shift = 16 - tail.len();
            let join = |mask: u32| (mask & 0xff) | ((mask & 0xff00) >> shift);
            (join(highs), join(lows))
        } else {
            let first = tail.first_chunk::<4>().unwrap();
            let mut block = [0; 16];
            block[..4].copy_from_slice(first);
            block[4..8].copy_from_slice(tail.last_chunk::<4>().unwrap());
            let (highs, lows) = masks16(&block);
            let join = |mask: u32| (mask & 15) | ((mask & 240) >> (8 - tail.len()));
            (join(highs), join(lows))
        };
        visit(blocks.len() * 32, highs, lows);
    }
}

pub(super) fn valid_prefix(units: &[u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: The CPU supports AVX-512BW.
        return unsafe { avx512::valid_prefix(units) };
    }
    let suffix = skip_surrogate_free_prefix(units);
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    let suffix = if suffix.len() >= 64 {
        // If the first two units already identify an unpaired surrogate,
        // there is no need to test a whole block.
        let offset = units.len() - suffix.len();
        if crate::unicode_utils::is_utf16_low_surrogate(suffix[0]) {
            return offset;
        }
        let second_is_low = crate::unicode_utils::is_utf16_low_surrogate(suffix[1]);
        if crate::unicode_utils::is_utf16_high_surrogate(suffix[0]) != second_is_low {
            return offset + usize::from(second_is_low);
        }
        // SAFETY: NEON is enabled for this build.
        unsafe { super::neon::skip_valid_blocks(suffix) }
    } else {
        suffix
    };
    if suffix.len() < 4 {
        let mut pending = false;
        for (i, &unit) in suffix.iter().enumerate() {
            if pending != ((unit & 0xfc00) == 0xdc00) {
                return units.len() - suffix.len() + i - usize::from(pending);
            }
            pending = (unit & 0xfc00) == 0xd800;
        }
        return units.len() - usize::from(pending);
    }
    let mut pending = 0u32;
    // Each high surrogate requires a low surrogate one lane later. The
    // first mismatch identifies either a lone low, or the position after
    // a lone high. Carry lane 31 to the next block.
    let mut length = units.len();
    visit_surrogates(suffix, |base, highs, lows| {
        let expected = (highs << 1) | pending;
        let mismatch = expected ^ lows;
        if mismatch != 0 {
            let index = mismatch.trailing_zeros();
            length = units.len() - suffix.len() + base + index as usize - ((expected >> index) & 1) as usize;
            pending = 0;
            return false;
        }
        pending = highs >> 31;
        true
    });
    length - pending as usize
}

#[inline(always)]
#[cfg(target_arch = "x86_64")]
pub(super) fn repair_blocks<const N: usize>(
    units: &[u16],
    output: &mut [MaybeUninit<u16>],
    masks: impl Fn(&[u16; N], &[u16; N]) -> (u32, u32),
    replace: impl Fn([u16; N], u16) -> [u16; N],
) {
    const {
        assert!(N == 8 || N == 16);
    }
    let length = units.len();
    assert!(length >= 2 * N && output.len() >= length);
    let mut start = 0;
    let mut pending = 0u32;
    // Overlap the last block so we can use full-width stores throughout.
    // On overlap the high-surrogate carry comes from the unit preceding
    // this block, not the last unit of the previous block.
    let last = length - 2 * N;
    loop {
        if start > last {
            start = last;
            pending = u32::from(units[start - 1] >> 10 == 0x36);
        }
        let block = &units[start..start + 2 * N];
        let mut first = *block.first_chunk::<N>().unwrap();
        let mut second = *block.last_chunk::<N>().unwrap();
        let (highs, lows) = masks(&first, &second);
        let expected = (highs << 1) | pending;
        // Each mismatch marks a lone low, or the lane following a lone
        // high. Defer the last high until we see the next block.
        let mismatch = (expected ^ lows) & (u32::MAX >> (32 - 2 * N));
        if mismatch != 0 {
            let bad = (lows & mismatch) | (highs & (mismatch >> 1));
            if pending & mismatch != 0 {
                output[start - 1].write(0xfffd);
            }
            first = replace(first, bad as u16);
            second = replace(second, (bad >> N) as u16);
        }
        pending = highs >> (2 * N - 1);
        let block = &mut output[start..start + 2 * N];
        block[..N].write_copy_of_slice(&first);
        block[N..].write_copy_of_slice(&second);
        start += 2 * N;
        if start >= length {
            break;
        }
    }
    if pending != 0 {
        output[length - 1].write(0xfffd);
    }
}

#[inline]
pub(super) fn repair(units: &[u16], dest: &mut [MaybeUninit<u16>]) {
    assert!(dest.len() >= units.len());
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    if units.len() >= 64 {
        // SAFETY: NEON is enabled for this target.
        unsafe { super::neon::repair(units, dest) };
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx512bw") {
            // SAFETY: The CPU supports AVX-512BW and there's space for every unit.
            unsafe { avx512::repair(units, dest.as_mut_ptr().cast()) };
            return;
        }
        if units.len() >= 32 && is_x86_feature_detected!("avx2") {
            // SAFETY: The CPU supports AVX2.
            unsafe { avx2::repair(units, dest) };
            return;
        }
        if units.len() >= 16 && is_x86_feature_detected!("sse4.1") {
            // SAFETY: The CPU supports SSE4.1.
            unsafe { super::sse::repair(units, dest) };
            return;
        }
    }
    portable_repair(units, dest);
}

#[inline]
pub(super) fn portable_repair(units: &[u16], dest: &mut [MaybeUninit<u16>]) {
    #[inline]
    fn repaired(previous: u16, unit: u16, next: u16) -> u16 {
        let lone_high = (unit >> 10 == 0x36) & (next >> 10 != 0x37);
        let lone_low = (unit >> 10 == 0x37) & (previous >> 10 != 0x36);
        if lone_high | lone_low { 0xfffd } else { unit }
    }

    let dest = &mut dest[..units.len()];
    let length = units.len();
    match *units {
        [] => {}
        [unit] => {
            dest[0].write(repaired(0, unit, 0));
        }
        _ => {
            dest[0].write(repaired(0, units[0], units[1]));
            // Each lane depends only on its two neighbors. This lets LLVM
            // vectorize both the checks and the selection of U+FFFD.
            for (window, slot) in units.array_windows::<3>().zip(&mut dest[1..length - 1]) {
                let &[previous, unit, next] = window;
                slot.write(repaired(previous, unit, next));
            }
            dest[length - 1].write(repaired(units[length - 2], units[length - 1], 0));
        }
    }
}

#[inline]
pub(crate) fn count_surrogate_pairs(units: &[u16]) -> usize {
    match units {
        [] | [_] => 0,
        [first, second] => usize::from(
            crate::unicode_utils::is_utf16_high_surrogate(*first)
                & crate::unicode_utils::is_utf16_low_surrogate(*second),
        ),
        _ => count_pairs_in_slice(units),
    }
}

fn count_pairs_in_slice(units: &[u16]) -> usize {
    // On short inputs a second pass costs more than tracking pairs
    // directly, even when the first surrogate is near the end.
    let units = if units.len() >= 512 {
        skip_surrogate_free_prefix(units)
    } else {
        units
    };
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vbmi") {
        // SAFETY: The CPU supports AVX-512BW and VBMI.
        return unsafe { avx512::count_surrogate_pairs(units) };
    }
    #[cfg(target_arch = "x86_64")]
    if units.len() >= 16 && super::has_sse4_1_with_popcnt() {
        if units.len() >= 32 && is_x86_feature_detected!("avx2") {
            // SAFETY: The CPU supports AVX2 and POPCNT.
            return unsafe { avx2::count_surrogate_pairs(units) };
        }
        // SAFETY: The CPU supports SSSE3, SSE4.1 and POPCNT.
        return unsafe { super::sse::count_surrogate_pairs(units) };
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    if units.len() >= 16 {
        // SAFETY: NEON is enabled for this build.
        return unsafe { super::neon::count_surrogate_pairs(units) };
    }
    if units.len() < 4 {
        let mut count = 0;
        for pair in units.windows(2) {
            count += usize::from(((pair[0] & 0xfc00) == 0xd800) & ((pair[1] & 0xfc00) == 0xdc00));
        }
        return count;
    }
    let mut pending = 0u32;
    let mut pairs = 0;
    visit_surrogates(units, |_, highs, lows| {
        pairs += (((highs << 1) | pending) & lows).count_ones() as usize;
        pending = highs >> 31;
        true
    });
    pairs
}

impl Utf16View<'_> {
    /// Return a replacement only if the caller needs to change the string.
    pub fn replace_unpaired_surrogates(self) -> Option<crate::Utf16String> {
        let Self::Utf16(units) = self else { return None };
        let valid = valid_prefix(units);
        if valid == units.len() {
            return None;
        }
        if units.len() <= crate::MAX_SHORT_UTF16_LENGTH {
            let mut output = [MaybeUninit::new(0); crate::MAX_SHORT_UTF16_LENGTH];
            repair(units, &mut output[..units.len()]);
            // SAFETY: Each unit was initialized to zero or overwritten by repair().
            let repaired = output.map(|unit| unsafe { unit.assume_init() });
            return Some(crate::Utf16String::from_utf16(&repaired[..units.len()]));
        }
        let result = crate::Utf16String::create_uninitialized(units.len(), crate::StorageKind::Utf16);
        // SAFETY: This fresh allocation has room for exactly units.len()
        // wide code units. The copy and repair initialize every unit.
        let dest = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), units.len()) };
        // The valid prefix ends on a code point boundary. Only inspect the
        // suffix for further unpaired surrogates.
        dest[..valid].write_copy_of_slice(&units[..valid]);
        repair(&units[valid..], &mut dest[valid..]);
        Some(result)
    }
}
