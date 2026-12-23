/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The shared memory through which WebContent learns of the frame that a video sink presents, and holds it.

use ak::seq_lock::SeqLock;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::tearable_atomic::Tearable;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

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
const _: () = assert!(size_of::<PresentedFrameRecord>() == 72);

// The generation and its hold count share one word, so a hold is either counted before the Compositor replaces the
// generation, or fails and is retried on the new one.
#[repr(C)]
struct SharedState {
    generation_and_holds: AtomicU64,
    // Of the current generation and, before it becomes current, of the next one: Each has the slot of its parity.
    media_times_in_nanoseconds: [AtomicI64; 2],
    presented_frame: SeqLock<PresentedFrameRecord>,
}

impl From<DurationRepresentation> for TimeRecord {
    fn from(representation: DurationRepresentation) -> Self {
        Self {
            seconds: representation.seconds,
            nanoseconds: representation.nanoseconds,
            padding: 0,
        }
    }
}

impl From<TimeRecord> for DurationRepresentation {
    fn from(record: TimeRecord) -> Self {
        Self {
            seconds: record.seconds,
            nanoseconds: record.nanoseconds,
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

impl PresentedFrameRecord {
    /// The Compositor writes the record that WebContent reads, so WebContent must not believe a time that is not a
    /// Duration or dimensions that no decoded frame could have.
    fn validate(self, max_frame_dimension: u32) -> Option<PresentedFrame> {
        if self.width > max_frame_dimension || self.height > max_frame_dimension {
            return None;
        }
        Some(PresentedFrame {
            generation: self.generation,
            presented_frame_count: self.presented_frame_count,
            dropped_frame_count: self.dropped_frame_count,
            media_time: Duration::from_shared_memory_representation(self.media_time.into()).unwrap_or_default(),
            presentation_time: MonotonicTime::from_shared_memory_representation(self.presentation_time.into())
                .unwrap_or_default(),
            width: self.width,
            height: self.height,
            frame_is_up_to_date: self.frame_is_up_to_date != 0,
        })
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

    pub fn allocate() -> Result<Self, &'static str> {
        let buffer = AnonymousBuffer::create(Self::SHARED_MEMORY_SIZE)
            .map_err(|_| "Video frame presentation page cannot be allocated")?;
        Self::create(buffer)
    }

    pub fn share(&self) -> Result<Self, &'static str> {
        Self::create(self.buffer.share())
    }

    fn shared_state(&self) -> &SharedState {
        // SAFETY: The page-aligned mapping holds the whole state for as long as this lives, all of it atomics.
        unsafe { &*self.mapping.as_mut_ptr().cast::<SharedState>() }
    }

    // Every change to the word is a read-modify-write. It guards only the media times, so replacing a generation and
    // holding one are all that needs ordering.

    fn media_time_slot(&self, generation: u64) -> &AtomicI64 {
        &self.shared_state().media_times_in_nanoseconds[(generation % 2) as usize]
    }

    /// Must come before replace_generation() makes the next generation current, so that a held generation always has
    /// its media time.
    pub fn set_media_time_of_next_generation(&self, next_generation: u64, media_time: Duration) {
        self.media_time_slot(next_generation)
            .store(media_time.to_nanoseconds(), Ordering::Release);
    }

    pub fn media_time_if_current(&self, generation: u64) -> Option<Duration> {
        let media_time = self.media_time_slot(generation).load(Ordering::Acquire);
        (self.current_generation() == generation).then(|| Duration::from_nanoseconds(media_time))
    }

    /// Answers the generation that was replaced, with the holds that were on it.
    pub fn replace_generation(&self, new_generation: u64) -> GenerationAndHolds {
        let replacement = GenerationAndHolds {
            generation: new_generation,
            hold_count: 0,
        };
        GenerationAndHolds::unpack(
            self.shared_state()
                .generation_and_holds
                .swap(replacement.pack(), Ordering::Release),
        )
    }

    pub fn current_generation(&self) -> u64 {
        GenerationAndHolds::unpack(self.shared_state().generation_and_holds.load(Ordering::Relaxed)).generation
    }

    pub fn is_held(&self, generation: u64) -> bool {
        let current = GenerationAndHolds::unpack(self.shared_state().generation_and_holds.load(Ordering::Acquire));
        current.generation == generation && current.hold_count != 0
    }

    pub fn hold_current_generation(&self) -> Option<u64> {
        self.hold(None)
    }

    #[must_use]
    pub fn hold_generation(&self, generation: u64) -> bool {
        self.hold(Some(generation)).is_some()
    }

    fn hold(&self, required_generation: Option<u64>) -> Option<u64> {
        let word = &self.shared_state().generation_and_holds;
        let mut expected = word.load(Ordering::Relaxed);
        for _ in 0..MAX_COMPARE_EXCHANGE_ATTEMPTS_BEFORE_ASSUMING_A_MISBEHAVING_PEER {
            let current = GenerationAndHolds::unpack(expected);
            if current.generation == Self::RETIRED_GENERATION || current.hold_count == MAX_HOLD_COUNT {
                return None;
            }
            if required_generation.is_some_and(|required| required != current.generation) {
                return None;
            }
            let held = GenerationAndHolds {
                generation: current.generation,
                hold_count: current.hold_count + 1,
            };
            match word.compare_exchange(expected, held.pack(), Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => return Some(current.generation),
                Err(actual) => expected = actual,
            }
        }
        None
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

    pub fn presented_frame(&self, max_frame_dimension: u32) -> Option<PresentedFrame> {
        self.shared_state()
            .presented_frame
            .read()?
            .validate(max_frame_dimension)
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
pub(crate) mod tests {
    use super::*;

    pub(crate) fn page_of_web_content_and_compositor() -> (VideoFramePresentationPage, VideoFramePresentationPage) {
        let web_content = VideoFramePresentationPage::allocate().unwrap();
        let compositor = web_content.share().unwrap();
        (web_content, compositor)
    }

    #[test]
    fn holds_are_counted_on_the_generation_they_were_taken_on() {
        let (web_content, compositor) = page_of_web_content_and_compositor();
        assert_eq!(compositor.replace_generation(1).generation, 0);
        assert_eq!(web_content.hold_current_generation(), Some(1));
        assert!(web_content.hold_generation(1));
        assert!(!web_content.hold_generation(2));

        let replaced = compositor.replace_generation(2);
        assert_eq!((replaced.generation, replaced.hold_count), (1, 2));
        assert_eq!(web_content.current_generation(), 2);
        assert!(!web_content.hold_generation(1));
    }

    #[test]
    fn a_held_generation_has_its_media_time_before_its_record_is_published() {
        let (web_content, compositor) = page_of_web_content_and_compositor();
        let [first, second] = [40, 80].map(Duration::from_milliseconds);
        compositor.set_media_time_of_next_generation(1, first);
        compositor.replace_generation(1);
        assert_eq!(web_content.hold_current_generation(), Some(1));
        assert_eq!(web_content.presented_frame(1920).unwrap().generation, 0);
        assert_eq!(web_content.media_time_if_current(1), Some(first));

        compositor.set_media_time_of_next_generation(2, second);
        assert_eq!(web_content.media_time_if_current(1), Some(first));
        compositor.replace_generation(2);
        assert_eq!(web_content.media_time_if_current(1), None);
        assert_eq!(web_content.media_time_if_current(2), Some(second));
    }

    #[test]
    fn holds_are_released_in_place_only_while_their_generation_is_current() {
        let (web_content, compositor) = page_of_web_content_and_compositor();
        compositor.replace_generation(1);
        assert_eq!(web_content.hold_current_generation(), Some(1));
        assert_eq!(web_content.release_hold_if_current(1), ReleaseResult::Released);
        assert_eq!(web_content.release_hold_if_current(1), ReleaseResult::NotHeld);

        assert_eq!(web_content.hold_current_generation(), Some(1));
        assert_eq!(compositor.replace_generation(2).hold_count, 1);
        assert_eq!(web_content.release_hold_if_current(1), ReleaseResult::NotCurrent);
    }

    #[test]
    fn a_retired_sink_cannot_be_held() {
        let (web_content, compositor) = page_of_web_content_and_compositor();
        compositor.replace_generation(VideoFramePresentationPage::RETIRED_GENERATION);
        assert_eq!(web_content.hold_current_generation(), None);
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
        let (web_content, compositor) = page_of_web_content_and_compositor();
        let frame = PresentedFrame {
            generation: 1,
            presented_frame_count: 3,
            dropped_frame_count: 2,
            media_time: Duration::from_milliseconds(-1500),
            presentation_time: MonotonicTime::from_nanoseconds(2_000_000_001),
            width: 1920,
            height: 1080,
            frame_is_up_to_date: true,
        };
        compositor.publish_presented_frame(frame);
        assert_eq!(web_content.presented_frame(1920), Some(frame));
    }

    #[test]
    fn forged_presented_frames_are_not_believed() {
        let (web_content, compositor) = page_of_web_content_and_compositor();
        let mut record = PresentedFrameRecord::from(PresentedFrame {
            width: 1920,
            height: 1080,
            ..PresentedFrame::default()
        });
        record.media_time = TimeRecord {
            seconds: 3,
            nanoseconds: 2_000_000_000,
            padding: 0,
        };
        compositor.shared_state().presented_frame.store(record);
        let read_back = web_content.presented_frame(1920).unwrap();
        assert_eq!((read_back.media_time, read_back.width), (Duration::zero(), 1920));

        record.width = 1921;
        compositor.shared_state().presented_frame.store(record);
        assert_eq!(web_content.presented_frame(1920), None);
    }
}
