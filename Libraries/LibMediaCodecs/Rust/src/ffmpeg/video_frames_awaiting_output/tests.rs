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
        frames.add(&frame, &bitstream_metadata, DecodeIntent::Output).unwrap()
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
