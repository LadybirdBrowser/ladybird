/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{DomPaintFact, NodeSlotId};
use crate::layout::node_facts::NodeShape;
use crate::painting::node_painting;
use crate::painting::paint_read::{PaintRead, PaintRow};
use std::cmp::Ordering;

pub(crate) fn order_for_painting(arena: &impl PaintRead, slot: NodeSlotId) -> i32 {
    // Absolutely positioned children of flex/grid containers have order: 0 for painting.
    // https://drafts.csswg.org/css-display-3/#order-modified-document-order
    let Some(row) = arena.node(slot).filter(|row| row.is_flex_or_grid_item()) else {
        return 0;
    };
    // A placeholder follows the editor for layout, but must paint before it so it doesn't cover the caret.
    if row.dom_paint_facts() & DomPaintFact::Placeholder as u8 != 0 {
        return -1;
    }
    let Some(style) = row.style() else {
        return 0;
    };
    // AD-HOC: The items of a legacy webkit box are ordered by their -webkit-box-ordinal-group, and order doesn't
    //         apply, matching other engines.
    let parent_is_legacy_webkit_box = arena
        .node_style_if_live(row.parent())
        .is_some_and(|parent_style| parent_style.display().is_webkit_box_inside());
    // NB: The ordinal groups start at 1, so the initial one gives the key of a box that isn't an item, as order: 0 does.
    if parent_is_legacy_webkit_box {
        style.webkit_box_ordinal_group().saturating_sub(1)
    } else {
        style.order()
    }
}

impl LayoutNodeArena {
    pub(crate) fn compare_order_modified_document_order(
        &self,
        mut left: NodeSlotId,
        mut right: NodeSlotId,
    ) -> Ordering {
        let document_order = self.node_pre_order_label(left).cmp(&self.node_pre_order_label(right));
        // Hoisted positioned descendants follow the order of the items containing them.
        // Walk up the parent with the later pre-order label to find the siblings whose
        // subtrees contain the boxes. An ancestor stays before its descendants.
        while left != right {
            let left_parent = self.data(left).parent.get();
            let right_parent = self.data(right).parent.get();
            if left_parent == right_parent {
                return order_for_painting(self, left)
                    .cmp(&order_for_painting(self, right))
                    .then(document_order);
            }
            if left_parent.is_invalid() || right_parent.is_invalid() {
                break;
            }
            if self.node_pre_order_label(left_parent) > self.node_pre_order_label(right_parent) {
                left = left_parent;
            } else {
                right = right_parent;
            }
        }
        document_order
    }
}

pub(crate) fn paint_parent(layout_arena: &impl PaintRead, slot: NodeSlotId) -> Option<NodeSlotId> {
    if !layout_arena.paintable_row_is_populated(slot) {
        return None;
    }
    let row = layout_arena.node(slot)?;
    if crate::layout::node_facts::kind_is_svg_resource_box(row.kind()) {
        return None;
    }
    let mut node = row.parent();
    while !node.is_invalid() {
        if layout_arena.paintable_row_is_populated(node) {
            return Some(node);
        }
        let row = layout_arena.node(node)?;
        if !row.is_fragmented_inline() {
            return None;
        }
        node = row.parent();
    }
    None
}

/// Which of the boxes that are laid out a walk visits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitedBoxes {
    Painted,
    /// Those removed from the display too, which are still boxes a script can measure.
    LaidOut,
}

fn first_paintable_in_layout_siblings(
    layout_arena: &impl PaintRead,
    first_node: Option<NodeSlotId>,
    visited_boxes: VisitedBoxes,
) -> Option<NodeSlotId> {
    let mut pending_siblings = Vec::new();
    let mut current = first_node;
    while let Some(node) = current {
        let next_sibling = layout_arena.node_next_sibling_if_live(node);
        if layout_arena.paintable_row_is_populated(node) {
            // A table cell whose columns all have 'visibility: collapse' is removed from the display along with them,
            // descendants included: "This value causes the entire row or column to be removed from the display".
            // https://www.w3.org/TR/CSS22/tables.html#dynamic-effects
            // https://drafts.csswg.org/css-anchor-position-1/#position-visibility
            // So is an absolutely positioned box whose position-visibility makes its visibility compute to
            // force-hidden.
            if !layout_arena
                .node_kind_if_live(node)
                .is_some_and(crate::layout::node_facts::kind_is_svg_resource_box)
                && (visited_boxes == VisitedBoxes::LaidOut
                    || !crate::painting::paintable_geometry::committed_hidden_from_display(layout_arena, node))
            {
                return Some(node);
            }
        } else if node_painting::is_fragmented_inline(layout_arena, node)
            && let Some(first_child) = layout_arena.node_first_child_if_live(node)
        {
            if let Some(next_sibling) = next_sibling {
                pending_siblings.push(next_sibling);
            }
            current = Some(first_child);
            continue;
        }
        current = next_sibling.or_else(|| pending_siblings.pop());
    }
    None
}

pub(crate) fn first_paint_child(layout_arena: &impl PaintRead, slot: NodeSlotId) -> Option<NodeSlotId> {
    // https://drafts.csswg.org/css-contain-2/#skips-its-contents
    // Nothing in the contents of an element that skips them paints, even what a script had laid out to read it.
    if layout_arena.node(slot).is_some_and(|row| row.skips_contents()) {
        return None;
    }
    first_child(layout_arena, slot, VisitedBoxes::Painted)
}

/// The first child of `slot` that is laid out, whether it paints, is removed from the display, or is in skipped
/// contents that a script had laid out.
pub(crate) fn first_laid_out_child(layout_arena: &impl PaintRead, slot: NodeSlotId) -> Option<NodeSlotId> {
    first_child(layout_arena, slot, VisitedBoxes::LaidOut)
}

fn first_child(layout_arena: &impl PaintRead, slot: NodeSlotId, visited_boxes: VisitedBoxes) -> Option<NodeSlotId> {
    if !layout_arena.paintable_row_is_populated(slot) {
        return None;
    }
    first_paintable_in_layout_siblings(layout_arena, layout_arena.node_first_child_if_live(slot), visited_boxes)
}

pub(crate) fn next_paint_sibling(layout_arena: &impl PaintRead, slot: NodeSlotId) -> Option<NodeSlotId> {
    next_sibling(layout_arena, slot, VisitedBoxes::Painted)
}

fn next_sibling(layout_arena: &impl PaintRead, slot: NodeSlotId, visited_boxes: VisitedBoxes) -> Option<NodeSlotId> {
    if !layout_arena.paintable_row_is_populated(slot)
        || layout_arena
            .node_kind_if_live(slot)
            .is_some_and(crate::layout::node_facts::kind_is_svg_resource_box)
    {
        return None;
    }
    next_sibling_of_child(layout_arena, slot, visited_boxes)
}

pub(crate) fn next_paint_sibling_of_paint_child(
    layout_arena: &impl PaintRead,
    paint_child: NodeSlotId,
) -> Option<NodeSlotId> {
    next_sibling_of_child(layout_arena, paint_child, VisitedBoxes::Painted)
}

fn next_sibling_of_child(
    layout_arena: &impl PaintRead,
    child: NodeSlotId,
    visited_boxes: VisitedBoxes,
) -> Option<NodeSlotId> {
    let mut node = child;
    loop {
        if let Some(sibling) = first_paintable_in_layout_siblings(
            layout_arena,
            layout_arena.node_next_sibling_if_live(node),
            visited_boxes,
        ) {
            return Some(sibling);
        }
        let parent = layout_arena.node_parent_if_live(node)?;
        if layout_arena.paintable_row_is_populated(parent) || !node_painting::is_fragmented_inline(layout_arena, parent)
        {
            return None;
        }
        node = parent;
    }
}

pub(crate) fn for_each_paint_child(layout_arena: &impl PaintRead, slot: NodeSlotId, callback: impl FnMut(NodeSlotId)) {
    for_each_sibling_from(
        layout_arena,
        first_paint_child(layout_arena, slot),
        VisitedBoxes::Painted,
        callback,
    );
}

/// Calls `callback` for each child of `slot` that is laid out, see [`first_laid_out_child`].
pub(crate) fn for_each_laid_out_child(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    callback: impl FnMut(NodeSlotId),
) {
    for_each_sibling_from(
        layout_arena,
        first_laid_out_child(layout_arena, slot),
        VisitedBoxes::LaidOut,
        callback,
    );
}

fn for_each_sibling_from(
    layout_arena: &impl PaintRead,
    mut child: Option<NodeSlotId>,
    visited_boxes: VisitedBoxes,
    mut callback: impl FnMut(NodeSlotId),
) {
    while let Some(current) = child {
        child = next_sibling(layout_arena, current, visited_boxes);
        callback(current);
    }
}

pub(crate) fn for_each_in_paint_subtree(
    layout_arena: &impl PaintRead,
    root: NodeSlotId,
    mut callback: impl FnMut(NodeSlotId),
) {
    fn visit(layout_arena: &impl PaintRead, slot: NodeSlotId, callback: &mut impl FnMut(NodeSlotId)) {
        callback(slot);
        for_each_paint_child(layout_arena, slot, |child| {
            visit(layout_arena, child, callback);
        });
    }

    if layout_arena.paintable_row_is_populated(root) {
        visit(layout_arena, root, &mut callback);
    }
}

/// Calls `callback` for `root` and everything below it that has a visual context, see [`for_each_laid_out_child`].
pub(crate) fn for_each_in_laid_out_subtree(
    layout_arena: &impl PaintRead,
    root: NodeSlotId,
    mut callback: impl FnMut(NodeSlotId),
) {
    fn visit(layout_arena: &impl PaintRead, slot: NodeSlotId, callback: &mut impl FnMut(NodeSlotId)) {
        callback(slot);
        for_each_laid_out_child(layout_arena, slot, |child| {
            visit(layout_arena, child, callback);
        });
    }

    if layout_arena.paintable_row_is_populated(root) {
        visit(layout_arena, root, &mut callback);
    }
}
