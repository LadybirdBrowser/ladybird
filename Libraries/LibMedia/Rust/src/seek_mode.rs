/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum SeekMode {
    Accurate,
    ApproximateForSpeed,
    FastBefore,
    FastAfter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum SeekDecision {
    Seek,
    // Nothing is seekable, so the playback position stays where it is.
    Skip,
}

pub const fn seek_mode_to_string(seek_mode: SeekMode) -> &'static str {
    match seek_mode {
        SeekMode::Accurate => "Accurate",
        SeekMode::ApproximateForSpeed => "ApproximateForSpeed",
        SeekMode::FastBefore => "FastBefore",
        SeekMode::FastAfter => "FastAfter",
    }
}

impl fmt::Display for SeekMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(seek_mode_to_string(*self))
    }
}
