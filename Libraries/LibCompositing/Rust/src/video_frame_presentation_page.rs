/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Compositor's side of `Compositing::VideoFramePresentationPage`, the shared memory through which WebContent learns
//! of the frame that a video sink presents, and holds it.

use ak::seq_lock::SeqLock;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::tearable_atomic::Tearable;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::mem::offset_of;
use std::sync::atomic::{AtomicU64, Ordering};

const HOLD_COUNT_BITS: u32 = 16;
const MAX_HOLD_COUNT: u64 = (1 << HOLD_COUNT_BITS) - 1;
const MAX_COMPARE_EXCHANGE_ATTEMPTS_BEFORE_ASSUMING_A_MISBEHAVING_PEER: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenerationAndHolds {
    pub generation: u64,
    pub hold_count: u64,
}

impl GenerationAndHolds {
    fn pack(self) -> u64 {
        assert!(self.generation <= VideoFramePresentationPage::RETIRED_GENERATION);
        assert!(self.hold_count <= MAX_HOLD_COUNT);
        (self.generation << HOLD_COUNT_BITS) | self.hold_count
    }

    fn unpack(word: u64) -> Self {
        Self {
            generation: word >> HOLD_COUNT_BITS,
            hold_count: word & MAX_HOLD_COUNT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseResult {
    Released,
    NotCurrent,
    NotHeld,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentedFrame {
    pub generation: u64,
    pub presented_frame_count: u64,
    pub dropped_frame_count: u64,
    pub media_time: Duration,
    pub presentation_time: MonotonicTime,
    pub width: u32,
    pub height: u32,
    pub frame_is_up_to_date: bool,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct TimeRecord {
    seconds: i64,
    nanoseconds: u32,
    padding: u32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct PresentedFrameRecord {
    generation: u64,
    presented_frame_count: u64,
    dropped_frame_count: u64,
    media_time: TimeRecord,
    presentation_time: TimeRecord,
    width: u32,
    height: u32,
    frame_is_up_to_date: u8,
    padding: [u8; 7],
}

// SAFETY: The fields leave no padding, and every bit pattern is valid for each.
unsafe impl Tearable for PresentedFrameRecord {}

// The generation and its hold count share one word, so a hold is either counted before the Compositor replaces the
// generation, or fails and is retried on the new one.
#[repr(C)]
struct SharedState {
    generation_and_holds: AtomicU64,
    presented_frame: SeqLock<PresentedFrameRecord>,
}

// VideoFramePresentationPage.cpp asserts the same layout.
const _: () = assert!(size_of::<TimeRecord>() == size_of::<DurationRepresentation>());
const _: () = assert!(offset_of!(TimeRecord, nanoseconds) == offset_of!(DurationRepresentation, nanoseconds));
const _: () = assert!(offset_of!(PresentedFrameRecord, media_time) == 24);
const _: () = assert!(offset_of!(PresentedFrameRecord, presentation_time) == 40);
const _: () = assert!(offset_of!(PresentedFrameRecord, width) == 56);
const _: () = assert!(offset_of!(PresentedFrameRecord, height) == 60);
const _: () = assert!(offset_of!(PresentedFrameRecord, frame_is_up_to_date) == 64);
const _: () = assert!(size_of::<PresentedFrameRecord>() == 72);
const _: () = assert!(offset_of!(SharedState, presented_frame) == 8);
const _: () = assert!(size_of::<SharedState>() == 88);

impl From<DurationRepresentation> for TimeRecord {
    fn from(representation: DurationRepresentation) -> Self {
        Self {
            seconds: representation.seconds,
            nanoseconds: representation.nanoseconds,
            padding: 0,
        }
    }
}

impl From<PresentedFrame> for PresentedFrameRecord {
    fn from(frame: PresentedFrame) -> Self {
        Self {
            generation: frame.generation,
            presented_frame_count: frame.presented_frame_count,
            dropped_frame_count: frame.dropped_frame_count,
            media_time: frame.media_time.to_shared_memory_representation().into(),
            presentation_time: frame.presentation_time.to_shared_memory_representation().into(),
            width: frame.width,
            height: frame.height,
            frame_is_up_to_date: frame.frame_is_up_to_date.into(),
            padding: [0; 7],
        }
    }
}

pub struct VideoFramePresentationPage {
    buffer: AnonymousBuffer,
    mapping: WritableSharedMemoryMapping,
}

impl VideoFramePresentationPage {
    pub const RETIRED_GENERATION: u64 = (1 << (u64::BITS - HOLD_COUNT_BITS)) - 1;
    pub const SHARED_MEMORY_SIZE: usize = size_of::<SharedState>();

    pub fn create(buffer: AnonymousBuffer) -> Result<Self, &'static str> {
        if buffer.size() < Self::SHARED_MEMORY_SIZE as u64 {
            return Err("Video frame presentation page is too small");
        }
        let mapping = buffer
            .map_read_write()
            .map_err(|_| "Video frame presentation page cannot be mapped")?;
        Ok(Self { buffer, mapping })
    }

    fn shared_state(&self) -> &SharedState {
        // SAFETY: The page-aligned mapping holds the whole state for as long as this lives, all of it atomics.
        unsafe { &*self.mapping.as_mut_ptr().cast::<SharedState>() }
    }

    // Every change to the word is a read-modify-write, and it guards no other data, so nothing needs ordering.

    /// Answers the generation that was replaced, with the holds that were on it.
    pub fn replace_generation(&self, new_generation: u64) -> GenerationAndHolds {
        let replacement = GenerationAndHolds {
            generation: new_generation,
            hold_count: 0,
        };
        GenerationAndHolds::unpack(
            self.shared_state()
                .generation_and_holds
                .swap(replacement.pack(), Ordering::Relaxed),
        )
    }

    pub fn release_hold_if_current(&self, generation: u64) -> ReleaseResult {
        let word = &self.shared_state().generation_and_holds;
        let mut expected = word.load(Ordering::Relaxed);
        for _ in 0..MAX_COMPARE_EXCHANGE_ATTEMPTS_BEFORE_ASSUMING_A_MISBEHAVING_PEER {
            let current = GenerationAndHolds::unpack(expected);
            if current.generation != generation {
                return ReleaseResult::NotCurrent;
            }
            if current.hold_count == 0 {
                return ReleaseResult::NotHeld;
            }
            let released = GenerationAndHolds {
                generation,
                hold_count: current.hold_count - 1,
            };
            match word.compare_exchange(expected, released.pack(), Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return ReleaseResult::Released,
                Err(actual) => expected = actual,
            }
        }
        ReleaseResult::NotHeld
    }

    pub fn publish_presented_frame(&self, frame: PresentedFrame) {
        self.shared_state().presented_frame.store(frame.into());
    }
}

impl Encode for VideoFramePresentationPage {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.buffer)
    }
}

impl Decode for VideoFramePresentationPage {
    const MIN_ENCODED_SIZE: usize = AnonymousBuffer::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Self::create(decoder.decode()?).map_err(DecodeError::InvalidValue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_with_holds(generation: u64, hold_count: u64) -> VideoFramePresentationPage {
        let buffer = AnonymousBuffer::create(VideoFramePresentationPage::SHARED_MEMORY_SIZE).unwrap();
        let page = VideoFramePresentationPage::create(buffer).unwrap();
        page.replace_generation(generation);
        page.shared_state()
            .generation_and_holds
            .fetch_add(hold_count, Ordering::Relaxed);
        page
    }

    #[test]
    fn the_holds_on_a_generation_are_counted_until_it_is_replaced() {
        let page = page_with_holds(1, 2);
        assert_eq!(page.release_hold_if_current(1), ReleaseResult::Released);
        let replaced = page.replace_generation(2);
        assert_eq!((replaced.generation, replaced.hold_count), (1, 1));
        assert_eq!(page.release_hold_if_current(1), ReleaseResult::NotCurrent);
        assert_eq!(page.release_hold_if_current(2), ReleaseResult::NotHeld);
    }

    #[test]
    fn a_page_that_is_too_small_is_refused() {
        assert!(VideoFramePresentationPage::create(AnonymousBuffer::empty()).is_err());
        let buffer = AnonymousBuffer::create(VideoFramePresentationPage::SHARED_MEMORY_SIZE).unwrap();
        let (_, memory) = buffer.shared_memory.unwrap();
        let claims_less_than_it_needs = AnonymousBuffer {
            shared_memory: Some((VideoFramePresentationPage::SHARED_MEMORY_SIZE as u64 - 1, memory)),
        };
        assert!(VideoFramePresentationPage::create(claims_less_than_it_needs).is_err());
    }

    #[test]
    fn a_presented_frame_is_published_whole() {
        let page = page_with_holds(1, 0);
        page.publish_presented_frame(PresentedFrame {
            generation: 1,
            presented_frame_count: 3,
            dropped_frame_count: 2,
            media_time: Duration::from_milliseconds(-1500),
            presentation_time: MonotonicTime::from_nanoseconds(2_000_000_001),
            width: 1920,
            height: 1080,
            frame_is_up_to_date: true,
        });
        let record = page.shared_state().presented_frame.read().unwrap();
        assert_eq!(record.generation, 1);
        assert_eq!((record.presented_frame_count, record.dropped_frame_count), (3, 2));
        assert_eq!(
            (record.media_time.seconds, record.media_time.nanoseconds),
            (-2, 500_000_000)
        );
        assert_eq!(
            (record.presentation_time.seconds, record.presentation_time.nanoseconds),
            (2, 1)
        );
        assert_eq!(
            (record.width, record.height, record.frame_is_up_to_date),
            (1920, 1080, 1)
        );
    }
}
