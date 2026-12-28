/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::audio_frames::demuxer::AudioFrameDemuxer;

pub mod frame_header;
pub mod stream_info;

pub type MP3Demuxer = AudioFrameDemuxer<frame_header::FrameHeader>;

#[cfg(test)]
mod tests;
