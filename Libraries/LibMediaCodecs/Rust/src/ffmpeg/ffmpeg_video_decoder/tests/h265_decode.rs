/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::demux_preferred_track;
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_decoder_shim::{FFmpegLibrary, load_system_library};
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use crate::tests::{
    HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS, ScenePeakChecker,
    skip_unless_decoders_are_required,
};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::color::coding_independent_code_points::MatrixCoefficients;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;

// H.265 is left out of the bundled FFmpeg, so these run against whatever system libavcodec decodes it.
fn h265_library() -> Option<FFmpegLibrary> {
    load_bundled_ffmpeg().unwrap();
    load_system_library();
    let library = FFmpegLibrary::system().filter(|library| library.has_decoder(CodecID::H265));
    if library.is_none() {
        skip_unless_decoders_are_required("No system FFmpeg decodes H.265");
    }
    library
}

fn for_each_frame_of_decoder(
    path: &str,
    create_decoder: impl FnOnce(&[u8]) -> FFmpegVideoDecoder,
    mut callback: impl FnMut(&VideoFrame),
) -> usize {
    let mut demuxed = demux_preferred_track(path, TrackType::Video);
    let color_metadata = demuxed.track.video_data().color_metadata;

    let first_sample = demuxed.next_sample();
    let mut decoder = create_decoder(first_sample.new_codec_configuration().unwrap_or_default());
    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();

    let mut frame_count = 0;
    loop {
        match decoder.take_next_output(&color_metadata, None) {
            Ok(frame) => {
                callback(&frame);
                frame_count += 1;
                continue;
            }
            Err(error) if error.category() == DecoderErrorCategory::EndOfStream => return frame_count,
            Err(error) => assert_eq!(
                error.category(),
                DecoderErrorCategory::NeedsMoreInput,
                "Decoding failed: {}",
                error.description()
            ),
        }

        match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap(),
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
}

fn for_each_frame(library: FFmpegLibrary, path: &str, callback: impl FnMut(&VideoFrame)) -> usize {
    for_each_frame_of_decoder(
        path,
        |codec_initialization_data| {
            FFmpegVideoDecoder::try_create_with_library(library, CodecID::H265, codec_initialization_data).unwrap()
        },
        callback,
    )
}

fn assert_approximately_equal(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() <= 0.0000005,
        "{actual} is not {expected}"
    );
}

// The file's mastering display and content light levels are only in its SEI, not in its sample entry.
#[test]
fn h265_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    let Some(library) = h265_library() else {
        return;
    };

    let frame_count = for_each_frame(library, "./hevc_hdr_metadata_in_sei.mp4", |frame| {
        let color_metadata = frame.color_metadata();
        assert!(color_metadata.mastering_display_color_volume.is_some());
        if let Some(volume) = color_metadata.mastering_display_color_volume {
            assert_approximately_equal(volume.maximum_luminance, 1000.0);
            assert_approximately_equal(volume.red.x, 0.68);
        }
        assert!(color_metadata.content_light_level_information.is_some());
        if let Some(information) = color_metadata.content_light_level_information {
            assert_eq!(information.maximum_content_light_level, 1000);
            assert_eq!(information.maximum_frame_average_light_level, 400);
        }
    });
    assert_eq!(frame_count, 6);
}

#[test]
fn h265_frames_carry_their_own_hdr10_plus_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS);
    let Some(library) = h265_library() else {
        return;
    };

    let frame_count = for_each_frame(library, "./hevc_hdr10_plus_in_sei.mkv", |frame| {
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
    });
    assert_eq!(frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn h265_frames_carry_their_own_dolby_vision_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS);
    let Some(library) = h265_library() else {
        return;
    };

    let frame_count = for_each_frame(library, "./hevc_dolby_vision_rpus.mkv", |frame| {
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
    });
    assert_eq!(frame_count, 6);
    scene_peaks.expect_every_frame_checked();
}

// No test turns on the process's feature for decoding alpha layers, so it is off.
#[test]
fn a_stream_with_an_alpha_layer_is_decoded_opaque_without_the_feature() {
    let Some(library) = h265_library() else {
        return;
    };

    let frame_count = for_each_frame(library, "./hevc_alpha_ramp_premultiplied.mp4", |frame| {
        assert!(frame.alpha_type().is_none());
    });
    assert!(frame_count > 0);
}

fn sample_at(frame: &VideoFrame, offset: usize) -> f64 {
    let mapping = frame.pixel_buffer().unwrap().map_read_only().unwrap();
    let mut sample = [0];
    mapping.copy_to(offset, &mut sample).unwrap();
    f64::from(sample[0])
}

#[test]
fn an_alpha_layer_is_decoded_into_a_plane_of_the_frame() {
    let Some(library) = h265_library() else {
        return;
    };
    // https://git.ffmpeg.org/gitweb/ffmpeg.git/commit/eedf8f0165fe6523be692c5a91ebf6744808335d
    const FIRST_LIBAVCODEC_VERSION_DECODING_THE_ALPHA_LAYER_OF_THE_CLIP: u32 = (62 << 16) | (30 << 8) | 100;
    if library.version() < FIRST_LIBAVCODEC_VERSION_DECODING_THE_ALPHA_LAYER_OF_THE_CLIP {
        skip_unless_decoders_are_required(
            "The system FFmpeg does not decode the alpha layer that VideoToolbox encoded",
        );
        return;
    }

    // The feature is decided by the Browser for the MediaServer, so the decoder is given it here.
    let mut checked_frame_count = 0;
    for_each_frame_of_decoder(
        "./hevc_alpha_ramp_premultiplied.mp4",
        |codec_initialization_data| {
            FFmpegVideoDecoder::try_create_with_library_and_alpha_layers(
                library,
                CodecID::H265,
                codec_initialization_data,
                true,
            )
            .unwrap()
        },
        |frame| {
            checked_frame_count += 1;
            if checked_frame_count > 1 {
                return;
            }
            assert_eq!(frame.alpha_type(), Some(AlphaType::Premultiplied));
            let layout = frame.plane_layout_in_buffer().unwrap();
            assert!(layout.alpha_size > 0);
            assert_eq!(frame.bit_depth(), 8);

            // The clip is the colour (200, 100, 50) under alpha that rises with each column, already multiplied by it.
            let (x, y) = (128, 32);
            let width = frame.width() as usize;
            let chroma_width = width.div_ceil(2);
            let chroma_y = if frame.subsampling().y() { y / 2 } else { y };
            let chroma_x = if frame.subsampling().x() { x / 2 } else { x };
            let luma = sample_at(frame, (y * width) + x);
            let cb = sample_at(frame, layout.u_offset + (chroma_y * chroma_width) + chroma_x);
            let cr = sample_at(frame, layout.v_offset + (chroma_y * chroma_width) + chroma_x);
            let alpha = sample_at(frame, layout.alpha_offset + (y * width) + x);

            let (red_coefficient, blue_coefficient) = match frame.cicp().matrix_coefficients() {
                MatrixCoefficients::BT709 => (0.2126, 0.0722),
                _ => (0.299, 0.114),
            };
            let green_coefficient = 1.0 - red_coefficient - blue_coefficient;
            let luma = (luma - 16.0) * 255.0 / 219.0;
            let cb = (cb - 128.0) * 255.0 / 224.0;
            let cr = (cr - 128.0) * 255.0 / 224.0;
            let red = luma + (2.0 * (1.0 - red_coefficient) * cr);
            let blue = luma + (2.0 * (1.0 - blue_coefficient) * cb);
            let green = (luma - (red_coefficient * red) - (blue_coefficient * blue)) / green_coefficient;
            assert!((red - 100.0).abs() <= 6.0, "{red}");
            assert!((green - 50.0).abs() <= 6.0, "{green}");
            assert!((blue - 25.0).abs() <= 6.0, "{blue}");
            assert!((alpha - 128.0).abs() <= 6.0, "{alpha}");
        },
    );
    assert!(checked_frame_count > 0);
}
