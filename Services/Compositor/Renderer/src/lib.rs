/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod atlas;
mod blend;
mod blur;
mod clip;
mod color_space;
mod coverage;
pub mod device;
mod draw;
mod flatten;
mod frame;
mod geometry;
mod gpu;
mod gradient;
mod instance;
mod mipmap;
mod path;
mod pipelines;
mod renderer;
mod shadow;

pub use atlas::{Atlas, AtlasFormat, AtlasLocation, AtlasRegion, PageUsage};
pub use clip::{Clip, ClipElement, ClipMode, ClipShape};
pub use coverage::{Coverage, CoverageOp, CoverageQuad};
pub use draw::{
    BlendMode, Color, CornerRadii, CornerRadius, Draw, Filter, IntRect, Paint, Rect, RoundedRect, RoundedRectRing,
    TargetPart, Transform,
};
pub use frame::FrameCounters;
pub use gpu::checked_allocation;
pub use gradient::{
    ColorStop, Gradient, GradientDescription, GradientShape, HueInterpolation, Interpolation, InterpolationColorSpace,
    Spread,
};
pub use path::{
    AffineTransform, DEFAULT_MAX_LINES, DEFAULT_TOLERANCE, FillRefusal, FillRule, MAX_CLIP_SIZE,
    MAX_LINES_LEFT_OF_CLIP_PER_ROW, PathElement, PathRasterizer, Point,
};
pub use renderer::{
    EXTENDED_TEXTURE_FORMAT, ImageError, MemoryReport, PendingReadBack, ReadbackError, RenderStats, Renderer,
    TEXTURE_FORMAT, Texture,
};
pub use wgpu;
