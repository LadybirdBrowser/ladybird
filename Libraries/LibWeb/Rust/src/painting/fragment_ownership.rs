/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::LayoutNodeArena;
use crate::layout::node_data::NodeSlotId;
use crate::painting::node_painting;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_rows::PaintableRowsWrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentRange {
    pub begin: u32,
    pub end: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FragmentOwnershipFilter {
    pub include_everything: bool,
    /// Sorted by begin and disjoint.
    pub included: Vec<FragmentRange>,
    pub excluded: Vec<FragmentRange>,
}

impl FragmentOwnershipFilter {
    pub fn everything() -> Self {
        Self {
            include_everything: true,
            included: Vec::new(),
            excluded: Vec::new(),
        }
    }

    pub(crate) fn owns_fragment(&self, index: u32) -> bool {
        let contains = |ranges: &[FragmentRange]| {
            let end = ranges.partition_point(|range| range.begin <= index);
            end > 0 && index < ranges[end - 1].end
        };
        (self.include_everything || contains(&self.included)) && !contains(&self.excluded)
    }

    pub fn for_each_owned_fragment_index(&self, fragment_count: usize, mut callback: impl FnMut(usize)) {
        let mut excluded_cursor = 0;
        let mut is_excluded = |index: usize| {
            while excluded_cursor < self.excluded.len() && (self.excluded[excluded_cursor].end as usize) <= index {
                excluded_cursor += 1;
            }
            excluded_cursor < self.excluded.len() && index >= self.excluded[excluded_cursor].begin as usize
        };
        let mut visit_range = |begin: usize, end: usize| {
            for index in begin..end {
                if !is_excluded(index) {
                    callback(index);
                }
            }
        };
        if self.include_everything {
            visit_range(0, fragment_count);
            return;
        }
        for range in &self.included {
            visit_range(range.begin as usize, range.end as usize);
        }
    }
}

pub(crate) fn is_self_painting_inline(layout_arena: &impl PaintRead, paintable: NodeSlotId) -> bool {
    // Whether this box paints its own foreground (fragments and caret) instead of the
    // containing block: it forms a group that content must be recorded inside.
    let data = layout_arena.paintable_data(paintable);
    node_painting::is_fragmented_inline(layout_arena, paintable)
        && (data.establishes_stacking_context || crate::painting::style_queries::is_positioned(layout_arena, paintable))
}

pub(crate) fn nearest_fragmented_inline_ancestor(
    layout_arena: &impl PaintRead,
    node: NodeSlotId,
) -> Option<NodeSlotId> {
    let mut ancestor = layout_arena.node_parent_if_live(node);
    while let Some(candidate) = ancestor {
        let display = layout_arena.node_style_if_live(candidate).map(|style| style.display());
        if !display.is_some_and(|display| display.is_inline_outside() && display.is_flow_inside()) {
            break;
        }
        if node_painting::is_fragmented_inline(layout_arena, candidate) {
            return Some(candidate);
        }
        ancestor = layout_arena.node_parent_if_live(candidate);
    }
    None
}

pub(crate) fn nearest_self_painting_inline_box(layout_arena: &impl PaintRead, node: NodeSlotId) -> Option<NodeSlotId> {
    let mut ancestor = nearest_fragmented_inline_ancestor(layout_arena, node);
    while let Some(candidate) = ancestor {
        if layout_arena.paintable_row_is_populated(candidate) && is_self_painting_inline(layout_arena, candidate) {
            return Some(candidate);
        }
        ancestor = nearest_fragmented_inline_ancestor(layout_arena, candidate);
    }
    None
}

pub(crate) fn assign_fragment_ownership(layout_arena: &mut impl PaintableRowsWrite, viewport: NodeSlotId) {
    let mut stack = vec![viewport];
    while let Some(current) = stack.pop() {
        if let Some(next) = crate::painting::paint_order::next_paint_sibling(&*layout_arena, current)
            && current != viewport
        {
            stack.push(next);
        }
        if let Some(first_child) = crate::painting::paint_order::first_paint_child(&*layout_arena, current) {
            stack.push(first_child);
        }
        if node_painting::has_lines(&*layout_arena, current)
            && !layout_arena.committed_side_data(current).inline_box_pieces().is_empty()
        {
            assign_for_block(layout_arena, current);
        }
    }
}

pub(crate) fn assign_fragment_ownership_for_pending_line_roots(layout_arena: &mut LayoutNodeArena) {
    let mut line_roots = layout_arena.take_line_roots_needing_fragment_ownership();
    line_roots.sort_unstable_by_key(|slot| (slot.index, slot.generation()));
    line_roots.dedup();
    let mut paintable_rows = layout_arena.paintable_rows_mut();
    for line_root in line_roots {
        if paintable_rows.paintable_row_is_populated(line_root)
            && node_painting::has_lines(&paintable_rows, line_root)
            && !paintable_rows
                .committed_side_data(line_root)
                .inline_box_pieces()
                .is_empty()
        {
            assign_for_block(&mut paintable_rows, line_root);
        }
    }
}

fn piece_paintable_of(layout_arena: &impl PaintRead, node: NodeSlotId) -> Option<NodeSlotId> {
    if node.is_invalid() || !layout_arena.slot_is_live(node) {
        return None;
    }
    (layout_arena.paintable_row_is_populated(node) && node_painting::is_fragmented_inline(layout_arena, node))
        .then_some(node)
}

pub(crate) fn compute_fragment_ownership_for_block(
    layout_arena: &impl PaintRead,
    block: NodeSlotId,
) -> Vec<(NodeSlotId, FragmentOwnershipFilter)> {
    let mut block_filter = FragmentOwnershipFilter::everything();

    let mut owners: Vec<NodeSlotId> = Vec::new();
    let mut filters: Vec<FragmentOwnershipFilter> = Vec::new();
    let filter_index =
        |owners: &mut Vec<NodeSlotId>, filters: &mut Vec<FragmentOwnershipFilter>, owner: NodeSlotId| -> usize {
            if let Some(index) = owners.iter().position(|candidate| *candidate == owner) {
                return index;
            }
            owners.push(owner);
            filters.push(FragmentOwnershipFilter::default());
            owners.len() - 1
        };

    for piece in layout_arena.committed_side_data(block).inline_box_pieces() {
        if piece.fragment_count == 0 {
            continue;
        }
        let Some(piece_paintable) = piece_paintable_of(layout_arena, piece.node) else {
            continue;
        };
        if !is_self_painting_inline(layout_arena, piece_paintable) {
            continue;
        }
        let ranges = || {
            piece.fragment_ranges().map(|range| FragmentRange {
                begin: range.start,
                end: range.end,
            })
        };
        let index = filter_index(&mut owners, &mut filters, piece_paintable);
        filters[index].included.extend(ranges());
        // The nearest self-painting box above owns the surrounding content but must not paint this
        // box's subtree; content outside any such box falls to the block.
        if let Some(enclosing_owner) = nearest_self_painting_inline_box(layout_arena, piece.node) {
            let index = filter_index(&mut owners, &mut filters, enclosing_owner);
            filters[index].excluded.extend(ranges());
        } else {
            block_filter.excluded.extend(ranges());
        }
    }

    block_filter.excluded.sort_by_key(|range| range.begin);
    let mut owners_with_filters = vec![(block, block_filter)];
    for (owner, mut filter) in owners.into_iter().zip(filters) {
        filter.included.sort_by_key(|range| range.begin);
        filter.excluded.sort_by_key(|range| range.begin);
        owners_with_filters.push((owner, filter));
    }
    owners_with_filters
}

/// Takes the fragment ownership filter `paintable` was assigned, or the one it held before its recommit.
fn take_previous_fragment_ownership(
    layout_arena: &mut impl PaintableRowsWrite,
    paintable: NodeSlotId,
) -> Option<std::sync::Arc<FragmentOwnershipFilter>> {
    let assigned = layout_arena
        .committed_side_data_mut(paintable)
        .fragment_ownership
        .take();
    assigned.or_else(|| {
        layout_arena
            .paintable_side_data_mut(paintable)
            .fragment_ownership_before_recommit
            .take()
    })
}

fn assign_for_block(layout_arena: &mut impl PaintableRowsWrite, block: NodeSlotId) {
    use crate::painting::record::change_ticks::RowPaintChange;
    let owners_with_filters = compute_fragment_ownership_for_block(&*layout_arena, block);
    // Start every piece's box from a clean slate. A box whose filter changes paints a
    // different selection of the block's fragments.
    let piece_nodes: Vec<_> = layout_arena
        .committed_side_data(block)
        .inline_box_pieces()
        .iter()
        .map(|piece| piece.node)
        .collect();
    let mut boxes_with_previous_filters = Vec::new();
    for node in piece_nodes {
        if let Some(paintable) = piece_paintable_of(&*layout_arena, node)
            && let Some(previous) = take_previous_fragment_ownership(layout_arena, paintable)
        {
            boxes_with_previous_filters.push((paintable, previous));
        }
    }
    if let Some(previous) = take_previous_fragment_ownership(layout_arena, block) {
        boxes_with_previous_filters.push((block, previous));
    }
    for (owner, filter) in owners_with_filters {
        let unchanged = boxes_with_previous_filters
            .iter()
            .any(|(previous_owner, previous)| *previous_owner == owner && **previous == filter);
        if !unchanged {
            layout_arena.note_paint_change(
                owner,
                RowPaintChange::DRAWING | RowPaintChange::HIT_TESTING | RowPaintChange::ORDER,
            );
        }
        layout_arena.committed_side_data_mut(owner).fragment_ownership = Some(std::sync::Arc::new(filter));
    }
    for (previous_owner, _) in boxes_with_previous_filters {
        if layout_arena
            .committed_side_data(previous_owner)
            .fragment_ownership
            .is_none()
        {
            layout_arena.note_paint_change(
                previous_owner,
                RowPaintChange::DRAWING | RowPaintChange::HIT_TESTING | RowPaintChange::ORDER,
            );
        }
    }
}

pub(crate) fn effective_filter(layout_arena: &impl PaintRead, paintable: NodeSlotId) -> FragmentOwnershipFilter {
    if let Some(filter) = &layout_arena.committed_side_data(paintable).fragment_ownership {
        return FragmentOwnershipFilter::clone(filter);
    }
    if node_painting::has_lines(layout_arena, paintable) {
        return FragmentOwnershipFilter::everything();
    }
    FragmentOwnershipFilter::default()
}
