/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The area that stroking a path covers, as a path to fill with the nonzero winding rule.
//!
//! Each subpath is followed as a polyline through points along its curves, each with the directions in
//! which the path arrives at it and leaves it, and is cut into dashes when the stroke has a dash pattern.
//! Every line of a polyline adds the band between the normals of the path at its ends, every corner of the
//! path the piece that its join adds, and every open end its cap. All pieces wind the same way, so the
//! nonzero fill of them all is the area that they cover together.

use super::StrokeStyle;
use super::curves::{Curve, Point};
use super::geometry::{PathElement, PathGeometry, ellipse_quarters, is_finite_point};
use super::hit_test::Crossings;
use super::measure::line_count_to_follow;
use crate::geometry::FloatPoint;
use crate::paint_enums::{CapStyle, JoinStyle, WindingRule};

/// The smallest cosine of half a turn that one conic covers as a round join. A turn that comes closer to a
/// reversal gets a whole circle.
const SMALLEST_HALF_TURN_COSINE_OF_A_SECTOR: f64 = 0.1;

#[derive(Clone, Copy)]
struct PolylinePoint {
    point: Point,
    // The unit directions in which the path arrives at the point and leaves it. They differ only at the
    // corners of the path.
    incoming: Point,
    outgoing: Point,
}

impl PolylinePoint {
    fn new(point: Point, direction: Point) -> Self {
        Self {
            point,
            incoming: direction,
            outgoing: direction,
        }
    }
}

#[derive(Default)]
struct Polyline {
    points: Vec<PolylinePoint>,
    closed: bool,
}

impl Polyline {
    /// Keep the arriving direction of the first vertex and the departing
    /// direction of the last when a dash or a curve repeats a point.
    fn push(&mut self, vertex: PolylinePoint) {
        if let Some(last) = self.points.last_mut()
            && last.point == vertex.point
        {
            last.outgoing = vertex.outgoing;
        } else {
            self.points.push(vertex);
        }
    }
}

pub(super) fn stroke_to_fill(geometry: &PathGeometry, style: &StrokeStyle) -> PathGeometry {
    let mut output = PathGeometry::new();
    stroke(geometry, style, Output::Outline(&mut output));
    output.set_fill_rule(WindingRule::Nonzero);
    output.update_state_from_contours();
    output
}

pub(super) fn contains(geometry: &PathGeometry, style: &StrokeStyle, x: f32, y: f32) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let mut test = StrokeTest {
        crossings: Crossings::new(Point::new(f64::from(x), f64::from(y))),
        finite: true,
        y,
    };
    // Reject a miss before flattening even the first curve. A square cap
    // fits in twice the half thickness. Account for the tips of miters
    // and the outer control points of round joins as well.
    let reach = match style.join_style {
        JoinStyle::Miter => f64::from(style.miter_limit).max(2.0),
        JoinStyle::Round => 1.0 / SMALLEST_HALF_TURN_COSINE_OF_A_SECTOR,
        JoinStyle::Bevel => 2.0,
    };
    if test
        .crossings
        .outside_bounds(geometry, reach * f64::from(style.thickness) / 2.0)
    {
        return false;
    }
    stroke(geometry, style, Output::Test(&mut test));
    test.finite && test.crossings.contains(WindingRule::Nonzero)
}

// Generate each closed piece once. A point query can count its crossings
// as it is produced, without constructing and then traversing a second path.
enum Output<'a> {
    Outline(&'a mut PathGeometry),
    Test(&'a mut StrokeTest),
}

struct StrokeTest {
    crossings: Crossings,
    finite: bool,
    y: f32,
}

impl StrokeTest {
    fn misses_scanline(&self, points: &[FloatPoint]) -> bool {
        points.iter().all(|p| p.y < self.y) || points.iter().all(|p| p.y > self.y)
    }

    // Match the outline's float precision and invalidate the entire hit
    // test for a non-finite point, even when the ray misses this contour.
    #[inline]
    fn meets_scanline(&mut self, points: &[FloatPoint]) -> bool {
        self.finite &= points.iter().copied().all(is_finite_point);
        self.finite && !self.misses_scanline(points)
    }

    fn line(&mut self, a: FloatPoint, b: FloatPoint) {
        self.crossings.add_segment(&Curve::Line([a, b].map(Point::from_float)));
    }

    fn conic(&mut self, a: FloatPoint, b: FloatPoint, c: FloatPoint, weight: f32) {
        let points = [a, b, c].map(Point::from_float);
        if weight == 1.0 {
            self.crossings.add_segment(&Curve::Quad(points));
        } else {
            self.crossings.add_segment(&Curve::Conic(points, f64::from(weight)));
        }
    }
}

fn stroke(geometry: &PathGeometry, style: &StrokeStyle, output: Output<'_>) {
    let half_thickness = f64::from(style.thickness) / 2.0;
    if !geometry.has_geometry() || !half_thickness.is_finite() || half_thickness <= 0.0 {
        return;
    }
    let mut stroker = Stroker {
        output,
        half_thickness,
        style,
    };
    // Solid strokes only need one polyline at a time. For a dashed stroke
    // we need the total dash count before deciding whether to use the pattern.
    let pattern = DashPattern::new(&style.dash_array, f64::from(style.dash_offset));
    let mut subpaths = Vec::new();
    for_each_subpath(geometry, |subpath| {
        if pattern.is_some() {
            subpaths.push(std::mem::take(subpath));
        } else {
            stroker.stroke_subpath(subpath);
        }
    });
    // NB: A pattern that would cut the path into more dashes than this strokes it without dashes instead, as the
    //     painter does, which bounds the work and memory that tiny dash lengths can ask for.
    const MAX_DASH_COUNT: f64 = 1_000_000.0;
    let dash_pattern = pattern.filter(|pattern| {
        let dashes_per_pattern = (pattern.lengths.len() / 2) as f64;
        let dash_count: f64 = subpaths
            .iter()
            .map(|subpath| polyline_length(subpath) * dashes_per_pattern / pattern.total)
            .sum();
        dash_count <= MAX_DASH_COUNT
    });
    for subpath in subpaths {
        match &dash_pattern {
            Some(pattern) => for_each_dash(&subpath, pattern, |dash| stroker.stroke_subpath(dash)),
            None => stroker.stroke_subpath(&subpath),
        }
    }
}

fn polyline_length(polyline: &Polyline) -> f64 {
    polyline
        .points
        .windows(2)
        .map(|pair| pair[0].point.distance_to(pair[1].point))
        .sum()
}

fn unit(vector: Point) -> Point {
    vector.scaled(1.0 / vector.length())
}

fn normal(direction: Point) -> Point {
    Point::new(-direction.y, direction.x)
}

/// The subpaths of the path as polylines. Only a subpath that a segment follows its move into is stroked,
/// even if the segment goes nowhere, so that round and square caps can draw it as a dot.
fn for_each_subpath(geometry: &PathGeometry, mut visit: impl FnMut(&mut Polyline)) {
    let mut subpath = Polyline::default();
    let mut has_segment = false;
    for element in geometry.elements() {
        if let PathElement::MoveTo(point) = element {
            if has_segment {
                visit(&mut subpath);
            }
            subpath.points.clear();
            subpath.closed = false;
            has_segment = false;
            // The directions at the start are those of the first segment that goes somewhere.
            let start = PolylinePoint::new(Point::from_float(point), Point::default());
            subpath.points.push(start);
            continue;
        }
        has_segment = true;
        let Some(segment) = element.drawn_segment() else {
            continue;
        };
        if let PathElement::Close(_) = element {
            subpath.closed = true;
        }
        if segment.is_degenerate() {
            continue;
        }
        let curve = Curve::from_segment(&segment);
        if let Curve::Line([start, end]) = curve {
            let direction = unit(end.minus(start));
            leave_in_direction(&mut subpath, direction);
            subpath.push(PolylinePoint::new(end, direction));
            continue;
        }
        let direction_at = |t: f64| {
            unit(
                curve
                    .direction_at(t)
                    .expect("a segment that goes somewhere has directions"),
            )
        };
        leave_in_direction(&mut subpath, direction_at(0.0));
        let line_count = line_count_to_follow(&curve);
        subpath.points.reserve(line_count as usize);
        for line in 1..=line_count {
            let t = f64::from(line) / f64::from(line_count);
            let point = if line == line_count {
                curve.end()
            } else {
                curve.point_at(t)
            };
            subpath.push(PolylinePoint::new(point, direction_at(t)));
        }
    }
    if has_segment {
        visit(&mut subpath);
    }
}

/// Sets the direction in which the path leaves the last point of the polyline, and the one in which it
/// arrives at the start, if nothing has arrived there.
fn leave_in_direction(polyline: &mut Polyline, direction: Point) {
    let last = polyline.points.last_mut().expect("a polyline has a start");
    last.outgoing = direction;
    if last.incoming == Point::default() {
        last.incoming = direction;
    }
}

/// Every contour starts at the same offset in the dash pattern.
struct DashPattern<'a> {
    lengths: &'a [f32],
    total: f64,
    first: usize,
    remaining: f64,
}

impl<'a> DashPattern<'a> {
    fn new(lengths: &'a [f32], offset: f64) -> Option<Self> {
        if lengths.is_empty() || !lengths.len().is_multiple_of(2) || !offset.is_finite() {
            return None;
        }
        let mut total = 0.0;
        for &length in lengths {
            if !length.is_finite() || length < 0.0 {
                return None;
            }
            total += f64::from(length);
        }
        if total == 0.0 {
            return None;
        }
        let mut first = 0;
        let mut remaining = f64::from(lengths[0]);
        let mut phase = offset.rem_euclid(total);
        // Keep a zero-length dash at the offset, since a round cap draws a dot there.
        while phase > remaining || (phase == remaining && remaining > 0.0) {
            phase -= remaining;
            first = (first + 1) % lengths.len();
            remaining = f64::from(lengths[first]);
        }
        Some(Self {
            lengths,
            total,
            first,
            remaining: remaining - phase,
        })
    }
}

/// The dashes of a subpath. The pattern starts over at the start of each subpath, at the offset. A dash
/// that runs through the start of a closed subpath is one dash. A subpath that goes nowhere has no dashes.
fn for_each_dash(subpath: &Polyline, pattern: &DashPattern<'_>, mut visit: impl FnMut(&Polyline)) {
    if subpath.points.len() < 2 {
        return;
    }
    let mut index = pattern.first;
    let mut remaining = pattern.remaining;
    // The lengths at even indices are dashes, and those at odd ones are gaps.
    let starts_in_dash = index.is_multiple_of(2);
    // Only a dash at the start of a closed subpath may join a later dash.
    // In the usual case, stroke each dash immediately and reuse its storage.
    let mut pending = Vec::new();
    let mut dash = Polyline::default();
    if starts_in_dash {
        dash.push(subpath.points[0]);
    }
    for pair in subpath.points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let length = from.point.distance_to(to.point);
        let mut travelled = 0.0;
        while length - travelled > remaining {
            travelled += remaining;
            let fraction = travelled / length;
            // Halfway through a turn back, the directions of the points cancel each other out.
            let direction = from.outgoing.lerp(to.incoming, fraction);
            let direction = if direction.length() == 0.0 {
                from.outgoing
            } else {
                unit(direction)
            };
            let point = PolylinePoint::new(from.point.lerp(to.point, fraction), direction);
            // The pattern alternates between dashes and gaps, so a dash ends here or one starts.
            dash.push(point);
            if index.is_multiple_of(2) {
                if subpath.closed && starts_in_dash {
                    pending.push(std::mem::take(&mut dash));
                } else {
                    visit(&dash);
                    dash.points.clear();
                }
            }
            index = (index + 1) % pattern.lengths.len();
            remaining = f64::from(pattern.lengths[index]);
        }
        remaining -= length - travelled;
        if index.is_multiple_of(2) {
            dash.push(to);
        }
    }

    // Without a dash that ended, the one that starts the closed subpath covers all of it, so it closes as well.
    dash.closed = subpath.closed && starts_in_dash && pending.is_empty();
    if !dash.points.is_empty() && !pending.is_empty() {
        let first = pending.remove(0);
        dash.points.last_mut().expect("a dash has points").outgoing = first.points[0].outgoing;
        for vertex in first.points.into_iter().skip(1) {
            dash.push(vertex);
        }
    }
    for completed in &pending {
        visit(completed);
    }
    if !dash.points.is_empty() {
        visit(&dash);
    }
}

struct Stroker<'a> {
    output: Output<'a>,
    half_thickness: f64,
    style: &'a StrokeStyle,
}

impl Stroker<'_> {
    fn stroke_subpath(&mut self, polyline: &Polyline) {
        let points = &polyline.points;
        if points.len() < 2 {
            if let Some(point) = points.first() {
                self.add_dot(point.point);
            }
            return;
        }

        for pair in points.windows(2) {
            self.add_band(pair[0], pair[1]);
        }
        for point in &points[1..points.len() - 1] {
            self.add_join(point.point, point.incoming, point.outgoing);
        }
        let (first, last) = (points[0], points[points.len() - 1]);
        if polyline.closed {
            self.add_join(first.point, last.incoming, first.outgoing);
        } else {
            self.add_cap(first.point, first.outgoing.scaled(-1.0));
            self.add_cap(last.point, last.incoming);
        }
    }

    /// The band that a line of the polyline sweeps, between the normals of the path where the line starts
    /// and where it ends.
    fn add_band(&mut self, from: PolylinePoint, to: PolylinePoint) {
        let from_offset = normal(from.outgoing).scaled(self.half_thickness);
        let to_offset = normal(to.incoming).scaled(self.half_thickness);
        let corners = [
            from.point.plus(from_offset),
            to.point.plus(to_offset),
            to.point.minus(to_offset),
            from.point.minus(from_offset),
        ];
        // A band entirely to one side of the scanline contributes no
        // crossings, even when it needs to be drawn as a fan of triangles.
        if let Output::Test(test) = &self.output {
            let points = corners.map(Point::to_float);
            if test.misses_scanline(&points) && points.iter().copied().all(is_finite_point) {
                return;
            }
        }
        if is_convex(&corners) {
            self.add_convex_polygon(corners);
            return;
        }
        // Where the curve bends more tightly than the stroke is wide, the normals cross on the inner side.
        // Triangles fanned from the line cover the band without needing it to be convex.
        for triangle in [
            [from.point, corners[0], corners[1]],
            [from.point, corners[1], to.point],
            [from.point, to.point, corners[2]],
            [from.point, corners[2], corners[3]],
        ] {
            self.add_convex_polygon(triangle);
        }
    }

    /// The piece that the join adds at a corner, on the outer side of the turn.
    fn add_join(&mut self, point: Point, incoming: Point, outgoing: Point) {
        let cross = incoming.x * outgoing.y - incoming.y * outgoing.x;
        let dot = incoming.x * outgoing.x + incoming.y * outgoing.y;
        if cross == 0.0 && dot > 0.0 {
            return;
        }
        let half_turn_cosine = ((1.0 + dot) / 2.0).max(0.0).sqrt();
        // The outer side of a turn is the one away from the side that the path turns to.
        let outer_side = if cross > 0.0 { -1.0 } else { 1.0 };
        let incoming_offset = point.plus(normal(incoming).scaled(outer_side * self.half_thickness));
        let outgoing_offset = point.plus(normal(outgoing).scaled(outer_side * self.half_thickness));
        let miter_tip = || {
            let bisector = unit(incoming_offset.plus(outgoing_offset).minus(point.scaled(2.0)));
            point.plus(bisector.scaled(self.half_thickness / half_turn_cosine))
        };
        match self.style.join_style {
            JoinStyle::Round if half_turn_cosine < SMALLEST_HALF_TURN_COSINE_OF_A_SECTOR => {
                self.add_circle(point, self.half_thickness);
            }
            JoinStyle::Round => {
                // An arc around the corner from one offset to the other is a conic with the miter tip as its
                // control point, and the cosine of half the turn as its weight.
                self.add_sector(
                    point,
                    incoming_offset,
                    miter_tip(),
                    outgoing_offset,
                    half_turn_cosine as f32,
                );
            }
            // The miter is as long as the stroke is wide times one over the cosine of half the turn. One longer
            // than the limit is a bevel.
            JoinStyle::Miter
                if half_turn_cosine > 0.0 && 1.0 / half_turn_cosine <= f64::from(self.style.miter_limit) =>
            {
                self.add_convex_polygon([point, incoming_offset, miter_tip(), outgoing_offset]);
            }
            JoinStyle::Miter | JoinStyle::Bevel => {
                self.add_convex_polygon([point, incoming_offset, outgoing_offset]);
            }
        }
    }

    /// The cap at an open end, where the path leaves in the given direction.
    fn add_cap(&mut self, end: Point, direction: Point) {
        match self.style.cap_style {
            CapStyle::Butt => {}
            CapStyle::Round => self.add_circle(end, self.half_thickness),
            CapStyle::Square => {
                let along = direction.scaled(self.half_thickness);
                let across = normal(direction).scaled(self.half_thickness);
                self.add_convex_polygon([
                    end.plus(across),
                    end.plus(across).plus(along),
                    end.minus(across).plus(along),
                    end.minus(across),
                ]);
            }
        }
    }

    /// A polyline that goes nowhere: round caps make it a circle, and square caps a square along the x axis.
    fn add_dot(&mut self, point: Point) {
        match self.style.cap_style {
            CapStyle::Butt => {}
            CapStyle::Round => self.add_circle(point, self.half_thickness),
            CapStyle::Square => {
                let half = self.half_thickness;
                self.add_convex_polygon([
                    Point::new(point.x - half, point.y - half),
                    Point::new(point.x + half, point.y - half),
                    Point::new(point.x + half, point.y + half),
                    Point::new(point.x - half, point.y + half),
                ]);
            }
        }
    }

    /// Adds a convex polygon that winds the same way as every other piece. One without area adds nothing.
    fn add_convex_polygon<const N: usize>(&mut self, mut points: [Point; N]) {
        let twice_area: f64 = (0..points.len())
            .map(|index| {
                let (a, b) = (points[index], points[(index + 1) % points.len()]);
                a.x * b.y - b.x * a.y
            })
            .sum();
        if !twice_area.is_normal() {
            return;
        }
        if twice_area < 0.0 {
            points.reverse();
        }
        let points = points.map(Point::to_float);
        match &mut self.output {
            Output::Outline(path) => path.contour_polygon(points),
            Output::Test(test) => {
                if test.meets_scanline(&points) {
                    for &[start, end] in points.array_windows() {
                        test.line(start, end);
                    }
                    test.line(points[N - 1], points[0]);
                }
            }
        }
    }

    /// Adds the sector of a circle around the center from one point on it to another, along the conic with
    /// the control point and the weight, winding the same way as the polygons.
    fn add_sector(&mut self, center: Point, from: Point, control: Point, to: Point, weight: f32) {
        let twice_area = (from.x - center.x) * (to.y - center.y) - (to.x - center.x) * (from.y - center.y);
        if !twice_area.is_normal() {
            return;
        }
        let (from, to) = if twice_area > 0.0 { (from, to) } else { (to, from) };
        let points = [center, from, control, to].map(Point::to_float);
        let [center, from, control, to] = points;
        match &mut self.output {
            Output::Outline(path) => {
                path.contour_move_to(center);
                path.contour_line_to(from);
                path.contour_conic_to(control, to, weight);
                path.contour_close();
            }
            Output::Test(test) => {
                if test.meets_scanline(&points) {
                    test.line(center, from);
                    test.conic(from, control, to, weight);
                    test.line(to, center);
                }
            }
        }
    }

    /// Adds a circle as four quarter circles, winding the same way as the polygons.
    fn add_circle(&mut self, center: Point, radius: f64) {
        match &mut self.output {
            Output::Outline(path) => {
                path.add_ellipse(center, radius, radius);
                path.contour_close();
            }
            Output::Test(test) => {
                let quarters = ellipse_quarters(center, radius, radius);
                if test.meets_scanline(quarters.as_flattened()) {
                    let mut from = quarters[3][1];
                    for [control, to] in quarters {
                        test.conic(from, control, to, std::f32::consts::FRAC_1_SQRT_2);
                        from = to;
                    }
                }
            }
        }
    }
}

/// Whether the polygon turns the same way at each corner.
fn is_convex(points: &[Point; 4]) -> bool {
    let count = points.len();
    let turns = (0..count).map(|index| {
        let (a, b, c) = (points[index], points[(index + 1) % count], points[(index + 2) % count]);
        (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x)
    });
    let (mut has_left_turn, mut has_right_turn) = (false, false);
    for turn in turns {
        has_left_turn |= turn > 0.0;
        has_right_turn |= turn < 0.0;
    }
    !(has_left_turn && has_right_turn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::geometry::PathVerb;

    #[test]
    fn stroke_hit_testing_matches_the_outline_including_joins_and_caps() {
        let point = |x, y| FloatPoint { x, y };
        let mut path = PathGeometry::new();
        path.move_to(point(-2.0, 0.0));
        path.line_to(point(6.0, 0.0));
        path.line_to(point(6.0, 8.0));
        path.quadratic_bezier_curve_to(point(-4.0, 6.0), point(2.0, 3.0));
        let mut style = StrokeStyle {
            thickness: 4.0,
            cap_style: CapStyle::Round,
            join_style: JoinStyle::Round,
            miter_limit: 10.0,
            dash_array: Vec::new(),
            dash_offset: 0.0,
        };
        for (cap, join) in [
            (CapStyle::Round, JoinStyle::Round),
            (CapStyle::Square, JoinStyle::Miter),
            (CapStyle::Butt, JoinStyle::Bevel),
        ] {
            style.cap_style = cap;
            style.join_style = join;
            for dashes in [vec![], vec![0.0, 3.0], vec![5.0, 1.0]] {
                style.dash_array = dashes;
                let outline = stroke_to_fill(&path, &style);
                for y in -2..=10 {
                    for x in -4..=8 {
                        let (x, y) = (x as f32, y as f32);
                        assert_eq!(
                            contains(&path, &style, x, y),
                            super::super::hit_test::contains(&outline, x, y, WindingRule::Nonzero)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stroke_bounds_include_long_miters_and_square_caps() {
        let point = |x, y| FloatPoint { x, y };
        let mut style = StrokeStyle {
            thickness: 2.0,
            miter_limit: 6.0,
            join_style: JoinStyle::Miter,
            cap_style: CapStyle::Butt,
            ..Default::default()
        };
        let mut corner = PathGeometry::new();
        corner.move_to(point(-10.0, -2.0));
        corner.line_to(point(0.0, 0.0));
        corner.line_to(point(-10.0, 2.0));
        assert!(contains(&corner, &style, 4.0, 0.0));
        style.miter_limit = 4.0;
        assert!(!contains(&corner, &style, 4.0, 0.0));

        let mut line = PathGeometry::new();
        line.move_to(point(0.0, 0.0));
        line.line_to(point(4.0, 4.0));
        style.join_style = JoinStyle::Bevel;
        style.cap_style = CapStyle::Square;
        assert!(contains(&line, &style, 5.25, 4.0));
        // A distant contour can make left + width round down to zero.
        line.move_to(point(-1e20, 0.0));
        line.line_to(point(-1e20, 1.0));
        assert!(contains(&line, &style, 5.25, 4.0));
    }

    #[test]
    fn an_overflowing_cap_invalidates_the_whole_stroke() {
        let mut path = PathGeometry::new();
        let style = StrokeStyle {
            thickness: f32::MAX,
            cap_style: CapStyle::Round,
            join_style: JoinStyle::Round,
            miter_limit: 10.0,
            dash_array: Vec::new(),
            dash_offset: 0.0,
        };
        path.move_to(FloatPoint::default());
        path.line_to(FloatPoint::default());
        assert!(contains(&path, &style, 0.0, 0.0));
        let far = FloatPoint {
            x: f32::MAX,
            y: f32::MAX,
        };
        path.move_to(far);
        path.line_to(far);
        assert!(!stroke_to_fill(&path, &style).has_geometry());
        assert!(!contains(&path, &style, 0.0, 0.0));
    }

    #[test]
    fn separate_contours_restart_the_dash_pattern() {
        let mut path = PathGeometry::new();
        for y in [0.0, 10.0, 20.0] {
            path.move_to(FloatPoint { x: 0.0, y });
            path.line_to(FloatPoint { x: 10.0, y });
        }
        let mut style = StrokeStyle {
            thickness: 2.0,
            cap_style: CapStyle::Butt,
            join_style: JoinStyle::Bevel,
            ..Default::default()
        };
        let solid = stroke_to_fill(&path, &style);
        let hit = |outline: &PathGeometry, x, y| super::super::hit_test::contains(outline, x, y, WindingRule::Nonzero);
        assert!(!hit(&solid, 5.0, 5.0));
        style.dash_array = vec![2.0, 3.0, 4.0, 1.0];
        style.dash_offset = -2.0;
        let dashed = stroke_to_fill(&path, &style);
        for y in [0.0, 10.0, 20.0] {
            assert!(hit(&solid, 1.5, y));
            assert!(hit(&dashed, 0.5, y));
            assert!(!hit(&dashed, 1.5, y));
            assert!(hit(&dashed, 2.5, y));
        }
    }

    #[test]
    fn line_and_zero_length_dashes_produce_closed_contours() {
        let mut path = PathGeometry::new();
        path.move_to(FloatPoint::default());
        path.line_to(FloatPoint { x: 10.0, y: 0.0 });
        let mut style = StrokeStyle {
            thickness: 2.0,
            cap_style: CapStyle::Butt,
            join_style: JoinStyle::Miter,
            miter_limit: 10.0,
            dash_array: Vec::new(),
            dash_offset: 0.0,
        };
        let band = stroke_to_fill(&path, &style);
        use PathVerb::{Close, Conic, Line, Move};
        assert_eq!(band.verbs(), &[Move, Line, Line, Line, Close]);
        assert_eq!(
            band.points(),
            &[
                FloatPoint { x: 0.0, y: -1.0 },
                FloatPoint { x: 10.0, y: -1.0 },
                FloatPoint { x: 10.0, y: 1.0 },
                FloatPoint { x: 0.0, y: 1.0 },
            ]
        );

        style.cap_style = CapStyle::Round;
        style.dash_array = vec![0.0, 5.0];
        let dots = stroke_to_fill(&path, &style);
        assert_eq!(dots.verbs(), &[Move, Conic, Conic, Conic, Conic, Close].repeat(2));
        assert_eq!(dots.conic_weights(), &[std::f32::consts::FRAC_1_SQRT_2; 8]);
        assert_eq!(dots.points()[0], FloatPoint { x: 1.0, y: 0.0 });
        assert_eq!(dots.points()[9], FloatPoint { x: 6.0, y: 0.0 });
    }

    #[test]
    fn a_dash_across_the_start_of_a_closed_path_turns_at_the_start() {
        let mut path = PathGeometry::new();
        path.move_to(FloatPoint::default());
        path.line_to(FloatPoint { x: 10.0, y: 0.0 });
        path.line_to(FloatPoint { x: 10.0, y: 10.0 });
        path.line_to(FloatPoint { x: 0.0, y: 10.0 });
        path.close();

        let mut dashes = Vec::new();
        let pattern = DashPattern::new(&[15.0, 10.0], 0.0).unwrap();
        for_each_subpath(&path, |subpath| {
            for_each_dash(subpath, &pattern, |dash| dashes.push(dash.points.clone()));
        });
        assert_eq!(dashes.len(), 1);
        let points = &dashes[0];
        assert_eq!(points.len(), 5);
        assert_eq!(points[2].point, Point::default());
        assert_eq!(points[2].incoming, Point::new(0.0, -1.0));
        assert_eq!(points[2].outgoing, Point::new(1.0, 0.0));
    }

    #[test]
    fn a_dash_that_starts_where_a_curve_turns_back_has_a_direction() {
        let start = PolylinePoint::new(Point::default(), Point::new(1.0, 0.0));
        let end = PolylinePoint::new(Point::new(10.0, 0.0), Point::new(-1.0, 0.0));
        let subpath = Polyline {
            points: vec![start, end],
            closed: false,
        };
        let pattern = DashPattern::new(&[5.0, 100.0], 0.0).unwrap();
        let mut directions = Vec::new();
        for_each_dash(&subpath, &pattern, |dash| {
            directions.extend(dash.points.iter().map(|point| point.incoming));
        });
        assert_eq!(directions, [Point::new(1.0, 0.0); 2]);
    }

    #[test]
    fn a_dash_over_a_whole_closed_path_is_closed() {
        let mut path = PathGeometry::new();
        path.move_to(FloatPoint::default());
        path.line_to(FloatPoint { x: 10.0, y: 0.0 });
        path.line_to(FloatPoint { x: 10.0, y: 10.0 });
        path.close();

        let mut style = StrokeStyle {
            thickness: 2.0,
            cap_style: CapStyle::Butt,
            join_style: JoinStyle::Miter,
            miter_limit: 10.0,
            dash_array: Vec::new(),
            dash_offset: 0.0,
        };
        let solid = stroke_to_fill(&path, &style);
        style.dash_array = vec![100.0, 100.0];
        let dashed = stroke_to_fill(&path, &style);
        assert_eq!(dashed.verbs(), solid.verbs());
        assert_eq!(dashed.points(), solid.points());
    }
}
