/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::cow_column::{CowColumn, CowVec, RowMut};
use crate::layout::LayoutNodeArena;
use crate::layout::fragment_tree;
use crate::layout::node_data::{NodeFlag, NodeSlotId};
use crate::painting::node_painting;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::*;
use crate::painting::published_frame::PublishedRows;
use crate::painting::record::change_ticks::{PaintChangeStamps, PaintGenerations, RowPaintChange};
use crate::painting::stacking_context::entries::{StackingContextEntryColumn, drop_table};
use crate::painting::visual_context::dirty::{RemovedBoxBlocks, VisualContextBoxDirtyKind, VisualContextUpdateScope};
use crate::painting::visual_context::{
    BoxVisualContextNodeHandles, EMPTY_BOX_VISUAL_CONTEXT_NODE_HANDLES, PaintableVisualContextRecord,
    records::{HeldVisualContextRecord, SharedDescendantVisualContexts},
};
use smallvec::{SmallVec, smallvec};
use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub(crate) const PAINTABLE_SLOTS_PER_CHUNK: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn committed_geometry_validity_costs_at_most_a_word_beside_the_link() {
        assert!(
            std::mem::size_of::<CommittedFragmentLinkSlot>()
                <= std::mem::size_of::<fragment_tree::FragmentLink>() + std::mem::size_of::<u64>()
        );
    }

    #[test]
    fn committed_fragment_link_slots_are_equal_when_they_place_the_same_fragment_the_same_way() {
        let node = NodeSlotId::new(1, 1);
        let link = fragment_tree::FragmentLink::for_test(node);
        let slot_with = |link: fragment_tree::FragmentLink| CommittedFragmentLinkSlot {
            layout_slot_generation: 1,
            link: Some(link),
            ..Default::default()
        };
        assert!(slot_with(link.clone()) == slot_with(link.clone()));

        let mut moved = link.clone();
        moved.offset.x = crate::css::css_pixels::CssPixels::from_integer(10);
        assert!(slot_with(link.clone()) != slot_with(moved));

        // An equal fragment laid out again is a different fragment.
        assert!(slot_with(link.clone()) != slot_with(fragment_tree::FragmentLink::for_test(node)));

        let mut stale = slot_with(link.clone());
        stale.geometry_is_current = true;
        assert!(slot_with(link) != stale);
        assert!(CommittedFragmentLinkSlot::default() == CommittedFragmentLinkSlot::default());
    }

    #[test]
    fn committed_side_data_compares_shared_records_by_allocation_or_value() {
        use crate::layout::inline_content::InlineContent;
        use std::sync::Arc;

        let side_data = CommittedSideData {
            inline_content: Some(Arc::new(InlineContent::default())),
            ..Default::default()
        };
        assert!(side_data == side_data.clone());

        let equal_records = CommittedSideData {
            inline_content: Some(Arc::new(InlineContent::default())),
            ..Default::default()
        };
        assert!(side_data == equal_records);

        let without_content = CommittedSideData {
            inline_content: None,
            ..side_data.clone()
        };
        assert!(side_data != without_content);
    }

    /// Places the single piece of the inline box `node` on a line of a new line root, at the padding box `rect`.
    fn give_inline_box_a_piece(
        arena: &mut LayoutNodeArena,
        node: NodeSlotId,
        rect: crate::css::css_pixels::CssPixelRect,
    ) {
        use crate::layout::inline_content::{InlineBoxPieceRecord, InlineContent};
        use crate::layout::node_data::NodeKind;

        let root = arena.allocate_for_test().slot;
        arena.write_shape(root).set_kind(NodeKind::BlockContainer);
        arena.populate_paintable_row(root);
        arena.paintable_rows_mut().paintable_data_mut(node).containing_block = root;
        let mut content = InlineContent {
            inline_box_pieces: vec![InlineBoxPieceRecord {
                node,
                border_box_rect: rect.into(),
                ..InlineBoxPieceRecord::default()
            }],
            ..InlineContent::default()
        };
        content.index_inline_boxes();
        arena.committed_side_data_mut(root).inline_content = Some(Arc::new(content));
    }

    #[test]
    fn a_repopulated_row_starts_without_paint_data_from_the_previous_box() {
        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test().slot;
        arena
            .write_shape(node)
            .set_kind(crate::layout::node_data::NodeKind::BlockContainer);
        arena.populate_paintable_row(node);
        arena.committed_side_data_mut(node).containing_block_fragment = 3;
        arena.ensure_stacking_context_entries_for_root(node);
        assert!(arena.stacking_context_entries(node).is_some());

        let reset = arena.prepare_paintable_row_cleared_reset(node).unwrap();
        arena.paintable_row_cleared(reset);
        arena.populate_paintable_row(node);
        assert!(arena.committed_side_data(node) == &CommittedSideData::default());
        assert!(arena.stacking_context_entries(node).is_none());
    }

    #[test]
    fn an_inline_box_shows_scrollable_overflow_once_it_stores_a_scroll_offset() {
        use crate::css::css_pixels::{CssPixelRect, CssPixels};
        use crate::layout::node_data::NodeKind;
        use crate::painting::paintable_geometry;

        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test().slot;
        arena.write_shape(node).set_kind(NodeKind::InlineNode);
        arena.populate_paintable_row(node);
        let rect = CssPixelRect::new(
            CssPixels::from_integer(0),
            CssPixels::from_integer(0),
            CssPixels::from_integer(100),
            CssPixels::from_integer(80),
        );
        give_inline_box_a_piece(&mut arena, node, rect);
        assert_eq!(
            paintable_geometry::scrollable_overflow_rect(&arena.paintable_rows(), node),
            None
        );

        arena.set_node_flag(node, NodeFlag::HasScrollOffset, true);
        let rows = arena.paintable_rows();
        assert_eq!(paintable_geometry::scrollable_overflow_rect(&rows, node), Some(rect));
        assert!(!paintable_geometry::has_scrollable_overflow(&rows, node));
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PaintableRowReset {
    slot: NodeSlotId,
    kind: PaintableRowResetKind,
}

impl PaintableRowReset {
    /// Starts the document's paint state over where the row was the viewport's.
    pub(crate) fn tell(self, main_thread: &crate::stage::MainThread) {
        if self.kind == PaintableRowResetKind::ViewportRecommitted
            && let Some(host) = main_thread.host()
            && host.host_tables().has_layout_arena()
        {
            crate::painting::ffi::viewport_row_was_reset(host);
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct CommittedFragmentLinkSlot {
    layout_slot_generation: u8,
    geometry_epoch: u32,
    geometry_is_current: bool,
    link: Option<fragment_tree::FragmentLink>,
}

/// Slots are the same when they hold the same link, or links that place the same fragment the
/// same way.
impl PartialEq for CommittedFragmentLinkSlot {
    fn eq(&self, other: &Self) -> bool {
        self.layout_slot_generation == other.layout_slot_generation
            && self.geometry_epoch == other.geometry_epoch
            && self.geometry_is_current == other.geometry_is_current
            && match (&self.link, &other.link) {
                (None, None) => true,
                (Some(a), Some(b)) => a.places_same_fragment_identically_to(b),
                _ => false,
            }
    }
}

// The unique node id of what each box is the box of, as the document names it: an element, the
// element a pseudo-element was generated for, or the document itself for the viewport. It is the
// name the compositor scrolls and snaps by, and it is not the style node id, which a node gives up
// when it disconnects, so the build stamps it onto a row from what the style mirror publishes.
//
// Dense by slot, because nearly every element box has one. Each entry names the row it was stamped
// for, so a slot that has been recycled since answers for the new row and not the old one.
#[derive(Clone, Default)]
pub(crate) struct UniqueNodeIdColumn {
    ids: crate::fork_vec::ForkVec<(NodeSlotId, i64)>,
}

impl UniqueNodeIdColumn {
    pub(crate) fn id(&self, slot: NodeSlotId) -> i64 {
        match self.ids.get(slot.slot_index() as usize) {
            Some(&(stamped_for, id)) if !slot.is_invalid() && stamped_for == slot => id,
            _ => 0,
        }
    }

    /// Publishes the names of the nodes the rows of a chunk new to the arena carry, from its first slot
    /// `first_slot_index` on, each in its first generation, `generation`; a row whose name is 0 carries none. The
    /// chunks adopted with it end at the slot `end_slot_index`.
    pub(crate) fn publish_new_chunk(
        &mut self,
        first_slot_index: usize,
        end_slot_index: usize,
        generation: u8,
        ids: &[i64],
    ) {
        if ids.iter().all(|&id| id == 0) {
            return;
        }
        debug_assert!(self.ids.len() <= first_slot_index);
        // OPTIMIZATION: The column makes room for every chunk adopted with this one at once, and for no more.
        self.ids.reserve_for_len(end_slot_index);
        self.ids.resize_with_default(first_slot_index);
        let block: Vec<(NodeSlotId, i64)> = ids
            .iter()
            .enumerate()
            .map(|(offset, &id)| match id {
                0 => Default::default(),
                id => (NodeSlotId::new((first_slot_index + offset) as u32, generation), id),
            })
            .collect();
        self.ids.extend_from_slice(&block);
    }

    pub(crate) fn publish(&mut self, slot: NodeSlotId, id: i64) {
        if slot.is_invalid() || self.id(slot) == id {
            return;
        }
        let index = slot.slot_index() as usize;
        if self.ids.len() <= index {
            self.ids.resize_with_default(index + 1);
        }
        self.ids[index] = (slot, id);
    }
}

#[derive(Clone, Default)]
pub(crate) struct PaintableRowStore {
    rows: CowColumn<PaintableData, PAINTABLE_SLOTS_PER_CHUNK>,
    pub(crate) ink_overflow: CowColumn<crate::painting::ink_overflow::InkOverflow, PAINTABLE_SLOTS_PER_CHUNK>,
    pub(crate) ink_overflow_stamp: u64,
    /// Names what the rows say can be hit, and where: it moves with every write that can change a hit-test item.
    /// Scrolling and selecting change none.
    pub(crate) hit_test_items_stamp: u64,
    pub(crate) ink_overflow_audit_sequence: u64,
    pub(crate) ink_overflow_dirty: crate::fork_vec::ForkVec<bool>,
    pub(crate) ink_overflow_requests: Vec<NodeSlotId>,
    /// In chunks a fork of the arena shares until either side writes one, so forking does not copy every row's.
    side_data: CowVec<PaintableSideData, PAINTABLE_SLOTS_PER_CHUNK>,
    committed_side_data: CowColumn<CommittedSideData, PAINTABLE_SLOTS_PER_CHUNK>,
    pub(crate) paint_change_stamps: CowColumn<PaintChangeStamps, PAINTABLE_SLOTS_PER_CHUNK>,
    pub(crate) paint_generations: PaintGenerations,
    // NB: Boxed, as most rows have no record, and a row holds no more than a pointer for one.
    visual_context_records: CowColumn<Option<Box<HeldVisualContextRecord>>, PAINTABLE_SLOTS_PER_CHUNK>,
    shared_descendant_visual_contexts: SharedDescendantVisualContexts,
    /// The visual context node handles of each row that has a record. They are kept here only, in
    /// a column a frame publishes, so the visual context update and the recording read the same.
    visual_context_node_handles: VisualContextNodeHandleColumn,
    pub(crate) stacking_context_entries: StackingContextEntryColumn,
    pub(crate) stacking_context_roots_flagged_for_resort: Vec<NodeSlotId>,
    pub(crate) stacking_contexts_whose_overlays_may_move: Vec<NodeSlotId>,
    line_roots_needing_fragment_ownership: Vec<NodeSlotId>,
    absolute_rect_memo_epoch: u64,
    committed_fragment_links: CowColumn<CommittedFragmentLinkSlot, PAINTABLE_SLOTS_PER_CHUNK>,
    image_map_areas: crate::painting::image_map_areas::ImageMapAreaColumn,
    unique_node_ids: UniqueNodeIdColumn,
    /// How many times a row was populated or reset, which moves whether a row is populated.
    population_writes: u64,
}

pub(crate) type VisualContextNodeHandleColumn =
    CowColumn<Option<Arc<BoxVisualContextNodeHandles>>, PAINTABLE_SLOTS_PER_CHUNK>;

/// Sets a row's node handles, copying its chunk only when they change.
fn set_visual_context_node_handles(
    column: &mut VisualContextNodeHandleColumn,
    index: usize,
    handles: Option<BoxVisualContextNodeHandles>,
) {
    if column
        .get(index)
        .is_none_or(|current| current.as_deref() == handles.as_ref())
    {
        return;
    }
    column
        .set(index, handles.map(Arc::new))
        .expect("the row is in the column");
}

pub(crate) struct PaintableRows<Arena> {
    arena: Arena,
    /// The absolute rects this view computed, each valid for the geometry epoch of the arena it was computed at.
    absolute_rects: RefCell<crate::painting::record::recorder_state::AbsoluteRectMemo>,
}

pub(crate) type PaintableRowsRef<'a> = PaintableRows<&'a LayoutNodeArena>;
pub(crate) type PaintableRowsMut<'a> = PaintableRows<&'a mut LayoutNodeArena>;

impl Clone for PaintableRowsRef<'_> {
    fn clone(&self) -> Self {
        Self {
            arena: self.arena,
            absolute_rects: RefCell::default(),
        }
    }
}

/// A view of the live rows that also reads the rest of the arena.
pub(crate) trait PaintableRowsRead: PaintRead + Deref<Target = LayoutNodeArena> {}

/// A row's paintable data, for writing. See [`RowMut`].
pub(crate) type PaintableDataMut<'a> =
    RowMut<&'a mut CowColumn<PaintableData, PAINTABLE_SLOTS_PER_CHUNK>, PaintableData, PAINTABLE_SLOTS_PER_CHUNK>;

/// A row's committed side data, for writing. See [`RowMut`].
pub(crate) type CommittedSideDataMut<'a> = RowMut<
    &'a mut CowColumn<CommittedSideData, PAINTABLE_SLOTS_PER_CHUNK>,
    CommittedSideData,
    PAINTABLE_SLOTS_PER_CHUNK,
>;

/// A view of the live rows that writes them, and the rest of the arena.
pub(crate) trait PaintableRowsWrite: PaintableRowsRead + DerefMut<Target = LayoutNodeArena> {
    fn paintable_data_mut(&mut self, id: NodeSlotId) -> PaintableDataMut<'_>;
}

impl<Arena> Deref for PaintableRows<Arena>
where
    Arena: Deref<Target = LayoutNodeArena>,
{
    type Target = LayoutNodeArena;

    fn deref(&self) -> &Self::Target {
        self.arena.deref()
    }
}

impl<Arena> AsRef<LayoutNodeArena> for PaintableRows<Arena>
where
    Arena: Deref<Target = LayoutNodeArena>,
{
    fn as_ref(&self) -> &LayoutNodeArena {
        self
    }
}

impl<Arena> DerefMut for PaintableRows<Arena>
where
    Arena: DerefMut<Target = LayoutNodeArena>,
{
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.arena.deref_mut()
    }
}

impl<Arena> PaintableRows<Arena>
where
    Arena: Deref<Target = LayoutNodeArena>,
{
    /// A style repaint of a row also repaints the anonymous boxes it generated and, for an
    /// inline, the ancestors up to the line root that paints its pieces.
    pub(crate) fn for_each_row_repainted_with(&self, id: NodeSlotId, mut repaint: impl FnMut(NodeSlotId)) {
        if !self.paintable_row_is_populated(id) {
            return;
        }
        repaint(id);
        let mut stack: SmallVec<[NodeSlotId; 16]> = smallvec![id];
        while let Some(current) = stack.pop() {
            let mut child = crate::painting::paint_order::first_paint_child(self, current);
            while let Some(child_slot) = child {
                let child_flags = self.arena.node_flags_if_live(child_slot);
                if child_flags & NodeFlag::Anonymous as u32 != 0 {
                    repaint(child_slot);
                    stack.push(child_slot);
                }
                child = crate::painting::paint_order::next_paint_sibling(self, child_slot);
            }
        }
        if node_painting::is_fragmented_inline(self, id) {
            let mut ancestor = crate::painting::paint_order::paint_parent(self, id);
            while let Some(current) = ancestor {
                repaint(current);
                if node_painting::has_lines(self, current) {
                    break;
                }
                ancestor = crate::painting::paint_order::paint_parent(self, current);
            }
        }
    }

    pub(crate) fn prepare_paintable_row_recommit_notification(&self, id: NodeSlotId) -> PaintableRowReset {
        assert!(self.paintable_row_is_populated(id));
        // The host hears which row is the viewport's here: a layout pass is under way, so it cannot read the rows.
        let kind = if id == self.arena.bound_viewport_row() {
            PaintableRowResetKind::ViewportRecommitted
        } else {
            PaintableRowResetKind::Recommitted
        };
        self.arena.prepare_paintable_row_reset(id, kind)
    }
}

impl<Arena> PaintableRows<Arena>
where
    Arena: DerefMut<Target = LayoutNodeArena>,
{
    /// A text-decoration change on a box repaints the text of every line root and inline
    /// below it that inherits the decoration.
    pub(crate) fn push_propagated_text_decoration_damage(&mut self, root: NodeSlotId) {
        if !self.paintable_row_is_populated(root) {
            return;
        }

        let mut stack = Vec::new();
        if let Some(first_child) = crate::painting::paint_order::first_paint_child(&*self, root) {
            stack.push(first_child);
        }
        while let Some(current) = stack.pop() {
            if let Some(next_sibling) = crate::painting::paint_order::next_paint_sibling(&*self, current) {
                stack.push(next_sibling);
            }

            if crate::painting::style_queries::is_text_decoration_propagation_boundary(self.arena.deref(), current) {
                continue;
            }
            if node_painting::has_lines(&*self, current) || node_painting::is_fragmented_inline(&*self, current) {
                self.arena.note_paint_change(current, RowPaintChange::DRAWING);
            }
            if let Some(first_child) = crate::painting::paint_order::first_paint_child(&*self, current) {
                stack.push(first_child);
            }
        }
    }

    pub(crate) fn paintable_data_mut(&mut self, id: NodeSlotId) -> PaintableDataMut<'_> {
        assert!(!id.is_invalid(), "invalid paintable arena slot ID");
        let data = self
            .arena
            .paintable_rows
            .rows
            .row_mut(id.slot_index() as usize)
            .expect("invalid paintable arena slot ID");
        assert_eq!(
            data.slot_generation,
            id.generation(),
            "paintable arena read a stale or unused slot"
        );
        data
    }

    /// Starts committing a row anew. The commit writes its geometry and inline content over what it committed last, so
    /// that a row it commits as it was copies no chunk a published generation shares.
    pub(crate) fn begin_paintable_row_recommit(&mut self, id: NodeSlotId) {
        // The row's stamps are deliberately kept; the commit diff stamps what actually changed.
        if self.arena.committed_side_data(id).fragment_ownership.is_none() {
            return;
        }
        let filter = self.arena.committed_side_data_mut(id).fragment_ownership.take();
        if filter.is_some() {
            self.arena
                .paintable_side_data_mut(id)
                .fragment_ownership_before_recommit = filter;
        }
    }
}

impl<Arena> PaintableRowsRead for PaintableRows<Arena> where Arena: Deref<Target = LayoutNodeArena> {}

impl<Arena> PaintableRows<Arena>
where
    Arena: Deref<Target = LayoutNodeArena>,
{
    pub(crate) fn memoized_absolute_rect_of_view(
        &self,
        id: NodeSlotId,
    ) -> Option<crate::css::css_pixels::CssPixelRect> {
        self.absolute_rects
            .borrow()
            .get(id, self.arena.absolute_rect_memo_epoch())
    }

    pub(crate) fn memoize_absolute_rect_of_view(&self, id: NodeSlotId, rect: crate::css::css_pixels::CssPixelRect) {
        let epoch = self.arena.absolute_rect_memo_epoch();
        self.absolute_rects.borrow_mut().set(id, epoch, rect);
    }
}

impl<Arena> PaintableRowsWrite for PaintableRows<Arena>
where
    Arena: DerefMut<Target = LayoutNodeArena>,
{
    fn paintable_data_mut(&mut self, id: NodeSlotId) -> PaintableDataMut<'_> {
        PaintableRows::paintable_data_mut(self, id)
    }
}

impl CommittedFragmentLinkSlot {
    /// The link this slot holds for the box with the given layout slot generation, if it holds
    /// one for that box and not for a box that held the slot before.
    pub(crate) fn link_for(&self, layout_slot_generation: u8) -> Option<&fragment_tree::FragmentLink> {
        (self.layout_slot_generation == layout_slot_generation)
            .then_some(self.link.as_ref())
            .flatten()
    }
}

impl PaintableRowStore {
    /// Lets the columns stop storing the rows of the `count` slots from `first_slot`, in each column where they are
    /// all the default, as the rows of freed slots are. Both are multiples of the columns' chunk size.
    pub(crate) fn stop_storing_default_rows(&mut self, first_slot: usize, count: usize) {
        let first = first_slot / PAINTABLE_SLOTS_PER_CHUNK;
        for chunk in first..first + count / PAINTABLE_SLOTS_PER_CHUNK {
            self.rows.release_chunk_if_default(chunk);
            self.side_data
                .release_chunk_if_all(chunk, PaintableSideData::is_default);
            self.ink_overflow.release_chunk_if_default(chunk);
            self.committed_side_data.release_chunk_if_default(chunk);
            self.paint_change_stamps.release_chunk_if_default(chunk);
            self.visual_context_records.release_chunk_if_default(chunk);
            self.visual_context_node_handles.release_chunk_if_default(chunk);
            self.stacking_context_entries.release_chunk_if_default(chunk);
            self.committed_fragment_links.release_chunk_if_default(chunk);
        }
    }

    /// Counts the columns of the paintable rows, and what the committed links reach.
    pub(crate) fn report_memory(&self, report: &mut crate::layout::memory_report::LayoutMemoryReport) {
        use crate::layout::memory_report::LayoutMemoryOwner;
        let mut links = Vec::new();
        let committed_links = self.committed_fragment_links.heap_size(&mut report.sizer, |slot, _| {
            links.extend(slot.link.as_ref().map(|link| link.fragment.clone()));
            slot.link.as_ref().map_or(0, |link| link.placement.heap_bytes())
        });
        report.add(LayoutMemoryOwner::CommittedLinks, committed_links);
        for fragment in &links {
            report.add_fragment_tree(fragment);
        }
        let mut contents = Vec::new();
        let rows = self.rows.heap_size(&mut report.sizer, |_, _| 0)
            + self.ink_overflow.heap_size(&mut report.sizer, |_, _| 0)
            + self.ink_overflow_dirty.row_bytes()
            + self.side_data.heap_size(&mut report.sizer, |_, _| 0)
            + self.committed_side_data.heap_size(&mut report.sizer, |row, _| {
                contents.extend(row.inline_content.clone());
                0
            })
            + self.paint_change_stamps.heap_size(&mut report.sizer, |_, _| 0)
            + self.stacking_context_entries.heap_size(&mut report.sizer, |_, _| 0)
            + self.unique_node_ids.ids.row_bytes()
            + crate::heap_size::vec_bytes(&self.ink_overflow_requests)
            + crate::heap_size::vec_bytes(&self.stacking_context_roots_flagged_for_resort)
            + crate::heap_size::vec_bytes(&self.stacking_contexts_whose_overlays_may_move)
            + crate::heap_size::vec_bytes(&self.line_roots_needing_fragment_ownership);
        report.add(LayoutMemoryOwner::PaintableRows, rows);
        for content in &contents {
            report.add_inline_content(content);
        }
        let visual_contexts = self
            .visual_context_records
            .heap_size(&mut report.sizer, |record, sizer| {
                record.as_ref().map_or(0, |record| {
                    size_of::<HeldVisualContextRecord>()
                        + sizer.arc_shallow(&record.inherited_input)
                        + sizer.arc_shallow(&record.output_for_descendants)
                })
            })
            + self
                .visual_context_node_handles
                .heap_size(&mut report.sizer, |handles, sizer| {
                    handles.as_ref().map_or(0, |handles| {
                        let shallow = sizer.arc_shallow(handles);
                        if shallow == 0 {
                            return 0;
                        }
                        shallow
                            + crate::heap_size::vec_bytes(&handles.spatial)
                            + crate::heap_size::vec_bytes(&handles.chain_clips)
                            + crate::heap_size::vec_bytes(&handles.descendant_clips)
                            + crate::heap_size::vec_bytes(&handles.backgrounds)
                            + crate::heap_size::vec_bytes(&handles.effects)
                    })
                });
        report.add(LayoutMemoryOwner::VisualContexts, visual_contexts);
    }

    pub(crate) fn with_current_committed_fragment_link<R>(
        &self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
        geometry_epoch: u32,
        read: impl FnOnce(&fragment_tree::FragmentLink) -> R,
    ) -> Option<R> {
        let slots = &self.committed_fragment_links;
        let slot = slots.get(layout_slot_index as usize)?;
        if slot.layout_slot_generation != layout_slot_generation
            || !slot.geometry_is_current
            || slot.geometry_epoch != geometry_epoch
        {
            return None;
        }
        Some(read(slot.link.as_ref()?))
    }

    /// Whether the slot holds `link` already, placed the same way, with geometry current for `geometry_epoch`.
    pub(crate) fn holds_current_committed_fragment_link(
        &self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
        geometry_epoch: u32,
        link: &fragment_tree::FragmentLink,
    ) -> bool {
        self.with_current_committed_fragment_link(
            layout_slot_index,
            layout_slot_generation,
            geometry_epoch,
            |committed| link.places_same_fragment_identically_to(committed),
        )
        .unwrap_or(false)
    }

    pub(crate) fn invalidate_committed_geometry(&mut self, layout_slot_index: u32) {
        if let Some(mut slot) = RowMut::new(&mut self.committed_fragment_links, layout_slot_index as usize) {
            slot.geometry_is_current = false;
        }
    }

    pub(crate) fn committed_fragment_link_cloned(
        &self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
    ) -> Option<fragment_tree::FragmentLink> {
        self.committed_fragment_links
            .get(layout_slot_index as usize)
            .filter(|slot| slot.layout_slot_generation == layout_slot_generation)
            .and_then(|slot| slot.link.clone())
    }

    pub(crate) fn with_committed_fragment_link<R>(
        &self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
        read: impl FnOnce(Option<&fragment_tree::FragmentLink>) -> R,
    ) -> R {
        let slots = &self.committed_fragment_links;
        read(
            slots
                .get(layout_slot_index as usize)
                .and_then(|slot| slot.link_for(layout_slot_generation)),
        )
    }

    pub(crate) fn set_committed_fragment_link(
        &mut self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
        geometry_epoch: Option<u32>,
        link: fragment_tree::FragmentLink,
    ) {
        let slots = &mut self.committed_fragment_links;
        slots.grow_to(layout_slot_index as usize + 1);
        let mut slot = slots
            .row_mut(layout_slot_index as usize)
            .expect("the column grew to hold the slot");
        if slot.layout_slot_generation != layout_slot_generation {
            *slot = CommittedFragmentLinkSlot {
                layout_slot_generation,
                link: Some(link),
                ..Default::default()
            };
        } else {
            slot.link = Some(link);
        }
        slot.geometry_epoch = geometry_epoch.unwrap_or_default();
        slot.geometry_is_current = geometry_epoch.is_some();
    }

    pub(crate) fn replace_committed_fragment_link_keeping_its_geometry_epoch(
        &mut self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
        link: fragment_tree::FragmentLink,
    ) {
        if let Some(mut slot) = RowMut::new(&mut self.committed_fragment_links, layout_slot_index as usize)
            && slot.layout_slot_generation == layout_slot_generation
        {
            slot.link = Some(link);
        }
    }

    pub(crate) fn take_committed_fragment_link(
        &mut self,
        layout_slot_index: u32,
        layout_slot_generation: u8,
    ) -> Option<fragment_tree::FragmentLink> {
        RowMut::new(&mut self.committed_fragment_links, layout_slot_index as usize)
            .filter(|slot| slot.layout_slot_generation == layout_slot_generation)
            .and_then(|mut slot| slot.link.take())
    }

    pub(crate) fn reset_committed_fragment_link_slot(&mut self, layout_slot_index: u32) {
        self.committed_fragment_links
            .set(layout_slot_index as usize, CommittedFragmentLinkSlot::default());
    }
}

impl LayoutNodeArena {
    pub(crate) fn refresh_paint_order_inputs(&mut self, row: NodeSlotId) {
        if !self.paintable_row_is_populated(row) {
            return;
        }
        let inputs = crate::painting::paint_order_plan::PaintOrderInputs::gather(&self.paintable_rows(), row);
        if self.update_paint_order_inputs(row, inputs) {
            self.note_paint_order_changed(row);
        }
    }

    // A row whose ordering decisions changed is placed differently by its ancestors' plans and
    // may plan its own descendants differently.
    pub(crate) fn note_paint_order_changed(&mut self, row: NodeSlotId) {
        self.note_paint_change(row, RowPaintChange::ORDER);
        self.note_enclosing_paint_order_change(row);
    }

    // The entry tables decide how a stacking context composes its hoisted content, so a table
    // change reorders the context's own painting even when no row changed its own decisions.
    pub(crate) fn note_stacking_context_composition_changed(&mut self, context_root: NodeSlotId) {
        self.note_paint_change(context_root, RowPaintChange::ORDER);
        self.note_overlays_of_stacking_context_may_move(context_root);
    }

    pub(crate) fn note_overlays_of_stacking_context_may_move(&mut self, context_root: NodeSlotId) {
        self.paintable_rows
            .stacking_contexts_whose_overlays_may_move
            .push(context_root);
    }

    pub(crate) fn paintable_rows(&self) -> PaintableRowsRef<'_> {
        PaintableRows {
            arena: self,
            absolute_rects: RefCell::default(),
        }
    }

    /// The layout tree's shape and paint facts, the paintable rows and the columns read beside them
    /// as they are now. The live columns go on being written, copying only the
    /// chunks the publication shares.
    pub(crate) fn publish_rows(&mut self) -> PublishedRows {
        let nodes = self.publish_paint_tree();
        let paint_facts = self.publish_paint_facts();
        let store = &mut self.paintable_rows;
        PublishedRows {
            geometry_epoch: store.absolute_rect_memo_epoch,
            ink_overflow: store.ink_overflow.publish(),
            ink_overflow_stamp: store.ink_overflow_stamp,
            hit_test_items_stamp: store.hit_test_items_stamp,
            paint_change_stamps: store.paint_change_stamps.publish(),
            nodes,
            paint_facts,
            rows: store.rows.publish(),
            // Borrowed rather than reached through `&mut`, so a publication that a host read makes while
            // a writer of the columns is still on the stack panics instead of racing it.
            fragment_links: store.committed_fragment_links.publish(),
            side_data: store.committed_side_data.publish(),
            stacking_context_entries: store.stacking_context_entries.publish(),
            visual_context_node_handles: store.visual_context_node_handles.publish(),
        }
    }

    /// How far the paintable rows and the columns published beside them have been written. See
    /// [`crate::cow_column::CowColumn::version`].
    /// How far which rows are populated has been written since the arena was made.
    pub(crate) fn paintable_population_version(&self) -> u64 {
        self.paintable_rows.population_writes
    }

    pub(crate) fn paintable_rows_version(&self) -> u64 {
        let store = &self.paintable_rows;
        store.rows.version()
            + store.committed_fragment_links.version()
            + store.committed_side_data.version()
            + store.stacking_context_entries.version()
            + store.visual_context_node_handles.version()
            + store.ink_overflow.version()
    }

    pub(crate) fn paintable_rows_mut(&mut self) -> PaintableRowsMut<'_> {
        PaintableRows {
            arena: self,
            absolute_rects: RefCell::default(),
        }
    }

    /// The fragment link committed for `node`. A layout reaches boxes whose paintable row is not populated yet, and a
    /// slot can still hold the link of the box that held it before, which belongs to no box of this generation.
    pub(crate) fn with_committed_fragment_link<R>(
        &self,
        node: NodeSlotId,
        read: impl FnOnce(Option<&fragment_tree::FragmentLink>) -> R,
    ) -> R {
        self.paintable_rows
            .with_committed_fragment_link(node.slot_index(), node.generation(), read)
    }

    fn prepare_paintable_row_reset(&self, slot: NodeSlotId, kind: PaintableRowResetKind) -> PaintableRowReset {
        PaintableRowReset { slot, kind }
    }

    /// What the absolute rects memoized for the rows are valid for, which moves on with every write that moves a row.
    pub(crate) fn absolute_rect_memo_epoch(&self) -> u64 {
        self.paintable_rows.absolute_rect_memo_epoch
    }

    pub(crate) fn clear_absolute_rect_memo(&mut self) {
        let epoch = &mut self.paintable_rows.absolute_rect_memo_epoch;
        *epoch = epoch.checked_add(1).expect("absolute rect memo epoch overflowed");
    }

    pub(crate) fn paintable_row_count(&self) -> usize {
        self.paintable_rows.side_data.len()
    }

    pub(crate) fn populate_paintable_row(&mut self, layout_node: NodeSlotId) {
        let overflow_style = self
            .node_style_if_live(layout_node)
            .map(crate::painting::scrollable_overflow::OverflowStyle::new);
        let store = &mut self.paintable_rows;
        let index = layout_node.slot_index() as usize;
        store.rows.grow_to(index + 1);
        store.visual_context_records.grow_to(index + 1);
        store.committed_side_data.grow_to(index + 1);
        store.visual_context_node_handles.grow_to(index + 1);
        store.stacking_context_entries.grow_to(index + 1);
        store.paint_change_stamps.grow_to(index + 1);
        if store.side_data.len() <= index {
            store.side_data.resize_with_default(index + 1);
        }

        // Growing the columns gives us default rows. Reused slots are just as empty:
        // reset_paintable_row clears them when the old box goes away.
        debug_assert!(store.rows.get(index).is_some_and(|row| row.slot_generation == 0));
        debug_assert!(store.committed_side_data.get(index) == Some(&CommittedSideData::default()));
        debug_assert!(matches!(store.visual_context_records.get(index), Some(None)));
        debug_assert!(matches!(store.visual_context_node_handles.get(index), Some(None)));
        debug_assert!(matches!(store.stacking_context_entries.get(index), Some(None)));
        store.population_writes += 1;
        store.rows.set(
            index,
            PaintableData {
                slot_generation: layout_node.generation(),
                ..PaintableData::default()
            },
        );
        store.side_data[index] = PaintableSideData {
            overflow_style,
            ..Default::default()
        };
        store.paint_change_stamps.set(
            index,
            PaintChangeStamps::of_a_row_new_to_the_document(store.paint_generations.generation_writes_stamp_with()),
        );
        if let Some(dirty) = self.paintable_rows.ink_overflow_dirty.get_mut(index) {
            *dirty = false;
        }
        self.request_ink_overflow_recalculation(layout_node);
        self.note_hit_test_items_changed();
        self.notify_committed_box_changed(layout_node);
    }

    fn reset_paintable_row(&mut self, row_is_still_linked: bool, reset: PaintableRowReset) {
        let id = reset.slot;
        self.forget_ink_overflow_of_row_being_reset(id);
        self.note_hit_test_items_changed();
        if row_is_still_linked {
            // A cleared row is still linked, so the ancestor whose plans listed it is known now.
            self.note_enclosing_paint_order_change(id);
        }
        if let Some((record, node_handles)) = self.take_paintable_visual_context_record(id) {
            self.withdraw_stacking_context_state_of_reset_row(id, Some(record.stacking_context));
            let former_paint_parent =
                crate::painting::paint_order::paint_parent(&self.paintable_rows(), id).unwrap_or(NodeSlotId::INVALID);
            let element = self.node_style_node(id);
            if let Some(trace) = self.paint_state_mut().visual_context.trace.as_mut() {
                trace.note_removed_box(id, element);
            }
            self.paint_state_mut()
                .visual_context
                .dirty_boxes
                .note_removed(RemovedBoxBlocks {
                    slot: id,
                    node_handles,
                    former_paint_parent,
                });
        } else {
            self.withdraw_stacking_context_state_of_reset_row(id, None);
            self.paint_state_mut().visual_context.dirty_boxes.forget_box(id);
        }
        self.clear_absolute_rect_memo();
        let store = &mut self.paintable_rows;
        let index = id.slot_index() as usize;
        store.population_writes += 1;
        store.rows.set(index, PaintableData::default());
        // OPTIMIZATION: A write copies the chunk a snapshot shares, and makes one where the column stores none.
        if store.side_data.get(index).is_some_and(|row| !row.is_default()) {
            store.side_data[index] = PaintableSideData::default();
        }
        store.committed_side_data.set(index, CommittedSideData::default());
        store.paint_change_stamps.set(index, PaintChangeStamps::default());
        store.visual_context_records.set(index, None);
        set_visual_context_node_handles(&mut store.visual_context_node_handles, index, None);
        drop_table(&mut store.stacking_context_entries, index);
        if reset.kind == crate::painting::paintable_data::PaintableRowResetKind::Freed {
            store.image_map_areas.forget(id);
        }
        self.notify_committed_box_changed(id);
    }

    /// The areas of the image map each image is associated with, as the document published them.
    pub(crate) fn image_map_areas(&self) -> &crate::painting::image_map_areas::ImageMapAreaColumn {
        &self.paintable_rows.image_map_areas
    }

    pub(crate) fn image_map_areas_mut(&mut self) -> &mut crate::painting::image_map_areas::ImageMapAreaColumn {
        &mut self.paintable_rows.image_map_areas
    }

    /// The unique node id of what each box is the box of, as the build stamped it.
    pub(crate) fn unique_node_ids(&self) -> &UniqueNodeIdColumn {
        &self.paintable_rows.unique_node_ids
    }

    pub(crate) fn unique_node_ids_mut(&mut self) -> &mut UniqueNodeIdColumn {
        &mut self.paintable_rows.unique_node_ids
    }

    pub(crate) fn paintable_visual_context_record(&self, id: NodeSlotId) -> Option<&HeldVisualContextRecord> {
        if !self.paintable_row_is_populated(id) {
            return None;
        }
        self.paintable_rows
            .visual_context_records
            .get(id.slot_index() as usize)
            .and_then(Option::as_deref)
    }

    /// A row's visual context record and node handles, which the row no longer has.
    pub(crate) fn take_paintable_visual_context_record(
        &mut self,
        id: NodeSlotId,
    ) -> Option<(HeldVisualContextRecord, BoxVisualContextNodeHandles)> {
        if !self.paintable_row_is_populated(id) {
            return None;
        }
        let index = id.slot_index() as usize;
        let record = self
            .paintable_rows
            .visual_context_records
            .row_mut(index)
            .and_then(|mut record| record.take())
            .map(|record| *record)?;
        let node_handles = self
            .paintable_rows
            .visual_context_node_handles
            .row_mut(index)
            .and_then(|mut handles| handles.take())
            .map(Arc::unwrap_or_clone)
            .unwrap_or_default();
        Some((record, node_handles))
    }

    pub(crate) fn set_paintable_visual_context_record(
        &mut self,
        id: NodeSlotId,
        record: PaintableVisualContextRecord,
        node_handles: BoxVisualContextNodeHandles,
    ) {
        debug_assert!(self.paintable_row_is_populated(id));
        let inputs = self.committed_side_data(id).prepared_order_inputs().map(|inputs| {
            inputs.with_visual_context(
                &record.stacking_context,
                crate::painting::style_queries::z_index(self, id),
            )
        });
        // OPTIMIZATION: Almost every box owns no node, and a row without handles reads as one that owns none, so only
        //               a box that owns a node holds an allocation for them.
        set_visual_context_node_handles(
            &mut self.paintable_rows.visual_context_node_handles,
            id.slot_index() as usize,
            (!node_handles.is_empty()).then_some(node_handles),
        );
        let shared = &mut self.paintable_rows.shared_descendant_visual_contexts;
        let record = HeldVisualContextRecord {
            inherited_input: shared.share(record.inherited_input),
            output_for_descendants: shared.share(record.output_for_descendants),
            owns_geometry_dependent_nodes: record.owns_geometry_dependent_nodes,
            subtree_may_own_geometry_dependent_nodes: record.subtree_may_own_geometry_dependent_nodes,
            stacking_context: record.stacking_context,
        };
        self.paintable_rows
            .visual_context_records
            .set(id.slot_index() as usize, Some(Box::new(record)));
        if let Some(inputs) = inputs {
            if self.update_paint_order_inputs(id, inputs) {
                self.note_paint_order_changed(id);
            }
        } else {
            // Some resource paintables are first prepared outside a layout commit.
            self.refresh_paint_order_inputs(id);
        }
    }

    pub(crate) fn drop_all_visual_context_records(&mut self) {
        let rows = self.paintable_rows.side_data.len();
        let records = &mut self.paintable_rows.visual_context_records;
        for index in 0..rows {
            records.set(index, None);
        }
        let handles = &mut self.paintable_rows.visual_context_node_handles;
        for index in 0..rows {
            set_visual_context_node_handles(handles, index, None);
        }
    }

    /// A snapshot of every row's visual context node handles, as they are now, which later writes leave as it is.
    pub(crate) fn visual_context_node_handles_snapshot(
        &mut self,
    ) -> crate::cow_column::ColumnSnapshot<Option<Arc<BoxVisualContextNodeHandles>>, PAINTABLE_SLOTS_PER_CHUNK> {
        self.paintable_rows.visual_context_node_handles.publish()
    }

    /// A row's visual context node handles, if it has a visual context record and owns a node.
    pub(crate) fn paintable_visual_context_node_handles(&self, id: NodeSlotId) -> Option<&BoxVisualContextNodeHandles> {
        if !self.paintable_row_is_populated(id) {
            return None;
        }
        self.paintable_rows
            .visual_context_node_handles
            .get(id.slot_index() as usize)
            .and_then(Option::as_deref)
    }

    /// The effect and spatial nodes of the box `id`, which compositor animations of their kinds drive.
    pub(crate) fn box_animation_nodes(&self, id: NodeSlotId) -> BoxAnimationNodes {
        self.with_paintable_visual_context_node_handles(id, |handles| BoxAnimationNodes {
            effects: handles.effects.iter().map(|index| index.0).collect(),
            spatial: handles.spatial.iter().map(|index| index.0).collect(),
        })
    }

    pub(crate) fn with_paintable_visual_context_node_handles<R>(
        &self,
        id: NodeSlotId,
        read: impl FnOnce(&BoxVisualContextNodeHandles) -> R,
    ) -> R {
        match self.paintable_visual_context_node_handles(id) {
            Some(handles) => read(handles),
            None => read(&EMPTY_BOX_VISUAL_CONTEXT_NODE_HANDLES),
        }
    }

    /// The nodes of the box that an animation of the kind drives, as far as the tree holds nodes of the right kind
    /// for them: the effect nodes of a background color animation, the spatial nodes of a transform animation, or
    /// the innermost effects node of an opacity or filter animation, which holds the opacity and filter of the box.
    /// An effects node above that one only blends the box with its backdrop above the masks of the box.
    pub(crate) fn paintable_visual_animation_target_indices(
        &self,
        id: NodeSlotId,
        tree: Option<&crate::painting::visual_context::VisualContextTree>,
        target_kind: crate::painting::host::FfiVisualAnimationTargetKind,
    ) -> Vec<u32> {
        use crate::painting::host::FfiVisualAnimationTargetKind;
        let Some(tree) = tree else {
            return Vec::new();
        };
        self.with_paintable_visual_context_node_handles(id, |handles| {
            let is_valid_target = |index: &u32| tree.visual_animation_target_is_valid(target_kind, *index);
            let effects = handles.effects.iter().map(|index| index.0);
            match target_kind {
                FfiVisualAnimationTargetKind::Opacity | FfiVisualAnimationTargetKind::Filter => {
                    effects.rev().find(is_valid_target).into_iter().collect()
                }
                FfiVisualAnimationTargetKind::BackgroundColor => effects.filter(is_valid_target).collect(),
                FfiVisualAnimationTargetKind::Transform => {
                    let spatial = handles.spatial.iter().map(|index| index.0);
                    spatial.filter(is_valid_target).collect()
                }
            }
        })
    }

    pub(crate) fn mark_paintable_subtree_may_own_geometry_dependent_nodes(&mut self, id: NodeSlotId) -> Option<bool> {
        if !self.paintable_row_is_populated(id) {
            return None;
        }
        let records = &mut self.paintable_rows.visual_context_records;
        let mut row = records.row_mut(id.slot_index() as usize)?;
        let record = row.as_mut()?;
        let was_flagged = record.subtree_may_own_geometry_dependent_nodes;
        record.subtree_may_own_geometry_dependent_nodes = true;
        Some(was_flagged)
    }

    pub(crate) fn set_paintable_record_stacking_context_contribution_registered(&mut self, id: NodeSlotId) {
        debug_assert!(self.paintable_row_is_populated(id));
        let records = &mut self.paintable_rows.visual_context_records;
        if let Some(mut row) = records.row_mut(id.slot_index() as usize)
            && let Some(record) = row.as_mut()
        {
            record.stacking_context.contribution_is_registered = true;
        }
    }

    pub(crate) fn note_line_root_needs_fragment_ownership(&mut self, line_root: NodeSlotId) {
        self.paintable_rows
            .line_roots_needing_fragment_ownership
            .push(line_root);
    }

    pub(crate) fn take_line_roots_needing_fragment_ownership(&mut self) -> Vec<NodeSlotId> {
        std::mem::take(&mut self.paintable_rows.line_roots_needing_fragment_ownership)
    }

    pub(crate) fn note_visual_context_box_dirty(&mut self, id: NodeSlotId, kind: VisualContextBoxDirtyKind) {
        let pending_box_limit = self
            .paintable_row_count()
            .max(crate::painting::visual_context::dirty::MINIMUM_PENDING_DIRTY_BOX_LIMIT);
        self.paint_state_mut()
            .visual_context
            .dirty_boxes
            .note_box(id, kind, pending_box_limit);
    }

    pub(crate) fn request_full_visual_context_rebuild(&mut self, scope: VisualContextUpdateScope) {
        self.paint_state_mut()
            .visual_context
            .dirty_boxes
            .request_full_rebuild(scope);
    }

    pub(crate) fn prepare_paintable_row_freed_reset(&self, layout_slot_index: u32) -> Option<PaintableRowReset> {
        if layout_slot_index as usize >= self.paintable_row_count() {
            return None;
        }
        let generation = self.paintable_data_by_index(layout_slot_index).slot_generation;
        if generation == 0 {
            return None;
        }
        Some(self.prepare_paintable_row_reset(
            NodeSlotId::new(layout_slot_index, generation),
            PaintableRowResetKind::Freed,
        ))
    }

    pub(crate) fn paintable_row_freed(&mut self, reset: PaintableRowReset) {
        self.reset_paintable_row(false, reset);
    }

    pub(crate) fn prepare_paintable_row_cleared_reset(&self, layout_node: NodeSlotId) -> Option<PaintableRowReset> {
        self.paintable_row_is_populated(layout_node)
            .then(|| self.prepare_paintable_row_reset(layout_node, PaintableRowResetKind::Cleared))
    }

    pub(crate) fn paintable_row_cleared(&mut self, reset: PaintableRowReset) {
        self.reset_paintable_row(true, reset);
    }

    pub(crate) fn paintable_row_is_populated(&self, id: NodeSlotId) -> bool {
        if id.is_invalid() {
            return false;
        }
        self.paintable_rows
            .rows
            .get(id.slot_index() as usize)
            .is_some_and(|data| data.slot_generation != 0 && data.slot_generation == id.generation())
    }

    pub(crate) fn live_paintable_data(&self, id: NodeSlotId) -> &PaintableData {
        assert!(!id.is_invalid(), "invalid paintable arena slot ID");
        let data = self
            .paintable_rows
            .rows
            .get(id.slot_index() as usize)
            .expect("invalid paintable arena slot ID");
        assert_eq!(
            data.slot_generation,
            id.generation(),
            "paintable arena read a stale or unused slot"
        );
        data
    }

    fn paintable_data_by_index(&self, index: u32) -> &PaintableData {
        self.paintable_rows
            .rows
            .get(index as usize)
            .expect("invalid paintable arena slot index")
    }

    pub(crate) fn transfer_fragments_to_replacement_node(
        &mut self,
        containing_block: NodeSlotId,
        old_node: NodeSlotId,
        new_node: NodeSlotId,
    ) {
        if !self.paintable_row_is_populated(containing_block) {
            return;
        }
        self.note_paint_change(containing_block, RowPaintChange::EVERYTHING_IT_PAINTS);
        let mut side = self.committed_side_data_mut(containing_block);
        let Some(content) = side.inline_content.as_mut() else {
            return;
        };
        // Replacement preserves current paint geometry until the next layout commit. Give that
        // version new node identities without modifying retained run outputs or copying glyphs.
        let content = std::sync::Arc::make_mut(content);
        for fragment in &mut content.fragments {
            if fragment.layout_node == old_node {
                fragment.layout_node = new_node;
            }
        }
        for piece in &mut content.inline_box_pieces {
            if piece.node == old_node {
                piece.node = new_node;
            }
        }
        content.index_inline_boxes();
        drop(side);
        // The replacement gathered its paint order inputs while this content still named the old box.
        self.refresh_paint_order_inputs(new_node);
    }

    pub(crate) fn push_propagated_text_decoration_damage(&mut self, root: NodeSlotId) {
        self.paintable_rows_mut().push_propagated_text_decoration_damage(root);
    }

    /// Stores the paint-order inputs gathered for a row, answering whether they changed.
    pub(crate) fn update_paint_order_inputs(
        &mut self,
        row: NodeSlotId,
        inputs: crate::painting::paint_order_plan::PaintOrderInputs,
    ) -> bool {
        if self.committed_side_data(row).order_inputs == inputs {
            return false;
        }
        self.committed_side_data_mut(row).order_inputs = inputs;
        true
    }

    pub(crate) fn committed_side_data(&self, id: NodeSlotId) -> &CommittedSideData {
        debug_assert!(self.paintable_row_is_populated(id));
        self.paintable_rows
            .committed_side_data
            .get(id.slot_index() as usize)
            .expect("a populated row has side data")
    }

    /// A populated row's committed side data, for writing. See [`RowMut`].
    pub(crate) fn committed_side_data_mut(&mut self, id: NodeSlotId) -> CommittedSideDataMut<'_> {
        debug_assert!(self.paintable_row_is_populated(id));
        RowMut::new(&mut self.paintable_rows.committed_side_data, id.slot_index() as usize)
            .expect("a populated row has side data")
    }

    pub(crate) fn paintable_side_data(&self, id: NodeSlotId) -> &PaintableSideData {
        debug_assert!(self.paintable_row_is_populated(id));
        &self.paintable_rows.side_data[id.slot_index() as usize]
    }

    pub(crate) fn paintable_side_data_mut(&mut self, id: NodeSlotId) -> &mut PaintableSideData {
        debug_assert!(self.paintable_row_is_populated(id));
        &mut self.paintable_rows.side_data[id.slot_index() as usize]
    }
}

pub(crate) fn with_inline_pieces(
    arena: &impl GeometryRead,
    inline_paintable: NodeSlotId,
    mut callback: impl FnMut(&InlineBoxPieceRecord) -> bool,
) {
    let Some(root) = arena.inline_pieces_root(inline_paintable) else {
        return;
    };
    let root_side = arena.committed_side_data(root);
    for piece_index in root_side.inline_box_piece_indices(inline_paintable) {
        let piece = &root_side.inline_box_pieces()[*piece_index as usize];
        if !callback(piece) {
            return;
        }
    }
}

/// The effect and spatial nodes of a box, which compositor animations of their kinds drive.
pub(crate) struct BoxAnimationNodes {
    pub(crate) effects: smallvec::SmallVec<[u32; 2]>,
    pub(crate) spatial: smallvec::SmallVec<[u32; 2]>,
}

impl BoxAnimationNodes {
    /// Whether `animation` drives a node of the box: a transform animation one of its spatial nodes, any other one of
    /// its effect nodes.
    pub(crate) fn driven_by(&self, animation: &crate::painting::visual_animation::VisualAnimation) -> bool {
        let nodes = match animation.target_kind {
            crate::painting::host::FfiVisualAnimationTargetKind::Transform => &self.spatial,
            _ => &self.effects,
        };
        animation.node_indices.iter().any(|node| nodes.contains(node))
    }
}
