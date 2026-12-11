/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::draw::IntRect;
use vello_common::strip::Strip;
use vello_common::tile::Tile;

/// The height of a row of strips in pixels, and the number of alpha bytes per column of pixels.
const ROW_HEIGHT: u16 = Tile::HEIGHT;
pub(crate) const TILE_BYTES: usize = (ROW_HEIGHT * ROW_HEIGHT) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageOp {
    /// max(a, b): the union, as for a shape grown by the outline of a stroke.
    Union,
    /// max(0, a - b): what lies in a and not in b, as for a shape shrunk by the outline of a stroke.
    Difference,
}

/// A rect at most 4 pixels high in one strip row, relative to the top-left corner of the clip rect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverageQuad {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// `None` if all pixels are fully covered. Otherwise the coverage of pixel (x + i, y + j) is
    /// `alphas()[(column + i) * 4 + j]`.
    pub alpha_column: Option<u32>,
}

/// The alphas hold one byte per pixel in columns of 4 pixels, from top to bottom. The next strip's fill-gap flag marks full
/// coverage between the strips. The last strip only marks the end.
#[derive(Clone, Debug, Default)]
pub struct Coverage {
    clip: IntRect,
    pub(crate) strips: Vec<Strip>,
    pub(crate) alphas: Vec<u8>,
}

impl Coverage {
    pub fn new() -> Self {
        Self::default()
    }

    /// The clip rect of the fill. All positions are relative to its top-left corner.
    pub fn clip(&self) -> IntRect {
        self.clip
    }

    pub fn alphas(&self) -> &[u8] {
        &self.alphas
    }

    /// Remaps the partial coverages. The table keeps zero and full coverage.
    pub fn apply_alpha_table(&mut self, table: &[u8; 256]) {
        for alpha in &mut self.alphas {
            *alpha = table[usize::from(*alpha)];
        }
    }

    pub fn is_empty(&self) -> bool {
        self.quads().next().is_none()
    }

    pub fn set_position(&mut self, x: i32, y: i32) {
        self.clip.x = x;
        self.clip.y = y;
    }

    pub fn memory_bytes(&self) -> usize {
        self.strips.len() * size_of::<Strip>() + self.alphas.len()
    }

    /// The rects to draw, in the order of the strips. They do not overlap.
    pub fn quads(&self) -> impl Iterator<Item = CoverageQuad> + '_ {
        let width = self.clip.width.max(0) as u16;
        let height = self.clip.height.max(0) as u16;
        self.strips.windows(2).flat_map(move |pair| {
            let (strip, next) = (pair[0], pair[1]);
            let rows = height.saturating_sub(strip.y).min(ROW_HEIGHT);
            let end = strip.x.saturating_add(strip.width_to(&next));
            let mut quads = [None, None];
            if rows > 0 {
                let alpha_end = end.min(width);
                if strip.x < alpha_end {
                    quads[0] = Some(CoverageQuad {
                        x: strip.x,
                        y: strip.y,
                        width: alpha_end - strip.x,
                        height: rows,
                        alpha_column: Some(strip.alpha_idx() / u32::from(ROW_HEIGHT)),
                    });
                }
                let fill_end = next.x.min(width);
                if next.fill_gap() && next.y == strip.y && end < fill_end {
                    quads[1] = Some(CoverageQuad {
                        x: end,
                        y: strip.y,
                        width: fill_end - end,
                        height: rows,
                        alpha_column: None,
                    });
                }
            }
            quads.into_iter().flatten()
        })
    }

    /// The rect of the quad in target pixels, or None where it does not fit i32.
    pub(crate) fn target_rect(&self, quad: &CoverageQuad) -> Option<IntRect> {
        let x = i32::try_from(i64::from(self.clip.x) + i64::from(quad.x)).ok()?;
        let y = i32::try_from(i64::from(self.clip.y) + i64::from(quad.y)).ok()?;
        Some(IntRect::new(x, y, i32::from(quad.width), i32::from(quad.height)))
    }

    pub(crate) fn alpha_bytes(&self, keep: impl Fn(IntRect) -> bool) -> usize {
        self.quads()
            .filter(|quad| quad.alpha_column.is_some() && self.target_rect(quad).is_some_and(&keep))
            .map(|quad| usize::from(quad.width) * 4)
            .sum()
    }

    pub(crate) fn alpha_bytes_in(&self, region: crate::geometry::Edges) -> usize {
        self.quads()
            .filter(|quad| quad.alpha_column.is_some())
            .filter_map(|quad| self.target_rect(&quad))
            .filter_map(|rect| crate::geometry::intersect(crate::geometry::edges_of(rect), region))
            .map(|[left, _, right, _]| (right - left) as usize * 4)
            .sum()
    }

    /// Each 4 by 4 block of `samples` gives one pixel by its mean.
    pub(crate) fn take_means_of_samples(&mut self, samples: &Coverage) {
        self.strips.clear();
        self.alphas.clear();
        let width = self.clip.width.max(0) as usize;
        let height = self.clip.height.max(0) as usize;
        let row_height = usize::from(ROW_HEIGHT);
        let tiles = width.div_ceil(row_height);
        let stride = tiles * row_height;
        let mut sums = vec![0u16; stride * row_height];
        let mut values = vec![0u8; stride * row_height];
        let mut quads = samples.quads().peekable();
        for strip_row in 0..height.div_ceil(row_height) {
            sums.fill(0);
            let end_of_samples = (strip_row + 1) * row_height * row_height;
            while let Some(quad) = quads.next_if(|quad| usize::from(quad.y) < end_of_samples) {
                let row = usize::from(quad.y) / row_height % row_height;
                let sums = &mut sums[row * stride..(row + 1) * stride];
                for i in 0..usize::from(quad.width) {
                    let x = usize::from(quad.x) + i;
                    let Some(sum) = sums.get_mut(x / row_height) else {
                        continue;
                    };
                    match quad.alpha_column {
                        None => *sum += 255 * quad.height,
                        Some(column) => {
                            let start = (column as usize + i) * row_height;
                            let alphas = samples.alphas.get(start..start + usize::from(quad.height));
                            *sum += alphas.map_or(0, |alphas| alphas.iter().map(|alpha| u16::from(*alpha)).sum());
                        }
                    }
                }
            }
            for (index, value) in values.iter_mut().enumerate() {
                let (x, row) = (index / row_height, index % row_height);
                *value = ((sums[row * stride + x] + 8) / 16) as u8;
            }
            self.push_row_of_strips(strip_row, 0..tiles, &values);
        }
        self.push_sentinel(height);
    }

    pub fn mask_product<'a>(
        clip: IntRect,
        paths: impl IntoIterator<Item = (&'a Coverage, crate::ClipMode)>,
    ) -> Option<Self> {
        use crate::ClipMode;
        use crate::geometry::intersect;

        let (width, height) = (usize::try_from(clip.width).ok()?, usize::try_from(clip.height).ok()?);
        let size = width.checked_mul(height)?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(size).ok()?;
        pixels.resize(size, 255u8);
        let mut factor = Vec::new();
        factor.try_reserve_exact(size).ok()?;
        factor.resize(size, 0u8);
        let edges_of = |rect: IntRect| {
            let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(i64::from);
            [x, y, x + width, y + height]
        };
        let edges = edges_of(clip);
        for (path, mode) in paths {
            let outside = if mode == ClipMode::Intersect { 0 } else { 255 };
            factor.fill(outside);
            for quad in path.quads() {
                let Some(rect) = path.target_rect(&quad) else {
                    continue;
                };
                let Some([left, top, right, bottom]) = intersect(edges, edges_of(rect)) else {
                    continue;
                };
                for y in top..bottom {
                    let row = (y - edges[1]) as usize * width;
                    let first = row + (left - edges[0]) as usize;
                    let end = row + (right - edges[0]) as usize;
                    if let Some(column) = quad.alpha_column {
                        for (x, pixel) in (left..right).zip(&mut factor[first..end]) {
                            let column = column as usize + (x - i64::from(rect.x)) as usize;
                            let sample = path.alphas[column * 4 + (y - i64::from(rect.y)) as usize];
                            *pixel = if mode == ClipMode::Intersect {
                                sample
                            } else {
                                255 - sample
                            };
                        }
                    } else {
                        factor[first..end].fill(255 - outside);
                    }
                }
            }
            for (pixel, &alpha) in pixels.iter_mut().zip(&factor) {
                *pixel = ((u16::from(*pixel) * u16::from(alpha) + 127) / 255) as u8;
            }
        }
        Some(Self::from_alpha(clip, &pixels))
    }

    /// Builds coverage from one byte per pixel in row order.
    pub fn from_alpha(clip: IntRect, pixels: &[u8]) -> Self {
        let (width, height) = (clip.width as usize, clip.height as usize);
        let mut out = Self::new();
        out.reset(clip);
        let rows = usize::from(ROW_HEIGHT);
        let tiles = width.div_ceil(rows);
        for strip in 0..height.div_ceil(rows) {
            out.push_row_of_tiles(strip, 0..tiles, |tile| {
                let mut values = [0; TILE_BYTES];
                for y in 0..rows.min(height - strip * rows) {
                    for x in 0..rows.min(width - tile * rows) {
                        values[x * rows + y] = pixels[(strip * rows + y) * width + tile * rows + x];
                    }
                }
                values
            });
        }
        out.push_sentinel(height);
        out
    }

    pub fn from_resampled_masks(
        atlas: &crate::Atlas,
        masks: &[crate::MaskPlacement],
        matrix: crate::AffineTransform,
        clip: IntRect,
    ) -> Option<Self> {
        let (width, height) = (usize::try_from(clip.width).ok()?, usize::try_from(clip.height).ok()?);
        let size = width.checked_mul(height)?;
        let mut output = Vec::new();
        output.try_reserve_exact(size).ok()?;
        output.resize(size, 0u8);
        let [a, b, c, d, e, f] = [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f].map(f64::from);
        let determinant = a * d - b * c;
        if !determinant.is_finite() || determinant == 0.0 {
            return Some(Self::from_alpha(clip, &output));
        }
        let map = |x: f64, y: f64| (a * x + c * y + e, b * x + d * y + f);
        let mut bytes = Vec::new();
        for mask in masks {
            let rect = mask.location.rect;
            let (w, h) = (usize::try_from(rect.width).ok()?, usize::try_from(rect.height).ok()?);
            if w == 0 || h == 0 {
                continue;
            }
            let (x, y) = (f64::from(mask.x), f64::from(mask.y));
            let (left, top, right, bottom) = [
                (x, y),
                (x + w as f64, y),
                (x, y + h as f64),
                (x + w as f64, y + h as f64),
            ]
            .into_iter()
            .map(|(x, y)| map(x, y))
            .fold(
                (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
                |(left, top, right, bottom), (x, y)| (left.min(x), top.min(y), right.max(x), bottom.max(y)),
            );
            let (left, top, right, bottom) = (
                ((left - f64::from(clip.x)).floor() as usize).min(width),
                ((top - f64::from(clip.y)).floor() as usize).min(height),
                ((right - f64::from(clip.x)).ceil() as usize).min(width),
                ((bottom - f64::from(clip.y)).ceil() as usize).min(height),
            );
            if left >= right || top >= bottom {
                continue;
            }
            bytes.clear();
            bytes.try_reserve_exact(w.checked_mul(h)?).ok()?;
            if !atlas.read_rows(mask.location, |row| bytes.extend_from_slice(row)) || bytes.len() != w * h {
                return None;
            }
            for row in top..bottom {
                let py = f64::from(clip.y) + row as f64 + 0.5 - f;
                for column in left..right {
                    let px = f64::from(clip.x) + column as f64 + 0.5 - e;
                    let u = (d * px - c * py) / determinant - x;
                    let v = (a * py - b * px) / determinant - y;
                    if u < 0.0 || v < 0.0 || u >= w as f64 || v >= h as f64 {
                        continue;
                    }
                    let u = (u - 0.5).clamp(0.0, (w - 1) as f64);
                    let v = (v - 0.5).clamp(0.0, (h - 1) as f64);
                    let (u0, v0) = (u as usize, v as usize);
                    let (u1, v1) = ((u0 + 1).min(w - 1), (v0 + 1).min(h - 1));
                    let alpha = |i, j| f64::from(bytes[j * w + i]);
                    let horizontal = |j| alpha(u0, j) + u.fract() * (alpha(u1, j) - alpha(u0, j));
                    let above = horizontal(v0);
                    let sample = (above + v.fract() * (horizontal(v1) - above)).round() as u16;
                    let pixel = &mut output[row * width + column];
                    *pixel += ((sample * u16::from(255 - *pixel) + 127) / 255) as u8;
                }
            }
        }
        Some(Self::from_alpha(clip, &output))
    }

    /// The parts are disjoint and lie inside `clip`. Their top edges align with its rows of four pixels.
    pub fn assemble_parts(&mut self, clip: IntRect, parts: &[Self]) {
        self.reset(clip);
        let row_height = usize::from(ROW_HEIGHT);
        let columns = (clip.width.max(0) as usize).div_ceil(row_height);
        let height = clip.height.max(0) as usize;
        let mut values = vec![0; columns * TILE_BYTES];
        let mut parts: Vec<_> = parts.iter().map(|part| (part, part.quads().peekable())).collect();
        for row in 0..height.div_ceil(row_height) {
            let y = row as i32 * i32::from(ROW_HEIGHT) + clip.y;
            let (mut first, mut end) = (columns, 0);
            for (part, quads) in &mut parts {
                let top = y - part.clip.y;
                if top < 0 || top >= part.clip.height {
                    continue;
                }
                while let Some(quad) = quads.next_if(|quad| i32::from(quad.y) == top) {
                    let x = part.clip.x - clip.x + i32::from(quad.x);
                    let x = x as usize;
                    let right = x + usize::from(quad.width);
                    first = first.min(x / row_height);
                    end = end.max(right.div_ceil(row_height));
                    let pixels = &mut values[x * row_height..right * row_height];
                    if let Some(column) = quad.alpha_column {
                        let offset = column as usize * row_height;
                        pixels.copy_from_slice(&part.alphas[offset..offset + pixels.len()]);
                    } else {
                        pixels.fill(255);
                    }
                }
            }
            if first < end {
                self.push_row_of_strips(row, first..end, &values);
                values[first * TILE_BYTES..end * TILE_BYTES].fill(0);
            }
        }
        self.push_sentinel(height);
    }

    /// Sets this coverage to the union or the difference of the coverages of two fills of the same clip rect, pixel by
    /// pixel: max(a, b), or max(0, a - b), see `CoverageOp`. The fills can come from `PathRasterizer::fill()` or
    /// `PathRasterizer::fill_supersampled()`, with any paths and fill rules. Where only one of the two outlines crosses a
    /// pixel, this is the exact area of the union or the difference there, as far as the two coverages are exact. Where
    /// both cross it, the area can be larger than the union gives, and smaller than the difference gives.
    ///
    /// If the clip rects of `a` and `b` differ, nothing is combined: the coverage is empty, with the clip rect of `a`,
    /// and the result is false.
    pub fn combine(&mut self, a: &Coverage, b: &Coverage, op: CoverageOp) -> bool {
        self.reset(a.clip);
        if a.clip != b.clip {
            return false;
        }
        let width = self.clip.width.max(0) as usize;
        let height = self.clip.height.max(0) as usize;
        let row_height = usize::from(ROW_HEIGHT);
        let tiles = width.div_ceil(row_height);
        let mut rows = [vec![0u8; tiles * TILE_BYTES], vec![0u8; tiles * TILE_BYTES]];
        let mut quads = [a.quads().peekable(), b.quads().peekable()];
        let sources = [a, b];
        for strip_row in 0..height.div_ceil(row_height) {
            let end = (strip_row + 1) * row_height;
            let (mut first_tile, mut end_tile) = (tiles, 0);
            for ((values, quads), source) in rows.iter_mut().zip(&mut quads).zip(sources) {
                while let Some(quad) = quads.next_if(|quad| usize::from(quad.y) < end) {
                    // A quad holds whole columns of 4 pixels; the rows past the clip rect are never drawn.
                    let (x, quad_width) = (usize::from(quad.x), usize::from(quad.width));
                    first_tile = first_tile.min(x / row_height);
                    end_tile = end_tile.max((x + quad_width).div_ceil(row_height));
                    let pixels = &mut values[x * row_height..(x + quad_width) * row_height];
                    match quad.alpha_column {
                        None => pixels.fill(255),
                        Some(column) => {
                            let start = column as usize * row_height;
                            match source.alphas.get(start..start + pixels.len()) {
                                Some(alphas) => pixels.copy_from_slice(alphas),
                                None => pixels.fill(0),
                            }
                        }
                    }
                }
            }
            if first_tile >= end_tile {
                continue;
            }
            let used = first_tile * TILE_BYTES..end_tile * TILE_BYTES;
            let [a_values, b_values] = &mut rows;
            for (a, b) in a_values[used.clone()].iter_mut().zip(&b_values[used.clone()]) {
                *a = match op {
                    CoverageOp::Union => (*a).max(*b),
                    CoverageOp::Difference => a.saturating_sub(*b),
                };
            }
            self.push_row_of_strips(strip_row, first_tile..end_tile, &rows[0]);
            for values in &mut rows {
                values[used.clone()].fill(0);
            }
        }
        self.push_sentinel(height);
        true
    }

    /// The alphas are in column order, 4 per column.
    pub(crate) fn push_row_of_strips(&mut self, strip_row: usize, tiles: std::ops::Range<usize>, values: &[u8]) {
        self.push_row_of_tiles(strip_row, tiles, |tile| {
            let mut bytes = [0u8; TILE_BYTES];
            bytes.copy_from_slice(&values[tile * TILE_BYTES..(tile + 1) * TILE_BYTES]);
            bytes
        });
    }

    /// The other fully covered tiles are the gaps that the strip after them fills.
    pub(crate) fn push_row_of_tiles(
        &mut self,
        strip_row: usize,
        tiles: std::ops::Range<usize>,
        tile_bytes: impl Fn(usize) -> [u8; TILE_BYTES],
    ) {
        let kind = |tile: usize| -> (u8, [u8; TILE_BYTES]) {
            if !tiles.contains(&tile) {
                return (0, [0; TILE_BYTES]);
            }
            let bytes = tile_bytes(tile);
            (tile_kind(&bytes), bytes)
        };
        let mut writer = RowWriter::new(strip_row);
        let mut current = kind(tiles.start);
        let mut previous = 0;
        for tile in tiles.clone() {
            let next = kind(tile + 1);
            let (this, bytes) = current;
            let is_gap = this == 2 && previous != 0 && next.0 != 0;
            previous = this;
            current = next;
            match (this, is_gap) {
                (0, _) => writer.empty(),
                (_, true) => writer.gap(),
                _ => writer.tile(self, tile, &bytes),
            }
        }
    }

    /// As `push_row_of_tiles()`, from runs of tiles in increasing order: tiles that only `TileRun::Full` holds are
    /// fully covered, and a run of them costs the same at any length. Tiles that no run holds have no coverage.
    pub(crate) fn push_row_of_runs(
        &mut self,
        strip_row: usize,
        runs: &[TileRun],
        tile_bytes: impl Fn(usize) -> [u8; TILE_BYTES],
    ) {
        let mut writer = RowWriter::new(strip_row);
        let mut end_of_previous = None;
        for (index, run) in runs.iter().enumerate() {
            let (start, end) = run.tiles();
            if end_of_previous != Some(start) {
                writer.empty();
            }
            end_of_previous = Some(end);
            match *run {
                TileRun::Partial(tile) => {
                    let bytes = tile_bytes(tile);
                    match tile_kind(&bytes) {
                        0 => writer.empty(),
                        _ => writer.tile(self, tile, &bytes),
                    }
                }
                TileRun::Full(..) => {
                    let before = index > 0 && runs[index - 1].tiles().1 == start;
                    let after = runs.get(index + 1).is_some_and(|next| next.tiles().0 == end);
                    let full = [255; TILE_BYTES];
                    let mut edge_tile = |writer: &mut RowWriter, tile: usize, is_gap: bool| match is_gap {
                        true => writer.gap(),
                        false => writer.tile(self, tile, &full),
                    };
                    if end - start == 1 {
                        edge_tile(&mut writer, start, before && after);
                        continue;
                    }
                    edge_tile(&mut writer, start, before);
                    if end - start > 2 {
                        writer.gap();
                    }
                    edge_tile(&mut writer, end - 1, after);
                }
            }
        }
    }

    /// Ends the strips: the last strip only marks the end of the rows.
    pub(crate) fn push_sentinel(&mut self, height: usize) {
        let row_height = usize::from(ROW_HEIGHT);
        let end = (height.div_ceil(row_height) * row_height).min(usize::from(u16::MAX)) as u16;
        self.strips.push(Strip::sentinel(end, self.alphas.len() as u32));
    }

    pub(crate) fn reset(&mut self, clip: IntRect) {
        self.clip = clip;
        self.strips.clear();
        self.alphas.clear();
    }
}

fn tile_kind(bytes: &[u8; TILE_BYTES]) -> u8 {
    match u128::from_ne_bytes(*bytes) {
        0 => 0,
        u128::MAX => 2,
        _ => 1,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TileRun {
    Full(usize, usize),
    Partial(usize),
}

impl TileRun {
    fn tiles(&self) -> (usize, usize) {
        match self {
            Self::Full(start, end) => (*start, *end),
            Self::Partial(tile) => (*tile, tile + 1),
        }
    }
}

struct RowWriter {
    y: u16,
    in_strip: bool,
    after_gap: bool,
}

impl RowWriter {
    fn new(strip_row: usize) -> Self {
        Self {
            y: strip_row as u16 * ROW_HEIGHT,
            in_strip: false,
            after_gap: false,
        }
    }

    fn empty(&mut self) {
        self.in_strip = false;
        self.after_gap = false;
    }

    fn gap(&mut self) {
        self.in_strip = false;
        self.after_gap = true;
    }

    fn tile(&mut self, coverage: &mut Coverage, tile: usize, bytes: &[u8; TILE_BYTES]) {
        if !self.in_strip {
            let x = tile as u16 * ROW_HEIGHT;
            coverage
                .strips
                .push(Strip::new(x, self.y, coverage.alphas.len() as u32, self.after_gap));
            self.in_strip = true;
            self.after_gap = false;
        }
        coverage.alphas.extend_from_slice(bytes);
    }
}
