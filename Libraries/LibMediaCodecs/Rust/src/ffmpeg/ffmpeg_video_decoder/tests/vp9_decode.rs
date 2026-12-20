/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::demux_preferred_track;
use crate::decoder_registrations::ffmpeg_video_decoders;
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use crate::tests::streams::decode_video;
use crate::tests::{HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS, ScenePeakChecker, read_test_file};
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::containers::matroska::document::TrackEntry;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use std::sync::Arc;

fn make_decoder(track: &TrackEntry) -> Box<dyn VideoDecoder> {
    load_bundled_ffmpeg().unwrap();
    ffmpeg_video_decoders()[0]
        .create(CodecID::VP9, track.codec_private_data())
        .unwrap()
}

#[test]
fn webm_in_vp9() {
    decode_video("./vp9_in_webm.webm", 25, make_decoder);
}

#[test]
fn vp9_oob_blocks() {
    decode_video("./vp9_oob_blocks.webm", 240, make_decoder);
}

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    let mut demuxed = demux_preferred_track("./vp9_in_webm.webm", TrackType::Video);

    let first_frame = demuxed.next_sample();
    let second_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder =
        FFmpegVideoDecoder::try_create(first_frame.codec_id(), first_frame.new_codec_configuration().unwrap()).unwrap();

    decoder.receive_coded_data(&first_frame, DecodeIntent::Output).unwrap();
    decoder.signal_end_of_stream();

    let result = decoder.receive_coded_data(&second_frame, DecodeIntent::Output);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::EndOfStream);

    decoder.flush();
    decoder.receive_coded_data(&first_frame, DecodeIntent::Output).unwrap();
}

fn decode_scene_peaks(
    path: &str,
    scene_peaks: &mut ScenePeakChecker,
    mut adjust: impl FnMut(&mut CodedFrame),
) -> usize {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let mut first_frame = context.get_next_sample_for_track().unwrap();
    adjust(&mut first_frame);
    load_bundled_ffmpeg().unwrap();
    let mut decoder = ffmpeg_video_decoders()[0]
        .create(first_frame.codec_id(), first_frame.new_codec_configuration().unwrap())
        .unwrap();
    decoder.receive_coded_data(&first_frame, DecodeIntent::Output).unwrap();

    let mut frame_count = 0;
    loop {
        match decoder.take_next_output(&track.video_data().color_metadata, None) {
            Ok(frame) => {
                scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
                frame_count += 1;
                continue;
            }
            Err(error) if error.category() == DecoderErrorCategory::EndOfStream => break,
            Err(error) => assert_eq!(
                error.category(),
                DecoderErrorCategory::NeedsMoreInput,
                "Decoding failed: {}",
                error.description()
            ),
        }

        match context.get_next_sample_for_track() {
            Ok(mut sample) => {
                adjust(&mut sample);
                decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap();
            }
            Err(error) => {
                assert_eq!(
                    error.category(),
                    DecoderErrorCategory::EndOfStream,
                    "Demuxing failed: {}",
                    error.description()
                );
                decoder.signal_end_of_stream();
            }
        }
    }
    frame_count
}

// The file was encoded from hevc_hdr10_plus_in_sei.mkv, so its frames carry the same HDR10+, in BlockAdditions.
#[test]
fn frames_carry_their_own_hdr10_plus_scene_peaks_from_block_additions() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS);
    let frame_count = decode_scene_peaks("./vp9_hdr10_plus_in_block_additions.webm", &mut scene_peaks, |_| {});
    assert_eq!(frame_count, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS.len());
    scene_peaks.expect_every_frame_checked();
}

// The decoder is handed no peak as zero, which must come back as no peak rather than as a peak of zero.
#[test]
fn a_frame_without_a_scene_peak_is_decoded_without_one() {
    let without_peak = Duration::from_milliseconds(HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS[2].milliseconds);
    let mut expected_scene_peaks = HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS;
    expected_scene_peaks[2].luminance = None;
    let mut scene_peaks = ScenePeakChecker::new(&expected_scene_peaks);
    let frame_count = decode_scene_peaks("./vp9_hdr10_plus_in_block_additions.webm", &mut scene_peaks, |frame| {
        if frame.presentation_timestamp().to_milliseconds() == without_peak.to_milliseconds() {
            frame.set_maximum_scene_luminance(None);
        }
    });
    assert_eq!(frame_count, expected_scene_peaks.len());
    scene_peaks.expect_every_frame_checked();
}

struct OutputDelay {
    frames_in_before_first_out: usize,
    every_later_frame_came_out_at_once: bool,
}

fn measure_output_delay(path: &str) -> OutputDelay {
    let mut demuxed = demux_preferred_track(path, TrackType::Video);

    let mut delay = OutputDelay {
        frames_in_before_first_out: 0,
        every_later_frame_came_out_at_once: true,
    };
    let mut decoder: Option<Box<dyn VideoDecoder>> = None;
    let mut frames_in = 0;
    let mut frames_out = 0;
    for _ in 0..20 {
        let Ok(frame) = demuxed.reader.get_next_sample_for_track() else {
            break;
        };
        if decoder.is_none() {
            load_bundled_ffmpeg().unwrap();
            decoder = Some(
                FFmpegVideoDecoder::try_create(frame.codec_id(), frame.new_codec_configuration().unwrap()).unwrap(),
            );
        }
        let decoder = decoder.as_mut().unwrap();
        decoder.receive_coded_data(&frame, DecodeIntent::Output).unwrap();
        frames_in += 1;
        let mut came_out = 0;
        while decoder.take_next_output(&ColorMetadata::default(), None).is_ok() {
            came_out += 1;
        }
        if frames_out == 0 && came_out > 0 {
            delay.frames_in_before_first_out = frames_in;
        } else if frames_out > 0 && came_out == 0 {
            delay.every_later_frame_came_out_at_once = false;
        }
        frames_out += came_out;
    }
    delay
}

#[test]
fn the_decoder_gives_each_frame_before_it_takes_the_next() {
    let delay = measure_output_delay("./vp9_in_webm.webm");
    assert_eq!(delay.frames_in_before_first_out, 1);
    assert!(delay.every_later_frame_came_out_at_once);
}

#[test]
fn each_frame_that_cannot_be_handed_out_fails_once() {
    let mut demuxed = demux_preferred_track("./vp9_yuv440p.webm", TrackType::Video);
    let first_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder =
        FFmpegVideoDecoder::try_create(first_frame.codec_id(), first_frame.new_codec_configuration().unwrap()).unwrap();

    let mut frames_in = 0;
    let mut failures = 0;
    let mut next_frame = Some(first_frame);
    loop {
        match next_frame.take() {
            Some(frame) => {
                decoder.receive_coded_data(&frame, DecodeIntent::Output).unwrap();
                frames_in += 1;
            }
            None => decoder.signal_end_of_stream(),
        }
        loop {
            let Err(error) = decoder.take_next_output(&ColorMetadata::default(), None) else {
                panic!("A frame in YUV440P was handed out");
            };
            match error.category() {
                DecoderErrorCategory::NotImplemented => failures += 1,
                DecoderErrorCategory::NeedsMoreInput => break,
                DecoderErrorCategory::EndOfStream => {
                    assert_eq!(failures, frames_in);
                    return;
                }
                category => panic!("Unexpected failure {category:?}: {}", error.description()),
            }
            assert!(failures <= frames_in, "A frame failed more than once");
        }
        next_frame = demuxed.reader.get_next_sample_for_track().ok();
    }
}
