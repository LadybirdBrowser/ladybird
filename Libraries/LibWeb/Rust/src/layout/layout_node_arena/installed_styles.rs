/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style records the render side installs in the boxes of their elements itself, as the host's install of each
//! row would, ahead of the host that installs the records on the elements.

use super::{ArenaStylePin, LayoutNodeArena, LayoutStyleRef, NodeKind, NodeSlotId, StyleGroupChange};
use crate::css::style::bridge::{
    FfiStyleDelta, FfiStyleInvalidationField, LayoutTreeRebuildRoot, MainEffects, element_adjustment_fact,
};
use crate::css::style::bridge::{REBUILD_LEVEL, RELAYOUT_LEVEL, REPAINT_LEVEL};
use crate::css::style::hover_lane::hover_row_generated_for;
use crate::css::style::pipeline::install::RecentStylePins;
use crate::css::style::pipeline::main_effects::InstalledElementEffects;
use crate::css::style::tree::StyleNodeID;
use crate::layout::node_data::NodeFlag;
use crate::layout::tree_mutation::HostCalls;
use crate::layout::tree_update_marks::{FfiLayoutTreeUpdateMark, layout_tree_update_reuse_reason};
use smallvec::SmallVec;
use std::cell::Cell;

/// A box the render side styled with a style record, which the host adopts without publishing it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StyledBox {
    slot: NodeSlotId,
    style_record: u64,
}

/// An element whose rows the render side installed in all the boxes they style, with the record it installed for the
/// element itself: the host marks no relayout and no repaint for its install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StyledElement {
    pub(crate) node: StyleNodeID,
    pub(crate) style_record: u64,
}

/// What the render side installed of a style update's style rows: the elements, by element, and the boxes, by
/// box, with the records it pinned for the host, those the boxes moved from and those they moved to, which the host
/// reads until it ends the transaction.
#[derive(Default)]
pub(crate) struct StyledRows {
    pub(crate) elements: Vec<StyledElement>,
    boxes: Vec<StyledBox>,
    next_box: Cell<usize>,
    pub(crate) pinned_records: Vec<u64>,
}

impl StyledRows {
    pub(crate) fn record_for_box(&self, slot: NodeSlotId) -> Option<u64> {
        // The host adopts records in tree order, which often matches the order of the slots.
        let boxes = &self.boxes;
        let mut index = self.next_box.get();
        if boxes.get(index).is_none_or(|styled| styled.slot != slot) {
            index = boxes
                .binary_search_by_key(&slot.slot_index(), |styled| styled.slot.slot_index())
                .ok()?;
            if boxes[index].slot != slot {
                return None;
            }
        }
        self.next_box.set(index + 1);
        Some(boxes[index].style_record)
    }
}

#[derive(Default)]
struct RowInstallation {
    styled: StyledRows,
    recent_pins: RecentStylePins,
    propagates_to_viewport: bool,
}

/// What installing one row asks of the render side.
enum RowInstall {
    /// The row moves no box: its element keeps its record.
    Nothing,
    /// The row moves the record of the box `slot`.
    Box(NodeSlotId),
}

impl LayoutNodeArena {
    /// The box `row`, a style row, moves, where the render side installs it as the host would, or none where only
    /// the host installs it. The render side installs a record in a box that takes style moves (see
    /// [`Self::box_takes_style_moves`]) and shows the record the row moves from: a table box, and one that shows a
    /// style of the arena's, or an animation sample, is styled in a way of its own.
    fn style_row_install(&self, row: &FfiStyleDelta, node: StyleNodeID, generated_for: u8) -> Option<RowInstall> {
        if row.composed_by_the_host {
            return None;
        }
        if row.old_style_record == row.new_style_record && generated_for == 0 {
            return Some(RowInstall::Nothing);
        }
        if row.old_style_record == 0 || row.new_style_record == 0 {
            return None;
        }
        if row.record_damage & FfiStyleInvalidationField::LevelMask as u32 >= REBUILD_LEVEL {
            return None;
        }
        let slot = match generated_for {
            0 => self.bound_row(node),
            generated_for => self.bound_pseudo_element_row(node, generated_for),
        };
        if slot.is_invalid() {
            return None;
        }
        let parent = self.data(slot).parent.get();
        let takes_moves = self.box_takes_style_moves(slot)
            && (parent.is_invalid() || self.data(parent).kind.get() != NodeKind::TableWrapper);
        let shows_old_record = self.style_records[slot.slot_index() as usize] == row.old_style_record
            && !matches!(
                self.style_record_pins[slot.slot_index() as usize],
                ArenaStylePin::Derived | ArenaStylePin::Sampled
            );
        (takes_moves && shows_old_record).then_some(RowInstall::Box(slot))
    }

    /// Whether `install_published_style_in_kept_box` would leave the box `slot` of `element` with the style record it
    /// already holds.
    pub(crate) fn kept_box_holds_published_style(&self, element: StyleNodeID, slot: NodeSlotId) -> bool {
        let Some((record, _)) = self.element_box_style_record(Some(element)) else {
            return false;
        };
        let index = slot.slot_index() as usize;
        self.style_records[index] == record
            || matches!(
                self.style_record_pins[index],
                ArenaStylePin::Derived | ArenaStylePin::Sampled
            )
    }

    /// Installs the record the element `element` published in its box `slot`, which the layout tree build keeps while it
    /// plans the box's child list or pseudo-elements again, as the build stamps the record of a box it builds. A style
    /// change that asks the build for the element's pseudo-elements leaves the record of the element's own box to it.
    /// Answers whether the box took another record. A box whose style the arena derived, or that shows an animation
    /// sample, keeps its record.
    pub(crate) fn install_published_style_in_kept_box(
        &mut self,
        host_calls: HostCalls<'_>,
        element: StyleNodeID,
        slot: NodeSlotId,
    ) -> bool {
        // NB: The build plans the box's child list again for the style the element published.
        self.take_layout_children_were_built_for(slot);
        let Some((record, _)) = self.element_box_style_record(Some(element)) else {
            return false;
        };
        let index = slot.slot_index() as usize;
        if self.style_records[index] == record
            || matches!(
                self.style_record_pins[index],
                ArenaStylePin::Derived | ArenaStylePin::Sampled
            )
        {
            return false;
        }
        self.stamp_published_style(slot, record);
        self.take_layout_children_were_built_for(slot);
        self.publish_new_size_container_geometry(slot);
        self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(slot);
        self.reinherit_anonymous_descendants(host_calls, slot);
        self.set_needs_layout_update(slot, true);
        if crate::painting::paint_read::GeometryRead::paintable_row_is_populated(self, slot) {
            self.note_visual_context_box_dirty(
                slot,
                crate::painting::visual_context::dirty::VisualContextBoxDirtyKind::StyleStructuralChange,
            );
        }
        crate::layout::tree_update_marks::repaint(self, slot, true);
        // NB: The layout node keeps the style it was built for where the element's display asks for another kind of box
        //     (see `layout_box_can_show_style`), and turns down each later style until it hears that the box changed.
        let attach_resources = self.owe_style_image_resources_once(slot);
        self.notify_shell_of_style_change(host_calls, slot, attach_resources);
        true
    }

    /// Installs `record`, whose payloads `payloads` holds, in the other rows built for the DOM node of `bound_row`,
    /// where the host installed it in place of `previous_record`: The content of an SVG resource is built under every
    /// element that references it, but the host installs a record only in the row it holds.
    pub(crate) fn install_host_style_in_rows_sharing_dom_node_with(
        &mut self,
        host_calls: crate::layout::tree_mutation::HostCalls<'_>,
        bound_row: NodeSlotId,
        previous_record: u64,
        record: u64,
        payloads: Option<crate::layout::node_data::LayoutStyleRef>,
    ) {
        if previous_record == record {
            return;
        }
        let rows: SmallVec<[NodeSlotId; 4]> = self.rows_sharing_dom_node_with(bound_row).skip(1).collect();
        for row in rows {
            let index = row.slot_index() as usize;
            if self.style_records[index] == record
                || matches!(
                    self.style_record_pins[index],
                    ArenaStylePin::Derived | ArenaStylePin::Sampled
                )
            {
                continue;
            }
            let keeps_layout_inputs = self.style_move_keeps_layout_inputs(row, self.data(row).style.get(), payloads);
            self.stamp_published_style(row, record);
            self.notify_shell_of_style_change(host_calls, row, false);
            if !keeps_layout_inputs {
                self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(row);
                self.set_needs_layout_update(row, true);
            }
            if crate::painting::paint_read::GeometryRead::paintable_row_is_populated(self, row) {
                self.note_visual_context_box_dirty(
                    row,
                    crate::painting::visual_context::dirty::VisualContextBoxDirtyKind::StyleStructuralChange,
                );
            }
            crate::layout::tree_update_marks::repaint(self, row, true);
        }
    }

    /// Install each element and its pseudo-elements together, or leave the whole group to the host.
    /// The effects follow element order but omit unchanged elements. Consume them in that order
    /// so we can clear rebuilds handled here and flag boxes that still need host work.
    pub(crate) fn install_styles(
        &mut self,
        host_calls: HostCalls<'_>,
        rows: &[FfiStyleDelta],
        effects: &mut [InstalledElementEffects],
    ) -> StyledRows {
        let mut installation = RowInstallation::default();
        let mut effects = effects.iter_mut().peekable();
        for group in FfiStyleDelta::element_groups(rows) {
            let first = &group[0];
            let Some(node) = StyleNodeID::from_raw(first.style_node) else {
                continue;
            };
            let mut effect = effects.next_if(|row| row.node() == node);
            // The build reaches new descendants from the first element with
            // a parent box. Neither this element nor its parent has a box to replace.
            if let Some(row) = effect.as_deref_mut()
                && let Some(parent) = StyleNodeID::from_raw(row.first_style_parent)
                && self.bound_row(node).is_invalid()
                && self.bound_row(parent).is_invalid()
            {
                debug_assert!(row.effects.intersects(MainEffects::REBUILD));
                row.effects = row.effects.without(MainEffects::REBUILD);
                continue;
            }
            // Look at the box before installing its new style. The preceding
            // elements can only have restyled their own anonymous boxes.
            if let Some(row) = effect.as_deref_mut()
                && row.moves_from_a_record()
            {
                let slot = self.bound_row(node);
                if !slot.is_invalid() && self.box_is_styled_by_host(slot) {
                    row.effects |= MainEffects::HOST_BOX_FACTS;
                }
            }
            let installed =
                self.install_element_styles(host_calls, node, group, effect.as_deref_mut(), &mut installation);
            if installed {
                installation.styled.elements.push(StyledElement {
                    node,
                    style_record: first.new_style_record,
                });
            }
            let Some(row) = effect else {
                continue;
            };
            if !row.moves_from_a_record() || !installed {
                row.effects |= MainEffects::HOST_BOX_FACTS;
            }
        }
        assert!(
            effects.next().is_none(),
            "expected each effect to match an element in installation order"
        );
        if installation.propagates_to_viewport {
            let viewport = self.bound_viewport_row();
            if !viewport.is_invalid() {
                crate::layout::viewport_propagation::propagate_root_styles_to_viewport(
                    host_calls,
                    self,
                    viewport,
                    &crate::layout::viewport_propagation::viewport_propagation_facts(self),
                );
            }
        }
        let mut styled = installation.styled;
        styled.elements.sort_unstable_by_key(|element| element.node);
        styled.boxes.sort_unstable_by_key(|styled| styled.slot.slot_index());
        styled
    }

    /// Whether the render side installed every row of this element or
    /// marked the rebuild that will install them when building its boxes.
    fn install_element_styles(
        &mut self,
        host_calls: HostCalls<'_>,
        node: StyleNodeID,
        group: &[FfiStyleDelta],
        effect: Option<&mut InstalledElementEffects>,
        installation: &mut RowInstallation,
    ) -> bool {
        let RowInstallation {
            styled,
            recent_pins,
            propagates_to_viewport,
        } = installation;
        if let Some(row) = effect {
            if row
                .effects
                .intersects(MainEffects::ANIMATED | MainEffects::DISPLAY_NONE_FLIP)
            {
                return false;
            }
            if row.effects.intersects(MainEffects::REBUILD) {
                if !self.mark_layout_tree_rebuild(node, row.rebuild_root) {
                    return false;
                }
                row.effects = row.effects.without(MainEffects::REBUILD);
                return true;
            }
        }
        let mut install = |arena: &mut Self, row: &FfiStyleDelta, generated_for: u8, target, repaint| {
            let RowInstall::Box(slot) = target else {
                return;
            };
            arena.install_style_row(host_calls, row, node, slot, repaint);
            for record in [row.old_style_record, row.new_style_record] {
                recent_pins.pin(record, &mut styled.pinned_records, |record| {
                    arena.with_style_engine(|engine| engine.pin_layout_style_record(record));
                });
            }
            *propagates_to_viewport |= generated_for == 0
                && arena.data(slot).flags.get() & (NodeFlag::IsDocumentElement as u32 | NodeFlag::IsBody as u32) != 0;
            styled.boxes.push(StyledBox {
                slot,
                style_record: row.new_style_record,
            });
        };

        // OPTIMIZATION: Only stage the installs when we have to validate pseudo-elements
        //               before changing the element's box.
        if let [row] = group {
            debug_assert_eq!(row.pseudo_kind, u8::MAX);
            let Some(target) = self.style_row_install(row, node, 0) else {
                return false;
            };
            install(self, row, 0, target, group_repaint(group));
            return true;
        }
        let installs: Option<SmallVec<[_; 1]>> = group
            .iter()
            .map(|row| {
                let generated_for = hover_row_generated_for(row)?;
                Some((row, generated_for, self.style_row_install(row, node, generated_for)?))
            })
            .collect();
        let Some(installs) = installs else {
            return false;
        };
        let repaint = group_repaint(group);
        for (row, generated_for, target) in installs {
            install(self, row, generated_for, target, repaint);
        }
        true
    }

    /// Marks the layout tree rebuild from `root` a record move of `node` asks for, as the host marks it for a style
    /// change, where the element has a box that is not placed in the top layer, nor the viewport's, and none of the
    /// elements it marks is an SVG element or a child of one, which lends its resources to the elements that reference
    /// it. Answers whether it marked it; the host marks the others.
    fn mark_layout_tree_rebuild(&mut self, node: StyleNodeID, root: LayoutTreeRebuildRoot) -> bool {
        let row = self.bound_row(node);
        if row.is_invalid()
            || self.element_adjustment_facts(Some(node)) & element_adjustment_fact::RENDERED_IN_TOP_LAYER != 0
            || self.data(row).flags.get() & (NodeFlag::IsDocumentElement as u32 | NodeFlag::IsBody as u32) != 0
        {
            return false;
        }
        // The box of an element is placed in the top layer, or is the viewport's child, where the anonymous boxes
        // around it are.
        let mut placed = row;
        loop {
            let parent = self.data(placed).parent.get();
            if parent.is_invalid() || self.data(parent).kind.get() == NodeKind::Viewport {
                return false;
            }
            if self.data(parent).flags.get() & NodeFlag::Anonymous as u32 == 0 {
                break;
            }
            placed = parent;
        }
        let parent_or_shadow_host =
            |element: StyleNodeID| self.with_style_store(|engine| engine.parent_element_or_host(element));
        // NB: A box built again is an entry of its layout parent's child list, which the build plans again around it.
        let (target, reuse_reason) = match root {
            LayoutTreeRebuildRoot::PSEUDO_ELEMENTS => (node, layout_tree_update_reuse_reason::PSEUDO_ELEMENT_CHANGE),
            LayoutTreeRebuildRoot::SELF
            | LayoutTreeRebuildRoot::SELF_UNLESS_DOCUMENT_ELEMENT_OR_BODY
            | LayoutTreeRebuildRoot::PARENT => (node, layout_tree_update_reuse_reason::RESTYLE),
            _ => return false,
        };
        // A display: contents element has its parent built again with it.
        let mut marked: SmallVec<[StyleNodeID; 2]> = SmallVec::new();
        let mut current = Some(target);
        while let Some(element) = current {
            marked.push(element);
            let displays_contents = self.with_style_store(|engine| {
                engine
                    .element_published_box_facts(element)
                    .is_some_and(|facts| facts.display.is_contents())
            });
            current = if displays_contents {
                parent_or_shadow_host(element)
            } else {
                None
            };
        }
        let is_svg = |element: StyleNodeID| {
            self.element_adjustment_facts(Some(element)) & element_adjustment_fact::IS_SVG_ELEMENT != 0
        };
        if marked.iter().any(|&element| {
            is_svg(element)
                || self
                    .with_style_store(|engine| engine.dom_parent(element))
                    .is_some_and(is_svg)
        }) {
            return false;
        }
        // NB: The texts of a `display: contents` element render in its parent's box, which is built again for them.
        for (index, element) in marked.into_iter().enumerate() {
            let reuse_reason = if index != 0 && reuse_reason == layout_tree_update_reuse_reason::RESTYLE {
                0
            } else {
                reuse_reason
            };
            self.mark_layout_tree_update(Some(element), FfiLayoutTreeUpdateMark::style_change(reuse_reason));
        }
        true
    }

    /// Whether `slot`'s box, which may be the implicit anchor of a box, became visible or invisible.
    /// https://drafts.csswg.org/css-anchor-position-1/#valdef-position-visibility-anchor-visible
    // NB: A box whose default anchor box is invisible is hidden as it is laid out. Style invalidation lays out again
    //     the anchors with an anchor-name that become visible or invisible, but cannot tell the implicit ones.
    pub(crate) fn implicit_anchor_changed_visibility(
        &self,
        slot: NodeSlotId,
        previous: Option<LayoutStyleRef>,
        new: Option<LayoutStyleRef>,
    ) -> bool {
        let (Some(previous), Some(new)) = (previous, new) else {
            return false;
        };
        if previous == new || !self.node_is_anchor_candidate(slot, self.data(slot)) {
            return false;
        }
        let visible = crate::css::css_enums::visibility::VISIBLE;
        // SAFETY: A row's style is that of the record pinned for it, and the new record is live until the style update
        //         finishes installing it.
        let (previous, new) = unsafe { (previous.view(), new.view()) };
        (previous.visibility() == visible) != (new.visibility() == visible)
    }

    /// Installs the record `row` moves to in `slot`, the box of `node` or of its pseudo-element it styles, and repaints
    /// the box as `repaint` says.
    fn install_style_row(
        &mut self,
        host_calls: HostCalls<'_>,
        row: &FfiStyleDelta,
        node: StyleNodeID,
        slot: NodeSlotId,
        repaint: Repaint,
    ) {
        let previous_payloads = self.data(slot).style.get();
        let payloads = self.with_style_engine(|engine| {
            engine
                .style_record_payloads(row.new_style_record)
                .map(LayoutStyleRef::of_groups)
        });
        let needs_relayout = (row.record_damage & FfiStyleInvalidationField::LevelMask as u32) >= RELAYOUT_LEVEL
            || self.implicit_anchor_changed_visibility(slot, previous_payloads, payloads);
        // OPTIMIZATION: A box may pass on new custom properties without using them itself. Keep its overflow,
        //               hit testing and rendered text, but refresh flags that depend on its ancestors.
        if row.record_damage == FfiStyleInvalidationField::EngineComputed as u32
            && let (Some(previous), Some(new)) = (previous_payloads, payloads)
            // SAFETY: Both records are live until the style update finishes installing them.
            && unsafe { previous.view().shares_all_groups_with(new.view()) }
        {
            self.replace_node_style(slot, row.new_style_record, payloads, StyleGroupChange::Unchanged);
            self.refresh_containing_block_and_ancestor_flags(
                slot,
                self.node_flags(slot) & NodeFlag::HasPreserve3dTransformStyle as u32 != 0,
            );
            self.publish_new_size_container_geometry(slot);
        } else if needs_relayout {
            // OPTIMIZATION: Marking the box for relayout below invalidates fragments and intrinsic
            //               sizes up the ancestor chain. Only position fallbacks need checking here.
            self.forget_last_successful_position_option_after_fallback_sensitive_change(
                slot,
                previous_payloads,
                payloads,
            );
            self.install_style_record(slot, row.new_style_record, payloads, None);
        } else {
            self.install_style_record(slot, row.new_style_record, payloads, Some(previous_payloads));
        }
        self.set_node_flag(slot, NodeFlag::HasAnimatedOpacityOrTransform, false);
        self.reinherit_anonymous_descendants(HostCalls(host_calls.0), slot);
        if needs_relayout {
            self.mark_row_for_relayout_after_style_change(node, slot);
        }
        self.note_style_visual_context_moves(slot, row.record_damage);
        if row.record_damage & FfiStyleInvalidationField::RepaintTextDecorations as u32 != 0
            && crate::painting::paint_read::GeometryRead::paintable_row_is_populated(self, slot)
        {
            self.push_propagated_text_decoration_damage(slot);
        }
        match repaint {
            Repaint::None => {}
            Repaint::Draw => crate::layout::tree_update_marks::repaint(self, slot, false),
            Repaint::DrawAndHitTest => crate::layout::tree_update_marks::repaint(self, slot, true),
        }
    }
}

/// How the render side repaints the boxes of an element whose rows it installs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repaint {
    None,
    Draw,
    DrawAndHitTest,
}

/// How the moves of `group`, an element's row and those of its pseudo-elements, repaint the boxes they style. As the
/// host's install of the rows, it reads their damages as one: a move that only updates the values of the element's
/// visual contexts, as an opacity or transform change under `will-change` does, patches the visual context node and
/// repaints no box.
fn group_repaint(group: &[FfiStyleDelta]) -> Repaint {
    use crate::css::style::pipeline::main_effects::record_damage_hit_tests_again;
    if !group
        .iter()
        .any(|row| row.record_damage & FfiStyleInvalidationField::LevelMask as u32 >= REPAINT_LEVEL)
    {
        return Repaint::None;
    }
    if group.iter().any(|row| record_damage_hit_tests_again(row.record_damage)) {
        Repaint::DrawAndHitTest
    } else {
        Repaint::Draw
    }
}

#[cfg(test)]
mod tests {
    use super::{NodeSlotId, Repaint, StyledBox, StyledRows, group_repaint};
    use crate::css::style::bridge::{FfiStyleDelta, FfiStyleInvalidationField};

    #[test]
    fn styled_box_lookups_check_the_slot_generation_in_any_order() {
        let first = NodeSlotId::new(1, 1);
        let last = NodeSlotId::new(5, 2);
        let stale = NodeSlotId::new(5, 1);
        let styled = |slot, style_record| StyledBox { slot, style_record };
        let rows = StyledRows {
            boxes: vec![styled(first, 10), styled(last, 20)],
            ..Default::default()
        };
        assert_eq!(rows.record_for_box(first), Some(10));
        assert_eq!(rows.record_for_box(stale), None);
        assert_eq!(rows.record_for_box(last), Some(20));
        assert_eq!(rows.record_for_box(stale), None);
        assert_eq!(rows.record_for_box(NodeSlotId::new(3, 1)), None);
        assert_eq!(rows.record_for_box(first), Some(10));
    }

    fn row(pseudo_kind: u8, record_damage: u32) -> FfiStyleDelta {
        FfiStyleDelta {
            style_node: 1,
            old_style_record: 1,
            new_style_record: 2,
            pseudo_kind,
            explicitly_inherited_groups: 0,
            record_damage: record_damage | FfiStyleInvalidationField::EngineComputed as u32,
            owes_an_animation_plan: false,
            owes_a_transition_step: false,
            composed_by_the_host: false,
        }
    }

    #[test]
    fn only_moves_that_repaint_repaint_the_boxes_of_their_element() {
        let repaint = 1;
        let relayout = 2;
        let visual_contexts = |level: u32| level << FfiStyleInvalidationField::VisualContextShift as u32;
        let element = u8::MAX;
        let before = 0;
        assert_eq!(group_repaint(&[row(element, 0)]), Repaint::None);
        // An opacity or transform change under will-change only updates the values of the element's visual contexts.
        assert_eq!(group_repaint(&[row(element, visual_contexts(1))]), Repaint::None);
        assert_eq!(group_repaint(&[row(element, repaint)]), Repaint::Draw);
        assert_eq!(
            group_repaint(&[row(element, repaint | visual_contexts(2))]),
            Repaint::DrawAndHitTest
        );
        assert_eq!(group_repaint(&[row(element, relayout)]), Repaint::DrawAndHitTest);
        // The damages of an element's moves and those of its pseudo-elements repaint all of their boxes.
        assert_eq!(
            group_repaint(&[row(element, visual_contexts(1)), row(before, repaint)]),
            Repaint::Draw
        );
        assert_eq!(
            group_repaint(&[
                row(element, repaint),
                row(before, FfiStyleInvalidationField::AffectsHitTesting as u32)
            ]),
            Repaint::DrawAndHitTest
        );
    }
}
