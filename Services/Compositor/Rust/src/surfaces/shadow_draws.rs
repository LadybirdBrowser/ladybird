/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sigma is half the blur radius, divided as whole numbers. Rounded box shadows and fills share their edge rounding.

use crate::surfaces::gpu_painter::LeafFallback;
use crate::surfaces::native_clips::{affine_of, mapped_rounded_rect, radii_of};
use crate::surfaces::path_coverage::{CoverageFailure, Fills, Sampling, fill_rule_of};
use crate::surfaces::shape_draws::{
    Placing, ShapeContext, Shapes, gpu_color, made_path_coverage, outline_scale, outlined, path_bounds, path_coverage,
    placing, placing_clipped, sampled_outline_of_stroke, span_bytes, to_gpu_float_rect,
};
use compositor_renderer::{
    Atlas, BlendMode, Color as GpuColor, CornerRadii, Coverage, CoverageOp, Draw, FillRule, MaskPlacement, PathElement,
    Point, Rect, RoundedRect, Shadow, ShadowClip, ShadowShape, Transform, effective_shadow_sigma,
    shadow_sigma_in_pixels,
};
use libcompositing_rust::display_list::commands::{
    PaintInnerBoxShadow, PaintOuterBoxShadow, PaintPathBoxShadow, PaintTextShadow, TextShadowLayer,
};
use libgfx_rust::path::{Path, StrokeStyle};
use libgfx_rust::{CapStyle, Color, FloatMatrix4x4, FloatPoint, IntPoint, IntRect, JoinStyle, WindingRule};
use std::rc::Rc;

const LONGEST_REGION_SIDE: i64 = 4096;

#[derive(Clone, Debug)]
pub enum ShadowDrawShape {
    RoundedRect(RoundedRect),
    Inset { bounds: Rect, hole: RoundedRect },
    Coverage(Rc<Coverage>),
    Masks(Vec<MaskPlacement>),
}

#[derive(Clone, Debug)]
pub enum ShadowDrawClip {
    InsideRoundedRect(RoundedRect),
    OutsideRoundedRect(RoundedRect),
    InsideCoverage(Rc<Coverage>),
    OutsideCoverage(Rc<Coverage>),
    None,
}

#[derive(Clone, Debug)]
pub struct ShadowDraw {
    pub shape: ShadowDrawShape,
    pub transform: Transform,
    pub sigma: f32,
    pub color: GpuColor,
    pub clip: ShadowDrawClip,
    pub cache_cost: Option<(usize, u64)>,
    /// The sigma in pixels of the target, which tells how far the blur reaches.
    pub device_sigma: f32,
}

impl ShadowDraw {
    pub fn push_draws<'a>(&'a self, shadow: &'a Shadow<'a>, atlas: &'a Atlas, draws: &mut Vec<Draw<'a>>) {
        match &self.shape {
            ShadowDrawShape::Masks(masks) if self.sigma <= 0.0 => {
                draws.extend(masks.iter().map(|mask| Draw::DrawMask {
                    atlas,
                    location: mask.location,
                    x: mask.x,
                    y: mask.y,
                    color: self.color,
                    opacity: 1.0,
                    blend_mode: BlendMode::SourceOver,
                }));
            }
            _ => draws.push(Draw::Shadow(shadow)),
        }
    }

    pub fn as_shadow<'a>(&'a self, atlas: &'a Atlas) -> Shadow<'a> {
        let shape = match &self.shape {
            ShadowDrawShape::RoundedRect(rounded) => ShadowShape::RoundedRect(*rounded),
            ShadowDrawShape::Inset { bounds, hole } => ShadowShape::Inset {
                bounds: *bounds,
                hole: *hole,
            },
            ShadowDrawShape::Coverage(coverage) => ShadowShape::Coverage(coverage),
            ShadowDrawShape::Masks(masks) => ShadowShape::Masks { atlas, masks },
        };
        let clip = match &self.clip {
            ShadowDrawClip::InsideRoundedRect(rounded) => ShadowClip::InsideRoundedRect(*rounded),
            ShadowDrawClip::OutsideRoundedRect(rounded) => ShadowClip::OutsideRoundedRect(*rounded),
            ShadowDrawClip::InsideCoverage(coverage) => ShadowClip::InsideCoverage(coverage),
            ShadowDrawClip::OutsideCoverage(coverage) => ShadowClip::OutsideCoverage(coverage),
            ShadowDrawClip::None => ShadowClip::None,
        };
        Shadow {
            shape,
            transform: self.transform,
            sigma: self.sigma,
            color: self.color,
            clip,
        }
    }

    pub fn coverage_bytes(&self) -> usize {
        if let Some((bytes, _)) = self.cache_cost {
            return bytes;
        }
        let shape = match &self.shape {
            ShadowDrawShape::Coverage(coverage) => coverage.alphas().len(),
            _ => 0,
        };
        let clip = match &self.clip {
            ShadowDrawClip::InsideCoverage(coverage) | ShadowDrawClip::OutsideCoverage(coverage) => {
                coverage.alphas().len()
            }
            _ => 0,
        };
        shape + clip
    }

    /// About how many texels of regions the shadow takes in the passes before a list, at most, see `bounds()`.
    pub fn region_texels(&self, scissor: IntRect) -> u64 {
        if let Some((_, texels)) = self.cache_cost {
            return texels;
        }
        self.region(scissor).map_or(0, |(width, height, scale)| {
            let staging = matches!(self.shape, ShadowDrawShape::Coverage(_) | ShadowDrawShape::Masks(_)) && scale > 1;
            let level = (width / scale + 1) * (height / scale + 1);
            (2 * level + if staging { width * height } else { 0 }) as u64
        })
    }

    fn fits(&self, scissor: IntRect) -> bool {
        self.region(scissor).is_none_or(|(width, height, scale)| {
            let staging = matches!(self.shape, ShadowDrawShape::Coverage(_) | ShadowDrawShape::Masks(_));
            let longest = if staging {
                width.max(height)
            } else {
                width.max(height) / scale
            };
            longest < LONGEST_REGION_SIDE
        })
    }

    /// The extent in target pixels is the shape grown by the blur reach, cut to the scissor grown by twice that reach.
    fn region(&self, scissor: IntRect) -> Option<(i64, i64, i64)> {
        let sigma = f64::from(self.device_sigma);
        if matches!(self.shape, ShadowDrawShape::Masks(_)) && self.sigma <= 0.0 {
            return None;
        }
        let mut scale = 1i64;
        while sigma / (2 * scale) as f64 >= 6.0 {
            scale *= 2;
        }
        let reach = (3.0 * sigma).ceil() as i64 + 2 * scale + 2;
        let [left, top, right, bottom] = self.device_bounds()?;
        let grown = |edges: [i64; 4], by: i64| [edges[0] - by, edges[1] - by, edges[2] + by, edges[3] + by];
        let within = grown(
            [
                i64::from(scissor.x),
                i64::from(scissor.y),
                i64::from(scissor.right()),
                i64::from(scissor.bottom()),
            ],
            2 * reach,
        );
        let [left, top, right, bottom] = grown([left, top, right, bottom], reach);
        let width = right.min(within[2]) - left.max(within[0]);
        let height = bottom.min(within[3]) - top.max(within[1]);
        (width > 0 && height > 0).then_some((width, height, scale))
    }

    fn device_bounds(&self) -> Option<[i64; 4]> {
        let of_rect = |rect: Rect| -> Option<[i64; 4]> {
            let m = self.transform.elements.map(|row| row.map(f64::from));
            let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            let (left, top) = (f64::from(rect.x), f64::from(rect.y));
            let (right, bottom) = (left + f64::from(rect.width), top + f64::from(rect.height));
            for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                let w = m[3][0] * x + m[3][1] * y + m[3][3];
                if w.is_nan() || w <= 1e-6 {
                    return None;
                }
                let (x, y) = (
                    (m[0][0] * x + m[0][1] * y + m[0][3]) / w,
                    (m[1][0] * x + m[1][1] * y + m[1][3]) / w,
                );
                bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
            }
            let clamp = |value: f64| value.clamp(-1e9, 1e9) as i64;
            bounds.iter().all(|value| value.is_finite()).then(|| {
                [
                    clamp(bounds[0].floor()) - 1,
                    clamp(bounds[1].floor()) - 1,
                    clamp(bounds[2].ceil()) + 1,
                    clamp(bounds[3].ceil()) + 1,
                ]
            })
        };
        match &self.shape {
            ShadowDrawShape::RoundedRect(rounded) => of_rect(rounded.rect),
            ShadowDrawShape::Inset { bounds, .. } => of_rect(*bounds),
            ShadowDrawShape::Coverage(coverage) => {
                let clip = coverage.clip();
                let (x, y) = (i64::from(clip.x), i64::from(clip.y));
                Some([x, y, x + i64::from(clip.width), y + i64::from(clip.height)])
            }
            ShadowDrawShape::Masks(masks) => masks
                .iter()
                .map(|mask| {
                    let (x, y) = (i64::from(mask.x), i64::from(mask.y));
                    let size = mask.location.rect;
                    [x, y, x + i64::from(size.width), y + i64::from(size.height)]
                })
                .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        }
    }
}

pub fn blur_reach(device_sigma: f32) -> i32 {
    let sigma = f64::from(device_sigma.max(0.0)).min(500.0);
    (3.0 * sigma).ceil() as i32 + 8
}

/// The sigma of a blur radius, as the player computes it.
pub(super) fn sigma_of(blur_radius: i32) -> f32 {
    (blur_radius / 2) as f32
}

struct BoxPlacing {
    matrix: FloatMatrix4x4,
    /// The scale of the sigma where the rects are in pixels.
    scale: Option<f32>,
}

impl BoxPlacing {
    fn new(matrix: FloatMatrix4x4, placement: Placing) -> Self {
        let scale = match placement {
            Placing::Pixels { matrix } => Some((matrix.elements[0][0] * matrix.elements[1][1]).sqrt()),
            Placing::Transformed(_) => None,
        };
        Self { matrix, scale }
    }

    fn rounded(&self, rect: IntRect, radii: libgfx_rust::CornerRadii) -> RoundedRect {
        self.rounded_rect(to_gpu_float_rect(rect), radii_of(radii))
    }

    fn rounded_rect(&self, rect: Rect, radii: CornerRadii) -> RoundedRect {
        let (rect, radii, _) = mapped_rounded_rect(&self.matrix, rect, radii);
        RoundedRect { rect, radii }
    }

    fn transform(&self) -> Transform {
        match self.scale {
            Some(_) => Transform::IDENTITY,
            None => Transform {
                elements: self.matrix.elements,
            },
        }
    }

    fn draw(&self, shape: ShadowDrawShape, bounds: Rect, sigma: f32, color: Color, clip: ShadowDrawClip) -> ShadowDraw {
        let transform = self.transform();
        let sigma = self.scale.map_or(sigma, |scale| sigma * scale);
        let (sigma, device_sigma) = mask_sigmas(&transform, sigma, rect_center(bounds));
        ShadowDraw {
            shape,
            transform,
            sigma,
            color: gpu_color(color),
            clip,
            cache_cost: None,
            device_sigma,
        }
    }
}

/// About how much the matrix scales lengths around the origin: the geometric mean of the lengths of its unit vectors.
pub(super) fn scale_of(matrix: &FloatMatrix4x4) -> f32 {
    let m = &matrix.elements;
    (ak::math::hypot(m[0][0], m[1][0]) * ak::math::hypot(m[0][1], m[1][1])).sqrt()
}

/// The most texels that a shadow puts into the data texture of a list where the renderer draws it from its cache of
/// shadows.
pub const CACHED_SHADOW_DATA_TEXELS: usize = 6;

pub(super) const LARGEST_SIGMA: f32 = 500.0;

/// The sigma of a page mask blur is at most 128 target pixels.
const MAX_MASK_SIGMA: f64 = 128.0;

fn rect_center(rect: Rect) -> (f64, f64) {
    (
        f64::from(rect.x) + f64::from(rect.width) / 2.0,
        f64::from(rect.y) + f64::from(rect.height) / 2.0,
    )
}

fn mask_sigmas(transform: &Transform, sigma: f32, middle: (f64, f64)) -> (f32, f32) {
    let pixels = shadow_sigma_in_pixels(transform, sigma, middle);
    if pixels > MAX_MASK_SIGMA {
        (
            (f64::from(sigma) * (MAX_MASK_SIGMA / pixels)) as f32,
            MAX_MASK_SIGMA as f32,
        )
    } else if pixels > 0.0 {
        (sigma, pixels as f32)
    } else {
        (0.0, 0.0)
    }
}

pub(super) fn renderer_draws(draw: &ShadowDraw, scissor: IntRect) -> Result<(), ()> {
    if draw.device_sigma.is_nan() || draw.device_sigma > LARGEST_SIGMA || !draw.fits(scissor) {
        return Err(());
    }
    Ok(())
}

/// A box shadow without a blur, see the module comment.
pub(super) fn unblurred_outer_box_shadow(
    context: &mut ShapeContext<'_>,
    command: &PaintOuterBoxShadow,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    outlined(
        context,
        to_gpu_float_rect(command.shadow_rect),
        to_gpu_float_rect(command.device_content_rect),
        radii_of(command.shadow_corner_radii),
        radii_of(command.content_corner_radii),
        command.color,
        out,
    )
}

/// An inner box shadow without a blur: the box without the inner shadow rect.
fn unblurred_inner_box_shadow(
    context: &mut ShapeContext<'_>,
    command: &PaintInnerBoxShadow,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    outlined(
        context,
        to_gpu_float_rect(command.device_content_rect),
        to_gpu_float_rect(command.inner_shadow_rect),
        radii_of(command.content_corner_radii),
        radii_of(command.inner_shadow_corner_radii),
        command.color,
        out,
    )
}

/// Whether the player draws a shadow of the blur radius without a blur.
pub(super) fn is_unblurred(blur_radius: i32) -> bool {
    sigma_of(blur_radius) <= 0.0
}

pub(super) fn outer_box_shadow(
    context: &mut ShapeContext<'_>,
    command: &PaintOuterBoxShadow,
    out: &mut Vec<ShadowDraw>,
) {
    if command.color.alpha() == 0 {
        return;
    }
    let placing = BoxPlacing::new(context.matrix, placing_clipped(&context.matrix));
    let rounded = placing.rounded(command.shadow_rect, command.shadow_corner_radii);
    let draw = placing.draw(
        ShadowDrawShape::RoundedRect(rounded),
        rounded.rect,
        sigma_of(command.blur_radius),
        command.color,
        ShadowDrawClip::OutsideRoundedRect(placing.rounded(command.device_content_rect, command.content_corner_radii)),
    );
    out.push(draw);
}

pub(super) fn inner_box_shadow(
    context: &mut ShapeContext<'_>,
    command: &PaintInnerBoxShadow,
    shapes: &mut Shapes,
    out: &mut Vec<ShadowDraw>,
) -> Result<(), LeafFallback> {
    if command.color.alpha() == 0 {
        return Ok(());
    }
    if is_unblurred(command.blur_radius) || command.inner_shadow_rect.is_empty() {
        return unblurred_inner_box_shadow(context, command, shapes);
    }
    let placement = placing(&context.matrix, to_gpu_float_rect(command.outer_shadow_rect))?;
    let placing = BoxPlacing::new(context.matrix, placement);
    let bounds = placing.rounded(command.outer_shadow_rect, Default::default()).rect;
    let draw = placing.draw(
        ShadowDrawShape::Inset {
            bounds,
            hole: placing.rounded(command.inner_shadow_rect, command.inner_shadow_corner_radii),
        },
        bounds,
        sigma_of(command.blur_radius),
        command.color,
        ShadowDrawClip::InsideRoundedRect(placing.rounded(command.device_content_rect, command.content_corner_radii)),
    );
    if effective_shadow_sigma(&draw.transform, draw.sigma, rect_center(bounds)) == 0.0 {
        return unblurred_inner_box_shadow(context, command, shapes);
    }
    out.push(draw);
    Ok(())
}

fn moved_elements(path: &Path, dx: f32, dy: f32) -> Vec<PathElement> {
    let moved = |point: Point| Point::new(point.x + dx, point.y + dy);
    crate::surfaces::path_coverage::path_elements(path.verbs().iter().copied(), path.points(), path.conic_weights())
        .map(|element| match element {
            PathElement::MoveTo(point) => PathElement::MoveTo(moved(point)),
            PathElement::LineTo(point) => PathElement::LineTo(moved(point)),
            PathElement::QuadTo(control, point) => PathElement::QuadTo(moved(control), moved(point)),
            PathElement::ConicTo(control, point, weight) => PathElement::ConicTo(moved(control), moved(point), weight),
            PathElement::CubicTo(first, second, point) => {
                PathElement::CubicTo(moved(first), moved(second), moved(point))
            }
            PathElement::Close => PathElement::Close,
        })
        .collect()
}

/// The miter limit of the stroke that grows or shrinks the shape.
const SPREAD_MITER_LIMIT: f32 = 4.0;

fn spread_key(kind: u8, bounds: &[f32], dx: f32, dy: f32, spread: Option<(f32, CoverageOp)>, path: &[u8]) -> Vec<u8> {
    let mut key = vec![kind];
    let (width, op) = spread.unwrap_or((0.0, CoverageOp::Union));
    for value in bounds.iter().chain(&[dx, dy, width]) {
        key.extend_from_slice(&value.to_bits().to_le_bytes());
    }
    key.push(u8::from(op == CoverageOp::Union));
    key.extend_from_slice(path);
    key
}

/// The spread joins or cuts the moved shape with the outline of a miter-joined stroke twice as wide as the spread.
fn spread_fills(
    fills: &mut Fills<'_>,
    shape: &Path,
    rule: FillRule,
    dx: f32,
    dy: f32,
    spread: Option<(f32, CoverageOp)>,
    scale: f32,
) -> Result<Coverage, CoverageFailure> {
    let fill = fills.fill(moved_elements(shape, dx, dy), rule, Sampling::Area)?;
    let Some((spread, op)) = spread else {
        return Ok(fill);
    };
    let style = StrokeStyle {
        thickness: 2.0 * spread,
        cap_style: CapStyle::Butt,
        join_style: JoinStyle::Miter,
        miter_limit: SPREAD_MITER_LIMIT,
        dash_array: Vec::new(),
        dash_offset: 0.0,
    };
    let (outline, sampling) = sampled_outline_of_stroke(shape, &style, scale, spread * SPREAD_MITER_LIMIT);
    let outline = fills.fill(moved_elements(&outline, dx, dy), FillRule::NonZero, sampling)?;
    fills.combine(&fill, &outline, op)
}

fn winding_of(path: &Path) -> WindingRule {
    if path.geometry_data().fill_rule == WindingRule::EvenOdd as u8 {
        WindingRule::EvenOdd
    } else {
        WindingRule::Nonzero
    }
}

pub(super) fn path_box_shadow(
    context: &mut ShapeContext<'_>,
    command: &PaintPathBoxShadow,
    payload: &[u8],
    out: &mut Vec<ShadowDraw>,
) -> Result<(), LeafFallback> {
    if command.color.alpha() == 0 {
        return Ok(());
    }
    // The coverage of the paths is in pixels of the target, where the blur takes no perspective.
    let affine = affine_of(&context.matrix).ok_or(LeafFallback::FlatPlane)?;
    let shape_bytes = span_bytes(payload, command.shape_path_data)?;
    let (shadow_bytes, spread) = if !command.spread_shadow_shape_path_data.is_empty() {
        (span_bytes(payload, command.spread_shadow_shape_path_data)?, None)
    } else if command.spread_distance != 0.0 {
        if !command.spread_distance.is_finite() {
            return Err(LeafFallback::InvalidCommand);
        }
        let grows = (command.spread_distance > 0.0) != command.inner;
        let op = if grows {
            CoverageOp::Union
        } else {
            CoverageOp::Difference
        };
        (shape_bytes, Some((command.spread_distance.abs(), op)))
    } else {
        (shape_bytes, None)
    };
    let shape = Path::from_serialized_bytes(shape_bytes);
    let shadow = Path::from_serialized_bytes(shadow_bytes);
    let (Some(shape_bounds), Some(mut shadow_bounds)) = (path_bounds(&shape), path_bounds(&shadow)) else {
        return Ok(());
    };
    // A spread that grows the shape grows its bounds by as far as the miters of the outline reach.
    if let Some((spread, CoverageOp::Union)) = spread {
        let reach = spread * SPREAD_MITER_LIMIT;
        shadow_bounds = [
            shadow_bounds[0] - reach,
            shadow_bounds[1] - reach,
            shadow_bounds[2] + reach,
            shadow_bounds[3] + reach,
        ];
    }
    let sigma = if command.blur_radius > 0 {
        sigma_of(command.blur_radius)
    } else {
        0.0
    };
    let transform = Transform {
        elements: context.matrix.elements,
    };
    let (_, device_sigma) = mask_sigmas(&transform, sigma, (0.0, 0.0));
    let margin = 2 * blur_reach(device_sigma);
    let (dx, dy) = (command.offset.x, command.offset.y);
    let mut key = vec![b'f'];
    key.extend_from_slice(shape_bytes);
    let rule = fill_rule_of(winding_of(&shape));
    let clip = path_coverage(context, &key, rule, shape_bounds, 0, || {
        Some(crate::surfaces::path_coverage::path_elements(
            shape.verbs().iter().copied(),
            shape.points(),
            shape.conic_weights(),
        ))
    })?
    .map(|coverage| {
        if command.inner {
            ShadowDrawClip::InsideCoverage(coverage)
        } else {
            ShadowDrawClip::OutsideCoverage(coverage)
        }
    });
    let clip = match clip {
        Some(clip) => clip,
        // Nothing of the shape is in the target: an inner shadow is not either, and an outer one is not clipped.
        None if command.inner => return Ok(()),
        None => ShadowDrawClip::None,
    };

    let shape = if command.inner {
        // The source edge lies beyond the kernel's reach in target pixels.
        let [a, b, c, d] = [affine.a, affine.b, affine.c, affine.d].map(f64::from);
        let determinant = (a * d - b * c).abs();
        if determinant == 0.0 {
            return Ok(());
        }
        let inverse_scale = ak::math::hypot(d, c).max(ak::math::hypot(b, a)) / determinant;
        let reach = (4.0 * f64::from(device_sigma) * inverse_scale) as f32;
        let reach = command.spread_distance.abs() + dx.abs() + dy.abs() + reach + 1.0;
        let [left, top, right, bottom] = [
            shape_bounds[0] - reach,
            shape_bounds[1] - reach,
            shape_bounds[2] + reach,
            shape_bounds[3] + reach,
        ];
        match spread {
            Some(_) => {
                let bounds = [left, top, right, bottom];
                let key = spread_key(b'I', &bounds, dx, dy, spread, shadow_bytes);
                let rule = fill_rule_of(winding_of(&shadow));
                let scale = outline_scale(&context.matrix);
                made_path_coverage(context, &key, bounds, margin, |fills| {
                    let rect = vec![
                        PathElement::MoveTo(Point::new(left, top)),
                        PathElement::LineTo(Point::new(right, top)),
                        PathElement::LineTo(Point::new(right, bottom)),
                        PathElement::LineTo(Point::new(left, bottom)),
                        PathElement::Close,
                    ];
                    let rect = fills.fill(rect, FillRule::NonZero, Sampling::Area)?;
                    let spread_shape = spread_fills(fills, &shadow, rule, dx, dy, spread, scale)?;
                    fills.combine(&rect, &spread_shape, CoverageOp::Difference)
                })?
                .map(ShadowDrawShape::Coverage)
            }
            None => {
                let mut key = vec![b'i'];
                for value in [left, top, right, bottom, dx, dy] {
                    key.extend_from_slice(&value.to_bits().to_le_bytes());
                }
                key.extend_from_slice(shadow_bytes);
                let elements = || {
                    let mut elements = vec![
                        PathElement::MoveTo(Point::new(left, top)),
                        PathElement::LineTo(Point::new(right, top)),
                        PathElement::LineTo(Point::new(right, bottom)),
                        PathElement::LineTo(Point::new(left, bottom)),
                        PathElement::Close,
                    ];
                    elements.extend(moved_elements(&shadow, dx, dy));
                    Some(elements)
                };
                let bounds = [left, top, right, bottom];
                path_coverage(context, &key, FillRule::EvenOdd, bounds, margin, elements)?
                    .map(ShadowDrawShape::Coverage)
            }
        }
    } else {
        match spread {
            Some(_) => {
                let bounds = [
                    shadow_bounds[0] + dx,
                    shadow_bounds[1] + dy,
                    shadow_bounds[2] + dx,
                    shadow_bounds[3] + dy,
                ];
                let key = spread_key(b'O', &[], dx, dy, spread, shadow_bytes);
                let rule = fill_rule_of(winding_of(&shadow));
                let scale = outline_scale(&context.matrix);
                made_path_coverage(context, &key, bounds, margin, |fills| {
                    spread_fills(fills, &shadow, rule, dx, dy, spread, scale)
                })?
                .map(ShadowDrawShape::Coverage)
            }
            None => {
                let mut key = vec![b'o'];
                for value in [dx, dy] {
                    key.extend_from_slice(&value.to_bits().to_le_bytes());
                }
                key.extend_from_slice(shadow_bytes);
                let bounds = [
                    shadow_bounds[0] + dx,
                    shadow_bounds[1] + dy,
                    shadow_bounds[2] + dx,
                    shadow_bounds[3] + dy,
                ];
                let rule = fill_rule_of(winding_of(&shadow));
                path_coverage(context, &key, rule, bounds, margin, || {
                    Some(moved_elements(&shadow, dx, dy))
                })?
                .map(ShadowDrawShape::Coverage)
            }
        }
    };
    let Some(shape) = shape else {
        return Ok(());
    };
    let draw = ShadowDraw {
        shape,
        transform: Transform::IDENTITY,
        sigma: device_sigma,
        color: gpu_color(command.color),
        clip,
        cache_cost: None,
        device_sigma,
    };
    out.push(draw);
    Ok(())
}

/// Places the glyphs of a shadow layer, including the pixels within reach of its blur.
type PlaceGlyphs<'a> =
    dyn FnMut(FloatPoint, IntPoint, Color, i32) -> Result<Option<ShadowDrawShape>, LeafFallback> + 'a;

pub(super) fn text_shadow(
    command: &PaintTextShadow,
    layers: &[TextShadowLayer],
    scale: f32,
    place: &mut PlaceGlyphs<'_>,
    out: &mut Vec<ShadowDraw>,
) -> Result<(), LeafFallback> {
    for layer in layers {
        if layer.color.alpha() == 0 {
            continue;
        }
        let sigma = sigma_of(layer.blur_radius);
        let device_sigma = sigma * scale;
        let device_sigma = if device_sigma > 0.0 {
            device_sigma.min(LARGEST_SIGMA)
        } else {
            0.0
        };
        let reach = blur_reach(device_sigma);
        let translation = FloatPoint {
            x: command.translation.x + layer.offset.x,
            y: command.translation.y + layer.offset.y,
        };
        let Some(shape) = place(translation, layer.rounded_offset, layer.color.with_alpha(255), reach)? else {
            continue;
        };
        out.push(ShadowDraw {
            shape,
            transform: Transform::IDENTITY,
            sigma: device_sigma,
            color: gpu_color(layer.color),
            clip: ShadowDrawClip::None,
            cache_cost: None,
            device_sigma,
        });
    }
    Ok(())
}
