/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

/// Laid out as HTML::CrossProcessId.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct CrossProcessId {
    pub namespace_id: u64,
    pub local_id: u64,
}
