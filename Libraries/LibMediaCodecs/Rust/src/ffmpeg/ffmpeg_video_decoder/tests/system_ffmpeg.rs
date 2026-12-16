/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::demux_preferred_track;
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_decoder_shim::{FFmpegLibrary, LoadedFFmpegLibrary, load_system_library};
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use crate::tests::skip_unless_decoders_are_required;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};

// The bundled libavcodec, which stands in for a system one; the loader treats it like any other.
pub(crate) fn load_bundled_library() -> Option<LoadedFFmpegLibrary> {
    load_bundled_ffmpeg().unwrap();
    let Some(library_name) = option_env!("LADYBIRD_BUNDLED_LIBAVCODEC").filter(|name| !name.is_empty()) else {
        skip_unless_decoders_are_required("LADYBIRD_BUNDLED_LIBAVCODEC is not set");
        return None;
    };
    match LoadedFFmpegLibrary::try_load(library_name) {
        Ok(library) => Some(library),
        Err(result) => panic!("Could not load the bundled {library_name}: {:?}", result.status()),
    }
}

fn decode_every_frame(library: FFmpegLibrary, path: &str) -> usize {
    let mut demuxed = demux_preferred_track(path, TrackType::Video);
    let color_metadata = demuxed.track.video_data().color_metadata;

    let first_sample = demuxed.next_sample();
    assert!(FFmpegVideoDecoder::capabilities_of_library(library, &ParsedCodec::new(first_sample.codec_id())).is_some());
    let mut decoder = FFmpegVideoDecoder::try_create_with_library(
        library,
        first_sample.codec_id(),
        first_sample.new_codec_configuration().unwrap_or_default(),
    )
    .unwrap();
    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();

    let mut frame_count = 0;
    let mut drain = |decoder: &mut FFmpegVideoDecoder| loop {
        match decoder.take_next_output(&color_metadata, None) {
            Ok(_) => frame_count += 1,
            Err(error) => return error,
        }
    };

    loop {
        match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => {
                decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap();
                assert_eq!(drain(&mut decoder).category(), DecoderErrorCategory::NeedsMoreInput);
            }
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        }
    }
    decoder.signal_end_of_stream();
    assert_eq!(drain(&mut decoder).category(), DecoderErrorCategory::EndOfStream);
    frame_count
}

#[test]
fn decodes_through_the_loaded_library() {
    let Some(library) = load_bundled_library() else {
        return;
    };
    assert!(decode_every_frame(library.functions(), "./vp9_in_webm.webm") > 0);
}

// HEVC sits after codecs that newer libavcodec majors removed, so its ID differs from the bundled headers'.
#[test]
fn decodes_hevc_through_the_system_library() {
    load_bundled_ffmpeg().unwrap();
    load_system_library();
    let Some(library) = FFmpegLibrary::system().filter(|library| library.has_decoder(CodecID::H265)) else {
        skip_unless_decoders_are_required("No system FFmpeg decodes HEVC");
        return;
    };
    assert!(decode_every_frame(library, "./hevc_open_gop.mp4") > 0);
}
