/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A clip is a list of elements, each fixed in target pixels, so the transform of a later draw does not move it. The coverage of a clip
//! at a pixel is the product of the coverages of its elements: c for an element that intersects, and 1 - c for one that subtracts. Small
//! clips stay analytic, and clips that cannot use a scissor or an analytic form use masks.

use crate::coverage::Coverage;
use crate::draw::{CornerRadii, IntRect, Rect, Transform};
use crate::geometry::{Edges, intersect};
use crate::instance::{LocalOrigin, Projection, clamped_radii, rows_to_f32};
use crate::path::Point;
use crate::shadow::{coverage_bounds, device_bounds};
use ak::math::hypot;

pub(crate) const MAX_ANALYTIC_ELEMENTS: usize = 2;

/// The most times that one stored rounded rect of a clip counts, see the docs at the top. clip.wgsl has the same value.
const MAX_REPEATS: f32 = 3.0;

pub(crate) const MAX_ANALYTIC_POLYGONS: usize = 2;

/// clip.wgsl has the same values. The kind of a mask is CLIP_MASK plus the index of its page.
const CLIP_ANALYTIC: f32 = 0.0;
const CLIP_NOTHING: f32 = 1.0;
const CLIP_MASK: f32 = 2.0;
const SHAPE_ROUNDED_RECT: f32 = 0.0;
const SHAPE_POLYGON: f32 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipMode {
    #[default]
    Intersect,
    Difference,
}

#[derive(Clone, Copy, Debug)]
pub enum ClipShape<'a> {
    /// An antialiased rounded rect in local space. An empty rect or a transform that cannot be inverted has no pixels.
    RoundedRect {
        rect: Rect,
        radii: CornerRadii,
        transform: Transform,
    },
    /// The coverage of a path, at its place in target pixels, as `PathRasterizer::fill()` computes it for
    /// `Draw::FillCoverage`. Pixels outside its quads have no coverage.
    Coverage(&'a Coverage),
    /// A convex polygon in target pixels, not antialiased: a pixel is inside if its center is inside or on an edge.
    Polygon(&'a [Point]),
}

#[derive(Clone, Copy, Debug)]
pub struct ClipElement<'a> {
    pub shape: ClipShape<'a>,
    pub mode: ClipMode,
}

/// Within a draw list, the renderer knows a clip by its address: setting the same `&Clip` again reuses what the list made for it, such as its mask.
#[derive(Clone, Copy, Debug)]
pub struct Clip<'a> {
    pub elements: &'a [ClipElement<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mechanism {
    Scissor,
    Analytic,
    Mask,
}

pub(crate) struct PlannedClip<'a> {
    /// The target pixels outside which the clip has no coverage, as edges inside the target. None if it has no coverage at all.
    pub(crate) bounds: Option<Edges>,
    pub(crate) mechanism: Mechanism,
    /// The data of the clip for the data texture: a header, then the rounded rects and polygons. Empty for
    /// `Mechanism::Scissor`.
    pub(crate) texels: Vec<[f32; 4]>,
    pub(crate) coverages: Vec<(&'a Coverage, ClipMode)>,
}

pub(crate) fn plan<'a>(elements: impl IntoIterator<Item = ClipElement<'a>>, space: Edges) -> PlannedClip<'a> {
    let mut bounds = Some(space);
    let mut texels = vec![[0.0; 4]; 3];
    // Those boxes. None where they are not known, as for a shape that subtracts.
    let everything = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];
    let mut inside = Some([everything; 2]);
    let mut shapes = 0;
    let mut rounded_rects = 0;
    let mut polygons = 0;
    let mut coverages = Vec::new();
    let mut earlier: Vec<(ClipElement<'a>, Option<usize>)> = Vec::new();
    for element in elements {
        if let Some((other, header)) = earlier.iter().find(|(other, _)| is_same_element(other, &element)) {
            match (other.shape, header) {
                (ClipShape::RoundedRect { .. }, Some(header)) if texels[*header][2] < MAX_REPEATS => {
                    texels[*header][2] += 1.0;
                    continue;
                }
                // A repeat past the most counts is stored as an element of its own.
                (ClipShape::RoundedRect { .. }, Some(_)) => {}
                (ClipShape::RoundedRect { .. }, None) => continue,
                // A polygon covers a pixel fully or not at all, so a repeat changes nothing.
                (ClipShape::Polygon(_), _) => continue,
                (ClipShape::Coverage(coverage), _) => {
                    coverages.push((coverage, element.mode));
                    continue;
                }
            }
        }
        earlier.push((element, None));
        let intersects = element.mode == ClipMode::Intersect;
        let mode = if intersects { 0.0 } else { 1.0 };
        let Some(limit) = bounds else {
            break;
        };
        let mut element_bounds = None;
        match element.shape {
            ClipShape::RoundedRect { rect, radii, transform } => {
                let origin = LocalOrigin::of(rect, &transform);
                let projection = (!rect.is_empty_or_invalid())
                    .then(|| Projection::new(&origin.transform(&transform)))
                    .flatten();
                if let Some(projection) = projection {
                    let radii = clamped_radii(radii, rect);
                    if intersects
                        && radii.is_none()
                        && let Some(edges) = whole_pixel_rect(rect, &transform)
                    {
                        bounds = intersect(limit, edges);
                        continue;
                    }
                    element_bounds = device_bounds(rect, &transform, limit);
                    let (radii_x, radii_y) = radii.unwrap_or_default();
                    inside = match (inside, intersects) {
                        (Some(boxes), true) => inside_boxes(rect, radii_x, radii_y, &transform).map(|shape_boxes| {
                            std::array::from_fn(|index| {
                                let (a, b) = (boxes[index], shape_boxes[index]);
                                [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
                            })
                        }),
                        _ => None,
                    };
                    let [x, y, w] = rows_to_f32(&projection.target_to_local);
                    if let Some(last) = earlier.last_mut() {
                        last.1 = Some(texels.len());
                    }
                    texels.extend([
                        [SHAPE_ROUNDED_RECT, mode, 1.0, 0.0],
                        [x[0], x[1], x[2], 0.0],
                        [y[0], y[1], y[2], 0.0],
                        [w[0], w[1], w[2], 0.0],
                        origin.rect(rect).edges(),
                        radii_x,
                        radii_y,
                    ]);
                    shapes += 1;
                    rounded_rects += 1;
                }
            }
            ClipShape::Polygon(points) => {
                inside = match (inside, intersects) {
                    (Some(boxes), true) => polygon_inside_box(points).map(|polygon_box| {
                        boxes.map(|a| {
                            [
                                a[0].max(polygon_box[0]),
                                a[1].max(polygon_box[1]),
                                a[2].min(polygon_box[2]),
                                a[3].min(polygon_box[3]),
                            ]
                        })
                    }),
                    _ => None,
                };
                if let Some((planes, polygon_bounds)) = half_planes(points, limit) {
                    element_bounds = Some(polygon_bounds);
                    texels.push([SHAPE_POLYGON, mode, planes.len() as f32, 0.0]);
                    texels.extend(planes);
                    shapes += 1;
                    polygons += 1;
                }
            }
            ClipShape::Coverage(coverage) => {
                inside = None;
                element_bounds = coverage_bounds(coverage).and_then(|quads| intersect(quads, limit));
                if element_bounds.is_some() {
                    coverages.push((coverage, element.mode));
                }
            }
        }
        if intersects {
            bounds = element_bounds.and_then(|element_bounds| intersect(limit, element_bounds));
        }
    }
    let mechanism = if bounds.is_none() || (shapes == 0 && coverages.is_empty()) {
        Mechanism::Scissor
    } else if coverages.is_empty() && rounded_rects <= MAX_ANALYTIC_ELEMENTS && polygons <= MAX_ANALYTIC_POLYGONS {
        Mechanism::Analytic
    } else {
        Mechanism::Mask
    };
    if mechanism == Mechanism::Scissor {
        texels.clear();
    } else {
        let kind = if mechanism == Mechanism::Mask {
            CLIP_MASK
        } else {
            CLIP_ANALYTIC
        };
        texels[0] = [kind, shapes as f32, 0.0, 0.0];
        // An empty box where none is known. Also where an edge is NaN, as the test of the box is false then.
        for (index, edges) in inside.unwrap_or_default().into_iter().enumerate() {
            texels[1 + index] = if edges[0] < edges[2] && edges[1] < edges[3] {
                edges.map(|edge| edge.clamp(-1e7, 1e7) as f32)
            } else {
                [1.0, 1.0, 0.0, 0.0]
            };
        }
    }
    PlannedClip {
        bounds,
        mechanism,
        texels,
        coverages,
    }
}

fn is_same_element(a: &ClipElement<'_>, b: &ClipElement<'_>) -> bool {
    if a.mode != b.mode {
        return false;
    }
    match (a.shape, b.shape) {
        (
            ClipShape::RoundedRect { rect, radii, transform },
            ClipShape::RoundedRect {
                rect: other_rect,
                radii: other_radii,
                transform: other_transform,
            },
        ) => rect == other_rect && radii == other_radii && transform == other_transform,
        (ClipShape::Polygon(points), ClipShape::Polygon(other)) => {
            points.len() == other.len() && points.iter().zip(other).all(|(p, q)| p.x == q.x && p.y == q.y)
        }
        (ClipShape::Coverage(coverage), ClipShape::Coverage(other)) => std::ptr::eq(coverage, other),
        _ => false,
    }
}

/// A box of target pixels inside a convex polygon. Returns None where its corners are not all inside.
fn polygon_inside_box(points: &[Point]) -> Option<[f64; 4]> {
    if points.len() < 4 {
        return None;
    }
    let points: Vec<[f64; 2]> = points.iter().map(|p| [f64::from(p.x), f64::from(p.y)]).collect();
    if !points.iter().flatten().all(|value| value.is_finite()) {
        return None;
    }
    let mut xs: Vec<f64> = points.iter().map(|p| p[0]).collect();
    let mut ys: Vec<f64> = points.iter().map(|p| p[1]).collect();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    let count = points.len();
    let candidate = [xs[1], ys[1], xs[count - 2], ys[count - 2]];
    if candidate[0] >= candidate[2] || candidate[1] >= candidate[3] {
        return None;
    }
    let twice_area: f64 = (0..count)
        .map(|i| {
            let (p, q) = (points[i], points[(i + 1) % count]);
            p[0] * q[1] - q[0] * p[1]
        })
        .sum();
    if twice_area == 0.0 || !twice_area.is_finite() {
        return None;
    }
    let orientation = twice_area.signum();
    // Its corners lie inside every edge, with a margin for the rounding of the half-planes that the shader tests.
    let corners = [
        [candidate[0], candidate[1]],
        [candidate[2], candidate[1]],
        [candidate[0], candidate[3]],
        [candidate[2], candidate[3]],
    ];
    let inside = (0..count).all(|i| {
        let (p, q) = (points[i], points[(i + 1) % count]);
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let length = hypot(dx, dy);
        if length == 0.0 {
            return true;
        }
        let (a, b) = (-dy * orientation / length, dx * orientation / length);
        let c = -(a * p[0] + b * p[1]);
        corners
            .iter()
            .all(|corner| a * corner[0] + b * corner[1] + c >= 1.0 / 64.0)
    });
    inside.then_some(candidate)
}

/// The header texel of a clip with a mask in a page: the page, and what is added to a target pixel to give its texel in
/// the page.
pub(crate) fn mask_header(shapes: f32, page: usize, offset: (i32, i32)) -> [f32; 4] {
    [CLIP_MASK + page as f32, shapes, offset.0 as f32, offset.1 as f32]
}

pub(crate) const NOTHING_HEADER: [f32; 4] = [CLIP_NOTHING, 0.0, 0.0, 0.0];

/// Two boxes of target pixels whose centers the rounded rect fully covers. None if the transform does more than scale and translate.
pub(crate) fn inside_boxes(
    rect: Rect,
    radii_x: [f32; 4],
    radii_y: [f32; 4],
    transform: &Transform,
) -> Option<[[f64; 4]; 2]> {
    let m = transform.elements.map(|row| row.map(f64::from));
    if !transform.scales_and_translates() {
        return None;
    }
    let [rx, ry] = [radii_x, radii_y].map(|radii| radii.map(f64::from));
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let (inner_left, inner_right) = (left + rx[0].max(rx[3]), right - rx[1].max(rx[2]));
    let (inner_top, inner_bottom) = (top + ry[0].max(ry[1]), bottom - ry[2].max(ry[3]));
    // A box whose sides cross, where the radii of two corners meet, is empty. It is not turned around.
    let to_target = |[left, top, right, bottom]: [f64; 4]| {
        if left >= right || top >= bottom {
            return [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        }
        let (x0, x1) = (m[0][0] * left + m[0][3], m[0][0] * right + m[0][3]);
        let (y0, y1) = (m[1][1] * top + m[1][3], m[1][1] * bottom + m[1][3]);
        [x0.min(x1) + 1.0, y0.min(y1) + 1.0, x0.max(x1) - 1.0, y0.max(y1) - 1.0]
    };
    Some([
        to_target([left, inner_top, right, inner_bottom]),
        to_target([inner_left, top, inner_right, bottom]),
    ])
}

/// The two boxes of `inside_boxes()`, each as the rect of the whole pixels whose centers it holds, which can be empty:
/// the rows of the rounded rect between its corners, and its columns between its corners. None if the transform does
/// more than scale and translate.
pub(crate) fn covered_pixels(
    rect: Rect,
    radii_x: [f32; 4],
    radii_y: [f32; 4],
    transform: &Transform,
) -> Option<[Edges; 2]> {
    let boxes = inside_boxes(rect, radii_x, radii_y, transform)?;
    // Pixel i has its center at i + 0.5. Values far outside any target only need to stay outside it.
    let pixels = |[left, top, right, bottom]: [f64; 4]| {
        let edge = |value: f64| value.clamp(-1e9, 1e9) as i64;
        [
            edge((left - 0.5).ceil()),
            edge((top - 0.5).ceil()),
            edge((right - 0.5).floor()) + 1,
            edge((bottom - 0.5).floor()) + 1,
        ]
    };
    Some(boxes.map(pixels))
}

/// The edges in target pixels of a rect whose transform only scales and translates it, if they lie on whole pixels.
/// Such a rect covers each pixel fully or not at all, as the scissor rect does.
pub(crate) fn whole_pixel_rect(rect: Rect, transform: &Transform) -> Option<Edges> {
    let m = &transform.elements;
    if !transform.scales_and_translates() {
        return None;
    }
    let (scale_x, offset_x) = (f64::from(m[0][0]), f64::from(m[0][3]));
    let (scale_y, offset_y) = (f64::from(m[1][1]), f64::from(m[1][3]));
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let (x0, x1) = (scale_x * left + offset_x, scale_x * right + offset_x);
    let (y0, y1) = (scale_y * top + offset_y, scale_y * bottom + offset_y);
    let edges = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
    // Values from 2^52 on are whole numbers, but would not fit the cast. Such a rect is not on whole pixels of a target.
    // Below it, adding 2^52 rounds a value to a whole number, which is the value itself if it is one; NaN fails both.
    const WHOLE_FROM: f64 = (1u64 << 52) as f64;
    let whole = edges
        .iter()
        .all(|edge| edge.abs() < WHOLE_FROM && (edge.abs() + WHOLE_FROM) - WHOLE_FROM == edge.abs());
    whole.then(|| edges.map(|edge| edge as i64))
}

/// The inside has a * x + b * y + c >= 0. Returns None if a plane excludes every pixel center of `limit` or the polygon is invalid.
fn half_planes(points: &[Point], limit: Edges) -> Option<(Vec<[f32; 4]>, Edges)> {
    let points: Vec<[f64; 2]> = points.iter().map(|p| [f64::from(p.x), f64::from(p.y)]).collect();
    if points.len() < 3 || !points.iter().flatten().all(|value| value.is_finite()) {
        return None;
    }
    let twice_area: f64 = (0..points.len())
        .map(|i| {
            let (p, q) = (points[i], points[(i + 1) % points.len()]);
            p[0] * q[1] - q[0] * p[1]
        })
        .sum();
    if twice_area == 0.0 || !twice_area.is_finite() {
        return None;
    }
    let orientation = twice_area.signum();
    let corners = [
        [limit[0] as f64 + 0.5, limit[1] as f64 + 0.5],
        [limit[2] as f64 - 0.5, limit[1] as f64 + 0.5],
        [limit[0] as f64 + 0.5, limit[3] as f64 - 0.5],
        [limit[2] as f64 - 0.5, limit[3] as f64 - 0.5],
    ];
    let mut planes = Vec::new();
    for i in 0..points.len() {
        let (p, q) = (points[i], points[(i + 1) % points.len()]);
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let length = hypot(dx, dy);
        if length == 0.0 || !length.is_finite() {
            continue;
        }
        let (a, b) = (-dy * orientation / length, dx * orientation / length);
        let c = -(a * p[0] + b * p[1]);
        let values = corners.map(|corner| a * corner[0] + b * corner[1] + c);
        if values.iter().all(|value| *value < 0.0) {
            return None;
        }
        // A plane that keeps every pixel center of `limit` changes nothing. Leaving it out keeps c small enough for f32.
        if values.iter().all(|value| *value >= 0.0) {
            continue;
        }
        planes.push([a as f32, b as f32, c as f32, 0.0]);
    }
    let clamp = |value: f64, low: i64, high: i64| value.clamp(low as f64, high as f64) as i64;
    let (mut left, mut top, mut right, mut bottom) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for point in &points {
        left = left.min(point[0]);
        top = top.min(point[1]);
        right = right.max(point[0]);
        bottom = bottom.max(point[1]);
    }
    let bounds = [
        clamp(left.floor(), limit[0], limit[2]),
        clamp(top.floor(), limit[1], limit[3]),
        clamp(right.ceil(), limit[0], limit[2]),
        clamp(bottom.ceil(), limit[1], limit[3]),
    ];
    Some((planes, bounds))
}

/// Appends the rects of target pixels in `region` (left, top, right, bottom) that no quad of the coverage covers.
pub(crate) fn uncovered_rects(coverage: &Coverage, region: Edges, out: &mut Vec<IntRect>) {
    let mut push = |left: i64, top: i64, right: i64, bottom: i64| {
        let (left, right) = (left.max(region[0]), right.min(region[2]));
        let (top, bottom) = (top.max(region[1]), bottom.min(region[3]));
        if left < right && top < bottom {
            out.push(IntRect::new(
                left as i32,
                top as i32,
                (right - left) as i32,
                (bottom - top) as i32,
            ));
        }
    };
    let clip = coverage.clip();
    let origin = (i64::from(clip.x), i64::from(clip.y));
    let mut done = region[1];
    let mut band: Option<(i64, i64, i64)> = None;
    for quad in coverage.quads() {
        let top = origin.1 + i64::from(quad.y);
        let bottom = top + i64::from(quad.height);
        let (left, right) = (origin.0 + i64::from(quad.x), origin.0 + i64::from(quad.x + quad.width));
        match band {
            Some((band_top, band_bottom, end)) if band_top == top => {
                push(end, top, left, band_bottom);
                band = Some((band_top, band_bottom, right));
            }
            _ => {
                if let Some((band_top, band_bottom, end)) = band {
                    push(end, band_top, region[2], band_bottom);
                    done = band_bottom;
                }
                push(region[0], done, region[2], top);
                push(region[0], top, left, bottom);
                band = Some((top, bottom, right));
            }
        }
    }
    if let Some((band_top, band_bottom, end)) = band {
        push(end, band_top, region[2], band_bottom);
        done = band_bottom;
    }
    push(region[0], done, region[2], region[3]);
}
