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
    expect_every_frame_across_a_size_change, expect_scene_peaks_of_every_frame,
    expect_the_high_dynamic_range_metadata_in_the_bitstream,
};
use crate::tests::{HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS};
use crate::vulkan::vulkan_video_device::create_vulkan_video_device_for_testing;
use libmedia_rust::gfx::Size;

fn create_process_device() -> bool {
    if VulkanVideoDevice::the().is_some() {
        return true;
    }

    initialize_video_decoder_server_features(VAAPI_AND_VULKAN_VIDEO_FEATURES);
    load_system_library();

    create_vulkan_video_device_for_testing()
}

fn create_vulkan_decoder(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    crate::ffi::load_bundled_ffmpeg().unwrap();
    if !create_process_device() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No Vulkan device can decode video",
        ));
    }
    FFmpegVulkanVideoDecoder::try_create(codec_id, codec_initialization_data)
}

#[test]
fn vp9_keyframe_size_change_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "Vulkan",
        "./vp9_resize.webm",
        CodecID::VP9,
        create_vulkan_decoder,
        2,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn h264_size_change_keeps_reordered_frames() {
    expect_every_frame_across_a_size_change(
        "Vulkan",
        "./h264_keyframe_resize.mkv",
        CodecID::H264,
        create_vulkan_decoder,
        20,
        Size::new(320, 240),
        Size::new(160, 120),
    );
}

#[test]
fn h265_size_change_keeps_reordered_frames() {
    expect_every_frame_across_a_size_change(
        "Vulkan",
        "./h265_keyframe_resize.mkv",
        CodecID::H265,
        create_vulkan_decoder,
        20,
        Size::new(320, 240),
        Size::new(256, 160),
    );
}

#[test]
fn a_corrupted_vp9_frame_is_reported_once() {
    expect_a_corrupted_frame_to_be_reported_once("Vulkan", create_vulkan_decoder);
}

#[test]
fn a_vp9_frame_failing_as_it_is_sent_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order("Vulkan", create_vulkan_decoder, FailingDecodeStep::Sending);
}

#[test]
fn a_vp9_frame_failing_as_it_is_received_comes_out_after_the_frames_before_it() {
    expect_a_corrupted_frame_to_come_out_in_decode_order("Vulkan", create_vulkan_decoder, FailingDecodeStep::Receiving);
}

#[test]
fn vp9_inter_frame_size_change_needs_another_decoder() {
    expect_an_inter_frame_size_change_to_need_another_decoder("Vulkan", create_vulkan_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
#[test]
fn av1_sequence_with_larger_frames_continues_in_a_new_codec_context() {
    expect_every_frame_across_a_size_change(
        "Vulkan",
        "./av1_sequence_size_increase.webm",
        CodecID::AV1,
        create_vulkan_decoder,
        12,
        Size::new(320, 240),
        Size::new(640, 480),
    );
}

#[test]
fn frames_carry_the_high_dynamic_range_metadata_in_their_bitstream() {
    expect_the_high_dynamic_range_metadata_in_the_bitstream("Vulkan", create_vulkan_decoder);
}

#[test]
fn h265_frames_carry_their_own_hdr10_plus_scene_peaks() {
    expect_scene_peaks_of_every_frame(
        "Vulkan",
        "./hevc_hdr10_plus_in_sei.mkv",
        &HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS,
        create_vulkan_decoder,
    );
}

#[test]
fn h265_frames_carry_their_own_dolby_vision_scene_peaks() {
    expect_scene_peaks_of_every_frame(
        "Vulkan",
        "./hevc_dolby_vision_rpus.mkv",
        &HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS,
        create_vulkan_decoder,
    );
}
