/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A whole-pixel translation preserves coverage. The cache key records the path, transform and clip relative to that translation.

use crate::surfaces::gpu_composition::counters;
use compositor_renderer::{
    AffineTransform, Coverage, CoverageOp, DEFAULT_TOLERANCE, FillRule, IntRect, PathElement, PathRasterizer, Point,
};
use libgfx_rust::path::PathVerb;
use libgfx_rust::{FloatMatrix4x4, FloatPoint, WindingRule};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const CACHE_BUDGET_BYTES: usize = 16 << 20;

counters! {
#[derive(Clone, Copy, Debug)]
pub struct CoverageCounters {
    pub hits: u64,
    /// Hits at another place, which copy the coverage and move it.
    pub moved_hits: u64,
    pub failed_hits: u64,
    pub misses: u64,
    pub refusals: u64,
    pub evictions: u64,
    pub rasterizing: Duration,
    pub made_bytes: u64,
}
}

struct Entry {
    coverage: Result<Rc<Coverage>, CoverageFailure>,
    /// The whole pixels of the translation that the coverage was made for.
    origin: (i32, i32),
    last_use: u64,
    bytes: usize,
}

pub struct PathFill<'a> {
    /// What makes the path in its own space, as bytes: see the module comment.
    pub key: &'a [u8],
    pub transform: AffineTransform,
    pub fill_rule: FillRule,
    pub region: IntRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageFailure {
    Refused,
    /// The caller had no path to give, as for a path with a point behind the viewer.
    NoPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampling {
    /// The area that the edges cut off, which is exact where the winding numbers in a pixel are 0 and one of 1 and -1.
    Area,
    Supersampled,
    /// All or nothing: the pixels whose centers are inside, for a shape drawn without antialiasing.
    Aliased,
}

/// The fills of the paths that make one coverage of `PathCoverages::made_coverage()`, all under the transform and over
/// the pixels of its `PathFill`, so that `Coverage::combine()` can join them.
pub struct Fills<'a> {
    rasterizer: &'a mut PathRasterizer,
    transform: AffineTransform,
    clip: IntRect,
    draw_in_parts: bool,
}

impl Fills<'_> {
    pub fn fill(
        &mut self,
        elements: impl IntoIterator<Item = PathElement>,
        fill_rule: FillRule,
        sampling: Sampling,
    ) -> Result<Coverage, CoverageFailure> {
        if self.draw_in_parts {
            let path: Vec<_> = elements.into_iter().collect();
            return self.fill_in_parts(|| path.iter().copied(), fill_rule, sampling);
        }
        let (transform, clip) = (&self.transform, self.clip);
        let mut coverage = Coverage::new();
        match sampling {
            Sampling::Area => self
                .rasterizer
                .fill(elements, transform, fill_rule, clip, &mut coverage),
            Sampling::Supersampled => {
                self.rasterizer
                    .fill_supersampled(elements, transform, fill_rule, clip, &mut coverage)
            }
            Sampling::Aliased => self
                .rasterizer
                .fill_aliased(elements, transform, fill_rule, clip, &mut coverage),
        }
        .map_err(|_| CoverageFailure::Refused)?;
        Ok(coverage)
    }

    pub(super) fn fill_in_parts<I: IntoIterator<Item = PathElement>>(
        &mut self,
        elements: impl Fn() -> I,
        fill_rule: FillRule,
        sampling: Sampling,
    ) -> Result<Coverage, CoverageFailure> {
        let mut whole = Coverage::new();
        let rasterize = |rasterizer: &mut PathRasterizer, clip, coverage: &mut Coverage| match sampling {
            Sampling::Area => rasterizer.fill(elements(), &self.transform, fill_rule, clip, coverage),
            Sampling::Supersampled => {
                rasterizer.fill_supersampled(elements(), &self.transform, fill_rule, clip, coverage)
            }
            Sampling::Aliased => rasterizer.fill_aliased(elements(), &self.transform, fill_rule, clip, coverage),
        };
        let can_fit = |clip: IntRect| {
            let side = compositor_renderer::MAX_CLIP_SIZE
                / if matches!(sampling, Sampling::Supersampled) {
                    4
                } else {
                    1
                };
            clip.width <= side && clip.height <= side
        };
        if can_fit(self.clip) && rasterize(self.rasterizer, self.clip, &mut whole).is_ok() {
            return Ok(whole);
        }
        let mut left = vec![self.clip];
        let mut parts = Vec::new();
        let overlaps = matches!(sampling, Sampling::Supersampled);
        while let Some(clip) = left.pop() {
            let mut coverage = Coverage::new();
            let filled = if overlaps && PathRasterizer::sampled_winding_part_fits(clip) {
                self.rasterizer
                    .fill_sampled_winding_part(elements(), &self.transform, fill_rule, clip, &mut coverage)
                    .is_ok()
            } else {
                !overlaps
                    && clip != self.clip
                    && can_fit(clip)
                    && rasterize(self.rasterizer, clip, &mut coverage).is_ok()
            };
            if filled {
                if !coverage.is_empty() {
                    parts.push(coverage);
                }
                continue;
            }
            let Some((first, second)) = split_coverage_rect(clip) else {
                return Err(CoverageFailure::Refused);
            };
            left.extend([second, first]);
        }
        whole.assemble_parts(self.clip, &parts);
        Ok(whole)
    }

    pub fn combine(&self, a: &Coverage, b: &Coverage, op: CoverageOp) -> Result<Coverage, CoverageFailure> {
        let mut coverage = Coverage::new();
        // A supersampled fill holds fewer pixels where the clip is very large. Coverages must use the same clip to combine.
        if !coverage.combine(a, b, op) {
            return Err(CoverageFailure::Refused);
        }
        Ok(coverage)
    }
}

fn split_coverage_rect(clip: IntRect) -> Option<(IntRect, IntRect)> {
    if clip.width.max(clip.height) <= 4 {
        return None;
    }
    if clip.width >= clip.height {
        let width = ((clip.width / 2) & !3).max(4);
        Some((
            IntRect::new(clip.x, clip.y, width, clip.height),
            IntRect::new(clip.x + width, clip.y, clip.width - width, clip.height),
        ))
    } else {
        let height = ((clip.height / 2) & !3).max(4);
        Some((
            IntRect::new(clip.x, clip.y, clip.width, height),
            IntRect::new(clip.x, clip.y + height, clip.width, clip.height - height),
        ))
    }
}

pub struct PathCoverages {
    rasterizer: PathRasterizer,
    entries: HashMap<Vec<u8>, Entry>,
    bytes: usize,
    uses: u64,
    key: Vec<u8>,
    pub counters: CoverageCounters,
}

impl Default for PathCoverages {
    fn default() -> Self {
        let mut rasterizer = PathRasterizer::new();
        rasterizer.enable_bounded_winding();
        Self {
            rasterizer,
            entries: HashMap::new(),
            bytes: 0,
            uses: 0,
            key: Vec::new(),
            counters: CoverageCounters::default(),
        }
    }
}

impl PathCoverages {
    /// The coverage of the fill. `elements` gives the path in its own space, or None where there is none, and is only
    /// called where the cache does not hold the coverage.
    pub fn coverage<I: IntoIterator<Item = PathElement>>(
        &mut self,
        fill: &PathFill<'_>,
        elements: impl FnOnce() -> Option<I>,
    ) -> Result<Rc<Coverage>, CoverageFailure> {
        self.sampled_coverage(fill, || Some((elements()?, Sampling::Area)))
    }

    /// The same key must always give the same sampling.
    pub fn sampled_coverage<I: IntoIterator<Item = PathElement>>(
        &mut self,
        fill: &PathFill<'_>,
        path: impl FnOnce() -> Option<(I, Sampling)>,
    ) -> Result<Rc<Coverage>, CoverageFailure> {
        self.sampled_coverage_with_parts(fill, false, path)
    }

    pub(super) fn sampled_coverage_with_parts<I: IntoIterator<Item = PathElement>>(
        &mut self,
        fill: &PathFill<'_>,
        draw_in_parts: bool,
        path: impl FnOnce() -> Option<(I, Sampling)>,
    ) -> Result<Rc<Coverage>, CoverageFailure> {
        let fill_rule = fill.fill_rule;
        self.made_coverage_with_parts(fill, draw_in_parts, |fills| {
            let (elements, sampling) = path().ok_or(CoverageFailure::NoPath)?;
            fills.fill(elements, fill_rule, sampling)
        })
    }

    /// The same key must always make the same coverage.
    pub fn made_coverage(
        &mut self,
        fill: &PathFill<'_>,
        make: impl FnOnce(&mut Fills<'_>) -> Result<Coverage, CoverageFailure>,
    ) -> Result<Rc<Coverage>, CoverageFailure> {
        self.made_coverage_with_parts(fill, false, make)
    }

    pub(super) fn made_coverage_with_parts(
        &mut self,
        fill: &PathFill<'_>,
        draw_in_parts: bool,
        make: impl FnOnce(&mut Fills<'_>) -> Result<Coverage, CoverageFailure>,
    ) -> Result<Rc<Coverage>, CoverageFailure> {
        let transform = fill.transform;
        let whole = |value: f32| {
            let floor = value.floor();
            (floor.abs() < 1e8).then_some(floor as i32)
        };
        let origin = (whole(transform.e).unwrap_or(0), whole(transform.f).unwrap_or(0));
        let fraction = AffineTransform {
            e: transform.e - origin.0 as f32,
            f: transform.f - origin.1 as f32,
            ..transform
        };
        let relative = IntRect::new(
            fill.region.x.wrapping_sub(origin.0),
            fill.region.y.wrapping_sub(origin.1),
            fill.region.width,
            fill.region.height,
        );
        self.key.clear();
        self.key.extend_from_slice(fill.key);
        for value in [fraction.a, fraction.b, fraction.c, fraction.d, fraction.e, fraction.f] {
            self.key.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        self.key.push(fill.fill_rule as u8);
        self.key.push(u8::from(draw_in_parts));
        for value in [relative.x, relative.y, relative.width, relative.height] {
            self.key.extend_from_slice(&value.to_le_bytes());
        }
        self.uses += 1;
        if let Some(entry) = self.entries.get_mut(&self.key) {
            entry.last_use = self.uses;
            self.counters.hits += 1;
            self.counters.failed_hits += u64::from(entry.coverage.is_err());
            let coverage = entry.coverage.clone()?;
            if entry.origin == origin {
                return Ok(coverage);
            }
            self.counters.moved_hits += 1;
            let mut moved = (*coverage).clone();
            moved.set_position(fill.region.x, fill.region.y);
            return Ok(Rc::new(moved));
        }
        self.counters.misses += 1;
        let start = Instant::now();
        let mut fills = Fills {
            rasterizer: &mut self.rasterizer,
            transform: fraction,
            clip: relative,
            draw_in_parts,
        };
        let coverage = make(&mut fills).map(|mut coverage| {
            coverage.set_position(fill.region.x, fill.region.y);
            Rc::new(coverage)
        });
        self.counters.rasterizing += start.elapsed();
        if matches!(coverage, Err(CoverageFailure::Refused)) {
            self.counters.refusals += 1;
        }
        let bytes = coverage.as_ref().map_or(0, |coverage| coverage.memory_bytes()) + self.key.len();
        if coverage.is_ok() {
            self.counters.made_bytes += bytes as u64;
        }
        if bytes <= CACHE_BUDGET_BYTES / 4 {
            self.bytes += bytes;
            self.entries.insert(
                self.key.clone(),
                Entry {
                    coverage: coverage.clone(),
                    origin,
                    last_use: self.uses,
                    bytes,
                },
            );
            if self.bytes > CACHE_BUDGET_BYTES {
                self.evict();
            }
        }
        coverage
    }

    fn evict(&mut self) {
        let mut by_use: Vec<(u64, usize)> = self
            .entries
            .values()
            .map(|entry| (entry.last_use, entry.bytes))
            .collect();
        by_use.sort_unstable();
        let mut freed = 0;
        let mut oldest_kept = 0;
        for (last_use, bytes) in by_use {
            if self.bytes - freed <= CACHE_BUDGET_BYTES / 4 * 3 {
                oldest_kept = last_use;
                break;
            }
            freed += bytes;
            oldest_kept = last_use + 1;
        }
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.last_use >= oldest_kept);
        self.counters.evictions += (before - self.entries.len()) as u64;
        self.bytes = self.entries.values().map(|entry| entry.bytes).sum();
    }

    pub fn usage(&self) -> (usize, usize) {
        (self.entries.len(), self.bytes)
    }

    pub fn take_counters(&mut self) -> CoverageCounters {
        std::mem::take(&mut self.counters)
    }
}

pub fn fill_rule_of(winding_rule: WindingRule) -> FillRule {
    match winding_rule {
        WindingRule::Nonzero => FillRule::NonZero,
        WindingRule::EvenOdd => FillRule::EvenOdd,
    }
}

/// The elements of a path given as its verbs, points and conic weights. A verb without its points ends the path.
pub fn path_elements<'a>(
    verbs: impl IntoIterator<Item = PathVerb> + 'a,
    points: &'a [FloatPoint],
    conic_weights: &'a [f32],
) -> impl Iterator<Item = PathElement> + 'a {
    let point = |p: FloatPoint| Point::new(p.x, p.y);
    let mut next_point = 0;
    let mut next_weight = 0;
    verbs.into_iter().map_while(move |verb| {
        let count = verb.stored_point_count();
        let stored = points.get(next_point..next_point + count)?;
        next_point += count;
        Some(match verb {
            PathVerb::Move => PathElement::MoveTo(point(stored[0])),
            PathVerb::Line => PathElement::LineTo(point(stored[0])),
            PathVerb::Quad => PathElement::QuadTo(point(stored[0]), point(stored[1])),
            PathVerb::Conic => {
                let weight = *conic_weights.get(next_weight)?;
                next_weight += 1;
                PathElement::ConicTo(point(stored[0]), point(stored[1]), weight)
            }
            PathVerb::Cubic => PathElement::CubicTo(point(stored[0]), point(stored[1]), point(stored[2])),
            PathVerb::Close => PathElement::Close,
        })
    })
}

/// The rasterizer only takes affine maps. Curves are flattened first. None where a point is behind the viewer.
pub fn projected_path(
    elements: impl IntoIterator<Item = PathElement>,
    matrix: &libgfx_rust::FloatMatrix4x4,
) -> Option<Vec<PathElement>> {
    let m = matrix.elements.map(|row| row.map(f64::from));
    let project = |point: Point| -> Option<Point> {
        let (x, y) = (f64::from(point.x), f64::from(point.y));
        let w = m[3][0] * x + m[3][1] * y + m[3][3];
        if w.is_nan() || w <= 1e-4 {
            return None;
        }
        let mapped = Point::new(
            ((m[0][0] * x + m[0][1] * y + m[0][3]) / w) as f32,
            ((m[1][0] * x + m[1][1] * y + m[1][3]) / w) as f32,
        );
        (mapped.x.is_finite() && mapped.y.is_finite()).then_some(mapped)
    };
    let mut out = Vec::new();
    let (mut current, mut start) = (Point::default(), Point::default());
    let curve = |points: &[Point], weight: Option<f32>, out: &mut Vec<PathElement>| -> Option<()> {
        let mapped: Vec<Point> = points.iter().map(|point| project(*point)).collect::<Option<_>>()?;
        let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        for point in &mapped {
            (left, right) = (left.min(point.x), right.max(point.x));
            (top, bottom) = (top.min(point.y), bottom.max(point.y));
        }
        let extent = f64::from((right - left).max(bottom - top));
        let lines = (3.1 * extent).sqrt().ceil().clamp(2.0, 256.0) as u32;
        for line in 1..=lines {
            let t = f64::from(line) / f64::from(lines);
            let point = point_on_curve(points, weight, t);
            out.push(PathElement::LineTo(project(point)?));
        }
        Some(())
    };
    for element in elements {
        match element {
            PathElement::MoveTo(point) => {
                out.push(PathElement::MoveTo(project(point)?));
                (current, start) = (point, point);
            }
            PathElement::LineTo(point) => {
                out.push(PathElement::LineTo(project(point)?));
                current = point;
            }
            PathElement::QuadTo(control, end) => {
                curve(&[current, control, end], None, &mut out)?;
                current = end;
            }
            PathElement::ConicTo(control, end, weight) => {
                curve(&[current, control, end], Some(weight), &mut out)?;
                current = end;
            }
            PathElement::CubicTo(first, second, end) => {
                curve(&[current, first, second, end], None, &mut out)?;
                current = end;
            }
            PathElement::Close => {
                out.push(PathElement::Close);
                current = start;
            }
        }
    }
    Some(out)
}

type HomogeneousPoint = [f64; 4];

pub(super) fn path_needs_viewer_clip(matrix: &FloatMatrix4x4, [left, top, right, bottom]: [f32; 4]) -> bool {
    [(left, top), (right, top), (right, bottom), (left, bottom)]
        .into_iter()
        .any(|(x, y)| {
            let w = matrix.map_vector4([x, y, 0.0, 1.0])[3];
            !w.is_finite() || w <= 1e-4
        })
}

/// Clips the closed contours before dividing by w. The viewport includes a pixel around the raster region.
pub(super) fn clipped_projected_path(
    elements: impl IntoIterator<Item = PathElement>,
    matrix: &FloatMatrix4x4,
    region: IntRect,
) -> Option<Vec<PathElement>> {
    let [left, top, right, bottom] = [
        f64::from(region.x) - 1.0,
        f64::from(region.y) - 1.0,
        f64::from(region.x) + f64::from(region.width) + 1.0,
        f64::from(region.y) + f64::from(region.height) + 1.0,
    ];
    let planes = [
        [0.0, 0.0, 1.0, -f64::from(super::canvas_state::NEAREST_W)],
        [1.0, 0.0, -left, 0.0],
        [-1.0, 0.0, right, 0.0],
        [0.0, 1.0, -top, 0.0],
        [0.0, -1.0, bottom, 0.0],
    ];
    let matrix = matrix.elements.map(|row| row.map(f64::from));
    let map = |point: Point, weight: f64| -> Option<HomogeneousPoint> {
        let (x, y) = (f64::from(point.x), f64::from(point.y));
        let axis = |index: usize| (matrix[index][0] * x + matrix[index][1] * y + matrix[index][3]) * weight;
        let point = [axis(0), axis(1), axis(3), weight];
        point.into_iter().all(f64::is_finite).then_some(point)
    };
    let mut start = map(Point::default(), 1.0)?;
    let mut current = start;
    let mut contour = vec![start];
    let mut clipped = Vec::new();
    let mut out = Vec::new();
    for element in elements {
        let end = match element {
            PathElement::MoveTo(point) => {
                clip_projected_contour(&mut contour, &mut clipped, &planes, &mut out);
                start = map(point, 1.0)?;
                contour.push(start);
                current = start;
                continue;
            }
            PathElement::Close => {
                clip_projected_contour(&mut contour, &mut clipped, &planes, &mut out);
                contour.push(start);
                current = start;
                continue;
            }
            PathElement::LineTo(point) => {
                let end = map(point, 1.0)?;
                contour.push(end);
                end
            }
            PathElement::QuadTo(control, point) => {
                let end = map(point, 1.0)?;
                flatten_projected_curve([current, map(control, 1.0)?, end], &planes, 0, &mut contour);
                end
            }
            PathElement::ConicTo(control, point, weight) => {
                let end = map(point, 1.0)?;
                if weight <= 0.0 {
                    contour.push(end);
                } else {
                    flatten_projected_curve(
                        [current, map(control, f64::from(weight))?, end],
                        &planes,
                        0,
                        &mut contour,
                    );
                }
                end
            }
            PathElement::CubicTo(first, second, point) => {
                let end = map(point, 1.0)?;
                flatten_projected_curve(
                    [current, map(first, 1.0)?, map(second, 1.0)?, end],
                    &planes,
                    0,
                    &mut contour,
                );
                end
            }
        };
        current = end;
    }
    clip_projected_contour(&mut contour, &mut clipped, &planes, &mut out);
    Some(out)
}

fn inner_product(a: HomogeneousPoint, b: HomogeneousPoint) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

fn project([x, y, w, _]: HomogeneousPoint) -> [f64; 2] {
    [x / w, y / w]
}

fn clip_projected_contour(
    contour: &mut Vec<HomogeneousPoint>,
    clipped: &mut Vec<HomogeneousPoint>,
    planes: &[HomogeneousPoint; 5],
    out: &mut Vec<PathElement>,
) {
    for &plane in planes {
        if contour.len() < 3 {
            break;
        }
        let mut from = contour[contour.len() - 1];
        let mut from_distance = inner_product(plane, from);
        for &to in contour.iter() {
            let to_distance = inner_product(plane, to);
            if (from_distance >= 0.0) != (to_distance >= 0.0) {
                let fraction = from_distance / (from_distance - to_distance);
                clipped.push(std::array::from_fn(|axis| {
                    from[axis] * (1.0 - fraction) + to[axis] * fraction
                }));
            }
            if to_distance >= 0.0 {
                clipped.push(to);
            }
            from = to;
            from_distance = to_distance;
        }
        std::mem::swap(contour, clipped);
        clipped.clear();
    }
    if contour.len() >= 3 {
        let mut points = contour.iter().copied().map(|point| {
            let [x, y] = project(point);
            Point::new(x as f32, y as f32)
        });
        out.push(PathElement::MoveTo(points.next().expect("the contour has points")));
        out.extend(points.map(PathElement::LineTo));
        out.push(PathElement::Close);
    }
    contour.clear();
}

fn flatten_projected_curve<const N: usize>(
    controls: [HomogeneousPoint; N],
    planes: &[HomogeneousPoint; 5],
    depth: u8,
    contour: &mut Vec<HomogeneousPoint>,
) {
    let outside = planes
        .iter()
        .any(|&plane| controls.iter().all(|&point| inner_product(plane, point) < 0.0));
    let in_front = controls.iter().all(|&point| inner_product(planes[0], point) >= 0.0);
    if outside || depth == 24 || (in_front && projected_curve_is_flat(controls)) {
        contour.push(controls[N - 1]);
        return;
    }
    let mut points = controls;
    let mut left = controls;
    let mut right = controls;
    for i in 1..N {
        for j in 0..N - i {
            points[j] = std::array::from_fn(|axis| (points[j][axis] + points[j + 1][axis]) * 0.5);
        }
        left[i] = points[0];
        right[N - 1 - i] = points[N - 1 - i];
    }
    flatten_projected_curve(left, planes, depth + 1, contour);
    flatten_projected_curve(right, planes, depth + 1, contour);
}

fn projected_curve_is_flat<const N: usize>(controls: [HomogeneousPoint; N]) -> bool {
    let [x, y] = project(controls[0]);
    let [last_x, last_y] = project(controls[N - 1]);
    let (dx, dy) = (last_x - x, last_y - y);
    let length_squared = dx * dx + dy * dy;
    controls[1..N - 1].iter().all(|&control| {
        let [cx, cy] = project(control);
        let (cx, cy) = (cx - x, cy - y);
        let along = if length_squared == 0.0 {
            0.0
        } else {
            ((cx * dx + cy * dy) / length_squared).clamp(0.0, 1.0)
        };
        let (rx, ry) = (cx - along * dx, cy - along * dy);
        rx * rx + ry * ry <= DEFAULT_TOLERANCE * DEFAULT_TOLERANCE
    })
}

fn point_on_curve(points: &[Point], weight: Option<f32>, t: f64) -> Point {
    let p: Vec<(f64, f64)> = points
        .iter()
        .map(|point| (f64::from(point.x), f64::from(point.y)))
        .collect();
    let u = 1.0 - t;
    let (x, y) = match (p.len(), weight) {
        (3, weight) => {
            let w = weight.map_or(1.0, f64::from);
            let (a, b, c) = (u * u, 2.0 * u * t * w, t * t);
            let d = a + b + c;
            (
                (a * p[0].0 + b * p[1].0 + c * p[2].0) / d,
                (a * p[0].1 + b * p[1].1 + c * p[2].1) / d,
            )
        }
        _ => {
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            (
                a * p[0].0 + b * p[1].0 + c * p[2].0 + d * p[3].0,
                a * p[0].1 + b * p[1].1 + c * p[2].1 + d * p[3].1,
            )
        }
    };
    Point::new(x as f32, y as f32)
}

pub fn push_path_key(key: &mut Vec<u8>, verbs: &[PathVerb], points: &[FloatPoint], conic_weights: &[f32]) {
    key.extend_from_slice(&(verbs.len() as u32).to_le_bytes());
    key.extend(verbs.iter().map(|verb| *verb as u8));
    for point in points {
        key.extend_from_slice(&point.x.to_bits().to_le_bytes());
        key.extend_from_slice(&point.y.to_bits().to_le_bytes());
    }
    for weight in conic_weights {
        key.extend_from_slice(&weight.to_bits().to_le_bytes());
    }
}

pub fn push_floats_key(key: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        key.extend_from_slice(&value.to_bits().to_le_bytes());
    }
}
