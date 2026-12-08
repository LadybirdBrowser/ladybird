/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

#[test]
fn container_mime_types() {
    struct TestCase {
        r#type: &'static str,
        subtype: &'static str,
        container_id: ContainerID,
        media_type: ContainerMediaType,
    }

    const fn test_case(
        r#type: &'static str,
        subtype: &'static str,
        container_id: ContainerID,
        media_type: ContainerMediaType,
    ) -> TestCase {
        TestCase {
            r#type,
            subtype,
            container_id,
            media_type,
        }
    }

    for test_case in [
        test_case("audio", "mp4", ContainerID::ISOBMFF, ContainerMediaType::Audio),
        test_case("video", "mp4", ContainerID::ISOBMFF, ContainerMediaType::Video),
        test_case(
            "application",
            "mp4",
            ContainerID::ISOBMFF,
            ContainerMediaType::Application,
        ),
        test_case("audio", "webm", ContainerID::WebM, ContainerMediaType::Audio),
        test_case("video", "webm", ContainerID::WebM, ContainerMediaType::Video),
        test_case("audio", "matroska", ContainerID::Matroska, ContainerMediaType::Audio),
        test_case("video", "x-matroska", ContainerID::Matroska, ContainerMediaType::Video),
        test_case("audio", "ogg", ContainerID::Ogg, ContainerMediaType::Audio),
        test_case("video", "ogg", ContainerID::Ogg, ContainerMediaType::Video),
        test_case("application", "ogg", ContainerID::Ogg, ContainerMediaType::Application),
        test_case("audio", "mpeg", ContainerID::MPEGAudio, ContainerMediaType::Audio),
        test_case("audio", "mp3", ContainerID::MPEGAudio, ContainerMediaType::Audio),
        test_case("audio", "x-mp3", ContainerID::MPEGAudio, ContainerMediaType::Audio),
        test_case("audio", "aac", ContainerID::AAC, ContainerMediaType::Audio),
        test_case("audio", "flac", ContainerID::FLAC, ContainerMediaType::Audio),
        test_case("audio", "wav", ContainerID::WAV, ContainerMediaType::Audio),
        test_case("audio", "wave", ContainerID::WAV, ContainerMediaType::Audio),
        test_case("audio", "x-wav", ContainerID::WAV, ContainerMediaType::Audio),
    ] {
        let mime_type = container_mime_type_from_mime_type(test_case.r#type, test_case.subtype);
        assert!(mime_type.is_some());
        let mime_type = mime_type.unwrap();
        assert_eq!(mime_type.container_id, test_case.container_id);
        assert_eq!(mime_type.media_type, test_case.media_type);
    }
}

#[test]
fn invalid_container_mime_types() {
    assert!(container_mime_type_from_mime_type("image", "webm").is_none());
    assert!(container_mime_type_from_mime_type("application", "webm").is_none());
    assert!(container_mime_type_from_mime_type("application", "matroska").is_none());
    assert!(container_mime_type_from_mime_type("video", "mpeg").is_none());
    assert!(container_mime_type_from_mime_type("video", "wav").is_none());
    assert!(container_mime_type_from_mime_type("audio", "unknown").is_none());
}

#[test]
fn container_ids_are_formatted_by_name() {
    assert_eq!(format!("{}", ContainerID::WebM), "WebM");
    assert_eq!(format!("{}", ContainerID::ISOBMFF), "ISOBMFF");
}
