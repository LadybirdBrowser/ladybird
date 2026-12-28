/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dense substring searches. Once a pair of code units has produced too
//! many false matches, compare more of the needle across all possible
//! starting lanes in a block. Bound that work independently of its length.

use super::{mask_offset, matching_lanes};
use crate::Utf16View;

const MAX_FRAGMENT: usize = 32;

impl Utf16View<'_> {
    #[inline(never)]
    pub(super) fn search_dense<const REVERSE: bool>(self, needle: Self) -> Option<usize> {
        let count = self.len() - needle.len() + 1;
        let lanes = match self {
            Self::Latin1(_) => 64,
            Self::Utf16(_) => 32,
        };
        if count < lanes {
            return self.two_way::<REVERSE>(needle);
        }
        let first = needle.unit(0);
        let Some(different) = needle.different_unit_offset(first) else {
            return match self {
                Self::Latin1(bytes) => find_run::<REVERSE, 64, _>(bytes, u8::try_from(first).ok()?, needle.len()),
                Self::Utf16(units) => find_run::<REVERSE, 32, _>(units, first, needle.len()),
            };
        };

        // Include the first change of code unit so we can eliminate a
        // repeated prefix early. Shift the haystack by the same amount
        // to keep offsets relative to the beginning of the whole needle.
        let length = needle.len().min(MAX_FRAGMENT);
        let start = (different - 1).min(needle.len() - length);
        let fragment = needle.slice(start..start + length);
        let end = start + count + length - 1;
        let at = match self {
            Self::Latin1(bytes) => find_fragment::<REVERSE, 64, _>(&bytes[start..end], fragment)?,
            Self::Utf16(units) => find_fragment::<REVERSE, 32, _>(&units[start..end], fragment)?,
        };
        if length == needle.len() || self.slice(at..at + needle.len()) == needle {
            return Some(at);
        }

        // Verify at most one full candidate before switching to Two-Way.
        if REVERSE {
            self.slice(0..at + needle.len() - 1).two_way::<REVERSE>(needle)
        } else {
            self.slice(at + 1..self.len())
                .two_way::<REVERSE>(needle)
                .map(|pos| pos + at + 1)
        }
    }

    pub(super) fn two_way<const REVERSE: bool>(self, needle: Self) -> Option<usize> {
        // Crochemore and Perrin's Two-Way algorithm. Reverse the indexing for
        // rfind so the search and its preprocessing take constant extra space.
        let length = needle.len();
        let unit = |index| needle.unit(if REVERSE { length - 1 - index } else { index });
        let at = |index| self.unit(if REVERSE { self.len() - 1 - index } else { index });
        let (split, mut period) = critical_factorization(length, unit);
        let overlap = if (0..split).all(|i| unit(i) == unit(period + i)) {
            length - period
        } else {
            period = split.max(length - split) + 1;
            0
        };

        let mut start = 0;
        let mut known = 0;
        while start + length <= self.len() {
            let mut right = split.max(known);
            while right < length && unit(right) == at(start + right) {
                right += 1;
            }
            if right < length {
                start += right - split + 1;
                known = 0;
                continue;
            }

            let mut left = split;
            while left > known && unit(left - 1) == at(start + left - 1) {
                left -= 1;
            }
            if left <= known {
                return Some(if REVERSE { self.len() - length - start } else { start });
            }
            start += period;
            known = overlap;
        }
        None
    }
}

// Compute the maximal suffix in each alphabet order. The later one gives a critical
// split and the period of the right half.
fn critical_factorization(length: usize, unit: impl Fn(usize) -> u16) -> (usize, usize) {
    let maximal_suffix = |descending| {
        let mut left = 0;
        let mut right = 1;
        let mut offset = 0;
        let mut period = 1;
        while right + offset < length {
            let a = unit(left + offset);
            let b = unit(right + offset);
            if a == b {
                if offset + 1 == period {
                    right += period;
                    offset = 0;
                } else {
                    offset += 1;
                }
            } else if (a < b) == descending {
                right += offset + 1;
                period = right - left;
                offset = 0;
            } else {
                left = right;
                right += 1;
                period = 1;
                offset = 0;
            }
        }
        (left, period)
    };
    let ascending = maximal_suffix(false);
    let descending = maximal_suffix(true);
    if ascending.0 > descending.0 {
        ascending
    } else {
        descending
    }
}

#[inline(always)]
fn equal_lanes<T: Copy + Eq, const N: usize>(block: &[T; N], unit: T) -> u64 {
    let mut matches = [0u8; N];
    for (out, &input) in matches.iter_mut().zip(block) {
        *out = 0u8.wrapping_sub(u8::from(input == unit));
    }
    matching_lanes(&matches)
}

// Match every possible starting lane in parallel for a bounded needle.
#[inline(never)]
fn find_fragment<const REVERSE: bool, const N: usize, T: Copy + Eq + Default + TryFrom<u16>>(
    units: &[T],
    needle: Utf16View<'_>,
) -> Option<usize> {
    let mut pattern = [T::default(); MAX_FRAGMENT];
    let pattern = &mut pattern[..needle.len()];
    for (index, unit) in pattern.iter_mut().enumerate() {
        *unit = T::try_from(needle.unit(index)).ok()?;
    }
    let last = units.len() - needle.len() + 1 - N;
    let mut offset = 0;
    loop {
        let start = if REVERSE { last - offset } else { offset };
        let mut candidates = u64::MAX;
        // Bit i survives comparison j if units[start + i + j] == pattern[j].
        for (block, &unit) in units[start..].array_windows::<N>().zip(pattern.iter()) {
            candidates &= equal_lanes(block, unit);
            if candidates == 0 {
                break;
            }
        }
        if let Some(lane) = mask_offset::<REVERSE>(candidates) {
            return Some(start + lane);
        }
        if offset == last {
            return None;
        }
        offset = (offset + N).min(last);
    }
}

// Find a run of one repeated unit. Carry the matching suffix of the
// previous block and look for runs contained entirely inside this one.
#[inline(never)]
fn find_run<const REVERSE: bool, const N: usize, T: Copy + Eq>(units: &[T], unit: T, length: usize) -> Option<usize> {
    // Each shift and intersection doubles the run represented by one
    // set bit. E.g. for length 7 use shifts of 1, 2 and 3. Once the run
    // has reached the requested length, the remaining shifts are zero.
    let shifts = [1usize, 2, 4, 8, 16, 32].map(|span| length.saturating_sub(span).min(span));
    let mut carry = 0;
    let mut offset = 0;
    let last = units.len() - N;
    loop {
        let start = if REVERSE { last - offset } else { offset };
        let bits = equal_lanes(units[start..].first_chunk::<N>().unwrap(), unit);
        let left = bits.trailing_ones() as usize;
        let right = (bits << (64 - N)).leading_ones() as usize;
        let (prefix, suffix) = if REVERSE { (right, left) } else { (left, right) };
        if prefix + carry >= length {
            return Some(if REVERSE {
                start + N + carry - length
            } else {
                start - carry
            });
        }
        if length < N {
            let mut candidates = bits;
            for shift in shifts {
                candidates &= candidates >> shift;
            }
            if let Some(lane) = mask_offset::<REVERSE>(candidates) {
                return Some(start + lane);
            }
        }
        if offset == last {
            return None;
        }
        carry = if prefix == N { carry + N } else { suffix };
        let next = (offset + N).min(last);
        // The last full block can overlap its predecessor. Exclude the
        // overlapping lanes from the carried run before counting them again.
        carry = carry.saturating_sub(offset + N - next);
        offset = next;
    }
}
