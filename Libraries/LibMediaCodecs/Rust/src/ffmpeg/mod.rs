/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod ffmpeg_audio_decoder;
#[cfg(feature = "audio-encoder")]
pub mod ffmpeg_audio_encoder;
#[cfg(all(feature = "platform-decoders", windows))]
pub mod ffmpeg_d3d12va_video_decoder;
pub mod ffmpeg_decoder_shim;
#[cfg(all(feature = "platform-decoders", any(windows, target_os = "linux")))]
pub mod ffmpeg_hardware_decoder_shim;
#[cfg(all(feature = "platform-decoders", any(windows, target_os = "linux")))]
pub mod ffmpeg_hardware_video_decoder;
pub mod ffmpeg_helpers;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod ffmpeg_vaapi_video_decoder;
pub mod ffmpeg_video_decoder;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod ffmpeg_vulkan_video_decoder;
#[cfg(target_os = "linux")]
pub mod system_ffmpeg_decoders;
pub mod video_frames_awaiting_output;
