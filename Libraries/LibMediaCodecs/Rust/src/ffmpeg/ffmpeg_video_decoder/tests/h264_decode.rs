/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{DemuxedTrack, demux_preferred_track};
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_decoder_shim::FFmpegLibrary;
#[cfg(target_os = "linux")]
use crate::ffmpeg::ffmpeg_decoder_shim::load_system_library;
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
#[cfg(target_os = "linux")]
use crate::tests::skip_unless_decoders_are_required;
use crate::tests::streams::decode_video;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer::DemuxerSeekOptions;
use libmedia_rust::gfx::Size;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};

// H.264 is left out of the bundled FFmpeg, so these run against whatever system libavcodec decodes it.
fn h264_library() -> Option<FFmpegLibrary> {
    load_bundled_ffmpeg().unwrap();
    #[cfg(target_os = "linux")]
    load_system_library();
    let library = FFmpegLibrary::system().filter(|library| library.has_decoder(CodecID::H264));
    if library.is_none() {
        #[cfg(target_os = "linux")]
        skip_unless_decoders_are_required("No system FFmpeg decodes H.264");
        #[cfg(not(target_os = "linux"))]
        eprintln!("No system FFmpeg decodes H.264, skipping");
    }
    library
}

fn create_decoder(library: FFmpegLibrary, codec_initialization_data: &[u8]) -> Box<dyn VideoDecoder> {
    Box::new(FFmpegVideoDecoder::try_create_with_library(library, CodecID::H264, codec_initialization_data).unwrap())
}

#[test]
fn avc_in_matroska() {
    let Some(library) = h264_library() else {
        return;
    };
    decode_video("./avc_in_matroska.mkv", 50, |track| {
        create_decoder(library, track.codec_private_data())
    });
}

#[test]
fn h264_configuration_change() {
    let Some(library) = h264_library() else {
        return;
    };

    let mut initial = demux_preferred_track("./avc.mp4", TrackType::Video);
    let initial_sample = initial.next_sample();
    let mut decoder = create_decoder(library, initial_sample.new_codec_configuration().unwrap());

    let mut new = demux_preferred_track("./vfr.mkv", TrackType::Video);

    let mut decoded_frame = false;
    while !decoded_frame {
        let sample = new.next_sample();
        decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap();

        loop {
            match decoder.take_next_output(&new.track.video_data().color_metadata, None) {
                Ok(frame) => {
                    assert_eq!(frame.size(), Size::new(1280, 720));
                    decoded_frame = true;
                }
                Err(error) => {
                    assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
                    break;
                }
            }
        }
    }
}

#[test]
fn avc_in_mp4_with_reordered_frames() {
    let Some(library) = h264_library() else {
        return;
    };

    let mut demuxed = demux_preferred_track("./avc.mp4", TrackType::Video);
    let first_sample = demuxed.next_sample();
    let mut decoder = create_decoder(library, first_sample.new_codec_configuration().unwrap());
    decoder.receive_coded_data(&first_sample, DecodeIntent::Output).unwrap();
    check_reordered_frames(&mut demuxed, decoder.as_mut());

    // Loop playback without requesting the codec configuration again.
    for _ in 0..2 {
        demuxed
            .reader
            .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)
            .unwrap();
        decoder.flush();
        check_reordered_frames(&mut demuxed, decoder.as_mut());
    }
}

fn check_reordered_frames(demuxed: &mut DemuxedTrack, decoder: &mut dyn VideoDecoder) {
    let color_metadata = demuxed.track.video_data().color_metadata;
    let mut frame_count: usize = 0;
    let mut last_timestamp = Duration::min();

    let mut take_decoded_frame = |decoder: &mut dyn VideoDecoder| -> DecoderErrorOr<()> {
        let decoded_frame = decoder.take_next_output(&color_metadata, None)?;

        assert!(last_timestamp <= decoded_frame.timestamp());
        assert!(!decoded_frame.duration().is_zero());
        last_timestamp = decoded_frame.timestamp();
        frame_count += 1;
        Ok(())
    };

    loop {
        let sample = match demuxed.reader.get_next_sample_for_track() {
            Ok(sample) => sample,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        assert!(!sample.duration().is_zero());

        decoder.receive_coded_data(&sample, DecodeIntent::Output).unwrap();
        loop {
            if let Err(error) = take_decoded_frame(decoder) {
                assert_eq!(error.category(), DecoderErrorCategory::NeedsMoreInput);
                break;
            }
        }
    }

    decoder.signal_end_of_stream();
    loop {
        if let Err(error) = take_decoded_frame(decoder) {
            assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
            break;
        }
    }

    assert_eq!(frame_count, 50);
}

#[test]
fn h264_reference_only_frames_are_decoded_but_not_produced() {
    let Some(library) = h264_library() else {
        return;
    };

    let mut demuxed = demux_preferred_track("./avc.mp4", TrackType::Video);
    let color_metadata = demuxed.track.video_data().color_metadata;

    let first_sample = demuxed.next_sample();
    let mut decoder = create_decoder(library, first_sample.new_codec_configuration().unwrap());

    let mut presented_timestamps = Vec::new();
    let mut drain = |decoder: &mut dyn VideoDecoder| {
        while let Ok(frame) = decoder.take_next_output(&color_metadata, None) {
            presented_timestamps.push(frame.timestamp());
        }
    };

    // Only the last of these frames is wanted for display; the rest are decoded so it has something to reference.
    const REFERENCE_ONLY_SAMPLE_COUNT: usize = 8;
    decoder
        .receive_coded_data(&first_sample, DecodeIntent::Reference)
        .unwrap();
    drain(decoder.as_mut());
    for _ in 1..REFERENCE_ONLY_SAMPLE_COUNT {
        let sample = demuxed.next_sample();
        decoder.receive_coded_data(&sample, DecodeIntent::Reference).unwrap();
        drain(decoder.as_mut());
    }

    let wanted_sample = demuxed.next_sample();
    let wanted_timestamp = wanted_sample.presentation_timestamp();
    decoder
        .receive_coded_data(&wanted_sample, DecodeIntent::Output)
        .unwrap();
    decoder.signal_end_of_stream();
    drain(decoder.as_mut());

    assert_eq!(presented_timestamps.len(), 1);
    assert_eq!(presented_timestamps[0], wanted_timestamp);
}
