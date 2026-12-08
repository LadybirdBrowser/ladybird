/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum TrackType {
    Video,
    Audio,
    Subtitles,
    Unknown,
}
