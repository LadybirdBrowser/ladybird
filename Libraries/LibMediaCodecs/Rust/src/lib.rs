/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod audio_discard_intervals;
#[cfg(all(feature = "platform-decoders", target_os = "macos"))]
pub mod audio_toolbox;
#[cfg(feature = "platform-decoders")]
pub mod decode_completion_queue;
#[cfg(feature = "platform-decoders")]
pub mod decoder_registrations;
#[cfg(all(feature = "platform-decoders", windows))]
pub mod direct3d12;
pub mod ffi;
pub mod ffmpeg;
#[cfg(all(feature = "platform-decoders", windows))]
pub mod gpu_device_failure;
#[cfg(all(feature = "platform-decoders", any(windows, target_os = "linux")))]
pub mod platform_features;
pub mod ready_outputs;
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::arithmetic_side_effects)]
pub mod test_support;
#[cfg(test)]
pub mod tests;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod vaapi;
pub mod video_bitstream_analysis;
#[cfg(all(
    feature = "platform-decoders",
    any(target_os = "macos", windows, target_os = "linux")
))]
pub mod video_surface_budget;
#[cfg(feature = "platform-decoders")]
pub mod video_surface_cache;
#[cfg(all(feature = "platform-decoders", target_os = "macos"))]
pub mod video_toolbox;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod vulkan;
#[cfg(all(feature = "platform-decoders", windows))]
pub mod windows_media_foundation;
