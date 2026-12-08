/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::{Error, ErrorOr};
use ak::seq_lock::SeqLock as AtomicSeqLock;
use ak::tearable_atomic::Tearable;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping, duplicate_anonymous_buffer};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(target_arch = "aarch64")]
const SYSTEM_CACHE_ALIGNMENT_SIZE: usize = 256;
#[cfg(not(target_arch = "aarch64"))]
const SYSTEM_CACHE_ALIGNMENT_SIZE: usize = 64;

#[repr(C)]
#[cfg_attr(target_arch = "aarch64", repr(align(256)))]
#[cfg_attr(not(target_arch = "aarch64"), repr(align(64)))]
struct CacheAligned<T>(T);

const _: () = assert!(align_of::<CacheAligned<u64>>() == SYSTEM_CACHE_ALIGNMENT_SIZE);

// Invariants:
// - head and tail are monotonically increasing frame counters, with tail >= head.
// - tail is only written by the producer; head is only written by the consumer.
// - tail - head is the number of frames in the ring, at most frame_capacity.
#[repr(C)]
struct AudioFrameRingHeader {
    channel_count: u32,
    frame_capacity: u64,
    tail: CacheAligned<u64>,
    head: CacheAligned<u64>,
}

// Where the consumer stood at its last device callback, and when the device will have played that far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct PlaybackStreamConsumptionAnchor {
    pub frames_consumed: u64,
    pub played_at_ns: i64,
    pub playing: bool,
}

// The capture time of a frame that the frames after it follow on from, until the next anchor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct CaptureTimeAnchor {
    pub frame_index: u64,
    pub captured_at_ns: i64,
}

// The anchors of the frames still in the ring, oldest first. Each times the frames up to the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct CaptureTimeAnchors {
    pub anchors: [CaptureTimeAnchor; CaptureTimeAnchors::CAPACITY],
    pub count: u8,
}

impl CaptureTimeAnchors {
    pub const CAPACITY: usize = 8;
}

#[repr(C)]
struct SeqLock<T> {
    version: u64,
    value: T,
}

#[repr(C)]
struct Header {
    ring: AudioFrameRingHeader,
    sample_rate: u32,
    consumption: CacheAligned<SeqLock<PlaybackStreamConsumptionAnchor>>,
    capture_time: CacheAligned<SeqLock<CaptureTimeAnchors>>,
}

const SAMPLES_OFFSET: usize =
    (size_of::<Header>() + SYSTEM_CACHE_ALIGNMENT_SIZE - 1) & !(SYSTEM_CACHE_ALIGNMENT_SIZE - 1);

const _: () = assert!(size_of::<PlaybackStreamConsumptionAnchor>() == 24);
const _: () = assert!(align_of::<PlaybackStreamConsumptionAnchor>() == 8);
const _: () = assert!(offset_of!(PlaybackStreamConsumptionAnchor, frames_consumed) == 0);
const _: () = assert!(offset_of!(PlaybackStreamConsumptionAnchor, played_at_ns) == 8);
const _: () = assert!(offset_of!(PlaybackStreamConsumptionAnchor, playing) == 16);
const _: () = assert!(size_of::<CaptureTimeAnchor>() == 16);
const _: () = assert!(offset_of!(CaptureTimeAnchor, frame_index) == 0);
const _: () = assert!(offset_of!(CaptureTimeAnchor, captured_at_ns) == 8);
const _: () = assert!(size_of::<CaptureTimeAnchors>() == 136);
const _: () = assert!(align_of::<CaptureTimeAnchors>() == 8);
const _: () = assert!(offset_of!(CaptureTimeAnchors, anchors) == 0);
const _: () = assert!(offset_of!(CaptureTimeAnchors, count) == 128);
const _: () = assert!(size_of::<SeqLock<PlaybackStreamConsumptionAnchor>>() == 32);
const _: () = assert!(size_of::<SeqLock<CaptureTimeAnchors>>() == 144);
const _: () = assert!(offset_of!(AudioFrameRingHeader, channel_count) == 0);
const _: () = assert!(offset_of!(AudioFrameRingHeader, frame_capacity) == 8);
const _: () = assert!(offset_of!(AudioFrameRingHeader, tail) == SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(offset_of!(AudioFrameRingHeader, head) == 2 * SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(size_of::<AudioFrameRingHeader>() == 3 * SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(offset_of!(Header, ring) == 0);
const _: () = assert!(offset_of!(Header, sample_rate) == 3 * SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(offset_of!(Header, consumption) == 4 * SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(offset_of!(Header, capture_time) == 5 * SYSTEM_CACHE_ALIGNMENT_SIZE);
const _: () = assert!(
    SAMPLES_OFFSET
        == 5 * SYSTEM_CACHE_ALIGNMENT_SIZE
            + size_of::<SeqLock<CaptureTimeAnchors>>().next_multiple_of(SYSTEM_CACHE_ALIGNMENT_SIZE)
);

// A single-producer, single-consumer ring of interleaved float frames in shared memory, with the consumption anchor.
#[derive(Debug)]
pub struct SharedAudioFrameRing {
    buffer: AnonymousBuffer,
    sample_rate: u32,
    channel_count: u32,
    frame_capacity: usize,
}

impl SharedAudioFrameRing {
    // Consumer side, from a buffer received over IPC. Fails unless the header agrees with the buffer's size.
    pub fn create(buffer: AnonymousBuffer) -> ErrorOr<SharedAudioFrameRing> {
        if buffer.shared_memory.is_none() || buffer.size() < SAMPLES_OFFSET as u64 {
            return Err(Error::from_string_literal(
                "Audio frame ring buffer is too small for its header",
            ));
        }
        let mapping = buffer.map_read_only().map_err(|error| match error.raw_os_error() {
            Some(code) => Error::from_errno(code),
            None => Error::from_string_literal("Anonymous buffer is smaller than its claimed size"),
        })?;

        let read_header_field = |offset: usize, field: &mut [u8]| {
            mapping
                .copy_to(offset, field)
                .expect("the header is within the mapping");
        };
        // Each dimension is read once: the other side of the ring can rewrite the header at any time.
        let mut sample_rate = [0; size_of::<u32>()];
        read_header_field(offset_of!(Header, sample_rate), &mut sample_rate);
        let sample_rate = u32::from_ne_bytes(sample_rate);
        let mut channel_count = [0; size_of::<u32>()];
        read_header_field(offset_of!(Header, ring.channel_count), &mut channel_count);
        let channel_count = u32::from_ne_bytes(channel_count);
        let mut frame_capacity = [0; size_of::<u64>()];
        read_header_field(offset_of!(Header, ring.frame_capacity), &mut frame_capacity);
        let frame_capacity = u64::from_ne_bytes(frame_capacity);
        if sample_rate == 0 || channel_count == 0 {
            return Err(Error::from_string_literal(
                "Audio frame ring has an invalid sample specification",
            ));
        }
        if frame_capacity == 0 || !frame_capacity.is_power_of_two() {
            return Err(Error::from_string_literal(
                "Audio frame ring has an invalid frame capacity",
            ));
        }
        // Divided rather than multiplied, so that no claimed capacity can wrap the size it needs.
        let maximum_frame_capacity = buffer
            .size()
            .wrapping_sub(SAMPLES_OFFSET as u64)
            .checked_div(u64::from(channel_count).wrapping_mul(size_of::<f32>() as u64))
            .expect("the channel count is not zero");
        if frame_capacity > maximum_frame_capacity {
            return Err(Error::from_string_literal(
                "Audio frame ring buffer is too small for its frame capacity",
            ));
        }
        drop(mapping);
        Ok(SharedAudioFrameRing {
            buffer,
            sample_rate,
            channel_count,
            frame_capacity: frame_capacity as usize,
        })
    }

    pub fn buffer(&self) -> &AnonymousBuffer {
        &self.buffer
    }

    pub fn into_buffer(self) -> AnonymousBuffer {
        self.buffer
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channel_count(&self) -> u32 {
        self.channel_count
    }

    pub fn frame_capacity(&self) -> usize {
        self.frame_capacity
    }
}

impl Encode for SharedAudioFrameRing {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(self.buffer())
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode_owned(self.buffer)
    }
}

impl Decode for SharedAudioFrameRing {
    const MIN_ENCODED_SIZE: usize = AnonymousBuffer::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let buffer = decoder.decode::<AnonymousBuffer>()?;
        SharedAudioFrameRing::create(buffer).map_err(|error| {
            if error.is_errno() {
                return DecodeError::Attachment(error.to_string());
            }
            DecodeError::InvalidValue(error.string_literal())
        })
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct ConsumptionAnchorRecord {
    frames_consumed: u64,
    played_at_ns: i64,
    playing: u8,
    padding: [u8; 7],
}

// SAFETY: The fields leave no padding, and every bit pattern is valid for each.
unsafe impl Tearable for ConsumptionAnchorRecord {}

#[repr(C)]
struct WriterHeader {
    channel_count: AtomicU32,
    frame_capacity: AtomicU64,
    tail: CacheAligned<AtomicU64>,
    head: CacheAligned<AtomicU64>,
    sample_rate: AtomicU32,
    consumption: CacheAligned<AtomicSeqLock<ConsumptionAnchorRecord>>,
}

const _: () = assert!(size_of::<ConsumptionAnchorRecord>() == size_of::<PlaybackStreamConsumptionAnchor>());
const _: () = assert!(offset_of!(ConsumptionAnchorRecord, frames_consumed) == 0);
const _: () = assert!(offset_of!(ConsumptionAnchorRecord, played_at_ns) == 8);
const _: () = assert!(offset_of!(ConsumptionAnchorRecord, playing) == 16);
const _: () = assert!(
    size_of::<AtomicSeqLock<ConsumptionAnchorRecord>>() == size_of::<SeqLock<PlaybackStreamConsumptionAnchor>>()
);
const _: () = assert!(offset_of!(WriterHeader, channel_count) == offset_of!(Header, ring.channel_count));
const _: () = assert!(offset_of!(WriterHeader, frame_capacity) == offset_of!(Header, ring.frame_capacity));
const _: () = assert!(offset_of!(WriterHeader, tail) == offset_of!(Header, ring.tail));
const _: () = assert!(offset_of!(WriterHeader, head) == offset_of!(Header, ring.head));
const _: () = assert!(offset_of!(WriterHeader, sample_rate) == offset_of!(Header, sample_rate));
const _: () = assert!(offset_of!(WriterHeader, consumption) == offset_of!(Header, consumption));
const _: () = assert!(size_of::<WriterHeader>() <= SAMPLES_OFFSET);

fn round_up_to_a_power_of_two(value: u64) -> ErrorOr<u64> {
    value
        .checked_next_power_of_two()
        .ok_or(Error::from_string_literal("Audio frame ring is too large"))
}

fn buffer_size_for(frame_capacity: u64, channel_count: u32) -> ErrorOr<usize> {
    let too_large = Error::from_string_literal("Audio frame ring is too large");
    let sample_byte_count = usize::try_from(frame_capacity)
        .map_err(|_| too_large)?
        .checked_mul(channel_count as usize)
        .and_then(|sample_count| sample_count.checked_mul(size_of::<f32>()))
        .ok_or(too_large)?;
    SAMPLES_OFFSET.checked_add(sample_byte_count).ok_or(too_large)
}

fn frames_in_nanoseconds(nanoseconds: i64, sample_rate: u32) -> u64 {
    let whole_seconds = nanoseconds.checked_div(1_000_000_000).unwrap();
    let remainder_ns = nanoseconds.checked_rem(1_000_000_000).unwrap();
    whole_seconds.saturating_mul(i64::from(sample_rate)).saturating_add(
        remainder_ns
            .saturating_mul(i64::from(sample_rate))
            .checked_div(1_000_000_000)
            .unwrap(),
    ) as u64
}

pub struct SharedAudioFrameRingWriter {
    ring: SharedAudioFrameRing,
    mapping: WritableSharedMemoryMapping,
    last_estimated_frames_played: AtomicU64,
}

impl SharedAudioFrameRingWriter {
    // Producer side. The frame capacity is rounded up to the next power of two.
    pub fn create(sample_rate: u32, channel_count: u32, minimum_frame_capacity: usize) -> ErrorOr<Self> {
        assert!(sample_rate > 0);
        assert!(channel_count > 0);
        assert!(minimum_frame_capacity > 0);

        let frame_capacity = round_up_to_a_power_of_two(minimum_frame_capacity as u64)?;
        let buffer = AnonymousBuffer::create(buffer_size_for(frame_capacity, channel_count)?)?;
        let mapping = buffer.map_read_write()?;
        let writer = Self {
            ring: SharedAudioFrameRing {
                buffer,
                sample_rate,
                channel_count,
                frame_capacity: frame_capacity as usize,
            },
            mapping,
            last_estimated_frames_played: AtomicU64::new(0),
        };
        let header = writer.header();
        header.channel_count.store(channel_count, Ordering::Relaxed);
        header.frame_capacity.store(frame_capacity, Ordering::Relaxed);
        header.sample_rate.store(sample_rate, Ordering::Relaxed);
        Ok(writer)
    }

    fn header(&self) -> &WriterHeader {
        // SAFETY: The page-aligned mapping holds the whole header for as long as this lives, all of it atomics.
        unsafe { &*self.mapping.as_ptr().cast::<WriterHeader>() }
    }

    pub fn duplicate_ring(&self) -> ErrorOr<SharedAudioFrameRing> {
        Ok(SharedAudioFrameRing {
            buffer: duplicate_anonymous_buffer(&self.ring.buffer)?,
            sample_rate: self.ring.sample_rate,
            channel_count: self.ring.channel_count,
            frame_capacity: self.ring.frame_capacity,
        })
    }

    pub fn buffer(&self) -> &AnonymousBuffer {
        self.ring.buffer()
    }

    pub fn sample_rate(&self) -> u32 {
        self.ring.sample_rate()
    }

    pub fn channel_count(&self) -> u32 {
        self.ring.channel_count()
    }

    pub fn frame_capacity(&self) -> usize {
        self.ring.frame_capacity()
    }

    fn write_samples(&self, first_sample_index: usize, samples: &[f32]) {
        let sample_capacity = self.frame_capacity().wrapping_mul(self.channel_count() as usize);
        assert!(first_sample_index <= sample_capacity);
        assert!(samples.len() <= sample_capacity.wrapping_sub(first_sample_index));
        // SAFETY: The range is within the samples of the mapping, which only this side of the ring writes to.
        unsafe {
            let destination = self
                .mapping
                .as_mut_ptr()
                .add(SAMPLES_OFFSET)
                .cast::<f32>()
                .add(first_sample_index);
            std::ptr::copy_nonoverlapping(samples.as_ptr(), destination, samples.len());
        }
    }

    // Producer only. Writes as many whole frames as fit and returns the number of frames
    // actually written; the caller decides what to do with any frames that did not fit.
    pub fn try_push(&self, interleaved_samples: &[f32]) -> usize {
        let channel_count = self.channel_count() as usize;
        let frame_capacity = self.frame_capacity() as u64;
        assert!(interleaved_samples.len().is_multiple_of(channel_count));

        let header = self.header();
        let tail = header.tail.0.load(Ordering::Relaxed);
        let head = header.head.0.load(Ordering::Acquire);
        let frames_to_write = (interleaved_samples.len().checked_div(channel_count).unwrap() as u64)
            .min(frame_capacity.wrapping_sub(tail.wrapping_sub(head)))
            .min(frame_capacity);
        if frames_to_write == 0 {
            return 0;
        }

        let first_frame_index = tail & frame_capacity.wrapping_sub(1);
        let first_chunk_frames = frames_to_write.min(frame_capacity.wrapping_sub(first_frame_index));
        let first_chunk_samples = (first_chunk_frames as usize).wrapping_mul(channel_count);
        self.write_samples(
            (first_frame_index as usize).wrapping_mul(channel_count),
            &interleaved_samples[..first_chunk_samples],
        );
        if first_chunk_frames < frames_to_write {
            let frames_to_write_samples = (frames_to_write as usize).wrapping_mul(channel_count);
            self.write_samples(0, &interleaved_samples[first_chunk_samples..frames_to_write_samples]);
        }

        header
            .tail
            .0
            .store(tail.wrapping_add(frames_to_write), Ordering::Release);
        frames_to_write as usize
    }

    // Conservative on the consumer thread: at least this many frames can be popped.
    pub fn frames_available(&self) -> usize {
        let header = self.header();
        let head = header.head.0.load(Ordering::Relaxed);
        let tail = header.tail.0.load(Ordering::Acquire);
        tail.wrapping_sub(head) as usize
    }

    // Conservative on the producer thread: at least this many frames can be pushed.
    pub fn frames_free(&self) -> usize {
        let header = self.header();
        let tail = header.tail.0.load(Ordering::Relaxed);
        let head = header.head.0.load(Ordering::Acquire);
        self.frame_capacity().wrapping_sub(tail.wrapping_sub(head) as usize)
    }

    // Producer only.
    pub fn frames_written(&self) -> u64 {
        self.header().tail.0.load(Ordering::Relaxed)
    }

    // Monotonic and never past what was written; extrapolates from the anchor while the consumer was playing. Any
    // thread.
    pub fn estimate_frames_played(&self, monotonic_ns: i64) -> u64 {
        let mut previous_estimate = self.last_estimated_frames_played.load(Ordering::Relaxed);
        let Some(anchor) = self.header().consumption.0.read() else {
            return previous_estimate;
        };

        let mut estimate = anchor.frames_consumed;
        if monotonic_ns < anchor.played_at_ns {
            // The device still holds the tail of what it consumed.
            let pending_frames =
                frames_in_nanoseconds(anchor.played_at_ns.saturating_sub(monotonic_ns), self.sample_rate());
            estimate = if pending_frames >= estimate {
                0
            } else {
                estimate.wrapping_sub(pending_frames)
            };
        } else if anchor.playing != 0 {
            estimate = estimate.wrapping_add(frames_in_nanoseconds(
                monotonic_ns.saturating_sub(anchor.played_at_ns),
                self.sample_rate(),
            ));
        }
        estimate = estimate.min(self.frames_written());

        // Only ever raise the published estimate, whichever thread gets there first.
        while estimate > previous_estimate {
            match self.last_estimated_frames_played.compare_exchange(
                previous_estimate,
                estimate,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return estimate,
                Err(actual) => previous_estimate = actual,
            }
        }
        previous_estimate
    }

    // `played_at_ns` is when the device will have played everything consumed so far.
    pub fn publish_consumption(&self, played_at_ns: i64, playing: bool) {
        let header = self.header();
        let anchor = ConsumptionAnchorRecord {
            frames_consumed: header.head.0.load(Ordering::Relaxed),
            played_at_ns,
            playing: u8::from(playing),
            padding: [0; 7],
        };
        header.consumption.0.store(anchor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: u32 = 48000;
    const CHANNEL_COUNT: u32 = 2;

    fn write_header(buffer: &AnonymousBuffer, sample_rate: u32, channel_count: u32, frame_capacity: u64) {
        let mapping = buffer.map_read_write().unwrap();
        mapping
            .copy_from(offset_of!(Header, sample_rate), &sample_rate.to_ne_bytes())
            .unwrap();
        mapping
            .copy_from(offset_of!(Header, ring.channel_count), &channel_count.to_ne_bytes())
            .unwrap();
        mapping
            .copy_from(offset_of!(Header, ring.frame_capacity), &frame_capacity.to_ne_bytes())
            .unwrap();
    }

    fn buffer_size_for(frame_capacity: usize, channel_count: u32) -> usize {
        SAMPLES_OFFSET
            .checked_add(
                frame_capacity
                    .checked_mul(channel_count as usize)
                    .unwrap()
                    .checked_mul(size_of::<f32>())
                    .unwrap(),
            )
            .unwrap()
    }

    fn create_producer_buffer(sample_rate: u32, channel_count: u32, frame_capacity: usize) -> AnonymousBuffer {
        let buffer = AnonymousBuffer::create(buffer_size_for(frame_capacity, channel_count)).unwrap();
        write_header(&buffer, sample_rate, channel_count, frame_capacity as u64);
        buffer
    }

    fn claiming_size(buffer: &AnonymousBuffer, size: u64) -> AnonymousBuffer {
        let (_, fd) = buffer.shared_memory.as_ref().unwrap();
        AnonymousBuffer {
            shared_memory: Some((size, fd.try_clone().unwrap())),
        }
    }

    fn decode_error_of(buffer: AnonymousBuffer) -> DecodeError {
        let mut encoder = Encoder::new();
        encoder.encode_owned(buffer).unwrap();
        let (bytes, attachments) = encoder.finish();
        Decoder::new(&bytes, attachments)
            .decode::<SharedAudioFrameRing>()
            .unwrap_err()
    }

    #[test]
    fn rings_go_as_their_buffer() {
        let buffer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
        let size = buffer_size_for(16, CHANNEL_COUNT) as u64;
        let ring = SharedAudioFrameRing::create(buffer).unwrap();

        let mut expected = Vec::new();
        expected.push(1u8);
        expected.extend_from_slice(&size.to_ne_bytes());

        let mut encoder = Encoder::new();
        encoder.encode(&ring).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, expected);
        assert_eq!(attachments.len(), 1);

        let mut decoder = Decoder::new(&expected, attachments);
        let decoded = decoder.decode::<SharedAudioFrameRing>().unwrap();
        assert!(decoder.is_at_end());
        assert_eq!(decoder.remaining_attachments(), 0);
        assert_eq!(decoded.buffer().size(), size);
        assert_eq!(decoded.sample_rate(), SAMPLE_RATE);
        assert_eq!(decoded.channel_count(), CHANNEL_COUNT);
        assert_eq!(decoded.frame_capacity(), 16);

        let mut encoder = Encoder::new();
        encoder.encode_owned(decoded).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, expected);
        assert_eq!(attachments.len(), 1);
    }

    #[test]
    fn consumer_mapping_sees_the_header() {
        let producer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
        let consumer = SharedAudioFrameRing::create(claiming_size(&producer, producer.size())).unwrap();
        assert_eq!(consumer.frame_capacity(), 16);
        assert_eq!(consumer.sample_rate(), SAMPLE_RATE);
        assert_eq!(consumer.channel_count(), CHANNEL_COUNT);
        assert_eq!(consumer.into_buffer().size(), producer.size());
    }

    #[test]
    fn rejects_buffers_that_do_not_match_their_header() {
        let producer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 64);

        // A mapping that claims fewer bytes than the header's capacity needs.
        let truncated = claiming_size(&producer, 512);
        assert!(SharedAudioFrameRing::create(truncated).is_err());

        // A buffer with no header to speak of.
        let zeroed = AnonymousBuffer::create(4096).unwrap();
        assert!(SharedAudioFrameRing::create(zeroed).is_err());

        // A power-of-two capacity whose size in bytes wraps around to nothing.
        let overflowing = claiming_size(&producer, producer.size());
        overflowing
            .map_read_write()
            .unwrap()
            .copy_from(offset_of!(Header, ring.frame_capacity), &(1u64 << 61).to_ne_bytes())
            .unwrap();
        assert!(SharedAudioFrameRing::create(overflowing).is_err());
    }

    #[test]
    fn an_empty_buffer_is_refused() {
        let expected = [0u8];
        let mut encoder = Encoder::new();
        encoder.encode(&AnonymousBuffer::empty()).unwrap();
        assert_eq!(encoder.finish().0, expected);
        assert_eq!(
            Decoder::new(&expected, [])
                .decode::<SharedAudioFrameRing>()
                .unwrap_err(),
            DecodeError::InvalidValue("Audio frame ring buffer is too small for its header")
        );
    }

    #[test]
    fn a_buffer_smaller_than_the_header_is_refused() {
        let buffer = AnonymousBuffer::create(SAMPLES_OFFSET).unwrap();
        write_header(&buffer, SAMPLE_RATE, CHANNEL_COUNT, 1);
        let short_claim = claiming_size(&buffer, SAMPLES_OFFSET as u64 - 1);
        assert_eq!(
            decode_error_of(short_claim),
            DecodeError::InvalidValue("Audio frame ring buffer is too small for its header")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_buffer_claiming_more_than_its_memory_is_refused() {
        let buffer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
        // The system rounds the memory up to whole pages, so the claim goes well past them.
        let lying = claiming_size(&buffer, buffer.size() + (1 << 20));
        assert_eq!(
            decode_error_of(lying),
            DecodeError::InvalidValue("Anonymous buffer is smaller than its claimed size")
        );
    }

    #[test]
    fn a_header_without_a_sample_specification_is_refused() {
        for (sample_rate, channel_count) in [(0, CHANNEL_COUNT), (SAMPLE_RATE, 0), (0, 0)] {
            let buffer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
            write_header(&buffer, sample_rate, channel_count, 16);
            assert_eq!(
                decode_error_of(buffer),
                DecodeError::InvalidValue("Audio frame ring has an invalid sample specification")
            );
        }
    }

    #[test]
    fn a_header_with_an_invalid_frame_capacity_is_refused() {
        for frame_capacity in [0, 3, 12, u64::MAX] {
            let buffer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
            write_header(&buffer, SAMPLE_RATE, CHANNEL_COUNT, frame_capacity);
            assert_eq!(
                decode_error_of(buffer),
                DecodeError::InvalidValue("Audio frame ring has an invalid frame capacity")
            );
        }
    }

    #[test]
    fn a_frame_capacity_past_the_buffer_is_refused() {
        for frame_capacity in [32, 1 << 61, 1 << 63] {
            let buffer = create_producer_buffer(SAMPLE_RATE, CHANNEL_COUNT, 16);
            write_header(&buffer, SAMPLE_RATE, CHANNEL_COUNT, frame_capacity);
            assert_eq!(
                decode_error_of(buffer),
                DecodeError::InvalidValue("Audio frame ring buffer is too small for its frame capacity")
            );
        }
    }

    #[test]
    fn a_buffer_larger_than_its_frames_need_is_accepted() {
        let buffer = AnonymousBuffer::create(buffer_size_for(16, CHANNEL_COUNT) + 3).unwrap();
        write_header(&buffer, SAMPLE_RATE, CHANNEL_COUNT, 16);
        let ring = SharedAudioFrameRing::create(buffer).unwrap();
        assert_eq!(ring.frame_capacity(), 16);
    }
}
