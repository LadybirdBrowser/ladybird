/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::cmp::{max, min};
use std::fmt;
use std::ops::Index;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: Duration,
    pub end: Duration,
}

// A sorted, non-overlapping collection of time ranges. Ranges are automatically merged
// when they overlap or are adjacent. This is the backing store for track buffer ranges
// in the Media Source Extensions spec.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimeRanges {
    // Sorted by start time, non-overlapping.
    ranges: Vec<Range>,
}

fn binary_search(haystack: &[Range], needle: Duration) -> usize {
    if haystack.is_empty() {
        return 0;
    }

    let mut low: usize = 0;
    let mut high: usize = haystack.len().wrapping_sub(1);
    while low <= high {
        let middle = low.wrapping_add(high.wrapping_sub(low) / 2);

        let comparison = needle.cmp(&haystack[middle].start);

        if comparison.is_lt() {
            if middle != 0 {
                high = middle.wrapping_sub(1);
            } else {
                break;
            }
        } else if comparison.is_gt() {
            low = middle.wrapping_add(1);
        } else {
            return middle;
        }
    }

    min(low, high)
}

impl TimeRanges {
    pub const fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    pub fn from_ranges(ranges: &[Range]) -> Self {
        let mut result = Self::new();
        for range in ranges {
            result.add_range(range.start, range.end, Duration::zero());
        }
        result
    }

    pub fn add_range(&mut self, start: Duration, end: Duration, maximum_gap_to_bridge: Duration) {
        if start >= end {
            return;
        }
        if self.ranges.is_empty() {
            self.ranges.push(Range { start, end });
            return;
        }

        // Find the index we should insert at. This index would point to either the range overlapping the start of the
        // new range, or the range following it if there is no overlap.
        let mut insert_index = binary_search(&self.ranges, start);
        if self.ranges[insert_index].end + maximum_gap_to_bridge < start {
            insert_index = insert_index.wrapping_add(1);
        }

        // Determine the range of ranges that will be made contiguous by this new range.
        let mut merged_start = start;
        let mut merged_end = end;
        let mut merge_end_index = insert_index;

        if merge_end_index < self.ranges.len() {
            merged_start = min(merged_start, self.ranges[merge_end_index].start);

            while merge_end_index < self.ranges.len()
                && self.ranges[merge_end_index].start <= merged_end + maximum_gap_to_bridge
            {
                merged_end = max(merged_end, self.ranges[merge_end_index].end);
                merge_end_index = merge_end_index.wrapping_add(1);
            }
        }

        // Replace the found range with our new merged range if applicable.
        if merge_end_index > insert_index {
            self.ranges[insert_index] = Range {
                start: merged_start,
                end: merged_end,
            };
            self.ranges.drain(insert_index.wrapping_add(1)..merge_end_index);
        } else {
            self.ranges.insert(
                insert_index,
                Range {
                    start: merged_start,
                    end: merged_end,
                },
            );
        }
    }

    // Takes linear time when the ranges are in order, and O(n log n) time in any order.
    pub fn add_ranges(&mut self, ranges: &[Range], maximum_gap_to_bridge: Duration) {
        // Split the ranges into ascending stretches, then merge neighboring stretches until one remains.
        let mut stretches: Vec<Vec<Range>> = Vec::new();
        for range in ranges {
            if range.start >= range.end {
                continue;
            }
            if stretches.is_empty() || range.start < last_range(last_stretch(&mut stretches)).start {
                stretches.push(Vec::new());
            }
            append_merging_with_last(last_stretch(&mut stretches), range, maximum_gap_to_bridge);
        }
        if stretches.is_empty() {
            return;
        }
        stretches.push(std::mem::take(&mut self.ranges));

        while stretches.len() > 1 {
            let mut merged_stretches: Vec<Vec<Range>> = Vec::with_capacity(stretches.len().wrapping_add(1) / 2);
            let mut index: usize = 0;
            while index.wrapping_add(1) < stretches.len() {
                merged_stretches.push(merge_sorted_ranges(
                    &stretches[index],
                    &stretches[index.wrapping_add(1)],
                    maximum_gap_to_bridge,
                ));
                index = index.wrapping_add(2);
            }
            if stretches.len() % 2 == 1 {
                merged_stretches.push(stretches.pop().expect("an odd count of stretches has a last one"));
            }
            stretches = merged_stretches;
        }
        self.ranges = stretches.swap_remove(0);
    }

    pub fn remove_range(&mut self, start: Duration, end: Duration) {
        if start >= end {
            return;
        }

        let mut new_ranges = Vec::new();
        for range in &self.ranges {
            if range.end <= start || range.start >= end {
                new_ranges.push(*range);
                continue;
            }

            if range.start < start {
                new_ranges.push(Range {
                    start: range.start,
                    end: start,
                });
            }
            if range.end > end {
                new_ranges.push(Range {
                    start: end,
                    end: range.end,
                });
            }
        }
        self.ranges = new_ranges;
    }

    pub fn size(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn highest_end_time(&self) -> Duration {
        match self.ranges.last() {
            None => Duration::zero(),
            Some(last) => last.end,
        }
    }

    // Returns a copy with ranges separated by gaps smaller than the given threshold merged.
    #[must_use]
    pub fn coalesced(&self, threshold: Duration) -> TimeRanges {
        let mut result = TimeRanges::new();
        if self.ranges.is_empty() {
            return result;
        }

        result.ranges.push(self.ranges[0]);
        for range in &self.ranges[1..] {
            let last = last_range(&mut result.ranges);
            if range.start - last.end <= threshold {
                last.end = max(last.end, range.end);
            } else {
                result.ranges.push(*range);
            }
        }
        result
    }

    // Returns the intersection of this set of ranges with another.
    pub fn intersection(&self, other: &TimeRanges) -> TimeRanges {
        let mut result = TimeRanges::new();
        let mut i: usize = 0;
        let mut j: usize = 0;

        while i < self.ranges.len() && j < other.ranges.len() {
            let a = &self.ranges[i];
            let b = &other.ranges[j];

            let inter_start = max(a.start, b.start);
            let inter_end = min(a.end, b.end);

            if inter_start < inter_end {
                result.ranges.push(Range {
                    start: inter_start,
                    end: inter_end,
                });
            }

            // Advance the range that ends first.
            if a.end < b.end {
                i = i.wrapping_add(1);
            } else {
                j = j.wrapping_add(1);
            }
        }

        result
    }

    // Returns the range containing the given point, or the nearest range after it.
    pub fn range_at_or_after(&self, point: Duration) -> Option<Range> {
        let mut index = binary_search(&self.ranges, point);
        if index >= self.ranges.len() {
            return None;
        }
        if self.ranges[index].end < point {
            index = index.wrapping_add(1);
        }
        if index >= self.ranges.len() {
            return None;
        }
        Some(self.ranges[index])
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Range> {
        self.ranges.iter()
    }
}

impl Index<usize> for TimeRanges {
    type Output = Range;

    fn index(&self, index: usize) -> &Range {
        &self.ranges[index]
    }
}

impl<'a> IntoIterator for &'a TimeRanges {
    type Item = &'a Range;
    type IntoIter = std::slice::Iter<'a, Range>;

    fn into_iter(self) -> Self::IntoIter {
        self.ranges.iter()
    }
}

fn last_stretch(stretches: &mut [Vec<Range>]) -> &mut Vec<Range> {
    stretches.last_mut().expect("a stretch is never empty")
}

fn last_range(ranges: &mut [Range]) -> &mut Range {
    ranges.last_mut().expect("the ranges are not empty")
}

fn append_merging_with_last(ranges: &mut Vec<Range>, range: &Range, maximum_gap_to_bridge: Duration) {
    if let Some(last) = ranges.last_mut()
        && range.start <= last.end + maximum_gap_to_bridge
    {
        last.end = max(last.end, range.end);
        return;
    }
    ranges.push(*range);
}

fn merge_sorted_ranges(a: &[Range], b: &[Range], maximum_gap_to_bridge: Duration) -> Vec<Range> {
    let mut result = Vec::with_capacity(a.len().wrapping_add(b.len()));
    let mut a_index: usize = 0;
    let mut b_index: usize = 0;
    while a_index < a.len() || b_index < b.len() {
        if b_index == b.len() || (a_index < a.len() && a[a_index].start <= b[b_index].start) {
            append_merging_with_last(&mut result, &a[a_index], maximum_gap_to_bridge);
            a_index = a_index.wrapping_add(1);
        } else {
            append_merging_with_last(&mut result, &b[b_index], maximum_gap_to_bridge);
            b_index = b_index.wrapping_add(1);
        }
    }
    result
}

#[derive(Clone, Debug, Default)]
pub struct BufferedRanges {
    pub time_ranges: TimeRanges,
    pub resource_is_complete: bool,
}

#[derive(Clone, Debug, Default)]
pub struct BufferedRangesScan {
    pub time_ranges: TimeRanges,
    pub last_byte_range_has_samples: bool,
    pub track_identifier: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct TrackBufferedRanges {
    pub track_identifier: u64,
    pub time_ranges: TimeRanges,
    pub reached_end_of_stream: bool,
}

impl fmt::Display for Range {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.start)?;
        formatter.write_str("-")?;
        write!(formatter, "{}", self.end)
    }
}

impl fmt::Display for TimeRanges {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[")?;
        for (i, range) in self.ranges.iter().enumerate() {
            if i > 0 {
                formatter.write_str(", ")?;
            }
            write!(formatter, "{range}")?;
        }
        formatter.write_str("]")
    }
}

impl Encode for Range {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.start)?;
        encoder.encode(&self.end)?;
        Ok(())
    }
}

impl Decode for Range {
    const MIN_ENCODED_SIZE: usize = 2 * Duration::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let start = decoder.decode::<Duration>()?;
        let end = decoder.decode::<Duration>()?;
        if end < start {
            return Err(DecodeError::InvalidValue("IPC: Invalid time range"));
        }
        Ok(Range { start, end })
    }
}

impl Encode for TimeRanges {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(self.size() as u64))?;
        for range in self {
            encoder.encode(range)?;
        }
        Ok(())
    }
}

impl Decode for TimeRanges {
    const MIN_ENCODED_SIZE: usize = size_of::<u64>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let range_count = decoder.decode::<u64>()?;
        let mut ranges = TimeRanges::new();
        for _ in 0..range_count {
            let range = decoder.decode::<Range>()?;
            ranges.add_range(range.start, range.end, Duration::zero());
        }
        Ok(ranges)
    }
}

#[cfg(test)]
mod tests;
