/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whole pixels of a target by their edges, and the rounding that puts the edge of a clip on a whole pixel.

use crate::raster_host::FfiCanvasState;
use crate::surfaces::flat_planes;
use libcompositing_rust::display_list::commands::{ClipMode, ReplayClip, ReplayLayer};
use libcompositing_rust::display_list::path_shape::Shape;
use libgfx_rust::path::Path;
use libgfx_rust::{CompositingAndBlendingOperator, FloatMatrix4x4, FloatPoint, FloatVector3, IntRect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Edges {
    pub const EMPTY: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    pub fn of(rect: IntRect) -> Self {
        Self {
            left: rect.x,
            top: rect.y,
            right: rect.x.wrapping_add(rect.width),
            bottom: rect.y.wrapping_add(rect.height),
        }
    }

    pub fn to_int_rect(self) -> IntRect {
        IntRect::new(
            self.left,
            self.top,
            self.right.wrapping_sub(self.left),
            self.bottom.wrapping_sub(self.top),
        )
    }

    pub fn is_empty(self) -> bool {
        let width = i64::from(self.right) - i64::from(self.left);
        let height = i64::from(self.bottom) - i64::from(self.top);
        width <= 0 || height <= 0 || i32::try_from(width | height).is_err()
    }

    pub fn intersected(self, other: Self) -> Self {
        let edges = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if edges.is_empty() { Self::EMPTY } else { edges }
    }
}

/// A clip of a chain, as plain data: the shape, how it combines, and the matrix it clips under, in pixels of the
/// offscreen that it clips.
pub enum ClipElement<'p> {
    Rect {
        clip: ReplayClip,
        matrix: FloatMatrix4x4,
    },
    Path {
        path: ClipPath<'p>,
        winding_rule: libgfx_rust::WindingRule,
        mode: ClipMode,
        matrix: FloatMatrix4x4,
        shape: Option<Shape>,
    },
    /// In pixels of the offscreen, without antialiasing.
    Polygon(Vec<FloatVector3>),
}

impl ClipElement<'_> {
    pub fn copy(&self) -> ClipElement<'_> {
        match self {
            Self::Rect { clip, matrix } => ClipElement::Rect {
                clip: *clip,
                matrix: *matrix,
            },
            Self::Path {
                path,
                winding_rule,
                mode,
                matrix,
                shape,
            } => ClipElement::Path {
                path: ClipPath::Tree(path.path()),
                winding_rule: *winding_rule,
                mode: *mode,
                matrix: *matrix,
                shape: *shape,
            },
            Self::Polygon(vertices) => ClipElement::Polygon(vertices.clone()),
        }
    }
}

/// The path of a clip: one that the tree holds, or one that a record holds as bytes.
pub enum ClipPath<'p> {
    Tree(&'p Path),
    Serialized(Path),
}

impl ClipPath<'_> {
    pub fn path(&self) -> &Path {
        match self {
            Self::Tree(path) => path,
            Self::Serialized(path) => path,
        }
    }

    /// The bounds of the points of the path, as (left, top, right, bottom). None for a path without points.
    pub fn local_bounds(&self) -> Option<[f32; 4]> {
        let points = self.path().points();
        let first = points.first()?;
        Some(
            points
                .iter()
                .fold([first.x, first.y, first.x, first.y], |rect, point: &FloatPoint| {
                    [
                        rect[0].min(point.x),
                        rect[1].min(point.y),
                        rect[2].max(point.x),
                        rect[3].max(point.y),
                    ]
                }),
        )
    }
}

pub fn clip_after(bounds: Edges, whole: bool, element: &ClipElement<'_>) -> (Edges, bool) {
    let (bounds, whole) = match element {
        ClipElement::Rect { clip, matrix } => clip_rect_or_rounded_rect(bounds, whole, matrix, clip),
        ClipElement::Path { path, mode, matrix, .. } => match mode {
            ClipMode::Intersect => (
                shape_bounds(bounds, path.local_bounds().map(|rect| map_rect_4x4(matrix, rect))),
                false,
            ),
            ClipMode::Difference => (bounds, false),
        },
        ClipElement::Polygon(vertices) => {
            let mut rect = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
            for vertex in vertices {
                rect = [
                    rect[0].min(vertex.x),
                    rect[1].min(vertex.y),
                    rect[2].max(vertex.x),
                    rect[3].max(vertex.y),
                ];
            }
            (shape_bounds(bounds, Some(rect)), false)
        }
    };
    let bounds = if bounds.is_empty() { Edges::EMPTY } else { bounds };
    (bounds, whole || bounds.is_empty())
}

fn clip_rect_or_rounded_rect(bounds: Edges, whole: bool, matrix: &FloatMatrix4x4, clip: &ReplayClip) -> (Edges, bool) {
    let rect = sorted(make_xywh(clip.rect.x, clip.rect.y, clip.rect.width, clip.rect.height));
    // A rect that is not finite does not clip.
    if bounds.is_empty() || !is_finite(&rect) {
        return (bounds, whole);
    }
    let device = normalized_perspective(matrix);
    if whole && is_scale_translate(&device) {
        let mapped = map_rect_scale_translate(&device, rect);
        let holds_bounds = mapped[0] <= bounds.left as f32
            && mapped[1] <= bounds.top as f32
            && mapped[2] >= bounds.right as f32
            && mapped[3] >= bounds.bottom as f32;
        let corners_miss_bounds = || corners_miss(&device, rect, clip, bounds);
        match clip.mode {
            ClipMode::Intersect if holds_bounds && corners_miss_bounds() => return (bounds, true),
            ClipMode::Difference if bounds.intersected(round_out(mapped)).is_empty() => return (bounds, true),
            ClipMode::Intersect
                if !clip.corner_radii.has_any_radius()
                    && (!clip.anti_aliased || mapped.iter().all(|edge| is_nearly_whole(*edge))) =>
            {
                let rounded = Edges {
                    left: round_to_int(mapped[0]),
                    top: round_to_int(mapped[1]),
                    right: round_to_int(mapped[2]),
                    bottom: round_to_int(mapped[3]),
                };
                return (bounds.intersected(rounded), true);
            }
            _ => {}
        }
    }
    match clip.mode {
        ClipMode::Intersect => (shape_bounds(bounds, Some(map_rect_4x4(matrix, rect))), false),
        ClipMode::Difference => (bounds, false),
    }
}

/// The bounds in target pixels that the filter reads for the clip, or None where it reads none.
pub fn layer_bounds(
    layer: &ReplayLayer,
    clip: Edges,
    device: &FloatMatrix4x4,
    reads: impl FnOnce(Edges) -> Option<Edges>,
) -> Edges {
    if layer.opacity < 1.0 && round_to_int(layer.opacity.clamp(0.0, 1.0) * 255.0) == 0 {
        return Edges::EMPTY;
    }
    if clip.is_empty() {
        return Edges::EMPTY;
    }
    if !device.elements.iter().flatten().all(|value| value.is_finite()) || !device.is_invertible() {
        return Edges::EMPTY;
    }
    let Some(bounds) = reads(clip).filter(|read| !read.is_empty()) else {
        return Edges::EMPTY;
    };
    if !layer.content_bounds.has_value {
        return bounds;
    }
    match content_bounds_under(device, layer) {
        Some(known) => bounds.intersected(known),
        // Under perspective, the content draws nothing outside the bounds without the content bounds either, so these
        // bounds give the same pixels where the blend mode leaves the pixels below transparent pixels of the layer as
        // they are.
        None if keeps_destination_under_transparent(layer.blend_mode) => bounds,
        // Other blend modes change the pixels below the transparent pixels of the layer within its bounds.
        None => {
            let content = layer.content_bounds.value;
            let rect = make_xywh(content.x, content.y, content.width, content.height);
            let projected = projected_content_bounds(device, layer).unwrap_or_else(|| {
                let mapped = map_rect_4x4(device, rect);
                if mapped[0] < mapped[2] {
                    round_out(mapped)
                } else {
                    Edges::EMPTY
                }
            });
            bounds.intersected(projected)
        }
    }
}

/// The content bounds of a layer opened under the matrix, mapped and rounded out, in pixels of the target, or under
/// perspective the pixels that they project to, see `projected_content_bounds()`. None where they are not known. Every
/// pixel that the layer draws inside lies within them.
pub fn layer_content_bounds(matrix: &FloatMatrix4x4, layer: &ReplayLayer) -> Option<Edges> {
    let device = normalized_perspective(matrix);
    if !layer.content_bounds.has_value {
        return None;
    }
    content_bounds_under(&device, layer).or_else(|| projected_content_bounds(matrix, layer))
}

pub fn matrix_of_target(target: &FfiCanvasState) -> FloatMatrix4x4 {
    FloatMatrix4x4 {
        elements: [
            [target.scale_x, 0.0, 0.0, target.translate_x],
            [0.0, target.scale_y, 0.0, target.translate_y],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

/// A matrix of the paint as a draw takes it inside an offscreen whose pixels are in a space of their own, which
/// `to_space` maps pixels of the target into, see `in_space()` and `without_common_w()`.
pub fn mapped(to_space: Option<&FloatMatrix4x4>, matrix: &FloatMatrix4x4) -> FloatMatrix4x4 {
    without_common_w(&match to_space {
        Some(to_space) => in_space(to_space, matrix),
        None => *matrix,
    })
}

pub fn space_inside(to_space: &FloatMatrix4x4, below: Option<&FloatMatrix4x4>) -> FloatMatrix4x4 {
    match below {
        Some(below) => to_space.multiplied(*below),
        None => *to_space,
    }
}

/// The margin covers content that the replay moves in z within the layer. Bounds near or behind the viewer may be too loose to use.
pub fn projected_content_bounds(matrix: &FloatMatrix4x4, layer: &ReplayLayer) -> Option<Edges> {
    let m = &matrix.elements;
    let rect = layer.content_bounds.value;
    let (mut left, mut top, mut right, mut bottom) =
        (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (x, y) in [
        (rect.x, rect.y),
        (rect.x + rect.width, rect.y),
        (rect.x, rect.y + rect.height),
        (rect.x + rect.width, rect.y + rect.height),
    ] {
        let w = m[3][0] * x + m[3][1] * y + m[3][3];
        if w.is_nan() || w <= 1.0 / 16.0 {
            return None;
        }
        let (device_x, device_y) = (
            (m[0][0] * x + m[0][1] * y + m[0][3]) / w,
            (m[1][0] * x + m[1][1] * y + m[1][3]) / w,
        );
        left = left.min(device_x);
        top = top.min(device_y);
        right = right.max(device_x);
        bottom = bottom.max(device_y);
    }
    const MARGIN: f32 = 2.0;
    let edge = |value: f32| value.clamp(-(1 << 24) as f32, (1 << 24) as f32) as i32;
    Some(Edges {
        left: edge((left - MARGIN).floor()),
        top: edge((top - MARGIN).floor()),
        right: edge((right + MARGIN).ceil()),
        bottom: edge((bottom + MARGIN).ceil()),
    })
}

pub fn content_bounds_under(device: &FloatMatrix4x4, layer: &ReplayLayer) -> Option<Edges> {
    let content = layer.content_bounds.value;
    let content = make_xywh(content.x, content.y, content.width, content.height);
    let mapped = if !(content[0] < content[2] && content[1] < content[3]) {
        [0.0; 4]
    } else if is_scale_translate(device) {
        map_rect_scale_translate(device, content)
    } else if MatrixClass::of(device) == MatrixClass::Affine {
        map_rect_4x4(device, content)
    } else {
        // Under perspective, the rounded-out mapped rect can be larger than the host bounds.
        return None;
    };
    Some(round_out(mapped))
}

fn keeps_destination_under_transparent(operator: CompositingAndBlendingOperator) -> bool {
    use CompositingAndBlendingOperator as Operator;
    !matches!(
        operator,
        Operator::Copy
            | Operator::Clear
            | Operator::SourceIn
            | Operator::DestinationIn
            | Operator::SourceOut
            | Operator::DestinationATop
    )
}

/// Whether no rounded corner of the clip can reach the pixels of `bounds`, under a matrix that only scales and
/// translates.
fn corners_miss(device: &FloatMatrix4x4, rect: [f32; 4], clip: &ReplayClip, bounds: Edges) -> bool {
    let (width, height) = (rect[2] - rect[0], rect[3] - rect[1]);
    let radii = clip.corner_radii;
    [
        (radii.top_left, rect[0], rect[1], 1.0, 1.0),
        (radii.top_right, rect[2], rect[1], -1.0, 1.0),
        (radii.bottom_right, rect[2], rect[3], -1.0, -1.0),
        (radii.bottom_left, rect[0], rect[3], 1.0, -1.0),
    ]
    .into_iter()
    .filter(|(radius, ..)| radius.horizontal_radius > 0 && radius.vertical_radius > 0)
    .all(|(radius, x, y, towards_x, towards_y)| {
        let inner_x = x + towards_x * (radius.horizontal_radius as f32).min(width);
        let inner_y = y + towards_y * (radius.vertical_radius as f32).min(height);
        let reach = round_out(map_rect_scale_translate(device, sorted([x, y, inner_x, inner_y])));
        let reach = Edges {
            left: reach.left.saturating_sub(1),
            top: reach.top.saturating_sub(1),
            right: reach.right.saturating_add(1),
            bottom: reach.bottom.saturating_add(1),
        };
        bounds.intersected(reach).is_empty()
    })
}

fn shape_bounds(before: Edges, shape: Option<[f32; 4]>) -> Edges {
    match shape {
        None => before,
        // NaN edges, as from a rect that maps to nothing in front of the viewer, leave nothing.
        Some(shape) if shape.iter().any(|edge| edge.is_nan()) => Edges::EMPTY,
        Some(shape) => before.intersected(round_out(shape)),
    }
}

/// Terms within floating-point cancellation error count as zero so an axis-aligned transform stays axis-aligned.
fn in_space(to_space: &FloatMatrix4x4, matrix: &FloatMatrix4x4) -> FloatMatrix4x4 {
    let mut result = if flat_planes::has_perspective(to_space) {
        flat_planes::in_plane_space(to_space, matrix)
    } else {
        to_space.multiplied(*matrix)
    };
    let m = &mut result.elements;
    let largest = m[0][0].abs().max(m[1][1].abs()).max(m[0][1].abs()).max(m[1][0].abs());
    for (row, column) in [(0, 1), (1, 0), (0, 0), (1, 1)] {
        if m[row][column].abs() <= largest * 1e-6 {
            m[row][column] = 0.0;
        }
    }
    result
}

/// Dividing by a positive w that is constant on z = 0 leaves the projection of that plane unchanged.
fn without_common_w(matrix: &FloatMatrix4x4) -> FloatMatrix4x4 {
    let mut snapped = *matrix;
    let m = &mut snapped.elements;
    if (m[3][0].abs() + m[3][1].abs()) * 1e6 <= m[3][3].abs() * 1e-7 {
        m[3][0] = 0.0;
        m[3][1] = 0.0;
    }
    let largest = m[0][0].abs().max(m[1][1].abs());
    if m[0][1].abs() <= largest * 1e-7 && m[1][0].abs() <= largest * 1e-7 {
        m[0][1] = 0.0;
        m[1][0] = 0.0;
    }
    let matrix = &snapped;
    let m = &matrix.elements;
    let w = m[3][3];
    if m[3][0] != 0.0 || m[3][1] != 0.0 || w == 1.0 || !(w > 0.0 && w.is_finite()) {
        return *matrix;
    }
    let mut result = *matrix;
    result.elements.iter_mut().flatten().for_each(|value| *value /= w);
    result.elements[3][3] = 1.0;
    if result.elements.iter().flatten().all(|value| value.is_finite()) {
        result
    } else {
        *matrix
    }
}

/// A constant positive w can be divided out of the matrix.
pub fn normalized_perspective(matrix: &FloatMatrix4x4) -> FloatMatrix4x4 {
    let mut result = *matrix;
    let m = &mut result.elements;
    let w = m[3][3];
    if w != 1.0 && w > 0.0 && w.is_finite() && m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][2] == 0.0 {
        let inverse = 1.0 / w;
        m.iter_mut().flatten().for_each(|value| *value *= inverse);
        m[3][3] = 1.0;
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatrixClass {
    ScaleTranslate,
    Affine,
    Perspective,
}

impl MatrixClass {
    pub fn of(matrix: &FloatMatrix4x4) -> Self {
        let device = normalized_perspective(matrix);
        let m = &device.elements;
        if is_scale_translate(&device) {
            Self::ScaleTranslate
        } else if m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0 {
            Self::Affine
        } else {
            Self::Perspective
        }
    }
}

pub fn is_scale_translate(matrix: &FloatMatrix4x4) -> bool {
    let m = &matrix.elements;
    m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0 && m[0][1] == 0.0 && m[1][0] == 0.0
}

pub fn make_xywh(x: f32, y: f32, width: f32, height: f32) -> [f32; 4] {
    [x, y, x + width, y + height]
}

pub fn sorted(rect: [f32; 4]) -> [f32; 4] {
    [
        rect[0].min(rect[2]),
        rect[1].min(rect[3]),
        rect[0].max(rect[2]),
        rect[1].max(rect[3]),
    ]
}

pub fn is_finite(rect: &[f32; 4]) -> bool {
    rect.iter().all(|value| value.is_finite())
}

pub fn map_rect_scale_translate(matrix: &FloatMatrix4x4, rect: [f32; 4]) -> [f32; 4] {
    let m = &matrix.elements;
    let (scale_x, scale_y, translate_x, translate_y) = (m[0][0], m[1][1], m[0][3], m[1][3]);
    let (left, top) = (rect[0] * scale_x + translate_x, rect[1] * scale_y + translate_y);
    let (right, bottom) = (rect[2] * scale_x + translate_x, rect[3] * scale_y + translate_y);
    [left.min(right), top.min(bottom), left.max(right), top.max(bottom)]
}

/// Where no part is in front, the bounds are empty: (inf, inf, -inf, -inf).
pub fn map_rect_4x4(matrix: &FloatMatrix4x4, rect: [f32; 4]) -> [f32; 4] {
    projected_corners(matrix, rect).iter().fold(
        [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
        |bounds, [x, y]| {
            [
                bounds[0].min(*x),
                bounds[1].min(*y),
                bounds[2].max(*x),
                bounds[3].max(*y),
            ]
        },
    )
}

/// The least w of a point that is drawn. A point with a smaller w is behind the viewer, or too near to the plane of the
/// viewer.
pub(super) const NEAREST_W: f32 = 1.0 / 16384.0;

/// The corners of the part of a rect (left, top, right, bottom) in front of the viewer under the matrix, mapped to
/// pixels, in order around that part. The rect is cut where w is `NEAREST_W`. Empty where no part is in front.
pub fn projected_corners(matrix: &FloatMatrix4x4, rect: [f32; 4]) -> Vec<[f32; 2]> {
    let m = &matrix.elements;
    let [left, top, right, bottom] = rect;
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x, y)| {
        [
            m[0][0] * x + m[0][1] * y + m[0][3],
            m[1][0] * x + m[1][1] * y + m[1][3],
            m[3][0] * x + m[3][1] * y + m[3][3],
        ]
    });
    let mut kept = Vec::with_capacity(8);
    for (index, from) in corners.iter().enumerate() {
        let to = corners[(index + 1) % corners.len()];
        let (from_in, to_in) = (from[2] >= NEAREST_W, to[2] >= NEAREST_W);
        if from_in {
            kept.push(*from);
        }
        if from_in != to_in {
            let t = (NEAREST_W - from[2]) / (to[2] - from[2]);
            kept.push([
                from[0] + t * (to[0] - from[0]),
                from[1] + t * (to[1] - from[1]),
                NEAREST_W,
            ]);
        }
    }
    kept.iter()
        .map(|point| [point[0] / point[2], point[1] / point[2]])
        .collect()
}

/// Whether the value is within 1/8 of a pixel of a whole pixel, where a rect clips as one of whole pixels.
pub fn is_nearly_whole(value: f32) -> bool {
    let value = value + 0.125;
    value - value.floor() < 0.25
}

fn saturate_to_int(value: f32) -> i32 {
    const LARGEST: f32 = 2_147_483_520.0;
    let value = if value < LARGEST { value } else { LARGEST };
    let value = if value > -LARGEST { value } else { -LARGEST };
    value as i32
}

/// The nearest whole number, halves up, so that a move by whole pixels moves the result by as much.
pub fn round_to_int(value: f32) -> i32 {
    saturate_to_int((f64::from(value) + 0.5).floor() as f32)
}

fn floor_to_int(value: f32) -> i32 {
    saturate_to_int(value.floor())
}

fn ceil_to_int(value: f32) -> i32 {
    saturate_to_int(value.ceil())
}

pub fn round_out(rect: [f32; 4]) -> Edges {
    Edges {
        left: floor_to_int(rect[0]),
        top: floor_to_int(rect[1]),
        right: ceil_to_int(rect[2]),
        bottom: ceil_to_int(rect[3]),
    }
}
