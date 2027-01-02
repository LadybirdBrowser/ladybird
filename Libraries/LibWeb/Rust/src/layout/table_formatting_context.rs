/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::css_enums::visibility;
use crate::css::style::bridge::element_adjustment_fact;
use std::collections::BTreeMap;
use std::ops::Range;

pub(crate) const LINE_STYLE_NONE: u8 = 0;
pub(crate) const LINE_STYLE_HIDDEN: u8 = 1;
pub(crate) const LINE_STYLE_DOTTED: u8 = 2;
pub(crate) const LINE_STYLE_DASHED: u8 = 3;
pub(crate) const LINE_STYLE_SOLID: u8 = 4;
pub(crate) const LINE_STYLE_DOUBLE: u8 = 5;
const LINE_STYLE_GROOVE: u8 = 6;
const LINE_STYLE_RIDGE: u8 = 7;
const LINE_STYLE_INSET: u8 = 8;
const LINE_STYLE_OUTSET: u8 = 9;

fn line_style_score(line_style: u8) -> u8 {
    match line_style {
        LINE_STYLE_INSET => 0,
        LINE_STYLE_GROOVE => 1,
        LINE_STYLE_OUTSET => 2,
        LINE_STYLE_RIDGE => 3,
        LINE_STYLE_DOTTED => 4,
        LINE_STYLE_DASHED => 5,
        LINE_STYLE_SOLID => 6,
        LINE_STYLE_DOUBLE => 7,
        _ => panic!("line style has no conflict-resolution score"),
    }
}

pub(crate) fn child_participates_in_table_run(container_display: FfiDisplay, child_facts: &NodeFacts<'_>) -> bool {
    if container_display.is_table_inside() {
        let child_display = child_facts.display();
        child_display.is_table_row() || child_display.is_table_row_group_kind()
    } else if container_display.is_table_row_group_kind() {
        child_facts.display().is_table_row()
    } else if container_display.is_table_row() {
        child_facts.display().is_table_cell()
    } else {
        true
    }
}

pub(crate) fn border_is_less_specific(
    incumbent: formatting_context::BorderData,
    candidate: formatting_context::BorderData,
) -> bool {
    // Implements criteria for steps 1, 2 and 3 of border conflict resolution algorithm, as described in
    // https://www.w3.org/TR/CSS22/tables.html#border-conflict-resolution.

    // 1. Borders with the 'border-style' of 'hidden' take precedence over all other conflicting borders. Any border with this
    //    value suppresses all borders at this location.
    if incumbent.line_style == LINE_STYLE_HIDDEN {
        return false;
    }
    if candidate.line_style == LINE_STYLE_HIDDEN {
        return true;
    }
    // 2. Borders with a style of 'none' have the lowest priority. Only if the border properties of all the elements meeting
    //    at this edge are 'none' will the border be omitted (but note that 'none' is the default value for the border style.)
    if incumbent.line_style == LINE_STYLE_NONE {
        return true;
    }
    if candidate.line_style == LINE_STYLE_NONE {
        return false;
    }
    // 3. If none of the styles are 'hidden' and at least one of them is not 'none', then narrow borders are discarded in favor
    //    of wider ones. If several have the same 'border-width' then styles are preferred in this order: 'double', 'solid',
    //    'dashed', 'dotted', 'ridge', 'outset', 'groove', and the lowest: 'inset'.
    if incumbent.width != candidate.width {
        return incumbent.width < candidate.width;
    }
    line_style_score(incumbent.line_style) < line_style_score(candidate.line_style)
}

fn candidate_wins(candidate: formatting_context::BorderData, incumbent: formatting_context::BorderData) -> bool {
    candidate.line_style != LINE_STYLE_NONE && border_is_less_specific(incumbent, candidate)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ElementBorders {
    pub(crate) top: formatting_context::BorderData,
    pub(crate) right: formatting_context::BorderData,
    pub(crate) bottom: formatting_context::BorderData,
    pub(crate) left: formatting_context::BorderData,
}

// Each segment stores the border that currently wins at one slot boundary of the table grid,
// together with the kind of element it came from. A value-initialized segment acts as a sentinel
// meaning "no border applied yet": since candidates with a line style of 'none' never replace an
// incumbent, a segment whose winner still has style 'none' received no visible contribution at all.

// Implements border conflict resolution, as described in
// https://www.w3.org/TR/CSS22/tables.html#border-conflict-resolution, with a "push" model over a
// grid of border line segments: each boundary between two grid slots is a single shared segment, so
// borders of adjacent elements collapse by construction instead of requiring neighbor lookups.
//
// Horizontal border lines run between (and around) rows: there are row_count + 1 of them, each with
// one segment per column. Vertical border lines run between (and around) columns: column_count + 1
// of them, each with one segment per row.
//
// Table parts must be applied in order of decreasing precedence — cells, rows, row groups, columns,
// column groups, and lastly the table — with parts of equal precedence applied leftmost/topmost
// first. A candidate border only replaces the current winner of a segment when it is strictly more
// specific (steps 1-3 of the border conflict resolution algorithm), so ties resolve towards the
// earlier-applied part, which implements step 4 without tracking element kinds or coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BorderWidths {
    pub(crate) top: CssPixels,
    pub(crate) right: CssPixels,
    pub(crate) bottom: CssPixels,
    pub(crate) left: CssPixels,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CollapsedBorderEdge {
    pub border_data: formatting_context::BorderData,
    pub source_order: u32,
}

#[derive(PartialEq, Eq)]
pub(crate) struct OwnedCollapsedTableBorders {
    pub(crate) row_offsets: Vec<CssPixels>,
    pub(crate) column_offsets: Vec<CssPixels>,
    pub(crate) horizontal_edges: Vec<CollapsedBorderEdge>,
    pub(crate) vertical_edges: Vec<CollapsedBorderEdge>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TableParticipantPreparation {
    CellsOfEveryParticipant,
    CellsOfTableCellsOnly,
    ReuseTableCells,
}

fn grid_line_offsets(sizes: impl ExactSizeIterator<Item = CssPixels>) -> Vec<CssPixels> {
    let mut offsets = Vec::with_capacity(sizes.len() + 1);
    let mut offset = CssPixels::default();
    offsets.push(offset);
    for size in sizes {
        offset += size;
        offsets.push(offset);
    }
    offsets
}

#[derive(Clone)]
pub(crate) struct CollapsedBorderGrid {
    horizontal_lines: Vec<Vec<CollapsedBorderEdge>>,
    vertical_lines: Vec<Vec<CollapsedBorderEdge>>,
}

impl CollapsedBorderGrid {
    pub(crate) fn new(row_count: usize, column_count: usize) -> Self {
        Self {
            horizontal_lines: vec![vec![CollapsedBorderEdge::default(); column_count]; row_count + 1],
            vertical_lines: vec![vec![CollapsedBorderEdge::default(); row_count]; column_count + 1],
        }
    }

    pub(crate) fn apply_borders(
        &mut self,
        borders: ElementBorders,
        row_start: usize,
        row_end: usize,
        column_start: usize,
        column_end: usize,
        source_order: u32,
    ) {
        Self::apply_to_segments(
            &mut self.horizontal_lines[row_start],
            column_start,
            column_end,
            borders.top,
            source_order,
        );
        Self::apply_to_segments(
            &mut self.horizontal_lines[row_end],
            column_start,
            column_end,
            borders.bottom,
            source_order,
        );
        Self::apply_to_segments(
            &mut self.vertical_lines[column_start],
            row_start,
            row_end,
            borders.left,
            source_order,
        );
        Self::apply_to_segments(
            &mut self.vertical_lines[column_end],
            row_start,
            row_end,
            borders.right,
            source_order,
        );
    }

    pub(crate) fn hide_segments_inside_span(
        &mut self,
        row_start: usize,
        row_end: usize,
        column_start: usize,
        column_end: usize,
        source_order: u32,
    ) {
        // Segments strictly inside a spanning cell are not borders of any element; mark them as hidden
        // so that borders of rows and columns crossing the span cannot win there.
        let hidden = CollapsedBorderEdge {
            border_data: formatting_context::BorderData {
                color: 0,
                line_style: LINE_STYLE_HIDDEN,
                width: CssPixels::default(),
            },
            source_order,
        };
        for row in row_start + 1..row_end {
            for column in column_start..column_end {
                self.horizontal_lines[row][column] = hidden;
            }
        }
        for column in column_start + 1..column_end {
            for row in row_start..row_end {
                self.vertical_lines[column][row] = hidden;
            }
        }
    }

    pub(crate) fn resolve_used_widths_for_cell(
        &self,
        row_start: usize,
        row_end: usize,
        column_start: usize,
        column_end: usize,
    ) -> BorderWidths {
        BorderWidths {
            top: Self::most_specific(&self.horizontal_lines[row_start], column_start, column_end)
                .border_data
                .width,
            right: Self::most_specific(&self.vertical_lines[column_end], row_start, row_end)
                .border_data
                .width,
            bottom: Self::most_specific(&self.horizontal_lines[row_end], column_start, column_end)
                .border_data
                .width,
            left: Self::most_specific(&self.vertical_lines[column_start], row_start, row_end)
                .border_data
                .width,
        }
    }

    fn apply_to_segments(
        line: &mut [CollapsedBorderEdge],
        start: usize,
        end: usize,
        data: formatting_context::BorderData,
        source_order: u32,
    ) {
        if data.line_style == LINE_STYLE_NONE {
            return;
        }
        for segment in &mut line[start..end] {
            if candidate_wins(data, segment.border_data) {
                *segment = CollapsedBorderEdge {
                    border_data: data,
                    source_order,
                };
            }
        }
    }

    pub(crate) fn outer_edge_widths(&self) -> BorderWidths {
        let max_width = |segments: &[CollapsedBorderEdge]| {
            segments
                .iter()
                .fold(CssPixels::default(), |max, segment| max.max(segment.border_data.width))
        };
        BorderWidths {
            top: max_width(&self.horizontal_lines[0]),
            right: max_width(self.vertical_lines.last().expect("grid has vertical lines")),
            bottom: max_width(self.horizontal_lines.last().expect("grid has horizontal lines")),
            left: max_width(&self.vertical_lines[0]),
        }
    }

    pub(crate) fn has_paintable_edges(&self) -> bool {
        let paints = |segment: &CollapsedBorderEdge| {
            segment.border_data.width > CssPixels::default()
                && segment.border_data.line_style != LINE_STYLE_NONE
                && segment.border_data.line_style != LINE_STYLE_HIDDEN
        };
        self.horizontal_lines.iter().flatten().any(paints) || self.vertical_lines.iter().flatten().any(paints)
    }

    pub(crate) fn take_edges(self) -> (Vec<CollapsedBorderEdge>, Vec<CollapsedBorderEdge>) {
        (
            self.horizontal_lines.iter().flatten().copied().collect(),
            self.vertical_lines.iter().flatten().copied().collect(),
        )
    }

    fn most_specific(line: &[CollapsedBorderEdge], start: usize, end: usize) -> CollapsedBorderEdge {
        let mut winner = line[start];
        for segment in &line[start + 1..end] {
            if candidate_wins(segment.border_data, winner.border_data) {
                winner = *segment;
            }
        }
        winner
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Column {
    pub(crate) min_size: CssPixels,
    pub(crate) max_size: CssPixels,
    pub(crate) used_inline_size: CssPixels,
    pub(crate) has_intrinsic_percentage: bool,
    pub(crate) intrinsic_percentage: f64,
    // In fixed mode, the cell intrinsic offsets of the cell whose percentage width the column uses; they are added
    // to the resolved percentage (see compute_cell_measures).
    pub(crate) percentage_offsets: CssPixels,
    // Store whether the column is constrained: https://www.w3.org/TR/css-tables-3/#constrainedness
    pub(crate) is_constrained: bool,
    // Store whether the column has originating cells, defined in https://www.w3.org/TR/css-tables-3/#terminology.
    pub(crate) has_originating_cells: bool,
    // Whether the column, or its column group, has 'visibility: collapse' (see remove_collapsed_columns).
    pub(crate) is_collapsed: bool,
}

fn total_used(columns: &[Column]) -> CssPixels {
    columns
        .iter()
        .fold(CssPixels::default(), |sum, column| sum + column.used_inline_size)
}

fn total_candidates(candidates: &[CssPixels]) -> CssPixels {
    candidates
        .iter()
        .copied()
        .fold(CssPixels::default(), std::ops::Add::add)
}

fn commit_candidates(columns: &mut [Column], candidates: &[CssPixels]) {
    assert_eq!(columns.len(), candidates.len());
    for (column, candidate) in columns.iter_mut().zip(candidates) {
        column.used_inline_size = *candidate;
    }
}

fn assign_linear_combination(columns: &mut [Column], candidates: &[CssPixels], available: CssPixels) {
    let candidate_total = total_candidates(candidates);
    let used_total = total_used(columns);
    if candidate_total == used_total {
        return;
    }
    let weight = (available - used_total).to_double() / (candidate_total - used_total).to_double();
    for (column, candidate) in columns.iter_mut().zip(candidates) {
        column.used_inline_size = CssPixels::nearest_value_for(
            weight * candidate.to_double() + (1.0 - weight) * column.used_inline_size.to_double(),
        );
    }
}

fn distribute_proportionally(
    columns: &mut [Column],
    excess: CssPixels,
    filter: impl Fn(&Column) -> bool,
    base: impl Fn(&Column) -> CssPixels,
) -> bool {
    let mut found = false;
    let mut total = CssPixels::default();
    for column in columns.iter() {
        if filter(column) {
            total += base(column);
            found = true;
        }
    }
    if !found {
        return false;
    }
    assert!(total > CssPixels::default());
    for column in columns.iter_mut() {
        if filter(column) {
            column.used_inline_size +=
                CssPixels::nearest_value_for(excess.to_double() * base(column).to_double() / total.to_double());
        }
    }
    true
}

fn distribute_equally(columns: &mut [Column], excess: CssPixels, filter: impl Fn(&Column) -> bool) -> bool {
    let count = columns.iter().filter(|column| filter(column)).count();
    if count == 0 {
        return false;
    }
    for column in columns.iter_mut() {
        if filter(column) {
            column.used_inline_size += excess / count;
        }
    }
    true
}

fn distribute_by_percentage(columns: &mut [Column], excess: CssPixels, filter: impl Fn(&Column) -> bool) -> bool {
    let mut found = false;
    let mut total = 0.0;
    for column in columns.iter() {
        if filter(column) {
            found = true;
            total += column.intrinsic_percentage;
        }
    }
    if !found {
        return false;
    }
    for column in columns.iter_mut() {
        if filter(column) {
            column.used_inline_size +=
                CssPixels::nearest_value_for(excess.to_double() * column.intrinsic_percentage / total);
        }
    }
    true
}

fn distribute_excess_fixed(columns: &mut [Column], excess: CssPixels) {
    // Implements the fixed mode for https://www.w3.org/TR/css-tables-3/#distributing-width-to-columns.

    // If any columns have no specified inline size, distribute the excess inline size equally to them.
    if distribute_equally(columns, excess, |column| {
        !column.is_constrained && !column.has_intrinsic_percentage
    }) {
        return;
    }
    // Otherwise, distribute proportionally among columns with non-zero length sizes from the base assignment.
    if distribute_proportionally(
        columns,
        excess,
        |column| column.used_inline_size > CssPixels::default(),
        |column| column.used_inline_size,
    ) {
        return;
    }
    // Otherwise, distribute proportionally among columns with non-zero percentage sizes from the base assignment.
    if distribute_by_percentage(columns, excess, |column| column.intrinsic_percentage > 0.0) {
        return;
    }
    // Otherwise, distribute the excess inline size equally to the zero-sized columns.
    distribute_equally(columns, excess, |column| {
        column.used_inline_size == CssPixels::default()
    });
}

fn distribute_excess(columns: &mut [Column], available: CssPixels, fixed: bool) {
    // Implements https://www.w3.org/TR/css-tables-3/#distributing-width-to-columns
    let used = total_used(columns);
    if used >= available {
        return;
    }
    let mut excess = available - used;
    if excess == CssPixels::default() {
        return;
    }
    if fixed {
        distribute_excess_fixed(columns, excess);
        return;
    }

    // 1. If there are non-constrained columns that have originating cells with intrinsic percentage width of 0% and with nonzero
    //    max-content width (aka the columns allowed to grow by this rule), the distributed widths of the columns allowed to grow
    //    by this rule are increased in proportion to max-content width so the total increase adds to the excess width.
    if distribute_proportionally(
        columns,
        excess,
        |column| {
            !column.is_constrained
                && column.has_originating_cells
                && column.intrinsic_percentage == 0.0
                && column.max_size > CssPixels::default()
        },
        |column| column.max_size,
    ) {
        excess = available - total_used(columns);
    }
    if excess == CssPixels::default() {
        return;
    }
    // 2. Otherwise, if there are non-constrained columns that have originating cells with intrinsic percentage width of 0% (aka the columns
    //    allowed to grow by this rule, which thanks to the previous rule must have zero max-content width), the distributed widths of the
    //    columns allowed to grow by this rule are increased by equal amounts so the total increase adds to the excess width.
    if distribute_equally(columns, excess, |column| {
        !column.is_constrained && column.has_originating_cells && column.intrinsic_percentage == 0.0
    }) {
        excess = available - total_used(columns);
    }
    if excess == CssPixels::default() {
        return;
    }
    // 3. Otherwise, if there are constrained columns with intrinsic percentage width of 0% and with nonzero max-content width
    //    (aka the columns allowed to grow by this rule, which, due to other rules, must have originating cells), the distributed widths of the
    //    columns allowed to grow by this rule are increased in proportion to max-content width so the total increase adds to the excess width.
    if distribute_proportionally(
        columns,
        excess,
        |column| column.is_constrained && column.intrinsic_percentage == 0.0 && column.max_size > CssPixels::default(),
        |column| column.max_size,
    ) {
        excess = available - total_used(columns);
    }
    if excess == CssPixels::default() {
        return;
    }
    // 4. Otherwise, if there are columns with intrinsic percentage width greater than 0% (aka the columns allowed to grow by this rule,
    //    which, due to other rules, must have originating cells), the distributed widths of the columns allowed to grow by this rule are
    //    increased in proportion to intrinsic percentage width so the total increase adds to the excess width.
    if distribute_by_percentage(columns, excess, |column| column.intrinsic_percentage > 0.0) {
        excess = available - total_used(columns);
    }
    if excess == CssPixels::default() {
        return;
    }
    // 5. Otherwise, if there is any such column, the distributed widths of all columns that have originating cells are increased by equal amounts
    //    so the total increase adds to the excess width.
    if distribute_equally(columns, excess, |column| column.has_originating_cells) {
        excess = available - total_used(columns);
    }
    if excess == CssPixels::default() {
        return;
    }
    // 6. Otherwise, the distributed widths of all columns are increased by equal amounts so the total increase adds to the excess width.
    distribute_equally(columns, excess, |_| true);
}

pub(crate) fn distribute_inline_size(columns: &mut [Column], available: CssPixels, fixed: bool) {
    // Implements https://www.w3.org/TR/css-tables-3/#width-distribution-algorithm

    let mut candidates = vec![CssPixels::default(); columns.len()];
    // 1. The min-content sizing guess assigns every column its min-content inline size.
    for (index, column) in columns.iter_mut().enumerate() {
        // In fixed mode, the min-content width of percent-columns and auto-columns is considered to be zero:
        // https://www.w3.org/TR/css-tables-3/#width-distribution-in-fixed-mode
        if fixed && !column.is_constrained {
            continue;
        }
        column.used_inline_size = column.min_size;
        candidates[index] = column.min_size;
    }
    // 2. The min-content-percentage sizing-guess is the set of column width assignments where:
    //    - each percent-column is assigned the larger of:
    //      - its intrinsic percentage width times the assignable width and
    //      - its min-content width.
    //    - all other columns are assigned their min-content width.
    for (candidate, column) in candidates.iter_mut().zip(columns.iter()) {
        if column.has_intrinsic_percentage {
            *candidate = column.min_size.max(
                CssPixels::nearest_value_for(column.intrinsic_percentage / 100.0 * available.to_double())
                    + column.percentage_offsets,
            );
        }
    }
    // If the assignable inline size is no larger than the max-content sizing guess, use the linear combination
    // of the consecutive sizing guesses whose sums bound the available inline size.
    if available < total_candidates(&candidates) {
        assign_linear_combination(columns, &candidates, available);
        return;
    }
    commit_candidates(columns, &candidates);

    // 3. The min-content-specified sizing-guess is the set of column width assignments where:
    //    - each percent-column is assigned the larger of:
    //      - its intrinsic percentage width times the assignable width and
    //      - its min-content width
    //    - any other column that is constrained is assigned its max-content width
    //    - all other columns are assigned their min-content width.
    for (candidate, column) in candidates.iter_mut().zip(columns.iter()) {
        if column.is_constrained {
            *candidate = column.max_size;
        }
    }
    if available < total_candidates(&candidates) {
        assign_linear_combination(columns, &candidates, available);
        return;
    }
    commit_candidates(columns, &candidates);

    // 4. The max-content sizing-guess is the set of column width assignments where:
    //    - each percent-column is assigned the larger of:
    //      - its intrinsic percentage width times the assignable width and
    //      - its min-content width
    //    - all other columns are assigned their max-content width.
    for (candidate, column) in candidates.iter_mut().zip(columns.iter()) {
        if !column.has_intrinsic_percentage {
            *candidate = column.max_size;
        }
    }
    if available < total_candidates(&candidates) {
        assign_linear_combination(columns, &candidates, available);
        return;
    }
    commit_candidates(columns, &candidates);
    // Otherwise, start from the max-content sizing guess and distribute the excess inline size to the columns.
    distribute_excess(columns, available, fixed);
}

/// What a table keeps of a cell while it lays the cell out.
#[derive(Clone, Default)]
struct CellLayoutState {
    /// The input cells of the cell's box as this table sizes it, from the box's starting cells through the borders
    /// and padding of the table's border model and the sizes of its columns and rows to what the cell's run hands back.
    box_cells: used_values::RootInputCells,
    /// What the cell's fragment shows of the table's layout.
    fragment_facts: run_state::FragmentFactsDecidedByParent,
    inside_layout_input: AvailableSpace,
    /// The content block size the table hands the cell's run, which the cell's contents resolve percentages against.
    pre_layout_content_block_size: CssPixels,
    /// What the layout of the cell hands its placement, which places every cell once the rows are positioned.
    fragment_arrival: Option<fragment_tree::RunRootFragment>,
    /// What placing the cell takes of the box its layout handed back.
    placed: Option<formatting_context::PlacedChild>,
    content_baselines: DerivedBaselines,
    /// Whether the cell's run laid out the absolutely positioned boxes the cell contains against its final size.
    run_laid_out_abspos_contained_by_cell: bool,
    /// Whether the cell's contents resolve percentages against the block size of the cell.
    contents_depend_on_percentage_block_size: bool,
    /// How far the table moves the contents of the cell along the block axis to align them in the rows it spans.
    contents_block_offset: CssPixels,
}

#[derive(Clone, Copy)]
pub(crate) struct TableCell {
    pub(crate) box_: Node,
    pub(crate) column_index: usize,
    pub(crate) row_index: usize,
    pub(crate) column_span: usize,
    pub(crate) row_span: usize,
    pub(crate) baseline: CssPixels,
    pub(crate) outer_min_inline_size: CssPixels,
    pub(crate) outer_max_inline_size: CssPixels,
    pub(crate) outer_min_block_size: CssPixels,
    pub(crate) outer_max_block_size: CssPixels,
    // The max-content inline size of the cell's content box, if its column measures read it (see compute_cell_measures).
    pub(crate) max_content_inline_size: Option<CssPixels>,
}

#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) box_: Node,
    pub(crate) base_block_size: CssPixels,
    pub(crate) reference_block_size: CssPixels,
    pub(crate) final_block_size: CssPixels,
    max_row_span: u32,
    relative_offset: FfiCssPixelPoint,
    /// The baseline established by the row's baseline-aligned cells, if it has any (see row_baseline).
    pub(crate) baseline: Option<CssPixels>,
    /// The mirror shift of that baseline, from the cell that gives it (see formatting_context::DerivedBaselines).
    pub(crate) baseline_mirror_shift: CssPixels,
    /// How far below their baseline the row's baseline-aligned cells reach at most (see grow_rows_to_aligned_cells).
    pub(crate) max_cell_descent: CssPixels,
    /// The smallest bottom padding and border among the row's cells, which puts the bottom content edge of the lowest
    /// cell (see row_baseline).
    pub(crate) smallest_cell_block_end_offset: Option<CssPixels>,
    pub(crate) min_size: CssPixels,
    pub(crate) max_size: CssPixels,
    pub(crate) is_collapsed: bool,
    pub(crate) has_intrinsic_percentage: bool,
    pub(crate) intrinsic_percentage: f64,
}

impl Row {
    fn new(box_: Node, is_collapsed: bool) -> Self {
        Self {
            box_,
            base_block_size: CssPixels::default(),
            reference_block_size: CssPixels::default(),
            final_block_size: CssPixels::default(),
            max_row_span: 1,
            relative_offset: FfiCssPixelPoint::default(),
            baseline: None,
            baseline_mirror_shift: CssPixels::default(),
            max_cell_descent: CssPixels::default(),
            smallest_cell_block_end_offset: None,
            min_size: CssPixels::default(),
            max_size: CssPixels::default(),
            is_collapsed,
            has_intrinsic_percentage: false,
            intrinsic_percentage: 0.0,
        }
    }
}

pub(crate) struct TableGrid {
    pub(crate) column_count: usize,
    pub(crate) cells: Vec<TableCell>,
    pub(crate) rows: Vec<Row>,
    pub(crate) occupancy: TableGridOccupancy,
}

/// A table cell whose row span covers rows after the row it starts in.
struct CellSpanningRows {
    columns: Range<usize>,
    row_end: usize,
}

/// The slots of a table grid that its cells cover, each cell with its whole row and column span.
pub(crate) struct TableGridOccupancy {
    /// The covered columns of every row, as sorted half-open ranges that neither overlap nor touch. The ranges of row
    /// `r` are `covered_columns[first_range_of_row[r]..first_range_of_row[r + 1]]`; those of the row being built are
    /// the ranges past the last entry of `first_range_of_row`.
    covered_columns: Vec<Range<usize>>,
    first_range_of_row: Vec<usize>,
    /// The cells whose row span covers rows after the row being built, or after the last row once all rows are built.
    cells_spanning_later_rows: Vec<CellSpanningRows>,
}

impl TableGridOccupancy {
    fn new() -> Self {
        Self {
            covered_columns: Vec::new(),
            first_range_of_row: vec![0],
            cells_spanning_later_rows: Vec::new(),
        }
    }

    /// Whether a cell covers the slot at `(column, row)`.
    pub(crate) fn contains(&self, &(column, row): &(usize, usize)) -> bool {
        let built_row_count = self.first_range_of_row.len() - 1;
        if row < built_row_count {
            let ranges = &self.covered_columns[self.first_range_of_row[row]..self.first_range_of_row[row + 1]];
            return Self::range_covering(ranges, column).is_some();
        }
        self.cells_spanning_later_rows
            .iter()
            .any(|cell| row < cell.row_end && cell.columns.contains(&column))
    }

    fn range_covering(ranges: &[Range<usize>], column: usize) -> Option<&Range<usize>> {
        ranges
            .get(ranges.partition_point(|range| range.end <= column))
            .filter(|range| range.start <= column)
    }

    fn ranges_of_row_being_built(&self) -> &[Range<usize>] {
        &self.covered_columns[*self.first_range_of_row.last().unwrap()..]
    }

    fn cover_columns_of_row_being_built(&mut self, columns: Range<usize>) {
        if columns.is_empty() {
            return;
        }
        let first_range_of_row = *self.first_range_of_row.last().unwrap();
        let ranges = &self.covered_columns[first_range_of_row..];
        let first_touching = first_range_of_row + ranges.partition_point(|range| range.end < columns.start);
        let end_touching = first_range_of_row + ranges.partition_point(|range| range.start <= columns.end);
        if first_touching == end_touching {
            self.covered_columns.insert(first_touching, columns);
            return;
        }
        let merged = self.covered_columns[first_touching].start.min(columns.start)
            ..self.covered_columns[end_touching - 1].end.max(columns.end);
        self.covered_columns[first_touching] = merged;
        self.covered_columns.drain(first_touching + 1..end_touching);
    }

    /// Starts building row `row`, which the cells of earlier rows that span it cover.
    fn start_row(&mut self, row: usize) {
        debug_assert_eq!(self.first_range_of_row.len(), row + 1);
        let mut cells = std::mem::take(&mut self.cells_spanning_later_rows);
        cells.retain(|cell| {
            self.cover_columns_of_row_being_built(cell.columns.clone());
            cell.row_end > row + 1
        });
        self.cells_spanning_later_rows = cells;
    }

    /// The first column from `column` on that no cell covers in the row being built, or `column_count` if every one up
    /// to it is covered.
    fn first_uncovered_column_of_row_being_built(&self, column: usize, column_count: usize) -> usize {
        if column >= column_count {
            return column;
        }
        Self::range_covering(self.ranges_of_row_being_built(), column)
            .map_or(column, |range| range.end.min(column_count))
    }

    /// Covers the slots of a cell that starts in the row being built, `row`.
    fn cover_cell(&mut self, columns: Range<usize>, row: usize, row_span: usize) {
        if row_span > 1 && !columns.is_empty() {
            self.cells_spanning_later_rows.push(CellSpanningRows {
                columns: columns.clone(),
                row_end: row + row_span,
            });
        }
        self.cover_columns_of_row_being_built(columns);
    }

    fn finish_row(&mut self) {
        self.first_range_of_row.push(self.covered_columns.len());
    }

    /// Ends a row group, whose cells cover no row after it.
    fn finish_row_group(&mut self) {
        self.cells_spanning_later_rows.clear();
    }
}

/// Ends the row group whose cells start at `first_cell_of_group` in `cells`, now that every one of its rows is built:
/// No cell spans a row past the last row of its group.
fn finish_row_group(
    cells: &mut [TableCell],
    first_cell_of_group: usize,
    row_count: usize,
    occupancy: &mut TableGridOccupancy,
) {
    for cell in &mut cells[first_cell_of_group..] {
        cell.row_span = cell.row_span.min(row_count - cell.row_index);
    }
    occupancy.finish_row_group();
}

#[derive(Clone)]
pub(crate) struct TableInlineLayout {
    table_box: Node,
    frame: geometry::Frame,
    cell_layouts: Vec<CellLayoutState>,
    collapsed_border_grid: Option<CollapsedBorderGrid>,
    table_constraints: ContainingBlockConstraints,
    cells: Vec<TableCell>,
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl TableInlineLayout {
    pub(crate) fn table_box(&self) -> Node {
        self.table_box
    }
}

#[derive(Clone, Copy)]
struct TableInlineSizeMeasures {
    spacing: CssPixels,
    grid_min: CssPixels,
    grid_max: CssPixels,
    capmin: CssPixels,
}

fn matching_children<T: TableTree>(tree: &T, parent: Node, predicate: impl Fn(FfiDisplay) -> bool) -> Vec<Node> {
    let mut result = Vec::new();
    let mut child = tree.first_child(parent);
    while !child.is_invalid() {
        if node_facts::kind_is_box(tree.node_data(child).kind.get()) && predicate(tree.display(child)) {
            result.push(child);
        }
        child = tree.next_sibling(child);
    }
    result
}

fn count_columns_in_subtree<T: TableTree>(tree: &T, root: Node) -> usize {
    let mut count = 0usize;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut child = tree.first_child(node);
        while !child.is_invalid() {
            if node_facts::kind_is_box(tree.node_data(child).kind.get()) && tree.display(child).is_table_column() {
                count = count.saturating_add(tree.table_column_span(child));
            }
            stack.push(child);
            child = tree.next_sibling(child);
        }
    }
    count
}

/// The table-row and table-row-group boxes among the children of a table root, in the order their rows are laid out.
fn row_containers_in_layout_order<T: TableTree>(tree: &T, table: Node) -> Vec<Node> {
    // https://www.w3.org/TR/CSS22/tables.html#table-display
    // table-header-group: Like 'table-row-group', but for visual formatting, the row group is always displayed before
    // all other rows and row groups and after any top captions. [...] If a table contains multiple elements with
    // 'display: table-header-group', only the first is rendered as a header; the others are treated as if they had
    // 'display: table-row-group'.
    // table-footer-group: Like 'table-row-group', but for visual formatting, the row group is always displayed after
    // all other rows and row groups and before any bottom captions. [...] If a table contains multiple elements with
    // 'display: table-footer-group', only the first is rendered as a footer; the others are treated as if they had
    // 'display: table-row-group'.
    let children = matching_children(tree, table, |display| {
        display.is_table_row_group_kind() || display.is_table_row()
    });
    let header = children
        .iter()
        .position(|&child| tree.display(child).is_table_header_group());
    let footer = children
        .iter()
        .position(|&child| tree.display(child).is_table_footer_group());
    let mut ordered = Vec::with_capacity(children.len());
    ordered.extend(header.map(|index| children[index]));
    ordered.extend(
        children
            .iter()
            .enumerate()
            .filter(|&(index, _)| Some(index) != header && Some(index) != footer)
            .map(|(_, &child)| child),
    );
    ordered.extend(footer.map(|index| children[index]));
    ordered
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MissingTableCells {
    Include,
    Exclude,
}

pub(crate) fn calculate_table_grid<T: TableTree>(tree: &T, table: Node, missing_cells: MissingTableCells) -> TableGrid {
    let mut cells = Vec::new();
    let mut rows = Vec::new();
    let mut occupancy = TableGridOccupancy::new();
    let mut column_count = 0usize;

    for child in matching_children(tree, table, |display| {
        display.is_table_column_group() || display.is_table_column()
    }) {
        // A table-column box is a child of a table-column-group, or a direct child of the table root: the fixup
        // algorithm leaves the latter in place, as "A table-column box is misparented if its parent is neither a
        // table-column-group box nor a table-root box": https://www.w3.org/TR/css-tables-3/#fixup-algorithm
        // A table-column-group box without table-column children stands for the columns it spans itself, as
        // the HTML table forming algorithm forms them: https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
        let columns_in_child = if tree.display(child).is_table_column() {
            tree.table_column_span(child)
        } else {
            match count_columns_in_subtree(tree, child) {
                0 => tree.table_column_span(child),
                count => count,
            }
        };
        column_count = column_count.saturating_add(columns_in_child);
    }

    let process_row = |tree: &T,
                       row: Node,
                       row_group: Option<Node>,
                       cells: &mut Vec<TableCell>,
                       rows: &mut Vec<Row>,
                       occupancy: &mut TableGridOccupancy,
                       column_count: &mut usize| {
        let current_row = rows.len();
        let mut current_column = 0usize;
        occupancy.start_row(current_row);
        for cell_box in matching_children(tree, row, |display| display.is_table_cell()) {
            if missing_cells == MissingTableCells::Exclude
                && node_facts::has_flag(tree.node_data(cell_box), NodeFlag::IsMissingTableCell)
            {
                continue;
            }
            current_column = occupancy.first_uncovered_column_of_row_being_built(current_column, *column_count);
            if current_column == *column_count {
                *column_count += 1;
            }

            let column_span = tree.table_column_span(cell_box);
            let mut row_span = tree.table_row_span(cell_box);
            if row_span == 0 {
                // The cell grows downward, until finish_row_group() ends it.
                row_span = usize::MAX - current_row;
            }
            *column_count = (*column_count).max(current_column + column_span);
            occupancy.cover_cell(current_column..current_column + column_span, current_row, row_span);
            cells.push(TableCell {
                box_: cell_box,
                column_index: current_column,
                row_index: current_row,
                column_span,
                row_span,
                baseline: CssPixels::default(),
                outer_min_inline_size: CssPixels::default(),
                outer_max_inline_size: CssPixels::default(),
                outer_min_block_size: CssPixels::default(),
                outer_max_block_size: CssPixels::default(),
                max_content_inline_size: None,
            });
            current_column += column_span;
        }

        occupancy.finish_row();
        rows.push(Row::new(row, tree.row_is_collapsed(row, row_group)));
    };

    // https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
    // Each row group (and each run of rows that are children of the table itself) forms its own block of rows, which
    // the "algorithm for ending a row group" closes off. So, a cell's row span ends at the last row of its group.
    let mut first_cell_of_group = 0usize;
    let mut in_run_of_rows = false;
    for child in row_containers_in_layout_order(tree, table) {
        let is_row = tree.display(child).is_table_row();
        if !(is_row && in_run_of_rows) {
            finish_row_group(&mut cells, first_cell_of_group, rows.len(), &mut occupancy);
            first_cell_of_group = cells.len();
        }
        in_run_of_rows = is_row;
        if is_row {
            process_row(
                tree,
                child,
                None,
                &mut cells,
                &mut rows,
                &mut occupancy,
                &mut column_count,
            );
        } else {
            for row in matching_children(tree, child, |display| display.is_table_row()) {
                process_row(
                    tree,
                    row,
                    Some(child),
                    &mut cells,
                    &mut rows,
                    &mut occupancy,
                    &mut column_count,
                );
            }
        }
    }

    finish_row_group(&mut cells, first_cell_of_group, rows.len(), &mut occupancy);

    for cell in &mut cells {
        cell.column_span = cell.column_span.min(column_count - cell.column_index);
    }

    TableGrid {
        column_count,
        cells,
        rows,
        occupancy,
    }
}

pub(super) const BORDER_COLLAPSE_SEPARATE: u8 = 0;
const TABLE_LAYOUT_FIXED: u8 = 1;

/// The grid columns that a table-column box, or a table-column-group box without table-column children, corresponds
/// to (see collect_column_track_ranges()).
#[derive(Clone, Copy)]
struct ColumnTrackRange {
    /// The table-column box, or the table-column-group box that stands for the columns it spans itself.
    box_: Node,
    /// The table-column-group box of the columns, if any.
    group: Option<Node>,
    start: usize,
    end: usize,
}

impl ColumnTrackRange {
    fn is_group_without_columns(&self) -> bool {
        self.group == Some(self.box_)
    }
}

pub(crate) trait TableTree {
    fn first_child(&self, node: Node) -> Node;
    fn next_sibling(&self, node: Node) -> Node;
    fn node_data(&self, node: Node) -> &NodeData;
    fn display(&self, node: Node) -> FfiDisplay;

    fn table_column_span(&self, node: Node) -> usize {
        self.node_data(node).table_column_span as usize
    }

    fn table_row_span(&self, node: Node) -> usize {
        self.node_data(node).table_row_span as usize
    }

    fn row_is_collapsed(&self, _row: Node, _row_group: Option<Node>) -> bool {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackAxis {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AutoTableInlineSize {
    FillsAvailableInlineSize,
    ShrinksToFitAvailableInlineSize,
}

pub(super) struct TableFormattingContext<'pass> {
    run: FormattingContextRun<'pass>,
    /// The cells in which this table sizes its own box.
    table_box_cells: Cell<used_values::RootInputCells>,
    auto_table_inline_size: AutoTableInlineSize,
    fixed_layout: bool,
    table_constraints: ContainingBlockConstraints,
    participant_constraints: ContainingBlockConstraints,
    available_space: AvailableSpace,
    table_block_size: CssPixels,
    /// The block size that percentage block sizes of rows and cells resolve against (see compute_table_block_size).
    table_percentage_basis: CssPixels,
    /// The border box inline size a flex container sizes the table box to, if it does.
    forced_border_box_inline_size: Option<CssPixels>,
    pub(super) automatic_content_block_size: CssPixels,
    /// The collapsed borders the table box's fragment paints, once they are materialized.
    collapsed_table_borders: Option<std::sync::Arc<OwnedCollapsedTableBorders>>,
    table_box_content_block_offset_in_wrapper: CssPixels,
    min_border_box_block_size_from_flex_item: Option<CssPixels>,
    ignores_specified_block_size: bool,
    needs_row_measurement: bool,
    cells: Vec<TableCell>,
    /// What the table keeps of each cell while it lays the cell out, by the cell's index in `cells`, once the table
    /// prepared its participants.
    cell_layouts: Vec<CellLayoutState>,
    columns: Vec<Column>,
    column_track_ranges: Vec<ColumnTrackRange>,
    /// The inline offset of each column from the first, and past the last, each followed by the border spacing after
    /// it, once the columns are sized.
    column_offsets: Vec<CssPixels>,
    row_offsets: Vec<CssPixels>,
    rows: Vec<Row>,
    /// The box of each row as this table lays it out, by row index, once the table prepared its participants.
    row_boxes: Vec<TableParticipantBox>,
    /// The box of each row group as this table lays it out, in the order the rows are laid out (see
    /// row_groups_in_layout_order()), once the table prepared its participants.
    row_group_boxes: Vec<(Node, TableParticipantBox)>,
    /// The box of each column group and column as this table lays it out, in tree order (see column_boxes()), once
    /// the table prepared its participants.
    column_group_and_column_boxes: Vec<(Node, TableParticipantBox)>,
    collapsed_border_grid: Option<CollapsedBorderGrid>,
    derived_baselines_of_root_box: Cell<DerivedBaselines>,
}

/// A row, row group, column group or column, which its table lays out in cells it keeps itself.
struct TableParticipantBox {
    cells: Cell<used_values::RootInputCells>,
    /// The offset of the box's content box in its containing block, once the table placed the box.
    content_offset: Cell<FfiCssPixelPoint>,
}

impl TableTree for TableFormattingContext<'_> {
    fn first_child(&self, node: Node) -> Node {
        self.run.pass.first_child(node)
    }

    fn next_sibling(&self, node: Node) -> Node {
        self.run.pass.next_sibling(node)
    }

    fn node_data(&self, node: Node) -> &NodeData {
        self.run.pass.node_data(node)
    }

    fn display(&self, node: Node) -> FfiDisplay {
        self.run
            .pass
            .computed_values_view_if_styled(node)
            .map_or_else(FfiDisplay::block, |style| style.display())
    }

    fn row_is_collapsed(&self, row: Node, row_group: Option<Node>) -> bool {
        self.style(row).visibility() == visibility::COLLAPSE
            || row_group.is_some_and(|group| self.style(group).visibility() == visibility::COLLAPSE)
    }
}

impl TableFormattingContext<'_> {
    fn column_is_collapsed(&self, column: Node) -> bool {
        if self.style(column).visibility() == visibility::COLLAPSE {
            return true;
        }
        let parent = self.parent(column);
        !parent.is_invalid()
            && self.node_facts(parent).is_table_column_group()
            && self.style(parent).visibility() == visibility::COLLAPSE
    }

    /// The number of columns a cell spans that are not collapsed; the border spacing inside the cell's span is the
    /// spacing between those.
    fn visible_spanned_columns(&self, cell: TableCell) -> usize {
        (cell.column_index..cell.column_index + cell.column_span)
            .filter(|&index| !self.columns[index].is_collapsed)
            .count()
    }

    fn visible_column_count(&self) -> usize {
        self.columns.iter().filter(|column| !column.is_collapsed).count()
    }

    /// Removes the columns with 'visibility: collapse' once the table is sized and its inline size distributed as
    /// if they were visible: "This value causes the entire row or column to be removed from the display, and the
    /// space normally taken up by the row or column to be made available for other content. [...] The suppression
    /// of the row or column, however, does not otherwise affect the layout of the table."
    /// https://www.w3.org/TR/CSS22/tables.html#dynamic-effects
    /// A collapsed column keeps no inline size and no border spacing, and the table box shrinks by what the column
    /// took, as in other engines. Its table wrapper keeps the inline size it was given for the table.
    fn remove_collapsed_columns(&mut self) {
        let spacing = self.border_spacing_inline();
        let mut removed = CssPixels::default();
        for column in &mut self.columns {
            if column.is_collapsed {
                removed += column.used_inline_size + spacing;
                column.used_inline_size = CssPixels::default();
            }
        }
        if removed > CssPixels::default() {
            let table_used = &self.table_box_cells;
            table_used.set_content_inline_size(table_used.content_inline_size() - removed);
        }
    }
}

impl<'pass> formatting_context::FormattingContextAlgorithm<'pass> for TableFormattingContext<'pass> {
    fn lay_out(
        &mut self,
        run: &FormattingContextRun<'pass>,
        input: formatting_context::AlgorithmInput<'_>,
    ) -> formatting_context::AlgorithmOutput {
        self.run(run, input.body_input, input.table_inline_layout);
        let mut root_payload = fragment_tree::PendingPayload::default();
        if let Some(collapsed_table_borders) = self.collapsed_table_borders.take() {
            root_payload.set(fragment_tree::FcPayload::Table(collapsed_table_borders));
        }
        formatting_context::AlgorithmOutput::of_root(
            formatting_context::ChildLayoutResult {
                automatic_content_block_size: self.automatic_content_block_size,
                baselines: self.derived_baselines_of_root_box(),
                ..formatting_context::ChildLayoutResult::default()
            },
            self.table_box_cells(),
        )
        .with_root_payload(root_payload)
    }

    fn after_root_is_dimensioned(
        &self,
        run: &FormattingContextRun<'pass>,
        _root_cells_in_own_frame: used_values::RootInputCells,
    ) -> formatting_context::AfterDimensioning {
        formatting_context::register_table_abspos_descendants(run, run.box_);
        formatting_context::AfterDimensioning::LaysOutAbsposContainedByRoot
    }
}

impl<'pass> TableFormattingContext<'pass> {
    fn node_facts(&self, node: Node) -> NodeFacts<'_> {
        NodeFacts::new(&self.run.pass, node)
    }

    #[inline]
    fn style(&self, node: Node) -> StyleValues<'pass> {
        StyleValues::for_node(&self.run.pass, node)
    }

    pub(super) fn new(
        run: &FormattingContextRun<'pass>,
        table_box_cells: used_values::RootInputCells,
        auto_table_inline_size: AutoTableInlineSize,
    ) -> Self {
        Self {
            run: run.clone(),
            table_box_cells: Cell::new(table_box_cells),
            auto_table_inline_size,
            fixed_layout: Self::uses_fixed_layout(StyleValues::for_node(&run.pass, run.box_)),
            table_constraints: ContainingBlockConstraints::default(),
            participant_constraints: ContainingBlockConstraints::default(),
            available_space: AvailableSpace::default(),
            table_block_size: CssPixels::default(),
            table_percentage_basis: CssPixels::default(),
            forced_border_box_inline_size: None,
            automatic_content_block_size: CssPixels::default(),
            collapsed_table_borders: None,
            table_box_content_block_offset_in_wrapper: CssPixels::default(),
            min_border_box_block_size_from_flex_item: None,
            ignores_specified_block_size: false,
            needs_row_measurement: false,
            cells: Vec::new(),
            cell_layouts: Vec::new(),
            columns: Vec::new(),
            column_track_ranges: Vec::new(),
            column_offsets: Vec::new(),
            row_offsets: Vec::new(),
            rows: Vec::new(),
            row_boxes: Vec::new(),
            row_group_boxes: Vec::new(),
            column_group_and_column_boxes: Vec::new(),
            collapsed_border_grid: None,
            derived_baselines_of_root_box: Cell::new(DerivedBaselines::default()),
        }
    }

    pub(super) fn take_inline_layout(&mut self) -> TableInlineLayout {
        TableInlineLayout {
            table_box: self.run.box_,
            frame: self.run.pass.frame,
            cell_layouts: std::mem::take(&mut self.cell_layouts),
            collapsed_border_grid: self.collapsed_border_grid.take(),
            table_constraints: self.table_constraints,
            cells: std::mem::take(&mut self.cells),
            columns: std::mem::take(&mut self.columns),
            rows: std::mem::take(&mut self.rows),
        }
    }

    fn reuse_inline_layout(&mut self, input: LayoutInput, layout: TableInlineLayout) -> bool {
        if layout.table_box != self.run.box_ || layout.table_constraints != input.containing_block_constraints {
            return false;
        }

        self.available_space = input.available_space;
        self.table_constraints = input.containing_block_constraints;
        self.participant_constraints = ContainingBlockConstraints {
            percentage_basis_inline_size: self.table_constraints.percentage_basis_inline_size,
            percentage_basis_block_size: if self.style(self.run.box_).height().is_auto() {
                None
            } else {
                self.table_constraints.percentage_basis_block_size
            },
            quirks_mode_percentage_basis_block_size: self.table_constraints.quirks_mode_percentage_basis_block_size,
        };
        self.cells = layout.cells;
        self.columns = layout.columns;
        self.rows = layout.rows;

        // The wrapper sizing pass deliberately omits intrinsic row measurement. Reusing its
        // inline result is only sufficient when the committing pass would omit it as well.
        if !self.can_skip_row_intrinsic_measurement() {
            return false;
        }

        self.column_track_ranges = self.collect_column_track_ranges();
        self.needs_row_measurement = false;
        if self.run.pass.frame == layout.frame {
            // The cells already have their resolved borders. Only the table box is new.
            self.cell_layouts = layout.cell_layouts;
            self.prepare_table_participants(TableParticipantPreparation::ReuseTableCells);
            if let Some(grid) = layout.collapsed_border_grid {
                self.apply_collapsed_table_borders(&grid);
                self.collapsed_border_grid = Some(grid);
            }
        } else {
            self.prepare_table_participants(TableParticipantPreparation::CellsOfEveryParticipant);
            self.border_conflict_resolution();
        }
        self.compute_table_inline_size();
        true
    }

    #[inline]
    fn sizing(&self) -> sizing_context::SizingContext<'pass, 'static> {
        sizing_context::SizingContext::new(self.run.state, self.run.pass)
    }

    fn parent(&self, node: Node) -> Node {
        self.run.pass.parent(node)
    }

    fn matching_children(&mut self, parent: Node, predicate: impl Fn(NodeFacts<'_>) -> bool) -> Vec<Node> {
        self.run
            .pass
            .children(parent)
            .filter(|&child| {
                let facts = self.node_facts(child);
                facts.is_box() && predicate(facts)
            })
            .collect()
    }

    /// The grid columns of the table-column boxes in tree order, each spanning the columns that its span attribute
    /// gives it. A table-column-group box without table-column children stands for the columns it spans itself, as
    /// the HTML table forming algorithm forms them: https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
    /// A table-column box is a child of a table-column-group, or a direct child of the table root: the fixup
    /// algorithm leaves the latter in place, as "A table-column box is misparented if its parent is neither a
    /// table-column-group box nor a table-root box": https://www.w3.org/TR/css-tables-3/#fixup-algorithm
    fn collect_column_track_ranges(&mut self) -> Vec<ColumnTrackRange> {
        let column_count = self.columns.len();
        let mut ranges = Vec::new();
        let mut column_index = 0usize;
        for child in self.matching_children(self.run.box_, |facts| {
            facts.is_table_column_group() || facts.is_table_column()
        }) {
            let (group, columns) = if self.node_facts(child).is_table_column() {
                (None, vec![child])
            } else {
                let columns = self.matching_children(child, |facts| facts.is_table_column());
                (Some(child), if columns.is_empty() { vec![child] } else { columns })
            };
            for column in columns {
                let end = (column_index + self.table_column_span(column)).min(column_count);
                ranges.push(ColumnTrackRange {
                    box_: column,
                    group,
                    start: column_index,
                    end,
                });
                column_index = end;
            }
        }
        ranges
    }

    /// Whether the columns of the table run from right to left: "Column boxes are placed next to each other in the
    /// order they occur. The first column box may be either on the left or on the right, depending on the value of
    /// the 'direction' property of the table."
    /// https://www.w3.org/TR/CSS22/tables.html#table-layout
    /// The columns are counted in the table's column order, from its first column, so only where they are placed
    /// do they count from the left (see `physical_columns`).
    fn is_right_to_left(&self) -> bool {
        self.style(self.run.box_).direction() == direction::RTL
    }

    /// The columns `columns` of the table's column order, as physical columns counted from the left.
    fn physical_columns(&self, columns: Range<usize>) -> Range<usize> {
        if !self.is_right_to_left() {
            return columns;
        }
        let column_count = self.columns.len();
        column_count - columns.end..column_count - columns.start
    }

    /// The box whose style gives the width specified for the columns of a range, which is also the one that makes
    /// them constrained and gives them a percentage contribution.
    fn column_sizing_box(&self, range: ColumnTrackRange) -> Node {
        // https://www.w3.org/TR/css-tables-3/#min-content-width-of-a-column-based-on-cells-of-span-up-to-1
        // the width specified for the column:
        // - the outer min-content width of its corresponding table-column, if any (and not auto)
        // - the outer min-content width of its corresponding table-column-group, if any
        // - or 0, if there is none
        // NB: The first of these that applies is the width specified for the column, for its outer max-content
        //     width, its constrainedness and its percentage contribution as well.
        match range.group {
            Some(group) if range.is_group_without_columns() || self.style(range.box_).width().is_auto() => group,
            _ => range.box_,
        }
    }

    /// The table-column-group boxes and table-column boxes of the table in tree order (see collect_column_track_ranges()).
    fn column_boxes(&mut self) -> Vec<Node> {
        let mut boxes = Vec::new();
        for child in self.matching_children(self.run.box_, |facts| {
            facts.is_table_column_group() || facts.is_table_column()
        }) {
            boxes.push(child);
            if self.node_facts(child).is_table_column_group() {
                boxes.extend(self.matching_children(child, |facts| facts.is_table_column()));
            }
        }
        boxes
    }

    /// The table-row-group boxes of the table, header and footer groups included, in the order their rows are laid
    /// out: see row_containers_in_layout_order().
    fn row_groups_in_layout_order(&self) -> Vec<Node> {
        row_containers_in_layout_order(self, self.run.box_)
            .into_iter()
            .filter(|&child| self.node_facts(child).is_table_row_group_kind())
            .collect()
    }

    pub(super) fn table_box_cells(&self) -> used_values::RootInputCells {
        self.table_box_cells.get()
    }

    /// The row groups that contain rows, in layout order, each with the range of the indices of its rows. The rows
    /// of a row group are contiguous in layout order.
    fn row_ranges_of_row_groups(&self) -> Vec<(Node, Range<usize>)> {
        let mut row_ranges: Vec<(Node, Range<usize>)> = Vec::new();
        for row_index in 0..self.rows.len().min(self.row_boxes.len()) {
            let parent = self.parent(self.rows[row_index].box_);
            if parent == self.run.box_ {
                continue;
            }
            match row_ranges.last_mut() {
                Some((group, rows)) if *group == parent && rows.end == row_index => rows.end += 1,
                _ => row_ranges.push((parent, row_index..row_index + 1)),
            }
        }
        row_ranges
    }

    /// Places `node`, a participant this table lays out as `participant_box`, with what its fragment shows of the
    /// table's layout `fragment_facts`. The box's metrics are final once it is placed.
    fn place_participant(
        &self,
        node: Node,
        participant_box: &TableParticipantBox,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
        ancestor_offset: FfiCssPixelPoint,
        content_offset: FfiCssPixelPoint,
    ) -> FfiCssPixelPoint {
        let facts = self.node_facts(node);
        let insets = if facts.is_relatively_positioned() && (facts.is_table_row() || facts.is_table_row_group_kind()) {
            abspos_engine::compute_inset_native(
                &self.run,
                node,
                &self.table_box_cells,
                geometry::LogicalSize {
                    inline_size: self.table_box_cells.content_inline_size(),
                    block_size: self.table_block_size,
                },
                self.run
                    .percentage_block_insets_of_root_children_have_definite_basis(&self.table_box_cells),
            )
        } else {
            Default::default()
        };
        formatting_context::place_child(
            &self.run,
            node,
            formatting_context::PlacedChild::laid_out_here(participant_box.cells.get(), Default::default(), &self.run)
                .with_fragment_facts(fragment_facts)
                .with_in_flow_box_insets(insets)
                .with_relative_ancestor_offset(ancestor_offset),
            content_offset,
            None,
            None,
        );
        participant_box.content_offset.set(content_offset);
        formatting_context::committed_offset_delta_at_placement(
            &facts,
            insets.used_insets.unwrap_or_default(),
            ancestor_offset,
        )
    }

    fn total_border_spacing_inline(&self) -> CssPixels {
        // The total inline-axis border spacing is defined for each table:
        // - For tables laid out in separated-borders mode containing at least one column, the inline-axis component of the computed value of the border-spacing property times one plus the number of columns in the table
        // - Otherwise, 0
        if self.columns.is_empty() {
            CssPixels::default()
        } else {
            (self.columns.len() + 1) * self.border_spacing_inline()
        }
    }

    fn border_spacing_inline(&self) -> CssPixels {
        let style = self.style(self.run.box_);
        // When a table is laid out in collapsed-borders mode, the border-spacing of the table-root is ignored (as if it was set to 0px):
        // https://www.w3.org/TR/css-tables-3/#collapsed-style-overrides
        if style.border_collapse() != BORDER_COLLAPSE_SEPARATE {
            CssPixels::default()
        } else {
            style.border_spacing_horizontal()
        }
    }

    fn border_spacing_block(&self) -> CssPixels {
        let style = self.style(self.run.box_);
        // When a table is laid out in collapsed-borders mode, the border-spacing of the table-root is ignored (as if it was set to 0px):
        // https://www.w3.org/TR/css-tables-3/#collapsed-style-overrides
        if style.border_collapse() != BORDER_COLLAPSE_SEPARATE {
            CssPixels::default()
        } else {
            style.border_spacing_vertical()
        }
    }

    fn element_borders(&self, node: Node) -> ElementBorders {
        let style = self.style(node);
        ElementBorders {
            top: formatting_context::BorderData {
                color: style.border_top_color(),
                line_style: style.border_top_style(),
                width: style.border_top_width(),
            },
            right: formatting_context::BorderData {
                color: style.border_right_color(),
                line_style: style.border_right_style(),
                width: style.border_right_width(),
            },
            bottom: formatting_context::BorderData {
                color: style.border_bottom_color(),
                line_style: style.border_bottom_style(),
                width: style.border_bottom_width(),
            },
            left: formatting_context::BorderData {
                color: style.border_left_color(),
                line_style: style.border_left_style(),
                width: style.border_left_width(),
            },
        }
    }

    fn border_conflict_resolution(&mut self) {
        if self.style(self.run.box_).border_collapse() == BORDER_COLLAPSE_SEPARATE {
            return;
        }

        let row_count = self.rows.len();
        let column_count = self.columns.len();
        let mut grid = CollapsedBorderGrid::new(row_count, column_count);
        let mut next_source_order = 0u32;
        let mut take_source_order = move || {
            let source_order = next_source_order;
            next_source_order += 1;
            source_order
        };
        // Cells, column by column in the table's column order, so that on ties the cell further to the left (to the
        // right, in a right-to-left table), then further to the top, wins. TableCell spans are already clipped to the
        // table end by TableGrid. The border grid counts its columns from the left.
        let mut cells = self.cells.clone();
        cells.sort_by_key(|cell| (cell.column_index, cell.row_index));
        for cell in cells {
            let source_order = take_source_order();
            let columns = self.physical_columns(cell.column_index..cell.column_index + cell.column_span);
            if cell.row_span > 1 || cell.column_span > 1 {
                grid.hide_segments_inside_span(
                    cell.row_index,
                    cell.row_index + cell.row_span,
                    columns.start,
                    columns.end,
                    source_order,
                );
            }
            let borders = self.element_borders(cell.box_);
            grid.apply_borders(
                borders,
                cell.row_index,
                cell.row_index + cell.row_span,
                columns.start,
                columns.end,
                source_order,
            );
        }
        for row_index in 0..row_count {
            let row_box = self.rows[row_index].box_;
            let borders = self.element_borders(row_box);
            grid.apply_borders(borders, row_index, row_index + 1, 0, column_count, take_source_order());
        }
        // Row groups, in the order their rows appear in the grid. Rows of a group are contiguous in
        // m_rows, since TableGrid collects them in tree order.
        let mut row_index = 0;
        while row_index < row_count {
            let group = self.parent(self.rows[row_index].box_);
            if group.is_invalid() {
                row_index += 1;
                continue;
            }
            let facts = self.node_facts(group);
            if !(facts.is_table_row_group() || facts.is_table_header_group() || facts.is_table_footer_group()) {
                row_index += 1;
                continue;
            }
            let start = row_index;
            while row_index < row_count && self.parent(self.rows[row_index].box_) == group {
                row_index += 1;
            }
            let borders = self.element_borders(group);
            grid.apply_borders(borders, start, row_index, 0, column_count, take_source_order());
        }

        // Column (<col>) elements, inside a column group or directly under the table root (see
        // collect_column_track_ranges()).
        let mut column_group_ranges: Vec<(Node, usize, usize)> = Vec::new();
        for &range in &self.column_track_ranges {
            if let Some(group) = range.group {
                match column_group_ranges.last_mut() {
                    Some((last_group, _, group_end)) if *last_group == group => *group_end = range.end,
                    _ => column_group_ranges.push((group, range.start, range.end)),
                }
            }
            if range.is_group_without_columns() {
                continue;
            }
            let borders = self.element_borders(range.box_);
            let source_order = take_source_order();
            // A column spanning several columns applies its borders to them in the table's column order, so that where two
            // of them tie, the one further to the left (to the right, in a right-to-left table) wins.
            for column_index in range.start..range.end {
                let column = self.physical_columns(column_index..column_index + 1).start;
                grid.apply_borders(borders, 0, row_count, column, column + 1, source_order);
            }
        }
        for (column_group, group_start, group_end) in column_group_ranges {
            if group_start < group_end {
                let borders = self.element_borders(column_group);
                let columns = self.physical_columns(group_start..group_end);
                grid.apply_borders(borders, 0, row_count, columns.start, columns.end, take_source_order());
            }
        }
        let table_borders = self.element_borders(self.run.box_);
        grid.apply_borders(table_borders, 0, row_count, 0, column_count, take_source_order());

        self.apply_collapsed_table_borders(&grid);
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            self.cell_layouts[cell_index].box_cells.uses_collapsing_borders_model = true;
            // A missing cell (https://www.w3.org/TR/css-tables-3/#missing-cells-fixup) is an anonymous box without an
            // element, so no border belongs to it: the borders at its edges are those of its neighbours, and it takes
            // no share of them. That keeps a row made of missing cells at its specified block size, with the borders
            // of the rows around it overlapping on the same grid line.
            if node_facts::has_flag(self.node_data(cell.box_), NodeFlag::IsMissingTableCell) {
                continue;
            }
            let row_end = cell.row_index + cell.row_span;
            let columns = self.physical_columns(cell.column_index..cell.column_index + cell.column_span);
            let widths = grid.resolve_used_widths_for_cell(cell.row_index, row_end, columns.start, columns.end);
            let cell_box = &mut self.cell_layouts[cell_index].box_cells;
            cell_box.border_top = widths.top;
            cell_box.border_right = widths.right;
            cell_box.border_bottom = widths.bottom;
            cell_box.border_left = widths.left;
        }
        self.collapsed_border_grid = Some(grid);
    }

    fn apply_collapsed_table_borders(&mut self, grid: &CollapsedBorderGrid) {
        let outer = grid.outer_edge_widths();
        let table_used = &self.table_box_cells;
        let old_border_box_top = table_used.border_box_top(false);
        let old_inline_borders = table_used.border_box_left(false) + table_used.border_box_right(false);
        table_used.update_cells(|cells| {
            cells.border_top = outer.top;
            cells.border_right = outer.right;
            cells.border_bottom = outer.bottom;
            cells.border_left = outer.left;
            // https://www.w3.org/TR/CSS22/tables.html#collapsing-borders
            // "In this model, a table does not have padding (but does have margins)."
            cells.padding_top = CssPixels::default();
            cells.padding_right = CssPixels::default();
            cells.padding_bottom = CssPixels::default();
            cells.padding_left = CssPixels::default();
            cells.uses_collapsing_borders_model = true;
            cells.is_collapsed_borders_table_box = true;
        });
        self.table_box_content_block_offset_in_wrapper += table_used.border_box_top(true) - old_border_box_top;
        let freed_inline = old_inline_borders - (table_used.border_box_left(true) + table_used.border_box_right(true));
        if let AvailableSize::Definite(available) = self.available_space.inline_size {
            self.available_space.inline_size = AvailableSize::definite(available + freed_inline);
        }
    }

    fn materialize_collapsed_table_borders(&mut self) {
        let Some(grid) = self.collapsed_border_grid.take() else {
            return;
        };
        if self.run.fragments.is_none() {
            return;
        }
        if !grid.has_paintable_edges() {
            return;
        }
        // NB: The collapsing border model has no border spacing, so the columns are next to each other.
        let column_offsets = std::mem::take(&mut self.column_offsets);
        let row_offsets = std::mem::take(&mut self.row_offsets);
        let (horizontal_edges, vertical_edges) = grid.take_edges();
        self.collapsed_table_borders = Some(std::sync::Arc::new(OwnedCollapsedTableBorders {
            row_offsets,
            column_offsets,
            horizontal_edges,
            vertical_edges,
        }));
    }

    // Participants resolve percentages against the table's input basis inside this context, so
    // their dependency is charged here rather than through child runs.
    fn prepare_table_participants(&mut self, preparation: TableParticipantPreparation) {
        let row_groups = self.row_groups_in_layout_order();
        // Column groups and columns have no content to lay out, but they are painted: their backgrounds cover the
        // cells of their columns (CSS 2.2 §17.5.1), so they get boxes, positioned by position_column_boxes().
        let column_boxes = self.column_boxes();
        let prepares_cells_of_rows_row_groups_and_columns =
            preparation != TableParticipantPreparation::CellsOfTableCellsOnly;
        let sizing = self.sizing();
        let note_percentage_block_size_dependency_of = |participant| {
            if sizing.own_style_depends_on_percentage_block_size(participant) {
                self.run
                    .state
                    .note_descendant_depends_on_percentage_block_size(self.run.box_);
            }
        };
        let participant_box = |participant| TableParticipantBox {
            cells: Cell::new(used_values::cells_before_sizing(
                &self.run.pass,
                participant,
                self.participant_constraints,
            )),
            content_offset: Cell::new(FfiCssPixelPoint::default()),
        };
        let mut row_group_boxes = Vec::new();
        for participant in row_groups {
            if prepares_cells_of_rows_row_groups_and_columns {
                row_group_boxes.push((participant, participant_box(participant)));
            }
            note_percentage_block_size_dependency_of(participant);
        }
        let mut column_group_and_column_boxes = Vec::new();
        for participant in column_boxes {
            if prepares_cells_of_rows_row_groups_and_columns {
                column_group_and_column_boxes.push((participant, participant_box(participant)));
            }
            note_percentage_block_size_dependency_of(participant);
        }
        let mut row_boxes = Vec::new();
        for row in &self.rows {
            if prepares_cells_of_rows_row_groups_and_columns {
                row_boxes.push(participant_box(row.box_));
            }
            note_percentage_block_size_dependency_of(row.box_);
        }
        self.row_group_boxes = row_group_boxes;
        self.column_group_and_column_boxes = column_group_and_column_boxes;
        self.row_boxes = row_boxes;
        if preparation == TableParticipantPreparation::ReuseTableCells {
            // The dependency belongs to the current run even when the cells came from the wrapper.
            for cell in &self.cells {
                note_percentage_block_size_dependency_of(cell.box_);
            }
            return;
        }
        let cell_layouts = self
            .cells
            .iter()
            .map(|cell| {
                note_percentage_block_size_dependency_of(cell.box_);
                CellLayoutState {
                    box_cells: used_values::cells_before_sizing(
                        &self.run.pass,
                        cell.box_,
                        self.participant_constraints,
                    ),
                    fragment_facts: run_state::FragmentFactsDecidedByParent {
                        show: fragment_tree::ParentShowFacts {
                            table_column_index: cell.column_index as u32,
                            table_column_span: cell.column_span as u32,
                            ..fragment_tree::ParentShowFacts::default()
                        },
                        ..run_state::FragmentFactsDecidedByParent::default()
                    },
                    ..CellLayoutState::default()
                }
            })
            .collect();
        self.cell_layouts = cell_layouts;
    }

    /// Whether a length or percentage `height` on a cell sizes its border box rather than its content box. CSS 2
    /// §17.5.3 sizes rows by "the computed 'height' of each cell", which is a content box size unless
    /// `box-sizing: border-box`; the table cell height box sizing quirk makes it a border box size in quirks mode:
    /// https://quirks.spec.whatwg.org/#the-table-cell-height-box-sizing-quirk
    fn cell_specified_block_size_is_border_box(&self, cell_box: Node, style: &StyleValues<'_>) -> bool {
        style.box_sizing() == box_sizing::BORDER_BOX || self.node_facts(cell_box).document_in_quirks_mode()
    }

    /// The outer (border box) block size that a `height` resolved to `specified` gives a cell whose padding and
    /// borders take up `block_offsets`.
    fn cell_specified_outer_block_size(
        &self,
        cell_box: Node,
        style: &StyleValues<'_>,
        specified: CssPixels,
        block_offsets: CssPixels,
    ) -> CssPixels {
        if self.cell_specified_block_size_is_border_box(cell_box, style) {
            specified
        } else {
            specified + block_offsets
        }
    }

    /// A cell's percentage block size resolves against the table's block size only when the table's own block size
    /// isn't auto, just like the percentage block sizes of its participants; otherwise the cell is sized as if its
    /// block size were auto. (CSS 2.1 leaves percentage cell heights undefined: "CSS 2.1 does not define how the height
    /// of table cells and table rows is calculated when their height is specified using percentage values.")
    /// https://www.w3.org/TR/CSS21/tables.html#height-layout
    fn cell_has_resolvable_percentage_block_size(&self, cell_box: Node) -> bool {
        self.style(cell_box).height().percentage_fraction().is_some() && !self.table_block_size_is_auto()
    }

    /// Whether the table's block size is auto, or a percentage that has nothing to resolve against, which acts as
    /// auto (see compute_table_block_size).
    fn table_block_size_is_auto(&self) -> bool {
        let height = self.style(self.run.box_).height();
        height.is_auto()
            || (height.is_stretch() && self.table_constraints.percentage_basis_block_size.is_none())
            || (height.contains_percentage()
                && self.table_constraints.percentage_basis_block_size.is_none()
                && !(self.node_facts(self.run.box_).document_in_quirks_mode()
                    && self.table_constraints.quirks_mode_percentage_basis_block_size.is_some()))
    }

    fn uses_fixed_layout(style: StyleValues<'_>) -> bool {
        // Implements https://www.w3.org/TR/css-tables-3/#in-fixed-mode.
        // A table-root is said to be laid out in fixed mode whenever the computed value of the table-layout property is equal to fixed, and the
        // specified width of the table root is either a <length-percentage>, min-content or fit-content. When the specified width is not one of
        // those values, or if the computed value of the table-layout property is auto, then the table-root is said to be laid out in auto mode.
        let width = style.width();
        // NB: A calc-size() width counts as well, whatever its basis.
        //     https://drafts.csswg.org/css-values-5/#calc-size
        // NB: So does a stretch width, as resolved in https://github.com/w3c/csswg-drafts/issues/10937.
        style.table_layout() == TABLE_LAYOUT_FIXED
            && (width.is_length_percentage()
                || width.is_min_content()
                || width.is_fit_content()
                || width.is_stretch()
                || width.calc_size().is_some())
    }

    /// Whether a cell takes part in measuring the tracks of an axis. https://www.w3.org/TR/css-tables-3/#computing-column-measures:
    /// "For the purpose of measuring a column when laid out in fixed mode, only cells which originate in the first row
    /// of the table (after reordering the header and footer) will be considered, if any."
    fn cell_is_measured(&self, cell: TableCell, axis: TrackAxis) -> bool {
        axis == TrackAxis::Row || cell.row_index == 0 || !self.fixed_layout
    }

    fn compute_constrainedness(&mut self) {
        // Definition of constrainedness: https://www.w3.org/TR/css-tables-3/#constrainedness
        // NB: The definition uses https://www.w3.org/TR/CSS21/visudet.html#propdef-width for width, which doesn't include
        //     keyword values. The remaining checks can be simplified to checking whether the size is a length.
        for &range in &self.column_track_ranges {
            if self.style(self.column_sizing_box(range)).width().is_length() {
                for index in range.start..range.end {
                    self.columns[index].is_constrained = true;
                }
            }
        }
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            // In fixed mode, only the cells of the first row measure the columns (see cell_is_measured), so a length
            // width on a cell in a later row doesn't constrain its column either.
            if !self.cell_is_measured(cell, TrackAxis::Column) {
                continue;
            }
            let style = self.style(cell.box_);
            // "any of the cells spanning only that column"
            if cell.column_span == 1 && style.width().is_length() {
                self.columns[cell.column_index].is_constrained = true;
            }
            // INTEROP: In fixed mode, a cell of the first row with a length inline size constrains every column it
            //          spans, which share that inline size, as in other engines: "the width of the cell is divided
            //          over the columns" (CSS 2.1 §17.5.2.1).
            if self.fixed_layout && cell.row_index == 0 && cell.column_span > 1 && style.width().is_length() {
                for index in cell.column_index..cell.column_index + cell.column_span {
                    self.columns[index].is_constrained = true;
                }
            }
        }
    }

    /// The cells of `caption` as its style alone sizes it, since the table's width is computed ahead of its layout.
    fn cells_of_caption_before_sizing(&self, caption: Node) -> used_values::RootInputCells {
        let mut cells = used_values::cells_before_sizing(&self.run.pass, caption, self.participant_constraints);
        let style = self.style(caption);
        let basis = self.participant_constraints.inline_basis();
        cells.padding_top = style.padding_top().to_px(basis);
        cells.padding_bottom = style.padding_bottom().to_px(basis);
        cells.padding_left = style.padding_left().to_px(basis);
        cells.padding_right = style.padding_right().to_px(basis);
        cells.border_top = style.border_top_width();
        cells.border_bottom = style.border_bottom_width();
        cells.border_left = style.border_left_width();
        cells.border_right = style.border_right_width();
        cells
    }

    fn calculate_min_content_inline_size_of_caption(&self, caption: Node) -> CssPixels {
        let cells = self.cells_of_caption_before_sizing(caption);
        self.sizing().calculate_min_content_inline_size(
            sizing_context::SizedBox::new(caption, &cells),
            self.participant_constraints,
        )
    }

    fn calculate_max_content_inline_size_of_caption(&self, caption: Node) -> CssPixels {
        let cells = self.cells_of_caption_before_sizing(caption);
        self.sizing().calculate_max_content_inline_size(
            sizing_context::SizedBox::new(caption, &cells),
            self.participant_constraints,
        )
    }

    /// The box of the cell at `cell_index`, sized in the cells this table keeps of it.
    fn sized_cell(&self, cell_index: usize) -> sizing_context::SizedBox<'_> {
        sizing_context::SizedBox::new(self.cells[cell_index].box_, &self.cell_layouts[cell_index].box_cells)
    }

    /// What the padding percentages of the cells resolve against once the table is sized: its content inline size
    /// without the border spacing before the first column and after the last. While the columns are measured, they
    /// resolve against zero.
    fn cell_padding_percentage_basis(&self) -> CssPixels {
        self.table_box_cells.content_inline_size() - self.border_spacing_inline() * 2usize
    }

    /// The cells of the box of the cell at `cell_index` with its paddings, whose percentages resolve against
    /// `inline_basis` in both axes, and in the separated borders model its borders.
    fn cell_box_with_resolved_sides(
        &self,
        cell_index: usize,
        collapsed: bool,
        inline_basis: CssPixels,
    ) -> used_values::RootInputCells {
        let style = self.style(self.cells[cell_index].box_);
        let mut cell_box = self.cell_layouts[cell_index].box_cells;
        cell_box.padding_top = style.padding_top().to_px(inline_basis);
        cell_box.padding_bottom = style.padding_bottom().to_px(inline_basis);
        cell_box.padding_left = style.padding_left().to_px(inline_basis);
        cell_box.padding_right = style.padding_right().to_px(inline_basis);
        // The collapsing border model resolves the borders of cells in border_conflict_resolution().
        if !collapsed {
            cell_box.border_top = style.border_top_width();
            cell_box.border_bottom = style.border_bottom_width();
            cell_box.border_left = style.border_left_width();
            cell_box.border_right = style.border_right_width();
        }
        cell_box
    }

    /// The indices of the cells whose layout or measurement other threads should do, if there is enough of it.
    /// `answers_from_cache` probes whether a clean cell is answered from what an earlier layout kept.
    // OPTIMIZATION: Cells of a column are mostly laid out and measured alike, so only the first clean cell of each
    //               column is probed, and stands for the others. A cell this gets wrong is still laid out right, but
    //               on this thread. So one changed cell in a big table does not cost a probe of every other cell.
    fn cells_to_fork(&self, mut answers_from_cache: impl FnMut(usize) -> bool) -> Vec<usize> {
        let pass = &self.run.pass;
        if !parallel_layout::can_fork_runs(pass) {
            return Vec::new();
        }
        let mut column_answers_from_cache: Vec<Option<bool>> = vec![None; self.columns.len()];
        let cells = (0..self.cells.len()).filter(|&index| {
            let cell = self.cells[index];
            let data = pass.node_data(cell.box_);
            node_facts::has_flag(data, NodeFlag::NeedsLayoutUpdate)
                || !node_facts::has_flag(data, NodeFlag::HasCommittedFragmentLink)
                || !*column_answers_from_cache[cell.column_index].get_or_insert_with(|| answers_from_cache(index))
        });
        parallel_layout::fork_candidates(pass, cells, |index| self.cells[index].box_)
    }

    fn measure_content_inline_sizes_of_cells_ahead(&self) {
        // NB: Fixed table layout reads no content sizes.
        if self.fixed_layout {
            return;
        }
        let sizing = self.sizing();
        let measurement_of = |index| {
            sizing.content_inline_size_measurement_ahead(self.sized_cell(index), self.participant_constraints, None)
        };
        let measurements = self
            .cells_to_fork(|index| measurement_of(index).is_none())
            .into_iter()
            .filter_map(measurement_of)
            .collect();
        sizing.measure_content_inline_sizes_ahead(measurements);
    }

    /// Measure cells and collect the column contributions needed before processing spanning cells.
    fn compute_cell_measures(&mut self) {
        // Implements https://www.w3.org/TR/css-tables-3/#computing-cell-measures.
        let inline_basis = self.table_constraints.inline_basis();
        self.compute_constrainedness();
        self.initialize_track_percentages(TrackAxis::Column);
        let collapsed = self.style(self.run.box_).border_collapse() != BORDER_COLLAPSE_SEPARATE;
        self.measure_content_inline_sizes_of_cells_ahead();

        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            let style = self.style(cell.box_);
            self.columns[cell.column_index].has_originating_cells = true;
            let cell_box = self.cell_box_with_resolved_sides(cell_index, collapsed, CssPixels::default());
            let inline_offsets = cell_box.border_box_left(collapsed) + cell_box.border_box_right(collapsed);
            let width = style.width();
            let max_width = style.max_width();
            // https://www.w3.org/TR/css-tables-3/#percentage-contribution
            // "Please note that 'min-width' is not included in this computation. As a result, a percentage 'min-width'
            // is ignored."
            let min_width = style.min_width();
            let mut min_inline = if min_width.is_length() {
                min_width.to_px(inline_basis)
            } else {
                CssPixels::default()
            };
            let mut inline_size = if width.is_length() {
                width.to_px(inline_basis)
            } else {
                CssPixels::default()
            };
            let mut max_inline = if max_width.is_length() {
                max_width.to_px(inline_basis)
            } else {
                CssPixels::from_raw(i32::MAX)
            };
            if style.box_sizing() == box_sizing::BORDER_BOX {
                // https://www.w3.org/TR/css-sizing-3/#box-sizing: the content box cannot be smaller than zero, so a
                // border-box size below the padding and borders leaves an empty content box.
                min_inline = (min_inline - inline_offsets).max(CssPixels::default());
                inline_size = (inline_size - inline_offsets).max(CssPixels::default());
                max_inline = (max_inline - inline_offsets).max(CssPixels::default());
            }

            if self.fixed_layout && !width.is_length() {
                // https://www.w3.org/TR/css-tables-3/#width-distribution-in-fixed-mode
                // "The min-content width of percent-columns and auto-columns is considered to be zero": a cell without a
                // length width contributes nothing to its column in fixed mode, not even its padding and borders, so
                // that "any remaining columns equally divide the remaining horizontal table space" (CSS 2 §17.5.2.1)
                // and the table keeps its specified width.
                // AD-HOC: The same section says percentage cells ignore their border and padding, but Blink and Gecko
                //         add the cell intrinsic offsets of a content-box percentage cell to its resolved percentage
                //         (CSS 2.1's fixed-table-layout-025..031 expect that). The offsets are kept as the outer sizes
                //         of such a cell and become the column's percentage_offsets in include_cell_percentage.
                let outer = if width.percentage_fraction().is_some() && style.box_sizing() != box_sizing::BORDER_BOX {
                    inline_offsets
                } else {
                    CssPixels::default()
                };
                self.cells[cell_index].outer_min_inline_size = outer;
                self.cells[cell_index].outer_max_inline_size = outer;
                self.include_cell_in_column_measures(cell_index, width, max_width);
                continue;
            }

            // https://drafts.csswg.org/css-tables-3/#computing-column-measures
            // For the purpose of measuring a column when laid out in fixed mode [...] the min-content and max-content width
            // of cells is considered zero unless they are directly specified as a length-percentage, in which case they are
            // resolved based on the table width (if it is definite, otherwise use 0).
            let (min_content_inline, max_content_inline) = if self.fixed_layout {
                (inline_size, inline_size)
            } else {
                let content_sizes = self
                    .sizing()
                    .content_inline_sizes(self.sized_cell(cell_index), self.participant_constraints, None)
                    .sizes;
                (content_sizes.min, content_sizes.max)
            };
            // The outer min-content inline size of a table cell is its minimum inline size adjusted by the cell intrinsic offsets.
            // AD-HOC: The spec's max(min-width, min-content width) lets the min-content width override a definite max-width,
            //         so a cell whose content can't wrap widens its column past its max-width, where pages expect the cell
            //         to cut that content off. So cap the min-content width at the max-width; min-width still wins over both.
            let capped_min_content_inline = min_content_inline.min(max_inline);
            self.cells[cell_index].outer_min_inline_size = min_inline.max(capped_min_content_inline) + inline_offsets;
            self.cells[cell_index].max_content_inline_size = (!self.fixed_layout).then_some(max_content_inline);

            // See the explanation for block_size and max_block_size above.
            self.cells[cell_index].outer_max_inline_size = if self.columns[cell.column_index].is_constrained {
                // The outer max-content width of a table-cell in a constrained column is
                // max(min-width, width, min-content width, min(max-width, width)) adjusted by the cell intrinsic offsets.

                // AD-HOC: The formula defined by the spec doesn't respect max-width. We use a different formula that
                //         matches the behavior that is expected by WPT and is implemented by other browsers.
                // FIXME: Open a spec issue about this.
                css_clamp(inline_size.max(min_content_inline), min_inline, max_inline) + inline_offsets
            } else {
                // The outer max-content width of a table-cell in a non-constrained column is
                // max(min-width, width, min-content width, min(max-width, max-content width)) adjusted by the cell intrinsic offsets.
                // AD-HOC: With the min-content width capped at a definite max-width, as for the outer min-content width.
                min_inline.max(inline_size.max(capped_min_content_inline.max(max_inline.min(max_content_inline))))
                    + inline_offsets
            };
            self.include_cell_in_column_measures(cell_index, width, max_width);
        }
    }

    fn include_cell_in_column_measures(&mut self, cell_index: usize, width: &ComputedSize, max_width: &ComputedSize) {
        let cell = self.cells[cell_index];
        if !self.cell_is_measured(cell, TrackAxis::Column) {
            return;
        }
        if cell.column_span == 1 {
            // https://www.w3.org/TR/css-tables-3/#min-content-width-of-a-column-based-on-cells-of-span-up-to-1
            // https://www.w3.org/TR/css-tables-3/#max-content-width-of-a-column-based-on-cells-of-span-up-to-1
            let column = &mut self.columns[cell.column_index];
            column.min_size = column.min_size.max(cell.outer_min_inline_size);
            column.max_size = column.max_size.max(cell.outer_max_inline_size);
        }
        self.include_cell_percentage(cell, TrackAxis::Column, width, max_width);
    }

    fn initialize_row_content_sizes(&mut self) {
        // NB: A row's percentage block sizes resolve against the table's block size, which an auto-height table doesn't
        //     have yet, so they count as 0px there: "the computed height (if definite, percentages being considered 0px)"
        //     https://www.w3.org/TR/css-tables-3/#computing-the-table-height
        let basis = if self.table_block_size_is_auto() {
            CssPixels::default()
        } else {
            self.table_constraints.block_basis()
        };
        for row_index in 0..self.rows.len() {
            let style = self.style(self.rows[row_index].box_);
            let min_size = style.min_height().to_px(basis);
            let max_size = if style.max_height().is_length() {
                style.max_height().to_px(basis)
            } else {
                CssPixels::from_raw(i32::MAX)
            };
            // NB: A percentage block size counts as 0px here, as the specification says above, and is applied when
            //     the table block size is distributed to the rows (see distribute_block_size_to_rows).
            let size = if style.height().contains_percentage() {
                CssPixels::default()
            } else {
                style.height().to_px(basis)
            };
            // The outer min-content block size of a table row or row group is max(min-block-size, block-size).
            self.rows[row_index].min_size = min_size.max(size);
            // The outer max-content block size is max(min-block-size, min(max-block-size, block-size)).
            self.rows[row_index].max_size = min_size.max(max_size.min(size));
        }
    }

    fn compute_outer_content_sizes(&mut self) {
        let basis = self.table_constraints.inline_basis();
        // Only lengths take part in the outer sizes of a column. A percentage width is the column's percentage
        // contribution (https://www.w3.org/TR/css-tables-3/#percentage-contribution) and is resolved against the
        // assignable table inline size during distribution, not against the containing block.
        let outer_sizes = |style: StyleValues<'_>| {
            let length_or_zero = |size: &ComputedSize| {
                if size.is_length() {
                    size.to_px(basis)
                } else {
                    CssPixels::default()
                }
            };
            let min_size = length_or_zero(style.min_width());
            let size = length_or_zero(style.width());
            // The outer min-content width of a table-column or table-column-group is max('min-width', 'width').
            // AD-HOC: Like other engines, take only 'min-width' as the minimum in automatic table layout: a column's
            //         'width' is what it prefers, as a cell's is, and a table narrower than its columns shrinks them.
            let min_content_size = if self.fixed_layout {
                min_size.max(size)
            } else {
                min_size
            };
            // The outer max-content width of a table-column or table-column-group is
            // max('min-width', min('max-width', 'width')).
            // AD-HOC: Like most other engines, ignore a length 'max-width' on a table-column or table-column-group.
            (min_content_size, min_size.max(size))
        };
        for &range in &self.column_track_ranges {
            let (min_size, max_size) = outer_sizes(self.style(self.column_sizing_box(range)));
            for index in range.start..range.end {
                self.columns[index].min_size = min_size;
                self.columns[index].max_size = max_size;
            }
        }
        self.initialize_row_content_sizes();
    }

    // Accessors to enable direction-agnostic table measurement.

    fn track_count(&self, axis: TrackAxis) -> usize {
        match axis {
            TrackAxis::Row => self.rows.len(),
            TrackAxis::Column => self.columns.len(),
        }
    }

    fn track_min(&self, axis: TrackAxis, index: usize) -> CssPixels {
        match axis {
            TrackAxis::Row => self.rows[index].min_size,
            TrackAxis::Column => self.columns[index].min_size,
        }
    }

    fn set_track_min(&mut self, axis: TrackAxis, index: usize, value: CssPixels) {
        match axis {
            TrackAxis::Row => self.rows[index].min_size = value,
            TrackAxis::Column => self.columns[index].min_size = value,
        }
    }

    fn track_max(&self, axis: TrackAxis, index: usize) -> CssPixels {
        match axis {
            TrackAxis::Row => self.rows[index].max_size,
            TrackAxis::Column => self.columns[index].max_size,
        }
    }

    fn set_track_max(&mut self, axis: TrackAxis, index: usize, value: CssPixels) {
        match axis {
            TrackAxis::Row => self.rows[index].max_size = value,
            TrackAxis::Column => self.columns[index].max_size = value,
        }
    }

    fn track_percentage(&self, axis: TrackAxis, index: usize) -> f64 {
        match axis {
            TrackAxis::Row => self.rows[index].intrinsic_percentage,
            TrackAxis::Column => self.columns[index].intrinsic_percentage,
        }
    }

    fn set_track_percentage(&mut self, axis: TrackAxis, index: usize, value: f64) {
        match axis {
            TrackAxis::Row => self.rows[index].intrinsic_percentage = value,
            TrackAxis::Column => self.columns[index].intrinsic_percentage = value,
        }
    }

    fn set_track_has_percentage(&mut self, axis: TrackAxis, index: usize, value: bool) {
        match axis {
            TrackAxis::Row => self.rows[index].has_intrinsic_percentage = value,
            TrackAxis::Column => self.columns[index].has_intrinsic_percentage = value,
        }
    }

    fn cell_span(cell: TableCell, axis: TrackAxis) -> usize {
        match axis {
            TrackAxis::Row => cell.row_span,
            TrackAxis::Column => cell.column_span,
        }
    }

    fn cell_index(cell: TableCell, axis: TrackAxis) -> usize {
        match axis {
            TrackAxis::Row => cell.row_index,
            TrackAxis::Column => cell.column_index,
        }
    }

    fn cell_min(cell: TableCell, axis: TrackAxis) -> CssPixels {
        match axis {
            TrackAxis::Row => cell.outer_min_block_size,
            TrackAxis::Column => cell.outer_min_inline_size,
        }
    }

    fn cell_max(cell: TableCell, axis: TrackAxis) -> CssPixels {
        match axis {
            TrackAxis::Row => cell.outer_max_block_size,
            TrackAxis::Column => cell.outer_max_inline_size,
        }
    }

    fn cell_percentage(style: StyleValues, axis: TrackAxis) -> f64 {
        // Definition of percentage contribution: https://www.w3.org/TR/css-tables-3/#percentage-contribution
        let (size, max_size) = match axis {
            TrackAxis::Row => (style.height(), style.max_height()),
            TrackAxis::Column => (style.width(), style.max_width()),
        };
        Self::percentage_contribution(size, max_size)
    }

    fn percentage_contribution(size: &ComputedSize, max_size: &ComputedSize) -> f64 {
        // NB: A calculation that simplified to a percentage, like calc(10% + 15%), is that percentage.
        let maximum = max_size
            .percentage_fraction()
            .map_or(f64::INFINITY, |fraction| fraction * 100.0);
        let preferred = size.percentage_fraction().map_or(0.0, |fraction| fraction * 100.0);
        preferred.min(maximum)
    }

    fn initialize_track_percentages(&mut self, axis: TrackAxis) {
        if axis == TrackAxis::Row {
            for index in 0..self.rows.len() {
                let style = self.style(self.rows[index].box_);
                // Definition of percentage contribution: https://www.w3.org/TR/css-tables-3/#percentage-contribution
                self.rows[index].has_intrinsic_percentage = style.max_height().percentage_fraction().is_some()
                    || style.height().percentage_fraction().is_some();
                self.rows[index].intrinsic_percentage = Self::cell_percentage(style, axis);
            }
        } else {
            for &range in &self.column_track_ranges {
                let style = self.style(self.column_sizing_box(range));
                let intrinsic_percentage = Self::cell_percentage(style, axis);
                // https://www.w3.org/TR/css-tables-3/#table-percent-column
                // percent-column: a column whose any constraint is defined to use a percentage only (with a value
                // different from 0%)
                // AD-HOC: Like most other engines, let a 'width' of 0% still size a column in fixed table layout.
                let has_intrinsic_percentage = if self.fixed_layout {
                    style.width().percentage_fraction().is_some()
                } else {
                    intrinsic_percentage > 0.0
                };
                for index in range.start..range.end {
                    self.columns[index].has_intrinsic_percentage = has_intrinsic_percentage;
                    self.columns[index].intrinsic_percentage = intrinsic_percentage;
                }
            }
        }
    }

    fn include_cell_percentage(
        &mut self,
        cell: TableCell,
        axis: TrackAxis,
        size: &ComputedSize,
        max_size: &ComputedSize,
    ) {
        if size.percentage_fraction().is_none() {
            return;
        }
        let start = Self::cell_index(cell, axis);
        let span = Self::cell_span(cell, axis);
        for index in start..start + span {
            self.set_track_has_percentage(axis, index, true);
        }
        if span == 1 {
            let percentage = Self::percentage_contribution(size, max_size);
            if percentage >= self.track_percentage(axis, start) {
                self.set_track_percentage(axis, start, percentage);
                if axis == TrackAxis::Column && self.fixed_layout {
                    // The outer sizes of a percentage cell in fixed mode are its offsets (see compute_cell_measures).
                    self.columns[start].percentage_offsets = cell.outer_min_inline_size;
                }
            }
        }
    }

    fn compute_intrinsic_percentage(&mut self, axis: TrackAxis, cells_by_span: &BTreeMap<usize, Vec<usize>>) {
        // https://www.w3.org/TR/css-tables-3/#intrinsic-percentage-width-of-a-column-based-on-cells-of-span-up-to-1
        let count = self.track_count(axis);
        // Stores intermediate values for intrinsic percentage based on cells of span up to N for the iterative algorithm, to store them back at the end of the step.
        let mut contributions = (0..count)
            .map(|index| self.track_percentage(axis, index))
            .collect::<Vec<_>>();
        for (&current_span, cell_indices) in cells_by_span {
            // https://www.w3.org/TR/css-tables-3/#intrinsic-percentage-width-of-a-column-based-on-cells-of-span-up-to-n-n--1
            for &cell_index in cell_indices {
                let cell = self.cells[cell_index];
                let style = self.style(cell.box_);
                let start = Self::cell_index(cell, axis);
                let end = start + current_span;
                // 1. Start with the percentage contribution of the cell.
                let mut contribution = CssPixels::nearest_value_for(Self::cell_percentage(style, axis));
                // 2. Subtract the intrinsic percentage width of the column based on cells of span up to N-1 of all columns
                //    that the cell spans. If this gives a negative result, change it to 0%.
                for index in start..end {
                    contribution -= CssPixels::nearest_value_for(self.track_percentage(axis, index));
                    contribution = contribution.max(CssPixels::default());
                }
                // Compute the sum of the non-spanning max-content sizes of all rows / columns spanned by the cell that have an intrinsic percentage
                // size of the row / column based on cells of span up to N-1 equal to 0%, to be used in step 3 of the cell contribution algorithm.
                let mut zero_sum = CssPixels::default();
                let mut zero_count = 0usize;
                for index in start..end {
                    if self.track_percentage(axis, index) == 0.0 {
                        zero_sum += self.track_max(axis, index);
                        zero_count += 1;
                    }
                }
                for (index, saved) in contributions.iter_mut().enumerate().take(end).skip(start) {
                    // If the intrinsic percentage width of a column based on cells of span up to N-1 is greater than 0%, then the intrinsic percentage width of
                    // the column based on cells of span up to N is the same as the intrinsic percentage width of the column based on cells of span up to N-1.
                    if self.track_percentage(axis, index) > 0.0 {
                        continue;
                    }
                    // Otherwise, it is the largest of the contributions of the cells in the column whose colSpan is N,
                    // where the contribution of a cell is the result of taking the following steps:
                    // 1. Start with the percentage contribution of the cell.
                    // 2. Subtract the intrinsic percentage width of the column based on cells of span up to N-1 of all columns
                    //    that the cell spans. If this gives a negative result, change it to 0%.
                    // 3. Multiply by the ratio of the column’s non-spanning max-content width to the sum of the non-spanning max-content widths of all
                    //    columns spanned by the cell that have an intrinsic percentage width of the column based on cells of span up to N-1 equal to 0%.
                    let adjusted = if zero_sum != CssPixels::default() {
                        contribution.scaled(self.track_max(axis, index).to_double() / zero_sum.to_double())
                    } else {
                        // However, if this ratio is undefined because the denominator is zero, instead use the 1 divided by the number of columns
                        // spanned by the cell that have an intrinsic percentage width of the column based on cells of span up to N-1 equal to zero.
                        contribution / zero_count
                    };
                    *saved = saved.max(adjusted.to_double());
                }
            }
            for (index, value) in contributions.iter().copied().enumerate() {
                self.set_track_percentage(axis, index, value);
            }
        }
        // https://drafts.csswg.org/css-tables-3/#width-distribution-in-fixed-mode
        // If, when percentages are resolved based on the assignable table width, the sum of columns widths based on this
        // resolution would exceed the assignable table width, they are instead to be resolved relative to their
        // percentage value such that the sum of columns width meets the assignable table width exactly.
        if axis == TrackAxis::Column && self.fixed_layout {
            let sum: f64 = (0..count).map(|index| self.track_percentage(axis, index)).sum();
            if sum > 100.0 {
                for index in 0..count {
                    let value = self.track_percentage(axis, index) * 100.0 / sum;
                    self.set_track_percentage(axis, index, value);
                }
            }
            return;
        }
        // Clamp total intrinsic percentage to 100%: https://www.w3.org/TR/css-tables-3/#intrinsic-percentage-width-of-a-column
        let mut total = 0.0;
        for index in 0..count {
            let value = self.track_percentage(axis, index).min(100.0 - total).max(0.0);
            self.set_track_percentage(axis, index, value);
            total += value;
        }
    }

    /// Initialize row sizes and percentages.
    fn initialize_row_measures(&mut self) {
        self.initialize_track_percentages(TrackAxis::Row);
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            let style = self.style(cell.box_);
            self.include_cell_percentage(cell, TrackAxis::Row, style.height(), style.max_height());
            if cell.row_span == 1 {
                // https://www.w3.org/TR/css-tables-3/#row-layout makes specified cell height part of the initialization formula for row table measures:
                // This is done by running the same algorithm as the column measurement, with the span=1 value being initialized (for min-content) with
                // the largest of the resulting height of the previous row layout, the height specified on the corresponding table-row (if any), and
                // the largest height specified on cells that span this row only (the algorithm starts by considering cells of span 2 on top of that assignment).
                // The row measures are outer sizes, so the specified height counts with the cell's padding and
                // borders (the cell's outer minimum has it, see compute_table_block_size).
                let row = &mut self.rows[cell.row_index];
                row.min_size = row.min_size.max(cell.outer_min_block_size);
                row.max_size = row.max_size.max(cell.outer_max_block_size);
            }
        }
    }

    fn compute_table_measures(&mut self, axis: TrackAxis) {
        // A span with no contributing cells leaves the measures from the previous span unchanged.
        let mut cells_by_span = BTreeMap::<usize, Vec<usize>>::new();
        for (index, &cell) in self.cells.iter().enumerate() {
            let span = Self::cell_span(cell, axis);
            if span > 1 && self.cell_is_measured(cell, axis) {
                cells_by_span.entry(span).or_default().push(index);
            }
        }

        // Since the intrinsic percentage specification uses non-spanning max-content size for the iterative algorithm,
        // run it before we compute the spanning max-content size with its own iterative algorithm for span up to N.
        self.compute_intrinsic_percentage(axis, &cells_by_span);
        let track_count = self.track_count(axis);
        for (current_span, cell_indices) in cells_by_span {
            // https://www.w3.org/TR/css-tables-3/#min-content-width-of-a-column-based-on-cells-of-span-up-to-n-n--1
            let mut min_contributions = (0..track_count)
                .map(|index| self.track_min(axis, index))
                .collect::<Vec<_>>();
            // https://www.w3.org/TR/css-tables-3/#max-content-width-of-a-column-based-on-cells-of-span-up-to-n-n--1
            let mut max_contributions = (0..track_count)
                .map(|index| self.track_max(axis, index))
                .collect::<Vec<_>>();
            let track_spacing = match axis {
                TrackAxis::Row => self.border_spacing_block(),
                TrackAxis::Column => self.border_spacing_inline(),
            };
            for cell_index in cell_indices {
                let cell = self.cells[cell_index];
                let start = Self::cell_index(cell, axis);
                let end = start + current_span;
                // Define the baseline max-content size as the sum of the max-content sizes based on cells of span up to N-1 of all columns that the cell spans.
                let baseline_max =
                    (start..end).fold(CssPixels::default(), |sum, index| sum + self.track_max(axis, index));
                let baseline_min =
                    (start..end).fold(CssPixels::default(), |sum, index| sum + self.track_min(axis, index));
                // Define the baseline border spacing as the sum of the horizontal border-spacing for any columns spanned by the cell, other than the one in which the cell originates.
                let spacing = track_spacing * (current_span - 1);
                // AD-HOC: The spec gives what the cell needs beyond the baseline max-content size to all the columns it
                //         spans, in proportion to their max-content sizes. Other browsers give it to the spanned columns
                //         that aren't constrained, and give a constrained column only what it needs itself, unless all
                //         the spanned columns are constrained.
                let unconstrained_tracks = (start..end)
                    .filter(|&index| axis == TrackAxis::Column && !self.columns[index].is_constrained)
                    .collect::<Vec<_>>();
                let growing_tracks = if unconstrained_tracks.is_empty() {
                    (start..end).collect::<Vec<_>>()
                } else {
                    unconstrained_tracks
                };
                let growing_max = growing_tracks
                    .iter()
                    .fold(CssPixels::default(), |sum, &index| sum + self.track_max(axis, index));
                // Each growing track takes its share of what the cell needs beyond the baseline max-content size, in
                // proportion to its max-content size. The shares are the differences between the rounded running totals
                // of those proportions, so that they always add up to all of it, however many tracks share it.
                // AD-HOC: The spec does not define behavior when baseline is zero. We distribute equally.
                //         This matches how undefined ratios are handled elsewhere.
                let mut growing_fractions_before = Vec::with_capacity(growing_tracks.len() + 1);
                growing_fractions_before.push(0.0);
                let mut fraction_so_far = 0.0;
                for &index in &growing_tracks {
                    fraction_so_far += if growing_max != CssPixels::default() {
                        self.track_max(axis, index).to_double() / growing_max.to_double()
                    } else {
                        1.0 / growing_tracks.len() as f64
                    };
                    growing_fractions_before.push(fraction_so_far);
                }
                let share_beyond_max = |index: usize, beyond_max: CssPixels| {
                    let Ok(position) = growing_tracks.binary_search(&index) else {
                        return CssPixels::default();
                    };
                    let running_total = |fraction: f64| CssPixels::nearest_value_for(fraction * beyond_max.to_double());
                    running_total(growing_fractions_before[position + 1])
                        - running_total(growing_fractions_before[position])
                };
                // Add contribution from all rows / columns, since we've weighted the gap to the desired spanned size by the the
                // ratio of the max-content size based on cells of span up to N-1 of the row / column to the baseline max-content width.
                for index in start..end {
                    // The contribution of the cell is the sum of:
                    // the min-content size of the column based on cells of span up to N-1
                    let mut min_contribution = self.track_min(axis, index);
                    // the product of:
                    // - the ratio of:
                    //   - the max-content size of the row / column based on cells of span up to N-1 of the row / column minus the
                    //     min-content size of the row / column based on cells of span up to N-1 of the row / column, to
                    //   - the baseline max-content size minus the baseline min-content size
                    //   or zero if this ratio is undefined, and
                    // - the outer min-content size of the cell minus the baseline min-content size and the baseline border spacing, clamped
                    //   to be at least 0 and at most the difference between the baseline max-content size and the baseline min-content size
                    let normalized = if baseline_max != baseline_min {
                        (self.track_max(axis, index) - self.track_min(axis, index)).to_double()
                            / (baseline_max - baseline_min).to_double()
                    } else {
                        0.0
                    };
                    let clamped = (Self::cell_min(cell, axis) - baseline_min - spacing)
                        .max(CssPixels::default())
                        .min(baseline_max - baseline_min);
                    min_contribution += CssPixels::nearest_value_for(normalized * clamped.to_double());
                    // the product of:
                    // - the ratio of the max-content size based on cells of span up to N-1 of the column to the baseline max-content size
                    // - the outer min-content size of the cell minus the baseline max-content size and baseline border spacing, or 0 if this is negative
                    min_contribution += share_beyond_max(
                        index,
                        (Self::cell_min(cell, axis) - baseline_max - spacing).max(CssPixels::default()),
                    );

                    // The contribution of the cell is the sum of:
                    // the max-content size of the column based on cells of span up to N-1
                    let mut max_contribution = self.track_max(axis, index);
                    // and the product of:
                    // - the ratio of the max-content size based on cells of span up to N-1 of the column to the baseline max-content size
                    // - the outer max-content size of the cell minus the baseline max-content size and the baseline border spacing, or 0 if this is negative
                    max_contribution += share_beyond_max(
                        index,
                        (Self::cell_max(cell, axis) - baseline_max - spacing).max(CssPixels::default()),
                    );
                    min_contributions[index] = min_contributions[index].max(min_contribution);
                    max_contributions[index] = max_contributions[index].max(max_contribution);
                }
            }
            for index in 0..track_count {
                // min-content size of a row / column based on cells of span up to N (N > 1) is
                // the largest of the min-content size of the row / column based on cells of span up to N-1 and
                // the contributions of the cells in the row / column whose rowSpan / colSpan is N
                self.set_track_min(axis, index, min_contributions[index]);
                // max-content size of a row / column based on cells of span up to N (N > 1) is
                // the largest of the max-content size based on cells of span up to N-1 and the contributions of
                // the cells in the row / column whose rowSpan / colSpan is N
                self.set_track_max(axis, index, max_contributions[index]);
            }
        }
    }

    fn compute_capmin(&mut self) -> CssPixels {
        // The caption width minimum (CAPMIN) is the largest of the table captions min-content contribution:
        // https://drafts.csswg.org/css-tables-3/#computing-the-table-width
        let basis = self.table_constraints.inline_basis();
        let mut capmin = CssPixels::default();
        for caption in self.matching_children(self.run.box_, |facts| facts.is_table_caption()) {
            let style = self.style(caption);
            let outer = |inner: CssPixels| {
                inner
                    + style.margin_left().to_px(basis)
                    + style.border_left_width()
                    + style.padding_left().to_px(basis)
                    + style.padding_right().to_px(basis)
                    + style.border_right_width()
                    + style.margin_right().to_px(basis)
            };
            // NB: The content inline size a fixed size of the caption gives it, if the size is fixed.
            let fixed_content_size = |size: &ComputedSize| {
                if !size.is_length_percentage() || size.contains_percentage() {
                    return None;
                }
                let size = size.to_px(basis);
                if style.box_sizing() != box_sizing::BORDER_BOX {
                    return Some(size);
                }
                Some(formatting_context::subtract_border_box_adjustment(
                    size,
                    style.border_left_width(),
                    style.padding_left().to_px(basis),
                    style.border_right_width(),
                    style.padding_right().to_px(basis),
                ))
            };
            let min_content = self.calculate_min_content_inline_size_of_caption(caption);
            let mut contribution = outer(min_content);
            let width = style.width();
            if let Some(mut preferred) = fixed_content_size(width) {
                if let Some(max_width) = fixed_content_size(style.max_width()) {
                    preferred = preferred.min(max_width);
                }
                let min_width = style.min_width();
                if let Some(min_width) = fixed_content_size(min_width) {
                    preferred = preferred.max(min_width);
                } else if min_width.is_min_content() || min_width.is_fit_content() {
                    preferred = preferred.max(min_content);
                } else if min_width.is_max_content() {
                    preferred = preferred.max(self.calculate_max_content_inline_size_of_caption(caption));
                }
                // https://drafts.csswg.org/css-sizing-3/#min-content-contribution
                // NB: A caption with a fixed width contributes that width, as content wider than it overflows it.
                contribution = outer(preferred);
            } else if width.is_max_content() {
                contribution = contribution.max(outer(self.calculate_max_content_inline_size_of_caption(caption)));
            }
            capmin = capmin.max(contribution);
        }
        capmin
    }

    /// The content inline size a calc-size() with a sizing keyword basis resolves to, given the content size of that
    /// keyword, or that size for a plain keyword. As for other boxes, the size is that of the box the box-sizing
    /// property names.
    /// https://drafts.csswg.org/css-values-5/#resolving-calc-size
    fn resolve_calc_size_of_keyword(
        &self,
        size: &ComputedSize,
        keyword_size: CssPixels,
        basis: CssPixels,
    ) -> CssPixels {
        let used = &self.table_box_cells;
        let collapsed = used.uses_collapsing_borders_model();
        let edges = used.border_box_left(collapsed) + used.border_box_right(collapsed);
        self.resolve_calc_size_of_keyword_with_edges(size, keyword_size, basis, edges)
    }

    /// As above, for the axis in which the borders and the padding of the table add up to `edges`.
    fn resolve_calc_size_of_keyword_with_edges(
        &self,
        size: &ComputedSize,
        keyword_size: CssPixels,
        basis: CssPixels,
        edges: CssPixels,
    ) -> CssPixels {
        let Some(calc_size) = size.calc_size() else {
            return keyword_size;
        };
        let edges = if self.style(self.run.box_).box_sizing() == box_sizing::BORDER_BOX {
            edges
        } else {
            CssPixels::default()
        };
        let resolved = crate::css::calc_size::resolve_calc_size(calc_size, Some(basis.to_double()), &|_| {
            (keyword_size + edges).to_double()
        });
        resolved.map_or(keyword_size, |resolved| {
            (CssPixels::nearest_value_for(resolved) - edges).max(CssPixels::default())
        })
    }

    fn resolve_inline_constraint(
        &mut self,
        constraint: &ComputedSize,
        grid_min: CssPixels,
        grid_max: CssPixels,
        basis: CssPixels,
    ) -> CssPixels {
        if constraint.is_min_content() {
            return self.resolve_calc_size_of_keyword(constraint, grid_min, basis);
        }
        if constraint.is_max_content() {
            return self.resolve_calc_size_of_keyword(constraint, grid_max, basis);
        }
        if constraint.is_fit_content() {
            let limit = if constraint.fit_content_available_space().is_some() {
                constraint.to_px(basis)
            } else {
                basis
            };
            return self.resolve_calc_size_of_keyword(constraint, grid_max.min(grid_min.max(limit)), basis);
        }
        // https://drafts.csswg.org/css-sizing-3/#stretch-fit-sizing
        // NB: The table wrapper box carries the margins, so a stretch size fills the basis with the table's border box.
        if constraint.is_stretch() {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            let stretch_fit_size =
                (basis - used.border_box_left(collapsed) - used.border_box_right(collapsed)).max(CssPixels::default());
            return self.resolve_calc_size_of_keyword(constraint, stretch_fit_size, basis);
        }
        // CSS Sizing says box-sizing:border-box applies length/percentage width/min-width/max-width constraints to
        // the border box. The table inline-size algorithm compares content inline sizes, so convert them before comparing.
        let mut resolved = constraint.to_px(basis);
        if self.style(self.run.box_).box_sizing() == box_sizing::BORDER_BOX {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            resolved -= used.border_box_left(collapsed) + used.border_box_right(collapsed);
        }
        resolved.max(CssPixels::default())
    }

    fn should_treat_max_inline_size_as_none(&self, available: AvailableSize) -> bool {
        self.sizing()
            .should_treat_max_inline_size_as_none(self.run.box_, available, self.table_constraints)
    }

    fn table_inline_size_measures(&mut self) -> TableInlineSizeMeasures {
        // Compute undistributable space due to border spacing: https://www.w3.org/TR/css-tables-3/#computing-undistributable-space.
        let spacing = self.total_border_spacing_inline();
        // The row/column-grid inline-size minimum (GRIDMIN) is the sum of the min-content inline size
        // of all the columns plus cell spacing or borders.
        let grid_min = self
            .columns
            .iter()
            .fold(CssPixels::default(), |sum, column| sum + column.min_size)
            + spacing;
        // The row/column-grid inline-size maximum (GRIDMAX) is the sum of the max-content inline size
        // of all the columns plus cell spacing or borders.
        let grid_max = self
            .columns
            .iter()
            .fold(CssPixels::default(), |sum, column| sum + column.max_size)
            + spacing;
        let capmin = self.compute_capmin();
        TableInlineSizeMeasures {
            spacing,
            grid_min,
            grid_max,
            capmin,
        }
    }

    fn used_table_inline_size(
        &mut self,
        available_inline: AvailableSize,
        measures: TableInlineSizeMeasures,
    ) -> CssPixels {
        // https://drafts.csswg.org/css-tables-3/#computing-the-table-width

        let TableInlineSizeMeasures {
            spacing,
            grid_min,
            grid_max,
            capmin,
        } = measures;
        let table_style = self.style(self.run.box_);
        // INTEROP: A table laid out in fixed mode with a percentage width fills whatever inline size its container
        //          offers, so it has an infinite max-content inline size, capped at a large value.
        const TABLE_MAX_INLINE_SIZE: i64 = 1_000_000;
        let max_content_inline_size = if self.fixed_layout
            && table_style.width().is_length_percentage()
            && table_style.width().contains_percentage()
        {
            CssPixels::from_integer(TABLE_MAX_INLINE_SIZE)
        } else {
            grid_max
        };
        // Percentages on 'width' and 'height' on the table are relative to the table wrapper box's containing block,
        // not the table wrapper box itself.
        let basis = self.table_constraints.inline_basis();
        // The used minimum inline size of a table is the greater of the resolved min-width, CAPMIN, and GRIDMIN.
        let mut used_min = grid_min.max(capmin);
        if !crate::layout::sizing_context::is_plain_auto(table_style.min_width()) {
            used_min = used_min.max(self.resolve_inline_constraint(table_style.min_width(), grid_min, grid_max, basis));
        }
        // https://drafts.csswg.org/css-flexbox-1/#flex-items
        // "[...] like width and height, the flex longhands apply to the table box as follows: the flex item's final
        // size is calculated by performing layout as if the distance between the table wrapper box's edges and the
        // table box's content edges were all part of the table box's border+padding area, and the table box were the
        // flex item."
        // NB: So once the flex container sizes the wrapper along the table's inline axis, the table fills that size,
        //     and its specified inline size only takes part in the flex base size, through the max-content inline size.
        //     The min-content inline size, which the automatic minimum size of the item comes from, ignores it.
        let width_is_flexed = self.forced_border_box_inline_size.is_some()
            || (available_inline == AvailableSize::MinContent && self.wrapper_is_flex_item_along_inline_axis());
        let width_is_auto_or_indefinite_percentage = width_is_flexed
            || table_style.width().is_auto()
            || (table_style.width().contains_percentage()
                && self.table_constraints.percentage_basis_inline_size.is_none());
        let mut used = if width_is_auto_or_indefinite_percentage {
            // If the table-root has 'width: auto', the used inline size is the greater of
            // min(GRIDMAX, the table’s containing block inline size), the used minimum inline size of the table.
            // NOTE: In normal layout the available inline size already is the wrapper's used inline size, which the
            //       parent context resolved with shrink-to-fit; filling it keeps the table and its
            //       wrapper consistent without reading the wrapper's state from here.
            let mut value = match available_inline {
                AvailableSize::MinContent => grid_min,
                AvailableSize::MaxContent => max_content_inline_size,
                AvailableSize::Definite(available)
                    if self.auto_table_inline_size == AutoTableInlineSize::FillsAvailableInlineSize =>
                {
                    available.max(used_min)
                }
                AvailableSize::Definite(available) => max_content_inline_size.min(available).max(used_min),
                AvailableSize::Indefinite => grid_max.max(used_min),
            };
            if !matches!(available_inline, AvailableSize::MinContent | AvailableSize::MaxContent) {
                // https://www.w3.org/TR/CSS22/tables.html#auto-table-layout
                // A percentage value for a column inline size is relative to the table inline size. If the table has
                // 'width: auto', a percentage represents a constraint on the column's inline size, which a UA should try to satisfy.
                for cell_index in 0..self.cells.len() {
                    let cell = self.cells[cell_index];
                    let cell_width = self.style(cell.box_).width();
                    if let Some(fraction) = cell_width.percentage_fraction() {
                        let mut adjusted = spacing;
                        let percentage = fraction * 100.0;
                        if percentage != 0.0 {
                            adjusted += CssPixels::nearest_value_for(
                                (100.0 / percentage * cell.outer_max_inline_size.to_double()).ceil(),
                            );
                        }
                        value = if let AvailableSize::Definite(available) = available_inline {
                            value.max(adjusted).min(available)
                        } else {
                            value.max(adjusted)
                        };
                    }
                }
                // AD-HOC: Whatever the percentage columns take of the table, the other columns have the rest for their
                //         max-content sizes, so the table grows until they fit in it. Once the percentages reach 100%,
                //         nothing is left for them, so the table fills its container. Other browsers do the same.
                let percentage_sum = self
                    .columns
                    .iter()
                    .filter(|column| column.has_intrinsic_percentage)
                    .map(|column| column.intrinsic_percentage)
                    .sum::<f64>()
                    .min(100.0);
                let non_percentage_max = self
                    .columns
                    .iter()
                    .filter(|column| !column.has_intrinsic_percentage)
                    .fold(CssPixels::default(), |sum, column| sum + column.max_size);
                if percentage_sum > 0.0 && non_percentage_max > CssPixels::default() {
                    if percentage_sum < 100.0 {
                        let needed = spacing
                            + CssPixels::nearest_value_for(
                                non_percentage_max.to_double() * 100.0 / (100.0 - percentage_sum),
                            );
                        value = match available_inline {
                            AvailableSize::Definite(available) => value.max(needed).min(available),
                            _ => value.max(needed),
                        };
                    } else if let AvailableSize::Definite(available) = available_inline {
                        value = value.max(available);
                    }
                }
            }
            value
        } else if table_style.width().is_max_content() {
            self.resolve_calc_size_of_keyword(table_style.width(), grid_max, basis)
        } else {
            // If the table-root’s width property has a computed value (resolving to the table inline size) other than auto,
            // the used inline size is the greater of the resolved table inline size and the used minimum inline size.
            let mut value = self
                .resolve_inline_constraint(table_style.width(), grid_min, grid_max, basis)
                .max(used_min);
            if !self.should_treat_max_inline_size_as_none(available_inline) {
                value = value.min(self.resolve_inline_constraint(table_style.max_width(), grid_min, grid_max, basis));
            }
            value
        };
        if !self.should_treat_max_inline_size_as_none(available_inline) {
            used = used.min(self.resolve_inline_constraint(table_style.max_width(), grid_min, grid_max, basis));
        }
        used.max(used_min)
    }

    /// Whether the table wrapper is a flex item whose main axis is the inline axis of the table.
    fn wrapper_is_flex_item_along_inline_axis(&self) -> bool {
        let wrapper = self.parent(self.run.box_);
        if wrapper.is_invalid()
            || !self.node_facts(wrapper).is_table_wrapper()
            || self.node_facts(wrapper).is_absolutely_positioned()
        {
            return false;
        }
        let container = self.parent(wrapper);
        if container.is_invalid() {
            return false;
        }
        let container_style = self.style(container);
        if !container_style.display().is_flex_inside()
            && container_style.display().inside != display_inside::_WEBKIT_BOX
        {
            return false;
        }
        let is_row_layout = matches!(
            container_style.effective_flex_direction(),
            flex_direction::ROW | flex_direction::ROW_REVERSE
        );
        let table_is_orthogonal = geometry::Frame::of(self.style(self.run.box_).writing_mode())
            .is_orthogonal_to(geometry::Frame::of(container_style.writing_mode()));
        is_row_layout != table_is_orthogonal
    }

    fn compute_table_inline_size(&mut self) {
        let measures = self.table_inline_size_measures();
        let available = if let Some(forced) = self.forced_border_box_inline_size {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            AvailableSize::definite(
                (forced - used.border_box_left(collapsed) - used.border_box_right(collapsed)).max(CssPixels::default()),
            )
        } else {
            self.available_space.inline_size
        };
        let used = self.used_table_inline_size(available, measures);
        self.table_box_cells.set_content_inline_size(used);
    }

    fn can_skip_row_intrinsic_measurement(&mut self) -> bool {
        for row_index in 0..self.rows.len() {
            if self.rows[row_index].is_collapsed {
                return false;
            }
            let style = self.style(self.rows[row_index].box_);
            if !style.height().is_auto()
                || !crate::layout::sizing_context::is_plain_auto(style.min_height())
                || !style.max_height().is_none()
            {
                return false;
            }
        }
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            if cell.row_span != 1 {
                return false;
            }
            let style = self.style(cell.box_);
            if !style.height().is_auto()
                || !crate::layout::sizing_context::is_plain_auto(style.min_height())
                || !style.max_height().is_none()
            {
                return false;
            }
        }
        true
    }

    pub(super) fn run_until_inline_size_calculation(&mut self, input: LayoutInput, skip_row_measurement: bool) {
        self.measure_tracks(input, skip_row_measurement);
        // Compute the inline size of the table.
        self.compute_table_inline_size();
    }

    fn measures_for_intrinsic_inline_sizes(&mut self, input: LayoutInput) -> TableInlineSizeMeasures {
        self.measure_tracks(
            LayoutInput {
                available_space: AvailableSpace {
                    inline_size: AvailableSize::MaxContent,
                    ..input.available_space
                },
                ..input
            },
            true,
        );
        self.table_inline_size_measures()
    }

    pub(super) fn content_inline_sizes(&mut self, input: LayoutInput) -> sizing_context::ContentSizes {
        let measures = self.measures_for_intrinsic_inline_sizes(input);
        sizing_context::ContentSizes {
            min: self.used_table_inline_size(AvailableSize::MinContent, measures),
            max: self.used_table_inline_size(AvailableSize::MaxContent, measures),
        }
    }

    fn max_inline_size_fits_content_to_unknown_containing_block_inline_size(&self) -> bool {
        let max_inline_size = self.style(self.run.box_).max_width();
        self.table_constraints.percentage_basis_inline_size.is_none()
            && max_inline_size.is_fit_content()
            && max_inline_size.fit_content_available_space().is_none()
    }

    fn used_table_inline_size_when_laid_out_at_intrinsic_inline_size(
        &mut self,
        intrinsic_sizing_constraint: AvailableSize,
        measures: TableInlineSizeMeasures,
    ) -> CssPixels {
        let intrinsic_inline_size = self.used_table_inline_size(intrinsic_sizing_constraint, measures);
        // NB: The specified inline size of a flexed table takes no part in its min-content inline size (see
        //     used_table_inline_size).
        let min_content_ignores_specified_inline_size =
            intrinsic_sizing_constraint == AvailableSize::MinContent && self.wrapper_is_flex_item_along_inline_axis();
        if min_content_ignores_specified_inline_size
            || self.max_inline_size_fits_content_to_unknown_containing_block_inline_size()
        {
            return intrinsic_inline_size;
        }
        self.used_table_inline_size(AvailableSize::Definite(intrinsic_inline_size), measures)
    }

    pub(super) fn border_box_inline_sizes(&mut self, input: LayoutInput) -> sizing_context::ContentSizes {
        let measures = self.measures_for_intrinsic_inline_sizes(input);
        let content_box_inline_sizes = sizing_context::ContentSizes {
            min: self
                .used_table_inline_size_when_laid_out_at_intrinsic_inline_size(AvailableSize::MinContent, measures),
            max: self
                .used_table_inline_size_when_laid_out_at_intrinsic_inline_size(AvailableSize::MaxContent, measures),
        };
        let table_used = &self.table_box_cells;
        let collapsed = table_used.uses_collapsing_borders_model();
        let border_box_inline_size = |content_inline_size: CssPixels| {
            table_used.border_box_left(collapsed) + content_inline_size + table_used.border_box_right(collapsed)
        };
        sizing_context::ContentSizes {
            min: border_box_inline_size(content_box_inline_sizes.min),
            max: border_box_inline_size(content_box_inline_sizes.max),
        }
    }

    fn measure_tracks(&mut self, input: LayoutInput, skip_row_measurement: bool) {
        self.available_space = input.available_space;
        // Determine the number of rows/columns the table requires.
        let table_grid = calculate_table_grid(self, self.run.box_, MissingTableCells::Include);
        self.cells = table_grid.cells;
        self.rows = table_grid.rows;
        self.columns = vec![Column::default(); table_grid.column_count];
        self.column_track_ranges = self.collect_column_track_ranges();
        for &range in &self.column_track_ranges {
            if self.column_is_collapsed(range.box_) {
                for index in range.start..range.end {
                    self.columns[index].is_collapsed = true;
                }
            }
        }

        // The containing block of every internal table box and caption is the table wrapper;
        // the table's own input carries the wrapper's constraints, and participant percentages
        // resolve against those. Percentage block sizes of participants only resolve once the table
        // itself has a non-auto block size.
        self.table_constraints = input.containing_block_constraints;
        let table_height_auto = self.style(self.run.box_).height().is_auto();
        self.participant_constraints = ContainingBlockConstraints {
            percentage_basis_inline_size: self.table_constraints.percentage_basis_inline_size,
            percentage_basis_block_size: if table_height_auto {
                None
            } else {
                self.table_constraints.percentage_basis_block_size
            },
            quirks_mode_percentage_basis_block_size: self.table_constraints.quirks_mode_percentage_basis_block_size,
        };
        let participant_preparation =
            if skip_row_measurement && self.style(self.run.box_).border_collapse() == BORDER_COLLAPSE_SEPARATE {
                // OPTIMIZATION: Wrapper inline sizing measures cell contents in isolated measurement runs and does not
                //               read the cells of rows or row groups in the separated-borders model.
                TableParticipantPreparation::CellsOfTableCellsOnly
            } else {
                TableParticipantPreparation::CellsOfEveryParticipant
            };
        self.prepare_table_participants(participant_preparation);
        self.border_conflict_resolution();

        // https://drafts.csswg.org/css-tables-3/#ROWMIN
        // ROWMIN is defined as the sum of the minimum block sizes of the rows after a first row layout pass.
        // NB: So the rows are measured once the columns have their used inline sizes (see compute_table_block_size),
        //     where each cell is laid out at the inline size it will have.
        // OPTIMIZATION: Row measurements are only needed when row block-size constraints or row spans can affect the
        //               later row distribution. Simple tables get their actual row block sizes from cell layout.
        self.needs_row_measurement = !skip_row_measurement && !self.can_skip_row_intrinsic_measurement();
        // Compute the minimum width of each column.
        self.compute_outer_content_sizes();
        self.compute_cell_measures();
        self.compute_table_measures(TrackAxis::Column);
    }

    /// The input the contents of the cell at `cell_index` are laid out with, with `sizing`.
    fn cell_layout_input(&self, cell_index: usize, sizing: RootSizingDirectives) -> LayoutInput {
        LayoutInput {
            available_space: self.cell_layouts[cell_index].inside_layout_input,
            containing_block_constraints: ContainingBlockConstraints::default(),
            sizing,
            participation: ParticipationInParentFormattingContext::Item,
        }
    }

    /// Lays out the contents of the cell at `cell_index` with `sizing`, in the cells and with the input this table
    /// keeps of it, and keeps what its layout hands back.
    fn layout_inside_cell(
        &mut self,
        run: &FormattingContextRun<'pass>,
        cell_index: usize,
        sizing: RootSizingDirectives,
    ) {
        let laid_out = formatting_context::layout_inside_child_with_input_cells(
            run,
            None,
            None,
            self.cells[cell_index].box_,
            self.cell_layout_input(cell_index, sizing),
            self.cell_layouts[cell_index].box_cells,
            None,
            false,
            // NB: A table cell is a containing block of its own to the percentage block insets of its descendants.
            run.percentage_block_insets_of_root_children_have_definite_basis(&self.table_box_cells),
        );
        self.take_in_cell_layout(run, cell_index, laid_out);
    }

    /// Lays out the contents of every cell with `sizing`, as layout_inside_cell() does, on more than one thread where
    /// there is enough to lay out, and hands each cell to `laid_out_cell` once its layout is kept, in order.
    fn layout_inside_every_cell(
        &mut self,
        run: &FormattingContextRun<'pass>,
        sizing: RootSizingDirectives,
        mut laid_out_cell: impl FnMut(&mut Self, usize),
    ) {
        let mut laid_out_ahead = self.lay_out_cells_ahead(run, sizing);
        for cell_index in 0..self.cells.len() {
            match laid_out_ahead.take(run, cell_index) {
                Some(laid_out) => self.take_in_cell_layout(run, cell_index, laid_out),
                None => self.layout_inside_cell(run, cell_index, sizing),
            }
            laid_out_cell(self, cell_index);
        }
    }

    fn lay_out_cells_ahead(
        &self,
        run: &FormattingContextRun<'pass>,
        sizing: RootSizingDirectives,
    ) -> formatting_context::ChildRunsLaidOutAhead {
        let percentage_block_insets_have_definite_basis =
            run.percentage_block_insets_of_root_children_have_definite_basis(&self.table_box_cells);
        let plan = |index: usize| {
            formatting_context::plan_child_run(
                run,
                self.cells[index].box_,
                self.cell_layout_input(index, sizing),
                self.cell_layouts[index].box_cells,
                percentage_block_insets_have_definite_basis,
            )
        };
        let mut cells = self
            .cells_to_fork(
                |index| matches!(plan(index), formatting_context::PlannedChildRun::Job(job) if job.reuses_stored_run()),
            )
            .into_iter();
        let first_miss = cells.find_map(|index| match plan(index) {
            formatting_context::PlannedChildRun::Job(job) if !job.reuses_stored_run() => Some((index, job)),
            _ => None,
        });
        let Some(first_miss) = first_miss else {
            return formatting_context::ChildRunsLaidOutAhead::default();
        };
        formatting_context::ChildRunsLaidOutAhead::lay_out_from_first_miss(
            run,
            first_miss,
            cells.map(|index| {
                (
                    index,
                    self.cells[index].box_,
                    self.cell_layouts[index].box_cells,
                    self.cell_layout_input(index, sizing),
                )
            }),
            percentage_block_insets_have_definite_basis,
        )
    }

    /// Keeps what the layout of the contents of the cell at `cell_index` handed back.
    fn take_in_cell_layout(
        &mut self,
        run: &FormattingContextRun<'pass>,
        cell_index: usize,
        laid_out: formatting_context::ChildLayout,
    ) {
        laid_out.report_percentage_block_size_dependency_of(run, self.cells[cell_index].box_);
        let layout = &mut self.cell_layouts[cell_index];
        layout.box_cells = laid_out.cells();
        layout.content_baselines = laid_out.baselines();
        layout.run_laid_out_abspos_contained_by_cell = laid_out.laid_out_abspos_contained_by_root();
        layout.contents_depend_on_percentage_block_size = laid_out.contents_depend_on_percentage_block_size();
        layout.placed = Some(laid_out.placed_child());
        layout.fragment_arrival = laid_out.into_fragment_arrival(run);
    }

    /// The baseline of a cell, from the top of its border box: "The baseline of a cell is the baseline of the first
    /// in-flow line box in the cell, or the first in-flow table-row in the cell, whichever comes first. If there is no
    /// such line box or table-row, the baseline is the bottom of content edge of the cell."
    /// https://www.w3.org/TR/CSS22/tables.html#height-layout
    /// The cell's own 'vertical-align' says where the cell goes in its row, not where its baseline is.
    fn cell_baseline(&self, cell_index: usize) -> CssPixels {
        let layout = &self.cell_layouts[cell_index];
        let cell_box = &layout.box_cells;
        let collapsed = cell_box.uses_collapsing_borders_model;
        cell_box.border_box_top(collapsed) + layout.content_baselines.first.unwrap_or(cell_box.content_block_size)
    }

    /// Whether the cell at `cell_index` takes part in aligning the baselines of its row.
    // INTEROP: Other engines have an empty cell leave the baseline of its row to the other cells.
    fn cell_has_content_to_align(&self, cell_index: usize) -> bool {
        let layout = &self.cell_layouts[cell_index];
        layout.content_baselines.first.is_some()
            || layout.box_cells.content_block_size > CssPixels::default()
            || self.run.pass.children(self.cells[cell_index].box_).any(|child| {
                let facts = self.node_facts(child);
                facts.is_box() && !facts.is_absolutely_positioned()
            })
    }

    /// Notes what a cell contributes to the baseline of its row (see row_baseline) and to the row's height (see
    /// grow_rows_to_aligned_cells).
    fn note_cell_in_row_baseline(&mut self, cell_index: usize, style: &StyleValues<'_>) {
        let cell = self.cells[cell_index];
        let cell_box = self.cell_layouts[cell_index].box_cells;
        let collapsed = cell_box.uses_collapsing_borders_model;
        let block_end_offset = cell_box.border_box_bottom(collapsed);
        let block_size = cell_box.border_box_block_size(collapsed);
        // NB: The mirror shift of the first baseline that cell_baseline takes as it is, where the cell has one.
        let content_baselines = self.cell_layouts[cell_index].content_baselines;
        let cell_mirror_shift = if content_baselines.first.is_some() {
            content_baselines.first_mirror_shift
        } else {
            CssPixels::default()
        };
        let has_content_to_align = self.cell_has_content_to_align(cell_index);
        let row = &mut self.rows[cell.row_index];
        if has_content_to_align && box_alignment::cell_alignment(*style) == box_alignment::CellAlignment::Baseline {
            if row.baseline.is_none_or(|baseline| cell.baseline > baseline) {
                row.baseline_mirror_shift = cell_mirror_shift;
            }
            row.baseline = Some(
                row.baseline
                    .map_or(cell.baseline, |baseline| baseline.max(cell.baseline)),
            );
            // A cell spanning several rows reaches into the rows below, not below the bottom of this one.
            if cell.row_span == 1 {
                row.max_cell_descent = row.max_cell_descent.max(block_size - cell.baseline);
            }
        }
        row.smallest_cell_block_end_offset = Some(
            row.smallest_cell_block_end_offset
                .map_or(block_end_offset, |offset| offset.min(block_end_offset)),
        );
    }

    /// The content block size with which the table's margin box fills its containing block, if that has a definite block
    /// size.
    /// https://drafts.csswg.org/css-sizing-3/#stretch-fit-sizing
    fn stretch_fit_table_block_size(&self) -> Option<CssPixels> {
        let basis = self.table_constraints.percentage_basis_block_size?;
        // NB: The table wrapper box carries the margins.
        let (margin_top, margin_bottom) = sizing_context::stretch_fit_block_margins(
            &self.run.pass,
            self.parent(self.run.box_),
            self.table_constraints.inline_basis(),
        );
        let used = &self.table_box_cells;
        let collapsed = used.uses_collapsing_borders_model();
        let edges = used.border_box_top(collapsed) + used.border_box_bottom(collapsed);
        let stretch_fit_size = (basis - margin_top - margin_bottom - edges).max(CssPixels::default());
        let height = self.style(self.run.box_).height();
        Some(self.resolve_calc_size_of_keyword_with_edges(height, stretch_fit_size, basis, edges))
    }

    fn compute_table_block_size(&mut self, run: &FormattingContextRun<'pass>) {
        // First pass of row block-size calculation:
        for row_index in 0..self.rows.len() {
            if self.rows[row_index].is_collapsed {
                self.rows[row_index].base_block_size = CssPixels::default();
                continue;
            }
            let height = self.style(self.rows[row_index].box_).height();
            if height.is_length() {
                // NOTE: A <length> block size resolves without a percentage basis.
                self.rows[row_index].base_block_size = self.rows[row_index]
                    .base_block_size
                    .max(height.to_px(CssPixels::default()));
            }
        }
        let cell_padding_basis = self.cell_padding_percentage_basis();
        let participant_block_basis = self.participant_constraints.block_basis();
        let collapsed = self.style(self.run.box_).border_collapse() != BORDER_COLLAPSE_SEPARATE;
        let inline_spacing = self.border_spacing_inline();
        // First pass of cells layout:
        // NB: Every cell is sized before the first is laid out, as the cells are laid out on more than one thread.
        let mut specified_outer_block_sizes = Vec::with_capacity(self.cells.len());
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            let style = self.style(cell.box_);
            let span_inline = (0..cell.column_span).fold(CssPixels::default(), |sum, index| {
                sum + self.columns[cell.column_index + index].used_inline_size
            });
            let mut cell_box = self.cell_box_with_resolved_sides(cell_index, collapsed, cell_padding_basis);
            // The row measures the cell's contents without a definite percentage block-size basis. The specified
            // cell height still contributes to the row minimum, and stretch_cells_to_their_rows resolves the contents
            // against the final height. Quirks mode keeps its percentage-height calculation.
            // https://drafts.csswg.org/css-tables-3/#row-layout
            if !self.node_facts(cell.box_).document_in_quirks_mode() || style.height().contains_percentage() {
                cell_box.has_definite_block_size = false;
            }
            // https://www.w3.org/TR/CSS22/tables.html#dynamic-effects
            // This value causes the entire row or column to be removed from the display, and the space normally taken
            // up by the row or column to be made available for other content.
            let hidden_by_collapsed_tracks =
                self.rows[cell.row_index].is_collapsed || self.visible_spanned_columns(cell) == 0;
            self.cell_layouts[cell_index]
                .fragment_facts
                .show
                .hidden_by_collapsed_tracks = hidden_by_collapsed_tracks;
            let height = style.height();
            let mut specified_outer_block_size = None;
            if !self.rows[cell.row_index].is_collapsed && height.is_length() {
                let offsets = cell_box.border_box_top(collapsed) + cell_box.border_box_bottom(collapsed);
                let cell_size = self.cell_specified_outer_block_size(
                    cell.box_,
                    &style,
                    height.to_px(participant_block_basis),
                    offsets,
                );
                cell_box.set_content_block_size(cell_size - offsets);
                specified_outer_block_size = Some(cell_size);
                // Only a cell that spans its row exclusively gives the row its specified block size (see below). A
                // cell spanning several rows reaches them through the row measures instead, as its minimum.
                if cell.row_span == 1 {
                    self.rows[cell.row_index].base_block_size =
                        self.rows[cell.row_index].base_block_size.max(cell_size);
                }
            }
            // Compute cell inline size as specified by https://www.w3.org/TR/css-tables-3/#bounding-box-assignment:
            // The position of any table cell, track, or track group is defined by the sums of its spanned columns and rows:
            // - the inline/block sizes of all spanned visible columns/rows
            // - the inline/block border spacing times the amount of spanned visible columns/rows minus one
            // (collapsed columns have no inline size, see remove_collapsed_columns).
            let cell_inline_size = span_inline + inline_spacing * self.visible_spanned_columns(cell).saturating_sub(1);
            // In fixed mode, columns are sized without regard to the padding and borders of cells that have no
            // specified inline size (https://www.w3.org/TR/css-tables-3/#width-distribution-in-fixed-mode), so a
            // column can be narrower than those. The cell still occupies exactly its columns, with an empty content
            // box, as in other engines: shrink its used padding and borders to fit, so that the box painted for the
            // cell stays within its columns. In auto mode, only percentage paddings, which resolve against zero while
            // the columns are measured, can be wider than the columns: the end padding shrinks to fit, and the start
            // padding keeps its used value.
            Self::shrink_cell_offsets_to_fit(&mut cell_box, collapsed, cell_inline_size, self.fixed_layout);
            cell_box.set_content_inline_size(
                cell_inline_size - cell_box.border_box_left(collapsed) - cell_box.border_box_right(collapsed),
            );

            let inner = cell_box.available_inner_space_or_constraints_from(self.available_space);
            let layout = &mut self.cell_layouts[cell_index];
            layout.inside_layout_input = inner;
            layout.pre_layout_content_block_size = cell_box.content_block_size;
            layout.box_cells = cell_box;
            specified_outer_block_sizes.push(specified_outer_block_size);
        }
        let sizing = RootSizingDirectives {
            content_block_size_after_run: geometry::ContentBlockSizeAfterRun::Automatic,
            ..RootSizingDirectives::default()
        };
        self.layout_inside_every_cell(run, sizing, |this, cell_index| {
            let cell = this.cells[cell_index];
            let cell_box = this.cell_layouts[cell_index].box_cells;
            if this.needs_row_measurement {
                // The outer min-content block size of a cell is the larger of its laid-out block size and its
                // specified one.
                let measured = cell_box
                    .border_box_block_size(collapsed)
                    .max(specified_outer_block_sizes[cell_index].unwrap_or_default());
                this.cells[cell_index].outer_min_block_size = measured;
                this.cells[cell_index].outer_max_block_size = measured;
            }
            this.cells[cell_index].baseline = this.cell_baseline(cell_index);
            // Implements https://www.w3.org/TR/css-tables-3/#computing-the-table-height

            // The minimum block size of a row is the maximum of:
            // - the computed block size (if definite, percentages being considered 0px) of its corresponding table row,
            // - the computed block size of each cell spanning the current row exclusively (if definite, percentages being treated as 0px), and
            // - the minimum block size (ROWMIN) required by the cells spanning the row.
            // Note that we've already applied the first rule at the top of the method.
            if !this.rows[cell.row_index].is_collapsed {
                if cell.row_span == 1 {
                    let size = cell_box.border_box_block_size(collapsed);
                    this.rows[cell.row_index].base_block_size = this.rows[cell.row_index].base_block_size.max(size);
                } else {
                    let row = &mut this.rows[cell.row_index];
                    row.max_row_span = row.max_row_span.max(cell.row_span as u32);
                }
                if !this.needs_row_measurement {
                    this.rows[cell.row_index].base_block_size = this.rows[cell.row_index]
                        .base_block_size
                        .max(this.rows[cell.row_index].min_size);
                }
                let style = this.style(cell.box_);
                this.note_cell_in_row_baseline(cell_index, &style);
            }
        });
        self.grow_rows_to_aligned_cells(|row| &mut row.base_block_size);

        if self.needs_row_measurement {
            self.initialize_row_content_sizes();
            self.initialize_row_measures();
            self.compute_table_measures(TrackAxis::Row);
            for row in &mut self.rows {
                if !row.is_collapsed {
                    row.base_block_size = row.base_block_size.max(row.min_size);
                }
            }
        }
        self.table_block_size = self
            .rows
            .iter()
            .fold(CssPixels::default(), |sum, row| sum + row.base_block_size);
        // https://drafts.csswg.org/css-tables-3/#computing-the-table-height
        // The height of a table is the sum of the row heights plus any cell spacing or borders.
        let visible_rows = self.rows.iter().filter(|row| !row.is_collapsed).count();
        let row_spacing = if visible_rows == 0 {
            CssPixels::default()
        } else {
            self.border_spacing_block() * (visible_rows + 1)
        };
        if let Some(minimum) = self.min_border_box_block_size_from_flex_item {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            let content_min =
                minimum - used.border_box_top(collapsed) - used.border_box_bottom(collapsed) - row_spacing;
            self.table_block_size = self.table_block_size.max(content_min);
        }
        let table_style = self.style(self.run.box_);
        // https://quirks.spec.whatwg.org/#the-percentage-height-calculation-quirk
        // NB: In quirks mode, a percentage block size of the table resolves against the nearest ancestor with a
        //     block size when its containing block has none.
        let block_basis = self.table_constraints.percentage_basis_block_size.unwrap_or_else(|| {
            if self.node_facts(self.run.box_).document_in_quirks_mode() {
                self.table_constraints
                    .quirks_mode_percentage_basis_block_size
                    .unwrap_or_default()
            } else {
                CssPixels::default()
            }
        });
        let border_box_offsets = if table_style.box_sizing() == box_sizing::BORDER_BOX {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            used.border_box_top(collapsed) + used.border_box_bottom(collapsed)
        } else {
            CssPixels::default()
        };
        // If the table has a `height` property other than auto, it is treated as a minimum block size for the
        // table grid, and will eventually be distributed to the rows if their collective minimum block size is smaller.
        // The table's `max-height` lowers that size, and its `min-height` raises it, as for the block size of any box.
        let mut specified = if table_style.height().is_stretch() {
            self.stretch_fit_table_block_size()
        } else {
            (!table_style.height().is_auto()).then(|| table_style.height().to_px(block_basis) - border_box_offsets)
        };
        // https://drafts.csswg.org/css-sizing-4/#aspect-ratio
        // NB: An auto block size follows from the inline size through the preferred aspect ratio. Like a specified
        //     block size, it only gives the table grid a minimum block size.
        if specified.is_none()
            && let Some(ratio) = self.node_facts(self.run.box_).preferred_aspect_ratio()
        {
            let used = &self.table_box_cells;
            let collapsed = used.uses_collapsing_borders_model();
            let inline_size = if table_style.box_sizing() == box_sizing::BORDER_BOX {
                used.border_box_inline_size(collapsed)
            } else {
                used.content_inline_size()
            };
            specified = Some(ratio.divide(inline_size) - border_box_offsets);
        }
        if let Some(size) = specified.as_mut()
            && table_style.max_height().is_length()
        {
            *size = (*size).min(table_style.max_height().to_px(block_basis) - border_box_offsets);
        }
        if !crate::layout::sizing_context::is_plain_auto(table_style.min_height()) {
            let minimum = table_style.min_height().to_px(block_basis) - border_box_offsets;
            specified = Some(specified.map_or(minimum, |size| size.max(minimum)));
        }
        if let Some(specified) = specified
            && !self.ignores_specified_block_size
        {
            self.table_block_size = self.table_block_size.max(specified - row_spacing);
        }
        // NB: A block size a flex container gives the table replaces its specified block size, but not its minimum.
        if self.ignores_specified_block_size && !crate::layout::sizing_context::is_plain_auto(table_style.min_height())
        {
            let minimum = table_style.min_height().to_px(block_basis) - border_box_offsets;
            self.table_block_size = self.table_block_size.max(minimum - row_spacing);
        }
        let table_percentage_basis = self.table_block_size + row_spacing;
        for row in &mut self.rows {
            // Reference size is the largest of
            // - its initial base block size and
            // - its new base block size (the one evaluated during the second layout pass, where percentages used in
            //   row groups, rows, and cells were resolved according to the table block size, instead of
            //   being ignored as 0px).

            // Assign reference size to base size. Later, the reference size might change to a larger value during
            // the second pass of rows layout.
            row.reference_block_size = row.base_block_size;
        }
        // NB: Percentage block sizes of rows and cells don't raise the reference sizes here. They are applied when the
        //     table block size is distributed to the rows (see distribute_block_size_to_rows), where a row grows to its
        //     percentage block size only as far as the table block size allows.
        for row in &mut self.rows {
            if row.is_collapsed {
                row.reference_block_size = CssPixels::default();
            }
        }
        self.table_percentage_basis = table_percentage_basis;
        // Second pass cells layout:
        // At this point, percentage cell block sizes can be resolved because the final table block size is calculated.
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            if !self.cell_has_resolvable_percentage_block_size(cell.box_) {
                continue;
            }
            let style = self.style(cell.box_);
            let mut cell_box = self.cell_layouts[cell_index].box_cells;
            let offsets = cell_box.border_box_top(collapsed) + cell_box.border_box_bottom(collapsed);
            let cell_size = self.cell_specified_outer_block_size(
                cell.box_,
                &style,
                style.height().to_px(table_percentage_basis),
                offsets,
            );
            cell_box.set_content_block_size(cell_size - offsets);
            self.cell_layouts[cell_index].pre_layout_content_block_size = cell_box.content_block_size;
            let span_inline = (0..cell.column_span).fold(CssPixels::default(), |sum, index| {
                sum + self.columns[cell.column_index + index].used_inline_size
            });
            cell_box.set_content_inline_size(
                span_inline - cell_box.border_box_left(collapsed) - cell_box.border_box_right(collapsed)
                    + inline_spacing * self.visible_spanned_columns(cell).saturating_sub(1),
            );
            let inner = cell_box.available_inner_space_or_constraints_from(self.available_space);
            self.cell_layouts[cell_index].inside_layout_input = inner;
            self.cell_layouts[cell_index].box_cells = cell_box;
            // The resolved size supplies the percentage basis for descendants. Keep the content's automatic size
            // for alignment within the rows, as in the first pass.
            self.layout_inside_cell(
                run,
                cell_index,
                RootSizingDirectives {
                    content_block_size_after_run: geometry::ContentBlockSizeAfterRun::Automatic,
                    ..RootSizingDirectives::default()
                },
            );
            self.cells[cell_index].baseline = self.cell_baseline(cell_index);
            if !self.rows[cell.row_index].is_collapsed {
                let border_size = self.cell_layouts[cell_index].box_cells.border_box_block_size(collapsed);
                self.rows[cell.row_index].reference_block_size =
                    self.rows[cell.row_index].reference_block_size.max(border_size);
                self.note_cell_in_row_baseline(cell_index, &style);
            }
        }
        self.grow_rows_to_aligned_cells(|row| &mut row.reference_block_size);
    }

    /// Makes each row at least as tall as its baseline-aligned cells reach once they are aligned. A cell whose
    /// baseline lies above the row's baseline is moved down to it (see cell_contents_block_offset), so the row must
    /// hold the row's baseline plus the largest descent below it: "First the cells that are aligned on their baseline
    /// are positioned. This will establish the baseline of the row. [...] The row now has a top, possibly a baseline,
    /// and a provisional height, which is the distance from the top to the lowest bottom of the cells positioned so
    /// far." https://www.w3.org/TR/CSS22/tables.html#height-layout
    fn grow_rows_to_aligned_cells(&mut self, block_size: impl Fn(&mut Row) -> &mut CssPixels) {
        for row in &mut self.rows {
            if row.is_collapsed {
                continue;
            }
            if let Some(baseline) = row.baseline {
                let reach = baseline + row.max_cell_descent;
                let size = block_size(row);
                *size = (*size).max(reach);
            }
        }
    }

    /// Shrinks the used padding, then the used borders, of a cell so that they fit within `inline_size`, the inline
    /// size of the columns the cell spans, or only its end padding unless `shrinks_start_padding_and_borders`. The end
    /// side goes first so that the content keeps its position relative to the start of the cell for as long as
    /// possible.
    fn shrink_cell_offsets_to_fit(
        cell_box: &mut used_values::RootInputCells,
        collapsed: bool,
        inline_size: CssPixels,
        shrinks_start_padding_and_borders: bool,
    ) {
        let excess = |cell_box: &used_values::RootInputCells| {
            cell_box.border_box_left(collapsed) + cell_box.border_box_right(collapsed) - inline_size
        };
        let shrinking_sides: &[bool] = if shrinks_start_padding_and_borders {
            &[false, true]
        } else {
            &[false]
        };
        for &is_start_side in shrinking_sides {
            let reduction = excess(cell_box)
                .min(if is_start_side {
                    cell_box.padding_left
                } else {
                    cell_box.padding_right
                })
                .max(CssPixels::default());
            let padding = if is_start_side {
                &mut cell_box.padding_left
            } else {
                &mut cell_box.padding_right
            };
            *padding -= reduction;
        }
        if !shrinks_start_padding_and_borders {
            return;
        }
        for is_start_side in [false, true] {
            let remaining = excess(cell_box);
            if remaining <= CssPixels::default() {
                return;
            }
            // In the collapsing border model the cell's share of a border is the part of it on its side of the grid
            // line (see BoxMetricCells::border_left_collapsed).
            let share = |cell_box: &used_values::RootInputCells| {
                if is_start_side {
                    cell_box.border_left_collapsed(collapsed)
                } else {
                    cell_box.border_right_collapsed(collapsed)
                }
            };
            let set_border = |cell_box: &mut used_values::RootInputCells, width: CssPixels| {
                if is_start_side {
                    cell_box.border_left = width;
                } else {
                    cell_box.border_right = width;
                }
            };
            let allowed = (share(cell_box) - remaining).max(CssPixels::default());
            let mut width = if collapsed { allowed * 2usize } else { allowed };
            set_border(cell_box, width);
            // The whole-pixel split can leave the share above the allowed size by up to a pixel.
            while share(cell_box) > allowed && width > CssPixels::default() {
                width = (width - CssPixels::from_integer(1)).max(CssPixels::default());
                set_border(cell_box, width);
            }
        }
    }

    /// The block size a row takes from its own percentage block size and those of the cells that span only that
    /// row, resolved against `basis`, if any of them has one. `cells_of_row` holds the indices of the cells that
    /// originate in the row.
    fn row_percentage_block_size(
        &self,
        row_index: usize,
        cells_of_row: &[usize],
        basis: CssPixels,
    ) -> Option<CssPixels> {
        let row_height = self.style(self.rows[row_index].box_).height();
        let mut size = row_height
            .percentage_fraction()
            .is_some()
            .then(|| row_height.to_px(basis));
        let collapsed = self.style(self.run.box_).border_collapse() != BORDER_COLLAPSE_SEPARATE;
        for &cell_index in cells_of_row {
            let cell = self.cells[cell_index];
            if cell.row_span != 1 {
                continue;
            }
            let style = self.style(cell.box_);
            if style.height().percentage_fraction().is_none() {
                continue;
            }
            let cell_box = &self.cell_layouts[cell_index].box_cells;
            let offsets = cell_box.border_box_top(collapsed) + cell_box.border_box_bottom(collapsed);
            let cell_size =
                self.cell_specified_outer_block_size(cell.box_, &style, style.height().to_px(basis), offsets);
            size = Some(size.map_or(cell_size, |size: CssPixels| size.max(cell_size)));
        }
        size
    }

    /// Whether neither a row nor any of its cells has a specified block size, so that its block size depends only on
    /// its contents. `cells_of_row` holds the indices of the cells that originate in the row.
    fn row_is_auto(&self, row_index: usize, cells_of_row: &[usize]) -> bool {
        // INTEROP: A calculation that mixes a percentage with a length, like calc(25% + 10px), counts as auto here, as
        //          in other engines.
        let acts_as_auto = |size: &ComputedSize| {
            size.is_auto() || (size.contains_percentage() && size.percentage_fraction().is_none())
        };
        acts_as_auto(self.style(self.rows[row_index].box_).height())
            && cells_of_row
                .iter()
                .all(|&cell_index| acts_as_auto(self.style(self.cells[cell_index].box_).height()))
    }

    /// Adds `amount` to the final block sizes of `rows`, in proportion to their current final block sizes, or in
    /// equal shares if they are all empty.
    fn grow_rows_proportionally(&mut self, rows: &[usize], amount: CssPixels) {
        let total = rows.iter().fold(CssPixels::default(), |sum, &index| {
            sum + self.rows[index].final_block_size
        });
        let weights = rows
            .iter()
            .map(|&index| {
                if total > CssPixels::default() {
                    self.rows[index].final_block_size.to_double()
                } else {
                    1.0
                }
            })
            .collect::<Vec<_>>();
        let total_weight: f64 = weights.iter().sum();
        // Hand out cumulative shares so that the rounded increments add up to exactly `amount`.
        let mut accumulated_weight = 0.0;
        let mut distributed = CssPixels::default();
        for (&index, weight) in rows.iter().zip(weights) {
            accumulated_weight += weight;
            let target = CssPixels::nearest_value_for(amount.to_double() * accumulated_weight / total_weight);
            self.rows[index].final_block_size += target - distributed;
            distributed = target;
        }
    }

    // NB: The specification's distribution of the table block size to the rows
    //     (https://drafts.csswg.org/css-tables-3/#distributing-height-to-rows) is not what browsers do, and is
    //     unresolved (https://github.com/w3c/csswg-drafts/issues/4418).
    // INTEROP: Rows keep their reference sizes, and the rest of the table block size goes first to rows with a
    //          percentage block size, in row order, each growing to at most that size. What remains then goes to the
    //          rows whose block size depends only on their contents, in proportion to their block sizes, or else to
    //          all rows in proportion to their block sizes. When the table has rows outside of header and footer
    //          groups, only those rows grow, and their percentages resolve against their share of the table.
    fn distribute_block_size_to_rows(&mut self) {
        let visible = self.rows.iter().filter(|row| !row.is_collapsed).count();
        if visible == 0 {
            return;
        }
        for row in &mut self.rows {
            row.final_block_size = if row.is_collapsed {
                CssPixels::default()
            } else {
                row.reference_block_size
            };
        }
        let sum = self
            .rows
            .iter()
            .fold(CssPixels::default(), |sum, row| sum + row.final_block_size);
        if self.table_block_size <= sum {
            self.table_block_size = sum;
        } else {
            let mut excess = self.table_block_size - sum;
            let mut cells_by_row = vec![Vec::new(); self.rows.len()];
            for (cell_index, cell) in self.cells.iter().enumerate() {
                cells_by_row[cell.row_index].push(cell_index);
            }
            // NB: Only the first header group and the first footer group are rendered as such, and the rows are in
            //     layout order, which puts them first and last (see row_containers_in_layout_order). Any other header
            //     or footer group acts as an ordinary row group.
            let row_group_if = |row: Option<&Row>, is_group: fn(&NodeFacts) -> bool| {
                row.map(|row| self.parent(row.box_))
                    .filter(|&parent| is_group(&self.node_facts(parent)))
            };
            let header_group = row_group_if(self.rows.first(), |facts| facts.is_table_header_group());
            let footer_group = row_group_if(self.rows.last(), |facts| facts.is_table_footer_group());
            let body_rows = (0..self.rows.len())
                .filter(|&index| {
                    if self.rows[index].is_collapsed {
                        return false;
                    }
                    let parent = Some(self.parent(self.rows[index].box_));
                    parent != header_group && parent != footer_group
                })
                .collect::<Vec<_>>();
            let (growing_rows, percentage_basis) = if body_rows.is_empty() || body_rows.len() == visible {
                let rows = (0..self.rows.len())
                    .filter(|&index| !self.rows[index].is_collapsed)
                    .collect::<Vec<_>>();
                (rows, self.table_percentage_basis)
            } else {
                let body_sum = body_rows.iter().fold(CssPixels::default(), |sum, &index| {
                    sum + self.rows[index].final_block_size
                });
                (body_rows, body_sum + excess)
            };
            for &index in &growing_rows {
                if excess <= CssPixels::default() {
                    break;
                }
                if let Some(size) = self.row_percentage_block_size(index, &cells_by_row[index], percentage_basis) {
                    let growth = (size - self.rows[index].final_block_size)
                        .max(CssPixels::default())
                        .min(excess);
                    self.rows[index].final_block_size += growth;
                    excess -= growth;
                }
            }
            if excess > CssPixels::default() {
                let auto_rows = growing_rows
                    .iter()
                    .copied()
                    .filter(|&index| self.row_is_auto(index, &cells_by_row[index]))
                    .collect::<Vec<_>>();
                if auto_rows.is_empty() {
                    self.grow_rows_proportionally(&growing_rows, excess);
                } else {
                    self.grow_rows_proportionally(&auto_rows, excess);
                }
            }
        }
        // Add undistributable space due to border spacing: https://www.w3.org/TR/css-tables-3/#computing-undistributable-space.
        let spacing = self.border_spacing_block();
        self.table_block_size += (visible + 1) * spacing;
    }

    fn set_background_overflow(&self, node: Node, overflow: geometry::Sides) {
        if let Some(fragments) = self.run.fragments
            && overflow != geometry::Sides::default()
        {
            let physical = overflow.in_frame(self.run.pass.frame, geometry::Frame::PHYSICAL);
            fragments.update_fragment_payload_of(node, |payload| {
                payload.set(fragment_tree::FcPayload::TableBackgroundOverflow(physical));
            });
        }
    }

    fn position_row_boxes(&mut self) {
        // NB: Only a table with visible rows has border spacing in the block axis, see compute_table_block_size().
        let block_spacing = if self.rows.iter().all(|row| row.is_collapsed) {
            CssPixels::default()
        } else {
            self.border_spacing_block()
        };
        let inline_spacing = self.border_spacing_inline();
        let table_used = &self.table_box_cells;
        let inline_offset = table_used.border_box_left(table_used.uses_collapsing_borders_model()) + inline_spacing;
        let first_row_offset = self.table_box_content_block_offset_in_wrapper + block_spacing;
        self.row_offsets = grid_line_offsets(self.rows.iter().map(|row| {
            if row.is_collapsed {
                CssPixels::default()
            } else {
                row.final_block_size + block_spacing
            }
        }));
        let row_inline_size = self
            .columns
            .iter()
            .fold(CssPixels::default(), |sum, column| sum + column.used_inline_size)
            + inline_spacing * self.visible_column_count().saturating_sub(1);

        let mut next_group_start = 0;
        let mut row_ranges_of_row_groups = self.row_ranges_of_row_groups().into_iter().peekable();
        for (group, group_box) in &self.row_group_boxes {
            let group = *group;
            let rows_of_group = row_ranges_of_row_groups
                .next_if(|(group_of_rows, _)| *group_of_rows == group)
                .map_or(next_group_start..next_group_start, |(_, rows)| rows);
            next_group_start = rows_of_group.end;
            let group_block_offset = first_row_offset + self.row_offsets[rows_of_group.start];
            let inline_size = if rows_of_group.is_empty() {
                CssPixels::default()
            } else {
                row_inline_size
            };
            group_box
                .cells
                .set_content_block_size(self.spanned_row_size(rows_of_group.clone()));
            group_box.cells.set_content_inline_size(inline_size);
            let offset = self.place_participant(
                group,
                group_box,
                Default::default(),
                Default::default(),
                FfiCssPixelPoint {
                    x: inline_offset,
                    y: group_block_offset,
                },
            );
            if offset != FfiCssPixelPoint::default() {
                for row in &mut self.rows[rows_of_group] {
                    row.relative_offset = offset;
                }
            }
        }
        debug_assert!(
            row_ranges_of_row_groups.next().is_none(),
            "the row groups lay out their rows in the order of the groups"
        );
        for index in 0..self.rows.len() {
            let row = &self.rows[index];
            if row.max_row_span > 1 {
                let bottom = self.row_offsets[index + row.max_row_span as usize] - self.row_offsets[index + 1];
                self.set_background_overflow(
                    row.box_,
                    geometry::Sides {
                        bottom,
                        ..Default::default()
                    },
                );
            }
            let row_box = &self.row_boxes[index];
            row_box.cells.set_content_block_size(row.final_block_size);
            row_box.cells.set_content_inline_size(row_inline_size);
            let offset = self.place_participant(
                row.box_,
                row_box,
                Default::default(),
                row.relative_offset,
                FfiCssPixelPoint {
                    x: inline_offset,
                    y: first_row_offset + self.row_offsets[index],
                },
            );
            self.rows[index].relative_offset = offset;
        }
        let total = block_spacing + self.row_offsets[self.rows.len()] - table_used.padding_top();
        self.table_block_size = self.table_block_size.max(total);
    }

    /// Whether the block size of a cell is definite once the rows are sized, so that its contents resolve percentage
    /// block sizes against it.
    // INTEROP: CSS 2.1 leaves this undefined. Like other engines, the cell's block size is definite when the cell has a
    //          length block size, or when the table has a computed block size other than auto (even a percentage
    //          that acts as auto) and the rows gave the cell a block size other than the one its contents gave it. A
    //          block size the row specifies alone doesn't make it definite.
    fn cell_block_size_is_definite_after_row_sizing(&self, cell_index: usize, collapsed: bool) -> bool {
        let cell = self.cells[cell_index];
        if self.style(cell.box_).height().is_length() {
            return true;
        }
        !self.style(self.run.box_).height().is_auto()
            && self.compute_row_content_block_size(cell)
                != self.cell_layouts[cell_index].box_cells.border_box_block_size(collapsed)
    }

    /// Stretches each cell to the rows it spans and aligns its contents in them: the table moves the contents as it
    /// places the cell, or, where the cell's run laid out the absolutely positioned boxes the cell contains, lays the
    /// cell out again at its stretched size with its contents moved, for those boxes to be laid out against it.
    fn stretch_cells_to_their_rows(&mut self, run: &FormattingContextRun<'pass>) {
        let collapsed = self.style(self.run.box_).border_collapse() != BORDER_COLLAPSE_SEPARATE;
        let mut relaid_out_any_cell = false;
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            if self.cell_layouts[cell_index].contents_depend_on_percentage_block_size
                && self.cell_block_size_is_definite_after_row_sizing(cell_index, collapsed)
            {
                // Lay the contents out again with the final block size of the cell as their percentage basis.
                let mut cell_box = self.cell_layouts[cell_index].box_cells;
                let offsets = cell_box.border_box_top(collapsed) + cell_box.border_box_bottom(collapsed);
                cell_box.set_content_block_size(self.compute_row_content_block_size(cell) - offsets);
                cell_box.has_definite_block_size = true;
                let layout = &mut self.cell_layouts[cell_index];
                layout.inside_layout_input = cell_box.available_inner_space_or_constraints_from(self.available_space);
                layout.pre_layout_content_block_size = cell_box.content_block_size;
                layout.box_cells = cell_box;
                self.layout_inside_cell(
                    run,
                    cell_index,
                    RootSizingDirectives {
                        content_block_size_after_run: geometry::ContentBlockSizeAfterRun::Automatic,
                        ..RootSizingDirectives::default()
                    },
                );
                self.cells[cell_index].baseline = self.cell_baseline(cell_index);
                relaid_out_any_cell = true;
            }
        }
        // The contents laid out again can put a cell's baseline elsewhere, so the rows take their baselines from the
        // cells as they are now, before any cell is aligned on one.
        if relaid_out_any_cell {
            for row in &mut self.rows {
                row.baseline = None;
                row.baseline_mirror_shift = CssPixels::default();
                row.max_cell_descent = CssPixels::default();
                row.smallest_cell_block_end_offset = None;
            }
            for cell_index in 0..self.cells.len() {
                let cell = self.cells[cell_index];
                if !self.rows[cell.row_index].is_collapsed {
                    let style = self.style(cell.box_);
                    self.note_cell_in_row_baseline(cell_index, &style);
                }
            }
        }
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            let laid_out = self.cell_layouts[cell_index].box_cells;
            let free_space = self.compute_row_content_block_size(cell) - laid_out.border_box_block_size(collapsed);
            let contents_block_offset = self.cell_contents_block_offset(cell_index, free_space);
            let stretched_content_block_size = laid_out.content_block_size + free_space;
            let layout = &mut self.cell_layouts[cell_index];
            if !layout.run_laid_out_abspos_contained_by_cell
                || (free_space == CssPixels::default() && contents_block_offset == CssPixels::default())
            {
                layout.box_cells.set_content_block_size(stretched_content_block_size);
                layout.contents_block_offset = contents_block_offset;
                continue;
            }
            layout
                .box_cells
                .set_content_block_size(layout.pre_layout_content_block_size);
            self.layout_inside_cell(
                run,
                cell_index,
                RootSizingDirectives {
                    content_block_size_after_run: geometry::ContentBlockSizeAfterRun::Given(
                        stretched_content_block_size,
                    ),
                    table_cell_contents_block_offset: contents_block_offset,
                    ..RootSizingDirectives::default()
                },
            );
        }
    }

    /// How far the contents of the cell at `cell_index` move down to align them in the rows it spans, which leave
    /// `free_space` beside its border box.
    fn cell_contents_block_offset(&self, cell_index: usize, free_space: CssPixels) -> CssPixels {
        let cell = self.cells[cell_index];
        // An anonymous cell around a flex or grid container (such as a <td> with display: flex, which CSS Tables 3
        // wraps in one) aligns the container at its top, so that the container aligns its children itself.
        if self.anonymous_cell_wraps_flex_or_grid(cell) {
            return CssPixels::default();
        }
        match box_alignment::cell_alignment(self.style(cell.box_)) {
            // The baseline of the cell is put at the same height as the baseline of the first of the rows it spans.
            box_alignment::CellAlignment::Baseline if !self.cell_has_content_to_align(cell_index) => {
                CssPixels::default()
            }
            box_alignment::CellAlignment::Baseline => {
                self.rows[cell.row_index].baseline.unwrap_or(cell.baseline) - cell.baseline
            }
            box_alignment::CellAlignment::Content(alignment) => {
                alignment.offset(free_space, box_alignment::OverflowSafety::Safe)
            }
        }
    }

    // https://drafts.csswg.org/css-tables-3/#bounding-box-assignment
    fn spanned_row_size(&self, rows: Range<usize>) -> CssPixels {
        // Each visible row contributes its trailing spacing to the grid offsets. Only the spacing inside the span
        // belongs to the cell or row group, and a span of collapsed rows has no spacing at all.
        (self.row_offsets[rows.end] - self.row_offsets[rows.start] - self.border_spacing_block())
            .max(CssPixels::default())
    }

    fn compute_row_content_block_size(&self, cell: TableCell) -> CssPixels {
        if cell.row_span == 1 {
            return self.row_boxes[cell.row_index].cells.content_block_size();
        }
        self.spanned_row_size(cell.row_index..cell.row_index + cell.row_span)
    }

    fn anonymous_cell_wraps_flex_or_grid(&self, cell: TableCell) -> bool {
        if !self.node_facts(cell.box_).is_anonymous() {
            return false;
        }
        let child = self.first_child(cell.box_);
        if child.is_invalid() || !self.next_sibling(child).is_invalid() {
            return false;
        }
        let facts = self.node_facts(child);
        facts.is_box() && (facts.display().is_flex_inside() || facts.display().is_grid_inside())
    }

    fn position_cell_boxes(&mut self) -> BTreeMap<usize, usize> {
        let mut column_span_ends = BTreeMap::new();
        let collapsed = self.style(self.run.box_).border_collapse() != BORDER_COLLAPSE_SEPARATE;
        let table_box = self.table_box_cells();
        let inset_percentage_basis = geometry::LogicalSize {
            inline_size: table_box.content_inline_size(),
            block_size: table_box.content_block_size(),
        };
        let percentage_block_insets_have_definite_basis = self
            .run
            .percentage_block_insets_of_root_children_have_definite_basis(&table_box);
        for cell_index in 0..self.cells.len() {
            let cell = self.cells[cell_index];
            let cell_box = self.cell_layouts[cell_index].box_cells;
            if cell.column_span > 1 && !self.column_track_ranges.is_empty() {
                let end = column_span_ends.entry(cell.column_index).or_insert(0);
                *end = (*end).max(cell.column_index + cell.column_span);
            }
            let row_content_offset = self.row_boxes[cell.row_index].content_offset.get();
            // Compute cell position as specified by https://www.w3.org/TR/css-tables-3/#bounding-box-assignment:
            // left/top location is the sum of:
            // - for top: the height reserved for top captions (including margins), if any
            // - the padding-left/padding-top and border-left-width/border-top-width of the table
            // - the border spacing after each visible column before the cell (in its column's offset)
            let x = row_content_offset.x
                + cell_box.border_box_left(collapsed)
                + self.column_offsets[self
                    .physical_columns(cell.column_index..cell.column_index + cell.column_span)
                    .start];
            let y = row_content_offset.y + cell_box.border_box_top(collapsed);
            // A relatively positioned cell is offset from where the table places it, as any in-flow box is.
            let insets = abspos_engine::compute_inset_native(
                &self.run,
                cell.box_,
                &table_box,
                inset_percentage_basis,
                percentage_block_insets_have_definite_basis,
            );
            let layout = &mut self.cell_layouts[cell_index];
            let mut placed_cell = layout.placed.take().expect("a cell is laid out before it is placed");
            placed_cell.geometry.cells = cell_box;
            // https://drafts.csswg.org/css-position-3/#relative-position
            // If specified on a table-row-group, table-header-group, table-footer-group, or table-row box the shift
            // affects all the contents of the box, including all table cells that originate in the affected row,
            // but not those that don't.
            let placed_cell = placed_cell
                .with_relative_ancestor_offset(self.rows[cell.row_index].relative_offset)
                .with_fragment_facts(layout.fragment_facts)
                .with_in_flow_box_insets(insets)
                .with_contents_shift(FfiCssPixelPoint {
                    x: CssPixels::default(),
                    y: layout.contents_block_offset,
                });
            formatting_context::place_child(
                &self.run,
                cell.box_,
                placed_cell,
                FfiCssPixelPoint { x, y },
                None,
                layout.fragment_arrival.take(),
            );
        }
        column_span_ends
    }

    /// Positions the table-column-group and table-column boxes over the cells of their columns. Their backgrounds
    /// are painted in the area of those cells but positioned relative to the column or column group box:
    /// "Each column group extends from the top of the cells in the top row to the bottom of the cells on the bottom
    /// row and from the left edge of its leftmost column to the right edge of its rightmost column. [...] Each
    /// column is as tall as the column groups and as wide as a normal (single-column-spanning) cell in the column."
    /// https://www.w3.org/TR/CSS22/tables.html#table-layers
    fn position_column_boxes(&mut self, column_span_ends: &BTreeMap<usize, usize>) {
        let inline_spacing = self.border_spacing_inline();
        let block_spacing = self.border_spacing_block();
        let table_used = &self.table_box_cells;
        let inline_offset = table_used.border_box_left(table_used.uses_collapsing_borders_model()) + inline_spacing;

        // The rows were positioned by position_row_boxes(): the columns extend from the first row to the end of
        // the last one.
        let block_start = self.row_boxes.first().map_or(
            self.table_box_content_block_offset_in_wrapper + block_spacing,
            |row_box| row_box.content_offset.get().y,
        );
        let block_size = self.spanned_row_size(0..self.rows.len());

        // A range of columns spans the border spacing between them but not the spacing around them.
        let column_offsets = &self.column_offsets;
        // Columns are assigned to grid columns in tree order, like the cells they contain (see
        // collect_column_track_ranges()). A column group is placed before its columns: a table-column-group box is the
        // containing block of its columns, so they are positioned relative to it. So the placements come in the
        // order of column_boxes(), and each column refers to the placement of its group by its index.
        let mut placements: Vec<(Node, Option<usize>, usize, usize)> = Vec::new();
        let mut group_placement: Option<usize> = None;
        for &range in &self.column_track_ranges {
            match range.group {
                Some(group) => match group_placement {
                    Some(index) if placements[index].0 == group => placements[index].3 = range.end,
                    _ => {
                        group_placement = Some(placements.len());
                        placements.push((group, None, range.start, range.end));
                    }
                },
                None => group_placement = None,
            }
            if !range.is_group_without_columns() {
                placements.push((range.box_, group_placement, range.start, range.end));
            }
        }
        debug_assert_eq!(placements.len(), self.column_group_and_column_boxes.len());
        for (placement_index, (node, group_placement, start, end)) in placements.into_iter().enumerate() {
            let mut overflow = geometry::Sides::default();
            if !column_span_ends.is_empty()
                && let Some(&span_end) = column_span_ends.range(start..end).map(|(_, end)| end).max()
                && span_end > end
            {
                let extra = self.physical_columns(end..span_end);
                let width = column_offsets[extra.end] - column_offsets[extra.start];
                if self.is_right_to_left() {
                    overflow.left = width;
                } else {
                    overflow.right = width;
                }
                self.set_background_overflow(node, overflow);
            }
            let inline_size = if (start..end).any(|index| !self.columns[index].is_collapsed) {
                let columns = self.physical_columns(start..end);
                column_offsets[columns.end] - column_offsets[columns.start] - inline_spacing
            } else {
                CssPixels::default()
            };
            let fragment_facts = run_state::FragmentFactsDecidedByParent {
                show: fragment_tree::ParentShowFacts {
                    table_column_index: start as u32,
                    table_column_span: (end - start) as u32,
                    ..fragment_tree::ParentShowFacts::default()
                },
                ..run_state::FragmentFactsDecidedByParent::default()
            };
            let (column_node, column_box) = &self.column_group_and_column_boxes[placement_index];
            debug_assert!(
                *column_node == node,
                "a column is placed in the order of column_boxes()"
            );
            let used = &column_box.cells;
            used.set_content_inline_size(inline_size);
            used.set_content_block_size(block_size);
            let mut x = inline_offset + column_offsets[self.physical_columns(start..end).start];
            let mut y = block_start;
            if let Some((group, group_box)) =
                group_placement.map(|group_placement| &self.column_group_and_column_boxes[group_placement])
                && self.run.pass.in_flow_containing_block(node) == *group
            {
                let group_offset = group_box.content_offset.get();
                x -= group_offset.x;
                y -= group_offset.y;
            }
            self.place_participant(
                node,
                column_box,
                fragment_facts,
                Default::default(),
                FfiCssPixelPoint { x, y },
            );
        }
    }

    /// The baseline of a row, from its top. The baseline-aligned cells "are positioned so their baselines align. This
    /// will establish the baseline of the row." and "If a row has no cell box aligned to its baseline, the baseline
    /// of that row is the bottom content edge of the lowest cell in the row."
    /// https://www.w3.org/TR/CSS22/tables.html#height-layout
    fn row_baseline(&self, row_index: usize) -> CssPixels {
        let row = &self.rows[row_index];
        if let Some(baseline) = row.baseline {
            return baseline;
        }
        // Every cell is as tall as its row, so the lowest content edge lies above the row's bottom by the smallest
        // bottom padding and border among its cells. A row without cells has its baseline at its top, as in Blink.
        row.smallest_cell_block_end_offset
            .map_or(CssPixels::default(), |offset| {
                (row.final_block_size - offset).max(CssPixels::default())
            })
    }

    /// Derives the baselines of the table box, which are what the table exports to outside consumers (e.g. an
    /// inline-table participating in a line box): "The baseline of an 'inline-table' is the baseline of the first row of
    /// the table." (https://www.w3.org/TR/CSS22/tables.html#height-layout) and its last baseline is that of its last row.
    /// Rows are positioned in the coordinate space of the table wrapper (see position_row_boxes), so the baselines are
    /// made relative to the content box of the table box here.
    fn derive_table_box_baselines(&self) {
        let arena = self.run.pass.arena();
        if arena.element_adjustment_facts(arena.dom_node_style_node(self.run.box_))
            & element_adjustment_fact::IS_MATHML_MTABLE
            != 0
        {
            let baseline = math_formatting_context::table_baseline(&self.style(self.run.box_), self.table_box_cells());
            self.derived_baselines_of_root_box.set(DerivedBaselines {
                first: Some(baseline),
                last: Some(baseline),
                inline_alignment: Some(baseline),
                ..Default::default()
            });
            return;
        }

        let baseline_in_wrapper =
            |row_index: usize| self.row_boxes[row_index].content_offset.get().y + self.row_baseline(row_index);
        // Collapsed rows are removed from the display (https://www.w3.org/TR/CSS22/tables.html#dynamic-effects).
        let visible_rows = (0..self.rows.len())
            .filter(|&row_index| !self.rows[row_index].is_collapsed)
            .collect::<Vec<_>>();
        let content_block_offset = self.table_box_content_block_offset_in_wrapper;
        self.derived_baselines_of_root_box.set(DerivedBaselines {
            inline_alignment: None,
            first: visible_rows
                .first()
                .map(|&row_index| baseline_in_wrapper(row_index) - content_block_offset),
            last: visible_rows
                .last()
                .map(|&row_index| baseline_in_wrapper(row_index) - content_block_offset),
            first_mirror_shift: visible_rows.first().map_or_else(CssPixels::default, |&row_index| {
                self.rows[row_index].baseline_mirror_shift
            }),
            last_mirror_shift: visible_rows.last().map_or_else(CssPixels::default, |&row_index| {
                self.rows[row_index].baseline_mirror_shift
            }),
            inline_alignment_mirror_shift: CssPixels::default(),
        });
    }

    fn run(&mut self, run: &FormattingContextRun<'pass>, input: LayoutInput, inline_layout: Option<TableInlineLayout>) {
        self.available_space = input.available_space;
        self.min_border_box_block_size_from_flex_item = input.sizing.forced_min_border_box_block_size.get();
        self.ignores_specified_block_size = input.sizing.table_ignores_specified_block_size;
        self.forced_border_box_inline_size = input.sizing.forced_table_box_border_box_inline_size.get();
        self.table_box_content_block_offset_in_wrapper = input
            .sizing
            .table_box_content_block_offset_in_wrapper
            .get()
            .unwrap_or_default();
        if inline_layout.is_none_or(|layout| !self.reuse_inline_layout(input.clone(), layout)) {
            self.run_until_inline_size_calculation(input, false);
        }
        if matches!(
            self.available_space.inline_size,
            AvailableSize::MinContent | AvailableSize::MaxContent
        ) && !matches!(
            self.available_space.block_size,
            AvailableSize::MinContent | AvailableSize::MaxContent
        ) {
            return;
        }

        // The assignable table inline size is its used inline size minus the inline-axis border spacing.
        let assignable = self.table_box_cells.content_inline_size() - self.total_border_spacing_inline();
        // Distribute the inline size of the table among columns.
        distribute_inline_size(&mut self.columns, assignable, self.fixed_layout);
        self.remove_collapsed_columns();
        let inline_spacing = self.border_spacing_inline();
        // The offsets of the columns are physical ones, from the left, as those of the collapsed borders are.
        let column_inline_size = |column: &Column| {
            if column.is_collapsed {
                CssPixels::default()
            } else {
                column.used_inline_size + inline_spacing
            }
        };
        self.column_offsets = if self.is_right_to_left() {
            grid_line_offsets(self.columns.iter().rev().map(column_inline_size))
        } else {
            grid_line_offsets(self.columns.iter().map(column_inline_size))
        };
        self.compute_table_block_size(run);
        self.distribute_block_size_to_rows();
        self.position_row_boxes();
        self.stretch_cells_to_their_rows(run);
        let column_span_ends = self.position_cell_boxes();
        self.position_column_boxes(&column_span_ends);
        self.materialize_collapsed_table_borders();
        self.table_box_cells.set_content_block_size(self.table_block_size);
        self.derive_table_box_baselines();
        self.automatic_content_block_size = self.table_block_size;
    }

    fn derived_baselines_of_root_box(&self) -> DerivedBaselines {
        self.derived_baselines_of_root_box.get()
    }
}
