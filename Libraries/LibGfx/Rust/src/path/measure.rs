/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lengths of paths, and positions and directions along them.
//!
//! A curve is measured in pieces between points at equal steps of its parameter. The number of steps
//! comes from Wang's formula, which keeps the line between the ends of each piece within
//! MEASURE_TOLERANCE of the curve. The length of each piece is the integral of the speed of the curve,
//! by Gauss-Legendre quadrature, which is exact to well within float precision for pieces this flat.
//! A position within a piece is at the parameter that is as far between its ends as the distance is.

use super::curves::{Curve, Point};
use super::geometry::{PathElement, PathElements, PathGeometry, Segment};
use crate::geometry::FloatPoint;
use crate::simd::{DOUBLE_LANES, Doubles, pack_doubles, unpack_doubles};

/// The furthest that the lines that measure a curve are from it.
const MEASURE_TOLERANCE: f64 = 1.0 / 32.0;

/// The most lines with which to follow a single curve, which bounds the work for a huge curve.
const MAXIMUM_LINE_COUNT_ALONG_CURVE: u32 = 4096;

/// The number of lines between points at equal parameter steps that follow the curve within the
/// tolerance, by Wang's formula: the square root of the largest second difference of its control
/// points, scaled by its degree, over the tolerance.
#[inline(always)]
pub(super) fn line_count_to_follow(curve: &Curve) -> u32 {
    let squared_second_difference = |points: &[Point], index: usize| {
        points[index]
            .minus(points[index + 1].scaled(2.0))
            .plus(points[index + 2])
            .squared_length()
    };
    let (scale, squared_difference) = match curve {
        Curve::Line(_) => return 1,
        Curve::Quad(points) => (1.0, squared_second_difference(points, 0)),
        // A conic with a weight of at most 1, like the arcs of SVG paths, bends no more than the quadratic curve
        // with the same control points.
        Curve::Conic(points, weight) => (weight.max(1.0), squared_second_difference(points, 0)),
        Curve::Cubic(points) => (
            3.0,
            squared_second_difference(points, 0).max(squared_second_difference(points, 1)),
        ),
    };
    let scaled_second_difference = scale * squared_difference.sqrt() / 4.0;
    let line_count = (scaled_second_difference / MEASURE_TOLERANCE).sqrt().ceil();
    if line_count.is_nan() {
        return 1;
    }
    line_count.clamp(1.0, f64::from(MAXIMUM_LINE_COUNT_ALONG_CURVE)) as u32
}

const NODES_AND_WEIGHTS: [(f64, f64); 5] = [
    (0.0, 0.568_888_888_888_888_9),
    (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
    (0.906_179_845_938_664, 0.236_926_885_056_189_1),
];

/// Integrate consecutive intervals together, keeping the five quadrature nodes and
/// their order the same in each interval.
#[inline(always)]
fn lengths_between(curve: &Curve, from: Doubles, to: Doubles) -> Doubles {
    let half_width = (to - from) * 0.5;
    let middle = (from + to) * 0.5;
    let mut lengths = Doubles::from(0.0);
    // Even the product of a float weight and a float coordinate difference can be squared in
    // double precision. For positive weights the conic denominator is at least 1/2.
    for (node, weight) in NODES_AND_WEIGHTS {
        let [x, y] = curve.derivative_components(middle + half_width * node);
        lengths = lengths + (x * x + y * y).sqrt() * weight;
    }
    lengths * half_width
}

/// Measure the pieces in order, preserving the running distance across segments.
/// A single position query may stop after the batch that takes the distance past its limit.
#[inline]
fn measure_curve(
    curve: Curve,
    line_count: u32,
    mut distance: f64,
    limit: f32,
    mut visit: impl FnMut(f64, f64, f64),
) -> f64 {
    #[inline(always)]
    fn integrate(
        curve: Curve,
        line_count: u32,
        mut distance: f64,
        limit: f32,
        mut visit: impl FnMut(f64, f64, f64),
    ) -> f64 {
        let mut previous_parameter = 0.0;
        let mut line = 1;
        // Each lane represents one interval. The step numbers are exact up to the
        // maximum line count and each parameter is rounded just once on division.
        let mut steps = pack_doubles(core::array::from_fn(|i| (i + 1) as f64));
        let stride = Doubles::from(DOUBLE_LANES as f64);
        let count = Doubles::from(f64::from(line_count));
        while line <= line_count {
            let parameters = steps / count;
            steps = steps + stride;
            let to = unpack_doubles(parameters);
            let mut from = [0.0; DOUBLE_LANES];
            for i in 0..DOUBLE_LANES {
                from[i] = previous_parameter;
                previous_parameter = to[i];
            }
            let lengths = unpack_doubles(lengths_between(&curve, pack_doubles(from), parameters));
            // Add in path order, ignoring unused lanes at the end of the last batch.
            for i in 0..DOUBLE_LANES {
                if line + i as u32 <= line_count && lengths[i] > 0.0 {
                    distance += lengths[i];
                    visit(from[i], to[i], distance);
                }
            }
            // When several pieces end at the same float distance we still need to
            // distinguish a shared vertex from the very end of a contour.
            if (distance as f32) > limit {
                break;
            }
            line += DOUBLE_LANES as u32;
        }
        distance
    }
    // Select the polynomial once per curve, outside the sampling loop.
    match curve {
        Curve::Line([start, end]) => {
            debug_assert_eq!(line_count, 1);
            // The ends are finite floats, so the squared length fits in a double.
            let length = end.minus(start).squared_length().sqrt();
            if length > 0.0 {
                distance += length;
                visit(0.0, 1.0, distance);
            }
            distance
        }
        Curve::Quad(points) => integrate(Curve::Quad(points), line_count, distance, limit, visit),
        Curve::Conic(points, w) => integrate(Curve::Conic(points, w), line_count, distance, limit, visit),
        Curve::Cubic(points) => integrate(Curve::Cubic(points), line_count, distance, limit, visit),
    }
}

#[derive(Clone, Copy, Debug)]
struct MeasuredPiece {
    segment_index: usize,
    from_parameter: f64,
    to_parameter: f64,
    distance_at_end: f64,
}

fn parameter_at_distance(from: f64, to: f64, start: f64, end: f64, distance: f64) -> f64 {
    let length = end - start;
    let fraction = if length <= 0.0 {
        1.0
    } else {
        ((distance - start) / length).clamp(0.0, 1.0)
    };
    from + (to - from) * fraction
}

#[inline]
fn position_and_tangent(curve: &Curve, parameter: f64) -> (FloatPoint, FloatPoint) {
    (curve.point_at(parameter).to_float(), tangent_at(curve, parameter))
}

#[inline]
fn tangent_at(curve: &Curve, parameter: f64) -> FloatPoint {
    if let Curve::Line([start, end]) = *curve {
        // Only nonempty pieces have a position. A line has the same nonzero
        // derivative everywhere, with no need to test the control points.
        let delta = end.minus(start);
        return delta.scaled(1.0 / delta.squared_length().sqrt()).to_float();
    }
    let direction = curve.direction_at(parameter).unwrap_or_default();
    let direction_length = direction.length();
    let tangent = if direction_length > 0.0 {
        direction.scaled(1.0 / direction_length)
    } else {
        direction
    };
    tangent.to_float()
}

#[inline]
fn parameter_on_contour(pieces: &[MeasuredPiece], distance: f32, hint: Option<&mut usize>) -> (usize, f64) {
    let total = pieces
        .last()
        .expect("a curve of positive length has pieces")
        .distance_at_end;
    let requested_distance = distance;
    let distance = f64::from(distance).clamp(0.0, total);
    // NB: The distance only has the precision of an f32, as the lengths this hands out do. A piece that ends at the
    //     distance to that precision is the one the distance is on, so that a distance worked out from those
    //     lengths to land on a vertex gets the direction in which the path arrives there.
    //     The end of the contour is the end of its last piece, even when pieces before it end there to that precision.
    let at_end = requested_distance >= total as f32;
    let before = |piece: &MeasuredPiece| (piece.distance_at_end as f32) < requested_distance;
    let piece_index = if at_end {
        pieces.len() - 1
    } else if let Some(hint) = hint {
        // Adjacent vertices usually fall on the same piece or its neighbors.
        // Limit the walk for jumps between distant parts of the curve.
        *hint = 'search: {
            let mut index = *hint;
            for _ in 0..3 {
                if before(&pieces[index]) {
                    index += 1;
                } else if index > 0 && !before(&pieces[index - 1]) {
                    index -= 1;
                } else {
                    break 'search index;
                }
            }
            pieces.partition_point(before)
        };
        *hint
    } else {
        pieces.partition_point(before)
    };
    let piece = &pieces[piece_index];
    let distance_at_start = if piece_index == 0 {
        0.0
    } else {
        pieces[piece_index - 1].distance_at_end
    };
    let parameter = if at_end {
        piece.to_parameter
    } else {
        parameter_at_distance(
            piece.from_parameter,
            piece.to_parameter,
            distance_at_start,
            piece.distance_at_end,
            distance,
        )
    };
    (piece.segment_index, parameter)
}

fn record_pieces(pieces: &mut Vec<MeasuredPiece>, curve: Curve, line_count: u32, segment_index: usize) -> f64 {
    let distance = pieces.last().map_or(0.0, |piece| piece.distance_at_end);
    pieces.reserve(line_count as usize);
    measure_curve(
        curve,
        line_count,
        distance,
        f32::INFINITY,
        |previous_parameter, parameter, distance| {
            pieces.push(MeasuredPiece {
                segment_index,
                from_parameter: previous_parameter,
                to_parameter: parameter,
                distance_at_end: distance,
            });
        },
    )
}

/// The measure of one contour of a path that has length.
#[derive(Clone, Debug)]
pub struct ContourMeasure {
    curves: Vec<Curve>,
    pieces: Vec<MeasuredPiece>,
}

impl ContourMeasure {
    fn new() -> Self {
        Self {
            curves: Vec::new(),
            pieces: Vec::new(),
        }
    }

    fn distance(&self) -> f64 {
        self.pieces.last().map_or(0.0, |piece| piece.distance_at_end)
    }

    fn add_segment(&mut self, segment: &Segment) {
        let curve = Curve::from_segment(segment);
        let line_count = line_count_to_follow(&curve);
        record_pieces(&mut self.pieces, curve, line_count, self.curves.len());
        self.curves.push(curve);
    }

    pub fn length(&self) -> f32 {
        self.distance() as f32
    }

    /// The point at the distance along the contour, clamped to its ends, and the unit tangent there.
    pub fn position_and_tangent(&self, distance: f32) -> (FloatPoint, FloatPoint) {
        let (segment_index, parameter) = parameter_on_contour(&self.pieces, distance, None);
        position_and_tangent(&self.curves[segment_index], parameter)
    }

    /// The measures of the contours of the path that have length, in order, each measured when it is
    /// asked for. A close adds the line back to the start of its contour; an open contour gets no such
    /// line.
    pub fn contours_of(geometry: &PathGeometry) -> ContourMeasures<'_> {
        ContourMeasures {
            elements: geometry.has_geometry().then(|| geometry.elements()),
        }
    }
}

pub struct ContourMeasures<'a> {
    elements: Option<PathElements<'a>>,
}

impl Iterator for ContourMeasures<'_> {
    type Item = ContourMeasure;

    fn next(&mut self) -> Option<ContourMeasure> {
        let elements = self.elements.as_mut()?;
        let mut contour = ContourMeasure::new();
        for element in elements.by_ref() {
            match element.drawn_segment() {
                Some(segment) => contour.add_segment(&segment),
                None if !contour.pieces.is_empty() => return Some(contour),
                None => contour.curves.clear(),
            }
        }
        self.elements = None;
        (!contour.pieces.is_empty()).then_some(contour)
    }
}

/// The length of the path: the sum of the lengths of its contours.
pub fn length(geometry: &PathGeometry) -> f32 {
    if !geometry.has_geometry() {
        return 0.0;
    }
    let mut total = 0.0f32;
    let mut distance = 0.0;
    for element in geometry.elements() {
        if let Some(segment) = element.drawn_segment() {
            let curve = Curve::from_segment(&segment);
            distance = measure_curve(
                curve,
                line_count_to_follow(&curve),
                distance,
                f32::INFINITY,
                |_, _, _| {},
            );
        } else {
            // Each contour's length is rounded to a float before it contributes to the total.
            total += distance as f32;
            distance = 0.0;
        }
    }
    total + distance as f32
}

/// The point at a distance along the path, clamped to its ends, and the unit tangent of the path there.
/// The gaps between the subpaths do not add to the distance. A path without length is only its start
/// point, where it has no tangent.
pub fn point_at_length(geometry: &PathGeometry, distance: f32) -> Option<(FloatPoint, FloatPoint)> {
    if !geometry.has_geometry() {
        return None;
    }
    let mut remaining_distance = distance.max(0.0);
    let mut distance = 0.0;
    let mut first_match = None;
    let mut last = None;
    for element in geometry.elements() {
        let Some(segment) = element.drawn_segment() else {
            if distance > 0.0 {
                // A query at the end of a contour stays on this side of the gap.
                if remaining_distance <= distance as f32 {
                    break;
                }
                remaining_distance -= distance as f32;
                distance = 0.0;
            }
            continue;
        };
        let curve = Curve::from_segment(&segment);
        let mut first_parameter = None;
        let mut last_parameter = 0.0;
        let mut start = distance;
        distance = measure_curve(
            curve,
            line_count_to_follow(&curve),
            distance,
            remaining_distance,
            |from, to, end| {
                last_parameter = to;
                if end as f32 >= remaining_distance && first_parameter.is_none() {
                    let parameter = parameter_at_distance(from, to, start, end, f64::from(remaining_distance));
                    first_parameter = Some(parameter);
                }
                start = end;
            },
        );
        if let Some(parameter) = first_parameter {
            // At a shared vertex take the first matching piece, so the tangent is the
            // incoming one. At the end of the contour take the very last piece, even
            // when its distance rounded to the same float as earlier pieces.
            first_match.get_or_insert((segment, parameter));
            if distance as f32 > remaining_distance {
                last = first_match;
                break;
            }
        }
        // Save the last nonempty piece in case the query falls beyond the path.
        if last_parameter > 0.0 {
            last = Some((segment, last_parameter));
        }
    }
    match last {
        Some((segment, parameter)) => Some(position_and_tangent(&Curve::from_segment(&segment), parameter)),
        None => Some((geometry.points()[0], FloatPoint::default())),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct PathVertex {
    pub point: FloatPoint,
    pub distance: f32,
    pub direction: FloatPoint,
}

fn start_segment(vertices: &mut Vec<PathVertex>, start: FloatPoint, distance: f32, start_direction: FloatPoint) {
    if let Some(last) = vertices.last_mut()
        && last.direction == FloatPoint::default()
    {
        last.direction = start_direction;
    } else if vertices.last().map(|vertex| vertex.direction) != Some(start_direction) {
        vertices.push(PathVertex {
            point: start,
            distance,
            direction: start_direction,
        });
    }
}

/// The vertices of polylines through the ends of the segments of the path, with their distance along
/// it. Along a curved segment, the polylines pass through points along the curve that keep them within
/// MEASURE_TOLERANCE of it. The gaps between the subpaths do not add to the distance, so a subpath
/// starts at the distance its predecessor ends at. A path without length is only its start point.
///
/// Each vertex has the unit tangent of the path there as its direction. Where the path changes
/// direction at once, the vertex appears twice: with the direction in which the path arrives, and with
/// the one in which it leaves. A subpath start that no segment with length leaves from has no
/// direction.
pub fn vertices(geometry: &PathGeometry) -> Vec<PathVertex> {
    let mut vertices: Vec<PathVertex> = Vec::new();
    if !geometry.has_geometry() {
        return vertices;
    }
    // Reuse a single table. Every piece in it belongs to the current curve.
    let mut pieces = Vec::new();
    let mut distance = 0.0f32;
    for element in geometry.elements() {
        let Some(segment) = element.drawn_segment() else {
            if let PathElement::MoveTo(point) = element {
                vertices.push(PathVertex {
                    point,
                    distance,
                    direction: FloatPoint::default(),
                });
            }
            continue;
        };

        if let Segment::Line([start, end]) = segment {
            let from = Point::from_float(start);
            let to = Point::from_float(end);
            let delta = to.minus(from);
            let length = delta.squared_length().sqrt();
            if length == 0.0 {
                continue;
            }
            // A line already coincides with its chord. Testing a rounded
            // midpoint can spuriously subdivide it at large coordinates.
            let direction = delta.scaled(1.0 / length).to_float();
            start_segment(&mut vertices, start, distance, direction);
            distance += length as f32;
            vertices.push(PathVertex {
                point: end,
                distance,
                direction,
            });
            continue;
        }

        // A segment without length has no direction, and leaves the path where it was.
        let curve = Curve::from_segment(&segment);
        let line_count = line_count_to_follow(&curve);
        pieces.clear();
        let segment_length = record_pieces(&mut pieces, curve, line_count, 0) as f32;
        if segment_length <= 0.0 {
            continue;
        }
        let start_direction = tangent_at(&curve, pieces[0].from_parameter);
        let end_parameter = pieces[pieces.len() - 1].to_parameter;
        start_segment(&mut vertices, segment.start(), distance, start_direction);

        let mut follower = CurveToFollow {
            curve: &curve,
            pieces: &pieces,
            piece_index: 0,
            distance_to_curve: distance,
            vertices: &mut vertices,
            remaining_line_count: MAXIMUM_LINE_COUNT_ALONG_CURVE - line_count,
        };
        let mut previous_distance = 0.0f32;
        let mut previous_point = segment.start();
        for line in 1..=line_count {
            let distance_in_segment = segment_length * line as f32 / line_count as f32;
            let (position, tangent) = if line == line_count {
                (segment.end(), FloatPoint::default())
            } else {
                let (_, parameter) =
                    parameter_on_contour(&pieces, distance_in_segment, Some(&mut follower.piece_index));
                position_and_tangent(&curve, parameter)
            };
            follower.follow_between(previous_distance, previous_point, distance_in_segment, position);
            if line < line_count {
                follower.vertices.push(PathVertex {
                    point: position,
                    distance: distance + distance_in_segment,
                    direction: tangent,
                });
            }
            previous_distance = distance_in_segment;
            previous_point = position;
        }
        distance += segment_length;
        vertices.push(PathVertex {
            point: segment.end(),
            distance,
            direction: tangent_at(&curve, end_parameter),
        });
    }

    if vertices.is_empty() {
        vertices.push(PathVertex {
            point: geometry.points()[0],
            distance: 0.0,
            direction: FloatPoint::default(),
        });
    }
    vertices
}

struct CurveToFollow<'a> {
    pieces: &'a [MeasuredPiece],
    curve: &'a Curve,
    piece_index: usize,
    distance_to_curve: f32,
    vertices: &'a mut Vec<PathVertex>,
    remaining_line_count: u32,
}

impl CurveToFollow<'_> {
    /// Appends the vertices between two points along the curve, splitting the line between them in half
    /// for as long as the curve passes further than the tolerance from it halfway, or until the curve has
    /// as many lines as it may have.
    fn follow_between(
        &mut self,
        start_distance: f32,
        start_point: FloatPoint,
        end_distance: f32,
        end_point: FloatPoint,
    ) {
        if self.remaining_line_count == 0 {
            return;
        }
        let middle_distance = start_distance.midpoint(end_distance);
        // Stop if the midpoint rounds back to either end.
        if middle_distance <= start_distance || middle_distance >= end_distance {
            return;
        }
        let (_, parameter) = parameter_on_contour(self.pieces, middle_distance, Some(&mut self.piece_index));
        let middle_point = self.curve.point_at(parameter).to_float();
        let chord_middle = FloatPoint {
            x: start_point.x.midpoint(end_point.x),
            y: start_point.y.midpoint(end_point.y),
        };
        let error = Point::from_float(middle_point).minus(Point::from_float(chord_middle));
        if error.squared_length().sqrt() <= MEASURE_TOLERANCE {
            return;
        }

        self.remaining_line_count -= 1;
        self.follow_between(start_distance, start_point, middle_distance, middle_point);
        self.vertices.push(PathVertex {
            point: middle_point,
            distance: self.distance_to_curve + middle_distance,
            direction: tangent_at(self.curve, parameter),
        });
        self.follow_between(middle_distance, middle_point, end_distance, end_point);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_straight_lines_need_no_subdivision() {
        let start = FloatPoint::default();
        let end = FloatPoint {
            x: 2_097_152.0,
            y: 513.0,
        };
        let mut path = PathGeometry::new();
        path.move_to(start);
        path.line_to(end);
        let vertices = vertices(&path);
        assert_eq!(vertices.len(), 2);
        assert_eq!(vertices[0].point, start);
        assert_eq!(vertices[1].point, end);
        assert_eq!(vertices[0].direction, vertices[1].direction);
        assert_eq!(vertices[1].distance, length(&path));
    }

    #[test]
    fn piece_search_matches_binary_search_across_forward_and_backward_jumps() {
        let pieces = core::array::from_fn::<_, 32, _>(|index| MeasuredPiece {
            segment_index: index,
            from_parameter: 0.0,
            to_parameter: 1.0,
            // Several adjacent pieces end at the same float distance.
            distance_at_end: 16_777_216.0 + index as f64 / 2.0,
        });
        let mut hint = 0;
        for offset in [0.0, 2.0, 4.0, 14.0, 12.0, 2.0, 12.0, 10.0, 16.0, 2.0, -8.0] {
            let distance = 16_777_216.0 + offset;
            assert_eq!(
                parameter_on_contour(&pieces, distance, Some(&mut hint)),
                parameter_on_contour(&pieces, distance, None)
            );
        }
    }

    #[test]
    fn quadrature_matches_scalar_samples_including_partial_batches() {
        let start = Point::new(-8.0, 12.0);
        let control = Point::new(0.0, 80.0);
        let end = Point::new(9.0, 3.0);
        for curve in [
            Curve::Quad([start, control, end]),
            Curve::Conic([start, control, end], core::f64::consts::FRAC_1_SQRT_2),
            Curve::Conic([start, control, end], 2.0),
            Curve::Cubic([start, control, Point::new(-2.0, 5.0), end]),
        ] {
            for count in [1, 2, 3, 4, 5, 7, 31, MAXIMUM_LINE_COUNT_ALONG_CURVE] {
                let mut expected = 0.25;
                let mut previous = 0.0;
                let mut index = 0;
                let total = measure_curve(curve, count, expected, f32::INFINITY, |from, to, distance| {
                    index += 1;
                    assert_eq!(from, previous);
                    assert_eq!(to, f64::from(index) / f64::from(count));
                    let middle = (from + to) / 2.0;
                    let half_width = (to - from) / 2.0;
                    let mut integral = 0.0;
                    for (node, weight) in NODES_AND_WEIGHTS {
                        let derivative = curve.derivative_at(middle + half_width * node);
                        integral += weight * derivative.squared_length().sqrt();
                    }
                    expected += integral * half_width;
                    assert_eq!(distance, expected);
                    previous = to;
                });
                assert_eq!(index, count);
                assert_eq!(total, expected);
            }
        }
    }

    #[test]
    fn lengths_round_each_contour_once() {
        let mut path = PathGeometry::new();
        let point = |x, y| FloatPoint { x, y };
        let long = 16_777_216.0;
        path.move_to(point(0.0, 0.0));
        path.line_to(point(long, 0.0));
        path.line_to(point(long, 1.0));
        path.line_to(point(long, 2.0));
        assert_eq!(length(&path), long + 2.0);
        for _ in 0..4 {
            path.move_to(point(0.0, 0.0));
            path.line_to(point(1.0, 0.0));
        }
        assert_eq!(length(&path), long + 4.0);
        assert_eq!(
            length(&path),
            ContourMeasure::contours_of(&path).fold(0.0, |sum, contour| sum + contour.length())
        );
        path.clear();
        path.move_to(point(1.0, 1.0));
        path.line_to(point(1.0, 1.0));
        assert_eq!(length(&path).to_bits(), 0);
    }

    #[test]
    fn position_uses_the_first_match_at_a_vertex_and_the_last_at_a_contour_end() {
        let point = |x, y| FloatPoint { x, y };
        let long = 16_777_216.0;
        let mut path = PathGeometry::new();
        path.move_to(point(0.0, 0.0));
        path.line_to(point(long, 0.0));
        path.line_to(point(long, 0.25));
        path.line_to(point(long, 0.5));
        assert_eq!(length(&path), long);
        assert_eq!(point_at_length(&path, long), Some((point(long, 0.5), point(0.0, 1.0))));

        let mut longer = path.clone();
        longer.line_to(point(long, 100.0));
        assert_eq!(
            point_at_length(&longer, long),
            Some((point(long, 0.0), point(1.0, 0.0)))
        );

        path.move_to(point(0.0, 0.0));
        path.line_to(point(0.0, 0.0));
        path.move_to(point(0.0, 1.0));
        path.line_to(point(0.0, 5.0));
        assert_eq!(point_at_length(&path, long), Some((point(long, 0.5), point(0.0, 1.0))));
        assert_eq!(
            point_at_length(&path, long + 2.0),
            Some((point(0.0, 3.0), point(0.0, 1.0)))
        );
    }

    #[test]
    fn querying_once_and_using_the_contour_measure_agree() {
        let mut path = PathGeometry::new();
        let point = |x, y| FloatPoint { x, y };
        path.move_to(point(10.0, 20.0));
        path.line_to(point(10.0, 20.0));
        path.quadratic_bezier_curve_to(point(-12.0, 30.0), point(50.0, 12.0));
        path.cubic_bezier_curve_to(point(1.0, 20.0), point(-3.0, 15.0), point(50.0, 20.0));
        path.conic_to(point(36.0, 20.0), point(20.0, 38.0), 0.7);
        path.close();
        let contour = ContourMeasure::contours_of(&path).next().unwrap();
        for piece in &contour.pieces {
            let end = piece.distance_at_end as f32;
            for distance in [end.next_down(), end, end.next_up()] {
                assert_eq!(
                    point_at_length(&path, distance),
                    Some(contour.position_and_tangent(distance))
                );
            }
        }
    }
}
