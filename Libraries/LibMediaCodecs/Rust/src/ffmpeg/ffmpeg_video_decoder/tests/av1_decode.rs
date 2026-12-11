/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::demux_preferred_track;
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libmedia_rust::color::color_metadata::{ColorMetadata, ContentLightLevelInformation};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::DecodeIntent;
use libmedia_rust::video_frame::VideoFrame;
use std::sync::Arc;

fn assert_approximately_equal(actual: f32, expected: f64, error: f64) {
    assert!(
        (f64::from(actual) - expected).abs() <= error,
        "{actual} is not within {error} of {expected}"
    );
}

// The file's mastering display and content light levels are only in metadata OBUs, not in its Matroska Colour element.
#[test]
fn frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    let mut demuxed = demux_preferred_track("./av1_hdr_metadata_in_webm.webm", TrackType::Video);
    assert!(
        demuxed
            .track
            .video_data()
            .color_metadata
            .mastering_display_color_volume
            .is_none()
    );
    assert!(
        demuxed
            .track
            .video_data()
            .color_metadata
            .content_light_level_information
            .is_none()
    );

    let first_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegVideoDecoder::try_create(
        first_frame.codec_id(),
        first_frame.new_codec_configuration().unwrap_or_default(),
    )
    .unwrap();
    decoder.receive_coded_data(&first_frame, DecodeIntent::Output).unwrap();
    decoder.signal_end_of_stream();
    let frame = decoder.take_next_output(&ColorMetadata::default(), None).unwrap();
    let color_metadata = frame.color_metadata();

    assert!(color_metadata.content_light_level_information.is_some());
    if let Some(information) = color_metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1005);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }

    assert!(color_metadata.mastering_display_color_volume.is_some());
    let Some(volume) = color_metadata.mastering_display_color_volume else {
        return;
    };
    // AV1 codes chromaticities in units of 2^-16, and the minimum luminance in units of 2^-14 cd/m².
    let chromaticity_error = 1.0 / f64::from(1 << 16);
    assert_approximately_equal(volume.red.x, 0.708, chromaticity_error);
    assert_approximately_equal(volume.red.y, 0.292, chromaticity_error);
    assert_approximately_equal(volume.green.x, 0.170, chromaticity_error);
    assert_approximately_equal(volume.green.y, 0.797, chromaticity_error);
    assert_approximately_equal(volume.blue.x, 0.131, chromaticity_error);
    assert_approximately_equal(volume.blue.y, 0.046, chromaticity_error);
    assert_approximately_equal(volume.white_point.x, 0.3127, chromaticity_error);
    assert_approximately_equal(volume.white_point.y, 0.3290, chromaticity_error);
    assert_approximately_equal(volume.maximum_luminance, 1000.0, 0.0000005);
    assert_approximately_equal(volume.minimum_luminance, 0.005, 1.0 / f64::from(1 << 14));
}

// A decoder in a decoder server is given what its client read from the bitstream, and does not read it again.
#[test]
fn frames_carry_the_high_dynamic_range_metadata_they_are_given() {
    let mut demuxed = demux_preferred_track("./av1_hdr_metadata_in_webm.webm", TrackType::Video);
    let first_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegVideoDecoder::try_create(
        first_frame.codec_id(),
        first_frame.new_codec_configuration().unwrap_or_default(),
    )
    .unwrap();

    let given_light_levels = Some(ContentLightLevelInformation {
        maximum_content_light_level: 4000,
        maximum_frame_average_light_level: 400,
    });
    let mut given_metadata = VideoBitstreamMetadata::default();
    given_metadata
        .high_dynamic_range_metadata
        .content_light_level_information = given_light_levels;
    decoder
        .receive_analyzed_coded_data(&first_frame, &given_metadata, DecodeIntent::Output)
        .unwrap();
    decoder.signal_end_of_stream();
    let frame = decoder.take_next_output(&ColorMetadata::default(), None).unwrap();
    let color_metadata = frame.color_metadata();

    assert_eq!(color_metadata.content_light_level_information, given_light_levels);
    assert!(color_metadata.mastering_display_color_volume.is_none());
}

fn first_frame_of(path: &str) -> Arc<VideoFrame> {
    let mut demuxed = demux_preferred_track(path, TrackType::Video);

    let first_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegVideoDecoder::try_create(
        first_frame.codec_id(),
        first_frame.new_codec_configuration().unwrap_or_default(),
    )
    .unwrap();
    decoder.receive_coded_data(&first_frame, DecodeIntent::Output).unwrap();
    decoder.signal_end_of_stream();
    decoder.take_next_output(&ColorMetadata::default(), None).unwrap()
}

fn plane(mapping: &SharedMemoryMapping, offset: usize, size: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; size];
    mapping.copy_to(offset, &mut bytes).unwrap();
    bytes
}

fn samples_of_16_bits(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| u16::from_ne_bytes(*sample))
        .collect()
}

#[test]
fn a_picture_without_chroma_is_given_planes_of_neutral_chroma() {
    let frame = first_frame_of("./av1_gray_8_bit.webm");
    assert_eq!(frame.bit_depth(), 8);
    assert_eq!(frame.subsampling(), Subsampling::yuv420());
    let layout = frame.plane_layout_in_buffer().unwrap();
    let mapping = frame.pixel_buffer().unwrap().map_read_only().unwrap();
    assert!(
        plane(&mapping, layout.u_offset, layout.u_size)
            .iter()
            .all(|&sample| sample == 128)
    );
    assert!(
        plane(&mapping, layout.v_offset, layout.v_size)
            .iter()
            .all(|&sample| sample == 128)
    );
    let luma = plane(&mapping, 0, layout.y_size);
    assert!(luma.iter().any(|&sample| sample != luma[0]));

    let frame = first_frame_of("./av1_gray_12_bit.webm");
    assert_eq!(frame.bit_depth(), 12);
    assert_eq!(frame.subsampling(), Subsampling::yuv420());
    let layout = frame.plane_layout_in_buffer().unwrap();
    let mapping = frame.pixel_buffer().unwrap().map_read_only().unwrap();
    assert!(
        samples_of_16_bits(&plane(&mapping, layout.u_offset, layout.u_size))
            .iter()
            .all(|&sample| sample == 2048)
    );
    assert!(
        samples_of_16_bits(&plane(&mapping, layout.v_offset, layout.v_size))
            .iter()
            .all(|&sample| sample == 2048)
    );
}
