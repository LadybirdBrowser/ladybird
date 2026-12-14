/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod audio_discard_intervals;
mod ffmpeg_audio_normalization;
mod oversized_coded_frame;
mod presentation_timestamps;
#[cfg(target_os = "linux")]
mod system_ffmpeg;
mod vorbis_decode;
