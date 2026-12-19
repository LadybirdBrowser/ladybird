/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use libmedia_rust::frame_flags::FrameFlags;

// H.265 NAL units in the format of Annex B: alpha channel information SEIs, and slices of IDR and trailing pictures.
const H265_PREMULTIPLIED_ALPHA_SEI: [u8; 13] = [
    0x00, 0x00, 0x00, 0x01, 0x4e, 0x01, 0xa5, 0x04, 0x10, 0x00, 0x7f, 0x90, 0x80,
];
const H265_STRAIGHT_ALPHA_SEI: [u8; 13] = [
    0x00, 0x00, 0x00, 0x01, 0x4e, 0x01, 0xa5, 0x04, 0x00, 0x00, 0x7f, 0x90, 0x80,
];
const H265_IDR_SLICE: [u8; 7] = [0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xaf];
const H265_TRAILING_SLICE: [u8; 7] = [0x00, 0x00, 0x00, 0x01, 0x02, 0x01, 0xaf];

fn h265_coded_frame(nal_units: &[&[u8]], milliseconds: i64) -> CodedFrame {
    let data: Vec<u8> = nal_units.concat();
    let timestamp = Duration::from_milliseconds(milliseconds);
    CodedFrame::new(
        CodecID::H265,
        timestamp,
        timestamp,
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        data.into_boxed_slice(),
        None,
    )
}

#[test]
fn h265_alpha_type_persists_in_the_order_frames_come_out_in() {
    let mut tracker = VideoBitstreamMetadataTracker::new(CodecID::H265, &[]);
    let mut frames = VideoFramesAwaitingOutput::default();
    let mut add = |frames: &mut VideoFramesAwaitingOutput, frame: CodedFrame| {
        tracker.apply_coded_frame(&frame);
        let bitstream_metadata = VideoBitstreamMetadata::of_latest_frame(&tracker);
        frames
            .add(&frame, &bitstream_metadata, DecodeIntent::Output, 1)
            .unwrap()
    };
    // The frames are decoded in the order of the first, the third and then the second to come out.
    let first = add(
        &mut frames,
        h265_coded_frame(&[&H265_PREMULTIPLIED_ALPHA_SEI, &H265_IDR_SLICE], 0),
    );
    let third = add(
        &mut frames,
        h265_coded_frame(&[&H265_STRAIGHT_ALPHA_SEI, &H265_TRAILING_SLICE], 67),
    );
    let second = add(&mut frames, h265_coded_frame(&[&H265_TRAILING_SLICE], 33));

    assert_eq!(frames.take(first as i64).unwrap().alpha_type, AlphaType::Premultiplied);
    assert_eq!(frames.take(second as i64).unwrap().alpha_type, AlphaType::Premultiplied);
    assert_eq!(
        frames.take(third as i64).unwrap().alpha_type,
        AlphaType::Unpremultiplied
    );
}

fn vp9_coded_frame(milliseconds: i64) -> CodedFrame {
    let timestamp = Duration::from_milliseconds(milliseconds);
    CodedFrame::new(
        CodecID::VP9,
        timestamp,
        timestamp,
        Duration::from_milliseconds(33),
        FrameFlags::None,
        Box::new([]),
        None,
    )
}

fn add_frame_showing(
    frames: &mut VideoFramesAwaitingOutput,
    milliseconds: i64,
    output_count: u8,
    intent: DecodeIntent,
) -> i64 {
    frames
        .add(
            &vp9_coded_frame(milliseconds),
            &VideoBitstreamMetadata::default(),
            intent,
            output_count,
        )
        .unwrap() as i64
}

#[test]
fn a_frame_that_shows_several_pictures_comes_out_with_its_last() {
    let mut frames = VideoFramesAwaitingOutput::default();
    let spatial_layers = add_frame_showing(&mut frames, 0, 3, DecodeIntent::Output);
    assert!(frames.take(spatial_layers).is_none());
    assert!(frames.take(spatial_layers).is_none());
    assert_eq!(frames.take(spatial_layers).unwrap().timestamp, Duration::zero());
    assert!(frames.take(spatial_layers).is_none());
    assert_eq!(frames.size(), 0);
}

#[test]
fn a_frame_that_shows_one_picture_or_none_comes_out_with_its_first() {
    let mut frames = VideoFramesAwaitingOutput::default();
    let single = add_frame_showing(&mut frames, 0, 1, DecodeIntent::Output);
    let unknown = add_frame_showing(&mut frames, 33, 0, DecodeIntent::Output);
    assert_eq!(frames.take(single).unwrap().timestamp, Duration::zero());
    assert_eq!(frames.take(unknown).unwrap().timestamp, Duration::from_milliseconds(33));
    assert!(frames.take(single).is_none());
}

#[test]
fn a_frame_that_stops_short_of_its_last_picture_is_dropped_once_the_next_frame_comes_out() {
    let mut frames = VideoFramesAwaitingOutput::default();
    let stopped_short = add_frame_showing(&mut frames, 0, 3, DecodeIntent::Output);
    let next = add_frame_showing(&mut frames, 33, 1, DecodeIntent::Output);
    assert!(frames.take(stopped_short).is_none());
    assert_eq!(frames.take(next).unwrap().timestamp, Duration::from_milliseconds(33));
    assert!(frames.take(stopped_short).is_none());
    assert_eq!(frames.size(), 0);
}

#[test]
fn every_picture_of_a_frame_decoded_for_reference_alone_is_skipped() {
    let mut frames = VideoFramesAwaitingOutput::default();
    let reference = add_frame_showing(&mut frames, 0, 2, DecodeIntent::Reference);
    assert!(frames.take(reference).is_none());
    assert_eq!(frames.take(reference).unwrap().intent, DecodeIntent::Reference);
}
