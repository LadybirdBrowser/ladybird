/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_discard_intervals::tests::SAMPLE_RATE;
use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::frame_flags::FrameFlags;

#[test]
fn a_coded_frame_too_large_for_an_ffmpeg_packet_is_rejected() {
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(SAMPLE_RATE, ChannelMap::mono()),
        &[],
    )
    .unwrap();

    // A zeroed allocation this large is mapped on demand, and the decoder rejects the frame without reading it.
    let data = vec![0u8; i32::MAX as usize].into_boxed_slice();
    let coded_frame = CodedFrame::new(
        CodecID::S16LE,
        Duration::zero(),
        Duration::zero(),
        Duration::from_seconds(1),
        FrameFlags::Keyframe,
        data,
        None,
    );
    let result = decoder.receive_coded_data(&coded_frame);
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}
