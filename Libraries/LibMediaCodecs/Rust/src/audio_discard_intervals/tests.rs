/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::frame_flags::FrameFlags;

pub(crate) const SAMPLE_RATE: u32 = 8_000;
pub(crate) const FRAMES_PER_PACKET: usize = 800;

pub(crate) fn frames(count: i64) -> Duration {
    Duration::from_time_units(count, 1, SAMPLE_RATE)
}

// A mono S16LE packet whose samples are numbered from the given value, so that output can be traced back to it.
pub(crate) fn numbered_pcm_frame(
    first_sample_value: i16,
    decoded_start: Duration,
    leading_discard: Duration,
    trailing_discard: Duration,
) -> CodedFrame {
    let mut data = vec![0u8; FRAMES_PER_PACKET * size_of::<i16>()];
    for index in 0..FRAMES_PER_PACKET {
        let sample = first_sample_value + index as i16;
        data[index * 2] = (sample & 0xff) as u8;
        data[(index * 2) + 1] = ((sample >> 8) & 0xff) as u8;
    }
    let duration = frames(FRAMES_PER_PACKET as i64);
    let mut frame = CodedFrame::new(
        CodecID::S16LE,
        decoded_start,
        decoded_start,
        duration,
        FrameFlags::Keyframe,
        data.into_boxed_slice(),
        None,
    );
    let end = if trailing_discard > Duration::zero() {
        decoded_start + duration - trailing_discard
    } else {
        Duration::max()
    };
    frame.constrain_output(decoded_start + leading_discard..end);
    frame
}

fn block_at(start: Duration, frame_count: usize) -> Box<AudioBlock> {
    let mut block = Box::<AudioBlock>::default();
    block.initialize_at_media_time(
        SampleSpecification::new(SAMPLE_RATE, ChannelMap::mono()),
        start,
        frame_count,
    );
    block
}

#[test]
fn only_an_explicit_output_limit_discards_samples_past_the_coded_duration() {
    let mut frame = numbered_pcm_frame(0, Duration::zero(), Duration::zero(), Duration::zero());
    let mut intervals = AudioDiscardIntervals::default();
    intervals.register_frame(&frame);
    assert!(!intervals.should_discard(&block_at(frame.duration(), 100)));

    intervals.clear();
    frame.constrain_output(Duration::zero()..frames(850));
    intervals.register_frame(&frame);
    assert!(!intervals.needs_flush_before(&numbered_pcm_frame(0, frames(800), Duration::zero(), Duration::zero())));
    assert_eq!(intervals.frames_until_next_boundary(frames(800), SAMPLE_RATE, 100), 50);
    assert!(intervals.should_discard(&block_at(frames(850), 50)));

    intervals.clear();
    frame.constrain_output(Duration::zero()..frame.duration());
    intervals.register_frame(&frame);
    assert!(intervals.needs_flush_before(&numbered_pcm_frame(0, frames(800), Duration::zero(), Duration::zero())));
    assert!(intervals.should_discard(&block_at(frames(800), 100)));
    assert!(intervals.should_discard(&block_at(frames(900), 100)));
}

#[test]
fn blocks_are_limited_to_end_at_discard_boundaries() {
    let mut intervals = AudioDiscardIntervals::default();
    intervals.register_frame(&numbered_pcm_frame(0, Duration::zero(), frames(200), frames(100)));

    // The leading discard ends 200 frames in, and the trailing discard starts 100 frames before the frame's end.
    assert_eq!(
        intervals.frames_until_next_boundary(Duration::zero(), SAMPLE_RATE, 4096),
        200
    );
    assert_eq!(
        intervals.frames_until_next_boundary(frames(200), SAMPLE_RATE, 4096),
        500
    );
    assert_eq!(
        intervals.frames_until_next_boundary(frames(700), SAMPLE_RATE, 4096),
        4096
    );
    assert_eq!(
        intervals.frames_until_next_boundary(frames(800), SAMPLE_RATE, 4096),
        4096
    );
    assert_eq!(intervals.frames_until_next_boundary(frames(200), SAMPLE_RATE, 64), 64);
}

#[test]
fn blocks_inside_discarded_intervals_are_discarded() {
    let mut intervals = AudioDiscardIntervals::default();
    intervals.register_frame(&numbered_pcm_frame(0, Duration::zero(), frames(200), frames(100)));

    assert!(intervals.should_discard(&block_at(Duration::zero(), 200)));
    assert!(!intervals.should_discard(&block_at(frames(200), 500)));
    assert!(intervals.should_discard(&block_at(frames(700), 100)));
    assert!(intervals.should_discard(&block_at(frames(800), 100)));
}

#[test]
fn intervals_behind_the_output_are_forgotten() {
    let mut intervals = AudioDiscardIntervals::default();
    intervals.register_frame(&numbered_pcm_frame(0, Duration::zero(), frames(200), Duration::zero()));

    assert!(!intervals.should_discard(&block_at(frames(200), 100)));
    // Output never goes backwards without a flush, so the passed interval no longer limits anything.
    assert_eq!(
        intervals.frames_until_next_boundary(Duration::zero(), SAMPLE_RATE, 4096),
        4096
    );
}

#[test]
fn only_the_exact_coded_end_is_contiguous() {
    let packet = |start| numbered_pcm_frame(0, start, Duration::zero(), Duration::zero());
    let mut output = AudioDiscardIntervals::default();
    let mut first = packet(Duration::zero());
    first.constrain_output(Duration::zero()..frames(1600));
    output.register_frame(&first);
    assert!(!output.needs_flush_before(&packet(frames(800))));
    assert!(output.needs_flush_before(&packet(frames(800) - Duration::from_nanoseconds(1))));
    assert!(output.needs_flush_before(&packet(frames(800) + Duration::from_nanoseconds(1))));
    output.clear();
    assert!(!output.needs_flush_before(&packet(frames(900))));
}
