/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::direct3d12::d3d12_video_device::create_d3d12_video_device_for_testing;
use crate::platform_features::initialize_video_decoder_server_features;
use crate::tests::hardware_decode_test_harness::{
    HardwareDecodedFrame, expect_every_frame_across_a_size_change, expect_every_frame_exported, open_hardware_decoding,
    sample_count_of,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};

pub(super) fn create_process_device() -> bool {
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

fn create_media_foundation_decoder(
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    if !create_process_device() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No Direct3D 12 device can decode video",
        ));
    }
    Ok(Box::new(WindowsMediaFoundationVideoDecoder::try_create(
        codec_id,
        codec_initialization_data,
        Mode::Direct3D12,
    )?))
}

#[test]
fn h264_frames_are_shared() {
    expect_every_frame_exported(
        "Media Foundation",
        "./avc.mp4",
        CodecID::H264,
        create_media_foundation_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

// The in-box H.264 decoder has a fixed number of textures, and stalls for good once every one of them is held.
#[test]
fn h264_keeps_decoding_while_the_most_frames_the_budget_allows_are_held() {
    let Some(mut decoding) = open_hardware_decoding(
        "Media Foundation",
        "./avc.mp4",
        CodecID::H264,
        create_media_foundation_decoder,
    ) else {
        return;
    };

    let mut held_frames = Vec::new();
    let mut frame_count = 0;
    loop {
        let frame_result = decoding.next_frame();
        if frame_result
            .as_ref()
            .is_err_and(|error| error.category() == DecoderErrorCategory::TryAgain)
        {
            assert_eq!(held_frames.len(), VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT as usize);
            held_frames.remove(0);
            continue;
        }
        let frame = match frame_result {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        held_frames.push(frame);
        frame_count += 1;
    }
    assert_eq!(frame_count, sample_count_of("./avc.mp4"));
}

// Outputs beyond those that may wait stay in the transform, so the in-box decoder refuses the 16th input in a row that is
// given without any output being taken.
#[test]
fn h264_input_given_while_the_most_outputs_wait_is_decoded_once_they_are_taken() {
    let Some(mut decoding) = open_hardware_decoding(
        "Media Foundation",
        "./avc.mp4",
        CodecID::H264,
        create_media_foundation_decoder,
    ) else {
        return;
    };

    for _ in 0..15 {
        let sample = decoding.demuxed.next_sample();
        decoding
            .decoder
            .receive_coded_data(&sample, DecodeIntent::Output)
            .unwrap();
        decoding.given_sample_count += 1;
    }

    let mut frames = Vec::new();
    let error = decoding.decode_all(&mut frames);
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert_eq!(frames.len(), sample_count_of("./avc.mp4"));
}

#[test]
fn h265_without_a_configuration_record() {
    if !create_process_device() {
        return;
    }
    let Some(frame_count) =
        decode_without_a_configuration_record("./hevc_10bit.mp4", Mode::Direct3D12, Size::new(560, 320))
    else {
        return;
    };
    assert_eq!(frame_count, 30);
}

#[test]
fn h265_10_bit_frames_are_shared() {
    expect_every_frame_exported(
        "Media Foundation",
        "./hevc_10bit.mp4",
        CodecID::H265,
        create_media_foundation_decoder,
        10,
        DXGI_FORMAT_P010.0 as u32,
    );
}

#[test]
fn h264_stream_that_shrinks_below_the_texture_size_needs_another_decoder() {
    let Some(mut decoding) = open_hardware_decoding(
        "Media Foundation",
        "./h264_keyframe_resize.mkv",
        CodecID::H264,
        create_media_foundation_decoder,
    ) else {
        return;
    };

    let mut frames: Vec<HardwareDecodedFrame> = Vec::new();
    let error = decoding.decode_all(&mut frames);
    assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
    assert!(!frames.is_empty());
    for frame in &frames {
        assert_eq!(frame.size, Size::new(320, 240));
    }

    expect_every_frame_exported(
        "Media Foundation",
        "./avc.mp4",
        CodecID::H264,
        create_media_foundation_decoder,
        8,
        DXGI_FORMAT_NV12.0 as u32,
    );
}

#[test]
fn h265_size_change_keeps_reordered_frames() {
    expect_every_frame_across_a_size_change(
        "Media Foundation",
        "./h265_keyframe_resize.mkv",
        CodecID::H265,
        create_media_foundation_decoder,
        20,
        Size::new(320, 240),
        Size::new(256, 160),
    );
}

// The HEVC decoder decodes small pictures in software, and handing those out as textures leaves the device removed, so a
// stream that shrinks to them is refused before the transform sees them. The device is still usable afterwards.
#[test]
fn h265_stream_that_shrinks_below_the_texture_size_needs_another_decoder() {
    let Some(mut decoding) = open_hardware_decoding(
        "Media Foundation",
        "./hevc_shrink_below_texture_size.mkv",
        CodecID::H265,
        create_media_foundation_decoder,
    ) else {
        return;
    };

    let mut frames: Vec<HardwareDecodedFrame> = Vec::new();
    let error = decoding.decode_all(&mut frames);
    assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
    assert!(!frames.is_empty());
    for frame in &frames {
        assert_eq!(frame.size, Size::new(256, 256));
    }

    expect_every_frame_exported(
        "Media Foundation",
        "./hevc_10bit.mp4",
        CodecID::H265,
        create_media_foundation_decoder,
        10,
        DXGI_FORMAT_P010.0 as u32,
    );
}
