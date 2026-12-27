/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a point is inside a path, as the fill of the path covers it.
//!
//! https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-ispointinpath
//!
//! Every subpath counts as closed. The winding number of the path around the point decides: the edges
//! that cross the horizontal ray from the point to the right add one when they go down and subtract one
//! when they go up. An edge includes the point where it starts in y and excludes the one where it ends,
//! so that a ray through a vertex counts it once where the path passes through and not at all where it
//! turns back.
//!
//! A point on the path itself is inside. A point where one edge ends and the next starts is on the next
//! edge only. Where the edges through a point cancel out, as where the path goes back over itself and
//! so bounds nothing, the winding number decides after all.

use super::curves::{Curve, Point};
use super::geometry::{PathGeometry, Segment};
use crate::geometry::{FloatPoint, FloatRect};
use crate::paint_enums::WindingRule;

/// The furthest that a point may be off a curve, relative to the size of its coordinates, and still
/// lie on it. The position of a curve at a given y is solved for numerically.
const ON_CURVE_TOLERANCE: f64 = 1e-6;

/// The number of bisection steps that find the parameter of a monotonic curve at a given y. Each step
/// halves the interval, so the parameter ends up as precise as a double allows.
const BISECTION_STEPS: u32 = 64;

/// How close the sum of the unit tangents of the edges through a point has to come to zero for them to
/// cancel out.
const CANCELLED_TANGENTS_TOLERANCE: f64 = 1e-6;

pub(super) struct Crossings {
    point: Point,
    tolerance: f64,
    winding: i32,
    tangent_count: usize,
    tangent_sum: Point,
}

pub fn contains(geometry: &PathGeometry, x: f32, y: f32, fill_rule: WindingRule) -> bool {
    if !geometry.has_geometry() || !x.is_finite() || !y.is_finite() {
        return false;
    }
    let mut crossings = Crossings::new(Point::new(f64::from(x), f64::from(y)));
    for segment in geometry.filled_segments() {
        // A non-finite weight makes the contour undefined. Skipping just the conic
        // would still let its implicit closing line contribute a crossing or tangent.
        if let Segment::Conic(_, weight) = segment
            && !weight.is_finite()
        {
            return false;
        }
        crossings.add_segment(&Curve::from_segment(&segment));
    }
    crossings.contains(fill_rule)
}

/// Whether the fill of the path surely covers all of the rect: the middle of the rect is inside the
/// path, and no segment that bounds the fill can pass through the inside of the rect, as the bounds of
/// the points of each segment lie outside it. A rect the fill covers is answered false for where a
/// segment only passes near it.
pub fn surely_covers_rect(geometry: &PathGeometry, rect: FloatRect, fill_rule: WindingRule) -> bool {
    let (left, top, right, bottom) = (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
    if !geometry.has_geometry() || ![left, top, right, bottom].iter().all(|edge| edge.is_finite()) {
        return false;
    }
    let x = rect.x + rect.width / 2.0;
    let y = rect.y + rect.height / 2.0;
    let mut crossings = Crossings::new(Point::new(f64::from(x), f64::from(y)));

    enum Overlap {
        None,
        Ray,
        Rect,
    }
    let overlap = |points: &[FloatPoint]| {
        if points.iter().any(|point| point.y < bottom) && points.iter().any(|point| point.y > top) {
            if points.iter().any(|point| point.x < right) && points.iter().any(|point| point.x > left) {
                return Overlap::Rect;
            }
        } else if top < y && y < bottom {
            // Unless the center rounds to an edge, segments above or below the rect cannot
            // cross the horizontal ray either.
            return Overlap::None;
        }
        Overlap::Ray
    };

    for segment in geometry.filled_segments() {
        // Expose the size of each control polygon so the bounds tests unroll.
        let overlap = match &segment {
            // Only a finite nonnegative weight keeps the conic in its control box.
            Segment::Conic(_, weight) if *weight < 0.0 || !weight.is_finite() => return false,
            Segment::Line(points) => overlap(points),
            Segment::Conic(points, _) | Segment::Quad(points) => overlap(points),
            Segment::Cubic(points) => overlap(points),
        };
        match overlap {
            Overlap::None => continue,
            Overlap::Rect => return false,
            Overlap::Ray => {}
        }
        crossings.add_segment(&Curve::from_segment(&segment));
    }
    crossings.contains(fill_rule)
}

fn unit(vector: Point) -> Point {
    vector.scaled(1.0 / vector.length())
}

impl Crossings {
    pub(super) fn new(point: Point) -> Self {
        Self {
            point,
            tolerance: ON_CURVE_TOLERANCE * point.x.abs().max(point.y.abs()).max(1.0),
            winding: 0,
            tangent_count: 0,
            tangent_sum: Point::default(),
        }
    }

    pub(super) fn outside_bounds(&self, geometry: &PathGeometry, outset: f64) -> bool {
        let [left, top, width, height] = geometry.bounding_box().map(f64::from);
        // Allow for rounding the size to float, as well as the tolerance of
        // a point on a curve. A negative conic weight can escape the box.
        let margin = outset + self.tolerance + f64::from(f32::EPSILON) * (width + height);
        (self.point.x < left - margin
            || self.point.x > left + width + margin
            || self.point.y < top - margin
            || self.point.y > top + height + margin)
            && geometry.conic_weights().iter().all(|&weight| weight >= 0.0)
    }

    fn add_tangent(&mut self, direction: Point) {
        self.tangent_count += 1;
        self.tangent_sum = self.tangent_sum.plus(unit(direction));
    }

    pub(super) fn contains(&self, fill_rule: WindingRule) -> bool {
        if self.tangent_count % 2 == 1
            || self.tangent_sum.squared_length() > CANCELLED_TANGENTS_TOLERANCE * CANCELLED_TANGENTS_TOLERANCE
        {
            return true;
        }
        match fill_rule {
            WindingRule::Nonzero => self.winding != 0,
            WindingRule::EvenOdd => self.winding % 2 != 0,
        }
    }

    /// Count ray crossings and collect the unit tangents where a segment passes through the point.
    #[inline(always)]
    pub(super) fn add_segment(&mut self, curve: &Curve) {
        // With finite nonnegative weights a curve stays within the bounds of its control points.
        #[inline(always)]
        fn x_range<const N: usize>(controls: &[Point; N], y: f64) -> Option<(f64, f64)> {
            if controls.iter().all(|p| p.y < y) || controls.iter().all(|p| p.y > y) {
                return None;
            }
            let mut min = controls[0].x;
            let mut max = min;
            for control in &controls[1..] {
                min = min.min(control.x);
                max = max.max(control.x);
            }
            Some((min, max))
        }
        let point = self.point;
        let range = match curve {
            Curve::Line([start, end]) => {
                self.add_crossing_of_line(*start, *end);
                return;
            }
            Curve::Conic(_, weight) if *weight < 0.0 => {
                // Neither the control box nor the speed bound derived from it is reliable.
                // An unbounded range keeps the search from stopping early.
                self.add_curve_crossings(curve, f64::INFINITY);
                return;
            }
            Curve::Conic(p, _) | Curve::Quad(p) => x_range(p, point.y),
            Curve::Cubic(p) => x_range(p, point.y),
        };
        let Some((min_x, max_x)) = range else {
            return;
        };
        let tolerance = self.tolerance;
        if max_x < point.x - tolerance {
            return;
        }
        if min_x > point.x + tolerance {
            // The entire curve lies to the right of the point. Crossings in opposite directions
            // cancel, so only the sides of the ray on which the curve starts and ends matter.
            self.winding += i32::from(curve.end().y > point.y) - i32::from(curve.start().y > point.y);
            return;
        }

        // A curve whose control points all coincide has no tangent or crossing.
        if min_x != max_x || curve.control_points()[1..].iter().any(|p| p.y != curve.start().y) {
            self.add_curve_crossings(curve, max_x - min_x);
        }
    }

    // Keep the search and its temporaries off the fast path for lines and trivial crossings.
    #[inline(never)]
    fn add_curve_crossings(&mut self, curve: &Curve, x_range: f64) {
        let point = self.point;
        let tolerance = self.tolerance;
        // The derivative of a polynomial Bézier is a weighted average of adjacent differences
        // times the degree. For a conic, the numerator of the derivative is a quadratic
        // with control vectors scaled by 2w, 1 and 2w. The denominator is smallest at
        // an endpoint or halfway between them.
        let max_x_speed = x_range
            * match *curve {
                Curve::Conic(_, weight) => {
                    let minimum = (0.5 * (1.0 + weight)).min(1.0);
                    (2.0 * weight).max(1.0) / (minimum * minimum)
                }
                _ => (curve.control_points().len() - 1) as f64,
            };

        // Split at each turn in y. The end of a piece belongs to the next piece, and the end
        // of the segment to the next segment.
        for ((from, from_point), (to, to_point)) in
            monotonic_pieces(curve, (0.0, curve.start()), (1.0, curve.end()), |point| point.y)
        {
            let (low_y, high_y) = (from_point.y.min(to_point.y), from_point.y.max(to_point.y));
            if point.y < low_y || point.y > high_y {
                continue;
            }

            if low_y == high_y {
                // A piece that stays at one y can only have the point on it, at the parameters where it
                // reaches the x of the point, and crosses no ray.
                for ((from, start), (to, end)) in
                    monotonic_pieces(curve, (from, from_point), (to, to_point), |point| point.x)
                {
                    if point.x < start.x.min(end.x) || point.x > start.x.max(end.x) {
                        continue;
                    }
                    let (t, _) = bisect(curve, (from, start), (to, end), point.x, |point| point.x, |_, _| false);
                    if t < to
                        && let Some(direction) = curve.direction_at(t)
                    {
                        self.add_tangent(direction);
                    }
                }
                continue;
            }

            // Stop as soon as the whole remaining interval is on one side of the query point.
            // Allow for rounding in the midpoint and the evaluation of the curve.
            let (t, sample) = bisect(
                curve,
                (from, from_point),
                (to, to_point),
                point.y,
                |point| point.y,
                |sample, width| {
                    (sample.x - point.x).abs() > tolerance + max_x_speed * (0.5 * width + 16.0 * f64::EPSILON)
                },
            );
            if (sample.x - point.x).abs() <= tolerance {
                if t < to
                    && let Some(direction) = curve.direction_at(t)
                {
                    self.add_tangent(direction);
                }
                continue;
            }
            if point.y == high_y || sample.x < point.x {
                continue;
            }
            self.winding += if to_point.y > from_point.y { 1 } else { -1 };
        }
    }

    #[inline(always)]
    fn add_crossing_of_line(&mut self, start: Point, end: Point) {
        let point = self.point;
        let (low_y, high_y) = (start.y.min(end.y), start.y.max(end.y));
        if point.y < low_y || point.y > high_y {
            return;
        }
        // The sign of the cross product says on which side of the line the point is.
        let cross = (end.x - start.x) * (point.y - start.y) - (end.y - start.y) * (point.x - start.x);
        if cross == 0.0 && point.x >= start.x.min(end.x) && point.x <= start.x.max(end.x) {
            // The end of a line belongs to the next segment.
            if point != end {
                self.add_tangent(end.minus(start));
            }
            return;
        }
        if start.y == end.y || point.y == high_y {
            return;
        }
        // The point is left of a line that goes down when the cross product is positive, and left of one
        // that goes up when it is negative.
        let goes_down = end.y > start.y;
        if (goes_down && cross > 0.0) || (!goes_down && cross < 0.0) {
            self.winding += if goes_down { 1 } else { -1 };
        }
    }
}

type CurveSample = (f64, Point);

/// Split the given interval into monotonic pieces, evaluating each shared endpoint once.
/// Advancing the lower bound past each root also discards duplicate roots.
fn monotonic_pieces(
    curve: &Curve,
    mut from: CurveSample,
    to: CurveSample,
    coordinate: impl Fn(Point) -> f64,
) -> impl Iterator<Item = (CurveSample, CurveSample)> {
    let [first, second] = curve.turning_parameters(coordinate);
    [first, second, to.0].into_iter().filter_map(move |t| {
        if t > from.0 && t <= to.0 {
            let start = from;
            from = if t == to.0 { to } else { (t, curve.point_at(t)) };
            Some((start, from))
        } else {
            None
        }
    })
}

/// Find the given coordinate on a monotone piece of the curve. A caller that only needs the
/// side of the crossing can stop once the remaining parameter interval is narrow enough.
#[inline(never)]
fn bisect(
    curve: &Curve,
    (from, start): (f64, Point),
    (to, end): (f64, Point),
    value: f64,
    coordinate: impl Fn(Point) -> f64,
    stop: impl Fn(Point, f64) -> bool,
) -> CurveSample {
    let (from_value, to_value) = (coordinate(start), coordinate(end));
    if value == from_value {
        return (from, start);
    }
    if value == to_value {
        return (to, end);
    }
    // Keep the curve type fixed throughout the search so only the polynomial for that
    // curve is evaluated in the inner loop.
    #[inline(always)]
    fn search(
        mut from: f64,
        mut to: f64,
        curve: Curve,
        before: impl Fn(Point) -> bool,
        stop: impl Fn(Point, f64) -> bool,
    ) -> CurveSample {
        for _ in 0..BISECTION_STEPS {
            let middle = (from + to) / 2.0;
            let sample = curve.point_at(middle);
            if middle == from || middle == to || stop(sample, to - from) {
                return (middle, sample);
            }
            if before(sample) {
                from = middle;
            } else {
                to = middle;
            }
        }
        let middle = (from + to) / 2.0;
        (middle, curve.point_at(middle))
    }
    let increasing = to_value > from_value;
    let before = |sample| (coordinate(sample) < value) == increasing;
    match *curve {
        Curve::Line(_) => unreachable!(),
        Curve::Quad(p) => search(from, to, Curve::Quad(p), before, stop),
        Curve::Conic(p, w) => search(from, to, Curve::Conic(p, w), before, stop),
        Curve::Cubic(p) => search(from, to, Curve::Cubic(p), before, stop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crossings(curve: &Curve, point: Point) -> (i32, usize) {
        let mut crossings = Crossings::new(point);
        crossings.add_segment(curve);
        (crossings.winding, crossings.tangent_count)
    }

    #[test]
    fn crossings_on_the_same_side_cancel_in_pairs() {
        let curve = Curve::Cubic([
            Point::new(1.0, -1.0),
            Point::new(2.0, 8.0),
            Point::new(3.0, -8.0),
            Point::new(4.0, 1.0),
        ]);
        assert_eq!(crossings(&curve, Point::new(0.0, 0.0)), (1, 0));
        assert_eq!(crossings(&curve, Point::new(0.0, -1.0)), (1, 0));
        assert_eq!(crossings(&curve, Point::new(0.0, 1.0)), (0, 0));
        assert_eq!(crossings(&curve, Point::new(5.0, 0.0)), (0, 0));
    }

    #[test]
    fn a_negative_weight_can_take_a_conic_outside_its_control_box() {
        let point = |x, y| FloatPoint { x, y };
        // Each conic passes through the origin halfway along the curve. The fill extends
        // from there to the line closing the contour, beyond the controls in x or y.
        for (start, control, end, x, y) in [
            (point(1.0, -1.0), point(2.0, 0.0), point(1.0, 1.0), 0.5, 0.0),
            (point(-1.0, -1.0), point(-2.0, 0.0), point(-1.0, 1.0), -0.5, 0.0),
            (point(-1.0, 1.0), point(0.0, 2.0), point(1.0, 1.0), 0.0, 0.5),
        ] {
            let mut path = PathGeometry::new();
            path.move_to(start);
            path.conic_to(control, end, -0.5);
            for rule in [WindingRule::Nonzero, WindingRule::EvenOdd] {
                assert!(contains(&path, x, y, rule));
                assert!(contains(&path, 0.0, 0.0, rule));
                assert!(!contains(&path, -x, -y, rule));
            }
        }
    }

    #[test]
    fn a_non_finite_conic_weight_cannot_establish_a_hit() {
        let point = |x| FloatPoint { x, y: 0.0 };
        for weight in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for (control, end) in [(0.0, 0.0), (1.0, 2.0)] {
                let mut path = PathGeometry::new();
                path.move_to(point(0.0));
                path.conic_to(point(control), point(end), weight);
                for rule in [WindingRule::Nonzero, WindingRule::EvenOdd] {
                    assert!(!contains(&path, 0.0, 0.0, rule));
                    assert!(!contains(&path, control, 0.0, rule));
                }
            }
        }
    }

    #[test]
    fn near_a_crossing_the_search_distinguishes_the_curve_from_either_side() {
        let curve = Curve::Quad([Point::new(0.0, 0.0), Point::new(2.0, 2.0), Point::new(4.0, 0.0)]);
        // The two crossings at y = 0.75 have x = 1 and x = 3.
        assert_eq!(crossings(&curve, Point::new(1.0 - 2e-6, 0.75)), (0, 0));
        assert_eq!(crossings(&curve, Point::new(1.0 - 5e-7, 0.75)), (-1, 1));
        assert_eq!(crossings(&curve, Point::new(1.0 + 5e-7, 0.75)), (-1, 1));
        assert_eq!(crossings(&curve, Point::new(1.0 + 2e-6, 0.75)), (-1, 0));
        assert_eq!(crossings(&curve, Point::new(2.0, 1.0)), (0, 1));
    }

    #[test]
    fn coverage_includes_the_implicit_closes_between_contours_and_at_the_end() {
        let point = |x, y| FloatPoint { x, y };
        let rect = |x, y| FloatRect {
            x,
            y,
            width: 1.0,
            height: 1.0,
        };
        let mut path = PathGeometry::new();
        for left in [0.0, 20.0] {
            path.move_to(point(left, 0.0));
            path.line_to(point(left + 10.0, 0.0));
            path.line_to(point(left + 10.0, 10.0));
            path.line_to(point(left, 10.0));
        }

        for left in [0.0, 20.0] {
            assert!(surely_covers_rect(&path, rect(left, 4.0), WindingRule::Nonzero));
            assert!(!surely_covers_rect(&path, rect(left - 0.5, 4.0), WindingRule::Nonzero));
            assert!(!contains(&path, left - 1.0, 4.0, WindingRule::EvenOdd));
            assert!(contains(&path, left, 4.0, WindingRule::EvenOdd));
        }

        // A center that rounds to the top or bottom of a rect can still lie on an edge.
        let tiny = FloatRect {
            x: 2.0,
            y: 10.0,
            width: 1.0,
            height: f32::EPSILON,
        };
        assert!(surely_covers_rect(&path, tiny, WindingRule::EvenOdd));

        // A conic with a negative or non-finite weight cannot establish coverage.
        for weight in [-0.5, f32::NAN, f32::INFINITY] {
            let mut path = path.clone();
            path.move_to(point(0.0, 50.0));
            path.conic_to(point(10.0, 60.0), point(20.0, 50.0), weight);
            assert!(!surely_covers_rect(&path, rect(1.0, 1.0), WindingRule::Nonzero));
        }
    }

    #[test]
    fn retraced_curves_cancel_their_tangents() {
        let mut path = PathGeometry::new();
        let start = FloatPoint { x: 0.0, y: 0.0 };
        let control = FloatPoint { x: 2.0, y: 2.0 };
        let end = FloatPoint { x: 4.0, y: 0.0 };
        path.move_to(start);
        path.quadratic_bezier_curve_to(control, end);
        path.quadratic_bezier_curve_to(control, start);
        path.line_to(start);
        path.cubic_bezier_curve_to(start, start, start);
        for x in [1.0, 2.0, 3.0] {
            let y = if x == 2.0 { 1.0 } else { 0.75 };
            assert!(!contains(&path, x, y, WindingRule::Nonzero));
            assert!(!contains(&path, x, y, WindingRule::EvenOdd));
        }

        let mut path = PathGeometry::new();
        path.move_to(start);
        path.quadratic_bezier_curve_to(end, start);
        assert!(!contains(&path, 1.0, 0.0, WindingRule::Nonzero));
    }

    #[test]
    fn a_repeated_root_splits_the_curve_only_once() {
        let curve = Curve::Cubic([
            Point::new(0.0, 0.0),
            Point::new(1.0, 1.0),
            Point::new(2.0, 0.0),
            Point::new(3.0, 1.0),
        ]);
        // y'(t) = 3 (2t - 1)^2.
        let pieces = monotonic_pieces(&curve, (0.0, curve.start()), (1.0, curve.end()), |p| p.y);
        assert_eq!(pieces.map(|(_, (end, _))| end).collect::<Vec<_>>(), [0.5, 1.0]);
        assert_eq!(crossings(&curve, Point::new(1.5, 0.5)), (0, 1));
    }
}
