/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::ffmpeg::ffmpeg_decoder_shim::load_system_library;
use crate::platform_features::initialize_video_decoder_server_features;
use crate::tests::hardware_decode_test_harness::{
    FailingDecodeStep, VAAPI_AND_VULKAN_VIDEO_FEATURES, expect_a_corrupted_frame_to_be_reported_once,
    expect_a_corrupted_frame_to_come_out_in_decode_order, expect_an_inter_frame_size_change_to_need_another_decoder,
    expect_every_frame_across_a_size_change, expect_every_frame_exported, expect_scene_peaks_of_every_frame,
    expect_the_high_dynamic_range_metadata_in_the_bitstream,
};
use crate::tests::{HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS};
use crate::vaapi::vaapi_display::create_vaapi_display_for_testing;
use libmedia_rust::gfx::Size;

const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
const DRM_FORMAT_P010: u32 = u32::from_le_bytes(*b"P010");

fn create_process_display() -> bool {
    if VAAPIDisplay::the().is_some() {
        return true;
    }

    initialize_video_decoder_server_features(VAAPI_AND_VULKAN_VIDEO_FEATURES);
    load_system_library();

    create_vaapi_display_for_testing()
}

fn create_vaapi_decoder(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    crate::ffi::load_bundled_ffmpeg().unwrap();
    if !create_process_display() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No VA-API display can decode video",
        ));
    }
    FFmpegVAAPIVideoDecoder::try_create(codec_id, codec_initialization_data)
}

#[test]
fn vp9_frames_are_exported() {
    expect_every_frame_exported(
        "VA-API",
        "./vp9_in_webm.webm",
        CodecID::VP9,
        create_vaapi_decoder,
        8,
        DRM_FORMAT_NV12,
    );
}

#[test]
fn av1_frames_are_exported() {
    expect_every_frame_exported(
        "VA-API",
        "./av1_in_webm.webm",
        CodecID::AV1,
        create_vaapi_decoder,
        8,
        DRM_FORMAT_NV12,
    );
}

#[test]
fn h264_frames_are_exported() {
    expect_every_frame_exported(
        "VA-API",
        "./avc.mp4",
        CodecID::H264,
        create_vaapi_decoder,
        8,
        DRM_FORMAT_NV12,
    );
}

#[test]
fn h265_10_bit_frames_are_exported() {
    expect_every_frame_exported(
        "VA-API",
        "./hevc_10bit.mp4",
        CodecID::H265,
        create_vaapi_decoder,
        10,
        DRM_FORMAT_P010,
    );
}

#[test]
fn vp9_keyframe_size_change_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "VA-API",
        "./vp9_resize.webm",
        CodecID::VP9,
        create_vaapi_decoder,
        2,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn h264_size_change_keeps_reordered_frames() {
    expect_every_frame_across_a_size_change(
        "VA-API",
        "./h264_keyframe_resize.mkv",
        CodecID::H264,
        create_vaapi_decoder,
        20,
        Size::new(320, 240),
        Size::new(160, 120),
    );
}

#[test]
fn h265_size_change_keeps_reordered_frames() {
    expect_every_frame_across_a_size_change(
        "VA-API",
        "./h265_keyframe_resize.mkv",
        CodecID::H265,
        create_vaapi_decoder,
        20,
        Size::new(320, 240),
        Size::new(256, 160),
    );
}

#[test]
fn a_corrupted_vp9_frame_is_reported_once() {
    expect_a_corrupted_frame_to_be_reported_once("VA-API", create_vaapi_decoder);
}

#[test]
fn a_vp9_frame_failing_as_it_is_sent_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order("VA-API", create_vaapi_decoder, FailingDecodeStep::Sending);
}

#[test]
fn a_vp9_frame_failing_as_it_is_received_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order("VA-API", create_vaapi_decoder, FailingDecodeStep::Receiving);
}

#[test]
fn vp9_inter_frame_size_change_needs_another_decoder() {
    expect_an_inter_frame_size_change_to_need_another_decoder("VA-API", create_vaapi_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
#[test]
fn av1_sequence_with_larger_frames_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "VA-API",
        "./av1_sequence_size_increase.webm",
        CodecID::AV1,
        create_vaapi_decoder,
        12,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    expect_the_high_dynamic_range_metadata_in_the_bitstream("VA-API", create_vaapi_decoder);
}

#[test]
fn h265_frames_carry_their_own_hdr10_plus_scene_peaks() {
    expect_scene_peaks_of_every_frame(
        "VA-API",
        "./hevc_hdr10_plus_in_sei.mkv",
        &HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS,
        create_vaapi_decoder,
    );
}

#[test]
fn h265_frames_carry_their_own_dolby_vision_scene_peaks() {
    expect_scene_peaks_of_every_frame(
        "VA-API",
        "./hevc_dolby_vision_rpus.mkv",
        &HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS,
        create_vaapi_decoder,
    );
}
