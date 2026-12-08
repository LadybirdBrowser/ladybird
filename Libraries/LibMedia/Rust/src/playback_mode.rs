/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum PlaybackMode {
    Default,
    // Media that plays as it is captured, such as a MediaStream. The clock runs in real time whether or not there is
    // data for it, and the playback rate is always 1.
    Live,
}
