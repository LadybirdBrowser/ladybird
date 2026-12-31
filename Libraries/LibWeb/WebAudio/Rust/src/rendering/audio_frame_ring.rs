/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use libaudio_rust::shared_audio_frame_ring::CacheAligned;

/// A lock-free, allocation-free single-producer/single-consumer ring of interleaved frames.
// Invariants:
// - head and tail are monotonically increasing frame counters, with tail >= head.
// - tail is only written by the producer; head is only written by the consumer.
// - tail - head is the number of frames in the ring, at most frame_capacity.
// NB: The producer of an AnalyserNode's ring also pops from it, which can break the last two for a moment. The samples
//     are atomic, so all that a thread can then see is the wrong frames.
pub struct AudioFrameRing {
    channel_count: usize,
    frame_capacity: u64,
    tail: CacheAligned<AtomicU64>,
    head: CacheAligned<AtomicU64>,
    /// The bits of each f32.
    samples: Box<[AtomicU32]>,
}

impl AudioFrameRing {
    /// The frame capacity is rounded up to the next power of two.
    pub fn new(minimum_frame_capacity: usize, channel_count: usize) -> Self {
        assert!(minimum_frame_capacity > 0);
        assert!(channel_count > 0);
        let frame_capacity = minimum_frame_capacity.next_power_of_two();
        Self {
            channel_count,
            frame_capacity: frame_capacity as u64,
            tail: CacheAligned(AtomicU64::new(0)),
            head: CacheAligned(AtomicU64::new(0)),
            samples: (0..frame_capacity * channel_count).map(|_| AtomicU32::new(0)).collect(),
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channel_count
    }

    /// The samples in the order of the ring, from those of the frame with the index on.
    fn samples_from(&self, frame_index: u64) -> impl Iterator<Item = &AtomicU32> {
        let first_frame = (frame_index & (self.frame_capacity - 1)) as usize;
        let (wrapped, contiguous) = self.samples.split_at(first_frame * self.channel_count);
        contiguous.iter().chain(wrapped)
    }

    /// Producer only. Writes as many whole frames as fit, and returns how many it wrote.
    pub fn try_push(&self, interleaved_samples: &[f32]) -> usize {
        assert!(interleaved_samples.len().is_multiple_of(self.channel_count));
        let tail = self.tail.0.load(Ordering::Relaxed);
        let frame_count = self.frames_free().min(interleaved_samples.len() / self.channel_count);
        let interleaved_samples = &interleaved_samples[..frame_count * self.channel_count];
        for (sample, slot) in interleaved_samples.iter().zip(self.samples_from(tail)) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        self.tail
            .0
            .store(tail.wrapping_add(frame_count as u64), Ordering::Release);
        frame_count
    }

    /// Consumer only. Reads as many whole frames as there are and fit, and returns how many it read.
    pub fn try_pop(&self, interleaved_samples: &mut [f32]) -> usize {
        assert!(interleaved_samples.len().is_multiple_of(self.channel_count));
        let head = self.head.0.load(Ordering::Relaxed);
        let frame_count = self
            .frames_available()
            .min(interleaved_samples.len() / self.channel_count);
        let interleaved_samples = &mut interleaved_samples[..frame_count * self.channel_count];
        for (sample, slot) in interleaved_samples.iter_mut().zip(self.samples_from(head)) {
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        self.head
            .0
            .store(head.wrapping_add(frame_count as u64), Ordering::Release);
        frame_count
    }

    /// Conservative on the consumer thread: at least this many frames can be popped.
    pub fn frames_available(&self) -> usize {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        tail.saturating_sub(head).min(self.frame_capacity) as usize
    }

    /// Conservative on the producer thread: at least this many frames can be pushed.
    pub fn frames_free(&self) -> usize {
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        self.frame_capacity.saturating_sub(tail.saturating_sub(head)) as usize
    }
}

/// Pushes the frames of a block that comes from the source of a track, or drops all of them if they do not fit.
///
/// # Safety
///
/// The ring must be one that Arc::into_raw() gave out.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_audio_frame_ring_push_block(
    ring: *const AudioFrameRing,
    interleaved_samples: ak::Span<'_, f32>,
) {
    // SAFETY: Guaranteed by the caller.
    let ring = unsafe { &*ring };
    let interleaved_samples = interleaved_samples.as_slice();
    if interleaved_samples.len() / ring.channel_count <= ring.frames_free() {
        ring.try_push(interleaved_samples);
    }
}

/// # Safety
///
/// The ring must be one that Arc::into_raw() gave out, which nothing uses after this.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_audio_frame_ring_release(ring: *const AudioFrameRing) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Arc::from_raw(ring) });
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL_COUNT: usize = 2;

    // Encodes an exact stamp for each sample of a frame, so that any reordered, torn, or repeated frame is detectable.
    fn frames(first_frame: usize, frame_count: usize) -> Vec<f32> {
        (first_frame * CHANNEL_COUNT..(first_frame + frame_count) * CHANNEL_COUNT)
            .map(|sample| sample as f32)
            .collect()
    }

    #[test]
    fn whole_frames_are_pushed_and_popped_as_far_as_they_fit() {
        let ring = AudioFrameRing::new(3, CHANNEL_COUNT);
        assert_eq!((ring.frames_available(), ring.frames_free()), (0, 4));
        assert_eq!(ring.try_push(&frames(0, 3)), 3);
        assert_eq!(ring.try_push(&frames(3, 3)), 1);
        assert_eq!((ring.frames_available(), ring.frames_free()), (4, 0));
        assert_eq!(ring.try_push(&frames(4, 1)), 0);

        let mut output = vec![0.; 8 * CHANNEL_COUNT];
        assert_eq!(ring.try_pop(&mut output), 4);
        assert_eq!(output[..4 * CHANNEL_COUNT], frames(0, 4));
        assert_eq!(ring.try_pop(&mut output), 0);
    }

    #[test]
    fn frames_keep_their_order_across_threads_and_the_end_of_the_ring() {
        const FRAME_COUNT: usize = 50_000;
        let ring = AudioFrameRing::new(64, CHANNEL_COUNT);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut next_frame = 0;
                while next_frame < FRAME_COUNT {
                    let frame_count = (next_frame % 29 + 1).min(FRAME_COUNT - next_frame);
                    next_frame += ring.try_push(&frames(next_frame, frame_count));
                }
            });
            let mut next_frame = 0;
            let mut output = vec![0.; 17 * CHANNEL_COUNT];
            while next_frame < FRAME_COUNT {
                let frame_count = ring.try_pop(&mut output);
                assert_eq!(output[..frame_count * CHANNEL_COUNT], frames(next_frame, frame_count));
                next_frame += frame_count;
            }
        });
    }
}
