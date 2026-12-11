/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Shapes under positive scale and translation use target pixels so fills, rings and clips of the same shape share their
//! edge rounding.

use compositor_renderer::{IntRect as GpuIntRect, Rect};
use libgfx_rust::IntRect;

pub(super) fn to_gpu_float_rect(rect: IntRect) -> Rect {
    Rect::new(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32)
}

pub(super) fn to_gpu_int_rect(rect: IntRect) -> GpuIntRect {
    GpuIntRect::new(rect.x, rect.y, rect.width, rect.height)
}
