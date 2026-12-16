/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libaudio_rust::channel_map::{Channel, ChannelMap};
use std::collections::hash_map::DefaultHasher;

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

fn latin1_string_bytes(string: &str) -> Vec<u8> {
    let mut bytes = vec![1];
    bytes.extend_from_slice(&(string.len() as u32).to_ne_bytes());
    bytes.extend_from_slice(string.as_bytes());
    bytes
}

fn track_header_bytes(r#type: u8, identifier: u64, kind: u8, label: &str, language: &str) -> Vec<u8> {
    let mut bytes = vec![r#type];
    bytes.extend_from_slice(&identifier.to_ne_bytes());
    bytes.push(kind);
    bytes.extend(latin1_string_bytes(label));
    bytes.extend(latin1_string_bytes(language));
    bytes
}

fn video_track() -> Track {
    let mut track = Track::new(
        TrackType::Video,
        3,
        Kind::Main,
        Utf16String::from("Main"),
        Utf16String::from("en"),
    );
    track.set_video_data(VideoData {
        pixel_width: 1920,
        pixel_height: 1080,
        color_metadata: ColorMetadata {
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT709,
                TransferCharacteristics::BT709,
                MatrixCoefficients::BT709,
                VideoFullRangeFlag::Full,
            ),
            ..ColorMetadata::default()
        },
    });
    track
}

// The bytes that IPC::encode(Encoder&, Media::Track const&) writes for video_track().
fn video_track_bytes() -> Vec<u8> {
    let mut bytes = track_header_bytes(0, 3, 4, "Main", "en");
    bytes.extend_from_slice(&1920u64.to_ne_bytes());
    bytes.extend_from_slice(&1080u64.to_ne_bytes());
    // cicp, then no mastering display color volume, content light level or maximum scene luminance.
    bytes.extend_from_slice(&[1, 1, 1, 1]);
    bytes.extend_from_slice(&[0, 0, 0]);
    bytes
}

fn audio_track() -> Track {
    let mut track = Track::new(
        TrackType::Audio,
        5,
        Kind::Commentary,
        Utf16String::from(""),
        Utf16String::from("fr"),
    );
    track.set_audio_data(AudioData {
        sample_specification: SampleSpecification::new(48000, ChannelMap::stereo()),
    });
    track
}

fn audio_track_bytes(channel_count: u8, channels: &[u8]) -> Vec<u8> {
    let mut bytes = track_header_bytes(1, 5, 10, "", "fr");
    bytes.extend_from_slice(&48000u32.to_ne_bytes());
    bytes.push(channel_count);
    bytes.extend_from_slice(channels);
    bytes
}

fn assert_tracks_are_identical(a: &Track, b: &Track) {
    assert_eq!(a.r#type(), b.r#type());
    assert_eq!(a.identifier(), b.identifier());
    assert_eq!(a.kind(), b.kind());
    assert_eq!(a.label(), b.label());
    assert_eq!(a.language(), b.language());
    assert_eq!(a.parsed_codec(), b.parsed_codec());
    match a.r#type() {
        TrackType::Video => assert_eq!(a.video_data(), b.video_data()),
        TrackType::Audio => assert_eq!(a.audio_data(), b.audio_data()),
        TrackType::Subtitles | TrackType::Unknown => {}
    }
}

fn hash_of(track: &Track) -> u64 {
    let mut hasher = DefaultHasher::new();
    track.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn video_tracks_go_with_their_size_and_color_metadata() {
    let track = video_track();
    let expected = video_track_bytes();
    assert_eq!(encode(&track), expected);
    assert_tracks_are_identical(&decode::<Track>(&expected).unwrap(), &track);
}

#[test]
fn audio_tracks_go_with_their_sample_specification() {
    let track = audio_track();
    let expected = audio_track_bytes(2, &[Channel::FrontLeft as u8, Channel::FrontRight as u8]);
    assert_eq!(expected[expected.len() - 2..], [1, 2]);
    assert_eq!(encode(&track), expected);
    assert_tracks_are_identical(&decode::<Track>(&expected).unwrap(), &track);
}

#[test]
fn subtitle_and_unknown_tracks_go_without_data() {
    for (r#type, type_byte) in [(TrackType::Subtitles, 2), (TrackType::Unknown, 3)] {
        let track = Track::new(
            r#type,
            9,
            Kind::Captions,
            Utf16String::from("CC"),
            Utf16String::from(""),
        );
        let expected = track_header_bytes(type_byte, 9, 2, "CC", "");
        assert_eq!(encode(&track), expected);
        assert_tracks_are_identical(&decode::<Track>(&expected).unwrap(), &track);
    }
}

#[test]
fn labels_beyond_latin1_go_as_utf16() {
    let track = Track::new(
        TrackType::Subtitles,
        1,
        Kind::None,
        Utf16String::from("\u{65e5}"),
        Utf16String::from("ja"),
    );
    let mut expected = vec![2];
    expected.extend_from_slice(&1u64.to_ne_bytes());
    expected.push(0);
    expected.push(0);
    expected.extend_from_slice(&1u32.to_ne_bytes());
    expected.extend_from_slice(&0x65e5u16.to_ne_bytes());
    expected.extend(latin1_string_bytes("ja"));
    assert_eq!(encode(&track), expected);
    assert_tracks_are_identical(&decode::<Track>(&expected).unwrap(), &track);
}

#[test]
fn the_codec_stays_behind() {
    let mut track = audio_track();
    track.set_parsed_codec(ParsedCodec::new(CodecID::Opus));
    let bytes = encode(&track);
    assert_eq!(bytes, audio_track_bytes(2, &[1, 2]));
    assert_eq!(
        decode::<Track>(&bytes).unwrap().parsed_codec(),
        &ParsedCodec::new(CodecID::Unknown)
    );
}

#[test]
fn tracks_with_an_invalid_type_are_refused() {
    let mut bytes = video_track_bytes();
    bytes[0] = 4;
    assert_eq!(
        decode::<Track>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("TrackType")
    );
}

#[test]
fn tracks_with_an_invalid_kind_are_refused() {
    let mut bytes = video_track_bytes();
    bytes[9] = 11;
    assert_eq!(decode::<Track>(&bytes).unwrap_err(), DecodeError::InvalidValue("Kind"));
}

#[test]
fn track_types_go_as_their_byte() {
    let types = [
        TrackType::Video,
        TrackType::Audio,
        TrackType::Subtitles,
        TrackType::Unknown,
    ];
    for (byte, r#type) in (0u8..).zip(types) {
        assert_eq!(encode(&r#type), [byte]);
        assert_eq!(decode::<TrackType>(&[byte]), Ok(r#type));
    }
    for byte in 4..=u8::MAX {
        assert_eq!(
            decode::<TrackType>(&[byte]),
            Err(DecodeError::InvalidValue("TrackType"))
        );
    }
}

#[test]
fn track_kinds_go_as_their_byte() {
    let kinds = [
        Kind::None,
        Kind::Alternative,
        Kind::Captions,
        Kind::Descriptions,
        Kind::Main,
        Kind::MainDesc,
        Kind::Metadata,
        Kind::Sign,
        Kind::Subtitles,
        Kind::Translation,
        Kind::Commentary,
    ];
    for (byte, kind) in (0u8..).zip(kinds) {
        assert_eq!(encode(&kind), [byte]);
        assert_eq!(decode::<Kind>(&[byte]), Ok(kind));
    }
    for byte in 11..=u8::MAX {
        assert_eq!(decode::<Kind>(&[byte]), Err(DecodeError::InvalidValue("Kind")));
    }
}

#[test]
fn audio_tracks_with_too_many_channels_are_refused() {
    let channels = [1u8; 22];
    assert_eq!(
        decode::<Track>(&audio_track_bytes(22, &channels)).unwrap_err(),
        DecodeError::InvalidValue("Sample specification has too many channels")
    );
    let channels = [1u8; 21];
    let track = decode::<Track>(&audio_track_bytes(21, &channels)).unwrap();
    assert_eq!(track.audio_data().sample_specification.channel_count(), 21);
}

#[test]
fn audio_tracks_with_an_invalid_channel_are_refused() {
    assert_eq!(
        decode::<Track>(&audio_track_bytes(2, &[1, Channel::Count as u8])).unwrap_err(),
        DecodeError::InvalidValue("Channel")
    );
}

#[test]
fn video_tracks_with_invalid_color_metadata_are_refused() {
    let mut bytes = video_track_bytes();
    let length = bytes.len();
    bytes.truncate(length - 1);
    bytes.push(1);
    bytes.extend_from_slice(&(-1.0f32).to_ne_bytes());
    assert_eq!(
        decode::<Track>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("IPC: Maximum scene luminance is not positive")
    );
}

#[test]
fn truncated_tracks_are_refused() {
    let bytes = video_track_bytes();
    assert_eq!(
        Decoder::new(&bytes[..bytes.len() - 1], [])
            .decode::<Track>()
            .unwrap_err(),
        DecodeError::UnexpectedEnd
    );
    let bytes = audio_track_bytes(2, &[1]);
    assert_eq!(decode::<Track>(&bytes).unwrap_err(), DecodeError::UnexpectedEnd);
}

#[test]
fn tracks_are_equal_by_type_and_identifier() {
    let track = video_track();
    let same = Track::new(
        TrackType::Video,
        3,
        Kind::Alternative,
        Utf16String::from("Other"),
        Utf16String::from("de"),
    );
    assert_eq!(track, same);
    assert_eq!(hash_of(&track), hash_of(&same));
    assert_ne!(
        track,
        Track::new(
            TrackType::Video,
            4,
            Kind::Main,
            Utf16String::from("Main"),
            Utf16String::from("en")
        )
    );
    assert_ne!(
        track,
        Track::new(
            TrackType::Audio,
            3,
            Kind::Main,
            Utf16String::from("Main"),
            Utf16String::from("en")
        )
    );
}

#[test]
fn new_tracks_have_empty_data_of_their_type() {
    let track = Track::new(
        TrackType::Video,
        0,
        Kind::None,
        Utf16String::default(),
        Utf16String::default(),
    );
    assert_eq!(track.video_data(), &VideoData::default());
    assert_eq!(track.parsed_codec(), &ParsedCodec::new(CodecID::Unknown));
    let track = Track::new(
        TrackType::Audio,
        0,
        Kind::None,
        Utf16String::default(),
        Utf16String::default(),
    );
    assert_eq!(track.audio_data(), &AudioData::default());
}

#[test]
#[should_panic(expected = "assertion failed: self.r#type == TrackType::Video")]
fn audio_tracks_have_no_video_data() {
    audio_track().video_data();
}

#[test]
#[should_panic(expected = "assertion failed: self.r#type == TrackType::Audio")]
fn video_tracks_have_no_audio_data() {
    video_track().audio_data();
}

#[test]
fn track_kinds_are_named_by_their_attribute_values() {
    let names = [
        (Kind::None, ""),
        (Kind::Alternative, "alternative"),
        (Kind::Captions, "captions"),
        (Kind::Descriptions, "descriptions"),
        (Kind::Main, "main"),
        (Kind::MainDesc, "maindesc"),
        (Kind::Metadata, "metadata"),
        (Kind::Sign, "sign"),
        (Kind::Subtitles, "subtitles"),
        (Kind::Translation, "translation"),
        (Kind::Commentary, "commentary"),
    ];
    for (kind, name) in names {
        assert_eq!(track_kind_to_string(kind), name);
    }
}
