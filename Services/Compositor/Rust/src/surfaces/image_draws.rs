/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tiled surfaces share exact edges. Bilinear filtering can read neighboring border texels past a tile's source rect. Explicit
//! image source rects use strict sampling.

use crate::raster_host::FfiCanvasState;
use compositor_renderer::Transform;

pub fn scale_translate_transform(state: &FfiCanvasState) -> Transform {
    let mut transform = Transform::translation(state.translate_x, state.translate_y);
    transform.elements[0][0] = state.scale_x;
    transform.elements[1][1] = state.scale_y;
    transform
}
