/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

/// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub(crate) enum VisibilityState {
    Visible,
    Hidden,
}

impl VisibilityState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
        }
    }
}
