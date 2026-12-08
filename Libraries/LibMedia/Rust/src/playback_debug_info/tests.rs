/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_id::CodecID;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::color::color_metadata::ColorMetadata;
use crate::decoder_error::DecoderErrorCategory;
use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use crate::track::{AudioData, Kind, VideoData};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libipc_rust::wire::{DecodeError, Decoder, Encoder, Utf16String};

fn decode<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut decoder = Decoder::new(bytes, []);
    let value = decoder.decode()?;
    assert!(decoder.is_at_end());
    Ok(value)
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(value).unwrap();
    encoder.finish().0
}

fn string_bytes(string: &str) -> Vec<u8> {
    let mut bytes = (string.len() as u32).to_ne_bytes().to_vec();
    bytes.extend_from_slice(string.as_bytes());
    bytes
}

fn some_string_bytes(string: &str) -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend(string_bytes(string));
    bytes
}

fn utf16_string_bytes(string: &str) -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend(string_bytes(string));
    bytes
}

fn assert_tracks_are_identical(a: &Track, b: &Track) {
    assert_eq!(a.r#type(), b.r#type());
    assert_eq!(a.identifier(), b.identifier());
    assert_eq!(a.kind(), b.kind());
    assert_eq!(a.label(), b.label());
    assert_eq!(a.language(), b.language());
    match a.r#type() {
        TrackType::Video => assert_eq!(a.video_data(), b.video_data()),
        TrackType::Audio => assert_eq!(a.audio_data(), b.audio_data()),
        TrackType::Subtitles | TrackType::Unknown => {}
    }
}

fn fallback() -> DecoderFallback {
    DecoderFallback {
        decoder_name: "VideoToolbox".into(),
        error: DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No"),
    }
}

// The bytes that IPC::encode(Encoder&, Media::DecoderFallback const&) writes for fallback().
fn fallback_bytes() -> Vec<u8> {
    let mut bytes = string_bytes("VideoToolbox");
    bytes.push(DecoderErrorCategory::NotImplemented as u8);
    bytes.extend(string_bytes("No"));
    bytes
}

fn decoding() -> TrackDecodingDebugInfo {
    TrackDecodingDebugInfo {
        codec: Some(ParsedCodec::new(CodecID::Opus)),
        decoder_name: Some("FFmpeg".into()),
        fallbacks: vec![fallback()],
        is_suspended: true,
    }
}

fn decoding_bytes(is_suspended: u8) -> Vec<u8> {
    // codec: present, Opus, without parameters.
    let mut bytes = vec![1, CodecID::Opus as u8, 0];
    bytes.extend(some_string_bytes("FFmpeg"));
    bytes.extend_from_slice(&1u32.to_ne_bytes());
    bytes.extend(fallback_bytes());
    bytes.push(is_suspended);
    bytes
}

fn frame() -> VideoFrameDebugInfo {
    VideoFrameDebugInfo {
        metadata: VideoFrameMetadata {
            timestamp: Duration::from_milliseconds(2500),
            duration: Duration::from_milliseconds(40),
            size: IntSize::new(640, 360),
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            color_metadata: ColorMetadata {
                cicp: CodingIndependentCodePoints::new(
                    ColorPrimaries::BT709,
                    TransferCharacteristics::BT709,
                    MatrixCoefficients::BT709,
                    VideoFullRangeFlag::Studio,
                ),
                ..ColorMetadata::default()
            },
            alpha_type: None,
            attached_alpha_bit_depth: None,
        },
        surface_format: Some("420v".into()),
    }
}

fn frame_bytes(bit_depth: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&2i64.to_ne_bytes());
    bytes.extend_from_slice(&500_000_000u32.to_ne_bytes());
    bytes.extend_from_slice(&0i64.to_ne_bytes());
    bytes.extend_from_slice(&40_000_000u32.to_ne_bytes());
    bytes.extend_from_slice(&640i32.to_ne_bytes());
    bytes.extend_from_slice(&360i32.to_ne_bytes());
    // bit depth, subsampling in x and y.
    bytes.extend_from_slice(&[bit_depth, 1, 1]);
    // cicp, then no mastering display color volume, content light level or maximum scene luminance.
    bytes.extend_from_slice(&[1, 1, 1, 0, 0, 0, 0]);
    // No alpha type or attached alpha bit depth.
    bytes.extend_from_slice(&[0, 0]);
    bytes.extend(some_string_bytes("420v"));
    bytes
}

fn video_track() -> Track {
    let mut track = Track::new(
        TrackType::Video,
        1,
        Kind::Main,
        Utf16String::from("V"),
        Utf16String::from(""),
    );
    track.set_video_data(VideoData {
        pixel_width: 640,
        pixel_height: 360,
        color_metadata: ColorMetadata::default(),
    });
    track
}

fn video_track_bytes(r#type: u8) -> Vec<u8> {
    let mut bytes = vec![r#type];
    bytes.extend_from_slice(&1u64.to_ne_bytes());
    bytes.push(Kind::Main as u8);
    bytes.extend(utf16_string_bytes("V"));
    bytes.extend(utf16_string_bytes(""));
    bytes.extend_from_slice(&640u64.to_ne_bytes());
    bytes.extend_from_slice(&360u64.to_ne_bytes());
    // Unspecified cicp, then no mastering display color volume, content light level or maximum scene luminance.
    bytes.extend_from_slice(&[2, 2, 2, 2, 0, 0, 0]);
    bytes
}

fn video_track_debug_info() -> VideoTrackDebugInfo {
    VideoTrackDebugInfo {
        track: video_track(),
        decoding: decoding(),
        last_frame: Some(frame()),
    }
}

fn video_track_debug_info_bytes() -> Vec<u8> {
    let mut bytes = video_track_bytes(0);
    bytes.extend(decoding_bytes(1));
    bytes.push(1);
    bytes.extend(frame_bytes(8));
    bytes
}

fn audio_track() -> Track {
    let mut track = Track::new(
        TrackType::Audio,
        2,
        Kind::None,
        Utf16String::from(""),
        Utf16String::from("en"),
    );
    track.set_audio_data(AudioData {
        sample_specification: SampleSpecification::new(44100, ChannelMap::mono()),
    });
    track
}

fn sample_specification_bytes(sample_rate: u32, channels: &[u8]) -> Vec<u8> {
    let mut bytes = sample_rate.to_ne_bytes().to_vec();
    bytes.push(channels.len() as u8);
    bytes.extend_from_slice(channels);
    bytes
}

fn audio_track_debug_info() -> AudioTrackDebugInfo {
    AudioTrackDebugInfo {
        track: audio_track(),
        decoding: TrackDecodingDebugInfo::default(),
        decoded_sample_specification: Some(SampleSpecification::new(48000, ChannelMap::stereo())),
    }
}

fn audio_track_debug_info_bytes(decoded_channels: &[u8]) -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend_from_slice(&2u64.to_ne_bytes());
    bytes.push(Kind::None as u8);
    bytes.extend(utf16_string_bytes(""));
    bytes.extend(utf16_string_bytes("en"));
    // Mono has the front center channel.
    bytes.extend(sample_specification_bytes(44100, &[3]));
    // No codec, no decoder name, no fallbacks, not suspended.
    bytes.extend_from_slice(&[0, 0]);
    bytes.extend_from_slice(&0u32.to_ne_bytes());
    bytes.push(0);
    bytes.push(1);
    bytes.extend(sample_specification_bytes(48000, decoded_channels));
    bytes
}

fn audio_output() -> AudioOutputDebugInfo {
    AudioOutputDebugInfo {
        stream_name: Some("Speakers".into()),
        stream_sample_specification: Some(SampleSpecification::new(48000, ChannelMap::stereo())),
        disabled_reason: None,
    }
}

fn audio_output_bytes() -> Vec<u8> {
    let mut bytes = some_string_bytes("Speakers");
    bytes.push(1);
    bytes.extend(sample_specification_bytes(48000, &[1, 2]));
    bytes.push(0);
    bytes
}

fn demuxer() -> DemuxerDebugInfo {
    DemuxerDebugInfo {
        name: "Matroska".into(),
        scan_state: DemuxerScanState::default(),
        video_tracks: vec![video_track_debug_info()],
        audio_tracks: vec![audio_track_debug_info()],
    }
}

fn demuxer_bytes() -> Vec<u8> {
    let mut bytes = string_bytes("Matroska");
    // scan_state: no tracks, the enabled tracks policy, neither flag, zero duration.
    bytes.extend_from_slice(&0u32.to_ne_bytes());
    bytes.extend_from_slice(&[0, 0, 0]);
    bytes.extend_from_slice(&0i64.to_ne_bytes());
    bytes.extend_from_slice(&0u32.to_ne_bytes());
    bytes.extend_from_slice(&1u32.to_ne_bytes());
    bytes.extend(video_track_debug_info_bytes());
    bytes.extend_from_slice(&1u32.to_ne_bytes());
    bytes.extend(audio_track_debug_info_bytes(&[1, 2]));
    bytes
}

fn assert_video_tracks_are_identical(a: &VideoTrackDebugInfo, b: &VideoTrackDebugInfo) {
    assert_tracks_are_identical(&a.track, &b.track);
    assert_eq!(a.decoding, b.decoding);
    assert_eq!(a.last_frame, b.last_frame);
}

fn assert_audio_tracks_are_identical(a: &AudioTrackDebugInfo, b: &AudioTrackDebugInfo) {
    assert_tracks_are_identical(&a.track, &b.track);
    assert_eq!(a.decoding, b.decoding);
    assert_eq!(a.decoded_sample_specification, b.decoded_sample_specification);
}

fn assert_demuxers_are_identical(a: &DemuxerDebugInfo, b: &DemuxerDebugInfo) {
    assert_eq!(a.name, b.name);
    assert_eq!(a.scan_state, b.scan_state);
    assert_eq!(a.video_tracks.len(), b.video_tracks.len());
    for (a, b) in a.video_tracks.iter().zip(&b.video_tracks) {
        assert_video_tracks_are_identical(a, b);
    }
    assert_eq!(a.audio_tracks.len(), b.audio_tracks.len());
    for (a, b) in a.audio_tracks.iter().zip(&b.audio_tracks) {
        assert_audio_tracks_are_identical(a, b);
    }
}

#[test]
fn only_the_latest_fallbacks_are_recorded() {
    let mut decoding = TrackDecodingDebugInfo::default();
    for i in 0..10 {
        decoding.record_fallback(
            format!("decoder {i}"),
            DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No"),
        );
    }
    assert_eq!(decoding.fallbacks.len(), 8);
    assert_eq!(decoding.fallbacks[0].decoder_name, "decoder 2");
    assert_eq!(decoding.fallbacks[7].decoder_name, "decoder 9");
}

#[test]
fn fallbacks_go_as_their_name_and_error() {
    let expected = fallback_bytes();
    assert_eq!(encode(&fallback()), expected);
    assert_eq!(decode::<DecoderFallback>(&expected), Ok(fallback()));
}

#[test]
fn fallbacks_with_an_invalid_error_category_are_refused() {
    let mut bytes = fallback_bytes();
    bytes[4 + "VideoToolbox".len()] = 0xff;
    assert_eq!(
        decode::<DecoderFallback>(&bytes),
        Err(DecodeError::InvalidValue("IPC: Invalid decoder error category"))
    );
}

#[test]
fn fallbacks_with_an_invalid_name_are_refused() {
    let mut bytes = fallback_bytes();
    bytes[4] = 0xff;
    assert_eq!(decode::<DecoderFallback>(&bytes), Err(DecodeError::InvalidUtf8));
}

#[test]
fn decoding_goes_as_its_codec_decoder_fallbacks_and_suspension() {
    let expected = decoding_bytes(1);
    assert_eq!(encode(&decoding()), expected);
    assert_eq!(decode::<TrackDecodingDebugInfo>(&expected), Ok(decoding()));
}

#[test]
fn decoding_with_an_invalid_suspension_is_refused() {
    assert_eq!(
        decode::<TrackDecodingDebugInfo>(&decoding_bytes(2)),
        Err(DecodeError::InvalidBoolean(2))
    );
}

#[test]
fn frames_go_as_their_metadata_and_surface_format() {
    let expected = frame_bytes(8);
    assert_eq!(encode(&frame()), expected);
    assert_eq!(decode::<VideoFrameDebugInfo>(&expected), Ok(frame()));
}

#[test]
fn frames_with_invalid_metadata_are_refused() {
    assert_eq!(
        decode::<VideoFrameDebugInfo>(&frame_bytes(9)),
        Err(DecodeError::InvalidValue(
            "Video frame metadata describes a frame that could not have been decoded"
        ))
    );
}

#[test]
fn video_tracks_go_as_their_track_decoding_and_last_frame() {
    let expected = video_track_debug_info_bytes();
    assert_eq!(encode(&video_track_debug_info()), expected);
    assert_video_tracks_are_identical(
        &decode::<VideoTrackDebugInfo>(&expected).unwrap(),
        &video_track_debug_info(),
    );
}

#[test]
fn video_tracks_with_an_invalid_track_are_refused() {
    let mut bytes = video_track_bytes(4);
    bytes.extend(decoding_bytes(1));
    bytes.push(0);
    assert_eq!(
        decode::<VideoTrackDebugInfo>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("IPC: Invalid track type")
    );
}

#[test]
fn audio_tracks_go_as_their_track_decoding_and_decoded_format() {
    let expected = audio_track_debug_info_bytes(&[1, 2]);
    assert_eq!(encode(&audio_track_debug_info()), expected);
    assert_audio_tracks_are_identical(
        &decode::<AudioTrackDebugInfo>(&expected).unwrap(),
        &audio_track_debug_info(),
    );
}

#[test]
fn audio_tracks_with_an_invalid_decoded_format_are_refused() {
    assert_eq!(
        decode::<AudioTrackDebugInfo>(&audio_track_debug_info_bytes(&[1, 99])).unwrap_err(),
        DecodeError::InvalidValue("Sample specification has an invalid channel")
    );
}

#[test]
fn demuxers_go_as_their_name_scan_state_and_tracks() {
    let expected = demuxer_bytes();
    assert_eq!(encode(&demuxer()), expected);
    assert_demuxers_are_identical(&decode::<DemuxerDebugInfo>(&expected).unwrap(), &demuxer());
}

#[test]
fn demuxers_with_an_invalid_scan_state_are_refused() {
    let mut bytes = demuxer_bytes();
    bytes[4 + "Matroska".len() + 4] = 2;
    assert_eq!(
        decode::<DemuxerDebugInfo>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("IPC: Invalid buffered ranges policy")
    );
}

#[test]
fn audio_outputs_go_as_their_stream_format_and_disabled_reason() {
    let expected = audio_output_bytes();
    assert_eq!(encode(&audio_output()), expected);
    assert_eq!(decode::<AudioOutputDebugInfo>(&expected), Ok(audio_output()));

    let disabled = AudioOutputDebugInfo {
        disabled_reason: Some("No device".into()),
        ..AudioOutputDebugInfo::default()
    };
    let mut expected = vec![0, 0];
    expected.extend(some_string_bytes("No device"));
    assert_eq!(encode(&disabled), expected);
    assert_eq!(decode::<AudioOutputDebugInfo>(&expected), Ok(disabled));
}

#[test]
fn audio_outputs_with_too_many_channels_are_refused() {
    let mut bytes = some_string_bytes("Speakers");
    bytes.push(1);
    bytes.extend(sample_specification_bytes(48000, &[1; 22]));
    bytes.push(0);
    assert_eq!(
        decode::<AudioOutputDebugInfo>(&bytes),
        Err(DecodeError::InvalidValue("Sample specification has too many channels"))
    );
}

#[test]
fn playback_debug_info_goes_as_its_demuxers_and_audio_output() {
    let info = PlaybackDebugInfo {
        demuxers: vec![demuxer()],
        audio_output: Some(audio_output()),
    };
    let mut expected = 1u32.to_ne_bytes().to_vec();
    expected.extend(demuxer_bytes());
    expected.push(1);
    expected.extend(audio_output_bytes());
    assert_eq!(encode(&info), expected);

    let decoded = decode::<PlaybackDebugInfo>(&expected).unwrap();
    assert_eq!(decoded.demuxers.len(), 1);
    assert_demuxers_are_identical(&decoded.demuxers[0], &info.demuxers[0]);
    assert_eq!(decoded.audio_output, info.audio_output);

    let empty = PlaybackDebugInfo::default();
    let expected = [0u8, 0, 0, 0, 0];
    assert_eq!(encode(&empty), expected);
    let decoded = decode::<PlaybackDebugInfo>(&expected).unwrap();
    assert!(decoded.demuxers.is_empty());
    assert_eq!(decoded.audio_output, None);
}

#[test]
fn playback_debug_info_with_an_invalid_audio_output_flag_is_refused() {
    let bytes = [0u8, 0, 0, 0, 2];
    assert_eq!(
        decode::<PlaybackDebugInfo>(&bytes).unwrap_err(),
        DecodeError::InvalidBoolean(2)
    );
}

#[test]
fn truncated_playback_debug_info_is_refused() {
    let mut bytes = 1u32.to_ne_bytes().to_vec();
    bytes.extend(demuxer_bytes());
    assert_eq!(
        decode::<PlaybackDebugInfo>(&bytes).unwrap_err(),
        DecodeError::UnexpectedEnd
    );
}
