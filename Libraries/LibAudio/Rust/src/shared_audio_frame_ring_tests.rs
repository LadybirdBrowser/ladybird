/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The writer side of the ring, against the reader side of the C++ SharedAudioFrameRing that the AudioServer mixes from.

use crate::shared_audio_frame_ring::SharedAudioFrameRingWriter;
use crate::test_support::CppConsumerRing;

const SAMPLE_RATE: u32 = 48000;
const CHANNEL_COUNT: u32 = 2;

// Encodes a float32-exact stamp for each sample of a frame, so that any reordered, torn,
// or repeated frame is detectable.
fn sample_for_frame(frame_index: u64, channel: u32) -> f32 {
    (frame_index % (1u64 << 20)) as f32 + (channel as f32 * 0.25)
}

fn make_frames(first_frame_index: u64, frame_count: usize) -> Vec<f32> {
    let mut samples = Vec::with_capacity(frame_count * CHANNEL_COUNT as usize);
    for frame in first_frame_index..first_frame_index + frame_count as u64 {
        for channel in 0..CHANNEL_COUNT {
            samples.push(sample_for_frame(frame, channel));
        }
    }
    samples
}

// A second mapping of the same memory, the way the consuming process receives it.
fn map_consumer_side(producer_ring: &SharedAudioFrameRingWriter) -> CppConsumerRing {
    CppConsumerRing::map(producer_ring.buffer())
}

#[test]
fn capacity_is_rounded_up_to_a_power_of_two() {
    let ring = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 3).unwrap();
    assert_eq!(ring.frame_capacity(), 4);
    assert_eq!(ring.sample_rate(), SAMPLE_RATE);
    assert_eq!(ring.channel_count(), CHANNEL_COUNT);
    assert_eq!(ring.frames_available(), 0);
    assert_eq!(ring.frames_free(), 4);

    let exact_ring = SharedAudioFrameRingWriter::create(SAMPLE_RATE, 1, 8).unwrap();
    assert_eq!(exact_ring.frame_capacity(), 8);
}

#[test]
fn consumer_mapping_sees_the_header_and_the_frames() {
    let producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 16).unwrap();
    let consumer = map_consumer_side(&producer);
    assert_eq!(consumer.frame_capacity(), 16);
    assert_eq!(consumer.sample_rate(), SAMPLE_RATE);
    assert_eq!(consumer.channel_count(), CHANNEL_COUNT);

    assert_eq!(producer.try_push(&make_frames(0, 5)), 5);
    assert_eq!(consumer.frames_available(), 5);

    let mut output = vec![0.0; 5 * CHANNEL_COUNT as usize];
    assert_eq!(consumer.try_pop(&mut output), 5);
    for frame in 0..5u64 {
        for channel in 0..CHANNEL_COUNT {
            assert_eq!(
                output[frame as usize * CHANNEL_COUNT as usize + channel as usize],
                sample_for_frame(frame, channel)
            );
        }
    }
    assert_eq!(producer.frames_free(), 16);
}

#[test]
fn fill_and_drain_wraps_around() {
    let producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 8).unwrap();
    let consumer = map_consumer_side(&producer);

    assert_eq!(producer.try_push(&make_frames(0, 6)), 6);
    let mut output = vec![0.0; 4 * CHANNEL_COUNT as usize];
    assert_eq!(consumer.try_pop(&mut output), 4);

    // Six more frames fit (two remain), and the write straddles the end of the storage.
    assert_eq!(producer.try_push(&make_frames(6, 8)), 6);
    assert_eq!(producer.frames_free(), 0);
    assert_eq!(producer.frames_written(), 12);

    output.resize(8 * CHANNEL_COUNT as usize, 0.0);
    assert_eq!(consumer.try_pop(&mut output), 8);
    for frame in 4..12u64 {
        for channel in 0..CHANNEL_COUNT {
            assert_eq!(
                output[(frame as usize - 4) * CHANNEL_COUNT as usize + channel as usize],
                sample_for_frame(frame, channel)
            );
        }
    }
    assert_eq!(consumer.frames_available(), 0);
}

#[test]
fn discard_all_empties_the_ring() {
    let producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 8).unwrap();
    let consumer = map_consumer_side(&producer);
    assert_eq!(producer.try_push(&make_frames(0, 7)), 7);
    consumer.discard_all();
    assert_eq!(consumer.frames_available(), 0);
    assert_eq!(producer.frames_free(), 8);
    assert_eq!(producer.frames_written(), 7);
}

#[test]
fn played_frames_follow_the_consumption_anchor() {
    let producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 1024).unwrap();
    let consumer = map_consumer_side(&producer);

    // Nothing published yet: nothing played.
    assert_eq!(producer.estimate_frames_played(1_000_000), 0);

    assert_eq!(producer.try_push(&make_frames(0, 600)), 600);
    let mut output = vec![0.0; 480 * CHANNEL_COUNT as usize];
    assert_eq!(consumer.try_pop(&mut output), 480);
    // The device will have played those 480 frames at 10 ms.
    consumer.publish_consumption(10_000_000, true);

    // 1 ms before that, 48 of them are still in the device.
    assert_eq!(producer.estimate_frames_played(9_000_000), 432);
    // At the anchor instant, exactly the consumed frames have played.
    assert_eq!(producer.estimate_frames_played(10_000_000), 480);
    // Extrapolation at the sample rate: 1 ms later is 48 more frames.
    assert_eq!(producer.estimate_frames_played(11_000_000), 528);
    // Never past what was written.
    assert_eq!(producer.estimate_frames_played(1_000_000_000), 600);
    // Never decreasing, even if asked about an earlier instant afterwards.
    assert_eq!(producer.estimate_frames_played(10_500_000), 600);

    // A non-playing anchor still plays out what the device holds, then freezes at its consumed count.
    let fresh_producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 1024).unwrap();
    let fresh_consumer = map_consumer_side(&fresh_producer);
    assert_eq!(fresh_producer.try_push(&make_frames(0, 600)), 600);
    assert_eq!(fresh_consumer.try_pop(&mut output), 480);
    fresh_consumer.publish_consumption(10_000_000, false);
    assert_eq!(fresh_producer.estimate_frames_played(5_000_000), 240);
    assert_eq!(fresh_producer.estimate_frames_played(20_000_000), 480);

    // A device holding more than was ever consumed from this ring has played none of it.
    let late_producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 1024).unwrap();
    let late_consumer = map_consumer_side(&late_producer);
    assert_eq!(late_producer.try_push(&make_frames(0, 48)), 48);
    assert_eq!(late_consumer.try_pop(&mut output), 48);
    late_consumer.publish_consumption(10_000_000, true);
    assert_eq!(late_producer.estimate_frames_played(1_000_000), 0);
}

#[test]
fn concurrent_producer_and_consumer_preserve_frame_order() {
    const TOTAL_FRAMES: u64 = 200_000;
    let producer = SharedAudioFrameRingWriter::create(SAMPLE_RATE, CHANNEL_COUNT, 256).unwrap();
    let consumer = map_consumer_side(&producer);

    let producer_thread = std::thread::spawn(move || {
        let mut next_frame = 0u64;
        while next_frame < TOTAL_FRAMES {
            let frame_count = 37u64.min(TOTAL_FRAMES - next_frame);
            let frames = make_frames(next_frame, frame_count as usize);
            let mut pushed_frames = 0usize;
            while (pushed_frames as u64) < frame_count {
                let remaining = &frames[pushed_frames * CHANNEL_COUNT as usize..];
                pushed_frames += producer.try_push(remaining);
            }
            next_frame += frame_count;
        }
        producer
    });

    let mut output = vec![0.0; 53 * CHANNEL_COUNT as usize];
    let mut next_expected_frame = 0u64;
    let mut all_in_order = true;
    while next_expected_frame < TOTAL_FRAMES {
        let popped_frames = consumer.try_pop(&mut output);
        for frame in 0..popped_frames {
            for channel in 0..CHANNEL_COUNT {
                if output[frame * CHANNEL_COUNT as usize + channel as usize]
                    != sample_for_frame(next_expected_frame, channel)
                {
                    all_in_order = false;
                }
            }
            next_expected_frame += 1;
        }
    }
    drop(producer_thread.join().unwrap());
    assert!(all_in_order);
    assert_eq!(consumer.frames_available(), 0);
}
