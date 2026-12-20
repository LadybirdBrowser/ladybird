/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! text-box-trim can reach the first or last line of a descendant. That makes a box's layout
//! depend on its ancestors and even on its siblings. Track where each edge goes so a change can
//! invalidate the lines it affects before layout reuses them.
//! https://drafts.csswg.org/css-inline-3/#text-box-trim

use super::{AncestorInvalidation, LayoutNodeArena, NodeKind, NodeSlotId};
use crate::css::css_enums::text_box_trim::{TRIM_BOTH, TRIM_END, TRIM_START};
use crate::layout::inline_formatting_context::TextBoxTrimSides;
use crate::layout::{CssPixels, StyleValues, node_facts};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TrimmedBox {
    sides: TextBoxTrimSides,
    start_child: Option<NodeSlotId>,
    end_child: Option<NodeSlotId>,
}

impl LayoutNodeArena {
    pub(crate) fn text_box_trim_sides(&self, node: NodeSlotId) -> Option<TextBoxTrimSides> {
        self.text_box_trim.get(&node).map(|trim| trim.sides)
    }

    pub(super) fn forget_text_box_trim(&mut self, node: NodeSlotId) {
        if let Some(trim) = self.text_box_trim.remove(&node) {
            for child in [trim.start_child, trim.end_child].into_iter().flatten() {
                self.pending_text_box_trim.insert(child);
            }
        }
    }

    /// Follow a change to the first or last line only as far as the trim moved.
    /// The boxes can be visited in any order. If a parent changes after one of
    /// its children, the walk will visit that child again.
    pub(super) fn sync_text_box_trim(&mut self) {
        let mut pending = self.pending_text_box_trim.iter().copied().collect::<Vec<_>>();
        while let Some(node) = pending.pop() {
            if !self.slot_is_live(node) {
                continue;
            }
            let old = self.text_box_trim.get(&node).copied().unwrap_or_default();
            let new = self.resolve_text_box_trim(node);
            if old == new {
                continue;
            }
            if old.sides != new.sides {
                self.invalidate_one(node, AncestorInvalidation::ContentChange, true);
            }
            // A sibling may have taken the first or last line away from a box whose
            // own contents did not change. Both children need their trim resolved again.
            for (before, after) in [(old.start_child, new.start_child), (old.end_child, new.end_child)] {
                if before != after {
                    pending.extend(before);
                    pending.extend(after);
                }
            }
            if new.sides == TextBoxTrimSides::default() {
                self.text_box_trim.remove(&node);
            } else {
                self.text_box_trim.insert(node, new);
            }
        }
        self.pending_text_box_trim.clear();
    }

    fn resolve_text_box_trim(&self, node: NodeSlotId) -> TrimmedBox {
        let Some(style) = self.style_view(node) else {
            return TrimmedBox::default();
        };
        let parent = self.text_box_trim.get(&self.data(node).parent.get());
        let trim = style.text_box_trim();
        let start = matches!(trim, TRIM_START | TRIM_BOTH) || parent.is_some_and(|p| p.start_child == Some(node));
        let end = matches!(trim, TRIM_END | TRIM_BOTH) || parent.is_some_and(|p| p.end_child == Some(node));
        TrimmedBox {
            sides: TextBoxTrimSides { start, end },
            start_child: if start {
                self.child_receiving_text_box_trim(node, true)
            } else {
                None
            },
            end_child: if end {
                self.child_receiving_text_box_trim(node, false)
            } else {
                None
            },
        }
    }

    fn child_receiving_text_box_trim(&self, parent: NodeSlotId, at_start: bool) -> Option<NodeSlotId> {
        // Like ::first-line, text-box-trim doesn't propagate through flex, grid, or table formatting contexts.
        let display = self.style_view(parent)?.display();
        if !display.is_flow_inside() && !display.is_flow_root_inside() {
            return None;
        }
        let parent = self.data(parent);
        let mut child = if at_start {
            parent.first_child.get()
        } else {
            parent.last_child.get()
        };
        while !child.is_invalid() {
            let data = self.data(child);
            let kind = data.kind.get();
            let style = node_facts::node_style_view(data);
            // A line with just static position markers is still the first line.
            if at_start
                && style.is_some_and(node_facts::style_is_inline_level_abspos)
                && node_facts::node_positions_leading_static_markers(parent)
            {
                return None;
            }
            if !node_facts::kind_is_text(kind)
                && kind != NodeKind::ListItemMarkerBox
                && !node_facts::node_is_out_of_flow(data, style)
            {
                break;
            }
            child = if at_start {
                data.next_sibling.get()
            } else {
                data.previous_sibling.get()
            };
        }
        if child.is_invalid() {
            return None;
        }
        // An inline-level block container's lines are inside its parent's line, not its parent's first or last.
        let style = self.style_view(child)?;
        if !style.display().is_block_outside() {
            return None;
        }
        // Intervening non-zero padding or borders stop propagation. A percentage counts as non-zero.
        let style = StyleValues::new(style).for_kind(self.data(child).kind.get());
        let (border, padding) = if at_start {
            (style.border_top_width(), style.padding_top())
        } else {
            (style.border_bottom_width(), style.padding_bottom())
        };
        (border == CssPixels::default()
            && !padding.contains_percentage()
            && padding.to_px(CssPixels::default()) == CssPixels::default())
        .then_some(child)
    }
}
