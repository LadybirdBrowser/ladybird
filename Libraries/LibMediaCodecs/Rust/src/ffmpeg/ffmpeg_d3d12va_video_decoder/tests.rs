/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::direct3d12::d3d12_video_device::create_d3d12_video_device_for_testing;
use crate::platform_features::initialize_video_decoder_server_features;
use crate::tests::hardware_decode_test_harness::{
    FailingDecodeStep, expect_a_corrupted_frame_to_be_reported_once,
    expect_a_corrupted_frame_to_come_out_in_decode_order, expect_an_inter_frame_size_change_to_need_another_decoder,
    expect_every_frame_across_a_size_change, expect_every_frame_exported,
    expect_the_high_dynamic_range_metadata_in_the_bitstream, open_video_track,
};
use crate::tests::skip_unless_decoders_are_required;
use libmedia_rust::gfx::Size;
use libmedia_rust::video_decoder::DecodeIntent;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

fn create_process_device() -> bool {
    if D3D12VideoDevice::the().is_some() {
        return true;
    }

    initialize_video_decoder_server_features(
        "d3d12_video,d3d12_video.media_foundation,d3d12_video.media_foundation.h264,d3d12_video.media_foundation.h265,\
         d3d12_video.bundled_ffmpeg,d3d12_video.bundled_ffmpeg.vp9,d3d12_video.bundled_ffmpeg.av1",
    );

    // Decodes on the adapter that the Compositor paints on.
    create_d3d12_video_device_for_testing()
}

fn create_d3d12va_decoder(
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    if !create_process_device() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No Direct3D 12 device can decode video",
        ));
    }
    crate::ffi::load_bundled_ffmpeg().unwrap();
    FFmpegD3D12VAVideoDecoder::try_create(codec_id, codec_initialization_data)
}

#[test]
fn vp9_frames_are_shared() {
    expect_every_frame_exported(
        "D3D12VA",
        "./vp9_in_webm.webm",
        CodecID::VP9,
        create_d3d12va_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

#[test]
fn av1_frames_are_shared() {
    expect_every_frame_exported(
        "D3D12VA",
        "./av1_in_webm.webm",
        CodecID::AV1,
        create_d3d12va_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

#[test]
fn vp9_frames_of_odd_size_are_shared() {
    expect_every_frame_exported(
        "D3D12VA",
        "./vp9_odd_size.webm",
        CodecID::VP9,
        create_d3d12va_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

#[test]
fn av1_frames_of_odd_size_are_shared() {
    expect_every_frame_exported(
        "D3D12VA",
        "./av1_odd_size.webm",
        CodecID::AV1,
        create_d3d12va_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

#[test]
fn vp9_keyframe_size_change_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "D3D12VA",
        "./vp9_resize.webm",
        CodecID::VP9,
        create_d3d12va_decoder,
        2,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn a_corrupted_vp9_frame_is_reported_once() {
    expect_a_corrupted_frame_to_be_reported_once("D3D12VA", create_d3d12va_decoder);
}

#[test]
fn a_vp9_frame_failing_as_it_is_sent_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order("D3D12VA", create_d3d12va_decoder, FailingDecodeStep::Sending);
}

#[test]
fn a_vp9_frame_failing_as_it_is_received_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order(
        "D3D12VA",
        create_d3d12va_decoder,
        FailingDecodeStep::Receiving,
    );
}

#[test]
fn vp9_inter_frame_size_change_needs_another_decoder() {
    expect_an_inter_frame_size_change_to_need_another_decoder("D3D12VA", create_d3d12va_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
#[test]
fn av1_sequence_with_larger_frames_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "D3D12VA",
        "./av1_sequence_size_increase.webm",
        CodecID::AV1,
        create_d3d12va_decoder,
        12,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    expect_the_high_dynamic_range_metadata_in_the_bitstream("D3D12VA", create_d3d12va_decoder);
}

#[test]
fn vp9_stream_too_small_to_decode_into_textures_is_refused_without_removing_the_device() {
    let mut demuxed = open_video_track("./buffered-ranges/late_start.webm");
    let first_sample = demuxed.next_sample();
    let codec_initialization_data = first_sample.new_codec_configuration().unwrap_or_default();
    let mut decoder = match create_d3d12va_decoder(CodecID::VP9, codec_initialization_data) {
        Ok(decoder) => decoder,
        Err(error) if error.category() == DecoderErrorCategory::NotImplemented => {
            skip_unless_decoders_are_required(format_args!("No D3D12VA decoder for VP9: {}", error.description()));
            return;
        }
        Err(error) => panic!("Could not create a D3D12VA decoder for VP9: {}", error.description()),
    };
    let error = decoder
        .receive_coded_data(&first_sample, DecodeIntent::Output)
        .unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
    drop(decoder);

    expect_every_frame_exported(
        "D3D12VA",
        "./vp9_in_webm.webm",
        CodecID::VP9,
        create_d3d12va_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}
