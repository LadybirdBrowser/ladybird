/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LibWebRTC: a thin Ladybird-shaped façade around the `webrtc` crate.

pub mod ipc;
#[cfg(feature = "test-tools")]
pub mod media;
pub mod peer;
mod retransmissions;
pub mod service;
#[cfg(feature = "test-tools")]
pub mod signal;
pub mod video;
pub mod video_sender;
mod vpx_payload_descriptors;

pub use webrtc;
