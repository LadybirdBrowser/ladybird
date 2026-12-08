/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::time::Duration;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, duplicate_anonymous_buffer};
use std::sync::atomic::AtomicBool;

const SAMPLE_RATE: u32 = 48000;
const FRAMES_PER_BLOCK: i64 = 1000;

fn make_timing(block_index: i64) -> AudioBlockTiming {
    let mut timing = AudioBlockTiming::default();
    timing.initialize_at_frame_index(block_index * FRAMES_PER_BLOCK, SAMPLE_RATE, FRAMES_PER_BLOCK);
    timing
}

#[test]
fn empty_ring_has_no_timings() {
    let ring = AudioBlockTimingRing::new();
    assert!(ring.latest_timing().is_none());
    assert!(ring.find_timing_for_frame_index(0).is_none());
}

#[test]
fn find_timing_for_frame_index() {
    let ring = AudioBlockTimingRing::new();
    for block in 0..4 {
        ring.enqueue(make_timing(block));
    }

    // An index within a block finds that block.
    for block in 0..4 {
        let timing = ring.find_timing_for_frame_index((block * FRAMES_PER_BLOCK) + (FRAMES_PER_BLOCK / 2));
        assert!(timing.is_some());
        assert_eq!(timing.unwrap().first_frame_index(), block * FRAMES_PER_BLOCK);
    }

    // An index past the newest block finds the newest block.
    let past_end = ring.find_timing_for_frame_index(10 * FRAMES_PER_BLOCK);
    assert!(past_end.is_some());
    assert_eq!(past_end.unwrap().first_frame_index(), 3 * FRAMES_PER_BLOCK);

    // An index before the oldest block falls back to the oldest block.
    let before_start = ring.find_timing_for_frame_index(-FRAMES_PER_BLOCK);
    assert!(before_start.is_some());
    assert_eq!(before_start.unwrap().first_frame_index(), 0);

    let latest = ring.latest_timing();
    assert!(latest.is_some());
    assert_eq!(latest.unwrap().first_frame_index(), 3 * FRAMES_PER_BLOCK);
}

#[test]
fn clear_invalidates_timings() {
    let ring = AudioBlockTimingRing::new();
    for block in 0..4 {
        ring.enqueue(make_timing(block));
    }

    ring.clear();
    assert!(ring.latest_timing().is_none());
    assert!(ring.find_timing_for_frame_index(FRAMES_PER_BLOCK).is_none());

    ring.enqueue(make_timing(20));
    let timing = ring.latest_timing();
    assert!(timing.is_some());
    assert_eq!(timing.unwrap().first_frame_index(), 20 * FRAMES_PER_BLOCK);
}

#[test]
fn wraparound_keeps_only_newest_timings() {
    let ring = AudioBlockTimingRing::new();
    let block_count = AudioBlockTimingRing::CAPACITY as i64 * 2;
    for block in 0..block_count {
        ring.enqueue(make_timing(block));
    }

    // Timings that were overwritten fall back to the oldest retained block.
    let old_timing = ring.find_timing_for_frame_index(0);
    assert!(old_timing.is_some());
    let oldest_retained_block = block_count - AudioBlockTimingRing::CAPACITY as i64;
    assert_eq!(
        old_timing.unwrap().first_frame_index(),
        oldest_retained_block * FRAMES_PER_BLOCK
    );

    let latest = ring.latest_timing();
    assert!(latest.is_some());
    assert_eq!(
        latest.unwrap().first_frame_index(),
        (block_count - 1) * FRAMES_PER_BLOCK
    );
}

// The ring is designed to be placed in shared memory and read from another mapping of the
// same memory, as another process would.
#[test]
fn ring_is_readable_through_a_second_mapping() {
    let writer_buffer = AnonymousBuffer::create(size_of::<AudioBlockTimingRing>()).unwrap();
    let writer_mapping = writer_buffer.map_read_write().unwrap();
    // SAFETY: The mapping is new, aligned to a page and of the ring's size, and nothing else reaches it yet.
    unsafe {
        writer_mapping
            .as_mut_ptr()
            .cast::<AudioBlockTimingRing>()
            .write(AudioBlockTimingRing::new());
    };
    // SAFETY: The mapping holds the ring written above, all of which is read and written through atomics.
    let writer_ring = unsafe { &*writer_mapping.as_ptr().cast::<AudioBlockTimingRing>() };

    let reader_buffer = duplicate_anonymous_buffer(&writer_buffer).unwrap();
    let reader_mapping = reader_buffer.map_read_only().unwrap();
    // SAFETY: The mapping is of the memory that holds the ring written above, which is read through atomics.
    let reader_ring = unsafe { &*reader_mapping.as_ptr().cast::<AudioBlockTimingRing>() };
    assert_ne!(std::ptr::from_ref(writer_ring), std::ptr::from_ref(reader_ring));

    for block in 0..4 {
        writer_ring.enqueue(make_timing(block));
    }

    let timing = reader_ring.find_timing_for_frame_index(FRAMES_PER_BLOCK + 1);
    assert!(timing.is_some());
    assert_eq!(timing.unwrap().first_frame_index(), FRAMES_PER_BLOCK);

    writer_ring.clear();
    assert!(reader_ring.latest_timing().is_none());
}

#[test]
fn concurrent_reader_never_sees_torn_timings() {
    let ring = AudioBlockTimingRing::new();
    let block_count = 100_000;
    let writer_done = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let reader_thread = std::thread::Builder::new()
            .name("TimingReader".into())
            .spawn_scoped(scope, || {
                let mut last_seen_block = -1;
                while !writer_done.load(Ordering::SeqCst) || last_seen_block < 0 {
                    let verify_consistency = |timing: &AudioBlockTiming| {
                        // Every enqueued timing derives its media time from its frame index, so any
                        // torn read mixing two records will fail this linkage.
                        assert_eq!(
                            timing.media_time_start(),
                            Duration::from_time_units(timing.first_frame_index(), 1, SAMPLE_RATE)
                        );
                        assert_eq!(timing.frame_count(), FRAMES_PER_BLOCK);
                    };

                    let Some(latest) = ring.latest_timing() else {
                        continue;
                    };
                    verify_consistency(&latest);
                    last_seen_block = latest.first_frame_index() / FRAMES_PER_BLOCK;

                    let found = ring.find_timing_for_frame_index(latest.first_frame_index() - (FRAMES_PER_BLOCK * 4));
                    if let Some(found) = found {
                        verify_consistency(&found);
                    }
                }
            })
            .unwrap();

        for block in 0..block_count {
            ring.enqueue(make_timing(block));
        }
        writer_done.store(true, Ordering::SeqCst);

        reader_thread.join().unwrap();
    });

    let latest = ring.latest_timing();
    assert!(latest.is_some());
    assert_eq!(
        latest.unwrap().first_frame_index(),
        (block_count - 1) * FRAMES_PER_BLOCK
    );
}
