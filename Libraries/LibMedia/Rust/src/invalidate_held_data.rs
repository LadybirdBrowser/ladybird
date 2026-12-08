/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

// Whether a seek of a media pipeline node should ignore data it holds, as that data has been replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum InvalidateHeldData {
    No,
    Yes,
}
