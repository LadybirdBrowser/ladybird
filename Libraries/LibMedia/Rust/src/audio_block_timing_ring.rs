/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_block_timing::AudioBlockTiming;
use ak::tearable_atomic::{Tearable, TearableAtomic};
use std::mem::offset_of;
use std::sync::atomic::{AtomicU64, Ordering, fence};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Record {
    sequence: u64,
    timing: AudioBlockTiming,
}

// SAFETY: The fields leave no padding, and every bit pattern is valid for each.
unsafe impl Tearable for Record {}

// Ordering between the version and the payload is provided by the fences in enqueue() and
// read_record(), and by their explicitly annotated version accesses.
#[repr(C)]
struct Slot {
    version: AtomicU64,
    record: TearableAtomic<Record>,
}

// Written by a single writer; readers are lock-free and may access the ring in place from
// other threads or, through shared memory, other processes.
#[repr(C)]
pub struct AudioBlockTimingRing {
    latest_sequence: AtomicU64,
    first_valid_sequence: AtomicU64,
    slots: [Slot; AudioBlockTimingRing::CAPACITY],
}

const _: () = assert!(size_of::<Record>() == 56);
const _: () = assert!(align_of::<Record>() == 8);
const _: () = assert!(offset_of!(Record, sequence) == 0);
const _: () = assert!(offset_of!(Record, timing) == 8);
const _: () = assert!(size_of::<Slot>() == 64);
const _: () = assert!(align_of::<Slot>() == 8);
const _: () = assert!(offset_of!(Slot, version) == 0);
const _: () = assert!(offset_of!(Slot, record) == 8);
const _: () = assert!(size_of::<AudioBlockTimingRing>() == 2064);
const _: () = assert!(align_of::<AudioBlockTimingRing>() == 8);
const _: () = assert!(offset_of!(AudioBlockTimingRing, latest_sequence) == 0);
const _: () = assert!(offset_of!(AudioBlockTimingRing, first_valid_sequence) == 8);
const _: () = assert!(offset_of!(AudioBlockTimingRing, slots) == 16);

impl AudioBlockTimingRing {
    pub const CAPACITY: usize = 32;
    const CAPACITY_AS_U64: u64 = Self::CAPACITY as u64;

    pub fn new() -> Self {
        Self {
            latest_sequence: AtomicU64::new(0),
            first_valid_sequence: AtomicU64::new(1),
            slots: std::array::from_fn(|_| Slot {
                version: AtomicU64::new(0),
                record: TearableAtomic::default(),
            }),
        }
    }

    pub fn clear(&self) {
        self.first_valid_sequence.store(
            self.latest_sequence.load(Ordering::SeqCst).wrapping_add(1),
            Ordering::SeqCst,
        );
    }

    pub fn enqueue(&self, timing: AudioBlockTiming) {
        let sequence = self.latest_sequence.load(Ordering::SeqCst).wrapping_add(1);
        let slot = self.slot(sequence);

        let version = slot.version.load(Ordering::Relaxed);
        slot.version.store(version.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::SeqCst);
        slot.record.store_relaxed(Record { sequence, timing });
        slot.version.store(version.wrapping_add(2), Ordering::Release);

        self.latest_sequence.store(sequence, Ordering::SeqCst);
    }

    pub fn latest_timing(&self) -> Option<AudioBlockTiming> {
        let latest_sequence = self.latest_sequence.load(Ordering::SeqCst);
        if latest_sequence < self.first_valid_sequence.load(Ordering::SeqCst) {
            return None;
        }

        let record = self.read_record(latest_sequence)?;
        Some(record.timing)
    }

    pub fn find_timing_for_frame_index(&self, frame_index: i64) -> Option<AudioBlockTiming> {
        let latest_sequence = self.latest_sequence.load(Ordering::SeqCst);
        let first_valid_sequence = self.first_valid_sequence.load(Ordering::SeqCst);
        if latest_sequence < first_valid_sequence {
            return None;
        }

        let mut oldest_timing = None;
        let sequence_count = latest_sequence
            .wrapping_sub(first_valid_sequence)
            .wrapping_add(1)
            .min(Self::CAPACITY_AS_U64);
        for i in 0..sequence_count {
            let sequence = latest_sequence.wrapping_sub(i);
            if sequence < first_valid_sequence {
                break;
            }

            let Some(record) = self.read_record(sequence) else {
                continue;
            };

            let timing = record.timing;
            if timing.contains_frame_index(frame_index) {
                return Some(timing);
            }
            if frame_index >= timing.end_frame_index() {
                return Some(timing);
            }
            oldest_timing = Some(timing);
        }

        oldest_timing
    }

    fn slot(&self, sequence: u64) -> &Slot {
        &self.slots[(sequence % Self::CAPACITY_AS_U64) as usize]
    }

    fn read_record(&self, expected_sequence: u64) -> Option<Record> {
        let slot = self.slot(expected_sequence);

        let version_before = slot.version.load(Ordering::Acquire);
        if !version_before.is_multiple_of(2) {
            return None;
        }

        let record = slot.record.load_relaxed();

        fence(Ordering::Acquire);
        let version_after = slot.version.load(Ordering::Relaxed);
        if version_before != version_after || !version_after.is_multiple_of(2) {
            return None;
        }
        if record.sequence != expected_sequence {
            return None;
        }
        if record.timing.frame_count() <= 0 || record.timing.media_time_duration().is_negative() {
            return None;
        }
        Some(record)
    }
}

impl Default for AudioBlockTimingRing {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
