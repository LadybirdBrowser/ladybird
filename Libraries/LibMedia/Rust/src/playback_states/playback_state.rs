/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum PlaybackState {
    Starting,
    Buffering,
    Playing,
    Paused,
    Suspended,
    Seeking,
    Ended,
    // Only RemotePlaybackManager enters this, until the server decides whether a seek goes ahead.
    BeginningSeek,
}

pub const fn playback_state_to_string(state: PlaybackState) -> &'static str {
    match state {
        PlaybackState::Starting => "Starting",
        PlaybackState::Buffering => "Buffering",
        PlaybackState::Playing => "Playing",
        PlaybackState::Paused => "Paused",
        PlaybackState::Suspended => "Suspended",
        PlaybackState::BeginningSeek => "BeginningSeek",
        PlaybackState::Seeking => "Seeking",
        PlaybackState::Ended => "Ended",
    }
}

impl fmt::Display for PlaybackState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(playback_state_to_string(*self))
    }
}
