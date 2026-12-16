/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How wide the absolutely positioned boxes of a document make its content, for a page that is as big as its content.
//! The max-content inline size of the content leaves them out, so they are measured where a layout placed them, in the
//! fragments that it computed, whether it commits them or not.

use super::fragment_tree::{CompletedPassFragments, FragmentLink};
use super::*;
use crate::css::css_enums::{overflow, positioning};

struct PlacedBoxes<'a> {
    arena: &'a LayoutNodeArena,
    links: HashMap<NodeSlotId, &'a FragmentLink>,
    // The boxes that are measured share their chains of containing blocks, so each left edge is found once.
    content_lefts: RefCell<HashMap<NodeSlotId, CssPixels>>,
    document_element: NodeSlotId,
    viewport: NodeSlotId,
}

impl<'a> PlacedBoxes<'a> {
    fn new(
        arena: &'a LayoutNodeArena,
        fragments: &'a CompletedPassFragments,
        document_element: NodeSlotId,
        viewport: NodeSlotId,
    ) -> Self {
        // The first fragment of a box that is broken is met last, so it is the one that stays.
        let mut links = HashMap::default();
        let mut remaining: Vec<&FragmentLink> = fragments.roots.iter().collect();
        while let Some(link) = remaining.pop() {
            links.insert(link.fragment.node, link);
            remaining.extend(&link.fragment.children);
        }
        Self {
            arena,
            links,
            content_lefts: RefCell::default(),
            document_element,
            viewport,
        }
    }

    /// The left edge of the content box of `node` in the document.
    fn content_left(&self, node: NodeSlotId) -> CssPixels {
        let mut content_lefts = self.content_lefts.borrow_mut();
        // The boxes up the chain whose left edge is not known yet, each with its offset in its containing block.
        let mut unknown = Vec::new();
        let mut next = node;
        let mut left = loop {
            if let Some(left) = content_lefts.get(&next) {
                break *left;
            }
            let Some(link) = self.links.get(&next) else {
                break CssPixels::default();
            };
            unknown.push((next, link.offset.x));
            next = link.placement.containing_block;
        };
        for (node, offset) in unknown.into_iter().rev() {
            left += offset;
            content_lefts.insert(node, left);
        }
        left
    }

    /// The right edge of the margin box of the absolutely positioned box `node` in the document, where no ancestor that
    /// clips its overflow cuts it off. None for a fixed box that the viewport contains, and for what is in one: it is
    /// placed in the viewport, whose size this is to give, so it is not part of the content.
    ///
    /// Only the chain of containing blocks from its own up to the document element or the viewport clips it, as an
    /// ancestor that clips its overflow clips no box whose containing block is outside it, and the overflow of the
    /// document element and that of the viewport are those of the page itself.
    fn right_edge_where_shown(&self, node: NodeSlotId) -> Option<CssPixels> {
        let link = self.links.get(&node)?;
        let sides = &link.fragment.sides;
        let mut right = self.content_left(node)
            + sides.content_size.width
            + sides.padding.right
            + sides.border_box_edges().right
            + link.placement.margins().right;

        let mut current = node;
        loop {
            let style = node_facts::node_style_view(self.arena.data(current));
            if current != node
                && let Some(link) = self.links.get(&current)
                && style.is_some_and(|style| style.overflow_x() != overflow::VISIBLE)
            {
                let sides = &link.fragment.sides;
                right = right.min(self.content_left(current) + sides.content_size.width + sides.padding.right);
            }
            let containing_block = self.arena.containing_block_by_walking_ancestors(current);
            if containing_block == self.viewport && style.is_some_and(|style| style.position() == positioning::FIXED) {
                return None;
            }
            if containing_block.is_invalid()
                || containing_block == self.viewport
                || containing_block == self.document_element
            {
                return Some(right);
            }
            current = containing_block;
        }
    }
}

/// How far right the absolutely positioned boxes in the subtree of `document_element` show in the document, as
/// `fragments` place them.
pub(super) fn right_edge_of_positioned_boxes(
    arena: &LayoutNodeArena,
    fragments: &CompletedPassFragments,
    document_element: NodeSlotId,
    viewport: NodeSlotId,
) -> CssPixels {
    let mut right = CssPixels::default();
    let mut placed_boxes = None;
    arena.for_each_node_in_layout_subtree_in_pre_order(document_element, |node| {
        if node_facts::node_style_view(arena.data(node)).is_some_and(|style| style.is_absolutely_positioned()) {
            let placed_boxes =
                placed_boxes.get_or_insert_with(|| PlacedBoxes::new(arena, fragments, document_element, viewport));
            right = right.max(placed_boxes.right_edge_where_shown(node).unwrap_or_default());
        }
    });
    right
}
