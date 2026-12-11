/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The path of a 2D context or of a Path2D, which knows while it is exactly one simple shape.

use libcompositing_rust::display_list::commands::PathShapePathForm;
use libcompositing_rust::display_list::path_shape::{Shape, ShapeOfPath};
use libgfx_rust::path::{Path, PathVerb};
use libgfx_rust::{AffineTransform, FloatPoint, FloatSize};

use super::canvas_path::PathSink;
use crate::canvas_2d::context::multiply_transforms;

#[derive(Clone, Default)]
pub(crate) struct PathWithShape {
    path: Path,
    /// A transform is kept beside the shape's own coordinates, and other changes to the path end the shape.
    shape: Option<ShapeOfPath>,
}

pub(crate) struct PathEdit {
    path: Path,
    operation_count: usize,
    close_count: usize,
    added_shape: Option<Shape>,
}

#[derive(Clone, Copy)]
pub(crate) struct DrawnPath<'a> {
    pub(crate) path: &'a Path,
    pub(crate) shape: Option<ShapeOfPath>,
}

fn is_finite_point(point: &FloatPoint) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

impl PathWithShape {
    pub(crate) fn from_path(path: Path) -> Self {
        Self { path, shape: None }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn clear(&mut self) {
        self.path.clear();
        self.shape = None;
    }

    pub(crate) fn drawn(&self) -> DrawnPath<'_> {
        DrawnPath {
            path: &self.path,
            shape: self.shape,
        }
    }

    pub(crate) fn edit<R>(&mut self, edit: impl FnOnce(&mut PathEdit) -> R) -> R {
        let had_nothing = self.path.is_empty() && self.path.verbs().is_empty();
        let mut path_edit = PathEdit {
            path: std::mem::take(&mut self.path),
            operation_count: 0,
            close_count: 0,
            added_shape: None,
        };
        let result = edit(&mut path_edit);
        self.path = path_edit.path;
        if path_edit.operation_count == 0 {
            return result;
        }
        let only_closed_the_path = path_edit.operation_count == 1 && path_edit.close_count == 1;
        self.shape = match (path_edit.added_shape, self.shape) {
            (Some(shape), _) if had_nothing => Some(ShapeOfPath::new(shape))
                .filter(|shape| shape.can_be_recorded() && self.path.points().iter().all(is_finite_point)),
            (
                None,
                Some(
                    shape @ ShapeOfPath {
                        shape: Shape::Ellipse { .. },
                        path_form: PathShapePathForm::Built,
                        ..
                    },
                ),
            ) if only_closed_the_path => Some(shape.with_path_form(PathShapePathForm::Closed)),
            _ => self.line_shape(),
        };
        result
    }

    pub(crate) fn transform(&mut self, transform: AffineTransform) {
        self.path = self.path.copy_transformed(transform.values);
        self.shape = match self.shape {
            None => None,
            // The transformed points of a line are a line.
            Some(ShapeOfPath {
                shape: Shape::Line { .. },
                ..
            }) => self.line_shape(),
            Some(shape) => Some(ShapeOfPath {
                transform: Some(match shape.transform {
                    Some(earlier_transform) => multiply_transforms(transform, earlier_transform),
                    None => transform,
                }),
                ..shape
            })
            .filter(ShapeOfPath::can_be_recorded),
        };
    }

    /// The line that the path is, if it is a move and a line with finite points.
    fn line_shape(&self) -> Option<ShapeOfPath> {
        let ([PathVerb::Move, PathVerb::Line], [from, to]) = (self.path.verbs(), self.path.points()) else {
            return None;
        };
        (is_finite_point(from) && is_finite_point(to)).then(|| ShapeOfPath::new(Shape::Line { from: *from, to: *to }))
    }
}

impl PathEdit {
    pub(crate) fn append_path(&mut self, other: &Path) {
        self.operation_count += 1;
        self.path.append_path(other);
    }
}

impl PathSink for PathEdit {
    fn is_empty(&self) -> bool {
        self.path.is_empty()
    }

    fn last_point(&self) -> FloatPoint {
        self.path.last_point()
    }

    fn move_to(&mut self, point: FloatPoint) {
        self.operation_count += 1;
        self.path.move_to(point);
    }

    fn line_to(&mut self, point: FloatPoint) {
        self.operation_count += 1;
        self.path.line_to(point);
    }

    fn quadratic_bezier_curve_to(&mut self, through: FloatPoint, point: FloatPoint) {
        self.operation_count += 1;
        self.path.quadratic_bezier_curve_to(through, point);
    }

    fn cubic_bezier_curve_to(&mut self, c1: FloatPoint, c2: FloatPoint, point: FloatPoint) {
        self.operation_count += 1;
        self.path.cubic_bezier_curve_to(c1, c2, point);
    }

    fn elliptical_arc_to(
        &mut self,
        point: FloatPoint,
        radii: FloatSize,
        x_axis_rotation: f32,
        large_arc: bool,
        sweep: bool,
    ) {
        self.operation_count += 1;
        self.path
            .elliptical_arc_to(point, radii, x_axis_rotation, large_arc, sweep);
    }

    fn arc_to(&mut self, point: FloatPoint, radius: f32, large_arc: bool, sweep: bool) {
        self.operation_count += 1;
        self.path.arc_to(point, radius, large_arc, sweep);
    }

    fn elliptical_arc_around_center_to(
        &mut self,
        point: FloatPoint,
        center: FloatPoint,
        radii: FloatSize,
        x_axis_rotation: f32,
        sweep_angle: f64,
    ) {
        self.operation_count += 1;
        self.path
            .elliptical_arc_around_center_to(point, center, radii, x_axis_rotation, sweep_angle);
    }

    fn close(&mut self) {
        self.operation_count += 1;
        self.close_count += 1;
        self.path.close();
    }

    fn added_whole_shape(&mut self, shape: Shape) {
        self.added_shape = Some(shape);
    }
}

impl<'a> DrawnPath<'a> {
    pub(crate) fn without_shape(path: &'a Path) -> Self {
        Self { path, shape: None }
    }

    /// A path that is the shape, unless a number of the shape is not finite: such a path draws nothing.
    pub(crate) fn with_shape(path: &'a Path, shape: ShapeOfPath) -> Self {
        Self {
            path,
            shape: Some(shape).filter(ShapeOfPath::can_be_recorded),
        }
    }
}
