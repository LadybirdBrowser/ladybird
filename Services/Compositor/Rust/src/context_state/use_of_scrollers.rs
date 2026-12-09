/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where a compositor context notes which of its scrollers are in use, and tells its scene.

use super::*;
use crate::scrollers_in_use::{TIME_BETWEEN_CHECKS_OF_SCROLLERS_IN_USE, TIME_UNTIL_POINTER_RESTS};

impl ContextState {
    pub(super) fn note_use_of_scroller(&mut self, node: &AsyncScrollNode) {
        if node.is_viewport {
            return;
        }
        let no_check_is_scheduled = self.scrollers_in_use.is_empty();
        self.scrollers_in_use.scroller_was_used(node.stable_node_id);
        if no_check_is_scheduled {
            self.schedule_check_of_scrollers_in_use();
        }
    }

    pub(super) fn wait_for_pointer_to_rest(&mut self) {
        self.scrollers_in_use.pointer_stopped_resting();
        if self.pointer_position.is_some() {
            self.host
                .set_timer(self.context_id, ContextTimer::PointerRest, TIME_UNTIL_POINTER_RESTS);
        } else {
            self.host.cancel_timer(self.context_id, ContextTimer::PointerRest);
        }
    }

    /// The scrollers that a wheel would scroll where the pointer rests come into use, so that what they hold has its
    /// layers before the first step of the wheel. Answers whether other scrollers are in use than before.
    pub(super) fn pointer_came_to_rest(&mut self) -> bool {
        let scrollers_under_pointer = self.nested_scrollers_a_wheel_at_pointer_would_scroll();
        let no_check_is_scheduled = self.scrollers_in_use.is_empty();
        let other_scrollers_are_in_use = self
            .scrollers_in_use
            .pointer_came_to_rest_over(&scrollers_under_pointer);
        if no_check_is_scheduled && !self.scrollers_in_use.is_empty() {
            self.schedule_check_of_scrollers_in_use();
        }
        other_scrollers_are_in_use
    }

    /// Answers whether other scrollers are in use than before.
    pub(super) fn check_scrollers_in_use(&mut self) -> bool {
        let other_scrollers_are_in_use = self.scrollers_in_use.drop_scrollers_unused_since_last_check();
        if !self.scrollers_in_use.is_empty() {
            self.schedule_check_of_scrollers_in_use();
        }
        other_scrollers_are_in_use
    }

    pub(super) fn forget_scrollers_in_use(&mut self) {
        self.scrollers_in_use = Default::default();
        self.host
            .cancel_timer(self.context_id, ContextTimer::CheckOfScrollersInUse);
    }

    pub(super) fn tell_scene_the_scrollers_in_use(&mut self) {
        let mut scroll_nodes_of_scrollers_in_use: Vec<SpatialNodeIndex> = self
            .scrollers_in_use
            .scrollers()
            .filter_map(|scroller| self.async_scroll_tree.scroll_node_index_for_stable_id(scroller))
            .collect();
        scroll_nodes_of_scrollers_in_use.sort_unstable();
        self.scene.set_scrollers_in_use(&scroll_nodes_of_scrollers_in_use);
    }

    fn schedule_check_of_scrollers_in_use(&mut self) {
        self.host.set_timer(
            self.context_id,
            ContextTimer::CheckOfScrollersInUse,
            TIME_BETWEEN_CHECKS_OF_SCROLLERS_IN_USE,
        );
    }

    // Along each axis, the innermost scroller under the pointer that a wheel can scroll, but for the document's.
    fn nested_scrollers_a_wheel_at_pointer_would_scroll(&mut self) -> Vec<AsyncScrollNodeStableID> {
        let mut scrollers = Vec::new();
        let Some(position) = self.pointer_position else {
            return scrollers;
        };
        if !self.has_async_scrolling_state || self.scene.display_list().is_none() {
            return scrollers;
        }
        self.resolve_stale_sticky_offsets();
        self.prepare_wheel_hit_test_targets();
        let innermost_scroller_under_pointer = self
            .async_scroll_tree
            .hit_test_scroll_node_for_wheel(
                self.scene.visual_context_tree_for_compositing(),
                &self.scroll_state_snapshot,
                position,
                FloatPoint::default(),
                &|_| None,
                WheelStepDispatch::DispatchedAndNotCanceled,
                NestedContextRegions::Ignore,
            )
            .innermost_scroll_node_index;
        let (mut found_vertical_scroller, mut found_horizontal_scroller) = (false, false);
        let mut scroller_on_chain = innermost_scroller_under_pointer;
        while let Some(node) = scroller_on_chain.and_then(|index| self.async_scroll_tree.scroll_node_for_index(index)) {
            if node.is_viewport || (found_vertical_scroller && found_horizontal_scroller) {
                break;
            }
            let scrolls_vertically =
                node.can_be_wheel_scrolled_vertically && node.max_scroll_offset.y > node.min_scroll_offset.y;
            let scrolls_horizontally =
                node.can_be_wheel_scrolled_horizontally && node.max_scroll_offset.x > node.min_scroll_offset.x;
            if (scrolls_vertically && !found_vertical_scroller) || (scrolls_horizontally && !found_horizontal_scroller)
            {
                scrollers.push(node.stable_node_id);
            }
            found_vertical_scroller |= scrolls_vertically;
            found_horizontal_scroller |= scrolls_horizontally;
            scroller_on_chain = node.parent_scroll_node_index;
        }
        scrollers
    }
}
