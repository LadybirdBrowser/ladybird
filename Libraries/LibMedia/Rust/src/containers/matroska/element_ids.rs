/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// RFC 8794 - Extensible Binary Meta Language
// https://datatracker.ietf.org/doc/html/rfc8794
pub const EBML_MASTER_ELEMENT_ID: u32 = 0x1A45DFA3;
pub const EBML_CRC32_ELEMENT_ID: u32 = 0xBF;
pub const EBML_VOID_ELEMENT_ID: u32 = 0xEC;

// Matroska elements' IDs and types are listed at this URL:
// https://www.matroska.org/technical/elements.html

// Segment
pub const SEGMENT_ELEMENT_ID: u32 = 0x18538067;

// EBML Header
pub const DOCTYPE_ELEMENT_ID: u32 = 0x4282;
pub const DOCTYPE_VERSION_ELEMENT_ID: u32 = 0x4287;

// SeekHead
pub const SEEK_HEAD_ELEMENT_ID: u32 = 0x114D9B74;
pub const SEEK_ELEMENT_ID: u32 = 0x4DBB;
pub const SEEK_ID_ELEMENT_ID: u32 = 0x53AB;
pub const SEEK_POSITION_ELEMENT_ID: u32 = 0x53AC;

// Segment Information
pub const SEGMENT_INFORMATION_ELEMENT_ID: u32 = 0x1549A966;
pub const TIMESTAMP_SCALE_ID: u32 = 0x2AD7B1;
pub const MUXING_APP_ID: u32 = 0x4D80;
pub const WRITING_APP_ID: u32 = 0x5741;
pub const DURATION_ID: u32 = 0x4489;

// Tracks
pub const TRACK_ELEMENT_ID: u32 = 0x1654AE6B;
pub const TRACK_ENTRY_ID: u32 = 0xAE;
pub const TRACK_NUMBER_ID: u32 = 0xD7;
pub const TRACK_UID_ID: u32 = 0x73C5;
pub const TRACK_TYPE_ID: u32 = 0x83;
pub const TRACK_FLAG_DEFAULT_ID: u32 = 0x88;
pub const TRACK_NAME_ID: u32 = 0x536E;
pub const TRACK_LANGUAGE_ID: u32 = 0x22B59C;
pub const TRACK_LANGUAGE_BCP_47_ID: u32 = 0x22B59D;
pub const TRACK_CODEC_ID: u32 = 0x86;
pub const TRACK_CODEC_PRIVATE_ID: u32 = 0x63A2;
pub const TRACK_CODEC_DELAY_ID: u32 = 0x56AA;
pub const TRACK_SEEK_PRE_ROLL_ID: u32 = 0x56BB;
pub const TRACK_TIMESTAMP_SCALE_ID: u32 = 0x23314F;
pub const TRACK_OFFSET_ID: u32 = 0x537F;
pub const TRACK_DEFAULT_DURATION_ID: u32 = 0x23E383;
pub const TRACK_VIDEO_ID: u32 = 0xE0;
pub const TRACK_AUDIO_ID: u32 = 0xE1;

// Video
pub const PIXEL_WIDTH_ID: u32 = 0xB0;
pub const ALPHA_MODE_ID: u32 = 0x53C0;
pub const PIXEL_HEIGHT_ID: u32 = 0xBA;
pub const COLOR_ENTRY_ID: u32 = 0x55B0;
pub const PRIMARIES_ID: u32 = 0x55BB;
pub const TRANSFER_CHARACTERISTICS_ID: u32 = 0x55BA;
pub const MATRIX_COEFFICIENTS_ID: u32 = 0x55B1;
pub const RANGE_ID: u32 = 0x55B9;
pub const BITS_PER_CHANNEL_ID: u32 = 0x55B2;
pub const MAX_CLL_ID: u32 = 0x55BC;
pub const MAX_FALL_ID: u32 = 0x55BD;
pub const MASTERING_METADATA_ID: u32 = 0x55D0;
pub const PRIMARY_R_CHROMATICITY_X_ID: u32 = 0x55D1;
pub const PRIMARY_R_CHROMATICITY_Y_ID: u32 = 0x55D2;
pub const PRIMARY_G_CHROMATICITY_X_ID: u32 = 0x55D3;
pub const PRIMARY_G_CHROMATICITY_Y_ID: u32 = 0x55D4;
pub const PRIMARY_B_CHROMATICITY_X_ID: u32 = 0x55D5;
pub const PRIMARY_B_CHROMATICITY_Y_ID: u32 = 0x55D6;
pub const WHITE_POINT_CHROMATICITY_X_ID: u32 = 0x55D7;
pub const WHITE_POINT_CHROMATICITY_Y_ID: u32 = 0x55D8;
pub const LUMINANCE_MAX_ID: u32 = 0x55D9;
pub const LUMINANCE_MIN_ID: u32 = 0x55DA;

// Audio
pub const CHANNELS_ID: u32 = 0x9F;
pub const SAMPLING_FREQUENCY_ID: u32 = 0xB5;
pub const OUTPUT_SAMPLING_FREQUENCY_ID: u32 = 0x78B5;
pub const BIT_DEPTH_ID: u32 = 0x6264;

// Clusters
pub const CLUSTER_ELEMENT_ID: u32 = 0x1F43B675;
pub const SIMPLE_BLOCK_ID: u32 = 0xA3;
pub const TIMESTAMP_ID: u32 = 0xE7;
pub const BLOCK_GROUP_ID: u32 = 0xA0;
pub const BLOCK_ID: u32 = 0xA1;
pub const BLOCK_DURATION_ID: u32 = 0x9B;
pub const REFERENCE_BLOCK_ID: u32 = 0xFB;
pub const BLOCK_ADDITIONS_ID: u32 = 0x75A1;
pub const BLOCK_MORE_ID: u32 = 0xA6;
pub const BLOCK_ADD_ID_ID: u32 = 0xEE;
pub const BLOCK_ADDITIONAL_ID: u32 = 0xA5;

// Cues
pub const CUES_ID: u32 = 0x1C53BB6B;
pub const CUE_POINT_ID: u32 = 0xBB;
pub const CUE_TIME_ID: u32 = 0xB3;
pub const CUE_TRACK_POSITIONS_ID: u32 = 0xB7;
pub const CUE_TRACK_ID: u32 = 0xF7;
pub const CUE_CLUSTER_POSITION_ID: u32 = 0xF1;
pub const CUE_RELATIVE_POSITION_ID: u32 = 0xF0;
pub const CUE_CODEC_STATE_ID: u32 = 0xEA;
pub const CUE_REFERENCE_ID: u32 = 0xDB;

// Chapters
pub const CHAPTERS_ELEMENT_ID: u32 = 0x1043A770;
