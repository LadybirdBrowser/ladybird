/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums::{continue_value, display_inside, flex_direction, flex_wrap, overflow, writing_mode};
use crate::css::css_pixels::CssPixels;
use crate::layout::abspos_inputs::AbsposLayoutInputs;
use crate::layout::box_alignment::SelfKeyword;
use crate::layout::formatting_context::{FormattingContextType, formatting_context_type_created_by_node_data};
use crate::layout::fragment_tree::{ItemSizing, SizeHeld};
use crate::layout::layout_node_arena::{AncestorIntrinsicSizes, AncestorInvalidation};
use crate::layout::node_data::{AncestorFact, NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::layout::sizing_context::is_plain_auto;
use crate::layout::{ComputedValuesView, LayoutNodeArena};
use crate::painting::paint_read::PaintRead;

/// The boxes registered as roots of a partial relayout since a layout last took them, in the order they were
/// registered, each once.
#[derive(Clone, Default)]
pub(crate) struct PartialRelayoutBoundaryRoots {
    roots: Vec<NodeSlotId>,
    registered: crate::css::style::fast_hash::FastSet<NodeSlotId>,
    /// How many registered roots were freed since a registration last pruned the freed ones.
    freed: usize,
}

impl PartialRelayoutBoundaryRoots {
    pub(crate) fn roots(&self) -> &[NodeSlotId] {
        &self.roots
    }

    /// Notes that the node `node` names is freed, which the next registration prunes where it is a registered root.
    pub(crate) fn note_freed(&mut self, node: NodeSlotId) {
        if self.registered.contains(&node) {
            self.freed += 1;
        }
    }
}

pub(crate) struct LayoutTreeUpdateClassification {
    pub(crate) marks_partial_relayout_boundary_self_only: bool,
}

/// A partial relayout boundary the planner found its committed layout stands for, with the containing block that layout
/// was laid out in, which the tree as built still gives the box. Only the planner makes one, so the relayout of a
/// boundary starts from the tree, never from a containing block its commit stored that the tree has dropped since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlannedBoundary {
    root: NodeSlotId,
    containing_block: NodeSlotId,
}

impl PlannedBoundary {
    pub(crate) fn root(self) -> NodeSlotId {
        self.root
    }

    pub(crate) fn containing_block(self) -> NodeSlotId {
        self.containing_block
    }
}

/// Whether marking a box for layout marks the anonymous boxes among its children with it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnonymousChildren {
    Mark,
    Leave,
}

impl LayoutNodeArena {
    /// Classifies how a layout tree update on this node reaches layout: a detached node escapes partial relayout, and a
    /// structural self-rebuild on a partial relayout boundary marks the boundary alone, as a child-list mutation cannot
    /// change the boundary's own box kind.
    pub(crate) fn classify_layout_tree_update(
        &mut self,
        node: NodeSlotId,
        reason_is_structural_boundary_self_rebuild: bool,
    ) -> LayoutTreeUpdateClassification {
        let data = self.data(node);
        let (kind, parent) = (data.kind.get(), data.parent.get());

        // A dirty DOM node whose box is outside the layout tree cannot attribute its update to
        // any boundary.
        if parent.is_invalid() && kind != NodeKind::Viewport {
            self.record_partial_relayout_escape();
        }

        LayoutTreeUpdateClassification {
            marks_partial_relayout_boundary_self_only: node_facts::kind_is_box(kind)
                && reason_is_structural_boundary_self_rebuild
                && self.node_is_partial_relayout_boundary(node),
        }
    }

    fn commit_splice_position_is_derivable_from_layout_ancestors(&self, node: NodeSlotId) -> bool {
        let paintable_rows = self.paintable_rows();
        let mut ancestor = self.data(node).parent.get();
        while !ancestor.is_invalid() {
            if paintable_rows.paintable_row_is_populated(ancestor) {
                return true;
            }
            let ancestor_data = self.data(ancestor);
            if !node_facts::node_is_fragmented_inline(ancestor_data, node_facts::node_style_view(ancestor_data)) {
                return false;
            }
            ancestor = ancestor_data.parent.get();
        }
        false
    }

    /// A partial relayout boundary is a box whose subtree can be re-laid out in isolation: its own used size and position
    /// are guaranteed not to change when layout is invalidated somewhere inside its subtree.
    pub(crate) fn node_is_partial_relayout_boundary(&self, node: NodeSlotId) -> bool {
        let data = self.data(node);

        // An absolutely or fixed positioned descendant whose containing block is outside this
        // box's subtree is laid out by a formatting context outside it, which makes subtree
        // isolation impossible for any kind of boundary.
        if node_facts::has_flag(data, NodeFlag::AbsposDescendantEscapes) {
            return false;
        }

        if !self.paintable_rows().paintable_row_is_populated(node)
            && !self.commit_splice_position_is_derivable_from_layout_ancestors(node)
        {
            return false;
        }

        let style = node_facts::node_style_view(data);
        let style_is_absolutely_positioned = style.is_some_and(|style| style.is_absolutely_positioned());

        // An in-flow SVG viewport's used size is determined solely by its own attributes and outer
        // context, never by its children, so its size and position from the previous layout can be
        // reused - provided a commit has actually saved them; its content lays out in the viewport's
        // own user units, so a nested <svg> is just as reproducible from its own root as the
        // outermost one. An absolutely positioned SVG root's placement is not frozen, so it must
        // qualify through the saved-inputs replay path below instead.
        if data.kind.get() == NodeKind::SVGSVGBox && !style_is_absolutely_positioned {
            return node_facts::has_flag(data, NodeFlag::HasCommittedFragmentLink);
        }

        if node_facts::has_flag(data, NodeFlag::Anonymous) || node_facts::has_flag(data, NodeFlag::IsDocumentElement) {
            return false;
        }
        if !style_is_absolutely_positioned {
            return style.is_some_and(|style| self.can_reuse_in_flow_geometry(node, style));
        }
        if self.saved_abspos_layout_inputs(node).is_none() {
            return false;
        }

        // https://drafts.csswg.org/css-anchor-position-1/#fallback-apply
        // NB: Only a full layout pass determines the position fallback styles of a box.
        if style.is_some_and(|style| style.anchor().position_try_fallbacks.length != 0) {
            return false;
        }

        // Only a full layout pass resolves anchor() functions in the inset properties to plain
        // values; a replay from saved inputs cannot.
        if node_facts::has_flag(data, NodeFlag::InsetsUseAnchorFunctions) {
            return false;
        }

        // NB: The same goes for anchor-size() functions in its sizes and margins, which the saved inputs only hold
        //     resolved where the last full layout pass resolved them.
        if style.is_some_and(node_facts::style_sizes_use_anchor_functions) {
            return false;
        }

        // NOTE: Content-dependent sizing (shrink-to-fit, intrinsic constraints, aspect-ratio) does
        //       not disqualify a boundary: replay re-solves the boundary's own size, and a resized
        //       boundary triggers ancestor scrollable overflow recomputation after commit.

        let parent_style = (!data.parent.get().is_invalid())
            .then(|| self.style_view(data.parent.get()))
            .flatten();
        matches!(
            formatting_context_type_created_by_node_data(
                data,
                style,
                node_facts::node_is_flex_or_grid_container(parent_style),
                || parent_style.map(|style| style.writing_mode()),
                || self.uses_math_layout(node),
            ),
            Some(
                FormattingContextType::Block
                    | FormattingContextType::Flex
                    | FormattingContextType::Grid
                    | FormattingContextType::Svg
            )
        )
    }

    fn can_reuse_in_flow_geometry(&self, node: NodeSlotId, style: ComputedValuesView<'_>) -> bool {
        let data = self.data(node);
        if data.kind.get() != NodeKind::BlockContainer
            || !node_facts::has_flag(data, NodeFlag::HasCommittedFragmentLink)
            || !(style.width().is_length() || style.width().is_percentage())
            || !style.height().is_length()
            || !matches!(style.overflow_x(), overflow::HIDDEN | overflow::VISIBLE)
            || style.overflow_y() != style.overflow_x()
            || !style.display().is_block_outside()
            || !matches!(style.display().inside, display_inside::FLOW | display_inside::FLOW_ROOT)
            || style.is_floating()
            || node_facts::has_flag(data, NodeFlag::IsBody)
            || node_facts::has_flag(data, NodeFlag::IsReplacedElement)
            || node_facts::has_flag(data, NodeFlag::UsesButtonLayout)
            || node_facts::has_flag(data, NodeFlag::NeedsOwnGeometryUpdate)
            || node_facts::has_ancestor_fact(data, AncestorFact::InsideMulticolContainer)
            || node_facts::node_lays_out_in_columns(data, style)
            || style.box_values().aspect_ratio.has_preferred_ratio
            || style.continue_() != continue_value::AUTO
            || style.writing_mode() != writing_mode::HORIZONTAL_TB
        {
            return false;
        }

        if !(is_plain_auto(style.min_width()) || style.min_width().is_length())
            || !(is_plain_auto(style.min_height()) || style.min_height().is_length())
            || !(style.max_width().is_none() || style.max_width().is_length())
            || !(style.max_height().is_none() || style.max_height().is_length())
        {
            return false;
        }
        if node_facts::has_flag(data, NodeFlag::IsFlexItem)
            && (style.flex_basis_is_content() || !(is_plain_auto(style.flex_basis()) || style.flex_basis().is_length()))
        {
            return false;
        }

        let visible = style.overflow_x() == overflow::VISIBLE;
        if visible
            && !style.own_style_establishes_block_formatting_context()
            && !node_facts::has_flag(data, NodeFlag::IsFlexItem)
            && !node_facts::has_flag(data, NodeFlag::IsGridItem)
        {
            return false;
        }
        if (visible || style.width().is_percentage()) && !self.item_size_is_independent_of_contents(node, style) {
            return false;
        }
        if style.width().is_percentage()
            && !node_facts::has_flag(data, NodeFlag::IsGridItem)
            && !self.percentage_width_has_independent_basis(data.parent.get())
        {
            return false;
        }
        self.ancestors_ignore_content_baselines(data.parent.get(), style)
    }

    fn item_sizing(&self, node: NodeSlotId) -> ItemSizing {
        self.with_committed_fragment_link(node, |link| {
            link.map_or(ItemSizing::Unknown, |link| link.placement.item_sizing)
        })
    }

    fn item_size_is_independent_of_contents(&self, node: NodeSlotId, style: ComputedValuesView<'_>) -> bool {
        let data = self.data(node);
        if node_facts::has_flag(data, NodeFlag::IsGridItem) {
            return self.item_sizing(node) == ItemSizing::FixedGridColumns
                && (style.overflow_x() == overflow::HIDDEN || style.min_height().is_length());
        }
        if !node_facts::has_flag(data, NodeFlag::IsFlexItem) {
            return true;
        }
        let Some(parent) = self.style_view(data.parent.get()) else {
            return false;
        };
        if !matches!(
            parent.effective_flex_direction(),
            flex_direction::COLUMN | flex_direction::COLUMN_REVERSE
        ) || parent.flex_wrap() != flex_wrap::NOWRAP
        {
            return false;
        }
        // The specified height caps the automatic minimum. With an auto basis, the minimum can only affect the
        // result if the line has to shrink its items.
        style.overflow_x() == overflow::HIDDEN
            || style.min_height().is_length()
            || (is_plain_auto(style.flex_basis())
                && matches!(
                    self.item_sizing(node),
                    ItemSizing::FlexColumn {
                        line_has_room: true,
                        ..
                    }
                ))
    }

    fn percentage_width_has_independent_basis(&self, mut node: NodeSlotId) -> bool {
        while !node.is_invalid() {
            let data = self.data(node);
            if data.kind.get() == NodeKind::Viewport {
                return true;
            }
            let Some(style) = node_facts::node_style_view(data) else {
                return false;
            };
            if style.is_floating()
                || style.is_absolutely_positioned()
                || style.box_values().aspect_ratio.has_preferred_ratio
                || !(is_plain_auto(style.min_width()) || style.min_width().is_length())
                || !(style.max_width().is_none() || style.max_width().is_length())
            {
                return false;
            }
            if node_facts::has_flag(data, NodeFlag::IsGridItem) || node_facts::has_flag(data, NodeFlag::IsFlexItem) {
                match self.item_sizing(node) {
                    ItemSizing::FixedGridColumns => return true,
                    ItemSizing::FlexRowWithDefiniteBasis => {
                        return style.min_width().is_length()
                            && style.max_width().is_length()
                            && style.min_width().to_px(Default::default())
                                >= style.max_width().to_px(Default::default());
                    }
                    // A definite width in the last layout can itself have come from the contents of the grid.
                    ItemSizing::FlexibleGridColumns
                    | ItemSizing::FlexColumn {
                        width_follows_container: true,
                        ..
                    } => {
                        node = data.parent.get();
                        continue;
                    }
                    _ => return false,
                }
            }
            if style.width().is_length() {
                return true;
            }
            if !(is_plain_auto(style.width()) || style.width().is_percentage())
                || !self.with_committed_fragment_link(node, |link| {
                    link.is_some_and(|link| link.placement.size_held().holds(SizeHeld::INLINE))
                })
            {
                return false;
            }
            node = data.parent.get();
        }
        false
    }

    fn ancestors_ignore_content_baselines<'a>(
        &'a self,
        mut parent: NodeSlotId,
        mut child_style: ComputedValuesView<'a>,
    ) -> bool {
        // A block can pass its first baseline through several ancestors before another box aligns to it.
        while !parent.is_invalid() {
            let parent_data = self.data(parent);
            if parent_data.kind.get() == NodeKind::Viewport {
                return true;
            }
            let Some(parent_style) = node_facts::node_style_view(parent_data) else {
                return false;
            };
            let display = parent_style.display();
            if !matches!(parent_data.kind.get(), NodeKind::BlockContainer | NodeKind::Box)
                || !display.is_block_outside()
                || parent_style.writing_mode() != writing_mode::HORIZONTAL_TB
                || parent_style.continue_() != continue_value::AUTO
                || node_facts::has_flag(parent_data, NodeFlag::UsesButtonLayout)
            {
                return false;
            }
            match display.inside {
                display_inside::FLOW | display_inside::FLOW_ROOT => {}
                display_inside::FLEX | display_inside::GRID => {
                    if SelfKeyword::align_self_of(child_style, Some(parent_style)).0 == SelfKeyword::Baseline
                        || SelfKeyword::justify_self_of(child_style, Some(parent_style)).0 == SelfKeyword::Baseline
                        || child_style.align_self_is_last_baseline()
                        || parent_style.align_items_is_last_baseline()
                    {
                        return false;
                    }
                }
                _ => return false,
            }
            child_style = parent_style;
            parent = parent_data.parent.get();
        }
        false
    }

    pub(crate) fn register_partial_relayout_boundary_root(&mut self, node: NodeSlotId) {
        let kind = self.data(node).kind.get();
        assert!(node_facts::kind_is_box(kind));
        let mut roots = std::mem::take(&mut self.partial_relayout_boundary_roots);
        if roots.freed != 0 {
            roots.roots.retain(|candidate| self.slot_is_live(*candidate));
            roots.registered.retain(|candidate| self.slot_is_live(*candidate));
            roots.freed = 0;
        }
        if roots.registered.insert(node) {
            roots.roots.push(node);
        }
        self.partial_relayout_boundary_roots = roots;
    }

    /// Counts stale entries for freed nodes on purpose: the C++ side treats a nonempty
    /// root set as "layout is not up to date", and a freed boundary still attributes a
    /// pending update, exactly as a nulled-out weak pointer did.
    pub(crate) fn has_partial_relayout_boundary_roots(&self) -> bool {
        !self.partial_relayout_boundary_roots.roots.is_empty()
    }

    pub(crate) fn take_partial_relayout_boundary_roots(&mut self) -> Vec<NodeSlotId> {
        self.skipped_contents_changes_await_layout = false;
        std::mem::take(&mut self.partial_relayout_boundary_roots).roots
    }

    pub(crate) fn record_partial_relayout_escape(&mut self) {
        self.pending_updates_escape_partial_relayout = true;
    }

    pub(crate) fn clear_partial_relayout_escape(&mut self) {
        self.pending_updates_escape_partial_relayout = false;
    }

    pub(crate) fn node_needs_layout_update(&self, node: NodeSlotId) -> bool {
        node_facts::has_flag(self.data(node), NodeFlag::NeedsLayoutUpdate)
    }

    /// Plans a partial relayout against the subtree roots the last layout tree build left
    /// pending, consuming them.
    pub(crate) fn plan_partial_relayout_with_pending_rebuilt_roots(
        &mut self,
        root: NodeSlotId,
        registered_root_slots: &[NodeSlotId],
    ) -> Option<Vec<PlannedBoundary>> {
        let rebuilt_subtree_root_slots = self.take_pending_rebuilt_subtree_roots();
        self.plan_partial_relayout(root, registered_root_slots, &rebuilt_subtree_root_slots)
    }

    /// Whether the pending update may be satisfied by re-laying out only registered boundary
    /// subtrees. Decided before the layout tree build, so an ineligible update takes the full
    /// layout path's build instead. `root` may be the invalid slot when no tree exists yet.
    pub(crate) fn partial_relayout_may_be_attempted(
        &self,
        root: NodeSlotId,
        registered_root_slots: &[NodeSlotId],
        facts: FfiPartialRelayoutHostFacts,
    ) -> bool {
        !(root.is_invalid()
            || self.needs_full_layout_tree_update()
            || self.pending_updates_escape_partial_relayout
            || (registered_root_slots.is_empty()
                && !self.child_list_changes_await_build
                && !self.skipped_contents_changes_await_layout)
            || self.node_needs_layout_update(root)
            || facts.container_query_evaluation_is_pending
            || facts.should_collect_devtools_layout_data)
    }

    /// Selects the boundary subtrees to relay out after the layout tree build. Consumes the
    /// escape bit either way: a refusal here is followed by a full layout pass in the same
    /// update.
    pub(crate) fn plan_partial_relayout(
        &mut self,
        root: NodeSlotId,
        registered_root_slots: &[NodeSlotId],
        rebuilt_subtree_root_slots: &[NodeSlotId],
    ) -> Option<Vec<PlannedBoundary>> {
        let pending_updates_escaped = std::mem::replace(&mut self.pending_updates_escape_partial_relayout, false);
        // NB: A build can replace the root, which leaves nothing laid out around the boundaries, and no mark on the new box.
        if self.node_needs_layout_update(root)
            || pending_updates_escaped
            || !self.paintable_rows().paintable_row_is_populated(root)
        {
            return None;
        }
        self.collect_partial_relayout_roots(registered_root_slots, rebuilt_subtree_root_slots)
    }

    fn subtree_may_affect_anchor_positioning(&self, root: NodeSlotId, will_relayout_subtree: bool) -> bool {
        // Providers in this subtree can change the geometry or anchor selection of consumers
        // elsewhere. Consumers in this subtree cannot resolve anchors outside the partial pass.
        // The planner checks the post-build tree so new providers and unresolved consumers count too.
        // Removed consumers need no resolution, but removed providers can affect surviving consumers.
        let mut affects_anchor_positioning = false;
        self.for_each_node_in_layout_subtree_in_pre_order_with_pruning(root, |node| {
            let data = self.data(node);
            affects_anchor_positioning = affects_anchor_positioning
                || self.node_is_anchor_candidate(node, data)
                || (will_relayout_subtree
                    && (node_facts::node_uses_anchor_positioning(data)
                        || self.implicit_anchor_element(node).is_some()));
            !affects_anchor_positioning
        });
        affects_anchor_positioning
    }

    fn nearest_inclusive_partial_relayout_boundary(&self, node: NodeSlotId) -> Option<NodeSlotId> {
        let (node_kind, mut ancestor) = {
            let data = self.data(node);
            (data.kind.get(), data.parent.get())
        };
        if node_facts::kind_is_box(node_kind) && self.node_is_partial_relayout_boundary(node) {
            return Some(node);
        }
        while !ancestor.is_invalid() {
            let (ancestor_kind, ancestor_parent) = {
                let data = self.data(ancestor);
                (data.kind.get(), data.parent.get())
            };
            if node_facts::kind_is_box(ancestor_kind) && self.node_is_partial_relayout_boundary(ancestor) {
                return Some(ancestor);
            }
            ancestor = ancestor_parent;
        }
        None
    }

    /// Collects the live boundary set from the post-build tree: registered boundaries that
    /// survived the build, plus the nearest boundary containing each rebuilt subtree - which
    /// re-discovers a boundary whose own box the build replaced, since the saved layout inputs
    /// carried over to the replacement. Returns an empty list when the build left nothing to lay
    /// out again, and None when a boundary disqualifies partial relayout, a rebuilt subtree lies
    /// in no boundary, no boundary is left to relay out, or one may affect anchor positioning.
    pub(crate) fn collect_partial_relayout_roots(
        &self,
        registered_root_slots: &[NodeSlotId],
        rebuilt_subtree_root_slots: &[NodeSlotId],
    ) -> Option<Vec<PlannedBoundary>> {
        // NB: A build whose changes left no box to lay out again, such as one that took out boxes their containing block
        //     lays out alone, owes no relayout.
        if registered_root_slots.is_empty() && rebuilt_subtree_root_slots.is_empty() {
            return Some(Vec::new());
        }
        let mut collected_boundaries: crate::css::style::fast_hash::FastSet<NodeSlotId> = Default::default();
        let mut partial_relayout_roots: Vec<PlannedBoundary> = Vec::new();
        let mut collect_boundary = |boundary: NodeSlotId, boundary_box_was_replaced: bool| -> bool {
            if !collected_boundaries.insert(boundary) {
                return true;
            }

            // A replaced box applies the saved-inputs validity check unconditionally: the change
            // that drove the replacement cannot be classified anymore.
            let boundary_data = self.data(boundary);
            let saved_inputs_may_be_style_stale =
                node_facts::has_flag(boundary_data, NodeFlag::NeedsOwnGeometryUpdate) || boundary_box_was_replaced;
            let boundary_is_absolutely_positioned =
                node_facts::node_style_view(boundary_data).is_some_and(|style| style.is_absolutely_positioned());
            if saved_inputs_may_be_style_stale
                && boundary_is_absolutely_positioned
                && !self.node_can_replay_saved_abspos_layout_inputs_after_style_change(boundary)
            {
                return false;
            }

            let Some(containing_block) = self.containing_block_the_commit_stands_in(boundary) else {
                return false;
            };
            partial_relayout_roots.push(PlannedBoundary {
                root: boundary,
                containing_block,
            });
            true
        };

        for &slot in registered_root_slots {
            // A boundary that did not survive the build was either replaced (re-discovered
            // through the rebuilt subtree roots below) or removed together with the dirt
            // inside it (the removal dirtied its parent, whose own marking covers the
            // mutation). Slot generations make the stale slot ids of such boundaries
            // resolve to no live slot.
            if !self.slot_is_live(slot) {
                continue;
            }
            let parent = self.data(slot).parent.get();
            if parent.is_invalid() {
                continue;
            }
            if !self.node_is_partial_relayout_boundary(slot) || !collect_boundary(slot, false) {
                return None;
            }
        }

        let mut skipped_rebuilt_subtrees = false;
        for &rebuilt_root in rebuilt_subtree_root_slots {
            // NB: A subtree rebuilt in the contents of a box that skips them is not laid out, and changes nothing around
            //     the box, which has size containment.
            if !self.nearest_ancestor_skipping_contents(rebuilt_root).is_invalid() {
                skipped_rebuilt_subtrees = true;
                continue;
            }
            // Every rebuilt subtree must lie inside a boundary for its dirt to be confined.
            // The rebuilt box itself may qualify with its committed row still pending; boundaries
            // above it were not replaced and must have one.
            let containing_boundary = self.nearest_inclusive_partial_relayout_boundary(rebuilt_root)?;
            if !collect_boundary(containing_boundary, containing_boundary == rebuilt_root) {
                return None;
            }
        }

        // A root nested inside another root is relaid out as part of the ancestor's subtree.
        partial_relayout_roots.retain(|boundary| {
            let mut ancestor = self.data(boundary.root).parent.get();
            while !ancestor.is_invalid() {
                if collected_boundaries.contains(&ancestor) {
                    return false;
                }
                ancestor = self.data(ancestor).parent.get();
            }
            true
        });

        if partial_relayout_roots.is_empty() && skipped_rebuilt_subtrees && registered_root_slots.is_empty() {
            return Some(Vec::new());
        }
        if partial_relayout_roots.is_empty()
            || partial_relayout_roots
                .iter()
                .any(|boundary| self.subtree_may_affect_anchor_positioning(boundary.root, true))
        {
            return None;
        }
        Some(partial_relayout_roots)
    }

    /// The containing block the committed layout of the boundary `node` was laid out in, where the tree as built still
    /// gives the box that containing block. A box the build freed, replaced, or put another containing block in place
    /// of leaves the commit nothing to relay out from: the slot the commit names may hold a box of a later tree.
    fn containing_block_the_commit_stands_in(&self, node: NodeSlotId) -> Option<NodeSlotId> {
        let data = self.data(node);
        let committed = if node_facts::node_style_view(data).is_some_and(|style| style.is_absolutely_positioned()) {
            self.saved_abspos_layout_inputs(node)?.containing_block
        } else {
            self.with_committed_fragment_link(node, |link| link.map(|link| link.placement.containing_block))?
        };
        (!committed.is_invalid() && committed == self.containing_block_by_walking_ancestors(node)).then_some(committed)
    }

    pub(crate) fn node_can_replay_saved_abspos_layout_inputs_after_style_change(&self, node: NodeSlotId) -> bool {
        let data = self.data(node);
        let Some(inputs) = self.saved_abspos_layout_inputs(node) else {
            return false;
        };
        if inputs.containing_block.is_invalid() || !self.slot_is_live(inputs.containing_block) {
            return false;
        }
        if inputs.containing_block_info.derives_from_own_computed_values() {
            return false;
        }
        // What the box's anchor functions resolved to last time says nothing of the style it has now.
        if inputs.resolved_anchor_insets.is_some() {
            return false;
        }

        let Some(style) = node_facts::node_style_view(data) else {
            return false;
        };
        let style = crate::layout::StyleValues::new(style).in_frame(inputs.frame);
        let inline_uses_static_position = style.inset_left().is_auto() && style.inset_right().is_auto();
        let block_uses_static_position = style.inset_top().is_auto() && style.inset_bottom().is_auto();
        // NB: The saved inputs hold no static position in an axis the box's insets placed it in. Once it falls back to
        //     its static position there, that has to be computed.
        let (inline_placed_by_insets, block_placed_by_insets) =
            inputs.containing_block_info.axes_placed_by_own_insets();
        if (inline_uses_static_position && inline_placed_by_insets)
            || (block_uses_static_position && block_placed_by_insets)
        {
            return false;
        }
        if (inline_uses_static_position || block_uses_static_position)
            && inputs.static_position_rect.alignment_derives_from_own_computed_values
        {
            return false;
        }

        true
    }

    /// Invalidate what a layout tree build's new boxes reach in the child lists that gained boxes. `lists` are the boxes
    /// of those lists, each with the boxes that went into it.
    ///
    /// A child that is absolutely positioned against the box it was inserted into, with both axes
    /// placed by insets, changes neither that box nor anything around it: its containing block
    /// is the box's committed padding box, and it is laid out on its own from there. Only the
    /// cached runs above it have to forget their children. Any other insertion lays the box out again, while the
    /// anonymous boxes in it that the build left as they were keep their layout. A build whose changes reach beyond what a
    /// partial relayout confines lays each such box out again whole.
    pub(crate) fn invalidate_child_lists_that_gained_boxes(
        &mut self,
        lists: &[(NodeSlotId, Vec<NodeSlotId>)],
        build_changes_are_confined: bool,
    ) {
        self.confined_abspos_layout_inputs.clear();
        self.child_list_changes_await_build = false;
        for (parent, inserted) in lists {
            let parent = *parent;
            // NB: Table fixup can free a box after its list was reconciled.
            if !self.slot_is_live(parent) {
                continue;
            }
            // NB: A boundary lays out alone, as a child list change cannot change its own box.
            let propagate_through_ancestors = !self.node_is_partial_relayout_boundary(parent);
            if !build_changes_are_confined {
                self.set_needs_layout_update_for_child_list_change(parent, propagate_through_ancestors);
                continue;
            }
            let mut inserted = inserted
                .iter()
                .copied()
                .filter(|&child| self.slot_is_live(child) && self.data(child).parent.get() == parent)
                .peekable();
            if inserted.peek().is_none() {
                continue;
            }
            let confined_inputs: Option<Vec<(NodeSlotId, AbsposLayoutInputs)>> = (!self
                .node_needs_layout_update(parent))
            .then(|| {
                inserted
                    .map(|child| Some((child, self.abspos_layout_inputs_confined_to_parent(child)?)))
                    .collect()
            })
            .flatten();
            match confined_inputs {
                Some(confined_inputs) => {
                    self.note_contained_child_list_change(parent);
                    self.confined_abspos_layout_inputs.extend(confined_inputs);
                }
                None => {
                    self.mark_anonymous_children_with_text_indent_for_layout(parent);
                    self.set_needs_layout_update_with(
                        parent,
                        propagate_through_ancestors,
                        AnonymousChildren::Leave,
                        AncestorInvalidation::ChildListChange,
                    );
                }
            }
        }
    }

    /// The child can be laid out or removed on its own only if its containing
    /// block has a committed padding box. A fragmented inline gets its geometry
    /// from its line fragments, which the change can affect.
    fn can_confine_abspos_child_change(&self, parent: NodeSlotId, child: NodeSlotId, inserting: bool) -> bool {
        let data = self.data(parent);
        node_facts::kind_is_box(data.kind.get())
            && !node_facts::node_is_fragmented_inline(data, node_facts::node_style_view(data))
            && self.paintable_rows().paintable_row_is_populated(parent)
            && !self.subtree_may_affect_anchor_positioning(child, inserting)
            && !self.abspos_child_may_affect_text_box_trim(parent, child)
    }

    /// Layout inputs for a new absolutely positioned box, derived from its parent's committed
    /// geometry, when nothing but that geometry and the box's own style places it.
    fn abspos_layout_inputs_confined_to_parent(&self, node: NodeSlotId) -> Option<AbsposLayoutInputs> {
        use crate::css::css_enums::positioning;
        use crate::layout::AxisEdge;
        use crate::layout::abspos_inputs::{
            AbsposAxisMode, AbsposContainingBlockInfo, AxisPlacement, StaticPositionRect,
        };
        use crate::layout::geometry::{Frame, LogicalOffset, LogicalRect, LogicalSize};

        let data = self.data(node);
        if !node_facts::kind_is_box(data.kind.get())
            || data.flags.get() & (NodeFlag::Anonymous as u32 | NodeFlag::InsetsUseAnchorFunctions as u32) != 0
        {
            return None;
        }
        let parent = data.parent.get();
        if parent.is_invalid()
            || !node_facts::has_flag(self.data(parent), NodeFlag::EstablishesAbsolutePositionContainingBlock)
            || !self.can_confine_abspos_child_change(parent, node, true)
        {
            return None;
        }
        let style = node_facts::node_style_view(data)?;
        let anchor = style.anchor();
        if style.position() != positioning::ABSOLUTE
            || style.has_position_anchor()
            || self.implicit_anchor_element(node).is_some()
            || anchor.position_area.length != 0
            || anchor.position_try_fallbacks.length != 0
        {
            return None;
        }
        // This path cannot resolve anchors. The row flag already ruled out anchor functions in the insets.
        if node_facts::style_sizes_use_anchor_functions(style) {
            return None;
        }
        // A static position depends on where the box would have been in flow.
        let inset = &style.surround().inset;
        if (inset.left.is_auto() && inset.right.is_auto()) || (inset.top.is_auto() && inset.bottom.is_auto()) {
            return None;
        }

        let parent_data = self.data(parent);
        // A grid container places its absolutely positioned children in grid areas, and a table's
        // own box is not what its cells' children are positioned against.
        let parent_style = node_facts::node_style_view(parent_data);
        let grandparent = parent_data.parent.get();
        let grandparent_style = (!grandparent.is_invalid())
            .then(|| self.style_view(grandparent))
            .flatten();
        if !matches!(
            formatting_context_type_created_by_node_data(
                parent_data,
                parent_style,
                node_facts::node_is_flex_or_grid_container(grandparent_style),
                || grandparent_style.map(|style| style.writing_mode()),
                || self.uses_math_layout(parent),
            ),
            None | Some(FormattingContextType::Block | FormattingContextType::Flex)
        ) {
            return None;
        }

        let placed_by_insets = AxisPlacement {
            mode: AbsposAxisMode::InsetFromRect,
            alignment: None,
        };
        // The committed fragment is in physical coordinates. The partial layout pass
        // places the child in its containing block's writing mode, just like a full pass.
        let frame = Frame::of(parent_style?.writing_mode());
        let sides = self.with_committed_fragment_link(parent, |link| {
            link.map(|link| link.fragment.sides.in_frame(Frame::PHYSICAL, frame))
        })?;
        let padding = sides.padding;
        let content_size = sides.content_size;
        Some(AbsposLayoutInputs {
            containing_block: parent,
            inline_containing_block: NodeSlotId::INVALID,
            static_position_rect: StaticPositionRect {
                rect: LogicalRect::default(),
                inline_alignment: AxisEdge::Start,
                block_alignment: AxisEdge::Start,
                alignment_derives_from_own_computed_values: false,
                inline_safe_fallback: None,
                block_safe_fallback: None,
            },
            containing_block_info: AbsposContainingBlockInfo {
                rect: LogicalRect {
                    offset: LogicalOffset {
                        inline_offset: -padding.left,
                        block_offset: -padding.top,
                    },
                    size: LogicalSize {
                        inline_size: content_size.width + padding.left + padding.right,
                        block_size: content_size.height + padding.top + padding.bottom,
                    },
                },
                inline_placement: placed_by_insets,
                block_placement: placed_by_insets,
                position_area_original_rect: None,
                grid_area_original_rect: None,
            },
            resolved_anchor_insets: None,
            resolved_anchor_sizes: Default::default(),
            position_option: Default::default(),
            frame,
        })
    }

    /// A static position marker can occupy the first or last line, changing which
    /// of its siblings receive the trim, even if insets place the box.
    fn abspos_child_may_affect_text_box_trim(&self, parent: NodeSlotId, child: NodeSlotId) -> bool {
        self.text_box_trim_sides(parent).is_some()
            && self
                .style_view(child)
                .is_some_and(|style| style.display_before_box_type_transformation().is_inline_outside())
    }

    /// An absolutely positioned child left `parent`, which is its containing block.
    /// Unless the removal affects anchor positioning or line trimming, only the cached runs
    /// that still describe it and the scrollable overflow it contributed to are invalidated.
    pub(crate) fn note_contained_abspos_child_removal(&mut self, parent: NodeSlotId, child: NodeSlotId) {
        if !self.can_confine_abspos_child_change(parent, child, false) {
            self.set_needs_layout_update_for_child_list_change(parent, true);
            return;
        }
        self.note_contained_child_list_change(parent);
        self.request_fragment_overflow_recalculation(parent);
    }

    /// What a box that is not laid out again still owes a child list change that stays inside its
    /// children: the cached runs that describe the old list, and the paint that depends on it.
    fn note_contained_child_list_change(&mut self, parent: NodeSlotId) {
        use crate::layout::node_data::DomPaintFact;
        use crate::painting::record::change_ticks::RowPaintChange;

        self.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(parent);
        // A committed row plans its children's paint, and an empty editable box is a caret target
        // only while it has nothing to paint in it.
        let mut paint_change = RowPaintChange::ORDER;
        if crate::painting::node_painting::has_lines(self, parent)
            && self.node_has_dom_paint_fact(parent, DomPaintFact::EditableOrEditingHost)
        {
            paint_change |= RowPaintChange::EVERYTHING_IT_PAINTS;
        }
        self.note_paint_change(parent, paint_change);
    }

    /// Marks for layout every box whose style renders in one of the font cascades of `font_lists`, which loads filled
    /// faces into in place: as with a font fallback list resolving a loaded face, the styles stay, and only what lays
    /// their text out runs again.
    pub(crate) fn relayout_users_of_font_lists(&mut self, font_lists: &[u64]) {
        let mut users = Vec::new();
        let mut node = self.bound_viewport_row();
        while !node.is_invalid() {
            if self
                .node_style_if_live(node)
                .is_some_and(|style| font_lists.contains(&(style.font().frozen_font_list.as_raw() as u64)))
            {
                users.push(node);
            }
            let data = self.data(node);
            node = data.first_child.get();
            if node.is_invalid() {
                let mut current = data;
                loop {
                    node = current.next_sibling.get();
                    if !node.is_invalid() {
                        break;
                    }
                    let parent = current.parent.get();
                    if parent.is_invalid() {
                        break;
                    }
                    current = self.data(parent);
                }
            }
        }
        // NB: A box can render its part of a first formatted line in another cascade than the rest of its text.
        users.extend(
            self.first_line_styles()
                .iter()
                .filter(|(_, style)| font_lists.contains(&(style.style().font().frozen_font_list.as_raw() as u64)))
                .map(|(&slot, _)| slot),
        );
        for user in users {
            self.enroll_node_for_replaced_content_facts_sync_if_eligible(user);
            self.set_needs_layout_update(user, true);
        }
    }

    pub(crate) fn set_needs_layout_update(&mut self, node: NodeSlotId, propagate_through_ancestors: bool) {
        self.note_row_marked_for_layout_itself(node);
        self.set_needs_layout_update_with(
            node,
            propagate_through_ancestors,
            AnonymousChildren::Mark,
            AncestorInvalidation::ContentChange,
        );
    }

    /// Marks `node` for layout because its child list changed, and nothing else about it.
    pub(crate) fn set_needs_layout_update_for_child_list_change(
        &mut self,
        node: NodeSlotId,
        propagate_through_ancestors: bool,
    ) {
        self.note_row_marked_for_layout_itself(node);
        self.mark_anonymous_children_with_text_indent_for_layout(node);
        self.set_needs_layout_update_with(
            node,
            propagate_through_ancestors,
            AnonymousChildren::Mark,
            AncestorInvalidation::ChildListChange,
        );
    }

    /// Marks the anonymous boxes in `node`, whose child list changed, for layout if it has a text-indent. Only the first
    /// of them is indented, which can be another one now. `node` can be marked already without them being so.
    fn mark_anonymous_children_with_text_indent_for_layout(&mut self, node: NodeSlotId) {
        let has_text_indent = self.style_view(node).is_some_and(|style| {
            let indent = style.text_indent();
            indent.contains_percentage() || indent.to_px(CssPixels::default()) != CssPixels::default()
        });
        if has_text_indent {
            self.mark_anonymous_children_for_layout(node);
        }
    }

    fn mark_anonymous_children_for_layout(&mut self, node: NodeSlotId) {
        let mut child = self.data(node).first_child.get();
        while !child.is_invalid() {
            let child_data = self.data(child);
            let (child_kind, child_is_anonymous, next_sibling) = (
                child_data.kind.get(),
                node_facts::has_flag(child_data, NodeFlag::Anonymous),
                child_data.next_sibling.get(),
            );
            if node_facts::kind_is_box(child_kind) && child_is_anonymous && child_kind != NodeKind::TableWrapper {
                self.invalidate_one(child, AncestorInvalidation::ContentChange, true);
                self.set_node_flag(child, NodeFlag::NeedsLayoutUpdate, true);
            }
            child = next_sibling;
        }
    }

    pub(super) fn relayout_boundary_contents(&mut self, node: NodeSlotId) {
        // The tree update already recorded whether the box itself changed. Marking it again would force layout
        // on a geometry read even when only its child list changed.
        self.set_needs_layout_update_with(
            node,
            false,
            AnonymousChildren::Mark,
            AncestorInvalidation::ContentChange,
        );
    }

    /// The nearest ancestor of `node` that skips its contents, where the next layout does not lay them out, or an invalid
    /// id where there is none.
    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    fn nearest_ancestor_skipping_contents(&self, node: NodeSlotId) -> NodeSlotId {
        if !self.may_skip_contents() {
            return NodeSlotId::INVALID;
        }
        let mut child = node;
        let mut ancestor = self.data(node).parent.get();
        while !ancestor.is_invalid() {
            let data = self.data(ancestor);
            // NB: The mask and the clip path of a box are laid out where it skips its contents.
            if data.skips_contents()
                && !self.lays_out_skipped_contents_of(ancestor)
                && !matches!(self.data(child).kind.get(), NodeKind::SVGClipBox | NodeKind::SVGMaskBox)
            {
                return ancestor;
            }
            child = ancestor;
            ancestor = data.parent.get();
        }
        NodeSlotId::INVALID
    }

    fn set_needs_layout_update_with(
        &mut self,
        node: NodeSlotId,
        propagate_through_ancestors: bool,
        anonymous_children: AnonymousChildren,
        invalidation: AncestorInvalidation,
    ) {
        // OPTIMIZATION: A box that skips its contents has size containment and lays out none of them, so a change in
        //               them reaches neither it nor its ancestors. The walks below stop there, and the box marks its
        //               contents for layout when it lays them out again.
        let stop_at = self.nearest_ancestor_skipping_contents(node);
        if !stop_at.is_invalid() {
            self.skipped_contents_changes_await_layout = true;
            self.rows_with_changed_skipped_contents.insert(stop_at);
        }
        let data = self.data(node);
        let (node_was_already_dirty, node_is_box, parent) = {
            (
                data.flags.get() & NodeFlag::NeedsLayoutUpdate as u32 != 0,
                node_facts::kind_is_box(data.kind.get()),
                data.parent.get(),
            )
        };
        // A boundary can keep its used width while its percentage width acts as auto for intrinsic sizing.
        let mut ancestor_intrinsic_sizes = if (node_is_box && Self::box_contributes_to_no_ancestor_intrinsic_size(data))
            || (!propagate_through_ancestors && data.kind.get() == NodeKind::SVGSVGBox)
        {
            AncestorIntrinsicSizes::Kept
        } else {
            AncestorIntrinsicSizes::Reset
        };
        self.invalidate_one(node, invalidation, node_is_box);

        // A dirty node normally implies dirty ancestors, but the walk that marked a partial
        // relayout boundary stopped there and left its ancestors clean, so a through-ancestors
        // invalidation arriving on the boundary itself must still walk and mark them.
        if node_was_already_dirty
            && propagate_through_ancestors
            && !(node_is_box && self.node_is_partial_relayout_boundary(node))
        {
            // NB: A dirty node does not imply that its whole ancestor chain was bumped for the current epoch values or
            //     had its intrinsic sizes reset: the walk that dirtied it may have stopped resetting below it. Doing
            //     either again is free.
            if stop_at.is_invalid() {
                self.invalidate_ancestors_for_change_below(parent, invalidation, ancestor_intrinsic_sizes);
            } else {
                let mut ancestor = parent;
                while !ancestor.is_invalid() && ancestor != stop_at {
                    ancestor = self.invalidate_ancestor_for_change_below(
                        ancestor,
                        invalidation,
                        &mut ancestor_intrinsic_sizes,
                    );
                }
            }
            return;
        }

        self.set_node_flag(node, NodeFlag::NeedsLayoutUpdate, true);

        // Mark any anonymous children generated by this node for layout update.
        // NOTE: if this node generated an anonymous parent, all ancestors are indiscriminately marked below.
        if matches!(anonymous_children, AnonymousChildren::Mark) {
            self.mark_anonymous_children_for_layout(node);
        }

        let mut marks_ancestors_for_layout_update = propagate_through_ancestors;
        let mut descendant = node;
        let mut ancestor = parent;
        while !ancestor.is_invalid() && ancestor != stop_at {
            if !marks_ancestors_for_layout_update
                && self.ancestor_is_already_invalidated(ancestor, invalidation, ancestor_intrinsic_sizes)
            {
                break;
            }
            let ancestor_parent =
                self.invalidate_ancestor_for_change_below(ancestor, invalidation, &mut ancestor_intrinsic_sizes);
            if marks_ancestors_for_layout_update {
                let data = self.data(ancestor);
                if node_facts::has_flag(data, NodeFlag::NeedsLayoutUpdate) {
                    marks_ancestors_for_layout_update = false;
                } else {
                    let ancestor_is_box = node_facts::kind_is_box(data.kind.get());
                    self.set_node_flag(ancestor, NodeFlag::NeedsLayoutUpdate, true);
                    if ancestor_is_box && self.node_is_partial_relayout_boundary(ancestor) {
                        if self
                            .style_view(ancestor)
                            .is_some_and(|style| style.is_absolutely_positioned() && is_plain_auto(style.width()))
                            && self
                                .style_view(descendant)
                                .is_some_and(|style| style.width().is_percentage())
                        {
                            self.record_partial_relayout_escape();
                        }
                        if stop_at.is_invalid() {
                            self.register_partial_relayout_boundary_root(ancestor);
                        }
                        marks_ancestors_for_layout_update = false;
                    }
                }
            }
            descendant = ancestor;
            ancestor = ancestor_parent;
        }

        if !propagate_through_ancestors && stop_at.is_invalid() {
            self.register_partial_relayout_boundary_root(node);
        }
    }
}

/// The facts the host owns that take an update off the partial relayout path.
#[derive(Clone, Copy)]
pub(crate) struct FfiPartialRelayoutHostFacts {
    pub container_query_evaluation_is_pending: bool,
    pub should_collect_devtools_layout_data: bool,
}

#[cfg(test)]
mod tests {
    use super::FfiPartialRelayoutHostFacts;
    use crate::layout::CssPixels;
    use crate::layout::layout_node_arena::{
        FirstLineMaxContent, IntrinsicInlineSizeMeasurement, IntrinsicSizeCacheKey, LayoutNodeArena, NodeAllocation,
    };
    use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
    use crate::layout::run_state::LayoutScratch;

    fn allocate_box_with_a_dummy_shell(arena: &mut LayoutNodeArena) -> NodeAllocation {
        let allocation = arena.allocate_for_test();
        arena.write_shape(allocation.slot).set_kind(NodeKind::Box);
        allocation
    }

    fn free_node(arena: &mut LayoutNodeArena, allocation: &NodeAllocation) {
        arena
            .free_subtree(allocation.slot)
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn a_box_without_a_committed_row_or_splice_derivable_ancestors_is_not_a_boundary() {
        let mut arena = LayoutNodeArena::new();
        let allocation = arena.allocate_for_test();
        arena.write_shape(allocation.slot).set_kind(NodeKind::Box);
        assert!(!arena.node_is_partial_relayout_boundary(allocation.slot));
        free_node(&mut arena, &allocation);
    }

    #[test]
    fn registering_a_boundary_root_twice_yields_a_single_drained_entry() {
        let mut arena = LayoutNodeArena::new();
        let allocation = allocate_box_with_a_dummy_shell(&mut arena);
        assert!(!arena.has_partial_relayout_boundary_roots());
        arena.register_partial_relayout_boundary_root(allocation.slot);
        arena.register_partial_relayout_boundary_root(allocation.slot);
        assert!(arena.has_partial_relayout_boundary_roots());
        assert_eq!(arena.take_partial_relayout_boundary_roots(), vec![allocation.slot]);
        assert!(!arena.has_partial_relayout_boundary_roots());
        free_node(&mut arena, &allocation);
    }

    #[test]
    fn a_freed_boundary_root_still_counts_as_pending_but_resolves_to_a_dead_shell() {
        let mut arena = LayoutNodeArena::new();
        let allocation = allocate_box_with_a_dummy_shell(&mut arena);
        arena.register_partial_relayout_boundary_root(allocation.slot);
        free_node(&mut arena, &allocation);
        assert!(arena.has_partial_relayout_boundary_roots());
        let reused = allocate_box_with_a_dummy_shell(&mut arena);
        let drained = arena.take_partial_relayout_boundary_roots();
        assert_eq!(drained, vec![allocation.slot]);
        assert!(!arena.slot_is_live(allocation.slot));
        assert!(arena.slot_is_live(reused.slot));
        free_node(&mut arena, &reused);
    }

    #[test]
    fn registering_a_boundary_root_prunes_entries_for_freed_nodes() {
        let mut arena = LayoutNodeArena::new();
        let first = allocate_box_with_a_dummy_shell(&mut arena);
        arena.register_partial_relayout_boundary_root(first.slot);
        free_node(&mut arena, &first);
        let second = allocate_box_with_a_dummy_shell(&mut arena);
        arena.register_partial_relayout_boundary_root(second.slot);
        assert_eq!(arena.take_partial_relayout_boundary_roots(), vec![second.slot]);
        free_node(&mut arena, &second);
    }

    fn node_is_dirty(arena: &LayoutNodeArena, allocation: &NodeAllocation) -> bool {
        arena.data(allocation.slot).flags.get() & NodeFlag::NeedsLayoutUpdate as u32 != 0
    }

    fn store_intrinsic_sizes(scratch: &LayoutScratch, allocations: &[&NodeAllocation]) {
        for allocation in allocations {
            scratch
                .intrinsic_size_caches
                .intrinsic_inline_size_measurement_cache_put(
                    allocation.slot,
                    IntrinsicSizeCacheKey::default(),
                    IntrinsicInlineSizeMeasurement {
                        min_content_inline_size: CssPixels::from_raw(10),
                        max_content_inline_size: CssPixels::from_raw(20),
                        first_line_max_content: FirstLineMaxContent::default(),
                        depends_on_percentage_block_size: false,
                        depends_on_percentage_inline_basis: false,
                        depends_on_block_size: Some(false),
                    },
                );
        }
    }

    fn intrinsic_sizes_are_kept(scratch: &LayoutScratch, allocation: &NodeAllocation) -> bool {
        scratch
            .intrinsic_size_caches
            .intrinsic_inline_size_measurement_cache_get(allocation.slot, IntrinsicSizeCacheKey::default())
            .is_some()
    }

    #[test]
    fn marking_a_node_marks_clean_ancestors_and_drops_their_intrinsic_sizes() {
        let mut arena = LayoutNodeArena::new();
        let mut scratch = LayoutScratch::default();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);
        scratch.apply_memo_invalidations(&mut arena);
        store_intrinsic_sizes(&scratch, &[&parent, &child]);

        arena.set_needs_layout_update(child.slot, true);
        scratch.apply_memo_invalidations(&mut arena);

        assert!(node_is_dirty(&arena, &child));
        assert!(node_is_dirty(&arena, &parent));
        assert!(!intrinsic_sizes_are_kept(&scratch, &child));
        assert!(!intrinsic_sizes_are_kept(&scratch, &parent));
        free_node(&mut arena, &parent);
    }

    #[test]
    fn an_already_dirty_ancestor_stops_the_marking_walk() {
        let mut arena = LayoutNodeArena::new();
        let grandparent = allocate_box_with_a_dummy_shell(&mut arena);
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(grandparent.slot, parent.slot, NodeSlotId::INVALID);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);
        arena.set_node_flag(parent.slot, NodeFlag::NeedsLayoutUpdate, true);

        arena.set_needs_layout_update(child.slot, true);

        assert!(node_is_dirty(&arena, &child));
        assert!(!node_is_dirty(&arena, &grandparent));
        free_node(&mut arena, &grandparent);
    }

    #[test]
    fn remarking_a_dirty_non_boundary_node_leaves_its_parent_clean_and_drops_their_intrinsic_sizes() {
        let mut arena = LayoutNodeArena::new();
        let mut scratch = LayoutScratch::default();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);
        arena.set_node_flag(child.slot, NodeFlag::NeedsLayoutUpdate, true);
        scratch.apply_memo_invalidations(&mut arena);
        store_intrinsic_sizes(&scratch, &[&parent, &child]);

        arena.set_needs_layout_update(child.slot, true);
        scratch.apply_memo_invalidations(&mut arena);

        assert!(!node_is_dirty(&arena, &parent));
        assert!(!intrinsic_sizes_are_kept(&scratch, &child));
        assert!(!intrinsic_sizes_are_kept(&scratch, &parent));
        free_node(&mut arena, &parent);
    }

    #[test]
    fn only_anonymous_non_table_wrapper_box_children_are_marked_alongside_their_parent() {
        let mut arena = LayoutNodeArena::new();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let anonymous_child = allocate_box_with_a_dummy_shell(&mut arena);
        let anonymous_table_wrapper_child = allocate_box_with_a_dummy_shell(&mut arena);
        let named_child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.set_node_flag(anonymous_child.slot, NodeFlag::Anonymous, true);
        arena.set_node_flag(anonymous_table_wrapper_child.slot, NodeFlag::Anonymous, true);
        arena
            .write_shape(anonymous_table_wrapper_child.slot)
            .set_kind(NodeKind::TableWrapper);
        arena.insert_child(parent.slot, anonymous_child.slot, NodeSlotId::INVALID);
        arena.insert_child(parent.slot, anonymous_table_wrapper_child.slot, NodeSlotId::INVALID);
        arena.insert_child(parent.slot, named_child.slot, NodeSlotId::INVALID);

        arena.set_needs_layout_update(parent.slot, true);

        assert!(node_is_dirty(&arena, &parent));
        assert!(node_is_dirty(&arena, &anonymous_child));
        assert!(!node_is_dirty(&arena, &anonymous_table_wrapper_child));
        assert!(!node_is_dirty(&arena, &named_child));
        free_node(&mut arena, &parent);
    }

    #[test]
    fn collecting_roots_skips_stale_registered_slots_and_reports_no_eligible_roots() {
        let mut arena = LayoutNodeArena::new();
        let freed = allocate_box_with_a_dummy_shell(&mut arena);
        let stale_slot = freed.slot;
        free_node(&mut arena, &freed);
        assert_eq!(arena.collect_partial_relayout_roots(&[stale_slot], &[]), None);
    }

    // An in-flow SVG root relays out alone from the containing block its commit placed it in. Where the commit names a
    // box the tree freed, whose slot the box the root sits in now took over, it names a box of an earlier tree: the
    // relayout would lay the root out in it, and every walk that reached the root would find it.
    #[test]
    fn a_boundary_relays_out_only_from_a_committed_containing_block_the_tree_still_gives_it() {
        let mut arena = LayoutNodeArena::new();
        let freed = allocate_box_with_a_dummy_shell(&mut arena);
        let earlier_tree_box = freed.slot;
        free_node(&mut arena, &freed);
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        arena.write_shape(parent.slot).set_kind(NodeKind::BlockContainer);
        assert_eq!(parent.slot.slot_index(), earlier_tree_box.slot_index());
        assert_ne!(parent.slot, earlier_tree_box);
        let svg_root = allocate_box_with_a_dummy_shell(&mut arena);
        arena.write_shape(svg_root.slot).set_kind(NodeKind::SVGSVGBox);
        arena.insert_child(parent.slot, svg_root.slot, NodeSlotId::INVALID);
        arena.populate_paintable_row(svg_root.slot);
        let plan_with_committed_containing_block = |arena: &mut LayoutNodeArena, containing_block| {
            let mut link = crate::layout::fragment_tree::FragmentLink::for_test(svg_root.slot);
            link.placement.containing_block = containing_block;
            arena.set_committed_fragment_link(svg_root.slot, link, None);
            arena.collect_partial_relayout_roots(&[svg_root.slot], &[])
        };

        assert_eq!(
            plan_with_committed_containing_block(&mut arena, parent.slot),
            Some(vec![super::PlannedBoundary {
                root: svg_root.slot,
                containing_block: parent.slot,
            }])
        );
        assert_eq!(plan_with_committed_containing_block(&mut arena, earlier_tree_box), None);
        free_node(&mut arena, &parent);
    }

    #[test]
    fn collecting_roots_fails_for_a_rebuilt_subtree_with_no_containing_boundary() {
        let mut arena = LayoutNodeArena::new();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);
        assert_eq!(arena.collect_partial_relayout_roots(&[], &[child.slot]), None);
        free_node(&mut arena, &parent);
    }

    #[test]
    fn layout_tree_update_classification_escapes_for_a_detached_box_only() {
        let mut arena = LayoutNodeArena::new();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);

        let classification = arena.classify_layout_tree_update(child.slot, false);
        assert!(!arena.pending_updates_escape_partial_relayout);
        assert!(!classification.marks_partial_relayout_boundary_self_only);

        arena.classify_layout_tree_update(parent.slot, false);
        assert!(arena.pending_updates_escape_partial_relayout);
        free_node(&mut arena, &parent);
    }

    fn host_facts_permitting_partial_relayout() -> FfiPartialRelayoutHostFacts {
        FfiPartialRelayoutHostFacts {
            container_query_evaluation_is_pending: false,
            should_collect_devtools_layout_data: false,
        }
    }

    // A parent box with one child registered as a boundary root, drained like a pass would.
    fn arena_with_a_registered_child_root() -> (LayoutNodeArena, NodeAllocation, Vec<NodeSlotId>) {
        let mut arena = LayoutNodeArena::new();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);
        arena.set_needs_layout_update(child.slot, false);
        let registered = arena.take_partial_relayout_boundary_roots();
        assert_eq!(registered, vec![child.slot]);
        (arena, parent, registered)
    }

    #[test]
    fn a_recorded_escape_refuses_the_precheck_until_a_plan_consumes_it() {
        let (mut arena, parent, registered) = arena_with_a_registered_child_root();
        let facts = host_facts_permitting_partial_relayout();

        assert!(arena.partial_relayout_may_be_attempted(parent.slot, &registered, facts));
        arena.record_partial_relayout_escape();
        assert!(!arena.partial_relayout_may_be_attempted(parent.slot, &registered, facts));

        assert_eq!(arena.plan_partial_relayout(parent.slot, &registered, &[]), None);
        assert!(!arena.pending_updates_escape_partial_relayout);
        assert!(arena.partial_relayout_may_be_attempted(parent.slot, &registered, facts));
        free_node(&mut arena, &parent);
    }

    #[test]
    fn a_dirty_root_refuses_both_the_precheck_and_the_plan() {
        let (mut arena, parent, registered) = arena_with_a_registered_child_root();
        arena.set_node_flag(parent.slot, NodeFlag::NeedsLayoutUpdate, true);
        assert!(!arena.partial_relayout_may_be_attempted(
            parent.slot,
            &registered,
            host_facts_permitting_partial_relayout()
        ));
        assert_eq!(arena.plan_partial_relayout(parent.slot, &registered, &[]), None);
        free_node(&mut arena, &parent);
    }

    #[test]
    fn the_precheck_refuses_a_missing_root_an_empty_root_set_and_every_host_fact() {
        let (mut arena, parent, registered) = arena_with_a_registered_child_root();
        let permitted = host_facts_permitting_partial_relayout();

        assert!(!arena.partial_relayout_may_be_attempted(NodeSlotId::INVALID, &registered, permitted));
        assert!(!arena.partial_relayout_may_be_attempted(parent.slot, &[], permitted));

        arena.set_needs_full_layout_tree_update(true);
        assert!(!arena.partial_relayout_may_be_attempted(parent.slot, &registered, permitted));
        arena.set_needs_full_layout_tree_update(false);
        assert!(arena.partial_relayout_may_be_attempted(parent.slot, &registered, permitted));

        let refusing_facts = [
            FfiPartialRelayoutHostFacts {
                container_query_evaluation_is_pending: true,
                ..permitted
            },
            FfiPartialRelayoutHostFacts {
                should_collect_devtools_layout_data: true,
                ..permitted
            },
        ];
        for facts in refusing_facts {
            assert!(!arena.partial_relayout_may_be_attempted(parent.slot, &registered, facts));
        }
        free_node(&mut arena, &parent);
    }

    #[test]
    fn boundary_self_only_marking_records_the_root_and_leaves_the_parent_clean() {
        let mut arena = LayoutNodeArena::new();
        let parent = allocate_box_with_a_dummy_shell(&mut arena);
        let child = allocate_box_with_a_dummy_shell(&mut arena);
        arena.insert_child(parent.slot, child.slot, NodeSlotId::INVALID);

        arena.set_needs_layout_update(child.slot, false);

        assert!(node_is_dirty(&arena, &child));
        assert!(!node_is_dirty(&arena, &parent));
        assert_eq!(arena.take_partial_relayout_boundary_roots(), vec![child.slot]);
        free_node(&mut arena, &parent);
    }
}
