/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_stream::ByteRange;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CachedRangeChange(u8);

#[allow(non_upper_case_globals)]
impl CachedRangeChange {
    pub const Start: Self = Self(1 << 0);
    pub const End: Self = Self(1 << 1);
}

pub const fn has_flag(value: CachedRangeChange, flag: CachedRangeChange) -> bool {
    (value.0 & flag.0) == flag.0
}

impl BitOr for CachedRangeChange {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for CachedRangeChange {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl BitAnd for CachedRangeChange {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl BitAndAssign for CachedRangeChange {
    fn bitand_assign(&mut self, other: Self) {
        self.0 &= other.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachedByteRange {
    pub byte_start: usize,
    pub byte_end: usize,
}

impl CachedByteRange {
    pub const fn new(start: usize, end: usize) -> Self {
        Self {
            byte_start: start,
            byte_end: end,
        }
    }
}

pub trait CachedRange {
    fn new(start: usize, end: usize) -> Self;
    fn byte_range(&self) -> &CachedByteRange;
    fn byte_range_mut(&mut self) -> &mut CachedByteRange;
}

impl CachedRange for CachedByteRange {
    fn new(start: usize, end: usize) -> Self {
        CachedByteRange::new(start, end)
    }

    fn byte_range(&self) -> &CachedByteRange {
        self
    }

    fn byte_range_mut(&mut self) -> &mut CachedByteRange {
        self
    }
}

// Keeps one entry per buffered byte range from one scan to the next, so that a scan only looks again at the ends
// a range grew or shrank at.
pub struct CachedByteRanges<Range: CachedRange> {
    ranges: Vec<Range>,
}

impl<Range: CachedRange> Default for CachedByteRanges<Range> {
    fn default() -> Self {
        Self { ranges: Vec::new() }
    }
}

impl<Range: CachedRange> CachedByteRanges<Range> {
    pub fn new() -> Self {
        Self::default()
    }

    // Reconciles the incoming byte ranges with the cached ranges in lockstep; both are sorted by position.
    pub fn update(&mut self, byte_ranges: &[ByteRange], mut on_changed: impl FnMut(&mut Range, CachedRangeChange)) {
        let mut cached_index: usize = 0;
        let mut byte_index: usize = 0;
        while byte_index < byte_ranges.len() {
            let byte_range = &byte_ranges[byte_index];
            if cached_index < self.ranges.len() {
                let cached = &mut self.ranges[cached_index];
                // If the cached range doesn't have the same start byte as the incoming range, then we need to update
                // the start of the cached range if possible. If that's not possible, then we discard the cached range
                // if it's earlier, or insert a new one if it's later.
                if cached.byte_range().byte_start != byte_range.start {
                    if cached.byte_range().byte_end == byte_range.end {
                        cached.byte_range_mut().byte_start = byte_range.start;
                        on_changed(cached, CachedRangeChange::Start);
                        cached_index = cached_index.wrapping_add(1);
                        byte_index = byte_index.wrapping_add(1);
                        continue;
                    }
                    if cached.byte_range().byte_end < byte_range.end {
                        *cached = Range::new(byte_range.start, byte_range.end);
                        on_changed(cached, CachedRangeChange::Start | CachedRangeChange::End);
                        cached_index = cached_index.wrapping_add(1);
                        byte_index = byte_index.wrapping_add(1);
                        continue;
                    }
                    if cached.byte_range().byte_start < byte_range.start {
                        self.ranges.remove(cached_index);
                    } else {
                        self.ranges
                            .insert(cached_index, Range::new(byte_range.start, byte_range.end));
                        let inserted = &mut self.ranges[cached_index];
                        on_changed(inserted, CachedRangeChange::Start | CachedRangeChange::End);
                        cached_index = cached_index.wrapping_add(1);
                        byte_index = byte_index.wrapping_add(1);
                    }
                    continue;
                }

                // If we're here, the cached range's start matches the incoming one, so we only need to update the end.
                if cached.byte_range().byte_end != byte_range.end {
                    cached.byte_range_mut().byte_end = byte_range.end;
                    on_changed(cached, CachedRangeChange::End);
                }
                cached_index = cached_index.wrapping_add(1);
                byte_index = byte_index.wrapping_add(1);
            } else {
                // We have new byte ranges on the end with no equivalent cached ranges, append them.
                self.ranges.push(Range::new(byte_range.start, byte_range.end));
                let appended = self.ranges.last_mut().unwrap();
                on_changed(appended, CachedRangeChange::Start | CachedRangeChange::End);
                cached_index = cached_index.wrapping_add(1);
                byte_index = byte_index.wrapping_add(1);
            }
        }

        // Remove any leftover cached ranges past the end.
        if cached_index < self.ranges.len() {
            self.ranges.truncate(cached_index);
        }
    }

    pub fn ranges(&self) -> &[Range] {
        &self.ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn byte_ranges(ranges: &[(usize, usize)]) -> Vec<ByteRange> {
        ranges.iter().map(|&(start, end)| ByteRange { start, end }).collect()
    }

    fn update(
        cached: &mut CachedByteRanges<CachedByteRange>,
        ranges: &[(usize, usize)],
    ) -> Vec<(usize, usize, CachedRangeChange)> {
        let mut changes = Vec::new();
        cached.update(&byte_ranges(ranges), |range, change| {
            changes.push((range.byte_start, range.byte_end, change));
        });
        let kept: Vec<_> = cached
            .ranges()
            .iter()
            .map(|range| (range.byte_start, range.byte_end))
            .collect();
        assert_eq!(kept, ranges);
        changes
    }

    #[test]
    fn only_the_ends_that_moved_are_reported() {
        let both = CachedRangeChange::Start | CachedRangeChange::End;
        let mut cached = CachedByteRanges::new();
        assert_eq!(
            update(&mut cached, &[(0, 10), (20, 30)]),
            [(0, 10, both), (20, 30, both)]
        );
        assert_eq!(update(&mut cached, &[(0, 10), (20, 30)]), []);
        assert_eq!(
            update(&mut cached, &[(0, 15), (20, 30)]),
            [(0, 15, CachedRangeChange::End)]
        );
        assert_eq!(
            update(&mut cached, &[(0, 15), (18, 30)]),
            [(18, 30, CachedRangeChange::Start)]
        );
        // Ranges that merged leave one range that reaches further.
        assert_eq!(update(&mut cached, &[(0, 30)]), [(0, 30, CachedRangeChange::End)]);
        // A range that appears before a cached one is new. A range that went away is dropped.
        assert_eq!(update(&mut cached, &[(40, 50)]), [(40, 50, both)]);
        assert_eq!(update(&mut cached, &[(5, 8), (40, 50)]), [(5, 8, both)]);
        // A cached range that ends before the incoming one is replaced by it.
        assert_eq!(
            update(&mut cached, &[(40, 50), (60, 70)]),
            [(40, 50, both), (60, 70, both)]
        );
        assert_eq!(update(&mut cached, &[]), []);
        assert!(has_flag(both, CachedRangeChange::Start));
        assert!(!has_flag(CachedRangeChange::End, CachedRangeChange::Start));
    }
}
