/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The path in device space that the strip generator takes, relative to the top-left corner of the clip rect.
//!
//! The strip generator stores points as f32, so a point far from the clip rect loses precision, and a huge curve would
//! become a huge number of lines. This keeps every point inside a guard box around the clip rect:
//! - A line that leaves the box is cut where it crosses the lines through the sides of the box, and the ends of each
//!   part are clamped into the box. Each part then lies on one side of each of these lines. A part left of the box
//!   moves onto its left side, where it crosses the same rows, and the winding of the clip pixels comes only from the
//!   rows that the lines left of them cross. A part above, below or right of the box moves to a place where it
//!   cannot change a pixel of the clip rect. The parts stay connected, because clamping moves a shared end the same
//!   way for both parts.
//! - A curve that leaves the box is cut in halves until each half is inside the box, or until all its points are
//!   on the outside of one side of the box. A curve that lies outside of one side crosses the same rows as its chord,
//!   so its chord takes its place.
//!
//! The strip generator only gets lines. Its own flattener has a fixed tolerance of 0.25 pixel, and for cubic curves it
//! can be much further off than that. So curves are flattened here:
//! - A conic or cubic curve becomes a chain of quadratic curves within `QUAD_SHARE` of the tolerance.
//! - The points of the lines are spread over the whole chain, so that each line is about as far from the chain as the
//!   others, by the method of the integral of the square root of the curvature of a parabola. A chain of many quadratic
//!   curves thus costs no more lines than one curve of the same shape.
//! - A chord lies inside the curve that it replaces, so chords alone make a convex shape smaller and a concave one
//!   larger, by 2/3 of the tolerance on average. Each point between two chords moves out by the area between the curve
//!   and those chords, divided by their lengths. The lines then cut the curve, and on average they keep its area. The
//!   ends of a curve stay where they are, because the elements before and after it share them.
//!
//! The build counts the lines that can affect the clip. Each batch stays within the line limit up to the
//! end of its last curve. Dropped lines above, below, or to the right of the clip only move the pen.

use crate::draw::IntRect;
use crate::path::{AffineTransform, PathElement, Point, give_back};
use vello_common::kurbo::{self, CubicBez, PathEl, Vec2};

/// The default tolerance: the largest distance in pixels between a curve and the chords of its lines, before they move.
pub const DEFAULT_TOLERANCE: f64 = 0.015;

/// The part of the tolerance by which the quadratic curves of a chain can differ from a conic or a cubic curve. Their
/// number does not change the number of lines, so a small part costs little.
const QUAD_SHARE: f64 = 0.1;

/// The distance in pixels from the clip rect to the sides of the guard box. An f32 value of this size has a precision
/// better than 1/1000 pixel.
const GUARD: f64 = 4096.0;
/// The most times that a curve is cut in halves. A part that needs another cut then becomes its chord.
const MAX_SPLITS: u32 = 32;

type DevicePoint = kurbo::Point;
pub(crate) type LineSink<'a> = dyn FnMut(&[PathEl]) -> bool + 'a;

/// A part of a curve that is not done yet. Quadratic curves and conics use the first three points.
#[derive(Clone, Copy, Debug)]
struct Piece {
    points: [DevicePoint; 4],
    weight: f64,
    splits: u32,
}

#[derive(Clone, Copy, Debug)]
struct ChainQuad {
    points: [DevicePoint; 3],
    subdivision: Subdivision,
}

/// A point of the lines of a chain: the quadratic curve of the chain that holds it, its parameter there, and the point.
#[derive(Clone, Copy, Debug)]
struct Mark {
    quad: usize,
    t: f64,
    point: DevicePoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuildRefusal {
    NotFinite,
    TooManyLines,
}

#[derive(Debug)]
pub(crate) struct DevicePath {
    pub elements: Vec<PathEl>,
    /// The largest distance in pixels between a curve and the chords of its lines, see `DEFAULT_TOLERANCE`.
    pub tolerance: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    pieces: Vec<Piece>,
    chain: Vec<ChainQuad>,
    marks: Vec<Mark>,
    moves: Vec<Vec2>,
    clip_width: f64,
    clip_height: f64,
    max_lines: usize,
    streams_lines: bool,
    kept_lines: usize,
    too_many_lines: bool,
    pen: DevicePoint,
    /// Where the last element is a line that the strip generator drops, the point that the line starts at.
    dropped_line_from: Option<DevicePoint>,
    subpath_start: usize,
    subpath_kept_lines: usize,
}

impl Default for DevicePath {
    fn default() -> Self {
        Self {
            elements: Vec::new(),
            tolerance: DEFAULT_TOLERANCE,
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            pieces: Vec::new(),
            chain: Vec::new(),
            marks: Vec::new(),
            moves: Vec::new(),
            clip_width: 0.0,
            clip_height: 0.0,
            max_lines: 0,
            streams_lines: false,
            kept_lines: 0,
            too_many_lines: false,
            pen: DevicePoint::ZERO,
            dropped_line_from: None,
            subpath_start: 0,
            subpath_kept_lines: 0,
        }
    }
}

impl DevicePath {
    /// Returns true if the path went to the line sink in parts.
    pub fn build(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        clip: IntRect,
        max_lines: usize,
        mut sink: Option<&mut LineSink<'_>>,
    ) -> Result<bool, BuildRefusal> {
        self.elements.clear();
        self.pieces.clear();
        self.chain.clear();
        self.clip_width = f64::from(clip.width);
        self.clip_height = f64::from(clip.height);
        self.max_lines = max_lines;
        self.streams_lines = sink.is_some();
        self.kept_lines = 0;
        self.too_many_lines = false;
        self.subpath_start = 0;
        self.subpath_kept_lines = 0;
        self.left = -GUARD;
        self.top = -GUARD;
        self.right = f64::from(clip.width) + GUARD;
        self.bottom = f64::from(clip.height) + GUARD;

        let AffineTransform { a, b, c, d, e, f } = *transform;
        let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(f64::from);
        if ![a, b, c, d, e, f].iter().all(|value| value.is_finite()) {
            return Err(BuildRefusal::NotFinite);
        }
        let (e, f) = (e - f64::from(clip.x), f - f64::from(clip.y));
        let map = |point: Point| {
            let (x, y) = (f64::from(point.x), f64::from(point.y));
            (x.is_finite() && y.is_finite()).then(|| DevicePoint::new(a * x + c * y + e, b * x + d * y + f))
        };

        let mut start = DevicePoint::new(e, f);
        let mut current = start;
        self.move_to(self.clamp(start));
        let mut streamed = false;
        for element in path {
            streamed |= self.emit_overflow(&mut sink)?;
            match element {
                PathElement::MoveTo(point) => {
                    let Some(point) = map(point) else {
                        return Err(BuildRefusal::NotFinite);
                    };
                    self.line(current, start);
                    self.move_to(self.clamp(point));
                    (start, current) = (point, point);
                }
                PathElement::LineTo(point) => {
                    let Some(point) = map(point) else {
                        return Err(BuildRefusal::NotFinite);
                    };
                    self.line(current, point);
                    current = point;
                }
                PathElement::QuadTo(control, point) => {
                    let (Some(control), Some(point)) = (map(control), map(point)) else {
                        return Err(BuildRefusal::NotFinite);
                    };
                    self.curve([current, control, point, point], false);
                    self.flush_chain();
                    current = point;
                }
                PathElement::ConicTo(control, point, weight) => {
                    let (Some(control), Some(point), true) = (map(control), map(point), weight.is_finite()) else {
                        return Err(BuildRefusal::NotFinite);
                    };
                    self.conic([current, control, point], f64::from(weight));
                    self.flush_chain();
                    current = point;
                }
                PathElement::CubicTo(control1, control2, point) => {
                    let (Some(control1), Some(control2), Some(point)) = (map(control1), map(control2), map(point))
                    else {
                        return Err(BuildRefusal::NotFinite);
                    };
                    self.curve([current, control1, control2, point], true);
                    self.flush_chain();
                    current = point;
                }
                PathElement::Close => {
                    self.line(current, start);
                    current = start;
                }
            }
        }
        // The strip generator closes subpaths too, but it knows only the clamped start.
        self.line(current, start);
        self.end_subpath();
        streamed |= self.emit_overflow(&mut sink)?;
        if streamed && !sink.is_some_and(|sink| sink(&self.elements)) {
            return Err(BuildRefusal::TooManyLines);
        }
        Ok(streamed)
    }

    fn emit_overflow(&mut self, sink: &mut Option<&mut LineSink<'_>>) -> Result<bool, BuildRefusal> {
        if !self.too_many_lines {
            return Ok(false);
        }
        if !sink.as_mut().is_some_and(|sink| sink(&self.elements)) {
            return Err(BuildRefusal::TooManyLines);
        }
        self.elements.clear();
        self.kept_lines = 0;
        self.too_many_lines = false;
        self.subpath_start = 0;
        // The contour continues from the last vertex of this batch.
        self.move_to(self.pen);
        Ok(true)
    }

    pub fn give_back_memory(&mut self) {
        give_back(&mut self.elements);
        give_back(&mut self.pieces);
        give_back(&mut self.chain);
        give_back(&mut self.marks);
        give_back(&mut self.moves);
    }

    fn move_to(&mut self, point: DevicePoint) {
        self.end_subpath();
        self.subpath_start = self.elements.len();
        self.subpath_kept_lines = 0;
        self.elements.push(PathEl::MoveTo(point));
        self.pen = point;
        self.dropped_line_from = None;
    }

    fn end_subpath(&mut self) {
        if self.subpath_kept_lines == 0 {
            self.elements.truncate(self.subpath_start);
        }
    }

    /// The strip generator drops a line wholly right of, above or below the clip rect, where it changes no pixel.
    fn is_dropped(&self, from: DevicePoint, to: DevicePoint) -> bool {
        (from.x > self.clip_width && to.x > self.clip_width)
            || (from.y < 0.0 && to.y < 0.0)
            || (from.y > self.clip_height && to.y > self.clip_height)
    }

    fn line_to(&mut self, to: DevicePoint) {
        let from = self.pen;
        self.pen = to;
        if !self.is_dropped(from, to) {
            self.elements.push(PathEl::LineTo(to));
            self.dropped_line_from = None;
            self.kept_lines += 1;
            self.subpath_kept_lines += 1;
            self.too_many_lines |= self.kept_lines > self.max_lines;
            return;
        }
        match self.dropped_line_from {
            Some(run_from) if self.is_dropped(run_from, to) => {
                if let Some(last) = self.elements.last_mut() {
                    *last = PathEl::LineTo(to);
                }
            }
            _ => {
                self.elements.push(PathEl::LineTo(to));
                self.dropped_line_from = Some(from);
            }
        }
    }

    fn contains(&self, point: DevicePoint) -> bool {
        point.x >= self.left && point.x <= self.right && point.y >= self.top && point.y <= self.bottom
    }

    fn clamp(&self, point: DevicePoint) -> DevicePoint {
        DevicePoint::new(
            point.x.clamp(self.left, self.right),
            point.y.clamp(self.top, self.bottom),
        )
    }

    fn is_outside_one_side(&self, points: &[DevicePoint]) -> bool {
        points.iter().all(|point| point.x <= self.left)
            || points.iter().all(|point| point.x >= self.right)
            || points.iter().all(|point| point.y <= self.top)
            || points.iter().all(|point| point.y >= self.bottom)
    }

    fn line(&mut self, from: DevicePoint, to: DevicePoint) {
        self.flush_chain();
        if from == to {
            return;
        }
        if self.contains(from) && self.contains(to) {
            self.line_to(to);
            return;
        }
        let delta = to - from;
        let mut cuts = [0.0; 4];
        let mut count = 0;
        for (start, length, side) in [
            (from.x, delta.x, self.left),
            (from.x, delta.x, self.right),
            (from.y, delta.y, self.top),
            (from.y, delta.y, self.bottom),
        ] {
            let t = (side - start) / length;
            if t > 0.0 && t < 1.0 {
                cuts[count] = t;
                count += 1;
            }
        }
        cuts[..count].sort_by(f64::total_cmp);
        for t in &cuts[..count] {
            self.line_to(self.clamp(from + delta * *t));
        }
        self.line_to(self.clamp(to));
    }

    /// `points[2]` is the end of a quadratic. A cubic also uses `points[3]`.
    fn curve(&mut self, points: [DevicePoint; 4], is_cubic: bool) {
        let count = if is_cubic { 4 } else { 3 };
        let base = self.pieces.len();
        self.pieces.push(Piece {
            points,
            weight: 1.0,
            splits: 0,
        });
        while self.pieces.len() > base {
            let Some(piece) = self.pieces.pop() else {
                break;
            };
            let points = &piece.points[..count];
            let (start, end) = (points[0], points[count - 1]);
            if points.iter().all(|point| self.contains(*point)) {
                let [p0, p1, p2, p3] = piece.points;
                if is_cubic {
                    // Cutting the cubic into n parts divides the error from reducing it to a quadratic by n^3.
                    let cubic = CubicBez::new(p0, p1, p2, p3);
                    for (_, _, quad) in cubic.to_quads(self.tolerance * QUAD_SHARE) {
                        self.push_quad([quad.p0, quad.p1, quad.p2]);
                    }
                } else {
                    self.push_quad([p0, p1, p2]);
                }
                continue;
            }
            if piece.splits >= MAX_SPLITS || self.is_outside_one_side(points) {
                self.line(start, end);
                continue;
            }
            let halves = if is_cubic {
                split_cubic(piece.points)
            } else {
                split_quad(piece.points)
            };
            // The first half must come out first.
            for points in [halves[1], halves[0]] {
                self.pieces.push(Piece {
                    points,
                    weight: 1.0,
                    splits: piece.splits + 1,
                });
            }
        }
    }

    fn push_quad(&mut self, points: [DevicePoint; 3]) {
        let sqrt_tolerance = (self.tolerance * (1.0 - QUAD_SHARE)).sqrt();
        self.chain.push(ChainQuad {
            points,
            subdivision: Subdivision::of(points, sqrt_tolerance),
        });
    }

    /// The points are spread evenly over the sum of the subdivision values of the curves, which gives close to the fewest lines for the tolerance.
    fn flush_chain(&mut self) {
        let Some(last) = self.chain.last() else {
            return;
        };
        let end = last.points[2];
        let tolerance = self.tolerance * (1.0 - QUAD_SHARE);
        let total: f64 = self.chain.iter().map(|quad| quad.subdivision.value).sum();
        let lines = (0.5 * total / tolerance.sqrt()).ceil();
        if !(lines >= 2.0 && lines.is_finite()) {
            self.chain.clear();
            self.line_to(end);
            return;
        }
        if lines > self.max_lines as f64 && !self.streams_lines {
            self.chain.clear();
            self.too_many_lines = true;
            return;
        }
        let lines = (lines as usize).min(self.max_lines);
        let chain = &self.chain;
        let marks = &mut self.marks;
        marks.clear();
        marks.push(Mark {
            quad: 0,
            t: 0.0,
            point: chain[0].points[0],
        });
        let step = total / lines as f64;
        let (mut quad, mut before) = (0, 0.0);
        for line in 1..lines {
            let target = step * line as f64;
            while quad + 1 < chain.len() && before + chain[quad].subdivision.value <= target {
                before += chain[quad].subdivision.value;
                quad += 1;
            }
            let value = chain[quad].subdivision.value;
            let part = if value > 0.0 {
                ((target - before) / value).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let t = chain[quad].subdivision.parameter(part);
            marks.push(Mark {
                quad,
                t,
                point: evaluate(chain[quad].points, t),
            });
        }
        marks.push(Mark {
            quad: chain.len() - 1,
            t: 1.0,
            point: end,
        });

        // Each chord moves toward the curve by its mean distance from the curve, the area between them over its length.
        let moves = &mut self.moves;
        moves.clear();
        moves.resize(marks.len(), Vec2::ZERO);
        for index in 0..marks.len() - 1 {
            let (from, to) = (marks[index], marks[index + 1]);
            let chord = to.point - from.point;
            let length_squared = chord.hypot2();
            if length_squared == 0.0 {
                continue;
            }
            let shift = Vec2::new(-chord.y, chord.x) * (area_beside_chord(chain, from, to) / length_squared);
            moves[index] += shift * 0.5;
            moves[index + 1] += shift * 0.5;
        }
        for index in 1..self.marks.len() - 1 {
            let mut shift = self.moves[index];
            let length_squared = shift.hypot2();
            if length_squared > tolerance * tolerance {
                shift *= tolerance / length_squared.sqrt();
            }
            let point = self.marks[index].point + shift;
            let point = DevicePoint::new(
                point.x.clamp(self.left, self.right),
                point.y.clamp(self.top, self.bottom),
            );
            self.line_to(point);
        }
        self.line_to(end);
        self.chain.clear();
    }

    /// The conic and the quadratic differ by at most |w - 1| times the longer control edge divided by min(2, 1 + w).
    fn conic(&mut self, [p0, p1, p2]: [DevicePoint; 3], weight: f64) {
        if weight <= 0.0 {
            self.line(p0, p2);
            return;
        }
        let base = self.pieces.len();
        self.pieces.push(Piece {
            points: [p0, p1, p2, p2],
            weight,
            splits: 0,
        });
        while self.pieces.len() > base {
            let Some(piece) = self.pieces.pop() else {
                break;
            };
            let [p0, p1, p2, _] = piece.points;
            let w = piece.weight;
            if self.is_outside_one_side(&[p0, p1, p2]) {
                self.line(p0, p2);
                continue;
            }
            let error = (w - 1.0).abs() * (p1 - p0).hypot().max((p1 - p2).hypot()) / (1.0 + w).min(2.0);
            if error <= self.tolerance * QUAD_SHARE || piece.splits >= MAX_SPLITS {
                self.curve([p0, p1, p2, p2], false);
                continue;
            }
            // The usual cut at t = 1/2 applies to the homogeneous points. Scaling the parameter makes the end weights 1.
            let scale = 1.0 / (1.0 + w);
            let left_control = (p0.to_vec2() + p1.to_vec2() * w) * scale;
            let right_control = (p1.to_vec2() * w + p2.to_vec2()) * scale;
            let middle = (p0.to_vec2() + p1.to_vec2() * (2.0 * w) + p2.to_vec2()) * (0.5 * scale);
            let (left_control, right_control, middle) =
                (left_control.to_point(), right_control.to_point(), middle.to_point());
            let weight = ((1.0 + w) * 0.5).sqrt();
            for points in [[middle, right_control, p2, p2], [p0, left_control, middle, middle]] {
                self.pieces.push(Piece {
                    points,
                    weight,
                    splits: piece.splits + 1,
                });
            }
        }
    }
}

/// Cuts a quadratic curve at t = 1/2. The halves share the exact middle point.
fn split_quad([p0, p1, p2, _]: [DevicePoint; 4]) -> [[DevicePoint; 4]; 2] {
    let p01 = p0.midpoint(p1);
    let p12 = p1.midpoint(p2);
    let middle = p01.midpoint(p12);
    [[p0, p01, middle, middle], [middle, p12, p2, p2]]
}

/// Cuts a cubic curve at t = 1/2. The halves share the exact middle point.
fn split_cubic([p0, p1, p2, p3]: [DevicePoint; 4]) -> [[DevicePoint; 4]; 2] {
    let p01 = p0.midpoint(p1);
    let p12 = p1.midpoint(p2);
    let p23 = p2.midpoint(p3);
    let p012 = p01.midpoint(p12);
    let p123 = p12.midpoint(p23);
    let middle = p012.midpoint(p123);
    [[p0, p01, p012, middle], [middle, p123, p23, p3]]
}

fn evaluate([p0, p1, p2]: [DevicePoint; 3], t: f64) -> DevicePoint {
    let u = 1.0 - t;
    (p0.to_vec2() * (u * u) + p1.to_vec2() * (2.0 * u * t) + p2.to_vec2() * (t * t)).to_point()
}

/// The area is positive where the chain lies on the side of the chord that the vector (-y, x) of the chord points to.
fn area_beside_chord(chain: &[ChainQuad], from: Mark, to: Mark) -> f64 {
    let origin = from.point;
    let mut area = 0.0;
    for (quad, piece) in chain.iter().enumerate().take(to.quad + 1).skip(from.quad) {
        let [p0, p1, p2] = piece.points;
        let start = if quad == from.quad { from.t } else { 0.0 };
        let finish = if quad == to.quad { to.t } else { 1.0 };
        if finish <= start {
            continue;
        }
        let a = if quad == from.quad { from.point } else { p0 };
        let b = if quad == to.quad { to.point } else { p2 };
        let control = a + ((p1 - p0) * (1.0 - start) + (p2 - p1) * start) * (finish - start);
        area -= (control - a).cross(b - a) / 3.0;
        area -= 0.5 * (a - origin).cross(b - origin);
    }
    area
}

/// The points sit at even steps of the integral of the square root of the curvature.
#[derive(Clone, Copy, Debug)]
struct Subdivision {
    a0: f64,
    a2: f64,
    u0: f64,
    u_scale: f64,
    value: f64,
}

impl Subdivision {
    fn of([p0, p1, p2]: [DevicePoint; 3], sqrt_tolerance: f64) -> Self {
        let d01 = p1 - p0;
        let d12 = p2 - p1;
        let dd = d01 - d12;
        let cross = (p2 - p0).cross(dd);
        let x0 = d01.dot(dd) / cross;
        let x2 = d12.dot(dd) / cross;
        let scale = (cross / (dd.hypot2().sqrt() * (x2 - x0))).abs();
        let a0 = parabola_integral(x0);
        let a2 = parabola_integral(x2);
        let value = if scale.is_finite() {
            let span = (a2 - a0).abs();
            let sqrt_scale = scale.sqrt();
            if x0.signum() == x2.signum() {
                span * sqrt_scale
            } else {
                // The curvature is largest near the cusp, where the tolerance allows more closely spaced points.
                let x_min = sqrt_tolerance / sqrt_scale;
                sqrt_tolerance * span / parabola_integral(x_min)
            }
        } else {
            0.0
        };
        let u0 = inverse_parabola_integral(a0);
        let u2 = inverse_parabola_integral(a2);
        Self {
            a0,
            a2,
            u0,
            u_scale: 1.0 / (u2 - u0),
            value,
        }
    }

    /// The parameter of the curve at the part `x` of the way, from 0 to 1, along the integral.
    fn parameter(&self, x: f64) -> f64 {
        let a = self.a0 + (self.a2 - self.a0) * x;
        let t = (inverse_parabola_integral(a) - self.u0) * self.u_scale;
        if t.is_nan() { x } else { t.clamp(0.0, 1.0) }
    }
}

fn parabola_integral(x: f64) -> f64 {
    const D: f64 = 0.67;
    x / (1.0 - D + (D * D * D * D + 0.25 * x * x).sqrt().sqrt())
}

fn inverse_parabola_integral(x: f64) -> f64 {
    const B: f64 = 0.39;
    x * (1.0 - B + (B * B + 0.25 * x * x).sqrt())
}
