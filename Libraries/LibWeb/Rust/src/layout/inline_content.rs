/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::CssPixels;
use super::geometry::Side;
use super::layout_node_arena::LayoutNodeArena;
use super::node_data::NodeSlotId;
use super::{formatting_context, inline_formatting_context, used_values};
use crate::css::css_pixels::CssPixelRect;
use crate::css::style::fast_hash::FastSet as HashSet;
use smallvec::SmallVec;

// Finalized inline output shared by committed fragments, formatting-context caches and painting.
// Glyph buffers move here from the line builder and own their fonts. No borrowed text or mutable
// line-building state escapes into a retained output.
#[derive(Clone, Default, PartialEq)]
pub struct InlineContent {
    // NB: Boxed slices rather than vectors, as nothing grows them once the content is built, and each saves the
    //     capacity word in every block container with inline content.
    pub lines: Box<[LineRecord]>,
    pub fragments: Box<[FragmentRecord]>,
    pub inline_box_pieces: Box<[InlineBoxPieceRecord]>,
    /// Boxes and text in line order, then tree order within each line. Empty when
    /// there are no boxes to interleave, so text can be painted together.
    pub items: Box<[InlineItem]>,
    /// What only clamped or elided lines have. None when there is none of it, so it never holds an empty block.
    rare: Option<Box<RareInlineContent>>,
    /// The writing mode whose frame the lines were laid out in.
    pub writing_mode: u8,
    /// The pieces of each inline box, by box.
    pub inline_boxes: InlineBoxIndex,
    /// The fragments of each node, by node.
    pub text_fragments: TextFragmentIndex,
    pub(crate) glyph_ink_of_lines: GlyphInkOfLines,
}

// NB: Every block container with inline content keeps one of these, and most have no clamped or elided lines.
const _: () = assert!(size_of::<InlineContent>() == 152);

#[derive(Clone, Default, PartialEq)]
struct RareInlineContent {
    lines_after_clamp_point_rect: Option<used_values::FfiCssPixelRect>,
    /// Inline border boxes on suppressed lines, retained for geometry queries without adding paintable content.
    inline_box_rects_after_clamp: Option<Box<[ClampedInlineBoxRect]>>,
    /// Where the content that text-overflow elided from the end of a line would be, by line index.
    elided_content_rects: Vec<(u32, used_values::FfiCssPixelRect)>,
    /// The fragments of text that text-overflow cut or hid, as they would be without the ellipsis, in fragment order.
    unelided_fragments: Vec<FragmentRecord>,
}

impl RareInlineContent {
    fn is_empty(&self) -> bool {
        self.lines_after_clamp_point_rect.is_none()
            && self.inline_box_rects_after_clamp.is_none()
            && self.elided_content_rects.is_empty()
            && self.unelided_fragments.is_empty()
    }

    fn boxed_unless_empty(self) -> Option<Box<Self>> {
        (!self.is_empty()).then(|| Box::new(self))
    }
}

#[derive(Default)]
pub struct GlyphInkOfLines(std::sync::OnceLock<SmallVec<[CssPixelRect; 1]>>);

impl GlyphInkOfLines {
    /// The bytes the ink holds on the heap, if it was found.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.0.get().map_or(0, crate::heap_size::small_vec_bytes)
    }
}

impl Clone for GlyphInkOfLines {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for GlyphInkOfLines {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The indices of each node's fragments in its line root's content, which queries that start from a node look up in a
/// line root with many fragments. Most line roots are never asked, so the index is built the first time one is.
#[derive(Default)]
pub struct TextFragmentIndex {
    fragments: std::sync::OnceLock<InlineBoxIndex>,
    fragmentless_break_lines: std::sync::OnceLock<InlineBoxIndex>,
}

impl TextFragmentIndex {
    /// The bytes the indices built so far hold on the heap.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.fragments.get().map_or(0, InlineBoxIndex::heap_bytes)
            + self
                .fragmentless_break_lines
                .get()
                .map_or(0, InlineBoxIndex::heap_bytes)
    }
}

// NB: The index follows from the fragments, so a copy builds its own, and it does not tell two contents apart.
impl Clone for TextFragmentIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for TextFragmentIndex {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The indices of each inline box's pieces in its line root's content, in line order, which painting and geometry
/// queries look up by box.
///
/// OPTIMIZATION: Every line root carries one or two of these, and most index nothing, as most line roots hold no inline
///               box, so an index is a single pointer, and an empty one holds no allocation.
#[derive(Clone, Default, PartialEq)]
pub struct InlineBoxIndex(Option<Box<InlineBoxIndexParts>>);

#[derive(Clone, PartialEq)]
struct InlineBoxIndexParts {
    /// Sorted by box.
    // NB: Boxed slices, as the index never changes once built.
    boxes: Box<[InlineBoxPieces]>,
    piece_indices: Box<[u32]>,
}

const _: () = assert!(size_of::<InlineBoxIndex>() == 8);

impl InlineBoxIndex {
    /// The bytes the index holds on the heap.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.0.as_deref().map_or(0, |parts| {
            size_of::<InlineBoxIndexParts>() + size_of_val(&*parts.boxes) + size_of_val(&*parts.piece_indices)
        })
    }

    fn boxes_and_piece_indices(&self) -> (&[InlineBoxPieces], &[u32]) {
        self.0
            .as_deref()
            .map_or((&[], &[]), |parts| (&parts.boxes, &parts.piece_indices))
    }
}

#[derive(Clone, Copy, PartialEq)]
struct InlineBoxPieces {
    node: NodeSlotId,
    first: u32,
    count: u32,
}

fn inline_box_order(node: NodeSlotId) -> (u32, u8) {
    (node.slot_index(), node.generation())
}

impl InlineBoxIndex {
    fn of(pieces: &[InlineBoxPieceRecord]) -> Self {
        Self::of_nodes(pieces.iter().map(|piece| piece.node))
    }

    fn of_nodes(nodes: impl Iterator<Item = NodeSlotId>) -> Self {
        let mut pieces_by_box: Vec<(NodeSlotId, u32)> = nodes
            .enumerate()
            .filter(|(_, node)| !node.is_invalid())
            .map(|(index, node)| (node, index as u32))
            .collect();
        pieces_by_box.sort_unstable_by_key(|&(node, index)| (inline_box_order(node), index));
        let mut boxes: Vec<InlineBoxPieces> = Vec::new();
        let mut piece_indices = Vec::with_capacity(pieces_by_box.len());
        for (node, piece_index) in pieces_by_box {
            match boxes.last_mut() {
                Some(pieces) if pieces.node == node => pieces.count += 1,
                _ => boxes.push(InlineBoxPieces {
                    node,
                    first: piece_indices.len() as u32,
                    count: 1,
                }),
            }
            piece_indices.push(piece_index);
        }
        if boxes.is_empty() {
            return Self::default();
        }
        // OPTIMIZATION: The index lives as long as the content it indexes, so it doesn't keep the room it grew into.
        //               The indices were reserved exactly, so only the boxes may reallocate here.
        Self(Some(Box::new(InlineBoxIndexParts {
            boxes: boxes.into_boxed_slice(),
            piece_indices: piece_indices.into_boxed_slice(),
        })))
    }

    /// The indices of the pieces of `node`, in line order.
    pub(crate) fn piece_indices_of(&self, node: NodeSlotId) -> &[u32] {
        let (boxes, piece_indices) = self.boxes_and_piece_indices();
        boxes
            .binary_search_by_key(&inline_box_order(node), |pieces| inline_box_order(pieces.node))
            .map_or(&[], |position| {
                let pieces = boxes[position];
                &piece_indices[pieces.first as usize..(pieces.first + pieces.count) as usize]
            })
    }

    /// Each inline box with pieces, with the indices of its pieces in line order.
    pub(crate) fn boxes(&self) -> impl Iterator<Item = (NodeSlotId, &[u32])> {
        let (boxes, piece_indices) = self.boxes_and_piece_indices();
        boxes.iter().map(move |pieces| {
            (
                pieces.node,
                &piece_indices[pieces.first as usize..(pieces.first + pieces.count) as usize],
            )
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineItem {
    BoxPiece(u32),
    TextFragment(u32),
    AtomicInline(u32),
}

impl PartialEq for GlyphRunRecord {
    fn eq(&self, other: &Self) -> bool {
        self.font == other.font
            && self.glyphs == other.glyphs
            && self.is_upright == other.is_upright
            && self.horizontal_scale == other.horizontal_scale
    }
}

/// The <br> that ends a line, or the preserved newline at `rendered_offset` in the text of `node`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForcedBreakPosition {
    pub node: NodeSlotId,
    pub rendered_offset: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineRecord {
    pub rect: used_values::FfiCssPixelRect,
    pub first_fragment: u32,
    pub fragment_count: u32,
    pub(crate) is_empty: bool,
    pub(crate) horizontal_extent: CssPixels,
    pub(crate) reusable_atomic_prefix: bool,
    pub inline_length: CssPixels,
    /// The inline size of the preserved spaces that the line ends in, which hang if they don't fit.
    pub(crate) hanging_preserved_space_inline_size: CssPixels,
    /// The text-indent the line begins with, which its inline length includes.
    pub(crate) indent: CssPixels,
    pub inline_length_before_block_ellipsis: Option<CssPixels>,
    pub block_length: CssPixels,
    pub block_start: CssPixels,
    pub block_end: CssPixels,
    /// The part of the block length that a clearing break after the line adds past the line's own content, so that
    /// the line reaches down to the clearance.
    pub(crate) clearance_block_length: CssPixels,
    pub(crate) next_line_block_offset: CssPixels,
    pub baseline: CssPixels,
    pub block_level_box_block_end_margin: CssPixels,
    pub direction: u8,
    pub writing_mode: u8,
    pub has_break: bool,
    pub has_forced_break: bool,
    pub forced_break: Option<ForcedBreakPosition>,
    pub has_block_level_box: bool,
    pub box_fragment: u32,
}

impl LineRecord {
    pub(crate) fn mirrored_block_offset(&self, block_offset: CssPixels, block_length: CssPixels) -> CssPixels {
        let line_block_start = self.block_end - self.block_length;
        let line_content_block_end = self.block_end - self.clearance_block_length;
        line_block_start + line_content_block_end - block_offset - block_length
    }

    pub(crate) fn physical_horizontal_extent(&self) -> CssPixels {
        super::geometry::to_physical(self.writing_mode, self.inline_length, self.block_length).0
    }

    pub(crate) fn physical_vertical_extent(&self) -> CssPixels {
        super::geometry::to_physical(self.writing_mode, self.inline_length, self.block_length).1
    }

    pub(crate) fn physical_vertical_end(&self) -> CssPixels {
        super::geometry::to_physical(self.writing_mode, self.inline_length, self.block_end).1
    }
}

pub struct GlyphRunRecord {
    pub glyphs: libgfx_rust::text_layout::GlyphBuffer,
    pub font: libgfx_rust::font::FontHandle,
    /// Whether the glyphs are set upright in vertical text.
    pub is_upright: bool,
    /// How much the glyphs are drawn narrower than they are shaped, see [`super::line_box_fragment::GlyphData`].
    pub horizontal_scale: f32,
    // Conservative painted bounds in CSS pixels, relative to the run's baseline origin.
    pub bounding_box: libgfx_rust::FloatRect,
    /// The font's ascent and descent in whole pixels, as layout counts them.
    pub ascent: CssPixels,
    pub descent: CssPixels,
    /// Built the first time a caret, selection or hit-testing query asks.
    pub cluster_geometry: std::sync::OnceLock<Box<ClusterGeometry>>,
}

impl GlyphRunRecord {
    fn of(
        mut glyphs: libgfx_rust::text_layout::GlyphBuffer,
        source: &super::line_box_fragment::GlyphData,
    ) -> std::sync::Arc<Self> {
        // OPTIMIZATION: A run merged from several keeps room for more, which the content holds for as long as it is
        //               committed.
        glyphs.shrink_to_fit();
        let mut bounding_box = libgfx_rust::FloatRect::from_array(libgfx_rust::text_layout::glyph_run_bounding_box(
            &source.font,
            &glyphs,
            1.0,
        ));
        bounding_box.x *= source.horizontal_scale;
        bounding_box.width *= source.horizontal_scale;
        std::sync::Arc::new(Self {
            ascent: super::line_builder::font_metric_in_whole_pixels(source.font.facts().metrics.ascent),
            descent: super::line_builder::font_metric_in_whole_pixels(source.font.facts().metrics.descent),
            glyphs,
            font: source.font.clone(),
            is_upright: source.is_upright,
            horizontal_scale: source.horizontal_scale,
            bounding_box,
            cluster_geometry: Default::default(),
        })
    }
}

impl GlyphRunRecord {
    pub fn glyph_intercepts(
        &self,
        scale: f32,
        origin_y: f32,
        y_top: f32,
        y_bottom: f32,
        ignores_cluster: impl Fn(u32) -> bool,
    ) -> Vec<f32> {
        libgfx_rust::text_layout::glyph_run_glyph_intercepts(
            &self.font,
            &self.glyphs,
            scale,
            origin_y,
            y_top,
            y_bottom,
            ignores_cluster,
        )
    }

    pub fn cluster_geometry(&self) -> &ClusterGeometry {
        self.cluster_geometry
            .get_or_init(|| Box::new(ClusterGeometry::of(self)))
    }

    /// Whether the cluster that ends at the code unit `offset` runs right to left, as the run's geometry tells, without
    /// building the geometry where no query built it yet.
    pub fn is_rtl_before(&self, offset: usize) -> bool {
        if let Some(geometry) = self.cluster_geometry.get() {
            return geometry.is_rtl_before(offset);
        }
        self.glyphs
            .placed()
            .find(|placed| {
                let length = placed.glyph.length_in_code_units();
                length > 0 && placed.cluster_start as usize + length == offset
            })
            .is_some_and(|placed| placed.is_rtl)
    }

    /// Calls `callback` with the run's geometry, without keeping it for later queries when no query has built it yet.
    /// For a query that visits every run of a document once, the way the accessibility tree reads where each character
    /// is: the geometry of each run would otherwise stay alive with the run, at nearly one extent per character.
    pub fn with_cluster_geometry<R>(&self, callback: impl FnOnce(&ClusterGeometry) -> R) -> R {
        match self.cluster_geometry.get() {
            Some(geometry) => callback(geometry),
            None => callback(&ClusterGeometry::of(self)),
        }
    }
}

/// Where each cluster of a glyph run lies along the inline axis, in logical order, with offsets in code units of the
/// run's text and coordinates from the run's inline start. A cluster's advance is split evenly among its code units.
#[derive(Default)]
pub struct ClusterGeometry {
    clusters: Vec<ClusterExtent>,
    advances_in_text_order: bool,
}

#[derive(Clone, Copy)]
struct ClusterExtent {
    // NB: Offsets into one glyph run's text, so 32 bits are plenty, and the geometry of a run holds one extent per
    //     cluster: nearly one per character.
    start: u32,
    end: u32,
    left: f32,
    right: f32,
    is_rtl: bool,
}

impl ClusterExtent {
    fn start(&self) -> usize {
        self.start as usize
    }

    fn end(&self) -> usize {
        self.end as usize
    }

    fn x_at(&self, offset: usize) -> f32 {
        let advance = (self.right - self.left) * (offset - self.start()) as f32 / (self.end() - self.start()) as f32;
        if self.is_rtl {
            self.right - advance
        } else {
            self.left + advance
        }
    }
}

/// How far below the top of the em it takes in a vertical line the baseline of an upright glyph is, for the ascent and
/// descent of its font to be centered there. It's in whole pixels, as it is for horizontal text.
// FIXME: Use the vertical origins of the font's glyphs, where it has them.
pub(crate) fn baseline_in_upright_em(font: &libgfx_rust::font::FontHandle) -> f32 {
    let facts = font.facts();
    ((facts.pixel_size + facts.metrics.ascent - facts.metrics.descent) / 2.0).round_ties_even()
}

impl ClusterGeometry {
    /// The bytes the geometry holds on the heap.
    pub(crate) fn heap_bytes(&self) -> usize {
        crate::heap_size::vec_bytes(&self.clusters)
    }

    fn of(run: &GlyphRunRecord) -> Self {
        let mut clusters: Vec<ClusterExtent> = Vec::new();
        let mut pen = 0.0f32;
        for placed in run.glyphs.placed() {
            // NB: Upright glyphs are placed across the line, so their advances give their inline positions.
            let advance = placed.glyph.advance * run.horizontal_scale;
            let left = if run.is_upright {
                pen
            } else {
                placed.x * run.horizontal_scale
            };
            let right = left + advance;
            pen += advance;
            let length = placed.glyph.length_in_code_units();
            if length > 0 {
                let start = placed.cluster_start as usize;
                clusters.push(ClusterExtent {
                    start: start as u32,
                    end: (start + length) as u32,
                    left,
                    right,
                    is_rtl: placed.is_rtl,
                });
            } else if let Some(cluster) = clusters.last_mut() {
                // Another glyph of the cluster before it in glyph order.
                cluster.left = cluster.left.min(left);
                cluster.right = cluster.right.max(right);
            }
        }
        clusters.sort_by_key(|cluster| cluster.start);
        let advances_in_text_order = clusters
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start && pair[0].left <= pair[1].left);
        Self {
            clusters,
            advances_in_text_order,
        }
    }

    /// The inline coordinate of the caret at `offset`. Where one cluster ends and another starts, `downstream` picks
    /// the one that starts there.
    pub fn x_for_offset(&self, offset: usize, downstream: bool) -> Option<f32> {
        let mut fallback = None;
        for cluster in self.clusters.iter().filter(|c| (c.start()..=c.end()).contains(&offset)) {
            let x = cluster.x_at(offset);
            if offset != if downstream { cluster.end() } else { cluster.start() } {
                return Some(x);
            }
            fallback = Some(x);
        }
        fallback
    }

    /// The physical extents (left, right) of the code units `start..end` of the first `length`, from left to right, one
    /// for each piece of the line they are drawn in: a cluster of other code units between two of theirs, as in text
    /// that mixes directions, starts a new piece. Clusters that do not advance are left out.
    pub fn range_extents(&self, start: usize, end: usize, length: usize) -> Vec<(f32, f32)> {
        // OPTIMIZATION: Clusters that advance in the order of their text draw a range of it in one piece, and are
        //               found without sorting them.
        if self.advances_in_text_order {
            return self.drawn_extent(start, end, length).into_iter().collect();
        }
        let mut clusters_left_to_right: Vec<&ClusterExtent> = self
            .clusters
            .iter()
            .filter(|cluster| cluster.right > cluster.left && cluster.start() < length)
            .collect();
        clusters_left_to_right.sort_by(|a, b| a.left.total_cmp(&b.left));
        let mut extents: Vec<(f32, f32)> = Vec::new();
        let mut extends_last_piece = false;
        for cluster in clusters_left_to_right {
            let (from, to) = (start.max(cluster.start()), end.min(cluster.end()).min(length));
            if from >= to {
                extends_last_piece = false;
                continue;
            }
            let (a, b) = (cluster.x_at(from), cluster.x_at(to));
            match extents.last_mut() {
                Some(last) if extends_last_piece => *last = (last.0.min(a.min(b)), last.1.max(a.max(b))),
                _ => extents.push((a.min(b), a.max(b))),
            }
            extends_last_piece = true;
        }
        extents
    }

    /// The physical extent (left, right) that all the pieces of [`Self::range_extents`] are in.
    pub(crate) fn drawn_extent(&self, start: usize, end: usize, length: usize) -> Option<(f32, f32)> {
        let end = end.min(length);
        let first = self.clusters.partition_point(|cluster| cluster.end() <= start);
        let mut extent: Option<(f32, f32)> = None;
        for cluster in self.clusters[first..]
            .iter()
            .take_while(|cluster| cluster.start() < end)
        {
            let (from, to) = (start.max(cluster.start()), end.min(cluster.end()));
            if cluster.right <= cluster.left || from >= to {
                continue;
            }
            let (a, b) = (cluster.x_at(from), cluster.x_at(to));
            let (left, right) = extent.unwrap_or((f32::INFINITY, f32::NEG_INFINITY));
            extent = Some((left.min(a.min(b)), right.max(a.max(b))));
        }
        extent
    }

    pub(crate) fn opposite_run_at(&self, offset: usize, rtl: bool) -> Option<std::ops::Range<usize>> {
        let index = self.clusters.partition_point(|cluster| cluster.end() < offset);
        let index = (index..self.clusters.len())
            .take_while(|&i| self.clusters[i].start() <= offset)
            .find(|&i| self.clusters[i].is_rtl != rtl)?;
        let mut start = index;
        let mut end = index;
        while start > 0 && self.clusters[start - 1].is_rtl != rtl {
            start -= 1;
        }
        while end + 1 < self.clusters.len() && self.clusters[end + 1].is_rtl != rtl {
            end += 1;
        }
        Some(self.clusters[start].start()..self.clusters[end].end())
    }

    /// The physical extent (left, right) of all pieces of the code units `start..end` of the first `length`, or where
    /// the caret at `start` is when they draw nothing.
    pub fn range_extent(&self, start: usize, end: usize, length: usize) -> (f32, f32) {
        self.drawn_extent(start, end, length).unwrap_or_else(|| {
            let x = self.x_for_offset(start, true).unwrap_or_else(|| self.end_x(length));
            (x, x)
        })
    }

    /// Whether the cluster that ends at `offset` is set right to left.
    pub fn is_rtl_before(&self, offset: usize) -> bool {
        self.clusters
            .iter()
            .find(|cluster| cluster.end() == offset)
            .is_some_and(|cluster| cluster.is_rtl)
    }

    /// Where the first `length` code units end along the inline axis.
    pub fn end_x(&self, length: usize) -> f32 {
        self.x_for_offset(length, false).unwrap_or_default()
    }

    /// The offset for the inline coordinate `x` within the first `length` code units: the nearer edge of the grapheme
    /// under `x`, the right one at its middle, or else the nearest grapheme edge.
    pub fn offset_for_x(
        &self,
        x: f32,
        length: usize,
        next_grapheme_boundary: impl Fn(usize) -> Option<usize>,
    ) -> usize {
        let mut nearest = (0, f32::INFINITY);
        for cluster in self.clusters.iter().filter(|cluster| cluster.start() < length) {
            let end = cluster.end().min(length);
            let mut grapheme_start = cluster.start();
            while grapheme_start < end {
                let grapheme_end = next_grapheme_boundary(grapheme_start)
                    .filter(|&next| next > grapheme_start)
                    .map_or(end, |next| next.min(end));
                let mut left = (grapheme_start, cluster.x_at(grapheme_start));
                let mut right = (grapheme_end, cluster.x_at(grapheme_end));
                if cluster.is_rtl {
                    std::mem::swap(&mut left, &mut right);
                }
                if x >= left.1 && x <= right.1 {
                    return if x - left.1 < right.1 - x { left.0 } else { right.0 };
                }
                let edge = if x < left.1 {
                    (left.0, left.1 - x)
                } else {
                    (right.0, x - right.1)
                };
                if edge.1 < nearest.1 {
                    nearest = edge;
                }
                grapheme_start = grapheme_end;
            }
        }
        nearest.0
    }

    /// The boundary at the physical left or right edge of the clusters that advance, and whether it ends its cluster.
    pub fn edge_offset(&self, left: bool) -> Option<(usize, bool)> {
        let edge = self
            .clusters
            .iter()
            .filter(|cluster| cluster.right > cluster.left)
            .min_by(|a, b| {
                if left {
                    a.left.total_cmp(&b.left)
                } else {
                    b.right.total_cmp(&a.right)
                }
            })?;
        let at_end = left == edge.is_rtl;
        Some((if at_end { edge.end() } else { edge.start() }, at_end))
    }
}

#[derive(Clone, PartialEq)]
pub struct FragmentRecord {
    pub layout_node: NodeSlotId,
    pub style_source: NodeSlotId,
    // NB: UTF-16 offset and length in the node's rendered text, which fit in a u32 as the text's length does. Read
    //     them through the methods of the same name.
    pub(crate) start: u32,
    pub(crate) length_in_code_units: u32,
    pub inline_offset: CssPixels,
    pub block_offset: CssPixels,
    pub relpos_delta: used_values::FfiCssPixelPoint,
    pub inline_length: CssPixels,
    pub block_length: CssPixels,
    pub border_box_block_start: CssPixels,
    pub baseline: CssPixels,
    pub accumulated_vertical_shift: CssPixels,
    pub direction: u8,
    pub writing_mode: u8,
    pub is_block_ellipsis: bool,
    /// Whether the fragment is the ellipsis that text-overflow draws, rather than content.
    pub is_text_overflow_ellipsis: bool,
    pub is_atomic_inline: bool,
    pub white_space_collapse: u8,
    /// Only atomic inlines have these, so they live out of line rather than widen every text fragment. Read and write
    /// them through [`Self::content_baselines`] and [`Self::set_content_baselines`].
    pub(super) content_baselines: Option<Box<formatting_context::DerivedBaselines>>,
    pub line_index: u32,
    // NB: UTF-16 offsets into a text node, whose length is a u32. Read them through the methods of the same name.
    pub(crate) dom_start_offset_in_node: u32,
    pub(crate) dom_end_offset_in_node: u32,
    pub(crate) dom_end_offset_with_trailing_whitespace: u32,
    /// The whitespace the line trimmed off the end of the fragment, which carets and selections still reach.
    pub(crate) trimmed_trailing_whitespace: super::line_box_fragment::TrailingWhitespace,
    pub glyph_run: Option<std::sync::Arc<GlyphRunRecord>>,
}

const _: () = assert!(size_of::<FragmentRecord>() == 104);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineBoxPieceRecord {
    pub node: NodeSlotId,
    pub first_fragment_index: u32,
    pub fragment_count: u32,
    /// The exact logical ranges when a visual piece's fragments are not consecutive in logical order.
    pub(crate) sparse_fragment_ranges: Option<std::sync::Arc<[std::ops::Range<u32>]>>,
    pub line_index: u32,
    /// Finished content has `relpos_delta` added to this already.
    pub border_box_rect: used_values::FfiCssPixelRect,
    pub relpos_delta: used_values::FfiCssPixelPoint,
    pub baseline: CssPixels,
    pub accumulated_vertical_shift: CssPixels,
    pub present_edges: u8,
    pub is_geometry_only_placeholder: bool,
}

impl InlineBoxPieceRecord {
    pub(crate) fn fragment_ranges(&self) -> impl Iterator<Item = std::ops::Range<u32>> + '_ {
        let contiguous = (self.sparse_fragment_ranges.is_none() && self.fragment_count != 0)
            .then(|| self.first_fragment_index..self.first_fragment_index + self.fragment_count);
        contiguous.into_iter().chain(
            self.sparse_fragment_ranges
                .iter()
                .flat_map(|ranges| ranges.iter().cloned()),
        )
    }

    pub(crate) fn fragment_indices(&self) -> impl Iterator<Item = u32> + '_ {
        self.fragment_ranges().flatten()
    }
}

fn pieces_only_moved<'a>(
    previous_pieces: impl ExactSizeIterator<Item = &'a InlineBoxPieceRecord>,
    pieces: impl ExactSizeIterator<Item = &'a InlineBoxPieceRecord>,
) -> bool {
    if previous_pieces.len() != pieces.len() {
        return false;
    }
    let mut offset_of_every_piece = None;
    for (previous_piece, piece) in previous_pieces.zip(pieces) {
        let (previous_rect, rect) = (previous_piece.border_box_rect, piece.border_box_rect);
        if previous_piece.is_geometry_only_placeholder
            || piece.is_geometry_only_placeholder
            || previous_piece.present_edges != piece.present_edges
            || (previous_rect.width, previous_rect.height) != (rect.width, rect.height)
        {
            return false;
        }
        let offset = (rect.x - previous_rect.x, rect.y - previous_rect.y);
        if *offset_of_every_piece.get_or_insert(offset) != offset {
            return false;
        }
    }
    offset_of_every_piece.is_some()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ClampedInlineBoxRect {
    pub node: NodeSlotId,
    pub rect: used_values::FfiCssPixelRect,
    pub box_fragment: u32,
}

impl InlineContent {
    pub(crate) fn finish(
        node: NodeSlotId,
        data: used_values::LineData,
        arena: &LayoutNodeArena,
        content_inline_size: CssPixels,
        writing_mode: u8,
    ) -> std::sync::Arc<Self> {
        let mut lines = Vec::with_capacity(data.line_boxes.len());
        let mut fragment_count = 0usize;
        let mut elided_content_rects = Vec::new();
        for (line_index, line) in data.line_boxes.iter().enumerate() {
            if let Some(rect) = inline_formatting_context::elided_content_rect(line) {
                elided_content_rects.push((line_index as u32, rect));
            }
            let visible_fragment_count = line.visible_fragments().count();
            fragment_count = fragment_count
                .checked_add(visible_fragment_count)
                .expect("fragment count overflowed");
            lines.push(LineRecord {
                rect: inline_formatting_context::line_rect(line, content_inline_size),
                first_fragment: (fragment_count - visible_fragment_count) as u32,
                fragment_count: visible_fragment_count as u32,
                reusable_atomic_prefix: !line.fragments.is_empty()
                    && !line.has_block_level_box
                    && line.static_position_markers.is_empty()
                    && line.inline_box_baselines.is_empty()
                    && line
                        .fragments
                        .iter()
                        .all(|fragment| fragment.is_atomic_inline && !fragment.is_fully_truncated),
                ..line.retained_metrics()
            });
        }
        let mut fragments = Vec::with_capacity(fragment_count);
        let mut unelided_fragments = Vec::new();
        for (line_index, mut line) in data.line_boxes.into_iter().enumerate() {
            for mut fragment in std::mem::take(&mut line.fragments) {
                let is_hidden_text = fragment.is_hidden_by_text_overflow && fragment.glyphs.is_some();
                if fragment.is_fully_truncated && !is_hidden_text {
                    continue;
                }
                fragment.record.line_index = line_index as u32;
                fragment.record.finish_text_offsets(arena);
                let glyphs_before_cut = line
                    .text_overflow_elision
                    .as_mut()
                    .filter(|_| fragment.has_text_overflow_ellipsis)
                    .and_then(|elision| elision.ellipsis_fragment_glyphs_before_cut.take());
                let glyph_data = fragment.glyphs.take();
                if let Some((glyphs, cut)) = glyphs_before_cut.zip(glyph_data.as_ref()) {
                    let (inline_offset, inline_length) = line.unelided_inline_extent(&fragment);
                    unelided_fragments.push(FragmentRecord {
                        inline_offset,
                        inline_length,
                        glyph_run: Some(GlyphRunRecord::of(*glyphs, cut)),
                        ..fragment.record.clone()
                    });
                }
                fragment.record.glyph_run = glyph_data.map(|mut glyph_data| {
                    let glyphs = std::mem::take(&mut glyph_data.glyphs);
                    GlyphRunRecord::of(glyphs, &glyph_data)
                });
                if is_hidden_text {
                    unelided_fragments.push(fragment.record);
                } else {
                    fragments.push(fragment.record);
                }
            }
        }
        // OPTIMIZATION: The line builder pushed the pieces one at a time; the committed content keeps them exactly.
        let mut pieces = data.inline_box_pieces.into_boxed_slice();
        for piece in &mut pieces {
            assert!((piece.first_fragment_index + piece.fragment_count) as usize <= fragments.len());
            piece.border_box_rect.x += piece.relpos_delta.x;
            piece.border_box_rect.y += piece.relpos_delta.y;
            piece.baseline += piece.relpos_delta.y;
        }
        let mut content = Self {
            lines: lines.into_boxed_slice(),
            fragments: fragments.into_boxed_slice(),
            inline_boxes: InlineBoxIndex::of(&pieces),
            text_fragments: TextFragmentIndex::default(),
            inline_box_pieces: pieces,
            items: Box::default(),
            rare: RareInlineContent {
                lines_after_clamp_point_rect: data.lines_after_clamp_point_rect.map(|rect| *rect),
                inline_box_rects_after_clamp: data.inline_box_rects_after_clamp,
                elided_content_rects,
                unelided_fragments,
            }
            .boxed_unless_empty(),
            writing_mode,
            glyph_ink_of_lines: GlyphInkOfLines::default(),
        };
        // Plain text needs no interleaving and keeps its single foreground producer.
        if !content.inline_box_pieces.is_empty() || content.fragments.iter().any(|fragment| fragment.is_atomic_inline) {
            content.items = content.collect_items(arena);
        }

        // OPTIMIZATION: A change of width can leave every inline box in
        //               place. Share those lines so commit can keep the
        //               subtree if the child fragments are also unchanged.
        //               Only do this when the box itself must get a new
        //               fragment. Vertical lines need projecting again at
        //               the size of the new fragment.
        if writing_mode == crate::css::css_enums::writing_mode::HORIZONTAL_TB
            && !content.inline_box_pieces.is_empty()
            && let Some(previous) = arena
                .with_current_committed_fragment(node, |fragment| {
                    if fragment.sides.content_size.width == content_inline_size {
                        return None;
                    }
                    let lines = fragment.line_data.as_ref()?;
                    (lines.as_ref() == &content).then(|| lines.clone())
                })
                .flatten()
        {
            return previous;
        }
        content.glyph_ink_of_lines();
        std::sync::Arc::new(content)
    }

    fn collect_items(&self, arena: &LayoutNodeArena) -> Box<[InlineItem]> {
        // Compute the sort keys once and keep short lists on the stack.
        let mut items = SmallVec::<[_; 32]>::with_capacity(self.inline_box_pieces.len() + self.fragments.len());
        for (index, piece) in self.inline_box_pieces.iter().enumerate() {
            if !piece.is_geometry_only_placeholder {
                let key = (piece.line_index, arena.node_pre_order_label(piece.node));
                items.push((key, InlineItem::BoxPiece(index as u32)));
            }
        }
        for (index, fragment) in self.fragments.iter().enumerate() {
            let item = if fragment.glyph_run.is_some() {
                InlineItem::TextFragment(index as u32)
            } else if fragment.is_atomic_inline {
                InlineItem::AtomicInline(index as u32)
            } else {
                continue;
            };
            let key = (fragment.line_index, arena.node_pre_order_label(fragment.layout_node));
            items.push((key, item));
        }
        // Keep pieces before fragments and fragments in their original
        // order when more than one has the same node and line.
        items.sort_by_key(|&(key, _)| key);
        items.iter().map(|&(_, item)| item).collect()
    }

    pub(crate) fn merge_box_fragments<'content>(
        contents: impl Iterator<Item = Option<&'content InlineContent>>,
    ) -> Option<std::sync::Arc<InlineContent>> {
        let contents: Vec<(&InlineContent, u32, used_values::FfiCssPixelPoint)> = contents
            .enumerate()
            .filter_map(|(index, content)| {
                content.map(|content| (content, index as u32, used_values::FfiCssPixelPoint::default()))
            })
            .collect();
        if contents.is_empty() {
            return None;
        }
        Some(Self::combine(&contents))
    }

    pub(crate) fn concatenate_translated(
        contents: &[(std::sync::Arc<InlineContent>, used_values::FfiCssPixelPoint)],
    ) -> std::sync::Arc<InlineContent> {
        let contents: Vec<(&InlineContent, u32, used_values::FfiCssPixelPoint)> = contents
            .iter()
            .map(|(content, offset)| (&**content, 0, *offset))
            .collect();
        Self::combine(&contents)
    }

    fn combine(contents: &[(&InlineContent, u32, used_values::FfiCssPixelPoint)]) -> std::sync::Arc<InlineContent> {
        let interleaves = contents.iter().any(|(content, ..)| !content.items.is_empty());
        let mut parts = CombinedParts::default();
        for (content, box_fragment, offset) in contents {
            parts.append_translated(content, interleaves, *box_fragment, *offset);
        }
        parts.drop_repeated_placeholder_pieces();
        if let Some(rare) = parts.rare.as_deref_mut() {
            rare.elided_content_rects.shrink_to_fit();
            rare.unelided_fragments.shrink_to_fit();
        }
        // OPTIMIZATION: Appending several contents grows each vector by doubling, and filtered items have no exact
        //               length up front; boxing the slices drops that room, which the content would otherwise keep.
        let mut combined = InlineContent {
            lines: parts.lines.into_boxed_slice(),
            fragments: parts.fragments.into_boxed_slice(),
            inline_box_pieces: parts.inline_box_pieces.into_boxed_slice(),
            items: parts.items.into_boxed_slice(),
            rare: parts.rare,
            writing_mode: contents.first().map_or(0, |(content, ..)| content.writing_mode),
            ..InlineContent::default()
        };
        combined.index_inline_boxes();
        let translated_glyph_ink_of_lines = contents
            .iter()
            .map(|(content, _, offset)| {
                let ink = content.glyph_ink_of_lines.0.get()?;
                (content.writing_mode == crate::css::css_enums::writing_mode::HORIZONTAL_TB).then(|| {
                    ink.iter()
                        .map(|rect| rect.translated(offset.x, offset.y))
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Option<Vec<_>>>();
        if let Some(translated) = translated_glyph_ink_of_lines {
            let _ = combined
                .glyph_ink_of_lines
                .0
                .set(translated.into_iter().flatten().collect());
        }
        std::sync::Arc::new(combined)
    }

    /// The union of what the lines past the clamp point would have covered, if any were suppressed.
    pub(crate) fn lines_after_clamp_point_rect(&self) -> Option<used_values::FfiCssPixelRect> {
        self.rare.as_deref().and_then(|rare| rare.lines_after_clamp_point_rect)
    }

    /// Inline border boxes on suppressed lines, retained for geometry queries without adding paintable content.
    pub(crate) fn inline_box_rects_after_clamp(&self) -> Option<&[ClampedInlineBoxRect]> {
        self.rare
            .as_deref()
            .and_then(|rare| rare.inline_box_rects_after_clamp.as_deref())
    }

    /// Where the content that text-overflow elided from the end of a line would be, by line index.
    pub(crate) fn elided_content_rects(&self) -> &[(u32, used_values::FfiCssPixelRect)] {
        match self.rare.as_deref() {
            Some(rare) => rare.elided_content_rects.as_slice(),
            None => &[],
        }
    }

    pub(crate) fn unelided_fragments(&self) -> &[FragmentRecord] {
        match self.rare.as_deref() {
            Some(rare) => rare.unelided_fragments.as_slice(),
            None => &[],
        }
    }

    /// The bytes the clamped and elided lines hold on the heap.
    pub(crate) fn rare_heap_bytes(&self) -> usize {
        self.rare.as_deref().map_or(0, |rare| {
            size_of::<RareInlineContent>()
                + rare.elided_content_rects.capacity() * size_of::<(u32, used_values::FfiCssPixelRect)>()
                + rare.unelided_fragments.capacity() * size_of::<FragmentRecord>()
                + rare.inline_box_rects_after_clamp.as_deref().map_or(0, size_of_val)
        })
    }

    pub(crate) fn glyph_ink_of_lines(&self) -> &[CssPixelRect] {
        self.glyph_ink_of_lines.0.get_or_init(|| {
            let mut ink: SmallVec<[_; 1]> = smallvec::smallvec![CssPixelRect::default(); self.lines.len()];
            for fragment in &self.fragments {
                if let Some(line_ink) = ink.get_mut(fragment.line_index as usize) {
                    line_ink.unite(crate::painting::text_fragment::glyph_ink_rect_in_containing_block(
                        fragment,
                    ));
                }
            }
            ink
        })
    }

    /// The inline boxes whose pieces all lie as they did in `previous`, moved by one offset and drawn at the same size.
    pub(crate) fn inline_boxes_whose_pieces_only_moved_since<'a>(
        &'a self,
        previous: &'a InlineContent,
    ) -> impl Iterator<Item = NodeSlotId> + 'a {
        let mut previous_boxes = previous.inline_boxes.boxes().peekable();
        self.inline_boxes.boxes().filter_map(move |(node, piece_indices)| {
            while previous_boxes
                .next_if(|(previous_node, _)| inline_box_order(*previous_node) < inline_box_order(node))
                .is_some()
            {}
            let (_, previous_piece_indices) = previous_boxes.next_if(|(previous_node, _)| *previous_node == node)?;
            pieces_only_moved(
                previous_piece_indices
                    .iter()
                    .map(|&index| &previous.inline_box_pieces[index as usize]),
                piece_indices
                    .iter()
                    .map(|&index| &self.inline_box_pieces[index as usize]),
            )
            .then_some(node)
        })
    }

    /// Indexes the pieces of each inline box again, after they were renumbered or given to other boxes.
    pub(crate) fn index_inline_boxes(&mut self) {
        self.inline_boxes = InlineBoxIndex::of(&self.inline_box_pieces);
        self.text_fragments = TextFragmentIndex::default();
    }

    /// Hands `callback` the index of each fragment of `node`, and the fragment, in fragment order, until it answers
    /// false. Answers whether it went through them all.
    pub(crate) fn for_each_fragment_of(
        &self,
        node: NodeSlotId,
        mut callback: impl FnMut(u32, &FragmentRecord) -> bool,
    ) -> bool {
        // OPTIMIZATION: Up to this many fragments, a scan costs less than building an index would, and the content keeps
        //               no index for it.
        const MAX_FRAGMENTS_TO_SCAN: usize = 32;
        if self.fragments.len() <= MAX_FRAGMENTS_TO_SCAN {
            return self
                .fragments
                .iter()
                .enumerate()
                .all(|(index, fragment)| fragment.layout_node != node || callback(index as u32, fragment));
        }
        self.fragment_indices_of(node)
            .iter()
            .all(|&index| callback(index, &self.fragments[index as usize]))
    }

    /// As [`Self::for_each_fragment_of`], with the fragments as they would be without an ellipsis of text-overflow.
    pub(crate) fn for_each_unelided_fragment_of(
        &self,
        node: NodeSlotId,
        mut callback: impl FnMut(&FragmentRecord) -> bool,
    ) -> bool {
        let mut unelided = self
            .unelided_fragments()
            .iter()
            .filter(|fragment| fragment.layout_node == node)
            .peekable();
        self.for_each_fragment_of(node, |_, fragment| {
            // NB: An ellipsis on the left precedes the fragment that it cut, though its offset is the end of that one.
            if fragment.is_text_overflow_ellipsis {
                return true;
            }
            while let Some(hidden) = unelided.next_if(|unelided| unelided.start() < fragment.start()) {
                if !callback(hidden) {
                    return false;
                }
            }
            callback(
                unelided
                    .next_if(|unelided| unelided.start() == fragment.start())
                    .unwrap_or(fragment),
            )
        }) && unelided.all(callback)
    }

    /// The indices of the fragments of `node`, in fragment order.
    fn fragment_indices_of(&self, node: NodeSlotId) -> &[u32] {
        self.text_fragments
            .fragments
            .get_or_init(|| InlineBoxIndex::of_nodes(self.fragments.iter().map(|fragment| fragment.layout_node)))
            .piece_indices_of(node)
    }

    /// Lines with a preserved break owned by this node and no fragments to identify the line by.
    pub(crate) fn fragmentless_break_lines_of(&self, node: NodeSlotId) -> &[u32] {
        self.text_fragments
            .fragmentless_break_lines
            .get_or_init(|| {
                InlineBoxIndex::of_nodes(self.lines.iter().map(|line| {
                    line.forced_break
                        .filter(|_| line.fragment_count == 0)
                        .map_or(NodeSlotId::INVALID, |position| position.node)
                }))
            })
            .piece_indices_of(node)
    }

    /// The content as painting sees it: laid out in the frame of `writing_mode` within a line root whose content box
    /// has the physical size `content_size`, mapped onto the physical plane.
    pub(crate) fn in_physical_plane(&self, writing_mode: u8, content_size: used_values::FfiCssPixelSize) -> Self {
        let plane = PhysicalPlane::new(self, writing_mode, content_size);
        let frame = plane.frame;
        let mut content = self.clone();
        if frame.is_physical() {
            return content;
        }
        let to_physical =
            |rect: used_values::FfiCssPixelRect| -> used_values::FfiCssPixelRect { plane.rect(rect).into() };
        let delta_to_physical = |delta| plane.delta(delta);
        let mirror_in_line =
            |line_index, block_offset, block_length| plane.block_offset_in_line(line_index, block_offset, block_length);
        for line in &mut content.lines {
            line.rect = to_physical(line.rect);
            line.writing_mode = writing_mode;
        }
        if let Some(rare) = content.rare.as_deref_mut() {
            for (_, rect) in &mut rare.elided_content_rects {
                *rect = to_physical(*rect);
            }
            if let Some(rect) = rare.lines_after_clamp_point_rect.as_mut() {
                *rect = to_physical(*rect);
            }
            if let Some(rects) = rare.inline_box_rects_after_clamp.as_deref_mut() {
                for rect in rects {
                    rect.rect = to_physical(rect.rect);
                }
            }
        }
        let unelided_fragments = content
            .rare
            .as_deref_mut()
            .map(|rare| rare.unelided_fragments.as_mut_slice())
            .unwrap_or_default();
        for fragment in content.fragments.iter_mut().chain(unelided_fragments) {
            let block_offset = mirror_in_line(fragment.line_index, fragment.block_offset, fragment.block_length);
            let rect = plane.unmoved_fragment_rect(fragment, block_offset);
            fragment.relpos_delta = delta_to_physical(fragment.relpos_delta);
            if fragment.glyph_run.as_ref().is_some_and(|run| run.is_upright) {
                // NB: Upright glyphs are painted unturned, stacked downwards one em apart and centered within the
                //     line, so the fragment is painted as horizontal text whose glyphs sit at those positions.
                let run = fragment.glyph_run.as_ref().unwrap();
                let ascent = fragment.baseline.to_double() as f32;
                let line_width = rect.width.to_double() as f32;
                let mut glyphs = run.glyphs.clone();
                // NB: The baseline of the fragment is as far down as it is across the line in sideways text. Move the
                //     glyphs from there to where they are centered within the em that each takes along the line.
                let centering_offset = baseline_in_upright_em(&run.font) - ascent;
                glyphs.update_positions(|glyph, x, y| {
                    let inline_position = *x;
                    *x = (line_width - glyph.advance) / 2.0;
                    *y += inline_position + centering_offset;
                });
                let bounding_box = libgfx_rust::FloatRect::from_array(
                    libgfx_rust::text_layout::glyph_run_bounding_box(&run.font, &glyphs, 1.0),
                );
                fragment.glyph_run = Some(std::sync::Arc::new(GlyphRunRecord {
                    glyphs,
                    font: run.font.clone(),
                    is_upright: true,
                    horizontal_scale: 1.0,
                    bounding_box,
                    ascent: run.ascent,
                    descent: run.descent,
                    cluster_geometry: Default::default(),
                }));
                fragment.baseline = CssPixels::nearest_value_for_f32(ascent);
                fragment.writing_mode = crate::css::css_enums::writing_mode::HORIZONTAL_TB;
                fragment.inline_offset = rect.x;
                fragment.block_offset = rect.y;
                fragment.inline_length = rect.width;
                fragment.block_length = rect.height;
                continue;
            }
            // NB: A vertical fragment keeps its inline offset and length along the physical vertical axis.
            fragment.writing_mode = writing_mode;
            fragment.inline_offset = rect.y;
            fragment.block_offset = rect.x;
            fragment.inline_length = rect.height;
            fragment.block_length = rect.width;
        }
        for piece in &mut content.inline_box_pieces {
            let mut rect = piece.border_box_rect;
            rect.y = mirror_in_line(piece.line_index, rect.y, rect.height);
            piece.border_box_rect = to_physical(rect);
            piece.relpos_delta = delta_to_physical(piece.relpos_delta);
            // https://drafts.csswg.org/css-break-3/#break-decoration
            // NB: Painting reads physical edge bits, just as it reads the physical piece rectangle.
            piece.present_edges = [Side::Top, Side::Right, Side::Bottom, Side::Left]
                .into_iter()
                .filter(|side| piece.present_edges & (1 << *side as u8) != 0)
                .fold(0, |edges, side| edges | (1 << frame.physical_side(side) as u8));
        }
        content
    }

    fn item_position(&self, item: InlineItem) -> (NodeSlotId, u32) {
        match item {
            InlineItem::BoxPiece(index) => {
                let piece = &self.inline_box_pieces[index as usize];
                (piece.node, piece.line_index)
            }
            InlineItem::TextFragment(index) | InlineItem::AtomicInline(index) => {
                let fragment = &self.fragments[index as usize];
                (fragment.layout_node, fragment.line_index)
            }
        }
    }

    pub(crate) fn has_same_item_order(&self, other: &Self) -> bool {
        self.items == other.items
            && self
                .items
                .iter()
                .all(|&item| self.item_position(item).0 == other.item_position(item).0)
    }
}

/// The vectors that several contents are appended into before they become one content.
#[derive(Default)]
struct CombinedParts {
    lines: Vec<LineRecord>,
    fragments: Vec<FragmentRecord>,
    inline_box_pieces: Vec<InlineBoxPieceRecord>,
    items: Vec<InlineItem>,
    rare: Option<Box<RareInlineContent>>,
}

impl CombinedParts {
    fn drop_repeated_placeholder_pieces(&mut self) {
        // NB: An inline box that's empty within one fragment has a piece there with no fragment of its content,
        //     which is a placeholder unless the box is empty in every fragment it's laid out in.
        let is_placeholder = |piece: &InlineBoxPieceRecord| piece.fragment_count == 0;
        if !self.inline_box_pieces.iter().any(is_placeholder) {
            return;
        }
        let mut nodes_with_pieces: HashSet<NodeSlotId> = self
            .inline_box_pieces
            .iter()
            .filter(|piece| !is_placeholder(piece))
            .map(|piece| piece.node)
            .collect();
        let mut new_indices = Vec::with_capacity(self.inline_box_pieces.len());
        let mut kept_count = 0u32;
        self.inline_box_pieces.retain(|piece| {
            let keep = !is_placeholder(piece) || nodes_with_pieces.insert(piece.node);
            new_indices.push(keep.then_some(kept_count));
            kept_count += u32::from(keep);
            keep
        });
        // NB: A dropped piece that isn't a geometry-only placeholder is painted, so its item goes too.
        self.items.retain_mut(|item| match item {
            InlineItem::BoxPiece(index) => match new_indices[*index as usize] {
                Some(new_index) => {
                    *index = new_index;
                    true
                }
                None => false,
            },
            _ => true,
        });
    }

    fn append_translated(
        &mut self,
        content: &InlineContent,
        interleaves: bool,
        box_fragment: u32,
        offset: used_values::FfiCssPixelPoint,
    ) {
        let line_offset = self.lines.len() as u32;
        let fragment_offset = self.fragments.len() as u32;
        let piece_offset = self.inline_box_pieces.len() as u32;
        self.lines.extend(content.lines.iter().map(|line| {
            let mut line = LineRecord {
                box_fragment,
                first_fragment: line.first_fragment + fragment_offset,
                ..*line
            };
            line.rect.x += offset.x;
            line.rect.y += offset.y;
            line.block_start += offset.y;
            line.block_end += offset.y;
            line.next_line_block_offset += offset.y;
            line
        }));
        let translated = |mut fragment: FragmentRecord| {
            fragment.line_index += line_offset;
            let (inline_delta, block_delta) = super::geometry::to_physical(fragment.writing_mode, offset.x, offset.y);
            fragment.inline_offset += inline_delta;
            fragment.block_offset += block_delta;
            fragment
        };
        // NB: A content holds a rare block only when something in it is set, so appending one leaves ours non-empty.
        if let Some(content_rare) = content.rare.as_deref() {
            let rare = self.rare.get_or_insert_with(Default::default);
            rare.elided_content_rects
                .extend(content_rare.elided_content_rects.iter().map(|&(line_index, mut rect)| {
                    rect.x += offset.x;
                    rect.y += offset.y;
                    (line_index + line_offset, rect)
                }));
            rare.unelided_fragments
                .extend(content_rare.unelided_fragments.iter().cloned().map(translated));
            if let Some(rect) = content_rare.lines_after_clamp_point_rect {
                let mut united = crate::css::css_pixels::CssPixelRect::from(rect).translated(offset.x, offset.y);
                if let Some(existing) = rare.lines_after_clamp_point_rect {
                    united.unite(existing.into());
                }
                rare.lines_after_clamp_point_rect = Some(united.into());
            }
            if let Some(rects) = content_rare.inline_box_rects_after_clamp.as_deref() {
                let mut combined = rare.inline_box_rects_after_clamp.take().unwrap_or_default().into_vec();
                combined.extend(rects.iter().map(|rect| {
                    let mut rect = *rect;
                    rect.box_fragment = box_fragment;
                    rect.rect.x += offset.x;
                    rect.rect.y += offset.y;
                    rect
                }));
                rare.inline_box_rects_after_clamp = Some(combined.into_boxed_slice());
            }
        }
        self.fragments.extend(content.fragments.iter().cloned().map(translated));
        self.inline_box_pieces
            .extend(content.inline_box_pieces.iter().map(|piece| {
                let mut piece = piece.clone();
                piece.line_index += line_offset;
                piece.first_fragment_index += fragment_offset;
                if let Some(ranges) = &mut piece.sparse_fragment_ranges {
                    for range in std::sync::Arc::make_mut(ranges) {
                        range.start += fragment_offset;
                        range.end += fragment_offset;
                    }
                }
                piece.border_box_rect.x += offset.x;
                piece.border_box_rect.y += offset.y;
                piece.baseline += offset.y;
                piece
            }));
        if !interleaves {
            return;
        }
        if content.items.is_empty() {
            self.items.extend(
                content
                    .fragments
                    .iter()
                    .enumerate()
                    .filter(|(_, fragment)| fragment.glyph_run.is_some())
                    .map(|(index, _)| InlineItem::TextFragment(index as u32 + fragment_offset)),
            );
        } else {
            self.items.extend(content.items.iter().map(|item| match *item {
                InlineItem::BoxPiece(index) => InlineItem::BoxPiece(index + piece_offset),
                InlineItem::TextFragment(index) => InlineItem::TextFragment(index + fragment_offset),
                InlineItem::AtomicInline(index) => InlineItem::AtomicInline(index + fragment_offset),
            }));
        }
    }
}

impl FragmentRecord {
    /// The baselines the contents of an atomic inline give it.
    pub(crate) fn content_baselines(&self) -> formatting_context::DerivedBaselines {
        self.content_baselines.as_deref().copied().unwrap_or_default()
    }

    /// Sets the baselines the contents of an atomic inline give it.
    ///
    /// OPTIMIZATION: Most atomic inlines, such as images and boxes whose contents give them no baselines, have the
    ///               default baselines, which take no allocation.
    pub(crate) fn set_content_baselines(&mut self, baselines: formatting_context::DerivedBaselines) {
        self.content_baselines =
            (baselines != formatting_context::DerivedBaselines::default()).then(|| Box::new(baselines));
    }

    pub fn start(&self) -> usize {
        self.start as usize
    }

    pub fn length_in_code_units(&self) -> usize {
        self.length_in_code_units as usize
    }

    pub(crate) fn set_start(&mut self, start: usize) {
        self.start = super::line_box_fragment::code_units_u32(start);
    }

    pub(crate) fn set_length_in_code_units(&mut self, length_in_code_units: usize) {
        self.length_in_code_units = super::line_box_fragment::code_units_u32(length_in_code_units);
    }

    pub fn dom_start_offset_in_node(&self) -> usize {
        self.dom_start_offset_in_node as usize
    }

    pub fn dom_end_offset_in_node(&self) -> usize {
        self.dom_end_offset_in_node as usize
    }

    pub fn dom_end_offset_with_trailing_whitespace(&self) -> usize {
        self.dom_end_offset_with_trailing_whitespace as usize
    }

    fn finish_text_offsets(&mut self, arena: &LayoutNodeArena) {
        let end = self.start() + self.length_in_code_units();
        let map = arena.dom_offset_mapper(self.layout_node);
        let dom_offset = |offset, boundary| super::line_box_fragment::code_units_u32(map(offset, boundary));
        self.dom_start_offset_in_node = dom_offset(self.start(), super::RenderedTextBoundary::Start);
        self.dom_end_offset_in_node = if self.length_in_code_units() == 0 {
            self.dom_start_offset_in_node
        } else {
            dom_offset(end, super::RenderedTextBoundary::End)
        };
        let trailing_whitespace_length = self.trimmed_trailing_whitespace.length_in_code_units as usize;
        self.dom_end_offset_with_trailing_whitespace = if trailing_whitespace_length == 0 {
            self.dom_end_offset_in_node
        } else {
            dom_offset(end + trailing_whitespace_length, super::RenderedTextBoundary::End)
        };
    }

    pub(crate) fn offset(&self) -> (CssPixels, CssPixels) {
        super::geometry::to_physical(self.writing_mode, self.inline_offset, self.block_offset)
    }

    pub(crate) fn size(&self) -> (CssPixels, CssPixels) {
        super::geometry::to_physical(self.writing_mode, self.inline_length, self.block_length)
    }

    pub(crate) fn physical_vertical_extent(&self) -> CssPixels {
        super::geometry::to_physical(self.writing_mode, self.inline_length, self.block_length).1
    }
}

pub(crate) struct PhysicalPlane<'content> {
    content: &'content InlineContent,
    frame: super::geometry::Frame,
    lines_are_mirrored: bool,
    content_size: used_values::FfiCssPixelSize,
}

impl<'content> PhysicalPlane<'content> {
    pub(crate) fn new(
        content: &'content InlineContent,
        writing_mode: u8,
        content_size: used_values::FfiCssPixelSize,
    ) -> Self {
        Self {
            content,
            frame: super::geometry::Frame::of(writing_mode),
            lines_are_mirrored: writing_mode == crate::css::css_enums::writing_mode::VERTICAL_LR,
            content_size,
        }
    }

    pub(crate) fn of(content: &'content InlineContent, content_size: used_values::FfiCssPixelSize) -> Self {
        Self::new(content, content.writing_mode, content_size)
    }

    pub(crate) fn rect(&self, rect: used_values::FfiCssPixelRect) -> crate::css::css_pixels::CssPixelRect {
        self.frame.rect_to_physical(rect.into(), self.content_size)
    }

    pub(crate) fn delta(&self, delta: used_values::FfiCssPixelPoint) -> used_values::FfiCssPixelPoint {
        let origin = self.frame.rect_to_physical(CssPixelRect::default(), self.content_size);
        let moved = self.frame.rect_to_physical(
            CssPixelRect::new(delta.x, delta.y, CssPixels::default(), CssPixels::default()),
            self.content_size,
        );
        used_values::FfiCssPixelPoint {
            x: moved.x - origin.x,
            y: moved.y - origin.y,
        }
    }

    pub(crate) fn block_offset_in_line(
        &self,
        line_index: u32,
        block_offset: CssPixels,
        block_length: CssPixels,
    ) -> CssPixels {
        // NB: Glyphs that run along a vertical line are turned a quarter turn clockwise, so their line-over side
        //     faces the physical right side. That is the block-start side of the frame of vertical-rl, but the
        //     block-end side of the frame of vertical-lr, where each line is laid out mirrored in the block axis.
        //     The glyphs of sideways-lr are turned counterclockwise instead, so they face its line-over side on the
        //     left, its block-start side, and run upwards like its inline axis.
        //     https://drafts.csswg.org/css-writing-modes-4/#line-orientation
        if !self.lines_are_mirrored {
            return block_offset;
        }
        let Some(line) = self.content.lines.get(line_index as usize) else {
            return block_offset;
        };
        // The line's content is mirrored within its own extent: a clearing break after the line extends the line
        // toward the clearance, and the content stays where it is.
        line.mirrored_block_offset(block_offset, block_length)
    }

    fn unmoved_fragment_rect(
        &self,
        fragment: &FragmentRecord,
        block_offset: CssPixels,
    ) -> crate::css::css_pixels::CssPixelRect {
        self.frame.rect_to_physical(
            crate::css::css_pixels::CssPixelRect::new(
                fragment.inline_offset,
                block_offset,
                fragment.inline_length,
                fragment.block_length,
            ),
            self.content_size,
        )
    }

    pub(crate) fn fragment_rect(&self, fragment: &FragmentRecord) -> crate::css::css_pixels::CssPixelRect {
        if self.frame.is_physical() {
            let (x, y) = fragment.offset();
            let (width, height) = fragment.size();
            return crate::css::css_pixels::CssPixelRect::new(
                x + fragment.relpos_delta.x,
                y + fragment.relpos_delta.y,
                width,
                height,
            );
        }
        let block_offset = self.block_offset_in_line(fragment.line_index, fragment.block_offset, fragment.block_length);
        let delta = self.delta(fragment.relpos_delta);
        self.unmoved_fragment_rect(fragment, block_offset)
            .translated(delta.x, delta.y)
    }

    pub(crate) fn piece_present_edges(&self, piece: &InlineBoxPieceRecord) -> u8 {
        if self.frame.is_physical() {
            return piece.present_edges;
        }
        [Side::Top, Side::Right, Side::Bottom, Side::Left]
            .into_iter()
            .filter(|side| piece.present_edges & (1 << *side as u8) != 0)
            .fold(0, |edges, side| edges | (1 << self.frame.physical_side(side) as u8))
    }

    pub(crate) fn piece_border_box_rect(&self, piece: &InlineBoxPieceRecord) -> crate::css::css_pixels::CssPixelRect {
        let mut rect = piece.border_box_rect;
        rect.y = self.block_offset_in_line(piece.line_index, rect.y, rect.height);
        self.rect(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece_of(node: NodeSlotId, line_index: u32) -> InlineBoxPieceRecord {
        InlineBoxPieceRecord {
            node,
            line_index,
            ..InlineBoxPieceRecord::default()
        }
    }

    #[test]
    fn the_inline_box_index_lists_each_box_with_its_pieces_in_line_order() {
        let outer = NodeSlotId::new(7, 1);
        let inner = NodeSlotId::new(3, 2);
        let pieces = [
            piece_of(outer, 0),
            piece_of(inner, 0),
            piece_of(NodeSlotId::INVALID, 0),
            piece_of(outer, 1),
            piece_of(inner, 1),
            piece_of(outer, 2),
        ];
        let index = InlineBoxIndex::of(&pieces);
        assert_eq!(index.piece_indices_of(outer), &[0, 3, 5]);
        assert_eq!(index.piece_indices_of(inner), &[1, 4]);
        assert!(index.piece_indices_of(NodeSlotId::new(3, 1)).is_empty());
        assert!(index.piece_indices_of(NodeSlotId::INVALID).is_empty());
        assert_eq!(
            index.boxes().map(|(node, _)| node).collect::<Vec<_>>(),
            vec![inner, outer]
        );
    }
}
