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

use super::geometry::PathGeometry;
use crate::geometry::FloatPoint;
use ak::math;
use std::f64::consts::{FRAC_PI_4, PI};

/// The largest angle of the ellipse that one conic covers.
const LARGEST_ANGLE_OF_ONE_CONIC: f64 = 2.0 * PI / 3.0;

/// The sine and the cosine of `FRAC_PI_4`, correctly rounded, as `math::sincos()` gives them.
const SINE_OF_FRAC_PI_4: f64 = f64::from_bits(0x3FE6_A09E_667F_3BCC);
const COSINE_OF_FRAC_PI_4: f64 = f64::from_bits(0x3FE6_A09E_667F_3BCD);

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

fn sine_and_cosine_of_rotation(x_axis_rotation: f32) -> (f64, f64) {
    // OPTIMIZATION: Most arcs are of an ellipse that is not rotated, and the sine and the cosine of zero are exact.
    if x_axis_rotation.to_bits() == 0 {
        (0.0, 1.0)
    } else {
        math::sincos(f64::from(x_axis_rotation))
    }
}

pub(super) fn append_elliptical_arc(
    geometry: &mut PathGeometry,
    end: FloatPoint,
    radii: (f32, f32),
    x_axis_rotation: f32,
    large_arc: bool,
    sweep: bool,
) {
    if ![end.x, end.y, radii.0, radii.1, x_axis_rotation]
        .iter()
        .all(|value| value.is_finite())
    {
        return;
    }

    let Some(arc) = resolve_elliptical_arc(geometry.last_point(), end, radii, x_axis_rotation, large_arc, sweep) else {
        geometry.contour_line_to(end);
        return;
    };
    append_conics(geometry, &arc.ellipse, arc.start_on_circle, arc.sweep_angle, end);
}

struct ResolvedArc {
    ellipse: Ellipse,
    start_on_circle: (f64, f64),
    end_on_circle: (f64, f64),
    sweep_angle: f64,
}

fn resolve_elliptical_arc(
    start: FloatPoint,
    end: FloatPoint,
    radii: (f32, f32),
    x_axis_rotation: f32,
    large_arc: bool,
    sweep: bool,
) -> Option<ResolvedArc> {
    let (mut radius_x, mut radius_y) = (f64::from(radii.0.abs()), f64::from(radii.1.abs()));
    if start == end || radius_x == 0.0 || radius_y == 0.0 {
        return None;
    }

    let (sin_rotation, cos_rotation) = sine_and_cosine_of_rotation(x_axis_rotation);
    let (start_x, start_y) = (f64::from(start.x), f64::from(start.y));
    let (end_x, end_y) = (f64::from(end.x), f64::from(end.y));

    // The start point in a frame centered between the end points, with the axes of the ellipse.
    let half_difference_x = (start_x - end_x) / 2.0;
    let half_difference_y = (start_y - end_y) / 2.0;
    let start_in_frame_x = cos_rotation * half_difference_x + sin_rotation * half_difference_y;
    let start_in_frame_y = -sin_rotation * half_difference_x + cos_rotation * half_difference_y;

    // Radii too small for the ellipse to reach both points grow until it just does.
    let radii_scale = (start_in_frame_x * start_in_frame_x) / (radius_x * radius_x)
        + (start_in_frame_y * start_in_frame_y) / (radius_y * radius_y);
    if radii_scale > 1.0 {
        let scale = radii_scale.sqrt();
        radius_x *= scale;
        radius_y *= scale;
    }

    let rx_squared = radius_x * radius_x;
    let ry_squared = radius_y * radius_y;
    let x_squared = start_in_frame_x * start_in_frame_x;
    let y_squared = start_in_frame_y * start_in_frame_y;
    let numerator = rx_squared * ry_squared - rx_squared * y_squared - ry_squared * x_squared;
    let denominator = rx_squared * y_squared + ry_squared * x_squared;
    let mut center_factor = (numerator / denominator).max(0.0).sqrt();
    if large_arc == sweep {
        center_factor = -center_factor;
    }
    let center_in_frame_x = center_factor * radius_x * start_in_frame_y / radius_y;
    let center_in_frame_y = -center_factor * radius_y * start_in_frame_x / radius_x;
    let center_x = cos_rotation * center_in_frame_x - sin_rotation * center_in_frame_y + (start_x + end_x) / 2.0;
    let center_y = sin_rotation * center_in_frame_x + cos_rotation * center_in_frame_y + (start_y + end_y) / 2.0;

    // Both end points on the unit circle that the ellipse is a mapping of, and the angle between them.
    let start_on_circle = (
        (start_in_frame_x - center_in_frame_x) / radius_x,
        (start_in_frame_y - center_in_frame_y) / radius_y,
    );
    let end_on_circle = (
        (-start_in_frame_x - center_in_frame_x) / radius_x,
        (-start_in_frame_y - center_in_frame_y) / radius_y,
    );
    let mut sweep_angle = math::atan2(
        start_on_circle.0 * end_on_circle.1 - start_on_circle.1 * end_on_circle.0,
        start_on_circle.0 * end_on_circle.0 + start_on_circle.1 * end_on_circle.1,
    );
    if !sweep && sweep_angle > 0.0 {
        sweep_angle -= 2.0 * PI;
    } else if sweep && sweep_angle < 0.0 {
        sweep_angle += 2.0 * PI;
    }
    // The start point is on the unit circle but for rounding.
    let start_length = (start_on_circle.0 * start_on_circle.0 + start_on_circle.1 * start_on_circle.1).sqrt();
    let start_on_circle = (start_on_circle.0 / start_length, start_on_circle.1 / start_length);
    if !(start_on_circle.0.is_finite()
        && start_on_circle.1.is_finite()
        && sweep_angle.is_finite()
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
        sweep_angle,
    })
}

/// An arc of the ellipse with the given center, radii and rotation, from the last point of the path, which is on the
/// ellipse, to the given end, which is where the arc gets to when it turns by the sweep angle on the unit circle that
/// the ellipse is a mapping of. A positive angle turns from the x axis to the y axis. Unlike the endpoint form, this
/// does not grow radii that are too small.
pub(super) fn append_elliptical_arc_around_center(
    geometry: &mut PathGeometry,
    end: FloatPoint,
    center: FloatPoint,
    radii: (f32, f32),
    x_axis_rotation: f32,
    sweep_angle: f64,
) {
    if ![end.x, end.y, center.x, center.y, radii.0, radii.1, x_axis_rotation]
        .iter()
        .all(|value| value.is_finite())
        || !sweep_angle.is_finite()
    {
        return;
    }

    let start = geometry.last_point();
    let (radius_x, radius_y) = (f64::from(radii.0.abs()), f64::from(radii.1.abs()));
    if start == end || radius_x == 0.0 || radius_y == 0.0 {
        geometry.contour_line_to(end);
        return;
    }

    let (sin_rotation, cos_rotation) = sine_and_cosine_of_rotation(x_axis_rotation);
    let (center_x, center_y) = (f64::from(center.x), f64::from(center.y));

    // The start point on the unit circle that the ellipse is a mapping of, which it is on but for rounding.
    let offset_x = f64::from(start.x) - center_x;
    let offset_y = f64::from(start.y) - center_y;
    let start_on_circle = (
        (cos_rotation * offset_x + sin_rotation * offset_y) / radius_x,
        (-sin_rotation * offset_x + cos_rotation * offset_y) / radius_y,
    );
    let start_length = (start_on_circle.0 * start_on_circle.0 + start_on_circle.1 * start_on_circle.1).sqrt();
    let start_on_circle = (start_on_circle.0 / start_length, start_on_circle.1 / start_length);
    if !(start_on_circle.0.is_finite() && start_on_circle.1.is_finite()) {
        geometry.contour_line_to(end);
        return;
    }

    let ellipse = Ellipse {
        center_x,
        center_y,
        radius_x,
        radius_y,
        sin_rotation,
        cos_rotation,
    };
    append_conics(geometry, &ellipse, start_on_circle, sweep_angle, end);
}

/// The conics of the arc of the ellipse from the start point on its unit circle, turning by the sweep angle, to the
/// end, which ends the last conic as it is given.
fn append_conics(
    geometry: &mut PathGeometry,
    ellipse: &Ellipse,
    start_on_circle: (f64, f64),
    sweep_angle: f64,
    end: FloatPoint,
) {
    // OPTIMIZATION: A half turn starting on an axis of the ellipse is two quarter turns. On the unit
    //               circle their controls are the two corners of the square next to the midpoint. These
    //               are exactly the coordinates left by snap_to_axis() after turning in eighths of a turn.
    if sweep_angle.abs() == PI {
        let (x, y) = start_on_circle;
        let direction = sweep_angle.signum();
        let (mid_x, mid_y) = if x.abs() == 1.0 && y == 0.0 {
            (0.0, x * direction)
        } else if x == 0.0 && y.abs() == 1.0 {
            (-y * direction, 0.0)
        } else {
            return append_conics_by_rotation(geometry, ellipse, start_on_circle, sweep_angle, end);
        };
        let weight = COSINE_OF_FRAC_PI_4 as f32;
        let midpoint = ellipse.map_point(mid_x, mid_y);
        geometry.contour_conic_pair(
            [
                ellipse.map_point(mid_x + x, mid_y + y),
                midpoint,
                ellipse.map_point(mid_x - x, mid_y - y),
                end,
            ],
            weight,
        );
        return;
    }
    append_conics_by_rotation(geometry, ellipse, start_on_circle, sweep_angle, end);
}

fn append_conics_by_rotation(
    geometry: &mut PathGeometry,
    ellipse: &Ellipse,
    start_on_circle: (f64, f64),
    sweep_angle: f64,
    end: FloatPoint,
) {
    let conic_count = ((sweep_angle.abs() / LARGEST_ANGLE_OF_ONE_CONIC) - 1e-9)
        .ceil()
        .max(1.0) as usize;
    let angle_per_conic = sweep_angle / conic_count as f64;
    // NB: Each point is the one before it turned by half the angle of a conic. That takes one sine and one cosine for
    //     the whole arc. The angles of the points themselves are often whole quarter turns, where a correctly rounded
    //     sine or cosine is at its slowest.
    let half_angle = angle_per_conic / 2.0;
    // OPTIMIZATION: A half turn, as a whole ellipse is drawn in, is two conics of a quarter turn each, so their half
    //               angle is an eighth of a turn, whose sine and cosine are known.
    let (half_angle_sine, half_angle_cosine) = if half_angle.abs() == FRAC_PI_4 {
        (SINE_OF_FRAC_PI_4.copysign(half_angle), COSINE_OF_FRAC_PI_4)
    } else {
        math::sincos(half_angle)
    };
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
    for exact in [0.0, 1.0, -1.0] {
        if (value - exact).abs() < ROUNDING_TOLERANCE {
            return exact;
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{COSINE_OF_FRAC_PI_4, SINE_OF_FRAC_PI_4};
    use ak::math;
    use std::f64::consts::FRAC_PI_4;

    #[test]
    fn the_known_sine_and_cosine_of_an_eighth_turn_are_those_of_sincos() {
        assert_eq!(math::sincos(FRAC_PI_4), (SINE_OF_FRAC_PI_4, COSINE_OF_FRAC_PI_4));
        assert_eq!(math::sincos(-FRAC_PI_4), (-SINE_OF_FRAC_PI_4, COSINE_OF_FRAC_PI_4));
    }

    #[test]
    fn half_turns_on_an_axis_match_rotating_the_points() {
        use super::{Ellipse, FloatPoint, PI, PathGeometry, append_conics, append_conics_by_rotation};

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
            for start in [(1.0, 0.0), (-1.0, -0.0), (0.0, 1.0), (-0.0, -1.0)] {
                for sweep in [-PI, PI] {
                    let end = FloatPoint { x: 1.5, y: -2.0 };
                    let mut actual = PathGeometry::new();
                    let mut expected = PathGeometry::new();
                    actual.move_to(ellipse.point(start.0, start.1));
                    expected.move_to(ellipse.point(start.0, start.1));
                    append_conics(&mut actual, &ellipse, start, sweep, end);
                    append_conics_by_rotation(&mut expected, &ellipse, start, sweep, end);
                    assert!(actual.has_same_contours(&expected));
                }
            }
        }
    }

    #[test]
    fn half_turn_with_an_overflowing_control_point_has_no_geometry() {
        use super::{Ellipse, FRAC_PI_4, PI, PathGeometry, append_conics};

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
        append_conics(&mut path, &ellipse, (1.0, 0.0), PI, ellipse.point(-1.0, 0.0));
        assert!(!path.has_geometry());
    }
}
