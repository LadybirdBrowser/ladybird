/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Backgrounds of table rows, row groups, columns and column groups.

use crate::painting::record::trace::Observer;

use crate::css::css_enums::{empty_cells, positioning, visibility};
use crate::css::css_pixels::CssPixelRect;
use crate::css::display::FfiDisplay;
use crate::fast_hash::FastMap;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts::NodeShape;
use crate::painting::border_radii::BorderRadii;
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::paint_order;
use crate::painting::paint_read::{PaintRead, PaintRow};
use crate::painting::paintable_geometry;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background::{BackgroundBox, background_box_for, paint_resolved_background};
use crate::painting::record::paint::background_resolution::{
    BackgroundPaintInputs, background_color_animation_effect, resolve_background_layers,
};
use crate::painting::space::Space;
use crate::painting::style_queries;

/// Whether a box with this display is a table part whose background is painted in the cells that originate in it:
/// a row, a row group, a column or a column group.
pub(crate) fn paints_background_in_cells(display: FfiDisplay) -> bool {
    display.is_table_row()
        || display.is_table_row_group_kind()
        || display.is_table_column()
        || display.is_table_column_group()
}

/// https://drafts.csswg.org/css-tables-3/#drawing-cell-backgrounds
fn cell_shows_backgrounds(arena: &impl PaintRead, cell: NodeSlotId) -> bool {
    // Anonymous table-cells added by the missing cells fixup step do not render any of their backgrounds.
    arena.node_flags_if_live(cell) & NodeFlag::IsMissingTableCell as u32 == 0
        && arena
            .node_style_if_live(cell)
            .is_some_and(|style| style.visibility() == visibility::VISIBLE)
        && !is_empty_cell_hidden_by_property(arena, cell)
}

/// https://www.w3.org/TR/CSS22/tables.html#empty-cells
pub(crate) fn is_empty_cell_hidden_by_property(arena: &impl PaintRead, node: NodeSlotId) -> bool {
    arena
        .node_style_if_live(node)
        .is_some_and(|style| style.empty_cells() == empty_cells::HIDE && style.display().is_table_cell())
        && !paintable_geometry::committed_uses_collapsing_borders_model(arena, node)
        && !has_content_of_cell(arena, node)
}

/// "Cells are empty unless they contain one or more of the following: floating content (including empty elements),
/// in-flow content (including empty elements) other than white space that has been collapsed away by the 'white-space'
/// property handling."
fn has_content_of_cell(arena: &impl PaintRead, node: NodeSlotId) -> bool {
    let has_text = arena
        .committed_side_data(node)
        .inline_content
        .as_ref()
        .is_some_and(|content| {
            content
                .fragments
                .iter()
                .any(|fragment| fragment.length_in_code_units() != 0)
                || content.lines.iter().any(|line| line.forced_break.is_some())
        });
    has_text
        || arena.children(node).any(|child| {
            arena.node(child).is_some_and(|row| {
                row.kind() != NodeKind::TextNode
                    && !row.style().is_some_and(|style| style.is_absolutely_positioned())
                    && (row.is_dom_backed() || row.generated_for() != 0 || has_content_of_cell(arena, child))
            })
        })
}

// Positioned table parts paint after the grid, so their backgrounds must leave the cell's share of each collapsed
// border uncovered. In-flow backgrounds paint underneath the grid, including under transparent borders.
pub(super) fn collapsed_cell_clip(
    arena: &impl PaintRead,
    owner: NodeSlotId,
    cell: NodeSlotId,
    space: Space,
) -> Option<BackgroundBox> {
    if !paintable_geometry::committed_uses_collapsing_borders_model(arena, cell) {
        return None;
    }
    let mut part = owner;
    loop {
        let display = style_queries::display(arena, part);
        if !(display.is_table_cell() || display.is_table_row() || display.is_table_row_group_kind()) {
            return None;
        }
        if style_queries::is_positioned(arena, part) || style_queries::establishes_stacking_context(arena, part) {
            return Some(BackgroundBox::square(
                paintable_geometry::page_padding_box_rect(arena, cell).in_space(space),
            ));
        }
        part = paint_order::paint_parent(arena, part)?;
    }
}

pub(super) fn cell_background_rect(
    arena: &impl PaintRead,
    part: NodeSlotId,
    cell: NodeSlotId,
    space: Space,
) -> CssPixelRect {
    let mut rect = collapsed_cell_clip(arena, part, cell, space).map_or_else(
        || paintable_geometry::page_border_box_rect(arena, cell).in_space(space),
        |clip| clip.rect,
    );
    // Each layer follows its own box. Undo only the relative offsets between the cell and the part painting it.
    let mut node = cell;
    while node != part {
        if style_queries::position(arena, node) == positioning::RELATIVE {
            let inset = paintable_geometry::committed_inset(arena, node);
            rect = rect.translated(-inset.left, -inset.top);
        }
        let Some(parent) = paint_order::paint_parent(arena, node) else {
            break;
        };
        let display = style_queries::display(arena, parent);
        if !(display.is_table_row() || display.is_table_row_group_kind()) {
            break;
        }
        node = parent;
    }
    rect
}

/// Paints the background of a table row, row group, column or column group.
///
/// CSS 2.2 §17.5.1 stacks these between the table and the cells, and for each of them "the background covers exactly
/// the full area of all cells that originate in the [row, column or group], even if they span outside [it], but this
/// difference in area does not affect background image positioning".
/// https://www.w3.org/TR/CSS22/tables.html#table-layers
/// In the separated borders model the spacing between cells is not covered: "In this space, the row, column, row
/// group, and column group backgrounds are invisible, allowing the table background to show through."
/// https://www.w3.org/TR/CSS22/tables.html#separated-borders
pub(crate) fn paint_table_part_background<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let layout_arena = recorder.source;
    let Some(style) = layout_arena.node_style_if_live(paintable) else {
        return;
    };
    let part_rect = recorder.border_box_rect(paintable);
    let resolved = resolve_background_layers(
        recorder,
        paintable,
        style,
        paintable,
        libgfx_rust::Color(style.background_color()),
        style.background().background_color_clip,
        part_rect,
        BorderRadii::default(),
        None,
    );
    let mut inputs = BackgroundPaintInputs {
        part: crate::painting::visual_context::BackgroundPart::Box,
        resolved,
        color_animation_effect: background_color_animation_effect(recorder, paintable),
        border_radii: BorderRadii::default(),
        image_rendering: style.image_rendering(),
        is_root_element: false,
        visible_device_rect: None,
        style_on_line: None,
    };
    let space = recorder.space_inside(paintable);
    for cell in originating_cells(layout_arena, paintable, &mut recorder.cells_by_column) {
        if !cell_shows_backgrounds(layout_arena, cell) {
            continue;
        }
        let cell_rect = cell_background_rect(layout_arena, paintable, cell, space);
        inputs.resolved.background_rect = cell_rect;
        inputs.resolved.color_box = background_box_for(
            style.background().background_color_clip,
            BackgroundBox::square(cell_rect),
            inputs.resolved.padding,
            inputs.resolved.border,
        );
        let cell_device_rect = recorder.converter.rounded_device_rect(cell_rect);
        inputs.part = crate::painting::visual_context::BackgroundPart::Cell(cell.index);
        inputs.visible_device_rect = Some(cell_device_rect);
        let clip_rect = cell_device_rect.to_float();
        recorder.record_with_inline_clips(&[PendingInlineClip::intersecting_float_rect(clip_rect)], |recorder| {
            paint_resolved_background(recorder, paintable, &inputs);
        });
    }
}

/// The cells of each table asked about, by grid column. The tables must not change while this is in use.
pub(crate) type CellsByColumn = FastMap<NodeSlotId, Vec<(u32, NodeSlotId)>>;

fn cells_by_column_of_table(arena: &impl PaintRead, table: NodeSlotId) -> Vec<(u32, NodeSlotId)> {
    let mut cells = Vec::new();
    for_each_row_of_table(arena, table, |row| push_cells_of_row(arena, row, &mut cells));
    let column_of = |cell| paintable_geometry::committed_table_column_range(arena, cell).0;
    let mut cells: Vec<_> = cells.into_iter().map(|cell| (column_of(cell), cell)).collect();
    cells.sort_by_key(|&(column, _)| column);
    cells
}

/// The cells that originate in a table row, row group, column or column group.
pub(crate) fn originating_cells(
    arena: &impl PaintRead,
    part: NodeSlotId,
    cells_by_column: &mut CellsByColumn,
) -> Vec<NodeSlotId> {
    let mut cells = Vec::new();
    let display = style_queries::display(arena, part);
    if display.is_table_row() {
        push_cells_of_row(arena, part, &mut cells);
    } else if display.is_table_row_group_kind() {
        paint_order::for_each_paint_child(arena, part, |row| {
            if style_queries::display(arena, row).is_table_row() {
                push_cells_of_row(arena, row, &mut cells);
            }
        });
    } else {
        // A cell originates in a column if the first grid column it occupies belongs to the column box.
        let (start, span) = paintable_geometry::committed_table_column_range(arena, part);
        let Some(table) = table_of_column(arena, part) else {
            return cells;
        };
        let table_cells = cells_by_column
            .entry(table)
            .or_insert_with(|| cells_by_column_of_table(arena, table));
        let first_cell_from = |grid_column| table_cells.partition_point(|&(column, _)| column < grid_column);
        let cells_of_part = &table_cells[first_cell_from(start)..first_cell_from(start + span)];
        cells.extend(cells_of_part.iter().map(|&(_, cell)| cell));
    }
    cells
}

impl LayoutNodeArena {
    pub(crate) fn note_backgrounds_behind_cell_changed(&mut self, node: NodeSlotId) {
        let rows = self.paintable_rows();
        if style_queries::display(&rows, node).is_table_cell()
            && let Some(row) = paint_order::paint_parent(&rows, node)
        {
            self.note_backgrounds_in_cells_of_part_changed(row);
        }
    }

    pub(crate) fn note_backgrounds_in_cells_of_part_changed(&mut self, part: NodeSlotId) {
        let mut ancestor = Some(part);
        while let Some(node) = ancestor {
            let rows = self.paintable_rows();
            let display = style_queries::display(&rows, node);
            let is_part = paints_background_in_cells(display);
            ancestor = paint_order::paint_parent(&rows, node).filter(|_| is_part);
            if !(is_part || display.is_table_inside()) || !self.stamp_cells_changed(node) {
                return;
            }
        }
    }
}

fn push_cells_of_row(arena: &impl PaintRead, row: NodeSlotId, cells: &mut Vec<NodeSlotId>) {
    paint_order::for_each_paint_child(arena, row, |cell| {
        if style_queries::display(arena, cell).is_table_cell() {
            cells.push(cell);
        }
    });
}

/// The rows of a table box: the children of its row groups and its own child rows, in tree order.
fn for_each_row_of_table(arena: &impl PaintRead, table: NodeSlotId, mut callback: impl FnMut(NodeSlotId)) {
    paint_order::for_each_paint_child(arena, table, |child| {
        let display = style_queries::display(arena, child);
        if display.is_table_row() {
            callback(child);
        } else if display.is_table_row_group_kind() {
            paint_order::for_each_paint_child(arena, child, |row| {
                if style_queries::display(arena, row).is_table_row() {
                    callback(row);
                }
            });
        }
    });
}

/// The table box that a column or column group box belongs to.
pub(crate) fn table_of_column(arena: &impl PaintRead, node: NodeSlotId) -> Option<NodeSlotId> {
    let display = style_queries::display(arena, node);
    if !display.is_table_column() && !display.is_table_column_group() {
        return None;
    }
    let mut ancestor = paint_order::paint_parent(arena, node);
    while let Some(node) = ancestor {
        if style_queries::display(arena, node).is_table_inside() {
            return Some(node);
        }
        ancestor = paint_order::paint_parent(arena, node);
    }
    None
}
