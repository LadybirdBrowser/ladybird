/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Elliptical arcs as conics.
//!
//! https://www.w3.org/TR/SVG2/implnote.html#ArcConversionEndpointToCenter
//!
//! The arc goes from the endpoint parameterization of the SVG path command to a center, radii and
//! a range of angles on the ellipse. A conic is exactly an arc of an ellipse: on the unit circle, the
//! arc from angle a to angle a + d has its ends as the end points, the point where the tangents at
//! the ends meet, (cos(a + d / 2), sin(a + d / 2)) / cos(d / 2), as the control point, and cos(d / 2)
//! as the weight. Mapping the three points onto the ellipse keeps the weight.

use super::curves::Point;
use super::geometry::PathGeometry;
use crate::geometry::FloatPoint;
use crate::trigonometry::sincos_f64;
use ak::math;
use std::f64::consts::PI;

/// An ellipse, as the mapping of the unit circle that scales it by the radii, turns it by the rotation and moves it
/// to the center.
struct Ellipse {
    center_x: f64,
    center_y: f64,
    radius_x: f64,
    radius_y: f64,
    sin_rotation: f64,
    cos_rotation: f64,
}

impl Ellipse {
    fn point(&self, unit_x: f64, unit_y: f64) -> FloatPoint {
        self.map_point(snap_to_axis(unit_x), snap_to_axis(unit_y))
    }

    fn map_point(&self, unit_x: f64, unit_y: f64) -> FloatPoint {
        let x = self.radius_x * unit_x;
        let y = self.radius_y * unit_y;
        FloatPoint {
            x: (self.center_x + self.cos_rotation * x - self.sin_rotation * y) as f32,
            y: (self.center_y + self.sin_rotation * x + self.cos_rotation * y) as f32,
        }
    }
}

/// Canvas arcTo() uses the requested radius. A rounded CSS polygon limits
/// each side of the corner to half of the adjacent edge.
pub enum CornerRadius {
    Fixed(f64),
    ClampedToHalfEdges(f32),
}

/// The shorter circular arc tangent to the two rays leaving a corner.
#[derive(Clone, Copy)]
pub struct TangentArc {
    start: Point,
    corner: Point,
    end: Point,
    weight: f64,
}

impl TangentArc {
    #[inline]
    pub fn new(previous: FloatPoint, vertex: FloatPoint, next: FloatPoint, radius: CornerRadius) -> Option<Self> {
        // Widen before subtracting. The differences and their squares fit in a double.
        let corner = Point::from_float(vertex);
        let a = Point::from_float(previous).minus(corner);
        let b = Point::from_float(next).minus(corner);
        let cross = (a.x * b.y - a.y * b.x).abs();
        if cross == 0.0 {
            return None;
        }
        let length_a = a.squared_length().sqrt();
        let length_b = b.squared_length().sqrt();
        let lengths = length_a * length_b;
        let dot = a.x * b.x + a.y * b.y;
        // For the angle θ between the rays the tangent points are radius * cot(θ / 2)
        // from the corner. Use the half-angle identity that adds magnitudes in each case.
        let cotangent = if dot > 0.0 {
            (lengths + dot) / cross
        } else {
            cross / (lengths - dot)
        };
        let distance = match radius {
            CornerRadius::Fixed(radius) => radius * cotangent,
            // Preserve the polygon cutoff of tan(θ / 2) <= 1e-9 at a near reversal.
            CornerRadius::ClampedToHalfEdges(_) if cotangent >= 1e9 => return None,
            CornerRadius::ClampedToHalfEdges(radius) => {
                (f64::from(radius) * cotangent).min(0.5 * length_a.min(length_b))
            }
        };
        Some(Self {
            start: corner.plus(a.scaled(distance / length_a)),
            corner,
            end: corner.plus(b.scaled(distance / length_b)),
            weight: 1.0 / (1.0 + cotangent * cotangent).sqrt(),
        })
    }

    pub fn start(self) -> FloatPoint {
        self.start.to_float()
    }

    pub fn end(self) -> FloatPoint {
        self.end.to_float()
    }

    #[inline]
    pub fn for_each_conic(self, mut conic_to: impl FnMut(FloatPoint, FloatPoint, f32)) {
        // The tangents intersect at the corner. That is the conic's control point,
        // and the weight is the cosine of half the turn, i.e. sin(θ / 2).
        if self.weight >= 0.5 {
            conic_to(self.corner.to_float(), self.end(), self.weight as f32);
            return;
        }

        // Keep each conic within 120 degrees. Subdivide the rational quadratic at
        // its midpoint before rounding the controls to floats.
        let scale = 1.0 / (1.0 + self.weight);
        let weighted_corner = self.corner.scaled(self.weight);
        let first = self.start.plus(weighted_corner).scaled(scale);
        let second = self.end.plus(weighted_corner).scaled(scale);
        let midpoint = first.plus(second).scaled(0.5);
        let weight = ((1.0 + self.weight) / 2.0).sqrt() as f32;
        conic_to(first.to_float(), midpoint.to_float(), weight);
        conic_to(second.to_float(), self.end(), weight);
    }
}

/// The rotation of an ellipse's axes. Canvas uses the same rotation to find
/// the endpoints and to map the arc's control points.
#[derive(Clone, Copy, Debug)]
pub struct EllipseRotation {
    sine: f64,
    cosine: f64,
}

impl From<f32> for EllipseRotation {
    #[inline]
    fn from(radians: f32) -> Self {
        let (sine, cosine) = if radians == 0.0 {
            (f64::from(radians), 1.0)
        } else {
            sincos_f64(f64::from(radians))
        };
        Self { sine, cosine }
    }
}

impl EllipseRotation {
    #[inline]
    pub fn sin_cos(self) -> (f64, f64) {
        (self.sine, self.cosine)
    }
}

pub(super) fn append_elliptical_arc(
    geometry: &mut PathGeometry,
    end: FloatPoint,
    radii: (f32, f32),
    rotation: EllipseRotation,
    large_arc: bool,
    sweep: bool,
) {
    if ![end.x, end.y, radii.0, radii.1].iter().all(|value| value.is_finite()) || !rotation.sine.is_finite() {
        return;
    }

    let start = geometry.last_point();
    // OPTIMIZATION: The corners of rounded rectangles and the quarters of axis-aligned ellipses
    //               have their tangents along the axes. Their intersection is the control point.
    if !large_arc && rotation.sine == 0.0 {
        let dx = f64::from(end.x) - f64::from(start.x);
        let dy = f64::from(end.y) - f64::from(start.y);
        if dx.abs() == f64::from(radii.0.abs()) && dy.abs() == f64::from(radii.1.abs()) && dx != 0.0 && dy != 0.0 {
            let control = if (dx * dy > 0.0) == sweep {
                FloatPoint { x: end.x, y: start.y }
            } else {
                FloatPoint { x: start.x, y: end.y }
            };
            geometry.contour_conic_to(control, end, std::f32::consts::FRAC_1_SQRT_2);
            return;
        }
    }

    append_general_arc(geometry, start, end, radii, rotation, large_arc, sweep);
}

// Keep the registers and stack space for the general solution off the quarter-turn path.
#[inline(never)]
fn append_general_arc(
    geometry: &mut PathGeometry,
    start: FloatPoint,
    end: FloatPoint,
    radii: (f32, f32),
    rotation: EllipseRotation,
    large_arc: bool,
    sweep: bool,
) {
    let Some(arc) = resolve_elliptical_arc(start, end, radii, rotation, large_arc, sweep) else {
        geometry.contour_line_to(end);
        return;
    };

    let ellipse = &arc.ellipse;
    let (x, y) = arc.start_on_circle;
    let (sine, cosine) = arc.half_sweep;
    // At sweeps of 120° and 240° the cosine of half the sweep is 1/2 and -1/2.
    // Allow an extra 1e-9 of a third turn, as when splitting by angle. At each
    // threshold the sine is sqrt(3)/2, and the quadratic correction is below
    // 3e-19, smaller than one ulp of either cosine.
    let tolerance = 1e-9 * (PI / 3.0) * (3.0_f64.sqrt() / 2.0);
    if cosine >= 0.5 - tolerance {
        let tangent = sine / cosine;
        let control = ellipse.point(x - y * tangent, y + x * tangent);
        geometry.contour_conic_to(control, end, cosine as f32);
    } else if cosine >= -0.5 - tolerance {
        // For two equal arcs, apply the half-angle identities once more.
        let mid_x = x * cosine - y * sine;
        let mid_y = y * cosine + x * sine;
        // The controls lie on the tangent at the midpoint. Their distance from the
        // midpoint on the unit circle is the tangent of a quarter of the sweep.
        let tangent = sine / (1.0 + cosine);
        let (dx, dy) = (-mid_y * tangent, mid_x * tangent);
        geometry.contour_conics(
            [
                [ellipse.point(mid_x - dx, mid_y - dy), ellipse.point(mid_x, mid_y)],
                [ellipse.point(mid_x + dx, mid_y + dy), end],
            ],
            ((1.0 + cosine) / 2.0).sqrt() as f32,
        );
    } else {
        // The middle conic spans the midpoint of the arc. Find its endpoints by rotating
        // the midpoint back and forth through half the angle of one conic.
        let step_sine = sine_of_third_angle(sine);
        let weight = (1.0 - step_sine * step_sine).sqrt();
        let tangent = step_sine / weight;
        let (end_x, end_y) = arc.end_on_circle;
        let mid_x = x * cosine - y * sine;
        let mid_y = y * cosine + x * sine;
        geometry.contour_conics(
            [
                [
                    ellipse.point(x - y * tangent, y + x * tangent),
                    ellipse.point(mid_x * weight + mid_y * step_sine, mid_y * weight - mid_x * step_sine),
                ],
                [
                    ellipse.point(mid_x / weight, mid_y / weight),
                    ellipse.point(mid_x * weight - mid_y * step_sine, mid_y * weight + mid_x * step_sine),
                ],
                [ellipse.point(end_x + end_y * tangent, end_y - end_x * tangent), end],
            ],
            weight as f32,
        );
    }
}

/// Given sin(3a) for 120° ≤ |3a| ≤ 180°, find sin(a).
fn sine_of_third_angle(sine: f64) -> f64 {
    // At 40° ≤ a ≤ 60°, 3s - 4s³ = sin(3a) is strictly decreasing in s = sin(a).
    // Start near the secant between the endpoints. This puts s within 0.026 of the
    // root, close enough for four steps of Newton's method to reach double precision.
    let target = sine.abs();
    let mut s = 0.5 * 3.0_f64.sqrt() - 0.25 * target;
    for _ in 0..4 {
        let square = s * s;
        s += (target - s * (3.0 - 4.0 * square)) / (3.0 - 12.0 * square);
    }
    s.copysign(sine)
}

struct ResolvedArc {
    ellipse: Ellipse,
    start_on_circle: (f64, f64),
    end_on_circle: (f64, f64),
    half_sweep: (f64, f64),
}

#[inline(always)]
fn resolve_elliptical_arc(
    start: FloatPoint,
    end: FloatPoint,
    radii: (f32, f32),
    rotation: impl Into<EllipseRotation>,
    large_arc: bool,
    sweep: bool,
) -> Option<ResolvedArc> {
    let (mut radius_x, mut radius_y) = (f64::from(radii.0.abs()), f64::from(radii.1.abs()));
    if start == end || radius_x == 0.0 || radius_y == 0.0 {
        return None;
    }

    let (sin_rotation, cos_rotation) = rotation.into().sin_cos();
    let (start_x, start_y) = (f64::from(start.x), f64::from(start.y));
    let (end_x, end_y) = (f64::from(end.x), f64::from(end.y));

    // The start point in a frame centered between the end points, with the axes of the ellipse.
    let half_difference_x = (start_x - end_x) / 2.0;
    let half_difference_y = (start_y - end_y) / 2.0;
    let start_in_frame_x = cos_rotation * half_difference_x + sin_rotation * half_difference_y;
    let start_in_frame_y = -sin_rotation * half_difference_x + cos_rotation * half_difference_y;

    // On the unit circle, half the chord length is the sine of half the sweep. The distance
    // from the midpoint to the center is the absolute value of the cosine of half the sweep.
    let mut x = start_in_frame_x / radius_x;
    let mut y = start_in_frame_y / radius_y;
    let squared = x * x + y * y;
    let (sine, cosine) = if squared >= 1.0 {
        // https://www.w3.org/TR/SVG2/implnote.html#ArcCorrectionOutOfRangeRadii
        // Grow both radii just enough for the ellipse to reach both points.
        // The chord is then a diameter, with the center exactly at its midpoint.
        let scale = squared.sqrt();
        radius_x *= scale;
        radius_y *= scale;
        x /= scale;
        y /= scale;
        (1.0, 0.0)
    } else {
        (squared.sqrt(), (1.0 - squared).sqrt())
    };
    let sine = if sweep { sine } else { -sine };
    let cosine = if large_arc { -cosine } else { cosine };
    // The center lies on the perpendicular bisector of the chord.
    let center_factor = cosine / sine;
    let unit_center_x = y * center_factor;
    let unit_center_y = -x * center_factor;
    let center_in_frame_x = unit_center_x * radius_x;
    let center_in_frame_y = unit_center_y * radius_y;
    let center_x = cos_rotation * center_in_frame_x - sin_rotation * center_in_frame_y + (start_x + end_x) / 2.0;
    let center_y = sin_rotation * center_in_frame_x + cos_rotation * center_in_frame_y + (start_y + end_y) / 2.0;

    let start_on_circle = (x - unit_center_x, y - unit_center_y);
    let end_on_circle = (-x - unit_center_x, -y - unit_center_y);
    if !(start_on_circle.0.is_finite()
        && start_on_circle.1.is_finite()
        && end_on_circle.0.is_finite()
        && end_on_circle.1.is_finite()
        && center_x.is_finite()
        && center_y.is_finite())
    {
        return None;
    }

    let ellipse = Ellipse {
        center_x,
        center_y,
        radius_x,
        radius_y,
        sin_rotation,
        cos_rotation,
    };
    Some(ResolvedArc {
        ellipse,
        start_on_circle,
        end_on_circle,
        half_sweep: (sine, cosine),
    })
}

/// Trace two half turns from the current point, through its opposite and back.
/// Unlike the endpoint form this does not grow the radii to fit the endpoints.
pub(super) fn append_ellipse(
    geometry: &mut PathGeometry,
    opposite: FloatPoint,
    center: FloatPoint,
    radii: (f32, f32),
    rotation: EllipseRotation,
    sweep: bool,
) {
    if ![center.x, center.y, radii.0, radii.1]
        .iter()
        .all(|value| value.is_finite())
        || !rotation.sine.is_finite()
    {
        return;
    }
    let ellipse = Ellipse {
        center_x: f64::from(center.x),
        center_y: f64::from(center.y),
        radius_x: f64::from(radii.0.abs()),
        radius_y: f64::from(radii.1.abs()),
        sin_rotation: rotation.sine,
        cos_rotation: rotation.cosine,
    };
    let direction = if sweep { 1.0 } else { -1.0 };

    let start = geometry.last_point();
    if start == opposite
        || ellipse.radius_x == 0.0
        || ellipse.radius_y == 0.0
        || ![start.x, start.y, opposite.x, opposite.y]
            .into_iter()
            .all(f32::is_finite)
    {
        for end in [opposite, start] {
            if end.x.is_finite() && end.y.is_finite() {
                geometry.contour_line_to(end);
            }
        }
        return;
    }

    const WEIGHT: f32 = std::f32::consts::FRAC_1_SQRT_2;
    // Normalize the starting point of each half independently. The stored
    // endpoints are rounded to floats and need not be exactly antipodal.
    // Rounding can even move one endpoint to the center.
    let first = (start != center).then(|| half_turn(&ellipse, start, opposite, direction));
    let second = (opposite != center).then(|| half_turn(&ellipse, opposite, start, direction));
    match (first, second) {
        (Some([a, b]), Some([c, d])) => geometry.contour_conics([a, b, c, d], WEIGHT),
        (Some(conics), None) => {
            geometry.contour_conics(conics, WEIGHT);
            geometry.contour_line_to(start);
        }
        (None, Some(conics)) => {
            geometry.contour_line_to(opposite);
            geometry.contour_conics(conics, WEIGHT);
        }
        (None, None) => unreachable!("the endpoints are distinct"),
    }
}

#[inline(always)]
fn half_turn(ellipse: &Ellipse, from: FloatPoint, to: FloatPoint, direction: f64) -> [[FloatPoint; 2]; 2] {
    let offset_x = f64::from(from.x) - ellipse.center_x;
    let offset_y = f64::from(from.y) - ellipse.center_y;

    // OPTIMIZATION: The usual circle starts on the horizontal axis.
    if offset_y == 0.0 && ellipse.sin_rotation == 0.0 {
        let dx = ellipse.radius_x.copysign(offset_x);
        let dy = ellipse.radius_y.copysign(offset_x) * direction;
        let y = (ellipse.center_y + dy) as f32;
        let at = |offset| FloatPoint {
            x: (ellipse.center_x + offset) as f32,
            y,
        };
        return [[at(dx), at(0.0)], [at(-dx), to]];
    }
    let x = (ellipse.cos_rotation * offset_x + ellipse.sin_rotation * offset_y) / ellipse.radius_x;
    let y = (-ellipse.sin_rotation * offset_x + ellipse.cos_rotation * offset_y) / ellipse.radius_y;
    // The input points and nonzero radii are floats. Both squares fit in
    // double precision and the starting point differs from the center.
    let length = (x * x + y * y).sqrt();
    half_turn_conics(ellipse, (x / length, y / length), direction, to)
}

// The midpoint is the start vector turned through a right angle.
fn half_turn_conics(ellipse: &Ellipse, (x, y): (f64, f64), direction: f64, end: FloatPoint) -> [[FloatPoint; 2]; 2] {
    let (mid_x, mid_y) = (-y * direction, x * direction);
    let control_x = snap_to_axis(mid_x + x);
    let control_y = snap_to_axis(mid_y + y);
    // Rotating the first control by the same quarter turn gives the second.
    // As in snap_to_axis, keep zero coordinates positive.
    let next_x = -control_y * direction;
    let next_y = control_x * direction;
    [
        [ellipse.map_point(control_x, control_y), ellipse.point(mid_x, mid_y)],
        [ellipse.map_point(next_x + 0.0, next_y + 0.0), end],
    ]
}

pub fn elliptical_arc_tangent_angles(
    start: FloatPoint,
    end: FloatPoint,
    radii: (f32, f32),
    x_axis_rotation: f32,
    large_arc: bool,
    sweep: bool,
) -> Option<[f64; 2]> {
    if start == end
        || ![start.x, start.y, end.x, end.y, radii.0, radii.1, x_axis_rotation]
            .iter()
            .all(|value| value.is_finite())
    {
        return None;
    }
    let Some(arc) = resolve_elliptical_arc(start, end, radii, x_axis_rotation, large_arc, sweep) else {
        let dx = f64::from(end.x) - f64::from(start.x);
        let dy = f64::from(end.y) - f64::from(start.y);
        let chord_angle = math::atan2(dy, dx);
        return Some([chord_angle; 2]);
    };

    let Ellipse {
        sin_rotation,
        cos_rotation,
        radius_x,
        radius_y,
        ..
    } = arc.ellipse;
    let sweep_sign = if sweep { 1.0 } else { -1.0 };
    Some([arc.start_on_circle, arc.end_on_circle].map(|(unit_x, unit_y)| {
        // Map the unit circle's tangent through the ellipse's scale and rotation.
        let tangent_x = -unit_y * radius_x;
        let tangent_y = unit_x * radius_y;
        let rotated_x = cos_rotation * tangent_x - sin_rotation * tangent_y;
        let rotated_y = sin_rotation * tangent_x + cos_rotation * tangent_y;
        math::atan2(sweep_sign * rotated_y, sweep_sign * rotated_x)
    }))
}

/// A coordinate on the unit circle that is 0, 1 or -1 but for rounding, as at the ends of quarter
/// circles, is made exact, so that arcs along the axes have exact points.
fn snap_to_axis(value: f64) -> f64 {
    const ROUNDING_TOLERANCE: f64 = 1e-12;
    // Test both conditions together so the compiler can round several coordinates
    // in parallel. Control points can extend beyond the unit circle.
    let nearest = value.round_ties_even();
    if ((value - nearest).abs() < ROUNDING_TOLERANCE) & (nearest.abs() <= 1.0) {
        // A coordinate snapped to zero is always positive zero.
        nearest + 0.0
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{Ellipse, FloatPoint, PI, PathGeometry, half_turn_conics};
    use ak::math;
    use std::f64::consts::FRAC_PI_4;

    #[test]
    fn snapping_keeps_control_points_outside_the_unit_circle() {
        use super::snap_to_axis;
        for value in [-2.0 + 1e-13, -1.0 - 1e-11, 1e-12, 1.0 + 1e-11, 2.0 - 1e-13] {
            assert_eq!(snap_to_axis(value), value);
        }
        assert_eq!(snap_to_axis(-1e-13).to_bits(), 0.0_f64.to_bits());
        assert_eq!(snap_to_axis(1.0 + 1e-13), 1.0);
        assert_eq!(snap_to_axis(-1.0 - 1e-13), -1.0);
    }

    // Reference construction by equal angular steps instead of chord geometry.
    fn append_conics_by_rotation(
        geometry: &mut PathGeometry,
        ellipse: &Ellipse,
        start_on_circle: (f64, f64),
        sweep_angle: f64,
        end: FloatPoint,
    ) {
        let conic_count = ((sweep_angle.abs() / (2.0 * PI / 3.0)) - 1e-9).ceil().max(1.0) as usize;
        let half_angle = sweep_angle / conic_count as f64 / 2.0;
        let (half_angle_sine, half_angle_cosine) = math::sincos(half_angle);
        let turned_by_half_angle = |(x, y): (f64, f64)| {
            (
                x * half_angle_cosine - y * half_angle_sine,
                y * half_angle_cosine + x * half_angle_sine,
            )
        };
        let weight = half_angle_cosine as f32;
        let mut from_on_circle = start_on_circle;
        for index in 0..conic_count {
            let middle_on_circle = turned_by_half_angle(from_on_circle);
            let to_on_circle = turned_by_half_angle(middle_on_circle);
            let control = ellipse.point(
                middle_on_circle.0 / half_angle_cosine,
                middle_on_circle.1 / half_angle_cosine,
            );
            let conic_end = if index + 1 == conic_count {
                end
            } else {
                ellipse.point(to_on_circle.0, to_on_circle.1)
            };
            from_on_circle = to_on_circle;
            geometry.contour_conic_to(control, conic_end, weight);
        }
    }

    #[test]
    fn half_turns_match_rotating_the_points() {
        for rotation in [0.0, 0.75] {
            let (sin_rotation, cos_rotation) = math::sincos(rotation);
            let ellipse = Ellipse {
                center_x: -0.0,
                center_y: 0.0,
                radius_x: 3.0,
                radius_y: 5.0,
                sin_rotation,
                cos_rotation,
            };
            for start in [(1.0, 0.0), (-1.0, -0.0), (0.0, 1.0), (-0.0, -1.0), (0.6, 0.8)] {
                for sweep in [-PI, PI] {
                    let end = FloatPoint { x: 1.5, y: -2.0 };
                    let mut actual = PathGeometry::new();
                    let mut expected = PathGeometry::new();
                    actual.move_to(ellipse.point(start.0, start.1));
                    expected.move_to(ellipse.point(start.0, start.1));
                    actual.contour_conics(
                        half_turn_conics(&ellipse, start, sweep.signum(), end),
                        std::f32::consts::FRAC_1_SQRT_2,
                    );
                    append_conics_by_rotation(&mut expected, &ellipse, start, sweep, end);
                    assert!(
                        actual.has_same_contours(&expected),
                        "{start:?} {sweep} {rotation}: {actual:?} {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn trisecting_large_sweeps_matches_the_sine_of_the_third_angle() {
        use super::sine_of_third_angle;

        for i in 0..=1024 {
            let angle = (2.0 + f64::from(i) / 1024.0) * (PI / 3.0);
            for angle in [angle, -angle] {
                let actual = sine_of_third_angle(math::sin(angle));
                assert!((actual - math::sin(angle / 3.0)).abs() <= 2.0 * f64::EPSILON);
            }
        }
    }

    #[test]
    fn growing_the_radii_makes_the_chord_a_diameter() {
        use super::{FloatPoint, resolve_elliptical_arc};

        let start = FloatPoint { x: 50.0, y: 5.0 };
        let end = FloatPoint { x: -20.0, y: 17.0 };
        for rotation in [0.0, 0.75] {
            let arc = resolve_elliptical_arc(start, end, (5.0, 10.0), rotation, false, true).unwrap();
            assert_eq!(arc.half_sweep, (1.0, 0.0));
            assert_eq!((arc.ellipse.center_x, arc.ellipse.center_y), (15.0, 11.0));
        }
    }

    #[test]
    fn endpoint_arcs_match_rotating_the_points() {
        use super::{append_elliptical_arc, resolve_elliptical_arc};

        let start = FloatPoint { x: 8.0, y: 3.0 };
        for (dx, dy) in [
            (6.0, 4.0),
            (-6.0, 4.0),
            (6.0, -4.0),
            (-6.0, -4.0),
            (1.0, 2.0),
            (10.0, 3.0),
            (12.0, 0.0),
            // Either side of the change in conic count at 120 and 240 degrees.
            (10.392_30, 0.0),
            (10.392_31, 0.0),
        ] {
            let end = FloatPoint {
                x: start.x + dx,
                y: start.y + dy,
            };
            for rotation in [0.0, 0.75] {
                for (large_arc, sweep) in [(false, true), (false, false), (true, true), (true, false)] {
                    let radii = (6.0, 4.0);
                    let arc = resolve_elliptical_arc(start, end, radii, rotation, large_arc, sweep).unwrap();
                    let (x, y) = arc.start_on_circle;
                    let (end_x, end_y) = arc.end_on_circle;
                    let mut angle = math::atan2(x * end_y - y * end_x, x * end_x + y * end_y);
                    if sweep && angle < 0.0 {
                        angle += 2.0 * PI;
                    } else if !sweep && angle > 0.0 {
                        angle -= 2.0 * PI;
                    }
                    let mut actual = PathGeometry::new();
                    let mut expected = PathGeometry::new();
                    actual.move_to(start);
                    expected.move_to(start);
                    append_elliptical_arc(&mut actual, end, radii, rotation.into(), large_arc, sweep);
                    append_conics_by_rotation(&mut expected, &arc.ellipse, arc.start_on_circle, angle, end);
                    assert!(actual.has_same_contours(&expected));
                }
            }
        }
    }

    #[test]
    fn half_turn_with_an_overflowing_control_point_has_no_geometry() {
        // Only the second control point lies beyond the range of f32.
        let limit = f64::from(f32::MAX);
        let (sin_rotation, cos_rotation) = math::sincos(FRAC_PI_4);
        let ellipse = Ellipse {
            center_x: -0.5 * limit,
            center_y: 0.0,
            radius_x: 0.6 * limit,
            radius_y: 0.6 * limit,
            sin_rotation,
            cos_rotation,
        };
        let mut path = PathGeometry::new();
        path.move_to(ellipse.point(1.0, 0.0));
        assert!(path.has_geometry());
        path.contour_conics(
            half_turn_conics(&ellipse, (1.0, 0.0), 1.0, ellipse.point(-1.0, 0.0)),
            std::f32::consts::FRAC_1_SQRT_2,
        );
        assert!(!path.has_geometry());
    }
}
