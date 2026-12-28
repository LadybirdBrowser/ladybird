/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Layout shared with the table generator. The low 16 bits hold the first
//! output unit. OR-ing entries tells us whether anything changes, whether
//! the result fits in one byte, and whether final sigma needs attention.
//! The top two bits count additional output units (at most two).

pub(super) const CHANGED: u32 = 1 << 16;
pub(super) const CAPITAL_SIGMA: u32 = 1 << 17;
pub(super) const CONTEXT_SHIFT: u32 = 18;
pub(super) const UNCASED: u32 = 1 << CONTEXT_SHIFT;
pub(super) const CASE_IGNORABLE: u32 = 2 << CONTEXT_SHIFT;
pub(super) const WIDE_SUFFIX: u32 = 1 << 20;
pub(super) const SUFFIX_SHIFT: u32 = 22;
pub(super) const EXTRA_SHIFT: u32 = 30;
