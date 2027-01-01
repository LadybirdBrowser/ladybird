/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the AAC decoders of the platforms have to do alike.

use crate::ffmpeg::ffmpeg_video_decoder::tests::demux_preferred_track;
use ak::time::Duration;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;

#[derive(Clone, Copy)]
pub struct PlatformAACDecoder {
    pub try_create: fn(CodecID, &SampleSpecification, &[u8]) -> DecoderErrorOr<Box<dyn AudioDecoder>>,
    // Otherwise a packet is output as soon as it is received.
    pub outputs_a_packet_once_it_has_the_next: bool,
}

impl PlatformAACDecoder {
    fn create_decoder(self, track: &Track) -> Box<dyn AudioDecoder> {
        (self.try_create)(CodecID::AAC, &track.audio_data().sample_specification, &[]).unwrap()
    }
}

// Matroska stores timestamps in milliseconds, so output timed from them can land up to one away from exact.
const TIMESTAMP_TOLERANCE: Duration = Duration::from_milliseconds(1);

struct CodedStream {
    track: Track,
    samples: Vec<CodedFrame>,
}

struct DecodedBlock {
    sample_specification: SampleSpecification,
    start: Duration,
    end: Duration,
    frame_count: usize,
}

fn read_coded_stream(path: &str) -> CodedStream {
    let mut demuxed = demux_preferred_track(path, TrackType::Audio);

    let mut samples = Vec::new();
    loop {
        match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => samples.push(sample),
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        }
    }
    CodedStream {
        track: demuxed.track,
        samples,
    }
}

// Returns the error category that stopped the decoder.
fn write_available_blocks(
    decoder: &mut dyn AudioDecoder,
    blocks: &mut Vec<DecodedBlock>,
    mut channel_samples: Option<&mut Vec<Vec<f32>>>,
) -> DecoderErrorCategory {
    let mut block = Box::<AudioBlock>::default();
    loop {
        if let Err(error) = decoder.write_next_block(&mut block) {
            return error.category();
        }

        blocks.push(DecodedBlock {
            sample_specification: *block.sample_specification(),
            start: block.media_time_start(),
            end: block.media_time_end(),
            frame_count: block.frame_count(),
        });
        let Some(channel_samples) = channel_samples.as_deref_mut() else {
            continue;
        };
        channel_samples.resize(usize::from(block.channel_count()), Vec::new());
        for (channel, samples) in channel_samples.iter_mut().enumerate() {
            samples.extend_from_slice(block.channel_data(channel));
        }
    }
}

fn decode_entire_stream(
    decoder: &mut dyn AudioDecoder,
    stream: &CodedStream,
    mut channel_samples: Option<&mut Vec<Vec<f32>>>,
) -> Vec<DecodedBlock> {
    let mut blocks = Vec::new();
    for sample in &stream.samples {
        decoder.receive_coded_data(sample).unwrap();
        assert_eq!(
            write_available_blocks(decoder, &mut blocks, channel_samples.as_deref_mut()),
            DecoderErrorCategory::NeedsMoreInput
        );
    }
    decoder.signal_end_of_stream();
    assert_eq!(
        write_available_blocks(decoder, &mut blocks, channel_samples),
        DecoderErrorCategory::EndOfStream
    );
    blocks
}

fn is_within_tolerance(actual: Duration, expected: Duration) -> bool {
    actual >= expected - TIMESTAMP_TOLERANCE && actual <= expected + TIMESTAMP_TOLERANCE
}

fn expect_contiguous_output(blocks: &[DecodedBlock], start: Duration) {
    assert!(!blocks.is_empty());
    let mut expected_start = start;
    for block in blocks {
        assert!(is_within_tolerance(block.start, expected_start));
        expected_start = block.end;
    }
}

// Each channel of the surround source is a tone of a different frequency.
fn source_frequency_for_channel(channel: Channel) -> Option<u32> {
    match channel {
        Channel::FrontLeft => Some(400),
        Channel::FrontRight => Some(800),
        Channel::FrontCenter => Some(200),
        Channel::LowFrequency => Some(100),
        Channel::BackLeft => Some(3200),
        Channel::BackRight => Some(6400),
        _ => None,
    }
}

fn total_frame_count(blocks: &[DecodedBlock]) -> usize {
    blocks.iter().map(|block| block.frame_count).sum()
}

fn priming_frames(stream: &CodedStream) -> usize {
    let first = &stream.samples[0];
    (first.presented_start_timestamp() - first.presentation_timestamp()).to_time_units(1, 48000) as usize
}

pub fn decodes_aac_lc(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./aac_lc_in_matroska.mka");
    let mut decoder = platform.create_decoder(&stream.track);

    let blocks = decode_entire_stream(&mut *decoder, &stream, None);

    for block in &blocks {
        assert_eq!(
            block.sample_specification,
            SampleSpecification::new(48_000, ChannelMap::stereo())
        );
    }
    expect_contiguous_output(&blocks, stream.samples[0].presented_start_timestamp());
    assert_eq!(
        total_frame_count(&blocks),
        stream.samples.len() * 1024 - priming_frames(&stream)
    );
}

pub fn aac_output_stops_at_the_mp4_edit_end(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./aac-priming.m4a");
    let mut decoder = platform.create_decoder(&stream.track);
    let blocks = decode_entire_stream(&mut *decoder, &stream, None);

    expect_contiguous_output(&blocks, Duration::zero());
    assert_eq!(total_frame_count(&blocks), 2205);
}

pub fn discarded_output_is_dropped(platform: PlatformAACDecoder) {
    let mut stream = read_coded_stream("./aac_lc_in_matroska.mka");
    let mut baseline_decoder = platform.create_decoder(&stream.track);
    let baseline_blocks = decode_entire_stream(&mut *baseline_decoder, &stream, None);

    let sample_rate = baseline_blocks[0].sample_specification.sample_rate();
    const LEADING_FRAME_COUNT: i64 = 100;
    const TRAILING_FRAME_COUNT: i64 = 300;
    let leading_discard = Duration::from_time_units(LEADING_FRAME_COUNT, 1, sample_rate);
    let trailing_discard = Duration::from_time_units(TRAILING_FRAME_COUNT, 1, sample_rate);
    let start = baseline_blocks[0].start + leading_discard;
    let end = baseline_blocks.last().unwrap().end - trailing_discard;
    for sample in &mut stream.samples {
        sample.constrain_output(start..end);
    }

    let mut decoder = platform.create_decoder(&stream.track);
    let blocks = decode_entire_stream(&mut *decoder, &stream, None);

    expect_contiguous_output(&blocks, baseline_blocks[0].start + leading_discard);
    let expected_frame_count = total_frame_count(&baseline_blocks) as i64 - LEADING_FRAME_COUNT - TRAILING_FRAME_COUNT;
    let frame_count_difference = total_frame_count(&blocks) as i64 - expected_frame_count;
    // Millisecond timestamps can put a discard boundary up to a frame away on either end.
    assert!((-2..=2).contains(&frame_count_difference));
}

pub fn he_aac_output_stays_contiguous_across_the_frames_that_sbr_delays(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./he_aac_in_matroska.mka");
    let mut decoder = platform.create_decoder(&stream.track);

    let blocks = decode_entire_stream(&mut *decoder, &stream, None);

    // SBR doubles the core coder's sample rate and frame count.
    for block in &blocks {
        assert_eq!(
            block.sample_specification,
            SampleSpecification::new(48_000, ChannelMap::stereo())
        );
    }
    expect_contiguous_output(&blocks, stream.samples[0].presented_start_timestamp());
    assert_eq!(
        total_frame_count(&blocks),
        stream.samples.len() * 2048 - priming_frames(&stream)
    );
}

pub fn flushing_restarts_output_at_the_next_packet(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./he_aac_in_matroska.mka");
    let mut decoder = platform.create_decoder(&stream.track);

    let mut blocks = Vec::new();
    for sample in &stream.samples[..4] {
        decoder.receive_coded_data(sample).unwrap();
        assert_eq!(
            write_available_blocks(&mut *decoder, &mut blocks, None),
            DecoderErrorCategory::NeedsMoreInput
        );
    }

    decoder.flush();
    blocks.clear();

    let resumed_sample = &stream.samples[8];
    let sample_count = if platform.outputs_a_packet_once_it_has_the_next {
        2
    } else {
        1
    };
    for sample in &stream.samples[8..8 + sample_count] {
        decoder.receive_coded_data(sample).unwrap();
        assert_eq!(
            write_available_blocks(&mut *decoder, &mut blocks, None),
            DecoderErrorCategory::NeedsMoreInput
        );
    }
    expect_contiguous_output(&blocks, resumed_sample.presentation_timestamp());
}

pub fn a_new_configuration_takes_over_once_the_previous_output_is_written(platform: PlatformAACDecoder) {
    const HE_AAC_SAMPLE_COUNT: usize = 4;

    let he_aac_stream = read_coded_stream("./he_aac_in_matroska.mka");
    let lc_stream = read_coded_stream("./aac_lc_in_matroska.mka");
    let mut decoder = platform.create_decoder(&he_aac_stream.track);

    let mut blocks = Vec::new();
    for sample in &he_aac_stream.samples[..HE_AAC_SAMPLE_COUNT] {
        decoder.receive_coded_data(sample).unwrap();
        assert_eq!(
            write_available_blocks(&mut *decoder, &mut blocks, None),
            DecoderErrorCategory::NeedsMoreInput
        );
    }

    let mut lc_sample = lc_stream.samples[0].clone();
    assert!(lc_sample.new_codec_configuration().is_some());
    lc_sample.offset_timestamps(
        he_aac_stream.samples[HE_AAC_SAMPLE_COUNT].presentation_timestamp() - lc_sample.presentation_timestamp(),
    );
    decoder.receive_coded_data(&lc_sample).unwrap();
    assert_eq!(
        write_available_blocks(&mut *decoder, &mut blocks, None),
        DecoderErrorCategory::NeedsMoreInput
    );
    if platform.outputs_a_packet_once_it_has_the_next {
        decoder.signal_end_of_stream();
        assert_eq!(
            write_available_blocks(&mut *decoder, &mut blocks, None),
            DecoderErrorCategory::EndOfStream
        );
    }

    // The frames that the HE-AAC decoder delayed are written before the LC decoder's first packet.
    expect_contiguous_output(&blocks, he_aac_stream.samples[0].presented_start_timestamp());
    assert_eq!(
        total_frame_count(&blocks),
        (HE_AAC_SAMPLE_COUNT * 2048) + 1024 - priming_frames(&he_aac_stream)
    );
}

pub fn surround_channels_are_written_in_the_order_of_their_channel_map(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./aac_5_1_in_matroska.mka");
    let mut decoder = platform.create_decoder(&stream.track);

    let mut channel_samples = Vec::new();
    let blocks = decode_entire_stream(&mut *decoder, &stream, Some(&mut channel_samples));
    let channel_map = *blocks[0].sample_specification.channel_map();
    assert_eq!(channel_map.channel_count(), 6);

    // Skip the encoder's priming, and count zero crossings for a quarter second.
    const FIRST_FRAME: usize = 4096;
    const FRAME_COUNT: usize = 12_000;
    for channel in 0..channel_map.channel_count() {
        let expected_frequency = source_frequency_for_channel(channel_map.channel_at(channel));
        assert!(expected_frequency.is_some());
        let expected_frequency = expected_frequency.unwrap();

        let samples = &channel_samples[usize::from(channel)][FIRST_FRAME..FIRST_FRAME + FRAME_COUNT];
        let mut zero_crossing_count = 0;
        for index in 1..samples.len() {
            if (samples[index - 1] < 0.0) != (samples[index] < 0.0) {
                zero_crossing_count += 1;
            }
        }
        let measured_frequency = f64::from(zero_crossing_count) / 2.0 * 48_000.0 / FRAME_COUNT as f64;
        assert!(
            (measured_frequency - f64::from(expected_frequency)).abs() <= f64::from(expected_frequency) * 0.05,
            "{measured_frequency} is not {expected_frequency}"
        );
    }
}

pub fn aac_without_a_configuration_is_left_to_another_decoder(platform: PlatformAACDecoder) {
    let mut decoder = (platform.try_create)(
        CodecID::AAC,
        &SampleSpecification::new(48_000, ChannelMap::stereo()),
        &[],
    )
    .unwrap();

    let frame = CodedFrame::new(
        CodecID::AAC,
        Duration::zero(),
        Duration::zero(),
        Duration::zero(),
        FrameFlags::Keyframe,
        Box::new([0x21, 0x10, 0x04]),
        Some(Box::new([])),
    );
    let result = decoder.receive_coded_data(&frame);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::NotImplemented);
}

pub fn input_after_the_end_of_stream_is_rejected_until_flushed(platform: PlatformAACDecoder) {
    let stream = read_coded_stream("./aac_lc_in_matroska.mka");
    let mut decoder = platform.create_decoder(&stream.track);

    decoder.receive_coded_data(&stream.samples[0]).unwrap();
    decoder.signal_end_of_stream();

    let result = decoder.receive_coded_data(&stream.samples[1]);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::EndOfStream);

    decoder.flush();
    decoder.receive_coded_data(&stream.samples[0]).unwrap();
}

pub fn delayed_output_is_trimmed_before_overlapping_input(platform: PlatformAACDecoder) {
    let mut he = read_coded_stream("./he_aac_in_matroska.mka");
    let lc = read_coded_stream("./aac_lc_in_matroska.mka");
    for (mut next, frames) in [(he.samples[6].clone(), 2048), (lc.samples[0].clone(), 1024)] {
        let mut decoder = platform.create_decoder(&he.track);
        let mut blocks = Vec::new();
        let cut = he.samples[6].presentation_timestamp() - Duration::from_time_units(512, 1, 48000);
        for sample in &mut he.samples[..6] {
            sample.constrain_output(Duration::zero()..cut);
            decoder.receive_coded_data(sample).unwrap();
            assert_eq!(
                write_available_blocks(&mut *decoder, &mut blocks, None),
                DecoderErrorCategory::NeedsMoreInput
            );
        }

        next.offset_timestamps(cut - Duration::from_time_units(256, 1, 48000) - next.presentation_timestamp());
        next.constrain_output(cut..Duration::max());
        decoder.receive_coded_data(&next).unwrap();
        decoder.signal_end_of_stream();
        assert_eq!(
            write_available_blocks(&mut *decoder, &mut blocks, None),
            DecoderErrorCategory::EndOfStream
        );
        expect_contiguous_output(&blocks, he.samples[0].presented_start_timestamp());
        assert_eq!(
            total_frame_count(&blocks),
            6 * 2048 - priming_frames(&he) - 512 + frames - 256
        );
    }
}
