/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::alpha_video_decoders::alpha_video_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::decoders::registry::{create_video_decoder, install_video_decoders};
use crate::tests::read_test_file;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libmedia_rust::codec_parameters::parsed_codec_for_coded_frame;
use libmedia_rust::color::coding_independent_code_points::MatrixCoefficients;
use libmedia_rust::decoder_selection::VideoDecoderSelection;
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::frame_flags::{FrameFlags, has_flag};
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::DecodeIntent;
use libmedia_rust::video_decoder_registry::{VideoDecoderSet, VideoStreamTraits};
use libmedia_rust::video_frame::VideoFrame;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::sync::Arc;

fn decode_first_frame_through_registry(path: &str, traits_to_use: Option<VideoStreamTraits>) -> Arc<VideoFrame> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let first_sample = context.get_next_sample_for_track().unwrap();
    let codec = parsed_codec_for_coded_frame(&first_sample, track.parsed_codec());
    let traits = VideoStreamTraits {
        has_alpha_coded_beside_pictures: has_flag(first_sample.flags(), FrameFlags::AlphaIsCodedBesidePictures),
    };
    let mut created = create_video_decoder(
        &codec,
        first_sample.new_codec_configuration().unwrap(),
        VideoDecoderSelection::default(),
        &traits_to_use.unwrap_or(traits),
    )
    .unwrap();
    created
        .decoder
        .receive_coded_data(&first_sample, DecodeIntent::Output)
        .unwrap();
    created.decoder.signal_end_of_stream();
    created
        .decoder
        .take_next_output(&track.video_data().color_metadata, None)
        .unwrap()
}

fn sample_at(mapping: &SharedMemoryMapping, offset: usize) -> u8 {
    let mut sample = [0];
    mapping.copy_to(offset, &mut sample).unwrap();
    sample[0]
}

#[test]
fn alpha_coded_beside_the_pictures_is_decoded_by_a_second_decoder() {
    let _installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);

    let frame = decode_first_frame_through_registry("./vp9_alpha_ramp.webm", None);
    assert!(frame.attached_alpha().is_some());
    assert_eq!(frame.alpha_type(), Some(AlphaType::Unpremultiplied));

    // The clip is the colour (200, 100, 50) under alpha that rises with each column, which a bitmap holds multiplied.
    let (x, y) = (128, 32);
    assert_eq!(frame.subsampling(), Subsampling::yuv420());
    assert_eq!(frame.bit_depth(), 8);
    assert_eq!(frame.cicp().matrix_coefficients(), MatrixCoefficients::Unspecified);
    let layout = frame.plane_layout_in_buffer().unwrap();
    let width = frame.width() as usize;
    let chroma_width = width.div_ceil(2);
    let pixels = frame.pixel_buffer().unwrap().map_read_only().unwrap();
    let luma = sample_at(&pixels, (y * width) + x);
    let cb = sample_at(&pixels, layout.u_offset + ((y / 2) * chroma_width) + (x / 2));
    let cr = sample_at(&pixels, layout.v_offset + ((y / 2) * chroma_width) + (x / 2));
    let attached_alpha = frame.attached_alpha().unwrap();
    assert_eq!(attached_alpha.bit_depth, 8);
    let alpha_pixels = attached_alpha.storage.pixel_buffer().unwrap().map_read_only().unwrap();
    let alpha = f64::from(sample_at(&alpha_pixels, (y * width) + x));

    // An unspecified matrix is converted as BT.601 in limited range, as the C++ bitmap conversion does.
    let luma = (f64::from(luma) - 16.0) * 255.0 / 219.0;
    let cb = (f64::from(cb) - 128.0) * 255.0 / 224.0;
    let cr = (f64::from(cr) - 128.0) * 255.0 / 224.0;
    let red = luma + (1.402 * cr);
    let green = luma - (0.344136 * cb) - (0.714136 * cr);
    let blue = luma + (1.772 * cb);
    let multiplied = |channel: f64| channel * alpha / 255.0;
    assert!((multiplied(red) - 100.0).abs() <= 6.0);
    assert!((multiplied(green) - 50.0).abs() <= 6.0);
    assert!((multiplied(blue) - 25.0).abs() <= 6.0);
    assert!((alpha - 128.0).abs() <= 6.0);
}

#[test]
fn a_stream_not_said_to_have_alpha_beside_its_pictures_is_decoded_opaque() {
    let _installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);

    let frame = decode_first_frame_through_registry("./vp9_alpha_ramp.webm", Some(VideoStreamTraits::default()));
    assert!(frame.alpha_type().is_none());
}
