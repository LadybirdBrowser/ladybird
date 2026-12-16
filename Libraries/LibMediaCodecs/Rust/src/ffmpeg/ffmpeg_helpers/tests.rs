/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_helpers::send_coded_frame_through;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::frame_flags::FrameFlags;

#[test]
fn a_coded_frame_too_large_for_an_ffmpeg_packet_is_rejected() {
    // A zeroed allocation this large is mapped on demand, and the frame is rejected without being read.
    let data = vec![0u8; i32::MAX as usize].into_boxed_slice();
    let coded_frame = CodedFrame::new(
        CodecID::H264,
        Duration::zero(),
        Duration::zero(),
        Duration::from_seconds(1),
        FrameFlags::Keyframe,
        data,
        None,
    );
    let result = send_coded_frame_through(&coded_frame, 0, |_| panic!("The coded frame was sent to FFmpeg"));
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}
