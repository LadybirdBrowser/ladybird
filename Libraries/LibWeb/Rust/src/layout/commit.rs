/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::style::tree::StyleNodeID;
use crate::layout::node_data::{DomPaintFact, NodeFlag};
use crate::painting::node_painting;
use crate::painting::paint_read::PaintRead;
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::visual_context::dirty::VisualContextBoxDirtyKind;

/// What a commit message tells the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiCommitMessageKind {
    /// The node is a size query container whose content size changed.
    ContentSizeChangedForContainerQueries,
    /// The node is a navigable container whose viewport committed.
    NavigableContainerViewportCommitted,
    /// The node is the element a pseudo-element was generated for, and the pseudo-element's content
    /// or list marker shows the value of the `list-item` counter.
    ListItemCounterValueRendered,
    /// The node is an element whose child list the tree build planned again and whose kept boxes still hold the
    /// `list-item` counter values they had before, which a change in the list moved: none of them showed one.
    ListItemCountersLeftStale,
    /// The node is an SVG resource, a `<mask>`, `<clipPath>` or `<pattern>`, whose content the
    /// tree build laid out under the graphics element `other_style_node` names. The resource
    /// outlives that box, so removing it has to rebuild the subtree the box sits in.
    SvgResourceReferenced,
    /// The node is an element a bypass path reached without a style, which no style update
    /// settled. The tree build built no box for it: the document styles it and builds its box
    /// again.
    UnstyledElementReached,
    /// The node is an element whose layout resolved a container-relative length, so that its
    /// style depends on size container queries.
    StyleDependsOnSizeContainerQuery,
    /// The node is a size query container a container-relative length resolved against.
    SizeQueryContainerResolvedAgainst,
    /// The node is a size query container a container-relative length resolved against before
    /// the container had a committed box, so the document evaluates container queries after
    /// layout.
    ContainerQueryEvaluationNeededAfterLayout,
    BackgroundGeometryChanged,
}

/// One thing layout has to tell the document. The node it is about is named by the style node the
/// style tree gave it, with 0 for the document; no pointer crosses the boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct FfiCommitMessage {
    pub style_node: u32,
    /// A second node the message names, for the kinds that are about a pair. Zero otherwise.
    pub other_style_node: u32,
    pub kind: FfiCommitMessageKind,
}

impl FfiCommitMessage {
    pub(crate) fn new(style_node: u32, kind: FfiCommitMessageKind) -> Self {
        Self {
            style_node,
            other_style_node: 0,
            kind,
        }
    }
}

/// Host notifications contain no arena borrows. Dispatch them only after the
/// mutation phase returns, since C++ can reenter Rust to read or update paint state.
pub(crate) struct CommitNotifications {
    viewport_recommitted: bool,
    messages: Vec<FfiCommitMessage>,
}

impl CommitNotifications {
    /// Adds what the committed layout found out for the document ahead of what the commit itself found, which reads
    /// it: a commit message about a resized container asks whether lengths resolved against it.
    pub(crate) fn prepend_layout_messages(&mut self, messages: Vec<FfiCommitMessage>) {
        if !messages.is_empty() {
            self.messages.splice(0..0, messages);
        }
    }

    /// The size query containers whose content size the commit changed.
    pub(crate) fn resized_size_containers(&self) -> impl Iterator<Item = StyleNodeID> + '_ {
        self.messages
            .iter()
            .filter(|message| message.kind == FfiCommitMessageKind::ContentSizeChangedForContainerQueries)
            .filter_map(|message| StyleNodeID::from_raw(message.style_node))
    }

    /// Whether a length the committed layout resolved reads a size container that had no box, whose queries the host
    /// evaluates once a layout gives it one.
    pub(crate) fn awaits_container_query_evaluation(&self) -> bool {
        self.messages
            .iter()
            .any(|message| message.kind == FfiCommitMessageKind::ContainerQueryEvaluationNeededAfterLayout)
    }

    /// Tells the host of a viewport reset and the commit's messages, which it answers synchronously, while no mutable arena
    /// borrow is active.
    pub(crate) fn notify_host(
        self,
        main_thread: &crate::stage::MainThread,
        read: &crate::render_state::BegunRead,
        host: &FfiLayoutHostCallbacks,
    ) {
        if self.viewport_recommitted
            && let Some(document) = main_thread.host()
            && document.host_tables().has_layout_arena()
        {
            crate::painting::ffi::viewport_row_was_reset(document);
        }
        host.deliver_commit_messages(main_thread, read, &self.messages);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreparedRow {
    None,
    PopulatedByThisCommit,
    ExistedBeforeThisCommit,
}

#[derive(Clone, Copy, Default)]
struct LineRootChanges {
    fragment_changed: bool,
    inline_content_changed: bool,
    inline_item_order_changed: bool,
}

impl LineRootChanges {
    fn all() -> Self {
        Self {
            fragment_changed: true,
            inline_content_changed: true,
            inline_item_order_changed: true,
        }
    }

    fn any(self) -> bool {
        self.fragment_changed || self.inline_content_changed || self.inline_item_order_changed
    }

    fn paint_change_of_inline_box(self, arena: &LayoutNodeArena, node: Node) -> RowPaintChange {
        let mut change = RowPaintChange::NONE;
        if line_root_changes_repaint_inline_box(arena, node, self) {
            change |= RowPaintChange::EVERYTHING_IT_PAINTS;
        }
        if self.inline_item_order_changed {
            change |= RowPaintChange::ORDER;
        }
        change
    }

    fn of_link(change: fragment_tree::LinkChange) -> Self {
        Self {
            fragment_changed: change.fragment_identity_changed,
            inline_content_changed: change.inline_content_changed,
            inline_item_order_changed: change.inline_item_order_changed,
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            fragment_changed: self.fragment_changed || other.fragment_changed,
            inline_content_changed: self.inline_content_changed || other.inline_content_changed,
            inline_item_order_changed: self.inline_item_order_changed || other.inline_item_order_changed,
        }
    }
}

fn has_descendant_dependent_paint(arena: &LayoutNodeArena, node: NodeSlotId) -> bool {
    let kind = arena.data(node).kind.get();
    if node_painting::is_svg(kind)
        || matches!(
            kind,
            NodeKind::FieldSetBox | NodeKind::SVGSVGBox | NodeKind::SVGForeignObjectBox
        )
    {
        return true;
    }
    let Some(style) = arena.node_style_if_live(node) else {
        return true;
    };
    let display = style.display();
    if display.is_table_inside() || display.is_internal_table() || kind == NodeKind::TableWrapper {
        return true;
    }
    // A text-clipped background can collect glyphs from multiple descendant line roots.
    fn clips_text(value: &crate::css::style_value::StyleValueData) -> bool {
        use crate::css::{css_enums, style_value::StyleValueData};
        match value {
            StyleValueData::Keyword { keyword } => {
                css_enums::keyword_to_background_box(*keyword) == Some(css_enums::background_box::TEXT)
            }
            StyleValueData::ValueList { values, .. } => values.as_slice().iter().any(|value| clips_text(value.data())),
            _ => false,
        }
    }
    crate::painting::style_queries::handle_value(&style.background().background_clip).is_some_and(clips_text)
}

fn line_root_changes_repaint_inline_box(
    arena: &LayoutNodeArena,
    inline_box: NodeSlotId,
    line_root_changes: LineRootChanges,
) -> bool {
    line_root_changes.inline_content_changed
        || (line_root_changes.fragment_changed && has_descendant_dependent_paint(arena, inline_box))
}

/// The fragment holding the links a commit meets: a box's fragment, or the top of the pass.
#[derive(Clone, Copy)]
struct Holder {
    /// Invalid at the top of the pass.
    node: Node,
    /// The commit populated the row holding this link and already dirtied its paint order.
    new_row: bool,
    /// Which of its box's fragments the fragment is, or None at the top of the pass.
    fragment_index: Option<u32>,
    /// How many lines the box's earlier fragments hold, by which the fragment's line indices count on.
    line_index_offset: usize,
    line_root_changes: LineRootChanges,
}

impl Holder {
    fn top_of_pass() -> Self {
        Self {
            node: Node::INVALID,
            new_row: false,
            fragment_index: None,
            line_index_offset: 0,
            line_root_changes: Default::default(),
        }
    }

    /// Which fragment of its containing block shows `link`, and how its line indices count on there: a link the
    /// fragment of its containing block holds is shown by that fragment, any other by the first one.
    fn placement_of(&self, link: &FragmentLink) -> (Option<u32>, usize) {
        match self.fragment_index {
            None => (None, 0),
            Some(index) if link.placement.containing_block == self.node => (Some(index), self.line_index_offset),
            Some(_) => (Some(0), 0),
        }
    }
}

/// The fragments of a box broken into several, which commit commits once it met them all.
struct BrokenBox<'tree> {
    fragments: fragment_tree::SlotFragments<'tree>,
    line_count: usize,
    enclosing_line_root_changes: LineRootChanges,
}

/// A box a commit committed anew, with the fragments it committed before, whose links the commit clears unless it met
/// them again.
struct RecommittedBox {
    node: Node,
    previous_fragments: smallvec::SmallVec<[std::sync::Arc<fragment_tree::Fragment>; 1]>,
    previous_inline_content: Option<std::sync::Arc<inline_content::InlineContent>>,
}

impl RecommittedBox {
    fn of(arena: &LayoutNodeArena, node: Node, link: &FragmentLink) -> Self {
        let mut previous_fragments = smallvec::smallvec![link.fragment.clone()];
        let mut previous_inline_content = None;
        if arena.paintable_row_is_populated(node) {
            let side = arena.committed_side_data(node);
            previous_fragments.extend(
                side.box_fragments()
                    .iter()
                    .map(|fragment| fragment.link.fragment.clone()),
            );
            previous_inline_content = side.inline_content.clone();
        }
        Self {
            node,
            previous_fragments,
            previous_inline_content,
        }
    }
}

/// A commit of the fragments of a layout pass, which walks them from the top of the pass and commits each link that
/// changed. The fragment of a box whose committed link it meets again unchanged, in geometry still current, holds the
/// links its subtree committed, so the walk leaves that subtree as it is.
struct Commit<'arena, 'tree> {
    arena: &'arena mut LayoutNodeArena,
    messages: Vec<FfiCommitMessage>,
    viewport_recommitted: bool,
    background_geometry_changed: bool,
    committed_navigable_container_viewports: Vec<Node>,
    /// The number of this commit, which tells the links it met from those it did not.
    number: u32,
    root: Node,
    is_full_commit: bool,
    committed_anew: Vec<Node>,
    recommitted: Vec<RecommittedBox>,
    broken_boxes: crate::fast_hash::FastMap<u32, BrokenBox<'tree>>,
    broken_box_order: Vec<Node>,
    out_of_flow_boxes: Vec<(Node, &'tree crate::layout::abspos_inputs::AbsposLayoutInputs)>,
    pass_level_links: Vec<Node>,
    line_roots: Vec<(Node, LineRootChanges)>,
    pieces_only_moved_by_inline_box_slot_index: Vec<bool>,
}

impl<'tree> Commit<'_, 'tree> {
    fn arena(&self) -> &LayoutNodeArena {
        self.arena
    }

    fn arena_mut(&mut self) -> &mut LayoutNodeArena {
        self.arena
    }

    fn note_background_geometry_change(&mut self, node: Node, moved: bool) {
        use crate::css::css_enums::overflow::VISIBLE;
        use crate::painting::style_queries;
        use crate::painting::visual_context::node_values::used_overflow;

        if !self.arena().force_dark_enabled || self.background_geometry_changed {
            return;
        }
        let arena = self.arena();
        let affects_samples = |slot| {
            arena.node_style_if_live(slot).is_some_and(|style| {
                style.effects().opacity != 1.0
                    || style_queries::has_css_transform(arena, slot, style)
                    || style_queries::alters_what_it_paints(style)
                    || (node_facts::kind_is_box(arena.data(slot).kind.get())
                        && (libgfx_rust::Color(style.background_color()).alpha() == 255
                            || style_queries::background_layers_have_image(style)))
            })
        };
        // Moving a containing block moves even the backgrounds in subtrees whose fragment links layout reuses.
        self.background_geometry_changed = affects_samples(node)
            || arena
                .node_style_if_live(node)
                .is_some_and(|style| used_overflow(arena, node, style) != (VISIBLE, VISIBLE))
            || (moved
                && std::iter::successors(arena.node_first_child_if_live(node), |&child| {
                    arena.next_node_in_layout_subtree_in_pre_order(node, child)
                })
                .any(affects_samples));
    }

    fn discard_absolute_rects_memoized_during_commit(&mut self) {
        self.arena_mut().clear_page_rect_memo();
    }

    fn was_met(&self, node: Node) -> bool {
        self.arena()
            .committed_link_holder(node)
            .is_some_and(|(_, number)| number == self.number)
    }

    fn meet(&mut self, link: &'tree FragmentLink, holder: &Holder) {
        let node = link.fragment.node;
        debug_assert!(
            link.fragment.outer_links != fragment_tree::OuterLinks::AwaitingContainingBlockSize,
            "{node:?} reaches commit with links that await the size of their containing block"
        );
        let at_pass_level = holder.node.is_invalid();
        let partial_pass_level = at_pass_level && !self.is_full_commit;
        let previous_holder = if partial_pass_level {
            self.arena().committed_link_holder(node).map(|(holder, _)| holder)
        } else {
            None
        };
        // NB: A partial relayout does not visit the parent fragment holding its root.
        let keeps_its_holder = partial_pass_level && node == self.root;
        let recorded_holder = if keeps_its_holder {
            previous_holder.unwrap_or(Node::INVALID)
        } else {
            holder.node
        };
        let number = self.number;
        self.arena_mut()
            .note_committed_link_holder(node, recorded_holder, number);
        let containing_block = link.placement.containing_block;
        if !containing_block.is_invalid() {
            let held_by_containing_block = recorded_holder == containing_block
                || self
                    .arena()
                    .committed_link_holder(recorded_holder)
                    .is_some_and(|(holder_of_holder, _)| holder_of_holder == containing_block);
            self.arena_mut()
                .note_whether_link_is_held_apart_from_its_containing_block(
                    node,
                    containing_block,
                    !held_by_containing_block,
                );
        }
        let was_at_pass_level = previous_holder.is_some_and(|holder| holder.is_invalid());
        if at_pass_level && !keeps_its_holder && !was_at_pass_level {
            self.pass_level_links.push(node);
        }
        if let Some(inputs) = link.placement.abspos_layout_inputs() {
            self.out_of_flow_boxes.push((node, inputs));
        }
        let (containing_block_fragment, line_index_offset) = holder.placement_of(link);
        if link.fragment.breaks.box_is_broken() {
            self.meet_broken_box(link, containing_block_fragment, line_index_offset, holder);
            return;
        }
        if self.reuse_committed_fragment(node, link, containing_block_fragment, holder) {
            return;
        }
        let fragments = [fragment_tree::SlotFragment {
            link,
            containing_block_fragment,
            containing_block_line_index_offset: line_index_offset,
        }];
        let Some(children_holder) = self.commit_box(
            node,
            &fragments,
            holder.line_root_changes,
            holder.new_row.then_some(holder.node),
        ) else {
            return;
        };
        for child in &link.fragment.children {
            self.meet(child, &children_holder);
        }
        // This is the box's only fragment. With no lines, commit_box() left the
        // row without inline content, so it has no inline boxes to commit.
        if link.fragment.line_data.is_some() {
            self.finish_box(node, children_holder.line_root_changes);
        }
    }

    /// A change in one block's height can move all its following siblings. Keep their committed
    /// subtrees when layout reuses the same fragments and only the offsets change.
    fn reuse_committed_fragment(
        &mut self,
        node: Node,
        link: &FragmentLink,
        containing_block_fragment: Option<u32>,
        holder: &Holder,
    ) -> bool {
        let arena = self.arena();
        let data = arena.data(node);
        let kind = data.kind.get();
        // NB: A link without a containing block leaves the commit to find it among ancestors that may have changed,
        //     and a navigable's viewport notes itself on every commit.
        if !node_facts::has_flag(data, NodeFlag::HasCommittedFragmentLink)
            || !(node_facts::kind_is_box(kind) || kind == NodeKind::InlineNode)
            || kind == NodeKind::NavigableContainerViewport
            || link.placement.containing_block.is_invalid()
            || !arena.paintable_row_is_populated(node)
        {
            return false;
        }
        let Some(moved) = arena
            .with_current_committed_fragment_link(node, |committed| {
                (std::sync::Arc::ptr_eq(&link.fragment, &committed.fragment) && link.placement == committed.placement)
                    .then_some(link.offset != committed.offset)
            })
            .flatten()
        else {
            return false;
        };
        let side = arena.committed_side_data(node);
        if !side.box_fragments().is_empty()
            || containing_block_fragment.is_some_and(|fragment| side.containing_block_fragment != fragment)
        {
            return false;
        }
        if kind == NodeKind::InlineNode {
            // The inline's own fragment may be unchanged even when it wraps onto different
            // lines. Leave its link in place if there's no subtree or fragmentation to
            // reconcile, but still process the changes to the pieces in its line root.
            if moved
                || !link.fragment.children.is_empty()
                || link.fragment.line_data.is_some()
                || side.inline_content.is_some()
                || side.containing_block_fragment != 0
                || link.placement.containing_line_box_index().is_some()
                || link.placement.default_scroll_shift().is_some()
                || self.stamped_containing_block(node) != link.placement.containing_block
            {
                return false;
            }
            self.arena_mut().forget_committed_out_of_flow_facts(node);
            self.arena_mut().paintable_rows_mut().begin_paintable_row_recommit(node);
            // We've already checked the link and its placement. Only the
            // enclosing line root can have changed the inline's pieces.
            let changes = holder.line_root_changes;
            let paint_change = changes.paint_change_of_inline_box(self.arena(), node);
            if changes.fragment_changed {
                self.arena_mut()
                    .note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::RecommittedInPlace);
            }
            if !paint_change.is_empty() {
                let keeps_own_ink = self.inline_box_keeps_own_ink(node);
                self.arena_mut().note_reused_inline_pieces_changed(
                    node,
                    link.placement.containing_block,
                    paint_change,
                    keeps_own_ink,
                );
            }
            let arena = self.arena_mut();
            arena.note_scroll_offset_may_leave_range(node);
            arena.gather_layout_style_snapshot_geometry(node);
            let inputs = crate::painting::paint_order_plan::PaintOrderInputs::gather_with_link(
                &arena.paintable_rows(),
                node,
                Some(link),
                false,
            );
            arena.update_paint_order_inputs(node, inputs);
            return true;
        }
        if (moved || holder.line_root_changes.any())
            && node_facts::node_is_fragmented_inline(data, node_facts::node_style_view(data))
        {
            return false;
        }
        if !moved {
            return true;
        }

        // Leave line index adjustments, scroll shifts and containing block changes to commit_box().
        if holder.line_index_offset != 0
            || link.placement.default_scroll_shift().is_some()
            || self.stamped_containing_block(node) != link.placement.containing_block
        {
            return false;
        }

        self.note_background_geometry_change(node, true);
        // An offset change affects painting and hit testing, but leaves the paint order inputs unchanged.
        let arena = self.arena_mut();
        arena.note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::MovedWithDescendants);
        arena.note_reused_box_moved(node, link.placement.containing_block);
        arena.note_backgrounds_behind_cell_changed(node);
        arena.note_scroll_offset_may_leave_range(node);
        arena
            .paintable_rows
            .replace_committed_fragment_link_keeping_its_geometry_epoch(
                node.slot_index(),
                node.generation(),
                link.clone(),
            );
        true
    }

    fn meet_broken_box(
        &mut self,
        link: &'tree FragmentLink,
        containing_block_fragment: Option<u32>,
        line_index_offset: usize,
        holder: &Holder,
    ) {
        let node = link.fragment.node;
        let line_count = link
            .fragment
            .line_data
            .as_ref()
            .map_or(0, |line_data| line_data.lines.len());
        let fragment = fragment_tree::SlotFragment {
            link,
            containing_block_fragment,
            containing_block_line_index_offset: line_index_offset,
        };
        let (fragment_index, lines_before) = match self.broken_boxes.get_mut(&node.slot_index()) {
            Some(broken) => {
                let lines_before = broken.line_count;
                broken.line_count += line_count;
                broken.fragments.push(fragment);
                (broken.fragments.len() as u32 - 1, lines_before)
            }
            None => {
                self.broken_box_order.push(node);
                self.broken_boxes.insert(
                    node.slot_index(),
                    BrokenBox {
                        fragments: smallvec::smallvec![fragment],
                        line_count,
                        enclosing_line_root_changes: holder.line_root_changes,
                    },
                );
                (0, 0)
            }
        };
        // NB: The box commits once all its fragments are met. Its children see its lines as changed meanwhile.
        let children_holder = Holder {
            node,
            new_row: false,
            fragment_index: Some(fragment_index),
            line_index_offset: lines_before,
            line_root_changes: LineRootChanges::all(),
        };
        for child in &link.fragment.children {
            self.meet(child, &children_holder);
        }
    }

    fn commit_broken_boxes(&mut self) {
        for node in std::mem::take(&mut self.broken_box_order) {
            let broken = self
                .broken_boxes
                .remove(&node.slot_index())
                .expect("a met broken box is listed");
            if let Some(holder) = self.commit_box(node, &broken.fragments, broken.enclosing_line_root_changes, None) {
                self.finish_box(node, holder.line_root_changes);
            }
        }
    }

    /// Whether the box of `link` keeps its committed subtree: its new fragment holds the lines and child fragments it
    /// committed last, placed the same way, in geometry still current, so that only the box itself commits. A stored run
    /// hit at another unobserved block size gives the box such a fragment around the committed contents.
    fn keeps_committed_subtree(&self, node: Node, link: &FragmentLink) -> bool {
        let arena = self.arena();
        node_facts::kind_is_box(arena.data(node).kind.get())
            && arena.paintable_row_is_populated(node)
            && arena.committed_side_data(node).box_fragments().is_empty()
            && arena
                .with_current_committed_fragment(node, |committed| {
                    std::sync::Arc::ptr_eq(committed, &link.fragment) || link.fragment.holds_same_contents_as(committed)
                })
                .unwrap_or(false)
    }

    /// Commits the box `node` anew with its `fragments`, answering how its fragment holds the links of its children, or
    /// None where the box keeps its committed subtree.
    fn commit_box(
        &mut self,
        node: Node,
        fragments: &[fragment_tree::SlotFragment<'tree>],
        enclosing_line_root_changes: LineRootChanges,
        new_holder: Option<Node>,
    ) -> Option<Holder> {
        let first = fragments.first().expect("a committed box has a fragment");
        let link_with_merged_line_index;
        let link = if first.containing_block_line_index_offset != 0
            && first.link.placement.containing_line_box_index().is_some()
        {
            let mut link = first.link.clone();
            if let Some(index) = link.placement.containing_line_box_index_mut() {
                *index +=
                    u32::try_from(first.containing_block_line_index_offset).expect("a line box index fits in 32 bits");
            }
            link_with_merged_line_index = link;
            &link_with_merged_line_index
        } else {
            first.link
        };
        let has_more_fragments = fragments.len() > 1;
        let arena = self.arena();
        let has_committed_link = node_facts::has_flag(arena.data(node), NodeFlag::HasCommittedFragmentLink);
        let keeps_committed_subtree =
            has_committed_link && !has_more_fragments && self.keeps_committed_subtree(node, link);
        let (previous, link_change) = if has_committed_link {
            arena.with_committed_fragment_link(node, |previous_link| {
                let previous = previous_link
                    .filter(|_| !keeps_committed_subtree)
                    .map(|link| RecommittedBox::of(arena, node, link));
                (previous, link.change_from(previous_link))
            })
        } else {
            (None, link.change_from(None))
        };
        if let Some(shift) = link.placement.default_scroll_shift() {
            self.arena_mut().set_default_scroll_shift(
                node,
                shift.anchor,
                shift.compensates_for_horizontal_scroll,
                shift.compensates_for_vertical_scroll,
            );
        }
        if !keeps_committed_subtree {
            self.arena_mut().forget_committed_out_of_flow_facts(node);
        }
        let previous_inline_content = previous
            .as_ref()
            .and_then(|previous| previous.previous_inline_content.clone());
        let is_or_was_fragmented = has_more_fragments
            || previous
                .as_ref()
                .is_some_and(|previous| previous.previous_fragments.len() > 1);
        let prepared_row = self.prepare_node(node, true, keeps_committed_subtree, enclosing_line_root_changes);
        if prepared_row == PreparedRow::None {
            self.committed_anew.push(node);
            if let Some(previous) = previous {
                self.recommitted.push(previous);
            }
            self.arena_mut().gather_layout_style_snapshot_geometry(node);
            return Some(Holder {
                node,
                new_row: false,
                fragment_index: Some(0),
                line_index_offset: 0,
                line_root_changes: enclosing_line_root_changes,
            });
        }
        let fragment = &link.fragment;
        debug_assert!(
            fragment.svg().is_some_and(|svg| svg.path.is_some())
                || !crate::painting::node_painting::is_svg_path(self.arena().data(node).kind.get()),
            "committed path-like fragment carries no computed SVG path"
        );
        let row_existed_before_this_commit = prepared_row == PreparedRow::ExistedBeforeThisCommit;
        let new_parent = self.note_fragment_link_change(
            node,
            link,
            link_change,
            row_existed_before_this_commit,
            new_holder,
            enclosing_line_root_changes,
        );
        self.arena_mut().note_scroll_offset_may_leave_range(node);
        // A layout pass bumps no epoch, so its geometry is laid out against the epoch the node has now.
        let epoch_of_laid_out_geometry = self.arena().data(node).fragment_cache_epoch;
        self.arena_mut()
            .set_committed_fragment_link(node, link.clone(), Some(epoch_of_laid_out_geometry));
        // NB: A row keeps the containing block stamped on it while that stays the containing block its link names. A
        //     row stamped with none, because its containing block had no row yet, is stamped again.
        if (row_existed_before_this_commit && link_change.paint_order_link_inputs_changed)
            || link.placement.containing_block.is_invalid()
            || self.stamped_containing_block(node) != link.placement.containing_block
        {
            self.committed_anew.push(node);
        }
        if let Some(previous) = previous {
            let can_have_unmet_links = is_or_was_fragmented
                || link_change.child_sequence_changed
                || previous
                    .previous_inline_content
                    .as_ref()
                    .is_some_and(|content| content.inline_boxes.boxes().next().is_some());
            if can_have_unmet_links {
                self.recommitted.push(previous);
            }
        }
        // A new row starts with one fragment in the first fragment of its containing block.
        let needs_box_fragments = has_more_fragments
            || if row_existed_before_this_commit {
                !keeps_committed_subtree
                    || first
                        .containing_block_fragment
                        .is_some_and(|cbf| cbf != self.arena().committed_side_data(node).containing_block_fragment)
                    || !self.arena().committed_side_data(node).box_fragments().is_empty()
            } else {
                first.containing_block_fragment.unwrap_or_default() != 0
            };
        if needs_box_fragments {
            self.set_box_fragments(node, fragments);
        }
        let mut line_root_changes_for_children = enclosing_line_root_changes;
        if fragment.line_data.is_some() {
            line_root_changes_for_children = LineRootChanges::of_link(link_change);
        }
        // The committed link and the pieces at the line root already give this box's size.
        let content_size_change = if row_existed_before_this_commit {
            if !keeps_committed_subtree || link_change.content_size_change.is_some() {
                self.arena_mut().gather_layout_style_snapshot_geometry(node);
            }
            link_change.content_size_change
        } else {
            self.arena_mut().gather_rebuilt_box_geometry(node)
        };
        if let Some((old_content_size, new_content_size)) = content_size_change
            && crate::layout::node_facts::node_style_view(self.arena().data(node)).is_some_and(|style| {
                content_size_change_affects_container_queries(style, old_content_size, new_content_size)
            })
            && let Some(style_node) = self.arena().commit_message_style_node(node)
        {
            self.messages.push(FfiCommitMessage::new(
                style_node,
                FfiCommitMessageKind::ContentSizeChangedForContainerQueries,
            ));
        }
        if keeps_committed_subtree {
            // OPTIMIZATION: Committing new content for a line root settles which boxes are its atomic inlines, so a box
            //               that was one and keeps its containing block still is.
            let is_known_atomic_inline = !link_change.paint_order_link_inputs_changed
                && self
                    .arena()
                    .committed_side_data(node)
                    .prepared_order_inputs()
                    .is_some_and(|inputs| inputs.is_atomic_inline_content());
            let inputs = crate::painting::paint_order_plan::PaintOrderInputs::gather_with_link(
                &self.arena().paintable_rows(),
                node,
                Some(link),
                is_known_atomic_inline,
            );
            self.arena_mut().update_paint_order_inputs(node, inputs);
            return None;
        }
        let physical_lines = |fragment: &fragment_tree::Fragment| {
            let lines = fragment.line_data.as_ref()?;
            (lines.writing_mode != crate::css::css_enums::writing_mode::HORIZONTAL_TB)
                .then(|| std::sync::Arc::new(lines.in_physical_plane(lines.writing_mode, fragment.sides.content_size)))
        };
        let line_data = if has_more_fragments {
            let projected: Vec<_> = fragments
                .iter()
                .map(|part| physical_lines(&part.link.fragment))
                .collect();
            inline_content::InlineContent::merge_box_fragments(
                fragments
                    .iter()
                    .zip(&projected)
                    .map(|(part, lines)| lines.as_deref().or(part.link.fragment.line_data.as_deref())),
            )
        } else {
            physical_lines(fragment)
        };
        if let Some(line_data) = line_data.as_ref().or(fragment.line_data.as_ref()) {
            let line_data_changes = self.set_line_data(node, line_data, previous_inline_content, is_or_was_fragmented);
            line_root_changes_for_children = line_root_changes_for_children.union(line_data_changes);
        } else if row_existed_before_this_commit {
            self.clear_line_data(node);
        }
        // NB: A link can change what orders the painting of a box that keeps its fragment, such as whether collapsed
        //     columns hide it.
        let inputs = crate::painting::paint_order_plan::PaintOrderInputs::gather_with_link(
            &self.arena().paintable_rows(),
            node,
            Some(link),
            false,
        );
        if new_parent.is_some_and(|parent| {
            !self
                .arena()
                .paint_state()
                .visual_context
                .positioned_descendants
                .contains_key(&parent)
        }) {
            // Both the box and its paint parent got new rows with current order stamps,
            // dirty ink overflow and invalidated hit testing. Neither has a line owner
            // or an old positioned subtree to notify.
            self.arena_mut().committed_side_data_mut(node).order_inputs = inputs;
        } else {
            self.arena_mut().update_paint_order_inputs(node, inputs);
        }
        Some(Holder {
            node,
            new_row: !row_existed_before_this_commit,
            fragment_index: Some(0),
            line_index_offset: 0,
            line_root_changes: line_root_changes_for_children,
        })
    }

    /// Notes a box committed anew whose fragment may hold lines, whose inline boxes commit after the walk.
    fn finish_box(&mut self, node: Node, line_root_changes: LineRootChanges) {
        if self.arena().paintable_row_is_populated(node)
            && self
                .arena()
                .committed_side_data(node)
                .inline_content
                .as_ref()
                .is_some_and(|content| content.inline_boxes.boxes().next().is_some())
        {
            self.line_roots.push((node, line_root_changes));
        }
    }

    #[track_caller]
    fn prepare_node(
        &mut self,
        node: formatting_context::Node,
        has_used_values: bool,
        reuses_committed_subtree: bool,
        enclosing_line_root_changes: LineRootChanges,
    ) -> PreparedRow {
        let data = self.arena().data(node);
        let node_kind = data.kind.get();
        let wants_paintable = node_painting::has_paintable(node_kind)
            && (has_used_values
                || (!node_facts::has_flag(data, NodeFlag::Anonymous)
                    && node_facts::node_is_fragmented_inline(data, node_facts::node_style_view(data))));
        if !wants_paintable {
            if self.arena().paintable_row_is_populated(node) {
                self.note_background_geometry_change(node, true);
            }
            self.arena_mut().clear_committed_box(node);
            return PreparedRow::None;
        }
        if node_kind == NodeKind::NavigableContainerViewport {
            self.committed_navigable_container_viewports.push(node);
        }
        let row_existed_before_this_commit = self.arena().paintable_rows().paintable_row_is_populated(node);
        if reuses_committed_subtree {
            assert!(
                row_existed_before_this_commit,
                "a kept subtree root has no committed row"
            );
            return PreparedRow::ExistedBeforeThisCommit;
        }
        if !has_used_values {
            self.arena_mut().clear_committed_fragment_link(node);
            // Fragmented inlines get their painted pieces from the enclosing line root.
            if row_existed_before_this_commit
                && line_root_changes_repaint_inline_box(self.arena(), node, enclosing_line_root_changes)
            {
                self.note_paint_change_of_inline_box(node, RowPaintChange::EVERYTHING_IT_PAINTS);
            }
            if row_existed_before_this_commit && enclosing_line_root_changes.fragment_changed {
                self.note_background_geometry_change(node, true);
                self.arena_mut()
                    .note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::InlineGeometryChanged);
            }
        }
        let arena = self.arena_mut();
        if row_existed_before_this_commit {
            arena.paintable_rows_mut().begin_paintable_row_recommit(node);
            if node_kind == NodeKind::Viewport {
                // Rebuild the scroll registry on the next tree update. The host cannot
                // read the rows during the pass, so have it reset its snapshot at the end.
                arena.paint_state_mut().visual_context.clear_scroll_state();
                let is_bound_viewport = node == arena.bound_viewport_row();
                self.viewport_recommitted |= is_bound_viewport;
            }
            PreparedRow::ExistedBeforeThisCommit
        } else {
            arena.populate_paintable_row(node);
            if node_kind == NodeKind::Viewport {
                arena.paint_state_mut().reset_visual_context_state();
            }
            arena.note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::NewRow);
            PreparedRow::PopulatedByThisCommit
        }
    }

    /// Report the paint changes before replacing the link. Return the box's
    /// paint parent where both it and the box have just gained rows.
    fn note_fragment_link_change(
        &mut self,
        node: formatting_context::Node,
        link: &fragment_tree::FragmentLink,
        change: fragment_tree::LinkChange,
        row_existed_before_this_commit: bool,
        new_holder: Option<Node>,
        enclosing_line_root_changes: LineRootChanges,
    ) -> Option<Node> {
        let fragment = &link.fragment;
        if change.placement_changed || change.box_properties_changed {
            self.note_background_geometry_change(node, change.placement_changed);
        }
        // NB: A box that position-visibility hides or shows again leaves or joins the paint tree while its row lives,
        //     which the incremental update of the visual contexts does not follow.
        if change.hidden_by_position_visibility_changed {
            self.arena_mut()
                .paintable_rows_mut()
                .request_full_visual_context_rebuild(
                    crate::painting::visual_context::dirty::VisualContextUpdateScope::FreshTree,
                );
        }
        if change.placement_changed
            || change.box_properties_changed
            || (change.fragment_identity_changed
                && self
                    .arena()
                    .node_style_if_live(node)
                    .is_some_and(|style| style.empty_cells() == crate::css::css_enums::empty_cells::HIDE))
        {
            self.arena_mut().note_backgrounds_behind_cell_changed(node);
        }
        let painted_geometry_lives_in_enclosing_line_root = {
            let data = self.arena().data(node);
            node_facts::node_is_fragmented_inline(data, node_facts::node_style_view(data))
        };
        if !row_existed_before_this_commit && !painted_geometry_lives_in_enclosing_line_root {
            let parent = self.arena().data(node).parent.get();
            let new_parent = new_holder.filter(|&holder| {
                holder == parent && !node_painting::is_fragmented_inline(&self.arena().paintable_rows(), holder)
            });
            // A new box starts with no containing block. Where its containing block
            // is already committed, record it now. Otherwise the end of the commit
            // will stamp it.
            let block = link.placement.containing_block;
            if !block.is_invalid()
                && (new_parent == Some(block)
                    || (self.was_met(block)
                        && !self.broken_boxes.contains_key(&block.slot_index())
                        && self.arena().paintable_row_is_populated(block)))
            {
                self.arena_mut()
                    .paintable_rows_mut()
                    .paintable_data_mut(node)
                    .containing_block = block;
            }
            // Populating a new parent already dirtied its ink overflow and placing
            // it stamped its ancestors. Nothing can read them during commit.
            if new_parent != Some(block) {
                self.arena_mut().note_new_box_placement(node);
            }
            if change.scrollable_overflow_changed {
                self.arena_mut().update_viewport_background_and_scroll_state(
                    node,
                    change.had_scrollable_overflow,
                    fragment.scrollable_overflow.has_scrollable_overflow,
                );
            }
            return new_parent;
        }
        let offset_changed = !row_existed_before_this_commit || change.offset_changed;
        // record_lines_hit_test_items() emits an EmptyEditable target only without paint
        // children. An out-of-flow child can change that eligibility without changing the
        // editor's box properties or inline content, so descendant dirtiness alone is insufficient.
        let empty_editable_children_changed = || {
            change.fragment_identity_changed
                && (change.child_sequence_changed || !fragment.children.is_empty())
                && node_painting::has_lines(self.arena(), node)
                && self
                    .arena()
                    .node_has_dom_paint_fact(node, DomPaintFact::EditableOrEditingHost)
                && fragment
                    .line_data
                    .as_ref()
                    .is_none_or(|content| content.fragments.is_empty())
                // The row still holds the old link until we finish recording paint changes.
                && (change.child_sequence_changed
                    || self.arena().with_committed_fragment_link(node, |previous| {
                        previous.is_none_or(|previous| !fragment.has_same_child_placements(&previous.fragment))
                    }))
        };
        let mut paint_change = RowPaintChange::NONE;
        if change.changes_what_the_box_itself_shows()
            || (change.fragment_identity_changed && has_descendant_dependent_paint(self.arena(), node))
            || empty_editable_children_changed()
        {
            paint_change |= RowPaintChange::EVERYTHING_IT_PAINTS;
        }
        // Inserted, removed or reordered children change which scopes this row's plans list,
        // independently of where the children were placed.
        if change.child_sequence_changed || change.inline_item_order_changed {
            paint_change |= RowPaintChange::ORDER;
        }
        // Keep fragment identity as the conservative signal for overflow and visual contexts.
        // The fragment stays the same when only the link's margins or parent-decided facts change, but margin-box clip
        // paths, line clamp clips and overflow read those.
        let mut fragment_content_changed = change.fragment_identity_changed || change.shown_as_changed;
        if painted_geometry_lives_in_enclosing_line_root {
            // A fragmented inline's geometry is read from its line root's pieces. Comparing it with
            // the fragment's temporary offset would dirty identical inlines on every relayout; their
            // line content and box properties suffice.
            paint_change |= enclosing_line_root_changes.paint_change_of_inline_box(self.arena(), node);
            fragment_content_changed |= enclosing_line_root_changes.fragment_changed;
        } else if offset_changed {
            paint_change |= RowPaintChange::PLACE;
        }
        // NewRow already covers both the box and its descendants.
        if row_existed_before_this_commit && offset_changed {
            self.arena_mut()
                .note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::MovedWithDescendants);
        }
        if row_existed_before_this_commit && fragment_content_changed {
            self.arena_mut()
                .note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::RecommittedInPlace);
        }
        if change.scrollable_overflow_changed {
            self.arena_mut().note_scrollable_overflow_change(
                node,
                change.had_scrollable_overflow,
                fragment.scrollable_overflow.has_scrollable_overflow,
                paint_change,
            );
        } else if painted_geometry_lives_in_enclosing_line_root {
            self.note_paint_change_of_inline_box(node, paint_change);
        } else {
            self.arena_mut().note_paint_change(node, paint_change);
        }
        None
    }

    fn set_box_fragments(&mut self, slot: NodeSlotId, fragments: &[fragment_tree::SlotFragment<'_>]) {
        let later_fragments = fragments.get(1..).unwrap_or_default();
        let (moved, containing_block_fragment, identical, geometry_unchanged) = {
            let side = self.arena().committed_side_data(slot);
            let containing_block_fragment = fragments
                .first()
                .and_then(|fragment| fragment.containing_block_fragment)
                .unwrap_or(side.containing_block_fragment);
            let first_fragment_moved = side.containing_block_fragment != containing_block_fragment;
            let same_count = !first_fragment_moved && side.box_fragments().len() == later_fragments.len();
            let all_pairs = |same: fn(&fragment_tree::FragmentLink, &fragment_tree::FragmentLink) -> bool| {
                side.box_fragments()
                    .iter()
                    .zip(later_fragments)
                    .all(|(committed, fragment)| {
                        Some(committed.containing_block_fragment) == fragment.containing_block_fragment
                            && same(fragment.link, &committed.link)
                    })
            };
            (
                first_fragment_moved || !all_pairs(|link, committed| link.has_same_placement(committed)),
                containing_block_fragment,
                same_count && all_pairs(|link, committed| link.places_same_fragment_identically_to(committed)),
                same_count
                    && all_pairs(|link, committed| {
                        link.has_same_placement(committed)
                            && link.fragment.has_same_box_properties(&committed.fragment)
                            && link.fragment.has_same_inline_content(&committed.fragment)
                    }),
            )
        };
        let flags = [
            (
                crate::painting::paintable_data::PaintableFlag::InLaterContainingBlockFragment,
                containing_block_fragment != 0,
            ),
            (
                crate::painting::paintable_data::PaintableFlag::HasLaterBoxFragments,
                !later_fragments.is_empty(),
            ),
        ];
        let data = self.arena().live_paintable_data(slot);
        let ink_depends_on_later_fragment_placements = containing_block_fragment != 0
            || !later_fragments.is_empty()
            || data.has_flag(crate::painting::paintable_data::PaintableFlag::HasLaterBoxFragments)
            || data.has_flag(crate::painting::paintable_data::PaintableFlag::InLaterContainingBlockFragment);
        if flags.iter().any(|&(flag, value)| data.has_flag(flag) != value) {
            let arena = self.arena_mut();
            let mut paintable_rows = arena.paintable_rows_mut();
            let mut data = paintable_rows.paintable_data_mut(slot);
            for (flag, value) in flags {
                data.set_flag(flag, value);
            }
        }
        if ink_depends_on_later_fragment_placements {
            self.arena_mut().request_ink_overflow_recalculation(slot);
            self.arena_mut()
                .request_containing_block_ink_overflow_recalculation(slot);
        }
        if identical {
            return;
        }
        if !geometry_unchanged {
            self.note_background_geometry_change(slot, true);
        }
        let (later_overflow_changed, later_fragments_had_scrollable_overflow) = {
            let committed = self.arena().committed_side_data(slot).box_fragments();
            (
                committed.len() != later_fragments.len()
                    || committed.iter().zip(later_fragments).any(|(committed, fragment)| {
                        committed.link.fragment.scrollable_overflow != fragment.link.fragment.scrollable_overflow
                    }),
                committed
                    .iter()
                    .any(|committed| committed.link.fragment.scrollable_overflow.has_scrollable_overflow),
            )
        };
        if later_overflow_changed {
            let later_fragments_have_scrollable_overflow = later_fragments
                .iter()
                .any(|fragment| fragment.link.fragment.scrollable_overflow.has_scrollable_overflow);
            self.arena_mut().note_scrollable_overflow_change(
                slot,
                later_fragments_had_scrollable_overflow,
                later_fragments_have_scrollable_overflow,
                RowPaintChange::NONE,
            );
        }
        if !identical {
            let mut side = self.arena_mut().committed_side_data_mut(slot);
            side.containing_block_fragment = containing_block_fragment;
            side.box_fragments = (!later_fragments.is_empty()).then(|| {
                std::sync::Arc::new(
                    later_fragments
                        .iter()
                        .map(|fragment| crate::painting::paintable_data::CommittedBoxFragment {
                            link: fragment.link.clone(),
                            containing_block_fragment: fragment.containing_block_fragment.unwrap_or_default(),
                        })
                        .collect(),
                )
            });
        }
        if geometry_unchanged {
            return;
        }
        self.arena_mut()
            .note_paint_change(slot, RowPaintChange::EVERYTHING_IT_PAINTS | RowPaintChange::PLACE);
        self.arena_mut().note_visual_context_box_dirty(
            slot,
            if moved {
                VisualContextBoxDirtyKind::MovedWithDescendants
            } else {
                VisualContextBoxDirtyKind::RecommittedInPlace
            },
        );
    }

    fn set_line_data(
        &mut self,
        slot: NodeSlotId,
        line_data: &std::sync::Arc<crate::layout::inline_content::InlineContent>,
        previous_content: Option<std::sync::Arc<crate::layout::inline_content::InlineContent>>,
        is_or_was_fragmented: bool,
    ) -> LineRootChanges {
        if !node_painting::has_lines(self.arena(), slot) {
            self.clear_line_data(slot);
            return LineRootChanges::default();
        }
        let has_pieces = !line_data.inline_box_pieces.is_empty();
        if let Some(previous) = previous_content.as_ref()
            && !is_or_was_fragmented
            && (has_pieces || !previous.inline_box_pieces.is_empty())
            && !std::sync::Arc::ptr_eq(previous, line_data)
        {
            for inline_box in line_data.inline_boxes_whose_pieces_only_moved_since(previous) {
                let index = inline_box.slot_index() as usize;
                if self.pieces_only_moved_by_inline_box_slot_index.len() <= index {
                    self.pieces_only_moved_by_inline_box_slot_index.resize(index + 1, false);
                }
                self.pieces_only_moved_by_inline_box_slot_index[index] = true;
            }
        }
        // NB: The link of a box in one fragment says how its content changed, but compares the content as layout made
        //     it. The plan of the foreground reads the content the row holds, which is merged and in the physical
        //     plane, so that is what says whether the plan changed.
        let (content_changed, item_order_changed) = previous_content.map_or((false, false), |previous| {
            if std::sync::Arc::ptr_eq(&previous, line_data) {
                return (false, false);
            }
            (
                is_or_was_fragmented && *previous != **line_data,
                !crate::painting::paint_order_plan::content_plans_same_foreground(&previous, line_data),
            )
        });
        let same_arc = self
            .arena()
            .committed_side_data(slot)
            .inline_content
            .as_ref()
            .is_some_and(|previous| std::sync::Arc::ptr_eq(previous, line_data));
        let previous_content = if same_arc {
            None
        } else {
            self.arena_mut()
                .committed_side_data_mut(slot)
                .inline_content
                .replace(line_data.clone())
        };
        if !same_arc && (item_order_changed || previous_content.is_none()) {
            self.refresh_paint_order_inputs_that_disagree_with_the_atomic_inlines_of(
                previous_content.as_deref(),
                Some(line_data),
            );
        }
        if item_order_changed {
            self.arena_mut().note_paint_change(slot, RowPaintChange::ORDER);
        }
        if has_pieces {
            self.arena_mut().note_line_root_needs_fragment_ownership(slot);
        }
        LineRootChanges {
            fragment_changed: content_changed,
            inline_content_changed: content_changed,
            inline_item_order_changed: item_order_changed,
        }
    }

    fn inline_box_keeps_own_ink(&self, inline_box: Node) -> bool {
        self.pieces_only_moved_by_inline_box_slot_index
            .get(inline_box.slot_index() as usize)
            .copied()
            .unwrap_or(false)
            && !crate::painting::fragment_ownership::is_self_painting_inline(&self.arena().paintable_rows(), inline_box)
    }

    fn note_paint_change_of_inline_box(&mut self, inline_box: Node, change: RowPaintChange) {
        if self.inline_box_keeps_own_ink(inline_box) {
            self.arena_mut()
                .note_paint_change_keeping_own_ink_overflow(inline_box, change);
        } else {
            self.arena_mut().note_paint_change(inline_box, change);
        }
    }

    /// Clears the inline content of a row whose new fragment has none.
    fn clear_line_data(&mut self, slot: NodeSlotId) {
        if self.arena().committed_side_data(slot).inline_content.is_some() {
            let previous_content = self.arena_mut().committed_side_data_mut(slot).inline_content.take();
            self.refresh_paint_order_inputs_that_disagree_with_the_atomic_inlines_of(previous_content.as_deref(), None);
        }
    }

    fn refresh_paint_order_inputs_that_disagree_with_the_atomic_inlines_of(
        &mut self,
        previous_content: Option<&crate::layout::inline_content::InlineContent>,
        content: Option<&crate::layout::inline_content::InlineContent>,
    ) {
        fn atomic_inlines_of(
            content: Option<&crate::layout::inline_content::InlineContent>,
        ) -> impl Iterator<Item = NodeSlotId> + '_ {
            content
                .into_iter()
                .flat_map(|content| content.fragments.iter())
                .filter(|fragment| fragment.is_atomic_inline)
                .map(|fragment| fragment.layout_node)
        }
        // OPTIMIZATION: The inputs of a box were settled against the content before, so only a box that is an atomic
        //     inline of one content and not the other can disagree now. A relayout mostly keeps the atomic inlines in
        //     the same order, adding or removing a few, so the runs both contents share at their ends are skipped
        //     without reading any box.
        let mut prev_iter = atomic_inlines_of(previous_content);
        let mut next_iter = atomic_inlines_of(content);
        let (first_before, first_after) = loop {
            match (prev_iter.next(), next_iter.next()) {
                (Some(a), Some(b)) if a == b => continue,
                (None, None) => return,
                pair => break pair,
            }
        };
        let mut before: Vec<NodeSlotId> = first_before.into_iter().chain(prev_iter).collect();
        let mut after: Vec<NodeSlotId> = first_after.into_iter().chain(next_iter).collect();
        let common_suffix = before
            .iter()
            .rev()
            .zip(after.iter().rev())
            .take_while(|(before, after)| before == after)
            .count();
        before.truncate(before.len() - common_suffix);
        after.truncate(after.len() - common_suffix);
        if before.is_empty() && after.is_empty() {
            return;
        }
        after.sort_unstable_by_key(|node| node.index);
        for &node in before.iter().chain(after.iter()) {
            let is_atomic_inline_now = after.binary_search_by_key(&node.index, |node| node.index).is_ok();
            let arena = self.arena();
            if !arena.slot_is_live(node) || !arena.paintable_row_is_populated(node) {
                continue;
            }
            let inputs_disagree = arena
                .committed_side_data(node)
                .prepared_order_inputs()
                .is_some_and(|inputs| inputs.is_atomic_inline_content() != is_atomic_inline_now);
            if inputs_disagree {
                self.arena_mut().refresh_paint_order_inputs(node);
            }
        }
    }

    fn committed_containing_block(&self, node: formatting_context::Node) -> NodeSlotId {
        match self
            .arena()
            .with_committed_fragment_link(node, |link| link.map(|link| link.placement.containing_block))
        {
            Some(containing_block) if !containing_block.is_invalid() => containing_block,
            _ => self.arena().containing_block_by_walking_ancestors(node),
        }
    }

    fn stamped_containing_block(&self, node: Node) -> NodeSlotId {
        crate::painting::paint_read::GeometryRead::paintable_data(&self.arena().paintable_rows(), node).containing_block
    }

    fn stamp_containing_block(&mut self, node: formatting_context::Node) {
        if !self.arena().paintable_row_is_populated(node) {
            return;
        }
        let containing_block = self.committed_containing_block(node);
        let arena = self.arena_mut();
        let mut paintable_rows = arena.paintable_rows_mut();
        let containing_block = if paintable_rows.paintable_row_is_populated(containing_block) {
            containing_block
        } else {
            NodeSlotId::INVALID
        };
        let old_containing_block =
            crate::painting::paint_read::GeometryRead::paintable_data(&paintable_rows, node).containing_block;
        if old_containing_block == containing_block {
            return;
        }
        paintable_rows.paintable_data_mut(node).containing_block = containing_block;
        paintable_rows.request_ink_overflow_recalculation(old_containing_block);
        paintable_rows.request_ink_overflow_recalculation(containing_block);
        paintable_rows.note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::ContainingBlockChanged);
        paintable_rows.note_paint_change(node, RowPaintChange::PLACE);
    }

    /// Notes that the inline boxes whose pieces the line root `slot` committed anew have geometry its new inline
    /// content gives them.
    fn note_inline_boxes_of_line_root_recommitted(&mut self, slot: NodeSlotId) {
        let inline_boxes: Vec<NodeSlotId> = self
            .arena()
            .committed_side_data(slot)
            .inline_content
            .as_ref()
            .map(|content| content.inline_boxes.boxes().map(|(node, _)| node).collect())
            .unwrap_or_default();
        for inline_box in inline_boxes {
            let paintable_rows = self.arena().paintable_rows();
            if paintable_rows.paintable_row_is_populated(inline_box)
                && node_painting::is_fragmented_inline(&paintable_rows, inline_box)
            {
                self.note_background_geometry_change(inline_box, true);
                self.arena_mut()
                    .note_visual_context_box_dirty(inline_box, VisualContextBoxDirtyKind::InlineGeometryChanged);
            }
        }
    }

    /// Commits the rows of the inline boxes of the line roots this commit committed anew that have pieces but no link
    /// of their own, as an inline box laid out where no fragments are built has.
    /// Returns whether any of them still had a link the commit might clear.
    fn commit_inline_boxes_without_links(&mut self) -> bool {
        let mut may_lose_links = false;
        for index in 0..self.line_roots.len() {
            let (root, line_root_changes) = self.line_roots[index];
            if !self.arena().slot_is_live(root) || !self.arena().paintable_row_is_populated(root) {
                continue;
            }
            let Some(content) = &self.arena().committed_side_data(root).inline_content else {
                continue;
            };
            // Usually the walk already met every inline box. Only gather
            // the ones it missed before mutating their rows.
            let unmet: Vec<_> = content
                .inline_boxes
                .boxes()
                .filter_map(|(inline_box, _)| (!self.was_met(inline_box)).then_some(inline_box))
                .collect();
            for inline_box in unmet {
                if !self.arena().slot_is_live(inline_box) {
                    continue;
                }
                // NB: A link a fragment the walk left as it was holds stays, and one the walk did not meet again goes
                //     with the lost links, after which the box commits here.
                if self
                    .arena()
                    .with_committed_fragment_link(inline_box, |link| link.is_some())
                {
                    may_lose_links = true;
                    continue;
                }
                let number = self.number;
                self.arena_mut().note_committed_link_holder(inline_box, root, number);
                let prepared_row = self.prepare_node(inline_box, false, false, line_root_changes);
                self.committed_anew.push(inline_box);
                if prepared_row != PreparedRow::None {
                    self.set_box_fragments(inline_box, &[]);
                    self.clear_line_data(inline_box);
                }
                self.arena_mut().gather_layout_style_snapshot_geometry(inline_box);
                self.arena_mut().refresh_paint_order_inputs(inline_box);
            }
        }
        may_lose_links
    }

    /// Clears what a box committed when this commit met it nowhere though the fragment that held it last committed
    /// anew, and so on for what the box's own fragments held.
    fn clear_lost_links(&mut self) {
        let mut lost: Vec<(Node, Node)> = Vec::new();
        for recommitted in std::mem::take(&mut self.recommitted) {
            for fragment in &recommitted.previous_fragments {
                lost.extend(
                    fragment
                        .children
                        .iter()
                        .map(|link| (link.fragment.node, recommitted.node)),
                );
            }
            if let Some(content) = &recommitted.previous_inline_content {
                lost.extend(
                    content
                        .inline_boxes
                        .boxes()
                        .map(|(inline_box, _)| (inline_box, recommitted.node)),
                );
            }
        }
        if self.is_full_commit {
            let previous_pass_level_links = self.arena_mut().take_pass_level_committed_links();
            lost.extend(previous_pass_level_links.into_iter().map(|node| (node, Node::INVALID)));
            let pass_level_links = std::mem::take(&mut self.pass_level_links);
            self.arena_mut().set_pass_level_committed_links(pass_level_links);
        } else {
            let mut pass_level_links = self.arena_mut().take_pass_level_committed_links();
            pass_level_links.append(&mut self.pass_level_links);
            self.arena_mut().set_pass_level_committed_links(pass_level_links);
        }
        while let Some((node, holder)) = lost.pop() {
            if !self.arena().slot_is_live(node)
                || self
                    .arena()
                    .committed_link_holder(node)
                    .is_none_or(|(last_holder, number)| last_holder != holder || number == self.number)
            {
                continue;
            }
            let number = self.number;
            self.arena_mut().note_committed_link_holder(node, Node::INVALID, number);
            let previous_link = self.arena().with_committed_fragment_link(node, |link| link.cloned());
            let row_is_populated = self.arena().paintable_row_is_populated(node);
            if let Some(previous_link) = &previous_link {
                lost.extend(
                    previous_link
                        .fragment
                        .children
                        .iter()
                        .map(|link| (link.fragment.node, node)),
                );
            }
            if row_is_populated {
                let side = self.arena().committed_side_data(node);
                for fragment in side.box_fragments() {
                    lost.extend(
                        fragment
                            .link
                            .fragment
                            .children
                            .iter()
                            .map(|link| (link.fragment.node, node)),
                    );
                }
                if let Some(content) = &side.inline_content {
                    lost.extend(content.inline_boxes.boxes().map(|(inline_box, _)| (inline_box, node)));
                }
            }
            if previous_link.is_none() && !row_is_populated {
                continue;
            }
            self.arena_mut().forget_committed_out_of_flow_facts(node);
            self.note_background_geometry_change(node, true);
            self.arena_mut().clear_committed_box(node);
            self.arena_mut().gather_layout_style_snapshot_geometry(node);
        }
    }

    fn finish(mut self, pass_fragments: &'tree fragment_tree::CompletedPassFragments) -> CommitNotifications {
        for link in &pass_fragments.roots {
            self.meet(link, &Holder::top_of_pass());
        }
        self.commit_broken_boxes();
        let may_lose_links = self.commit_inline_boxes_without_links();
        self.clear_lost_links();
        // NB: An inline box whose link was cleared still needs a row for its line root's pieces.
        if may_lose_links {
            self.commit_inline_boxes_without_links();
        }
        for (root, _) in std::mem::take(&mut self.line_roots) {
            if self.arena().slot_is_live(root) && self.arena().paintable_row_is_populated(root) {
                self.note_inline_boxes_of_line_root_recommitted(root);
            }
        }
        for node in std::mem::take(&mut self.committed_anew) {
            if !self.arena().slot_is_live(node) {
                continue;
            }
            self.stamp_containing_block(node);
        }
        for (node, inputs) in std::mem::take(&mut self.out_of_flow_boxes) {
            if !self.arena().slot_is_live(node)
                || !self.arena().with_committed_fragment_link(node, |link| link.is_some())
            {
                continue;
            }
            self.arena_mut().note_committed_out_of_flow_box(node, inputs);
            self.arena_mut()
                .set_position_option_in_use(node, inputs.position_option);
        }
        self.discard_absolute_rects_memoized_during_commit();
        for viewport in std::mem::take(&mut self.committed_navigable_container_viewports) {
            if let Some(style_node) = self.arena().commit_message_style_node(viewport) {
                self.messages.push(FfiCommitMessage::new(
                    style_node,
                    FfiCommitMessageKind::NavigableContainerViewportCommitted,
                ));
            }
        }
        if self.background_geometry_changed {
            self.messages.push(FfiCommitMessage::new(
                0,
                FfiCommitMessageKind::BackgroundGeometryChanged,
            ));
        }
        self.arena_mut().publish_layout_style_snapshot_commit();
        CommitNotifications {
            viewport_recommitted: self.viewport_recommitted,
            messages: self.messages,
        }
    }
}

pub(crate) fn content_size_change_affects_container_queries(
    style: crate::css::computed_value_views::ComputedValuesView<'_>,
    old_size: FfiCssPixelSize,
    new_size: FfiCssPixelSize,
) -> bool {
    let box_values = style.box_values();
    if box_values.is_size_container {
        return old_size.width != new_size.width || old_size.height != new_size.height;
    }
    if !box_values.is_inline_size_container {
        return false;
    }
    if style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB {
        old_size.width != new_size.width
    } else {
        old_size.height != new_size.height
    }
}

pub(crate) fn commit_replacing(
    root: Node,
    arena: &mut LayoutNodeArena,
    pass_fragments: &fragment_tree::CompletedPassFragments,
) -> CommitNotifications {
    arena.note_layout_commit();
    arena.note_font_fill_of_layout();
    let number = arena.layout_commit_count() as u32;
    let is_full_commit = arena.data(root).kind.get() == NodeKind::Viewport;
    arena.clear_page_rect_memo();
    arena.note_hit_test_items_changed();
    Commit {
        arena,
        messages: Vec::new(),
        viewport_recommitted: false,
        background_geometry_changed: false,
        committed_navigable_container_viewports: Vec::new(),
        number,
        root,
        is_full_commit,
        committed_anew: Vec::new(),
        recommitted: Vec::new(),
        broken_boxes: Default::default(),
        broken_box_order: Vec::new(),
        out_of_flow_boxes: Vec::new(),
        pass_level_links: Vec::new(),
        line_roots: Vec::new(),
        pieces_only_moved_by_inline_box_slot_index: Vec::new(),
    }
    .finish(pass_fragments)
}
