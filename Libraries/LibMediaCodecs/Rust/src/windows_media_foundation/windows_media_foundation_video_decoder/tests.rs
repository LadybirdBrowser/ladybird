/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::ffmpeg::ffmpeg_video_decoder::tests::{DemuxedTrack, annex_b_frames_of, demux_preferred_track};
use crate::tests::{
    HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS, ScenePeakChecker, assert_approximate,
    skip_unless_decoders_are_required,
};
use libmedia_rust::track_type::TrackType;

mod d3d12_decode;
mod output_failures;

fn create_demuxer_and_video_track(path: &str) -> DemuxedTrack {
    demux_preferred_track(path, TrackType::Video)
}

// Windows N editions ship without the H.264 decoder, and HEVC needs an extension from the Store.
fn create_decoder_if_available(first_sample: &CodedFrame) -> Option<WindowsMediaFoundationVideoDecoder> {
    let codec_initialization_data = first_sample.new_codec_configuration().unwrap_or_default();
    match WindowsMediaFoundationVideoDecoder::try_create(
        first_sample.codec_id(),
        codec_initialization_data,
        Mode::Software,
    ) {
        Ok(decoder) => Some(decoder),
        Err(error) => {
            assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
            skip_unless_decoders_are_required(format_args!(
                "Media Foundation has no decoder for {}",
                first_sample.codec_id()
            ));
            None
        }
    }
}

struct DecodeResult {
    frame_count: usize,
    first_frame: Option<Arc<VideoFrame>>,
}

struct FrameTaker<'a> {
    color_metadata: ColorMetadata,
    last_timestamp: Duration,
    result: DecodeResult,
    check_frame: &'a mut dyn FnMut(&VideoFrame),
}

impl FrameTaker<'_> {
    fn take_decoded_frames(
        &mut self,
        decoder: &mut WindowsMediaFoundationVideoDecoder,
        expected_end: DecoderErrorCategory,
    ) {
        loop {
            let frame = match decoder.take_next_output(&self.color_metadata, None) {
                Ok(frame) => frame,
                Err(error) => {
                    assert_eq!(error.category(), expected_end);
                    return;
                }
            };
            assert!(self.last_timestamp < frame.timestamp());
            assert!(!frame.duration().is_zero());
            self.last_timestamp = frame.timestamp();
            (self.check_frame)(&frame);
            if self.result.first_frame.is_none() {
                self.result.first_frame = Some(frame);
            }
            self.result.frame_count += 1;
        }
    }
}

fn decode_all_frames(path: &str, mut check_frame: impl FnMut(&VideoFrame)) -> Option<DecodeResult> {
    let mut demuxed = create_demuxer_and_video_track(path);
    let first_sample = demuxed.next_sample();
    let mut decoder = create_decoder_if_available(&first_sample)?;

    let mut taker = FrameTaker {
        color_metadata: demuxed.track.video_data().color_metadata,
        last_timestamp: Duration::min(),
        result: DecodeResult {
            frame_count: 0,
            first_frame: None,
        },
        check_frame: &mut check_frame,
    };

    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();
    taker.take_decoded_frames(&mut decoder, DecoderErrorCategory::NeedsMoreInput);
    loop {
        let sample = match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => sample,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap();
        taker.take_decoded_frames(&mut decoder, DecoderErrorCategory::NeedsMoreInput);
    }

    decoder.signal_end_of_stream();
    taker.take_decoded_frames(&mut decoder, DecoderErrorCategory::EndOfStream);
    Some(taker.result)
}

fn plane_of(frame: &VideoFrame, offset: usize, size: usize) -> Vec<u8> {
    let mapping = frame.pixel_buffer().unwrap().map_read_only().unwrap();
    let mut plane = vec![0u8; size];
    mapping.copy_to(offset, &mut plane).unwrap();
    plane
}

// A decoder that hands back an empty or misplaced chroma plane draws a flat green picture.
fn expect_picture_has_detail(frame: &VideoFrame) {
    let layout = frame.plane_layout_in_buffer().unwrap();
    let component_size = if frame.bit_depth() > 8 { 2 } else { 1 };

    let plane_varies = |plane: &[u8]| {
        plane
            .chunks(component_size)
            .skip(1)
            .any(|component| component != &plane[..component_size])
    };
    assert!(plane_varies(&plane_of(frame, 0, layout.y_size)));
    assert!(plane_varies(&plane_of(frame, layout.u_offset, layout.u_size)));
    assert!(plane_varies(&plane_of(frame, layout.v_offset, layout.v_size)));
}

#[test]
fn avc_in_mp4_with_reordered_frames() {
    let Some(result) = decode_all_frames("./avc.mp4", |_| {}) else {
        return;
    };
    assert_eq!(result.frame_count, 50);
    let Some(first_frame) = result.first_frame else {
        return;
    };
    expect_picture_has_detail(&first_frame);
}

#[test]
fn avc_in_matroska() {
    let Some(result) = decode_all_frames("./avc_in_matroska.mkv", |_| {}) else {
        return;
    };
    assert_eq!(result.frame_count, 50);
}

#[test]
fn hevc_10bit() {
    let Some(result) = decode_all_frames("./hevc_10bit.mp4", |frame| {
        assert_eq!(frame.bit_depth(), 10);
    }) else {
        return;
    };
    assert!(result.frame_count > 0);
    let Some(first_frame) = result.first_frame else {
        return;
    };
    expect_picture_has_detail(&first_frame);

    // Ten significant bits must land in the low end of each sample.
    let layout = first_frame.plane_layout_in_buffer().unwrap();
    let luma = plane_of(&first_frame, 0, layout.y_size);
    for index in (0..luma.len().saturating_sub(1)).step_by(2) {
        assert!((luma[index + 1] & 0xFC) == 0);
    }
}

// Returns how many frames came out, or None if this machine has no decoder for the stream.
fn decode_without_a_configuration_record(path: &str, mode: Mode, expected_size: Size<u32>) -> Option<usize> {
    let mut demuxed = create_demuxer_and_video_track(path);
    let frames = annex_b_frames_of(&mut demuxed);
    let mut decoder = match WindowsMediaFoundationVideoDecoder::try_create(frames[0].codec_id(), &[], mode) {
        Ok(decoder) => decoder,
        Err(error) => {
            assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
            skip_unless_decoders_are_required(format_args!(
                "Media Foundation has no decoder for {}",
                frames[0].codec_id()
            ));
            return None;
        }
    };

    let mut frame_count = 0;
    let mut check_frame = |frame: &VideoFrame| {
        assert_eq!(frame.size(), expected_size);
        frame_count += 1;
    };
    let mut taker = FrameTaker {
        color_metadata: demuxed.track.video_data().color_metadata,
        last_timestamp: Duration::min(),
        result: DecodeResult {
            frame_count: 0,
            first_frame: None,
        },
        check_frame: &mut check_frame,
    };
    for frame in &frames {
        if let Err(error) = decoder.receive_coded_data(frame, DecodeIntent::Output) {
            assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
            skip_unless_decoders_are_required(format_args!(
                "Media Foundation refused {}: {}",
                frame.codec_id(),
                error.description()
            ));
            return None;
        }
        taker.take_decoded_frames(&mut decoder, DecoderErrorCategory::NeedsMoreInput);
    }
    decoder.signal_end_of_stream();
    taker.take_decoded_frames(&mut decoder, DecoderErrorCategory::EndOfStream);
    Some(taker.result.frame_count)
}

#[test]
fn h264_without_a_configuration_record() {
    let Some(frame_count) = decode_without_a_configuration_record("./avc.mp4", Mode::Software, Size::new(854, 480))
    else {
        return;
    };
    assert_eq!(frame_count, 50);
}

#[test]
fn hevc_without_a_configuration_record() {
    let Some(frame_count) =
        decode_without_a_configuration_record("./hevc_10bit.mp4", Mode::Software, Size::new(560, 320))
    else {
        return;
    };
    assert_eq!(frame_count, 30);
}

#[test]
fn h264_reference_only_frames_are_decoded_but_not_produced() {
    let mut demuxed = create_demuxer_and_video_track("./avc.mp4");
    let first_sample = demuxed.next_sample();
    let Some(mut decoder) = create_decoder_if_available(&first_sample) else {
        return;
    };
    let color_metadata = demuxed.track.video_data().color_metadata;

    let mut presented_timestamps = Vec::new();
    let mut drain = |decoder: &mut WindowsMediaFoundationVideoDecoder| {
        while let Ok(decoded_frame) = decoder.take_next_output(&color_metadata, None) {
            presented_timestamps.push(decoded_frame.timestamp());
        }
    };

    const REFERENCE_ONLY_SAMPLE_COUNT: usize = 8;
    decoder
        .receive_coded_data(&first_sample, DecodeIntent::Reference)
        .unwrap();
    drain(&mut decoder);
    for _ in 1..REFERENCE_ONLY_SAMPLE_COUNT {
        let sample = demuxed.next_sample();
        decoder.receive_coded_data(&sample, DecodeIntent::Reference).unwrap();
        drain(&mut decoder);
    }

    let wanted_sample = demuxed.next_sample();
    let wanted_timestamp = wanted_sample.presentation_timestamp();
    decoder
        .receive_coded_data(&wanted_sample, DecodeIntent::Output)
        .unwrap();
    decoder.signal_end_of_stream();
    drain(&mut decoder);

    assert_eq!(presented_timestamps.len(), 1);
    if let Some(first) = presented_timestamps.first() {
        assert_eq!(*first, wanted_timestamp);
    }
}

#[test]
fn flush_restarts_decoding_from_a_keyframe() {
    let mut demuxed = create_demuxer_and_video_track("./avc.mp4");
    let first_sample = demuxed.next_sample();
    let Some(mut decoder) = create_decoder_if_available(&first_sample) else {
        return;
    };
    let color_metadata = demuxed.track.video_data().color_metadata;

    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();
    for _ in 0..10 {
        decoder
            .receive_coded_data(&demuxed.next_sample(), DecodeIntent::Output)
            .unwrap();
    }
    decoder.flush();

    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();
    decoder.signal_end_of_stream();
    let frame = decoder.take_next_output(&color_metadata, None).unwrap();
    assert_eq!(frame.timestamp(), first_sample.presentation_timestamp());
    assert_eq!(
        decoder
            .take_next_output(&color_metadata, None)
            .err()
            .unwrap()
            .category(),
        DecoderErrorCategory::EndOfStream
    );
}

// The file's mastering display and content light levels are only in its SEI, not in its sample entry.
#[test]
fn hevc_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    let Some(result) = decode_all_frames("./hevc_hdr_metadata_in_sei.mp4", |frame| {
        let color_metadata = frame.color_metadata();
        assert!(color_metadata.mastering_display_color_volume.is_some());
        if let Some(volume) = color_metadata.mastering_display_color_volume {
            assert_approximate(volume.maximum_luminance, 1000.0);
            assert_approximate(volume.red.x, 0.68);
        }
        assert!(color_metadata.content_light_level_information.is_some());
        if let Some(information) = color_metadata.content_light_level_information {
            assert_eq!(information.maximum_content_light_level, 1000);
            assert_eq!(information.maximum_frame_average_light_level, 400);
        }
    }) else {
        return;
    };
    assert_eq!(result.frame_count, 6);
}

#[test]
fn hevc_frames_carry_their_own_hdr10_plus_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS);
    let Some(result) = decode_all_frames("./hevc_hdr10_plus_in_sei.mkv", |frame| {
        let color_metadata = frame.color_metadata();
        scene_peaks.check(frame.timestamp(), color_metadata.maximum_scene_luminance);
        assert!(color_metadata.content_light_level_information.is_some());
    }) else {
        return;
    };
    assert_eq!(result.frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn hevc_frames_carry_their_own_dolby_vision_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS);
    let Some(result) = decode_all_frames("./hevc_dolby_vision_rpus.mkv", |frame| {
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
    }) else {
        return;
    };
    assert_eq!(result.frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}
