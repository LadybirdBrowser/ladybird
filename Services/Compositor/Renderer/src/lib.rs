/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod coverage;
pub mod device;
mod draw;
mod flatten;
mod frame;
mod gpu;
mod path;

pub use coverage::{Coverage, CoverageOp, CoverageQuad};
pub use draw::IntRect;
pub use path::{
    AffineTransform, DEFAULT_MAX_LINES, DEFAULT_TOLERANCE, FillRefusal, FillRule, MAX_CLIP_SIZE,
    MAX_LINES_LEFT_OF_CLIP_PER_ROW, PathElement, PathRasterizer, Point,
};
pub use wgpu;
