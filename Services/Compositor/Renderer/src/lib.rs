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
mod filter;
mod flatten;
mod frame;
mod gain_map;
mod geometry;
mod gpu;
mod gradient;
mod image;
mod instance;
mod mipmap;
mod path;
mod pipelines;
mod renderer;
mod shadow;
mod shadow_cache;
mod source_color;
mod video;

pub use atlas::{Atlas, AtlasFormat, AtlasLocation, AtlasRegion, PageUsage};
pub use blur::MAX_FILTER_SIGMA;
pub use clip::{Clip, ClipElement, ClipMode, ClipShape};
pub use coverage::{Coverage, CoverageOp, CoverageQuad};
pub use draw::{
    AlphaType, BackdropFilter, BackdropTexture, BlendMode, Color, CornerRadii, CornerRadius, Draw, Filter,
    FilteredTexture, IntRect, MaskKind, MaskPlacement, Paint, Pattern, Rect, RoundedRect, RoundedRectRing, Shadow,
    ShadowClip, ShadowShape, SourceConstraint, TargetPart, Tiling, Transform,
};
pub use filter::{ColorChannel, CropEdge, CssColorFunction, FilterGraph, FilterInput, FilterNode, css_color_matrix};
pub use frame::FrameCounters;
pub use gain_map::ImageGainMap;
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
pub use shadow::{
    MAX_SHADOW_REGION_TEXELS, ShadowCacheRequirements, effective_shadow_sigma, shadow_cache_requirements,
    shadow_sigma_in_pixels,
};
pub use shadow_cache::ShadowCacheCounters;
pub use source_color::{
    Chromaticities, ColorSpace, MAX_TABLE_SAMPLES, ParametricCurve, TransferFunction, srgb_to_xyz_d50, to_xyz_d50_of,
};
pub use video::{ChromaPosition, ChromaSiting, Plane, ToneMap, VideoFrame, VideoPlanes, YuvMatrix};
pub use wgpu;
