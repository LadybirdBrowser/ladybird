/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_block_timing_ring::AudioBlockTimingRing;
use ak::error::{Error, ErrorOr};
use ak::seq_lock::SeqLock;
use ak::tearable_atomic::Tearable;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::{
    AnonymousBuffer, SharedMemoryMapping, WritableSharedMemoryMapping, duplicate_anonymous_buffer,
};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::cell::Cell;
use std::mem::offset_of;
use std::sync::Arc;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaTimeMode(u8);

#[allow(non_upper_case_globals)]
impl MediaTimeMode {
    pub const MonotonicDriven: Self = Self(0);
    pub const AudioDriven: Self = Self(1);
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaTimeProgression(u8);

#[allow(non_upper_case_globals)]
impl MediaTimeProgression {
    pub const Stopped: Self = Self(0);
    // Playback was asked to start, but the output has yet to anchor where it will begin: the time holds while readers
    // keep watching it.
    pub const Resuming: Self = Self(1);
    pub const Advancing: Self = Self(2);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaTimeRecord {
    pub epoch: u64,
    pub mode: MediaTimeMode,
    pub progression: MediaTimeProgression,
    padding: [u8; 6],
    pub anchor_monotonic_nanoseconds: i64,
    pub anchor_media_time_nanoseconds: i64,
    pub anchor_output_frame_index: i64,
    pub sample_rate: u32,
    pub playback_rate: f32,
}

impl Default for MediaTimeRecord {
    fn default() -> Self {
        Self {
            epoch: 0,
            mode: MediaTimeMode::MonotonicDriven,
            progression: MediaTimeProgression::Stopped,
            padding: [0; 6],
            anchor_monotonic_nanoseconds: 0,
            anchor_media_time_nanoseconds: 0,
            anchor_output_frame_index: 0,
            sample_rate: 0,
            playback_rate: 1.0,
        }
    }
}

// SAFETY: The fields leave no padding, and every bit pattern is valid for each.
unsafe impl Tearable for MediaTimeRecord {}

// The shared-memory state of one playback session's clock. Written by a single writer through
// MediaTimeWriter; read lock-free through MediaTimeReader, possibly from other
// processes.
#[repr(C)]
pub struct MediaTimeData {
    pub record: SeqLock<MediaTimeRecord>,
    pub timing_ring: AudioBlockTimingRing,
}

const _: () = assert!(size_of::<MediaTimeRecord>() == 48);
const _: () = assert!(align_of::<MediaTimeRecord>() == 8);
const _: () = assert!(offset_of!(MediaTimeRecord, epoch) == 0);
const _: () = assert!(offset_of!(MediaTimeRecord, mode) == 8);
const _: () = assert!(offset_of!(MediaTimeRecord, progression) == 9);
const _: () = assert!(offset_of!(MediaTimeRecord, anchor_monotonic_nanoseconds) == 16);
const _: () = assert!(offset_of!(MediaTimeRecord, anchor_media_time_nanoseconds) == 24);
const _: () = assert!(offset_of!(MediaTimeRecord, anchor_output_frame_index) == 32);
const _: () = assert!(offset_of!(MediaTimeRecord, sample_rate) == 40);
const _: () = assert!(offset_of!(MediaTimeRecord, playback_rate) == 44);
const _: () = assert!(size_of::<SeqLock<MediaTimeRecord>>() == 56);
const _: () = assert!(size_of::<MediaTimeData>() == 2120);
const _: () = assert!(align_of::<MediaTimeData>() == 8);
const _: () = assert!(offset_of!(MediaTimeData, record) == 0);
const _: () = assert!(offset_of!(MediaTimeData, timing_ring) == 56);

impl MediaTimeData {
    pub fn new() -> Self {
        Self {
            record: SeqLock::default(),
            timing_ring: AudioBlockTimingRing::new(),
        }
    }
}

impl Default for MediaTimeData {
    fn default() -> Self {
        Self::new()
    }
}

pub struct MediaTimeWriter {
    buffer: AnonymousBuffer,
    mapping: WritableSharedMemoryMapping,
}

impl MediaTimeWriter {
    pub fn create() -> ErrorOr<Self> {
        let buffer = AnonymousBuffer::create(size_of::<MediaTimeData>())?;
        let mapping = buffer.map_read_write()?;
        // SAFETY: The mapping is new, aligned to a page and of the data's size, and nothing else reaches it yet.
        unsafe { mapping.as_mut_ptr().cast::<MediaTimeData>().write(MediaTimeData::new()) };
        Ok(Self { buffer, mapping })
    }

    pub fn buffer(&self) -> &AnonymousBuffer {
        &self.buffer
    }

    pub fn duplicate_buffer(&self) -> ErrorOr<AnonymousBuffer> {
        Ok(duplicate_anonymous_buffer(&self.buffer)?)
    }

    pub fn timing_ring(&mut self) -> &AudioBlockTimingRing {
        &self.data().timing_ring
    }

    fn data(&self) -> &MediaTimeData {
        // SAFETY: The mapping holds the data that create() wrote, all of which is read and written through atomics.
        unsafe { &*self.mapping.as_ptr().cast::<MediaTimeData>() }
    }

    pub fn publish_audio_anchor(
        &mut self,
        monotonic_time: MonotonicTime,
        output_frame_index: i64,
        media_time: Duration,
        sample_rate: u32,
        progression: MediaTimeProgression,
    ) {
        assert!(sample_rate > 0);
        self.data().record.write(|slot| {
            let mut record = slot.load_relaxed();
            record.mode = MediaTimeMode::AudioDriven;
            record.progression = progression;
            record.anchor_monotonic_nanoseconds = monotonic_time.nanoseconds();
            record.anchor_media_time_nanoseconds = media_time.to_nanoseconds();
            record.anchor_output_frame_index = output_frame_index;
            record.sample_rate = sample_rate;
            slot.store_relaxed(record);
        });
    }

    // Re-anchors at the given output frame index, refining the anchor's media time through the
    // timing ring when it has an applicable entry.
    pub fn refresh_audio_anchor(
        &mut self,
        monotonic_time: MonotonicTime,
        output_frame_index: i64,
        sample_rate: u32,
        progression: MediaTimeProgression,
    ) {
        let mut media_time = Duration::from_nanoseconds(self.data().record.weak_read().anchor_media_time_nanoseconds);
        let timing = self.data().timing_ring.find_timing_for_frame_index(output_frame_index);
        if let Some(timing) = timing {
            media_time = timing.media_time_at_frame_index(output_frame_index);
        }
        self.publish_audio_anchor(monotonic_time, output_frame_index, media_time, sample_rate, progression);
    }

    pub fn publish_monotonic_anchor(
        &mut self,
        monotonic_time: MonotonicTime,
        media_time: Duration,
        playback_rate: f32,
        progression: MediaTimeProgression,
    ) {
        assert!(playback_rate.is_finite());
        assert!(playback_rate >= 0.0);
        self.data().record.write(|slot| {
            let mut record = slot.load_relaxed();
            record.mode = MediaTimeMode::MonotonicDriven;
            record.progression = progression;
            record.anchor_monotonic_nanoseconds = monotonic_time.nanoseconds();
            record.anchor_media_time_nanoseconds = media_time.to_nanoseconds();
            record.playback_rate = playback_rate;
            slot.store_relaxed(record);
        });
    }

    pub fn seek(&mut self, target: Duration) {
        // Ring mutations must be visible before the new record is published, so that readers
        // never pair the new epoch with stale ring entries.
        self.data().timing_ring.clear();
        self.data().record.write(|slot| {
            let mut record = slot.load_relaxed();
            record.epoch = record.epoch.wrapping_add(1);
            record.progression = MediaTimeProgression::Stopped;
            record.anchor_media_time_nanoseconds = target.to_nanoseconds();
            if record.mode == MediaTimeMode::AudioDriven {
                assert!(record.sample_rate > 0);
                record.anchor_output_frame_index = target.to_time_units(1, record.sample_rate);
            }
            slot.store_relaxed(record);
        });
    }
}

struct MappedMediaTimeData {
    buffer: AnonymousBuffer,
    mapping: SharedMemoryMapping,
}

// SAFETY: The mapped data is only read through atomics.
unsafe impl Sync for MappedMediaTimeData {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeState {
    pub time: Duration,
    pub is_advancing: bool,
}

#[derive(Clone)]
pub struct MediaTimeReader {
    mapped_data: Arc<MappedMediaTimeData>,
    last_epoch: Cell<u64>,
    floor: Cell<Duration>,
}

impl MediaTimeReader {
    pub fn create(buffer: AnonymousBuffer) -> ErrorOr<Self> {
        if buffer.shared_memory.is_none() || buffer.size() < size_of::<MediaTimeData>() as u64 {
            return Err(Error::from_string_literal("Invalid playback clock buffer"));
        }
        let mapping = buffer.map_read_only()?;
        Ok(Self {
            mapped_data: Arc::new(MappedMediaTimeData { buffer, mapping }),
            last_epoch: Cell::new(0),
            floor: Cell::new(Duration::zero()),
        })
    }

    pub fn current_time(&self) -> Duration {
        self.current_time_at(MonotonicTime::now())
    }

    pub fn current_time_at(&self, now: MonotonicTime) -> Duration {
        self.time_state(now).time
    }

    // The output frame playing now, extrapolated from the audio anchor. Empty until audio has anchored the clock.
    pub fn output_frame_index(&self, now: MonotonicTime) -> Option<i64> {
        let record = self.read_record()?;
        if record.mode != MediaTimeMode::AudioDriven {
            return None;
        }
        let mut frame_index = record.anchor_output_frame_index;
        if record.progression == MediaTimeProgression::Advancing {
            frame_index = frame_index
                .saturating_add(Self::elapsed_since_anchor(&record, now).to_time_units(1, record.sample_rate));
        }
        Some(frame_index)
    }

    // The time and whether it is advancing, from a single consistent read of the clock record.
    pub fn time_state(&self, now: MonotonicTime) -> TimeState {
        let Some(record) = self.read_record() else {
            return TimeState {
                time: self.floor.get(),
                is_advancing: false,
            };
        };

        let mut time = Duration::from_nanoseconds(record.anchor_media_time_nanoseconds);
        match record.mode {
            MediaTimeMode::AudioDriven => {
                let mut frame_index = record.anchor_output_frame_index;
                if record.progression == MediaTimeProgression::Advancing {
                    frame_index = frame_index
                        .saturating_add(Self::elapsed_since_anchor(&record, now).to_time_units(1, record.sample_rate));
                }

                let timing = self.data().timing_ring.find_timing_for_frame_index(frame_index);
                if let Some(timing) = timing {
                    time = timing.media_time_at_frame_index(frame_index);
                }
            }
            MediaTimeMode::MonotonicDriven if record.progression == MediaTimeProgression::Advancing => {
                let mut elapsed = Self::elapsed_since_anchor(&record, now);
                if record.playback_rate != 1.0 {
                    elapsed = Duration::from_seconds_f64(elapsed.to_seconds_f64() * f64::from(record.playback_rate));
                }
                time += elapsed;
            }
            _ => {}
        }

        if record.epoch == self.last_epoch.get() {
            time = time.max(self.floor.get());
        }
        self.last_epoch.set(record.epoch);
        self.floor.set(time);

        let mut is_advancing = record.progression != MediaTimeProgression::Stopped;
        if record.mode == MediaTimeMode::MonotonicDriven {
            is_advancing = is_advancing && record.playback_rate != 0.0;
        }
        TimeState { time, is_advancing }
    }

    pub fn buffer(&self) -> &AnonymousBuffer {
        &self.mapped_data.buffer
    }

    fn data(&self) -> &MediaTimeData {
        // SAFETY: create() checked that the mapping fits the data, which is only read through atomics.
        unsafe { &*self.mapped_data.mapping.as_ptr().cast::<MediaTimeData>() }
    }

    // A record that cannot advance reads as stopped.
    fn read_record(&self) -> Option<MediaTimeRecord> {
        let mut record = self.data().record.read()?;
        if !Self::can_advance(&record) {
            record.progression = MediaTimeProgression::Stopped;
        }
        Some(record)
    }

    fn can_advance(record: &MediaTimeRecord) -> bool {
        match record.mode {
            MediaTimeMode::AudioDriven => record.sample_rate > 0,
            MediaTimeMode::MonotonicDriven => record.playback_rate.is_finite() && record.playback_rate >= 0.0,
            _ => false,
        }
    }

    fn elapsed_since_anchor(record: &MediaTimeRecord, now: MonotonicTime) -> Duration {
        Duration::from_nanoseconds(now.nanoseconds().saturating_sub(record.anchor_monotonic_nanoseconds))
    }
}

impl Encode for MediaTimeReader {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(self.buffer())
    }
}

impl Decode for MediaTimeReader {
    const MIN_ENCODED_SIZE: usize = AnonymousBuffer::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let buffer = decoder.decode::<AnonymousBuffer>()?;
        Self::create(buffer).map_err(|_| DecodeError::InvalidValue("Invalid playback clock buffer"))
    }
}

#[cfg(test)]
mod tests;
