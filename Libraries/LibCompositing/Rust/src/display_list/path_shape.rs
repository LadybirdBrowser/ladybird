/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A recorder of a page or of a 2D canvas puts the shape into the record of the draw, and a player can draw the shape and not read the path.

use super::builder::read_command;
use super::commands::*;
use super::ffi_bytes::FfiBytes;
use super::nested_records::span_bytes;
use ak::math;
use libgfx_rust::path::Path;
use libgfx_rust::{AffineTransform, FloatPoint, FloatSize};
use libipc_rust::wire::{Decode, Encode};
use std::mem::{offset_of, size_of};

#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub enum Shape {
    /// Its outline starts at (x0, y0), goes to (x1, y0) first, and is closed. The rectangle can be empty, and its corners can be in any order.
    Rect { x0: f32, y0: f32, x1: f32, y1: f32 },
    /// Its outline starts where the corner at (x0, y0) ends, on the edge to (x1, y0).
    RoundRect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radii: [FloatSize; 4],
    },
    /// The outline starts at the start angle, which is in radians from the rotated x axis, and turns clockwise unless it is counterclockwise.
    Ellipse {
        center: FloatPoint,
        radii: FloatSize,
        rotation: f32,
        start_angle: f32,
        counterclockwise: bool,
    },
    /// The line between two points, which is not closed.
    Line { from: FloatPoint, to: FloatPoint },
}

impl Shape {
    /// The whole outline of an ellipse that is not rotated, from its rightmost point and clockwise.
    pub fn ellipse(center: FloatPoint, radii: FloatSize) -> Self {
        Self::Ellipse {
            center,
            radii,
            rotation: 0.0,
            start_angle: 0.0,
            counterclockwise: false,
        }
    }

    /// The shape that the transform maps this one to, if the transform only scales by positive factors and translates.
    pub fn mapped(&self, transform: &AffineTransform) -> Option<Self> {
        let [a, b, c, d, e, f] = transform.values;
        if b != 0.0 || c != 0.0 || a.is_nan() || d.is_nan() || a <= 0.0 || d <= 0.0 {
            return None;
        }
        let point = |point: FloatPoint| FloatPoint {
            x: a * point.x + e,
            y: d * point.y + f,
        };
        let size = |size: FloatSize| FloatSize {
            width: a * size.width,
            height: d * size.height,
        };
        let corners = |x0: f32, y0: f32, x1: f32, y1: f32| (a * x0 + e, d * y0 + f, a * x1 + e, d * y1 + f);
        Some(match *self {
            Self::Rect { x0, y0, x1, y1 } => {
                let (x0, y0, x1, y1) = corners(x0, y0, x1, y1);
                Self::Rect { x0, y0, x1, y1 }
            }
            Self::RoundRect { x0, y0, x1, y1, radii } => {
                let (x0, y0, x1, y1) = corners(x0, y0, x1, y1);
                Self::RoundRect {
                    x0,
                    y0,
                    x1,
                    y1,
                    radii: radii.map(size),
                }
            }
            Self::Ellipse {
                center,
                radii,
                rotation,
                start_angle,
                counterclockwise,
            } if rotation == 0.0 => Self::Ellipse {
                center: point(center),
                radii: size(radii),
                rotation,
                start_angle,
                counterclockwise,
            },
            Self::Ellipse { .. } => return None,
            Self::Line { from, to } => Self::Line {
                from: point(from),
                to: point(to),
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeOfPath {
    pub shape: Shape,
    pub path_form: PathShapePathForm,
    /// Maps the shape coordinates to those of the draw after a change of the canvas matrix. Stroke style uses the draw's coordinates.
    pub transform: Option<AffineTransform>,
}

const TRANSFORM_NUMBER_COUNT: usize = 6;
const MAX_NUMBER_COUNT: usize = 12 + TRANSFORM_NUMBER_COUNT;

/// How many numbers a record holds for a shape of the kind, before those of its transform.
pub fn shape_number_count(kind: PathShapeKind) -> usize {
    match kind {
        PathShapeKind::None => 0,
        PathShapeKind::Rect | PathShapeKind::Line => 4,
        PathShapeKind::Ellipse => 6,
        PathShapeKind::RoundRect => 12,
    }
}

/// The record of a shape and the numbers that its span holds: those of the shape, then those of its transform.
pub(super) struct ShapeRecord {
    pub(super) shape: PathShape,
    numbers: [f32; MAX_NUMBER_COUNT],
    number_count: usize,
}

impl ShapeRecord {
    pub(super) fn numbers(&self) -> &[f32] {
        &self.numbers[..self.number_count]
    }
}

/// Rebuilding the path every time a player draws the record takes more time than the smaller record saves.
const LEAVES_OUT_PATH_BYTES: bool = false;

impl ShapeOfPath {
    pub fn new(shape: Shape) -> Self {
        Self {
            shape,
            path_form: PathShapePathForm::Built,
            transform: None,
        }
    }

    pub fn with_path_form(self, path_form: PathShapePathForm) -> Self {
        Self { path_form, ..self }
    }

    pub fn record_with(&self, append: impl FnOnce(&[f32]) -> DisplayListDataSpan) -> PathShape {
        let record = self.record();
        PathShape {
            numbers: append(record.numbers()),
            ..record.shape
        }
    }

    pub(super) fn record(&self) -> ShapeRecord {
        let mut numbers = [0.0; MAX_NUMBER_COUNT];
        let mut number_count = 0;
        let mut push = |values: &[f32]| {
            numbers[number_count..number_count + values.len()].copy_from_slice(values);
            number_count += values.len();
        };
        let mut is_counterclockwise = false;
        let kind = match self.shape {
            Shape::Rect { x0, y0, x1, y1 } => {
                push(&[x0, y0, x1, y1]);
                PathShapeKind::Rect
            }
            Shape::RoundRect { x0, y0, x1, y1, radii } => {
                push(&[x0, y0, x1, y1]);
                for radius in radii {
                    push(&[radius.width, radius.height]);
                }
                PathShapeKind::RoundRect
            }
            Shape::Ellipse {
                center,
                radii,
                rotation,
                start_angle,
                counterclockwise,
            } => {
                push(&[center.x, center.y, radii.width, radii.height, rotation, start_angle]);
                is_counterclockwise = counterclockwise;
                PathShapeKind::Ellipse
            }
            Shape::Line { from, to } => {
                push(&[from.x, from.y, to.x, to.y]);
                PathShapeKind::Line
            }
        };
        if let Some(transform) = self.transform {
            push(&transform.values);
        }
        ShapeRecord {
            shape: PathShape {
                kind,
                path_form: self.path_form,
                is_counterclockwise,
                has_transform: self.transform.is_some(),
                numbers: DisplayListDataSpan::default(),
            },
            numbers,
            number_count,
        }
    }

    pub fn read(shape: PathShape, payload: &[u8]) -> Option<Self> {
        let mut numbers = span_bytes(payload, shape.numbers)
            .as_chunks::<{ size_of::<f32>() }>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes));
        let mut next = || numbers.next().expect("a validated shape has the numbers of its kind");
        let geometry = match shape.kind {
            PathShapeKind::None => return None,
            PathShapeKind::Rect => Shape::Rect {
                x0: next(),
                y0: next(),
                x1: next(),
                y1: next(),
            },
            PathShapeKind::RoundRect => Shape::RoundRect {
                x0: next(),
                y0: next(),
                x1: next(),
                y1: next(),
                radii: std::array::from_fn(|_| FloatSize {
                    width: next(),
                    height: next(),
                }),
            },
            PathShapeKind::Ellipse => Shape::Ellipse {
                center: FloatPoint { x: next(), y: next() },
                radii: FloatSize {
                    width: next(),
                    height: next(),
                },
                rotation: next(),
                start_angle: next(),
                counterclockwise: shape.is_counterclockwise,
            },
            PathShapeKind::Line => Shape::Line {
                from: FloatPoint { x: next(), y: next() },
                to: FloatPoint { x: next(), y: next() },
            },
        };
        let transform = shape.has_transform.then(|| AffineTransform {
            values: std::array::from_fn(|_| next()),
        });
        Some(Self {
            shape: geometry,
            path_form: shape.path_form,
            transform,
        })
    }

    /// Whether a record can hold the shape: every number of it and of its transform is finite, and no radius is
    /// negative.
    pub fn can_be_recorded(&self) -> bool {
        let has_negative_radius = match self.shape {
            Shape::Ellipse { radii, .. } => radii.width < 0.0 || radii.height < 0.0,
            Shape::RoundRect { radii, .. } => radii.iter().any(|radius| radius.width < 0.0 || radius.height < 0.0),
            Shape::Rect { .. } | Shape::Line { .. } => false,
        };
        !has_negative_radius && self.record().numbers().iter().all(|number| number.is_finite())
    }

    /// `rebuilt_path` must give the path back bit for bit. A rounded rect made with doubles or a path moved by a transform does not qualify.
    pub fn stands_for_its_path(&self) -> bool {
        LEAVES_OUT_PATH_BYTES
            && self.transform.is_none()
            && match (self.shape, self.path_form) {
                (Shape::Rect { .. }, form) => form != PathShapePathForm::Closed,
                (Shape::Ellipse { .. }, form) => {
                    matches!(form, PathShapePathForm::Built | PathShapePathForm::Closed)
                }
                (Shape::Line { .. }, form) => form == PathShapePathForm::Built,
                (Shape::RoundRect { .. }, _) => false,
            }
    }

    /// The path that the canvas built for the shape, by the same operations on the same numbers.
    ///
    /// NB: This is here only until the player that draws paths is gone: see `payload_with_path_of_shape`.
    pub fn rebuilt_path(&self) -> Option<Path> {
        if !self.stands_for_its_path() {
            return None;
        }
        let mut path = Path::new();
        match self.shape {
            Shape::Rect { x0, y0, x1, y1 } => {
                let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| FloatPoint { x, y });
                path.move_to(corners[0]);
                for corner in &corners[1..] {
                    path.line_to(*corner);
                }
                match self.path_form {
                    PathShapePathForm::Built => {
                        path.close();
                        path.move_to(corners[0]);
                    }
                    PathShapePathForm::FilledRect => path.line_to(corners[0]),
                    PathShapePathForm::StrokedRect => {
                        path.line_to(corners[0]);
                        path.close();
                    }
                    PathShapePathForm::Closed => return None,
                }
            }
            Shape::Ellipse {
                center,
                radii,
                rotation,
                start_angle,
                counterclockwise,
            } => {
                let outline = EllipseOutline::new(center, radii, rotation);
                let (half_turn_angle, half_turn) = if counterclockwise {
                    (-core::f32::consts::PI, -core::f64::consts::PI)
                } else {
                    (core::f32::consts::PI, core::f64::consts::PI)
                };
                let start_point = outline.point_at(start_angle);
                path.move_to(start_point);
                path.elliptical_arc_around_center_to(
                    outline.point_at(start_angle + half_turn_angle),
                    center,
                    radii,
                    rotation,
                    half_turn,
                );
                path.elliptical_arc_around_center_to(start_point, center, radii, rotation, half_turn);
                if self.path_form == PathShapePathForm::Closed {
                    path.close();
                }
            }
            Shape::Line { from, to } => {
                path.move_to(from);
                path.line_to(to);
            }
            Shape::RoundRect { .. } => return None,
        }
        Some(path)
    }
}

/// Where the outline of an ellipse is at an angle, as arc() and ellipse() of a 2D canvas place the ends of an arc.
pub struct EllipseOutline {
    center: FloatPoint,
    radii: FloatSize,
    sin_rotation: f32,
    cos_rotation: f32,
}

impl EllipseOutline {
    pub fn new(center: FloatPoint, radii: FloatSize, rotation: f32) -> Self {
        // The extended precision of x87 sine and cosine preserves the rounding of the canvas path coordinates.
        let (sin_rotation, cos_rotation) = if rotation.to_bits() == 0 {
            (0.0, 1.0)
        } else {
            math::sincos(f64::from(rotation))
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the C++ kept the sine and the cosine in floats"
        )]
        let (sin_rotation, cos_rotation) = (sin_rotation as f32, cos_rotation as f32);
        Self {
            center,
            radii,
            sin_rotation,
            cos_rotation,
        }
    }

    /// The point of the outline at the angle, which is in radians from the rotated x axis.
    pub fn point_at(&self, angle: f32) -> FloatPoint {
        let tan_relative = math::tan(angle);
        let tan2 = tan_relative * tan_relative;

        let ab = self.radii.width * self.radii.height;
        let a2 = self.radii.width * self.radii.width;
        let b2 = self.radii.height * self.radii.height;
        let sqrt = (b2 + a2 * tan2).sqrt();

        let mut relative_x_position = ab / sqrt;
        let mut relative_y_position = ab * tan_relative / sqrt;

        let sn = if math::cos(angle) >= 0.0 { 1.0 } else { -1.0 };
        relative_x_position *= sn;
        relative_y_position *= sn;

        let relative_rotated_x_position =
            relative_x_position * self.cos_rotation - relative_y_position * self.sin_rotation;
        let relative_rotated_y_position =
            relative_x_position * self.sin_rotation + relative_y_position * self.cos_rotation;
        FloatPoint {
            x: relative_rotated_x_position + self.center.x,
            y: relative_rotated_y_position + self.center.y,
        }
    }
}

/// Where a fill, a stroke or a clip of a tape that passed validation has its path bytes and its shape: the offset of
/// the path span in the payload, the span and the shape. Other commands have neither.
fn path_and_shape_of(
    command_type: DisplayListCommandType,
    payload: &[u8],
) -> Option<(usize, DisplayListDataSpan, PathShape)> {
    let (path_offset, shape_offset) = match command_type {
        DisplayListCommandType::Canvas2DFillPath => (
            offset_of!(Canvas2DFillPath, path_data),
            offset_of!(Canvas2DFillPath, shape),
        ),
        DisplayListCommandType::Canvas2DStrokePath => (
            offset_of!(Canvas2DStrokePath, path_data),
            offset_of!(Canvas2DStrokePath, shape),
        ),
        DisplayListCommandType::Canvas2DClipPath => (
            offset_of!(Canvas2DClipPath, path_data),
            offset_of!(Canvas2DClipPath, shape),
        ),
        _ => return None,
    };
    Some((
        path_offset,
        read_command(&payload[path_offset..]),
        read_command(&payload[shape_offset..]),
    ))
}

pub fn shape_of_command(command_type: DisplayListCommandType, payload: &[u8]) -> Option<ShapeOfPath> {
    let (_, _, shape) = path_and_shape_of(command_type, payload)?;
    ShapeOfPath::read(shape, payload)
}

/// The path is put back where the shape stands for it. `storage` holds the changed payload.
pub fn payload_with_path_of_shape<'a>(
    command_type: DisplayListCommandType,
    payload: &'a [u8],
    storage: &'a mut Vec<u8>,
) -> &'a [u8] {
    let Some((path_offset, path_data, shape)) = path_and_shape_of(command_type, payload) else {
        return payload;
    };
    if !path_data.is_empty() {
        return payload;
    }
    let Some(path) = ShapeOfPath::read(shape, payload).and_then(|shape| shape.rebuilt_path()) else {
        return payload;
    };
    let path_bytes = path.serialize_to_bytes();
    storage.clear();
    storage.extend_from_slice(payload);
    storage.resize(payload.len().next_multiple_of(align_of::<u32>()), 0);
    let span = DisplayListDataSpan {
        offset: u32::try_from(storage.len()).expect("a payload fits in u32"),
        size: u32::try_from(path_bytes.len()).expect("the path of a shape fits in u32"),
    };
    storage.extend_from_slice(&path_bytes);
    span.write_ffi_bytes(&mut storage[path_offset..path_offset + size_of::<DisplayListDataSpan>()]);
    storage
}
