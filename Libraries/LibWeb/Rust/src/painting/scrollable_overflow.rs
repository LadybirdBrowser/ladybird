/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums::{flex_direction, flex_wrap, writing_mode};
use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::style_invalidation::hit_target_switched;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::visual_context::dirty::VisualContextBoxDirtyKind;

pub(crate) struct PhysicalOverflowDirections {
    pub(crate) horizontal_axis_is_positive: bool,
    pub(crate) vertical_axis_is_positive: bool,
}

impl Default for PhysicalOverflowDirections {
    fn default() -> Self {
        Self {
            horizontal_axis_is_positive: true,
            vertical_axis_is_positive: true,
        }
    }
}

struct AxisDirection {
    is_horizontal: bool,
    is_reverse: bool,
}

// https://drafts.csswg.org/cssom-view/#overflow-directions
pub(crate) fn physical_overflow_directions(
    layout_arena: &LayoutNodeArena,
    node: NodeSlotId,
) -> PhysicalOverflowDirections {
    layout_arena.node_style_if_live(node).map_or_else(
        PhysicalOverflowDirections::default,
        physical_overflow_directions_of_style,
    )
}

pub(crate) fn physical_overflow_directions_of_style(
    style: crate::css::computed_value_views::ComputedValuesView<'_>,
) -> PhysicalOverflowDirections {
    // A scrolling box of a viewport or element has two overflow directions, which are the block-end and inline-end
    // directions for that viewport or element.
    let mut inline_axis = AxisDirection {
        is_horizontal: style.writing_mode() == writing_mode::HORIZONTAL_TB,
        is_reverse: style.inline_axis_is_reverse(),
    };
    let mut block_axis = AxisDirection {
        is_horizontal: !inline_axis.is_horizontal,
        is_reverse: style.block_axis_is_reverse(),
    };

    let display = style.display();
    if display.is_flex_inside() {
        let container_flex_direction = style.effective_flex_direction();
        let is_row_layout = matches!(
            container_flex_direction,
            flex_direction::ROW | flex_direction::ROW_REVERSE
        );
        let (main_axis, cross_axis) = if is_row_layout {
            (&mut inline_axis, &mut block_axis)
        } else {
            (&mut block_axis, &mut inline_axis)
        };

        if matches!(
            container_flex_direction,
            flex_direction::ROW_REVERSE | flex_direction::COLUMN_REVERSE
        ) {
            main_axis.is_reverse = !main_axis.is_reverse;
        }

        // AD-HOC: A legacy webkit box ignores `flex-wrap`, matching other engines.
        if !display.is_webkit_box_inside() && style.flex_wrap() == flex_wrap::WRAP_REVERSE {
            cross_axis.is_reverse = !cross_axis.is_reverse;
        }
    }

    let (horizontal_axis, vertical_axis) = if inline_axis.is_horizontal {
        (inline_axis, block_axis)
    } else {
        (block_axis, inline_axis)
    };
    PhysicalOverflowDirections {
        horizontal_axis_is_positive: !horizontal_axis.is_reverse,
        vertical_axis_is_positive: !vertical_axis.is_reverse,
    }
}

#[derive(Clone, Default)]
pub(crate) struct ScrollableOverflowState {
    pub(crate) recalculation_requests: Vec<NodeSlotId>,
    pub(crate) scroll_offset_clamp_candidates: Vec<NodeSlotId>,
    pub(crate) geometry_changed: bool,
    pub(crate) needs_visual_context_update: bool,
}

impl ScrollableOverflowState {
    pub(crate) fn change_awaits_preparation(&self) -> bool {
        self.geometry_changed || self.needs_visual_context_update
    }
}

impl LayoutNodeArena {
    pub(crate) fn note_scrollable_overflow_change(
        &mut self,
        node: NodeSlotId,
        had_scrollable_overflow: bool,
        has_scrollable_overflow: bool,
        other_paint_changes: RowPaintChange,
    ) {
        self.note_paint_change(node, RowPaintChange::EVERYTHING_IT_PAINTS | other_paint_changes);
        self.update_viewport_background_and_scroll_state(node, had_scrollable_overflow, has_scrollable_overflow);
    }

    /// The caller has already invalidated the paint of the box itself.
    pub(crate) fn update_viewport_background_and_scroll_state(
        &mut self,
        node: NodeSlotId,
        had_scrollable_overflow: bool,
        has_scrollable_overflow: bool,
    ) {
        // The root background covers the viewport united with the overflow of the viewport box.
        if self.node_kind_if_live(node) == Some(NodeKind::Viewport)
            && let Some(source) = self.paint_state().root_background_source
        {
            self.note_paint_change(source.root_layout_node, RowPaintChange::DRAWING);
            if self
                .paintable_visual_context_node_handles(source.root_layout_node)
                .is_some_and(|handles| !handles.backgrounds.is_empty())
            {
                self.scrollable_overflow.needs_visual_context_update = true;
                self.note_visual_context_box_dirty(
                    source.root_layout_node,
                    VisualContextBoxDirtyKind::RecommittedInPlace,
                );
            }
        }
        if had_scrollable_overflow != has_scrollable_overflow {
            self.scrollable_overflow.needs_visual_context_update = true;
            self.paintable_rows_mut()
                .note_paint_change_in_paint_subtree(node, RowPaintChange::SCROLL_METADATA);
            self.note_visual_context_box_dirty(node, VisualContextBoxDirtyKind::ScrollableOverflowFlipped);
        }
    }

    pub(crate) fn note_scroll_offset_may_leave_range(&mut self, node: NodeSlotId) {
        if box_holds_scroll_state(self, node) {
            self.scrollable_overflow.scroll_offset_clamp_candidates.push(node);
        }
    }

    pub(crate) fn scrollable_overflow_is_settled(&self) -> bool {
        self.scrollable_overflow.recalculation_requests.is_empty()
    }

    pub(crate) fn settle_scrollable_overflow(&mut self) {
        self.recalculate_requested_fragment_overflow();
    }
}

/// Whether a box is a scroll container, or a box whose element or pseudo-element stores a scroll offset that new
/// overflow may have to clamp. The arena sets `NodeFlag::HasScrollOffset` whenever the offset a box holds changes and
/// whenever a box becomes an element's or pseudo-element's box, so the answer is one style query and one flag read.
fn box_holds_scroll_state(arena: &LayoutNodeArena, slot: NodeSlotId) -> bool {
    crate::painting::style_queries::is_scroll_container(arena, slot)
        || arena.node_flags_if_live(slot) & NodeFlag::HasScrollOffset as u32 != 0
}

/// Settles the requested overflow recalculation. Answers the scroll offsets new overflow moved out of range, each
/// clamped into it, for the document to store.
#[must_use = "the document stores the clamped scroll offsets"]
pub(crate) fn update_scrollable_overflow(arena: &mut LayoutNodeArena) -> Vec<(NodeSlotId, CssPixelPoint)> {
    arena.settle_scrollable_overflow();
    let mut clamped = Vec::new();
    let candidates = std::mem::take(&mut arena.scrollable_overflow.scroll_offset_clamp_candidates);
    let mut met = crate::fast_hash::FastSet::default();
    for slot in candidates {
        if !met.insert(slot) || !arena.slot_is_live(slot) || !arena.paintable_row_is_populated(slot) {
            continue;
        }
        // https://drafts.csswg.org/css-contain-2/#skips-its-contents
        // NB: A box that skips its contents has none to scroll over, but keeps its scroll offset for when it shows them
        //     again, as other engines do.
        if arena.data(slot).skips_contents() {
            continue;
        }
        let offset = arena.row_scroll_offset(slot);
        if offset == CssPixelPoint::default() {
            continue;
        }
        let Some((minimum, maximum)) =
            crate::painting::chrome_geometry::scroll_offset_bounds(&arena.paintable_rows(), slot)
        else {
            continue;
        };
        let offset_in_range = CssPixelPoint::new(
            offset.x.clamp(minimum.x, maximum.x),
            offset.y.clamp(minimum.y, maximum.y),
        );
        if offset_in_range != offset {
            clamped.push((slot, offset_in_range));
        }
    }
    clamped
}

fn overflow_directions_are_positive(style: crate::css::computed_value_views::ComputedValuesView<'_>) -> (bool, bool) {
    let directions = physical_overflow_directions_of_style(style);
    (
        directions.horizontal_axis_is_positive,
        directions.vertical_axis_is_positive,
    )
}

fn same_transforms(
    old: &crate::css::computed_value_types::TransformValues,
    new: &crate::css::computed_value_types::TransformValues,
) -> bool {
    std::ptr::eq(old, new)
        || (old.transformations == new.transformations
            && old.translate == new.translate
            && old.rotate == new.rotate
            && old.scale == new.scale
            && old.transform_box == new.transform_box
            && old.transform_origin_x == new.transform_origin_x
            && old.transform_origin_y == new.transform_origin_y
            && old.transform_origin_z == new.transform_origin_z
            && old.has_offset_path == new.has_offset_path
            && old.offset_path == new.offset_path
            && old.offset_distance == new.offset_distance
            && old.offset_position == new.offset_position
            && old.offset_anchor == new.offset_anchor
            && old.offset_rotate == new.offset_rotate)
}

impl LayoutNodeArena {
    /// Compare the styles while the previous record is still pinned, as for layout inputs.
    pub(crate) fn invalidate_overflow_after_style_change(
        &mut self,
        slot: NodeSlotId,
        previous: Option<crate::layout::node_data::LayoutStyleRef>,
    ) {
        if !self.paintable_row_is_populated(slot) {
            return;
        }
        self.request_ink_overflow_recalculation(slot);
        self.request_inline_ink_overflow_recalculation(slot);
        // A style decides whether a box can be hit, its corners, its writing mode and its stroke.
        self.note_hit_test_items_changed();
        let (Some(previous), Some(style)) = (previous, self.node_style_if_live(slot)) else {
            return;
        };
        // SAFETY: The caller keeps the previous style pinned through this comparison.
        let previous = unsafe { previous.view() };
        let kind = self.node_kind_if_live(slot).unwrap_or(NodeKind::Unset);
        let switched = hit_target_switched(previous, style, kind);
        let transform_changed = !same_transforms(previous.transform(), style.transform());
        let overflow_changed = previous.overflow_x() != style.overflow_x()
            || previous.overflow_y() != style.overflow_y()
            || overflow_directions_are_positive(previous) != overflow_directions_are_positive(style);
        if previous.visibility() != style.visibility() || previous.empty_cells() != style.empty_cells() {
            self.note_backgrounds_behind_cell_changed(slot);
        }
        if switched {
            self.paint_state_mut().hover_may_be_stale = true;
        }
        if transform_changed {
            self.request_containing_block_ink_overflow_recalculation(slot);
        }
        if !transform_changed && !overflow_changed {
            return;
        }
        if node_facts::kind_is_svg_box(kind) {
            // SVG consumes transforms during layout, unlike CSS box overflow measurement.
            if transform_changed {
                self.set_needs_layout_update(slot, true);
            }
            return;
        }
        // NB: No cached layout of the box or its ancestors may hold the overflow the style change made stale.
        self.invalidate_fragments_of_self_and_ancestors_for_change_that_sizes_no_box(slot);
        if overflow_changed {
            self.request_fragment_overflow_recalculation(slot);
        }
        self.request_fragment_overflow_recalculation_of_containing_block(slot);
    }
}
