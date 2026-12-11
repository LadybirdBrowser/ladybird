/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    pub rgba: bool,
    pub unpremultiplied: bool,
    pub opaque: bool,
}
