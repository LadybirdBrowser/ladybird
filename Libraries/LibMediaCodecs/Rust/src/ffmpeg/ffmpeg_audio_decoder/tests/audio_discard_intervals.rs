/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_discard_intervals::tests::{SAMPLE_RATE, frames, numbered_pcm_frame};
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;

fn sample_value(sample: f32) -> i16 {
    clamp_to::<i32, _>(sample * 32768.0) as i16
}

#[test]
fn decoder_drops_the_discarded_output_of_its_frames() {
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(SAMPLE_RATE, ChannelMap::mono()),
        &[],
    )
    .unwrap();

    // The first frame's output starts 200 frames before zero, and the second's last 300 frames are not presented.
    let first_frame = numbered_pcm_frame(0, frames(-200), frames(200), Duration::zero());
    let second_frame = numbered_pcm_frame(1000, frames(600), Duration::zero(), frames(300));

    let mut samples: Vec<f32> = Vec::new();
    let mut first_block_start: Option<Duration> = None;
    let mut write_available_blocks = |decoder: &mut dyn AudioDecoder| {
        let mut block = Box::<AudioBlock>::default();
        while decoder.write_next_block(&mut block).is_ok() {
            if first_block_start.is_none() {
                first_block_start = Some(block.media_time_start());
            }
            samples.extend_from_slice(block.channel_data(0));
        }
    };
    decoder.receive_coded_data(&first_frame).unwrap();
    write_available_blocks(decoder.as_mut());
    decoder.receive_coded_data(&second_frame).unwrap();
    write_available_blocks(decoder.as_mut());
    decoder.signal_end_of_stream();
    write_available_blocks(decoder.as_mut());

    assert_eq!(first_block_start, Some(Duration::zero()));
    assert_eq!(samples.len(), 600 + 500);
    assert_eq!(sample_value(samples[0]), 200);
    assert_eq!(sample_value(samples[599]), 799);
    assert_eq!(sample_value(samples[600]), 1000);
    assert_eq!(sample_value(*samples.last().unwrap()), 1499);
}

#[test]
fn a_discontinuity_preserves_unread_output_with_its_original_trim() {
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(SAMPLE_RATE, ChannelMap::mono()),
        &[],
    )
    .unwrap();
    let first = numbered_pcm_frame(0, Duration::zero(), Duration::zero(), frames(100));
    let second = numbered_pcm_frame(1000, frames(600), frames(100), Duration::zero());
    decoder.receive_coded_data(&first).unwrap();
    decoder.receive_coded_data(&second).unwrap();
    decoder.signal_end_of_stream();

    let mut block = Box::<AudioBlock>::default();
    decoder.write_next_block(&mut block).unwrap();
    assert_eq!(block.first_frame_index(), 0);
    assert_eq!(block.end_frame_index(), 700);
    assert_eq!(sample_value(block.channel_data(0)[699]), 699);
    decoder.write_next_block(&mut block).unwrap();
    assert_eq!(block.first_frame_index(), 700);
    assert_eq!(block.end_frame_index(), 1400);
    assert_eq!(sample_value(block.channel_data(0)[0]), 1100);
    assert_eq!(
        decoder.write_next_block(&mut block).unwrap_err().category(),
        libmedia_rust::decoder_error::DecoderErrorCategory::EndOfStream
    );
}

#[test]
fn a_discontinuity_drains_both_unread_packets() {
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(SAMPLE_RATE, ChannelMap::mono()),
        &[],
    )
    .unwrap();

    for start in [0, 800, 1800] {
        let packet = numbered_pcm_frame(start as i16, frames(start), Duration::zero(), Duration::zero());
        decoder.receive_coded_data(&packet).unwrap();
    }
    let mut block = Box::<AudioBlock>::default();
    for start in [0, 800, 1800] {
        decoder.write_next_block(&mut block).unwrap();
        assert_eq!(block.first_frame_index(), start);
        assert_eq!(block.end_frame_index(), start + 800);
        assert_eq!(sample_value(block.channel_data(0)[0]), start as i16);
    }
}
