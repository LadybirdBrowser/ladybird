/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The producers of a frame: each records one kind of output for one row under the contexts it
//! needs, starting and ending at a closed group boundary with no ambient state, so the run of
//! producers a chunk holds can be drawn by a later frame as it is. The recorder implements the
//! assembly host with them.

use super::assemble::{AssemblyEvent, AssemblyHost, ItemCut, ProducerOutcome, ScopeAction, ScopePlan};
use super::order_tree::{ProducerKind, RecordedChunk, RowPlacement};
use super::trace::{Action, Observer, Operation};
use super::window::InkBound;
use super::{PaintPhase, PaintRecorder};
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::node_data::{DomPaintFact, NodeSlotId};
use crate::painting::display_list::commands::ContextRef;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paint_order_plan::{
    PaintOrderInputs, PaintOrderItem, PaintProducer, PaintScope, PaintScopePlan, PlanLeavesOut,
};
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintSource};
use crate::painting::record::change_ticks::RowChanges;
use crate::painting::record::paint::background_resolution::{
    root_clip_path_clips_root_background, root_paint_covers_canvas,
};
use crate::painting::record::paint::table_backgrounds;
use crate::painting::record::svg_resources::MaskLayerSet;
use crate::painting::space::Space;
use crate::painting::{node_painting, paintable_geometry, style_queries};
use libgfx_rust::Color;
use smallvec::SmallVec;
use std::sync::Arc;

/// The height in CSS pixels of a row of the grid the plans of walked scopes are cut along. A child scope taller
/// than a row is walked on its own, and a run ends where the next item starts in another row, so a run records about
/// a row of the document.
const GRID_ROW_HEIGHT_IN_CSS_PIXELS: i64 = 512;

fn is_in_or_contains(source: &PaintSource<'_>, subtree: NodeSlotId, node: NodeSlotId) -> bool {
    source.is_inclusive_ancestor_of(subtree, node) || source.is_inclusive_ancestor_of(node, subtree)
}

struct LeavesOutAllButSubtree<'a, 'b> {
    source: &'a PaintSource<'b>,
    subtree: NodeSlotId,
}

impl PlanLeavesOut for LeavesOutAllButSubtree<'_, '_> {
    fn leaves_out_child_scope(&mut self, child: PaintScope, _: PaintOrderInputs) -> bool {
        !is_in_or_contains(self.source, self.subtree, child.owner)
    }

    fn leaves_out_line(&mut self, _: NodeSlotId, _: u32) -> bool {
        false
    }
}

fn draw_phase(kind: ProducerKind) -> Option<PaintPhase> {
    match kind {
        ProducerKind::DrawBackground => Some(PaintPhase::Background),
        ProducerKind::DrawBorder => Some(PaintPhase::Border),
        ProducerKind::DrawTableCollapsedBorder => Some(PaintPhase::TableCollapsedBorder),
        ProducerKind::DrawForeground => Some(PaintPhase::Foreground),
        ProducerKind::DrawOutline => Some(PaintPhase::Outline),
        ProducerKind::DrawOverlay => Some(PaintPhase::Overlay),
        _ => None,
    }
}

fn draw_kind(phase: PaintPhase) -> ProducerKind {
    match phase {
        PaintPhase::Background => ProducerKind::DrawBackground,
        PaintPhase::Border => ProducerKind::DrawBorder,
        PaintPhase::TableCollapsedBorder => ProducerKind::DrawTableCollapsedBorder,
        PaintPhase::Foreground => ProducerKind::DrawForeground,
        PaintPhase::Outline => ProducerKind::DrawOutline,
        PaintPhase::Overlay => ProducerKind::DrawOverlay,
    }
}

impl<O: Observer> PaintRecorder<'_, O> {
    pub(crate) fn record_canvas(&mut self) -> Color {
        let mut root_group_color = Color::TRANSPARENT;
        self.trace_paint(Operation::Named(None, "canvas"), |this| {
            let inputs = this.inputs;
            let canvas_color = this
                .recorder
                .resolve_color(inputs.uncaptured.canvas_color, ForceDarkRole::Background);
            if let Some(rect) = inputs.canvas_fill_rect {
                this.recorder
                    .fill_rect(rect, inputs.uncaptured.canvas_color, ForceDarkRole::Background);
                root_group_color = canvas_color;
            }
            // .. in the case of embedded documents typically rendered over a transparent canvas
            // (such as provided via an HTML iframe element), if the used color scheme of the element
            // and the used color scheme of the embedded document’s root element do not match,
            // then the UA must use an opaque canvas of the Canvas color appropriate to the
            // embedded document’s used color scheme instead of a transparent canvas.
            if inputs.opaque_canvas {
                this.recorder.fill_rect(
                    inputs.bitmap_rect(),
                    inputs.uncaptured.canvas_color,
                    ForceDarkRole::Background,
                );
                root_group_color = canvas_color;
            }
            let root = inputs.uncaptured.root_background_source.root_layout_node;
            // The captured image of the document element shows the background of the canvas.
            if !inputs.captures_document_element
                && style_queries::is_document_element(this.source, root)
                && this
                    .source
                    .node_has_dom_paint_fact(root, DomPaintFact::CapturedInAViewTransition)
            {
                return;
            }
            if root_clip_path_clips_root_background(this.source, root) {
                return;
            }
            // The root element paints its background over the canvas as well, wherever its own paint covers the canvas.
            // So there, fill with it only when it's opaque, since painting it twice changes nothing: A translucent one
            // would otherwise be applied twice.
            if inputs.uncaptured.background_color.alpha() == 255 || !root_paint_covers_canvas(this.source, root) {
                this.recorder.fill_rect(
                    inputs.bitmap_rect(),
                    inputs.uncaptured.background_color,
                    ForceDarkRole::Background,
                );
            }
            root_group_color = root_group_color.blend(
                this.recorder
                    .resolve_color(inputs.uncaptured.background_color, ForceDarkRole::Background),
            );
        });
        root_group_color
    }

    // The transparent fill that triggers a content-generating SVG filter, and the mask
    // contents of a stacking context, recorded before its content.
    fn record_scope_preamble(&mut self, owner: NodeSlotId) {
        let context = self.own_context(owner);
        self.recorder.set_accumulated_visual_context(context);
        if let Some(svg_filter_bounds) = self
            .source
            .committed_side_data(owner)
            .svg_filter_bounds
            .as_deref()
            .copied()
        {
            let device_rect = self
                .converter
                .enclosing_device_rect(CssPixelRect::from(svg_filter_bounds));
            self.recorder.fill_rect_transparent(device_rect);
        }
        self.declare_mask_contents(owner, MaskLayerSet::CssAndSvg);
        self.recorder.set_accumulated_visual_context(ContextRef::default());
    }

    fn record_scroll_metadata(&mut self, owner: NodeSlotId) {
        let context = self.own_context(owner);
        self.recorder.set_accumulated_visual_context(context);
        self.record_async_scrolling_metadata(owner);
        self.recorder.set_accumulated_visual_context(ContextRef::default());
    }

    fn record_box_commands(&mut self, owner: NodeSlotId, phase: PaintPhase) {
        let facts = self.base_paint_facts(owner);
        // Scrolling repaints without stamping any row, so output that depends on the scroll
        // offset records every frame.
        if facts.has_fixed_background
            || (facts.has_scroll_offset_dependent_background && phase == PaintPhase::Background)
        {
            self.mark_live_producer();
        }
        let context = self.context_for_phase(owner, phase);
        self.recorder.set_accumulated_visual_context(context);
        self.paint(owner, phase);
        self.recorder.set_accumulated_visual_context(ContextRef::default());
    }

    fn record_svg_box_foreground(&mut self, owner: NodeSlotId) {
        self.paint_svg_box_impl(owner);
        self.recorder.set_accumulated_visual_context(ContextRef::default());
    }

    fn producer_is_skipped(&mut self, owner: NodeSlotId, kind: ProducerKind) -> bool {
        draw_phase(kind).is_some_and(|phase| self.base_paint_facts(owner).paint_phase_mask & phase.bit() == 0)
            || (kind == ProducerKind::ScrollMetadata && !self.may_record_async_scrolling_metadata(owner))
            || (kind != ProducerKind::Svg
                && !self.is_recording_svg_resource_content()
                && self.inputs.isolated_subtree.is_some()
                && self.leaves_out_own_painting_of(self.node_painted_by(owner, kind)))
    }

    /// Whether the recording leaves the stacking context or SVG box `owner` out as one captured in a view transition, which the page
    /// does, and so does the captured image of an element around it: It has a captured image of its own.
    /// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
    pub(super) fn leaves_out_captured_scope(&self, owner: NodeSlotId) -> bool {
        use crate::painting::hit_test::walk::{is_captured_in_a_view_transition, is_view_transition_layer};
        if self.inputs.captures_document_element {
            return is_view_transition_layer(self.source, owner)
                || !style_queries::is_document_element(self.source, owner)
                    && self
                        .source
                        .node_has_dom_paint_fact(owner, DomPaintFact::CapturedInAViewTransition);
        }
        is_captured_in_a_view_transition(self.source, owner)
            && self
                .inputs
                .isolated_subtree
                .is_none_or(|subtree| !self.source.is_inclusive_ancestor_of(owner, subtree))
    }

    fn node_painted_by(&self, owner: NodeSlotId, kind: ProducerKind) -> NodeSlotId {
        let (ProducerKind::InlinePiece(index) | ProducerKind::TextFragment(index)) = kind else {
            return owner;
        };
        let root = if crate::painting::node_painting::has_lines(self.source, owner) {
            owner
        } else {
            self.data(owner).containing_block
        };
        let side = self.source.committed_side_data(root);
        let Some(content) = side.inline_content.as_ref() else {
            return owner;
        };
        let node = match kind {
            ProducerKind::InlinePiece(_) => content.inline_box_pieces.get(index as usize).map(|piece| piece.node),
            _ => content
                .fragments
                .get(index as usize)
                .map(|fragment| fragment.layout_node),
        };
        node.unwrap_or(owner)
    }

    pub(crate) fn leaves_out_own_painting_of(&self, node: NodeSlotId) -> bool {
        self.inputs
            .isolated_subtree
            .is_some_and(|subtree| !self.source.is_inclusive_ancestor_of(subtree, node))
    }

    pub(crate) fn paints_any_of(&self, node: NodeSlotId) -> bool {
        self.inputs
            .isolated_subtree
            .is_none_or(|subtree| is_in_or_contains(self.source, subtree, node))
    }

    /// The commands of a box phase inside a resource walk, which records into the referencing
    /// producer rather than into an entry of its own.
    pub(crate) fn record_box_phase_inside_resource(&mut self, owner: NodeSlotId, phase: PaintPhase) {
        debug_assert!(self.is_recording_svg_resource_content());
        let kind = draw_kind(phase);
        if self.producer_is_skipped(owner, kind) {
            self.observer
                .observe(|log| log.leaf(Operation::Producer(owner, kind), Action::Skip, true));
            return;
        }
        let context = self.context_for_phase(owner, phase);
        self.recorder.set_accumulated_visual_context(context);
        self.trace_paint(Operation::Producer(owner, kind), |this| this.paint(owner, phase));
    }
}

impl<O: Observer> AssemblyHost for PaintRecorder<'_, O> {
    fn plan_scope(&mut self, scope: PaintScope) -> ScopePlan {
        let plan = match self.inputs.isolated_subtree {
            Some(subtree) => PaintScopePlan::build_leaving_out(
                self.source,
                scope,
                self.inputs.should_paint_overlay,
                &mut LeavesOutAllButSubtree {
                    source: self.source,
                    subtree,
                },
            ),
            None => PaintScopePlan::build(self.source, scope, self.inputs.should_paint_overlay),
        };
        let active = !plan.establishes_stacking_context
            || crate::painting::hit_test::walk::stacking_context_paints(self.source, scope.owner)
                && !self.leaves_out_captured_scope(scope.owner);
        ScopePlan {
            active,
            items: if active { plan.items } else { SmallVec::new() },
        }
    }

    fn record_producer(&mut self, owner: NodeSlotId, kind: ProducerKind) -> ProducerOutcome {
        debug_assert!(
            self.recorder.is_producer_boundary(),
            "a producer starts at a closed group boundary without ambient state"
        );
        if self.producer_is_skipped(owner, kind) {
            self.observer
                .observe(|log| log.leaf(Operation::Producer(owner, kind), Action::Skip, true));
            return ProducerOutcome::default();
        }
        self.live_producer = false;
        self.producer_reads_window_focus.set(false);
        self.producer_reads_accumulated_scale.set(false);
        self.recorder
            .begin_record_origin(owner, super::trace::producer_name(kind));
        let start = self.recorder.byte_size();
        let blocking_wheel_event_regions_before = self.blocking_wheel_event_region_count;
        self.observer
            .observe(|log| log.begin(Operation::Producer(owner, kind), Action::Record));
        match kind {
            ProducerKind::ScopePreamble => self.record_scope_preamble(owner),
            ProducerKind::ScrollMetadata => self.record_scroll_metadata(owner),
            ProducerKind::Svg => self.record_svg_box_foreground(owner),
            ProducerKind::FirstLineBackground => {
                let context = self.context_for_phase(owner, PaintPhase::Foreground);
                self.recorder.set_accumulated_visual_context(context);
                super::paint::background::paint_first_line_background(self, owner);
                self.recorder.set_accumulated_visual_context(ContextRef::default());
            }
            ProducerKind::InlinePiece(index) | ProducerKind::TextFragment(index) => {
                let root = if crate::painting::node_painting::has_lines(self.source, owner) {
                    owner
                } else {
                    self.data(owner).containing_block
                };
                if matches!(kind, ProducerKind::InlinePiece(_)) {
                    super::paint::inline_box::paint_piece(self, root, index);
                } else {
                    let context = self.context_for_phase(owner, PaintPhase::Foreground);
                    self.recorder.set_accumulated_visual_context(context);
                    super::paint::text::paint_fragments(self, root, &[index]);
                    self.recorder.set_accumulated_visual_context(ContextRef::default());
                }
            }
            _ => {
                if let Some(phase) = draw_phase(kind) {
                    self.record_box_commands(owner, phase);
                }
            }
        }
        let end = self.recorder.byte_size();
        self.recorder.end_record_origin();
        if self.ink_bounds_audit.enabled {
            self.verify_producer_ink(owner, kind, start..end);
            self.verify_producer_against_open_scopes(owner, kind, start..end);
        }
        self.observer.observe(|log| log.end(end == start));
        debug_assert!(
            self.recorder.is_producer_boundary(),
            "a producer ends at a closed group boundary without ambient state"
        );
        ProducerOutcome {
            live: self.live_producer,
            reads_window_focus: self.producer_reads_window_focus.get(),
            reads_accumulated_scale: self.producer_reads_accumulated_scale.get(),
            blocking_wheel_event_regions: self.blocking_wheel_event_region_count - blocking_wheel_event_regions_before,
        }
    }

    fn take_run_chunk(&mut self) -> Option<Arc<RecordedChunk>> {
        let chunk = self.recorder.take_chunk();
        let record_notes = self.recorder.take_record_notes();
        let draws_vector_image_placeholders = std::mem::take(&mut self.run_draws_vector_image_placeholders);
        if chunk.records.is_empty() {
            return None;
        }
        debug_assert!(
            self.inputs.records_without_visual_contexts
                || !crate::painting::display_list::summary::records_blend_with_content_painted_before_them(
                    &chunk.records
                ),
            "a page reads the backdrop of another layer through an effect node"
        );
        let chunk = RecordedChunk::new(chunk, draws_vector_image_placeholders);
        if let Some(record_notes) = record_notes {
            self.record_notes_of_chunks.push((Arc::clone(&chunk), record_notes));
        }
        Some(chunk)
    }

    fn verifies_kept_plans(&self) -> bool {
        super::traversal::reused_output_is_verified()
    }

    fn changes_of_row(&mut self, row: NodeSlotId) -> RowChanges {
        let Some(published) = &self.source_recording else {
            return RowChanges::NONE;
        };
        let changes_of = |row| {
            self.source
                .paint_change_stamps(row)
                .changes_since(published.recorded_as_of)
        };
        let mut changes = changes_of(row);
        // Table parts paint their backgrounds in cells. A column finds its cells through the table.
        if let Some(table) = table_backgrounds::table_of_column(self.source, row) {
            let changes_of_table = changes_of(table);
            changes.inputs |= changes_of_table.order || changes_of_table.cells;
        } else if changes.cells && table_backgrounds::paints_background_in_cells(self.display(row)) {
            changes.inputs = true;
        }
        changes
    }

    fn placement_of_row(&mut self, row: NodeSlotId) -> RowPlacement {
        use crate::painting::paintable_data::PaintableFlag;
        use std::hash::Hasher;
        // A fragmented inline is placed by the pieces its line root holds, and the offset of its own fragment is
        // the one layout left there last.
        let placed_with = if node_painting::is_fragmented_inline(self.source, row) {
            self.source.inline_pieces_root(row).unwrap_or(row)
        } else {
            row
        };
        let space = self.space_inside(placed_with);
        let mut later_fragments = 0;
        if self
            .source
            .paintable_data(placed_with)
            .has_flag(PaintableFlag::HasLaterBoxFragments)
        {
            let mut digest = crate::fast_hash::fast_hasher();
            for fragment in paintable_geometry::page_border_box_rects_of_fragments(self.source, placed_with)
                .iter()
                .skip(1)
            {
                let fragment = fragment.in_space(space);
                for coordinate in [fragment.x, fragment.y, fragment.width, fragment.height] {
                    digest.write_i32(coordinate.raw_value());
                }
            }
            later_fragments = digest.finish();
        }
        RowPlacement {
            origin: self.content_box_rect(placed_with).location(),
            later_fragments,
        }
    }

    fn cut_at(&mut self, scope: PaintScope, item: PaintOrderItem) -> ItemCut {
        let rows = self.source;
        let space = Space::of_descendants(rows, scope.owner);
        let grid_row_height = CssPixels::from_integer(if self.inputs.records_in_finest_runs {
            1
        } else {
            GRID_ROW_HEIGHT_IN_CSS_PIXELS
        });
        let grid_row_at = |block_start: CssPixels| {
            Some(i64::from(block_start.raw_value()).div_euclid(i64::from(grid_row_height.raw_value())) as i32)
        };
        let line_root = || {
            if node_painting::has_lines(rows, scope.owner) {
                scope.owner
            } else {
                rows.paintable_data(scope.owner).containing_block
            }
        };
        match item {
            PaintOrderItem::Scope(child) => {
                // The pieces of an inline box are spread over its line root's lines: it stays with what is next
                // to it in the plan.
                if node_painting::is_fragmented_inline(rows, child.owner) {
                    return ItemCut::InRun { grid_row: None };
                }
                if crate::painting::style_queries::is_scroll_container(rows, child.owner) {
                    return ItemCut::Walked;
                }
                match rows.page_ink_overflow_rect(child.owner).map(|ink| ink.in_space(space)) {
                    Some(ink) if ink.height <= grid_row_height => ItemCut::InRun {
                        grid_row: grid_row_at(ink.y),
                    },
                    _ => ItemCut::Walked,
                }
            }
            PaintOrderItem::Producer(PaintProducer::TextFragment(index)) => {
                let side = rows.committed_side_data(line_root());
                let fragment = &side.fragments()[index as usize];
                ItemCut::InRun {
                    grid_row: grid_row_at(
                        crate::painting::text_fragment::page_rect(rows, fragment)
                            .in_space(space)
                            .y,
                    ),
                }
            }
            PaintOrderItem::Producer(PaintProducer::InlinePiece(index)) => {
                let root = line_root();
                let positions = self.line_root_positions(root);
                let side = rows.committed_side_data(root);
                let piece = &side.inline_box_pieces()[index as usize];
                let line = positions
                    .of_line(side.lines(), piece.line_index as usize)
                    .in_space(space);
                ItemCut::InRun {
                    grid_row: grid_row_at(piece.border_box_rect.y + line.y),
                }
            }
            PaintOrderItem::Producer(_) => ItemCut::InRun { grid_row: None },
        }
    }

    // A child scope is bounded by its owner's ink overflow, in the space its own box is painted in, unless a transform
    // below that box moves some of it, and the text fragments and inline box pieces of a line root by what each draws.
    // The other producers of the scope's owner are not bounded unless they paint nothing: the owner of a walked scope
    // is in the window when the scope is, and its own producers mostly cover it.
    fn bound_of_item(&mut self, scope: PaintScope, item: PaintOrderItem) -> Option<InkBound> {
        use crate::painting::ink_overflow::{ScopeInkBound, inline_piece_ink, scope_ink_bound, text_fragment_ink_rect};
        let line_root = |rows: &PaintSource<'_>| {
            if node_painting::has_lines(rows, scope.owner) {
                scope.owner
            } else {
                rows.paintable_data(scope.owner).containing_block
            }
        };
        let (rect, spatial) = match item {
            PaintOrderItem::Scope(child) => {
                let ScopeInkBound::Rect(bound) = scope_ink_bound(self.source, child) else {
                    return None;
                };
                // The bound says where a transform below the child's own box has put what it moves, and nothing records
                // again when the transform puts it elsewhere.
                if self
                    .source
                    .stored_ink_overflow(child.owner)
                    .holds_what_a_transform_moves
                {
                    return None;
                }
                (
                    bound.in_space(self.space_inside(child.owner)),
                    self.own_context(child.owner).spatial,
                )
            }
            PaintOrderItem::Producer(PaintProducer::TextFragment(index)) => {
                let root = line_root(self.source);
                let rect = text_fragment_ink_rect(self.source, self.paint_state, root, index, self.space_inside(root));
                if rect.is_empty() {
                    return None;
                }
                (
                    rect,
                    self.context_for_phase(scope.owner, PaintPhase::Foreground).spatial,
                )
            }
            PaintOrderItem::Producer(PaintProducer::InlinePiece(index)) => {
                let root = line_root(self.source);
                let positions = self.line_root_positions(root);
                let ink = inline_piece_ink(self.source, root, &positions, index, self.space_inside(root));
                if ink.unbounded {
                    return None;
                }
                let piece_node = self.source.committed_side_data(root).inline_box_pieces()[index as usize].node;
                (
                    ink.rect,
                    self.context_for_phase(piece_node, PaintPhase::Background).spatial,
                )
            }
            PaintOrderItem::Producer(producer) => {
                let paints_nothing = crate::painting::record::assemble::producer_kinds(producer)
                    .all(|kind| self.producer_is_skipped(scope.owner, kind));
                return paints_nothing.then(InkBound::nothing);
            }
        };
        let slack = super::ink_bounds::COMPARISON_SLACK_IN_DEVICE_PIXELS;
        Some(InkBound::in_space(
            spatial,
            self.converter
                .enclosing_device_rect(rect)
                .inflated_edges(slack, slack, slack, slack)
                .to_float(),
        ))
    }

    fn is_outside_window(&mut self, bound: &InkBound) -> bool {
        self.window_spaces
            .as_ref()
            .is_some_and(|spaces| spaces.is_outside(bound))
    }

    fn is_wholly_inside_window(&mut self, bound: &InkBound) -> bool {
        self.window_spaces
            .as_ref()
            .is_some_and(|spaces| spaces.is_wholly_inside(bound))
    }

    // Any box whose overflow is not visible, though not every one of them clips: saying so of a box that does not
    // only has its scopes ask what bounds their segments.
    fn cuts_off_what_it_holds(&mut self, owner: NodeSlotId) -> bool {
        use crate::css::css_enums::overflow;
        self.source
            .node_style_if_live(owner)
            .is_some_and(|style| style.overflow_x() != overflow::VISIBLE || style.overflow_y() != overflow::VISIBLE)
            || crate::painting::style_queries::is_svg_document_element(self.source, owner)
    }

    // SVG content is recorded by its root.
    fn producer_reads_descendants(&mut self, owner: NodeSlotId, kind: ProducerKind) -> bool {
        match kind {
            ProducerKind::Svg => true,
            ProducerKind::ScopePreamble => self.paints_svg_mask_or_clip_resource_subtree(owner),
            ProducerKind::FirstLineBackground | ProducerKind::InlinePiece(_) | ProducerKind::TextFragment(_) => true,
            _ => false,
        }
    }

    fn observe(&mut self, event: AssemblyEvent) {
        if self.ink_bounds_audit.enabled {
            self.audit_scope_event(event);
        }
        if !O::ENABLED {
            return;
        }
        self.observer.observe(|log| match event {
            AssemblyEvent::ScopeBegin(scope, action) => log.begin(
                Operation::Scope(scope),
                match action {
                    ScopeAction::Assembled => Action::Assemble,
                    ScopeAction::Replanned => Action::Replan,
                    ScopeAction::Recorded => Action::Record,
                    ScopeAction::Inactive => Action::Skip,
                },
            ),
            AssemblyEvent::ScopeEnd(_) => log.end(false),
            AssemblyEvent::ScopeCopied(scope) => log.leaf(Operation::Scope(scope), Action::Copy, false),
            AssemblyEvent::ProducerCopied(owner, kind) => {
                log.leaf(Operation::Producer(owner, kind), Action::Copy, false);
            }
            AssemblyEvent::ScopeLeftOut(scope) => log.leaf(Operation::Scope(scope), Action::LeaveOut, false),
            AssemblyEvent::ProducerLeftOut(owner, kind) => {
                log.leaf(Operation::Producer(owner, kind), Action::LeaveOut, false);
            }
        });
    }
}
