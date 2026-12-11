/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub const MAX_VIDEO_FRAME_DIMENSION: u32 = 32767;
pub const MAX_VIDEO_FRAME_AREA: u64 = 1u64 << 29;

pub const fn video_frame_exceeds_limits(width: u64, height: u64) -> bool {
    width > MAX_VIDEO_FRAME_DIMENSION as u64
        || height > MAX_VIDEO_FRAME_DIMENSION as u64
        || width.wrapping_mul(height) > MAX_VIDEO_FRAME_AREA
}

pub const KIB: usize = 1024;
pub const MIB: usize = 1024 * KIB;

pub const MAX_HELD_VIDEO_SURFACE_COUNT: u32 = 8;

pub const MAX_DECODED_AUDIO_BYTE_COUNT: usize = 512 * MIB;

// The most frames of a video track that one demux request returns.
pub const MAX_DEMUXED_VIDEO_FRAME_COUNT: usize = 1000;

pub const MAXIMUM_MEDIA_DATA_BYTES: u64 = 1 << 32;

pub const MAX_METADATA_STRING_SIZE: usize = 16 * KIB;
pub const MAX_CODEC_CONFIGURATION_SIZE: usize = 16 * MIB;
