/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

pub mod audio_devices;
pub mod channel_map;
pub mod client_connection;
mod control_loop;
pub mod ipc_types;
pub mod limits;
pub mod null_playback_stream;
pub mod output_session;
pub mod playback_group_id;
pub mod playback_stream;
pub mod record_stream_failure;
pub mod remote_playback_stream;
pub mod sample_specification;
pub mod shared_audio_frame_ring;
#[cfg(all(test, cpp_audio_test_support, unix))]
mod shared_audio_frame_ring_tests;
#[cfg(all(any(test, feature = "test-support"), cpp_audio_test_support, unix))]
#[allow(clippy::arithmetic_side_effects)]
pub mod test_support;
