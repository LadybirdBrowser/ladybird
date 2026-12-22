/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

mod callback_slot;
pub mod client;
mod connection;
mod encoded_audio_receiver;
mod event_loop;
pub mod ffi;
pub mod ipc_types;
pub mod live_audio_feed;
pub mod media_statistics;
pub mod promise;
pub mod remote_audio_encoder;
pub mod remote_live_audio_source;
pub mod remote_live_picture_source;
pub mod remote_live_source;
pub mod remote_media_stream;
pub mod remote_playback_manager;
pub mod remote_source_buffer;
pub mod remote_video_encoder;

// Coded bytes ride inline in messages, in pieces well under the transport's message size limit.
pub const MAX_CODED_BYTES_PER_MESSAGE: usize = 4 * 1024 * 1024;
