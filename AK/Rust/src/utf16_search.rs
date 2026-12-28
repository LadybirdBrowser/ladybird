/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod dense;
#[cfg(target_arch = "x86_64")]
mod x86;

use crate::Utf16View;
use crate::utf16_view::{differing_block, find_matching_block};

impl Utf16View<'_> {
    /// The offset in code units of the first occurrence of `needle`.
    #[inline]
    pub fn find(self, needle: Self) -> Option<usize> {
        self.search::<false>(needle)
    }

    /// The offset in code units of the last occurrence of `needle`, including overlapping matches.
    #[inline]
    pub fn rfind(self, needle: Self) -> Option<usize> {
        self.search::<true>(needle)
    }

    /// Offset of the first matching code unit. The predicate must be pure.
    /// SIMD scans can evaluate it more than once or in any order.
    #[inline]
    pub fn position(self, predicate: impl Fn(u16) -> bool) -> Option<usize> {
        self.find_matching::<false>(predicate)
    }

    /// Yield every position that matches the predicate. As for `position`,
    /// the predicate must be pure. Keep any later matches in the block
    /// so the next call can return them without scanning it again.
    #[inline]
    pub fn matching_positions(self, predicate: impl Fn(u16) -> bool) -> impl Iterator<Item = usize> {
        const BYTE_LANES: usize = 64;
        const WORD_LANES: usize = 32;
        let mut next = 0;
        let mut start = 0;
        let mut pending = 0u64;
        core::iter::from_fn(move || {
            if pending == 0 {
                if next >= self.len() {
                    return None;
                }
                (start, pending) = match self {
                    Self::Latin1(bytes) => next_matches::<_, BYTE_LANES>(bytes, next, &predicate),
                    Self::Utf16(units) => next_matches::<_, WORD_LANES>(units, next, &predicate),
                };
                if pending == 0 {
                    next = self.len();
                    return None;
                }
                next = start
                    + match self {
                        Self::Latin1(_) => BYTE_LANES,
                        Self::Utf16(_) => WORD_LANES,
                    };
            }
            let bit = pending.trailing_zeros();
            pending &= pending - 1;
            Some(start + bit as usize)
        })
    }

    /// Like `position`, starting from the end of the string.
    #[inline]
    pub fn rposition(self, predicate: impl Fn(u16) -> bool) -> Option<usize> {
        self.find_matching::<true>(predicate)
    }

    #[inline]
    fn find_matching<const REVERSE: bool>(self, predicate: impl Fn(u16) -> bool) -> Option<usize> {
        match self {
            Self::Latin1(bytes) if bytes.len() >= 64 => {
                find_match::<_, REVERSE, 64>(bytes, bytes, |a, _| predicate(u16::from(a)))
            }
            Self::Latin1(bytes) => find_match::<_, REVERSE, 16>(bytes, bytes, |a, _| predicate(u16::from(a))),
            Self::Utf16(units) => find_match::<_, REVERSE, 32>(units, units, |a, _| predicate(a)),
        }
    }

    #[inline]
    pub fn find_code_unit(self, unit: u16) -> Option<usize> {
        self.search_unit::<false>(unit)
    }

    #[inline]
    fn search_unit<const REVERSE: bool>(self, unit: u16) -> Option<usize> {
        match self {
            Self::Latin1(bytes) => {
                let byte = u8::try_from(unit).ok()?;
                find_bytes::<REVERSE, true>(bytes, bytes, byte, byte)
            }
            Self::Utf16(units) => find_words::<REVERSE, true>(units, units, unit, unit),
        }
    }

    #[inline]
    fn search<const REVERSE: bool>(self, needle: Self) -> Option<usize> {
        let length = needle.len();
        if length == 0 {
            return Some(if REVERSE { self.len() } else { 0 });
        }
        if length == 1 {
            return self.search_unit::<REVERSE>(needle.unit(0));
        }
        if length >= self.len() {
            return (self == needle).then_some(0);
        }
        self.search_substring::<REVERSE>(needle)
    }

    // Called only after comparing two equal-length views that differ.
    #[inline(never)]
    fn first_difference(self, other: Self) -> usize {
        fn offset<T: Copy + Into<u16>, U: Copy + Into<u16>>(a: &[T], b: &[U]) -> usize {
            let at = differing_block(a, b, |x, y| x.into() == y.into()).unwrap();
            at + a[at..]
                .iter()
                .zip(&b[at..])
                .position(|(&x, &y)| x.into() != y.into())
                .unwrap()
        }
        match (self, other) {
            (Self::Latin1(a), Self::Latin1(b)) => offset(a, b),
            (Self::Utf16(a), Self::Utf16(b)) => offset(a, b),
            (Self::Latin1(a), Self::Utf16(b)) | (Self::Utf16(b), Self::Latin1(a)) => offset(a, b),
        }
    }

    #[inline(never)]
    fn different_unit_offset(self, first: u16) -> Option<usize> {
        fn find<T: Copy + Eq>(units: &[T], first: T) -> Option<usize> {
            let at = if units.len() >= 32 {
                find_matching_block::<_, _, false, 32>(units, units, |a, _| a != first)?
            } else {
                0
            };
            units[at..].iter().position(|&a| a != first).map(|i| at + i)
        }
        match self {
            Self::Latin1(bytes) => find(bytes, first as u8),
            Self::Utf16(units) => find(units, first),
        }
    }

    fn search_substring<const REVERSE: bool>(self, needle: Self) -> Option<usize> {
        let length = needle.len();
        let first = needle.unit(0);
        let edge = if REVERSE { self.len() - length } else { 0 };
        if self.unit(edge) == first && self.slice(edge..edge + length) == needle {
            return Some(edge);
        }
        // Compare two code units in parallel. If both ends are identical,
        // an interior unit is a better filter for long runs of that character.
        let mut second_at = length - 1;
        let mut second = needle.unit(second_at);
        if second == first {
            second_at = length / 2;
            second = needle.unit(second_at);
            if length >= 8 && second == first {
                second_at = needle.different_unit_offset(first).unwrap_or(length - 1);
                second = needle.unit(second_at);
            }
        }
        if matches!(self, Self::Latin1(_)) && !needle.fits_in_latin1() {
            return None;
        }
        let at = self.find_candidate::<REVERSE>(self.len() - length + 1, first, second_at, second)?;
        if length == 2 || self.slice(at..at + length) == needle {
            return Some(at);
        }
        // For a known repeated unit no other pair would improve the filter.
        if first == second && length >= 8 {
            return self.search_dense::<REVERSE>(needle);
        }
        self.search_after_miss::<REVERSE>(needle, first, second_at, second, at)
    }

    #[inline(always)]
    fn find_candidate<const REVERSE: bool>(
        self,
        end: usize,
        first: u16,
        second_at: usize,
        second: u16,
    ) -> Option<usize> {
        match self {
            Self::Latin1(bytes) => {
                find_bytes::<REVERSE, false>(&bytes[..end], &bytes[second_at..][..end], first as u8, second as u8)
            }
            Self::Utf16(units) => {
                find_words::<REVERSE, false>(&units[..end], &units[second_at..][..end], first, second)
            }
        }
    }

    #[inline(never)]
    fn search_after_miss<const REVERSE: bool>(
        self,
        needle: Self,
        first: u16,
        mut second_at: usize,
        mut second: u16,
        failed: usize,
    ) -> Option<usize> {
        let length = needle.len();
        let mut start = if REVERSE { 0 } else { failed + 1 };
        let mut end = if REVERSE { failed } else { self.len() - length + 1 };
        let mut failures = 1;
        while start < end {
            let at = start
                + self
                    .slice(start..self.len())
                    .find_candidate::<REVERSE>(end - start, first, second_at, second)?;
            if self.slice(at..at + length) == needle {
                return Some(at);
            }
            // A gap of at least one needle length pays for the comparison.
            // Count only nearby misses so occasional false positives on a
            // long input don't force a switch away from the fast scan.
            let skipped = if REVERSE { end - at - 1 } else { at - start };
            if REVERSE {
                end = at;
            } else {
                start = at + 1;
            }
            if skipped >= length.max(32) {
                failures = 1;
                continue;
            }
            failures += 1;
            // After a second nearby miss, filter on the unit that
            // distinguished this candidate from the needle.
            if failures == 2 {
                second_at = needle.first_difference(self.slice(at..at + length));
                second = needle.unit(second_at);
            }
            if failures == 8 {
                // Both chosen characters are common. Switch to a linear-time search to
                // avoid comparing a long common prefix at every remaining offset.
                if start == end {
                    return None;
                }
                let remaining = self.slice(start..end + length - 1);
                return remaining.search_dense::<REVERSE>(needle).map(|offset| start + offset);
            }
        }
        None
    }
}

#[inline(always)]
fn mask_offset<const REVERSE: bool>(bits: u64) -> Option<usize> {
    (bits != 0).then(|| {
        if REVERSE {
            63 - bits.leading_zeros() as usize
        } else {
            bits.trailing_zeros() as usize
        }
    })
}

#[inline(always)]
fn find_bytes<const REVERSE: bool, const SINGLE: bool>(
    heads: &[u8],
    tails: &[u8],
    first: u8,
    second: u8,
) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: AVX-512BW was detected above.
        return unsafe { x86::find_bytes_avx512::<REVERSE, SINGLE>(heads, tails, first, second) };
    }
    #[cfg(target_arch = "x86_64")]
    if SINGLE && heads.len() >= 32 && is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 was detected above and the slice holds a full vector.
        return unsafe { x86::find_byte_avx2::<REVERSE>(heads, first) };
    }

    if heads.len() < 64 {
        return find_pair::<_, REVERSE, 16>(heads, tails, first, second);
    }
    find_pair::<_, REVERSE, 64>(heads, tails, first, second)
}

#[inline(always)]
fn find_words<const REVERSE: bool, const SINGLE: bool>(
    heads: &[u16],
    tails: &[u16],
    first: u16,
    second: u16,
) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: AVX-512BW was detected above.
        return unsafe { x86::find_words_avx512::<REVERSE, SINGLE>(heads, tails, first, second) };
    }

    find_pair::<_, REVERSE, 32>(heads, tails, first, second)
}

#[inline(always)]
fn find_pair<T: Copy + Eq, const REVERSE: bool, const LANES: usize>(
    heads: &[T],
    tails: &[T],
    first: T,
    second: T,
) -> Option<usize> {
    find_match::<_, REVERSE, LANES>(heads, tails, |a, b| (a == first) & (b == second))
}

#[inline(always)]
fn find_match<T: Copy, const REVERSE: bool, const LANES: usize>(
    heads: &[T],
    tails: &[T],
    pair: impl Fn(T, T) -> bool,
) -> Option<usize> {
    assert_eq!(heads.len(), tails.len());
    let mut candidates = if heads.len() >= LANES {
        let start = find_matching_block::<_, _, REVERSE, LANES>(heads, tails, &pair)?;
        // Extract the first or last set bit from the vector comparison.
        #[cfg(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
        ))]
        {
            let heads = heads[start..].first_chunk::<LANES>().unwrap();
            let tails = tails[start..].first_chunk::<LANES>().unwrap();
            let mut matches = [0u8; LANES];
            for i in 0..LANES {
                matches[i] = 0u8.wrapping_sub(u8::from(pair(heads[i], tails[i])));
            }
            let bits = matching_lanes(&matches);
            let lane = mask_offset::<REVERSE>(bits).expect("inconsistent string search predicate");
            return Some(start + lane);
        }
        #[cfg(not(any(
            target_arch = "x86_64",
            all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
        )))]
        {
            start..start + LANES
        }
    } else if heads.len() >= 8 {
        let start = find_matching_block::<_, _, REVERSE, 8>(heads, tails, &pair)?;
        start..start + 8
    } else {
        0..heads.len()
    };
    let matches = |&i: &usize| pair(heads[i], tails[i]);
    if REVERSE {
        candidates.rfind(matches)
    } else {
        candidates.find(matches)
    }
}

// Keep the block scan out of the loop that consumes the individual bits.
#[inline(never)]
fn next_matches<T: Copy + Into<u16>, const N: usize>(
    units: &[T],
    offset: usize,
    predicate: &impl Fn(u16) -> bool,
) -> (usize, u64) {
    #[inline(always)]
    fn mask<T: Copy + Into<u16>, const N: usize>(units: &[T; N], predicate: &impl Fn(u16) -> bool) -> u64 {
        let mut matches = [0u8; N];
        for (slot, &unit) in matches.iter_mut().zip(units) {
            *slot = 0u8.wrapping_sub(u8::from(predicate(unit.into())));
        }
        matching_lanes(&matches)
    }

    if units.len() < N {
        // Use an actual input unit as padding. The predicate need only
        // accept values that occur in the string.
        let mut padded = [units[0]; N];
        padded[..units.len()].copy_from_slice(units);
        return (0, mask(&padded, predicate) & ((1u64 << units.len()) - 1));
    }

    let mut start = offset;
    for block in units[offset..].as_chunks::<N>().0 {
        let bits = mask(block, predicate);
        if bits != 0 {
            return (start, bits);
        }
        start += N;
    }
    if start != units.len() {
        // Ignore the lanes already visited in the preceding block.
        let tail = units.len() - N;
        let bits = mask(units.last_chunk::<N>().unwrap(), predicate);
        return (tail, bits & (u64::MAX << (start - tail)));
    }
    (start, 0)
}

#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
#[inline(always)]
pub(super) fn matching_lanes<const N: usize>(matches: &[u8; N]) -> u64 {
    use core::arch::aarch64::*;
    const { assert!(N == 64 || N == 32 || N == 16) }
    // SAFETY: NEON is enabled and each chunk contains a full vector.
    // Pick a different bit from each byte, then sum adjacent pairs
    // three times to pack each group of eight lanes into one byte.
    unsafe {
        let bits = vcreate_u8(0x8040_2010_0804_0201);
        let mut blocks = [vdupq_n_u8(0); 4];
        for (block, chunk) in blocks.iter_mut().zip(matches.as_chunks::<16>().0) {
            *block = vandq_u8(vld1q_u8(chunk.as_ptr()), vcombine_u8(bits, bits));
        }
        let first = vpaddq_u8(blocks[0], blocks[1]);
        let second = vpaddq_u8(blocks[2], blocks[3]);
        let groups = vpaddq_u8(first, second);
        let bytes = vpadd_u8(vget_low_u8(groups), vget_high_u8(groups));
        vget_lane_u64::<0>(vreinterpret_u64_u8(bytes))
    }
}

#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
)))]
#[inline(always)]
pub(super) fn matching_lanes<const N: usize>(matches: &[u8; N]) -> u64 {
    const { assert!(N == 64 || N == 32 || N == 16) }
    let mut bits = 0;
    for (index, group) in matches.as_chunks::<8>().0.iter().enumerate() {
        let mut byte = 0u8;
        for (lane, &value) in group.iter().enumerate() {
            byte += value & (1 << lane);
        }
        bits |= u64::from(byte) << (8 * index);
    }
    bits
}

// Each byte is either all ones or all zeroes. LLVM folds this into the
// preceding comparisons when they already produce a mask.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(super) fn matching_lanes<const N: usize>(matches: &[u8; N]) -> u64 {
    use core::arch::x86_64::*;
    const { assert!(N == 64 || N == 32 || N == 16) }

    #[cfg(target_feature = "avx512bw")]
    if let Some(all) = matches.first_chunk::<64>() {
        // SAFETY: The input array holds a complete vector, and AVX-512BW is enabled.
        return unsafe { _mm512_movepi8_mask(_mm512_loadu_si512(all.as_ptr().cast())) };
    }
    let mut bits = 0;
    #[cfg(target_feature = "avx2")]
    if N >= 32 {
        for (i, chunk) in matches.as_chunks::<32>().0.iter().enumerate() {
            // SAFETY: The unaligned load reads one complete chunk, and AVX2 is enabled.
            let lanes = unsafe { _mm256_movemask_epi8(_mm256_loadu_si256(chunk.as_ptr().cast())) };
            bits |= u64::from(lanes as u32) << (32 * i);
        }
        return bits;
    }
    for (i, chunk) in matches.as_chunks::<16>().0.iter().enumerate() {
        // SAFETY: The unaligned load reads one complete chunk, and x86-64 has SSE2.
        let lanes = unsafe { _mm_movemask_epi8(_mm_loadu_si128(chunk.as_ptr().cast())) };
        bits |= (lanes as u64) << (16 * i);
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicate_search_returns_the_matching_lane_in_either_direction() {
        for length in 0..=133 {
            let mut bytes = vec![0x20; length];
            let mut wide = vec![0x3000; length];
            for index in 0..length {
                bytes[index] = 0xff;
                wide[index] = 0xd800;
                for view in [Utf16View::Latin1(&bytes), Utf16View::Utf16(&wide)] {
                    let matches = |unit| unit == 0xff || unit == 0xd800;
                    assert_eq!(view.position(matches), Some(index));
                    assert_eq!(view.rposition(matches), Some(index));
                }
                bytes[index] = 0x20;
                wide[index] = 0x3000;
            }
            for view in [Utf16View::Latin1(&bytes), Utf16View::Utf16(&wide)] {
                assert_eq!(view.position(|unit| unit == 0), None);
                assert_eq!(view.rposition(|unit| unit == 0), None);
            }
        }
    }

    #[test]
    fn matching_positions_visits_each_match_once() {
        let bytes: Vec<_> = (0..=200).map(|i| (i * 13 + 19) as u8).collect();
        let wide: Vec<_> = bytes.iter().map(|&byte| 0xd800 | u16::from(byte)).collect();
        for length in 0..=197 {
            for view in [
                Utf16View::Latin1(&bytes[3..][..length]),
                Utf16View::Utf16(&wide[3..][..length]),
            ] {
                for mask in [0, 1, 3, 0x1f, 0x3f, 0x7f, 0xffff] {
                    let matches = |unit: u16| unit & mask == mask;
                    let expected = (0..length).filter(|&i| matches(view.unit(i)));
                    assert!(view.matching_positions(matches).eq(expected));
                }
            }
        }
    }

    fn check_search(haystack: &[u8], needle: &[u8]) {
        let wide: Vec<_> = haystack.iter().copied().map(u16::from).collect();
        let wide_needle: Vec<_> = needle.iter().copied().map(u16::from).collect();
        let first = if needle.is_empty() {
            Some(0)
        } else {
            haystack.windows(needle.len()).position(|window| window == needle)
        };
        let last = if needle.is_empty() {
            Some(haystack.len())
        } else {
            haystack.windows(needle.len()).rposition(|window| window == needle)
        };
        for text in [Utf16View::Latin1(haystack), Utf16View::Utf16(&wide)] {
            for pattern in [Utf16View::Latin1(needle), Utf16View::Utf16(&wide_needle)] {
                assert_eq!(text.find(pattern), first);
                assert_eq!(text.rfind(pattern), last);
                if !needle.is_empty() && needle.len() <= haystack.len() {
                    assert_eq!(text.search_dense::<false>(pattern), first);
                    assert_eq!(text.search_dense::<true>(pattern), last);
                    assert_eq!(text.two_way::<false>(pattern), first);
                    assert_eq!(text.two_way::<true>(pattern), last);
                }
            }
        }
    }

    #[test]
    fn search_across_blocks_and_storage_widths() {
        let mut bytes = [b'a'; 139];
        for index in 0..bytes.len() {
            bytes[index] = 0xff;
            for needle in [
                b"".as_slice(),
                b"a",
                b"\xff",
                b"\xffaa",
                b"a\xffa",
                b"aa\xff",
                b"aa\0aa",
            ] {
                check_search(&bytes, needle);
            }
            bytes[index] = b'a';
        }
        check_search(b"ababa", b"aba");
        check_search(b"ababab", b"abababa");
        check_search(&[b'a'; 256], &[b'a'; 70]);
        check_search(&[b'a'; 256], b"aaaaaaaaaaaaaaaaaaaaaaaxaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    }

    #[test]
    fn search_distinguishes_repeated_edges_and_selects_the_right_lane() {
        let mut needle = [b'a'; 129];
        let mut haystack = [b'a'; 512];
        for index in [1, 31, 32, 63, 64, 65, 127] {
            needle[index] = b'b';
            check_search(&haystack, &needle);
            for offset in [1, 7, 8, 15, 16, 31, 32, 63, 64] {
                haystack[index + offset] = b'b';
                haystack[index + offset + 256] = b'b';
                check_search(&haystack, &needle);
                haystack[index + offset] = b'a';
                haystack[index + offset + 256] = b'a';
            }
            needle[index] = b'a';
        }
    }

    #[test]
    fn dense_search_finds_runs_across_blocks_and_overlapping_tails() {
        for length in [2, 7, 8, 15, 30, 31, 32, 33, 63, 64, 65, 127, 128, 129] {
            let needle = vec![b'a'; length];
            let mut bytes = [b'a'; 521];
            for index in (0..bytes.len()).step_by(length) {
                bytes[index] = b'b';
            }
            check_search(&bytes, &needle);
            for offset in [1, 15, 31, 32, 63, 64, 65, 191, 253, 520 - length] {
                let mut input = bytes;
                input[offset..offset + length].fill(b'a');
                check_search(&input, &needle);
            }
        }
    }

    #[test]
    fn dense_search_recovers_from_a_matching_fragment() {
        let mut bytes = [0; 713];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index % 2) as u8;
        }
        let mut needle = bytes[..129].to_vec();
        needle[112] = 0xff;
        check_search(&bytes, &needle);
        bytes[157..286].copy_from_slice(&needle);
        bytes[402..531].copy_from_slice(&needle);
        check_search(&bytes, &needle);
        // Exhaust the available candidates at the switch to dense search.
        check_search(b"abaxabaxabaxabaxabaxabaxabaxabax", b"abaa");
    }

    #[test]
    fn single_unit_search_ignores_masked_lanes() {
        for length in [0, 1, 7, 8, 15, 16, 31, 32, 63, 64, 65, 255, 256, 257, 513] {
            let mut bytes = vec![0xff; length];
            check_search(&bytes, &[0]);
            for offset in [0, 1, 31, 32, 63, 64, 255, 256, 511, length.saturating_sub(1)] {
                if offset < length {
                    bytes[offset] = 0;
                    check_search(&bytes, &[0]);
                    bytes[offset] = 0xff;
                }
            }
        }
    }

    #[test]
    fn search_matches_whole_code_units_including_lone_surrogates() {
        let text = Utf16View::Utf16(&[0x100, 0x41, 0xd800, 0xdc00, 0xd800, 0x41, 0xd800]);
        assert_eq!(text.find_code_unit(0), None);
        assert_eq!(text.find(Utf16View::Utf16(&[0xdc00, 0xd800])), Some(3));
        assert_eq!(text.rfind(Utf16View::Utf16(&[0x41, 0xd800])), Some(5));
        assert_eq!(text.find(Utf16View::Latin1(b"A")), Some(1));
        assert_eq!(text.rfind(Utf16View::Latin1(b"A")), Some(5));
        assert_eq!(
            Utf16View::Latin1(b"ab\0cd").find(Utf16View::Utf16(&[98, 256, 99])),
            None
        );
    }
}
