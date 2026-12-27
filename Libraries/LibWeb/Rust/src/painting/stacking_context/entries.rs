/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::StackingContextFacts;
use crate::cow_column::{CowColumn, RowMut};
use crate::fast_hash::FastSet;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::NodeSlotId;
use crate::painting::paint_order;
use crate::painting::paint_order_plan;
use crate::painting::paint_read::GeometryRead;
use crate::painting::paintable_data::PaintableFlag;
use crate::painting::paintable_rows::PAINTABLE_SLOTS_PER_CHUNK;
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::visual_context::dirty::VisualContextBoxDirtyKind;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NonzeroZIndexChildContext {
    pub z_index: i32,
    pub slot: NodeSlotId,
}

/// A scroller whose scrollbars and resizer its stacking context paints after the box at `position` among those it
/// paints after its in-flow content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OverlayAfterHoistedBoxes {
    pub scroller: NodeSlotId,
    pub position: u32,
}

pub(crate) fn slot_order(slot: NodeSlotId) -> (u32, u8) {
    (slot.slot_index(), slot.generation())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StackingContextEntries {
    pub child_contexts_with_nonzero_z_index: Vec<NonzeroZIndexChildContext>,
    pub stack_level_zero_boxes: Vec<NodeSlotId>,
    pub non_positioned_float_count: u32,
    pub inline_or_replaced_count: u32,
    pub overlays_after_hoisted_boxes: Vec<OverlayAfterHoistedBoxes>,
    pub needs_resort: bool,
}

impl StackingContextEntries {
    pub(crate) fn negative_z_index_child_contexts(&self) -> &[NonzeroZIndexChildContext] {
        let first_positive = self
            .child_contexts_with_nonzero_z_index
            .partition_point(|entry| entry.z_index < 0);
        &self.child_contexts_with_nonzero_z_index[..first_positive]
    }

    pub(crate) fn positive_z_index_child_contexts(&self) -> &[NonzeroZIndexChildContext] {
        let first_positive = self
            .child_contexts_with_nonzero_z_index
            .partition_point(|entry| entry.z_index < 0);
        &self.child_contexts_with_nonzero_z_index[first_positive..]
    }
}

/// Each stacking context root's entry table, by row. It is published with the rows, so a write
/// copies a table, and its chunk, only while a published frame shares them.
pub(crate) type StackingContextEntryColumn = CowColumn<Option<Arc<StackingContextEntries>>, PAINTABLE_SLOTS_PER_CHUNK>;

/// A root's table, for writing. It copies the table, and its row's chunk, only if a published
/// frame shares them and the table changes.
struct TableMut<'a>(RowMut<'a, Option<Arc<StackingContextEntries>>, PAINTABLE_SLOTS_PER_CHUNK>);

impl Deref for TableMut<'_> {
    type Target = StackingContextEntries;

    fn deref(&self) -> &StackingContextEntries {
        self.0.as_deref().expect("a table row holds a table")
    }
}

impl DerefMut for TableMut<'_> {
    fn deref_mut(&mut self) -> &mut StackingContextEntries {
        Arc::make_mut(self.0.as_mut().expect("a table row holds a table"))
    }
}

fn table_mut(tables: &mut StackingContextEntryColumn, root: NodeSlotId) -> Option<TableMut<'_>> {
    let index = root.slot_index() as usize;
    tables.get(index)?.as_ref()?;
    tables.row_mut(index).map(TableMut)
}

/// Drops the table of the root in a row, if it has one.
pub(crate) fn drop_table(tables: &mut StackingContextEntryColumn, index: usize) {
    tables.set(index, None);
}

/// Where an entry goes in a sorted list, after those that `comes_before` it.
fn insertion_position<T>(entries: &[T], comes_before: impl Fn(&T) -> bool) -> usize {
    // OPTIMIZATION: The boxes of a subtree arrive in document order, so most entries go at the end.
    if entries.last().is_none_or(&comes_before) {
        entries.len()
    } else {
        entries.partition_point(comes_before)
    }
}

impl LayoutNodeArena {
    pub(crate) fn stacking_context_entries(&self, root: NodeSlotId) -> Option<&StackingContextEntries> {
        if !self.paintable_row_is_populated(root) {
            return None;
        }
        self.paintable_rows
            .stacking_context_entries
            .get(root.slot_index() as usize)
            .and_then(|table| table.as_deref())
    }

    pub(crate) fn ensure_stacking_context_entries_for_root(&mut self, root: NodeSlotId) {
        debug_assert!(self.paintable_row_is_populated(root));
        let tables = &mut self.paintable_rows.stacking_context_entries;
        let index = root.slot_index() as usize;
        if tables.get(index).is_some_and(Option::is_none) {
            tables
                .set(index, Some(Arc::default()))
                .expect("the row is in the column");
        }
    }

    pub(crate) fn drop_stacking_context_entries_of_root(&mut self, root: NodeSlotId) {
        if let Some(entries) = self.stacking_context_entries(root) {
            let scrollers: Vec<_> = entries
                .overlays_after_hoisted_boxes
                .iter()
                .map(|overlay| overlay.scroller)
                .collect();
            self.set_overlays_painted_after_hoisted_boxes(&scrollers, false);
        }
        drop_table(
            &mut self.paintable_rows.stacking_context_entries,
            root.slot_index() as usize,
        );
    }

    pub(crate) fn register_stacking_context_contribution(&mut self, slot: NodeSlotId, facts: &StackingContextFacts) {
        let enclosing = facts.enclosing_stacking_context;
        if !self.paintable_row_is_populated(enclosing) {
            return;
        }
        let Some(entries) = self.stacking_context_entries(enclosing) else {
            return;
        };
        // Find the box's place in order-modified document order before writing the table.
        let nonzero_z_index_insertion = facts.nonzero_z_index_child_contribution().map(|z_index| {
            let position = insertion_position(&entries.child_contexts_with_nonzero_z_index, |entry| {
                entry
                    .z_index
                    .cmp(&z_index)
                    .then_with(|| self.compare_order_modified_document_order(entry.slot, slot))
                    .is_lt()
            });
            (position, z_index)
        });
        let stack_level_zero_position =
            (nonzero_z_index_insertion.is_none() && facts.contributes_to_stack_level_zero()).then(|| {
                insertion_position(&entries.stack_level_zero_boxes, |entry| {
                    self.compare_order_modified_document_order(*entry, slot).is_lt()
                })
            });
        let Some(mut table) = table_mut(&mut self.paintable_rows.stacking_context_entries, enclosing) else {
            return;
        };
        let mut composition_changed = false;
        if let Some((position, z_index)) = nonzero_z_index_insertion {
            table
                .child_contexts_with_nonzero_z_index
                .insert(position, NonzeroZIndexChildContext { z_index, slot });
            composition_changed = true;
        } else if let Some(position) = stack_level_zero_position {
            table.stack_level_zero_boxes.insert(position, slot);
            composition_changed = true;
        }
        if facts.contributes_non_positioned_float() {
            composition_changed |= table.non_positioned_float_count == 0;
            table.non_positioned_float_count += 1;
        }
        if facts.contributes_inline_or_replaced() {
            composition_changed |= table.inline_or_replaced_count == 0;
            table.inline_or_replaced_count += 1;
        }
        drop(table);
        if composition_changed {
            self.note_stacking_context_composition_changed(enclosing);
        }
    }

    pub(crate) fn withdraw_stacking_context_contribution(&mut self, slot: NodeSlotId, facts: &StackingContextFacts) {
        let enclosing = facts.enclosing_stacking_context;
        if !self.paintable_row_is_populated(enclosing) {
            return;
        }
        let Some(mut table) = table_mut(&mut self.paintable_rows.stacking_context_entries, enclosing) else {
            return;
        };
        let mut composition_changed = false;
        if facts.nonzero_z_index_child_contribution().is_some() {
            if let Some(position) = table
                .child_contexts_with_nonzero_z_index
                .iter()
                .position(|entry| entry.slot == slot)
            {
                table.child_contexts_with_nonzero_z_index.remove(position);
                composition_changed = true;
            }
        } else if facts.contributes_to_stack_level_zero()
            && let Some(position) = table.stack_level_zero_boxes.iter().position(|entry| *entry == slot)
        {
            table.stack_level_zero_boxes.remove(position);
            composition_changed = true;
        }
        if facts.contributes_non_positioned_float() {
            composition_changed |= table.non_positioned_float_count == 1;
            table.non_positioned_float_count = table.non_positioned_float_count.saturating_sub(1);
        }
        if facts.contributes_inline_or_replaced() {
            composition_changed |= table.inline_or_replaced_count == 1;
            table.inline_or_replaced_count = table.inline_or_replaced_count.saturating_sub(1);
        }
        drop(table);
        if composition_changed {
            self.note_stacking_context_composition_changed(enclosing);
        }
    }

    fn flag_stacking_context_entries_for_resort(&mut self, root: NodeSlotId) {
        if !self.paintable_row_is_populated(root) {
            return;
        }
        self.note_stacking_context_composition_changed(root);
        let Some(mut table) = table_mut(&mut self.paintable_rows.stacking_context_entries, root) else {
            return;
        };
        if table.needs_resort {
            return;
        }
        table.needs_resort = true;
        self.paintable_rows.stacking_context_roots_flagged_for_resort.push(root);
    }

    pub(crate) fn apply_stacking_context_facts_delta(
        &mut self,
        slot: NodeSlotId,
        previous: Option<&StackingContextFacts>,
        next: &mut StackingContextFacts,
        was_reattached: bool,
    ) {
        if let Some(previous) = previous {
            if previous.order != next.order {
                self.note_paint_order_changed(slot);
                self.flag_stacking_context_entries_for_resort(previous.enclosing_stacking_context);
                self.flag_stacking_context_entries_for_resort(next.enclosing_stacking_context);
            }
            if previous.contribution_is_registered && previous.same_contributions_as(next) && !was_reattached {
                next.contribution_is_registered = true;
                return;
            }
            if previous.paints_inline_content_itself() != next.paints_inline_content_itself()
                && let Some(line_root) = self.inline_pieces_root(slot)
            {
                self.note_line_root_needs_fragment_ownership(line_root);
            }
            if previous.contribution_is_registered {
                self.withdraw_stacking_context_contribution(slot, previous);
            }
            if previous.establishes_stacking_context && !next.establishes_stacking_context {
                self.drop_stacking_context_entries_of_root(slot);
            }
        }
        if next.establishes_stacking_context {
            self.ensure_stacking_context_entries_for_root(slot);
        }
        self.register_stacking_context_contribution(slot, next);
        next.contribution_is_registered = true;
        if was_reattached {
            if let Some(previous) = previous {
                self.flag_stacking_context_entries_for_resort(previous.enclosing_stacking_context);
            }
            self.flag_stacking_context_entries_for_resort(next.enclosing_stacking_context);
        }
    }

    pub(crate) fn resort_stacking_context_entries_flagged_for_resort(&mut self) {
        let flagged_roots = std::mem::take(&mut self.paintable_rows.stacking_context_roots_flagged_for_resort);
        for root in flagged_roots {
            if !self.paintable_row_is_populated(root) {
                continue;
            }
            let Some(mut table) = table_mut(&mut self.paintable_rows.stacking_context_entries, root) else {
                continue;
            };
            table.needs_resort = false;
            // Comparing tree positions reads the arena while the table is not borrowed.
            let mut child_contexts_with_nonzero_z_index =
                std::mem::take(&mut table.child_contexts_with_nonzero_z_index);
            let mut stack_level_zero_boxes = std::mem::take(&mut table.stack_level_zero_boxes);
            drop(table);
            child_contexts_with_nonzero_z_index.sort_by(|left, right| {
                left.z_index
                    .cmp(&right.z_index)
                    .then_with(|| self.compare_order_modified_document_order(left.slot, right.slot))
            });
            stack_level_zero_boxes.sort_by(|&left, &right| self.compare_order_modified_document_order(left, right));
            let mut table = table_mut(&mut self.paintable_rows.stacking_context_entries, root)
                .expect("the root's table was there before its lists were sorted");
            table.child_contexts_with_nonzero_z_index = child_contexts_with_nonzero_z_index;
            table.stack_level_zero_boxes = stack_level_zero_boxes;
        }
        self.update_overlays_painted_after_hoisted_boxes();
    }

    /// Places again the scrollbars and resizers each changed stacking context paints after the boxes hoisted out of
    /// their scrollers. The context is planned again if any moved, and so is each scroller that went on or off its list.
    fn update_overlays_painted_after_hoisted_boxes(&mut self) {
        let mut contexts = std::mem::take(&mut self.paintable_rows.stacking_contexts_whose_overlays_may_move);
        contexts.sort_unstable_by_key(|&slot| slot_order(slot));
        contexts.dedup();
        // A scroller can leave one context's list for another's, so every list changes before any scroller is marked.
        let mut left = Vec::new();
        let mut joined = Vec::new();
        for context in contexts {
            if !self.paintable_row_is_populated(context) {
                continue;
            }
            let rows = self.paintable_rows();
            let Some(entries) = rows.stacking_context_entries(context) else {
                continue;
            };
            let overlays = paint_order_plan::overlays_after_hoisted_boxes(&rows, context, entries);
            let scrollers = |overlays: &[OverlayAfterHoistedBoxes]| -> FastSet<NodeSlotId> {
                overlays.iter().map(|overlay| overlay.scroller).collect()
            };
            let (listed, was_listed) = (scrollers(&overlays), scrollers(&entries.overlays_after_hoisted_boxes));
            left.extend(was_listed.difference(&listed));
            // A scroller whose row was populated anew since it was listed has lost its flag.
            joined.extend(listed.iter().filter(|&scroller| {
                !was_listed.contains(scroller)
                    || !rows
                        .paintable_data(*scroller)
                        .has_flag(PaintableFlag::OverlayPaintedAfterHoistedBoxes)
            }));
            if overlays == entries.overlays_after_hoisted_boxes {
                continue;
            }
            drop(rows);
            if let Some(mut table) = table_mut(&mut self.paintable_rows.stacking_context_entries, context) {
                table.overlays_after_hoisted_boxes = overlays;
            }
            self.note_paint_change(context, RowPaintChange::ORDER);
        }
        self.set_overlays_painted_after_hoisted_boxes(&left, false);
        self.set_overlays_painted_after_hoisted_boxes(&joined, true);
    }

    fn set_overlays_painted_after_hoisted_boxes(&mut self, scrollers: &[NodeSlotId], painted_after: bool) {
        for &scroller in scrollers {
            if !self.paintable_row_is_populated(scroller) {
                continue;
            }
            self.paintable_rows_mut()
                .paintable_data_mut(scroller)
                .set_flag(PaintableFlag::OverlayPaintedAfterHoistedBoxes, painted_after);
            self.note_paint_change(scroller, RowPaintChange::ORDER);
        }
    }

    pub(crate) fn rebuild_all_stacking_context_entries_from_records(&mut self, viewport: NodeSlotId) {
        let rows = self.paintable_row_count();
        let mut listed_scrollers = Vec::new();
        for index in 0..rows {
            if let Some(Some(entries)) = self.paintable_rows.stacking_context_entries.get(index) {
                listed_scrollers.extend(
                    entries
                        .overlays_after_hoisted_boxes
                        .iter()
                        .map(|overlay| overlay.scroller),
                );
            }
            drop_table(&mut self.paintable_rows.stacking_context_entries, index);
        }
        self.set_overlays_painted_after_hoisted_boxes(&listed_scrollers, false);
        self.paintable_rows.stacking_context_roots_flagged_for_resort.clear();
        let mut slots_in_paint_order: Vec<NodeSlotId> = Vec::new();
        paint_order::for_each_in_laid_out_subtree(&self.paintable_rows(), viewport, |slot| {
            slots_in_paint_order.push(slot);
        });
        for slot in slots_in_paint_order {
            let Some(record) = self.paintable_visual_context_record(slot) else {
                continue;
            };
            let facts = record.stacking_context;
            if facts.establishes_stacking_context {
                self.ensure_stacking_context_entries_for_root(slot);
                self.flag_stacking_context_entries_for_resort(slot);
            }
            if self.paintable_row_is_populated(facts.enclosing_stacking_context)
                && let Some(mut table) = table_mut(
                    &mut self.paintable_rows.stacking_context_entries,
                    facts.enclosing_stacking_context,
                )
            {
                if let Some(z_index) = facts.nonzero_z_index_child_contribution() {
                    table
                        .child_contexts_with_nonzero_z_index
                        .push(NonzeroZIndexChildContext { z_index, slot });
                } else if facts.contributes_to_stack_level_zero() {
                    table.stack_level_zero_boxes.push(slot);
                }
                if facts.contributes_non_positioned_float() {
                    table.non_positioned_float_count += 1;
                }
                if facts.contributes_inline_or_replaced() {
                    table.inline_or_replaced_count += 1;
                }
            }
            self.set_paintable_record_stacking_context_contribution_registered(slot);
        }
        self.resort_stacking_context_entries_flagged_for_resort();
    }

    pub(crate) fn withdraw_stacking_context_state_of_reset_row(
        &mut self,
        slot: NodeSlotId,
        facts: Option<StackingContextFacts>,
    ) {
        if let Some(facts) = facts
            && facts.contribution_is_registered
        {
            self.withdraw_stacking_context_contribution(slot, &facts);
        }
        self.drop_stacking_context_entries_of_root(slot);
    }

    /// Notes the subtrees attached with rows no layout pass has populated. The new parent lists each
    /// subtree from now on, and no row in any of them has paint to damage.
    pub(crate) fn note_new_layout_subtrees_attached(&mut self, roots: impl IntoIterator<Item = NodeSlotId>) {
        if self.paintable_row_count() == 0 {
            return;
        }
        let mut previous_parent = None;
        for root in roots {
            #[cfg(debug_assertions)]
            {
                let mut cursor = Some(root);
                while let Some(node) = cursor {
                    debug_assert!(!self.paintable_row_is_populated(node));
                    cursor = self.next_node_in_layout_subtree_in_pre_order(root, node);
                }
            }
            // Both the paint order owner and the owner of any line are found from the
            // parent for an unpainted row. Siblings change the same owners together.
            let parent = self.node_parent_if_live(root);
            if parent != previous_parent {
                self.note_enclosing_paint_order_change(root);
                previous_parent = parent;
            }
        }
    }

    pub(crate) fn note_layout_subtree_attached(&mut self, subtree_root: NodeSlotId) {
        if self.paintable_row_count() == 0 {
            return;
        }
        // The new parent lists the subtree from now on, and every row inside plans its own
        // descendants under the new ancestry.
        self.note_enclosing_paint_order_change(subtree_root);
        let mut cursor = Some(subtree_root);
        while let Some(node) = cursor {
            if self.paintable_row_is_populated(node) {
                self.note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::ReattachedInLayoutTree);
                self.note_paint_change(node, RowPaintChange::ORDER);
            }
            cursor = self.next_node_in_layout_subtree_in_pre_order(subtree_root, node);
        }
    }
}
