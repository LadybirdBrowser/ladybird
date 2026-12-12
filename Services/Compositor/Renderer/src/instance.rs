/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The per-quad data that the shaders read, and how draws turn into it.

use crate::draw::{CornerRadii, Filter, IntRect, MaskKind, Rect, RoundedRect, Transform};
use crate::geometry::{Edges, Matrix3, apply, intersect, invert, multiply};
use crate::shadow::ClampedRoundedRect;
use bytemuck::{Pod, Zeroable};

/// The draw shaders reserve the last vertex attribute location for the u32 clip index.
pub(crate) const CLIP_LOCATION: u32 = 15;

const _: () = assert!(CLIP_LOCATION < wgpu::Limits::downlevel_webgl2_defaults().max_vertex_attributes);

/// The scissor rect is None where the scissor rect of the GPU is the one of the draw, which needs no cut then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Target {
    /// 2 / width and 2 / height of the space of the draws, which clip space spans, and the clip x and the clip y of target pixel (0, 0)
    pub(crate) pixel_to_clip: [f64; 2],
    pub(crate) clip_origin: [f64; 2],
    pub(crate) scissor: Option<Edges>,
    pub(crate) clip: u32,
}

impl Target {
    pub(crate) fn whole(size: (u32, u32)) -> Self {
        Self::of_space([0, 0, i64::from(size.0), i64::from(size.1)])
    }

    pub(crate) fn of_space(space: Edges) -> Self {
        let pixel_to_clip = [2.0 / (space[2] - space[0]) as f64, 2.0 / (space[3] - space[1]) as f64];
        Self {
            pixel_to_clip,
            clip_origin: [
                -1.0 - space[0] as f64 * pixel_to_clip[0],
                1.0 + space[1] as f64 * pixel_to_clip[1],
            ],
            scissor: None,
            clip: 0,
        }
    }

    #[inline(always)]
    pub(crate) fn clip_x(&self, x: f64) -> f64 {
        x * self.pixel_to_clip[0] + self.clip_origin[0]
    }

    #[inline(always)]
    pub(crate) fn clip_y(&self, y: f64) -> f64 {
        self.clip_origin[1] - y * self.pixel_to_clip[1]
    }
}

/// The cut instance and whether the GPU must apply its scissor rect.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fitted<T> {
    pub(crate) instance: T,
    pub(crate) needs_scissor: bool,
}

const RING_PART_COST: f32 = 32.0;

/// The largest translation, in target pixels, for which a cut edge cannot move across a pixel center.
const MAX_CUT_TRANSLATION: f64 = (1u64 << 19) as f64;

/// The vertex buffer must fit 16 attributes and a stride of 255 bytes on WebGL 2 class devices.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct Instance {
    /// Rows of the map from a local point (x, y, 1) to clip space (x, y, w).
    to_clip: [[f32; 3]; 3],
    /// Rows of the map from a target pixel to a homogeneous local point, or to source texels for texture draws.
    to_local: [[f32; 3]; 3],
    /// The quad to rasterize, as (left, top, right, bottom) in local space.
    quad: [f32; 4],
    /// Fills: the shape. Texture draws: the source rect in texels. As (left, top, right, bottom).
    rect: [f32; 4],
    /// Corner radii in the order top-left, top-right, bottom-right, bottom-left.
    radii_x: [f32; 4],
    radii_y: [f32; 4],
    /// Premultiplied RGBA. Texture draws multiply the texels by it, and fills with a gradient the gradient color.
    color: [f32; 4],
    flags: u32,
    draw_clip: u32,
}

const FILTERED_OR_ANTIALIASED: u32 = 1;
const LUMINANCE: u32 = 4;
/// In primitives.wgsl, the bits from `PAINT_SHIFT` up hold the first texel of the inner rounded rect plus 1.
const RING: u32 = 8;
/// In primitives.wgsl, the bits from `PAINT_SHIFT` up hold the first texel of the cached shadow's data.
const SHADOW: u32 = 16;

/// The paint bits hold 0 for the color of the instance, or the first texel of a gradient in the gradient texture plus 1.
pub(crate) const PAINT_SHIFT: u32 = 5;

/// The bits below this one hold the first texel of the pattern data plus 1. Keep this bit in sync with pattern.wgsl.
pub(crate) const PATTERN_PAINT: u32 = 1 << (31 - PAINT_SHIFT);

const _: () = assert!(PATTERN_PAINT == 0x400_0000);

/// The two bits hold 0 for a shape, or the quad kind plus 1. LCD and color masks use the mask kind with a separate flag.
const QUAD_SHIFT: u32 = 1;

const LCD_QUAD: u32 = 1;
const COLOR_QUAD: u32 = 8;

impl Instance {
    /// The attributes in field order. Their shader locations must match `InstanceInput` in primitives.wgsl.
    const ATTRIBUTES: [wgpu::VertexAttribute; 13] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x3,
        3 => Float32x3,
        4 => Float32x3,
        5 => Float32x3,
        6 => Float32x4,
        7 => Float32x4,
        8 => Float32x4,
        9 => Float32x4,
        10 => Float32x4,
        11 => Uint32,
        CLIP_LOCATION => Uint32,
    ];

    pub(crate) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &Self::ATTRIBUTES,
    };

    pub(crate) fn draw_clip(&self) -> u32 {
        self.draw_clip
    }

    pub(crate) fn set_draw_clip(&mut self, clip: u32) {
        self.draw_clip = clip;
    }

    pub(crate) fn has_pattern(&self) -> bool {
        self.flags & (RING | SHADOW) == 0 && (self.flags >> PAINT_SHIFT) & PATTERN_PAINT != 0
    }

    pub(crate) fn pixel_area(&self, target: &Target) -> f32 {
        let [x, y, w] = self.to_clip;
        if w != [0.0, 0.0, 1.0] {
            return f32::INFINITY;
        }
        let quad = self.quad;
        let clip_area = (quad[2] - quad[0]) * (quad[3] - quad[1]) * (x[0] * y[1] - x[1] * y[0]);
        let [scale_x, scale_y] = target.pixel_to_clip;
        clip_area.abs() / (scale_x * scale_y) as f32
    }

    /// The move stays far below 2^23, where adding it to a pixel position is exact.
    pub(crate) fn copies_texels(&self) -> bool {
        let [x, y, w] = self.to_local;
        let whole_move = |value: f32| value.fract() == 0.0 && value.abs() < 4_194_304.0;
        x[0] == 1.0
            && x[1] == 0.0
            && whole_move(x[2])
            && y[0] == 0.0
            && y[1] == 1.0
            && whole_move(y[2])
            && w == [0.0, 0.0, 1.0]
            && self.color == [1.0; 4]
            && self.flags == 0
    }

    pub(crate) fn with_white_color(mut self) -> Self {
        self.color = [1.0; 4];
        if self.flags & (RING | SHADOW) == 0 {
            self.flags &= (1 << PAINT_SHIFT) - 1;
        }
        self
    }

    /// The ring bit of a shadow quad tells the shader to read its alpha columns.
    pub(crate) fn with_shadow(mut self, data: u32, coverage: bool) -> Self {
        self.flags = SHADOW | data << PAINT_SHIFT | if coverage { RING } else { 0 };
        self
    }

    /// The same draw over the quad `edges` in local space, which must lie inside its quad.
    pub(crate) fn with_quad(mut self, edges: [f32; 4]) -> Self {
        self.quad = edges;
        self
    }

    /// The same texture draw, which applies the chain of color operations that starts at texel `first` of the data
    /// texture to its texels, see colors.wgsl: the bits from `PAINT_SHIFT` up hold `first` plus 1.
    pub(crate) fn with_colors(mut self, first: u32) -> Self {
        self.flags |= (first + 1) << PAINT_SHIFT;
        self
    }

    /// The same texture draw of `source`, with its texels multiplied by the texels of `mask_source` of a mask texture
    /// at the same place. Returns None if the mask source is empty or not finite.
    pub(crate) fn with_mask(mut self, source: Rect, mask_source: Rect, kind: MaskKind) -> Option<Self> {
        if mask_source.is_empty_or_invalid() {
            return None;
        }
        let scale_x = f64::from(mask_source.width) / f64::from(source.width);
        let scale_y = f64::from(mask_source.height) / f64::from(source.height);
        self.radii_x = [
            scale_x,
            scale_y,
            f64::from(mask_source.x) - f64::from(source.x) * scale_x,
            f64::from(mask_source.y) - f64::from(source.y) * scale_y,
        ]
        .map(|value| value as f32);
        self.radii_y = mask_source.edges();
        if kind == MaskKind::Luminance {
            self.flags |= LUMINANCE;
        }
        Some(self)
    }
}

const _: () = {
    let limits = wgpu::Limits::downlevel_webgl2_defaults();
    assert!(Instance::ATTRIBUTES[12].offset == std::mem::offset_of!(Instance, draw_clip) as u64);
    assert!(size_of::<Instance>() == std::mem::offset_of!(Instance, draw_clip) + size_of::<u32>());
    assert!(size_of::<Instance>() as u32 <= limits.max_vertex_buffer_array_stride);
    assert!(Instance::ATTRIBUTES.len() as u32 - 1 <= CLIP_LOCATION);
    assert!(11 <= limits.max_inter_stage_shader_variables);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum QuadKind {
    Solid = 0,
    /// The coverage of pixel (x + i, y + j) is byte (source + i) * 4 + j of the alpha texture.
    AlphaColumns = 1,
    /// source_x is the low and source_y the high 16 bits of the source
    Mask = 2,
    LcdMask = 3,
    /// The premultiplied texel of the color atlas times the alpha of the color.
    ColorMask = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct QuadInstance {
    /// The quad in clip space, as (left, top, right, bottom).
    clip_rect: [f32; 4],
    origin: [i32; 2],
    source: u32,
    kind: u32,
    color: [f32; 4],
    draw_clip: u32,
}

impl QuadInstance {
    /// The attributes in field order. Their shader locations must match `QuadInput` in quads.wgsl.
    const ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
        0 => Float32x4,
        1 => Sint32x2,
        2 => Uint32,
        3 => Uint32,
        4 => Float32x4,
        CLIP_LOCATION => Uint32,
    ];

    pub(crate) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &Self::ATTRIBUTES,
    };

    /// `rect` is in target pixels. `inside` tells that `rect` lies inside the scissor rect, where the quad needs no cut.
    #[inline(always)]
    pub(crate) fn new(
        rect: IntRect,
        kind: QuadKind,
        source: u32,
        color: [f32; 4],
        paint: u32,
        target: &Target,
        inside: bool,
    ) -> Option<Self> {
        let drawn = cut_quad(rect, target, inside)?;
        let clip_x = |x: i64| target.clip_x(x as f64) as f32;
        let clip_y = |y: i64| target.clip_y(y as f64) as f32;
        Some(Self {
            clip_rect: [clip_x(drawn[0]), clip_y(drawn[1]), clip_x(drawn[2]), clip_y(drawn[3])],
            origin: [rect.x, rect.y],
            source,
            kind: kind as u32 | paint << PAINT_SHIFT,
            color,
            draw_clip: target.clip,
        })
    }

    pub(crate) fn set_draw_clip(&mut self, clip: u32) {
        self.draw_clip = clip;
    }

    pub(crate) fn pixel_area(&self, target: &Target) -> f32 {
        let [left, top, right, bottom] = self.clip_rect;
        let [scale_x, scale_y] = target.pixel_to_clip;
        ((right - left) * (top - bottom)).abs() / (scale_x * scale_y) as f32
    }
}

const _: () = {
    let limits = wgpu::Limits::downlevel_webgl2_defaults();
    assert!(QuadInstance::ATTRIBUTES[5].offset == std::mem::offset_of!(QuadInstance, draw_clip) as u64);
    assert!(size_of::<QuadInstance>() == std::mem::offset_of!(QuadInstance, draw_clip) + size_of::<u32>());
    assert!(size_of::<QuadInstance>() as u32 <= limits.max_vertex_buffer_array_stride);
    assert!(QuadInstance::ATTRIBUTES.len() as u32 - 1 <= CLIP_LOCATION);
    assert!(5 <= limits.max_inter_stage_shader_variables);
};

/// The smallest and the largest length in target pixels that the transform gives a local unit, in any direction, or
/// None for a transform with perspective or without area.
pub(crate) fn singular_values(transform: &Transform) -> Option<(f64, f64)> {
    let m = transform.elements.map(|row| row.map(f64::from));
    if !transform.is_affine() {
        return None;
    }
    let (a, b, c, d) = (m[0][0], m[1][0], m[0][1], m[1][1]);
    if b == 0.0 && c == 0.0 {
        let (smallest, largest) = (a.abs().min(d.abs()), a.abs().max(d.abs()));
        return (smallest > 0.0 && largest.is_finite()).then_some((smallest, largest));
    }
    let sum = a * a + b * b + c * c + d * d;
    let determinant = a * d - b * c;
    let spread = (sum * sum - 4.0 * determinant * determinant).max(0.0).sqrt();
    let (smallest, largest) = (((sum - spread) * 0.5).sqrt(), ((sum + spread) * 0.5).sqrt());
    (smallest > 0.0 && largest.is_finite()).then_some((smallest, largest))
}

/// A power of two, so that a move by whole steps keeps the bits of the coordinates.
const LOCAL_ORIGIN_STEP: f64 = 1024.0;

/// The shaders compute in f32, so a shape far from the origin of the caller would get other values than the same shape near it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LocalOrigin {
    x: f32,
    y: f32,
}

impl LocalOrigin {
    pub(crate) const ZERO: Self = Self { x: 0.0, y: 0.0 };

    /// The origin is a multiple of `LOCAL_ORIGIN_STEP` near the closest edge. It is zero where moving it could overflow the transform.
    #[inline]
    pub(crate) fn of(rect: Rect, transform: &Transform) -> Self {
        const HALF_STEP: f32 = (LOCAL_ORIGIN_STEP / 2.0) as f32;
        if rect.x.abs() < HALF_STEP && rect.y.abs() < HALF_STEP {
            return Self::ZERO;
        }
        Self::in_steps(rect, transform)
    }

    #[inline(never)]
    fn in_steps(rect: Rect, transform: &Transform) -> Self {
        let origin = Self {
            x: Self::step_toward(rect.x, rect.width),
            y: Self::step_toward(rect.y, rect.height),
        };
        if origin.is_zero() || !Self::can_move(transform) {
            return Self::ZERO;
        }
        origin
    }

    #[inline(always)]
    fn step_toward(low: f32, size: f32) -> f32 {
        let high = low + size;
        let low_or_zero = if low > 0.0 { low } else { 0.0 };
        Self::step_near(if high < low_or_zero { high } else { low_or_zero })
    }

    #[inline(always)]
    fn step_near(edge: f32) -> f32 {
        // Below 2^22, the sum of a value and 1.5 * 2^23 rounds it to a whole number, and the difference is exact.
        const ROUND: f32 = 12_582_912.0;
        const LIMIT: f32 = 4_294_967_296.0;
        const STEP: f32 = LOCAL_ORIGIN_STEP as f32;
        if edge.abs() < LIMIT {
            ((edge * (1.0 / STEP) + ROUND) - ROUND) * STEP
        } else {
            0.0
        }
    }

    /// The bounds on the origin and transform keep a finite translation within f32 range after moving it.
    #[inline(always)]
    fn can_move(transform: &Transform) -> bool {
        const LIMIT: f32 = (1u128 << 64) as f32;
        let sum: f32 = transform.elements.iter().map(|row| row[0].abs() + row[1].abs()).sum();
        sum < LIMIT
    }

    #[inline]
    fn is_zero(self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }

    /// The transform from this local space: the transform times a translation by the origin, in f64.
    #[inline]
    pub(crate) fn transform(self, transform: &Transform) -> Transform {
        if self.is_zero() {
            return *transform;
        }
        self.moved_transform(transform)
    }

    #[inline(never)]
    fn moved_transform(self, transform: &Transform) -> Transform {
        let (x, y) = (f64::from(self.x), f64::from(self.y));
        let mut moved = *transform;
        for (row, elements) in transform.elements.iter().enumerate() {
            let m = elements.map(f64::from);
            moved.elements[row][3] = (m[0] * x + m[1] * y + m[3]) as f32;
        }
        moved
    }

    #[inline]
    pub(crate) fn rect(self, rect: Rect) -> Rect {
        if self.is_zero() {
            return rect;
        }
        Rect::new(rect.x - self.x, rect.y - self.y, rect.width, rect.height)
    }

    pub(crate) fn unmoved(self, rect: Rect) -> Rect {
        Self { x: -self.x, y: -self.y }.rect(rect)
    }

    #[inline]
    pub(crate) fn rounded(self, rounded: RoundedRect) -> RoundedRect {
        RoundedRect {
            rect: self.rect(rounded.rect),
            radii: rounded.radii,
        }
    }

    /// The rows of an affine map of points (x, y, 1) of the local space of the caller, as the same map of the points of
    /// this local space.
    pub(crate) fn rows<const N: usize>(self, rows: [[f64; 3]; N]) -> [[f64; 3]; N] {
        if self.is_zero() {
            return rows;
        }
        let (x, y) = (f64::from(self.x), f64::from(self.y));
        rows.map(|[a, b, c]| [a, b, a * x + b * y + c])
    }

    pub(crate) fn key(self) -> u64 {
        u64::from(self.x.to_bits()) << 32 | u64::from(self.y.to_bits())
    }
}

/// The 2D projective map that a 4x4 transform applies to points with z = 0.
pub(crate) struct Projection {
    pub(crate) local_to_target: Matrix3,
    pub(crate) target_to_local: Matrix3,
}

impl Projection {
    pub(crate) fn new(transform: &Transform) -> Option<Self> {
        let m = transform.elements.map(|row| row.map(f64::from));
        let local_to_target = [
            [m[0][0], m[0][1], m[0][3]],
            [m[1][0], m[1][1], m[1][3]],
            [m[3][0], m[3][1], m[3][3]],
        ];
        let target_to_local = invert(&local_to_target)?;
        Some(Self {
            local_to_target,
            target_to_local,
        })
    }

    pub(crate) fn to_clip(&self, target: &Target) -> [[f32; 3]; 3] {
        let [x, y, w] = self.local_to_target;
        let [scale_x, scale_y] = target.pixel_to_clip;
        let [origin_x, origin_y] = target.clip_origin;
        let clip_x: [f64; 3] = std::array::from_fn(|i| scale_x * x[i] + origin_x * w[i]);
        let clip_y: [f64; 3] = std::array::from_fn(|i| origin_y * w[i] - scale_y * y[i]);
        rows_to_f32(&[clip_x, clip_y, w])
    }

    /// Moves the edges out by at least one target pixel, in local units. Returns None if no corner is in front of the viewer.
    pub(crate) fn antialias_quad(&self, edges: [f32; 4]) -> Option<[f32; 4]> {
        let h = &self.local_to_target;
        let mut outset: Option<(f64, f64)> = None;
        for (x, y) in [(0, 1), (2, 1), (2, 3), (0, 3)] {
            let local = [f64::from(edges[x]), f64::from(edges[y]), 1.0];
            let [target_x, target_y, w] = apply(h, local);
            if w.is_nan() || w <= 1e-9 {
                continue;
            }
            let w2 = w * w;
            let a = (h[0][0] * w - target_x * h[2][0]) / w2;
            let b = (h[0][1] * w - target_x * h[2][1]) / w2;
            let c = (h[1][0] * w - target_y * h[2][0]) / w2;
            let d = (h[1][1] * w - target_y * h[2][1]) / w2;
            let determinant = (a * d - b * c).abs();
            // The length of a row is the number of local units that one target pixel spans across the edges of that axis.
            let units_x = (d * d + b * b).sqrt() / determinant;
            let units_y = (c * c + a * a).sqrt() / determinant;
            if !(units_x.is_finite() && units_y.is_finite()) {
                continue;
            }
            let (max_x, max_y) = outset.unwrap_or((0.0, 0.0));
            outset = Some((max_x.max(units_x), max_y.max(units_y)));
        }
        let (x, y) = outset.map(|(x, y)| (x as f32, y as f32))?;
        Some([edges[0] - x, edges[1] - y, edges[2] + x, edges[3] + y])
    }

    #[inline]
    fn instance(
        &self,
        target: &Target,
        (quad, rect): ([f32; 4], [f32; 4]),
        (radii_x, radii_y): ([f32; 4], [f32; 4]),
        color: [f32; 4],
        flags: u32,
    ) -> Instance {
        Instance {
            to_clip: self.to_clip(target),
            to_local: rows_to_f32(&self.target_to_local),
            quad,
            rect,
            radii_x,
            radii_y,
            color,
            flags,
            draw_clip: target.clip,
        }
    }

    fn cut_parts<const N: usize>(
        &self,
        target: &Target,
        quads: impl IntoIterator<Item = ([f32; 4], Instance)>,
    ) -> [Option<Fitted<Instance>>; N] {
        let mut parts = [None; N];
        for (part, (quad, instance)) in parts.iter_mut().zip(quads) {
            if quad[0] < quad[2] && quad[1] < quad[3] {
                *part = self.cut(quad, target).map(|(quad, needs_scissor)| Fitted {
                    instance: Instance { quad, ..instance },
                    needs_scissor,
                });
            }
        }
        parts
    }

    /// The rect of whole target pixels that holds a rect in local space, as (left, top, right, bottom), under a
    /// transform that only scales and translates. None for other transforms, or for edges far outside any target.
    fn target_bounds(&self, rect: [f32; 4]) -> Option<Edges> {
        let [x, y, w] = &self.local_to_target;
        if x[1] != 0.0 || y[0] != 0.0 || w[0] != 0.0 || w[1] != 0.0 || w[2] != 1.0 {
            return None;
        }
        let (x0, x1) = (x[0] * f64::from(rect[0]) + x[2], x[0] * f64::from(rect[2]) + x[2]);
        let (y0, y1) = (y[1] * f64::from(rect[1]) + y[2], y[1] * f64::from(rect[3]) + y[2]);
        let bounds = [
            floor(x0.min(x1)),
            floor(y0.min(y1)),
            -floor(-x0.max(x1)),
            -floor(-y0.max(y1)),
        ];
        bounds
            .iter()
            .all(|edge| edge.abs() < 1e9)
            .then(|| bounds.map(|edge| edge as i64))
    }

    /// Maps a rect of target pixels into local space, under a transform that only scales and translates, and cuts it to
    /// `quad`. Returns None for other transforms, or if nothing is left.
    fn local_hole(&self, hole: Edges, quad: [f32; 4]) -> Option<[f32; 4]> {
        let [x, y, w] = &self.local_to_target;
        let empty = hole[0] >= hole[2] || hole[1] >= hole[3];
        if empty || x[1] != 0.0 || y[0] != 0.0 || w[0] != 0.0 || w[1] != 0.0 || w[2] != 1.0 {
            return None;
        }
        let local_x = |edge: i64| ((edge as f64 - x[2]) / x[0]) as f32;
        let local_y = |edge: i64| ((edge as f64 - y[2]) / y[1]) as f32;
        let (left, right) = (local_x(hole[0]), local_x(hole[2]));
        let (top, bottom) = (local_y(hole[1]), local_y(hole[3]));
        let local = [
            left.min(right).max(quad[0]),
            top.min(bottom).max(quad[1]),
            left.max(right).min(quad[2]),
            top.max(bottom).min(quad[3]),
        ];
        (local[0] < local[2] && local[1] < local[3]).then_some(local)
    }

    /// A non-antialiased edge rounds down after adding half a pixel. A pixel center on an edge counts at the right and bottom.
    #[inline(always)]
    pub(crate) fn snapped(&self, quad: [f32; 4]) -> [f32; 4] {
        let [x, y, w] = &self.local_to_target;
        if x[1] != 0.0 || y[0] != 0.0 || w[0] != 0.0 || w[1] != 0.0 || w[2] != 1.0 {
            return quad;
        }
        let moves_by_whole_pixels =
            x[0] == 1.0 && y[1] == 1.0 && nearest_whole(x[2]) == x[2] && nearest_whole(y[2]) == y[2];
        // As nearest_whole(), for the 24 bits of an f32. The sign plays no role in the test.
        let is_whole = |edge: f32| (edge.abs() + 8_388_608.0) - 8_388_608.0 == edge.abs();
        if moves_by_whole_pixels && is_whole(quad[0]) && is_whole(quad[1]) && is_whole(quad[2]) && is_whole(quad[3]) {
            return quad;
        }
        let snap = |local: f32, scale: f64, offset: f64| {
            let target = floor(scale * f64::from(local) + offset + 0.5);
            ((target - offset) / scale) as f32
        };
        [
            snap(quad[0], x[0], x[2]),
            snap(quad[1], y[1], y[2]),
            snap(quad[2], x[0], x[2]),
            snap(quad[3], y[1], y[2]),
        ]
    }

    /// Cuts local edges when the transform only scales and translates. Returns None if the quad has no pixel inside the scissor rect.
    #[inline]
    pub(crate) fn cut(&self, quad: [f32; 4], target: &Target) -> Option<([f32; 4], bool)> {
        match target.scissor {
            None => Some((quad, false)),
            Some(scissor) => self.cut_to(quad, scissor),
        }
    }

    fn cut_to(&self, quad: [f32; 4], scissor: Edges) -> Option<([f32; 4], bool)> {
        let [x, y, w] = &self.local_to_target;
        let scissor = scissor.map(|edge| edge as f64);
        if x[1] != 0.0 || y[0] != 0.0 || w[0] != 0.0 || w[1] != 0.0 {
            return self.check_inside(quad, scissor);
        }
        let (scale, offset) = if w[2] == 1.0 {
            ([x[0], y[1]], [x[2], y[2]])
        } else {
            ([x[0] / w[2], y[1] / w[2]], [x[2] / w[2], y[2] / w[2]])
        };
        let to_target = |axis: usize, local: f32| scale[axis] * f64::from(local) + offset[axis];
        let (left, right) = (to_target(0, quad[0]), to_target(0, quad[2]));
        let (top, bottom) = (to_target(1, quad[1]), to_target(1, quad[3]));
        let target_quad = [left.min(right), top.min(bottom), left.max(right), top.max(bottom)];
        if !(target_quad[2] > scissor[0]
            && target_quad[0] < scissor[2]
            && target_quad[3] > scissor[1]
            && target_quad[1] < scissor[3])
        {
            return None;
        }
        let reaches_past = [
            target_quad[0] < scissor[0],
            target_quad[1] < scissor[1],
            target_quad[2] > scissor[2],
            target_quad[3] > scissor[3],
        ];
        if !reaches_past.contains(&true) {
            return Some((quad, false));
        }
        if !(offset[0].abs() < MAX_CUT_TRANSLATION && offset[1].abs() < MAX_CUT_TRANSLATION) {
            return Some((quad, true));
        }
        let mut cut = quad;
        for (index, past) in reaches_past.into_iter().enumerate() {
            if past {
                let axis = index % 2;
                // With a negative scale, the low edge in the target is the high edge in local space.
                let low_edge_in_target = index < 2;
                let edge = if (scale[axis] > 0.0) == low_edge_in_target {
                    axis
                } else {
                    axis + 2
                };
                cut[edge] = ((scissor[index] - offset[axis]) / scale[axis]) as f32;
            }
        }
        Some((cut, false))
    }

    fn check_inside(&self, quad: [f32; 4], scissor: [f64; 4]) -> Option<([f32; 4], bool)> {
        let [left, top, right, bottom] = quad.map(f64::from);
        let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for (x, y) in [(left, top), (right, top), (right, bottom), (left, bottom)] {
            let [target_x, target_y, w] = apply(&self.local_to_target, [x, y, 1.0]);
            // Part of the quad is behind the viewer, where the bounds of the corners do not hold.
            if w.is_nan() || w <= 1e-9 {
                return Some((quad, true));
            }
            bounds = [
                bounds[0].min(target_x / w),
                bounds[1].min(target_y / w),
                bounds[2].max(target_x / w),
                bounds[3].max(target_y / w),
            ];
        }
        if !bounds.iter().all(|value| value.is_finite()) {
            return Some((quad, true));
        }
        if bounds[2] <= scissor[0] || bounds[0] >= scissor[2] || bounds[3] <= scissor[1] || bounds[1] >= scissor[3] {
            return None;
        }
        let inside =
            bounds[0] >= scissor[0] && bounds[1] >= scissor[1] && bounds[2] <= scissor[2] && bounds[3] <= scissor[3];
        Some((quad, !inside))
    }
}

fn antialiased(rect: Rect, transform: &Transform) -> Option<(Projection, [f32; 4])> {
    if rect.is_empty_or_invalid() {
        return None;
    }
    let projection = Projection::new(transform)?;
    let quad = projection.antialias_quad(rect.edges())?;
    Some((projection, quad))
}

/// `radii` must be clamped already.
pub(crate) fn fill(
    rect: Rect,
    radii: Option<([f32; 4], [f32; 4])>,
    transform: &Transform,
    color: [f32; 4],
    paint: u32,
    antialias: bool,
    target: &Target,
) -> Option<Fitted<Instance>> {
    if rect.is_empty_or_invalid() {
        return None;
    }
    let projection = Projection::new(transform)?;
    let edges = rect.edges();
    let quad = if antialias {
        projection.antialias_quad(edges)?
    } else {
        projection.snapped(edges)
    };
    let (quad, needs_scissor) = projection.cut(quad, target)?;
    let antialias_flag = if antialias { FILTERED_OR_ANTIALIASED } else { 0 };
    let flags = antialias_flag | paint << PAINT_SHIFT;
    let instance = projection.instance(target, (quad, edges), radii.unwrap_or_default(), color, flags);
    Some(Fitted {
        instance,
        needs_scissor,
    })
}

/// A shadow outside its clip draws nothing at the pixels that the clip covers fully. Past the fringe the clip leaves each pixel whole.
pub(crate) fn shadow(
    quad: [f32; 4],
    (clip, holes): (Option<ClampedRoundedRect>, Option<[Edges; 2]>),
    (transform, target_quad): (&Transform, bool),
    color: [f32; 4],
    data: u32,
    target: &Target,
) -> [Option<Fitted<Instance>>; 12] {
    let Some(projection) = Projection::new(transform) else {
        return [None; 12];
    };
    let (rect, (radii_x, radii_y)) = clip.map_or(([0.0; 4], ([0.0; 4], [0.0; 4])), |(rect, radii)| {
        (rect.edges(), radii.unwrap_or_default())
    });
    let flags = SHADOW | data << PAINT_SHIFT | if clip.is_some() { FILTERED_OR_ANTIALIASED } else { 0 };
    if target_quad {
        let pixels = Projection::new(&Transform::IDENTITY).unwrap();
        let mut instance = pixels.instance(target, (quad, rect), (radii_x, radii_y), color, flags);
        instance.to_local = rows_to_f32(&projection.target_to_local);
        return pixels.cut_parts(target, [(quad, instance)]);
    }
    let instance = projection.instance(target, (quad, rect), (radii_x, radii_y), color, flags);
    let empty = [0.0; 4];
    let near = holes
        .and_then(|_| projection.target_bounds(rect))
        .map(|bounds| [bounds[0] - 1, bounds[1] - 1, bounds[2] + 1, bounds[3] + 1]);
    let (near, far) = match near.map(|near| projection.local_hole(near, quad)) {
        Some(Some(near)) => (
            near,
            [
                [quad[0], quad[1], quad[2], near[1]],
                [quad[0], near[3], quad[2], quad[3]],
                [quad[0], near[1], near[0], near[3]],
                [near[2], near[1], quad[2], near[3]],
            ],
        ),
        Some(None) => (empty, [quad, empty, empty, empty]),
        None => (quad, [empty; 4]),
    };
    let far_instance = Instance {
        flags: instance.flags & !FILTERED_OR_ANTIALIASED,
        ..instance
    };
    let quads = parts_around(&projection, near, holes)
        .into_iter()
        .map(|quad| (quad, instance))
        .chain(far.into_iter().map(|quad| (quad, far_instance)));
    projection.cut_parts(target, quads)
}

/// Each part is a quad in local space with whether it takes the coverage of the rounded rect of the clip.
pub(crate) fn analytic_shadow(
    (quad, parts): ([f32; 4], &[([f32; 4], bool)]),
    clip: Option<ClampedRoundedRect>,
    transform: &Transform,
    (color, data): ([f32; 4], u32),
    target: &Target,
    mut push: impl FnMut(&Fitted<Instance>),
) {
    let Some(projection) = Projection::new(transform) else {
        return;
    };
    let Some((_, needs_scissor)) = projection.cut(quad, target) else {
        return;
    };
    let (rect, (radii_x, radii_y)) = clip.map_or(([0.0; 4], ([0.0; 4], [0.0; 4])), |(rect, radii)| {
        (rect.edges(), radii.unwrap_or_default())
    });
    let flags = SHADOW | data << PAINT_SHIFT;
    let far = projection.instance(target, (quad, rect), (radii_x, radii_y), color, flags);
    let near = Instance {
        flags: flags | FILTERED_OR_ANTIALIASED,
        ..far
    };
    for &(part, clipped) in parts {
        if !(part[0] < part[2] && part[1] < part[3]) {
            continue;
        }
        let instance = if clipped && clip.is_some() { near } else { far };
        let fitted = if needs_scissor {
            projection.cut(part, target).map(|(part, needs_scissor)| Fitted {
                instance: Instance { quad: part, ..instance },
                needs_scissor,
            })
        } else {
            Some(Fitted {
                instance: Instance { quad: part, ..instance },
                needs_scissor: false,
            })
        };
        if let Some(fitted) = fitted {
            push(&fitted);
        }
    }
}

/// `radii` must be clamped already. The holes are in target pixels, with edges half a pixel away from the pixel centers.
pub(crate) fn ring(
    rect: Rect,
    radii: Option<([f32; 4], [f32; 4])>,
    transform: &Transform,
    color: [f32; 4],
    inner: u32,
    holes: Option<[Edges; 2]>,
    target: &Target,
) -> [Option<Fitted<Instance>>; 8] {
    let Some((projection, quad)) = antialiased(rect, transform) else {
        return [None; 8];
    };
    let flags = FILTERED_OR_ANTIALIASED | RING | (inner + 1) << PAINT_SHIFT;
    let instance = projection.instance(target, (quad, rect.edges()), radii.unwrap_or_default(), color, flags);
    let quads = parts_around(&projection, quad, holes).map(|quad| (quad, instance));
    projection.cut_parts(target, quads)
}

const FILL_PART_COST: f32 = 32.0;
const PLAIN_PIXEL_SHARE: f32 = 0.4;

pub(crate) const MIN_PARTS_PIXELS: f32 = 4096.0;

/// The parts around the holes are antialiased, and the holes are drawn without antialiasing. `radii` must be clamped already.
pub(crate) fn fill_parts(
    rect: Rect,
    radii: Option<([f32; 4], [f32; 4])>,
    transform: &Transform,
    (color, paint): ([f32; 4], u32),
    holes: [Edges; 2],
    target: &Target,
) -> [Option<Fitted<Instance>>; 11] {
    let Some((projection, quad)) = antialiased(rect, transform) else {
        return [None; 11];
    };
    let flags = FILTERED_OR_ANTIALIASED | paint << PAINT_SHIFT;
    let instance = projection.instance(target, (quad, rect.edges()), radii.unwrap_or_default(), color, flags);
    let (around, plain) = parts_of_fill(&projection, quad, holes);
    let plain_instance = Instance {
        flags: instance.flags & !FILTERED_OR_ANTIALIASED,
        ..instance
    };
    let quads = around
        .into_iter()
        .map(|quad| (quad, instance))
        .chain(plain.into_iter().map(|quad| (quad, plain_instance)));
    projection.cut_parts(target, quads)
}

/// The parts are in local space, and the holes are rects of target pixels.
pub(crate) fn parts_of_fill(
    projection: &Projection,
    quad: [f32; 4],
    holes: [Edges; 2],
) -> ([[f32; 4]; 8], [[f32; 4]; 3]) {
    let [rows, columns] = holes;
    let holes = [projection.local_hole(rows, quad), projection.local_hole(columns, quad)];
    let [x, y, _] = &projection.local_to_target;
    let costs = [1.0, 5.0, 11.0].map(|parts| parts * FILL_PART_COST);
    let holes = cheapest_holes(
        holes,
        quad,
        (x[0] * y[1]).abs() as f32,
        (1.0 - PLAIN_PIXEL_SHARE, costs),
    );
    let empty = [0.0; 4];
    let plain = match holes {
        [Some(r), Some(c)] => [r, [c[0], c[1], c[2], r[1]], [c[0], r[3], c[2], c[3]]],
        [Some(h), None] | [None, Some(h)] => [h, empty, empty],
        [None, None] => [empty; 3],
    };
    (parts_around_holes(quad, holes), plain)
}

pub(crate) fn holes_worth_parts(holes: &[Edges; 2]) -> bool {
    let area = |hole: &Edges| ((hole[2] - hole[0]).max(0) as f32) * ((hole[3] - hole[1]).max(0) as f32);
    (1.0 - PLAIN_PIXEL_SHARE) * area(&holes[0]).max(area(&holes[1])) > 4.0 * FILL_PART_COST
}

fn parts_around(projection: &Projection, quad: [f32; 4], holes: Option<[Edges; 2]>) -> [[f32; 4]; 8] {
    let holes = holes.map(|[rows, columns]| [projection.local_hole(rows, quad), projection.local_hole(columns, quad)]);
    let [x, y, _] = &projection.local_to_target;
    let pixels_per_unit = (x[0] * y[1]).abs() as f32;
    let costs = [1.0, 4.0, 8.0].map(|parts| parts * RING_PART_COST);
    let holes = holes.map_or([None, None], |holes| {
        cheapest_holes(holes, quad, pixels_per_unit, (1.0, costs))
    });
    parts_around_holes(quad, holes)
}

fn parts_around_holes(quad: [f32; 4], holes: [Option<[f32; 4]>; 2]) -> [[f32; 4]; 8] {
    let empty = [0.0; 4];
    match holes {
        [Some(r), Some(c)] => [
            [quad[0], quad[1], quad[2], c[1]],
            [quad[0], c[3], quad[2], quad[3]],
            [quad[0], c[1], c[0], r[1]],
            [quad[0], r[1], r[0], r[3]],
            [quad[0], r[3], c[0], c[3]],
            [c[2], c[1], quad[2], r[1]],
            [r[2], r[1], quad[2], r[3]],
            [c[2], r[3], quad[2], c[3]],
        ],
        [Some(h), None] | [None, Some(h)] => [
            [quad[0], quad[1], quad[2], h[1]],
            [quad[0], h[3], quad[2], quad[3]],
            [quad[0], h[1], h[0], h[3]],
            [h[2], h[1], quad[2], h[3]],
            empty,
            empty,
            empty,
            empty,
        ],
        [None, None] => [quad, empty, empty, empty, empty, empty, empty, empty],
    }
}

/// A pixel of a hole saves `saved` of the cost of a pixel of the quad, and the three choices add the costs of their parts, in pixels.
fn cheapest_holes(
    holes: [Option<[f32; 4]>; 2],
    quad: [f32; 4],
    pixels_per_unit: f32,
    (saved, costs): (f32, [f32; 3]),
) -> [Option<[f32; 4]>; 2] {
    let area = |rect: Option<[f32; 4]>| rect.map_or(0.0, |r| (r[2] - r[0]) * (r[3] - r[1]) * pixels_per_unit);
    let overlap = match holes {
        [Some(a), Some(b)] => area(Some([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])),
        _ => 0.0,
    };
    let (first, second) = (area(holes[0]), area(holes[1]));
    let larger = if first >= second {
        [holes[0], None]
    } else {
        [None, holes[1]]
    };
    let pixels = area(Some(quad));
    let choices = [
        (pixels + costs[0], [None, None]),
        (pixels - saved * first.max(second) + costs[1], larger),
        (pixels - saved * (first + second - overlap) + costs[2], holes),
    ];
    choices
        .iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or([None, None], |choice| choice.1)
}

/// Its rect holds the target pixel at the top-left corner of the quad and the source of its coverage, as floats that hold them exactly.
pub(crate) fn quad(
    rect: IntRect,
    kind: QuadKind,
    source: u32,
    color: [f32; 4],
    paint: u32,
    target: &Target,
    inside: bool,
) -> Option<Instance> {
    let drawn = cut_quad(rect, target, inside)?;
    let source = match kind {
        QuadKind::Mask | QuadKind::LcdMask | QuadKind::ColorMask => [source & 0xffff, source >> 16],
        QuadKind::Solid | QuadKind::AlphaColumns => [source, 0],
    };
    let quad_flags = match kind {
        QuadKind::LcdMask => (QuadKind::Mask as u32 + 1) << QUAD_SHIFT | LCD_QUAD,
        QuadKind::ColorMask => (QuadKind::Mask as u32 + 1) << QUAD_SHIFT | COLOR_QUAD,
        _ => (kind as u32 + 1) << QUAD_SHIFT,
    };
    let [scale_x, scale_y] = target.pixel_to_clip;
    Some(Instance {
        to_clip: [
            [scale_x as f32, 0.0, target.clip_x(0.0) as f32],
            [0.0, -scale_y as f32, target.clip_y(0.0) as f32],
            [0.0, 0.0, 1.0],
        ],
        to_local: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        quad: drawn.map(|edge| edge as f32),
        rect: [rect.x as f32, rect.y as f32, source[0] as f32, source[1] as f32],
        radii_x: [0.0; 4],
        radii_y: [0.0; 4],
        color,
        flags: quad_flags | paint << PAINT_SHIFT,
        draw_clip: target.clip,
    })
}

#[inline]
fn cut_quad(rect: IntRect, target: &Target, inside: bool) -> Option<Edges> {
    let (left, top) = (i64::from(rect.x), i64::from(rect.y));
    let edges = [left, top, left + i64::from(rect.width), top + i64::from(rect.height)];
    match target.scissor {
        Some(scissor) if !inside => intersect(edges, scissor),
        _ => Some(edges),
    }
}

pub(crate) fn texture(
    source: Rect,
    destination: Rect,
    transform: &Transform,
    filter: Filter,
    opacity: f32,
    target: &Target,
) -> Option<Fitted<Instance>> {
    if source.is_empty_or_invalid() || destination.is_empty_or_invalid() {
        return None;
    }
    let projection = Projection::new(transform)?;
    let (quad, needs_scissor) = projection.cut(destination.edges(), target)?;
    let scale_x = f64::from(source.width) / f64::from(destination.width);
    let scale_y = f64::from(source.height) / f64::from(destination.height);
    let local_to_texel = [
        [scale_x, 0.0, f64::from(source.x) - f64::from(destination.x) * scale_x],
        [0.0, scale_y, f64::from(source.y) - f64::from(destination.y) * scale_y],
        [0.0, 0.0, 1.0],
    ];
    let target_to_texel = multiply(&local_to_texel, &projection.target_to_local);
    let opacity = if opacity.is_nan() { 0.0 } else { opacity.clamp(0.0, 1.0) };
    // The opacity is rounded to 8 bits, as for images.
    let opacity_255 = (opacity * 255.0 + 0.5).floor();
    let instance = Instance {
        to_clip: projection.to_clip(target),
        to_local: rows_to_f32(&target_to_texel),
        quad,
        rect: source.edges(),
        radii_x: [0.0; 4],
        radii_y: [0.0; 4],
        color: [opacity_255 / 255.0; 4],
        flags: if filter != Filter::Nearest {
            FILTERED_OR_ANTIALIASED
        } else {
            0
        },
        draw_clip: target.clip,
    };
    Some(Fitted {
        instance,
        needs_scissor,
    })
}

/// The sums are taken in f64, as radii near the largest f32 overflow when added in f32.
pub(crate) fn clamped_radii(radii: CornerRadii, rect: Rect) -> Option<([f32; 4], [f32; 4])> {
    let corners = [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left];
    let mut radii_x = [0.0; 4];
    let mut radii_y = [0.0; 4];
    for (index, corner) in corners.iter().enumerate() {
        if corner.horizontal > 0.0 && corner.vertical > 0.0 {
            radii_x[index] = corner.horizontal;
            radii_y[index] = corner.vertical;
        }
    }
    if radii_x.iter().all(|radius| *radius == 0.0) {
        return None;
    }
    let mut scale = 1.0f64;
    let sum = |a: f32, b: f32| f64::from(a) + f64::from(b);
    for (length, sum) in [
        (rect.width, sum(radii_x[0], radii_x[1])),
        (rect.width, sum(radii_x[3], radii_x[2])),
        (rect.height, sum(radii_y[0], radii_y[3])),
        (rect.height, sum(radii_y[1], radii_y[2])),
    ] {
        let length = f64::from(length);
        if sum > length {
            scale = scale.min(length / sum);
        }
    }
    Some((
        radii_x.map(|radius| (f64::from(radius) * scale) as f32),
        radii_y.map(|radius| (f64::from(radius) * scale) as f32),
    ))
}

const WHOLE_FROM: f64 = 4_503_599_627_370_496.0;

/// The whole number nearest to `value`, where `value` is below 2^52 in size. NaN gives NaN.
#[inline(always)]
fn nearest_whole(value: f64) -> f64 {
    ((value.abs() + WHOLE_FROM) - WHOLE_FROM).copysign(value)
}

/// `f64::floor()` is a call into the C library on x86-64 without SSE4.1.
#[inline(always)]
fn floor(value: f64) -> f64 {
    if value.abs() >= WHOLE_FROM || value.is_nan() {
        return value;
    }
    let nearest = nearest_whole(value);
    if nearest > value { nearest - 1.0 } else { nearest }
}

pub(crate) fn rows_to_f32(m: &Matrix3) -> [[f32; 3]; 3] {
    m.map(|row| row.map(|value| value as f32))
}
