/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sparse strips of path coverage in device pixels. Signed area approximates coverage where the path winds overlap.

use crate::coverage::{Coverage, TILE_BYTES, TileRun};
use crate::draw::IntRect;
use crate::flatten::{BuildRefusal, DevicePath, LineSink};
use vello_common::fearless_simd::Level;
use vello_common::flatten::{self, FlattenCtx, Line};
use vello_common::geometry::RectU16;
use vello_common::kurbo::{self, Affine, PathEl};
use vello_common::peniko::Fill;
use vello_common::strip::{self, Strip};
use vello_common::tile::{MAX_LINES_PER_PATH, Tile, Tiles};

pub use crate::flatten::DEFAULT_TOLERANCE;

/// The strip generator stores pixel positions as u16 and needs room for one more tile.
pub const MAX_CLIP_SIZE: i32 = 16384;

const SAMPLES_PER_SIDE: i32 = 4;

pub const DEFAULT_MAX_LINES: usize = 1 << 18;

/// The strip generator adds the winding of each such line to a 16-bit sum per row, once per line and row.
pub const MAX_LINES_LEFT_OF_CLIP_PER_ROW: u32 = i16::MAX as u32;

/// The estimate caps the storage for tiles before the strip generator makes them. A fill that reaches more covers no pixel.
pub const MAX_TILES: u64 = 1 << 24;

/// The most bytes that each scratch buffer of the rasterizer keeps from one fill for the next. A buffer that a larger
/// fill made larger is given back when the fill ends, so that one very large fill does not keep its memory for as long
/// as the rasterizer lives.
const MOST_RETAINED_SCRATCH_BYTES: usize = 4 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Before the first move, the path is at (0, 0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathElement {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    /// A weight of 0 or less gives the straight line to the end point.
    ConicTo(Point, Point, f32),
    CubicTo(Point, Point, Point),
    Close,
}

/// This is the layout of the Gfx affine transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineTransform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl AffineTransform {
    pub const IDENTITY: Self = Self::translation(0.0, 0.0);

    pub const fn translation(x: f32, y: f32) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: x,
            f: y,
        }
    }
}

impl Default for AffineTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    /// A point is inside if the path winds around it at least once, in either direction.
    #[default]
    NonZero,
    /// A point is inside if the path crosses a ray from it an odd number of times.
    EvenOdd,
}

/// Why `PathRasterizer::fill()` did not compute a coverage. The caller can draw the path in another way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRefusal {
    /// After flattening and after dropping the lines that cannot change a pixel of the clip rect, the path has more
    /// lines than the limit of `PathRasterizer::set_max_lines()`. The flattening stops once the lines are more than the
    /// limit, so `lines` can be less than all the lines of the path. One curve alone that needs more lines than the
    /// limit also refuses the fill.
    TooManyLines {
        lines: usize,
        limit: usize,
    },
    TooManyTiles,
}

/// Computes the coverage of filled paths. It keeps its memory between fills, so once its buffers are large enough,
/// a fill allocates nothing.
#[derive(Debug)]
pub struct PathRasterizer {
    level: Level,
    path: DevicePath,
    lines: Vec<Line>,
    flatten_context: FlattenCtx,
    tiles: Tiles,
    max_lines: usize,
    bounded_winding: bool,
    /// For each row of tiles, the change in the number of lines left of the clip rect that reach it.
    line_count_changes: Vec<i32>,
    samples: Coverage,
    edges: Vec<CenterEdge>,
    active: Vec<usize>,
    crossings: Vec<(f64, i32)>,
    row_values: Vec<u8>,
    /// For each row of pixels of a row of strips, the covered pixels, as first and last.
    spans: [Vec<(usize, usize)>; 4],
    reached: Vec<(usize, usize)>,
    full: Vec<(usize, usize)>,
    runs: Vec<TileRun>,
}

/// The edge stores its x at the top, its change in x per pixel down, and +1 for an edge that goes down, -1 for one that goes up.
#[derive(Clone, Copy, Debug)]
struct CenterEdge {
    top: f64,
    bottom: f64,
    x: f64,
    slope: f64,
    direction: i32,
}

struct WindingGrid {
    width: usize,
    height: usize,
    samples: usize,
    deltas: Vec<i64>,
}

impl WindingGrid {
    const MAX_SAMPLES: usize = 1 << 20;

    fn new(clip: IntRect, samples: usize) -> Option<Self> {
        let (width, height) = (clip.width as usize * samples, clip.height as usize * samples);
        let count = width.checked_mul(height)?;
        if count > Self::MAX_SAMPLES {
            return None;
        }
        let mut deltas = Vec::new();
        deltas.try_reserve_exact(count).ok()?;
        deltas.resize(count, 0);
        Some(Self {
            width,
            height,
            samples,
            deltas,
        })
    }

    fn add_path(&mut self, elements: &[PathEl]) {
        let mut start = kurbo::Point::ZERO;
        for &element in elements {
            match element {
                PathEl::MoveTo(point) => start = point,
                PathEl::LineTo(point) => {
                    self.add_edge(start, point);
                    start = point;
                }
                _ => unreachable!("the device path holds lines"),
            }
        }
    }

    fn add_edge(&mut self, from: kurbo::Point, to: kurbo::Point) {
        if from.y == to.y {
            return;
        }
        let (top, bottom, direction) = if from.y < to.y { (from, to, 1) } else { (to, from, -1) };
        let scale = self.samples as f64;
        // Each crossing changes the winding of the sample centers strictly to its right.
        let after = |coordinate: f64| ((coordinate * scale - 0.5).floor() + 1.0) as usize;
        let (first, end) = (after(top.y).min(self.height), after(bottom.y).min(self.height));
        let slope = (bottom.x - top.x) / (bottom.y - top.y);
        for row in first..end {
            let y = (row as f64 + 0.5) / scale;
            let x = after(top.x + (y - top.y) * slope);
            if x < self.width {
                self.deltas[row * self.width + x] += direction;
            }
        }
    }

    fn write_coverage(self, rule: FillRule, out: &mut Coverage) {
        let (width, height) = (self.width / self.samples, self.height / self.samples);
        let rows_per_strip = usize::from(Tile::HEIGHT);
        let tiles = width.div_ceil(rows_per_strip);
        let mut counts = vec![0u16; width];
        let mut values = vec![0; tiles * TILE_BYTES];
        let sample_count = (self.samples * self.samples) as u16;
        for y in 0..height {
            counts.fill(0);
            let first = y * self.samples * self.width;
            let end = first + self.samples * self.width;
            for row in self.deltas[first..end].chunks_exact(self.width) {
                let mut winding = 0;
                for (delta, count) in row.chunks_exact(self.samples).zip(&mut counts) {
                    for &step in delta {
                        winding += step;
                        let inside = match rule {
                            FillRule::NonZero => winding != 0,
                            FillRule::EvenOdd => winding & 1 != 0,
                        };
                        *count += u16::from(inside);
                    }
                }
            }
            let row = y % rows_per_strip;
            for (x, count) in counts.iter().copied().enumerate() {
                values[x * rows_per_strip + row] = ((count * 255 + sample_count / 2) / sample_count) as u8;
            }
            if row + 1 == rows_per_strip || y + 1 == height {
                out.push_row_of_strips(y / rows_per_strip, 0..tiles, &values);
                values.fill(0);
            }
        }
        out.push_sentinel(height);
    }
}

impl Default for PathRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl PathRasterizer {
    pub fn new() -> Self {
        let level = Level::new();
        Self {
            level,
            path: DevicePath::default(),
            lines: Vec::new(),
            flatten_context: FlattenCtx::default(),
            tiles: Tiles::new(level, 0, 0),
            max_lines: DEFAULT_MAX_LINES,
            bounded_winding: false,
            line_count_changes: Vec::new(),
            samples: Coverage::new(),
            edges: Vec::new(),
            active: Vec::new(),
            crossings: Vec::new(),
            row_values: Vec::new(),
            spans: Default::default(),
            reached: Vec::new(),
            full: Vec::new(),
            runs: Vec::new(),
        }
    }

    /// Sets the largest distance in pixels between a curve and the chords of the lines that replace it, see `DEFAULT_TOLERANCE`.
    pub fn set_tolerance(&mut self, tolerance: f64) {
        self.path.tolerance = if tolerance.is_nan() {
            DEFAULT_TOLERANCE
        } else {
            tolerance.max(0.001)
        };
    }

    /// Sets the most lines that a path can have after flattening and after dropping the lines that cannot change a
    /// pixel of the clip rect. The time of a fill grows with the number of lines and with their lengths in tiles.
    pub fn set_max_lines(&mut self, lines: usize) {
        self.max_lines = lines.clamp(1, MAX_LINES_PER_PATH as usize);
    }

    pub fn enable_bounded_winding(&mut self) {
        self.bounded_winding = true;
    }

    /// Writes the coverage of the path in the pixels of the clip rect into `out`. Open subpaths close with a line, as
    /// fills do. A path or transform with a value that is not finite draws nothing, as do lines that reach more than
    /// `MAX_TILES` tiles. A clip rect is cut to at most `MAX_CLIP_SIZE` pixels on each side.
    ///
    /// The fill is refused if its lines or tiles exceed the limit.
    pub fn fill(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
    ) -> Result<(), FillRefusal> {
        let result = self.fill_in_strips(path, transform, fill_rule, clip, out, SAMPLES_PER_SIDE as usize);
        self.give_back_scratch_memory();
        result
    }

    const PART_SAMPLES_PER_SIDE: usize = 16;

    pub fn sampled_winding_part_fits(clip: IntRect) -> bool {
        let count = u64::from(clip.width.max(0) as u32) * u64::from(clip.height.max(0) as u32);
        count <= (WindingGrid::MAX_SAMPLES / Self::PART_SAMPLES_PER_SIDE.pow(2)) as u64
    }

    /// Winding at the sample centers gives the coverage of overlapping edges in a part.
    pub fn fill_sampled_winding_part(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
    ) -> Result<(), FillRefusal> {
        out.reset(clip);
        if clip.width <= 0 || clip.height <= 0 {
            return Ok(());
        }
        if !Self::sampled_winding_part_fits(clip) {
            return Err(FillRefusal::TooManyTiles);
        }
        let samples = Self::PART_SAMPLES_PER_SIDE;
        let result = self
            .build_path(path, transform, fill_rule, clip, out, samples)
            .and_then(|pending| {
                if pending && !self.finish_bounded_winding(clip, samples, fill_rule, out) {
                    return Err(FillRefusal::TooManyTiles);
                }
                Ok(())
            });
        self.give_back_scratch_memory();
        result
    }

    fn fill_in_strips(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
        samples: usize,
    ) -> Result<(), FillRefusal> {
        let clip = IntRect {
            width: clip.width.min(MAX_CLIP_SIZE),
            height: clip.height.min(MAX_CLIP_SIZE),
            ..clip
        };
        out.reset(clip);
        if clip.width <= 0 || clip.height <= 0 || !self.build_path(path, transform, fill_rule, clip, out, samples)? {
            return Ok(());
        }
        let (width, height) = (clip.width as u16, clip.height as u16);
        flatten::fill(
            self.level,
            self.path.elements.iter().copied(),
            Affine::IDENTITY,
            &mut self.lines,
            &mut self.flatten_context,
            RectU16::new(0, 0, width, height),
        );
        let too_many_lines = self.lines.len() > self.max_lines;
        let too_many_tiles = self.reaches_too_many_tiles(width, height);
        if (too_many_lines || too_many_tiles) && self.finish_bounded_winding(clip, samples, fill_rule, out) {
            return Ok(());
        }
        if too_many_lines {
            return Err(FillRefusal::TooManyLines {
                lines: self.lines.len(),
                limit: self.max_lines,
            });
        }
        if too_many_tiles {
            return Err(FillRefusal::TooManyTiles);
        }
        if !self.left_winding_fits(height) {
            self.fill_flattened_by_pixel_centers(width as usize, height as usize, fill_rule, out);
            return Ok(());
        }
        self.tiles
            .make_tiles_analytic_aa(self.level, &self.lines, width, height);
        self.tiles.sort_tiles();
        let fill = match fill_rule {
            FillRule::NonZero => Fill::NonZero,
            FillRule::EvenOdd => Fill::EvenOdd,
        };
        strip::render(
            self.level,
            &self.tiles,
            &mut out.strips,
            &mut out.alphas,
            fill,
            None,
            &self.lines,
        );
        Ok(())
    }

    /// The mean of 4 by 4 samples reduces error on overlaps. The clip rect is cut to `MAX_CLIP_SIZE / 4` pixels on each side.
    pub fn fill_supersampled(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
    ) -> Result<(), FillRefusal> {
        let n = SAMPLES_PER_SIDE;
        let clip = IntRect {
            width: clip.width.min(MAX_CLIP_SIZE / n),
            height: clip.height.min(MAX_CLIP_SIZE / n),
            ..clip
        };
        let (Some(x), Some(y)) = (clip.x.checked_mul(n), clip.y.checked_mul(n)) else {
            return self.fill(path, transform, fill_rule, clip, out);
        };
        let scale = n as f32;
        let scaled = AffineTransform {
            a: transform.a * scale,
            b: transform.b * scale,
            c: transform.c * scale,
            d: transform.d * scale,
            e: transform.e * scale,
            f: transform.f * scale,
        };
        let sample_clip = IntRect {
            x,
            y,
            width: clip.width.max(0) * n,
            height: clip.height.max(0) * n,
        };
        let mut samples = std::mem::take(&mut self.samples);
        let result = self.fill_in_strips(path, &scaled, fill_rule, sample_clip, &mut samples, 1);
        self.give_back_scratch_memory();
        out.reset(clip);
        if result.is_ok() {
            out.take_means_of_samples(&samples);
        }
        let samples_bytes = samples.strips.capacity() * size_of::<Strip>() + samples.alphas.capacity();
        if samples_bytes <= MOST_RETAINED_SCRATCH_BYTES {
            self.samples = samples;
        }
        result
    }

    /// As `fill()`, without antialiasing: a pixel has a coverage of 255 where its center is inside the path, and of 0
    /// elsewhere, as a fill without antialiasing is drawn for `shape-rendering: crispEdges`. A center that lies exactly
    /// on an edge is inside at an edge on the right or the bottom of the shape, and outside at an edge on its left or
    /// top, as for `Draw::FillRect` without antialiasing. The curves become lines as for `fill()`. The fill is refused
    /// for too many lines or tiles.
    pub fn fill_aliased(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
    ) -> Result<(), FillRefusal> {
        let result = self.fill_by_pixel_centers(path, transform, fill_rule, clip, out);
        self.give_back_scratch_memory();
        result
    }

    fn fill_by_pixel_centers(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
    ) -> Result<(), FillRefusal> {
        let clip = IntRect {
            width: clip.width.min(MAX_CLIP_SIZE),
            height: clip.height.min(MAX_CLIP_SIZE),
            ..clip
        };
        out.reset(clip);
        if clip.width <= 0 || clip.height <= 0 || !self.build_path(path, transform, fill_rule, clip, out, 1)? {
            return Ok(());
        }
        let (width, height) = (clip.width as usize, clip.height as usize);
        flatten::fill(
            self.level,
            self.path.elements.iter().copied(),
            Affine::IDENTITY,
            &mut self.lines,
            &mut self.flatten_context,
            RectU16::new(0, 0, width as u16, height as u16),
        );
        let too_many_lines = self.lines.len() > self.max_lines;
        let too_many_tiles = self.reaches_too_many_tiles(width as u16, height as u16);
        if (too_many_lines || too_many_tiles) && self.finish_bounded_winding(clip, 1, fill_rule, out) {
            return Ok(());
        }
        if too_many_lines {
            return Err(FillRefusal::TooManyLines {
                lines: self.lines.len(),
                limit: self.max_lines,
            });
        }
        if too_many_tiles {
            return Err(FillRefusal::TooManyTiles);
        }
        self.fill_flattened_by_pixel_centers(width, height, fill_rule, out);
        Ok(())
    }

    fn fill_flattened_by_pixel_centers(
        &mut self,
        width: usize,
        height: usize,
        fill_rule: FillRule,
        out: &mut Coverage,
    ) {
        self.edges.clear();
        for line in &self.lines {
            let (p0, p1) = (line.p0, line.p1);
            if p0.y == p1.y {
                continue;
            }
            let (top, bottom, direction) = if p0.y < p1.y { (p0, p1, 1) } else { (p1, p0, -1) };
            let (x0, y0, x1, y1) = (
                f64::from(top.x),
                f64::from(top.y),
                f64::from(bottom.x),
                f64::from(bottom.y),
            );
            self.edges.push(CenterEdge {
                top: y0,
                bottom: y1,
                x: x0,
                slope: (x1 - x0) / (y1 - y0),
                direction,
            });
        }
        self.edges.sort_by(|a, b| a.top.total_cmp(&b.top));
        let row_height = usize::from(Tile::HEIGHT);
        let tiles = width.div_ceil(row_height);
        let stride = tiles * row_height;
        self.row_values.clear();
        self.row_values.resize(stride * row_height, 0);
        self.active.clear();
        let mut next = 0;
        let inside = |winding: i32| match fill_rule {
            FillRule::NonZero => winding != 0,
            FillRule::EvenOdd => winding & 1 != 0,
        };
        for strip_row in 0..height.div_ceil(row_height) {
            let rows = row_height.min(height - strip_row * row_height);
            for row in 0..rows {
                // The centers of the pixels of the row: an edge counts for them if top < y <= bottom.
                let y = (strip_row * row_height + row) as f64 + 0.5;
                while next < self.edges.len() && self.edges[next].top < y {
                    self.active.push(next);
                    next += 1;
                }
                let edges = &self.edges;
                self.active.retain(|&index| edges[index].bottom >= y);
                self.crossings.clear();
                self.crossings.extend(self.active.iter().map(|&index| {
                    let edge = &edges[index];
                    (edge.x + (y - edge.top) * edge.slope, edge.direction)
                }));
                self.crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
                let pixels = &mut self.row_values[row * stride..(row + 1) * stride];
                let spans = &mut self.spans[row];
                spans.clear();
                let mut fill = |from: f64, to: f64| {
                    // The pixels whose centers p + 0.5 lie in (from, to].
                    let first = if from.is_finite() {
                        (from - 0.5).floor() + 1.0
                    } else {
                        0.0
                    };
                    let last = (to - 0.5).floor().min(width as f64 - 1.0);
                    let first = first.max(0.0);
                    if last < first {
                        return;
                    }
                    let (first, last) = (first as usize, last as usize);
                    pixels[first..=last].fill(255);
                    match spans.last_mut() {
                        Some(span) if first <= span.1 + 1 => span.1 = span.1.max(last),
                        _ => spans.push((first, last)),
                    }
                };
                let mut winding = 0;
                let mut start = f64::NEG_INFINITY;
                for &(x, direction) in &self.crossings {
                    if inside(winding) {
                        fill(start, x);
                    }
                    winding += direction;
                    start = x;
                }
                // Lines wholly right of the clip rect were dropped, so the winding there need not come back to 0.
                if inside(winding) {
                    fill(start, f64::INFINITY);
                }
            }
            self.push_runs_of_spans(strip_row, rows, stride, out);
        }
        out.push_sentinel(height);
    }

    /// Writes the strips of one row from its spans and clears the bytes in `row_values`.
    fn push_runs_of_spans(&mut self, strip_row: usize, rows: usize, stride: usize, out: &mut Coverage) {
        let row_height = usize::from(Tile::HEIGHT);
        self.reached.clear();
        for spans in &self.spans[..rows] {
            self.reached.extend(
                spans
                    .iter()
                    .map(|&(first, last)| (first / row_height, last / row_height + 1)),
            );
        }
        if self.reached.is_empty() {
            return;
        }
        self.reached.sort_unstable();
        let mut merged = 0;
        for index in 1..self.reached.len() {
            let (start, end) = self.reached[index];
            if start <= self.reached[merged].1 {
                self.reached[merged].1 = self.reached[merged].1.max(end);
            } else {
                merged += 1;
                self.reached[merged] = (start, end);
            }
        }
        self.reached.truncate(merged + 1);
        // The tiles that every row covers wholly: none in a row of strips with fewer rows of pixels.
        self.full.clear();
        if rows == row_height {
            let whole = |&(first, last): &(usize, usize)| (first.div_ceil(row_height), (last + 1) / row_height);
            self.full
                .extend(self.spans[0].iter().map(whole).filter(|(start, end)| start < end));
            for spans in &self.spans[1..rows] {
                let (mut kept, mut index) = (Vec::new(), 0);
                for (start, end) in spans.iter().map(whole).filter(|(start, end)| start < end) {
                    while index < self.full.len() && self.full[index].1 <= start {
                        index += 1;
                    }
                    let mut other = index;
                    while other < self.full.len() && self.full[other].0 < end {
                        let (low, high) = (self.full[other].0.max(start), self.full[other].1.min(end));
                        if low < high {
                            kept.push((low, high));
                        }
                        other += 1;
                    }
                }
                self.full = kept;
            }
        }
        self.runs.clear();
        let mut full = self.full.iter().peekable();
        for &(start, end) in &self.reached {
            let mut tile = start;
            while let Some(&(full_start, full_end)) = full.next_if(|(full_start, _)| *full_start < end) {
                self.runs.extend((tile..full_start).map(TileRun::Partial));
                self.runs.push(TileRun::Full(full_start, full_end));
                tile = full_end;
            }
            self.runs.extend((tile..end).map(TileRun::Partial));
        }
        let values = &self.row_values;
        out.push_row_of_runs(strip_row, &self.runs, |tile| {
            // From rows of pixels to the order of the alphas of strips, by column.
            let mut bytes = [0u8; TILE_BYTES];
            for (index, byte) in bytes.iter_mut().enumerate() {
                let (column, row) = (index / row_height, index % row_height);
                *byte = values[row * stride + tile * row_height + column];
            }
            bytes
        });
        let (first, end) = (self.reached[0].0, self.reached[self.reached.len() - 1].1);
        for row in 0..rows {
            self.row_values[row * stride + first * row_height..row * stride + end * row_height].fill(0);
        }
    }

    /// A false result leaves the output ready to use.
    fn build_path(
        &mut self,
        path: impl IntoIterator<Item = PathElement>,
        transform: &AffineTransform,
        fill_rule: FillRule,
        clip: IntRect,
        out: &mut Coverage,
        samples: usize,
    ) -> Result<bool, FillRefusal> {
        let mut grid = None;
        let mut sink = |elements: &[PathEl]| {
            if grid.is_none() {
                grid = WindingGrid::new(clip, samples);
            }
            grid.as_mut().is_some_and(|grid: &mut WindingGrid| {
                grid.add_path(elements);
                true
            })
        };
        let take_grid = self.bounded_winding
            && clip.width as u64 * clip.height as u64 * (samples * samples) as u64 <= WindingGrid::MAX_SAMPLES as u64;
        let sink = take_grid.then_some(&mut sink as &mut LineSink<'_>);
        match self.path.build(path, transform, clip, self.max_lines, sink) {
            Ok(false) => Ok(true),
            Ok(true) => {
                if let Some(grid) = grid {
                    grid.write_coverage(fill_rule, out);
                }
                Ok(false)
            }
            Err(BuildRefusal::NotFinite) => Ok(false),
            Err(BuildRefusal::TooManyLines) => Err(FillRefusal::TooManyLines {
                lines: self.max_lines + 1,
                limit: self.max_lines,
            }),
        }
    }

    fn finish_bounded_winding(&self, clip: IntRect, samples: usize, rule: FillRule, out: &mut Coverage) -> bool {
        if !self.bounded_winding {
            return false;
        }
        let Some(mut grid) = WindingGrid::new(clip, samples) else {
            return false;
        };
        grid.add_path(&self.path.elements);
        grid.write_coverage(rule, out);
        true
    }

    /// Whether the lines reach more than `MAX_TILES` tiles, see `tile_count_estimate()`.
    fn reaches_too_many_tiles(&self, width: u16, height: u16) -> bool {
        let tiles = tile_count_estimate(&self.lines, width, height);
        tiles > MAX_TILES
    }

    fn give_back_scratch_memory(&mut self) {
        self.path.give_back_memory();
        if self.tiles.len() as usize * size_of::<Tile>() > MOST_RETAINED_SCRATCH_BYTES {
            self.tiles = Tiles::new(self.level, 0, 0);
        }
        give_back(&mut self.lines);
        give_back(&mut self.line_count_changes);
        give_back(&mut self.edges);
        give_back(&mut self.active);
        give_back(&mut self.crossings);
        give_back(&mut self.row_values);
        for spans in &mut self.spans {
            give_back(spans);
        }
        give_back(&mut self.reached);
        give_back(&mut self.full);
        give_back(&mut self.runs);
    }

    /// Whether the lines left of the clip fit the 16-bit winding sum of each tile row.
    fn left_winding_fits(&mut self, height: u16) -> bool {
        let rows = usize::from(height.div_ceil(Tile::HEIGHT));
        let changes = &mut self.line_count_changes;
        changes.clear();
        changes.resize(rows + 1, 0);
        let tile_height = f32::from(Tile::HEIGHT);
        let mut any = false;
        for line in &self.lines {
            if line.p0.x.min(line.p1.x) >= 0.0 {
                continue;
            }
            let first = ((line.p0.y.min(line.p1.y) / tile_height).floor() as usize).min(rows);
            let end = ((line.p0.y.max(line.p1.y) / tile_height).ceil() as usize).min(rows);
            if first < end {
                changes[first] += 1;
                changes[end] -= 1;
                any = true;
            }
        }
        if !any {
            return true;
        }
        let mut lines = 0;
        for change in &changes[..rows] {
            lines += change;
            if lines > MAX_LINES_LEFT_OF_CLIP_PER_ROW as i32 {
                return false;
            }
        }
        true
    }
}

pub(crate) fn give_back<T>(buffer: &mut Vec<T>) {
    let most = MOST_RETAINED_SCRATCH_BYTES / size_of::<T>().max(1);
    if buffer.capacity() > most {
        buffer.clear();
        buffer.shrink_to(most);
    }
}

/// A line makes at most one tile per column crossed and one more per row. The estimate counts two more per row.
fn tile_count_estimate(lines: &[Line], width: u16, height: u16) -> u64 {
    let (tile_width, tile_height) = (f32::from(Tile::WIDTH), f32::from(Tile::HEIGHT));
    let columns = f32::from(width.div_ceil(Tile::WIDTH));
    let rows = f32::from(height.div_ceil(Tile::HEIGHT));
    lines
        .iter()
        .map(|line| {
            let (left, right) = (
                line.p0.x.min(line.p1.x) / tile_width,
                line.p0.x.max(line.p1.x) / tile_width,
            );
            let (top, bottom) = (
                line.p0.y.min(line.p1.y) / tile_height,
                line.p0.y.max(line.p1.y) / tile_height,
            );
            if left > columns || right < 0.0 {
                return 0;
            }
            let crossed_rows = (bottom.ceil().min(rows) - top.floor().max(0.0)).max(0.0) as u64;
            let crossed_columns = (right.floor().min(columns) - left.floor().max(0.0)).max(0.0) as u64 + 1;
            if crossed_rows == 0 {
                return 0;
            }
            2 * crossed_rows + crossed_columns
        })
        .sum()
}
