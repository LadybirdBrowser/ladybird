/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tells whether the committed layout still answers a geometry read of a box while layout work is pending. Such a read
//! takes the committed answer and leaves the pending work to the next rendering update.
//!
//! Layout owns the answer, in two parts:
//! - The formatting context that places a box says what of the box follows from its style and its layout input alone
//!   (see [`SizeHeld`]).
//! - The arena notes each box that a change marked for layout, and each box with such a box inside it.
//!
//! A held size stays as it is while the box is not marked and gets the same layout input. A box gets the same layout
//! input while the box that lays it out is not marked and keeps its inline size, and so on up to the viewport.
//!
//! A box with no marked box inside it needs no held size. Another layout gives it the same sizes, as long as it gets
//! the same layout input and nothing beside it reaches into it.
//!
//! This file knows no rule of CSS. The code that sizes a box decides what it holds.

use crate::css::css_enums::{content_visibility, overflow, transform_box, writing_mode};
use crate::css::css_pixels::{CssPixels, FIXED_POINT_DENOMINATOR};
use crate::css::style::tree::StyleNodeID;
use crate::layout::LayoutNodeArena;
use crate::layout::fragment_tree::SizeHeld;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::client_rects::can_compute_client_rects_without_visual_context_update;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_geometry::{fragment_count, page_rect_or_default};
use crate::painting::style_queries::is_fixed_position;

/// How the committed border box of a box holds for a read of its place in the viewport.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommittedRect {
    /// The pending layout may move or size the box.
    DoesNotHold,
    /// The box keeps its committed place in the viewport.
    HoldsInViewport,
    /// The box keeps its committed place in the document, and the viewport keeps its scroll offset.
    HoldsInScrolledDocument,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GeometryNeeded {
    Sizes(SizeHeld),
    PlaceAndSizes,
}

/// Limit how many siblings a proof visits before falling back to layout. Reading every box of a long list
/// could otherwise walk the list once for each box while layout remains pending.
const MOST_SIBLINGS_A_PROOF_WALKS: u32 = 1024;

/// Each container may have the proof walk the siblings before it, so proving a page of many containers could cost more
/// than the layout that it saves.
const MOST_SIZE_CONTAINERS_A_READ_PROVES: usize = 16;

impl LayoutNodeArena {
    /// Notes that a change marked the box `row` itself to be laid out or built again. Until a layout round does that,
    /// its committed geometry may be that of a style it no longer has.
    pub(crate) fn note_row_marked_for_layout_itself(&mut self, row: NodeSlotId) {
        set_row_bit(&mut self.rows_marked_for_layout_themselves, row);
        self.note_layout_change_pending_in_row(row);
    }

    /// Notes that a change is pending in the box `row`: a change of the box itself, or of its child list. A change of
    /// the child list marks no box until the layout tree build finds what it attaches or drops.
    pub(crate) fn note_layout_change_pending_in_row(&mut self, row: NodeSlotId) {
        if !set_row_bit(&mut self.rows_with_changes_of_their_own, row) {
            self.last_proven_geometry = None;
        }
        let mut inside_of = row;
        // NB: A row that has the bit got it together with its ancestors, so the walk stops there. Only a layout tree
        //     build moves a row to other ancestors, and no read goes by the committed layout after one (see
        //     `tree_was_built_ahead_of_layout`).
        while !inside_of.is_invalid() && !set_row_bit(&mut self.rows_with_rows_marked_for_layout_inside, inside_of) {
            inside_of = self.data(inside_of).parent.get();
        }
    }

    /// Forgets every pending change. A layout round that left layout up to date took them all in.
    pub(crate) fn forget_rows_marked_for_layout_themselves(&mut self) {
        self.last_proven_geometry = None;
        self.rows_marked_for_layout_themselves.clear();
        self.rows_with_rows_marked_for_layout_inside.clear();
        self.rows_with_changes_of_their_own.clear();
        self.pending_build_child_lists = Default::default();
        self.tree_was_built_ahead_of_layout = false;
    }

    fn row_is_marked_for_layout_itself(&self, row: NodeSlotId) -> bool {
        row_bit(&self.rows_marked_for_layout_themselves, row)
    }

    /// Whether a change of the box `row` itself is pending: of its style, or of its child list.
    fn row_has_change_of_its_own(&self, row: NodeSlotId) -> bool {
        row_bit(&self.rows_with_changes_of_their_own, row)
    }

    /// Whether a change marked the box `row`, or a box inside it, for layout itself.
    fn row_has_row_marked_for_layout_inside(&self, row: NodeSlotId) -> bool {
        row_bit(&self.rows_with_rows_marked_for_layout_inside, row)
    }

    /// Whether a pending change of the child list of the box `row` is noted, see
    /// [`Self::note_layout_change_pending_in_row`]. The proofs below then see the change.
    pub(crate) fn layout_change_is_noted_in_row(&self, row: NodeSlotId) -> bool {
        self.row_has_change_of_its_own(row) && self.row_has_row_marked_for_layout_inside(row)
    }

    /// Whether the committed size of the box `node` still holds while layout work is pending. The read is of its
    /// inline size and, where `reads_block_size`, of its block size.
    ///
    /// `chain` names the elements whose boxes the box is in now, from its own element up. The box and its ancestors in
    /// the committed layout have to be theirs. The viewport has to have the size that the last complete layout used,
    /// and has to keep its scroll offset (see [`Self::viewport_scroll_offset_holds`]).
    pub(crate) fn committed_box_size_holds(
        &mut self,
        node: NodeSlotId,
        chain: &[u32],
        viewport_size: (i32, i32),
        viewport_scroll_offset: (i32, i32),
        reads_block_size: bool,
    ) -> bool {
        let sizes = if reads_block_size {
            SizeHeld::INLINE.with(SizeHeld::BLOCK)
        } else {
            SizeHeld::INLINE
        };
        self.committed_boxes_are_those_of(node, chain, viewport_size)
            && self.committed_geometry_holds(node, GeometryNeeded::Sizes(sizes))
            && self.viewport_scroll_offset_holds(node, viewport_size, viewport_scroll_offset)
    }

    /// Whether the boxes of the size containers `containers` keep the sizes that size queries and container-relative
    /// units read of them, while layout work is pending. The viewport is expected to keep its size, which the proof of
    /// the box that is read checks.
    pub(crate) fn size_containers_keep_their_sizes(
        &self,
        mut containers: impl ExactSizeIterator<Item = StyleNodeID>,
    ) -> bool {
        // NB: A build of the layout tree may give a container another box, or its first.
        if containers.len() > MOST_SIZE_CONTAINERS_A_READ_PROVES
            || self.needs_full_layout_tree_update()
            || self.tree_was_built_ahead_of_layout
            || self.layout_tree_update_marks().need_build()
        {
            return false;
        }
        containers.all(|container| {
            let row = self.bound_row(container);
            row.is_invalid() || self.size_container_keeps_its_size(row)
        })
    }

    fn size_container_keeps_its_size(&self, container: NodeSlotId) -> bool {
        // NB: Only the inline axis of an inline-size container is queried. That is the inline axis of the boxes that
        //     lay it out where all of them are horizontal.
        let mut only_inline_size_is_queried = self
            .style_view(container)
            .is_some_and(|style| style.is_inline_size_container());
        let mut current = container;
        loop {
            if self.row_is_marked_for_layout_itself(current) {
                return false;
            }
            only_inline_size_is_queried &= self
                .style_view(current)
                .is_none_or(|style| style.writing_mode() == writing_mode::HORIZONTAL_TB);
            let parent = self.data(current).parent.get();
            if parent.is_invalid() {
                break;
            }
            current = parent;
        }
        let sizes = if only_inline_size_is_queried {
            SizeHeld::INLINE
        } else {
            SizeHeld::INLINE.with(SizeHeld::BLOCK)
        };
        self.box_holds(container, Needed::Sizes(sizes))
    }

    /// Whether the committed border box of the box `node` still holds, with its place in the viewport, while layout
    /// work is pending. No ancestor but the viewport may transform or scroll the box. See
    /// [`Self::committed_box_size_holds`].
    pub(crate) fn committed_box_rect_holds(
        &mut self,
        node: NodeSlotId,
        chain: &[u32],
        viewport_size: (i32, i32),
        viewport_scroll_offset: (i32, i32),
    ) -> CommittedRect {
        // NB: A pending layout may change what a transform or a scroll offset does to the box. A box in more than one
        //     fragment has a place for each.
        let holds_in_document = self.committed_boxes_are_those_of(node, chain, viewport_size)
            && can_compute_client_rects_without_visual_context_update(self, node, true)
            && fragment_count(self, node) == 1
            && (self.unchanged_shape_in_isolated_svg(node)
                || self.committed_geometry_holds(node, GeometryNeeded::PlaceAndSizes));
        // NB: Script can see a scroll offset that a layout update changed, whatever it reads.
        if !holds_in_document || !self.viewport_scroll_offset_holds(node, viewport_size, viewport_scroll_offset) {
            return CommittedRect::DoesNotHold;
        }
        if viewport_scroll_offset == (0, 0) {
            return CommittedRect::HoldsInViewport;
        }
        // NB: A fixed positioned box that the viewport places stays where it is in the viewport at any scroll offset,
        //     and so do the boxes in it.
        let mut current = node;
        while let Some((_, laid_out_in)) = self.what_committed_layout_holds_of(current) {
            if is_fixed_position(self, current) && self.data(laid_out_in).kind.get() == NodeKind::Viewport {
                return CommittedRect::HoldsInViewport;
            }
            current = laid_out_in;
        }
        // NB: The visual contexts snap a scroll offset that is not a whole number of pixels, so the committed place
        //     less the offset is not where they show the box.
        if viewport_scroll_offset.1 % FIXED_POINT_DENOMINATOR == 0 {
            CommittedRect::HoldsInScrolledDocument
        } else {
            CommittedRect::DoesNotHold
        }
    }

    /// The proof depends only on committed placements, tree links and which boxes have pending changes.
    /// Editing the same text again leaves those inputs unchanged. The caller still checks the element chain,
    /// pending tree build and viewport on each read.
    fn committed_geometry_holds(&mut self, node: NodeSlotId, needed: GeometryNeeded) -> bool {
        let cached = self.last_proven_geometry == Some((node, needed));
        if cached && !self.verifies_reused_layouts() {
            return true;
        }

        #[cfg(test)]
        {
            self.geometry_proof_walks += 1;
        }
        let holds = match needed {
            // A box that keeps its place with nothing changed in it keeps its sizes too.
            GeometryNeeded::Sizes(sizes) => {
                self.box_holds(node, Needed::Sizes(sizes)) || self.box_keeps_place_and_sizes(node)
            }
            GeometryNeeded::PlaceAndSizes => self.box_keeps_place_and_sizes(node),
        };
        if holds {
            self.last_proven_geometry = Some((node, needed));
        } else {
            assert!(!cached, "stale proof of committed geometry");
        }
        holds
    }

    /// An outer SVG viewport is a replaced box. Its contents cannot change its intrinsic
    /// size or its place in the surrounding layout. When all changes are inside it, a
    /// shape whose geometry depends only on that viewport and its own style stays put.
    /// The caller has already checked the ancestor chain and ruled out nested viewports,
    /// scrollers and transforms outside SVG. Anchors could couple the contents to boxes
    /// elsewhere in the document.
    fn unchanged_shape_in_isolated_svg(&self, node: NodeSlotId) -> bool {
        if self.data(node).kind.get() != NodeKind::SVGGeometryBox
            || self.row_has_row_marked_for_layout_inside(node)
            || self.with_current_committed_fragment(node, |_| ()).is_none()
            || self.may_have_anchor_candidates()
        {
            return false;
        }
        let mut current = node;
        loop {
            let Some(style) = self.style_view(current) else {
                return false;
            };
            // A group's fill and stroke boxes include its other children. A transform
            // relative to either can move even an otherwise unchanged descendant.
            if style.transform().has_offset_path
                || super::used_transform::used_transform_box(style, true) != transform_box::VIEW_BOX
            {
                return false;
            }
            current = self.data(current).parent.get();
            match self.data(current).kind.get() {
                NodeKind::SVGGraphicsBox => {}
                NodeKind::SVGSVGBox => break,
                _ => return false,
            }
        }
        if !self.node_is_partial_relayout_boundary(current) || !self.row_has_row_marked_for_layout_inside(current) {
            return false;
        }
        // No change may reach the layout that sizes and places the viewport itself.
        let mut siblings_left = MOST_SIBLINGS_A_PROOF_WALKS;
        while self.data(current).kind.get() != NodeKind::Viewport {
            let parent = self.data(current).parent.get();
            if self.row_has_change_of_its_own(parent) {
                return false;
            }
            let mut child = self.data(parent).first_child.get();
            while !child.is_invalid() {
                if siblings_left == 0 || (child != current && self.row_has_row_marked_for_layout_inside(child)) {
                    return false;
                }
                siblings_left -= 1;
                child = self.data(child).next_sibling.get();
            }
            current = parent;
        }
        true
    }

    /// Whether the pending layout leaves the viewport scrolled to `viewport_scroll_offset`. A layout update clamps the
    /// scroll offset to the range that the scrollable overflow of the viewport gives it, and script can see that. So a
    /// read that runs no layout needs proof that the offset stays. The proof is a box that reaches the block end of
    /// the scrolled viewport and keeps its place and its sizes.
    fn viewport_scroll_offset_holds(
        &self,
        node: NodeSlotId,
        viewport_size: (i32, i32),
        viewport_scroll_offset: (i32, i32),
    ) -> bool {
        if viewport_scroll_offset == (0, 0) {
            return true;
        }
        if viewport_scroll_offset.0 != 0 || viewport_scroll_offset.1 < 0 {
            return false;
        }
        let mut current = node;
        while self.data(current).kind.get() != NodeKind::Viewport {
            current = self.data(current).parent.get();
            if current.is_invalid() {
                return false;
            }
        }
        let scroll_offset = CssPixels::from_raw(viewport_scroll_offset.1);
        // NB: The box has to reach one pixel past the block end of the scrolled viewport. Then the offset is in range
        //     however the range rounds, also where it was out of range before.
        let block_end_of_scrolled_viewport =
            scroll_offset + CssPixels::from_raw(viewport_size.1) + CssPixels::from_integer(1);
        // NB: A flow keeps the places of the boxes before its first box with a pending change. The walk goes down
        //     through that first box in each flow, and takes the last box before it that reaches far enough.
        loop {
            if self.row_has_change_of_its_own(current) {
                return false;
            }
            let is_in_flow_of_current = |child: NodeSlotId| self.flow_of_parent_keeps_place_of(child).is_some();
            let mut last_box_before_change = NodeSlotId::INVALID;
            let mut child = self.data(current).first_child.get();
            let mut siblings_left = MOST_SIBLINGS_A_PROOF_WALKS;
            while !child.is_invalid() && !self.row_has_row_marked_for_layout_inside(child) {
                if siblings_left == 0 {
                    return false;
                }
                siblings_left -= 1;
                if is_in_flow_of_current(child) {
                    last_box_before_change = child;
                }
                child = self.data(child).next_sibling.get();
            }
            // NB: A box with no area adds nothing to the scrollable overflow of the viewport.
            let reaches_far_enough = |witness: NodeSlotId| {
                let rect = page_rect_or_default(self, witness).on_page();
                rect.bottom() >= block_end_of_scrolled_viewport
                    && rect.width > CssPixels::default()
                    && rect.height > CssPixels::default()
            };
            if !last_box_before_change.is_invalid() && reaches_far_enough(last_box_before_change) {
                return can_compute_client_rects_without_visual_context_update(self, last_box_before_change, true)
                    && fragment_count(self, last_box_before_change) == 1
                    && self.box_keeps_place_and_sizes(last_box_before_change);
            }
            if child.is_invalid() || !is_in_flow_of_current(child) {
                return false;
            }
            // NB: A box that clips or contains its contents keeps them out of the scrollable overflow of the
            //     viewport.
            let shows_its_overflow = PaintRead::node_style_if_live(self, child).is_some_and(|style| {
                style.overflow_x() == overflow::VISIBLE
                    && style.overflow_y() == overflow::VISIBLE
                    && !style.box_values().paint_containment
                    && !style.box_values().layout_containment
                    && style.content_visibility() == content_visibility::VISIBLE
            });
            if !shows_its_overflow {
                return false;
            }
            current = child;
        }
    }

    /// Whether the border box of the box `node` keeps its sizes, and its place in each box that lays it out, up to the
    /// viewport. Expects that no box above `node` is marked for layout itself.
    fn box_keeps_place_and_sizes(&self, node: NodeSlotId) -> bool {
        // NB: A flow lays a box out from the layout input of the box and from the boxes before it. Where the flow keeps
        //     the place of a box that nothing changed in, the box gets what it got before and keeps its whole layout.
        //     Then only the sizes above it have to hold. Any other box has to hold its own sizes.
        let laid_out_in_flow_with_nothing_changed_inside = !self.row_has_row_marked_for_layout_inside(node)
            && self.flow_of_parent_keeps_place_of(node).is_some_and(|held| {
                self.box_holds(
                    self.data(node).parent.get(),
                    Needed::Sizes(Self::sizes_needed_of_box_that_lays_out(held)),
                )
            });
        if !laid_out_in_flow_with_nothing_changed_inside
            && !self.box_holds(node, Needed::Sizes(SizeHeld::INLINE.with(SizeHeld::BLOCK)))
        {
            return false;
        }
        // NB: The sizes hold now, for the box and for each box above it. What is left is that each box keeps its place
        //     in the box that lays it out.
        let mut current = node;
        // Whether `current` was reached from a box that it lays out in its flow and whose place that flow keeps.
        let mut reached_from_box_in_its_flow = false;
        loop {
            let data = self.data(current);
            if data.kind.get() == NodeKind::Viewport {
                return true;
            }
            let Some((held, laid_out_in)) = self.what_committed_layout_holds_of(current) else {
                return false;
            };
            // NB: A change inside a box can move the box itself: a margin of its contents may collapse with its own
            //     block-start margin, or margins may collapse through it once its contents are gone. This does not
            //     happen to a sealed box, and not where a box in its flow keeps its place.
            if self.row_has_row_marked_for_layout_inside(current)
                && !reached_from_box_in_its_flow
                && !held.holds(SizeHeld::SEALED)
                && !self.unchanged_box_keeps_block_start_of(current)
            {
                return false;
            }
            if held.holds(SizeHeld::PLACE_IN_CONTAINING_BLOCK) {
                reached_from_box_in_its_flow = false;
            } else if self.flow_of_parent_keeps_place_of(current).is_some() {
                // NB: A flow places a box after the boxes before it, so only a change in one of those moves it. A
                //     change of the child list of the parent may put a new box before it.
                if self.row_has_row_marked_for_layout_inside(laid_out_in)
                    && (self.row_has_change_of_its_own(laid_out_in) || self.change_is_pending_before(current))
                {
                    return false;
                }
                // NB: A box that takes in the block size of its parent changes its size with it. If that is this box
                //     or one before it, the parent has to hold its block size too.
                if self.row_has_row_marked_for_layout_inside(laid_out_in)
                    && self.box_or_earlier_sibling_takes_in_block_size_of_parent(current)
                    && !self.box_holds(laid_out_in, Needed::Sizes(SizeHeld::INLINE.with(SizeHeld::BLOCK)))
                {
                    return false;
                }
                reached_from_box_in_its_flow = true;
            } else {
                // NB: No formatting context holds the place of the box, so the box that lays it out has to keep its
                //     whole layout.
                if !self.box_holds(laid_out_in, Needed::WholeLayout) {
                    return false;
                }
                reached_from_box_in_its_flow = false;
            }
            current = laid_out_in;
        }
    }

    /// Whether the block start of `node` stays where it is, whatever changes later in its flow. It does where an
    /// unchanged box in the flow, with nothing changed before it, keeps its place: no margin collapses through such a
    /// box, so only the margins up to it collapse with the block-start margin of `node`.
    fn unchanged_box_keeps_block_start_of(&self, node: NodeSlotId) -> bool {
        if self.row_has_change_of_its_own(node) {
            return false;
        }
        let mut child = self.data(node).first_child.get();
        let mut siblings_left = MOST_SIBLINGS_A_PROOF_WALKS;
        while !child.is_invalid() && !self.row_has_row_marked_for_layout_inside(child) {
            if siblings_left == 0 {
                return false;
            }
            siblings_left -= 1;
            if self.flow_of_parent_keeps_place_of(child).is_some() {
                return true;
            }
            child = self.data(child).next_sibling.get();
        }
        false
    }

    /// Whether the floats before the box `node` stay as they are: no change is pending in a box before it that may
    /// add, move or remove a float. The walk goes up to the box that seals the flow off.
    fn nothing_is_pending_before_in_flow(&self, node: NodeSlotId) -> bool {
        let mut current = node;
        loop {
            let parent = self.data(current).parent.get();
            if parent.is_invalid() {
                return false;
            }
            if self.row_has_row_marked_for_layout_inside(parent)
                && (self.row_has_change_of_its_own(parent) || self.change_is_pending_before(current))
            {
                return false;
            }
            // NB: A box that holds nothing may seal its contents off too. Going past it only makes the proof stricter.
            if self.data(parent).kind.get() == NodeKind::Viewport
                || self
                    .what_committed_layout_holds_of(parent)
                    .is_some_and(|(held, _)| held.holds(SizeHeld::SEALED))
            {
                return true;
            }
            current = parent;
        }
    }

    /// What the committed layout holds of the box `node`, where its parent lays it out in its flow and that flow keeps
    /// its place; otherwise None.
    fn flow_of_parent_keeps_place_of(&self, node: NodeSlotId) -> Option<SizeHeld> {
        let (held, laid_out_in) = self.what_committed_layout_holds_of(node)?;
        (held.holds(SizeHeld::PLACE_IN_FLOW)
            && !held.holds(SizeHeld::PLACE_IN_CONTAINING_BLOCK)
            && laid_out_in == self.data(node).parent.get())
        .then_some(held)
    }

    /// The sizes that the box that lays out a box holding `held` has to hold, so that the box gets the same layout
    /// input.
    fn sizes_needed_of_box_that_lays_out(held: SizeHeld) -> SizeHeld {
        // NB: The layout input of a box is made before its contents are laid out, from the style and the inline size
        //     of the box that lays it out. So only inline sizes matter above the box, unless the formatting context
        //     that placed it says that it took in the block size too.
        if held.holds(SizeHeld::TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK) {
            SizeHeld::INLINE.with(SizeHeld::BLOCK)
        } else {
            SizeHeld::INLINE
        }
    }

    /// Whether the box `node`, or a sibling before it that the same parent lays out, takes in the block size of the
    /// parent.
    fn box_or_earlier_sibling_takes_in_block_size_of_parent(&self, node: NodeSlotId) -> bool {
        let parent = self.data(node).parent.get();
        let mut sibling = node;
        let mut siblings_left = MOST_SIBLINGS_A_PROOF_WALKS;
        while !sibling.is_invalid() {
            if siblings_left == 0 {
                return true;
            }
            siblings_left -= 1;
            if self
                .what_committed_layout_holds_of(sibling)
                .is_some_and(|(held, laid_out_in)| {
                    laid_out_in == parent && held.holds(SizeHeld::TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK)
                })
            {
                return true;
            }
            sibling = self.data(sibling).previous_sibling.get();
        }
        false
    }

    /// Whether a change is pending in a sibling before the box `node`.
    fn change_is_pending_before(&self, node: NodeSlotId) -> bool {
        let mut sibling = self.data(node).previous_sibling.get();
        let mut siblings_left = MOST_SIBLINGS_A_PROOF_WALKS;
        while !sibling.is_invalid() {
            if siblings_left == 0 || self.row_has_row_marked_for_layout_inside(sibling) {
                return true;
            }
            siblings_left -= 1;
            sibling = self.data(sibling).previous_sibling.get();
        }
        false
    }

    /// What the formatting context that placed the box `node` holds of it, and the box that lays it out.
    fn what_committed_layout_holds_of(&self, node: NodeSlotId) -> Option<(SizeHeld, NodeSlotId)> {
        GeometryRead::with_committed_fragment_link(self, node, |link| {
            link.map(|link| (link.placement.size_held(), link.placement.containing_block))
        })
        .filter(|(_, laid_out_in)| !laid_out_in.is_invalid() && self.slot_is_live(*laid_out_in))
    }

    /// Whether a read can go by the committed layout of the box `node` at all:
    /// - the committed layout is of the tree and the viewport as they are now,
    /// - the box and its ancestors are those of the elements `chain` names,
    /// - none of them is marked for layout itself.
    fn committed_boxes_are_those_of(&self, node: NodeSlotId, chain: &[u32], viewport_size: (i32, i32)) -> bool {
        if self.needs_full_layout_tree_update()
            || self.tree_was_built_ahead_of_layout
            || self.settled_viewport_size != Some(viewport_size)
        {
            return false;
        }
        if node.is_invalid() || !self.slot_is_live(node) {
            return false;
        }
        let needs_tree_build = self.layout_tree_update_marks().need_build();
        let mut chain = chain.iter();
        let mut current = node;
        loop {
            let data = self.data(current);
            if self.row_is_marked_for_layout_itself(current) {
                return false;
            }
            if data.kind.get() == NodeKind::Viewport {
                return chain.next().is_none();
            }
            let Some(style_node) = self.node_style_node(current) else {
                return false;
            };
            if chain.next() != Some(&style_node.raw()) {
                return false;
            }
            if needs_tree_build && !self.kept_box_holds_published_style(style_node, current) {
                return false;
            }
            current = data.parent.get();
            if current.is_invalid() {
                return false;
            }
        }
    }

    /// Whether the box `node` holds what is `needed` of it, and each box above it holds what the box below needs of
    /// it, up to the viewport. Expects that no box above `node` is marked for layout itself.
    fn box_holds(&self, node: NodeSlotId, mut needed: Needed) -> bool {
        let mut current = node;
        loop {
            let nothing_changed_inside = !self.row_has_row_marked_for_layout_inside(current);
            if needed == Needed::WholeLayout && !nothing_changed_inside {
                return false;
            }
            if self.data(current).kind.get() == NodeKind::Viewport {
                return true;
            }
            let Some((held, laid_out_in)) = self.what_committed_layout_holds_of(current) else {
                return false;
            };
            let sizes_of_box_that_lays_it_out = Self::sizes_needed_of_box_that_lays_out(held);
            // NB: The floats before the box stay where no change is pending before it, and then so does the inline
            //     size that the box takes beside them.
            let inline_size_holds = held.holds(SizeHeld::INLINE)
                || held.holds(SizeHeld::INLINE_BESIDE_FLOATS) && self.nothing_is_pending_before_in_flow(current);
            needed = match needed {
                Needed::Sizes(sizes)
                    if inline_size_holds && (!sizes.holds(SizeHeld::BLOCK) || held.holds(SizeHeld::BLOCK)) =>
                {
                    Needed::Sizes(sizes_of_box_that_lays_it_out)
                }
                // NB: A sealed box with nothing changed inside keeps its whole layout where it gets the same layout
                //     input.
                _ if nothing_changed_inside
                    && held.holds(SizeHeld::SEALED)
                    && (inline_size_holds || held.holds(SizeHeld::INLINE_FITS_CONTENTS)) =>
                {
                    Needed::Sizes(sizes_of_box_that_lays_it_out)
                }
                // NB: Any other box with nothing changed inside keeps its layout where the box that lays it out keeps
                //     its whole layout.
                _ if nothing_changed_inside => Needed::WholeLayout,
                _ => return false,
            };
            current = laid_out_in;
        }
    }
}

/// What a walk up from a read box needs of the next box.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Needed {
    /// The sizes the formatting context that placed the box holds.
    Sizes(SizeHeld),
    /// The whole layout of the box, which it keeps where nothing changed inside it.
    WholeLayout,
}

fn set_row_bit(bits: &mut Vec<u64>, row: NodeSlotId) -> bool {
    let index = row.slot_index() as usize;
    let (word, bit) = (index / 64, 1 << (index % 64));
    if word >= bits.len() {
        bits.resize(word + 1, 0);
    }
    let was_set = bits[word] & bit != 0;
    bits[word] |= bit;
    was_set
}

fn row_bit(bits: &[u64], row: NodeSlotId) -> bool {
    let index = row.slot_index() as usize;
    bits.get(index / 64).is_some_and(|word| word & (1 << (index % 64)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_edits_after_a_box_reuse_its_position_proof() {
        use crate::layout::fragment_tree::{FragmentLink, LinkPlacement};

        let mut arena = LayoutNodeArena::new();
        let viewport = arena.allocate_for_test().slot;
        arena.write_shape(viewport).set_kind(NodeKind::Viewport);
        let [before, target, after] = [(); 3].map(|()| {
            let child = arena.allocate_for_test().slot;
            arena.write_shape(child).set_kind(NodeKind::BlockContainer);
            arena.insert_child(viewport, child, NodeSlotId::INVALID);
            child
        });
        let mut link = FragmentLink::for_test(target);
        let mut shown_as = link.placement.shown_as();
        shown_as.facts.size_held = SizeHeld::PLACE_IN_FLOW;
        link.placement = LinkPlacement::new(Default::default(), shown_as, None, None, None, viewport);
        arena.set_committed_fragment_link(target, link, None);

        let needed = GeometryNeeded::PlaceAndSizes;
        for _ in 0..2 {
            arena.note_layout_change_pending_in_row(after);
            assert!(arena.committed_geometry_holds(target, needed));
        }
        assert_eq!(arena.geometry_proof_walks, 1);

        arena.note_layout_commit();
        assert!(arena.committed_geometry_holds(target, needed));
        assert_eq!(arena.geometry_proof_walks, 2);

        arena.note_layout_change_pending_in_row(before);
        assert!(!arena.committed_geometry_holds(target, needed));
        assert_eq!(arena.geometry_proof_walks, 3);
    }
}
