/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::paired_video_decoders::tests::{Script, ScriptedVideoDecoder};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::IntSize;
use std::sync::Mutex;

struct DecoderWithSeparateAlpha {
    color: Arc<Mutex<Script>>,
    decoder: SeparateAlphaVideoDecoder,
}

impl DecoderWithSeparateAlpha {
    fn new() -> Self {
        let color = Arc::new(Mutex::new(Script::default()));
        let alpha = Arc::new(Mutex::new(Script::default()));
        let decoder = SeparateAlphaVideoDecoder::new(
            Box::new(ScriptedVideoDecoder::new(&color)),
            Box::new(ScriptedVideoDecoder::new(&alpha)),
        );
        Self { color, decoder }
    }
}

// The head of a VP9 keyframe, and an inter frame.
const VP9_KEYFRAME: [u8; 16] = [
    0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
];
const VP9_INTER_FRAME: [u8; 4] = [0x86, 0x00, 0x00, 0x00];

fn vp9_frame_at(milliseconds: i64, flags: FrameFlags, alpha_data: Option<&[u8]>) -> CodedFrame {
    let timestamp = Duration::from_milliseconds(milliseconds);
    let mut frame = CodedFrame::new(
        CodecID::VP9,
        timestamp,
        timestamp,
        Duration::from_milliseconds(10),
        flags,
        vec![0u8; 1].into_boxed_slice(),
        None,
    );
    if let Some(alpha_data) = alpha_data {
        frame.set_alpha_data(alpha_data.into());
    }
    frame
}

#[test]
fn the_alpha_of_a_frame_is_attached_to_its_picture() {
    let mut pair = DecoderWithSeparateAlpha::new();
    pair.decoder
        .receive_coded_data(
            &vp9_frame_at(0, FrameFlags::Keyframe, Some(&VP9_KEYFRAME)),
            DecodeIntent::Output,
        )
        .unwrap();
    pair.decoder
        .receive_coded_data(
            &vp9_frame_at(10, FrameFlags::None, Some(&VP9_INTER_FRAME)),
            DecodeIntent::Output,
        )
        .unwrap();

    for milliseconds in [0, 10] {
        let frame = pair.decoder.take_next_output(&ColorMetadata::default(), None).unwrap();
        assert_eq!(frame.timestamp(), Duration::from_milliseconds(milliseconds));
        assert!(frame.attached_alpha().is_some());
        assert!(frame.alpha_type() == Some(AlphaType::Unpremultiplied));
    }
}

#[test]
fn a_keyframe_whose_alpha_is_not_a_keyframe_is_corrupted() {
    let mut pair = DecoderWithSeparateAlpha::new();
    let result = pair.decoder.receive_coded_data(
        &vp9_frame_at(0, FrameFlags::Keyframe, Some(&VP9_INTER_FRAME)),
        DecodeIntent::Output,
    );
    assert!(result.is_err());
    if let Err(error) = result {
        assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
    }
    assert_eq!(pair.color.lock().unwrap().received_frame_count, 0);
}

#[test]
fn a_frame_without_alpha_is_opaque() {
    let mut pair = DecoderWithSeparateAlpha::new();
    pair.decoder
        .receive_coded_data(
            &vp9_frame_at(0, FrameFlags::Keyframe, Some(&VP9_KEYFRAME)),
            DecodeIntent::Output,
        )
        .unwrap();
    pair.decoder
        .receive_coded_data(&vp9_frame_at(10, FrameFlags::None, None), DecodeIntent::Output)
        .unwrap();

    assert!(
        pair.decoder
            .take_next_output(&ColorMetadata::default(), None)
            .unwrap()
            .alpha_type()
            .is_some()
    );
    assert!(
        pair.decoder
            .take_next_output(&ColorMetadata::default(), None)
            .unwrap()
            .alpha_type()
            .is_none()
    );
}

// The frame tags and start codes are those of RFC 6386, 9.1.
#[test]
fn a_vp8_frame_is_a_keyframe_by_its_tag_and_start_code() {
    let keyframe: [u8; 10] = [0x10, 0x00, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    assert_eq!(
        vp8::parse_keyframe_header(&keyframe),
        Some(vp8::KeyframeHeader {
            profile: 0,
            size: IntSize::new(320, 240),
        })
    );
    assert!(starts_with_keyframe(CodecID::VP8, &keyframe));

    let mut inter_frame = keyframe;
    inter_frame[0] |= 1;
    assert!(!starts_with_keyframe(CodecID::VP8, &inter_frame));
    assert!(!starts_with_keyframe(CodecID::VP8, &keyframe[..9]));

    let mut without_start_code = keyframe;
    without_start_code[3] = 0;
    assert!(!starts_with_keyframe(CodecID::VP8, &without_start_code));

    let mut of_an_undefined_version = keyframe;
    of_an_undefined_version[0] = 0x08;
    assert!(!starts_with_keyframe(CodecID::VP8, &of_an_undefined_version));
}
