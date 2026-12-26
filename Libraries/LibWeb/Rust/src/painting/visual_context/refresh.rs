/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::scroll_state::{NO_SCROLL_STATE_SLOT, ScrollState, ScrollStateSlot};
use super::{SpatialData, SpatialNodeIndex, StickyData, UniqueNodeId, VisualContextTree};
use crate::css::computed_value_types::ComputedLengthPercentageOrAuto;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::layout::geometry::{Frame, Side};
use crate::layout::node_data::NodeSlotId;
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_data::FfiPixelBox;
use crate::painting::paintable_geometry;
use crate::painting::paintable_rows::PaintableRowsRead;
use crate::painting::space::Space;
use crate::painting::style_queries;
use libgfx_rust::{FloatPoint, FloatRect, FloatSize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolvedStickyInsets {
    pub top: Option<CssPixels>,
    pub right: Option<CssPixels>,
    pub bottom: Option<CssPixels>,
    pub left: Option<CssPixels>,
}

// https://drafts.csswg.org/css-position/#stickypos-insets
// The sticky view rectangle comes from the nearest scroll container, even one without scrollable overflow.
pub(crate) fn nearest_scroll_container_along_containing_blocks(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
) -> Option<NodeSlotId> {
    let mut block = layout_arena.paintable_data(slot).containing_block;
    while !block.is_invalid() {
        if !layout_arena.paintable_row_is_populated(block) {
            return None;
        }
        if style_queries::is_scroll_container(layout_arena, block) {
            return Some(block);
        }
        if style_queries::is_fixed_position(layout_arena, block) {
            return None;
        }
        block = layout_arena.paintable_data(block).containing_block;
    }
    None
}

// https://drafts.csswg.org/css-position/#insets
pub(crate) fn resolve_sticky_insets_in_css_pixels(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    scrollport_size: CssPixelSize,
    border_box_size: CssPixelSize,
) -> ResolvedStickyInsets {
    let Some(style) = layout_arena.node_style_if_live(slot) else {
        return ResolvedStickyInsets::default();
    };
    // https://drafts.csswg.org/css-anchor-position-1/#anchor-valid
    // An anchor() function in the inset of a box that is not absolutely positioned resolves to its fallback value. One
    // without a fallback value makes the declaration invalid at computed-value time, which makes the inset auto.
    let resolve_side = |side: &ComputedLengthPercentageOrAuto,
                        bare_anchor: &crate::css::computed_value_types::ComputedStyleValueHandle,
                        scrollport_extent: CssPixels| {
        if !bare_anchor.pointer.is_null() {
            return crate::layout::style_values::resolve_calc_with_unresolvable_anchor_functions_if_valid(
                bare_anchor.pointer.cast(),
                scrollport_extent,
            )
            .map(CssPixels::truncated_value_for);
        }
        (!side.is_auto()).then(|| side.to_px(scrollport_extent))
    };
    let surround = style.surround();
    let inset = &surround.inset;
    let mut insets = [
        resolve_side(&inset.top, &surround.top_anchor_inset_wrapper, scrollport_size.height),
        resolve_side(
            &inset.right,
            &surround.right_anchor_inset_wrapper,
            scrollport_size.width,
        ),
        resolve_side(
            &inset.bottom,
            &surround.bottom_anchor_inset_wrapper,
            scrollport_size.height,
        ),
        resolve_side(&inset.left, &surround.left_anchor_inset_wrapper, scrollport_size.width),
    ];
    // https://drafts.csswg.org/css-position-3/#sticky-pos
    // If this results in a sticky view rectangle size in any axis less than the size of the border box of the sticky
    // box in that axis, then the effective end-edge inset in the affected axis is reduced (possibly becoming negative)
    // to bring the sticky view rectangle’s size up to the size of the border box in that axis (where end is
    // interpreted relative to the writing mode of the containing block).
    let containing_block = layout_arena.paintable_data(slot).containing_block;
    let containing_style = layout_arena.node_style_if_live(containing_block);
    let frame = containing_style.map_or(Frame::PHYSICAL, |style| Frame::of(style.writing_mode()));
    let inline_end = if containing_style.is_some_and(|style| style.direction() == crate::css::css_enums::direction::RTL)
    {
        Side::Left
    } else {
        Side::Right
    };
    for end in [frame.physical_side(inline_end), frame.physical_side(Side::Bottom)] {
        let (first, second, extent, border_extent) = match end {
            Side::Top | Side::Bottom => (Side::Top, Side::Bottom, scrollport_size.height, border_box_size.height),
            Side::Left | Side::Right => (Side::Left, Side::Right, scrollport_size.width, border_box_size.width),
        };
        // AD-HOC: Preserve a lone specified inset when its opposite side is auto. Although the rule above treats auto
        //         as zero, reducing that inset would detach an oversized box from the edge the page specified.
        let (Some(first_inset), Some(second_inset)) = (insets[first as usize], insets[second as usize]) else {
            continue;
        };
        let view_extent = extent - first_inset - second_inset;
        if let Some(inset) = insets[end as usize].as_mut() {
            *inset -= (border_extent - view_extent).max(CssPixels::default());
        }
    }
    ResolvedStickyInsets {
        top: insets[Side::Top as usize],
        right: insets[Side::Right as usize],
        bottom: insets[Side::Bottom as usize],
        left: insets[Side::Left as usize],
    }
}

// NB: The computed margins, with auto as zero. The used margins of a block include the space its width leaves free.
fn computed_margins_in_css_pixels(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    percentage_basis: CssPixels,
) -> FfiPixelBox {
    let Some(style) = layout_arena.node_style_if_live(slot) else {
        return FfiPixelBox::default();
    };
    let resolve = |side: &ComputedLengthPercentageOrAuto| {
        if side.is_auto() {
            CssPixels::from_raw(0)
        } else {
            side.to_px(percentage_basis)
        }
    };
    let margin = &style.surround().margin;
    FfiPixelBox {
        top: resolve(&margin.top),
        right: resolve(&margin.right),
        bottom: resolve(&margin.bottom),
        left: resolve(&margin.left),
    }
}

fn deflated(rect: CssPixelRect, edges: FfiPixelBox) -> CssPixelRect {
    let zero = CssPixels::from_raw(0);
    CssPixelRect::new(
        rect.x + edges.left,
        rect.y + edges.top,
        (rect.width - edges.left - edges.right).max(zero),
        (rect.height - edges.top - edges.bottom).max(zero),
    )
}

fn is_containing_block_descendant_of(
    layout_arena: &impl PaintableRowsRead,
    slot: NodeSlotId,
    ancestor: NodeSlotId,
) -> bool {
    let mut block = layout_arena.paintable_data(slot).containing_block;
    while !block.is_invalid() && layout_arena.paintable_row_is_populated(block) {
        if block == ancestor {
            return true;
        }
        block = layout_arena.paintable_data(block).containing_block;
    }
    false
}

// A sticky ancestor only moves the containing block when it holds it in the box tree. A table cell's containing block is
// the table, so a sticky row group around the cell moves the cell but not the region the cell may move within. A sticky
// inline does hold an inline-block inside it, even though the inline is not on the containing block chain.
fn nearest_sticky_holding_containing_block(
    layout_arena: &impl PaintableRowsRead,
    scroll_state: &ScrollState,
    sticky_slot: ScrollStateSlot,
    containing_block: NodeSlotId,
) -> Option<SpatialNodeIndex> {
    let mut slot = scroll_state.state_at_slot(sticky_slot).parent_slot;
    while slot != NO_SCROLL_STATE_SLOT {
        let state = scroll_state.state_at_slot(slot);
        if !state.is_sticky {
            return None;
        }
        let mut node = Some(containing_block);
        while let Some(current) = node {
            if current == state.paintable {
                return Some(scroll_state.node_index_for_slot(slot));
            }
            node = layout_arena.node_parent_if_live(current);
        }
        slot = state.parent_slot;
    }
    None
}

/// The containing block that the sticky box in `slot` moves within, past any anonymous flow wrappers, and the region it
/// moves in, on the page, where the scroll container it sticks to is `scroller`. None while the row of that
/// containing block has been replaced by a subtree relayout.
pub(crate) fn sticky_containing_block_region(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    scroller: NodeSlotId,
) -> Option<(NodeSlotId, CssPixelRect)> {
    let mut containing_block = layout_arena.paintable_data(slot).containing_block;
    // https://drafts.csswg.org/css2/#anonymous-block-level
    // Anonymous flow wrappers group inline content, but their bounds don't constrain sticky movement.
    while style_queries::is_anonymous(layout_arena, containing_block)
        && style_queries::display(layout_arena, containing_block).is_flow_inside()
        && !layout_arena.node_is_generated_for_pseudo_element(containing_block)
    {
        containing_block = layout_arena.paintable_data(containing_block).containing_block;
        if !layout_arena.paintable_row_is_populated(containing_block) {
            return None;
        }
    }
    // NB: The box moves within the content box of its containing block, less its own margins. For the scroll
    //     container itself, that is its scrollable overflow rectangle less its padding. This matches other engines.
    let containing_block_content_box = if containing_block == scroller {
        let overflow_rect = paintable_geometry::page_scrollable_overflow_rect(layout_arena, containing_block)
            .unwrap_or_else(|| paintable_geometry::page_padding_box_rect(layout_arena, containing_block));
        let padding = paintable_geometry::committed_padding(layout_arena, containing_block);
        deflated(overflow_rect.on_page(), padding)
    } else {
        paintable_geometry::page_rect(layout_arena, containing_block).on_page()
    };
    let containing_block_width = paintable_geometry::page_rect(layout_arena, containing_block).width();
    Some((
        containing_block,
        deflated(
            containing_block_content_box,
            computed_margins_in_css_pixels(layout_arena, slot, containing_block_width),
        ),
    ))
}

// The geometry stays zero while either row has been replaced by a subtree relayout: the pending
// tree rebuild recreates the node before anything reads it.
pub(crate) fn compute_sticky_data(
    layout_arena: &impl PaintableRowsRead,
    scroll_state: &ScrollState,
    sticky_slot: ScrollStateSlot,
    tree_inputs: &FfiVisualContextTreeInputs,
) -> StickyData {
    let device_pixels_per_css_pixel = tree_inputs.device_pixels_per_css_pixel;
    let sticky_state = scroll_state.state_at_slot(sticky_slot);
    let scroller_slot = scroll_state.nearest_scrolling_ancestor_slot(sticky_slot);
    let parent_sticky = (sticky_state.parent_slot != NO_SCROLL_STATE_SLOT
        && scroll_state.state_at_slot(sticky_state.parent_slot).is_sticky)
        .then(|| scroll_state.node_index_for_slot(sticky_state.parent_slot));
    let paintable: NodeSlotId = sticky_state.paintable;
    let mut data = StickyData::unconstrained(
        scroll_state.node_index_for_slot(scroller_slot),
        parent_sticky,
        sticky_slot,
        paintable,
    );
    if scroller_slot == NO_SCROLL_STATE_SLOT {
        return data;
    }
    let mut scroller = scroll_state.state_at_slot(scroller_slot).paintable;
    if !layout_arena.paintable_row_is_populated(paintable) || !layout_arena.paintable_row_is_populated(scroller) {
        return data;
    }
    data.box_node_id = UniqueNodeId(layout_arena.unique_node_ids().id(paintable));
    data.box_pseudo_element_type = layout_arena.node_generated_for(paintable).saturating_sub(1);

    // NB: Only scroll containers with scrollable overflow, or that keep their scrolls, get a scroll node. When the
    //     nearest scroll container has none, it sits inside the scroller of the scroll node, and its scrollport never
    //     moves. The box sticks to that scrollport instead.
    if let Some(scroll_container) = nearest_scroll_container_along_containing_blocks(layout_arena, paintable)
        && scroll_container != scroller
        && is_containing_block_descendant_of(layout_arena, scroll_container, scroller)
    {
        scroller = scroll_container;
        data.non_scrolling_scroll_container = scroll_container;
    }

    let sticky_border_box_rect = paintable_geometry::page_border_box_rect(layout_arena, paintable);
    let Some((containing_block, containing_block_region)) =
        sticky_containing_block_region(layout_arena, paintable, scroller)
    else {
        return data;
    };
    if containing_block != scroller {
        data.containing_block_sticky =
            nearest_sticky_holding_containing_block(layout_arena, scroll_state, sticky_slot, containing_block);
    }
    let scroller_rect = paintable_geometry::page_rect(layout_arena, scroller);
    let origin_of_scroller = scroller_rect.location();
    let containing_block_region =
        containing_block_region.translated(-origin_of_scroller.on_page().x, -origin_of_scroller.on_page().y);

    let scale = device_pixels_per_css_pixel as f32;
    let device_point = |point: CssPixelPoint| FloatPoint {
        x: point.x.to_float() * scale,
        y: point.y.to_float() * scale,
    };
    let device_size = |size: CssPixelSize| FloatSize {
        width: size.width.to_float() * scale,
        height: size.height.to_float() * scale,
    };
    let device_inset = |inset: Option<CssPixels>| inset.map(|inset| inset.to_float() * scale);
    let insets = resolve_sticky_insets_in_css_pixels(
        layout_arena,
        paintable,
        scroller_rect.size(),
        sticky_border_box_rect.size(),
    );
    let region_location = device_point(containing_block_region.location());
    let region_size = device_size(containing_block_region.size());

    data.position_relative_to_scroller =
        device_point(sticky_border_box_rect.location().offset_from(origin_of_scroller));
    data.border_box_origin = device_point(
        sticky_border_box_rect
            .location()
            .in_space(Space::around(layout_arena, paintable)),
    );
    data.border_box_size = device_size(sticky_border_box_rect.size());
    data.scrollport_size = device_size(scroller_rect.size());
    data.containing_block_region = FloatRect {
        x: region_location.x,
        y: region_location.y,
        width: region_size.width,
        height: region_size.height,
    };
    data.inset_top = device_inset(insets.top);
    data.inset_right = device_inset(insets.right);
    data.inset_bottom = device_inset(insets.bottom);
    data.inset_left = device_inset(insets.left);
    data
}

pub(crate) fn refresh_sticky_constraints(
    layout_arena: &impl PaintableRowsRead,
    scroll_state: &ScrollState,
    tree: &mut std::sync::Arc<VisualContextTree>,
    tree_inputs: &FfiVisualContextTreeInputs,
) -> bool {
    let mut refreshed_sticky_payloads = Vec::new();
    for slot in 0..scroll_state.slot_count() {
        let state = scroll_state.state_at_slot(slot);
        if !state.is_sticky {
            continue;
        }
        let refreshed = compute_sticky_data(layout_arena, scroll_state, slot, tree_inputs);
        let unchanged = matches!(
            &tree.spatial_nodes[state.node_index.0 as usize].data,
            SpatialData::Sticky(current) if *current == refreshed
        );
        if !unchanged {
            refreshed_sticky_payloads.push((state.node_index, refreshed));
        }
    }
    if refreshed_sticky_payloads.is_empty() {
        return false;
    }
    let tree = std::sync::Arc::make_mut(tree);
    for (node_index, refreshed) in refreshed_sticky_payloads {
        tree.spatial_nodes[node_index.0 as usize].data = SpatialData::Sticky(refreshed);
    }
    true
}

pub(crate) fn refresh_scroll_state(layout_arena: &impl PaintableRowsRead, scroll_state: &mut ScrollState) {
    for slot in 0..scroll_state.slot_count() {
        let state = scroll_state.state_at_slot(slot);
        if state.is_sticky {
            continue;
        }
        let paintable = state.paintable;
        if layout_arena.paintable_row_is_populated(paintable) {
            let offset = layout_arena.row_scroll_offset(paintable);
            scroll_state.set_own_offset(slot, CssPixelPoint::new(-offset.x, -offset.y));
        }
    }
}
