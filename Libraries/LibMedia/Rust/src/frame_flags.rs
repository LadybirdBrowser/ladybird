/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Not};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(transparent)]
pub struct FrameFlags(u8);

#[allow(non_upper_case_globals)]
impl FrameFlags {
    pub const None: Self = Self(0);
    pub const Keyframe: Self = Self(1 << 0);
    // The frame's stream codes the alpha of its pictures beside them, which a frame carries as
    // CodedFrame::alpha_data().
    pub const AlphaIsCodedBesidePictures: Self = Self(1 << 1);

    pub const fn from_underlying(value: u8) -> Self {
        Self(value)
    }

    pub const fn to_underlying(self) -> u8 {
        self.0
    }
}

pub const fn has_flag(value: FrameFlags, flag: FrameFlags) -> bool {
    (value.0 & flag.0) == flag.0
}

impl BitOr for FrameFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for FrameFlags {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl BitAnd for FrameFlags {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl BitAndAssign for FrameFlags {
    fn bitand_assign(&mut self, other: Self) {
        self.0 &= other.0;
    }
}

impl BitXor for FrameFlags {
    type Output = Self;

    fn bitxor(self, other: Self) -> Self {
        Self(self.0 ^ other.0)
    }
}

impl BitXorAssign for FrameFlags {
    fn bitxor_assign(&mut self, other: Self) {
        self.0 ^= other.0;
    }
}

impl Not for FrameFlags {
    type Output = Self;

    fn not(self) -> Self {
        Self(!self.0)
    }
}
