/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Values below 128 are single ASCII output bytes, including mapped non-ASCII input.
pub const IGNORE: u8 = 128;
pub const DISALLOWED: u8 = 129;
pub const NORMALIZE: u8 = 130;
pub const VALID: u8 = 131;
pub const ADD_32: u8 = 132;
pub const MAP: u8 = 133;
pub const RTL: u8 = 134;
pub const SECOND: u8 = 135;
pub const ADD_1: u8 = 136;
pub const SPACING_MARK: u8 = 137;
pub const JOINER: u8 = 138;
pub const RTL_COMPOSED: u8 = 139;
pub const EXPAND: u8 = 140;
pub const STARTER: u8 = 141;
pub const TRAILING_MARK: u8 = 157;
pub const COMBINING: u8 = 158;
pub const MARK: u8 = 174;

// Unicode scalar values occupy 21 bits. A pair and its canonical
// composition fit in one word, with zero denoting an empty slot.
pub const SLOTS: usize = 2048;
pub const BITS: u32 = 21;
#[inline]
pub fn pair(a: char, b: char) -> u64 {
    (u64::from(a) << BITS) | u64::from(b)
}
#[inline]
pub fn slot(pair: u64) -> usize {
    (pair.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - SLOTS.ilog2())) as usize
}

// Properties needed for label validity after mapping (RFCs 5892 and 5893).
pub const FIRST: u16 = 1 << 0;
pub const LTR: u16 = 1 << 1;
pub const LAST_LTR: u16 = 1 << 2;
pub const LAST_RTL: u16 = 1 << 3;
pub const MIDDLE_LTR: u16 = 1 << 4;
pub const MIDDLE_RTL: u16 = 1 << 5;
pub const EUROPEAN: u16 = 1 << 6;
pub const ARABIC: u16 = 1 << 7;
pub const NONSPACING: u16 = 1 << 8;
pub const IS_MARK: u16 = 1 << 9;
pub const VIRAMA: u16 = 1 << 10;
pub const LEFT: u16 = 1 << 11;
pub const RIGHT: u16 = 1 << 12;
pub const TRANSPARENT: u16 = 1 << 13;
