/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Shapes under positive scale and translation use target pixels so fills, rings and clips of the same shape share their
//! edge rounding.

use crate::surfaces::canvas_state::{
    is_scale_translate, map_rect_4x4, map_rect_scale_translate, normalized_perspective, projected_corners, round_to_int,
};
use crate::surfaces::gpu_painter::LeafFallback;
use crate::surfaces::gradient_draws::{self, Fill, GradientCache};
use crate::surfaces::native_clips::{affine_of, mapped_rounded_rect, radii_of, rounded_rect_of_shape};
use crate::surfaces::path_coverage::{
    CoverageFailure, Fills, PathCoverages, PathFill, Sampling, clipped_projected_path, fill_rule_of, path_elements,
    path_needs_viewer_clip, projected_path, push_floats_key,
};
use compositor_renderer::{
    AffineTransform, BlendMode, Color as GpuColor, CornerRadii, CornerRadius, Coverage, Draw, FillRule, Filter,
    Gradient, IntRect as GpuIntRect, Paint, PathElement, Pattern, Point, Rect, RoundedRect, RoundedRectRing, Texture,
    Transform,
};
use libcompositing_rust::display_list::commands::{
    DisplayListDataSpan, DisplayListPaintStyle, DisplayListPaintStyleType, DrawEllipse, DrawLine, FillPath,
    FillRoundedRectRing, PathPaintKind, PathShape, PathShapePathForm, StrokePath,
};
use libcompositing_rust::display_list::path_shape::{Shape, ShapeOfPath};
use libcompositing_rust::host::PresentedScrollbar;
use libgfx_rust::path::{Path, StrokeStyle};
use libgfx_rust::{
    CapStyle, Color, CompositingAndBlendingOperator, FloatMatrix4x4, FloatPoint, FloatRect, IntRect, JoinStyle,
    LineStyle, ShouldAntiAlias,
};
use std::rc::Rc;

/// Small paths have coverage over their whole bounds so it serves other clips too. The coverage of a larger path is cut to its scissor.
const MOST_PIXELS_OF_WHOLE_COVERAGE: i64 = 2048 * 2048;

#[derive(Clone, Debug)]
pub enum ShapePaint {
    Color(GpuColor),
    /// A gradient whose space maps to the local space of the draw.
    Gradient(Rc<Gradient>),
    Pattern(Rc<PatternPaint>),
}

/// The map is from the pattern's texels to the local space of the draw.
#[derive(Debug)]
pub struct PatternPaint {
    pub texture: Texture,
    pub transform: AffineTransform,
    pub repeat_x: bool,
    pub repeat_y: bool,
    pub filter: Filter,
}

impl ShapePaint {
    fn as_paint<'a>(&'a self, pattern: Option<&'a Pattern<'a>>) -> Paint<'a> {
        match (self, pattern) {
            (Self::Color(color), _) => Paint::Color(*color),
            (Self::Gradient(gradient), _) => Paint::Gradient(gradient),
            (Self::Pattern(_), Some(pattern)) => Paint::Pattern(pattern),
            (Self::Pattern(_), None) => Paint::Color(GpuColor::default()),
        }
    }
}

#[derive(Clone, Debug)]
pub enum ShapeDraw {
    FillRect {
        rect: Rect,
        transform: Transform,
        paint: ShapePaint,
        blend_mode: BlendMode,
        antialias: bool,
    },
    FillRoundedRect {
        rect: Rect,
        radii: CornerRadii,
        transform: Transform,
        paint: ShapePaint,
        blend_mode: BlendMode,
    },
    FillCoverage {
        coverage: Rc<Coverage>,
        paint: ShapePaint,
        opacity: f32,
        blend_mode: BlendMode,
    },
    /// A ring of a color: the coverage of the outer rounded rect less that of the inner one.
    Ring(RoundedRectRing<'static>),
}

impl ShapeDraw {
    pub fn as_draw<'a>(&'a self, pattern: Option<&'a Pattern<'a>>) -> Draw<'a> {
        match self {
            Self::FillRect {
                rect,
                transform,
                paint,
                blend_mode,
                antialias,
            } => Draw::FillRect {
                rect: *rect,
                transform: *transform,
                paint: paint.as_paint(pattern),
                blend_mode: *blend_mode,
                antialias: *antialias,
            },
            Self::FillRoundedRect {
                rect,
                radii,
                transform,
                paint,
                blend_mode,
            } => Draw::FillRoundedRect {
                rect: *rect,
                radii: *radii,
                transform: *transform,
                paint: paint.as_paint(pattern),
                blend_mode: *blend_mode,
            },
            Self::FillCoverage {
                coverage,
                paint,
                opacity,
                blend_mode,
            } => Draw::FillCoverage {
                coverage,
                paint: paint.as_paint(pattern),
                opacity: *opacity,
                blend_mode: *blend_mode,
            },
            Self::Ring(ring) => Draw::FillRoundedRectRing(ring),
        }
    }

    pub fn pattern(&self) -> Option<Pattern<'_>> {
        let Some(ShapePaint::Pattern(pattern)) = self.paint() else {
            return None;
        };
        Some(Pattern {
            texture: &pattern.texture,
            transform: pattern.transform,
            repeat_x: pattern.repeat_x,
            repeat_y: pattern.repeat_y,
            filter: pattern.filter,
        })
    }

    /// The paint of the draw, which a ring does not have.
    pub fn paint(&self) -> Option<&ShapePaint> {
        match self {
            Self::FillRect { paint, .. } | Self::FillRoundedRect { paint, .. } | Self::FillCoverage { paint, .. } => {
                Some(paint)
            }
            Self::Ring(_) => None,
        }
    }

    pub fn coverage_bytes(&self) -> usize {
        match self {
            Self::FillCoverage { coverage, .. } => coverage.alphas().len(),
            _ => 0,
        }
    }

    pub fn gradient_texels(&self) -> usize {
        match self.paint() {
            Some(ShapePaint::Color(_) | ShapePaint::Pattern(_)) => 0,
            Some(ShapePaint::Gradient(gradient)) => gradient.data_texels(),
            None => RING_DATA_TEXELS,
        }
    }
}

pub const RING_DATA_TEXELS: usize = 3;

#[derive(Default)]
pub struct Shapes {
    pub draws: Vec<ShapeDraw>,
    pub missing_pattern: bool,
}

impl Shapes {
    pub fn clear(&mut self) {
        self.draws.clear();
        self.missing_pattern = false;
    }

    fn push(&mut self, draw: ShapeDraw) {
        self.draws.push(draw);
    }
}

pub struct ShapeContext<'a> {
    pub matrix: FloatMatrix4x4,
    pub scissor: IntRect,
    pub target: IntRect,
    pub coverages: &'a mut PathCoverages,
    pub path_parts: bool,
    pub gradients: &'a mut GradientCache,
    /// The pattern of the dither starts at the corner of the innermost layer, so it moves with the content of the layer.
    pub dither_origin: [i32; 2],
    pub pattern: Option<Texture>,
}

pub fn blend_mode_of_operator(operator: CompositingAndBlendingOperator) -> BlendMode {
    use CompositingAndBlendingOperator as Operator;
    match operator {
        Operator::Normal | Operator::SourceOver => BlendMode::SourceOver,
        Operator::Multiply => BlendMode::Multiply,
        Operator::Screen => BlendMode::Screen,
        Operator::Overlay => BlendMode::Overlay,
        Operator::Darken => BlendMode::Darken,
        Operator::Lighten => BlendMode::Lighten,
        Operator::ColorDodge => BlendMode::ColorDodge,
        Operator::ColorBurn => BlendMode::ColorBurn,
        Operator::HardLight => BlendMode::HardLight,
        Operator::SoftLight => BlendMode::SoftLight,
        Operator::Difference => BlendMode::Difference,
        Operator::Exclusion => BlendMode::Exclusion,
        Operator::Hue => BlendMode::Hue,
        Operator::Saturation => BlendMode::Saturation,
        Operator::Color => BlendMode::Color,
        Operator::Luminosity => BlendMode::Luminosity,
        Operator::Clear => BlendMode::Clear,
        Operator::Copy => BlendMode::Source,
        Operator::DestinationOver => BlendMode::DestinationOver,
        Operator::SourceIn => BlendMode::SourceIn,
        Operator::DestinationIn => BlendMode::DestinationIn,
        Operator::SourceOut => BlendMode::SourceOut,
        Operator::DestinationOut => BlendMode::DestinationOut,
        Operator::SourceATop => BlendMode::SourceAtop,
        Operator::DestinationATop => BlendMode::DestinationAtop,
        Operator::Xor => BlendMode::Xor,
        Operator::Lighter => BlendMode::Plus,
        Operator::PlusDarker => BlendMode::PlusDarker,
        Operator::PlusLighter => BlendMode::PlusLighter,
    }
}

pub(super) fn gpu_color(color: Color) -> GpuColor {
    GpuColor::from_argb(color.0)
}

/// How a matrix places shapes.
pub(super) enum Placing {
    /// It scales by positive factors and translates: shapes are mapped to pixels.
    Pixels { matrix: FloatMatrix4x4 },
    /// A shape that the renderer maps under its transform.
    Transformed(Transform),
}

pub(super) fn placing(matrix: &FloatMatrix4x4, rect: Rect) -> Result<Placing, LeafFallback> {
    let placement = placing_clipped(matrix);
    if matches!(placement, Placing::Pixels { .. }) {
        return Ok(placement);
    }
    let [left, top, right, bottom] = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        let w = matrix.map_vector4([x, y, 0.0, 1.0])[3];
        if w.is_nan() || w <= 1e-4 {
            return Err(LeafFallback::FlatPlane);
        }
    }
    Ok(placement)
}

/// Placement for draws that the renderer clips at the viewer plane.
pub(super) fn placing_clipped(matrix: &FloatMatrix4x4) -> Placing {
    let device = normalized_perspective(matrix);
    let m = &device.elements;
    if is_scale_translate(&device) && m[0][0] > 0.0 && m[1][1] > 0.0 {
        return Placing::Pixels { matrix: device };
    }
    Placing::Transformed(Transform {
        elements: matrix.elements,
    })
}

fn pixels_of(matrix: &FloatMatrix4x4, rect: Rect) -> (Rect, Option<IntRect>) {
    let [left, top, right, bottom] =
        map_rect_scale_translate(matrix, [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]);
    let fits = |value: f32| value.is_finite() && value == value.floor() && value.abs() < 1e9;
    let whole = [left, top, right, bottom]
        .iter()
        .all(|edge| fits(*edge))
        .then(|| IntRect::new(left as i32, top as i32, (right - left) as i32, (bottom - top) as i32));
    (Rect::new(left, top, right - left, bottom - top), whole)
}

/// Under positive scale and translation, a non-antialiased rect rounds each edge with ties up.
pub(super) fn fill_rect(
    context: &mut ShapeContext<'_>,
    rect: FloatRect,
    fill: &Fill,
    blend_mode: BlendMode,
    antialias: bool,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    if fill.draws_nothing(blend_mode) {
        return Ok(());
    }
    let rect = Rect::new(rect.x, rect.y, rect.width, rect.height);
    let placed = match placing(&context.matrix, rect) {
        Err(LeafFallback::FlatPlane) if antialias && matches!(fill, Fill::Color(_)) => {
            return fill_rect_behind_viewer(context, rect, fill, blend_mode, out);
        }
        placed => placed?,
    };
    let draw = match placed {
        Placing::Pixels { matrix } => {
            let (pixels, whole) = pixels_of(&matrix, rect);
            let paint = fill.paint(context.gradients, context.dither_origin, Some(&matrix))?;
            let rounded = || {
                let [left, top, right, bottom] =
                    map_rect_scale_translate(&matrix, [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height])
                        .map(round_to_int);
                IntRect::new(left, top, right - left, bottom - top)
            };
            match whole.or_else(|| (!antialias).then(rounded)) {
                Some(whole) => {
                    let whole = whole.intersected(context.scissor);
                    if whole.is_empty() {
                        return Ok(());
                    }
                    ShapeDraw::FillRect {
                        rect: to_gpu_float_rect(whole),
                        transform: Transform::IDENTITY,
                        paint,
                        blend_mode,
                        antialias: false,
                    }
                }
                None => ShapeDraw::FillRect {
                    rect: pixels,
                    transform: Transform::IDENTITY,
                    paint,
                    blend_mode,
                    antialias,
                },
            }
        }
        Placing::Transformed(transform) => ShapeDraw::FillRect {
            rect,
            transform,
            paint: fill.paint(context.gradients, context.dither_origin, None)?,
            blend_mode,
            antialias,
        },
    };
    out.push(draw);
    Ok(())
}

/// An antialiased rect of a color under perspective, with a part behind the viewer: the part in front, see
/// `projected_corners()`, which is a convex polygon.
fn fill_rect_behind_viewer(
    context: &mut ShapeContext<'_>,
    rect: Rect,
    fill: &Fill,
    blend_mode: BlendMode,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let edges = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
    let points = projected_corners(&context.matrix, edges);
    if points.len() < 3 {
        return Ok(());
    }
    if !points.iter().flatten().all(|value| value.is_finite()) {
        return Err(LeafFallback::FlatPlane);
    }
    let bounds = map_rect_4x4(&context.matrix, edges);
    let mut key = vec![b'w'];
    push_floats_key(&mut key, &edges);
    push_floats_key(&mut key, context.matrix.elements.as_flattened());
    let elements = || {
        let mut elements = vec![PathElement::MoveTo(Point::new(points[0][0], points[0][1]))];
        elements.extend(
            points[1..]
                .iter()
                .map(|point| PathElement::LineTo(Point::new(point[0], point[1]))),
        );
        elements.push(PathElement::Close);
        Some(elements)
    };
    let matrix = std::mem::replace(&mut context.matrix, FloatMatrix4x4::identity());
    let coverage = path_coverage(context, &key, FillRule::NonZero, bounds, 0, elements);
    context.matrix = matrix;
    let Some(coverage) = coverage? else {
        return Ok(());
    };
    let paint = fill.paint(context.gradients, context.dither_origin, None)?;
    out.push(ShapeDraw::FillCoverage {
        coverage,
        paint,
        opacity: fill.opacity(),
        blend_mode,
    });
    Ok(())
}

pub(super) fn fill_rounded_rect(
    context: &mut ShapeContext<'_>,
    rect: Rect,
    radii: CornerRadii,
    color: Color,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    fill_shape(context, rect, radii, &Fill::Color(color), BlendMode::SourceOver, out)
}

pub(super) fn fill_shape(
    context: &mut ShapeContext<'_>,
    rect: Rect,
    radii: CornerRadii,
    fill: &Fill,
    blend_mode: BlendMode,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    if !has_radii(radii) {
        let rect = FloatRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        };
        return fill_rect(context, rect, fill, blend_mode, true, out);
    }
    if fill.draws_nothing(blend_mode) {
        return Ok(());
    }
    let placed = if matches!(fill, Fill::Color(_)) {
        placing_clipped(&context.matrix)
    } else {
        placing(&context.matrix, rect)?
    };
    let in_pixels = match placed {
        Placing::Pixels { matrix } => Some(matrix),
        Placing::Transformed(_) => None,
    };
    let paint = fill.paint(context.gradients, context.dither_origin, in_pixels.as_ref())?;
    let (rect, radii, transform) = mapped_rounded_rect(&context.matrix, rect, radii);
    out.push(ShapeDraw::FillRoundedRect {
        rect,
        radii,
        transform,
        paint,
        blend_mode,
    });
    Ok(())
}

fn has_radii(radii: CornerRadii) -> bool {
    [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left]
        .iter()
        .any(|corner| corner.horizontal > 0.0 && corner.vertical > 0.0)
}

pub(super) fn ring(
    context: &mut ShapeContext<'_>,
    command: &FillRoundedRectRing,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    if command.color.alpha() == 0 {
        return Ok(());
    }
    let [top, right, bottom, left] = command.widths_within_rect();
    let rect = command.rect;
    let inner = IntRect::new(
        rect.x + left,
        rect.y + top,
        rect.width - left - right,
        rect.height - top - bottom,
    );
    let outer = to_gpu_float_rect(rect);
    let radii = radii_of(command.corner_radii);
    let inner_corner = |corner: libgfx_rust::CornerRadius, horizontal_width: i32, vertical_width: i32| {
        CornerRadius::new(
            (corner.horizontal_radius - horizontal_width).max(0) as f32,
            (corner.vertical_radius - vertical_width).max(0) as f32,
        )
    };
    let corners = command.corner_radii;
    let inner_radii = CornerRadii {
        top_left: inner_corner(corners.top_left, left, top),
        top_right: inner_corner(corners.top_right, right, top),
        bottom_right: inner_corner(corners.bottom_right, right, bottom),
        bottom_left: inner_corner(corners.bottom_left, left, bottom),
    };
    outlined(
        context,
        outer,
        to_gpu_float_rect(inner),
        radii,
        inner_radii,
        command.color,
        out,
    )
}

/// Cached affine coverage moves by whole pixels. A perspective path is mapped into pixels before rasterization.
pub(super) fn path_coverage<I: IntoIterator<Item = PathElement>>(
    context: &mut ShapeContext<'_>,
    key: &[u8],
    fill_rule: FillRule,
    local: [f32; 4],
    margin: i32,
    elements: impl FnOnce() -> Option<I>,
) -> Result<Option<Rc<Coverage>>, LeafFallback> {
    sampled_path_coverage(context, key, fill_rule, local, margin, || {
        Some((elements()?, Sampling::Area))
    })
}

/// Area coverage adds the contributions of coincident edges, so a path with those edges uses supersampling.
pub(super) fn path_coverage_sampled_where_edges_coincide(
    context: &mut ShapeContext<'_>,
    key: &[u8],
    fill_rule: FillRule,
    local: [f32; 4],
    path: &Path,
) -> Result<Option<Rc<Coverage>>, LeafFallback> {
    sampled_path_coverage(context, key, fill_rule, local, 0, || {
        let elements = path_elements(path.verbs().iter().copied(), path.points(), path.conic_weights());
        let sampling = if has_coinciding_edges(path) {
            Sampling::Supersampled
        } else {
            Sampling::Area
        };
        Some((elements, sampling))
    })
}

/// The most segments of a path that `has_coinciding_edges()` looks at. A path with more counts as without.
const MOST_SEGMENTS_TO_MATCH: usize = 1 << 16;

/// Whether segments of the path lie on each other for more than a quarter of a unit, as where a path goes over its own
/// lines again: lines on the same line whose extents overlap, or curves with the same points, in either direction.
pub(super) fn has_coinciding_edges(path: &Path) -> bool {
    use libgfx_rust::path::PathVerb;
    use std::collections::HashMap;
    // Lines by their direction, turned to point right, and their distance from the origin, in steps of these sizes.
    const DIRECTION_STEP: f32 = 1e-4;
    const DISTANCE_STEP: f32 = 0.05;
    const LEAST_OVERLAP: f32 = 0.25;
    let mut lines: HashMap<(i64, i64, i64), Vec<(f32, f32)>> = HashMap::new();
    let mut curves: std::collections::HashSet<Vec<u32>> = std::collections::HashSet::new();
    let points = path.points();
    let weights = path.conic_weights();
    let (mut next, mut next_weight, mut segments) = (0, 0, 0);
    let mut current = FloatPoint { x: 0.0, y: 0.0 };
    let mut start = current;
    let mut add_line = |from: FloatPoint, to: FloatPoint| -> bool {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let length = ak::math::hypot(dx, dy);
        if !(length > LEAST_OVERLAP && length.is_finite()) {
            return false;
        }
        let (mut ux, mut uy) = (dx / length, dy / length);
        if ux < 0.0 || (ux == 0.0 && uy < 0.0) {
            (ux, uy) = (-ux, -uy);
        }
        let distance = -uy * from.x + ux * from.y;
        let (a, b) = (ux * from.x + uy * from.y, ux * to.x + uy * to.y);
        let extent = (a.min(b), a.max(b));
        let key = (
            (ux / DIRECTION_STEP).round() as i64,
            (uy / DIRECTION_STEP).round() as i64,
            (distance / DISTANCE_STEP).round() as i64,
        );
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dd in -1..=1 {
                    let Some(known) = lines.get(&(key.0 + dx, key.1 + dy, key.2 + dd)) else {
                        continue;
                    };
                    if known
                        .iter()
                        .any(|other| extent.1.min(other.1) - extent.0.max(other.0) > LEAST_OVERLAP)
                    {
                        return true;
                    }
                }
            }
        }
        lines.entry(key).or_default().push(extent);
        false
    };
    for verb in path.verbs() {
        let count = verb.stored_point_count();
        let Some(stored) = points.get(next..next + count) else {
            break;
        };
        next += count;
        segments += 1;
        if segments > MOST_SEGMENTS_TO_MATCH {
            return false;
        }
        match verb {
            PathVerb::Move => {
                current = stored[0];
                start = current;
            }
            PathVerb::Line => {
                if add_line(current, stored[0]) {
                    return true;
                }
                current = stored[0];
            }
            PathVerb::Close => {
                if add_line(current, start) {
                    return true;
                }
                current = start;
            }
            PathVerb::Quad | PathVerb::Conic | PathVerb::Cubic => {
                let mut curve: Vec<FloatPoint> = std::iter::once(current).chain(stored.iter().copied()).collect();
                let end = stored[count - 1];
                // The same curve the other way round has its points in the other order.
                if (curve[0].x, curve[0].y) > (end.x, end.y) {
                    curve.reverse();
                }
                let mut key: Vec<u32> = curve
                    .iter()
                    .flat_map(|point| [point.x.to_bits(), point.y.to_bits()])
                    .collect();
                key.push(*verb as u32);
                if *verb == PathVerb::Conic {
                    key.push(weights.get(next_weight).map_or(0, |weight| weight.to_bits()));
                    next_weight += 1;
                }
                if !curves.insert(key) {
                    return true;
                }
                current = end;
            }
        }
    }
    false
}

fn sampled_path_coverage<I: IntoIterator<Item = PathElement>>(
    context: &mut ShapeContext<'_>,
    key: &[u8],
    fill_rule: FillRule,
    local: [f32; 4],
    margin: i32,
    path: impl FnOnce() -> Option<(I, Sampling)>,
) -> Result<Option<Rc<Coverage>>, LeafFallback> {
    let Some(region) = coverage_region(context, local, margin) else {
        return Ok(None);
    };
    let coverage = match affine_of(&context.matrix) {
        Some(transform) => {
            let fill = PathFill {
                key,
                transform,
                fill_rule,
                region,
            };
            context
                .coverages
                .sampled_coverage_with_parts(&fill, context.path_parts, path)
        }
        None => {
            let cuts_viewer = path_needs_viewer_clip(&context.matrix, local);
            let mut key = key.to_vec();
            push_floats_key(&mut key, context.matrix.elements.as_flattened());
            let fill = PathFill {
                key: &key,
                transform: AffineTransform::IDENTITY,
                fill_rule,
                region,
            };
            let matrix = context.matrix;
            context.coverages.sampled_coverage(&fill, || {
                let (elements, sampling) = path()?;
                let projected = if cuts_viewer {
                    clipped_projected_path(elements, &matrix, region)
                } else {
                    projected_path(elements, &matrix)
                };
                Some((projected?, sampling))
            })
        }
    };
    coverage.map(Some).map_err(|failure| match failure {
        CoverageFailure::Refused => LeafFallback::PathRefused,
        CoverageFailure::NoPath => LeafFallback::FlatPlane,
    })
}

/// As `path_coverage()`, where `make` makes the coverage from fills of paths in the local space, see `Fills`. Only
/// under a matrix without perspective.
pub(super) fn made_path_coverage(
    context: &mut ShapeContext<'_>,
    key: &[u8],
    local: [f32; 4],
    margin: i32,
    make: impl FnOnce(&mut Fills<'_>) -> Result<Coverage, CoverageFailure>,
) -> Result<Option<Rc<Coverage>>, LeafFallback> {
    let transform = affine_of(&context.matrix).ok_or(LeafFallback::FlatPlane)?;
    let Some(region) = coverage_region(context, local, margin) else {
        return Ok(None);
    };
    let fill = PathFill {
        key,
        transform,
        fill_rule: FillRule::NonZero,
        region,
    };
    context
        .coverages
        .made_coverage_with_parts(&fill, context.path_parts, make)
        .map(Some)
        .map_err(|failure| match failure {
            CoverageFailure::Refused => LeafFallback::PathRefused,
            CoverageFailure::NoPath => LeafFallback::FlatPlane,
        })
}

/// Coverage includes a pixel around the bounds. Large coverage is cut to the scissor.
fn coverage_region(context: &ShapeContext<'_>, local: [f32; 4], margin: i32) -> Option<GpuIntRect> {
    let mapped = map_rect_4x4(&context.matrix, local);
    let edges = if mapped.iter().all(|edge| edge.is_finite()) {
        mapped.map(f64::from)
    } else if context.path_parts && local.iter().all(|edge| edge.is_finite()) {
        let map = affine_of(&context.matrix)?;
        let [a, b, c, d, x, y] = [map.a, map.b, map.c, map.d, map.e, map.f].map(f64::from);
        let [left, top, right, bottom] = local.map(f64::from);
        [(left, top), (left, bottom), (right, top), (right, bottom)]
            .into_iter()
            .map(|(u, v)| (a * u + c * v + x, b * u + d * v + y))
            .fold(
                [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
                |[left, top, right, bottom], (x, y)| [left.min(x), top.min(y), right.max(x), bottom.max(y)],
            )
    } else {
        return None;
    };
    if !edges.iter().all(|edge| edge.is_finite()) {
        return None;
    }
    let clamp = |value: f64| value.clamp(-1e9, 1e9) as i64;
    let bounds = [
        clamp(edges[0].floor()) - 1,
        clamp(edges[1].floor()) - 1,
        clamp(edges[2].ceil()) + 1,
        clamp(edges[3].ceil()) + 1,
    ];
    let within = |rect: IntRect| {
        let left = bounds[0].max(i64::from(rect.x));
        let top = bounds[1].max(i64::from(rect.y));
        let right = bounds[2].min(i64::from(rect.x) + i64::from(rect.width));
        let bottom = bounds[3].min(i64::from(rect.y) + i64::from(rect.height));
        (left < right && top < bottom).then_some([left, top, right, bottom])
    };
    let whole = within(context.target.inflated(margin, margin))?;
    let pixels = (whole[2] - whole[0]) * (whole[3] - whole[1]);
    let [left, top, right, bottom] = if pixels <= MOST_PIXELS_OF_WHOLE_COVERAGE {
        whole
    } else {
        within(context.scissor.inflated(margin, margin))?
    };
    Some(GpuIntRect::new(
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    ))
}

pub(super) fn span_bytes(payload: &[u8], span: DisplayListDataSpan) -> Result<&[u8], LeafFallback> {
    let start = span.offset as usize;
    payload
        .get(start..start + span.size as usize)
        .ok_or(LeafFallback::InvalidCommand)
}

pub(super) fn path_bounds(path: &Path) -> Option<[f32; 4]> {
    let first = path.points().first()?;
    Some(
        path.points()
            .iter()
            .fold([first.x, first.y, first.x, first.y], |rect, point| {
                [
                    rect[0].min(point.x),
                    rect[1].min(point.y),
                    rect[2].max(point.x),
                    rect[3].max(point.y),
                ]
            }),
    )
}

fn fill_of_path(
    (context, out): (&mut ShapeContext<'_>, &mut Shapes),
    paint_kind: PathPaintKind,
    color: Color,
    style: &DisplayListPaintStyle,
    bounds: FloatRect,
    opacity: f32,
    payload: &[u8],
) -> Result<Fill, LeafFallback> {
    if paint_kind == PathPaintKind::Color {
        return Ok(Fill::Color(color));
    }
    let fill = if style.paint_style_type == DisplayListPaintStyleType::Pattern {
        gradient_draws::fill_of_pattern(style, opacity, context.pattern.as_ref(), &mut out.missing_pattern)?
    } else {
        gradient_draws::fill_of_paint_style(context.gradients, style, bounds, opacity, payload)?
    };
    // The coverage is in pixels of the target, where a gradient takes no perspective.
    if affine_of(&context.matrix).is_none() {
        return Err(LeafFallback::FlatPlane);
    }
    Ok(fill)
}

pub(super) fn fill_path(
    context: &mut ShapeContext<'_>,
    command: &FillPath,
    payload: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let antialias = command.should_anti_alias != ShouldAntiAlias::No;
    let fill = fill_of_path(
        (context, out),
        command.paint_kind,
        command.color,
        &command.paint_style,
        command.path_bounding_rect,
        command.opacity,
        payload,
    )?;
    let blend_mode = BlendMode::SourceOver;
    if fill.draws_nothing(blend_mode) {
        return Ok(());
    }
    // A path that is a rect, a rounded rect or an ellipse fills that shape. A fill with an opacity takes the coverage,
    // which takes the opacity.
    if antialias
        && fill.opacity() == 1.0
        && let Some((rect, radii)) =
            shape_of_path(command.shape, payload).and_then(|shape| rounded_rect_of_shape(&shape.shape))
    {
        return fill_shape(context, rect, radii, &fill, blend_mode, out);
    }
    let bytes = span_bytes(payload, command.path_data)?;
    let path = Path::from_serialized_bytes(bytes);
    let Some(local) = path_bounds(&path) else {
        return Ok(());
    };
    let (kind, sampling) = if antialias {
        (b'f', Sampling::Area)
    } else {
        (b'a', Sampling::Aliased)
    };
    let mut key = vec![kind];
    key.extend_from_slice(bytes);
    let rule = fill_rule_of(command.winding_rule);
    let Some(coverage) = sampled_path_coverage(context, &key, rule, local, 0, || {
        Some((
            path_elements(path.verbs().iter().copied(), path.points(), path.conic_weights()),
            sampling,
        ))
    })?
    else {
        return Ok(());
    };
    let paint = fill.paint(context.gradients, context.dither_origin, Some(&context.matrix))?;
    out.push(ShapeDraw::FillCoverage {
        coverage,
        paint,
        opacity: fill.opacity(),
        blend_mode,
    });
    Ok(())
}

const MOST_SUBPATHS_TO_COMPARE: usize = 256;

/// Whether the strokes of two subpaths can cover the same pixels: the bounds of their points, grown by how far the
/// stroke reaches, meet.
fn subpaths_overlap(path: &Path, reach: f32) -> bool {
    use libgfx_rust::path::PathVerb;
    let points = path.points();
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    let mut current: Option<([f32; 4], bool)> = None;
    let mut index = 0;
    for verb in path.verbs() {
        let count = verb.stored_point_count();
        if *verb == PathVerb::Move {
            if let Some((rect, true)) = current.take() {
                boxes.push(rect);
            }
            current = Some((
                [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
                false,
            ));
        }
        if let Some((rect, has_segment)) = current.as_mut() {
            *has_segment |= !matches!(verb, PathVerb::Move | PathVerb::Close);
            for point in points.iter().skip(index).take(count) {
                *rect = [
                    rect[0].min(point.x),
                    rect[1].min(point.y),
                    rect[2].max(point.x),
                    rect[3].max(point.y),
                ];
            }
        }
        index += count;
        if boxes.len() > MOST_SUBPATHS_TO_COMPARE {
            return true;
        }
    }
    if let Some((rect, true)) = current {
        boxes.push(rect);
    }
    for (index, a) in boxes.iter().enumerate() {
        for b in &boxes[index + 1..] {
            if a[0] - reach <= b[2] + reach
                && b[0] - reach <= a[2] + reach
                && a[1] - reach <= b[3] + reach
                && b[1] - reach <= a[3] + reach
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn outline_scale(matrix: &FloatMatrix4x4) -> f32 {
    let [[a, c, ..], [b, d, ..], ..] = matrix.elements;
    let scale = ((a * a + b * b + c * c + d * d) / 2.0).sqrt();
    if scale.is_finite() {
        scale.clamp(1.0, 256.0)
    } else {
        1.0
    }
}

/// The stroker follows curves with lines, so it works in scaled local coordinates for accurate flattening in target pixels.
fn outline_of_stroke(path: &Path, style: &StrokeStyle, scale: f32) -> (Path, bool) {
    if scale == 1.0 {
        return path.stroke_to_fill_for_rasterizer(style);
    }
    let (outline, overlaps) = path
        .copy_transformed([scale, 0.0, 0.0, scale, 0.0, 0.0])
        .stroke_to_fill_for_rasterizer(&scaled_stroke_style(style, scale));
    (
        outline.copy_transformed([1.0 / scale, 0.0, 0.0, 1.0 / scale, 0.0, 0.0]),
        overlaps,
    )
}

fn scaled_stroke_style(style: &StrokeStyle, scale: f32) -> StrokeStyle {
    StrokeStyle {
        thickness: style.thickness * scale,
        dash_array: style.dash_array.iter().map(|length| length * scale).collect(),
        dash_offset: style.dash_offset * scale,
        ..style.clone()
    }
}

/// `reach` is the maximum distance the stroke extends past the path, in local units.
pub(super) fn sampled_outline_of_stroke(path: &Path, style: &StrokeStyle, scale: f32, reach: f32) -> (Path, Sampling) {
    let (outline, pieces_overlap) = outline_of_stroke(path, style, scale);
    let sampling = if pieces_overlap || subpaths_overlap(path, reach) {
        Sampling::Supersampled
    } else {
        Sampling::Area
    };
    (outline, sampling)
}

pub(super) struct Stroke<'a> {
    pub path: Path,
    pub style: StrokeStyle,
    pub fill: Fill,
    pub key: &'a [u8],
    pub blend_mode: BlendMode,
    pub sampling: OverlapSampling,
    /// How many pixels around the target a blur of the coverage can bring into it, see `path_coverage()`.
    pub margin: i32,
}

/// Overlapping pieces can count the same area twice, so their coverage takes samples instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlapSampling {
    /// Wherever pieces can overlap: where the stroker tells that pieces of a subpath overlap, or where the bounds of two
    /// subpaths meet.
    WherePiecesOverlap,
    /// Where path edges coincide or the two caps of an open subpath share an endpoint.
    WhereEdgesCoincide,
}

fn has_coinciding_open_ends(path: &Path) -> bool {
    use libgfx_rust::path::PathVerb;
    let mut points = path.points();
    let mut start = None;
    let mut end = None;
    for verb in path.verbs() {
        let Some((segment, rest)) = points.split_at_checked(verb.stored_point_count()) else {
            return false;
        };
        points = rest;
        match verb {
            PathVerb::Move => {
                if start.is_some() && start == end {
                    return true;
                }
                start = segment.first();
                end = None;
            }
            PathVerb::Close => {
                start = None;
                end = None;
            }
            _ => end = segment.last(),
        }
    }
    start.is_some() && start == end
}

pub(super) fn stroke(context: &mut ShapeContext<'_>, stroke: Stroke<'_>, out: &mut Shapes) -> Result<(), LeafFallback> {
    stroke_with_antialiasing(context, stroke, true, out)
}

fn stroke_with_antialiasing(
    context: &mut ShapeContext<'_>,
    stroke: Stroke<'_>,
    antialias: bool,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let style = &stroke.style;
    if style.thickness.is_nan() || style.thickness <= 0.0 {
        return Ok(());
    }
    if stroke.fill.draws_nothing(stroke.blend_mode) {
        return Ok(());
    }
    let Some(bounds) = path_bounds(&stroke.path) else {
        return Ok(());
    };
    // How far the stroke reaches past the path, as in StrokePath::bounding_rect().
    let mut reach = 1.0f32;
    if style.join_style == JoinStyle::Miter {
        reach = reach.max(style.miter_limit);
    }
    if style.cap_style == CapStyle::Square {
        reach = reach.max(std::f32::consts::SQRT_2);
    }
    let reach = style.thickness / 2.0 * reach;
    let local = [
        bounds[0] - reach,
        bounds[1] - reach,
        bounds[2] + reach,
        bounds[3] + reach,
    ];
    let scale = outline_scale(&context.matrix);
    let scale = if context.path_parts
        && bounds
            .into_iter()
            .chain([style.thickness, style.dash_offset])
            .chain(style.dash_array.iter().copied())
            .any(|value| !(value * scale).is_finite())
    {
        1.0
    } else {
        scale
    };
    let make_outline = || match stroke.sampling {
        _ if !antialias => (outline_of_stroke(&stroke.path, style, scale).0, Sampling::Aliased),
        OverlapSampling::WherePiecesOverlap => sampled_outline_of_stroke(&stroke.path, style, scale, reach),
        OverlapSampling::WhereEdgesCoincide => {
            let (outline, overlaps) = outline_of_stroke(&stroke.path, style, scale);
            let caps_coincide = overlaps
                && style.cap_style != CapStyle::Butt
                && style.dash_array.is_empty()
                && has_coinciding_open_ends(&stroke.path);
            let sampling = if caps_coincide || has_coinciding_edges(&stroke.path) {
                Sampling::Supersampled
            } else {
                Sampling::Area
            };
            (outline, sampling)
        }
    };
    let (local, prepared) = if context.path_parts && !local.iter().all(|edge| edge.is_finite()) {
        let prepared = make_outline();
        let Some(local) = path_bounds(&prepared.0) else {
            return Ok(());
        };
        (local, Some(prepared))
    } else {
        if !reach.is_finite() {
            return Err(LeafFallback::InvalidCommand);
        }
        (local, None)
    };
    let mut key = stroke.key.to_vec();
    push_floats_key(
        &mut key,
        &[
            style.thickness,
            style.miter_limit,
            style.dash_offset,
            style.dash_array.len() as f32,
        ],
    );
    key.extend_from_slice(&[style.cap_style as u8, style.join_style as u8, u8::from(antialias)]);
    push_floats_key(&mut key, &style.dash_array);
    let coverage = sampled_path_coverage(context, &key, FillRule::NonZero, local, stroke.margin, || {
        let (outline, sampling) = prepared.unwrap_or_else(make_outline);
        let elements = path_elements(outline.verbs().to_vec(), outline.points(), outline.conic_weights());
        Some((elements.collect::<Vec<_>>(), sampling))
    })?;
    let Some(coverage) = coverage else {
        return Ok(());
    };
    let paint = stroke
        .fill
        .paint(context.gradients, context.dither_origin, Some(&context.matrix))?;
    out.push(ShapeDraw::FillCoverage {
        coverage,
        paint,
        opacity: stroke.fill.opacity(),
        blend_mode: stroke.blend_mode,
    });
    Ok(())
}

pub(super) fn stroke_path(
    context: &mut ShapeContext<'_>,
    command: &StrokePath,
    payload: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let fill = fill_of_path(
        (context, out),
        command.paint_kind,
        command.color,
        &command.paint_style,
        command.path_bounding_rect,
        command.opacity,
        payload,
    )?;
    let bytes = span_bytes(payload, command.path_data)?;
    let dash_bytes = span_bytes(payload, command.dash_array)?;
    let dash_array: Vec<f32> = dash_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_ne_bytes(*chunk))
        .collect();
    let antialias = command.should_anti_alias != ShouldAntiAlias::No;
    if let Fill::Color(color) = fill
        && dash_array.is_empty()
        && antialias
        && let Some((outer, outer_radii, inner, inner_radii)) =
            shape_of_path(command.shape, payload).and_then(|shape| {
                ring_of_stroke(
                    &shape,
                    command.thickness,
                    command.cap_style,
                    command.join_style,
                    command.miter_limit,
                )
            })
    {
        return outlined(context, outer, inner, outer_radii, inner_radii, color, out);
    }
    let mut key = vec![b's'];
    key.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    key.extend_from_slice(bytes);
    stroke_with_antialiasing(
        context,
        Stroke {
            path: Path::from_serialized_bytes(bytes),
            style: StrokeStyle {
                thickness: command.thickness,
                cap_style: command.cap_style,
                join_style: command.join_style,
                miter_limit: command.miter_limit,
                dash_array,
                dash_offset: command.dash_offset,
            },
            fill,
            key: &key,
            blend_mode: BlendMode::SourceOver,
            sampling: OverlapSampling::WherePiecesOverlap,
            margin: 0,
        },
        antialias,
        out,
    )
}

/// The shape of a path command of a tape that passed validation, unless it has none or has a transform.
fn shape_of_path(shape: PathShape, payload: &[u8]) -> Option<ShapeOfPath> {
    ShapeOfPath::read(shape, payload).filter(|shape| shape.transform.is_none())
}

/// The outer and inner shapes grow or shrink by half the width. A square corner needs a miter limit of at least sqrt(2), or a round join.
pub(super) fn ring_of_stroke(
    shape: &ShapeOfPath,
    thickness: f32,
    cap_style: CapStyle,
    join_style: JoinStyle,
    miter_limit: f32,
) -> Option<(Rect, CornerRadii, Rect, CornerRadii)> {
    let half = thickness / 2.0;
    if let Shape::Ellipse { radii, .. } = shape.shape {
        // An outline that is not closed has caps at its ends, which meet.
        let closed = shape.path_form == PathShapePathForm::Closed || cap_style == CapStyle::Butt;
        if radii.width != radii.height || !closed {
            return None;
        }
    }
    let (rect, radii) = rounded_rect_of_shape(&shape.shape)?;
    // A shape without area is stroked as a line, with caps.
    if thickness.is_nan() || thickness <= 0.0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    let join = match join_style {
        JoinStyle::Miter if miter_limit >= std::f32::consts::SQRT_2 => 0.0,
        JoinStyle::Round => half,
        _ => -1.0,
    };
    let mut outer_radii = radii;
    let mut inner_radii = radii;
    for (outer, inner) in [
        (&mut outer_radii.top_left, &mut inner_radii.top_left),
        (&mut outer_radii.top_right, &mut inner_radii.top_right),
        (&mut outer_radii.bottom_right, &mut inner_radii.bottom_right),
        (&mut outer_radii.bottom_left, &mut inner_radii.bottom_left),
    ] {
        if outer.horizontal > 0.0 && outer.vertical > 0.0 {
            *outer = CornerRadius::new(outer.horizontal + half, outer.vertical + half);
            *inner = CornerRadius::new((inner.horizontal - half).max(0.0), (inner.vertical - half).max(0.0));
        } else if join >= 0.0 {
            *outer = CornerRadius::new(join, join);
            *inner = CornerRadius::new(0.0, 0.0);
        } else {
            return None;
        }
    }
    let outer = Rect::new(
        rect.x - half,
        rect.y - half,
        rect.width + 2.0 * half,
        rect.height + 2.0 * half,
    );
    let inner = Rect::new(
        rect.x + half,
        rect.y + half,
        rect.width - 2.0 * half,
        rect.height - 2.0 * half,
    );
    Some((outer, outer_radii, inner, inner_radii))
}

/// The glyph stroke uses the initial values of SVG: miter joins of limit 4 and butt caps. `key` identifies the outlines.
pub(super) fn stroke_glyphs(
    context: &mut ShapeContext<'_>,
    outlines: Path,
    thickness: f32,
    color: Color,
    key: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    stroke(
        context,
        Stroke {
            path: outlines,
            style: StrokeStyle {
                thickness,
                cap_style: CapStyle::Butt,
                join_style: JoinStyle::Miter,
                miter_limit: 4.0,
                dash_array: Vec::new(),
                dash_offset: 0.0,
            },
            fill: Fill::Color(color),
            key,
            blend_mode: BlendMode::SourceOver,
            sampling: OverlapSampling::WherePiecesOverlap,
            margin: 0,
        },
        out,
    )
}

pub(super) fn glyph_coverage(
    context: &mut ShapeContext<'_>,
    path: &Path,
    key: &[u8],
    bold: f32,
    margin: i32,
) -> Result<Option<Rc<Coverage>>, LeafFallback> {
    let Some(bounds) = path_bounds(path) else {
        return Ok(None);
    };
    if !(bold > 0.0 && bold.is_finite()) {
        return path_coverage(context, key, FillRule::NonZero, bounds, margin, || {
            Some(path_elements(
                path.verbs().iter().copied(),
                path.points(),
                path.conic_weights(),
            ))
        });
    }
    let style = StrokeStyle {
        thickness: bold,
        cap_style: CapStyle::Butt,
        join_style: JoinStyle::Miter,
        miter_limit: 4.0,
        dash_array: Vec::new(),
        dash_offset: 0.0,
    };
    let (stroke, _) = outline_of_stroke(path, &style, outline_scale(&context.matrix));
    let Some(edges) = path_bounds(&stroke) else {
        return glyph_coverage(context, path, key, 0.0, margin);
    };
    let bounds = [
        bounds[0].min(edges[0]),
        bounds[1].min(edges[1]),
        bounds[2].max(edges[2]),
        bounds[3].max(edges[3]),
    ];
    let mut key = key.to_vec();
    key.push(b'b');
    push_floats_key(&mut key, &[bold]);
    made_path_coverage(context, &key, bounds, margin, |fills| {
        let mut fill = |outline: &Path| {
            let elements = path_elements(
                outline.verbs().iter().copied(),
                outline.points(),
                outline.conic_weights(),
            );
            fills.fill(elements, FillRule::NonZero, Sampling::Supersampled)
        };
        let core = fill(path)?;
        let stroke = fill(&stroke)?;
        fills.combine(&core, &stroke, compositor_renderer::CoverageOp::Union)
    })
}

/// The outlines of glyphs filled with antialiasing and the nonzero rule.
pub(super) fn fill_glyphs(
    context: &mut ShapeContext<'_>,
    outlines: Path,
    color: Color,
    key: &[u8],
    bold: f32,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let mut key = key.to_vec();
    key.push(b'f');
    let coverage = glyph_coverage(context, &outlines, &key, bold, 0)?;
    let Some(coverage) = coverage else {
        return Ok(());
    };
    let fill = Fill::Color(color);
    let paint = fill.paint(context.gradients, context.dither_origin, Some(&context.matrix))?;
    out.push(ShapeDraw::FillCoverage {
        coverage,
        paint,
        opacity: 1.0,
        blend_mode: BlendMode::SourceOver,
    });
    Ok(())
}

pub(super) fn line(context: &mut ShapeContext<'_>, command: &DrawLine, out: &mut Shapes) -> Result<(), LeafFallback> {
    let thickness = command.thickness as f32;
    let mut from = FloatPoint {
        x: command.from.x as f32,
        y: command.from.y as f32,
    };
    let mut to = FloatPoint {
        x: command.to.x as f32,
        y: command.to.y as f32,
    };
    let distance = if command.from == command.to {
        0.0
    } else {
        ak::math::hypot(from.x - to.x, from.y - to.y)
    };
    let direction = || {
        let (x, y) = (to.x - from.x, to.y - from.y);
        let length = ak::math::hypot(x, y);
        (x / length, y / length)
    };
    let (cap_style, dash_array) = match command.style {
        LineStyle::Solid => (CapStyle::Butt, Vec::new()),
        LineStyle::Dotted => {
            if command.thickness <= 0 {
                return Ok(());
            }
            let dot_count = (distance / (thickness * 2.0)).floor();
            if dot_count < 1.0 {
                let half = thickness * 0.5;
                let rect = Rect::new(from.x - half, from.y - half, thickness, thickness);
                return fill_rounded_rect(context, rect, CornerRadii::uniform(thickness * 0.5), command.color, out);
            }
            let interval = distance / dot_count;
            let (x, y) = direction();
            to.x += x * (interval / 2.0);
            to.y += y * (interval / 2.0);
            (CapStyle::Round, vec![0.0, interval])
        }
        LineStyle::Dashed => {
            if distance == 0.0 || command.thickness <= 0 {
                return Ok(());
            }
            let length = distance + thickness;
            let dash_count = (length / thickness / 4.0).floor() * 2.0 + 1.0;
            let interval = length / dash_count;
            let (x, y) = direction();
            from.x -= x * (thickness / 2.0);
            from.y -= y * (thickness / 2.0);
            to.x += x * (thickness / 2.0);
            to.y += y * (thickness / 2.0);
            (CapStyle::Butt, vec![interval, interval])
        }
    };
    let mut path = Path::new();
    path.move_to(from);
    path.line_to(to);
    let mut key = vec![b'l'];
    push_floats_key(&mut key, &[from.x, from.y, to.x, to.y]);
    stroke(
        context,
        Stroke {
            path,
            style: StrokeStyle {
                thickness,
                cap_style,
                join_style: JoinStyle::Miter,
                miter_limit: 4.0,
                dash_array,
                dash_offset: 0.0,
            },
            fill: Fill::Color(command.color),
            key: &key,
            blend_mode: BlendMode::SourceOver,
            sampling: OverlapSampling::WherePiecesOverlap,
            margin: 0,
        },
        out,
    )
}

pub(super) fn ellipse(
    context: &mut ShapeContext<'_>,
    command: &DrawEllipse,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let rect = command.rect;
    if rect.width <= 0 || rect.height <= 0 {
        return Ok(());
    }
    let (rx, ry) = (rect.width as f32 / 2.0, rect.height as f32 / 2.0);
    let (cx, cy) = (rect.x as f32 + rx, rect.y as f32 + ry);
    let mut path = Path::new();
    path.move_to(FloatPoint { x: cx + rx, y: cy });
    let radii = libgfx_rust::FloatSize { width: rx, height: ry };
    path.elliptical_arc_to(FloatPoint { x: cx - rx, y: cy }, radii, 0.0, false, true);
    path.elliptical_arc_to(FloatPoint { x: cx + rx, y: cy }, radii, 0.0, false, true);
    path.close();
    let mut key = vec![b'e'];
    push_floats_key(
        &mut key,
        &[rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32],
    );
    stroke(
        context,
        Stroke {
            path,
            style: StrokeStyle {
                thickness: command.thickness as f32,
                cap_style: CapStyle::Butt,
                join_style: JoinStyle::Miter,
                miter_limit: 4.0,
                dash_array: Vec::new(),
                dash_offset: 0.0,
            },
            fill: Fill::Color(command.color),
            key: &key,
            blend_mode: BlendMode::SourceOver,
            sampling: OverlapSampling::WherePiecesOverlap,
            margin: 0,
        },
        out,
    )
}

/// The ring subtracts inner coverage from outer coverage, which preserves area where both edges cross the same pixel.
pub(super) fn outlined(
    context: &mut ShapeContext<'_>,
    outer: Rect,
    inner: Rect,
    radii: CornerRadii,
    inner_radii: CornerRadii,
    color: Color,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    if color.alpha() == 0 {
        return Ok(());
    }
    if inner.width <= 0.0 || inner.height <= 0.0 {
        return fill_rounded_rect(context, outer, radii, color, out);
    }
    placing(&context.matrix, outer)?;
    placing(&context.matrix, inner)?;
    let (rect, radii, transform) = mapped_rounded_rect(&context.matrix, outer, radii);
    let (inner, inner_radii, _) = mapped_rounded_rect(&context.matrix, inner, inner_radii);
    out.push(ShapeDraw::Ring(RoundedRectRing {
        outer: RoundedRect { rect, radii },
        inner: RoundedRect {
            rect: inner,
            radii: inner_radii,
        },
        transform,
        paint: Paint::Color(gpu_color(color)),
        blend_mode: BlendMode::SourceOver,
    }));
    Ok(())
}

pub(super) fn scrollbar(
    context: &mut ShapeContext<'_>,
    scrollbar: &PresentedScrollbar,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let opacity = scrollbar.opacity;
    if opacity.is_nan() || opacity <= 0.0 {
        return Ok(());
    }
    let with_opacity = |color: Color| {
        let alpha = f32::from(color.alpha()) / 255.0 * opacity;
        color.with_alpha((alpha * 255.0).round().clamp(0.0, 255.0) as u8)
    };
    let gutter = with_opacity(scrollbar.track_color);
    if gutter.alpha() > 0 {
        fill_rect(
            context,
            scrollbar.gutter_rect,
            &Fill::Color(gutter),
            BlendMode::SourceOver,
            true,
            out,
        )?;
    }
    let thumb = scrollbar.thumb_rect;
    if thumb.width <= 0.0 || thumb.height <= 0.0 || !thumb.width.is_finite() || !thumb.height.is_finite() {
        return Ok(());
    }
    let radius = thumb.width.min(thumb.height) / 2.0;
    let thumb_rect = Rect::new(thumb.x, thumb.y, thumb.width, thumb.height);
    let fill = with_opacity(scrollbar.thumb_color);
    if fill.alpha() > 0 {
        fill_rounded_rect(context, thumb_rect, CornerRadii::uniform(radius), fill, out)?;
    }
    // The outline is a stroke of one unit along the rounded rect, so its radii grow and shrink by half a unit.
    let around = |by: f32| CornerRadii::uniform((radius + by).max(0.0));
    let outer = Rect::new(thumb.x - 0.5, thumb.y - 0.5, thumb.width + 1.0, thumb.height + 1.0);
    let inner = Rect::new(thumb.x + 0.5, thumb.y + 0.5, thumb.width - 1.0, thumb.height - 1.0);
    outlined(
        context,
        outer,
        inner,
        around(0.5),
        around(-0.5),
        with_opacity(scrollbar.thumb_outline_color),
        out,
    )
}

pub(super) fn to_gpu_float_rect(rect: IntRect) -> Rect {
    Rect::new(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32)
}

pub(super) fn to_gpu_int_rect(rect: IntRect) -> GpuIntRect {
    GpuIntRect::new(rect.x, rect.y, rect.width, rect.height)
}

pub(super) fn whole_pixels(edges: [f32; 4]) -> Option<IntRect> {
    if !edges
        .iter()
        .all(|edge| edge.is_finite() && *edge == edge.floor() && edge.abs() < 1e9)
    {
        return None;
    }
    let [left, top, right, bottom] = edges.map(|edge| edge as i32);
    Some(IntRect::new(left, top, right - left, bottom - top))
}
