/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod audio_discard_intervals;
#[cfg(target_os = "macos")]
pub mod audio_toolbox;
pub mod decoder_registrations;
pub mod ffi;
pub mod ffmpeg;
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::arithmetic_side_effects)]
pub mod test_support;
#[cfg(test)]
pub mod tests;
pub mod video_bitstream_analysis;
#[cfg(target_os = "macos")]
pub mod video_surface_budget;
#[cfg(target_os = "macos")]
pub mod video_toolbox;
#[cfg(windows)]
pub mod windows_media_foundation;
