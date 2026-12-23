/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod audio;
mod audio_encoder;
pub mod connection_from_client;
pub mod connection_from_controller;
#[cfg(all(test, cpp_media_libraries))]
mod core_event_loop_tests;
pub mod decode_audio_stream;
pub mod decoder_registrations;
pub mod decoders;
mod entry;
pub mod ipc_types;
mod live_audio_source;
pub mod live_demuxer;
mod live_picture_source;
pub mod live_playback_delay;
pub mod media_source_extensions;
pub mod media_support;
mod picture_feed;
pub mod playback_manager;
pub mod playback_session;
pub mod playback_states;
pub mod processors;
pub mod producers;
mod query_workers;
pub mod remote_video_decoder;
pub mod sinks;
#[cfg(test)]
pub mod tests;
mod thread_pool;
mod video_encoder;
pub mod video_presentation;
