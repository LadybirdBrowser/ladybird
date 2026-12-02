/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dictionaries of RTCEncodedVideoFrame that RTCEncodedAudioFrame shares,
//! https://w3c.github.io/webrtc-encoded-transform/#rtcencodedvideoframe

use ak::Utf16String;

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedframemetadata
#[derive(Clone, Default)]
pub(crate) struct RTCEncodedFrameMetadata {
    pub(crate) capture_time: Option<f64>,
    pub(crate) contributing_sources: Option<Vec<u32>>,
    pub(crate) mime_type: Option<Utf16String>,
    pub(crate) payload_type: Option<u8>,
    pub(crate) receive_time: Option<f64>,
    pub(crate) rtp_timestamp: Option<u32>,
    pub(crate) sender_capture_time_offset: Option<f64>,
    pub(crate) synchronization_source: Option<u32>,
}
