/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data of a path: its verbs, the points that they use and the weights of its conics, and the
//! rules by which the operations of `Path` add to them.

use super::curves::Point;
use super::{EllipseRotation, arcs};
use crate::geometry::FloatPoint;
use crate::matrix::AffineTransform;
use crate::paint_enums::WindingRule;
use liballocator::Vector;

#[derive(Clone, Copy, Debug, PartialEq, Eq, liballocator::Element)]
#[repr(u8)]
pub enum PathVerb {
    Move = 0,
    Line = 1,
    Quad = 2,
    Conic = 3,
    Cubic = 4,
    Close = 5,
}

impl PathVerb {
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Move,
            1 => Self::Line,
            2 => Self::Quad,
            3 => Self::Conic,
            4 => Self::Cubic,
            5 => Self::Close,
            _ => return None,
        })
    }

    /// The number of points that the verb stores.
    pub fn stored_point_count(self) -> usize {
        match self {
            Self::Move | Self::Line => 1,
            Self::Quad | Self::Conic => 2,
            Self::Cubic => 3,
            Self::Close => 0,
        }
    }
}

/// A segment of a path, with the point where it starts as its first point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line([FloatPoint; 2]),
    Quad([FloatPoint; 3]),
    Conic([FloatPoint; 3], f32),
    Cubic([FloatPoint; 4]),
}

impl Segment {
    pub fn points(&self) -> &[FloatPoint] {
        match self {
            Self::Line(points) => points,
            Self::Quad(points) | Self::Conic(points, _) => points,
            Self::Cubic(points) => points,
        }
    }

    pub fn start(&self) -> FloatPoint {
        self.points()[0]
    }

    pub fn end(&self) -> FloatPoint {
        *self.points().last().expect("a segment has points")
    }

    /// Whether every point of the segment is the same, so that it goes nowhere.
    pub fn is_degenerate(&self) -> bool {
        match *self {
            Self::Line([a, b]) => a == b,
            Self::Quad([a, b, c]) | Self::Conic([a, b, c], _) => a == c && a == b,
            Self::Cubic([a, b, c, d]) => a == d && a == b && a == c,
        }
    }
}

/// What a walk over the verbs of a path meets: the start of a contour, a segment, or a close with
/// the line back to the start of its contour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathElement {
    MoveTo(FloatPoint),
    Segment(Segment),
    Close([FloatPoint; 2]),
}

impl PathElement {
    /// The segment that the element draws, if any. A close draws the line back to the start.
    pub fn drawn_segment(&self) -> Option<Segment> {
        match self {
            Self::MoveTo(_) => None,
            Self::Segment(segment) => Some(*segment),
            Self::Close(points) => Some(Segment::Line(*points)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathGeometry {
    verbs: Vector<PathVerb>,
    points: Vector<FloatPoint>,
    conic_weights: Vector<f32>,
    fill_rule: WindingRule,
    has_only_finite_points: bool,

    // What the operations of Path remember between calls: whether there is a point to draw from,
    // and where the last subpath started.
    has_current_point: bool,
    last_move_to: FloatPoint,
}

/// Control and end points of four clockwise quarter turns from the rightmost point.
pub(super) fn ellipse_quarters(center: Point, radius_x: f64, radius_y: f64) -> [[FloatPoint; 2]; 4] {
    let at = |x, y| FloatPoint {
        x: (center.x + x) as f32,
        y: (center.y + y) as f32,
    };
    let start = at(radius_x, 0.0);
    [
        [at(radius_x, radius_y), at(0.0, radius_y)],
        [at(-radius_x, radius_y), at(-radius_x, 0.0)],
        [at(-radius_x, -radius_y), at(0.0, -radius_y)],
        [at(radius_x, -radius_y), start],
    ]
}

// Share the vectorized loop between copies, in-place maps and appends.
#[inline(never)]
fn transform_points(points: &mut [FloatPoint], transform: AffineTransform) -> bool {
    // Accumulate the checks alongside the vectorized mapping, including after an overflow.
    let mut finite = true;
    for point in points {
        *point = transform.map_point(*point);
        finite &= is_finite_point(*point);
    }
    finite
}

pub(super) fn is_finite_point(point: FloatPoint) -> bool {
    // Test both coordinates without a branch so we can check several points in parallel.
    point.x.is_finite() & point.y.is_finite()
}

impl Default for PathGeometry {
    fn default() -> Self {
        Self::new()
    }
}

impl PathGeometry {
    pub fn new() -> Self {
        Self::with_capacity(0, 0, 0)
    }

    pub(super) fn with_capacity(verbs: usize, points: usize, conics: usize) -> Self {
        Self {
            verbs: Vector::with_capacity(verbs),
            points: Vector::with_capacity(points),
            conic_weights: Vector::with_capacity(conics),
            fill_rule: WindingRule::Nonzero,
            has_only_finite_points: true,
            has_current_point: false,
            last_move_to: FloatPoint::default(),
        }
    }

    pub fn verbs(&self) -> &[PathVerb] {
        &self.verbs
    }

    pub fn points(&self) -> &[FloatPoint] {
        &self.points
    }

    pub fn conic_weights(&self) -> &[f32] {
        &self.conic_weights
    }

    pub fn fill_rule(&self) -> WindingRule {
        self.fill_rule
    }

    pub fn set_fill_rule(&mut self, fill_rule: WindingRule) {
        self.fill_rule = fill_rule;
    }

    /// A path with a point that is not finite has no geometry: it draws nothing, has no length and
    /// contains no point. It still remembers its operations, so that drawing can continue from it.
    pub fn has_geometry(&self) -> bool {
        self.has_only_finite_points && !self.verbs.is_empty()
    }

    /// The verbs, points and conic weights of the contours that the path draws, which are none if it has no geometry.
    pub fn contours(&self) -> (&[PathVerb], &[FloatPoint], &[f32]) {
        if self.has_geometry() {
            (&self.verbs, &self.points, &self.conic_weights)
        } else {
            (&[], &[], &[])
        }
    }

    /// Whether the path has no current point.
    pub fn is_empty(&self) -> bool {
        !self.has_current_point
    }

    pub fn last_point(&self) -> FloatPoint {
        self.points.last().copied().unwrap_or_default()
    }

    pub fn clear(&mut self) {
        // OPTIMIZATION: A path that is cleared is mostly built again at once, as a canvas does for each shape it draws,
        //               so a small one keeps its room. A large one gives its room back.
        const LARGEST_ROOM_KEPT_IN_POINTS: usize = 256;
        if self.points.capacity() > LARGEST_ROOM_KEPT_IN_POINTS {
            *self = Self::new();
            return;
        }
        let (mut verbs, mut points, mut conic_weights) = (
            std::mem::take(&mut self.verbs),
            std::mem::take(&mut self.points),
            std::mem::take(&mut self.conic_weights),
        );
        verbs.clear();
        points.clear();
        conic_weights.clear();
        *self = Self {
            verbs,
            points,
            conic_weights,
            ..Self::new()
        };
    }

    /// The elements of the path. A move that ends the path starts nothing, and is left out.
    pub fn elements(&self) -> PathElements<'_> {
        PathElements {
            verbs: self.verbs().strip_suffix(&[PathVerb::Move]).unwrap_or(self.verbs()),
            points: self.points(),
            conic_weights: self.conic_weights(),
            current_point: FloatPoint::default(),
            contour_start: FloatPoint::default(),
        }
    }

    /// The segments that bound the fill, including a line back to the start of every subpath
    /// that does not end there.
    pub(super) fn filled_segments(&self) -> impl Iterator<Item = Segment> {
        FilledSegments(self.elements())
    }

    /// The bounds of the points of the path, as x, y, width and height. A move that ends the path,
    /// and that so starts nothing, does not count, unless it is the only point.
    pub fn bounding_box(&self) -> [f32; 4] {
        if self.points.is_empty() || !self.has_only_finite_points {
            return [0.0; 4];
        }
        let mut counted_points = self.points.as_slice();
        if counted_points.len() > 1 && self.verbs.last() == Some(&PathVerb::Move) {
            counted_points = &counted_points[..counted_points.len() - 1];
        }
        let first = counted_points[0];
        let (mut left, mut top, mut right, mut bottom) = (first.x, first.y, first.x, first.y);
        for point in &counted_points[1..] {
            left = left.min(point.x);
            top = top.min(point.y);
            right = right.max(point.x);
            bottom = bottom.max(point.y);
        }
        [left, top, right - left, bottom - top]
    }

    // Contour building, without the rules of Path for a path that has no current point.

    fn push_point(&mut self, point: FloatPoint) {
        self.has_only_finite_points &= is_finite_point(point);
        self.points.push(point);
    }

    fn pop_point(&mut self) {
        if let Some(point) = self.points.pop()
            && !is_finite_point(point)
        {
            self.recompute_finiteness();
        }
    }

    /// Starts a contour. A move that follows a move replaces it.
    pub fn contour_move_to(&mut self, point: FloatPoint) {
        if self.verbs.last() == Some(&PathVerb::Move) {
            self.pop_point();
            self.push_point(point);
            return;
        }
        self.verbs.push(PathVerb::Move);
        self.push_point(point);
    }

    /// A segment needs a contour to belong to. After a close, the next contour starts where the
    /// closed one did.
    fn start_contour_for_segment(&mut self) {
        match self.verbs.last() {
            None => self.contour_move_to(FloatPoint::default()),
            Some(PathVerb::Close) => self.contour_move_to(self.start_of_last_contour()),
            Some(_) => {}
        }
    }

    fn start_of_last_contour(&self) -> FloatPoint {
        let mut point_index = self.points.len();
        for verb in self.verbs.iter().rev() {
            point_index -= verb.stored_point_count();
            if *verb == PathVerb::Move {
                return self.points[point_index];
            }
        }
        FloatPoint::default()
    }

    pub fn contour_line_to(&mut self, point: FloatPoint) {
        self.start_contour_for_segment();
        self.verbs.push(PathVerb::Line);
        self.push_point(point);
    }

    pub(super) fn contour_polygon<const N: usize>(&mut self, points: [FloatPoint; N]) {
        self.contour_move_to(points[0]);
        // The move is followed by N-1 edges and a close.
        let mut edges = [PathVerb::Line; N];
        edges[N - 1] = PathVerb::Close;
        self.verbs.extend_from_slice(&edges);
        self.extend_points(&points[1..]);
    }

    fn extend_points(&mut self, points: &[FloatPoint]) {
        self.has_only_finite_points &= points
            .iter()
            .fold(true, |finite, &point| finite & is_finite_point(point));
        self.points.extend_from_slice(points);
    }

    pub fn contour_quad_to(&mut self, control: FloatPoint, point: FloatPoint) {
        self.start_contour_for_segment();
        self.verbs.push(PathVerb::Quad);
        self.push_point(control);
        self.push_point(point);
    }

    /// A conic with a weight of 1 is a quadratic curve, and is stored as one.
    pub fn contour_conic_to(&mut self, control: FloatPoint, point: FloatPoint, weight: f32) {
        if weight == 1.0 {
            self.contour_quad_to(control, point);
            return;
        }
        self.start_contour_for_segment();
        self.verbs.push(PathVerb::Conic);
        self.push_point(control);
        self.push_point(point);
        self.conic_weights.push(weight);
    }

    /// Append conics with the same non-unit weight to the current contour.
    pub(super) fn contour_conics<const N: usize>(&mut self, conics: [[FloatPoint; 2]; N], weight: f32) {
        debug_assert_ne!(weight, 1.0);
        self.start_contour_for_segment();
        self.verbs.extend_from_slice(&[PathVerb::Conic; N]);
        let points = conics.as_flattened();
        self.extend_points(points);
        self.conic_weights.extend_from_slice(&[weight; N]);
    }

    pub fn contour_cubic_to(&mut self, control1: FloatPoint, control2: FloatPoint, point: FloatPoint) {
        self.start_contour_for_segment();
        self.verbs.push(PathVerb::Cubic);
        self.push_point(control1);
        self.push_point(control2);
        self.push_point(point);
    }

    pub fn contour_close(&mut self) {
        if matches!(self.verbs.last(), None | Some(PathVerb::Close)) {
            return;
        }
        self.verbs.push(PathVerb::Close);
    }

    // The operations of Path.

    pub fn move_to(&mut self, point: FloatPoint) {
        self.last_move_to = point;
        self.has_current_point = true;
        self.contour_move_to(point);
    }

    pub fn line_to(&mut self, point: FloatPoint) {
        if !self.has_current_point {
            self.move_to(point);
            return;
        }
        self.contour_line_to(point);
    }

    pub fn quadratic_bezier_curve_to(&mut self, control: FloatPoint, point: FloatPoint) {
        if !self.has_current_point {
            self.move_to(control);
        }
        self.contour_quad_to(control, point);
    }

    pub fn conic_to(&mut self, control: FloatPoint, point: FloatPoint, weight: f32) {
        if !self.has_current_point {
            self.move_to(control);
        }
        self.contour_conic_to(control, point, weight);
    }

    pub fn cubic_bezier_curve_to(&mut self, control1: FloatPoint, control2: FloatPoint, point: FloatPoint) {
        if !self.has_current_point {
            self.move_to(control1);
        }
        self.contour_cubic_to(control1, control2, point);
    }

    /// Trace an axis-aligned ellipse clockwise from its rightmost point.
    pub(super) fn add_ellipse(&mut self, center: Point, radius_x: f64, radius_y: f64) {
        let quarters = ellipse_quarters(center, radius_x, radius_y);
        self.move_to(quarters[3][1]);
        if radius_x == 0.0 || radius_y == 0.0 {
            for [_, end] in quarters {
                self.contour_line_to(end);
            }
            return;
        }
        self.contour_conics(quarters, std::f32::consts::FRAC_1_SQRT_2);
    }

    /// An arc of an ellipse, with the parameters of the SVG path command.
    pub fn elliptical_arc_to(
        &mut self,
        point: FloatPoint,
        radii: (f32, f32),
        rotation: EllipseRotation,
        large_arc: bool,
        sweep: bool,
    ) {
        if !self.has_current_point {
            self.move_to(point);
            return;
        }
        arcs::append_elliptical_arc(self, point, radii, rotation, large_arc, sweep);
    }

    pub fn arc_to(&mut self, point: FloatPoint, radius: f32, large_arc: bool, sweep: bool) {
        self.elliptical_arc_to(point, (radius, radius), 0.0.into(), large_arc, sweep);
    }

    pub fn ellipse_through(
        &mut self,
        opposite: FloatPoint,
        center: FloatPoint,
        radii: (f32, f32),
        rotation: EllipseRotation,
        sweep: bool,
    ) {
        if self.has_current_point {
            arcs::append_ellipse(self, opposite, center, radii, rotation, sweep);
        }
    }

    /// Closes the subpath, and starts the next one where it started.
    pub fn close(&mut self) {
        if !self.has_current_point {
            return;
        }
        self.contour_close();
        self.contour_move_to(self.last_move_to);
    }

    /// Adds the subpaths of the other path. A move that ends this path starts nothing, so it does
    /// not stay in front of the other path's first move. A path without geometry adds no subpaths,
    /// but what it remembers for the operations that follow carries over.
    pub fn append_path(&mut self, other: &PathGeometry, transform: Option<AffineTransform>) {
        if other.has_geometry() {
            let trailing_move = self.remove_trailing_move();
            let start = self.points.len();
            self.points.extend_from_slice(&other.points);
            if transform.is_none_or(|transform| transform_points(&mut self.points[start..], transform)) {
                self.verbs.extend_from_slice(&other.verbs);
                self.conic_weights.extend_from_slice(&other.conic_weights);
            } else {
                // A non-finite transformed copy contributes no contours.
                self.points.truncate(start);
                if let Some(point) = trailing_move {
                    self.contour_move_to(point);
                }
            }
        }
        if other.has_current_point {
            self.has_current_point = true;
            self.last_move_to =
                transform.map_or(other.last_move_to, |transform| transform.map_point(other.last_move_to));
        }
    }

    fn remove_trailing_move(&mut self) -> Option<FloatPoint> {
        if self.verbs.last() != Some(&PathVerb::Move) {
            return None;
        }
        self.verbs.pop();
        let point = self.last_point();
        self.pop_point();
        Some(point)
    }

    /// Adds contours with their points mapped, as for glyph outlines. The state of Path is left
    /// as it was, for update_state_from_contours() to set.
    pub fn append_mapped_contours(
        &mut self,
        verbs: &[PathVerb],
        points: &[FloatPoint],
        conic_weights: &[f32],
        map: impl Fn(FloatPoint) -> FloatPoint,
    ) {
        if verbs.is_empty() {
            return;
        }
        self.remove_trailing_move();
        let first_appended_point = self.points.len();
        self.verbs.extend_from_slice(verbs);
        self.points.extend(points.iter().map(|point| map(*point)));
        self.conic_weights.extend_from_slice(conic_weights);
        self.has_only_finite_points &= self.points[first_appended_point..]
            .iter()
            .all(|point| is_finite_point(*point));
    }

    /// Sets the state of Path from the contours, for a path that was not built by its operations.
    pub fn update_state_from_contours(&mut self) {
        self.has_current_point = !self.verbs.is_empty();
        self.last_move_to = self.start_of_last_contour();
    }

    /// A copy with every point mapped by the transform. Conics keep their weights.
    pub fn copy_transformed(&self, transform: AffineTransform) -> PathGeometry {
        let mut copy = self.clone();
        copy.transform(transform);
        copy
    }

    pub fn transform(&mut self, transform: AffineTransform) {
        self.has_only_finite_points = transform_points(&mut self.points, transform);
        if self.has_current_point {
            self.last_move_to = transform.map_point(self.last_move_to);
        }
    }

    fn recompute_finiteness(&mut self) {
        self.has_only_finite_points = self.points.iter().all(|point| is_finite_point(*point));
    }

    /// Makes a path from contours that a decoder checked: each verb has its points and weights, and
    /// every point is finite.
    pub(super) fn from_checked_contours(
        verbs: Vector<PathVerb>,
        points: Vector<FloatPoint>,
        conic_weights: Vector<f32>,
        fill_rule: WindingRule,
    ) -> Self {
        let mut geometry = Self {
            verbs,
            points,
            conic_weights,
            fill_rule,
            has_only_finite_points: true,
            has_current_point: false,
            last_move_to: FloatPoint::default(),
        };
        geometry.update_state_from_contours();
        geometry
    }

    /// Whether both paths have the same fill rule and the same contours, point for point.
    pub fn has_same_contours(&self, other: &PathGeometry) -> bool {
        let same_bits = |a: f32, b: f32| a.to_bits() == b.to_bits();
        self.fill_rule == other.fill_rule
            && self.verbs == other.verbs
            && self.points.len() == other.points.len()
            && self
                .points
                .iter()
                .zip(&other.points)
                .all(|(a, b)| same_bits(a.x, b.x) && same_bits(a.y, b.y))
            && self.conic_weights.len() == other.conic_weights.len()
            && self
                .conic_weights
                .iter()
                .zip(&other.conic_weights)
                .all(|(a, b)| same_bits(*a, *b))
    }
}

pub struct PathElements<'a> {
    verbs: &'a [PathVerb],
    points: &'a [FloatPoint],
    conic_weights: &'a [f32],
    current_point: FloatPoint,
    contour_start: FloatPoint,
}

impl PathElements<'_> {
    // Each drawing verb stores exactly N points, ending with the next segment's start.
    #[inline]
    fn take_points<const N: usize>(&mut self) -> [FloatPoint; N] {
        let (points, rest) = self
            .points
            .split_first_chunk::<N>()
            .expect("a path verb has its points");
        self.points = rest;
        self.current_point = points[N - 1];
        *points
    }
}

impl Iterator for PathElements<'_> {
    type Item = PathElement;

    // Keep the segment's points in registers as the caller processes it.
    #[inline(always)]
    fn next(&mut self) -> Option<PathElement> {
        let (&verb, rest) = self.verbs.split_first()?;
        self.verbs = rest;
        let start = self.current_point;
        let element = match verb {
            PathVerb::Move => {
                let [point] = self.take_points();
                self.contour_start = point;
                PathElement::MoveTo(point)
            }
            PathVerb::Line => {
                let [end] = self.take_points();
                PathElement::Segment(Segment::Line([start, end]))
            }
            PathVerb::Quad => {
                let [control, end] = self.take_points();
                PathElement::Segment(Segment::Quad([start, control, end]))
            }
            PathVerb::Conic => {
                let (&weight, rest) = self.conic_weights.split_first().expect("a conic has its weight");
                self.conic_weights = rest;
                let [control, end] = self.take_points();
                PathElement::Segment(Segment::Conic([start, control, end], weight))
            }
            PathVerb::Cubic => {
                let [first, second, end] = self.take_points();
                PathElement::Segment(Segment::Cubic([start, first, second, end]))
            }
            PathVerb::Close => {
                self.current_point = self.contour_start;
                PathElement::Close([start, self.contour_start])
            }
        };
        Some(element)
    }
}

struct FilledSegments<'a>(PathElements<'a>);

impl Iterator for FilledSegments<'_> {
    type Item = Segment;

    #[inline(always)]
    fn next(&mut self) -> Option<Segment> {
        loop {
            let elements = &mut self.0;
            let start = elements.contour_start;
            let current = elements.current_point;
            match elements.next() {
                Some(PathElement::MoveTo(_)) => {
                    if current != start {
                        return Some(Segment::Line([current, start]));
                    }
                }
                Some(element) => return element.drawn_segment(),
                None => {
                    // Only emit the last implicit closing line once, even for non-finite paths.
                    elements.current_point = FloatPoint::default();
                    elements.contour_start = FloatPoint::default();
                    return (current != start).then_some(Segment::Line([current, start]));
                }
            }
        }
    }
}
