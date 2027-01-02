/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::computed_value_views::{auto_computed_size, none_computed_size};
use crate::css::style_value::GridTrackSizeListPayload;
use crate::css::style_value::StyleValueBox;
use crate::css::style_value::StyleValueData;
use std::collections::HashMap;
use std::ops::Range;

mod grid_lanes;

use grid_lanes::{GridLanes, StackingAxisArea};

use super::box_alignment::{
    AxisDirections, ContentAlignment, ContentDistribution, ContentKeyword, OverflowSafety, SelfAlignment, SelfKeyword,
    SelfPosition,
};

/// Whether each gutter between consecutive tracks collapses.
// https://www.w3.org/TR/css-grid-2/#collapsed-track
fn collapsed_gutters(tracks: &[Track<'_>]) -> Vec<bool> {
    // When a collapsed track's gutters collapse, they coincide exactly--the two gutters overlap so that their start and
    // end edges coincide. If one side of a collapsed track does not have a gutter (e.g. if it is the first or last track
    // of the implicit grid), then collapsing its gutters results in no gutter on either "side" of the collapsed track.
    // NB: We model this by keeping the gutter that directly precedes each non-collapsed track (except the first such
    //     track) and collapsing all other gutters.
    let mut seen_non_collapsed = false;
    (0..tracks.len().saturating_sub(1))
        .map(|index| {
            seen_non_collapsed |= !tracks[index].is_collapsed;
            tracks[index + 1].is_collapsed || !seen_non_collapsed
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemAlignment {
    pub(crate) margin_start: CssPixels,
    pub(crate) margin_end: CssPixels,
    pub(crate) size: CssPixels,
    /// The parts of `margin_start` and `margin_end` that align the item rather than being its used margins.
    pub(crate) alignment: AlignmentSpace,
}

/// The space that aligning a grid item in its area puts before and after its margin box, which the grid keeps in the
/// margins it lays the item out with.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct AlignmentSpace {
    pub(crate) start: CssPixels,
    pub(crate) end: CssPixels,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn align_item(
    original_size: CssPixels,
    size_is_auto: bool,
    is_replaced: bool,
    containing_block_size: CssPixels,
    margin_box_start: CssPixels,
    margin_box_end: CssPixels,
    used_margin_start: CssPixels,
    used_margin_end: CssPixels,
    margin_start_is_auto: bool,
    margin_end_is_auto: bool,
    position: SelfPosition,
) -> ItemAlignment {
    let mut result = ItemAlignment {
        margin_start: used_margin_start,
        margin_end: used_margin_end,
        size: original_size,
        alignment: AlignmentSpace::default(),
    };
    // https://drafts.csswg.org/css-grid/#auto-margins
    // Auto margins in either axis absorb positive free space prior to alignment via the box alignment
    // properties, thereby disabling the effects of any self-alignment properties in that axis.
    // Overflowing grid items resolve their auto margins to zero and overflow as specified by their box
    // alignment properties.
    let margin_space = containing_block_size - result.size - margin_box_start - margin_box_end;
    let absorbed = CssPixels::default().max(margin_space);
    if margin_start_is_auto && margin_end_is_auto {
        result.margin_start = absorbed / 2;
        result.margin_end = absorbed / 2;
    } else if margin_start_is_auto {
        result.margin_start = absorbed;
    } else if margin_end_is_auto {
        result.margin_end = absorbed;
    } else if size_is_auto && !is_replaced {
        result.size += margin_space;
    }

    // If auto margins absorbed positive free space, alignment properties have no effect in this dimension.
    // INTEROP: Blink and Gecko ignore the alignment properties for an item with an auto margin even when it overflows,
    //          so the item keeps zero auto margins and stays start-aligned instead of overflowing by its alignment.
    //          This follows css-align-3, where auto margins take precedence over justify-self and align-self.
    if margin_start_is_auto || margin_end_is_auto {
        return result;
    }

    let alignment_space = containing_block_size - original_size - margin_box_start - margin_box_end;
    match position {
        SelfPosition::Edge(AxisEdge::Center) => {
            result.alignment.start = alignment_space / 2;
            result.alignment.end = alignment_space / 2;
            result.size = original_size;
        }
        SelfPosition::Baseline | SelfPosition::Edge(AxisEdge::Start) => {
            result.alignment.end = alignment_space;
            result.size = original_size;
        }
        SelfPosition::Edge(AxisEdge::End) => {
            result.alignment.start = alignment_space;
            result.size = original_size;
        }
        _ => {}
    }
    result.margin_start += result.alignment.start;
    result.margin_end += result.alignment.end;
    result
}

/// The pass-facing view of one stored track sizing function; sized breadths
/// borrow the computed size from the style group payload, which outlives the
/// pass.
#[derive(Clone, Copy, Debug)]
pub(crate) enum GridTrackBreadth<'pass> {
    Auto,
    LengthPercentage(&'pass ComputedSize),
    Flex(f64),
    MinContent,
    MaxContent,
    FitContent(&'pass ComputedSize),
}

fn grid_track_breadth_view(breadth: &ComputedGridTrackBreadth) -> GridTrackBreadth<'_> {
    if breadth.is_flex {
        return GridTrackBreadth::Flex(breadth.flex_factor);
    }
    match breadth.size.kind {
        ComputedSizeKind::Auto => GridTrackBreadth::Auto,
        ComputedSizeKind::Calculated | ComputedSizeKind::Length | ComputedSizeKind::Percentage => {
            GridTrackBreadth::LengthPercentage(&breadth.size)
        }
        ComputedSizeKind::MinContent => GridTrackBreadth::MinContent,
        ComputedSizeKind::MaxContent => GridTrackBreadth::MaxContent,
        ComputedSizeKind::FitContent => GridTrackBreadth::FitContent(&breadth.size),
        ComputedSizeKind::Stretch | ComputedSizeKind::None => {
            unreachable!("grid track sizes cannot be stretch or none")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GridTrackType {
    Explicit,
    Implicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GridTrackState {
    Static,
    Repeat,
    Removed,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutLine {
    pub(crate) names: Vec<String>,
    pub(crate) start: crate::layout::CssPixels,
    pub(crate) breadth: crate::layout::CssPixels,
    pub(crate) type_: GridTrackType,
    pub(crate) number: u32,
    pub(crate) negative_number: i32,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutTrack {
    pub(crate) start: crate::layout::CssPixels,
    pub(crate) breadth: crate::layout::CssPixels,
    pub(crate) type_: GridTrackType,
    pub(crate) state: GridTrackState,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutArea {
    pub(crate) name: String,
    pub(crate) type_: GridTrackType,
    pub(crate) row_start: u32,
    pub(crate) row_end: u32,
    pub(crate) column_start: u32,
    pub(crate) column_end: u32,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutDimension {
    pub(crate) lines: Vec<GridLayoutLine>,
    pub(crate) tracks: Vec<GridLayoutTrack>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutFragment {
    pub(crate) areas: Vec<GridLayoutArea>,
    pub(crate) columns: GridLayoutDimension,
    pub(crate) rows: GridLayoutDimension,
}

#[derive(PartialEq, Eq)]
pub(crate) struct GridLayoutData {
    pub(crate) direction: u8,
    pub(crate) writing_mode: u8,
    pub(crate) is_subgrid: bool,
    pub(crate) fragments: Vec<GridLayoutFragment>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct OwnedUsedGridTrackList {
    pub(crate) is_subgrid: bool,
    pub(crate) lines: Vec<Vec<usize>>,
    pub(crate) track_sizes: Vec<crate::layout::CssPixels>,
}

impl OwnedUsedGridTrackList {
    // https://www.w3.org/TR/css-grid-2/#resolved-track-list-standalone
    pub(crate) fn style_value(&self) -> crate::css::style_value::StyleValueData {
        use crate::css::css_string::CssString;
        use crate::css::style_value::{RetainedGridTrackEntry, RetainedGridTrackEntryList};
        assert!(if self.is_subgrid {
            self.track_sizes.is_empty()
        } else {
            self.track_sizes.len() + 1 == self.lines.len()
        });
        let mut entries = Vec::with_capacity(self.lines.len() + self.track_sizes.len());
        for (index, names) in self.lines.iter().enumerate() {
            if self.is_subgrid || !names.is_empty() {
                entries.push(RetainedGridTrackEntry::line_names(
                    names
                        .iter()
                        .map(|name| unsafe { CssString::from_borrowed_raw(*name) })
                        .collect(),
                ));
            }
            if let Some(size) = self.track_sizes.get(index) {
                entries.push(RetainedGridTrackEntry::size(StyleValueData::Length {
                    value: size.to_double(),
                    unit: crate::css::style_compute::px_length_unit(),
                }));
            }
        }
        StyleValueData::GridTrackSizeList(StyleValueBox::new(GridTrackSizeListPayload {
            is_subgrid: self.is_subgrid,
            preserve_line_name_sets: self.is_subgrid,
            entries: RetainedGridTrackEntryList::from_vec(entries),
        }))
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct OwnedUsedGridTracks {
    pub(crate) columns: OwnedUsedGridTrackList,
    pub(crate) rows: OwnedUsedGridTrackList,
    /// The area the grid's tracks and gutters cover, in `frame`, relative to the container's content box.
    pub(crate) grid_area: CssPixelRect,
    /// The frame the grid was laid out in.
    pub(crate) frame: geometry::Frame,
    pub(crate) gaps: Option<GridGapGeometry>,
}

/// The tracks and gutters of one axis of a grid's layout frame, as its gap decorations need them.
#[derive(PartialEq, Eq)]
pub(crate) struct GridGapAxis {
    /// Where the first track starts, followed by where each track and gutter ends in turn, as offsets from the content
    /// edge the tracks start at.
    pub(crate) interleaved_offsets: Vec<CssPixels>,
    pub(crate) collapsed_gutters: Vec<bool>,
    pub(crate) collapsed_tracks: Vec<bool>,
    /// The size the offsets are mirrored in when the tracks start at the far side of the frame axis.
    pub(crate) mirrored_in: Option<CssPixels>,
}

impl GridGapAxis {
    pub(crate) fn track_count(&self) -> usize {
        self.interleaved_offsets.len() / 2
    }

    /// The start and end offsets of a gutter, measured from the side the tracks start at.
    pub(crate) fn gutter(&self, index: usize) -> (CssPixels, CssPixels) {
        (
            self.interleaved_offsets[index * 2 + 1],
            self.interleaved_offsets[index * 2 + 2],
        )
    }

    pub(crate) fn tracks_start(&self) -> CssPixels {
        self.interleaved_offsets[0]
    }

    pub(crate) fn tracks_end(&self) -> CssPixels {
        *self.interleaved_offsets.last().unwrap()
    }

    /// Maps a range of offsets measured from the side the tracks start at to the offset of its near edge from the
    /// content edge the frame axis starts at.
    pub(crate) fn frame_offset(&self, start: CssPixels, end: CssPixels) -> CssPixels {
        match self.mirrored_in {
            Some(size) => size - end,
            None => start,
        }
    }
}

/// The tracks of each axis of the layout frame that a grid item's area covers.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GridGapItemArea {
    pub(crate) frame_horizontal: Range<usize>,
    pub(crate) frame_vertical: Range<usize>,
}

/// What a grid's gap decorations are laid out from.
// https://drafts.csswg.org/css-gaps-1/#geometry
#[derive(PartialEq, Eq)]
pub(crate) struct GridGapGeometry {
    /// The frame the grid was laid out in, whose axes the geometry follows.
    pub(crate) frame: geometry::Frame,
    pub(crate) frame_horizontal: GridGapAxis,
    pub(crate) frame_vertical: GridGapAxis,
    /// Whether the grid's columns run along the frame's vertical axis, as when the grid's writing mode is orthogonal
    /// to the frame's.
    pub(crate) axes_are_transposed: bool,
    pub(crate) items: Vec<GridGapItemArea>,
}

// https://drafts.csswg.org/css-grid/#overlarge-grids
// Since memory is limited, UAs may clamp the possible size of the implicit grid to be within a UA-defined limit
// (which should accommodate lines in the range [-10000, 10000]), dropping all lines outside that limit. If a grid item
// is placed outside this limit, its grid area must be clamped to within this limited grid.
const MAX_GRID_LINE_NUMBER: i32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedPlacementPosition {
    pub(crate) start: i32,
    pub(crate) end: i32,
    pub(crate) span: usize,
}

fn placement_kind(placement: ComputedGridPlacement) -> ComputedGridPlacementKind {
    assert!(placement.kind <= ComputedGridPlacementKind::Span as u8);
    // SAFETY: The range check covers every repr(u8) variant.
    unsafe { std::mem::transmute(placement.kind) }
}

fn is_positioned(placement: ComputedGridPlacement) -> bool {
    placement_kind(placement) == ComputedGridPlacementKind::Line
}

fn is_span(placement: ComputedGridPlacement) -> bool {
    placement_kind(placement) == ComputedGridPlacementKind::Span
}

fn clamped_line_number(placement: ComputedGridPlacement) -> Option<i32> {
    placement.has_line_number.then(|| match placement.line_number {
        // AD-HOC: A calc() that resolves to 0 is not rejected at parse time as a literal 0 is, but no grid line has the
        //         number 0. Treat it as 1.
        0 => 1,
        number => number.clamp(-MAX_GRID_LINE_NUMBER, MAX_GRID_LINE_NUMBER),
    })
}

fn clamped_span(placement: ComputedGridPlacement) -> usize {
    placement.line_number.clamp(1, MAX_GRID_LINE_NUMBER) as usize
}

/// The lines of one axis that carry names a placement can refer to: the explicit grid's lines, the first of which is
/// line 0. Every implicit line, before or after them, is assumed to have every name.
#[derive(Clone, Copy)]
pub(crate) struct ExplicitGridLines<'a> {
    lines: &'a [Vec<LineName>],
}

impl<'a> ExplicitGridLines<'a> {
    pub(crate) fn new(lines: &'a [Vec<LineName>]) -> Self {
        Self { lines }
    }

    fn last_line(self) -> i32 {
        self.lines.len() as i32 - 1
    }

    fn lines_named(self, name_raw: usize) -> impl DoubleEndedIterator<Item = i32> + 'a {
        self.lines
            .iter()
            .enumerate()
            .filter(move |(_, names)| names.iter().any(|name| name.raw == name_raw))
            .map(|(index, _)| index as i32)
    }

    // https://drafts.csswg.org/css-grid-2/#grid-placement-int
    // Contributes the Nth grid line to the grid item’s placement. If a negative integer is given, it instead counts in
    // reverse, starting from the end edge of the explicit grid. If a name is given as a <custom-ident>, only lines
    // with that name are counted. If not enough lines with that name exist, all implicit grid lines are assumed to
    // have that name for the purpose of finding this position.
    fn nth_line(self, n: i32, name_raw: Option<usize>) -> i32 {
        let Some(name_raw) = name_raw else {
            return if n > 0 { n - 1 } else { self.last_line() + 1 + n };
        };
        let wanted = n.unsigned_abs() as usize;
        let named: Vec<i32> = self.lines_named(name_raw).collect();
        if n > 0 {
            named
                .get(wanted - 1)
                .copied()
                .unwrap_or_else(|| self.last_line().saturating_add((wanted - named.len()) as i32))
        } else {
            named
                .len()
                .checked_sub(wanted)
                .map(|index| named[index])
                .unwrap_or_else(|| -((wanted - named.len()) as i32))
        }
    }

    // https://drafts.csswg.org/css-grid-2/#grid-placement-span-int
    // Contributes a grid span to the grid item’s placement such that the corresponding edge of the grid item’s grid
    // area is N lines from its opposite edge in the corresponding direction. [...] If a name is given as a
    // <custom-ident>, only lines with that name are counted. If not enough lines with that name exist, all implicit
    // grid lines on the side of the explicit grid corresponding to the search direction are assumed to have that name
    // for the purpose of counting this span.
    fn line_spanned_from(self, from: i32, n: usize, name_raw: Option<usize>, endward: bool) -> i32 {
        let n = n.min(MAX_GRID_LINE_NUMBER as usize) as i32;
        let Some(name_raw) = name_raw else {
            return if endward {
                from.saturating_add(n)
            } else {
                from.saturating_sub(n)
            };
        };
        let candidates: Vec<i32> = if endward {
            self.lines_named(name_raw).filter(|&line| line > from).collect()
        } else {
            self.lines_named(name_raw).rev().filter(|&line| line < from).collect()
        };
        if let Some(&line) = candidates.get(n as usize - 1) {
            return line;
        }
        let missing = n - candidates.len() as i32;
        if endward {
            from.max(self.last_line()).saturating_add(missing)
        } else {
            from.min(0).saturating_sub(missing)
        }
    }

    fn resolve_line(self, placement: ComputedGridPlacement, placement_names: &[usize], is_start: bool) -> i32 {
        let name = placement
            .has_name
            .then(|| placement_names.get(placement.name_index as usize).copied())
            .flatten();
        let Some(n) = clamped_line_number(placement) else {
            // https://drafts.csswg.org/css-grid-2/#grid-placement-slot
            // First attempt to match the grid area’s edge to a named grid area: if there is a grid line whose line name
            // is <custom-ident>-start (for grid-*-start) / <custom-ident>-end (for grid-*-end), contributes the first
            // such line to the grid item’s placement.
            let area_edge_name = placement_names
                .get(if is_start {
                    placement.implicit_start_name_index
                } else {
                    placement.implicit_end_name_index
                } as usize)
                .copied();
            if let Some(line) = area_edge_name.and_then(|name| self.lines_named(name).next()) {
                return line;
            }
            // Otherwise, treat this as if the integer 1 had been specified along with the <custom-ident>.
            return self.nth_line(1, name);
        };
        self.nth_line(n, name)
    }
}

/// Resolves the placement of one axis in which at least one of the placement properties is a line, to lines
/// numbered from the explicit grid's first line, which is line 0. `automatic_span` is the automatic grid span used when
/// only one of the placement properties is a line, which is 1 unless the item is subgridded in this axis.
pub(crate) fn resolve_placement_position(
    placement_start: ComputedGridPlacement,
    placement_end: ComputedGridPlacement,
    placement_names: &[usize],
    lines: ExplicitGridLines<'_>,
    automatic_span: Option<usize>,
) -> ResolvedPlacementPosition {
    let automatic_span = automatic_span.unwrap_or(1).max(1) as i32;
    let span_name = |placement: ComputedGridPlacement| {
        placement
            .has_name
            .then(|| placement_names.get(placement.name_index as usize).copied())
            .flatten()
    };
    let (mut start, mut end) = if is_positioned(placement_start) {
        let start = lines.resolve_line(placement_start, placement_names, true);
        let end = if is_positioned(placement_end) {
            lines.resolve_line(placement_end, placement_names, false)
        } else if is_span(placement_end) {
            lines.line_spanned_from(start, clamped_span(placement_end), span_name(placement_end), true)
        } else {
            start.saturating_add(automatic_span)
        };
        (start, end)
    } else {
        let end = lines.resolve_line(placement_end, placement_names, false);
        let start = if is_span(placement_start) {
            lines.line_spanned_from(end, clamped_span(placement_start), span_name(placement_start), false)
        } else {
            end.saturating_sub(automatic_span)
        };
        (start, end)
    };
    // https://drafts.csswg.org/css-grid-2/#grid-placement-errors
    // If the placement for a grid item contains two lines, and the start line is further end-ward than the end line,
    // swap the two lines. If the start line is equal to the end line, remove the end line.
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    if start == end {
        end = start.saturating_add(1);
    }
    // https://drafts.csswg.org/css-grid/#overlarge-grids
    start = start.clamp(-MAX_GRID_LINE_NUMBER, MAX_GRID_LINE_NUMBER - 1);
    end = end.clamp(start + 1, MAX_GRID_LINE_NUMBER);
    ResolvedPlacementPosition {
        start,
        end,
        span: (end - start) as usize,
    }
}

pub(crate) fn resolve_placement_span(
    placement_start: ComputedGridPlacement,
    placement_end: ComputedGridPlacement,
    automatic_subgrid_span: Option<usize>,
) -> usize {
    // https://drafts.csswg.org/css-grid-2/#grid-placement-errors
    // If the placement contains two spans, remove the one contributed by the end grid-placement property.
    // If the placement contains only a span for a named line, replace it with a span of 1.
    let span = if is_span(placement_start) {
        Some(placement_start)
    } else if is_span(placement_end) {
        Some(placement_end)
    } else {
        None
    };
    if let Some(span) = span {
        return if span.has_name { 1 } else { clamped_span(span) };
    }
    if !(is_positioned(placement_start) && is_positioned(placement_end))
        && let Some(span) = automatic_subgrid_span
    {
        // https://drafts.csswg.org/css-grid-2/#grid-placement
        // Otherwise, its grid span is automatic: if it is subgridded in
        // that axis, its grid span is determined from its line-name-list;
        // otherwise its grid span is 1.
        //
        // https://drafts.csswg.org/css-grid-2/#subgrid-span
        // If it has an automatic grid span, then its used grid span is
        // taken from the number of explicit tracks specified for that axis
        // by its grid-template-* properties, floored at one.
        return span.max(1);
    }
    1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoFlowAxis {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedAxisPlacement {
    pub(crate) start: Option<i32>,
    pub(crate) span: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlacementInput {
    pub(crate) id: usize,
    pub(crate) order: i32,
    pub(crate) row: ResolvedAxisPlacement,
    pub(crate) column: ResolvedAxisPlacement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlacedItem {
    pub(crate) id: usize,
    pub(crate) row: i32,
    pub(crate) row_span: usize,
    pub(crate) column: i32,
    pub(crate) column_span: usize,
}

#[derive(Debug)]
pub(crate) struct PlacementResult {
    pub(crate) items: Vec<PlacedItem>,
    pub(crate) column_count: usize,
    pub(crate) row_count: usize,
    pub(crate) explicit_column_start: usize,
    pub(crate) explicit_row_start: usize,
}

/// The occupied cells of one row of an OccupationGrid.
#[derive(Default)]
struct OccupationGridRow {
    /// The occupied columns, as sorted half-open ranges that neither overlap nor touch.
    occupied_columns: smallvec::SmallVec<[Range<i32>; 2]>,
    /// The column past the grid items that step 2 of the placement algorithm placed in this row, where sparse packing
    /// places the next item locked to this row.
    column_past_items_locked_to_this_row: i32,
}

impl OccupationGridRow {
    fn occupy(&mut self, columns: Range<i32>) {
        let ranges = &mut self.occupied_columns;
        let first_touching = ranges.partition_point(|range| range.end < columns.start);
        let end_touching = ranges.partition_point(|range| range.start <= columns.end);
        if first_touching == end_touching {
            ranges.insert(first_touching, columns);
            return;
        }
        ranges[first_touching] =
            ranges[first_touching].start.min(columns.start)..ranges[end_touching - 1].end.max(columns.end);
        ranges.drain(first_touching + 1..end_touching);
    }

    /// The end of the occupied range that overlaps `columns`, which is the first column past it that's unoccupied.
    fn end_of_occupied_columns_overlapping(&self, columns: &Range<i32>) -> Option<i32> {
        let ranges = &self.occupied_columns;
        let range = ranges.get(ranges.partition_point(|range| range.end <= columns.start))?;
        (range.start < columns.end).then_some(range.end)
    }
}

pub(crate) struct OccupationGrid {
    /// The rows from `first_row` on, which grow at the end as items occupy cells further down.
    rows: Vec<OccupationGridRow>,
    first_row: i32,
    min_column_index: i32,
    // NB: max < min means the axis has no tracks at all; an axis with no explicit tracks starts
    //     out as max = -1 and only grows when items actually occupy it.
    max_column_index: i32,
    min_row_index: i32,
    max_row_index: i32,
}

impl OccupationGrid {
    /// An occupation grid whose rows are stored from `first_row` on, which should be the first row an item occupies.
    pub(crate) fn new(column_count: usize, row_count: usize, first_row: i32) -> Self {
        Self {
            rows: Vec::new(),
            first_row,
            min_column_index: 0,
            max_column_index: column_count as i32 - 1,
            min_row_index: 0,
            max_row_index: row_count as i32 - 1,
        }
    }

    fn row(&self, row: i32) -> Option<&OccupationGridRow> {
        self.rows.get(usize::try_from(row.checked_sub(self.first_row)?).ok()?)
    }

    fn rows_mut(&mut self, rows: Range<i32>) -> &mut [OccupationGridRow] {
        if rows.start < self.first_row {
            let missing_row_count = (self.first_row - rows.start) as usize;
            self.rows.splice(
                0..0,
                std::iter::repeat_with(OccupationGridRow::default).take(missing_row_count),
            );
            self.first_row = rows.start;
        }
        let start = (rows.start - self.first_row) as usize;
        let end = (rows.end - self.first_row) as usize;
        if self.rows.len() < end {
            self.rows.resize_with(end, OccupationGridRow::default);
        }
        &mut self.rows[start..end]
    }

    pub(crate) fn set_occupied(&mut self, column_start: i32, column_end: i32, row_start: i32, row_end: i32) {
        if column_start >= column_end || row_start >= row_end {
            return;
        }
        self.min_column_index = self.min_column_index.min(column_start);
        self.max_column_index = self.max_column_index.max(column_end - 1);
        self.min_row_index = self.min_row_index.min(row_start);
        self.max_row_index = self.max_row_index.max(row_end - 1);
        for row in self.rows_mut(row_start..row_end) {
            row.occupy(column_start..column_end);
        }
    }

    /// The end of an occupied range of columns that overlaps the area, if any does. Starting the area at any later
    /// column before that end overlaps the range too.
    fn end_of_occupied_columns_overlapping_area(
        &self,
        column_start: i32,
        row_start: i32,
        column_span: usize,
        row_span: usize,
    ) -> Option<i32> {
        if column_span == 0 {
            return None;
        }
        let columns = column_start..column_start + column_span as i32;
        (row_start..row_start + row_span as i32)
            .find_map(|row| self.row(row)?.end_of_occupied_columns_overlapping(&columns))
    }

    pub(crate) fn is_area_occupied(
        &self,
        column_start: i32,
        row_start: i32,
        column_span: usize,
        row_span: usize,
    ) -> bool {
        self.end_of_occupied_columns_overlapping_area(column_start, row_start, column_span, row_span)
            .is_some()
    }

    fn find_unoccupied_grid_area(&self, column: &mut i32, row: &mut i32, column_span: usize, row_span: usize) {
        // Columns are the inner (minor) axis, rows are the outer (major) axis.
        while *row <= self.max_row_index {
            while *column <= self.max_column_index {
                let minor_axis_fits = *column + column_span as i32 - 1 <= self.max_column_index;
                if !minor_axis_fits {
                    break;
                }
                match self.end_of_occupied_columns_overlapping_area(*column, *row, column_span, row_span) {
                    Some(end_of_occupied_columns) => *column = end_of_occupied_columns,
                    None => return,
                }
            }
            *row += 1;
            *column = self.min_column_index;
        }
    }

    fn column_past_items_locked_to_row(&self, row: i32) -> i32 {
        self.row(row).map_or(0, |row| row.column_past_items_locked_to_this_row)
    }

    fn set_column_past_items_locked_to_row(&mut self, row: i32, column: i32) {
        self.rows_mut(row..row + 1)[0].column_past_items_locked_to_this_row = column;
    }
}

fn record(grid: &mut OccupationGrid, output: &mut Vec<PlacedItem>, item: PlacementInput, row: i32, column: i32) {
    grid.set_occupied(
        column,
        column + item.column.span as i32,
        row,
        row + item.row.span as i32,
    );
    output.push(PlacedItem {
        id: item.id,
        row,
        row_span: item.row.span,
        column,
        column_span: item.column.span,
    });
}

pub(crate) fn place_items_with_grid(
    items: &[PlacementInput],
    explicit_column_count: usize,
    explicit_row_count: usize,
    flow: AutoFlowAxis,
    dense: bool,
) -> PlacementResult {
    if flow == AutoFlowAxis::Row {
        return place_items_in_row_flow(items, explicit_column_count, explicit_row_count, dense);
    }
    // NB: The algorithm for grid-auto-flow: column is the one for rows with the two axes swapped, so place the items
    //     of a transposed grid in rows and transpose the result back.
    let transposed = items
        .iter()
        .map(|item| PlacementInput {
            row: item.column,
            column: item.row,
            ..*item
        })
        .collect::<Vec<_>>();
    let result = place_items_in_row_flow(&transposed, explicit_row_count, explicit_column_count, dense);
    PlacementResult {
        items: result
            .items
            .into_iter()
            .map(|item| PlacedItem {
                id: item.id,
                row: item.column,
                row_span: item.column_span,
                column: item.row,
                column_span: item.row_span,
            })
            .collect(),
        column_count: result.row_count,
        row_count: result.column_count,
        explicit_column_start: result.explicit_row_start,
        explicit_row_start: result.explicit_column_start,
    }
}

fn place_items_in_row_flow(
    items: &[PlacementInput],
    explicit_column_count: usize,
    explicit_row_count: usize,
    dense: bool,
) -> PlacementResult {
    // https://drafts.csswg.org/css-grid/#overview-placement
    // 2.2. Placing Items
    // The contents of the grid container are organized into individual grid items (analogous to
    // flex items), which are then assigned to predefined areas in the grid. They can be explicitly
    // placed using coordinates through the grid-placement properties or implicitly placed into
    // empty areas using auto-placement.
    //
    // https://drafts.csswg.org/css-grid/#auto-placement-algo
    // 8.5. Grid Item Placement Algorithm
    let mut ordered_indices = (0..items.len()).collect::<Vec<_>>();
    ordered_indices.sort_by_key(|index| (items[*index].order, *index));

    let mut remaining = vec![true; items.len()];
    let first_occupied_row = items.iter().filter_map(|item| item.row.start).min().unwrap_or(0).min(0);
    let mut grid = OccupationGrid::new(explicit_column_count, explicit_row_count, first_occupied_row);
    let mut output = Vec::with_capacity(items.len());

    // FIXME: 0. Generate anonymous grid items

    // 1. Position items that are definite in both axes.
    // 1. Position anything that's not auto-positioned.
    for &index in &ordered_indices {
        let item = items[index];
        if let (Some(row), Some(column)) = (item.row.start, item.column.start) {
            record(&mut grid, &mut output, item, row, column);
            remaining[index] = false;
        }
    }

    // 2. Process the items locked to a given row.
    //    For each grid item with a definite row position (that is, the grid-row-start and grid-row-end properties
    //    define a definite grid position), in order-modified document order:
    //    "sparse" packing (default behavior)
    //        Set the column-start line of its placement to the earliest (smallest positive index) line index that
    //        ensures this item’s grid area will not overlap any occupied grid cells and that is past any grid items
    //        previously placed in this row by this step.
    //    "dense" packing (dense specified)
    //        Set the column-start line of its placement to the earliest (smallest positive index) line index that
    //        ensures this item’s grid area will not overlap any occupied grid cells.
    for &index in &ordered_indices {
        if !remaining[index] {
            continue;
        }
        let item = items[index];
        let Some(row) = item.row.start else {
            continue;
        };
        if item.column.start.is_some() {
            continue;
        }

        let mut column = if dense {
            0
        } else {
            grid.column_past_items_locked_to_row(row)
        };
        let mut found = false;
        while column <= grid.max_column_index {
            match grid.end_of_occupied_columns_overlapping_area(column, row, item.column.span, item.row.span) {
                Some(end_of_occupied_columns) => column = end_of_occupied_columns,
                None => {
                    found = true;
                    break;
                }
            }
        }
        if !found {
            column = grid.max_column_index + 1;
        }
        grid.set_column_past_items_locked_to_row(row, column + item.column.span as i32);
        record(&mut grid, &mut output, item, row, column);
        remaining[index] = false;
    }

    // 3. Make the implicit grid wide enough for every auto-column span.
    // 3. Determine the columns in the implicit grid.
    // NOTE: "implicit grid" here is the same as the m_occupation_grid

    // 3.1. Start with the columns from the explicit grid.
    // NOTE: Done in step 1.

    // 3.2. Among all the items with a definite column position (explicitly positioned items, items
    // positioned in the previous step, and items not yet positioned but with a definite column) add
    // columns to the beginning and end of the implicit grid as necessary to accommodate those items.
    // NOTE: "Explicitly positioned items" and "items positioned in the previous step" already widened
    // the implicit grid in step 1 and 2, respectively; only "items not yet positioned but with a
    // definite column" are handled here. This must happen before step 4, or auto-positioned items
    // that precede them in order would wrap in a too-narrow implicit grid.

    // 3.3. If the largest column span among all the items without a definite column position is larger
    // than the width of the implicit grid, add columns to the end of the implicit grid to accommodate
    // that column span.
    for &index in &ordered_indices {
        if !remaining[index] {
            continue;
        }
        let item = items[index];
        if let Some(column) = item.column.start {
            grid.min_column_index = grid.min_column_index.min(column);
            grid.max_column_index = grid.max_column_index.max(column + item.column.span as i32 - 1);
        } else {
            grid.max_column_index = grid.max_column_index.max(item.column.span as i32 - 1);
        }
    }

    // 4. Position the remaining items in order-modified document order.
    // 4. Position the remaining grid items.
    // For each grid item that hasn't been positioned by the previous steps, in order-modified document
    // order:
    // Initially the auto-placement cursor is set to the start-most row and column lines in the implicit grid.
    let mut cursor_column = grid.min_column_index;
    let mut cursor_row = grid.min_row_index;
    for &index in &ordered_indices {
        if !remaining[index] {
            continue;
        }
        let item = items[index];
        if let Some(column) = item.column.start {
            // 4.1.1 / 4.2.1: Item with definite column position.
            if dense {
                // Dense: reset row cursor to start of implicit grid.
                cursor_row = grid.min_row_index;
            } else if column < cursor_column {
                // Sparse: if column moved backward, bump row.
                cursor_row += 1;
            }
            cursor_column = column;
            // https://drafts.csswg.org/css-grid-2/#auto-placement-algo
            // Increment the auto-placement cursor's row position until a value is found
            // where the grid item does not overlap any occupied grid cells (creating
            // new rows in the implicit grid as necessary).
            //
            // https://drafts.csswg.org/css-grid-2/#subgrid-implicit
            // The subgrid does not have any implicit grid tracks in the subgridded
            // dimension(s). Hypothetical implicit grid lines are used to resolve
            // placement as usual when the explicit grid does not have enough lines;
            // however each grid item's grid area is clamped to the subgrid's explicit
            // grid.
            while grid.is_area_occupied(cursor_column, cursor_row, item.column.span, item.row.span) {
                cursor_row += 1;
            }
            record(&mut grid, &mut output, item, cursor_row, cursor_column);
        } else {
            // 4.1.2 / 4.2.2: Item with auto position in both axes.
            if dense {
                // Dense: reset cursor to start of implicit grid.
                cursor_column = grid.min_column_index;
                cursor_row = grid.min_row_index;
            }
            // 4.1.2.1. Increment the column position of the auto-placement cursor until either this item's grid
            // area does not overlap any occupied grid cells, or the cursor's column position, plus the item's
            // column span, overflow the number of columns in the implicit grid, as determined earlier in this
            // algorithm.
            grid.find_unoccupied_grid_area(&mut cursor_column, &mut cursor_row, item.column.span, item.row.span);
            // 4.1.2.2. If a non-overlapping position was found in the previous step, set the item's row-start
            // and column-start lines to the cursor's position. Otherwise, increment the auto-placement cursor's
            // row position (creating new rows in the implicit grid as necessary), set its column position to the
            // start-most column line in the implicit grid, and return to the previous step.
            let column = cursor_column;
            let row = cursor_row;
            // NB: The cursor's row position must stay at the item's start line, so that subsequent items keep packing
            //     into the same row before moving on. Only advance the column position past the item.
            cursor_column += item.column.span as i32;
            record(&mut grid, &mut output, item, row, column);
        }
    }

    let explicit_column_start = grid.min_column_index.unsigned_abs() as usize;
    let explicit_row_start = grid.min_row_index.unsigned_abs() as usize;
    // NB: An axis can end up with zero tracks (explicit list is none and no items occupy it);
    //     no phantom track may be invented for it, so the resolved value can serialize as none.
    let column_count = (grid.max_column_index - grid.min_column_index + 1).max(0) as usize;
    let row_count = (grid.max_row_index - grid.min_row_index + 1).max(0) as usize;
    for item in &mut output {
        item.row -= grid.min_row_index;
        item.column -= grid.min_column_index;
    }
    // NOTE: When final implicit grid sizes are known, we can offset their positions so leftmost grid track has 0 index.
    PlacementResult {
        items: output,
        column_count,
        row_count,
        explicit_column_start,
        explicit_row_start,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Column,
    Row,
}

impl Axis {
    fn is_column(self) -> bool {
        self == Self::Column
    }

    // Picks whichever of the two per-axis values belongs to this axis.
    fn select<T>(self, column: T, row: T) -> T {
        if self.is_column() { column } else { row }
    }

    fn sizing_axis(self) -> SizingAxis {
        self.select(SizingAxis::Inline, SizingAxis::Block)
    }

    fn opposite(self) -> Self {
        self.select(Self::Row, Self::Column)
    }
}

/// What a grid keeps of an item it laid out: the baselines of the item's contents, and where it placed the item.
#[derive(Clone, Copy)]
struct LaidOutGridItem {
    content_baselines: DerivedBaselines,
    /// For an item that establishes an orthogonal flow, its baselines along the horizontal axis of the grid's frame.
    orthogonal_flow_baselines: Option<DerivedBaselines>,
    /// The offset of the item's content box in the grid container, once the grid placed it.
    content_offset: Option<FfiCssPixelPoint>,
}

#[derive(Clone, Copy)]
struct GridItemInputs<'pass> {
    style: StyleValues<'pass>,
    item_preferred_width: &'pass ComputedSize,
    item_preferred_height: &'pass ComputedSize,
    /// The item's alignment in each axis, where Start and End are the left/top and right/bottom sides of its grid area,
    /// as the item's margins, borders and padding are laid out.
    column_alignment: SelfAlignment,
    row_alignment: SelfAlignment,
    is_replaced_box: bool,
    keeps_replaced_size_under_normal_alignment: bool,
    is_table_wrapper: bool,
    is_scroll_container: bool,
    children_are_inline: bool,
    uses_button_layout: bool,
    is_text_input: bool,
    is_slider: bool,
    display: FfiDisplay,
    preferred_aspect_ratio: Option<formatting_context::PixelFraction>,
    auto_content_size: formatting_context::ReplacedIntrinsicSize,
    establishes_orthogonal_flow: bool,
}

impl GridItemInputs<'_> {
    fn is_replaced_box(&self) -> bool {
        self.is_replaced_box
    }

    fn keeps_replaced_size_under_normal_alignment(&self) -> bool {
        self.keeps_replaced_size_under_normal_alignment
    }

    fn is_table_wrapper(&self) -> bool {
        self.is_table_wrapper
    }

    fn is_scroll_container(&self) -> bool {
        self.is_scroll_container
    }

    fn children_are_inline(&self) -> bool {
        self.children_are_inline
    }

    fn uses_button_layout(&self) -> bool {
        self.uses_button_layout
    }

    fn is_text_input(&self) -> bool {
        self.is_text_input
    }

    fn is_slider(&self) -> bool {
        self.is_slider
    }

    fn display(&self) -> FfiDisplay {
        self.display
    }

    fn preferred_aspect_ratio(&self) -> Option<formatting_context::PixelFraction> {
        self.preferred_aspect_ratio
    }

    fn has_preferred_aspect_ratio(&self) -> bool {
        self.preferred_aspect_ratio.is_some()
    }

    fn auto_content_size(&self) -> formatting_context::ReplacedIntrinsicSize {
        self.auto_content_size
    }
}

/// What a grid keeps for each grid item it collected, at the item's collected index.
struct CollectedGridItem<'pass> {
    box_: Node,
    inputs: GridItemInputs<'pass>,
    /// The input cells of the item as this grid sizes it, which the item's run takes.
    cells: Cell<used_values::RootInputCells>,
    /// What this grid keeps of the item once it laid the item out.
    laid_out: Cell<Option<LaidOutGridItem>>,
    /// The space aligning the item in its columns and in its rows puts in the margins of `cells`.
    alignment: Cell<[AlignmentSpace; 2]>,
}

#[derive(Clone, Copy)]
struct GridItem {
    box_: Node,
    /// The index of the item in the grid's collected items.
    collected_index: u32,
    row: i32,
    row_span: usize,
    column: i32,
    column_span: usize,
    // Accumulated while projecting a nested subgrid item into an ancestor's track
    // sizing without modifying the cells the nested grid context holds for the item.
    extra_margin_top: CssPixels,
    extra_margin_right: CssPixels,
    extra_margin_bottom: CssPixels,
    extra_margin_left: CssPixels,
    // Whether the item is a subgrid in its columns but not its rows, resolved once at placement since every row-axis
    // sizing step asks.
    is_column_only_subgrid: bool,
    // The block size transferred through the item's aspect ratio before the automatic minimum size grew it to fit the
    // content. The content resolves percentages against it.
    block_size_transferred_through_aspect_ratio: Option<CssPixels>,
    // Whether the item of a grid lanes container has an automatic grid position in the grid axis.
    is_auto_placed_in_grid_lanes: bool,
    // Where the item of a grid lanes container is placed in the stacking axis, once it is.
    grid_lanes_stacking_area: Option<StackingAxisArea>,
}

impl GridItem {
    fn placement(self) -> GridItemPlacement {
        GridItemPlacement {
            row: self.row,
            row_span: self.row_span,
            column: self.column,
            column_span: self.column_span,
            extra_margin_top: self.extra_margin_top,
            extra_margin_right: self.extra_margin_right,
            extra_margin_bottom: self.extra_margin_bottom,
            extra_margin_left: self.extra_margin_left,
        }
    }

    fn position(self, axis: Axis) -> i32 {
        self.placement().position(axis)
    }

    fn span(self, axis: Axis) -> usize {
        self.placement().span(axis)
    }

    fn set_position(&mut self, axis: Axis, position: i32, span: usize) {
        if axis.is_column() {
            self.column = position;
            self.column_span = span;
        } else {
            self.row = position;
            self.row_span = span;
        }
    }
}

/// What a column subgrid's measured block size depends on, beyond its own content: its inline size, the percentage
/// bases it's measured with, the sizes of its parent grid's columns and gaps, and the extra margins its edges carry
/// from the parent.
#[derive(Clone, PartialEq, Eq, Hash)]
struct SubgridBlockSizeKey {
    subgrid: Node,
    inline_size: Option<i32>,
    percentage_bases: [Option<i32>; 3],
    parent_column_and_gap_sizes: Vec<i32>,
    extra_margins: [i32; 4],
}

/// Block sizes measured for column subgrids during one run of an independent grid, shared by every subgrid context
/// nested under it — so a nest of subgrids measures each one once per key, rather than once per request at
/// every level of the nest, which grows exponentially with its depth.
// NB: A grid measures its column subgrids ahead on other threads, whose nested subgrids share the memo too. No thread
//     holds the lock while it measures.
#[derive(Clone, Default)]
struct SubgridBlockSizeMemo(std::sync::Arc<std::sync::Mutex<HashMap<SubgridBlockSizeKey, MeasuredSubgridBlockSize>>>);

struct MeasuredSubgridBlockSize {
    size: CssPixels,
    /// What a measurement made ahead found out for the host, which the first run that asks for the size takes in, as it
    /// would have if it had measured the size itself.
    unreported_host_findings: Option<Box<run_state::HostFindings>>,
}

impl SubgridBlockSizeMemo {
    fn measurements(&self) -> std::sync::MutexGuard<'_, HashMap<SubgridBlockSizeKey, MeasuredSubgridBlockSize>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn holds(&self, key: &SubgridBlockSizeKey) -> bool {
        self.measurements().contains_key(key)
    }

    fn get(&self, key: &SubgridBlockSizeKey, pass: &LayoutPass<'_>) -> Option<CssPixels> {
        let (size, host_findings) = {
            let mut measurements = self.measurements();
            let measured = measurements.get_mut(key)?;
            (measured.size, measured.unreported_host_findings.take())
        };
        pass.receive_host_findings(host_findings);
        Some(size)
    }

    fn keep(&self, key: SubgridBlockSizeKey, measured: MeasuredSubgridBlockSize) {
        self.measurements().insert(key, measured);
    }
}

pub(crate) struct GridFormattingContext<'pass> {
    run: FormattingContextRun<'pass>,
    /// What the grid container's fragment shows of its tracks, where the run builds fragments.
    root_payload: fragment_tree::GridPayload,
    /// The cells of the grid container, in the frame its items are laid out in. The grid does not resize its container,
    /// but takes it again after the run sizes the container's own box.
    container_cells: Cell<used_values::RootInputCells>,
    container_constraints_for_cells: Cell<
        Option<(
            used_values::RootInputCells,
            ContainingBlockConstraints,
            ContainingBlockConstraints,
        )>,
    >,
    /// The inline layout of the table box inside a table wrapper item, as resolving the wrapper's inline size last
    /// found it, which the item's run can reuse.
    table_inline_layout_of_item: Cell<Option<(Node, std::sync::Arc<table_formatting_context::TableInlineLayout>)>>,
    derived_baselines_of_root_box: DerivedBaselines,
    container_style: StyleValues<'pass>,
    parent_grid: Option<ParentGridData<'pass>>,
    available_space: Option<AvailableSpace>,
    layout_input: Option<LayoutInput>,
    column_lines: Vec<Vec<LineName>>,
    row_lines: Vec<Vec<LineName>>,
    columns: Vec<Track<'pass>>,
    rows: Vec<Track<'pass>>,
    column_gaps: Vec<Track<'pass>>,
    row_gaps: Vec<Track<'pass>>,
    items: Vec<GridItem>,
    /// Every grid item in document order, which a GridItem indexes with its collected index.
    collected_items: Vec<CollectedGridItem<'pass>>,
    in_flow_items_margin_box_block_extent: Option<CssPixels>,
    explicit_column_line_count: usize,
    explicit_row_line_count: usize,
    explicit_column_start: usize,
    explicit_row_start: usize,
    subgridded_columns: bool,
    subgridded_rows: bool,
    // Set when this subgrid is measured after its parent grid has resolved its columns, so the subgrid takes their
    // final sizes rather than contributing to them.
    //
    // https://drafts.csswg.org/css-grid-2/#subgrid-tracks
    // ... its track sizes are governed by the parent grid.
    inherits_resolved_parent_columns: bool,
    subgrid_tracks_act_empty: bool,
    /// The baselines that the items of this grid's subgrids share in each row, as the rows were last sized.
    row_baselines_of_subgrid_items: RefCell<SharedRowBaselines>,
    /// The baselines that all of the items aligned by them share in each row, as the rows were last sized, which this
    /// grid's subgrids align their own items with.
    row_baselines_for_subgrids: RefCell<SharedRowBaselines>,
    // Created on first use, so a grid with no subgrids in it never allocates one.
    subgrid_block_size_memo: std::cell::OnceCell<SubgridBlockSizeMemo>,
    automatic_content_block_size: CssPixels,
    /// Whether the tracks are sized as if the grid had no items, for the intrinsic sizes of a size containment box.
    ignores_items: bool,
    row_alignment_container_size: CssPixels,
    use_row_alignment_container_size: bool,
    /// The gaps resolve_track_spacing() resolved against the final size of the grid container, before content
    /// distribution, once it has run for each axis.
    resolved_column_gutter_size: Option<CssPixels>,
    resolved_row_gutter_size: Option<CssPixels>,
    // Set once the rows are sized, so that the columns can be resolved again with percentage heights resolved against
    // them.
    use_row_sizes_for_column_percentages: bool,
    // Whether resolving column item sizes transfers the stretched block sizes of replaced items to their inline sizes.
    transfer_stretched_block_sizes: bool,
    // Whether the grid's columns run vertically and its rows horizontally, as they do in a vertical writing mode.
    grid_axes_are_transposed: bool,
    // Whether the Column and Row axes run from right to left and from bottom to top, respectively.
    columns_are_reversed: bool,
    rows_are_reversed: bool,
    // Set when the grid container is a grid lanes container.
    lanes: Option<GridLanes>,
    maximum_inline_size_resolved_by_caller: Option<CssPixels>,
    item_runs_offered_to_row_measurements: Option<RowMeasurementsAhead>,
    last_found_item_index: Cell<usize>,
    items_to_fork: OnceCell<Vec<usize>>,
    /// The content inline sizes of the row-only subgrids among the items, measured with this grid as their parent
    /// grid. They are kept across the runs of this grid, keyed by what they depend on from it.
    row_only_subgrid_content_inline_sizes:
        std::cell::RefCell<Vec<(RowOnlySubgridContentInlineSizesKey, sizing_context::ContentSizes)>>,
}

/// What the content inline sizes of a row-only subgrid depend on, beyond its own content: the percentage bases it's
/// measured with, where it's placed in its parent grid, and the parent grid's lines, which place its items.
#[derive(Clone, PartialEq)]
struct RowOnlySubgridContentInlineSizesKey {
    subgrid: Node,
    constraints: ContainingBlockConstraints,
    placement: GridItemPlacement,
    column_lines: Vec<Vec<LineName>>,
    row_lines: Vec<Vec<LineName>>,
}

impl formatting_context::ChildRunShapes for GridFormattingContext<'_> {
    fn child_run_shape_at(
        &self,
        node: Node,
        inline_size: CssPixels,
        constraints: ContainingBlockConstraints,
    ) -> Option<formatting_context::ChildRunShape> {
        let measurements_ahead = self.item_runs_offered_to_row_measurements?;
        let item = self.items[self.index_of_item(node)?];
        if !self.item_block_size_is_measured_ahead(item, measurements_ahead)
            || formatting_context::formatting_context_type_created_by_box(self.facts(node))
                != Some(formatting_context::FormattingContextType::Block)
            || !formatting_context::item_is_block_container_whose_committing_run_can_adopt_its_measurement(
                &self.sizing(),
                node,
            )
        {
            return None;
        }
        Some(self.item_run_shape(item)).filter(|shape| shape.lays_out_at(inline_size, constraints))
    }

    fn child_content_inline_sizes(
        &self,
        node: Node,
        constraints: ContainingBlockConstraints,
    ) -> Option<sizing_context::ContentSizes> {
        let item = self.items[self.index_of_item(node)?];
        if !self.grid_item_is_subgridded(item, Axis::Row) || self.grid_item_is_subgridded(item, Axis::Column) {
            return None;
        }
        Some(self.row_only_subgrid_content_inline_sizes(item, constraints))
    }
}

#[derive(Clone, Copy)]
enum ItemRowArea {
    NotYetSized,
    SizedAt(CssPixels),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowMeasurementsAhead {
    RowTrackSizingAndItemBlockSizes,
    ItemBlockSizesOnly,
}

#[derive(Clone, Copy, PartialEq)]
struct GridItemPlacement {
    row: i32,
    row_span: usize,
    column: i32,
    column_span: usize,
    extra_margin_top: CssPixels,
    extra_margin_right: CssPixels,
    extra_margin_bottom: CssPixels,
    extra_margin_left: CssPixels,
}

impl GridItemPlacement {
    fn position(self, axis: Axis) -> i32 {
        if axis.is_column() { self.column } else { self.row }
    }

    fn span(self, axis: Axis) -> usize {
        axis.select(self.column_span, self.row_span)
    }
}

struct AxisTrackOffsets {
    sum_of_tracks_and_gaps: CssPixels,
    aligned_offset_after_interleaved_entries: Vec<CssPixels>,
}

impl AxisTrackOffsets {
    fn aligned_offset_after(&self, interleaved_entry_count: i32) -> CssPixels {
        let offsets = &self.aligned_offset_after_interleaved_entries;
        offsets[(interleaved_entry_count.max(0) as usize).min(offsets.len() - 1)]
    }
}

struct GridTrackOffsets {
    columns: AxisTrackOffsets,
    rows: AxisTrackOffsets,
}

impl GridTrackOffsets {
    fn axis(&self, axis: Axis) -> &AxisTrackOffsets {
        axis.select(&self.columns, &self.rows)
    }
}

// OPTIMIZATION: The lines and tracks are borrowed. A grid of many rows can have a subgrid in each of them, and a copy
//               for each would take time that grows with the square of the number of rows.
#[derive(Clone)]
struct ParentGridData<'pass> {
    placement_of_this_container: Option<GridItemPlacement>,
    column_lines: &'pass [Vec<LineName>],
    row_lines: &'pass [Vec<LineName>],
    columns: &'pass [Track<'pass>],
    rows: &'pass [Track<'pass>],
    column_gaps: &'pass [Track<'pass>],
    row_gaps: &'pass [Track<'pass>],
    column_tracks_are_reversed: bool,
    row_tracks_are_reversed: bool,
    /// The size of the parent grid's own gutters, which a subgrid with a normal gap has too.
    column_gutter_size: CssPixels,
    row_gutter_size: CssPixels,
    /// The size of the gutters that the grid owning the parent grid's tracks specifies between them.
    column_track_gutter_size: CssPixels,
    row_track_gutter_size: CssPixels,
    /// The frame the parent grid lays out in, which its axes and sides are relative to.
    frame: geometry::Frame,
    /// The baselines shared in the rows of the parent grid that this container spans, from the first of them.
    row_baselines: SharedRowBaselines,
}

impl<'pass> ParentGridData<'pass> {
    fn for_child_container(parent: &'pass GridFormattingContext<'_>, child_container: Node) -> Self {
        let placement = parent
            .index_of_item(child_container)
            .map(|index| parent.items[index].placement());
        Self {
            placement_of_this_container: placement,
            column_lines: &parent.column_lines,
            row_lines: &parent.row_lines,
            columns: &parent.columns,
            rows: &parent.rows,
            column_gaps: &parent.column_gaps,
            row_gaps: &parent.row_gaps,
            column_tracks_are_reversed: parent.tracks_are_reversed(Axis::Column),
            row_tracks_are_reversed: parent.tracks_are_reversed(Axis::Row),
            column_gutter_size: parent.gutter_size(Axis::Column),
            row_gutter_size: parent.gutter_size(Axis::Row),
            column_track_gutter_size: parent.track_gutter_size(Axis::Column),
            row_track_gutter_size: parent.track_gutter_size(Axis::Row),
            frame: parent.run.pass.frame,
            row_baselines: placement
                .map(|placement| parent.row_baselines_shared_with_subgrid_at(placement))
                .unwrap_or_default(),
        }
    }
}

/// What a subgrid takes from the grid it is an item of: that grid's lines and tracks as they are when the subgrid is
/// laid out, and the block sizes measured for column subgrids in the run of the independent grid above both.
#[derive(Clone)]
pub(crate) struct SubgridParent<'pass> {
    grid: ParentGridData<'pass>,
    block_size_memo: SubgridBlockSizeMemo,
}

impl SubgridParent<'_> {
    pub(super) fn for_fieldset_content(&self, frame: geometry::Frame, edges: geometry::Sides) -> Self {
        let mut parent = self.clone();
        if let Some(placement) = &mut parent.grid.placement_of_this_container {
            let edges = edges.in_frame(frame, parent.grid.frame);
            placement.extra_margin_top += edges.top;
            placement.extra_margin_right += edges.right;
            placement.extra_margin_bottom += edges.bottom;
            placement.extra_margin_left += edges.left;
        }
        parent
    }
}

/// What measuring the content block size of a column subgrid takes from its parent grid. It borrows nothing of the
/// parent grid that is not Sync, so any thread can measure the subgrid while the parent grid waits.
struct ColumnSubgridMeasurement<'grid> {
    subgrid: Node,
    parent: Option<SubgridParent<'grid>>,
    cells: used_values::RootInputCells,
    inline_size: AvailableSize,
    constraints: ContainingBlockConstraints,
    /// The run that lays out the subgrid where it is a fieldset with a rendered legend.
    run_of_fieldset_with_legend: Option<formatting_context::RunRequest>,
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<ColumnSubgridMeasurement<'static>>();
};

impl ColumnSubgridMeasurement<'_> {
    fn measure(self, pass: LayoutPass<'_>) -> CssPixels {
        if let Some(request) = self.run_of_fieldset_with_legend {
            let side = formatting_context::RunSideInputs {
                subgrid_parent: self.parent.as_ref(),
                ..Default::default()
            };
            return formatting_context::run_formatting_context(pass, request, side)
                .result()
                .expect("the fieldset establishes a block formatting context")
                .automatic_content_block_size;
        }
        measure_subgrid_of_parent(pass, self.subgrid, self.cells, self.parent.as_ref(), |context, _| {
            // The parent grid's columns are already sized, so the subgrid's content is laid out in those final widths.
            context.inherits_resolved_parent_columns = true;
            context.measure_content_block_size(self.inline_size, self.constraints)
        })
    }
}

/// Runs `measure` on a scratch grid context for `subgrid`, an item with the input cells `cells`, that has the grid of
/// `parent` as its parent grid.
fn measure_subgrid_of_parent<R>(
    pass: LayoutPass<'_>,
    subgrid: Node,
    cells: used_values::RootInputCells,
    parent: Option<&SubgridParent<'_>>,
    measure: impl for<'a> FnOnce(&mut GridFormattingContext<'a>, &FormattingContextRun<'a>) -> R,
) -> R {
    let scratch_root = used_values::RootInputCells {
        has_definite_block_size_only_for_button_content_alignment: false,
        uses_collapsing_borders_model: false,
        is_collapsed_borders_table_box: false,
        ..cells
    };
    let container = NodeFacts::new(&pass, subgrid)
        .fieldset_content_wrapper()
        .unwrap_or(subgrid);
    let containing_block = pass.in_flow_containing_block(container);
    RunState::with_root(pass, container, containing_block, None, |state, pass| {
        let scratch_run = FormattingContextRun::new(
            state,
            container,
            pass,
            formatting_context::RunMode::Measure,
            false,
            None,
        );
        let mut context = GridFormattingContext::new(&scratch_run, scratch_root, parent);
        context.subgrid_tracks_act_empty = true;
        measure(&mut context, &scratch_run)
    })
}

/// Conservative superset of is_subgridded() for callers outside a live grid run
/// (the fc-run-cache probe): a declared subgrid axis counts regardless of the
/// parent-grid placement check only a run in progress can make.
pub(super) fn grid_template_declares_a_subgrid_axis(pass: &LayoutPass<'_>, box_: Node) -> bool {
    let grid_style = pass.style_view(box_).grid_values();
    grid_style.template_columns.is_subgrid || grid_style.template_rows.is_subgrid
}

impl<'pass> formatting_context::FormattingContextAlgorithm<'pass> for GridFormattingContext<'pass> {
    fn lay_out(
        &mut self,
        run: &FormattingContextRun<'pass>,
        input: formatting_context::AlgorithmInput<'_>,
    ) -> formatting_context::AlgorithmOutput {
        self.run(run, input.body_input);
        let mut root_payload = fragment_tree::PendingPayload::default();
        let grid_payload = std::mem::take(&mut self.root_payload);
        if grid_payload.layout_data.is_some() || grid_payload.used_tracks.is_some() {
            root_payload.set(fragment_tree::FcPayload::Grid(grid_payload));
        }
        formatting_context::AlgorithmOutput::of_root(
            formatting_context::ChildLayoutResult {
                automatic_content_block_size: self.automatic_content_block_size(),
                baselines: self.derived_baselines_of_root_box(),
                ..formatting_context::ChildLayoutResult::default()
            }
            .with_rare(|rare| {
                rare.in_flow_children_margin_box_block_extent = self.in_flow_items_margin_box_block_extent;
            }),
            input.root_cells,
        )
        .with_root_payload(root_payload)
    }

    fn after_root_is_dimensioned(
        &self,
        _run: &FormattingContextRun<'pass>,
        root_cells_in_own_frame: used_values::RootInputCells,
    ) -> formatting_context::AfterDimensioning {
        self.parent_did_dimension(root_cells_in_own_frame);
        formatting_context::AfterDimensioning::LaysOutAbsposContainedByRoot
    }
}

impl<'pass> GridFormattingContext<'pass> {
    pub(crate) fn new(
        run: &FormattingContextRun<'pass>,
        container_cells: used_values::RootInputCells,
        subgrid_parent: Option<&SubgridParent<'pass>>,
    ) -> Self {
        let grid_container = run.box_;
        let container_style = StyleValues::for_node(&run.pass, grid_container);
        Self {
            run: run.clone(),
            container_cells: Cell::new(container_cells),
            container_constraints_for_cells: Cell::new(None),
            root_payload: fragment_tree::GridPayload::default(),
            derived_baselines_of_root_box: DerivedBaselines::default(),
            container_style,
            parent_grid: subgrid_parent.map(|parent| parent.grid.clone()),
            available_space: None,
            layout_input: None,
            column_lines: Vec::new(),
            row_lines: Vec::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            column_gaps: Vec::new(),
            row_gaps: Vec::new(),
            items: Vec::new(),
            explicit_column_line_count: 0,
            explicit_row_line_count: 0,
            explicit_column_start: 0,
            explicit_row_start: 0,
            subgridded_columns: false,
            subgridded_rows: false,
            inherits_resolved_parent_columns: false,
            subgrid_tracks_act_empty: false,
            row_baselines_of_subgrid_items: RefCell::default(),
            row_baselines_for_subgrids: RefCell::default(),
            subgrid_block_size_memo: subgrid_parent
                .map(|parent| std::cell::OnceCell::from(parent.block_size_memo.clone()))
                .unwrap_or_default(),
            automatic_content_block_size: CssPixels::default(),
            ignores_items: false,
            row_alignment_container_size: CssPixels::default(),
            use_row_alignment_container_size: false,
            resolved_column_gutter_size: None,
            resolved_row_gutter_size: None,
            use_row_sizes_for_column_percentages: false,
            transfer_stretched_block_sizes: false,
            grid_axes_are_transposed: geometry::Frame::of(container_style.writing_mode())
                .is_orthogonal_to(run.pass.frame),
            columns_are_reversed: !geometry::start_is_low_side_in_frame(
                run.pass.frame,
                container_style.writing_mode(),
                container_style.direction(),
                true,
            ),
            rows_are_reversed: !geometry::start_is_low_side_in_frame(
                run.pass.frame,
                container_style.writing_mode(),
                container_style.direction(),
                false,
            ),
            maximum_inline_size_resolved_by_caller: None,
            item_runs_offered_to_row_measurements: None,
            last_found_item_index: Cell::new(0),
            items_to_fork: OnceCell::new(),
            row_only_subgrid_content_inline_sizes: std::cell::RefCell::new(Vec::new()),
            collected_items: Vec::new(),
            table_inline_layout_of_item: Cell::new(None),
            in_flow_items_margin_box_block_extent: None,
            lanes: None,
        }
    }

    fn reset_for_run(&mut self, input: LayoutInput) {
        if self.parent_grid.is_none() {
            // A subgrid shares its parent grid's memo, so only an independent grid starts a fresh one.
            self.subgrid_block_size_memo = std::cell::OnceCell::new();
        }
        self.available_space = Some(input.available_space);
        self.layout_input = Some(input);
        self.maximum_inline_size_resolved_by_caller = None;
        self.item_runs_offered_to_row_measurements = None;
        self.column_lines.clear();
        self.row_lines.clear();
        self.columns.clear();
        self.rows.clear();
        self.column_gaps.clear();
        self.row_gaps.clear();
        self.items.clear();
        self.items_to_fork.take();
        self.explicit_column_line_count = 0;
        self.explicit_row_line_count = 0;
        self.explicit_column_start = 0;
        self.explicit_row_start = 0;
        self.subgridded_columns = false;
        self.subgridded_rows = false;
        self.automatic_content_block_size = CssPixels::default();
        self.row_alignment_container_size = CssPixels::default();
        self.use_row_alignment_container_size = false;
        self.resolved_column_gutter_size = None;
        self.resolved_row_gutter_size = None;
        self.use_row_sizes_for_column_percentages = false;
        // NB: Without its items, a grid lanes container is a grid with no explicit tracks in its stacking axis.
        self.lanes = if self.ignores_items {
            None
        } else {
            self.grid_lanes_for_container()
        };
    }

    fn subgrid_block_size_memo(&self) -> &SubgridBlockSizeMemo {
        self.subgrid_block_size_memo.get_or_init(SubgridBlockSizeMemo::default)
    }

    /// What `child`, an item of this grid laid out in a grid formatting context of its own, takes from this grid as
    /// its parent grid, where it declares a subgrid axis.
    pub(crate) fn subgrid_parent_of(&self, child: Node) -> Option<SubgridParent<'_>> {
        (grid_template_declares_a_subgrid_axis(&self.run.pass, child) && self.can_be_subgrid(child)).then(|| {
            SubgridParent {
                grid: ParentGridData::for_child_container(self, child),
                block_size_memo: self.subgrid_block_size_memo().clone(),
            }
        })
    }

    #[inline]
    #[track_caller]
    fn collected_item(&self, item: GridItem) -> &CollectedGridItem<'pass> {
        let collected = &self.collected_items[item.collected_index as usize];
        debug_assert!(collected.box_ == item.box_, "a grid item is one this grid collected");
        collected
    }

    fn cells_of(&self, item: GridItem) -> used_values::RootInputCells {
        self.collected_item(item).cells.get()
    }

    fn item_inputs(&self, item: GridItem) -> &GridItemInputs<'pass> {
        &self.collected_item(item).inputs
    }

    fn item_style(&self, item: GridItem) -> StyleValues<'pass> {
        self.item_inputs(item).style
    }

    fn item_facts(&self, item: GridItem) -> &GridItemInputs<'pass> {
        self.item_inputs(item)
    }

    fn item_establishes_orthogonal_flow(&self, item: GridItem) -> bool {
        self.item_inputs(item).establishes_orthogonal_flow
    }

    fn resolve_item_inputs(&self, node: Node) -> GridItemInputs<'pass> {
        let style = self.style(node);
        let facts = self.facts(node);
        let is_table_wrapper = facts.is_table_wrapper();
        // https://drafts.csswg.org/css-grid-2/#grid-items
        // The width and height of a display: table grid item apply to the table box inside its wrapper.
        let style_of_preferred_size = if is_table_wrapper {
            self.style(self.sizing().table_box_inside_wrapper(node))
        } else {
            style
        };
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        let preferred_size = |axis: Axis, size: &'pass ComputedSize| {
            if self.node_is_subgridded(node, axis) {
                auto_computed_size()
            } else {
                size
            }
        };
        GridItemInputs {
            style,
            item_preferred_width: preferred_size(Axis::Column, style_of_preferred_size.width()),
            item_preferred_height: preferred_size(Axis::Row, style_of_preferred_size.height()),
            column_alignment: self.item_alignment_of(node, Axis::Column),
            row_alignment: self.item_alignment_of(node, Axis::Row),
            is_replaced_box: facts.is_replaced_box(),
            // https://drafts.csswg.org/css-grid-1/#grid-item-sizing
            // INTEROP: Other engines use replaced sizing for normal-aligned replaced items, even without a natural size
            //          or a preferred aspect ratio, rather than stretching them. Match that for leaf replaced boxes and
            //          SVG roots, while retaining our existing behavior for controls with children.
            keeps_replaced_size_under_normal_alignment: facts.is_replaced_box()
                && (!facts.is_replaced_box_with_children() || facts.is_svg_svg_box()),
            is_table_wrapper,
            is_scroll_container: facts.has_scrollable_overflow_for_sizing(),
            children_are_inline: facts.children_are_inline(),
            uses_button_layout: facts.uses_button_layout(),
            is_text_input: facts.is_text_input(),
            is_slider: facts.is_slider(),
            display: facts.display(),
            preferred_aspect_ratio: facts.preferred_aspect_ratio(),
            auto_content_size: facts.auto_content_size(),
            establishes_orthogonal_flow: self.sizing().establishes_orthogonal_flow(node),
        }
    }

    fn forget_alignment_space_of(&self, item: GridItem, axis: Axis) {
        let space = self.collected_item(item).alignment.get()[usize::from(!axis.is_column())];
        if space == AlignmentSpace::default() {
            return;
        }
        self.update_cells_of(item, |cells| {
            if axis.is_column() {
                cells.margin_left -= space.start;
                cells.margin_right -= space.end;
            } else {
                cells.margin_top -= space.start;
                cells.margin_bottom -= space.end;
            }
        });
        self.set_alignment_space_of(item, axis, AlignmentSpace::default());
    }

    fn set_alignment_space_of(&self, item: GridItem, axis: Axis, space: AlignmentSpace) {
        let alignment = &self.collected_item(item).alignment;
        let mut updated = alignment.get();
        updated[usize::from(!axis.is_column())] = space;
        alignment.set(updated);
    }

    fn update_cells_of(&self, item: GridItem, update: impl FnOnce(&mut used_values::RootInputCells)) {
        let cells = &self.collected_item(item).cells;
        let mut updated = cells.get();
        update(&mut updated);
        cells.set(updated);
    }

    #[inline]
    fn style(&self, node: Node) -> StyleValues<'pass> {
        StyleValues::for_node(&self.run.pass, node)
    }

    #[inline]
    fn facts(&self, node: Node) -> NodeFacts<'_> {
        NodeFacts::new(&self.run.pass, node)
    }

    /// The node's computed grid style group, read in place. The payload
    /// outlives the pass because the node's ComputedValues keep it alive and
    /// style containers are only replaced between passes.
    fn grid_style(&self, node: Node) -> &'pass GridValues {
        self.run.pass.style_view(node).grid_values()
    }

    /// Picks whichever of the per-grid-axis values (as in grid-template-columns and grid-template-rows) belongs to the
    /// given physical axis.
    // https://drafts.csswg.org/css-grid-2/#grid-concepts
    // NB: The grid's columns follow the grid container's inline axis and its rows its block axis. This formatting
    //     context lays out its Column axis horizontally and its Row axis vertically, so in a vertical writing mode
    //     the grid's columns are laid out along the Row axis and its rows along the Column axis.
    fn select_grid_axis<T>(&self, axis: Axis, column: T, row: T) -> T {
        if self.grid_axes_are_transposed {
            axis.select(row, column)
        } else {
            axis.select(column, row)
        }
    }

    /// Picks whichever of the per-grid-axis values of a grid item that is itself a grid container belongs to the given
    /// physical axis, following the item's own writing mode, as select_grid_axis() does for the grid container.
    fn select_item_grid_axis<T>(&self, item: Node, axis: Axis, column: T, row: T) -> T {
        if self.sizing().establishes_orthogonal_flow(item) {
            axis.select(row, column)
        } else {
            axis.select(column, row)
        }
    }

    #[inline]
    fn sizing(&self) -> sizing_context::SizingContext<'pass, '_> {
        sizing_context::SizingContext::new(self.run.state, self.run.pass).with_child_run_shapes(self)
    }

    fn parent_grid(&self) -> Option<&ParentGridData<'pass>> {
        self.parent_grid.as_ref()
    }

    fn parent_grid_placement(&self) -> Option<GridItemPlacement> {
        self.parent_grid()?.placement_of_this_container
    }

    fn is_subgridded(&self, axis: Axis, grid_style: &GridValues) -> bool {
        // https://drafts.csswg.org/css-grid-2/#subgrid-listing
        // If there is no parent grid, or if the grid container is otherwise forced
        // to establish an independent formatting context, the used value is
        // the initial value, grid-template-rows/none, and the grid container is not
        // a subgrid.
        if !self.can_be_subgrid(self.run.box_) {
            return false;
        }
        let list = self.select_grid_axis(axis, grid_style.template_columns, grid_style.template_rows);
        // https://drafts.csswg.org/css-grid-3/#subgrids
        // If the parent's corresponding axis is a grid axis, the subgridded axis is taken from the parent container as
        // specified for grid containers; if the parent's corresponding axis is a stacking axis, the subgridded axis
        // also acts as a stacking axis.
        // FIXME: Lay out an axis that subgrids the stacking axis of a grid lanes container as a stacking axis.
        list.is_subgrid && self.parent_grid_placement().is_some()
    }

    /// Whether a grid container with a subgrid track list is a subgrid, rather than being forced to establish an
    /// independent formatting context, which makes its track list none.
    fn can_be_subgrid(&self, node: Node) -> bool {
        !self
            .run
            .pass
            .style_view(node)
            .is_forced_to_establish_independent_formatting_context()
    }

    fn container_is_subgridded(&self, axis: Axis) -> bool {
        axis.select(self.subgridded_columns, self.subgridded_rows)
    }

    fn cache_subgrid_axes(&mut self, grid_style: &GridValues) {
        self.subgridded_columns = self.is_subgridded(Axis::Column, grid_style);
        self.subgridded_rows = self.is_subgridded(Axis::Row, grid_style);
    }

    fn axis_available(&self, axis: Axis) -> AvailableSize {
        let space = self.available_space.unwrap();
        axis.select(space.inline_size, space.block_size)
    }

    fn axis_gap_value(&self, axis: Axis) -> &'pass ComputedGap {
        let style = self.container_style;
        self.select_grid_axis(axis, style.column_gap(), style.row_gap())
    }

    fn parent_gap_size_for_subgrid(&self, axis: Axis) -> CssPixels {
        let Some(parent) = self.parent_grid() else {
            return CssPixels::default();
        };
        let Some(item) = self.parent_grid_placement() else {
            return CssPixels::default();
        };
        let parent_axis = self.parent_axis(axis);
        if item.span(parent_axis) <= 1 {
            return CssPixels::default();
        }
        let gaps = parent_axis.select(&parent.column_gaps, &parent.row_gaps);
        if gaps.is_empty() {
            return CssPixels::default();
        }
        let position = item.position(parent_axis);
        if position >= 0
            && let Some(gap) = gaps.get(position as usize)
        {
            return gap.base_size;
        }
        gaps[0].base_size
    }

    fn resolved_gap(&self, axis: Axis, available: AvailableSize) -> CssPixels {
        if self.container_is_subgridded(axis) {
            // https://drafts.csswg.org/css-grid-2/#subgrid-gaps
            // The parent's grid tracks will be sized as specified, and the
            // subgrid's gutters will visually center-align with the parent grid's
            // gutters.
            return self.parent_gap_size_for_subgrid(axis);
        }
        self.axis_gap_value(axis).to_px(available.to_px_or_zero())
    }

    /// The size of this grid's own gutters in the given axis. In a subgridded axis, these differ from the gaps between
    /// the tracks it shares with its parent grid.
    fn gutter_size(&self, axis: Axis) -> CssPixels {
        let available = self
            .available_space
            .map_or(AvailableSize::Indefinite, |_| self.axis_available(axis));
        if !self.container_is_subgridded(axis) {
            // NB: A percentage gap resolves against the grid container's final size, which may only be known once
            //     its tracks are sized.
            if let Some(size) = axis.select(self.resolved_column_gutter_size, self.resolved_row_gutter_size) {
                return size;
            }
            return self.resolved_gap(axis, available);
        }
        let gap = self.axis_gap_value(axis);
        if gap.is_normal() {
            // https://drafts.csswg.org/css-grid-2/#subgrid-gaps
            // A value of normal indicates that the subgrid has the same size gutters as its parent grid, i.e. the
            // applied difference is zero.
            return self.parent_grid().map_or_else(CssPixels::default, |parent| {
                self.parent_axis(axis)
                    .select(parent.column_gutter_size, parent.row_gutter_size)
            });
        }
        gap.to_px(available.to_px_or_zero())
    }

    /// The size of the gutters that the grid owning this grid's tracks in the given axis specifies between them, before
    /// any content distribution.
    fn track_gutter_size(&self, axis: Axis) -> CssPixels {
        if self.container_is_subgridded(axis)
            && let Some(parent) = self.parent_grid()
        {
            return self
                .parent_axis(axis)
                .select(parent.column_track_gutter_size, parent.row_track_gutter_size);
        }
        self.gutter_size(axis)
    }

    fn subgrid_gap_extra_margin(&self, axis: Axis) -> CssPixels {
        if !self.container_is_subgridded(axis) {
            return CssPixels::default();
        }
        // https://drafts.csswg.org/css-grid-2/#subgrid-gaps
        // Half the size of the difference between the subgrid's gutters (row-gap/column-gap) and its parent grid's
        // gutters is applied as an extra layer of (potentially negative) margin to the items not at those edges. This
        // extra layer of "margin" also accumulates through multiple levels of subgrids.
        //
        // NB: The lines between the tracks of a subgrid are between the tracks of each of its ancestor subgrids too, so
        //     the extra margin at them accumulates the differences of each level of subgrids down from the grid that
        //     owns the tracks. Space from content distribution is not part of the gutters.
        (self.gutter_size(axis) - self.track_gutter_size(axis)) / 2
    }

    fn project_parent_grid_areas(
        &self,
        columns: &mut [Vec<LineName>],
        rows: &mut [Vec<LineName>],
        column_is_subgrid: bool,
        row_is_subgrid: bool,
    ) {
        // https://drafts.csswg.org/css-grid-2/#subgrid-area-inheritance
        // When a subgrid overlaps a named grid area in its parent that was created by a
        // grid-template-areas property declaration, implicitly-assigned line names are assigned to represent
        // the parent's named grid area within the subgrid.
        //
        // Note: If a named grid area only partially overlaps the subgrid, its implicitly-assigned line names
        // will be assigned to the first and/or last line of the subgrid such that a named grid area exists
        // representing that partially overlapped area of the subgrid; thus the line name assignments of the
        // subgrid might not always correspond exactly to the line name assignments of the parent grid.
        //
        // NB: Each subgridded axis takes the area lines of the parent grid on its own, line by line, so an area that
        //     only overlaps the subgrid in that axis still names the subgrid's lines, and an area whose lines were
        //     themselves projected from several areas into the parent keeps each of those lines.
        fn project_area_lines(
            lines: &mut [Vec<LineName>],
            parent_lines: &[Vec<LineName>],
            start: i32,
            end: i32,
            runs_against_parent: bool,
        ) {
            let area_lines = parent_lines.iter().enumerate().flat_map(|(index, names)| {
                names
                    .iter()
                    .filter(|name| name.implicit && name.area_name_raw != 0)
                    .map(move |name| (index as i32, *name))
            });
            // NB: The first start line and the last end line of each area, to tell whether an area that only one of its
            //     lines places outside the subgrid still overlaps it.
            let mut area_extents: HashMap<usize, (i32, i32)> = HashMap::default();
            for (index, name) in area_lines.clone() {
                let (first_start, last_end) = area_extents.entry(name.area_name_raw).or_insert((i32::MAX, i32::MIN));
                if name.area_is_start {
                    *first_start = (*first_start).min(index);
                } else {
                    *last_end = (*last_end).max(index);
                }
            }
            for (index, name) in area_lines {
                let parent_index = if (start..=end).contains(&index) {
                    index
                } else if name.area_is_start && index < start {
                    // The area starts before the subgrid; it overlaps the subgrid if it ends inside of it.
                    if area_extents[&name.area_name_raw].1 <= start {
                        continue;
                    }
                    start
                } else if !name.area_is_start && index > end {
                    // The area ends after the subgrid; it overlaps the subgrid if it starts inside of it.
                    if area_extents[&name.area_name_raw].0 >= end {
                        continue;
                    }
                    end
                } else {
                    continue;
                };
                // INTEROP: Like most engines, a subgrid that runs against its parent grid keeps the start and end sides of
                //          the parent's areas, so an area's -start name lands on the line at the subgrid's end side.
                let local = if runs_against_parent {
                    end - parent_index
                } else {
                    parent_index - start
                };
                let Some(line) = lines.get_mut(local as usize) else {
                    continue;
                };
                if line
                    .iter()
                    .any(|existing| existing.implicit && existing.raw == name.raw)
                {
                    continue;
                }
                line.push(LineName {
                    adopted_from_parent: true,
                    ..name
                });
            }
        }

        let Some(parent) = self.parent_grid() else {
            return;
        };
        let Some(parent_item) = self.parent_grid_placement() else {
            return;
        };
        for (axis, lines, is_subgrid) in [
            (Axis::Column, columns, column_is_subgrid),
            (Axis::Row, rows, row_is_subgrid),
        ] {
            if !is_subgrid {
                continue;
            }
            let parent_axis = self.parent_axis(axis);
            let start = parent_item.position(parent_axis);
            let end = start + parent_item.span(parent_axis) as i32;
            project_area_lines(
                lines,
                parent_axis.select(parent.column_lines, parent.row_lines),
                start,
                end,
                self.subgrid_axis_runs_against_parent(axis),
            );
        }
    }

    fn automatic_repeat_count(
        &self,
        source: TrackListSource<'pass>,
        list: ComputedGridTrackList,
        entry: &crate::layout::ComputedGridTrackEntry,
        axis: Axis,
    ) -> usize {
        // https://www.w3.org/TR/css-grid-2/#auto-repeat
        // 7.2.3.2. Repeat-to-fill: auto-fill and auto-fit repetitions
        // On a subgridded axis, the auto-fill keyword is only valid once per <line-name-list>, and repeats
        // enough times for the name list to match the subgrid’s specified grid span (falling back to 0 if
        // the span is already fulfilled).
        //
        // Otherwise on a standalone axis, when auto-fill is given as the repetition number, if the grid
        // container has a definite preferred size or maximum size in the relevant axis, then the number of
        // repetitions is the largest possible positive integer that does not cause the grid to overflow the
        // content box of its grid container taking gap into account; if any number of repetitions would
        // overflow, then 1 repetition.
        let available = self.axis_available(axis);
        let maximum_size = match available {
            AvailableSize::Definite(size) => Some(size),
            _ => self.grid_container_maximum_size(axis),
        };
        let minimum_size = || {
            let style = self.container_style;
            let minimum = axis.select(style.min_width(), style.min_height());
            // https://drafts.csswg.org/css-sizing-4/#aspect-ratio-size-transfers
            // NB: A definite minimum block size transfers through a preferred aspect ratio to the inline axis.
            if axis.is_column() && crate::layout::sizing_context::is_plain_auto(minimum) {
                // NB: Only a definite minimum block size transfers. The padding of the box is no minimum of its own.
                let constraints = self.layout_input.as_ref().unwrap().containing_block_constraints;
                let min_height = style.min_height();
                if !min_height.is_length_percentage()
                    || (min_height.contains_percentage() && constraints.percentage_basis_block_size.is_none())
                {
                    return None;
                }
                return self
                    .sizing()
                    .transferred_inline_size_limits(
                        sizing_context::SizedBox::of_own_metrics(
                            self.run.box_,
                            &self.container_cells,
                            self.run.pass.frame,
                        ),
                        self.container_available_space(),
                        self.layout_input.as_ref().unwrap().containing_block_constraints,
                    )
                    .map(|limits| limits.minimum)
                    .filter(|&minimum| minimum > CssPixels::default());
            }
            if crate::layout::sizing_context::is_plain_auto(minimum) || minimum.is_intrinsic_sizing_constraint() {
                return None;
            }
            Some(self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
                axis.sizing_axis(),
                axis.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
                self.container_available_space(),
                self.layout_input.as_ref().unwrap().containing_block_constraints,
            ))
        };
        // NB: A grid with size containment and an explicit intrinsic inner height takes that as its height when it
        //     has no definite one, within its minimum and maximum sizes, so its rows repeat to fill it.
        let contained_height = || {
            let facts = NodeFacts::new(&self.run.pass, self.run.box_);
            facts
                .node_has_size_containment()
                .then(|| facts.explicit_intrinsic_inner_height())
                .flatten()
        };
        let (available, maximum_size) = if !axis.is_column()
            && !matches!(available, AvailableSize::Definite(_))
            && let Some(height) = contained_height()
        {
            let height = maximum_size.map_or(height, |maximum| height.min(maximum));
            let height = minimum_size().map_or(height, |minimum| height.max(minimum));
            (AvailableSize::Definite(height), Some(height))
        } else {
            (available, maximum_size)
        };
        // NB: A maximum size smaller than the minimum size is floored by it.
        //     https://drafts.csswg.org/css-sizing-3/#max-size-properties
        let maximum_size = match (maximum_size, available) {
            (Some(size), AvailableSize::Definite(_)) => Some(size),
            (Some(size), _) => Some(minimum_size().map_or(size, |minimum| size.max(minimum))),
            (None, _) => None,
        };
        let Some((available_size, round_up)) = maximum_size
            .map(|size| (size, false))
            .or_else(|| minimum_size().map(|size| (size, true)))
        else {
            // Otherwise, the specified track list repeats only once.
            return 1;
        };
        // NB: Percentages resolve against the size that the repetitions fill.
        let available = AvailableSize::Definite(available_size);
        // For this purpose, each track is treated as its max track sizing function if that is definite or
        // else its min track sizing function if that is definite. If both are definite, floor the max track
        // sizing function by the min track sizing function. If neither are definite, the number of
        // repetitions is one.
        let repeated = expand_standalone(source, entry.repeat_list, |_index, _entry| 1);
        let mut repeated_size = CssPixels::default();
        for definition in &repeated.tracks {
            let min = TrackSizingFunction::from_breadth(definition.min);
            let max = TrackSizingFunction::from_breadth(definition.max);
            let size = if matches!(max, TrackSizingFunction::Fixed(_)) {
                max.resolve(available)
                    .max(if matches!(min, TrackSizingFunction::Fixed(_)) {
                        min.resolve(available)
                    } else {
                        CssPixels::default()
                    })
            } else if matches!(min, TrackSizingFunction::Fixed(_)) {
                min.resolve(available)
            } else {
                return 1;
            };
            // For the purpose of finding the number of auto-repeated tracks in a standalone axis, the UA must
            // floor the track size to a UA-specified value to avoid division by zero. It is suggested that this
            // floor be 1px.
            repeated_size += size.max(CssPixels::from_integer(1));
        }
        let gap = self.resolved_gap(axis, available);
        let denominator = repeated_size + gap * repeated.tracks.len();
        if denominator > CssPixels::default() {
            // The repetitions must not cause the grid to overflow, so the definite contribution of
            // the tracks outside the auto repeat is subtracted first. Expanding the template with
            // zero auto repetitions expands fixed repeat(N, ...) entries fully while the auto
            // repeat itself contributes nothing.
            let rest = expand_standalone(source, list, |_index, _entry| 0);
            let mut rest_size = CssPixels::default();
            for definition in &rest.tracks {
                let min = TrackSizingFunction::from_breadth(definition.min);
                let max = TrackSizingFunction::from_breadth(definition.max);
                if matches!(max, TrackSizingFunction::Fixed(_)) {
                    rest_size += max
                        .resolve(available)
                        .max(if matches!(min, TrackSizingFunction::Fixed(_)) {
                            min.resolve(available)
                        } else {
                            CssPixels::default()
                        });
                } else if matches!(min, TrackSizingFunction::Fixed(_)) {
                    rest_size += min.resolve(available);
                }
                // NB: Tracks with no definite breadth contribute nothing to the estimate.
            }
            // NOTE: Gap size is added to free space to compensate for the fact that the last track does not have a gap
            // If any number of repetitions would overflow, then 1 repetition.
            // Otherwise, if the grid container has a definite minimum size in the relevant axis, the number of
            // repetitions is the smallest possible positive integer that fulfills that minimum requirement.
            let leftover = (available_size + gap - rest_size - gap * rest.tracks.len()).raw_value() as i64;
            let denominator = denominator.raw_value() as i64;
            let count = if round_up {
                (leftover.max(0) + denominator - 1) / denominator
            } else {
                leftover / denominator
            };
            return count.clamp(1, MAX_GRID_LINE_NUMBER as i64) as usize;
        }
        1
    }

    fn expand_axis(&self, axis: Axis, grid_style: &'pass GridValues) -> ExpandedTrackList<'pass> {
        let list = self.select_grid_axis(axis, grid_style.template_columns, grid_style.template_rows);
        let source = TrackListSource::from_grid_style(grid_style);
        if self.is_subgridded(axis, grid_style) {
            let parent_item = self.parent_grid_placement().unwrap();
            let parent_axis = self.parent_axis(axis);
            let track_count = parent_item.span(parent_axis);
            let parent = self.parent_grid().unwrap();
            let lines = parent_axis.select(&parent.column_lines, &parent.row_lines);
            let start = (parent_item.position(parent_axis).max(0) as usize).min(lines.len());
            let end = start.saturating_add(track_count.saturating_add(1)).min(lines.len());
            if self.subgrid_axis_runs_against_parent(axis) {
                let reversed: Vec<_> = lines[start..end].iter().rev().cloned().collect();
                return expand_subgrid(source, list, track_count, &reversed);
            }
            return expand_subgrid(source, list, track_count, &lines[start..end]);
        }
        expand_standalone(source, list, |_index, entry| {
            self.automatic_repeat_count(source, list, entry, axis)
        })
    }

    fn initialize_lines(
        &mut self,
        grid_style: &'pass GridValues,
    ) -> (Vec<TrackDefinition<'pass>>, Vec<TrackDefinition<'pass>>) {
        let mut columns = self.expand_axis(Axis::Column, grid_style);
        let mut rows = self.expand_axis(Axis::Row, grid_style);
        let column_lines_are_fixed = self.is_subgridded(Axis::Column, grid_style);
        let row_lines_are_fixed = self.is_subgridded(Axis::Row, grid_style);
        self.project_parent_grid_areas(
            &mut columns.lines,
            &mut rows.lines,
            column_lines_are_fixed,
            row_lines_are_fixed,
        );
        let (column_lines, row_lines, column_lines_are_fixed, row_lines_are_fixed) = if self.grid_axes_are_transposed {
            (
                &mut rows.lines,
                &mut columns.lines,
                row_lines_are_fixed,
                column_lines_are_fixed,
            )
        } else {
            (
                &mut columns.lines,
                &mut rows.lines,
                column_lines_are_fixed,
                row_lines_are_fixed,
            )
        };
        let (template_row_count, template_column_count) =
            match grid_style.grid_template_areas_style_value.optional_data() {
                Some(StyleValueData::GridTemplateArea(payload)) => (payload.row_count, payload.column_count),
                _ => (0, 0),
            };
        // https://drafts.csswg.org/css-grid-2/#explicit-grids
        // The size of the explicit grid is determined by the larger of the number of rows/columns defined by
        // grid-template-areas and the number of rows/columns sized by grid-template-rows/grid-template-columns.
        if !column_lines_are_fixed {
            column_lines.resize_with(
                column_lines.len().max(template_column_count.saturating_add(1)),
                Vec::new,
            );
        }
        if !row_lines_are_fixed {
            row_lines.resize_with(row_lines.len().max(template_row_count.saturating_add(1)), Vec::new);
        }
        add_template_area_lines(
            column_lines,
            row_lines,
            column_lines_are_fixed,
            row_lines_are_fixed,
            grid_style.areas.as_slice(),
            grid_style.names.raws(),
        );
        self.explicit_column_line_count = columns.lines.len();
        self.explicit_row_line_count = rows.lines.len();
        self.column_lines = columns.lines;
        self.row_lines = rows.lines;
        if let Some(lanes) = self.lanes {
            // https://drafts.csswg.org/css-grid-3/#grid-lanes-track-properties
            // The grid-template-* and grid-auto-rows/grid-auto-columns properties (and their shorthands) apply in the
            // grid axis of the grid lanes container and establish tracks just as on regular grid containers. (They are
            // ignored in the stacking axis.)
            // NB: The stacking axis has a single track, which spans the stacking range.
            //
            // https://drafts.csswg.org/css-grid-3/#abspos
            // However, in the stacking axis there exist only two lines (in addition to the auto lines) for placement:
            // * line 1 (line -2) corresponds to the start edge of the stacking range
            // * line 2 (line -1) corresponds to the end edge of the stacking range
            let stacking_axis = lanes.stacking_axis();
            *stacking_axis.select(&mut self.column_lines, &mut self.row_lines) = vec![Vec::new(), Vec::new()];
            *stacking_axis.select(&mut self.explicit_column_line_count, &mut self.explicit_row_line_count) = 2;
            if stacking_axis.is_column() {
                return (Vec::new(), rows.tracks);
            }
            return (columns.tracks, Vec::new());
        }
        // NB: A grid lanes container sized without its items is a plain grid, though its template in the stacking axis
        //     is still ignored, as if it were none.
        if self.ignores_items
            && let Some(lanes) = self.grid_lanes_for_container()
        {
            let stacking_axis = lanes.stacking_axis();
            *stacking_axis.select(&mut self.column_lines, &mut self.row_lines) = vec![Vec::new()];
            *stacking_axis.select(&mut self.explicit_column_line_count, &mut self.explicit_row_line_count) = 1;
            if stacking_axis.is_column() {
                return (Vec::new(), rows.tracks);
            }
            return (columns.tracks, Vec::new());
        }
        (columns.tracks, rows.tracks)
    }

    fn axis_placements(
        &self,
        start: ComputedGridPlacement,
        end: ComputedGridPlacement,
        axis: Axis,
        automatic_subgrid_span_value: Option<usize>,
        placement_names: &[usize],
    ) -> ResolvedAxisPlacement {
        let start_is_auto = start.kind != crate::layout::ComputedGridPlacementKind::Line as u8;
        let end_is_auto = end.kind != crate::layout::ComputedGridPlacementKind::Line as u8;
        // https://drafts.csswg.org/css-grid-2/#subgrid-implicit
        // Hypothetical implicit grid lines are used to resolve placement as usual when the explicit grid does not have
        // enough lines; however each grid item's grid area is clamped to the subgrid's explicit grid.
        // NB: The area is clamped before auto-placement, so that the cells an item occupies are those it ends up in.
        let subgrid_track_count = self
            .container_is_subgridded(axis)
            .then(|| self.axis_lines(axis).len().saturating_sub(1));
        if start_is_auto && end_is_auto {
            let span = resolve_placement_span(start, end, automatic_subgrid_span_value);
            return ResolvedAxisPlacement {
                start: None,
                span: subgrid_track_count.map_or(span, |count| span.min(count.max(1))),
            };
        }
        let resolved = resolve_placement_position(
            start,
            end,
            placement_names,
            self.explicit_grid_lines(axis),
            automatic_subgrid_span_value,
        );
        let mut position = resolved.start;
        let mut span = resolved.span;
        if let Some(count) = subgrid_track_count {
            Self::clamp_area_to_subgrid(&mut position, &mut span, count);
        }
        ResolvedAxisPlacement {
            start: Some(position),
            span,
        }
    }

    fn clamp_area_to_subgrid(start: &mut i32, span: &mut usize, track_count: usize) {
        if track_count == 0 {
            return;
        }
        // https://drafts.csswg.org/css-grid-2/#subgrid-implicit
        // The subgrid does not have any implicit grid tracks in the subgridded dimension(s).
        // Hypothetical implicit grid lines are used to resolve placement as usual when the
        // explicit grid does not have enough lines; however each grid item's grid area is
        // clamped to the subgrid's explicit grid.
        //
        // https://drafts.csswg.org/css-grid-2/#overlarge-grids
        // To clamp a grid area:
        // * If the grid area would span outside the limited grid, its span is clamped to the
        //   last line of the limited grid.
        // * If the grid area would be placed completely outside the limited grid, its span must
        //   be truncated to 1 and the area repositioned into the last grid track on that side
        //   of the grid.
        let mut end = start.saturating_add(*span as i32);
        let limited_end = track_count as i32;
        if end <= 0 {
            *start = 0;
            end = 1;
        } else if *start >= limited_end {
            *start = limited_end - 1;
            end = limited_end;
        } else {
            *start = (*start).max(0);
            end = end.min(limited_end);
        }
        *span = (end - *start) as usize;
    }

    /// Collects the grid items of the grid container, and returns the grid-placement properties of each resolved
    /// against the explicit grid, whose ids are the items' collected indices.
    fn collect_grid_items(&mut self) -> Vec<PlacementInput> {
        self.collected_items.clear();
        let mut inputs = Vec::new();
        if self.ignores_items {
            return inputs;
        }
        for child in self.run.pass.children(self.run.box_) {
            let box_facts = self.facts(child);
            if box_facts.is_box()
                && !box_facts.is_absolutely_positioned()
                && !box_facts.is_svg_resource_box()
                && !self.run.pass.can_skip_is_anonymous_text_run(child)
            {
                debug_assert!(
                    node_facts::has_flag(box_facts.data(), NodeFlag::IsGridItem),
                    "the facts of a grid item are derived before layout"
                );
                let child_grid_style = self.grid_style(child);
                let source = TrackListSource::from_grid_style(child_grid_style);
                let child_columns = self.select_item_grid_axis(
                    child,
                    Axis::Column,
                    child_grid_style.template_columns,
                    child_grid_style.template_rows,
                );
                let child_rows = self.select_item_grid_axis(
                    child,
                    Axis::Row,
                    child_grid_style.template_columns,
                    child_grid_style.template_rows,
                );
                let child_can_be_subgrid = self.can_be_subgrid(child);
                let column_subgrid_span = (child_columns.is_subgrid && child_can_be_subgrid)
                    .then(|| automatic_subgrid_span(source, child_columns));
                let row_subgrid_span =
                    (child_rows.is_subgrid && child_can_be_subgrid).then(|| automatic_subgrid_span(source, child_rows));
                let (row_start, row_end) = self.select_grid_axis(
                    Axis::Row,
                    (child_grid_style.column_start, child_grid_style.column_end),
                    (child_grid_style.row_start, child_grid_style.row_end),
                );
                let (column_start, column_end) = self.select_grid_axis(
                    Axis::Column,
                    (child_grid_style.column_start, child_grid_style.column_end),
                    (child_grid_style.row_start, child_grid_style.row_end),
                );
                let item_inputs = self.resolve_item_inputs(child);
                inputs.push(PlacementInput {
                    id: self.collected_items.len(),
                    order: item_inputs.style.order(),
                    row: self.axis_placements(
                        row_start,
                        row_end,
                        Axis::Row,
                        row_subgrid_span,
                        child_grid_style.names.raws(),
                    ),
                    column: self.axis_placements(
                        column_start,
                        column_end,
                        Axis::Column,
                        column_subgrid_span,
                        child_grid_style.names.raws(),
                    ),
                });
                let cells =
                    used_values::cells_before_sizing(&self.run.pass, child, ContainingBlockConstraints::default());
                self.collected_items.push(CollectedGridItem {
                    box_: child,
                    inputs: item_inputs,
                    cells: Cell::new(cells),
                    laid_out: Cell::new(None),
                    alignment: Cell::default(),
                });
            }
        }
        inputs
    }

    fn new_grid_item(&self, collected_index: usize) -> GridItem {
        let box_ = self.collected_items[collected_index].box_;
        let is_column_only_subgrid = self.facts(box_).display().is_grid_inside() && self.can_be_subgrid(box_) && {
            let grid_style = self.grid_style(box_);
            self.select_item_grid_axis(
                box_,
                Axis::Column,
                grid_style.template_columns,
                grid_style.template_rows,
            )
            .is_subgrid
                && !self
                    .select_item_grid_axis(box_, Axis::Row, grid_style.template_columns, grid_style.template_rows)
                    .is_subgrid
        };
        GridItem {
            box_,
            collected_index: collected_index as u32,
            row: 0,
            row_span: 1,
            column: 0,
            column_span: 1,
            extra_margin_top: CssPixels::default(),
            extra_margin_right: CssPixels::default(),
            extra_margin_bottom: CssPixels::default(),
            extra_margin_left: CssPixels::default(),
            is_column_only_subgrid,
            block_size_transferred_through_aspect_ratio: None,
            is_auto_placed_in_grid_lanes: false,
            grid_lanes_stacking_area: None,
        }
    }

    fn place_items(&mut self) {
        if let Some(lanes) = self.lanes {
            self.place_grid_lanes_items(lanes);
            return;
        }
        let inputs = self.collect_grid_items();
        let subgridded_columns = self.container_is_subgridded(Axis::Column);
        let subgridded_rows = self.container_is_subgridded(Axis::Row);
        let style = self.container_style;
        let mut result = place_items_with_grid(
            &inputs,
            self.column_lines.len().saturating_sub(1),
            self.row_lines.len().saturating_sub(1),
            if style.grid_auto_flow_row() != self.grid_axes_are_transposed {
                AutoFlowAxis::Row
            } else {
                AutoFlowAxis::Column
            },
            style.grid_auto_flow_dense(),
        );
        let column_track_count = self.column_lines.len().saturating_sub(1);
        let row_track_count = self.row_lines.len().saturating_sub(1);
        for placed in &mut result.items {
            // NB: Placement counts positions from the first line of the implicit grid, which can start before the
            //     explicit grid. A subgridded axis has only the hypothetical implicit lines that placement resolves
            //     against, so its positions are taken from the start of its explicit grid before they are clamped.
            if subgridded_columns {
                placed.column -= result.explicit_column_start as i32;
                Self::clamp_area_to_subgrid(&mut placed.column, &mut placed.column_span, column_track_count);
            }
            if subgridded_rows {
                placed.row -= result.explicit_row_start as i32;
                Self::clamp_area_to_subgrid(&mut placed.row, &mut placed.row_span, row_track_count);
            }
        }
        self.explicit_column_start = if subgridded_columns {
            0
        } else {
            result.explicit_column_start
        };
        self.explicit_row_start = if subgridded_rows { 0 } else { result.explicit_row_start };
        if !subgridded_columns && self.explicit_column_start > 0 {
            let mut lines = Vec::with_capacity(self.column_lines.len() + self.explicit_column_start);
            lines.resize_with(self.explicit_column_start, Vec::new);
            lines.append(&mut self.column_lines);
            self.column_lines = lines;
        }
        if !subgridded_rows && self.explicit_row_start > 0 {
            let mut lines = Vec::with_capacity(self.row_lines.len() + self.explicit_row_start);
            lines.resize_with(self.explicit_row_start, Vec::new);
            lines.append(&mut self.row_lines);
            self.row_lines = lines;
        }
        for placed in result.items {
            let mut item = self.new_grid_item(placed.id);
            item.set_position(Axis::Row, placed.row, placed.row_span);
            item.set_position(Axis::Column, placed.column, placed.column_span);
            self.items.push(item);
        }
        if !subgridded_columns {
            self.column_lines
                .resize_with(result.column_count.saturating_add(1), Vec::new);
        }
        if !subgridded_rows {
            self.row_lines.resize_with(result.row_count.saturating_add(1), Vec::new);
        }
    }

    fn expanded_auto_tracks(&self, grid_style: &'pass GridValues, axis: Axis) -> Vec<TrackDefinition<'pass>> {
        let list = self.select_grid_axis(axis, grid_style.auto_columns, grid_style.auto_rows);
        expand_standalone(TrackListSource::from_grid_style(grid_style), list, |_index, _entry| 1).tracks
    }

    fn initialize_tracks_for_axis(
        &self,
        axis: Axis,
        grid_style: &'pass GridValues,
        explicit: &[TrackDefinition<'pass>],
        total_count: usize,
        explicit_start: usize,
    ) -> Vec<Track<'pass>> {
        if self.is_subgridded(axis, grid_style) {
            // https://drafts.csswg.org/css-grid-2/#subgrid-tracks
            // Placing the subgrid creates a correspondence between its subgridded tracks and those that it
            // spans in its parent grid. The grid lines thus shared between the subgrid and its parent form the
            // subgrid's explicit grid, and its track sizes are governed by the parent grid.
            let Some(parent) = self.parent_grid() else {
                return vec![Track::auto()];
            };
            let parent_item = self.parent_grid_placement().unwrap();
            let parent_axis = self.parent_axis(axis);
            let parent_tracks = parent_axis.select(&parent.columns, &parent.rows);
            let mut tracks = Vec::new();
            let span = parent_item.span(parent_axis);
            let runs_against_parent = self.subgrid_axis_runs_against_parent(axis);
            for offset in 0..span {
                let offset = if runs_against_parent { span - 1 - offset } else { offset };
                let index = parent_item.position(parent_axis) + offset as i32;
                if let Some(parent_track) = usize::try_from(index).ok().and_then(|index| parent_tracks.get(index)) {
                    if self.subgrid_tracks_act_empty
                        && !(parent_axis.is_column() && self.inherits_resolved_parent_columns)
                    {
                        // https://drafts.csswg.org/css-grid-2/#subgrid-size-contribution
                        // The subgrid itself lays out as an ordinary grid item in its parent grid,
                        // but acts as if it was completely empty for track sizing purposes in the
                        // subgridded dimension.
                        //
                        // https://drafts.csswg.org/css-grid-2/#subgrid-item-contribution
                        // The subgrid's own grid items participate in the sizing of its parent grid
                        // in the subgridded dimension(s) and are aligned to it in those dimensions.
                        let mut track = *parent_track;
                        track.base_size = CssPixels::default();
                        track.growth_limit = Some(CssPixels::default());
                        tracks.push(track);
                    } else {
                        tracks.push(Track::fixed(parent_track.base_size));
                    }
                } else {
                    tracks.push(Track::auto());
                }
            }
            if tracks.is_empty() {
                tracks.push(Track::auto());
            }
            return tracks;
        }

        // https://drafts.csswg.org/css-grid-2/#auto-tracks
        // If multiple track sizes are given, the pattern is repeated as necessary to find the size of the implicit
        // tracks. The first implicit grid track after the explicit grid receives the first specified size, and so on
        // forwards; and the last implicit grid track before the explicit grid receives the last specified size, and so
        // on backwards.
        let automatic = self.expanded_auto_tracks(grid_style, axis);
        let automatic_track = |index: usize| {
            if automatic.is_empty() {
                Track::auto()
            } else {
                Track::from_definition(automatic[index % automatic.len()])
            }
        };
        let mut tracks = Vec::with_capacity(total_count);
        // NB: The implicit tracks before the explicit grid are those that items with negative line numbers created.
        let count = automatic.len().max(1);
        for before_explicit in (1..=explicit_start).rev() {
            tracks.push(automatic_track(count - 1 - (before_explicit - 1) % count));
        }
        tracks.extend(explicit.iter().copied().map(Track::from_definition));
        let mut after_explicit = 0;
        while tracks.len() < total_count {
            tracks.push(automatic_track(after_explicit));
            after_explicit += 1;
        }
        tracks
    }

    fn collapse_auto_fit(&mut self, axis: Axis) {
        // https://www.w3.org/TR/css-grid-2/#auto-repeat
        // The auto-fit keyword behaves the same as auto-fill, except that after grid item placement any
        // empty repeated tracks are collapsed. An empty track is one with no in-flow grid items placed into
        // or spanning across it. (This can result in all tracks being collapsed, if they’re all empty.)
        if !self.axis_tracks(axis).iter().any(|track| track.is_auto_fit) {
            return;
        }
        let occupied = |track_index: usize, items: &[GridItem]| {
            items.iter().any(|item| {
                let start = item.position(axis).max(0) as usize;
                track_index >= start && track_index < start.saturating_add(item.span(axis))
            })
        };
        let grid_lanes_occupied_tracks = self
            .lanes
            .is_some_and(|lanes| lanes.grid_axis == axis)
            .then(|| self.grid_lanes_occupied_tracks(axis));
        let items = &self.items;
        let tracks = axis.select(&mut self.columns, &mut self.rows);
        for (index, track) in tracks.iter_mut().enumerate().filter(|(_, track)| track.is_auto_fit) {
            let is_occupied = match &grid_lanes_occupied_tracks {
                Some(occupied_tracks) => occupied_tracks[index],
                None => occupied(index, items),
            };
            if !is_occupied {
                // A collapsed grid track is treated as having a fixed track sizing function of 0px, and the gutters on
                // either side of it--including any space allotted through distributed alignment--collapse.
                // NB: The gutter collapsing is handled by initialize_gap_tracks(), which runs after this.
                track.collapse();
            }
        }
    }

    fn initialize_gaps_for_axis(&mut self, axis: Axis, available: AvailableSize) {
        // https://www.w3.org/TR/css-grid-2/#gutters
        // 11.1. Gutters: the row-gap, column-gap, and gap properties
        // For the purpose of track sizing, each gutter is treated as an extra, empty, fixed-size track of the specified
        // size, which is spanned by any grid items that span across its corresponding grid line.
        let gap_size = self.resolved_gap(axis, available);
        let tracks = if axis.is_column() { &self.columns } else { &self.rows };
        let gaps = collapsed_gutters(tracks)
            .into_iter()
            .map(|collapse| Track::gap(if collapse { CssPixels::default() } else { gap_size }))
            .collect();
        if axis.is_column() {
            self.column_gaps = gaps;
        } else {
            self.row_gaps = gaps;
        }
    }

    fn initialize_tracks(
        &mut self,
        grid_style: &'pass GridValues,
        columns: &[TrackDefinition<'pass>],
        rows: &[TrackDefinition<'pass>],
    ) {
        self.columns = self.initialize_tracks_for_axis(
            Axis::Column,
            grid_style,
            columns,
            self.column_lines.len().saturating_sub(1),
            self.explicit_column_start,
        );
        self.rows = self.initialize_tracks_for_axis(
            Axis::Row,
            grid_style,
            rows,
            self.row_lines.len().saturating_sub(1),
            self.explicit_row_start,
        );
        if let Some(lanes) = self.lanes {
            // NB: The single track of the stacking axis is sized once the items are placed.
            *lanes.stacking_axis().select(&mut self.columns, &mut self.rows) = vec![Track::auto()];
        }
        self.collapse_auto_fit(Axis::Column);
        self.collapse_auto_fit(Axis::Row);
        let available = self.available_space.unwrap();
        self.initialize_gaps_for_axis(Axis::Column, available.inline_size);
        self.initialize_gaps_for_axis(Axis::Row, available.block_size);
    }

    fn axis_tracks(&self, axis: Axis) -> &[Track<'pass>] {
        axis.select(&self.columns, &self.rows)
    }

    fn axis_gaps(&self, axis: Axis) -> &[Track<'pass>] {
        axis.select(&self.column_gaps, &self.row_gaps)
    }

    fn axis_lines(&self, axis: Axis) -> &[Vec<LineName>] {
        axis.select(&self.column_lines, &self.row_lines)
    }

    fn explicit_line_count(&self, axis: Axis) -> usize {
        axis.select(self.explicit_column_line_count, self.explicit_row_line_count)
    }

    fn explicit_start(&self, axis: Axis) -> usize {
        axis.select(self.explicit_column_start, self.explicit_row_start)
    }

    /// The explicit grid's lines, which come after the implicit lines that items placed before it add.
    fn explicit_grid_lines(&self, axis: Axis) -> ExplicitGridLines<'_> {
        let lines = self.axis_lines(axis);
        let start = self.explicit_start(axis).min(lines.len());
        let end = start.saturating_add(self.explicit_line_count(axis)).min(lines.len());
        ExplicitGridLines::new(&lines[start..end])
    }

    /// The content alignment in the given axis, where Start and End are the sides the tracks start and end at.
    fn content_alignment(&self, axis: Axis) -> ContentAlignment {
        let style = *self.container_style;
        let (keyword, safety) = self.select_grid_axis(
            axis,
            ContentKeyword::justify_content_of(style),
            ContentKeyword::align_content_of(style),
        );
        let line_left_is_at_start = self.line_left_is_left_or_top(axis) != self.axis_is_reversed(axis);
        keyword.resolve(safety, AxisDirections::of(true, Some(line_left_is_at_start)))
    }

    /// The offset of the tracks from the content edge they start at, in an alignment container of the given size.
    fn content_start_offset(&self, axis: Axis, container_size: CssPixels) -> CssPixels {
        // NB: CSS Align's automatic overflow alignment is unsafe for grid content alignment, so negative free space
        //     stays unless the alignment is safe.
        self.content_alignment(axis)
            .offset(container_size - self.track_sum(axis), OverflowSafety::Unsafe)
    }

    // Absolute positioning happens after the grid has been sized, so the padding edges are those of its final size,
    // which its content can make larger than the size it was laid out against (one from its aspect-ratio, e.g.).
    fn container_content_size(&self, axis: Axis) -> CssPixels {
        let cells = self.container_cells.get();
        axis.select(cells.content_inline_size, cells.content_block_size)
    }

    fn container_padding_start(&self, axis: Axis) -> CssPixels {
        let used = &self.container_cells;
        let (left_or_top, right_or_bottom) = axis.select(
            (used.padding_left(), used.padding_right()),
            (used.padding_top(), used.padding_bottom()),
        );
        if self.tracks_are_reversed(axis) {
            right_or_bottom
        } else {
            left_or_top
        }
    }

    fn container_padding_end(&self, axis: Axis) -> CssPixels {
        let used = &self.container_cells;
        let (left_or_top, right_or_bottom) = axis.select(
            (used.padding_left(), used.padding_right()),
            (used.padding_top(), used.padding_bottom()),
        );
        if self.tracks_are_reversed(axis) {
            left_or_top
        } else {
            right_or_bottom
        }
    }

    fn interleaved_tracks(&self, axis: Axis) -> Vec<Track<'pass>> {
        let tracks = self.axis_tracks(axis);
        let gaps = self.axis_gaps(axis);
        let mut result = Vec::with_capacity(tracks.len().saturating_mul(2).saturating_sub(1));
        for (index, track) in tracks.iter().copied().enumerate() {
            result.push(track);
            if let Some(gap) = gaps.get(index) {
                result.push(*gap);
            }
        }
        result
    }

    fn interleaved_track_iter(&self, axis: Axis) -> impl Iterator<Item = &Track<'pass>> {
        let tracks = self.axis_tracks(axis);
        let gaps = self.axis_gaps(axis);
        tracks
            .iter()
            .enumerate()
            .flat_map(move |(index, track)| std::iter::once(track).chain(gaps.get(index)))
    }

    fn interleaved_index_of_track(track_index: usize) -> usize {
        track_index * 2
    }

    fn interleaved_index_of_gap_after_track(track_index: usize) -> usize {
        track_index * 2 + 1
    }

    fn store_interleaved_tracks(&mut self, axis: Axis, interleaved: &[Track<'pass>]) {
        let (tracks, gaps) = axis.select(
            (&mut self.columns, &mut self.column_gaps),
            (&mut self.rows, &mut self.row_gaps),
        );
        for (index, track) in tracks.iter_mut().enumerate() {
            *track = interleaved[Self::interleaved_index_of_track(index)];
        }
        for (index, gap) in gaps.iter_mut().enumerate() {
            *gap = interleaved[Self::interleaved_index_of_gap_after_track(index)];
        }
    }

    fn spanned_interleaved_range(item: GridItem, axis: Axis, track_count: usize) -> Range<usize> {
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(track_count);
        if start >= end {
            return 0..0;
        }
        Self::interleaved_index_of_track(start)..Self::interleaved_index_of_track(end) - 1
    }

    fn containing_block_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        let tracks = self.axis_tracks(axis);
        let gaps = self.axis_gaps(axis);
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(tracks.len());
        let mut size = CssPixels::default();
        for (index, track) in tracks.iter().enumerate().take(end).skip(start) {
            size += track.base_size;
            if index + 1 < end {
                size += gaps.get(index).map_or(CssPixels::default(), |gap| gap.base_size);
            }
        }
        size
    }

    /// The size that percentages of an item's size resolve against in the given axis.
    ///
    /// INTEROP: Like other engines, we resolve them against the item's grid area in a subgrid without the extra margins
    ///          the subgrid gives it, which is the part of the area that lies between the subgrid's own lines.
    fn percentage_basis_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        CssPixels::default()
            .max(self.containing_block_size(item, axis) - self.subgrid_edge_extra_margins_of(item, axis))
    }

    /// The extra margins that stand in for the edges of a subgrid around `item`, which its grid area includes but its
    /// percentage basis doesn't.
    fn subgrid_edge_extra_margins_of(&self, item: GridItem, axis: Axis) -> CssPixels {
        let mut extra_margins = axis.select(
            item.extra_margin_left + item.extra_margin_right,
            item.extra_margin_top + item.extra_margin_bottom,
        );
        let gap_extra_margin = self.subgrid_gap_extra_margin(axis);
        if gap_extra_margin != CssPixels::default() {
            let item_start = item.position(axis);
            let item_end = item_start + item.span(axis) as i32;
            if item_start > 0 {
                extra_margins += gap_extra_margin;
            }
            if item_end < self.axis_tracks(axis).len() as i32 {
                extra_margins += gap_extra_margin;
            }
        }
        extra_margins
    }

    fn item_available_space(&self, item: GridItem) -> AvailableSpace {
        let cells = self.cells_of(item);
        AvailableSpace {
            inline_size: if cells.has_definite_inline_size {
                AvailableSize::definite(cells.content_inline_size)
            } else {
                AvailableSize::Indefinite
            },
            block_size: if cells.has_definite_block_size {
                AvailableSize::definite(cells.content_block_size)
            } else {
                AvailableSize::Indefinite
            },
        }
    }

    fn track_sizing_constraints(&self) -> ContainingBlockConstraints {
        // During track sizing the grid area is not known yet, so items have no percentage basis.
        ContainingBlockConstraints::default()
    }

    fn quirks_mode_percentage_basis_for_items(
        &self,
        percentage_basis_block_size: Option<CssPixels>,
    ) -> Option<CssPixels> {
        if self.facts(self.run.box_).document_in_quirks_mode() {
            percentage_basis_block_size
        } else {
            None
        }
    }

    fn container_constraints(&self) -> ContainingBlockConstraints {
        let cells = self.container_cells.get();
        let constraints = self.layout_input.as_ref().unwrap().containing_block_constraints;
        if let Some((memo_cells, memo_constraints, container_constraints)) = self.container_constraints_for_cells.get()
            && memo_cells == cells
            && memo_constraints == constraints
        {
            return container_constraints;
        }
        let container_constraints = self
            .sizing()
            .constraints_for_child_context(self.run.box_, &cells, constraints);
        self.container_constraints_for_cells
            .set(Some((cells, constraints, container_constraints)));
        container_constraints
    }

    fn item_column_sizing(&self, item: GridItem) -> fragment_tree::ItemSizing {
        use fragment_tree::ItemSizing;

        let width = self.item_preferred_size(item, Axis::Column);
        if self.lanes.is_some()
            || self.container_is_subgridded(Axis::Column)
            || !(width.is_length() || width.is_percentage() || self.item_is_stretched(item, Axis::Column))
        {
            return ItemSizing::Unknown;
        }
        let Ok(start) = usize::try_from(item.position(Axis::Column)) else {
            return ItemSizing::Unknown;
        };
        let Some(columns) = self
            .axis_tracks(Axis::Column)
            .get(start..start + item.span(Axis::Column))
        else {
            return ItemSizing::Unknown;
        };
        let mut sizing = ItemSizing::FixedGridColumns;
        for track in columns {
            if !track.min_sizing.is_fixed(AvailableSize::Indefinite) {
                return ItemSizing::Unknown;
            }
            if track.max_sizing.is_fixed(AvailableSize::Indefinite) {
                continue;
            }
            if track.max_sizing.flex_factor().is_none()
                || !matches!(self.axis_available(Axis::Column), AvailableSize::Definite(_))
            {
                return ItemSizing::Unknown;
            }
            sizing = ItemSizing::FlexibleGridColumns;
        }
        sizing
    }

    // The sum of the max track sizing functions of the tracks the item spans in the axis, and the gutters between them,
    // if those functions are all fixed.
    fn fixed_track_span_size(&self, item: GridItem, axis: Axis) -> Option<CssPixels> {
        self.fixed_track_span_size_with(item, axis, false)
    }

    /// The size of the fixed tracks `item` spans in `axis`, as `fixed_track_span_size`, with each fixed maximum floored
    /// by a fixed minimum, as track sizing floors it.
    fn floored_fixed_track_span_size(&self, item: GridItem, axis: Axis) -> Option<CssPixels> {
        self.fixed_track_span_size_with(item, axis, true)
    }

    fn fixed_track_span_size_with(&self, item: GridItem, axis: Axis, floor_by_minimum: bool) -> Option<CssPixels> {
        let available = self.axis_available(axis);
        let tracks = self.axis_tracks(axis);
        let gaps = self.axis_gaps(axis);
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(tracks.len());
        let mut size = CssPixels::default();
        for (index, track) in tracks.iter().enumerate().take(end).skip(start) {
            if !track.max_sizing.is_fixed(available) {
                return None;
            }
            let mut track_size = track.max_sizing.resolve(available);
            if floor_by_minimum && track.min_sizing.is_fixed(available) {
                track_size = track_size.max(track.min_sizing.resolve(available));
            }
            size += track_size;
            if index + 1 < end {
                size += gaps.get(index).map_or(CssPixels::default(), |gap| gap.base_size);
            }
        }
        Some(size)
    }

    // https://drafts.csswg.org/css-grid-2/#algo-overview
    // If calculating the layout of a grid item in this step depends on the available space in the block axis, assume
    // the available space that it would have if any row with a definite max track sizing function had that size and all
    // other rows were infinite.
    fn column_sizing_constraints(
        &self,
        item: GridItem,
        mut constraints: ContainingBlockConstraints,
    ) -> ContainingBlockConstraints {
        // NB: An item in an orthogonal flow wraps its lines to the available space in its block axis, which is that of
        //     its rows once they are sized or where they are fixed, or else the grid container's.
        if constraints.percentage_basis_block_size.is_none()
            || (!self.is_grid_lanes_stacking_axis(Axis::Row)
                && (!self.item_establishes_orthogonal_flow(item)
                    || self.use_row_sizes_for_column_percentages
                    || self.fixed_track_span_size(item, Axis::Row).is_some()))
        {
            constraints.percentage_basis_block_size = if self.use_row_sizes_for_column_percentages {
                let size = self.percentage_basis_size(item, Axis::Row);
                // NB: The rows are sized, but the space align-content distributes into their gutters is not yet.
                Some(if self.item_establishes_orthogonal_flow(item) {
                    size + self.distributed_space_in_row_span(item)
                } else {
                    size
                })
            } else {
                // NB: An item in an orthogonal flow wraps its lines to its rows as track sizing floors them.
                let size = if self.item_establishes_orthogonal_flow(item) {
                    self.floored_fixed_track_span_size(item, Axis::Row)
                        .map(|size| size + self.distributed_space_in_row_span(item))
                } else {
                    self.fixed_track_span_size(item, Axis::Row)
                };
                size.map(|size| CssPixels::default().max(size - self.subgrid_edge_extra_margins_of(item, Axis::Row)))
            };
        }
        constraints.quirks_mode_percentage_basis_block_size =
            self.quirks_mode_percentage_basis_for_items(constraints.percentage_basis_block_size);
        constraints
    }

    /// The space that align-content distributes into the gaps an item spans, where the grid container's block size is
    /// definite and the rows are sized, or every row is fixed, so that the rows are placed before any of them are sized.
    // NB: An item in an orthogonal flow takes its lines' length from its grid area, which includes that space.
    fn distributed_space_in_row_span(&self, item: GridItem) -> CssPixels {
        let available = self.axis_available(Axis::Row);
        let tracks = self.axis_tracks(Axis::Row);
        let alignment = self.content_alignment(Axis::Row);
        // NB: Once the row gutters are resolved, they hold the distributed space already. Before, the space is only
        //     known where the grid container's own block size is definite. Only the distributions that put space
        //     between the tracks need the scan of every track below.
        if item.span(Axis::Row) < 2
            || !matches!(
                alignment.distribution,
                Some(
                    ContentDistribution::SpaceBetween
                        | ContentDistribution::SpaceAround
                        | ContentDistribution::SpaceEvenly
                )
            )
            || self.resolved_row_gutter_size.is_some()
            || !self.container_cells.has_definite_block_size()
            || !matches!(available, AvailableSize::Definite(_))
            || (!self.use_row_sizes_for_column_percentages
                && !tracks
                    .iter()
                    .all(|track| track.min_sizing.is_fixed(available) && track.max_sizing.is_fixed(available)))
        {
            return CssPixels::default();
        }
        // NB: As in resolve_track_spacing(), the space is shared by the gutters that do not collapse.
        let gaps = self.axis_gaps(Axis::Row);
        let collapsed = collapsed_gutters(tracks);
        let track_sum = tracks.iter().fold(CssPixels::default(), |sum, track| {
            sum + if self.use_row_sizes_for_column_percentages {
                track.base_size
            } else {
                track
                    .max_sizing
                    .resolve(available)
                    .max(track.min_sizing.resolve(available))
            }
        });
        let (gap_sum, gap_count) = gaps
            .iter()
            .zip(&collapsed)
            .filter(|&(_, &collapse)| !collapse)
            .fold((CssPixels::default(), 0), |(sum, count), (gap, _)| {
                (sum + gap.base_size, count + 1)
            });
        let distribution = alignment.distributed_space(
            self.container_cells.content_block_size() - track_sum - gap_sum,
            gap_count + 1,
        );
        let start = item.position(Axis::Row).max(0) as usize;
        let end = start.saturating_add(item.span(Axis::Row)).min(tracks.len());
        let mut gaps_kept = 0;
        let mut space = CssPixels::default();
        for (index, &collapse) in collapsed.iter().enumerate() {
            if collapse {
                continue;
            }
            if index >= start && index + 1 < end {
                space += distribution.space_after(gaps_kept);
            }
            gaps_kept += 1;
        }
        space
    }

    /// Whether a row that `item` spans, whose maximum is fixed, may end up smaller than that maximum, as a definite
    /// block size of the grid container leaves it less space than that.
    fn fixed_row_span_may_shrink(&self, item: GridItem) -> bool {
        if !self.container_cells.has_definite_block_size() {
            return false;
        }
        let available = self.axis_available(Axis::Row);
        let tracks = self.axis_tracks(Axis::Row);
        let start = item.position(Axis::Row).max(0) as usize;
        let end = start.saturating_add(item.span(Axis::Row)).min(tracks.len());
        tracks[start.min(end)..end].iter().any(|track| {
            !track.min_sizing.is_fixed(available)
                || track.min_sizing.resolve(available) < track.max_sizing.resolve(available)
        })
    }

    fn items_with_column_contributions_depending_on_row_sizes(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&index| {
                let item = self.items[index];
                let style = self.item_style(item);
                self.item_inline_size_follows_row_size(item)
                    // NB: The lines of an item in an orthogonal flow wrap to its row, which is now sized.
                    || (self.item_establishes_orthogonal_flow(item)
                        && self.item_facts(item).children_are_inline()
                        && (self.fixed_track_span_size(item, Axis::Row).is_none()
                            || self.fixed_row_span_may_shrink(item)))
                    // NB: A stretched item's block size is definite once its row is sized, so the percentage block
                    //     sizes of its descendants resolve against it as well.
                    || ((style.height().contains_percentage()
                        || style.min_height().contains_percentage()
                        || style.max_height().contains_percentage()
                        || self.item_block_size_is_stretched_for_its_contents(item))
                        && (self.fixed_track_span_size(item, Axis::Row).is_none()
                            || self.item_spans_percentage_row_of_indefinite_grid(item))
                        && self.sizing().intrinsic_inline_size_may_depend_on_block_size(item.box_))
            })
            .collect()
    }

    /// Whether the automatic sizes of an item with a preferred aspect ratio are stretched in the row axis when the
    /// columns are sized again, so that its inline size contributions follow its row through the ratio.
    fn item_inline_size_follows_row_size(&self, item: GridItem) -> bool {
        let facts = self.item_facts(item);
        // NB: Normal alignment stretches a non-replaced item, but not a replaced one, which only an explicit stretch
        //     stretches.
        let stretches = match self.item_alignment(item, Axis::Row).position {
            SelfPosition::Stretch => true,
            SelfPosition::Normal => !facts.is_replaced_box(),
            _ => false,
        };
        facts.has_preferred_aspect_ratio()
            && stretches
            && self.item_preferred_size(item, Axis::Column).is_auto()
            && self.item_preferred_size(item, Axis::Row).is_auto()
            && (self.grid_item_is_subgridded(item, Axis::Row) || !self.item_has_auto_margin_in_rows(item))
    }

    // https://drafts.csswg.org/css-grid-2/#algo-overview
    // 3. If the min-content contribution of any grid item has changed based on the row sizes and alignment calculated
    //    in step 2, re-resolve the sizes of the grid columns with the new min-content and max-content contributions
    //    (once only).
    fn column_content_size_with_row_size(&self, item: GridItem, axis: Axis, content_size: CssPixels) -> CssPixels {
        if !axis.is_column()
            || !self.use_row_sizes_for_column_percentages
            || !self.item_inline_size_follows_row_size(item)
        {
            return content_size;
        }
        let area_block_size =
            CssPixels::default().max(self.containing_block_size(item, Axis::Row) - self.outer_edges(item, Axis::Row));
        let cells = self.cells_of(item);
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        //
        // NB: So the block-axis constraints of a subgrid with subgridded rows don't limit its inline size through its
        //     preferred aspect ratio either.
        // NB: A stretched replaced item keeps to its block axis limits too, which replaced element sizing applies to
        //     its used size.
        let limits = if self.grid_item_is_subgridded(item, Axis::Row) {
            None
        } else if self.item_facts(item).is_replaced_box() {
            self.sizing().transferred_inline_size_limits_of_any_box(
                sizing_context::SizedBox::new(item.box_, &cells),
                self.item_available_space(item),
                self.intrinsic_contribution_constraints(item, axis),
            )
        } else {
            self.sizing().transferred_inline_size_limits(
                sizing_context::SizedBox::new(item.box_, &cells),
                self.item_available_space(item),
                self.intrinsic_contribution_constraints(item, axis),
            )
        };
        let transferred = |block_size| {
            let size = self.inline_size_transferred_from_block_size(item, block_size);
            limits.as_ref().map_or(size, |limits| limits.clamp(size))
        };
        if !self.item_spans_percentage_row_of_indefinite_grid(item) {
            return transferred(area_block_size);
        }
        // NB: The item outgrows a row that is a percentage of an indefinite size, so that row does not limit it.
        let minimum = self.block_size_contribution_with_aspect_ratio_minimum(item, Axis::Row, CssPixels::default());
        content_size.max(transferred(area_block_size.max(minimum)))
    }

    fn item_spans_percentage_row_of_indefinite_grid(&self, item: GridItem) -> bool {
        let grid_block_size_is_indefinite = self.use_row_alignment_container_size
            || !matches!(self.axis_available(Axis::Row), AvailableSize::Definite(_));
        let start = item.position(Axis::Row).max(0) as usize;
        grid_block_size_is_indefinite
            && self
                .axis_tracks(Axis::Row)
                .iter()
                .take(start.saturating_add(item.span(Axis::Row)))
                .skip(start)
                .any(|track| matches!(track.max_sizing, TrackSizingFunction::Fixed(value) if value.contains_percentage()))
    }

    // https://drafts.csswg.org/css-sizing-4/#aspect-ratio-minimum
    fn block_size_contribution_with_aspect_ratio_minimum(
        &self,
        item: GridItem,
        axis: Axis,
        size: CssPixels,
    ) -> CssPixels {
        if axis.is_column() || !self.item_facts(item).has_preferred_aspect_ratio() {
            return size;
        }
        let cells = self.cells_of(item);
        self.sizing()
            .automatic_minimum_size_from_aspect_ratio(
                sizing_context::SizedBox::new(item.box_, &cells),
                SizingAxis::Block,
                cells.content_inline_size,
                size,
                self.item_available_space(item),
                self.intrinsic_contribution_constraints(item, axis),
                None,
            )
            .map_or(size, |minimum| size.max(minimum))
    }

    // https://drafts.csswg.org/css-grid-2/#algo-overview
    // 3. If the min-content contribution of any grid item has changed based on the row sizes and alignment calculated
    //    in step 2, re-resolve the sizes of the grid columns with the new min-content and max-content contributions
    //    (once only).
    // NB: The items are then sized again within the rows, which are not resolved again, as in other engines.
    // https://drafts.csswg.org/css-grid-2/#algo-grid-sizing
    // "If the grid container's inline size is definite, also apply justify-content to account for the effective column
    //  gap sizes."
    // NB: The items that span a widened gap get wider grid areas, so they contribute to the rows at that width.
    fn distribute_column_space_for_row_sizing(&mut self) {
        if matches!(self.axis_available(Axis::Column), AvailableSize::Definite(_))
            && self.resolve_track_spacing(Axis::Column)
        {
            self.resolve_metrics_of_items_where(Axis::Column, |item| item.column_span > 1);
            self.resolve_sizes_of_items_where(Axis::Column, |item| item.column_span > 1);
        }
    }

    fn re_resolve_columns_with_row_sizes(&mut self) {
        let candidates = self.items_with_column_contributions_depending_on_row_sizes();
        if candidates.is_empty() {
            return;
        }
        // NB: The contributions are taken as in the first column pass, before the items have their used sizes.
        let item_sizes_were_definite: Vec<(bool, bool)> = self
            .items
            .iter()
            .map(|&item| {
                let cells = self.cells_of(item);
                (cells.has_definite_inline_size, cells.has_definite_block_size)
            })
            .collect();
        for &item in &self.items {
            self.update_cells_of(item, |cells| {
                cells.has_definite_inline_size = false;
                cells.has_definite_block_size = false;
            });
        }
        // NB: Sizing the items made the free space their auto margins absorb part of their margins. That space is no part
        //     of their contributions.
        for &index in &candidates {
            self.resolve_metrics_of_item(index, Axis::Column);
        }
        // NB: Both contributions feed the column sizing, so either changing counts.
        let contributions = |context: &Self| -> Vec<(CssPixels, CssPixels)> {
            candidates
                .iter()
                .map(|&index| {
                    let item = context.items[index];
                    (
                        context.min_content_contribution(item, Axis::Column),
                        context.max_content_contribution(item, Axis::Column),
                    )
                })
                .collect()
        };
        let before = contributions(self);
        self.use_row_sizes_for_column_percentages = true;
        if contributions(self) == before {
            // NB: The item's percentage block size can still change its used inline size through its aspect ratio,
            //     even when its intrinsic contributions do not change the column tracks.
            for &index in &candidates {
                self.resolve_metrics_of_item(index, Axis::Column);
                self.resolve_size_of_item(index, Axis::Column);
            }
            for (&item, &(inline, block)) in self.items.iter().zip(&item_sizes_were_definite) {
                self.update_cells_of(item, |cells| {
                    cells.has_definite_inline_size = inline;
                    cells.has_definite_block_size = block;
                });
            }
            return;
        }
        // NB: The columns are sized again between the gaps as specified, not as widened by content distribution.
        let available_inline_size = self.axis_available(Axis::Column);
        self.initialize_gaps_for_axis(Axis::Column, available_inline_size);
        self.resolve_item_metrics(Axis::Column);
        self.run_track_sizing(Axis::Column);
        self.resolve_percentage_inline_edges();
        self.resolve_item_sizes(Axis::Column);
        self.distribute_column_space_for_row_sizing();
        self.resolve_item_metrics(Axis::Row);
        self.offer_runs_of_items_measured_in_their_rows(RowMeasurementsAhead::ItemBlockSizesOnly);
        self.resolve_item_sizes(Axis::Row);
        // NB: Sizing the columns again marks the inline sizes definite, but leaves the block sizes as they were made.
        for (&item, &(_, block)) in self.items.iter().zip(&item_sizes_were_definite) {
            self.update_cells_of(item, |cells| cells.has_definite_block_size = block);
        }
    }

    fn intrinsic_contribution_constraints(&self, item: GridItem, axis: Axis) -> ContainingBlockConstraints {
        if !axis.is_column() {
            return self.grid_area_constraints(item);
        }
        let mut constraints = self.column_sizing_constraints(item, self.container_constraints());
        // NB: The item's percentages resolve against its grid area, which is only known here where its columns are
        //     fixed.
        constraints.percentage_basis_inline_size = self
            .fixed_track_span_size(item, Axis::Column)
            .map(|size| CssPixels::default().max(size - self.subgrid_edge_extra_margins_of(item, Axis::Column)));
        // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
        // A table's width, min-width and max-width apply to the table box inside the wrapper, so the wrapper's own
        // preferred size looks auto. Those percentages still resolve against the grid area, which the column
        // contribution is sizing, so they are cyclic and behave as their initial values here. This matches other
        // browsers, where a width: 100% table does not grow a 1fr or auto column to the grid container's width.
        if self.item_facts(item).is_table_wrapper() {
            return ContainingBlockConstraints {
                percentage_basis_inline_size: None,
                ..constraints
            };
        }
        constraints
    }

    fn grid_area_constraints(&self, item: GridItem) -> ContainingBlockConstraints {
        let inherited = self.track_sizing_constraints();
        ContainingBlockConstraints {
            percentage_basis_inline_size: Some(self.percentage_basis_size(item, Axis::Column)),
            ..inherited
        }
    }

    fn outer_edges(&self, item: GridItem, axis: Axis) -> CssPixels {
        self.item_margin_box_start(item, axis) + self.item_margin_box_end(item, axis)
    }

    fn add_outer_size(&self, item: GridItem, axis: Axis, size: CssPixels) -> CssPixels {
        size + self.outer_edges(item, axis)
    }

    fn preferred_size(&self, item: GridItem, axis: Axis) -> &'pass ComputedSize {
        let style = self.item_style(item);
        axis.select(style.width(), style.height())
    }

    fn minimum_size(&self, item: GridItem, axis: Axis) -> &'pass ComputedSize {
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // [...] as are any specified width/height constraints.
        if self.grid_item_is_subgridded(item, axis) {
            return auto_computed_size();
        }
        let style = self.item_style(item);
        axis.select(style.min_width(), style.min_height())
    }

    fn maximum_size(&self, item: GridItem, axis: Axis) -> &'pass ComputedSize {
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // [...] as are any specified width/height constraints.
        if self.grid_item_is_subgridded(item, axis) {
            return none_computed_size();
        }
        let style = self.item_style(item);
        axis.select(style.max_width(), style.max_height())
    }

    fn preferred_behaves_as_auto(&self, item: GridItem, axis: Axis) -> bool {
        let available = self.item_available_space(item);
        let behaves_as_auto = self.sizing().should_treat_size_as_auto(
            sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
            axis.sizing_axis(),
            available,
            self.track_sizing_constraints(),
        );
        // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
        // When a non-replaced grid item's percentage preferred size contributes to
        // sizing tracks in the same axis, the percentage is cyclic and behaves as
        // the property's initial value for intrinsic contribution calculations.
        let preferred_size = self.preferred_size(item, axis);
        if behaves_as_auto || (!self.item_facts(item).is_replaced_box() && preferred_size.contains_percentage()) {
            return true;
        }
        // NB: A fit-content preferred size depends on the size of the item's containing block, its grid area.
        if preferred_size.is_fit_content() {
            return true;
        }
        // NB: A percentage block size that is treated as auto is reported as not auto when the item's inline size
        //     transfers through its aspect ratio, but it must not be resolved as a percentage here.
        !axis.is_column()
            && preferred_size.contains_percentage()
            && self
                .sizing()
                .preferred_block_size(item.box_, self.track_sizing_constraints())
                .is_auto()
    }

    /// Whether an item's row stretches it to a block size that its contents size themselves against. A subgrid lays out
    /// its contents on the parent grid's tracks instead, and the lines of an item in an orthogonal flow follow its row
    /// as it is.
    fn item_block_size_is_stretched_for_its_contents(&self, item: GridItem) -> bool {
        !self.item_facts(item).is_replaced_box()
            && !self.item_establishes_orthogonal_flow(item)
            && !self.grid_item_is_subgridded(item, Axis::Column)
            && !self.grid_item_is_subgridded(item, Axis::Row)
            && self.item_is_stretched(item, Axis::Row)
    }

    /// The content block size of an item that its row stretches, once the rows are sized for the columns to be sized
    /// again, at which the percentage block sizes of its descendants resolve while its column contributions are taken.
    fn stretched_block_size_for_column_contributions(&self, item: GridItem) -> Option<CssPixels> {
        if !self.use_row_sizes_for_column_percentages || !self.item_block_size_is_stretched_for_its_contents(item) {
            return None;
        }
        let block_size = self.cells_of(item).content_block_size;
        // NB: The rows are sized, but the space align-content distributes into their gutters is not yet. A maximum
        //     block size limits the item's height already, so the stretch does not reach into that space.
        if !self.maximum_size(item, Axis::Row).is_none() {
            return Some(block_size);
        }
        Some(block_size + self.distributed_space_in_row_span(item))
    }

    fn min_content_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        if axis.is_column() {
            let cells = self.cells_of(item);
            let sized = sizing_context::SizedBox::new(item.box_, &cells);
            let constraints = self.intrinsic_contribution_constraints(item, axis);
            let size = match self.stretched_block_size_for_column_contributions(item) {
                Some(block_size) => self.sizing().calculate_min_content_inline_size_at_definite_block_size(
                    sized,
                    constraints,
                    block_size,
                ),
                None => self.sizing().calculate_min_content_inline_size(sized, constraints),
            };
            self.column_content_size_with_row_size(item, axis, size)
        } else if self.grid_item_is_column_only_subgrid(item) {
            self.column_subgrid_content_block_size(item)
        } else {
            self.sizing().calculate_min_content_block_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                self.item_available_space(item).inline_size.to_px_or_zero(),
                self.intrinsic_contribution_constraints(item, axis),
            )
        }
    }

    fn min_content_contribution(&self, item: GridItem, axis: Axis) -> CssPixels {
        self.min_content_contribution_with(item, axis, self.preferred_behaves_as_auto(item, axis))
    }

    fn min_content_contribution_with(&self, item: GridItem, axis: Axis, preferred_behaves_as_auto: bool) -> CssPixels {
        let max = self.maximum_size(item, axis);
        let maximum = if max.is_length_percentage() && !max.contains_percentage() {
            self.outer_maximum_size(item, axis)
        } else if axis.is_column()
            && max.is_length_percentage()
            && formatting_context::cyclic_percentage_intrinsic_contribution(
                self.item_facts(item).is_replaced_box(),
                true,
                AvailableSize::MinContent,
                formatting_context::CyclicPercentageSizeProperty::PreferredOrMaxSize,
            ) == formatting_context::CyclicPercentageIntrinsicContribution::ResolveAsZero
        {
            // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
            // If the box is replaced, a cyclic percentage in the value of any max size property or preferred size
            // property ('width'/'max-width'/'height'/'max-height'), is resolved against zero when calculating the
            // min-content contribution in the corresponding axis.
            // NB: Only in the inline axis: A replaced box's percentage block size behaves as auto, so that it takes
            //     its height from its aspect ratio rather than collapsing its row. And the zero-based maximum caps
            //     only the box's own size, so the contribution keeps the item's margins, borders and padding.
            let mut available_space = self.item_available_space(item);
            available_space.inline_size = AvailableSize::definite(CssPixels::default());
            let mut constraints = self.track_sizing_constraints();
            constraints.percentage_basis_inline_size = Some(CssPixels::default());
            let inner_maximum = self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                SizingProperty::MaxWidth,
                available_space,
                constraints,
            );
            self.add_outer_size(item, axis, inner_maximum)
        } else {
            CssPixels::from_raw(i32::MAX)
        };
        let content = if preferred_behaves_as_auto {
            self.min_content_size(item, axis)
        } else if let Some(size) = self.column_subgrid_content_based_block_size(item, axis, false) {
            size
        } else {
            let property = axis.select(SizingProperty::Width, SizingProperty::Height);
            self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                property,
                self.available_space.unwrap(),
                self.preferred_size_contribution_constraints(item, axis),
            )
        };
        let content = self.block_size_contribution_with_aspect_ratio_minimum(item, axis, content);
        self.clamp_contribution(item, axis, content, maximum, AvailableSize::MinContent)
    }

    fn max_content_contribution(&self, item: GridItem, axis: Axis) -> CssPixels {
        self.max_content_contribution_with(item, axis, self.preferred_behaves_as_auto(item, axis))
    }

    fn max_content_contribution_with(&self, item: GridItem, axis: Axis, preferred_behaves_as_auto: bool) -> CssPixels {
        let max = self.maximum_size(item, axis);
        let maximum = if max.is_length_percentage() && !max.contains_percentage() {
            self.outer_maximum_size(item, axis)
        } else {
            CssPixels::from_raw(i32::MAX)
        };
        let preferred = self.preferred_size(item, axis);
        let behaves_as_auto = preferred_behaves_as_auto;
        let content = if behaves_as_auto && !axis.is_column() && self.grid_item_is_column_only_subgrid(item) {
            self.column_subgrid_content_block_size(item)
        } else if item.is_column_only_subgrid
            && let Some(size) = self.column_subgrid_content_based_block_size(item, axis, false)
        {
            size
        } else if axis.is_column()
            && behaves_as_auto
            && let Some(block_size) = self.stretched_block_size_for_column_contributions(item)
        {
            let size = self.sizing().calculate_max_content_inline_size_at_definite_block_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                self.intrinsic_contribution_constraints(item, axis),
                block_size,
            );
            self.column_content_size_with_row_size(item, axis, size)
        } else if behaves_as_auto || preferred.is_fit_content() {
            let size = self.sizing().calculate_fit_content_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                self.item_available_space(item),
                self.intrinsic_contribution_constraints(item, axis),
            );
            self.column_content_size_with_row_size(item, axis, size)
        } else {
            let area_space = AvailableSpace {
                inline_size: AvailableSize::definite(self.containing_block_size(item, Axis::Column)),
                block_size: AvailableSize::definite(self.containing_block_size(item, Axis::Row)),
            };
            self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                axis.select(SizingProperty::Width, SizingProperty::Height),
                area_space,
                self.preferred_size_contribution_constraints(item, axis),
            )
        };
        let content = self.block_size_contribution_with_aspect_ratio_minimum(item, axis, content);
        self.clamp_contribution(item, axis, content, maximum, AvailableSize::MaxContent)
    }

    fn preferred_size_contribution_constraints(&self, item: GridItem, axis: Axis) -> ContainingBlockConstraints {
        if axis.is_column() && self.preferred_size(item, axis).is_intrinsic_sizing_constraint() {
            self.column_sizing_constraints(item, self.track_sizing_constraints())
        } else {
            self.track_sizing_constraints()
        }
    }

    // https://drafts.csswg.org/css-sizing-3/#intrinsic-contribution
    // A box's min-content contribution/max-content contribution in each axis is the size of the content box of a
    // hypothetical auto-sized float that contains only that box, if that hypothetical float's containing block is
    // zero-sized/infinitely-sized.
    // NB: The box in that float has its min and max sizes applied, and its min size wins over its max size.
    // A maximum clamps an outer size, so it includes the item's margins, borders and padding, whatever its box-sizing.
    fn outer_maximum_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        let inner_maximum = self.sizing().calculate_inner_size_for_property(
            sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
            axis.sizing_axis(),
            axis.select(SizingProperty::MaxWidth, SizingProperty::MaxHeight),
            self.item_available_space(item),
            self.track_sizing_constraints(),
        );
        self.add_outer_size(item, axis, inner_maximum)
    }

    /// `contribution_space` is the space of the hypothetical float's containing block in the axis: min-content for the
    /// min-content contribution, and max-content for the max-content contribution.
    fn clamp_contribution(
        &self,
        item: GridItem,
        axis: Axis,
        content: CssPixels,
        maximum: CssPixels,
        contribution_space: AvailableSize,
    ) -> CssPixels {
        let contribution = self.add_outer_size(item, axis, content).min(maximum);
        let minimum_size = self.minimum_size(item, axis);
        // NB: An intrinsic minimum, such as min-width: max-content, is the item's own intrinsic size, so it applies to
        //     the hypothetical float like a length does. A fit-content minimum fits the float's containing block.
        //     A column-only subgrid's own layout doesn't use the columns it inherits, so it can't measure its row
        //     minimum this way.
        if minimum_size.is_intrinsic_sizing_constraint()
            && (axis.is_column() || !self.grid_item_is_column_only_subgrid(item))
        {
            // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
            // For the min size properties [...] a cyclic percentage is resolved against zero for determining intrinsic
            // size contributions.
            let mut available_space = self.item_available_space(item);
            let mut constraints = self.intrinsic_contribution_constraints(item, axis);
            if axis.is_column() {
                available_space.inline_size = contribution_space;
                constraints.percentage_basis_inline_size = Some(CssPixels::default());
            } else {
                available_space.block_size = contribution_space;
                constraints.percentage_basis_block_size = Some(CssPixels::default());
            }
            let minimum = self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                axis.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
                available_space,
                constraints,
            );
            return contribution.max(self.add_outer_size(item, axis, minimum));
        }
        if !minimum_size.is_length_percentage() {
            return contribution;
        }
        // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
        // For the min size properties, as well as for margins and paddings (and gutters), a cyclic percentage is
        // resolved against zero for determining intrinsic size contributions.
        // NB: Percentages resolve against the available size in the axis as well as the percentage basis, so both are
        //     zero here.
        let mut available_space = self.item_available_space(item);
        let mut constraints = self.track_sizing_constraints();
        if axis.is_column() {
            available_space.inline_size = AvailableSize::definite(CssPixels::default());
            constraints.percentage_basis_inline_size = Some(CssPixels::default());
        } else {
            available_space.block_size = AvailableSize::definite(CssPixels::default());
            constraints.percentage_basis_block_size = Some(CssPixels::default());
        }
        let minimum = self.sizing().calculate_inner_size_for_property(
            sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
            axis.sizing_axis(),
            axis.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
            available_space,
            constraints,
        );
        contribution.max(self.add_outer_size(item, axis, minimum))
    }

    fn content_size_suggestion(&self, item: GridItem, axis: Axis) -> CssPixels {
        // The content size suggestion is the min-content size in the relevant axis
        // FIXME: clamped, if it has a preferred aspect ratio, by any definite opposite-axis minimum and maximum sizes
        // converted through the aspect ratio.
        self.min_content_size(item, axis)
    }

    fn specified_size_suggestion(&self, item: GridItem, axis: Axis) -> Option<CssPixels> {
        // https://www.w3.org/TR/css-grid-1/#specified-size-suggestion
        // If the item’s preferred size in the relevant axis is definite, then the specified size suggestion is that size.
        // It is otherwise undefined.
        //
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        if self.grid_item_is_subgridded(item, axis) {
            return None;
        }
        let preferred_size = self.preferred_size(item, axis);
        if !self.item_facts(item).is_replaced_box() && preferred_size.contains_percentage() {
            return None;
        }

        let cells = self.cells_of(item);
        let has_definite_preferred_size = axis.select(cells.has_definite_inline_size, cells.has_definite_block_size);
        if has_definite_preferred_size {
            // FIXME: consider margins, padding and borders because it is outer size.
            let containing_block_size = self.percentage_basis_size(item, axis);
            return Some(preferred_size.to_px(containing_block_size));
        }

        None
    }

    fn transferred_size_suggestion(&self, item: GridItem, axis: Axis) -> Option<CssPixels> {
        // https://www.w3.org/TR/css-grid-2/#transferred-size-suggestion
        // If the item has a preferred aspect ratio and its preferred size in the opposite axis is definite, then the transferred
        // size suggestion is that size (clamped by the opposite-axis minimum and maximum sizes if they are definite), converted
        // through the aspect ratio. It is otherwise undefined.
        let aspect_ratio = self.item_facts(item).preferred_aspect_ratio()?;
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        if self.grid_item_is_subgridded(item, axis.opposite())
            || !self.preferred_size(item, axis.opposite()).is_length()
        {
            return None;
        }
        let opposite = axis.opposite();
        let available = self.item_available_space(item);
        // NB: The columns are sized before the rows, so while the rows are sized, a percentage of the item's width
        //     resolves against its grid area, and its percentage minimum and maximum widths are definite.
        let opposite_axis_is_sized = !axis.is_column();
        let constraints = if opposite_axis_is_sized {
            self.grid_area_constraints(item)
        } else {
            self.track_sizing_constraints()
        };
        let limit_is_definite =
            |size: &ComputedSize| size.is_length() || (opposite_axis_is_sized && size.is_length_percentage());
        let inner_size = |property: SizingProperty| {
            self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                opposite.sizing_axis(),
                property,
                available,
                constraints,
            )
        };
        let mut opposite_axis_size = inner_size(opposite.select(SizingProperty::Width, SizingProperty::Height));
        if limit_is_definite(self.maximum_size(item, opposite)) {
            opposite_axis_size = opposite_axis_size.min(inner_size(
                opposite.select(SizingProperty::MaxWidth, SizingProperty::MaxHeight),
            ));
        }
        if limit_is_definite(self.minimum_size(item, opposite)) {
            opposite_axis_size = opposite_axis_size.max(inner_size(
                opposite.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
            ));
        }
        Some(
            sizing_context::SizingContext::content_size_transferred_through_aspect_ratio(
                self.item_style(item),
                &self.cells_of(item),
                aspect_ratio,
                opposite_axis_size,
                if axis.is_column() {
                    SizingAxis::Inline
                } else {
                    SizingAxis::Block
                },
            ),
        )
    }

    /// The sum of the max track sizing functions of the tracks the item spans, if they're all fixed, which its
    /// content-based minimum size is clamped to.
    // FIXME: Account for intervening fixed gutters.
    fn content_based_minimum_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        // https://www.w3.org/TR/css-grid-1/#content-based-minimum-size

        let mut result;
        // The content-based minimum size for a grid item in a given dimension is its specified size suggestion if it exists,
        if let Some(specified_size_suggestion) = self.specified_size_suggestion(item, axis) {
            result = specified_size_suggestion;
        }
        // otherwise its transferred size suggestion if that exists,
        else if let Some(transferred_size_suggestion) = self.transferred_size_suggestion(item, axis) {
            result = transferred_size_suggestion;
        }
        // else its content size suggestion.
        else {
            result = self.content_size_suggestion(item, axis);
        }
        result = self.block_size_contribution_with_aspect_ratio_minimum(item, axis, result);

        // However, if in a given dimension the grid item spans only grid tracks that have a fixed max track sizing function, then
        // its specified size suggestion and content size suggestion in that dimension (and its input from this dimension to the
        // transferred size suggestion in the opposite dimension) are further clamped to less than or equal to the stretch fit into
        // the grid area’s maximum size in that dimension, as represented by the sum of those grid tracks’ max track sizing functions
        // plus any intervening fixed gutters.
        if let Some(fixed_track_limit) = self.fixed_track_span_size(item, axis) {
            // NB: The stretch fit into that size leaves room for the item's margins, borders and padding.
            result = result.min(CssPixels::default().max(fixed_track_limit - self.outer_edges(item, axis)));
        }

        // In all cases, the size suggestion is additionally clamped by the maximum size in the affected axis, if it’s definite.
        let maximum_size = self.maximum_size(item, axis);
        if maximum_size.is_length_percentage() && !maximum_size.contains_percentage() {
            result = result.min(maximum_size.to_px(CssPixels::default()));
        }

        // If the item is a compressible replaced element, and has a definite preferred size or maximum size in the relevant axis,
        // the size suggestion is capped by those sizes; for this purpose, any indefinite percentages in these sizes are resolved
        // against zero (and considered definite).
        // FIXME: "compressible replaced element" includes more elements than is_replaced_box().
        // AD-HOC: Only in the inline axis. A replaced box's percentage block size with nothing to resolve against
        //         behaves as auto instead, as it does for its min-content contribution, for web compatibility. So an
        //         image with height: 100% in an auto row keeps its content size as its minimum, and the row grows to
        //         fit it, as in other engines.
        let preferred_size = self.preferred_size(item, axis);
        if self.item_facts(item).is_replaced_box()
            && axis.is_column()
            && (preferred_size.is_percentage() || maximum_size.is_percentage())
        {
            // NOTE: Implements "for this purpose, any indefinite percentages in these sizes are resolved
            //       against zero (and considered definite)." part.
            result = CssPixels::default();
        }

        result
    }

    fn automatic_minimum_size(&self, item: GridItem, axis: Axis) -> CssPixels {
        // To provide a more reasonable default minimum size for grid items, the used value of its automatic minimum size
        // in a given axis is the content-based minimum size if all of the following are true:
        // - it is not a scroll container
        // - it spans at least one track in that axis whose min track sizing function is auto
        // - if it spans more than one track in that axis, none of those tracks are flexible
        if self.automatic_minimum_is_content_based(item, axis) {
            return self.content_based_minimum_size(item, axis);
        }
        // Otherwise, the automatic minimum size is zero, as usual.
        CssPixels::default()
    }

    fn automatic_minimum_is_content_based(&self, item: GridItem, axis: Axis) -> bool {
        let available = self.axis_available(axis);
        let tracks = self.axis_tracks(axis);
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(tracks.len());
        if start >= end {
            return false;
        }
        let spans_auto = tracks[start..end]
            .iter()
            .any(|track| track.min_sizing.is_auto(available));
        let spans_flexible = tracks[start..end]
            .iter()
            .any(|track| track.max_sizing.flex_factor().is_some());
        spans_auto && !self.item_facts(item).is_scroll_container() && (item.span(axis) == 1 || !spans_flexible)
    }

    fn minimum_contribution(
        &self,
        item: GridItem,
        axis: Axis,
        preferred_behaves_as_auto: bool,
        min_content_contribution: &std::cell::OnceCell<CssPixels>,
        max_content_contribution: &std::cell::OnceCell<CssPixels>,
    ) -> (CssPixels, Option<AutomaticMinimumClamp>) {
        let min_content_contribution = || {
            *min_content_contribution
                .get_or_init(|| self.min_content_contribution_with(item, axis, preferred_behaves_as_auto))
        };
        let max_content_contribution = || {
            *max_content_contribution
                .get_or_init(|| self.max_content_contribution_with(item, axis, preferred_behaves_as_auto))
        };
        // The minimum contribution of an item is the smallest outer size it can have.
        // Specifically, if the item’s computed preferred size behaves as auto or depends on the size of its
        // containing block in the relevant axis, its minimum contribution is the outer size that would
        // result from assuming the item’s used minimum size as its preferred size; else the item’s minimum
        // contribution is its min-content contribution. Because the minimum contribution often depends on
        // the size of the item’s content, it is considered a type of intrinsic size contribution.
        // NB: The height of an item with a preferred aspect ratio, replaced or not, is reported as not auto because it
        //     transfers from the item's width, but it still behaves as auto here.
        let facts = self.item_facts(item);
        let automatic_size_with_aspect_ratio =
            self.preferred_size(item, axis).is_auto() && facts.has_preferred_aspect_ratio();
        if !preferred_behaves_as_auto && !automatic_size_with_aspect_ratio {
            return (min_content_contribution(), None);
        }
        let minimum = self.minimum_size(item, axis);
        let table_wrapper_minimum_is_cyclic =
            axis.is_column() && self.item_facts(item).is_table_wrapper() && minimum.contains_percentage();
        let mut clamp = None;
        let content = if minimum.is_auto() || table_wrapper_minimum_is_cyclic {
            if self.automatic_minimum_is_content_based(item, axis)
                && let Some(limit) = self.fixed_track_span_size(item, axis)
            {
                clamp = Some(AutomaticMinimumClamp {
                    limit,
                    outer_edges: self.outer_edges(item, axis),
                });
            }
            self.automatic_minimum_size(item, axis)
        } else if minimum.is_min_content() || minimum.is_fit_content() {
            return (min_content_contribution(), None);
        } else if minimum.is_max_content() {
            return (max_content_contribution(), None);
        } else {
            self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                axis.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
                self.item_available_space(item),
                self.track_sizing_constraints(),
            )
        };
        (self.add_outer_size(item, axis, content), clamp)
    }

    fn fixed_track_limit(&self, item: GridItem, axis: Axis) -> Option<CssPixels> {
        // https://drafts.csswg.org/css-grid-2/#algo-spanning-items
        // For an item spanning multiple tracks, the upper limit used to calculate its limited min-/max-content
        // contribution is the sum of the fixed max track sizing functions of any tracks it spans, and is applied
        // if it only spans such tracks.
        //
        // https://drafts.csswg.org/css-grid-2#algo-terms
        // In all cases, treat auto and fit-content() as max-content, except where specified otherwise for fit-content().
        let available = self.axis_available(axis);
        let tracks = self.axis_tracks(axis);
        let gaps = self.axis_gaps(axis);
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(tracks.len());
        if start == end {
            return None;
        }
        let mut result = CssPixels::default();
        for (index, track) in tracks.iter().enumerate().take(end).skip(start) {
            let max = track.max_sizing;
            if max.is_fixed(available)
                || matches!(max, TrackSizingFunction::FitContent(value) if !value.contains_percentage() || matches!(available, AvailableSize::Definite(_)))
            {
                result += max.resolve(available);
            } else {
                return None;
            }
            if index + 1 < end {
                result += gaps.get(index).map_or(CssPixels::default(), |gap| gap.base_size);
            }
        }
        Some(result)
    }

    // NB: The grid container's own sizing properties resolve against the space it was given, not the indefinite block
    //     size its rows are sized with during intrinsic measurement.
    fn container_available_space(&self) -> AvailableSpace {
        self.layout_input.as_ref().unwrap().available_space
    }

    fn calculate_grid_container_maximum_size(&self, axis: Axis) -> CssPixels {
        if axis.is_column()
            && let Some(maximum_inline_size) = self.maximum_inline_size_resolved_by_caller
        {
            return maximum_inline_size;
        }
        let available = self.container_available_space();
        let constraints = self.layout_input.as_ref().unwrap().containing_block_constraints;
        self.sizing().calculate_inner_size_for_property(
            sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
            axis.sizing_axis(),
            axis.select(SizingProperty::MaxWidth, SizingProperty::MaxHeight),
            available,
            constraints,
        )
    }

    fn maximum_size_is_unresolvable_during_measurement(&self, axis: Axis) -> bool {
        let style = self.container_style;
        let maximum = axis.select(style.max_width(), style.max_height());
        if !maximum.is_intrinsic_sizing_constraint() {
            return false;
        }
        // Sizing the columns can require sizing the rows, whose intrinsic maximum needs the columns again.
        // Only an inline maximum the caller has already measured can limit that intrinsic inline size.
        if self
            .container_available_space()
            .inline_size
            .is_intrinsic_sizing_constraint()
        {
            return !axis.is_column() || self.maximum_inline_size_resolved_by_caller.is_none();
        }
        !axis.is_column() && self.own_block_size_is_being_measured()
    }

    fn own_block_size_is_being_measured(&self) -> bool {
        self.layout_input
            .as_ref()
            .is_some_and(|input| input.sizing.content_block_size_measurement.is_some())
    }

    fn grid_container_maximum_size(&self, axis: Axis) -> Option<CssPixels> {
        if self.maximum_size_is_unresolvable_during_measurement(axis) {
            return None;
        }
        let space = self.container_available_space();
        let available = axis.select(space.inline_size, space.block_size);
        let constraints = self.layout_input.as_ref().unwrap().containing_block_constraints;
        // NB: A percentage resolves against the containing block, also while the grid measures its own intrinsic size.
        //     Where it is cyclic, as in the contribution of an item to the auto columns of a grid, the percentage
        //     basis is unknown. A fit-content() maximum would measure the grid again, so it stays treated as none.
        let available = match constraints.percentage_basis_inline_size {
            Some(basis)
                if axis.is_column()
                    && self.container_style.max_width().contains_percentage()
                    && !self.container_style.max_width().is_intrinsic_sizing_constraint() =>
            {
                AvailableSize::Definite(basis)
            }
            _ => available,
        };
        let is_none = if axis.is_column() {
            self.sizing()
                .should_treat_max_inline_size_as_none(self.run.box_, available, constraints)
        } else {
            self.sizing()
                .should_treat_max_block_size_as_none(self.run.box_, available, constraints)
        };
        if is_none {
            return None;
        }
        Some(self.calculate_grid_container_maximum_size(axis))
    }

    fn grid_container_maximum_size_for_maximize_tracks(&self, axis: Axis) -> Option<CssPixels> {
        let available_size = self.axis_available(axis);
        let computed_values = self.container_style;
        let should_treat_grid_container_maximum_size_as_none = if axis.is_column() {
            self.sizing().should_treat_max_inline_size_as_none(
                self.run.box_,
                available_size,
                self.layout_input.as_ref().unwrap().containing_block_constraints,
            )
        } else {
            !computed_values.max_height().is_auto()
        };

        if should_treat_grid_container_maximum_size_as_none
            || self.maximum_size_is_unresolvable_during_measurement(axis)
        {
            return None;
        }
        Some(self.calculate_grid_container_maximum_size(axis))
    }

    fn limited_content_contribution(
        &self,
        content: CssPixels,
        minimum: CssPixels,
        fixed_track_limit: &std::cell::OnceCell<Option<CssPixels>>,
        grid_container_maximum_size: &std::cell::OnceCell<Option<CssPixels>>,
        item: GridItem,
        axis: Axis,
    ) -> CssPixels {
        // The limited min-content contribution of an item is its min-content contribution,
        // limited by the max track sizing function (which could be the argument to a fit-content() track
        // sizing function) if that is fixed and ultimately floored by its minimum contribution.
        //
        // The limited max-content contribution of an item is its max-content contribution,
        // limited by the max track sizing function (which could be the argument to a fit-content() track
        // sizing function) if that is fixed and ultimately floored by its minimum contribution.
        if content < minimum {
            return minimum;
        }
        if let Some(limit) = *fixed_track_limit.get_or_init(|| self.fixed_track_limit(item, axis)) {
            return content.min(limit).max(minimum);
        }
        if let Some(maximum) = *grid_container_maximum_size.get_or_init(|| self.grid_container_maximum_size(axis))
            && content > maximum
        {
            return maximum;
        }
        content
    }

    fn item_contributes_to_track_sizing(&self, item: GridItem, axis: Axis) -> bool {
        let available = self.axis_available(axis);
        let tracks = self.axis_tracks(axis);
        let start = item.position(axis).max(0) as usize;
        let end = start.saturating_add(item.span(axis)).min(tracks.len());
        if start >= end {
            return false;
        }
        tracks[start..end].iter().any(|track| {
            track.min_sizing.is_intrinsic(available)
                || track.max_sizing.is_intrinsic(available)
                || (track.max_sizing.flex_factor().is_some() && !matches!(available, AvailableSize::Definite(_)))
        })
    }

    fn item_contribution(&self, item: GridItem, axis: Axis, combined_track_count: usize) -> ItemContribution {
        let spanned_tracks = Self::spanned_interleaved_range(item, axis, combined_track_count);
        if !self.item_contributes_to_track_sizing(item, axis) {
            return ItemContribution {
                spanned_tracks,
                span: item.span(axis),
                minimum: CssPixels::default(),
                min_content: CssPixels::default(),
                limited_min_content: CssPixels::default(),
                max_content: CssPixels::default(),
                limited_max_content: CssPixels::default(),
                row_baseline: None,
                automatic_minimum_clamp: None,
            };
        }
        let preferred_behaves_as_auto = self.preferred_behaves_as_auto(item, axis);
        let min_content = std::cell::OnceCell::new();
        let max_content = std::cell::OnceCell::new();
        let (minimum, automatic_minimum_clamp) =
            self.minimum_contribution(item, axis, preferred_behaves_as_auto, &min_content, &max_content);
        let min_content =
            *min_content.get_or_init(|| self.min_content_contribution_with(item, axis, preferred_behaves_as_auto));
        let max_content =
            *max_content.get_or_init(|| self.max_content_contribution_with(item, axis, preferred_behaves_as_auto));
        let fixed_track_limit = std::cell::OnceCell::new();
        let grid_container_maximum_size = std::cell::OnceCell::new();
        let limited_min = self.limited_content_contribution(
            min_content,
            minimum,
            &fixed_track_limit,
            &grid_container_maximum_size,
            item,
            axis,
        );
        let limited_max = self.limited_content_contribution(
            max_content,
            minimum,
            &fixed_track_limit,
            &grid_container_maximum_size,
            item,
            axis,
        );
        ItemContribution {
            spanned_tracks,
            span: item.span(axis),
            minimum,
            min_content,
            limited_min_content: limited_min,
            max_content,
            limited_max_content: limited_max,
            row_baseline: None,
            automatic_minimum_clamp,
        }
    }

    fn grid_item_is_subgridded(&self, item: GridItem, axis: Axis) -> bool {
        self.item_facts(item).display().is_grid_inside() && self.node_is_subgridded(item.box_, axis)
    }

    fn node_is_subgridded(&self, node: Node, axis: Axis) -> bool {
        if !self.facts(node).display().is_grid_inside()
            || self.is_grid_lanes_stacking_axis(axis)
            || !self.can_be_subgrid(node)
        {
            return false;
        }
        let grid_style = self.grid_style(node);
        self.select_item_grid_axis(
            node,
            axis,
            grid_style.template_columns.is_subgrid,
            grid_style.template_rows.is_subgrid,
        )
    }

    fn grid_item_is_column_only_subgrid(&self, item: GridItem) -> bool {
        item.is_column_only_subgrid
    }

    /// The extra margin a subgrid gives the items at its start and end edges in a subgridded axis, in the order its
    /// tracks run.
    fn subgrid_edge_extra_margins(&self, axis: Axis) -> Option<(CssPixels, CssPixels)> {
        if !self.container_is_subgridded(axis) {
            return None;
        }
        self.parent_grid_placement()?;
        // https://drafts.csswg.org/css-grid-2/#subgrid-margins
        // In this process, the sum of the subgrid's margin, padding, scrollbar
        // gutter, and border at each edge are applied as an extra layer of
        // (potentially negative) margin to the items at those edges.
        // This extra layer of "margin" accumulates through multiple levels of
        // subgrids.
        //
        // NB: The cells of a box do not hold its scrollbar gutters yet.
        let used = &self.container_cells;
        let (left_or_top, right_or_bottom) = if axis.is_column() {
            (
                used.margin_left()
                    + used.border_left()
                    + used.padding_left()
                    + self.extra_margin_from_parent_grid(geometry::Side::Left),
                used.padding_right()
                    + used.border_right()
                    + used.margin_right()
                    + self.extra_margin_from_parent_grid(geometry::Side::Right),
            )
        } else {
            (
                used.margin_top()
                    + used.border_top()
                    + used.padding_top()
                    + self.extra_margin_from_parent_grid(geometry::Side::Top),
                used.padding_bottom()
                    + used.border_bottom()
                    + used.margin_bottom()
                    + self.extra_margin_from_parent_grid(geometry::Side::Bottom),
            )
        };
        Some(if self.tracks_are_reversed(axis) {
            (right_or_bottom, left_or_top)
        } else {
            (left_or_top, right_or_bottom)
        })
    }

    fn apply_subgrid_edge_extra_margins(&self, item: &mut GridItem, axis: Axis) {
        let Some((start, end)) = self.subgrid_edge_extra_margins(axis) else {
            return;
        };
        let position = item.position(axis);
        let span = item.span(axis);
        let track_count = self.axis_tracks(axis).len() as i32;
        let (item_left_or_top, item_right_or_bottom) = if axis.is_column() {
            (&mut item.extra_margin_left, &mut item.extra_margin_right)
        } else {
            (&mut item.extra_margin_top, &mut item.extra_margin_bottom)
        };
        let (item_start, item_end) = if self.tracks_are_reversed(axis) {
            (item_right_or_bottom, item_left_or_top)
        } else {
            (item_left_or_top, item_right_or_bottom)
        };
        if position == 0 {
            *item_start += start;
        }
        if position + span as i32 == track_count {
            *item_end += end;
        }
    }

    /// Runs `measure` on a scratch grid context for `subgrid` that has this grid as its parent grid, so the
    /// subgrid sees the tracks it inherits from this grid — unlike a generic intrinsic measurement, which
    /// lays the subgrid out with no parent grid at all.
    fn measure_subgrid<R>(
        &self,
        subgrid: GridItem,
        measure: impl for<'a> FnOnce(&mut GridFormattingContext<'a>, &FormattingContextRun<'a>) -> R,
    ) -> R {
        let parent = self.subgrid_parent_of(subgrid.box_);
        measure_subgrid_of_parent(
            self.run.pass,
            subgrid.box_,
            self.cells_of(subgrid),
            parent.as_ref(),
            measure,
        )
    }

    /// The min-content and max-content inline sizes of an item that's a subgrid in the row axis only. Its columns are
    /// its own, but where its items go depends on the rows it inherits from this grid: an item may be placed by a line
    /// name that only this grid declares. So it's measured with this grid as its parent grid, rather than as a grid
    /// on its own, where such an item would be placed on an implicit line instead.
    ///
    /// https://drafts.csswg.org/css-grid-2/#subgrid-line-name-inheritance
    /// Since subgrids can be placed before their contents are placed, the subgridded lines automatically receive the
    /// explicit line names specified on the corresponding lines of the parent grid.
    fn row_only_subgrid_content_inline_sizes(
        &self,
        subgrid: GridItem,
        constraints: ContainingBlockConstraints,
    ) -> sizing_context::ContentSizes {
        let key = RowOnlySubgridContentInlineSizesKey {
            subgrid: subgrid.box_,
            constraints,
            placement: subgrid.placement(),
            column_lines: self.column_lines.clone(),
            row_lines: self.row_lines.clone(),
        };
        if let Some((_, sizes)) = self
            .row_only_subgrid_content_inline_sizes
            .borrow()
            .iter()
            .find(|(measured_key, _)| *measured_key == key)
        {
            return *sizes;
        }
        let content_inline_size_under = |inline_size| {
            self.measure_subgrid(subgrid, |context, _| {
                let input = LayoutInput::new(
                    AvailableSpace {
                        inline_size,
                        block_size: AvailableSize::Indefinite,
                    },
                    constraints,
                    ParticipationInParentFormattingContext::Root,
                );
                clamp_to_max_dimension_value(context.content_inline_size(input, None))
            })
        };
        let mut sizes = sizing_context::ContentSizes {
            min: content_inline_size_under(AvailableSize::MinContent),
            max: content_inline_size_under(AvailableSize::MaxContent),
        };
        let legend = self.facts(subgrid.box_).rendered_legend();
        if !legend.is_invalid() {
            let sizing = self.sizing();
            let child_constraints =
                sizing.constraints_for_child_context(subgrid.box_, &self.cells_of(subgrid), constraints);
            let legend_sizes = sizing
                .outer_inline_contributions(legend, AvailableSize::Indefinite, child_constraints)
                .margin_box_contributions();
            sizes = sizes.largest_of(legend_sizes);
        }
        self.row_only_subgrid_content_inline_sizes
            .borrow_mut()
            .push((key, sizes));
        sizes
    }

    /// The content block size of an item that's a subgrid in the column axis only. Its rows are its own,
    /// so it contributes to this grid's rows as an ordinary item — but the block size of its content depends
    /// on the columns it inherits from this grid, so it's measured with this grid as its parent grid.
    ///
    /// https://drafts.csswg.org/css-grid-2/#algo-grid-sizing
    /// As with sizing columns, items which are subgridded only in the inline axis, and whose grid container size in
    /// the block axis depends on the size of its contents are also introspected. (As with sizing columns, the size
    /// contribution to this grid's row sizing is taken under the provision of having determined its track sizing
    /// only up to this corresponding point in the algorithm; and again, this introspection is recursive.)
    ///
    /// NB: This matches Blink (ComputeBlockSizeForSubgrid() in GridLayoutAlgorithm::ContributionSizeForGridItem()),
    /// Gecko (UsedTrackSizes::ResolveTrackSizesForAxis() copies the parent's sizes into a subgrid's measuring
    /// reflow), and WebKit (GridTrackSizingAlgorithm::copyUsedTrackSizesForSubgrid()).
    fn column_subgrid_content_block_size(&self, subgrid: GridItem) -> CssPixels {
        let key = self.column_subgrid_block_size_key(subgrid);
        if let Some(size) = self.subgrid_block_size_memo().get(&key, &self.run.pass) {
            return size;
        }
        let size = self.column_subgrid_measurement(subgrid).measure(self.run.pass);
        self.subgrid_block_size_memo().keep(
            key,
            MeasuredSubgridBlockSize {
                size,
                unreported_host_findings: None,
            },
        );
        size
    }

    fn column_subgrid_block_size_key(&self, subgrid: GridItem) -> SubgridBlockSizeKey {
        let constraints = self.track_sizing_constraints();
        SubgridBlockSizeKey {
            subgrid: subgrid.box_,
            inline_size: match self.item_available_space(subgrid).inline_size {
                AvailableSize::Definite(size) => Some(size.raw_value()),
                _ => None,
            },
            percentage_bases: [
                constraints.percentage_basis_inline_size,
                constraints.percentage_basis_block_size,
                constraints.quirks_mode_percentage_basis_block_size,
            ]
            .map(|basis| basis.map(CssPixels::raw_value)),
            parent_column_and_gap_sizes: self
                .columns
                .iter()
                .chain(self.column_gaps.iter())
                .map(|track| track.base_size.raw_value())
                .collect(),
            extra_margins: [
                subgrid.extra_margin_top.raw_value(),
                subgrid.extra_margin_right.raw_value(),
                subgrid.extra_margin_bottom.raw_value(),
                subgrid.extra_margin_left.raw_value(),
            ],
        }
    }

    fn column_subgrid_measurement(&self, subgrid: GridItem) -> ColumnSubgridMeasurement<'_> {
        let has_rendered_legend = !self.facts(subgrid.box_).rendered_legend().is_invalid();
        ColumnSubgridMeasurement {
            subgrid: subgrid.box_,
            parent: self.subgrid_parent_of(subgrid.box_),
            cells: self.cells_of(subgrid),
            inline_size: self.item_available_space(subgrid).inline_size,
            constraints: self.track_sizing_constraints(),
            run_of_fieldset_with_legend: has_rendered_legend
                .then(|| formatting_context::RunRequest::of_shape(self.item_run_shape(subgrid))),
        }
    }

    /// Measures the content block sizes of those column subgrids among the items at `candidates` that sizing the rows
    /// asks for, and keeps them where column_subgrid_content_block_size() finds them.
    fn measure_column_subgrids_ahead(&self, candidates: &[usize]) {
        let unmeasured: Vec<(GridItem, SubgridBlockSizeKey)> = candidates
            .iter()
            .map(|&index| self.items[index])
            .filter(|&item| {
                self.grid_item_is_column_only_subgrid(item)
                    && self.item_contributes_to_track_sizing(item, Axis::Row)
                    && (self.preferred_size(item, Axis::Row).is_intrinsic_sizing_constraint()
                        || self.preferred_behaves_as_auto(item, Axis::Row))
            })
            .map(|item| (item, self.column_subgrid_block_size_key(item)))
            .filter(|(_, key)| !self.subgrid_block_size_memo().holds(key))
            .collect();
        // NB: The candidates have enough work for a fork together, but these may be only a few small ones of them.
        if unmeasured.is_empty()
            || parallel_layout::fork_candidates(&self.run.pass, 0..unmeasured.len(), |index| unmeasured[index].0.box_)
                .is_empty()
        {
            return;
        }
        let jobs: Vec<(SubgridBlockSizeKey, ColumnSubgridMeasurement<'_>)> = unmeasured
            .into_iter()
            .map(|(item, key)| (key, self.column_subgrid_measurement(item)))
            .collect();
        let measured = parallel_layout::lay_out_in_parallel(
            &self.run.pass,
            jobs,
            |(_, measurement)| measurement.subgrid,
            |pass, (key, measurement)| {
                let host_findings = run_state::HostFindingsSink::default();
                let size = measurement.measure(pass.noting_host_findings_in(&host_findings));
                let host_findings = host_findings.take();
                let measured = MeasuredSubgridBlockSize {
                    size,
                    unreported_host_findings: (!host_findings.is_empty()).then(|| Box::new(host_findings)),
                };
                (key, measured)
            },
        );
        // NB: Where the jobs could not be handed out, the sizing step measures each subgrid as it asks for it.
        for (key, measured) in measured.unwrap_or_default() {
            self.subgrid_block_size_memo().keep(key, measured);
        }
    }

    /// The block size of a column-only subgrid whose height is sized by its content: min-content, max-content, or
    /// fit-content — and auto, when `auto_is_fit_content` says the caller resolves auto as fit-content. Those
    /// content sizes have to be measured against the columns the subgrid inherits, too.
    ///
    /// https://drafts.csswg.org/css-grid-2/#subgrid-size-contribution
    /// The subgrid itself lays out as an ordinary grid item in its parent grid, but acts as if it was completely
    /// empty for track sizing purposes in the subgridded dimension.
    fn column_subgrid_content_based_block_size(
        &self,
        item: GridItem,
        axis: Axis,
        auto_is_fit_content: bool,
    ) -> Option<CssPixels> {
        if axis.is_column() || !self.grid_item_is_column_only_subgrid(item) {
            return None;
        }
        let preferred = self.preferred_size(item, axis);
        let is_content_based =
            preferred.is_intrinsic_sizing_constraint() || (auto_is_fit_content && preferred.is_auto());
        is_content_based.then(|| self.column_subgrid_content_block_size(item))
    }

    fn subgrid_item_contributions_to_track_sizing(&self, subgrid: GridItem, axis: Axis) -> Vec<ItemContribution> {
        let live = self.cells_of(subgrid);
        let mut available = self.available_space.unwrap();
        if !axis.is_column() && live.has_definite_inline_size {
            available.inline_size = AvailableSize::definite(live.content_inline_size);
        }
        // NB: The subgrid's size in the axis being sized depends on the tracks it contributes to, so it is not known
        //     yet, and percentages against it (such as those of its gaps) resolve as for an indefinite size.
        if axis.is_column() {
            available.inline_size = AvailableSize::Indefinite;
        } else {
            available.block_size = AvailableSize::Indefinite;
        }
        let input = LayoutInput::new(
            available,
            self.track_sizing_constraints(),
            ParticipationInParentFormattingContext::Item,
        );
        self.measure_subgrid(subgrid, |context, _| {
            context.reset_for_run(input);
            // https://drafts.csswg.org/css-grid-2/#algo-grid-sizing
            // To find the inline-axis available space for any items whose block-axis size contributions require it,
            // use the grid column sizes calculated in the previous step.
            //
            // NB: So while this grid sizes its rows, a subgrid that inherits its columns lays its items out in those
            //     resolved widths, rather than sizing the columns again from its own items alone.
            context.inherits_resolved_parent_columns = !axis.is_column();
            // NB: The parent grid sizes `axis`, which may be the other axis of a subgrid in an orthogonal frame.
            let parent_axis = axis;
            let axis = context.axis_along_parent_axis(parent_axis);
            if axis == Axis::Row {
                let legend = self.facts(subgrid.box_).rendered_legend();
                if !legend.is_invalid() {
                    context.container_cells.get_mut().border_top =
                        block_formatting_context::measure_fieldset_block_start_border(
                            self.run.pass,
                            self.item_run_shape(subgrid),
                            legend,
                        );
                }
            }
            let axis_along_parent_columns = context.axis_along_parent_axis(Axis::Column);
            let grid_style = context.grid_style(context.run.box_);
            context.cache_subgrid_axes(grid_style);
            let (columns, rows) = context.initialize_lines(grid_style);
            context.place_items();
            context.initialize_tracks(grid_style, &columns, &rows);
            if !parent_axis.is_column() {
                let mut items = std::mem::take(&mut context.items);
                for item in &mut items {
                    context.apply_subgrid_edge_extra_margins(item, axis_along_parent_columns);
                }
                context.items = items;
                context.resolve_item_metrics(axis_along_parent_columns);
                context.run_track_sizing(axis_along_parent_columns);
                if axis_along_parent_columns.is_column() {
                    context.resolve_percentage_inline_edges();
                }
                context.resolve_item_sizes(axis_along_parent_columns);
                if axis_along_parent_columns.is_column() {
                    context.distribute_column_space_for_row_sizing();
                }
            }
            context.resolve_item_metrics(axis);

            let mut items = std::mem::take(&mut context.items);
            for item in &mut items {
                context.apply_subgrid_edge_extra_margins(item, axis);
            }
            context.items = items;

            let mut contributions = context.item_contributions_with_unshimmed_row_baselines(axis);
            // https://drafts.csswg.org/css-grid-2/#alignment
            // The grid items of subgrids participate in alignment, including baseline alignment, together with their
            // parent grid's items.
            // NB: So the items of a subgrid that shares this grid's rows are shimmed along with this grid's own. Where the
            //     subgrid's rows or columns run another way than this grid's rows, its items share their baselines only
            //     with one another.
            let shares_row_baselines_with_parent = !parent_axis.is_column()
                && if axis == parent_axis {
                    !context.subgrid_axis_runs_against_parent(axis) && !self.run.pass.frame.is_transposed()
                } else {
                    context.columns_share_baselines_with_parent_rows()
                };
            if shares_row_baselines_with_parent {
                for contribution in &mut contributions {
                    if let Some(row_baseline) = contribution.row_baseline.as_mut() {
                        row_baseline.is_in_subgrid = true;
                    }
                }
            } else {
                Self::shim_row_baselines(&mut contributions);
                for contribution in &mut contributions {
                    contribution.row_baseline = None;
                }
            }
            // https://drafts.csswg.org/css-grid-2/#subgrid-edge-placeholders
            // For each edge of a non-empty subgrid, to account for the subgrid's margin/border/padding (and any
            // scrollbar gutter) at that edge, a hypothetical item is contributed to the track sizing algorithm for each
            // span size in the set of items spanning into the occupied track closest to that edge of the subgrid.
            // INTEROP: Like other engines, we contribute one hypothetical item to each edge track of every subgrid,
            //          empty or not, sized to the subgrid's margin/border/padding at that edge, so that the edge tracks
            //          fit them even when no item is placed in them.
            if let Some((start_margin, end_margin)) = context.subgrid_edge_extra_margins(axis) {
                let track_count = subgrid.span(parent_axis);
                let hypothetical_item = |track: usize, size: CssPixels| ItemContribution {
                    spanned_tracks: Self::interleaved_index_of_track(track)
                        ..Self::interleaved_index_of_track(track) + 1,
                    span: 1,
                    minimum: size,
                    min_content: size,
                    limited_min_content: size,
                    max_content: size,
                    limited_max_content: size,
                    row_baseline: None,
                    automatic_minimum_clamp: None,
                };
                if track_count == 1 {
                    let size = start_margin + end_margin;
                    if size > CssPixels::default() {
                        contributions.push(hypothetical_item(0, size));
                    }
                } else if track_count > 1 {
                    if start_margin > CssPixels::default() {
                        contributions.push(hypothetical_item(0, start_margin));
                    }
                    if end_margin > CssPixels::default() {
                        contributions.push(hypothetical_item(track_count - 1, end_margin));
                    }
                }
            }
            let interleaved_index_offset_in_parent =
                Self::interleaved_index_of_track(subgrid.position(parent_axis).max(0) as usize);
            // NB: A subgrid that runs against its parent grid numbers the tracks it shares with it from the other end.
            let interleaved_entry_count = subgrid.span(parent_axis).saturating_mul(2).saturating_sub(1);
            let runs_against_parent = context.subgrid_axis_runs_against_parent(axis);
            for contribution in &mut contributions {
                if runs_against_parent {
                    let start = interleaved_entry_count.saturating_sub(contribution.spanned_tracks.end);
                    let end = interleaved_entry_count.saturating_sub(contribution.spanned_tracks.start);
                    contribution.spanned_tracks = start..end;
                }
                contribution.spanned_tracks.start += interleaved_index_offset_in_parent;
                contribution.spanned_tracks.end += interleaved_index_offset_in_parent;
            }
            contributions
        })
    }

    fn item_contributions_to_track_sizing(&self, axis: Axis) -> Vec<ItemContribution> {
        // https://drafts.csswg.org/css-grid-2/#subgrid-size-contribution
        // The subgrid itself lays out as an ordinary grid item in its parent grid,
        // but acts as if it was completely empty for track sizing purposes
        // in the subgridded dimension.
        //
        // https://drafts.csswg.org/css-grid-2/#subgrid-item-contribution
        // The subgrid's own grid items participate in the sizing of its parent grid
        // in the subgridded dimension(s) and are aligned to it in those dimensions.
        //
        // https://drafts.csswg.org/css-grid-2/#algo-grid-sizing
        // In this process, any grid item which is subgridded in the grid container’s
        // inline axis is treated as empty and its grid items (the grandchildren) are
        // treated as direct children of the grid container (their grandparent).
        // This introspection is recursive.
        //
        // In this process, any grid item which is subgridded in the grid container’s
        // block axis is treated as empty and its grid items (the grandchildren) are
        // treated as direct children of the grid container (their grandparent).
        // This introspection is recursive.
        let mut contributions = self.item_contributions_with_unshimmed_row_baselines(axis);
        let shared = Self::shim_row_baselines(&mut contributions);
        if !axis.is_column() && self.lanes.is_none() {
            // NB: The items of a subgrid share the baselines of the rows this grid sized, which it places them with,
            //     and the subgrid takes them from this grid when it places its own items.
            *self.row_baselines_of_subgrid_items.borrow_mut() = SharedRowBaselines::of(&contributions, true);
            *self.row_baselines_for_subgrids.borrow_mut() = shared;
        }
        contributions
    }

    /// The contributions of this grid's items to the tracks of `axis`, where the items that baseline-align in their row
    /// record their baselines rather than take their shims, so that a parent grid sharing those rows can shim them
    /// along with its own items.
    fn item_contributions_with_unshimmed_row_baselines(&self, axis: Axis) -> Vec<ItemContribution> {
        if self.lanes.is_some_and(|lanes| lanes.grid_axis == axis) {
            return self.grid_lanes_item_contributions_to_track_sizing(axis);
        }
        let track_count = self.axis_tracks(axis).len();
        let column_baseline_shims = if self.lanes.is_none() && axis.is_column() {
            self.column_baseline_shims()
        } else {
            Vec::new()
        };
        let row_baselines = if self.lanes.is_none() && !axis.is_column() {
            self.row_baselines_for_track_sizing()
        } else if axis.is_column() {
            self.column_baselines_shared_with_parent_rows()
        } else {
            Vec::new()
        };
        let mut result = Vec::new();
        for (item_index, item) in self.items.iter().copied().enumerate() {
            if self.grid_item_is_subgridded(item, axis) {
                result.extend(self.subgrid_item_contributions_to_track_sizing(item, axis));
                continue;
            }
            let mut contribution = self.item_contribution(item, axis, track_count);
            self.add_baseline_shims(
                &mut contribution,
                item,
                axis,
                column_baseline_shims.get(item_index).copied(),
            );
            contribution.row_baseline = row_baselines.get(item_index).copied().flatten();
            result.push(contribution);
        }
        result
    }

    /// Shims the contributions of the items that baseline-align in their rows by the baselines they share, and returns
    /// those shared baselines.
    fn shim_row_baselines(contributions: &mut [ItemContribution]) -> SharedRowBaselines {
        let mut shared = SharedRowBaselines::of(contributions, false);
        for contribution in contributions.iter_mut() {
            let Some(row_baseline) = contribution.row_baseline else {
                continue;
            };
            if !row_baseline.takes_shim {
                continue;
            }
            let (baselines, track) = shared.baselines_and_track_of(contribution, row_baseline.set);
            let shim = baselines[track].map_or_else(CssPixels::default, |shared| shared - row_baseline.baseline);
            if shim > CssPixels::default() {
                contribution.add_baseline_shim(shim);
            }
        }
        shared
    }

    fn add_baseline_shim(
        &self,
        contribution: &mut ItemContribution,
        item: GridItem,
        axis: Axis,
        shim: Option<CssPixels>,
    ) {
        self.add_baseline_shims(contribution, item, axis, shim.map(BaselineShims::uniform));
    }

    fn add_baseline_shims(
        &self,
        contribution: &mut ItemContribution,
        item: GridItem,
        axis: Axis,
        shims: Option<BaselineShims>,
    ) {
        let Some(shims) =
            shims.filter(|shims| shims.min_content > CssPixels::default() || shims.max_content > CssPixels::default())
        else {
            return;
        };
        if !self.item_contributes_to_track_sizing(item, axis) {
            return;
        }
        contribution.add_baseline_shims(shims);
    }

    // https://drafts.csswg.org/css-grid-2/#algo-content
    // 1. Shim baseline-aligned items so their intrinsic size contributions reflect their baseline alignment. For the
    //    items in each baseline-sharing group, add a “shim” (effectively, additional margin) on the start/end side (for
    //    first/last-baseline alignment) of each item so that, when start-aligned together their baselines align as
    //    specified.
    //    Consider these “shims” as part of the items’ intrinsic size contribution for the purpose of track sizing,
    //    below.
    /// The shims of each item, by its index, for sizing the columns.
    fn column_baseline_shims(&self) -> Vec<BaselineShims> {
        let baselines = self.column_baselines_for_track_sizing();
        if baselines.iter().all(Option::is_none) {
            return Vec::new();
        }
        // NB: The items share their baselines by the column they start in and the baseline-sharing group they are in,
        //     as they do when they're placed. Where an item's baseline depends on its size, the items share the
        //     baselines they have at the size of each kind of contribution, and each contribution takes the shim of its
        //     kind.
        let group_index = |item: &GridItem| self.item_column_baseline_group_index(*item);
        let mut shared_baselines: Vec<Option<ColumnBaseline>> = vec![None; 2 * self.columns.len().max(1)];
        for (item, baseline) in self.items.iter().zip(&baselines) {
            let Some(baseline) = *baseline else {
                continue;
            };
            let group = group_index(item);
            if shared_baselines.len() <= group {
                shared_baselines.resize(group + 1, None);
            }
            let shared = &mut shared_baselines[group];
            *shared = Some(shared.map_or(baseline, |shared| ColumnBaseline {
                min_content: shared.min_content.max(baseline.min_content),
                max_content: shared.max_content.max(baseline.max_content),
            }));
        }
        self.items
            .iter()
            .zip(baselines)
            .map(|(item, baseline)| {
                let (Some(baseline), Some(shared)) = (baseline, shared_baselines[group_index(item)]) else {
                    return BaselineShims::default();
                };
                BaselineShims {
                    min_content: shared.min_content - baseline.min_content,
                    max_content: shared.max_content - baseline.max_content,
                }
            })
            .collect()
    }

    /// The baseline of each item that baseline-aligns in its column, by its index, as it is laid out for its
    /// contributions to the columns.
    fn column_baselines_for_track_sizing(&self) -> Vec<Option<ColumnBaseline>> {
        self.items
            .iter()
            .map(|&item| {
                self.item_participates_in_column_baseline_alignment(item)
                    .then(|| self.column_baseline_for_track_sizing(item))
            })
            .collect()
    }

    /// The distance from the start of the item's grid area to its alignment baseline in the Column axis, as the item is
    /// laid out for its min-content and max-content contributions to the columns. This is where item_column_baseline()
    /// finds it once the item is laid out in its area.
    fn column_baseline_for_track_sizing(&self, item: GridItem) -> ColumnBaseline {
        let metrics = self.cells_of(item);
        // https://drafts.csswg.org/css-align-3/#synthesize-baseline
        // NB: In a horizontal container, an item in a horizontal writing mode synthesizes its baseline in the Column
        //     axis at the left edge of its border box, which its left margin puts there.
        if !self.run.pass.frame.is_transposed() && !self.item_establishes_orthogonal_flow(item) {
            return ColumnBaseline::uniform(if self.item_column_baseline_faces_right(item) {
                metrics.margin_right + item.extra_margin_right
            } else {
                metrics.margin_left + item.extra_margin_left
            });
        }
        let faces_right = self.item_column_baseline_faces_right(item);
        let min_content_contribution = self.min_content_contribution(item, Axis::Column);
        let max_content_contribution = self.max_content_contribution(item, Axis::Column);
        if let Some(from_left) =
            self.measured_column_baseline_from_left_for_track_sizing(item, max_content_contribution)
        {
            // NB: The distance of a baseline from the side it faces does not depend on the width of the item, so the
            //     one measured at its max-content contribution holds for its min-content contribution too.
            return ColumnBaseline::uniform(if faces_right {
                max_content_contribution - from_left
            } else {
                from_left
            });
        }
        // https://drafts.csswg.org/css-align-3/#synthesize-baseline
        // NB: An item in vertical-lr or vertical-rl synthesizes its baseline at the left edge of its border box, its
        //     line-under edge, which its left margin puts there. Other items synthesize their baselines at the right
        //     edge of their border boxes, which each contribution ends, less their right margins. An item whose
        //     baseline faces the right side of its grid area measures it from there.
        let start_edges = item.extra_margin_left + metrics.margin_left;
        let end_edges = item.extra_margin_right + metrics.margin_right;
        // NB: The central baseline is synthesized halfway across the border box, which each contribution holds, less
        //     the item's margins. It is as far from either side of the border box.
        if self.aligns_by_central_baselines() {
            let near_edges = if faces_right { end_edges } else { start_edges };
            let center = |contribution: CssPixels| near_edges + (contribution - start_edges - end_edges) / 2;
            return ColumnBaseline {
                min_content: center(min_content_contribution),
                max_content: center(max_content_contribution),
            };
        }
        match (self.item_line_under_is_left(item), faces_right) {
            (true, false) => ColumnBaseline::uniform(start_edges),
            (true, true) => ColumnBaseline {
                min_content: min_content_contribution - start_edges,
                max_content: max_content_contribution - start_edges,
            },
            (false, false) => ColumnBaseline {
                min_content: min_content_contribution - end_edges,
                max_content: max_content_contribution - end_edges,
            },
            (false, true) => ColumnBaseline::uniform(end_edges),
        }
    }

    /// The distance from the left side of the item's grid area to the alignment baseline in the Column axis that it
    /// has across its content, if any, as the item is laid out for its max-content contribution to the columns.
    fn measured_column_baseline_from_left_for_track_sizing(
        &self,
        item: GridItem,
        max_content_contribution: CssPixels,
    ) -> Option<CssPixels> {
        let metrics = self.cells_of(item);
        let collapsed = metrics.uses_collapsing_borders_model;
        let sizing = self.sizing();
        if !sizing.establishes_orthogonal_flow(item.box_) {
            return None;
        }
        // NB: The item's baselines lie across its content box, as wide as its contribution, less its margins, borders
        //     and padding, as placing the item lays it out.
        let content_block_size = max_content_contribution
            - item.extra_margin_left
            - item.extra_margin_right
            - metrics.margin_left
            - metrics.margin_right
            - metrics.border_box_left(collapsed)
            - metrics.border_box_right(collapsed);
        let content_block_size = content_block_size.max(CssPixels::default());
        let baseline = sizing
            .orthogonal_flow_baselines(
                item.box_,
                self.intrinsic_contribution_constraints(item, Axis::Column),
                content_block_size,
            )
            .and_then(|baselines| match self.item_column_baseline_set(item) {
                formatting_context::BaselineSet::First => baselines.first,
                formatting_context::BaselineSet::Last => baselines.last,
            })?;
        let baseline = self.clamp_scroll_container_column_baseline(item, baseline, content_block_size);
        Some(item.extra_margin_left + metrics.margin_left + metrics.border_box_left(collapsed) + baseline)
    }

    /// The baseline of each item that baseline-aligns in its row, by its index, as it is laid out for its contribution
    /// to the rows.
    fn row_baselines_for_track_sizing(&self) -> Vec<Option<RowBaselineContribution>> {
        let first = self.row_first_baselines_for_track_sizing();
        let last = self.row_last_baselines_for_track_sizing();
        if first.iter().chain(&last).all(Option::is_none) {
            return Vec::new();
        }
        self.items
            .iter()
            .enumerate()
            .map(|(item_index, &item)| {
                let (set, baseline) = match (
                    first.get(item_index).copied().flatten(),
                    last.get(item_index).copied().flatten(),
                ) {
                    (Some(baseline), _) => (formatting_context::BaselineSet::First, baseline),
                    (None, Some(baseline)) => (formatting_context::BaselineSet::Last, baseline),
                    (None, None) => return None,
                };
                Some(RowBaselineContribution {
                    set,
                    baseline,
                    takes_shim: self.item_contributes_to_track_sizing(item, Axis::Row),
                    is_in_subgrid: false,
                })
            })
            .collect()
    }

    /// The first baseline of each item that aligns by it in its row, by its index, as it is laid out for its
    /// contribution to the rows.
    fn row_first_baselines_for_track_sizing(&self) -> Vec<Option<CssPixels>> {
        self.items
            .iter()
            .map(|&item| {
                (self.item_participates_in_row_baseline_alignment(item)
                    && self.item_row_baseline_set(item) == formatting_context::BaselineSet::First)
                    .then(|| self.measured_row_baseline(item, formatting_context::BaselineSet::First))
            })
            .collect()
    }

    /// The distance from the end of its grid area to the last baseline of each item that aligns by it in its row, by
    /// its index, as it is laid out for its contribution to the rows.
    fn row_last_baselines_for_track_sizing(&self) -> Vec<Option<CssPixels>> {
        self.items
            .iter()
            .map(|&item| {
                (self.item_participates_in_row_baseline_alignment(item)
                    && self.item_row_baseline_set(item) == formatting_context::BaselineSet::Last)
                    .then(|| self.measured_row_baseline(item, formatting_context::BaselineSet::Last))
            })
            .collect()
    }

    // https://drafts.csswg.org/css-inline-3/#dominant-baseline-property
    // NB: In a vertical writing mode, the dominant baseline of a grid whose text is not typeset sideways is the central
    //     one, which the items align by in both axes.
    fn aligns_by_central_baselines(&self) -> bool {
        self.run.pass.frame.is_transposed() && formatting_context::dominant_baseline_is_central(self.container_style)
    }

    /// The largest of `baselines` among the items that start in each track of `axis`, by its index. An item
    /// auto-placed in grid lanes has no track of its own yet, and shares none.
    fn shared_baselines_in_axis(&self, axis: Axis, baselines: &[Option<CssPixels>]) -> Vec<Option<CssPixels>> {
        let mut shared_baselines: Vec<Option<CssPixels>> = vec![None; self.axis_tracks(axis).len().max(1)];
        for (item, baseline) in self.items.iter().zip(baselines) {
            let Some(baseline) = *baseline else {
                continue;
            };
            if item.is_auto_placed_in_grid_lanes {
                continue;
            }
            let track = item.position(axis).max(0) as usize;
            if shared_baselines.len() <= track {
                shared_baselines.resize(track + 1, None);
            }
            let shared = &mut shared_baselines[track];
            *shared = Some(shared.map_or(baseline, |shared| shared.max(baseline)));
        }
        shared_baselines
    }

    // https://drafts.csswg.org/css-align-3/#baseline-export
    // "if the position of a scroll container's first/last baseline is outside its border edge, that baseline's position
    // is clamped to the border edge."
    // NB: Sizing and placement both clamp the content baselines of a scroll container item here, before its own
    //     baseline is chosen, which leaves the legacy block-end margin edge last baseline of a scroll container as is.
    fn clamp_scroll_container_content_baselines(
        &self,
        item: GridItem,
        metrics: &used_values::RootInputCells,
        content_baselines: formatting_context::DerivedBaselines,
    ) -> formatting_context::DerivedBaselines {
        if !self.facts(item.box_).is_scroll_container() {
            return content_baselines;
        }
        content_baselines.clamped_to_border_edge(metrics)
    }

    /// Clamps `baseline`, one across the content of an item that establishes an orthogonal flow, from the left edge of its
    /// content box, in the same way, where the item ends up `content_inline_size` wide.
    fn clamp_scroll_container_column_baseline(
        &self,
        item: GridItem,
        baseline: CssPixels,
        content_inline_size: CssPixels,
    ) -> CssPixels {
        if !self.facts(item.box_).is_scroll_container() {
            return baseline;
        }
        let metrics = self.cells_of(item);
        let collapsed = metrics.uses_collapsing_borders_model;
        baseline
            .min(content_inline_size + metrics.border_box_right(collapsed))
            .max(CssPixels::default() - metrics.border_box_left(collapsed))
    }

    /// The distance from the start of the item's grid area to its first baseline, or from the end of its area to its
    /// last baseline, as the item is laid out at its used inline size for its contribution to the rows.
    /// The content block size of an item with a definite height, as its current padding and borders and its minimum
    /// and maximum heights leave it.
    fn constrained_content_block_size(&self, item: GridItem, metrics: &used_values::RootInputCells) -> CssPixels {
        let sized = sizing_context::SizedBox::new(item.box_, metrics);
        let mut available = self.item_available_space(item);
        let mut constraints = self.intrinsic_contribution_constraints(item, Axis::Row);
        // NB: Percentages resolve against the item's rows where they are fixed, as in final sizing.
        if let Some(rows) = self
            .floored_fixed_track_span_size(item, Axis::Row)
            .map(|size| CssPixels::default().max(size - self.subgrid_edge_extra_margins_of(item, Axis::Row)))
        {
            constraints.percentage_basis_block_size = Some(rows);
            available.block_size = AvailableSize::definite(rows);
        }
        let size_for = |property| {
            self.sizing()
                .calculate_inner_size_for_property(sized, SizingAxis::Block, property, available, constraints)
        };
        let style = self.item_style(item);
        let mut size = size_for(SizingProperty::Height);
        if !self
            .sizing()
            .should_treat_max_block_size_as_none(item.box_, available.block_size, constraints)
        {
            size = size.min(size_for(SizingProperty::MaxHeight));
        }
        if !sizing_context::is_plain_auto(style.min_height()) {
            size = size.max(size_for(SizingProperty::MinHeight));
        }
        size
    }

    fn measured_row_baseline(&self, item: GridItem, baseline_set: formatting_context::BaselineSet) -> CssPixels {
        let mut metrics = self.cells_of(item);
        let collapsed = metrics.uses_collapsing_borders_model;
        let content_baselines = (!self.item_establishes_orthogonal_flow(item) && metrics.has_definite_inline_size)
            .then(|| {
                self.sizing().content_baselines_at_inline_size(
                    item.box_,
                    metrics.content_inline_size,
                    // NB: The stored block size predates the item's resolved padding and borders, which a border-box
                    //     height leaves out.
                    metrics
                        .has_definite_block_size
                        .then(|| self.constrained_content_block_size(item, &metrics)),
                    self.intrinsic_contribution_constraints(item, Axis::Row),
                )
            })
            .flatten()
            .filter(|(baselines, _)| match baseline_set {
                formatting_context::BaselineSet::First => baselines.first.is_some(),
                formatting_context::BaselineSet::Last => baselines.last.is_some(),
            });
        let distance_from_margin_box_top = match content_baselines {
            Some((mut content_baselines, measured_content_block_size)) => {
                // NB: An item without a definite block size has none resolved yet, so the baseline is exported against
                //     the block size it was measured at.
                if !metrics.has_definite_block_size {
                    metrics.set_content_block_size(measured_content_block_size);
                }
                if self.facts(item.box_).is_scroll_container() {
                    // NB: A scroll container's contents overflow it rather than resize it, so it ends at the block size
                    //     its min and max block sizes allow, as its outer block size contribution does.
                    if !metrics.has_definite_block_size {
                        let constrained_margin_box_block_size = self.max_content_contribution(item, Axis::Row)
                            - item.extra_margin_top
                            - item.extra_margin_bottom;
                        metrics.set_content_block_size(
                            metrics.content_block_size() + constrained_margin_box_block_size
                                - metrics.margin_box_block_size(collapsed),
                        );
                    }
                }
                content_baselines = self.clamp_scroll_container_content_baselines(item, &metrics, content_baselines);
                let baseline = self.row_baseline_from_contents(item, &metrics, content_baselines, baseline_set);
                // NB: The item's outer block size contribution ends its grid area, after its min and max block sizes
                //     apply to the size it was measured at.
                if baseline_set == formatting_context::BaselineSet::Last {
                    return self.max_content_contribution(item, Axis::Row) - item.extra_margin_top - baseline;
                }
                baseline
            }
            // https://drafts.csswg.org/css-align-3/#synthesize-baseline
            // NB: The central baseline is synthesized halfway across the border box, which the item's outer block size
            //     contribution holds, less its margins.
            None if self.aligns_by_central_baselines() => {
                let mut measured = metrics;
                measured.set_content_block_size(
                    self.max_content_contribution(item, Axis::Row)
                        - item.extra_margin_top
                        - item.extra_margin_bottom
                        - measured.margin_box_top(collapsed)
                        - measured.margin_box_bottom(collapsed),
                );
                let baseline = self
                    .synthesized_row_baseline()
                    .distance_from_margin_box_start(&measured);
                if baseline_set == formatting_context::BaselineSet::Last {
                    return self.max_content_contribution(item, Axis::Row) - item.extra_margin_top - baseline;
                }
                baseline
            }
            // NB: The alphabetic baseline is synthesized from the line-under edge of the border box. Where that's the
            //     block-start edge, a last baseline is measured from the end of the item's outer block size contribution.
            None if self.line_under_is_block_start() => {
                if baseline_set == formatting_context::BaselineSet::Last {
                    return self.max_content_contribution(item, Axis::Row) - item.extra_margin_top - metrics.margin_top;
                }
                metrics.margin_top
            }
            // NB: Otherwise, the line-under edge ends the item's outer block size contribution, less its bottom margin.
            //     That contribution includes the extra margins of an item in a subgrid, so both come off here, and the
            //     start one is added back below.
            None if baseline_set == formatting_context::BaselineSet::Last => {
                return metrics.margin_box_bottom(collapsed) - metrics.border_box_bottom(collapsed)
                    + item.extra_margin_bottom;
            }
            None => {
                self.max_content_contribution(item, Axis::Row)
                    - item.extra_margin_top
                    - item.extra_margin_bottom
                    - metrics.margin_box_bottom(collapsed)
                    + metrics.border_box_bottom(collapsed)
            }
        };
        item.extra_margin_top + distance_from_margin_box_top
    }

    fn fork_candidates(&self) -> Vec<usize> {
        self.items_to_fork
            .get_or_init(|| {
                parallel_layout::fork_candidates(&self.run.pass, 0..self.items.len(), |index| self.items[index].box_)
            })
            .clone()
    }

    fn measure_track_sizing_contributions_ahead(&self, axis: Axis) {
        if self.lanes.is_some_and(|lanes| lanes.grid_axis == axis) {
            return;
        }
        let candidates = self.fork_candidates();
        if candidates.is_empty() {
            return;
        }
        if !axis.is_column() {
            self.measure_column_subgrids_ahead(&candidates);
        }
        let sizing = self.sizing();
        let items = candidates.into_iter().map(|index| self.items[index]).filter(|&item| {
            !self.grid_item_is_subgridded(item, axis)
                && self.item_contributes_to_track_sizing(item, axis)
                && self.preferred_behaves_as_auto(item, axis)
                && !(!axis.is_column() && self.grid_item_is_column_only_subgrid(item))
        });
        if axis.is_column() {
            let measurements = items
                .filter_map(|item| {
                    let cells = self.cells_of(item);
                    sizing.content_inline_size_measurement_ahead(
                        sizing_context::SizedBox::new(item.box_, &cells),
                        self.intrinsic_contribution_constraints(item, axis),
                        None,
                    )
                })
                .collect();
            sizing.measure_content_inline_sizes_ahead(measurements);
        } else {
            let shapes = items
                .filter_map(|item| {
                    let cells = self.cells_of(item);
                    sizing.max_content_block_size_run_shape(
                        sizing_context::SizedBox::new(item.box_, &cells),
                        self.item_available_space(item).inline_size.to_px_or_zero(),
                        self.intrinsic_contribution_constraints(item, axis),
                    )
                })
                .collect();
            parallel_layout::lay_out_shapes_ahead(&self.run.pass, shapes);
        }
    }

    fn run_track_sizing(&mut self, axis: Axis) {
        self.measure_track_sizing_contributions_ahead(axis);
        let mut tracks = self.interleaved_tracks(axis);
        let mut contributions = self.item_contributions_to_track_sizing(axis);
        let style = self.container_style;
        let distribution_stretches = self.select_grid_axis(
            axis,
            matches!(
                style.justify_content(),
                justify_content::NORMAL | justify_content::STRETCH
            ),
            matches!(style.align_content(), align_content::NORMAL | align_content::STRETCH),
        );
        let available = self.axis_available(axis);
        debug_assert!(axis.is_column() || !available.is_intrinsic_sizing_constraint());
        run_track_sizing(
            &mut tracks,
            CssPixels::default(),
            &mut contributions,
            available,
            || self.grid_container_maximum_size_for_maximize_tracks(axis),
            distribution_stretches,
        );
        self.store_interleaved_tracks(axis, &tracks);
    }

    fn resolve_item_metrics(&self, axis: Axis) {
        self.resolve_metrics_of_items_where(axis, |_| true);
    }

    // Only percentage margins and padding depend on the new column widths. Even vertical
    // edges resolve against the inline size, so sizing rows needs no second pass.
    fn resolve_percentage_inline_edges(&self) {
        self.resolve_metrics_of_items_where(Axis::Column, |item| {
            let style = self.item_style(item);
            style.margin_left().contains_percentage()
                || style.margin_right().contains_percentage()
                || style.padding_left().contains_percentage()
                || style.padding_right().contains_percentage()
        });
    }

    fn resolve_metrics_of_items_where(&self, axis: Axis, filter: impl Fn(GridItem) -> bool) {
        for item_index in 0..self.items.len() {
            if filter(self.items[item_index]) {
                self.resolve_metrics_of_item(item_index, axis);
            }
        }
    }

    fn resolve_metrics_of_item(&self, item_index: usize, axis: Axis) {
        let item = self.items[item_index];
        let style = self.item_style(item);
        let inline_basis = self.containing_block_size(item, Axis::Column);
        let extra_margin = self.subgrid_gap_extra_margin(axis);
        let item_start = item.position(axis);
        let item_end = item_start + item.span(axis) as i32;
        let track_count = self.axis_tracks(axis).len() as i32;
        let tracks_are_reversed = self.tracks_are_reversed(axis);
        // NB: The margins resolve afresh, without any space aligning the item.
        self.set_alignment_space_of(item, axis, AlignmentSpace::default());
        self.update_cells_of(item, |cells| {
            let (left_or_top, right_or_bottom) = if axis.is_column() {
                cells.resolve_horizontal_box_model(&style, inline_basis);
                (&mut cells.margin_left, &mut cells.margin_right)
            } else {
                cells.resolve_vertical_box_model(&style, inline_basis);
                (&mut cells.margin_top, &mut cells.margin_bottom)
            };
            let (start_margin, end_margin) = if tracks_are_reversed {
                (right_or_bottom, left_or_top)
            } else {
                (left_or_top, right_or_bottom)
            };
            if item_start > 0 {
                *start_margin += extra_margin;
            }
            if item_end < track_count {
                *end_margin += extra_margin;
            }
        });
    }

    /// The alignment of `node` in the given axis, where Start and End are the left/top and right/bottom sides of its
    /// grid area.
    fn item_alignment_of(&self, node: Node, axis: Axis) -> SelfAlignment {
        let style = self.style(node);
        let (keyword, safety) = self.select_grid_axis(
            axis,
            SelfKeyword::justify_self_of(*style, Some(*self.container_style)),
            SelfKeyword::align_self_of(*style, Some(*self.container_style)),
        );
        let container_start_is_low = !self.axis_is_reversed(axis);
        let alignment = keyword.resolve(
            safety,
            AxisDirections {
                self_start_is_low: geometry::start_is_low_side_in_frame(
                    self.run.pass.frame,
                    style.writing_mode(),
                    style.direction(),
                    axis.is_column(),
                ),
                ..AxisDirections::of(container_start_is_low, Some(self.line_left_is_left_or_top(axis)))
            },
        );
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored [...]
        if self.node_is_subgridded(node, axis) {
            return SelfAlignment {
                position: SelfPosition::Stretch,
                ..alignment
            };
        }
        // https://drafts.csswg.org/css-align-3/#baseline-values
        // NB: In the Column axis, a baseline-aligned item starts at the side of its grid area that its baseline
        //     faces, where its fallback alignment, safe self-start, puts it, and where its baseline-sharing group
        //     aligns.
        // NB: An item aligned by its last baseline computes to its fallback alignment, safe self-end, so only its computed
        //     value says it aligns by that baseline. It too starts at the side its baseline faces.
        let aligns_by_last_baseline = axis.is_column()
            && self.justify_self_aligns_columns_in_frame()
            && SelfKeyword::justify_self_is_last_baseline(*style, Some(*self.container_style));
        if (alignment.position == SelfPosition::Baseline || aligns_by_last_baseline)
            && axis.is_column()
            && self.justify_self_aligns_columns_in_frame()
        {
            let baseline_set = if aligns_by_last_baseline {
                formatting_context::BaselineSet::Last
            } else {
                formatting_context::BaselineSet::First
            };
            let faces_right = self.node_column_baseline_faces_right(node, baseline_set);
            return SelfAlignment {
                position: SelfPosition::Edge(AxisEdge::low_side_if(!faces_right)),
                safety: OverflowSafety::Safe,
                ..alignment
            };
        }
        // NB: Along a reversed axis, a baseline-aligned item aligns to the start of its grid area.
        if alignment.position == SelfPosition::Baseline && !container_start_is_low {
            return SelfAlignment {
                position: SelfPosition::Edge(alignment.container_start),
                ..alignment
            };
        }
        alignment
    }

    /// The position of an item aligned with `alignment` in a grid area that leaves `free_space` beside it. Normal and
    /// stretch alignment that do not stretch the item align it to the start of its grid area, which is at the physical
    /// end of a reversed axis.
    fn aligned_position(alignment: SelfAlignment, stretches: bool, free_space: CssPixels) -> SelfPosition {
        match alignment.position_for(free_space, OverflowSafety::Unsafe) {
            SelfPosition::Normal | SelfPosition::Stretch
                if !stretches && alignment.container_start == AxisEdge::End =>
            {
                SelfPosition::Edge(AxisEdge::End)
            }
            position => position,
        }
    }

    // https://drafts.csswg.org/css-align-3/#valdef-justify-self-left
    // left: Aligns the alignment subject to be flush with the alignment container’s line-left or physical left edge,
    // whichever is in the appropriate axis.
    fn line_left_is_left_or_top(&self, axis: Axis) -> bool {
        // NB: The Column axis is the inline axis of the frame, whose line-left side is its left side. Along the Row
        //     axis, left and right are physical sides, which a transposed frame may run either way.
        let frame = self.run.pass.frame;
        axis.is_column()
            || !frame.is_transposed()
            || matches!(
                frame.frame_side(geometry::Side::Left),
                geometry::Side::Left | geometry::Side::Top
            )
    }

    /// Whether the given axis runs from right to left or from bottom to top, as the inline axis of a horizontal grid
    /// container with an rtl direction and the block axis of a vertical-rl grid container do.
    fn axis_is_reversed(&self, axis: Axis) -> bool {
        axis.select(self.columns_are_reversed, self.rows_are_reversed)
    }

    /// Whether the tracks of the given axis start at its right or bottom side. The grid is laid out from the side its
    /// tracks start at, and its positions in that axis are mirrored at the end. This is the case in a reversed axis.
    fn tracks_are_reversed(&self, axis: Axis) -> bool {
        self.axis_is_reversed(axis)
    }

    /// Whether a subgridded axis runs in the opposite direction of its parent grid's, so that it numbers its lines and
    /// tracks from the other end of those it shares with its parent.
    ///
    /// https://drafts.csswg.org/css-grid-2/#subgrid-indexing
    /// Line numbering and placement rules obey the subgrid's own writing mode, just as they would for a nested
    /// independent grid.
    fn subgrid_axis_runs_against_parent(&self, axis: Axis) -> bool {
        self.parent_grid().is_some_and(|parent| {
            let (parent_axis, is_flipped) = self.axis_in_parent_grid(axis);
            let parent_tracks_are_reversed =
                parent_axis.select(parent.column_tracks_are_reversed, parent.row_tracks_are_reversed);
            (self.axis_is_reversed(axis) != is_flipped) != parent_tracks_are_reversed
        })
    }

    /// The axis of the parent grid that the given axis of this grid lies along, and whether this grid's axis runs from
    /// the high side of that parent axis. A grid in an orthogonal writing mode lays out in a frame of its own, so its
    /// axes are those of its parent grid swapped.
    ///
    /// https://drafts.csswg.org/css-grid-2/#subgrid-indexing
    /// Line numbering and placement rules obey the subgrid's own writing mode, just as they would for a nested
    /// independent grid.
    fn axis_in_parent_grid(&self, axis: Axis) -> (Axis, bool) {
        let Some(parent) = self.parent_grid() else {
            return (axis, false);
        };
        let low_side = if axis.is_column() {
            geometry::Side::Left
        } else {
            geometry::Side::Top
        };
        let parent_side = self.run.pass.frame.side_in(low_side, parent.frame);
        let parent_axis = if matches!(parent_side, geometry::Side::Left | geometry::Side::Right) {
            Axis::Column
        } else {
            Axis::Row
        };
        (
            parent_axis,
            matches!(parent_side, geometry::Side::Right | geometry::Side::Bottom),
        )
    }

    fn parent_axis(&self, axis: Axis) -> Axis {
        self.axis_in_parent_grid(axis).0
    }

    /// The axis of this grid that lies along the given axis of its parent grid.
    fn axis_along_parent_axis(&self, parent_axis: Axis) -> Axis {
        if self.parent_axis(Axis::Column) == parent_axis {
            Axis::Column
        } else {
            Axis::Row
        }
    }

    /// The extra margin the parent grid gives this grid on the given side of this grid's frame.
    fn extra_margin_from_parent_grid(&self, side: geometry::Side) -> CssPixels {
        let (Some(parent), Some(placement)) = (self.parent_grid(), self.parent_grid_placement()) else {
            return CssPixels::default();
        };
        match self.run.pass.frame.side_in(side, parent.frame) {
            geometry::Side::Top => placement.extra_margin_top,
            geometry::Side::Right => placement.extra_margin_right,
            geometry::Side::Bottom => placement.extra_margin_bottom,
            geometry::Side::Left => placement.extra_margin_left,
        }
    }

    /// Maps an offset and size along the given axis, measured from the content edge the grid container's tracks start
    /// at in that axis, to a physical offset from its left or top content edge.
    fn physical_offset(&self, axis: Axis, offset: CssPixels, size: CssPixels) -> CssPixels {
        if !self.tracks_are_reversed(axis) {
            return offset;
        }
        self.grid_container_alignment_size(axis) - offset - size
    }

    // https://drafts.csswg.org/css-grid-2/#grid-items
    // The width and height of a display: table grid item apply to the table box inside its wrapper.
    fn item_preferred_size(&self, item: GridItem, axis: Axis) -> &'pass ComputedSize {
        let inputs = self.item_inputs(item);
        axis.select(inputs.item_preferred_width, inputs.item_preferred_height)
    }

    fn item_is_stretched(&self, item: GridItem, axis: Axis) -> bool {
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        // NB: So its auto margins have no free space to absorb there.
        if self.grid_item_is_subgridded(item, axis) {
            return true;
        }
        let style = self.item_style(item);
        let has_auto_margin = if axis.is_column() {
            style.margin_left().is_auto() || style.margin_right().is_auto()
        } else {
            style.margin_top().is_auto() || style.margin_bottom().is_auto()
        };
        let stretches = match self.item_alignment(item, axis).position {
            SelfPosition::Stretch => true,
            SelfPosition::Normal => {
                !self.is_grid_lanes_stacking_axis(axis) && self.normal_alignment_stretches(item, axis)
            }
            _ => false,
        };
        self.item_preferred_size(item, axis).is_auto() && stretches && !has_auto_margin
    }

    fn normal_alignment_stretches(&self, item: GridItem, axis: Axis) -> bool {
        // https://drafts.csswg.org/css-grid-1/#grid-item-sizing
        // If the grid item has no preferred aspect ratio, and no natural size in the relevant axis (if it is a replaced
        // element), the grid item is sized as for 'align-self: stretch'.
        // Otherwise, the grid item is sized consistent with the size calculation rules for block-level elements for
        // the corresponding axis.
        // NB: The automatic inline size of a block-level element is its stretch-fit size, unless it has an aspect ratio
        //     and a definite block size to transfer through it. A percentage block size becomes definite with its row.
        let facts = self.item_facts(item);
        if facts.keeps_replaced_size_under_normal_alignment() {
            return false;
        }
        if !facts.has_preferred_aspect_ratio() {
            return true;
        }
        if !axis.is_column() {
            return false;
        }
        // NB: A stretched block size is definite too, see size_transfers_from_stretched_size().
        if self.item_is_explicitly_stretched(item, Axis::Row) {
            return false;
        }
        // NB: A subgrid ignores its height in its subgridded rows, so it has no definite block size to transfer.
        let height = self.item_preferred_size(item, Axis::Row);
        let block_size_is_definite = !height.is_auto()
            && !height.is_intrinsic_sizing_constraint()
            && (!height.contains_percentage()
                || self.use_row_sizes_for_column_percentages
                || self.fixed_track_span_size(item, Axis::Row).is_some());
        !block_size_is_definite
    }

    fn item_alignment(&self, item: GridItem, axis: Axis) -> SelfAlignment {
        let alignment = self.item_alignment_before_baseline_alignment(item, axis);
        // https://drafts.csswg.org/css-align-3/#baseline-values
        // NB: Last baseline computes to its fallback alignment, safe self-end. For an item that participates in
        //     baseline alignment, the fallback applies to its aligned baseline-sharing group, not to each of its items,
        //     so each item aligns to the end of its area.
        // NB: An item whose block flow runs against the grid's starts at the side of its area where the group it shares
        //     aligns: its first baselines are at the end of the area, and its last ones at the start.
        if !axis.is_column()
            && self.item_row_block_flow_is_opposite(item)
            && self.item_participates_in_row_baseline_alignment(item)
        {
            return SelfAlignment {
                position: match self.item_row_baseline_set(item) {
                    formatting_context::BaselineSet::First => SelfPosition::Edge(AxisEdge::Start),
                    formatting_context::BaselineSet::Last => SelfPosition::Edge(AxisEdge::End),
                },
                safety: OverflowSafety::Unsafe,
                ..alignment
            };
        }
        // NB: The last-baseline group aligns at the end of the row, whatever side the item's own self-end is.
        if !axis.is_column()
            && self.item_aligns_by_last_baseline_in_rows(item)
            && self.item_participates_in_row_baseline_alignment(item)
        {
            return SelfAlignment {
                position: SelfPosition::Edge(AxisEdge::End),
                safety: OverflowSafety::Unsafe,
                ..alignment
            };
        }
        alignment
    }

    /// The alignment of an item as its style resolves it, before last baseline alignment overrides its fallback.
    fn item_alignment_before_baseline_alignment(&self, item: GridItem, axis: Axis) -> SelfAlignment {
        if self.is_grid_lanes_stacking_axis(axis) {
            return self.grid_lanes_stacking_axis_item_alignment(item, axis);
        }
        self.item_physical_alignment(item, axis)
    }

    fn item_physical_alignment(&self, item: GridItem, axis: Axis) -> SelfAlignment {
        let inputs = self.item_inputs(item);
        axis.select(inputs.column_alignment, inputs.row_alignment)
    }

    fn item_margin_box_start(&self, item: GridItem, axis: Axis) -> CssPixels {
        let metrics = self.cells_of(item);
        axis.select(
            metrics.margin_left() + metrics.border_left() + metrics.padding_left() + item.extra_margin_left,
            metrics.margin_top() + metrics.border_top() + metrics.padding_top() + item.extra_margin_top,
        )
    }

    fn item_margin_box_end(&self, item: GridItem, axis: Axis) -> CssPixels {
        let metrics = self.cells_of(item);
        axis.select(
            metrics.padding_right() + metrics.border_right() + metrics.margin_right() + item.extra_margin_right,
            metrics.padding_bottom() + metrics.border_bottom() + metrics.margin_bottom() + item.extra_margin_bottom,
        )
    }

    /// The inline layout of the table box inside `item` this grid keeps for the run of `item`, if any.
    fn take_table_inline_layout_of(
        &self,
        item: Node,
    ) -> Option<std::sync::Arc<table_formatting_context::TableInlineLayout>> {
        block_formatting_context::take_table_inline_layout_kept_for(&self.table_inline_layout_of_item, item)
    }

    fn resolve_table_wrapper_inline_size(&self, item: GridItem, containing_for_wrapper: CssPixels) -> ItemAlignment {
        let containing_block = self.containing_block_size(item, Axis::Row);
        let available = AvailableSpace {
            inline_size: AvailableSize::definite(containing_for_wrapper),
            block_size: AvailableSize::definite(containing_block),
        };
        let mut constraints = self.container_constraints();
        constraints.percentage_basis_inline_size = Some(containing_for_wrapper);

        let (mut wrapper_size, table_inline_layout) = self.sizing().compute_table_box_inline_size_inside_wrapper(
            item.box_,
            available,
            constraints,
            Some(containing_for_wrapper),
            formatting_context::TableWrapperInlineSizeMode::UseTableUsedInlineSizeIfNotAuto,
        );
        self.table_inline_layout_of_item
            .set(Some((item.box_, std::sync::Arc::new(table_inline_layout))));
        let wrapper_style = self.item_style(item);
        let table_box = self.sizing().table_box_inside_wrapper(item.box_);
        let table_style = self.style(table_box);
        let sizing = self.sizing();
        let current_cells = self.cells_of(item);
        let base_margin_start = wrapper_style.margin_left().to_px(containing_for_wrapper);
        let base_margin_end = wrapper_style.margin_right().to_px(containing_for_wrapper);
        let margin_box_start =
            self.item_margin_box_start(item, Axis::Column) - current_cells.margin_left + base_margin_start;
        let margin_box_end =
            self.item_margin_box_end(item, Axis::Column) - current_cells.margin_right + base_margin_end;

        if !wrapper_style.width().is_auto() {
            wrapper_size = wrapper_size.max(sizing.calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                SizingAxis::Inline,
                SizingProperty::Width,
                available,
                self.grid_area_constraints(item),
            ));
        }
        if table_style.width().is_auto() {
            wrapper_size = wrapper_size.max(sizing.calculate_min_content_inline_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                constraints,
            ));
        }

        let alignment = self.item_alignment(item, Axis::Column);
        if table_style.width().is_auto()
            && matches!(alignment.position, SelfPosition::Normal | SelfPosition::Stretch)
            && !wrapper_style.margin_left().is_auto()
            && !wrapper_style.margin_right().is_auto()
        {
            // Stretching the wrapper also stretches the auto-width table inside it, so the stretched inline size has to
            // respect the max-width of both the wrapper and the table box.
            let mut stretched = containing_for_wrapper - margin_box_start - margin_box_end;
            let area_constraints = self.grid_area_constraints(item);
            if !sizing.should_treat_max_inline_size_as_none(item.box_, available.inline_size, area_constraints) {
                stretched = stretched.min(sizing.calculate_inner_size_for_property(
                    sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                    SizingAxis::Inline,
                    SizingProperty::MaxWidth,
                    available,
                    area_constraints,
                ));
            }
            if !sizing.should_treat_max_inline_size_as_none(table_box, available.inline_size, area_constraints) {
                if table_style.max_width().is_length_percentage() {
                    let mut table_max = table_style.max_width().to_px(containing_for_wrapper);
                    if table_style.box_sizing() != box_sizing::BORDER_BOX {
                        table_max += table_style.border_left_width()
                            + table_style.padding_left().to_px(containing_for_wrapper)
                            + table_style.padding_right().to_px(containing_for_wrapper)
                            + table_style.border_right_width();
                    }
                    stretched = stretched.min(table_max);
                } else {
                    stretched = stretched.min(wrapper_size);
                }
            }
            wrapper_size = wrapper_size.max(stretched);
        }

        let area_constraints = self.grid_area_constraints(item);
        if !sizing.should_treat_max_inline_size_as_none(item.box_, available.inline_size, area_constraints) {
            wrapper_size = wrapper_size.min(sizing.calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                SizingAxis::Inline,
                SizingProperty::MaxWidth,
                available,
                area_constraints,
            ));
        }
        if !crate::layout::sizing_context::is_plain_auto(wrapper_style.min_width()) {
            wrapper_size = wrapper_size.max(sizing.calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                SizingAxis::Inline,
                SizingProperty::MinWidth,
                available,
                area_constraints,
            ));
        }

        align_item(
            wrapper_size,
            false,
            false,
            containing_for_wrapper,
            margin_box_start,
            margin_box_end,
            base_margin_start,
            base_margin_end,
            wrapper_style.margin_left().is_auto(),
            wrapper_style.margin_right().is_auto(),
            Self::aligned_position(
                alignment,
                false,
                containing_for_wrapper - wrapper_size - margin_box_start - margin_box_end,
            ),
        )
    }

    fn resolve_item_sizes(&mut self, axis: Axis) {
        self.resolve_sizes_of_items_where(axis, |_| true);
        if axis.is_column() {
            return;
        }
        // NB: An item with a preferred aspect ratio stretched in the row axis has its automatic inline size transferred
        //     from the stretched block size through that ratio, which is only known once the rows are sized.
        let transferring_items: Vec<Node> = self
            .items
            .iter()
            .filter(|&&item| self.inline_size_transfers_from_stretched_block_size(item))
            .map(|item| item.box_)
            .collect();
        if !transferring_items.is_empty() {
            // NB: The margins still hold the free space they absorbed when the item was first sized in the column axis.
            self.resolve_metrics_of_items_where(Axis::Column, |item| transferring_items.contains(&item.box_));
            self.transfer_stretched_block_sizes = true;
            self.resolve_sizes_of_items_where(Axis::Column, |item| transferring_items.contains(&item.box_));
            self.transfer_stretched_block_sizes = false;
        }
    }

    // https://drafts.csswg.org/css-grid-2/#grid-item-sizing
    // stretch: Use the inline size calculation rules for non-replaced boxes (defined in CSS 2 § 10.3.3 Block-level,
    //          non-replaced elements in normal flow), i.e. the stretch-fit size.
    // NB: This applies to replaced items too, which are otherwise sized by their natural size.
    fn replaced_item_is_explicitly_stretched(&self, item: GridItem, axis: Axis) -> bool {
        self.item_facts(item).is_replaced_box() && self.item_is_explicitly_stretched(item, axis)
    }

    fn item_is_explicitly_stretched(&self, item: GridItem, axis: Axis) -> bool {
        // NB: A subgrid ignores its align-self/justify-self in its subgridded axes, so its stretch there is not explicit.
        !self.grid_item_is_subgridded(item, axis)
            && self.item_alignment(item, axis).position == SelfPosition::Stretch
            && self.item_is_stretched(item, axis)
    }

    // https://drafts.csswg.org/css-sizing-4/#aspect-ratio-minimum
    /// The inline size transferred from `block_size` through the item's preferred aspect ratio, floored by its
    /// automatic minimum size.
    fn inline_size_transferred_from_block_size(&self, item: GridItem, block_size: CssPixels) -> CssPixels {
        let cells = self.cells_of(item);
        let sized = sizing_context::SizedBox::new(item.box_, &cells);
        let size = self.sizing().content_inline_size_from_aspect_ratio(sized, block_size);
        let constraints = self.intrinsic_contribution_constraints(item, Axis::Column);
        // NB: The items of a subgrid can be placed by the line names of this grid, so it is measured as part of it.
        let content_size = self
            .grid_item_is_subgridded(item, Axis::Row)
            .then(|| self.row_only_subgrid_content_inline_sizes(item, constraints).min);
        self.sizing()
            .automatic_minimum_size_from_aspect_ratio(
                sized,
                SizingAxis::Inline,
                block_size,
                size,
                self.item_available_space(item),
                constraints,
                content_size,
            )
            .map_or(size, |minimum| size.max(minimum))
    }

    /// Whether the automatic size of an item with a preferred aspect ratio in the given axis follows, through that
    /// ratio, the size it is stretched to in the other axis.
    ///
    /// https://drafts.csswg.org/css-grid-2/#layout-algorithm
    /// Note: Since formulas calculated using only definite sizes, such as the stretch fit formula, are also definite,
    /// the size of a grid item which is stretched is also considered definite.
    fn size_transfers_from_stretched_size(&self, item: GridItem, axis: Axis) -> bool {
        let other_axis = axis.select(Axis::Row, Axis::Column);
        self.item_facts(item).has_preferred_aspect_ratio()
            && self.item_preferred_size(item, axis).is_auto()
            && !self.item_is_explicitly_stretched(item, axis)
            && (self.item_is_explicitly_stretched(item, other_axis)
                // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
                // NB: A subgrid is always stretched in its subgridded rows, so its inline size follows them.
                || (axis.is_column()
                    && self.grid_item_is_subgridded(item, Axis::Row)
                    && !self.item_is_stretched(item, Axis::Column)))
    }

    fn inline_size_transfers_from_stretched_block_size(&self, item: GridItem) -> bool {
        self.size_transfers_from_stretched_size(item, Axis::Column)
    }

    fn resolve_sizes_of_items_where(&mut self, axis: Axis, filter: impl Fn(GridItem) -> bool) {
        for item_index in 0..self.items.len() {
            if filter(self.items[item_index]) {
                self.resolve_size_of_item(item_index, axis);
            }
        }
    }

    fn resolve_size_of_item(&mut self, item_index: usize, axis: Axis) {
        let item = self.items[item_index];
        // NB: An item sized again in an axis starts from its used margins, without the space aligning it last time.
        self.forget_alignment_space_of(item, axis);
        // https://drafts.csswg.org/css-grid-1/#grid-item-sizing
        // A grid item is sized within the containing block defined by its grid area.
        let containing = self.containing_block_size(item, axis);
        // https://drafts.csswg.org/css-grid-3/#stacking-self-alignment
        // NB: In the stacking axis of a grid lanes container, an item is sized as for fit-content within the grid
        //     container's content box, and its alignment container is its own margin box unless it is adjacent to a
        //     gap.
        let is_stacking_axis = self.is_grid_lanes_stacking_axis(axis);
        let available_size_in = |axis: Axis| {
            if self.is_grid_lanes_stacking_axis(axis) {
                self.grid_lanes_stacking_available_size(axis)
            } else {
                self.containing_block_size(item, axis)
            }
        };
        let containing_inline = available_size_in(Axis::Column);
        let containing_block = available_size_in(Axis::Row);
        let style = self.item_style(item);
        let facts = self.item_facts(item);
        // https://drafts.csswg.org/css-sizing-3/#max-content-block-size
        // Usually the block size of the content after layout.
        // NB: The column pass has already resolved this item's content width and layout_items() lays the item out
        //     at that width, so block contents must be measured against the same basis. Orthogonal items with
        //     inline contents instead contribute their inline-axis size to the physical row axis.
        let use_resolved_content_width =
            !axis.is_column() && (!self.item_establishes_orthogonal_flow(item) || !facts.children_are_inline());
        let available_inline = if use_resolved_content_width {
            self.cells_of(item).content_inline_size
        } else {
            containing_inline
        };
        let mut available = AvailableSpace {
            inline_size: AvailableSize::definite(available_inline),
            block_size: AvailableSize::definite(containing_block),
        };
        // NB: An item is laid out with an indefinite block size in the block axis of a grid lanes container that is its
        //     stacking axis, unless the grid container's block size is definite. An item in an orthogonal flow is
        //     sized as for fit-content in that axis instead, since it is the item's inline axis.
        if self.is_grid_lanes_stacking_axis(Axis::Row)
            && self.grid_lanes_stacking_containing_block_size(Axis::Row).is_none()
            && !self.item_establishes_orthogonal_flow(item)
        {
            available.block_size = AvailableSize::Indefinite;
        }
        let mut constraints = self.grid_area_constraints(item);
        if axis.is_column() {
            constraints = self.column_sizing_constraints(item, constraints);
            if constraints.percentage_basis_block_size.is_none() && self.item_establishes_orthogonal_flow(item) {
                // NB: An orthogonal item can take its own inline size from its percentage block basis. Where no row
                //     gives it one yet, its column contributions were measured against the container's, so its inline
                //     size is resolved against that too.
                constraints.percentage_basis_block_size = self.container_constraints().percentage_basis_block_size;
                constraints.quirks_mode_percentage_basis_block_size =
                    self.quirks_mode_percentage_basis_for_items(constraints.percentage_basis_block_size);
            }
        } else if is_stacking_axis {
            constraints.percentage_basis_block_size = self.grid_lanes_stacking_containing_block_size(axis);
        } else {
            constraints.percentage_basis_block_size = Some(self.percentage_basis_size(item, axis));
        }
        if !axis.is_column() {
            constraints.quirks_mode_percentage_basis_block_size =
                self.quirks_mode_percentage_basis_for_items(constraints.percentage_basis_block_size);
        }
        let preferred = self.item_preferred_size(item, axis);
        let alignment = self.item_alignment(item, axis);
        let has_natural = axis.select(
            facts.auto_content_size().width.is_some()
                || facts.auto_content_size().height.is_some() && facts.has_preferred_aspect_ratio(),
            facts.auto_content_size().height.is_some()
                || facts.auto_content_size().width.is_some() && facts.has_preferred_aspect_ratio(),
        );
        // https://drafts.csswg.org/css-grid-1/#grid-item-sizing
        // If the grid item has no preferred aspect ratio, and no natural size in the relevant axis (if it is a replaced
        // element), the grid item is sized as for 'align-self: stretch'.
        let use_replaced = facts.is_replaced_box()
            && (has_natural
                || (alignment.position == SelfPosition::Normal && facts.keeps_replaced_size_under_normal_alignment()));

        if facts.is_table_wrapper() && axis.is_column() {
            // CSS Grid lays out each grid item into its grid-area containing block before alignment. For
            // display:table, the anonymous table wrapper is the grid item, while table layout computes the inner
            // table's border-box inline size, so resolve the wrapper with the same grid-area basis used later.
            let resolved = self.resolve_table_wrapper_inline_size(item, containing);
            self.update_cells_of(item, |cells| {
                cells.margin_left = resolved.margin_start;
                cells.margin_right = resolved.margin_end;
                cells.set_content_inline_size(resolved.size);
            });
            self.set_alignment_space_of(item, axis, resolved.alignment);
            return;
        }

        // NB: The rows aren't sized yet when the column pass resolves the width of a replaced item, so a percentage
        //     height resolves against the block size the column pass assumes for the item's rows, as its column
        //     contributions did, rather than against rows that are still empty. That goes for its minimum and maximum
        //     widths, too.
        let replaced_column_available = AvailableSpace {
            block_size: constraints
                .percentage_basis_block_size
                .map_or(AvailableSize::Indefinite, AvailableSize::definite),
            ..available
        };
        let mut transferred_block_size = None;
        // NB: The sizing of a replaced element resolves a calc-size() with an auto basis itself.
        let mut size_resolved_calc_size = false;
        // NB: A subgrid is stretched in its subgridded axes even if it has a preferred aspect ratio.
        let size = if self.grid_item_is_subgridded(item, axis) || self.replaced_item_is_explicitly_stretched(item, axis)
        {
            containing - self.item_margin_box_start(item, axis) - self.item_margin_box_end(item, axis)
        } else if self.size_transfers_from_stretched_size(item, axis)
            && (!axis.is_column() || self.transfer_stretched_block_sizes)
        {
            // NB: The item is sized consistent with the size calculation rules for block-level replaced elements,
            //     which transfer the used size of the other axis through the aspect ratio.
            let cells = self.cells_of(item);
            if axis.is_column() {
                self.inline_size_transferred_from_block_size(item, cells.content_block_size)
            } else {
                self.sizing().content_block_size_from_aspect_ratio(
                    sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                    cells.content_inline_size,
                )
            }
        } else if use_replaced {
            size_resolved_calc_size = true;
            if axis.is_column() {
                self.sizing().compute_inline_size_for_replaced_element(
                    sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                    replaced_column_available,
                    constraints,
                )
            } else {
                self.sizing().compute_block_size_for_replaced_element(
                    sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                    available,
                    constraints,
                )
            }
        } else if !axis.is_column()
            && preferred.is_auto()
            && facts.has_preferred_aspect_ratio()
            && (self.cells_of(item).has_definite_inline_size || !self.item_is_stretched(item, axis))
        {
            // NB: When the item has a preferred aspect ratio, resolve the height through the aspect ratio instead of
            //     using fit-content sizing, which would incorrectly use the available width (grid area width) instead
            //     of the item's width.
            let size = self.sizing().content_block_size_from_aspect_ratio(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                self.cells_of(item).content_inline_size,
            );
            // https://drafts.csswg.org/css-sizing-4/#aspect-ratio-minimum
            let minimum = self.sizing().automatic_minimum_size_from_aspect_ratio(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                SizingAxis::Block,
                self.cells_of(item).content_inline_size,
                size,
                available,
                constraints,
                None,
            );
            if minimum.is_some_and(|minimum| minimum > size) {
                transferred_block_size = Some(size);
            }
            minimum.map_or(size, |minimum| size.max(minimum))
        } else if self.item_is_stretched(item, axis) {
            // OPTIMIZATION: For auto-sized items with stretch/normal alignment and no auto margins, the item stretches
            //               to fill the containing block. We can compute this directly without the expensive
            //               calculate_fit_content_inline_size/height calls that trigger intrinsic sizing.
            // NB: Final grid item alignment works with the resolved grid area size. Percentage preferred sizes
            //     must resolve against that definite area instead of being reclassified as auto from the outer
            //     grid container's own definiteness.
            containing - self.item_margin_box_start(item, axis) - self.item_margin_box_end(item, axis)
        } else if let Some(size) = self.column_subgrid_content_based_block_size(item, axis, true) {
            size
        } else if preferred.is_auto() || preferred.is_fit_content() || facts.is_table_wrapper() {
            // NB: A table wrapper's own size is automatic. The table box's preferred size is resolved by the table
            //     layout that the wrapper's content size measures.
            let content_measurement_constraints = if axis.is_column() || facts.is_table_wrapper() {
                constraints
            } else {
                ContainingBlockConstraints {
                    quirks_mode_percentage_basis_block_size: constraints.quirks_mode_percentage_basis_block_size,
                    ..self.intrinsic_contribution_constraints(item, axis)
                }
            };
            self.sizing().calculate_fit_content_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                available,
                content_measurement_constraints,
            )
        } else {
            // NB: A definite available size is what the item's percentage size resolves against.
            let mut available = available;
            if !is_stacking_axis {
                let basis = AvailableSize::definite(self.percentage_basis_size(item, axis));
                if axis.is_column() {
                    available.inline_size = basis;
                } else if matches!(available.block_size, AvailableSize::Definite(_)) {
                    available.block_size = basis;
                }
            }
            self.sizing().calculate_inner_size_for_property(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                axis.select(SizingProperty::Width, SizingProperty::Height),
                available,
                constraints,
            )
        };

        // NB: The used margins are the item's own. Its extra margin as an item at the edge of a subgrid is not part of
        //     them, but of the margin box edges that item_margin_box_start() and item_margin_box_end() give.
        let cells = self.cells_of(item);
        let (used_margin_start, used_margin_end, start_auto, end_auto) = if axis.is_column() {
            (
                cells.margin_left,
                cells.margin_right,
                style.margin_left().is_auto(),
                style.margin_right().is_auto(),
            )
        } else {
            (
                cells.margin_top,
                cells.margin_bottom,
                style.margin_top().is_auto(),
                style.margin_bottom().is_auto(),
            )
        };
        let resolve_alignment = |size, size_is_auto| {
            let margin_box_start = self.item_margin_box_start(item, axis);
            let margin_box_end = self.item_margin_box_end(item, axis);
            let containing = match item.grid_lanes_stacking_area {
                Some(area) if is_stacking_axis && area.is_adjacent_to_gap => area.size,
                _ if is_stacking_axis => size + margin_box_start + margin_box_end,
                _ => containing,
            };
            align_item(
                size,
                size_is_auto,
                facts.is_replaced_box(),
                containing,
                margin_box_start,
                margin_box_end,
                used_margin_start,
                used_margin_end,
                start_auto,
                end_auto,
                Self::aligned_position(
                    alignment,
                    size_is_auto && !facts.is_replaced_box(),
                    containing - size - margin_box_start - margin_box_end,
                ),
            )
        };
        let size_stretches = alignment.position != SelfPosition::Normal || self.normal_alignment_stretches(item, axis);
        let mut resolved = resolve_alignment(size, preferred.is_auto() && size_stretches);
        // https://drafts.csswg.org/css-values-5/#resolving-calc-size
        // NB: A calc-size() with an auto basis resolves against the size auto gives the item, stretched or not.
        if preferred.is_auto() && preferred.calc_size().is_some() && !size_resolved_calc_size {
            let size = self.sizing().resolve_calc_size(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                axis.sizing_axis(),
                preferred,
                resolved.size,
                axis.select(
                    constraints.percentage_basis_inline_size,
                    constraints.percentage_basis_block_size,
                ),
            );
            resolved = resolve_alignment(size, false);
        }

        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        let used_limit = |property, limit: &ComputedSize| {
            let cells = self.cells_of(item);
            let sized = sizing_context::SizedBox::new(item.box_, &cells);
            let sizing = self.sizing();
            if axis.is_column()
                && facts.is_replaced_box()
                && let Some(size) =
                    sizing.intrinsic_inline_limit_for_replaced_box(sized, limit, replaced_column_available, constraints)
            {
                return size;
            }
            sizing.calculate_inner_size_for_property(sized, axis.sizing_axis(), property, available, constraints)
        };
        let is_subgridded = self.grid_item_is_subgridded(item, axis);
        let maximum_is_none = if is_subgridded {
            true
        } else if axis.is_column() {
            self.sizing()
                .should_treat_max_inline_size_as_none(item.box_, available.inline_size, constraints)
        } else {
            self.sizing()
                .should_treat_max_block_size_as_none(item.box_, available.block_size, constraints)
        };
        if !maximum_is_none {
            let maximum = used_limit(
                axis.select(SizingProperty::MaxWidth, SizingProperty::MaxHeight),
                axis.select(style.max_width(), style.max_height()),
            );
            if resolved.size > maximum {
                resolved = resolve_alignment(maximum, false);
            }
        }
        // NB: Nor do the constraints it ignores in the other axis limit it through its preferred aspect ratio.
        if axis.is_column()
            && !is_subgridded
            && !self.grid_item_is_subgridded(item, Axis::Row)
            && let Some(limits) = self.sizing().transferred_inline_size_limits(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                available,
                constraints,
            )
        {
            let limited = limits.clamp(resolved.size);
            if limited != resolved.size {
                resolved = resolve_alignment(limited, false);
            }
        }
        let minimum = axis.select(style.min_width(), style.min_height());
        if !minimum.is_auto() && !is_subgridded {
            let minimum = used_limit(
                axis.select(SizingProperty::MinWidth, SizingProperty::MinHeight),
                minimum,
            );
            if resolved.size < minimum {
                resolved = resolve_alignment(minimum, false);
            }
        }

        self.update_cells_of(item, |cells| {
            if axis.is_column() {
                cells.margin_left = resolved.margin_start;
                cells.margin_right = resolved.margin_end;
                cells.set_content_inline_size(resolved.size);
            } else {
                cells.margin_top = resolved.margin_start;
                cells.margin_bottom = resolved.margin_end;
                cells.set_content_block_size(resolved.size);
            }
        });
        self.set_alignment_space_of(item, axis, resolved.alignment);
        if !axis.is_column() {
            // NB: A maximum block size clamps the grown size, and can leave nothing to grow.
            self.items[item_index].block_size_transferred_through_aspect_ratio =
                transferred_block_size.filter(|&transferred| transferred < resolved.size);
        }
    }

    fn track_sum(&self, axis: Axis) -> CssPixels {
        self.interleaved_track_iter(axis)
            .fold(CssPixels::default(), |sum, track| sum + track.base_size)
    }

    /// The offset from the content edge the tracks in the given axis start at.
    fn axis_track_origin(&self, axis: Axis) -> CssPixels {
        // NB: A subgrid's lines are those of its parent grid, so in a subgridded axis its tracks start at the parent
        //     line its margin box starts at. That line lies before its content edge by the extra margin it gives the
        //     items at that edge.
        match self.subgrid_edge_extra_margins(axis) {
            Some((start, _)) => -start,
            None => self.content_start_offset(axis, self.grid_container_alignment_size(axis)),
        }
    }

    fn axis_track_offsets(&self, axis: Axis) -> AxisTrackOffsets {
        let sum_of_tracks_and_gaps = self.track_sum(axis);
        let mut offset = self.axis_track_origin(axis);
        let mut aligned_offset_after_interleaved_entries =
            Vec::with_capacity(self.axis_tracks(axis).len().saturating_mul(2).saturating_add(1));
        aligned_offset_after_interleaved_entries.push(offset);
        for track in self.interleaved_track_iter(axis) {
            offset += track.base_size;
            aligned_offset_after_interleaved_entries.push(offset);
        }
        AxisTrackOffsets {
            sum_of_tracks_and_gaps,
            aligned_offset_after_interleaved_entries,
        }
    }

    fn grid_track_offsets(&self) -> GridTrackOffsets {
        GridTrackOffsets {
            columns: self.axis_track_offsets(Axis::Column),
            rows: self.axis_track_offsets(Axis::Row),
        }
    }

    fn grid_container_alignment_size(&self, axis: Axis) -> CssPixels {
        if axis.is_column() {
            return self.container_cells.content_inline_size();
        }
        if self.use_row_alignment_container_size {
            let style = self.container_style;
            if !crate::layout::sizing_context::is_plain_auto(style.min_height()) {
                return self
                    .row_alignment_container_size
                    .max(self.container_cells.content_block_size());
            }
            return self.row_alignment_container_size;
        }
        if self.container_cells.has_definite_block_size() {
            self.container_cells.content_block_size()
        } else {
            self.row_alignment_container_size
        }
    }

    /// Returns whether content distribution made the gutters wider than the gap.
    fn resolve_track_spacing(&mut self, axis: Axis) -> bool {
        let container = self.grid_container_alignment_size(axis);
        let track_sum = self
            .axis_tracks(axis)
            .iter()
            .fold(CssPixels::default(), |sum, track| sum + track.base_size);
        let minimum = self.resolved_gap(axis, AvailableSize::definite(container));
        *axis.select(
            &mut self.resolved_column_gutter_size,
            &mut self.resolved_row_gutter_size,
        ) = Some(minimum);
        let collapsed = collapsed_gutters(self.axis_tracks(axis));
        let gap_count = collapsed.iter().filter(|&&collapse| !collapse).count();
        // https://drafts.csswg.org/css-align-3/#distribution-values
        // The free space is what the tracks and the gaps leave, and each gap grows by its share of it.
        let gap_sum = minimum * gap_count;
        let distributed_space = self
            .content_alignment(axis)
            .distributed_space(container - track_sum - gap_sum, gap_count + 1);
        let gaps = axis.select(&mut self.column_gaps, &mut self.row_gaps);
        let mut gaps_kept = 0;
        let mut widened = false;
        for (gap, collapse) in gaps.iter_mut().zip(collapsed) {
            gap.base_size = if collapse {
                CssPixels::default()
            } else {
                let share = distributed_space.space_after(gaps_kept);
                gaps_kept += 1;
                widened |= share > CssPixels::default();
                minimum + share
            };
        }
        widened
    }

    fn used_container_block_size_for_second_row_layout(&self) -> CssPixels {
        // NB: The rows of a container with size containment fill the size it takes as if it had no content.
        let mut block_size =
            formatting_context::size_containment_content_block_size(&NodeFacts::new(&self.run.pass, self.run.box_))
                .unwrap_or(self.automatic_content_block_size);
        let available = self.container_available_space();
        let constraints = self.layout_input.as_ref().unwrap().containing_block_constraints;
        let style = self.container_style;
        let sizing = self.sizing();
        if !style.max_height().is_auto()
            && !self.maximum_size_is_unresolvable_during_measurement(Axis::Row)
            && !sizing.should_treat_max_block_size_as_none(self.run.box_, available.block_size, constraints)
        {
            block_size = block_size.min(sizing.calculate_inner_size_for_property(
                sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
                SizingAxis::Block,
                SizingProperty::MaxHeight,
                available,
                constraints,
            ));
        }
        if !crate::layout::sizing_context::is_plain_auto(style.min_height())
            && !(self.own_block_size_is_being_measured() && style.min_height().is_intrinsic_sizing_constraint())
        {
            block_size = block_size.max(sizing.calculate_inner_size_for_property(
                sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
                SizingAxis::Block,
                SizingProperty::MinHeight,
                available,
                constraints,
            ));
        }
        block_size
    }

    fn rerun_rows_with_container_block_size(&mut self, block_size: CssPixels) {
        self.available_space.as_mut().unwrap().block_size = AvailableSize::definite(block_size);
        self.initialize_gaps_for_axis(Axis::Row, AvailableSize::definite(block_size));
        self.resolve_item_metrics(Axis::Row);
        self.run_track_sizing(Axis::Row);
        self.resolve_item_sizes(Axis::Row);
    }

    fn grid_area(&self, item: GridItem, track_offsets: &GridTrackOffsets) -> geometry::LogicalRect {
        let axis_area = |axis: Axis| match item.grid_lanes_stacking_area {
            Some(area) if self.is_grid_lanes_stacking_axis(axis) => self.grid_lanes_stacking_axis_area(area, axis),
            _ => self.placed_axis_grid_area(axis, item.position(axis), item.span(axis), track_offsets.axis(axis)),
        };
        let (inline_offset, inline_size) = axis_area(Axis::Column);
        let (block_offset, block_size) = axis_area(Axis::Row);
        geometry::LogicalRect {
            offset: geometry::LogicalOffset {
                inline_offset: self.physical_offset(Axis::Column, inline_offset, inline_size),
                block_offset: self.physical_offset(Axis::Row, block_offset, block_size),
            },
            size: geometry::LogicalSize {
                inline_size,
                block_size,
            },
        }
    }

    fn axis_grid_area(&self, axis: Axis, placement: Option<(i32, usize)>) -> (CssPixels, CssPixels) {
        let Some((position, span)) = placement else {
            let padding_start = self.container_padding_start(axis);
            let padding_end = self.container_padding_end(axis);
            return (
                -padding_start,
                self.container_content_size(axis) + padding_start + padding_end,
            );
        };
        self.placed_axis_grid_area(axis, position, span, &self.axis_track_offsets(axis))
    }

    fn placed_axis_grid_area(
        &self,
        axis: Axis,
        position: i32,
        span: usize,
        track_offsets: &AxisTrackOffsets,
    ) -> (CssPixels, CssPixels) {
        if position == self.axis_tracks(axis).len() as i32 {
            return (track_offsets.sum_of_tracks_and_gaps, self.container_padding_end(axis));
        }

        // The area runs from the start of its first track to the end of its last, without the gutter after it.
        let start = position.saturating_mul(2);
        let end = start.saturating_add((span.saturating_mul(2) as i32).saturating_sub(1));
        let start_offset = track_offsets.aligned_offset_after(start);
        let end_offset = track_offsets.aligned_offset_after(end);
        (start_offset, end_offset - start_offset)
    }

    fn absolute_axis_grid_area(
        &self,
        axis: Axis,
        start: ComputedGridPlacement,
        end: ComputedGridPlacement,
        placement_names: &[usize],
    ) -> (CssPixels, CssPixels) {
        let is_line = |placement: ComputedGridPlacement| is_positioned(placement);
        if !is_line(start) && !is_line(end) {
            return self.axis_grid_area(axis, None);
        }
        let resolved = resolve_placement_position(start, end, placement_names, self.explicit_grid_lines(axis), None);
        // https://drafts.csswg.org/css-grid-2/#abspos-items
        // If a grid-placement property refers to a non-existent line either by explicitly specifying such a line or by
        // spanning outside of the existing implicit grid, it is instead treated as specifying auto (instead of
        // creating new implicit grid lines).
        let line_count = self.axis_lines(axis).len() as i32;
        let existing_line = |line: i32| {
            let line = line.saturating_add(self.explicit_start(axis) as i32);
            (0..line_count).contains(&line).then_some(line)
        };
        let start_line = if is_line(start) || is_line(end) && is_span(start) {
            existing_line(resolved.start)
        } else {
            None
        };
        let end_line = if is_line(end) || is_line(start) && is_span(end) {
            existing_line(resolved.end)
        } else {
            None
        };
        let subgrid_edge_extra_margins = self.subgrid_edge_extra_margins(axis);
        let subgrid_track_offsets = subgrid_edge_extra_margins.map(|margins| (margins, self.axis_track_offsets(axis)));
        if let (Some(start_line), Some(end_line)) = (start_line, end_line)
            && start_line < self.axis_tracks(axis).len() as i32
            && subgrid_edge_extra_margins.is_none()
        {
            return self.axis_grid_area(axis, Some((start_line, (end_line - start_line) as usize)));
        }

        // Instead of auto-placement, an auto value for a grid-placement property contributes a special line to the placement whose position
        // is that of the corresponding padding edge of the grid container (the padding edge of the scrollable area, if the grid container
        // overflows). These lines become the first and last lines (0th and -0th) of the augmented grid used for positioning absolutely-positioned items.
        // NB: A line between two tracks has a gutter in it. An area's start edge comes after the gutter, and its end edge
        //     before it, as in placed_axis_grid_area().
        let explicit_line_position = |line: i32, is_end: bool| {
            let entries = if is_end {
                line.saturating_mul(2).saturating_sub(1)
            } else {
                line.saturating_mul(2)
            };
            // NB: A subgrid's lines are those of its parent grid, but the first and last of its tracks only reach as
            //     far as its content edges, which its margin, border and padding move inwards from the parent's lines.
            if let Some(((start_margin, end_margin), offsets)) = &subgrid_track_offsets {
                let (start_margin, end_margin) = (*start_margin, *end_margin);
                let positions = &offsets.aligned_offset_after_interleaved_entries;
                let index = (entries.max(0) as usize).min(positions.len().saturating_sub(1));
                let content_size = match self.axis_available(axis) {
                    AvailableSize::Definite(size) => size,
                    _ => offsets.sum_of_tracks_and_gaps - start_margin - end_margin,
                };
                return positions[index].clamp(CssPixels::default(), content_size.max(CssPixels::default()));
            }
            let tracks = self.interleaved_tracks(axis);
            let mut offset = self.content_start_offset(axis, self.grid_container_alignment_size(axis));
            for track in tracks.iter().take(entries.max(0) as usize) {
                offset += track.base_size;
            }
            offset
        };
        let augmented_edge = |is_start: bool| {
            if is_start {
                -self.container_padding_start(axis)
            } else {
                self.container_content_size(axis) + self.container_padding_end(axis)
            }
        };
        let start_offset = start_line.map_or_else(|| augmented_edge(true), |line| explicit_line_position(line, false));
        let end_offset = end_line.map_or_else(|| augmented_edge(false), |line| explicit_line_position(line, true));
        (start_offset, end_offset - start_offset)
    }

    // https://drafts.csswg.org/css-grid-2/#grid-item-sizing
    // NB: The grid area is definite, but an item that is neither stretched nor sized by its preferred
    //     block size or aspect ratio takes its block size from its content, which is indefinite for the
    //     content's percentages, as in other engines. Replaced boxes and buttons size their content
    //     against their used block size, and text inputs and sliders center theirs within it.
    fn item_block_size_follows_from_content(&self, item: GridItem) -> bool {
        let facts = self.item_facts(item);
        let preferred = self.item_preferred_size(item, Axis::Row);
        (preferred.is_auto() || preferred.is_intrinsic_sizing_constraint())
            && !self.item_is_stretched(item, Axis::Row)
            && !facts.has_preferred_aspect_ratio()
            && !facts.is_replaced_box()
            && !facts.uses_button_layout()
            && !facts.is_text_input()
            && !facts.is_slider()
            && !(self.item_style(item).display().is_grid_inside() && self.grid_item_is_subgridded(item, Axis::Row))
    }

    fn prepare_item_cells(&self, item: GridItem, cells: &mut used_values::RootInputCells, row_area: ItemRowArea) {
        cells.has_definite_inline_size = true;
        cells.has_definite_block_size = match row_area {
            ItemRowArea::NotYetSized => false,
            ItemRowArea::SizedAt(_) => !self.item_block_size_follows_from_content(item),
        };
    }

    fn item_layout_input(
        &self,
        item: GridItem,
        cells: &used_values::RootInputCells,
        row_area: ItemRowArea,
    ) -> LayoutInput {
        let (available_block_size, percentage_basis_block_size) = match row_area {
            ItemRowArea::NotYetSized => (AvailableSize::Indefinite, None),
            ItemRowArea::SizedAt(area_block_size) => {
                let extra_margins =
                    self.containing_block_size(item, Axis::Row) - self.percentage_basis_size(item, Axis::Row);
                (
                    AvailableSize::definite(cells.content_block_size),
                    Some(CssPixels::default().max(area_block_size - extra_margins)),
                )
            }
        };
        let percentage_basis_block_size = if self.is_grid_lanes_stacking_axis(Axis::Row) {
            self.grid_lanes_stacking_containing_block_size(Axis::Row)
        } else {
            percentage_basis_block_size
        };
        LayoutInput {
            available_space: AvailableSpace {
                inline_size: AvailableSize::definite(cells.content_inline_size),
                block_size: available_block_size,
            },
            containing_block_constraints: ContainingBlockConstraints {
                percentage_basis_block_size,
                quirks_mode_percentage_basis_block_size: self
                    .quirks_mode_percentage_basis_for_items(percentage_basis_block_size),
                ..self.grid_area_constraints(item)
            },
            sizing: RootSizingDirectives::default(),
            participation: ParticipationInParentFormattingContext::Item,
        }
    }

    fn offers_item_runs_to_row_measurements(&self) -> bool {
        !self.run.collects_devtools_layout_data() && self.container_style.writing_mode() == writing_mode::HORIZONTAL_TB
    }

    fn item_block_size_is_measured_ahead(&self, item: GridItem, measurements_ahead: RowMeasurementsAhead) -> bool {
        let preferred = self.item_preferred_size(item, Axis::Row);
        if !preferred.is_auto() && !preferred.is_intrinsic_sizing_constraint() {
            return false;
        }
        !self.item_is_stretched(item, Axis::Row)
            || (measurements_ahead == RowMeasurementsAhead::RowTrackSizingAndItemBlockSizes
                && self.item_contributes_to_track_sizing(item, Axis::Row))
    }

    fn offer_runs_of_items_measured_in_their_rows(&mut self, measurements_ahead: RowMeasurementsAhead) {
        if self.offers_item_runs_to_row_measurements() {
            self.item_runs_offered_to_row_measurements = Some(measurements_ahead);
        }
    }

    fn index_of_item(&self, node: Node) -> Option<usize> {
        let item_count = self.items.len();
        let start = self.last_found_item_index.get().min(item_count);
        // OPTIMIZATION: Items are mostly asked for in order, and each of them a few times in a row.
        let index = (start..item_count)
            .chain(0..start)
            .find(|&index| self.items[index].box_ == node)?;
        self.last_found_item_index.set(index);
        Some(index)
    }

    fn item_run_shape(&self, item: GridItem) -> formatting_context::ChildRunShape {
        let mut cells = self.cells_of(item);
        self.prepare_item_cells(item, &mut cells, ItemRowArea::NotYetSized);
        let mut input = self.item_layout_input(item, &cells, ItemRowArea::NotYetSized);
        // NB: The measured item ends its run at its automatic block size, the one a content-sized item is handed, so
        //     the absolutely positioned boxes it contains are laid out as a committing run at that size lays them out.
        input.sizing.content_block_size_after_run = geometry::ContentBlockSizeAfterRun::Automatic;
        let plan = formatting_context::child_run_plan(
            &self.run,
            item.box_,
            formatting_context::formatting_context_type_created_by_box(NodeFacts::new(&self.run.pass, item.box_)),
            input,
            false,
            self.run
                .percentage_block_insets_of_root_children_have_definite_basis(&self.container_cells),
        );
        plan.into_shape(&self.run.pass, item.box_, cells)
    }

    fn layout_items(&mut self, run: &FormattingContextRun<'pass>) {
        let mut baseline_aligned_items = Vec::new();
        let track_offsets = self.grid_track_offsets();
        let percentage_block_insets_have_definite_basis =
            run.percentage_block_insets_of_root_children_have_definite_basis(&self.container_cells);
        let candidates = self.fork_candidates();
        let mut next_candidate = 0;
        let mut laid_out_ahead = formatting_context::ChildRunsLaidOutAhead::default();
        let mut handed_over_to_runs_laid_out_ahead = false;
        for item_index in 0..self.items.len() {
            let item = self.items[item_index];
            let area = self.grid_area(item, &track_offsets);
            let is_candidate = candidates.get(next_candidate) == Some(&item_index);
            next_candidate += usize::from(is_candidate);
            let laid_out = if let Some(laid_out) = laid_out_ahead.take(run, item_index) {
                laid_out
            } else {
                let lays_out_ahead =
                    is_candidate && !handed_over_to_runs_laid_out_ahead && self.item_may_be_laid_out_ahead(run, item);
                let (cells, input) = self.item_run_request(item, area);
                let planned = if lays_out_ahead {
                    formatting_context::plan_child_run(
                        run,
                        item.box_,
                        input,
                        cells,
                        percentage_block_insets_have_definite_basis,
                    )
                } else {
                    formatting_context::PlannedChildRun::Unplanned(cells, input)
                };
                match planned {
                    formatting_context::PlannedChildRun::Job(job) if job.reuses_stored_run() => {
                        formatting_context::lay_out_child_run_job(run.pass, job)
                    }
                    formatting_context::PlannedChildRun::Job(job) => {
                        handed_over_to_runs_laid_out_ahead = true;
                        laid_out_ahead = formatting_context::ChildRunsLaidOutAhead::lay_out_from_first_miss(
                            run,
                            (item_index, job),
                            candidates[next_candidate..]
                                .iter()
                                .map(|&later| (later, self.items[later]))
                                .filter(|&(_, later)| self.item_may_be_laid_out_ahead(run, later))
                                .map(|(later_index, later)| {
                                    let (cells, input) =
                                        self.item_run_request(later, self.grid_area(later, &track_offsets));
                                    (later_index, later.box_, cells, input)
                                }),
                            percentage_block_insets_have_definite_basis,
                        );
                        laid_out_ahead
                            .take(run, item_index)
                            .expect("the item was laid out ahead")
                    }
                    formatting_context::PlannedChildRun::Unplanned(cells, input) => {
                        formatting_context::layout_inside_child_with_input_cells(
                            run,
                            None,
                            Some(self),
                            item.box_,
                            input,
                            cells,
                            self.take_table_inline_layout_of(item.box_),
                            false,
                            percentage_block_insets_have_definite_basis,
                        )
                    }
                }
            };
            self.update_cells_of(item, |item_cells| *item_cells = laid_out.cells());
            laid_out.report_percentage_block_size_dependency_of(run, item.box_);
            self.collected_item(item).laid_out.set(Some(LaidOutGridItem {
                content_baselines: laid_out.baselines(),
                orthogonal_flow_baselines: laid_out.orthogonal_flow_baselines(),
                content_offset: None,
            }));
            let mut placed_item = laid_out.placed_child();
            placed_item.facts_decided_by_parent.fragment_facts.show.item_sizing = self.item_column_sizing(item);
            let fragment_arrival = laid_out.into_fragment_arrival(run);
            let offset = FfiCssPixelPoint {
                x: area.offset.inline_offset + self.item_margin_box_start(item, Axis::Column),
                y: area.offset.block_offset + self.item_margin_box_start(item, Axis::Row),
            };
            let insets = abspos_engine::compute_inset_native(
                run,
                item.box_,
                &self.container_cells,
                area.size,
                run.percentage_block_insets_of_root_children_have_definite_basis(&self.container_cells),
            );
            let placed_item = placed_item.with_in_flow_box_insets(insets);
            if self.item_participates_in_row_baseline_alignment(item)
                || self.item_participates_in_column_baseline_alignment(item)
            {
                // NB: Baseline-aligned items are placed once every item in their baseline-sharing group is laid out.
                baseline_aligned_items.push((item_index, placed_item, offset, fragment_arrival));
                continue;
            }
            self.place_item(item, placed_item, offset, fragment_arrival);
        }
        self.place_baseline_aligned_items(baseline_aligned_items);
        if self.facts(self.run.box_).has_preferred_aspect_ratio() {
            self.in_flow_items_margin_box_block_extent = self.margin_box_block_extent_of_placed_in_flow_items();
        }
        self.derived_baselines_of_root_box = DerivedBaselines {
            inline_alignment: None,
            first: self.baseline_of_items(formatting_context::BaselineSet::First),
            last: self.baseline_of_items(formatting_context::BaselineSet::Last),
            first_mirror_shift: self.mirror_shift_of_items_baseline(formatting_context::BaselineSet::First),
            last_mirror_shift: self.mirror_shift_of_items_baseline(formatting_context::BaselineSet::Last),
            inline_alignment_mirror_shift: CssPixels::default(),
        };
    }

    fn item_run_request(
        &self,
        item: GridItem,
        area: geometry::LogicalRect,
    ) -> (used_values::RootInputCells, LayoutInput) {
        let mut table_wrapper_inline_basis = None;
        if self.item_facts(item).is_table_wrapper() {
            // Track spacing can expand the final grid area after the earlier inline-size pass. Recompute the wrapper
            // against that final area so the real table layout resolves percentages against the grid area.
            let resolved = self.resolve_table_wrapper_inline_size(item, area.size.inline_size);
            table_wrapper_inline_basis = Some(area.size.inline_size);
            self.update_cells_of(item, |cells| {
                cells.margin_left = resolved.margin_start;
                cells.margin_right = resolved.margin_end;
                cells.set_content_inline_size(resolved.size);
            });
            self.set_alignment_space_of(item, Axis::Column, resolved.alignment);
        }
        let row_area = ItemRowArea::SizedAt(area.size.block_size);
        let mut cells = self.cells_of(item);
        self.prepare_item_cells(item, &mut cells, row_area);
        let mut sizing = RootSizingDirectives::default();
        if let Some(transferred) = item.block_size_transferred_through_aspect_ratio {
            // NB: The content is laid out against the block size transferred through the aspect ratio, and the item
            //     grows to its used block size afterwards.
            sizing.content_block_size_after_run = geometry::ContentBlockSizeAfterRun::Given(cells.content_block_size);
            cells.set_content_block_size(transferred);
        }
        self.update_cells_of(item, |item_cells| *item_cells = cells);
        if self.item_facts(item).is_table_wrapper() && self.item_is_stretched(item, Axis::Row) {
            // A stretched table wrapper stretches the table box inside it, less the size of its captions.
            let sizes = self.sizing().measure_table_box_block_size_inside_wrapper(
                sizing_context::SizedBox::new(item.box_, &self.cells_of(item)),
                AvailableSpace {
                    inline_size: AvailableSize::definite(area.size.inline_size),
                    block_size: AvailableSize::Indefinite,
                },
                self.grid_area_constraints(item),
            );
            let captions_block_size = sizes.wrapper_content_block_size - sizes.table_box_border_box_block_size;
            let stretched_table_box_block_size = cells.content_block_size - captions_block_size;
            sizing.forced_min_border_box_block_size = geometry::PackedOptionalCssPixels::from(Some(
                stretched_table_box_block_size.max(sizes.table_box_border_box_block_size),
            ));
        }
        let mut input = self.item_layout_input(item, &cells, row_area);
        input.sizing = sizing;
        if let Some(inline_basis) = table_wrapper_inline_basis {
            // Table wrappers pass their constraints through to the table box, so hand them the
            // grid area in both axes for the table's percentage resolution.
            input.containing_block_constraints.percentage_basis_inline_size = Some(inline_basis);
        }
        (cells, input)
    }

    fn item_may_be_laid_out_ahead(&self, run: &FormattingContextRun<'pass>, item: GridItem) -> bool {
        !self.item_facts(item).is_table_wrapper() && !grid_template_declares_a_subgrid_axis(&run.pass, item.box_)
    }

    // NB: Only the vertical Row axis aligns items by their baselines, using the horizontal baselines of items in a
    //     horizontal writing mode, while items in other writing modes synthesize theirs.
    // FIXME: Align items by their baselines in a reversed Row axis.
    fn item_participates_in_row_baseline_alignment(&self, item: GridItem) -> bool {
        // https://drafts.csswg.org/css-grid-2/#subgrid-box-alignment
        // The subgrid is always stretched in its subgridded dimension(s): the align-self/justify-self properties on it
        // are ignored, as are any specified width/height constraints.
        if self.rows_are_reversed
            || self.grid_item_is_subgridded(item, Axis::Row)
            || (self.item_alignment_before_baseline_alignment(item, Axis::Row).position != SelfPosition::Baseline
                && !self.item_aligns_by_last_baseline_in_rows(item))
        {
            return false;
        }
        // https://drafts.csswg.org/css-grid-2/#auto-margins
        // Auto margins in either axis absorb positive free space prior to alignment via the box alignment properties,
        // thereby disabling the effects of any self-alignment properties in that axis.
        if self.item_has_auto_margin_in_rows(item) {
            return false;
        }
        let style = self.item_style(item);
        // https://drafts.csswg.org/css-grid-2/#row-align
        // If baseline alignment is specified on a grid item whose size in that axis depends on the size of an
        // intrinsically-sized track (whose size is therefore dependent on both the item’s size and baseline alignment,
        // creating a cyclic dependency), that item does not participate in baseline alignment, and instead uses its
        // fallback alignment as if that were originally specified. For this purpose, <flex> track sizes count as
        // “intrinsically-sized” when the grid container has an indefinite size in the relevant axis.
        let size_depends_on_tracks = self.item_preferred_size(item, Axis::Row).contains_percentage()
            || style.min_height().contains_percentage()
            || style.max_height().contains_percentage();
        if !size_depends_on_tracks {
            return true;
        }
        let available = self.axis_available(Axis::Row);
        let container_size_is_definite =
            matches!(self.container_available_space().block_size, AvailableSize::Definite(_));
        let start = item.row.max(0) as usize;
        let end = start.saturating_add(item.row_span).min(self.rows.len());
        !self.rows[start.min(end)..end].iter().any(|track| {
            track.min_sizing.is_intrinsic(available)
                || track.max_sizing.is_intrinsic(available)
                || (!container_size_is_definite && track.max_sizing.flex_factor().is_some())
        })
    }

    fn item_has_auto_margin_in_rows(&self, item: GridItem) -> bool {
        let style = self.item_style(item);
        style.margin_top().is_auto() || style.margin_bottom().is_auto()
    }

    // NB: In a frame whose horizontal axis is vertical in the physical plane, the horizontal Column axis aligns items
    //     by their baselines too: items in an orthogonal flow by their own, which lie across that axis, and other
    //     items by synthesized ones.
    fn item_participates_in_column_baseline_alignment(&self, item: GridItem) -> bool {
        // FIXME: Track sizing in grid lanes shares the baselines of the items by the column they start in, so the items of
        //        a grid lanes container with reversed columns don't share theirs yet.
        if self.item_specified_column_baseline_set(item).is_none()
            || (self.columns_are_reversed && (self.lanes.is_some() || !self.justify_self_aligns_columns_in_frame()))
        {
            return false;
        }
        let style = self.item_style(item);
        if style.margin_left().is_auto() || style.margin_right().is_auto() {
            return false;
        }
        !(self.item_preferred_size(item, Axis::Column).contains_percentage()
            || style.min_width().contains_percentage()
            || style.max_width().contains_percentage())
    }

    /// Whether justify-self aligns the items in the Column axis, which is the horizontal axis of the frame.
    fn justify_self_aligns_columns_in_frame(&self) -> bool {
        !self.grid_axes_are_transposed && !self.is_grid_lanes_stacking_axis(Axis::Column)
    }

    /// The baseline set the item aligns by in the Column axis, if it is baseline-aligned there.
    fn item_specified_column_baseline_set(&self, item: GridItem) -> Option<formatting_context::BaselineSet> {
        if self.is_grid_lanes_stacking_axis(Axis::Column) {
            return (self.item_alignment(item, Axis::Column).position == SelfPosition::Baseline)
                .then_some(formatting_context::BaselineSet::First);
        }
        if self.node_is_subgridded(item.box_, Axis::Column) {
            return None;
        }
        let style = self.item_style(item);
        let (keyword, _) = self.select_grid_axis(
            Axis::Column,
            SelfKeyword::justify_self_of(*style, Some(*self.container_style)),
            SelfKeyword::align_self_of(*style, Some(*self.container_style)),
        );
        if keyword == SelfKeyword::Baseline {
            return Some(formatting_context::BaselineSet::First);
        }
        // https://drafts.csswg.org/css-align-3/#baseline-values
        // NB: Last baseline computes to its fallback alignment, safe self-end, which puts the item at the side of its
        //     grid area that its last baseline faces, so only its computed value says it aligns by that baseline.
        (self.justify_self_aligns_columns_in_frame()
            && SelfKeyword::justify_self_is_last_baseline(*style, Some(*self.container_style)))
        .then_some(formatting_context::BaselineSet::Last)
    }

    fn item_column_baseline_set(&self, item: GridItem) -> formatting_context::BaselineSet {
        self.item_specified_column_baseline_set(item)
            .unwrap_or(formatting_context::BaselineSet::First)
    }

    /// Whether the alignment baseline of `baseline_set` of `node` in the Column axis faces the right side of its grid
    /// area, so that the node aligns by it at that side.
    /// https://drafts.csswg.org/css-align-3/#baseline-sharing-group
    /// Boxes share a baseline-sharing group if they have compatible baseline alignment preferences (i.e. the baseline
    /// that is either explicitly or implicitly requested): [...] If they have opposite block flow directions, they are
    /// compatible if one specifies first and the other last baseline alignment.
    fn node_column_baseline_faces_right(&self, node: Node, baseline_set: formatting_context::BaselineSet) -> bool {
        if !self.justify_self_aligns_columns_in_frame() {
            return false;
        }
        // NB: An item in an orthogonal flow has its first baseline at its block-start side, and its last at its
        //     block-end side. Other items synthesize their baselines at the start of the axis.
        let first_faces_right = if self.sizing().establishes_orthogonal_flow(node) {
            geometry::Frame::of(self.style(node).writing_mode()).side_in(geometry::Side::Top, self.run.pass.frame)
                == geometry::Side::Right
        } else {
            self.columns_are_reversed
        };
        first_faces_right != (baseline_set == formatting_context::BaselineSet::Last)
    }

    fn item_column_baseline_faces_right(&self, item: GridItem) -> bool {
        self.node_column_baseline_faces_right(item.box_, self.item_column_baseline_set(item))
    }

    /// The index of the baseline-sharing group of the item in the Column axis: two for each column, one for the items
    /// whose baselines face the left side of their grid areas, and one for those whose baselines face the right side.
    /// An item that spans several columns shares a baseline with the items in the column at the side its baseline
    /// faces.
    fn item_column_baseline_group_index(&self, item: GridItem) -> usize {
        use crate::css::css_enums::writing_mode;
        let first_column = item.column.max(0) as usize;
        if !self.justify_self_aligns_columns_in_frame() {
            let opposes_the_axis = !self.run.pass.frame.is_transposed()
                && self.item_establishes_orthogonal_flow(item)
                && matches!(
                    self.item_style(item).writing_mode(),
                    writing_mode::VERTICAL_RL | writing_mode::SIDEWAYS_RL
                );
            return 2 * first_column + usize::from(opposes_the_axis);
        }
        let faces_right = self.item_column_baseline_faces_right(item);
        let last_column = first_column + item.column_span.max(1) - 1;
        let column = if faces_right != self.columns_are_reversed {
            last_column
        } else {
            first_column
        };
        2 * column + usize::from(faces_right)
    }

    /// The distance from the start of the item's grid area to its alignment baseline in the Column axis, as the item is
    /// laid out at the start of its area.
    fn item_column_baseline(&self, item: GridItem) -> CssPixels {
        let metrics = self.cells_of(item);
        let collapsed = metrics.uses_collapsing_borders_model;
        let faces_right = self.item_column_baseline_faces_right(item);
        // https://drafts.csswg.org/css-align-3/#synthesize-baseline
        // NB: In a horizontal container, an item in a horizontal writing mode has no baseline in the Column axis. It
        //     synthesizes one at the line-under edge of its border box in the writing mode of the items it shares a
        //     baseline with, which is the start of the axis.
        if !self.run.pass.frame.is_transposed() && !self.item_establishes_orthogonal_flow(item) {
            return if faces_right {
                metrics.margin_right + item.extra_margin_right
            } else {
                metrics.margin_left + item.extra_margin_left
            };
        }
        let margin_box_left = item.extra_margin_left + metrics.margin_left + metrics.border_box_left(collapsed);
        let border_box_right = margin_box_left + metrics.content_inline_size() + metrics.border_box_right(collapsed);
        let baseline_set = self.item_column_baseline_set(item);
        let baseline = self
            .sizing()
            .establishes_orthogonal_flow(item.box_)
            .then(|| {
                self.laid_out_item(item)
                    .orthogonal_flow_baselines
                    .and_then(|baselines| match baseline_set {
                        formatting_context::BaselineSet::First => baselines.first,
                        formatting_context::BaselineSet::Last => baselines.last,
                    })
            })
            .flatten();
        let from_left = match baseline {
            Some(baseline) => {
                margin_box_left
                    + self.clamp_scroll_container_column_baseline(item, baseline, metrics.content_inline_size())
            }
            // https://drafts.csswg.org/css-align-3/#synthesize-baseline
            // NB: The alphabetic baseline is synthesized from the line-under edge of the border box, which is the left
            //     edge of an item in vertical-lr or vertical-rl.
            None if self.item_line_under_is_left(item) => item.extra_margin_left + metrics.margin_left,
            // NB: The central baseline is synthesized halfway across the border box.
            None if self.aligns_by_central_baselines() => {
                let border_box_left = item.extra_margin_left + metrics.margin_left;
                border_box_left + (border_box_right - border_box_left) / 2
            }
            None => border_box_right,
        };
        if !faces_right {
            return from_left;
        }
        border_box_right + metrics.margin_right + item.extra_margin_right - from_left
    }

    /// Whether the item establishes an orthogonal flow in a horizontal container whose line-under edge is the left edge
    /// of its border box. That is every vertical writing mode but sideways-lr, whose lines face the other way.
    fn item_line_under_is_left(&self, item: GridItem) -> bool {
        !self.run.pass.frame.is_transposed()
            && self.item_establishes_orthogonal_flow(item)
            && self.item_style(item).writing_mode() != writing_mode::SIDEWAYS_LR
    }

    // https://drafts.csswg.org/css-align-3/#baseline-values
    // NB: Last baseline computes to its fallback alignment, safe self-end, so the item is placed at the end of its grid
    //     area, and only its computed value says it aligns by its last baseline.
    fn item_aligns_by_last_baseline_in_rows(&self, item: GridItem) -> bool {
        self.node_aligns_by_last_baseline_in_rows(item.box_)
    }

    // NB: Only align-self and align-items record a last baseline, so where the Row axis takes justify-self, nothing
    //     aligns by last baselines there. Neither does the stacking axis of grid lanes, nor a subgrid in its subgridded
    //     axis, which is stretched.
    fn node_aligns_by_last_baseline_in_rows(&self, node: Node) -> bool {
        if self.grid_axes_are_transposed
            || self.is_grid_lanes_stacking_axis(Axis::Row)
            || self.node_is_subgridded(node, Axis::Row)
        {
            return false;
        }
        let style = self.style(node);
        if style.align_self() == crate::css::css_enums::align_self::AUTO {
            self.container_style.align_items_is_last_baseline()
        } else {
            style.align_self_is_last_baseline()
        }
    }

    /// The baseline set an item that participates in baseline alignment in its row aligns by.
    /// The baseline set the item aligns by in its row.
    fn item_own_row_baseline_set(&self, item: GridItem) -> formatting_context::BaselineSet {
        if self.item_aligns_by_last_baseline_in_rows(item) {
            formatting_context::BaselineSet::Last
        } else {
            formatting_context::BaselineSet::First
        }
    }

    /// Whether the item's block flow runs against the grid's, which puts its first baselines at the end of its area.
    fn item_row_block_flow_is_opposite(&self, item: GridItem) -> bool {
        let block_flow_is_right_to_left =
            |writing_mode: u8| matches!(writing_mode, writing_mode::VERTICAL_RL | writing_mode::SIDEWAYS_RL);
        // NB: Only an item whose writing mode is vertical, as the grid's is, has a block flow that can run against it.
        let item_writing_mode = self.item_style(item).writing_mode();
        let container_writing_mode = self.container_style.writing_mode();
        !self.item_establishes_orthogonal_flow(item)
            && item_writing_mode != writing_mode::HORIZONTAL_TB
            && container_writing_mode != writing_mode::HORIZONTAL_TB
            && block_flow_is_right_to_left(item_writing_mode) != block_flow_is_right_to_left(container_writing_mode)
    }

    /// The baseline-sharing group the item belongs to in its row: the first-baseline group, at the start of the row,
    /// or the last-baseline one, at its end.
    // https://drafts.csswg.org/css-align-3/#baseline-sharing-group
    // NB: An item whose block flow runs against the grid's has its first baselines at the end of its area, so it shares
    //     the group of the items that align by their last baselines there, and the other way around.
    fn item_row_baseline_set(&self, item: GridItem) -> formatting_context::BaselineSet {
        let own = self.item_own_row_baseline_set(item);
        if !self.item_row_block_flow_is_opposite(item) {
            return own;
        }
        match own {
            formatting_context::BaselineSet::First => formatting_context::BaselineSet::Last,
            formatting_context::BaselineSet::Last => formatting_context::BaselineSet::First,
        }
    }

    /// The track whose baseline-sharing group an item that participates in baseline alignment in its row belongs to.
    /// https://drafts.csswg.org/css-align-3/#baseline-sharing-group
    /// [...] a table cell spanning three rows participates in first-baseline alignment with the table cells in the
    /// first row that it spans, or alternatively, in last-baseline alignment with the table cells in the last row that
    /// it spans.
    fn item_row_baseline_track(&self, item: GridItem) -> usize {
        let start = usize::try_from(item.row).expect("a placed grid item starts at a track of its grid");
        match self.item_row_baseline_set(item) {
            formatting_context::BaselineSet::First => start,
            formatting_context::BaselineSet::Last => start + item.row_span.max(1) - 1,
        }
    }

    // https://drafts.csswg.org/css-writing-modes-4/#line-orientation
    // NB: The lines of vertical-lr are flipped, so their line-under side is the block-start side of the grid, where the
    //     items it aligns in its block axis synthesize their alphabetic baselines.
    fn line_under_is_block_start(&self) -> bool {
        self.container_style.writing_mode() == writing_mode::VERTICAL_LR
    }

    // https://drafts.csswg.org/css-writing-modes-4/#line-orientation
    // NB: The lines of an item in vertical-lr are mirrored within themselves as they are placed, since their line-over
    //     side is their block-end side, which moves the alphabetic baselines they give it. Those of an item in the
    //     grid's own writing mode lie along the grid's Row axis, so they align where the lines put them.
    fn row_baseline_mirror_shift(
        &self,
        item: GridItem,
        metrics: &used_values::RootInputCells,
        content_baselines: formatting_context::DerivedBaselines,
        baseline_set: formatting_context::BaselineSet,
    ) -> CssPixels {
        if self.item_style(item).writing_mode() != self.container_style.writing_mode() {
            return CssPixels::default();
        }
        formatting_context::mirror_shift_of_child_baseline(
            &self.run.pass,
            item.box_,
            metrics,
            content_baselines,
            baseline_set,
            formatting_context::ChildBaselineSource::Own,
        )
    }

    /// The baseline that the contents of `item`, with `metrics`, give it in its row, from its margin-box top edge.
    fn row_baseline_from_contents(
        &self,
        item: GridItem,
        metrics: &used_values::RootInputCells,
        content_baselines: formatting_context::DerivedBaselines,
        baseline_set: formatting_context::BaselineSet,
    ) -> CssPixels {
        if baseline_set == formatting_context::BaselineSet::Last
            && let Some(baseline) = self.scroll_container_last_row_baseline(item, metrics, content_baselines)
        {
            return baseline;
        }
        formatting_context::box_baseline_with_content_baselines(
            &self.run.pass,
            item.box_,
            metrics,
            baseline_set,
            content_baselines,
        ) + self.row_baseline_mirror_shift(item, metrics, content_baselines, baseline_set)
    }

    /// For an item that is a scroll container in a vertical grid, the last baseline of its contents, from its
    /// margin-box top edge, both to align by and to give the container.
    fn scroll_container_last_row_baseline(
        &self,
        item: GridItem,
        metrics: &used_values::RootInputCells,
        content_baselines: formatting_context::DerivedBaselines,
    ) -> Option<CssPixels> {
        let last = content_baselines.last?;
        // INTEROP: In a vertical grid, other engines align a scroll container by the last baseline of its contents,
        //          rather than by its block-end margin edge.
        // FIXME: So would a line-clamp container, by its last line before the clamp point, but its content baselines
        //        don't stop there yet.
        if !self.run.pass.frame.is_transposed()
            || self.item_establishes_orthogonal_flow(item)
            || !self.facts(item.box_).is_scroll_container()
            || block_formatting_context::is_line_clamp_container(&self.facts(item.box_))
        {
            return None;
        }
        let collapsed = metrics.uses_collapsing_borders_model;
        let mirror_shift = if self.line_under_is_block_start()
            && self.item_style(item).writing_mode() == self.container_style.writing_mode()
        {
            content_baselines.last_mirror_shift
        } else {
            CssPixels::default()
        };
        // https://drafts.csswg.org/css-align-3/#baseline-export
        // "if the position of a scroll container's first/last baseline is outside its border edge, that baseline's
        // position is clamped to the border edge."
        let border_box_top = metrics.margin_top - metrics.margin_box_top(collapsed);
        let border_box_bottom = border_box_top + metrics.border_box_block_size(collapsed);
        Some(metrics.margin_box_top(collapsed) + (last + mirror_shift).max(border_box_top).min(border_box_bottom))
    }

    /// Which baseline an item synthesizes in its row where it has none of its own, both to align by and to give the
    /// container.
    fn synthesized_row_baseline(&self) -> formatting_context::SynthesizedBaseline {
        formatting_context::SynthesizedBaseline {
            line_under_is_block_start: self.line_under_is_block_start(),
            central: self.aligns_by_central_baselines(),
        }
    }

    /// The distance from the start of the item's grid area to its first baseline, or from the end of its area to its
    /// last baseline, as the item is laid out in its area.
    fn item_row_baseline(&self, item: GridItem) -> CssPixels {
        let metrics = self.cells_of(item);
        let collapsed = metrics.uses_collapsing_borders_model;
        // NB: The lines of an item whose block flow runs against the grid's are in the reverse order in the grid's
        //     frame, so the baseline set of its group, rather than its own, picks the line that gives its baseline.
        let baseline_set = self.item_row_baseline_set(item);
        let content_baselines =
            self.clamp_scroll_container_content_baselines(item, &metrics, self.laid_out_item(item).content_baselines);
        let has_content_baseline = match baseline_set {
            formatting_context::BaselineSet::First => content_baselines.first.is_some(),
            formatting_context::BaselineSet::Last => content_baselines.last.is_some(),
        };
        let distance_from_margin_box_top = if !self.item_establishes_orthogonal_flow(item) && has_content_baseline {
            self.row_baseline_from_contents(item, &metrics, content_baselines, baseline_set)
        } else {
            self.synthesized_row_baseline().distance_from_margin_box_start(&metrics)
        };
        match baseline_set {
            formatting_context::BaselineSet::First => item.extra_margin_top + distance_from_margin_box_top,
            formatting_context::BaselineSet::Last => {
                metrics.margin_box_block_size(collapsed) + item.extra_margin_bottom - distance_from_margin_box_top
            }
        }
    }

    // https://drafts.csswg.org/css-align-3/#align-by-baseline
    // Given a set of alignment subjects and their baselines that all belong to a single baseline-sharing group, the
    // alignment subjects are baseline-aligned as follows:
    // [...]
    // Position the aligned baseline-sharing group within the alignment container according to its fallback alignment.
    // NB: The fallback alignment is start, so the item with the largest distance from the start of its grid area to its
    //     baseline is placed at the start of its area, and the other items are moved down to line up with it.
    fn place_baseline_aligned_items(
        &self,
        items: Vec<(
            usize,
            formatting_context::PlacedChild,
            FfiCssPixelPoint,
            Option<fragment_tree::RunRootFragment>,
        )>,
    ) {
        if items.is_empty() {
            return;
        }
        // https://drafts.csswg.org/css-align-3/#baseline-sharing-group
        // (For example, grid items with align-self: baseline are baseline-aligning along the grid’s block axis, and
        // therefore participate with other items in their row.)
        // [...] a table cell spanning three rows participates in first-baseline alignment with the table cells in the
        // first row that it spans [...]
        // The shared baseline of the items that start in each row and column, by the index of its track.
        let mut shared_baselines = Vec::<Option<CssPixels>>::new();
        let mut shared_last_baselines = Vec::<Option<CssPixels>>::new();
        let mut shared_column_baselines = Vec::<Option<CssPixels>>::new();
        let share_baseline = |shared_baselines: &mut Vec<Option<CssPixels>>, track: usize, baseline: CssPixels| {
            if shared_baselines.len() <= track {
                shared_baselines.resize(track + 1, None);
            }
            let shared = &mut shared_baselines[track];
            *shared = Some(shared.map_or(baseline, |shared| shared.max(baseline)));
        };
        for &(item_index, _, _, _) in &items {
            let item = self.items[item_index];
            if self.item_participates_in_row_baseline_alignment(item) {
                share_baseline(
                    self.select_baseline_set(item, &mut shared_baselines, &mut shared_last_baselines),
                    self.item_row_baseline_track(item),
                    self.item_row_baseline(item),
                );
            }
            if self.item_participates_in_column_baseline_alignment(item) {
                share_baseline(
                    &mut shared_column_baselines,
                    self.item_column_baseline_group_index(item),
                    self.item_column_baseline(item),
                );
            }
        }
        for (set, baselines) in [
            (formatting_context::BaselineSet::First, &mut shared_baselines),
            (formatting_context::BaselineSet::Last, &mut shared_last_baselines),
        ] {
            for (track, shared) in baselines.iter_mut().enumerate() {
                *shared = (*shared).max(self.row_baseline_shared_across_grids(set, track));
            }
        }
        for &(item_index, _, _, _) in &items {
            let item = self.items[item_index];
            if let Some(shared_with_parent_row) = self.column_baseline_of_parent_grid_rows(item) {
                let shared = &mut shared_column_baselines[self.item_column_baseline_group_index(item)];
                *shared = (*shared).max(Some(shared_with_parent_row));
            }
        }
        for (item_index, placed_item, mut offset, fragment_arrival) in items {
            let item = self.items[item_index];
            if self.item_participates_in_row_baseline_alignment(item) {
                let track = self.item_row_baseline_track(item);
                let shift = match self.item_row_baseline_set(item) {
                    formatting_context::BaselineSet::First => {
                        shared_baselines[track].unwrap() - self.item_row_baseline(item)
                    }
                    // NB: An item aligned by its last baseline moves from the end of its grid area toward its start.
                    formatting_context::BaselineSet::Last => {
                        self.item_row_baseline(item) - shared_last_baselines[track].unwrap()
                    }
                };
                offset.y += shift;
            }
            if self.item_participates_in_column_baseline_alignment(item) {
                let shift = shared_column_baselines[self.item_column_baseline_group_index(item)].unwrap()
                    - self.item_column_baseline(item);
                // NB: An item whose baseline faces the right side of its grid area moves away from that side.
                if self.item_column_baseline_faces_right(item) {
                    offset.x -= shift;
                } else {
                    offset.x += shift;
                }
            }
            self.place_item(item, placed_item, offset, fragment_arrival);
        }
    }

    /// The baseline of `set` that the items in `track` share with the items of other grids that share this grid's rows:
    /// those of its subgrids, and those of its parent grid where it is a subgrid in its rows, as the rows were sized.
    fn row_baseline_shared_across_grids(
        &self,
        set: formatting_context::BaselineSet,
        track: usize,
    ) -> Option<CssPixels> {
        let of_subgrid_items = self.row_baselines_of_subgrid_items.borrow().get(set, track);
        of_subgrid_items.max(self.row_baseline_of_parent_grid(set, track))
    }

    /// The baseline of `set` that the grids above this one share in `track`, where this grid is a subgrid in its rows.
    // FIXME: Share baselines with the parent grid where this grid lanes container is a subgrid in its rows too. Its
    //        items only take their rows when they're placed, after the parent grid sized them, so the parent grid
    //        doesn't shim them, and they don't take its baselines either.
    fn row_baseline_of_parent_grid(&self, set: formatting_context::BaselineSet, track: usize) -> Option<CssPixels> {
        let parent = self.parent_grid()?;
        if self.lanes.is_some()
            || !self.container_is_subgridded(Axis::Row)
            || self.axis_along_parent_axis(Axis::Row) != Axis::Row
            || self.subgrid_axis_runs_against_parent(Axis::Row)
            || parent.frame.is_transposed()
        {
            return None;
        }
        parent.row_baselines.get(set, track)
    }

    /// Whether the columns of this grid lie along the rows of its parent grid in the same direction, as those of a vertical
    /// subgrid in a horizontal grid do, so that the items of both share their baselines there.
    // FIXME: Share the baselines of a vertical grid's columns with its horizontal subgrids too, and those of columns that
    //        run against the rows of the parent grid.
    fn columns_share_baselines_with_parent_rows(&self) -> bool {
        self.lanes.is_none()
            && self
                .parent_grid()
                .is_some_and(|parent| !parent.frame.is_transposed() && !parent.row_tracks_are_reversed)
            && !self.columns_are_reversed
            && self.container_is_subgridded(Axis::Column)
            && self.axis_along_parent_axis(Axis::Row) == Axis::Column
            && !self.subgrid_axis_runs_against_parent(Axis::Column)
            && self.justify_self_aligns_columns_in_frame()
    }

    /// Whether `item` aligns in its column by a first baseline that can lie along a row of the parent grid.
    fn item_can_share_column_baseline_with_parent_row(&self, item: GridItem) -> bool {
        self.item_participates_in_column_baseline_alignment(item)
            && self.item_column_baseline_set(item) == formatting_context::BaselineSet::First
            && !self.item_column_baseline_faces_right(item)
    }

    /// For each item, by its index, the baseline that its baseline-sharing group in the columns shares with the row of the
    /// parent grid there, as the parent grid sizes its rows. Only a group with an item that has a baseline along that row in
    /// its content shares it: one that is in the writing mode of the parent grid. The others synthesize theirs.
    fn column_baselines_shared_with_parent_rows(&self) -> Vec<Option<RowBaselineContribution>> {
        if !self.columns_share_baselines_with_parent_rows() {
            return Vec::new();
        }
        let baselines: Vec<Option<CssPixels>> = self
            .items
            .iter()
            .map(|&item| {
                self.item_can_share_column_baseline_with_parent_row(item)
                    .then(|| self.column_baseline_for_track_sizing(item).max_content)
            })
            .collect();
        let mut shared_by_group: HashMap<usize, (CssPixels, bool)> = HashMap::new();
        for (&item, baseline) in self.items.iter().zip(&baselines) {
            let Some(baseline) = *baseline else {
                continue;
            };
            let (shared, has_content_baseline) = shared_by_group
                .entry(self.item_column_baseline_group_index(item))
                .or_insert((baseline, false));
            *shared = (*shared).max(baseline);
            *has_content_baseline = *has_content_baseline
                || self
                    .measured_column_baseline_from_left_for_track_sizing(
                        item,
                        self.max_content_contribution(item, Axis::Column),
                    )
                    .is_some();
        }
        self.items
            .iter()
            .zip(baselines)
            .map(|(&item, baseline)| {
                baseline?;
                let &(shared, has_content_baseline) =
                    shared_by_group.get(&self.item_column_baseline_group_index(item))?;
                has_content_baseline.then(|| RowBaselineContribution {
                    set: formatting_context::BaselineSet::First,
                    baseline: shared,
                    takes_shim: self.item_contributes_to_track_sizing(item, Axis::Column),
                    is_in_subgrid: true,
                })
            })
            .collect()
    }

    /// The baseline that the parent grid shares in the row that the column of `item` lies along, if the item has a baseline
    /// in its content that it shares there.
    fn column_baseline_of_parent_grid_rows(&self, item: GridItem) -> Option<CssPixels> {
        if !self.columns_share_baselines_with_parent_rows()
            || !self.item_can_share_column_baseline_with_parent_row(item)
        {
            return None;
        }
        self.laid_out_item(item).orthogonal_flow_baselines?.first?;
        let column = usize::try_from(item.column).ok()?;
        self.parent_grid()?
            .row_baselines
            .get(formatting_context::BaselineSet::First, column)
    }

    /// The baselines a subgrid at `placement` shares in each of the rows it spans: those this grid shared when it
    /// sized them, and where this grid is itself a subgrid in its rows, those that the grids above it share, as it
    /// never sizes those rows.
    fn row_baselines_shared_with_subgrid_at(&self, placement: GridItemPlacement) -> SharedRowBaselines {
        let Ok(first_row) = usize::try_from(placement.row) else {
            return SharedRowBaselines::default();
        };
        let shared = self.row_baselines_for_subgrids.borrow();
        let baselines = |set| {
            (first_row..first_row + placement.row_span)
                .map(|track| shared.get(set, track).max(self.row_baseline_of_parent_grid(set, track)))
                .collect()
        };
        SharedRowBaselines {
            first: baselines(formatting_context::BaselineSet::First),
            last: baselines(formatting_context::BaselineSet::Last),
        }
    }

    /// The shared baselines of the baseline set `item` aligns by in its row.
    fn select_baseline_set<'a>(
        &self,
        item: GridItem,
        first: &'a mut Vec<Option<CssPixels>>,
        last: &'a mut Vec<Option<CssPixels>>,
    ) -> &'a mut Vec<Option<CssPixels>> {
        match self.item_row_baseline_set(item) {
            formatting_context::BaselineSet::First => first,
            formatting_context::BaselineSet::Last => last,
        }
    }

    fn place_item(
        &self,
        item: GridItem,
        mut placed_item: formatting_context::PlacedChild,
        offset: FfiCssPixelPoint,
        fragment_arrival: Option<fragment_tree::RunRootFragment>,
    ) {
        // NB: The item is laid out with the space that aligns it in its margins, but its fragment shows its used
        //     margins, as the offset places its content box.
        let [column, row] = self.collected_item(item).alignment.get();
        let cells = &mut placed_item.geometry.cells;
        cells.margin_left -= column.start;
        cells.margin_right -= column.end;
        cells.margin_top -= row.start;
        cells.margin_bottom -= row.end;
        formatting_context::place_child(&self.run, item.box_, placed_item, offset, None, fragment_arrival);
        let laid_out = &self.collected_item(item).laid_out;
        let mut laid_out_item = laid_out.get().expect("a grid item is laid out before it is placed");
        laid_out_item.content_offset = Some(offset);
        laid_out.set(Some(laid_out_item));
    }

    #[track_caller]
    fn laid_out_item(&self, item: GridItem) -> LaidOutGridItem {
        self.collected_item(item)
            .laid_out
            .get()
            .expect("a grid item is laid out before its baselines are read")
    }

    /// Whether the baseline of `baseline_set` that `item` gives the container is the last baseline of its contents, as
    /// a scroll container, with its mirror shift applied already.
    fn exports_scroll_container_last_baseline(
        &self,
        item: GridItem,
        baseline_set: formatting_context::BaselineSet,
        source: formatting_context::ChildBaselineSource,
    ) -> bool {
        baseline_set == formatting_context::BaselineSet::Last
            && source != formatting_context::ChildBaselineSource::Synthesized
            && self
                .scroll_container_last_row_baseline(
                    item,
                    &self.cells_of(item),
                    self.laid_out_item(item).content_baselines,
                )
                .is_some()
    }

    /// The baseline of `item`, once the grid placed it, relative to the grid container's margin edge.
    fn baseline_of_placed_item(
        &self,
        item: GridItem,
        baseline_set: formatting_context::BaselineSet,
        source: formatting_context::ChildBaselineSource,
    ) -> Option<CssPixels> {
        let laid_out_item = self.laid_out_item(item);
        let metrics = self.cells_of(item);
        if self.exports_scroll_container_last_baseline(item, baseline_set, source)
            && let Some(baseline) =
                self.scroll_container_last_row_baseline(item, &metrics, laid_out_item.content_baselines)
        {
            return Some(
                laid_out_item.content_offset.unwrap_or_default().y
                    - metrics.margin_box_top(metrics.uses_collapsing_borders_model)
                    + baseline,
            );
        }
        formatting_context::baseline_of_laid_out_child_for_purpose(
            &self.run.pass,
            formatting_context::LaidOutChild {
                node: item.box_,
                metrics: &metrics,
                // NB: A scroll container gives the baselines it aligns by, which are clamped to its border edge.
                content_baselines: self.clamp_scroll_container_content_baselines(
                    item,
                    &metrics,
                    laid_out_item.content_baselines,
                ),
                content_offset: laid_out_item.content_offset.unwrap_or_default(),
            },
            baseline_set,
            source,
            formatting_context::BaselinePurpose::Container,
            self.synthesized_row_baseline(),
        )
    }

    /// The block size of the margin boxes of the container's in-flow children, once its items are placed. A run of
    /// collapsible white space is no item and renders nothing.
    fn margin_box_block_extent_of_placed_in_flow_items(&self) -> Option<CssPixels> {
        let mut block_start = CssPixels::default();
        let mut block_end = CssPixels::default();
        for collected in &self.collected_items {
            let metrics = collected.cells.get();
            let content_block_offset = collected.laid_out.get()?.content_offset?.y;
            let collapsed = metrics.uses_collapsing_borders_model();
            block_start = block_start.min(content_block_offset - metrics.margin_box_top(collapsed));
            block_end = block_end
                .max(content_block_offset + metrics.content_block_size() + metrics.margin_box_bottom(collapsed));
        }
        Some(block_end - block_start)
    }

    /// For a container with a preferred aspect ratio, the block size of the margin boxes of its in-flow children.
    // https://drafts.csswg.org/css-grid-2/#grid-baselines
    fn baseline_of_items(&self, baseline_set: formatting_context::BaselineSet) -> Option<CssPixels> {
        if let Some(lanes) = self.lanes
            && !lanes.stacking_axis().is_column()
        {
            return self
                .grid_lanes_baseline_item(lanes, baseline_set)
                .map(|(baseline, _, _)| baseline);
        }
        let (item, item_baseline_set, source) = self.baseline_item(baseline_set)?;
        self.baseline_of_placed_item(item, item_baseline_set, source)
    }

    /// The mirror shift of the baseline of `baseline_set` the items give the container, see
    /// formatting_context::DerivedBaselines.
    fn mirror_shift_of_items_baseline(&self, baseline_set: formatting_context::BaselineSet) -> CssPixels {
        let baseline_item = match self.lanes {
            Some(lanes) if !lanes.stacking_axis().is_column() => self
                .grid_lanes_baseline_item(lanes, baseline_set)
                .map(|(_, item, source)| (item, baseline_set, source)),
            _ => self.baseline_item(baseline_set),
        };
        baseline_item.map_or_else(CssPixels::default, |(item, baseline_set, source)| {
            // NB: The last baseline of a scroll container's contents is exported where mirroring puts it already.
            if self.exports_scroll_container_last_baseline(item, baseline_set, source) {
                return CssPixels::default();
            }
            let metrics = self.cells_of(item);
            formatting_context::mirror_shift_of_child_baseline(
                &self.run.pass,
                item.box_,
                &metrics,
                self.clamp_scroll_container_content_baselines(
                    item,
                    &metrics,
                    self.laid_out_item(item).content_baselines,
                ),
                baseline_set,
                source,
            )
        })
    }

    /// The item whose baseline gives the container its baseline of `baseline_set`, with the baseline set of the item
    /// that gives it and where that baseline comes from.
    fn baseline_item(
        &self,
        baseline_set: formatting_context::BaselineSet,
    ) -> Option<(
        GridItem,
        formatting_context::BaselineSet,
        formatting_context::ChildBaselineSource,
    )> {
        let row_major_order = |item: &&GridItem| (item.row, item.column);
        // 1. If any of the grid items whose areas intersect the grid container's first row/column participate in
        //    baseline alignment in that axis, the grid container's baseline set is generated from the shared alignment
        //    baseline of those grid items.
        // INTEROP: Like other browsers, the last baseline comes from the items in the last row in the same way. The
        //          group of the items that align by the same baseline set as the container's baseline is preferred,
        //          and the group of the other set is used where there is none.
        let row = match baseline_set {
            formatting_context::BaselineSet::First => Some(0),
            formatting_context::BaselineSet::Last => self
                .items
                .iter()
                .map(|item| item.row.max(0) as usize + item.span(Axis::Row).max(1) - 1)
                .max(),
        };
        let group_item = |group: formatting_context::BaselineSet| {
            self.items
                .iter()
                .filter(|item| {
                    Some(self.item_row_baseline_track(**item)) == row
                        && self.item_participates_in_row_baseline_alignment(**item)
                        && self.item_row_baseline_set(**item) == group
                })
                .min_by_key(row_major_order)
        };
        let other_set = match baseline_set {
            formatting_context::BaselineSet::First => formatting_context::BaselineSet::Last,
            formatting_context::BaselineSet::Last => formatting_context::BaselineSet::First,
        };
        let participating = group_item(baseline_set)
            .or_else(|| group_item(other_set))
            .map(|item| (item, self.item_row_baseline_set(*item)));
        // 2. Otherwise, if the grid container has at least one grid item, the grid container's first (last) baseline
        //    set is generated from the alignment baseline of the first (last) grid item in row-major grid order
        //    (according to the writing mode of the grid container). If the grid item has no alignment baseline in the
        //    grid's inline axis, then one is first synthesized from its border edges.
        let is_participating = participating.is_some();
        let (item, item_baseline_set) = participating.or_else(|| {
            match baseline_set {
                formatting_context::BaselineSet::First => self.items.iter().min_by_key(row_major_order),
                formatting_context::BaselineSet::Last => self.items.iter().max_by_key(row_major_order),
            }
            .map(|item| (item, baseline_set))
        })?;
        // NB: An item in another writing mode has no baseline in the grid's inline axis, unless only its block flow
        //     runs the other way. An item that aligns by its baseline gives the container the baseline it aligned by.
        let source = if self.item_style(*item).writing_mode() != self.container_style.writing_mode()
            && (!is_participating || self.item_establishes_orthogonal_flow(*item))
        {
            formatting_context::ChildBaselineSource::Synthesized
        } else {
            formatting_context::ChildBaselineSource::OwnOrSynthesized
        };
        Some((*item, item_baseline_set, source))
    }

    fn used_track_list_data(&self, axis: Axis, subgrid: bool) -> OwnedUsedGridTrackList {
        // https://drafts.csswg.org/css-grid-2/#resolved-track-list-subgrid
        // When an element generates a grid container box that is a subgrid, the resolved value of the
        // grid-template-rows and grid-template-columns properties represents the used number of columns,
        // serialized as the subgrid keyword followed by a list representing each of its lines as a line
        // name set of all the line's names explicitly defined on the subgrid, without using repeat().
        let lines = self.axis_lines(axis);
        let mut names = Vec::with_capacity(lines.len());
        for line in lines {
            names.push(
                line.iter()
                    .filter(|name| !name.implicit && (!subgrid || !name.adopted_from_parent))
                    .map(|name| name.raw)
                    .collect::<Vec<_>>(),
            );
        }
        let track_sizes = if subgrid {
            Vec::new()
        } else {
            self.axis_tracks(axis).iter().map(|track| track.base_size).collect()
        };
        OwnedUsedGridTrackList {
            is_subgrid: subgrid,
            lines: names,
            track_sizes,
        }
    }

    fn used_tracks(&self, grid_style: &GridValues) -> OwnedUsedGridTracks {
        // getComputedStyle() needs to return the resolved values of grid-template-columns and grid-template-rows
        // so they need to be saved in the state, and then assigned to paintables by the Rust commit walk.
        let start = |axis: Axis| self.axis_track_origin(axis);
        let column_axis = self.select_grid_axis(Axis::Column, Axis::Column, Axis::Row);
        OwnedUsedGridTracks {
            columns: self.used_track_list_data(column_axis, self.is_subgridded(column_axis, grid_style)),
            rows: self.used_track_list_data(
                column_axis.opposite(),
                self.is_subgridded(column_axis.opposite(), grid_style),
            ),
            // NB: The columns run along the vertical axis of the frame if the grid is orthogonal to it.
            grid_area: CssPixelRect::new(
                self.physical_offset(column_axis, start(column_axis), self.track_sum(column_axis)),
                self.physical_offset(
                    column_axis.opposite(),
                    start(column_axis.opposite()),
                    self.track_sum(column_axis.opposite()),
                ),
                self.track_sum(column_axis),
                self.track_sum(column_axis.opposite()),
            ),
            frame: self.run.pass.frame,
            gaps: self.lanes.is_none().then(|| self.gap_geometry()),
        }
    }

    fn gap_geometry(&self) -> GridGapGeometry {
        let axis = |axis: Axis| {
            let mut interleaved_offsets = self.axis_track_offsets(axis).aligned_offset_after_interleaved_entries;
            // NB: A subgridded axis has its parent's tracks and gutters. Its gaps and edges are where the extra margins
            //     of its items at them put them: its own gutters around the parent's, and its content edges.
            if let Some((start, end)) = self.subgrid_edge_extra_margins(axis) {
                let last = interleaved_offsets.len() - 1;
                interleaved_offsets[0] += start;
                interleaved_offsets[last] -= end;
            }
            let gap_extra_margin = self.subgrid_gap_extra_margin(axis);
            for gutter in 0..self.axis_tracks(axis).len().saturating_sub(1) {
                interleaved_offsets[gutter * 2 + 1] -= gap_extra_margin;
                interleaved_offsets[gutter * 2 + 2] += gap_extra_margin;
            }
            GridGapAxis {
                interleaved_offsets,
                collapsed_gutters: collapsed_gutters(self.axis_tracks(axis)),
                collapsed_tracks: self.axis_tracks(axis).iter().map(|track| track.is_collapsed).collect(),
                mirrored_in: self
                    .tracks_are_reversed(axis)
                    .then(|| self.grid_container_alignment_size(axis)),
            }
        };
        let track_range = |item: GridItem, axis: Axis| {
            let start = item.position(axis).max(0) as usize;
            start..start + item.span(axis)
        };
        GridGapGeometry {
            frame: self.run.pass.frame,
            frame_horizontal: axis(Axis::Column),
            frame_vertical: axis(Axis::Row),
            axes_are_transposed: self.grid_axes_are_transposed,
            items: self
                .items
                .iter()
                .map(|&item| GridGapItemArea {
                    frame_horizontal: track_range(item, Axis::Column),
                    frame_vertical: track_range(item, Axis::Row),
                })
                .collect(),
        }
    }

    fn layout_data_for_devtools(&self, grid_style: &GridValues) -> GridLayoutData {
        let serialize = |axis: Axis| {
            let tracks = self.axis_tracks(axis);
            let gaps = self.axis_gaps(axis);
            let lines = self.axis_lines(axis);
            let explicit_start = axis.select(self.explicit_column_start, self.explicit_row_start);
            let explicit_count = self.explicit_line_count(axis);
            let mut start = self.axis_track_origin(axis);
            let mut name_storage = Vec::with_capacity(lines.len());
            for line in lines {
                name_storage.push(
                    line.iter()
                        .map(|name| crate::css::serialize::fly_string_raw_to_string(name.raw))
                        .collect::<Vec<_>>(),
                );
            }
            let mut serialized_lines = Vec::with_capacity(lines.len());
            let mut serialized_tracks = Vec::with_capacity(tracks.len());
            for (index, names) in name_storage.into_iter().enumerate().take(lines.len()) {
                let breadth = index
                    .checked_sub(1)
                    .and_then(|gap| gaps.get(gap))
                    .map_or(CssPixels::default(), |gap| gap.base_size);
                serialized_lines.push(GridLayoutLine {
                    names,
                    start,
                    breadth,
                    type_: if index < explicit_start || index >= explicit_start + explicit_count {
                        GridTrackType::Implicit
                    } else {
                        GridTrackType::Explicit
                    },
                    number: if index < explicit_start {
                        0
                    } else {
                        (index - explicit_start + 1) as u32
                    },
                    negative_number: if index >= explicit_start + explicit_count {
                        0
                    } else {
                        -((explicit_start + explicit_count - index) as i32)
                    },
                });
                if let Some(track) = tracks.get(index) {
                    serialized_tracks.push(GridLayoutTrack {
                        start: start + breadth,
                        breadth: track.base_size,
                        type_: if index < explicit_start || index >= explicit_start + explicit_count.saturating_sub(1) {
                            GridTrackType::Implicit
                        } else {
                            GridTrackType::Explicit
                        },
                        state: if track.is_auto_repeat {
                            if track.is_auto_fit && track.is_collapsed {
                                GridTrackState::Removed
                            } else {
                                GridTrackState::Repeat
                            }
                        } else {
                            GridTrackState::Static
                        },
                    });
                    start += breadth + track.base_size;
                }
            }
            GridLayoutDimension {
                lines: serialized_lines,
                tracks: serialized_tracks,
            }
        };
        let column_axis = self.select_grid_axis(Axis::Column, Axis::Column, Axis::Row);
        let columns = serialize(column_axis);
        let rows = serialize(column_axis.opposite());
        let name_raws = grid_style.names.raws();
        let areas = grid_style
            .areas
            .as_slice()
            .iter()
            .map(|area| GridLayoutArea {
                name: crate::css::serialize::fly_string_raw_to_string(name_raws[area.name_index as usize]),
                type_: GridTrackType::Explicit,
                row_start: area.row_start as u32 + 1,
                row_end: area.row_end as u32 + 1,
                column_start: area.column_start as u32 + 1,
                column_end: area.column_end as u32 + 1,
            })
            .collect::<Vec<_>>();
        let fragment = GridLayoutFragment { areas, columns, rows };
        let style = self.container_style;
        GridLayoutData {
            direction: style.direction(),
            writing_mode: style.writing_mode(),
            is_subgrid: self.is_subgridded(Axis::Column, grid_style) || self.is_subgridded(Axis::Row, grid_style),
            fragments: vec![fragment],
        }
    }

    pub(crate) fn content_inline_size(
        &mut self,
        input: LayoutInput,
        maximum_inline_size_resolved_by_caller: Option<CssPixels>,
    ) -> CssPixels {
        // https://drafts.csswg.org/css-contain-2/#containment-size
        // The intrinsic sizes of the size containment box are determined as if the element had no content.
        // NB: For a grid, that is the size of its explicit tracks and gutters, sized with no items in them.
        let facts = self.facts(self.run.box_);
        self.ignores_items = facts.node_has_size_containment() || facts.node_has_inline_size_containment();
        self.reset_for_run(input);
        self.maximum_inline_size_resolved_by_caller = maximum_inline_size_resolved_by_caller;
        let grid_style = self.grid_style(self.run.box_);
        self.cache_subgrid_axes(grid_style);
        let (columns, rows) = self.initialize_lines(grid_style);
        self.place_items();
        self.initialize_tracks(grid_style, &columns, &rows);
        if let Some(lanes) = self.lanes {
            self.run_grid_lanes_track_sizing_and_placement(lanes);
            return self.track_sum(Axis::Column);
        }
        self.resolve_item_metrics(Axis::Column);
        self.run_track_sizing(Axis::Column);
        if !self.items_with_column_contributions_depending_on_row_sizes().is_empty() {
            self.resolve_percentage_inline_edges();
            self.resolve_item_sizes(Axis::Column);
            self.resolve_item_metrics(Axis::Row);
            self.run_track_sizing(Axis::Row);
            self.resolve_item_sizes(Axis::Row);
            self.re_resolve_columns_with_row_sizes();
        }
        // An intrinsic size is the tracks and the gutters as they were sized, without the space that content alignment
        // would distribute among them.
        self.track_sum(Axis::Column)
    }

    /// Places the items and sizes the columns, then the rows.
    fn place_items_and_size_tracks(&mut self, input: LayoutInput, will_lay_out_items: bool) -> &'pass GridValues {
        self.reset_for_run(input);
        let grid_style = self.grid_style(self.run.box_);
        self.cache_subgrid_axes(grid_style);
        // NOTE: We store explicit grid sizes to later use in determining the position of items with negative index.
        let (columns, rows) = self.initialize_lines(grid_style);
        self.place_items();
        // NB: Gap tracks must be initialized after collapsing auto-fit tracks, since gutters next to collapsed tracks
        //     collapse as well.
        self.initialize_tracks(grid_style, &columns, &rows);
        let mut items = std::mem::take(&mut self.items);
        for item in &mut items {
            self.apply_subgrid_edge_extra_margins(item, Axis::Column);
            self.apply_subgrid_edge_extra_margins(item, Axis::Row);
        }
        self.items = items;

        if let Some(lanes) = self.lanes {
            self.run_grid_lanes_track_sizing_and_placement(lanes);
            return grid_style;
        }
        self.resolve_item_metrics(Axis::Column);
        self.run_track_sizing(Axis::Column);
        self.resolve_percentage_inline_edges();
        self.resolve_item_sizes(Axis::Column);

        self.distribute_column_space_for_row_sizing();

        self.resolve_item_metrics(Axis::Row);
        if will_lay_out_items {
            self.offer_runs_of_items_measured_in_their_rows(RowMeasurementsAhead::RowTrackSizingAndItemBlockSizes);
        }
        self.run_track_sizing(Axis::Row);
        // A caller measuring the grid only needs the sizes of the tracks. Resolve the sizes
        // that depend on the row heights when we're going to lay out the items in those rows.
        if will_lay_out_items {
            self.resolve_item_sizes(Axis::Row);
        }
        grid_style
    }

    /// The block size of the grid's content, from its tracks sized at an indefinite available block size, without
    /// laying out its items.
    // https://drafts.csswg.org/css-sizing-3/#max-content-block-size
    // The box's “ideal” size in the block axis. Usually the block size of the content after layout.
    // NB: So the rows are sized at an indefinite block size, not under a min-content or max-content constraint. Under
    //     such a constraint, a `0fr` row would take its items' limited min-content contributions and grow.
    // INTEROP: Chrome, Firefox and WebKit measure a grid container's min-content block size this way too.
    pub(crate) fn measure_content_block_size(
        &mut self,
        inline_size: AvailableSize,
        constraints: ContainingBlockConstraints,
    ) -> CssPixels {
        let mut input = LayoutInput::new(
            AvailableSpace {
                inline_size,
                block_size: AvailableSize::Indefinite,
            },
            constraints,
            ParticipationInParentFormattingContext::Item,
        );
        input.sizing.content_block_size_measurement = Some(geometry::ContentBlockSizeMeasurement::SizeOnly);
        self.place_items_and_size_tracks(input, false);
        self.track_sum(Axis::Row)
    }

    /// The block size of the contents of a grid with size containment, which is that of its rows sized as if it had no
    /// items, unless it has an explicit intrinsic block size.
    // https://drafts.csswg.org/css-contain-2/#containment-size
    fn size_contained_content_block_size(&mut self, input: &LayoutInput) -> Option<CssPixels> {
        let facts = self.facts(self.run.box_);
        if !facts.node_has_size_containment() || facts.explicit_intrinsic_inner_height().is_some() {
            return None;
        }
        self.ignores_items = true;
        self.place_items_and_size_tracks(input.clone(), false);
        self.ignores_items = false;
        Some(self.track_sum(Axis::Row))
    }

    fn run(&mut self, run: &FormattingContextRun<'pass>, input: LayoutInput) {
        self.ignores_items = false;
        let available = input.available_space;
        let size_contained_block_size = self.size_contained_content_block_size(&input);
        let measure_only =
            input.sizing.content_block_size_measurement == Some(geometry::ContentBlockSizeMeasurement::SizeOnly);
        let grid_style = self.place_items_and_size_tracks(input, !measure_only);

        self.automatic_content_block_size = size_contained_block_size.unwrap_or_else(|| self.track_sum(Axis::Row));
        // The automatic block size is the size of the tracks before alignment and distribution.
        if measure_only {
            return;
        }
        self.row_alignment_container_size = self.automatic_content_block_size;
        self.use_row_alignment_container_size = false;
        let intrinsic_block_size = self.automatic_content_block_size;
        if available.block_size == AvailableSize::Indefinite {
            let resolved_block_size = self.used_container_block_size_for_second_row_layout();
            // NB: The rows of a grid lanes container are run again only when they are its grid axis, since the
            //     placement of its items in a stacking axis does not depend on the block sizes of the items.
            if !self.is_grid_lanes_stacking_axis(Axis::Row) {
                self.rerun_rows_with_container_block_size(resolved_block_size);
            }
            // INTEROP: Like Chrome and WebKit, a quirks-mode body aligns its rows in the block size with which it fills
            //          the html element, though like Firefox and WebKit, it sizes them without it. A block size its
            //          parent assigned it stays as it is.
            self.row_alignment_container_size = if self.own_block_size_is_being_measured() {
                resolved_block_size
            } else {
                self.sizing().block_size_grown_to_fill_html_element(
                    sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
                    self.container_available_space(),
                    self.layout_input.as_ref().unwrap().containing_block_constraints,
                    resolved_block_size,
                )
            };
            self.use_row_alignment_container_size = true;
            self.automatic_content_block_size = intrinsic_block_size;
        } else if let AvailableSize::Definite(block_size) = available.block_size
            && self.sizing().should_treat_block_size_as_auto(
                sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.container_cells, self.run.pass.frame),
                available,
                self.layout_input.as_ref().unwrap().containing_block_constraints,
            )
        {
            self.row_alignment_container_size = block_size;
            self.use_row_alignment_container_size = true;
        }
        if self.lanes.is_none() {
            self.re_resolve_columns_with_row_sizes();
        }
        let columns_were_distributed = self.resolve_track_spacing(Axis::Column);
        let rows_were_distributed = self.resolve_track_spacing(Axis::Row);

        // https://drafts.csswg.org/css-align-3/#distribution-grid
        // The grid tracks in the appropriate axis, with any spacing inserted between tracks added to the relevant
        // gutters, and treating collapsed gutters as a single opportunity for space insertion.
        // NB: Distributed space widens the grid areas of items that span gutters, so size and align those items again
        //     within their final grid areas.
        if columns_were_distributed {
            self.resolve_metrics_of_items_where(Axis::Column, |item| item.column_span > 1);
            self.resolve_sizes_of_items_where(Axis::Column, |item| item.column_span > 1);
        }
        if rows_were_distributed {
            self.resolve_metrics_of_items_where(Axis::Row, |item| item.row_span > 1);
            self.resolve_sizes_of_items_where(Axis::Row, |item| item.row_span > 1);
        }

        self.layout_items(run);
        if self.run.fragments.is_some() {
            self.root_payload.used_tracks = Some(std::sync::Arc::new(self.used_tracks(grid_style)));
        }
        if self.run.collects_devtools_layout_data() {
            self.root_payload.layout_data = Some(std::sync::Arc::new(self.layout_data_for_devtools(grid_style)));
        }
    }

    fn derived_baselines_of_root_box(&self) -> DerivedBaselines {
        self.derived_baselines_of_root_box
    }

    fn automatic_content_block_size(&self) -> CssPixels {
        self.automatic_content_block_size
    }

    fn parent_did_dimension(&self, root_after_epilogue: used_values::RootInputCells) {
        // NB: The static positions and containing blocks of the abspos children use the container as the run sized it.
        self.container_cells.set(root_after_epilogue);
        // https://drafts.csswg.org/css-grid-2/#static-position
        // The static position of an absolutely-positioned child of a grid container is determined as if it were the
        // sole grid item in a grid area whose edges coincide with the content edges of the grid container.
        // NOTE: Note that this position is affected by the values of 'justify-self' and 'align-self' on the child,
        //       and that, as in most other layout models, the absolutely-positioned child has no effect on the size of
        //       the containing block or layout of its contents.
        let static_position_alignment = |child: Node, axis: Axis| {
            let alignment = self.abspos_item_alignment_of(child, axis);
            match alignment.position {
                SelfPosition::Edge(edge) => edge,
                _ => alignment.container_start,
            }
        };
        // NB: A safe alignment falls back to the start of the grid area where the child overflows it.
        let static_position_safe_fallback = |child: Node, axis: Axis| {
            let alignment = self.abspos_item_alignment_of(child, axis);
            (alignment.safety == OverflowSafety::Safe).then_some(alignment.container_start)
        };
        let (horizontal_axis, vertical_axis) = if self.grid_axes_are_transposed {
            (Axis::Row, Axis::Column)
        } else {
            (Axis::Column, Axis::Row)
        };
        for child in self.run.pass.children(self.run.box_) {
            if self.facts(child).is_absolutely_positioned() {
                let rect = abspos_inputs::StaticPositionRect {
                    rect: geometry::LogicalRect {
                        offset: Default::default(),
                        size: geometry::LogicalSize {
                            inline_size: self.container_cells.content_inline_size(),
                            block_size: self.container_cells.content_block_size(),
                        },
                    },
                    inline_alignment: static_position_alignment(child, horizontal_axis),
                    block_alignment: static_position_alignment(child, vertical_axis),
                    alignment_derives_from_own_computed_values: true,
                    inline_safe_fallback: static_position_safe_fallback(child, horizontal_axis),
                    block_safe_fallback: static_position_safe_fallback(child, vertical_axis),
                };
                // The grid area supplies both the containing block and the
                // static position for the grid's own abspos children.
                let containing_block_info = node_facts::has_flag(
                    self.run.pass.node_data(self.run.box_),
                    node_facts::containing_block_establishment_flag(self.facts(child).is_fixed_position()),
                )
                .then(|| self.abspos_containing_block_info(child));
                formatting_context::register_contained_abspos_child(
                    &self.run.pass,
                    self.run.fragments,
                    self.run.box_,
                    child,
                    rect,
                    containing_block_info,
                );
            }
        }
        if let Some(fragments) = self.run.fragments {
            for child in fragments.pending_abspos_children_awaiting_containing_block_info(self.run.box_) {
                // Deeper descendants inside grid items still get the grid area
                // as their containing block, but their static position comes
                // from their in-flow ancestor, so axis modes fall back to
                // their own insets.
                let mut info = self.abspos_containing_block_info(child);
                // Registration-time axis modes read raw style: anchor()
                // insets resolve later in layout_pending_child, and an
                // anchor-bearing inset is never auto either way.
                let placed_by_own_insets =
                    abspos_inputs::AbsposContainingBlockInfo::of_own_insets(info.rect, self.style(child));
                info.inline_placement.mode = placed_by_own_insets.inline_placement.mode;
                info.block_placement.mode = placed_by_own_insets.block_placement.mode;
                fragments.register_abspos_containing_block_info(child, info);
            }
        }
    }

    fn abspos_item_alignment_of(&self, node: Node, axis: Axis) -> SelfAlignment {
        let style = self.style(node);
        let alignment = self.item_alignment_of(node, axis);
        let is_last_baseline = self.select_grid_axis(
            axis,
            SelfKeyword::justify_self_is_last_baseline(*style, Some(*self.container_style)),
            SelfKeyword::align_self_is_last_baseline(*style, Some(*self.container_style)),
        );
        if is_last_baseline {
            return alignment.with_last_baseline_fallback();
        }
        // INTEROP: The fallback alignment of first baseline is safe self-start. Like that of last baseline, other engines
        //          don't make it safe, so the box stays at the start of its grid area where it overflows that.
        let (keyword, _) = self.select_grid_axis(
            axis,
            SelfKeyword::justify_self_of(*style, Some(*self.container_style)),
            SelfKeyword::align_self_of(*style, Some(*self.container_style)),
        );
        if keyword == SelfKeyword::Baseline {
            return SelfAlignment {
                safety: OverflowSafety::Default,
                ..alignment
            };
        }
        alignment
    }

    /// The placement of an absolutely positioned item in its grid area. Normal and stretch alignment do not stretch
    /// such an item, so they align it to the start of its area, as for an unstretched in-flow item.
    fn abspos_item_placement(&self, node: Node, axis: Axis) -> abspos_inputs::AxisPlacement {
        abspos_inputs::AxisPlacement {
            mode: abspos_inputs::AbsposAxisMode::InsetFromRect,
            alignment: Some(AbsposAxisAlignment::Grid(self.abspos_item_alignment_of(node, axis))),
        }
    }

    // https://www.w3.org/TR/css-grid-2/#abspos-items
    pub(crate) fn abspos_containing_block_info(&self, node: Node) -> abspos_inputs::AbsposContainingBlockInfo {
        let grid_style = self.grid_style(node);
        let name_raws = grid_style.names.raws();
        let columns = (grid_style.column_start, grid_style.column_end);
        let rows = (grid_style.row_start, grid_style.row_end);
        let (row_start, row_end) = self.select_grid_axis(Axis::Row, columns, rows);
        let (column_start, column_end) = self.select_grid_axis(Axis::Column, columns, rows);
        let (block_offset, block_size) = self.absolute_axis_grid_area(Axis::Row, row_start, row_end, name_raws);
        let (inline_offset, inline_size) =
            self.absolute_axis_grid_area(Axis::Column, column_start, column_end, name_raws);
        // NB: The original containing block is the one auto lines on both sides give: the padding box of the grid
        //     container.
        let (original_block_offset, original_block_size) = self.axis_grid_area(Axis::Row, None);
        let (original_inline_offset, original_inline_size) = self.axis_grid_area(Axis::Column, None);
        abspos_inputs::AbsposContainingBlockInfo {
            rect: geometry::LogicalRect {
                offset: geometry::LogicalOffset {
                    inline_offset: self.physical_offset(Axis::Column, inline_offset, inline_size),
                    block_offset: self.physical_offset(Axis::Row, block_offset, block_size),
                },
                size: geometry::LogicalSize {
                    inline_size,
                    block_size,
                },
            },
            inline_placement: self.abspos_item_placement(node, Axis::Column),
            block_placement: self.abspos_item_placement(node, Axis::Row),
            position_area_original_rect: None,
            grid_area_original_rect: Some(geometry::LogicalRect {
                offset: geometry::LogicalOffset {
                    inline_offset: self.physical_offset(Axis::Column, original_inline_offset, original_inline_size),
                    block_offset: self.physical_offset(Axis::Row, original_block_offset, original_block_size),
                },
                size: geometry::LogicalSize {
                    inline_size: original_inline_size,
                    block_size: original_block_size,
                },
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceDistributionPhase {
    Minimum,
    MinContent,
    MaxContent,
}

/// The distance from the start of an item's grid area to its baseline, as the item is laid out at the size of its
/// min-content and max-content contributions.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ColumnBaseline {
    min_content: CssPixels,
    max_content: CssPixels,
}

impl ColumnBaseline {
    fn uniform(baseline: CssPixels) -> Self {
        Self {
            min_content: baseline,
            max_content: baseline,
        }
    }
}

/// The shims an item's contributions take: its minimum and min-content contributions the first, and its max-content
/// contribution the second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BaselineShims {
    min_content: CssPixels,
    max_content: CssPixels,
}

impl BaselineShims {
    fn uniform(shim: CssPixels) -> Self {
        Self {
            min_content: shim,
            max_content: shim,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ItemContribution {
    /// Range in the axis's interleaved track-and-gap array, excluding the trailing gap.
    pub(crate) spanned_tracks: Range<usize>,
    pub(crate) span: usize,
    pub(crate) minimum: CssPixels,
    pub(crate) min_content: CssPixels,
    pub(crate) limited_min_content: CssPixels,
    pub(crate) max_content: CssPixels,
    pub(crate) limited_max_content: CssPixels,
    /// How the minimum contribution is clamped, where it's an automatic minimum size clamped to fixed tracks.
    pub(crate) automatic_minimum_clamp: Option<AutomaticMinimumClamp>,
    /// The baseline of an item that baseline-aligns in its row, while rows are sized.
    pub(crate) row_baseline: Option<RowBaselineContribution>,
}

/// The baseline of an item that baseline-aligns in its row, which every item contributing to the same grid's rows shares
/// with the others in its baseline-sharing group, those of its subgrids included.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowBaselineContribution {
    set: formatting_context::BaselineSet,
    /// The distance from the start of the item's grid area to its first baseline, or from the end of its area to its
    /// last baseline.
    baseline: CssPixels,
    /// Whether the item contributes to track sizing, and so takes a shim. One that doesn't still shares its baseline.
    takes_shim: bool,
    /// Whether the item is one of a subgrid's, rather than of the grid sizing the rows.
    is_in_subgrid: bool,
}

/// The shared baselines of the rows of a grid as it sized them, by the index of each row.
#[derive(Clone, Debug, Default)]
pub(crate) struct SharedRowBaselines {
    first: Vec<Option<CssPixels>>,
    last: Vec<Option<CssPixels>>,
}

impl SharedRowBaselines {
    fn of(contributions: &[ItemContribution], only_subgrid_items: bool) -> Self {
        let mut shared = Self::default();
        for contribution in contributions {
            let Some(row_baseline) = contribution.row_baseline else {
                continue;
            };
            if only_subgrid_items && !row_baseline.is_in_subgrid {
                continue;
            }
            let (baselines, track) = shared.baselines_and_track_of(contribution, row_baseline.set);
            if baselines.len() <= track {
                baselines.resize(track + 1, None);
            }
            baselines[track] = baselines[track].max(Some(row_baseline.baseline));
        }
        shared
    }

    /// The shared baselines of `set`, and the row that `contribution` shares one of them in: the first row it spans
    /// for its first baseline, and the last for its last baseline.
    fn baselines_and_track_of(
        &mut self,
        contribution: &ItemContribution,
        set: formatting_context::BaselineSet,
    ) -> (&mut Vec<Option<CssPixels>>, usize) {
        match set {
            formatting_context::BaselineSet::First => (&mut self.first, contribution.spanned_tracks.start / 2),
            formatting_context::BaselineSet::Last => {
                (&mut self.last, contribution.spanned_tracks.end.saturating_sub(1) / 2)
            }
        }
    }

    fn get(&self, set: formatting_context::BaselineSet, track: usize) -> Option<CssPixels> {
        match set {
            formatting_context::BaselineSet::First => self.first.get(track).copied().flatten(),
            formatting_context::BaselineSet::Last => self.last.get(track).copied().flatten(),
        }
    }
}

/// https://drafts.csswg.org/css-grid-2/#min-size-auto
/// [...] if the item spans only grid tracks that have a fixed max track sizing function, its specified size suggestion
/// and content size suggestion in that dimension [...] are further clamped to less than or equal to the stretch fit into
/// the grid area’s maximum size in that dimension [...]
#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomaticMinimumClamp {
    /// The sum of the fixed max track sizing functions of the tracks the item spans.
    limit: CssPixels,
    /// The item's margins, borders and padding, which the stretch fit leaves room for.
    outer_edges: CssPixels,
}

impl ItemContribution {
    // https://drafts.csswg.org/css-grid-2/#algo-baseline-shims
    // Consider these “shims” as part of the items’ intrinsic size contribution for the purpose of track sizing [...]
    // INTEROP: Other engines clamp an automatic minimum size to the fixed tracks the item spans with its shim, which
    //          the clamp leaves room for, along with the item's margins, borders and padding.
    fn add_baseline_shim(&mut self, shim: CssPixels) {
        self.add_baseline_shims(BaselineShims::uniform(shim));
    }

    // NB: The minimum contribution is based on the item's min-content size, so it takes the same shim.
    fn add_baseline_shims(&mut self, shims: BaselineShims) {
        let min_shim = shims.min_content;
        self.minimum = match self.automatic_minimum_clamp {
            Some(clamp) => (self.minimum + min_shim)
                .min(clamp.limit)
                .max(clamp.outer_edges + min_shim),
            None => self.minimum + min_shim,
        };
        self.min_content += min_shim;
        self.limited_min_content += min_shim;
        self.max_content += shims.max_content;
        self.limited_max_content += shims.max_content;
    }

    fn participates_in_intrinsic_sizing(&self, tracks: &[Track<'_>], available: AvailableSize) -> bool {
        !self
            .spanned_tracks
            .clone()
            .any(|index| tracks[index].max_sizing.flex_factor().is_some())
            && self.spanned_tracks.clone().any(|index| {
                tracks[index].min_sizing.is_intrinsic(available) || tracks[index].max_sizing.is_intrinsic(available)
            })
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct TrackSizingState {
    planned: Option<CssPixels>,
    incurred: CssPixels,
    frozen: bool,
    affected: bool,
}

/// Distributes one phase of item contributions into the base sizes of the affected tracks for a
/// whole span group at once, per https://www.w3.org/TR/css-grid-2/#extra-space: each item computes
/// an item-incurred increase per affected track, each affected track plans the largest increase any
/// item incurred on it, and every planned increase is applied only after the whole group is done.
fn distribute_base_sizes_for_span_group(
    tracks: &mut [Track<'_>],
    group: &[ItemContribution],
    phase: SpaceDistributionPhase,
    available: AvailableSize,
    matcher: impl Fn(&Track) -> bool,
    contribution_of: impl Fn(&ItemContribution) -> CssPixels,
) {
    for track in tracks.iter_mut() {
        track.sizing = TrackSizingState::default();
    }
    for item in group {
        if !item.participates_in_intrinsic_sizing(tracks, available) {
            continue;
        }
        let spanned = &mut tracks[item.spanned_tracks.clone()];
        let mut affected_count = 0;
        for track in spanned.iter_mut() {
            track.sizing.incurred = CssPixels::default();
            track.sizing.frozen = false;
            track.sizing.affected = matcher(track);
            affected_count += usize::from(track.sizing.affected);
        }
        if affected_count == 0 {
            continue;
        }
        // 1. Find the space to distribute: subtract the base size of every spanned track from the
        //    item's size contribution to find the item's remaining size contribution.
        let spanned_size = spanned
            .iter()
            .fold(CssPixels::default(), |sum, track| sum + track.base_size);
        let mut space = CssPixels::default().max(contribution_of(item) - spanned_size);
        // 2. Distribute space up to limits: for base sizes, a limit of the growth limit, capped by
        //    the fit-content() argument for fit-content() tracks.
        while space > CssPixels::default() {
            let unfrozen = spanned
                .iter()
                .filter(|track| track.sizing.affected && !track.sizing.frozen)
                .count();
            if unfrozen == 0 {
                break;
            }
            let per_track = CssPixels::from_raw(1).max(space / unfrozen);
            for track in spanned.iter_mut().filter(|track| track.sizing.affected) {
                if track.sizing.frozen {
                    continue;
                }
                let mut increase = per_track.min(space);
                let mut limit = track.growth_limit;
                if track.max_sizing.is_fit_content() {
                    let fit_limit = track.max_sizing.resolve(available);
                    limit = Some(limit.map_or(fit_limit, |limit| limit.min(fit_limit)));
                }
                if let Some(limit) = limit {
                    let room = limit - track.base_size;
                    if track.sizing.incurred + increase >= room {
                        track.sizing.frozen = true;
                        increase = CssPixels::default().max(room - track.sizing.incurred);
                    }
                }
                track.sizing.incurred += increase;
                space -= increase;
            }
        }
        // 3. Distribute space beyond limits:
        if space > CssPixels::default() {
            let accepts_beyond_limit = |track: &Track| match phase {
                // when accommodating minimum contributions or accommodating min-content contributions: any
                // affected track that happens to also have an intrinsic max track sizing function
                SpaceDistributionPhase::Minimum | SpaceDistributionPhase::MinContent => track.max_is_intrinsic,
                // when accommodating max-content contributions: any affected track that happens to also
                // have a max-content max track sizing function (treating auto and fit-content() alike)
                SpaceDistributionPhase::MaxContent => {
                    track.max_is_max_content || track.max_sizing.is_auto(available) || track.max_sizing.is_fit_content()
                }
            };
            let preferred_count = spanned
                .iter()
                .filter(|track| track.sizing.affected && accepts_beyond_limit(track))
                .count();
            // If there are no such tracks, distribute over all affected tracks.
            let count = if preferred_count == 0 {
                affected_count
            } else {
                preferred_count
            };
            let per_track = space / count;
            for track in spanned
                .iter_mut()
                .filter(|track| track.sizing.affected && (preferred_count == 0 || accepts_beyond_limit(track)))
            {
                let increase = per_track.min(space);
                track.sizing.incurred += increase;
                space -= increase;
            }
        }
        // 4. For each affected track, if the track's item-incurred increase is larger than the
        //    track's planned increase set the track's planned increase to that value.
        for track in spanned.iter_mut().filter(|track| track.sizing.affected) {
            track.sizing.planned = Some(track.sizing.planned.unwrap_or_default().max(track.sizing.incurred));
        }
    }
    // Update the tracks' affected sizes by adding in the planned increase.
    for track in tracks {
        track.base_size += track.sizing.planned.unwrap_or_default();
    }
}

/// The growth-limit counterpart of distribute_base_sizes_for_span_group. The up-to-limits limit is the growth limit
/// itself where it is finite and not infinitely growable, the fit-content() argument otherwise for fit-content()
/// tracks, and infinity otherwise; the beyond-limits step reaches any affected track with an intrinsic max track sizing
/// function.
fn distribute_growth_limits_for_span_group(
    tracks: &mut [Track<'_>],
    group: &[ItemContribution],
    available: AvailableSize,
    matcher: impl Fn(&Track) -> bool,
    contribution_of: impl Fn(&ItemContribution) -> CssPixels,
    mark_infinitely_growable: bool,
    clamp_fit_content: bool,
) {
    for track in tracks.iter_mut() {
        track.sizing = TrackSizingState::default();
    }
    for item in group {
        if !item.participates_in_intrinsic_sizing(tracks, available) {
            continue;
        }
        let spanned = &mut tracks[item.spanned_tracks.clone()];
        let mut affected_count = 0;
        for track in spanned.iter_mut() {
            track.sizing.incurred = CssPixels::default();
            track.sizing.frozen = false;
            track.sizing.affected = matcher(track);
            affected_count += usize::from(track.sizing.affected);
        }
        if affected_count == 0 {
            continue;
        }
        // 1. Find the space to distribute: for growth limits, the corresponding size of a spanned
        //    track is its growth limit, or its base size while the growth limit is still infinite.
        let accounted = spanned.iter().fold(CssPixels::default(), |sum, track| {
            sum + track.growth_limit.unwrap_or(track.base_size)
        });
        let mut space = CssPixels::default().max(contribution_of(item) - accounted);
        // 2. Distribute space up to limits:
        while space > CssPixels::default() {
            let unfrozen = spanned
                .iter()
                .filter(|track| track.sizing.affected && !track.sizing.frozen)
                .count();
            if unfrozen == 0 {
                break;
            }
            let per_track = CssPixels::from_raw(1).max(space / unfrozen);
            for track in spanned.iter_mut().filter(|track| track.sizing.affected) {
                if track.sizing.frozen {
                    continue;
                }
                let mut increase = per_track.min(space);
                // https://drafts.csswg.org/css-grid-2/#extra-space
                // For growth limits, the limit is the growth limit if the growth limit is finite and the track is not
                // infinitely growable, otherwise its fit-content() argument if it has a fit-content() track sizing
                // function, and infinity otherwise.
                let room = match track.growth_limit {
                    Some(_) if !track.infinitely_growable => Some(CssPixels::default()),
                    affected_size if track.max_sizing.is_fit_content() => Some(
                        CssPixels::default()
                            .max(track.max_sizing.resolve(available) - affected_size.unwrap_or(track.base_size)),
                    ),
                    _ => None,
                };
                if let Some(room) = room
                    && track.sizing.incurred + increase >= room
                {
                    track.sizing.frozen = true;
                    increase = CssPixels::default().max(room - track.sizing.incurred);
                }
                track.sizing.incurred += increase;
                space -= increase;
            }
        }
        // 3. Distribute space beyond limits: any affected track that happens to also have an
        //    intrinsic max track sizing function.
        if space > CssPixels::default() {
            let count = spanned
                .iter()
                .filter(|track| track.sizing.affected && track.max_is_intrinsic)
                .count();
            if count != 0 {
                let per_track = space / count;
                for track in spanned
                    .iter_mut()
                    .filter(|track| track.sizing.affected && track.max_is_intrinsic)
                {
                    let increase = per_track.min(space);
                    track.sizing.incurred += increase;
                    space -= increase;
                }
            }
        }
        // 4. For each affected track, if the track's item-incurred increase is larger than the
        //    track's planned increase set the track's planned increase to that value.
        for track in spanned.iter_mut().filter(|track| track.sizing.affected) {
            track.sizing.planned = Some(track.sizing.planned.unwrap_or_default().max(track.sizing.incurred));
        }
    }
    // Update the tracks' affected sizes by adding in the planned increase.
    for track in tracks {
        let Some(increase) = track.sizing.planned else {
            continue;
        };
        match track.growth_limit {
            None => {
                // If the affected size is an infinite growth limit, set it to the track's base size
                // plus the planned increase; mark any track whose growth limit changed from infinite
                // to finite in the intrinsic-maximums step as infinitely growable for the next step.
                track.growth_limit = Some(track.base_size + increase);
                if mark_infinitely_growable {
                    track.infinitely_growable = true;
                }
            }
            Some(limit) => track.growth_limit = Some(limit + increase),
        }
        if clamp_fit_content && track.max_sizing.is_fit_content() {
            // However, limit the growth of any fit-content() tracks by their fit-content() argument.
            let fit_limit = track.max_sizing.resolve(available);
            if track.growth_limit.is_some_and(|limit| limit > fit_limit) {
                track.growth_limit = Some(track.base_size.max(fit_limit));
            }
        }
    }
}

pub(crate) fn resolve_intrinsic_track_sizes(
    tracks: &mut [Track<'_>],
    items: &mut [ItemContribution],
    available: AvailableSize,
) {
    // https://www.w3.org/TR/css-grid-2/#algo-content
    // 12.5. Resolve Intrinsic Track Sizes
    // This step resolves intrinsic track sizing functions to absolute lengths. First it resolves those
    // sizes based on items that are contained wholly within a single track. Then it gradually adds in
    // the space requirements of items that span multiple tracks, evenly distributing the extra space
    // across those tracks insofar as possible.
    //
    // FIXME: 1. Shim baseline-aligned items so their intrinsic size contributions reflect their baseline alignment.

    // 2. Size tracks to fit non-spanning items:

    // 3. Increase sizes to accommodate spanning items crossing content-sized tracks: Next, consider the
    // items with a span of 2 that do not span a track with a flexible sizing function.
    // Repeat incrementally for items with greater spans until all items have been considered.
    // NB: Each distribution phase runs over the whole span group before its planned increases are
    //     applied, per 12.5.1; running all phases per item instead lets one item's minimums phase
    //     see another item's later-phase growth and missizes the tracks.
    // A phase combines item-incurred increases with max before updating any track, so items
    // within a span group can be reordered. Group the owned contributions without a second vector.
    items.sort_unstable_by_key(|item| item.span);
    for group in items.chunk_by(|left, right| left.span == right.span) {
        if group[0].span == 0
            || !group
                .iter()
                .any(|item| item.participates_in_intrinsic_sizing(tracks, available))
        {
            continue;
        }

        // 1. For intrinsic minimums: First increase the base size of tracks with an intrinsic min track sizing
        //    function by distributing extra space as needed to accommodate these items' minimum contributions.
        //    If the grid container is being sized under a min- or max-content constraint, use the items' limited
        //    min-content contributions in place of their minimum contributions here.
        distribute_base_sizes_for_span_group(
            tracks,
            group,
            SpaceDistributionPhase::Minimum,
            available,
            |track| track.min_sizing.is_intrinsic(available),
            // INTEROP: Other engines keep the minimum contributions under a min-content constraint.
            |item| {
                if available == AvailableSize::MaxContent {
                    item.limited_min_content
                } else {
                    item.minimum
                }
            },
        );

        // 2. For content-based minimums: Next continue to increase the base size of tracks with a min track
        //    sizing function of min-content or max-content by distributing extra space as needed to account for
        //    these items' min-content contributions.
        distribute_base_sizes_for_span_group(
            tracks,
            group,
            SpaceDistributionPhase::MinContent,
            available,
            |track| track.min_sizing.is_min_content() || track.min_sizing.is_max_content(),
            |item| item.min_content,
        );

        // 3. For max-content minimums: Next, if the grid container is being sized under a max-content constraint,
        //    continue to increase the base size of tracks with a min track sizing function of auto or max-content by
        //    distributing extra space as needed to account for these items' limited max-content contributions.
        if available == AvailableSize::MaxContent {
            distribute_base_sizes_for_span_group(
                tracks,
                group,
                SpaceDistributionPhase::MaxContent,
                available,
                // INTEROP: Other engines do not grow a track past its min-content maximum in this step.
                |track| {
                    (track.min_sizing.is_auto(available) && !track.max_sizing.is_min_content())
                        || track.min_sizing.is_max_content()
                },
                |item| item.limited_max_content,
            );
        }
        // In all cases, continue to increase the base size of tracks with a min track sizing function of
        // max-content by distributing extra space as needed to account for these items' max-content
        // contributions.
        distribute_base_sizes_for_span_group(
            tracks,
            group,
            SpaceDistributionPhase::MaxContent,
            available,
            |track| track.min_sizing.is_max_content(),
            |item| item.max_content,
        );

        // 4. If at this point any track's growth limit is now less than its base size, increase its growth limit to
        //    match its base size.
        for track in tracks.iter_mut() {
            if !track.is_gap && track.growth_limit.is_some_and(|limit| limit < track.base_size) {
                track.growth_limit = Some(track.base_size);
            }
        }

        // 5. For intrinsic maximums: Next increase the growth limit of tracks with an intrinsic max track sizing
        //    function by distributing extra space as needed to account for these items' min-content contributions.
        distribute_growth_limits_for_span_group(
            tracks,
            group,
            available,
            |track| track.max_sizing.is_intrinsic(available),
            |item| item.min_content,
            true,
            false,
        );

        // 6. For max-content maximums: Lastly continue to increase the growth limit of tracks with a max track
        //    sizing function of max-content by distributing extra space as needed to account for these items' max-
        //    content contributions.
        distribute_growth_limits_for_span_group(
            tracks,
            group,
            available,
            |track| {
                track.max_sizing.is_max_content()
                    || track.max_sizing.is_auto(available)
                    || track.max_sizing.is_fit_content()
            },
            |item| item.max_content,
            false,
            true,
        );

        // The infinitely-growable marks only last from the intrinsic-maximums step to the
        // max-content-maximums step of the same span group.
        for track in tracks.iter_mut() {
            track.infinitely_growable = false;
        }
    }

    // https://www.w3.org/TR/css-grid-2/#algo-spanning-flex-items
    // 4. Increase sizes to accommodate spanning items crossing flexible tracks:
    // Next, repeat the previous step instead considering (together, rather than grouped by span size)
    // all items that do span a track with a flexible sizing function while
    // - distributing space only to flexible tracks (i.e. treating all other tracks as having a fixed sizing function)
    // NB: Repeat each minimum-sizing phase, so intrinsic minimums are honored even when the maximum is flexible.
    #[derive(Clone, Copy)]
    enum FlexibleMinimumPhase {
        Intrinsic,
        MinContent,
        LimitedMaxContent,
        MaxContent,
    }
    for phase in [
        FlexibleMinimumPhase::Intrinsic,
        FlexibleMinimumPhase::MinContent,
        FlexibleMinimumPhase::LimitedMaxContent,
        FlexibleMinimumPhase::MaxContent,
    ] {
        if matches!(phase, FlexibleMinimumPhase::LimitedMaxContent) && available != AvailableSize::MaxContent {
            continue;
        }
        let dominated = |track: &Track| match phase {
            FlexibleMinimumPhase::Intrinsic => track.min_sizing.is_intrinsic(available),
            FlexibleMinimumPhase::MinContent => track.min_sizing.is_min_content() || track.min_sizing.is_max_content(),
            FlexibleMinimumPhase::LimitedMaxContent => {
                track.min_sizing.is_auto(available) || track.min_sizing.is_max_content()
            }
            FlexibleMinimumPhase::MaxContent => track.min_sizing.is_max_content(),
        };
        for track in tracks.iter_mut() {
            track.sizing.planned = None;
        }
        for item in items.iter() {
            let mut total_flex = 0.0;
            let mut flexible_count = 0usize;
            let mut non_flexible_space = CssPixels::default();
            for index in item.spanned_tracks.clone() {
                if let Some(factor) = tracks[index].max_sizing.flex_factor()
                    && dominated(&tracks[index])
                {
                    total_flex += factor;
                    flexible_count += 1;
                } else {
                    non_flexible_space += tracks[index].base_size;
                }
            }
            if flexible_count == 0 {
                continue;
            }
            // NB: Preserve the minimum-contribution behavior for min-content sizing.
            let mut contribution = if available == AvailableSize::MaxContent {
                if total_flex == 0.0 {
                    // NB: Tracks that are collapsed by a zero flex factor only hold their items' minimum contributions.
                    item.minimum
                } else {
                    item.limited_min_content
                }
            } else {
                item.minimum
            };
            contribution = match phase {
                FlexibleMinimumPhase::Intrinsic => contribution,
                FlexibleMinimumPhase::MinContent => item.min_content,
                // NB: Tracks that are collapsed by a zero flex factor only hold their items' minimum contributions.
                FlexibleMinimumPhase::LimitedMaxContent if total_flex == 0.0 => item.minimum,
                FlexibleMinimumPhase::LimitedMaxContent => item.limited_max_content,
                FlexibleMinimumPhase::MaxContent => item.max_content,
            };
            // NB: Subtract the space already accounted for by non-flexible spanned tracks (sized in 11.5.3), since only
            //     the remaining contribution needs to be distributed among flexible tracks.
            contribution = CssPixels::default().max(contribution - non_flexible_space);
            // Distributing space to flexible tracks:
            // - If the sum of the flexible sizing functions of all flexible tracks spanned by the item is greater
            //   than or equal to one, distributing space to such tracks according to the ratios of their flexible
            //   sizing functions rather than distributing space equally.
            // - If the sum is less than one, distributing that proportion of space according to the ratios of their
            //   flexible sizing functions and the rest equally.
            // FIXME: Handle 0 < total_flex < 1 case separately per spec.
            for index in item.spanned_tracks.clone() {
                let Some(factor) = tracks[index].max_sizing.flex_factor() else {
                    continue;
                };
                if !dominated(&tracks[index]) {
                    continue;
                }
                let share = if total_flex > 0.0 {
                    CssPixels::nearest_value_for(contribution.to_double() * (factor / total_flex))
                } else {
                    contribution / flexible_count
                };
                tracks[index].sizing.planned = Some(tracks[index].sizing.planned.unwrap_or_default().max(share));
            }
        }
        for track in tracks.iter_mut() {
            track.base_size = track.base_size.max(track.sizing.planned.unwrap_or_default());
            if track.growth_limit.is_some_and(|limit| limit < track.base_size) {
                // If at this point any track's growth limit is now less than its base size, increase its growth limit to match
                // its base size.
                track.growth_limit = Some(track.base_size);
            }
        }
    }

    // 5. If any track still has an infinite growth limit (because, for example, it had no items placed in
    // it or it is a flexible track), set its growth limit to its base size.
    for track in tracks {
        if track.growth_limit.is_none() {
            track.growth_limit = Some(track.base_size);
        }
    }
}

pub(crate) fn maximize_tracks(tracks: &mut [Track<'_>], gap_size: CssPixels, available: AvailableSize) {
    // https://www.w3.org/TR/css-grid-2/#algo-grow-tracks
    // 12.6. Maximize Tracks
    // https://www.w3.org/TR/css-grid-2/#algo-terms
    // free space: Equal to the available grid space minus the sum of the base sizes of all the grid
    // tracks (including gutters), floored at zero. If available grid space is indefinite, the free
    // space is indefinite as well.
    // For the purpose of this step: if sizing the grid container under a max-content constraint, the
    // free space is infinite; if sizing under a min-content constraint, the free space is zero.
    let mut free_space = match available {
        AvailableSize::Definite(available_size) => {
            let track_sum = tracks.iter().fold(gap_size, |sum, track| sum + track.base_size);
            CssPixels::default().max(available_size - track_sum)
        }
        AvailableSize::MinContent => CssPixels::default(),
        AvailableSize::MaxContent | AvailableSize::Indefinite => CssPixels::from_raw(i32::MAX),
    };
    let mut growable = tracks
        .iter()
        .filter(|track| track.growth_limit.is_some_and(|limit| track.base_size < limit))
        .count();
    // If the free space is positive, distribute it equally to the base sizes of all tracks, freezing
    // tracks as they reach their growth limits (and continuing to grow the unfrozen tracks as needed).
    while free_space > CssPixels::default() && growable > 0 {
        let per_track = free_space / growable;
        let old_free_space = free_space;
        for track in tracks.iter_mut() {
            let Some(limit) = track.growth_limit else {
                continue;
            };
            if track.base_size >= limit {
                continue;
            }
            track.base_size = limit.min(track.base_size + per_track);
            if track.base_size >= limit {
                growable -= 1;
            }
        }
        free_space = match available {
            AvailableSize::Definite(available_size) => {
                let sum = tracks.iter().fold(gap_size, |sum, track| sum + track.base_size);
                CssPixels::default().max(available_size - sum)
            }
            AvailableSize::MinContent => CssPixels::default(),
            _ => CssPixels::from_raw(i32::MAX),
        };
        if free_space == old_free_space {
            break;
        }
    }
}

pub(crate) fn expand_flexible_tracks_indefinite(tracks: &mut [Track<'_>], items: &[ItemContribution]) {
    // First, find the grid’s used flex fraction:
    // Otherwise, if the free space is an indefinite length:
    // The used flex fraction is the maximum of:
    let mut flex_fraction = 0.0_f64;
    // For each flexible track, if the flexible track’s flex factor is greater than one, the result of dividing
    // the track’s base size by its flex factor; otherwise, the track’s base size.
    for track in tracks.iter() {
        if let Some(factor) = track.max_sizing.flex_factor() {
            flex_fraction = flex_fraction.max(track.base_size.to_double() / factor.max(1.0));
        }
    }
    // For each grid item that crosses a flexible track, the result of finding the size of an fr using all the
    // grid tracks that the item crosses and a space to fill of the item’s max-content contribution.
    for item in items {
        if !item
            .spanned_tracks
            .clone()
            .any(|index| tracks[index].max_sizing.flex_factor().is_some())
        {
            continue;
        }
        flex_fraction = flex_fraction.max(find_fr_size(&tracks[item.spanned_tracks.clone()], item.max_content));
    }
    distribute_flex_fraction(tracks, flex_fraction);
}

pub(crate) fn stretch_auto_tracks(
    tracks: &mut [Track<'_>],
    gap_size: CssPixels,
    available: AvailableSize,
    content_distribution_is_normal_or_stretch: bool,
) {
    // https://www.w3.org/TR/css-grid-2/#algo-stretch
    // 12.8. Stretch auto Tracks
    // This step expands tracks that have an auto max track sizing function by dividing any remaining positive,
    // definite free space equally amongst them. If the free space is indefinite, but the grid container has a
    // definite min-width/height, use that size to calculate the free space for this step instead.
    if !content_distribution_is_normal_or_stretch {
        return;
    }
    let auto_count = tracks
        .iter()
        .filter(|track| track.max_sizing.is_auto(available))
        .count();
    if auto_count == 0 {
        return;
    }
    let remaining = if let AvailableSize::Definite(available_size) = available {
        let sum = tracks.iter().fold(gap_size, |sum, track| sum + track.base_size);
        CssPixels::default().max(available_size - sum)
    } else {
        CssPixels::default()
    };
    let per_track = remaining / auto_count;
    for track in tracks {
        if track.max_sizing.is_auto(available) {
            track.base_size += per_track;
        }
    }
}

pub(crate) fn run_track_sizing<MaximumSize>(
    tracks: &mut [Track<'_>],
    gap_size: CssPixels,
    items: &mut [ItemContribution],
    available: AvailableSize,
    grid_container_maximum_size: MaximumSize,
    content_distribution_is_normal_or_stretch: bool,
) where
    MaximumSize: FnOnce() -> Option<CssPixels>,
{
    // https://www.w3.org/TR/css-grid-2/#algo-track-sizing
    // 12.3. Track Sizing Algorithm
    //
    // 1. Initialize Track Sizes
    let has_flexible = initialize_track_sizes(tracks, available);
    // 2. Resolve Intrinsic Track Sizes
    resolve_intrinsic_track_sizes(tracks, items, available);
    // 3. Maximize Tracks
    let saved_base_sizes = tracks
        .iter()
        .filter(|track| !track.is_gap)
        .map(|track| track.base_size)
        .collect::<Vec<_>>();
    maximize_tracks(tracks, gap_size, available);
    // If this would cause the grid to be larger than the grid container’s inner size as limited by its
    // max-width/height, then redo this step, treating the available grid space as equal to the grid
    // container’s inner size when it’s sized to its max-width/height.
    let grid_container_inner_size = tracks
        .iter()
        .filter(|track| !track.is_gap)
        .fold(CssPixels::default(), |sum, track| sum + track.base_size);
    if let Some(maximum_size) = grid_container_maximum_size()
        && grid_container_inner_size > maximum_size
    {
        for (track, saved_base_size) in tracks.iter_mut().filter(|track| !track.is_gap).zip(saved_base_sizes) {
            track.base_size = saved_base_size;
        }
        maximize_tracks(tracks, gap_size, AvailableSize::definite(maximum_size));
    }
    // 4. Expand Flexible Tracks
    if has_flexible {
        // https://drafts.csswg.org/css-grid/#algo-flex-tracks
        // 12.7. Expand Flexible Tracks
        // This step sizes flexible tracks using the largest value it can assign to an fr without exceeding
        // the available space.
        if let AvailableSize::Definite(available_size) = available {
            // First, find the grid’s used flex fraction:
            // Otherwise, if the free space is a definite length:
            // The used flex fraction is the result of finding the size of an fr using all of the grid tracks and a space
            // to fill of the available grid space.
            expand_flexible_tracks(tracks, available_size - gap_size);
        // If the free space is zero or if sizing the grid container under a min-content constraint:
        // The used flex fraction is zero.
        } else if available != AvailableSize::MinContent {
            expand_flexible_tracks_indefinite(tracks, items);
        }
    }
    // 5. Expand Stretched auto Tracks
    stretch_auto_tracks(tracks, gap_size, available, content_distribution_is_normal_or_stretch);
    // If calculating the layout of a grid item in this step depends on the available space in the block
    // axis, assume the available space that it would have if any row with a definite max track sizing
    // function had that size and all other rows were infinite. If both the grid container and all
    // tracks have definite sizes, also apply align-content to find the final effective size of any gaps
    // spanned by such items; otherwise ignore the effects of track alignment in this estimation.
}

pub(crate) const REPEAT_AUTO_FIT: u8 = 0;
const REPEAT_AUTO_FILL: u8 = 1;
pub(crate) const REPEAT_FIXED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineName {
    pub(crate) name_index: u32,
    pub(crate) raw: usize,
    pub(crate) implicit: bool,
    pub(crate) adopted_from_parent: bool,
    pub(crate) area_name_raw: usize,
    pub(crate) area_is_start: bool,
}

impl LineName {
    pub(crate) fn explicit(name_index: u32, raw: usize) -> Self {
        Self {
            name_index,
            raw,
            implicit: false,
            adopted_from_parent: false,
            area_name_raw: 0,
            area_is_start: false,
        }
    }

    pub(crate) fn implicit(name_index: u32, raw: usize, area_name_raw: usize, area_is_start: bool) -> Self {
        Self {
            name_index,
            raw,
            implicit: true,
            adopted_from_parent: false,
            area_name_raw,
            area_is_start,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackDefinition<'pass> {
    pub(crate) min: GridTrackBreadth<'pass>,
    pub(crate) max: GridTrackBreadth<'pass>,
    pub(crate) is_auto_fit: bool,
    pub(crate) is_auto_repeat: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ExpandedTrackList<'pass> {
    pub(crate) lines: Vec<Vec<LineName>>,
    pub(crate) tracks: Vec<TrackDefinition<'pass>>,
}

#[derive(Clone, Copy)]
pub(crate) struct TrackListSource<'pass> {
    pub(crate) names: &'pass [usize],
    pub(crate) entries: &'pass [ComputedGridTrackEntry],
    pub(crate) name_indices: &'pass [u32],
}

impl<'pass> TrackListSource<'pass> {
    fn from_grid_style(grid_style: &'pass GridValues) -> Self {
        Self {
            names: grid_style.names.raws(),
            entries: grid_style.entries.as_slice(),
            name_indices: grid_style.name_indices.as_slice(),
        }
    }

    fn entry(&self, index: u32) -> &'pass ComputedGridTrackEntry {
        assert_ne!(index, GRID_NO_INDEX);
        &self.entries[index as usize]
    }

    fn names(&self, entry: &ComputedGridTrackEntry) -> impl Iterator<Item = LineName> + 'pass {
        let end = entry
            .name_index_start
            .checked_add(entry.name_index_count)
            .expect("grid line-name range overflow");
        let name_raws = self.names;
        self.name_indices[entry.name_index_start..end]
            .iter()
            .copied()
            .map(move |name_index| LineName::explicit(name_index, name_raws[name_index as usize]))
    }

    fn for_each_entry(
        &self,
        list: ComputedGridTrackList,
        mut callback: impl FnMut(u32, &'pass ComputedGridTrackEntry),
    ) {
        let mut index = list.first_entry;
        let mut visited = 0usize;
        while index != GRID_NO_INDEX {
            assert!(visited < self.entries.len(), "cyclic grid track-list snapshot");
            let entry = self.entry(index);
            callback(index, entry);
            index = entry.next_sibling;
            visited += 1;
        }
    }
}

fn definition_for(entry: &ComputedGridTrackEntry, auto_fit: bool, auto_repeat: bool) -> TrackDefinition<'_> {
    match entry.kind {
        kind if kind == ComputedGridTrackEntryKind::TrackSize as u8 => {
            let size = grid_track_breadth_view(&entry.size);
            // https://drafts.csswg.org/css-grid-2/#algo-terms
            // min track sizing function:
            // If the track was sized with a minmax() function, this is the first argument to that function.
            // If the track was sized with a <flex> value or fit-content() function, auto. Otherwise, the track’s sizing function.
            let min = if matches!(size, GridTrackBreadth::Flex(_) | GridTrackBreadth::FitContent(_)) {
                GridTrackBreadth::Auto
            } else {
                size
            };
            TrackDefinition {
                min,
                max: size,
                is_auto_fit: auto_fit,
                is_auto_repeat: auto_repeat,
            }
        }
        kind if kind == ComputedGridTrackEntryKind::MinMax as u8 => TrackDefinition {
            min: grid_track_breadth_view(&entry.min_size),
            max: grid_track_breadth_view(&entry.max_size),
            is_auto_fit: auto_fit,
            is_auto_repeat: auto_repeat,
        },
        _ => unreachable!("only track-size entries form tracks"),
    }
}

// NB: A repeat() copies its line names into every repetition, so a long name list repeated many times would expand into
//     a huge number of names. Names past this limit are dropped, as lines past MAX_GRID_LINE_NUMBER are.
const MAX_EXPANDED_LINE_NAMES: usize = 100_000;

/// Appends `names` to `line`, dropping those past the `names_left` an expansion still may make.
fn extend_line_names(line: &mut Vec<LineName>, names: impl Iterator<Item = LineName>, names_left: &mut usize) {
    let length_before = line.len();
    line.extend(names.take(*names_left));
    *names_left -= line.len() - length_before;
}

#[allow(clippy::too_many_arguments)]
fn expand_standalone_list<'pass>(
    source: TrackListSource<'pass>,
    list: ComputedGridTrackList,
    lines: &mut Vec<Vec<LineName>>,
    tracks: &mut Vec<TrackDefinition<'pass>>,
    pending_names: &mut Vec<LineName>,
    names_left: &mut usize,
    auto_repeat_count: &mut impl FnMut(u32, &ComputedGridTrackEntry) -> usize,
    inherited_auto_fit: bool,
    inherited_auto_repeat: bool,
) {
    source.for_each_entry(list, |entry_index, entry| match entry.kind {
        kind if kind == ComputedGridTrackEntryKind::LineNames as u8 => {
            extend_line_names(pending_names, source.names(entry), names_left);
        }
        kind if kind == ComputedGridTrackEntryKind::TrackSize as u8
            || kind == ComputedGridTrackEntryKind::MinMax as u8 =>
        {
            // NB: Lines past the limit are dropped (see MAX_GRID_LINE_NUMBER), so a repeat() with a huge count does not
            //     expand into more tracks than can be placed into.
            if tracks.len() >= MAX_GRID_LINE_NUMBER as usize {
                return;
            }
            lines.push(std::mem::take(pending_names));
            tracks.push(definition_for(entry, inherited_auto_fit, inherited_auto_repeat));
        }
        kind if kind == ComputedGridTrackEntryKind::Repeat as u8 => {
            let is_auto_fit = entry.repeat_type == REPEAT_AUTO_FIT;
            let is_auto_repeat = is_auto_fit || entry.repeat_type == REPEAT_AUTO_FILL;
            let repeat_count = match entry.repeat_type {
                REPEAT_FIXED => entry.repeat_count,
                REPEAT_AUTO_FIT | REPEAT_AUTO_FILL => auto_repeat_count(entry_index, entry),
                _ => unreachable!("invalid grid repeat type"),
            };
            for _ in 0..repeat_count {
                if tracks.len() >= MAX_GRID_LINE_NUMBER as usize {
                    break;
                }
                expand_standalone_list(
                    source,
                    entry.repeat_list,
                    lines,
                    tracks,
                    pending_names,
                    names_left,
                    auto_repeat_count,
                    inherited_auto_fit || is_auto_fit,
                    inherited_auto_repeat || is_auto_repeat,
                );
            }
        }
        _ => unreachable!("invalid grid track-list entry kind"),
    });
}

/// Expands the recursive FFI encoding into the exact line/track order consumed
/// by placement. `auto_repeat_count` performs the container-size-dependent
/// auto-fill/auto-fit calculation.
pub(crate) fn expand_standalone(
    source: TrackListSource<'_>,
    list: ComputedGridTrackList,
    mut auto_repeat_count: impl FnMut(u32, &ComputedGridTrackEntry) -> usize,
) -> ExpandedTrackList<'_> {
    if list.is_subgrid {
        // https://drafts.csswg.org/css-grid-2/#subgrid-listing
        // If there is no parent grid, or if the grid container is otherwise
        // forced to establish an independent formatting context, the used value
        // is the initial value, grid-template-rows/none, and the grid container
        // is not a subgrid.
        return ExpandedTrackList {
            lines: vec![Vec::new()],
            tracks: Vec::new(),
        };
    }

    let mut result = ExpandedTrackList::default();
    let mut pending_names = Vec::new();
    let mut names_left = MAX_EXPANDED_LINE_NAMES;
    expand_standalone_list(
        source,
        list,
        &mut result.lines,
        &mut result.tracks,
        &mut pending_names,
        &mut names_left,
        &mut auto_repeat_count,
        false,
        false,
    );
    result.lines.push(pending_names);
    result
}

pub(crate) fn count_subgrid_line_name_lists(source: TrackListSource<'_>, list: ComputedGridTrackList) -> usize {
    let mut count = 0usize;
    source.for_each_entry(list, |_index, entry| match entry.kind {
        kind if kind == ComputedGridTrackEntryKind::LineNames as u8 => count = count.saturating_add(1),
        kind if kind == ComputedGridTrackEntryKind::Repeat as u8 => {
            let nested = count_subgrid_line_name_lists(source, entry.repeat_list);
            count = count.saturating_add(if entry.repeat_type == REPEAT_FIXED {
                nested.saturating_mul(entry.repeat_count)
            } else {
                nested
            });
        }
        _ => {}
    });
    count
}

pub(crate) fn automatic_subgrid_span(source: TrackListSource<'_>, list: ComputedGridTrackList) -> usize {
    // https://drafts.csswg.org/css-grid-2/#overlarge-grids
    count_subgrid_line_name_lists(source, list)
        .saturating_sub(1)
        .clamp(1, MAX_GRID_LINE_NUMBER as usize)
}

fn expand_subgrid_names(
    source: TrackListSource<'_>,
    list: ComputedGridTrackList,
    lines: &mut [Vec<LineName>],
    line_index: &mut usize,
    names_left: &mut usize,
) {
    source.for_each_entry(list, |_index, entry| {
        if *line_index >= lines.len() {
            return;
        }
        match entry.kind {
            kind if kind == ComputedGridTrackEntryKind::LineNames as u8 => {
                extend_line_names(&mut lines[*line_index], source.names(entry), names_left);
                *line_index += 1;
            }
            kind if kind == ComputedGridTrackEntryKind::Repeat as u8 => {
                let repeat_count = match entry.repeat_type {
                    REPEAT_FIXED => entry.repeat_count,
                    REPEAT_AUTO_FILL => {
                        // https://drafts.csswg.org/css-grid-2/#auto-repeat
                        // On a subgridded axis, the auto-fill keyword is only valid once per
                        // <line-name-list>, and repeats enough times for the name list to match the
                        // subgrid's specified grid span, falling back to 0 if the span is already
                        // fulfilled.
                        let per_repeat = count_subgrid_line_name_lists(source, entry.repeat_list);
                        let remaining = count_subgrid_line_name_lists(
                            source,
                            ComputedGridTrackList {
                                first_entry: entry.next_sibling,
                                ..list
                            },
                        );
                        if per_repeat > 0 && lines.len() - *line_index > remaining {
                            (lines.len() - *line_index - remaining) / per_repeat
                        } else {
                            0
                        }
                    }
                    REPEAT_AUTO_FIT => 0,
                    _ => unreachable!("invalid grid repeat type"),
                };
                for _ in 0..repeat_count {
                    if *line_index >= lines.len() {
                        break;
                    }
                    expand_subgrid_names(source, entry.repeat_list, lines, line_index, names_left);
                }
            }
            _ => {}
        }
    });
}

pub(crate) fn expand_subgrid<'pass>(
    source: TrackListSource<'pass>,
    list: ComputedGridTrackList,
    track_count: usize,
    inherited_lines: &[Vec<LineName>],
) -> ExpandedTrackList<'pass> {
    // https://drafts.csswg.org/css-grid-2/#subgrid-span
    // The number of explicit tracks in the subgrid in a subgridded dimension always corresponds
    // to the number of grid tracks that it spans in its parent grid.
    let mut lines = vec![Vec::new(); track_count.saturating_add(1)];
    // https://drafts.csswg.org/css-grid-2/#subgrid-line-name-inheritance
    // Since subgrids can be placed before their contents are placed, the subgridded lines
    // automatically receive the explicitly-assigned line names specified on the corresponding
    // lines of the parent grid. These names are in addition to any line names specified locally
    // on the subgrid.
    for (line, inherited) in lines.iter_mut().zip(inherited_lines) {
        line.extend(inherited.iter().filter(|name| !name.implicit).map(|name| LineName {
            name_index: name.name_index,
            raw: name.raw,
            implicit: false,
            adopted_from_parent: true,
            area_name_raw: 0,
            area_is_start: false,
        }));
    }
    let mut line_index = 0;
    let mut names_left = MAX_EXPANDED_LINE_NAMES;
    expand_subgrid_names(source, list, &mut lines, &mut line_index, &mut names_left);
    ExpandedTrackList {
        lines,
        tracks: Vec::new(),
    }
}

pub(crate) fn add_template_area_lines(
    columns: &mut Vec<Vec<LineName>>,
    rows: &mut Vec<Vec<LineName>>,
    column_lines_are_fixed: bool,
    row_lines_are_fixed: bool,
    areas: &[ComputedGridArea],
    names: &[usize],
) {
    // https://www.w3.org/TR/css-grid-2/#implicitly-assigned-line-name
    // 7.3.2. Implicitly-Assigned Line Names
    // The grid-template-areas property generates implicitly-assigned line names from the named grid areas in the
    // template. For each named grid area foo, four implicitly-assigned line names are created: two named foo-start,
    // naming the row-start and column-start lines of the named grid area, and two named foo-end, naming the row-end
    // and column-end lines of the named grid area.
    //
    // NB: The lines of a subgridded axis are those of the subgrid's explicit grid, which its areas cannot extend. An
    //     area that reaches past them names the last line instead, as a partially overlapped area of the parent grid
    //     does.
    let max_column = areas.iter().map(|area| area.column_end).max().unwrap_or_default();
    let max_row = areas.iter().map(|area| area.row_end).max().unwrap_or_default();
    if !column_lines_are_fixed {
        columns.resize_with(columns.len().max(max_column.saturating_add(1)), Vec::new);
    }
    if !row_lines_are_fixed {
        rows.resize_with(rows.len().max(max_row.saturating_add(1)), Vec::new);
    }
    let last_column = columns.len().saturating_sub(1);
    let last_row = rows.len().saturating_sub(1);

    for area in areas {
        let column_start = area.column_start.min(last_column);
        let column_end = area.column_end.min(last_column);
        let row_start = area.row_start.min(last_row);
        let row_end = area.row_end.min(last_row);
        if columns.is_empty() || rows.is_empty() {
            continue;
        }
        columns[column_start].push(LineName::implicit(
            area.implicit_start_name_index,
            names[area.implicit_start_name_index as usize],
            names[area.name_index as usize],
            true,
        ));
        columns[column_end].push(LineName::implicit(
            area.implicit_end_name_index,
            names[area.implicit_end_name_index as usize],
            names[area.name_index as usize],
            false,
        ));
        rows[row_start].push(LineName::implicit(
            area.implicit_start_name_index,
            names[area.implicit_start_name_index as usize],
            names[area.name_index as usize],
            true,
        ));
        rows[row_end].push(LineName::implicit(
            area.implicit_end_name_index,
            names[area.implicit_end_name_index as usize],
            names[area.name_index as usize],
            false,
        ));
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TrackSizingFunction<'pass> {
    Auto,
    Fixed(&'pass ComputedSize),
    /// A synthesized fixed track with no backing style value: collapsed
    /// tracks, gap tracks, and fixed subgrid tracks carry a resolved px size.
    FixedPx(CssPixels),
    Flex(f64),
    MinContent,
    MaxContent,
    FitContent(&'pass ComputedSize),
}

impl<'pass> TrackSizingFunction<'pass> {
    pub(crate) fn from_breadth(value: GridTrackBreadth<'pass>) -> Self {
        match value {
            GridTrackBreadth::Auto => Self::Auto,
            GridTrackBreadth::LengthPercentage(size) => Self::Fixed(size),
            GridTrackBreadth::Flex(factor) => Self::Flex(factor),
            GridTrackBreadth::MinContent => Self::MinContent,
            GridTrackBreadth::MaxContent => Self::MaxContent,
            GridTrackBreadth::FitContent(size) => Self::FitContent(size),
        }
    }

    pub(crate) fn is_auto(self, available: AvailableSize) -> bool {
        match self {
            Self::Auto => true,
            Self::Fixed(value) => value.contains_percentage() && !matches!(available, AvailableSize::Definite(_)),
            _ => false,
        }
    }

    pub(crate) fn is_fixed(self, available: AvailableSize) -> bool {
        match self {
            Self::Fixed(value) => !value.contains_percentage() || matches!(available, AvailableSize::Definite(_)),
            Self::FixedPx(_) => true,
            _ => false,
        }
    }

    pub(crate) fn is_intrinsic(self, available: AvailableSize) -> bool {
        self.is_auto(available) || matches!(self, Self::MinContent | Self::MaxContent | Self::FitContent(_))
    }

    pub(crate) fn is_min_content(self) -> bool {
        matches!(self, Self::MinContent)
    }

    pub(crate) fn is_max_content(self) -> bool {
        matches!(self, Self::MaxContent)
    }

    pub(crate) fn is_fit_content(self) -> bool {
        matches!(self, Self::FitContent(_))
    }

    pub(crate) fn flex_factor(self) -> Option<f64> {
        match self {
            Self::Flex(factor) => Some(factor),
            _ => None,
        }
    }

    pub(crate) fn resolve(self, available: AvailableSize) -> CssPixels {
        match self {
            Self::Fixed(value) | Self::FitContent(value) => value.to_px(available.to_px_or_zero()),
            Self::FixedPx(px) => px,
            _ => CssPixels::default(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Track<'pass> {
    pub(crate) min_sizing: TrackSizingFunction<'pass>,
    pub(crate) max_sizing: TrackSizingFunction<'pass>,
    pub(crate) base_size: CssPixels,
    pub(crate) growth_limit: Option<CssPixels>,
    sizing: TrackSizingState,
    pub(crate) max_is_intrinsic: bool,
    pub(crate) max_is_max_content: bool,
    pub(crate) infinitely_growable: bool,
    pub(crate) is_gap: bool,
    pub(crate) is_auto_fit: bool,
    pub(crate) is_auto_repeat: bool,
    pub(crate) is_collapsed: bool,
}

impl<'pass> Track<'pass> {
    pub(crate) fn fixed(base_size: CssPixels) -> Self {
        Self {
            min_sizing: TrackSizingFunction::FixedPx(base_size),
            max_sizing: TrackSizingFunction::FixedPx(base_size),
            base_size,
            growth_limit: Some(base_size),
            sizing: TrackSizingState::default(),
            max_is_intrinsic: false,
            max_is_max_content: false,
            infinitely_growable: false,
            is_gap: false,
            is_auto_fit: false,
            is_auto_repeat: false,
            is_collapsed: false,
        }
    }

    pub(crate) fn auto() -> Self {
        Self {
            min_sizing: TrackSizingFunction::Auto,
            max_sizing: TrackSizingFunction::Auto,
            base_size: CssPixels::default(),
            growth_limit: Some(CssPixels::default()),
            sizing: TrackSizingState::default(),
            max_is_intrinsic: true,
            max_is_max_content: false,
            infinitely_growable: false,
            is_gap: false,
            is_auto_fit: false,
            is_auto_repeat: false,
            is_collapsed: false,
        }
    }

    pub(crate) fn from_definition(definition: TrackDefinition<'pass>) -> Self {
        // NOTE: repeat() is expected to be expanded beforehand.
        let min_sizing = TrackSizingFunction::from_breadth(definition.min);
        let max_sizing = TrackSizingFunction::from_breadth(definition.max);
        Self {
            min_sizing,
            max_sizing,
            base_size: CssPixels::default(),
            growth_limit: Some(CssPixels::default()),
            sizing: TrackSizingState::default(),
            max_is_intrinsic: false,
            max_is_max_content: max_sizing.is_max_content(),
            infinitely_growable: false,
            is_gap: false,
            is_auto_fit: definition.is_auto_fit,
            is_auto_repeat: definition.is_auto_repeat,
            is_collapsed: false,
        }
    }

    pub(crate) fn gap(size: CssPixels) -> Self {
        // https://www.w3.org/TR/css-grid-2/#gutters
        // For the purpose of track sizing, each gutter is treated as an extra, empty, fixed-size
        // track of the specified size, so its growth limit must equal its base size or spanning
        // items' growth-limit distributions would treat the gap itself as distributable space.
        let mut track = Self::fixed(size);
        track.is_gap = true;
        track
    }

    pub(crate) fn collapse(&mut self) {
        self.min_sizing = TrackSizingFunction::FixedPx(CssPixels::default());
        self.max_sizing = TrackSizingFunction::FixedPx(CssPixels::default());
        self.is_collapsed = true;
    }
}

pub(crate) fn initialize_track_sizes(tracks: &mut [Track<'_>], available: AvailableSize) -> bool {
    // https://www.w3.org/TR/css-grid-2/#algo-init
    // 12.4. Initialize Track Sizes
    // Initialize each track’s base size and growth limit.
    let mut has_flexible_tracks = false;
    for track in tracks {
        track.infinitely_growable = false;
        if track.is_gap {
            continue;
        }

        if !matches!(available, AvailableSize::Definite(_))
            && matches!(track.max_sizing, TrackSizingFunction::FitContent(value) if value.contains_percentage())
        {
            // Normalize fit-content tracks with unresolvable percentage arguments to max-content,
            // since the percentage cannot be resolved against an indefinite available size.
            track.max_sizing = TrackSizingFunction::MaxContent;
        }

        if track.min_sizing.is_fixed(available) {
            track.base_size = track.min_sizing.resolve(available);
        } else if track.min_sizing.is_intrinsic(available) {
            track.base_size = CssPixels::default();
        } else {
            unreachable!("flexible values cannot be minimum track sizing functions");
        }

        if track.max_sizing.is_fixed(available) {
            track.growth_limit = Some(track.max_sizing.resolve(available));
        } else if track.max_sizing.flex_factor().is_some() {
            has_flexible_tracks = true;
            track.growth_limit = None;
        } else if track.max_sizing.is_intrinsic(available) {
            track.growth_limit = None;
        } else {
            unreachable!("invalid maximum track sizing function");
        }
        track.max_is_intrinsic = track.max_sizing.is_intrinsic(available);
        track.max_is_max_content = track.max_sizing.is_max_content();
        if track.growth_limit.is_some_and(|limit| limit < track.base_size) {
            // In all cases, if the growth limit is less than the base size, increase the growth limit to match
            // the base size.
            track.growth_limit = Some(track.base_size);
        }
    }
    has_flexible_tracks
}

fn find_fr_size(tracks: &[Track<'_>], space_to_fill: CssPixels) -> f64 {
    // https://www.w3.org/TR/css-grid-2/#algo-find-fr-size
    let mut inflexible = vec![false; tracks.len()];
    loop {
        // 1. Let leftover space be the space to fill minus the base sizes of the non-flexible grid tracks.
        let mut leftover_space = space_to_fill;
        for (index, track) in tracks.iter().enumerate() {
            if inflexible[index] || track.max_sizing.flex_factor().is_none() {
                leftover_space -= track.base_size;
            }
        }

        // 2. Let flex factor sum be the sum of the flex factors of the flexible tracks.
        //    If this value is less than 1, set it to 1 instead.
        let mut flex_factor_sum = 0.0;
        for (index, track) in tracks.iter().enumerate() {
            if inflexible[index] {
                continue;
            }
            if let Some(factor) = track.max_sizing.flex_factor() {
                flex_factor_sum += factor;
            }
        }
        if flex_factor_sum < 1.0 {
            flex_factor_sum = 1.0;
        }
        // 3. Let the hypothetical fr size be the leftover space divided by the flex factor sum.
        let hypothetical_fr_size = leftover_space.to_double() / flex_factor_sum;

        // 4. If the product of the hypothetical fr size and a flexible track’s flex factor is less than the track’s
        //    base size, restart this algorithm treating all such tracks as inflexible.
        let mut restart = false;
        for (index, track) in tracks.iter().enumerate() {
            if inflexible[index] {
                continue;
            }
            let Some(factor) = track.max_sizing.flex_factor() else {
                continue;
            };
            if hypothetical_fr_size * factor < track.base_size.to_double() {
                inflexible[index] = true;
                restart = true;
            }
        }
        if !restart {
            // 5. Return the hypothetical fr size.
            return hypothetical_fr_size;
        }
    }
}

pub(crate) fn expand_flexible_tracks(tracks: &mut [Track<'_>], space_to_fill: CssPixels) {
    let flex_fraction = find_fr_size(tracks, space_to_fill);
    distribute_flex_fraction(tracks, flex_fraction);
}

fn distribute_flex_fraction(tracks: &mut [Track<'_>], flex_fraction: f64) {
    let mut undistributed_growth = 0.0;
    // https://drafts.csswg.org/css-grid-2/#algo-flex-tracks
    // For each flexible track, if the product of the used flex fraction and the track’s flex factor is greater than
    // the track’s base size, set its base size to that product.
    for track in tracks {
        let Some(factor) = track.max_sizing.flex_factor() else {
            continue;
        };
        let size = (flex_fraction * factor).min(CssPixels::from_raw(i32::MAX).to_double());
        if size > track.base_size.to_double() {
            undistributed_growth += size - track.base_size.to_double();
            let growth = CssPixels::nearest_value_for(undistributed_growth);
            track.base_size += growth;
            undistributed_growth -= growth.to_double();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contribution(spanned_tracks: Range<usize>, size: i64) -> ItemContribution {
        let size = CssPixels::from_integer(size);
        ItemContribution {
            span: spanned_tracks.len(),
            spanned_tracks,
            minimum: size,
            min_content: size,
            limited_min_content: size,
            max_content: size,
            limited_max_content: size,
            row_baseline: None,
            automatic_minimum_clamp: None,
        }
    }

    #[test]
    fn intrinsic_distribution_keeps_span_groups_independent() {
        let mut tracks = [Track::auto(); 3];
        let mut items = [contribution(0..1, 10), contribution(1..3, 40), contribution(0..3, 80)];
        initialize_track_sizes(&mut tracks, AvailableSize::MaxContent);
        resolve_intrinsic_track_sizes(&mut tracks, &mut items, AvailableSize::MaxContent);
        assert_eq!(tracks.map(|track| track.base_size.to_int()), [20, 30, 30]);
        for track in &tracks {
            assert_eq!(track.growth_limit, Some(track.base_size));
            assert!(!track.infinitely_growable);
        }
    }

    #[test]
    fn growth_distribution_distinguishes_zero_increase_from_unaffected_tracks() {
        let mut tracks = [Track::auto(); 2];
        initialize_track_sizes(&mut tracks, AvailableSize::MaxContent);
        let item = contribution(0..1, 0);
        distribute_growth_limits_for_span_group(
            &mut tracks,
            &[item],
            AvailableSize::MaxContent,
            |_| true,
            |item| item.min_content,
            true,
            false,
        );
        assert_eq!(tracks[0].growth_limit, Some(CssPixels::default()));
        assert!(tracks[0].infinitely_growable);
        assert_eq!(tracks[1].growth_limit, None);
        assert!(!tracks[1].infinitely_growable);

        // The next phase must not carry the first track's planned increase into this phase.
        tracks[0].growth_limit = None;
        tracks[0].infinitely_growable = false;
        let item = contribution(1..2, 0);
        distribute_growth_limits_for_span_group(
            &mut tracks,
            &[item],
            AvailableSize::MaxContent,
            |_| true,
            |item| item.min_content,
            true,
            false,
        );
        assert_eq!(tracks[0].growth_limit, None);
        assert!(!tracks[0].infinitely_growable);
        assert_eq!(tracks[1].growth_limit, Some(CssPixels::default()));
        assert!(tracks[1].infinitely_growable);
    }

    #[test]
    fn intrinsic_distribution_is_independent_of_item_order() {
        let mut overlapping = contribution(1..4, 30);
        overlapping.min_content = CssPixels::from_integer(80);
        overlapping.limited_min_content = CssPixels::from_integer(60);
        overlapping.max_content = CssPixels::from_integer(110);
        overlapping.limited_max_content = CssPixels::from_integer(90);
        let items = [
            contribution(0..1, 10),
            contribution(2..3, 20),
            contribution(0..3, 80),
            overlapping,
            contribution(2..5, 70),
            contribution(0..5, 120),
        ];
        for available in [
            AvailableSize::MinContent,
            AvailableSize::MaxContent,
            AvailableSize::Indefinite,
        ] {
            let mut expected = None;
            for offset in 0..items.len() {
                let mut items = items.clone();
                items.rotate_left(offset);
                let mut tracks = [
                    Track::auto(),
                    Track::gap(CssPixels::from_integer(2)),
                    Track::auto(),
                    Track::auto(),
                    Track::auto(),
                ];
                tracks[2].min_sizing = TrackSizingFunction::MinContent;
                tracks[4].max_sizing = TrackSizingFunction::Flex(0.5);
                initialize_track_sizes(&mut tracks, available);
                resolve_intrinsic_track_sizes(&mut tracks, &mut items, available);
                let sizes = tracks.map(|track| (track.base_size, track.growth_limit));
                if let Some(expected) = expected {
                    assert_eq!(sizes, expected);
                } else {
                    expected = Some(sizes);
                }
            }
        }
    }
}
