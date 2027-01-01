/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::adts::ADTSDemuxer;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::test_support::demuxed_frames::*;
use crate::test_support::streams::{load_test_file, wait_for_buffered_ranges};
use libcore_rust::test_support::ManuallyPumpedEventLoop;

const FRAME_BYTE_SIZE: usize = 256;

// 44100 Hz AAC-LC frames carrying no CRC and one block each.
fn append_frames_with_channel_configuration(bytes: &mut Vec<u8>, count: usize, channel_configuration: u8) {
    for _ in 0..count {
        bytes.push(0xFF);
        bytes.push(0xF1);
        bytes.push(0x50 | (channel_configuration >> 2));
        bytes.push(((channel_configuration & 3) << 6) | ((FRAME_BYTE_SIZE >> 11) & 3) as u8);
        bytes.push(((FRAME_BYTE_SIZE >> 3) & 0xFF) as u8);
        bytes.push((((FRAME_BYTE_SIZE & 7) << 5) | 0x1F) as u8);
        bytes.push(0xFC);
        for _ in crate::containers::adts::frame_header::FrameHeader::SIZE..FRAME_BYTE_SIZE {
            bytes.push(0);
        }
    }
}

fn append_frames(bytes: &mut Vec<u8>, count: usize) {
    append_frames_with_channel_configuration(bytes, count, 2);
}

fn create_demuxer(path: &str) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = load_test_file(path);
    ADTSDemuxer::from_stream(&stream).unwrap()
}

fn create_demuxer_for(bytes: &[u8]) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(bytes);
    ADTSDemuxer::from_stream(&stream).unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeekInterruption {
    AbortedReads,
    PermanentlyUnavailableData,
}

fn expect_an_interrupted_seek_to_keep_the_position(
    bytes: &[u8],
    available_byte_count: usize,
    interruption: SeekInterruption,
) {
    let expected_frames = read_every_audio_frame(ADTSDemuxer::from_stream, bytes);

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(bytes.len() as u64);
    stream.add_chunk_at(0, &bytes[..available_byte_count]);
    let demuxer = ADTSDemuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    const FRAMES_READ_BEFORE_SEEKING: usize = 3;
    for expected_frame in &expected_frames[..FRAMES_READ_BEFORE_SEEKING] {
        assert_eq!(
            reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
            expected_frame.timestamp
        );
    }

    let mut expected_category = DecoderErrorCategory::Aborted;
    if interruption == SeekInterruption::AbortedReads {
        reader.control().set_blocking_reads_aborted_for_track();
    } else {
        stream.make_missing_data_permanently_unavailable();
        expected_category = DecoderErrorCategory::PermanentlyUnavailable;
    }

    // The target lies in data the stream does not have, so the seek has to read it.
    let seek_result =
        reader.seek_to_most_recent_keyframe(expected_frames.last().unwrap().timestamp, DemuxerSeekOptions::None);
    assert!(seek_result.is_err());
    if let Err(error) = seek_result {
        assert_eq!(error.category(), expected_category);
    }

    if interruption == SeekInterruption::AbortedReads {
        reader.control().reset_blocking_reads_aborted_for_track();
    }
    // A demuxer that moved into the missing data fails this read instead of waiting on it forever.
    stream.make_missing_data_permanently_unavailable();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        expected_frames[FRAMES_READ_BEFORE_SEEKING].timestamp
    );
}

#[test]
fn demuxer_reads_a_stream_of_nothing_but_frames() {
    // Nine ADTS AAC-LC frames containing 48 kHz stereo silence, as an encoder wrote them. The first
    // frame carries the fill element naming the encoder, so the audio is not all that a frame holds.
    #[rustfmt::skip]
    const RAW_AAC_DATA: [u8; 134] = [
        0xff, 0xf1, 0x4c, 0x80, 0x03, 0xdf, 0xfc, 0xde, 0x02, 0x00, 0x4c, 0x61,
        0x76, 0x63, 0x36, 0x31, 0x2e, 0x31, 0x39, 0x2e, 0x31, 0x30, 0x31, 0x00,
        0x42, 0x20, 0x08, 0xc1, 0x18, 0x38, 0xff, 0xf1, 0x4c, 0x80, 0x01, 0xbf,
        0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0xff, 0xf1, 0x4c, 0x80, 0x01,
        0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0xff, 0xf1, 0x4c, 0x80,
        0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0xff, 0xf1, 0x4c,
        0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0xff, 0xf1,
        0x4c, 0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0xff,
        0xf1, 0x4c, 0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c,
        0xff, 0xf1, 0x4c, 0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60, 0x8c,
        0x1c, 0xff, 0xf1, 0x4c, 0x80, 0x01, 0xbf, 0xfc, 0x21, 0x10, 0x04, 0x60,
        0x8c, 0x1c,
    ];

    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&RAW_AAC_DATA);
    let demuxer = ADTSDemuxer::from_stream(&stream).unwrap();

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 48000);
    assert_eq!(tracks[0].audio_data().sample_specification.channel_count(), 2);

    let (_, mut reader) = audio_track(&*demuxer);
    let mut frame_count: usize = 0;
    while reader.get_next_sample_for_track().is_ok() {
        frame_count += 1;
    }
    assert_eq!(frame_count, 9);

    let event_loop = ManuallyPumpedEventLoop::create();
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end.to_time_units(1, 48000), 8 * 1024);
    assert_eq!(demuxer.total_duration().unwrap().to_time_units(1, 48000), 8 * 1024);
    assert_eq!(demuxer.scan_state().duration, ranges[0].end);
}

#[test]
fn demuxer_describes_the_only_track_of_the_stream() {
    let demuxer = create_demuxer("bbb.adts");

    assert!(demuxer.get_tracks_for_type(TrackType::Video).unwrap().is_empty());

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 44100);
    assert_eq!(tracks[0].audio_data().sample_specification.channel_count(), 2);
    assert_eq!(tracks[0].parsed_codec().codec_id(), CodecID::AAC);
}

#[test]
fn demuxer_places_the_channels_of_every_channel_configuration() {
    let expected_channel_maps = [
        (1u8, ChannelMap::mono()),
        (2, ChannelMap::stereo()),
        (
            3,
            ChannelMap::new([Channel::FrontLeft, Channel::FrontRight, Channel::FrontCenter]),
        ),
        (
            4,
            ChannelMap::new([
                Channel::FrontLeft,
                Channel::FrontRight,
                Channel::FrontCenter,
                Channel::BackCenter,
            ]),
        ),
        (
            5,
            ChannelMap::new([
                Channel::FrontLeft,
                Channel::FrontRight,
                Channel::FrontCenter,
                Channel::BackLeft,
                Channel::BackRight,
            ]),
        ),
        (6, ChannelMap::surround_5_1()),
        (
            7,
            ChannelMap::new([
                Channel::FrontLeft,
                Channel::FrontRight,
                Channel::FrontCenter,
                Channel::LowFrequency,
                Channel::BackLeft,
                Channel::BackRight,
                Channel::FrontLeftOfCenter,
                Channel::FrontRightOfCenter,
            ]),
        ),
    ];
    for (channel_configuration, expected_channel_map) in expected_channel_maps {
        let mut bytes = Vec::new();
        append_frames_with_channel_configuration(&mut bytes, 4, channel_configuration);
        let demuxer = create_demuxer_for(&bytes);
        let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap().unwrap();
        assert_eq!(
            *track.audio_data().sample_specification.channel_map(),
            expected_channel_map,
            "channel configuration {channel_configuration}"
        );
    }
}

#[test]
fn demuxer_reads_every_frame_of_the_stream() {
    let mut previous_end = None;
    let demuxer = create_demuxer("bbb.adts");
    let (_, mut reader) = audio_track(&*demuxer);

    let mut frame_count: usize = 0;
    loop {
        let frame = match reader.get_next_sample_for_track() {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        if let Some(end) = previous_end {
            assert_eq!(frame.presentation_timestamp(), end);
        }
        previous_end = Some(frame.presentation_timestamp() + frame.duration());
        assert_eq!(
            frame.presentation_timestamp().to_time_units(1, 44100),
            (frame_count as i64 - 1) * 1024
        );
        assert!(frame.is_keyframe());
        frame_count += 1;
    }

    assert_eq!(frame_count, 219);
}

#[test]
fn demuxer_hands_the_decoder_the_configuration_that_the_headers_imply() {
    let demuxer = create_demuxer("bbb.adts");
    let (_, mut reader) = audio_track(&*demuxer);

    let frame = reader.get_next_sample_for_track().unwrap();
    let configuration = frame.new_codec_configuration();
    assert!(configuration.is_some());
    let configuration = configuration.unwrap();

    // An Audio Specific Config of object type 2, sampling frequency index 4 and channel
    // configuration 2, which is what a 44100 Hz stereo AAC-LC stream would carry in a container
    // that describes its codec.
    assert_eq!(configuration.len(), 2);
    assert_eq!(configuration[0], 0x12);
    assert_eq!(configuration[1], 0x10);

    // Only the frame that begins a decode sequence carries it.
    let second = reader.get_next_sample_for_track().unwrap();
    assert!(second.new_codec_configuration().is_none());
}

#[test]
fn demuxer_carries_the_audio_without_the_framing_around_it() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 4);

    let demuxer = create_demuxer_for(&bytes);
    let (_, mut reader) = audio_track(&*demuxer);

    let frame = reader.get_next_sample_for_track().unwrap();
    assert_eq!(
        frame.data().len(),
        FRAME_BYTE_SIZE - crate::containers::adts::frame_header::FrameHeader::SIZE
    );
}

#[test]
fn seeking_aac_lc_returns_one_block_before_the_target() {
    let demuxer = create_demuxer("bbb.adts");
    let (_, mut reader) = audio_track(&*demuxer);
    for target in [Duration::from_milliseconds(2500), Duration::zero()] {
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::Force)
            .unwrap();
        let preroll = reader.get_next_sample_for_track().unwrap();
        let frame = reader.get_next_sample_for_track().unwrap();
        assert_eq!(
            (frame.presentation_timestamp() - preroll.presentation_timestamp()).to_time_units(1, 44100),
            1024
        );
        assert!(frame.presentation_timestamp() <= target);
        assert!(frame.presentation_timestamp() + frame.duration() > target);
        if target.is_zero() {
            assert_eq!(preroll.presented_duration(), Duration::zero());
            assert_eq!(frame.presentation_timestamp(), Duration::zero());
        }
    }
}

#[test]
fn aac_main_keeps_the_first_block_and_seeks_directly_to_the_target() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 16);
    for frame in bytes.as_chunks_mut::<FRAME_BYTE_SIZE>().0 {
        frame[2] &= 0x3f;
    }
    let demuxer = create_demuxer_for(&bytes);
    expect_a_seek_to_find_the_frame_holding_a_timestamp(&*demuxer, Duration::from_milliseconds(150));
}

#[test]
fn demuxer_reads_the_frames_that_resume_after_damage() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 2);
    bytes.resize(bytes.len() + 500, 0);
    append_frames(&mut bytes, 3);

    let demuxer = create_demuxer_for(&bytes);
    let (_, mut reader) = audio_track(&*demuxer);

    let mut frame_count: usize = 0;
    while reader.get_next_sample_for_track().is_ok() {
        frame_count += 1;
    }
    assert_eq!(frame_count, 5);
}

#[test]
fn demuxer_declines_a_stream_that_holds_no_frames() {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&[0u8; 4096]);
    let demuxer = ADTSDemuxer::from_stream(&stream);
    assert!(demuxer.is_err());
    assert_eq!(
        demuxer.err().unwrap().category(),
        DecoderErrorCategory::UnrecognizedFormat
    );
}

#[test]
fn demuxer_declines_a_stream_of_mpeg_audio_frames() {
    // MPEG audio frames carry a layer, which ADTS requires to be absent, so the two formats do not
    // answer for one another however alike their sync codes look.
    let mut bytes = Vec::new();
    for _ in 0..8 {
        bytes.push(0xFF);
        bytes.push(0xFB);
        bytes.push(0x94);
        bytes.push(0x00);
        bytes.resize(bytes.len() + 380, 0);
    }

    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&bytes);
    assert!(ADTSDemuxer::from_stream(&stream).is_err());
}

#[test]
fn the_registry_hands_a_stream_of_adts_frames_to_this_demuxer() {
    let stream: Arc<dyn MediaStream> = load_test_file("bbb.adts");

    // No other demuxer recognizes a stream that is nothing but ADTS frames, so reaching this one is
    // what makes the format playable at all.
    let demuxer = crate::demuxer_registry::create_demuxer(&stream).unwrap();
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].parsed_codec().codec_id(), CodecID::AAC);
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 44100);
}

#[test]
fn demuxer_resumes_a_read_aborted_inside_a_frame_with_that_frame() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 400);
    expect_an_aborted_read_to_resume_with_its_frame(
        ADTSDemuxer::from_stream,
        &bytes,
        (200 * FRAME_BYTE_SIZE) + 100,
        None,
    );
}

#[test]
fn demuxer_resumes_a_read_aborted_inside_a_frame_header_with_that_frame() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 400);
    expect_an_aborted_read_to_resume_with_its_frame(
        ADTSDemuxer::from_stream,
        &bytes,
        (200 * FRAME_BYTE_SIZE) + 3,
        None,
    );
}

#[test]
fn demuxer_resumes_after_a_transient_abort() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 400);
    expect_a_transient_abort_to_resume_with_its_frame(ADTSDemuxer::from_stream, &bytes, 200 * FRAME_BYTE_SIZE);
}

#[test]
fn demuxer_keeps_its_position_when_a_seek_is_aborted() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 400);
    expect_an_interrupted_seek_to_keep_the_position(&bytes, 200 * FRAME_BYTE_SIZE, SeekInterruption::AbortedReads);
}

#[test]
fn demuxer_keeps_its_position_when_a_seek_needs_permanently_unavailable_data() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 400);
    expect_an_interrupted_seek_to_keep_the_position(
        &bytes,
        200 * FRAME_BYTE_SIZE,
        SeekInterruption::PermanentlyUnavailableData,
    );
}
