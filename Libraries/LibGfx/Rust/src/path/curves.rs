/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Points, tangents and subdivisions of the segments of a path, computed in double precision.

use core::ops::{Add, Div, Mul, Sub};

use super::geometry::Segment;
use crate::geometry::FloatPoint;
use ak::math;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn from_float(point: FloatPoint) -> Self {
        Self::new(f64::from(point.x), f64::from(point.y))
    }

    pub fn to_float(self) -> FloatPoint {
        FloatPoint {
            x: self.x as f32,
            y: self.y as f32,
        }
    }

    pub fn plus(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    pub fn minus(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    pub fn scaled(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor)
    }

    pub fn squared_length(self) -> f64 {
        self.x * self.x + self.y * self.y
    }

    pub fn length(self) -> f64 {
        // Path coordinates are floats widened to double. Squaring them leaves plenty of exponent
        // range. Keep hypot's scaling for exceptional results of intermediate computations.
        let squared = self.squared_length();
        if squared.is_normal() {
            squared.sqrt()
        } else {
            math::hypot(self.x, self.y)
        }
    }

    pub fn distance_to(self, other: Self) -> f64 {
        self.minus(other).length()
    }

    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self::new(self.x + (other.x - self.x) * t, self.y + (other.y - self.y) * t)
    }
}

/// A segment with its points in double precision. A line is a curve of degree one.
#[derive(Clone, Copy, Debug)]
pub enum Curve {
    Line([Point; 2]),
    Quad([Point; 3]),
    Conic([Point; 3], f64),
    Cubic([Point; 4]),
}

impl Curve {
    #[inline(always)]
    pub fn from_segment(segment: &Segment) -> Self {
        let convert = Point::from_float;
        match segment {
            Segment::Line(points) => Self::Line(points.map(convert)),
            Segment::Quad(points) => Self::Quad(points.map(convert)),
            Segment::Conic(points, weight) => Self::Conic(points.map(convert), f64::from(*weight)),
            Segment::Cubic(points) => Self::Cubic(points.map(convert)),
        }
    }

    pub fn control_points(&self) -> &[Point] {
        match self {
            Self::Line(points) => points,
            Self::Quad(points) | Self::Conic(points, _) => points,
            Self::Cubic(points) => points,
        }
    }

    pub fn start(&self) -> Point {
        self.control_points()[0]
    }

    pub fn end(&self) -> Point {
        *self.control_points().last().expect("a curve has points")
    }

    #[inline(always)]
    pub fn point_at(&self, t: f64) -> Point {
        let u = 1.0 - t;
        match *self {
            Self::Line([p0, p1]) => p0.lerp(p1, t),
            Self::Quad([p0, p1, p2]) => {
                let (a, b, c) = (u * u, 2.0 * u * t, t * t);
                Point::new(a * p0.x + b * p1.x + c * p2.x, a * p0.y + b * p1.y + c * p2.y)
            }
            Self::Conic([p0, p1, p2], weight) => {
                let (a, b, c) = (u * u, 2.0 * weight * u * t, t * t);
                let denominator = a + b + c;
                Point::new(
                    (a * p0.x + b * p1.x + c * p2.x) / denominator,
                    (a * p0.y + b * p1.y + c * p2.y) / denominator,
                )
            }
            Self::Cubic([p0, p1, p2, p3]) => {
                let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                Point::new(
                    a * p0.x + b * p1.x + c * p2.x + d * p3.x,
                    a * p0.y + b * p1.y + c * p2.y + d * p3.y,
                )
            }
        }
    }

    /// The derivative of the curve with respect to its parameter.
    #[inline]
    pub fn derivative_at(&self, t: f64) -> Point {
        let [x, y] = self.derivative_components(t);
        Point::new(x, y)
    }

    /// Components of the derivative, either at one parameter or at a vector of quadrature nodes.
    // Inline into the sampling loop to hoist differences of control points and their factors.
    #[inline(always)]
    pub(super) fn derivative_components<T>(&self, t: T) -> [T; 2]
    where
        T: Copy + From<f64> + Add<Output = T> + Sub<Output = T> + Mul<Output = T> + Div<Output = T>,
    {
        let u = T::from(1.0) - t;
        let scale = |point: Point, factor: T| [T::from(point.x) * factor, T::from(point.y) * factor];
        let plus = |a: [T; 2], b: [T; 2]| [a[0] + b[0], a[1] + b[1]];
        match *self {
            Self::Line([p0, p1]) => {
                let difference = p1.minus(p0);
                [T::from(difference.x), T::from(difference.y)]
            }
            Self::Quad([p0, p1, p2]) => plus(
                scale(p1.minus(p0), T::from(2.0) * u),
                scale(p2.minus(p1), T::from(2.0) * t),
            ),
            Self::Conic([p0, p1, p2], weight) => {
                // Collecting terms in N'D - ND' leaves just a quadratic in the differences of
                // control points. This also avoids cancellation for curves far from the origin.
                let (a, b, c) = (u * u, u * t, t * t);
                let denominator = T::from(1.0) + T::from(2.0 * (weight - 1.0)) * b;
                let factor = T::from(2.0) / (denominator * denominator);
                let [x, y] = plus(
                    plus(scale(p1.minus(p0).scaled(weight), a), scale(p2.minus(p0), b)),
                    scale(p2.minus(p1).scaled(weight), c),
                );
                [x * factor, y * factor]
            }
            Self::Cubic([p0, p1, p2, p3]) => plus(
                plus(
                    scale(p1.minus(p0).scaled(3.0), u * u),
                    scale(p2.minus(p1).scaled(6.0), u * t),
                ),
                scale(p3.minus(p2).scaled(3.0), t * t),
            ),
        }
    }

    /// The direction in which the curve goes at the parameter. Where the derivative vanishes, as at
    /// an end whose control point coincides with it, the direction comes from the next points.
    pub fn direction_at(&self, t: f64) -> Option<Point> {
        let derivative = self.derivative_at(t);
        if derivative != Point::default() {
            return Some(derivative);
        }
        let points = self.control_points();
        if t <= 0.5 {
            let start = points[0];
            points[1..]
                .iter()
                .map(|point| point.minus(start))
                .find(|vector| *vector != Point::default())
        } else {
            let end = points[points.len() - 1];
            points[..points.len() - 1]
                .iter()
                .rev()
                .map(|point| end.minus(*point))
                .find(|vector| *vector != Point::default())
        }
    }

    /// The two roots of the derivative in the given coordinate, in increasing order.
    /// Missing roots are represented by zero, outside every open subinterval of (0, 1).
    #[inline]
    pub fn turning_parameters(&self, coordinate: impl Fn(Point) -> f64) -> [f64; 2] {
        let [first, second] = match *self {
            Self::Line(_) => [0.0; 2],
            Self::Quad([p0, p1, p2]) => {
                let (v0, v1, v2) = (coordinate(p0), coordinate(p1), coordinate(p2));
                // The derivative is linear: (v1 - v0) + t (v0 - 2 v1 + v2), up to a factor of 2.
                solve_quadratic(0.0, v0 - 2.0 * v1 + v2, v1 - v0)
            }
            Self::Conic([p0, p1, p2], weight) => {
                // The derivative has the sign of N'(t) D(t) - N(t) D'(t), whose cubic terms cancel. With the
                // coordinate measured from p0, it is (w (v1 - v0)) + t (v2 - v0 - 2 w (v1 - v0))
                // + t^2 (w - 1) (v2 - v0) times 2.
                let (b, c) = (coordinate(p1) - coordinate(p0), coordinate(p2) - coordinate(p0));
                solve_quadratic((weight - 1.0) * c, c - 2.0 * weight * b, weight * b)
            }
            Self::Cubic([p0, p1, p2, p3]) => {
                let (v0, v1, v2, v3) = (coordinate(p0), coordinate(p1), coordinate(p2), coordinate(p3));
                // The derivative over 3 is a t^2 + b t + c.
                let a = v3 - 3.0 * v2 + 3.0 * v1 - v0;
                let b = 2.0 * (v2 - 2.0 * v1 + v0);
                let c = v1 - v0;
                solve_quadratic(a, b, c)
            }
        };
        if first > second {
            [second, first]
        } else {
            [first, second]
        }
    }
}

/// The real roots of a t^2 + b t + c. Only roots in (0, 1) will be used.
#[inline]
fn solve_quadratic(a: f64, b: f64, c: f64) -> [f64; 2] {
    if a == 0.0 {
        return if b == 0.0 { [0.0; 2] } else { [-c / b, 0.0] };
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return [0.0; 2];
    }
    // The form that avoids subtracting nearly equal values.
    let root = discriminant.sqrt();
    let q = -0.5 * (b + if b < 0.0 { -root } else { root });
    if q == 0.0 {
        return [0.0; 2];
    }
    [q / a, c / q]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_of_vectors_at_different_scales() {
        for scale in [
            0.0,
            1e-200,
            f64::from(f32::from_bits(1)),
            1.0,
            f64::from(f32::MAX),
            1e200,
        ] {
            let vector = Point::new(3.0 * scale, -4.0 * scale);
            let expected = 5.0 * scale;
            assert!((vector.length() - expected).abs() <= expected * f64::EPSILON);
        }
    }

    #[test]
    fn conic_derivatives_do_not_depend_on_the_origin() {
        let points = [Point::new(-8.0, 0.0), Point::new(0.0, 8.0), Point::new(8.0, 0.0)];
        let translated = points.map(|point| point.plus(Point::new(8_000_000.0, -4_000_000.0)));
        for weight in [f64::from(f32::MIN_POSITIVE), 0.5, 1.0, 10.0, f64::from(f32::MAX)] {
            let curve = Curve::Conic(points, weight);
            let shifted = Curve::Conic(translated, weight);
            assert_eq!(curve.derivative_at(0.0), Point::new(16.0 * weight, 16.0 * weight));
            assert_eq!(curve.derivative_at(1.0), Point::new(16.0 * weight, -16.0 * weight));
            for t in [0.0, 0.125, 0.5, 0.7, 1.0] {
                assert_eq!(shifted.derivative_at(t), curve.derivative_at(t));
            }
        }
    }
}
