/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::decoder_registrations::audio_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::decoders::registry::{install_audio_decoders, install_video_decoders};
use libmedia_rust::video_decoder_registry::VideoDecoderSet;
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::collections::HashMap;
use std::sync::MutexGuard;

// The installed decoders belong to the process, so each test holds this for as long as it runs.
fn install_test_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
    install_audio_decoders(vec![audio_decoders()]);
    installed_decoders
}

fn file_media_support_of(r#type: &str, subtype: &str, codecs: Option<&str>) -> MediaSupportInfo {
    let mut parameters = HashMap::new();
    if let Some(codecs) = codecs {
        parameters.insert("codecs".to_string(), codecs.to_string());
    }
    file_media_support(&MimeTypeView {
        r#type,
        subtype,
        parameters: &parameters,
    })
}

fn info_of(support: MediaSupport) -> MediaSupportInfo {
    MediaSupportInfo {
        support,
        ..MediaSupportInfo::default()
    }
}

#[test]
fn file_media_support_without_codecs() {
    let _installed_decoders = install_test_decoders();
    assert_eq!(
        file_media_support_of("video", "webm", None),
        info_of(MediaSupport::Maybe)
    );
    assert_eq!(
        file_media_support_of("audio", "wav", None),
        info_of(MediaSupport::Maybe)
    );
    assert_eq!(
        file_media_support_of("video", "unknown", None),
        MediaSupportInfo::default()
    );
}

#[test]
fn file_media_support_with_codecs() {
    let _installed_decoders = install_test_decoders();
    assert_eq!(
        file_media_support_of("video", "webm", Some("vp09.00.10.08")).support,
        MediaSupport::Probably
    );
    assert_eq!(
        file_media_support_of("video", "webm", Some("vp9")).support,
        MediaSupport::Probably
    );
    assert_eq!(
        file_media_support_of("video", "webm", Some("avc1.640028")),
        MediaSupportInfo::default()
    );
    assert_eq!(
        file_media_support_of("audio", "mp4", Some("avc1.640028")),
        MediaSupportInfo::default()
    );

    // H.264 and AAC come from platform decoders or a system FFmpeg, so only what this machine can decode is expected.
    let expect_support = |info: MediaSupportInfo, codecs: &[ParsedCodec], support_when_decodable: MediaSupport| {
        let mut decodable = true;
        for codec in codecs {
            decodable &= decoder_capabilities(codec).is_some();
        }
        if decodable {
            assert_eq!(info.support, support_when_decodable);
        } else {
            assert_eq!(info, MediaSupportInfo::default());
        }
    };
    let codec = |codec_string: &str| parse_codec_parameters_string(codec_string).unwrap();
    expect_support(
        file_media_support_of("video", "mp4", Some("avc1.640028, mp4a.40.2")),
        &[codec("avc1.640028"), codec("mp4a.40.2")],
        MediaSupport::Probably,
    );
    expect_support(
        file_media_support_of("video", "mp4", Some("avc1, mp4a.40.2")),
        &[codec("avc1"), codec("mp4a.40.2")],
        MediaSupport::Maybe,
    );
    expect_support(
        file_media_support_of("audio", "mp4", Some("mp4a.40")),
        &[codec("mp4a.40")],
        MediaSupport::Maybe,
    );
    expect_support(
        file_media_support_of("audio", "mp4", Some("mp4a.67")),
        &[codec("mp4a.67")],
        MediaSupport::Probably,
    );
}

#[test]
fn wave_file_media_support() {
    let _installed_decoders = install_test_decoders();
    for codec_parameter in ["1", "0001", "3", "6", "7"] {
        assert_eq!(
            file_media_support_of("audio", "wav", Some(codec_parameter)).support,
            MediaSupport::Probably
        );
    }

    for codec_parameter in ["", "2", "fffe", "0x1", "xyz", "1,3"] {
        assert_eq!(
            file_media_support_of("audio", "wav", Some(codec_parameter)),
            MediaSupportInfo::default()
        );
    }
}
