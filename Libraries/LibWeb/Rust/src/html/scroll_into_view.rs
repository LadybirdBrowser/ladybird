/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scrolling a target into view.
//! https://drafts.csswg.org/cssom-view-1/#scroll-a-target-into-view
//!
//! The lengths of the geometry are the raw values of CSSPixels, fixed-point numbers with six fractional bits whose
//! arithmetic saturates.

use crate::css::css_enums::{direction, writing_mode};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels, FfiCssPixelPoint};
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::cssom_view::{
    ScrollBox, document_and_host, element_bounding_client_rect, forced_read, layout_node, navigable_container_of,
    range_get_client_rects,
};
use crate::dom::hooks::{self, GeometryRead, GeometryReadFacts};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::{flat_tree_parent, is_shadow_including_inclusive_descendant_of};
use crate::dom::range::{RangeCell, start_node_and_common_ancestor};
use crate::layout::node_data::NodeFlag;
use crate::layout::shell_reads::layout_row_flags;
use crate::painting::ffi::{
    FfiOptionalOverflowData, layout_row_scroll_snapport_rect, render_state_paintable_scrollable_overflow,
    render_state_translations_snap_to_device_pixels,
};
use crate::painting::paint_read::PaintRead;
use crate::painting::style_queries::is_fixed_position;
use crate::painting::viewport_mapping::{ResolvedViewportMapping, ViewportSpace, resolved_viewport_mapping};
use crate::stage::MainThread;
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategy;

/// A rectangle as raw CSSPixels values.
#[derive(Clone, Copy)]
struct ScrollIntoViewRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl From<CssPixelRect> for ScrollIntoViewRect {
    fn from(rect: CssPixelRect) -> Self {
        Self {
            x: rect.x.raw_value(),
            y: rect.y.raw_value(),
            width: rect.width.raw_value(),
            height: rect.height.raw_value(),
        }
    }
}

impl ScrollIntoViewRect {
    fn left(self) -> i32 {
        self.x
    }

    fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    fn top(self) -> i32 {
        self.y
    }

    fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
}

/// A logical position of ScrollIntoViewOptions, laid out as Bindings::ScrollLogicalPosition.
/// https://drafts.csswg.org/cssom-view-1/#enumdef-scrolllogicalposition
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollIntoViewAlignment {
    Start,
    Center,
    End,
    Nearest,
}

/// The behavior "auto" of a scroll, laid out as Bindings::ScrollBehavior, which libweb_rust scrolls targets into view
/// with.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum ScrollIntoViewBehavior {
    Auto,
}

/// Whether a target is scrolled into view where it is in view already, laid out as DOM::ScrollIntoViewMode.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollIntoViewMode {
    Always,
    IfNeeded,
}

/// A target to scroll into view: an Element or a Range.
#[derive(Clone, Copy)]
pub enum ScrollIntoViewTarget<'a> {
    Element(&'a NodeCell),
    Range(&'a RangeCell),
}

/// What scrolling a target into view asks of the documents and the scrolls of their navigables.
pub trait ScrollIntoViewSteps {
    /// The offset of the visual viewport of `document`, its width and its height.
    fn visual_viewport(&self, document: &NodeCell) -> (CssPixelPoint, f64, f64);
    /// Whether the origins of the documents are same origin.
    fn is_same_origin(&self, document: &NodeCell, other: &NodeCell) -> bool;
    /// Performs a scroll of the box of `element`, or without one of the viewport of `document`, to `position`, and adds
    /// the Promise it returns to ancestorPromises.
    fn perform_a_scroll(&mut self, document: &NodeCell, element: Option<&NodeCell>, position: CssPixelPoint);
}

/// Scrolls `element` into view as scrollIntoView() does with the behavior "auto", `block` and `inline`.
pub(crate) fn scroll_element_into_view(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    scroll_mode: ScrollIntoViewMode,
) {
    hooks::scroll_into_view(main_thread, element, block, inline, scroll_mode);
}

/// What determining the scroll-into-view position knows of the scrolling box and the target.
struct ScrollIntoViewGeometry {
    target_bounding_border_box: ScrollIntoViewRect,
    /// The scrolling box, as its scroll snapport.
    scrolling_box_rect: ScrollIntoViewRect,
    /// The part of the scrolling box that is visible, which the target is compared with where it scrolls only if
    /// needed.
    visible_scrollport_rect: ScrollIntoViewRect,
    current_scroll_x: i32,
    current_scroll_y: i32,
    /// The scroll-margin of the target, top, right, bottom and left, where it is an element.
    scroll_margin: Option<[i32; 4]>,
    block_axis_is_horizontal: bool,
    /// Whether the block flow direction of the scrolling box runs from right to left or from bottom to top.
    block_axis_is_reversed: bool,
    /// Whether the inline base direction of the scrolling box runs from right to left or from bottom to top.
    inline_axis_is_reversed: bool,
    scroll_only_if_needed: bool,
}

fn start_edge(rect: ScrollIntoViewRect, horizontal: bool, reversed: bool) -> i32 {
    match (horizontal, reversed) {
        (true, true) => 0i32.saturating_sub(rect.right()),
        (true, false) => rect.left(),
        (false, true) => 0i32.saturating_sub(rect.bottom()),
        (false, false) => rect.top(),
    }
}

fn end_edge(rect: ScrollIntoViewRect, horizontal: bool, reversed: bool) -> i32 {
    match (horizontal, reversed) {
        (true, true) => 0i32.saturating_sub(rect.left()),
        (true, false) => rect.right(),
        (false, true) => 0i32.saturating_sub(rect.top()),
        (false, false) => rect.bottom(),
    }
}

/// Half of the length `length`, as C++ divides CSSPixels by 2.
fn half(length: i32) -> i32 {
    length / 2
}

/// The distance to scroll along one direction to align the target's edges `element_edge_start` and `element_edge_end`
/// with the scrolling box's edges `scrolling_box_edge_start` and `scrolling_box_edge_end` as `alignment` says.
fn alignment_delta(
    alignment: ScrollIntoViewAlignment,
    element_edge_start: i32,
    element_edge_end: i32,
    scrolling_box_edge_start: i32,
    scrolling_box_edge_end: i32,
) -> i32 {
    let element_size = element_edge_end.saturating_sub(element_edge_start);
    let scrolling_box_size = scrolling_box_edge_end.saturating_sub(scrolling_box_edge_start);
    match alignment {
        // If block is "start", then align element edge A with scrolling box edge A.
        ScrollIntoViewAlignment::Start => element_edge_start.saturating_sub(scrolling_box_edge_start),
        // Otherwise, if block is "end", then align element edge B with scrolling box edge B.
        ScrollIntoViewAlignment::End => element_edge_end.saturating_sub(scrolling_box_edge_end),
        // Otherwise, if block is "center", then align the center of target bounding border box with the center of
        // scrolling box in scrolling box’s block flow direction.
        ScrollIntoViewAlignment::Center => element_edge_start
            .saturating_add(half(element_size))
            .saturating_sub(scrolling_box_edge_start.saturating_add(half(scrolling_box_size))),
        // Otherwise, block is "nearest":
        ScrollIntoViewAlignment::Nearest => {
            // If element edge A and element edge B are both outside scrolling box edge A and scrolling box edge B
            if element_edge_start <= scrolling_box_edge_start && element_edge_end >= scrolling_box_edge_end {
                // Do nothing.
                0
            }
            // If element edge A is outside scrolling box edge A and element height is less than scrolling box height
            // If element edge B is outside scrolling box edge B and element height is greater than scrolling box height
            // AD-HOC: The spec compares the heights strictly, so a target exactly as tall as the scrolling box matches
            //         neither case and isn't scrolled into view at all. Count it as less tall: Aligning either edge
            //         then gives the same position, as other engines scroll to.
            else if (element_edge_start <= scrolling_box_edge_start && element_size <= scrolling_box_size)
                || (element_edge_end >= scrolling_box_edge_end && element_size > scrolling_box_size)
            {
                // Align element edge A with scrolling box edge A.
                element_edge_start.saturating_sub(scrolling_box_edge_start)
            }
            // If element edge A is outside scrolling box edge A and element height is greater than scrolling box height
            // If element edge B is outside scrolling box edge B and element height is less than scrolling box height
            else if (element_edge_end >= scrolling_box_edge_end && element_size <= scrolling_box_size)
                || (element_edge_start <= scrolling_box_edge_start && element_size > scrolling_box_size)
            {
                // Align element edge B with scrolling box edge B.
                element_edge_end.saturating_sub(scrolling_box_edge_end)
            } else {
                0
            }
        }
    }
}

/// Whether the span from `start` to `end` of the target either lies within the span from `visible_start` to
/// `visible_end` or covers it.
fn is_fully_visible_or_covering(start: i32, end: i32, visible_start: i32, visible_end: i32) -> bool {
    (start >= visible_start && end <= visible_end) || (start <= visible_start && end >= visible_end)
}

/// Whether the span from `start` to `end` of the target overlaps the span from `visible_start` to `visible_end`.
fn is_partly_visible(start: i32, end: i32, visible_start: i32, visible_end: i32) -> bool {
    start < visible_end && end > visible_start
}

/// Steps 2 to 11 of determining the scroll-into-view position of a target with the block flow direction position
/// `block` and the inline base direction position `inline`.
fn scroll_into_view_position_from_geometry(
    geometry: &ScrollIntoViewGeometry,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
) -> (i32, i32) {
    let mut target_bounding_border_box = geometry.target_bounding_border_box;
    let scrolling_box_rect = geometry.scrolling_box_rect;
    let visible_scrollport_rect = geometry.visible_scrollport_rect;
    let block_axis_is_horizontal = geometry.block_axis_is_horizontal;
    let block_axis_is_reversed = geometry.block_axis_is_reversed;
    let inline_axis_is_reversed = geometry.inline_axis_is_reversed;

    // AD-HOC: focus() requires centered alignment, but for interoperability, leave each axis unchanged if the target is
    //         fully visible or covers the scrollport. A partly visible target also keeps its horizontal scroll offset,
    //         and comes in vertically by its nearest edge. Compare the border box without scroll-margin or
    //         scroll-padding.
    let (target_left, target_right) = (target_bounding_border_box.left(), target_bounding_border_box.right());
    let (target_top, target_bottom) = (target_bounding_border_box.top(), target_bounding_border_box.bottom());
    let (visible_left, visible_right) = (visible_scrollport_rect.left(), visible_scrollport_rect.right());
    let (visible_top, visible_bottom) = (visible_scrollport_rect.top(), visible_scrollport_rect.bottom());
    let preserve_x = geometry.scroll_only_if_needed
        && (is_fully_visible_or_covering(target_left, target_right, visible_left, visible_right)
            || is_partly_visible(target_left, target_right, visible_left, visible_right));
    let preserve_y = geometry.scroll_only_if_needed
        && is_fully_visible_or_covering(target_top, target_bottom, visible_top, visible_bottom);
    let nearest_y = geometry.scroll_only_if_needed
        && !preserve_y
        && is_partly_visible(target_top, target_bottom, visible_top, visible_bottom);
    let block = if nearest_y && !block_axis_is_horizontal {
        ScrollIntoViewAlignment::Nearest
    } else {
        block
    };
    let inline = if nearest_y && block_axis_is_horizontal {
        ScrollIntoViewAlignment::Nearest
    } else {
        inline
    };

    // AD-HOC: The spec doesn't specify when to do this, but we need to apply scroll-margin and scroll-margin to target
    //         bounding border box (https://drafts.csswg.org/cssom-view-1/#example-51af1565).
    if let Some([top, right, bottom, left]) = geometry.scroll_margin {
        // NB: As C++'s Rect::set_top(), set_right(), set_bottom() and set_left() move the edges, in this order.
        let new_top = target_bounding_border_box.top().saturating_sub(top);
        target_bounding_border_box.y = new_top;
        let new_right = target_bounding_border_box
            .right()
            .saturating_add(left)
            .saturating_add(right);
        target_bounding_border_box.width = new_right.saturating_sub(target_bounding_border_box.x);
        let new_bottom = target_bounding_border_box
            .bottom()
            .saturating_add(top)
            .saturating_add(bottom);
        target_bounding_border_box.height = new_bottom.saturating_sub(target_bounding_border_box.y);
        target_bounding_border_box.x = target_bounding_border_box.left().saturating_sub(left);
    }

    // 2. Let scrolling box edge A be the beginning edge in the block flow direction of scrolling box, and
    //    let element edge A be target bounding border box’s edge on the same physical side as that of
    //    scrolling box edge A.
    let element_edge_a = start_edge(
        target_bounding_border_box,
        block_axis_is_horizontal,
        block_axis_is_reversed,
    );
    let scrolling_box_edge_a = start_edge(scrolling_box_rect, block_axis_is_horizontal, block_axis_is_reversed);

    // 3. Let scrolling box edge B be the ending edge in the block flow direction of scrolling box, and let
    //    element edge B be target bounding border box’s edge on the same physical side as that of scrolling
    //    box edge B.
    let element_edge_b = end_edge(
        target_bounding_border_box,
        block_axis_is_horizontal,
        block_axis_is_reversed,
    );
    let scrolling_box_edge_b = end_edge(scrolling_box_rect, block_axis_is_horizontal, block_axis_is_reversed);

    // 4. Let scrolling box edge C be the beginning edge in the inline base direction of scrolling box, and
    //    let element edge C be target bounding border box’s edge on the same physical side as that of scrolling
    //    box edge C.
    let element_edge_c = start_edge(
        target_bounding_border_box,
        !block_axis_is_horizontal,
        inline_axis_is_reversed,
    );
    let scrolling_box_edge_c = start_edge(scrolling_box_rect, !block_axis_is_horizontal, inline_axis_is_reversed);

    // 5. Let scrolling box edge D be the ending edge in the inline base direction of scrolling box, and let element
    //    edge D be target bounding border box’s edge on the same physical side as that of scrolling box edge D.
    let element_edge_d = end_edge(
        target_bounding_border_box,
        !block_axis_is_horizontal,
        inline_axis_is_reversed,
    );
    let scrolling_box_edge_d = end_edge(scrolling_box_rect, !block_axis_is_horizontal, inline_axis_is_reversed);

    // 6. Let element height be the distance between element edge A and element edge B.
    // 7. Let scrolling box height be the distance between scrolling box edge A and scrolling box edge B.
    // 8. Let element width be the distance between element edge C and element edge D.
    // 9. Let scrolling box width be the distance between scrolling box edge C and scrolling box edge D.
    // NB: alignment_delta() takes these distances from the edges.

    // 10. Let position be the scroll position scrolling box would have by following these steps:
    // NB: These are distances to scroll along the block flow and inline base directions.
    // 1. If block is "start", then align element edge A with scrolling box edge A.
    // 2. Otherwise, if block is "end", then align element edge B with scrolling box edge B.
    // 3. Otherwise, if block is "center", then align the center of target bounding border box with the center of
    //    scrolling box in scrolling box’s block flow direction.
    // 4. Otherwise, block is "nearest":
    let mut block_delta = alignment_delta(
        block,
        element_edge_a,
        element_edge_b,
        scrolling_box_edge_a,
        scrolling_box_edge_b,
    );

    // 5. If inline is "start", then align element edge C with scrolling box edge C.
    // 6. Otherwise, if inline is "end", then align element edge D with scrolling box edge D.
    // 7. Otherwise, if inline is "center", then align the center of target bounding border box with the center of
    //    scrolling box in scrolling box’s inline base direction.
    // 8. Otherwise, inline is "nearest":
    let mut inline_delta = alignment_delta(
        inline,
        element_edge_c,
        element_edge_d,
        scrolling_box_edge_c,
        scrolling_box_edge_d,
    );

    // FIXME: 9. If target is an Element, and the target element defines some scroll snap positions, then the user
    //           agent must scroll snap the resulting position to one of that element’s scroll snap positions if its
    //           nearest scroll container is a scroll snap container. The user agent may also do this even when the
    //           scroll container has scroll-snap-type: none.

    if block_axis_is_reversed {
        block_delta = 0i32.saturating_sub(block_delta);
    }
    if inline_axis_is_reversed {
        inline_delta = 0i32.saturating_sub(inline_delta);
    }
    let (x_delta, y_delta) = if block_axis_is_horizontal {
        (block_delta, inline_delta)
    } else {
        (inline_delta, block_delta)
    };
    let x = geometry.current_scroll_x.saturating_add(x_delta);
    let y = geometry.current_scroll_y.saturating_add(y_delta);

    // 11. Return position.
    (
        if preserve_x { geometry.current_scroll_x } else { x },
        if preserve_y { geometry.current_scroll_y } else { y },
    )
}

/// The target being scrolled into view, as the steps hold it.
#[derive(Clone, Copy)]
enum Target<'a> {
    Element(NodeRef),
    Range(&'a RangeCell),
}

impl Target<'_> {
    fn document(self, main_thread: &MainThread<'_>) -> NodeRef {
        match self {
            Self::Element(element) => element.document(),
            Self::Range(range) => start_node_and_common_ancestor(main_thread, range).0.document(),
        }
    }

    fn bounding_border_box(self, cx: OnMainThreadByContract) -> CssPixelRect {
        match self {
            Self::Element(element) => element_bounding_client_rect(cx, element.cell()),
            // AD-HOC: A range is scrolled to by its beginning, as text-fragment and find-in-page scrolling show a
            //         match. Using the union of every client rect can put the beginning of a long passage outside
            //         the viewport.
            Self::Range(range) => {
                range_get_client_rects(cx, range)
                    .first()
                    .map_or_else(CssPixelRect::default, |rect| {
                        CssPixelRect::new(
                            CssPixels::nearest_value_for(rect.x),
                            CssPixels::nearest_value_for(rect.y),
                            CssPixels::nearest_value_for(rect.width),
                            CssPixels::nearest_value_for(rect.height),
                        )
                    })
            }
        }
    }
}

/// The box of the layout node of `node`, a node of `document`, where the layout node of a document is its viewport.
fn layout_box<'a>(
    cx: OnMainThreadByContract,
    main_thread: &MainThread<'_>,
    document: &'a NodeCell,
    node: NodeRef,
) -> Option<ScrollBox<'a>> {
    let host = document_and_host(main_thread, node.document())?;
    let slot = if node.is_document() {
        host.row_identities(forced_read()).bound_viewport_row()?
    } else {
        layout_node(main_thread, host, node)?
    };
    Some(ScrollBox { cx, document, slot })
}

/// What the box has scrolled to, or zero without a committed box.
fn scroll_offset(scroll_box: ScrollBox<'_>) -> CssPixelPoint {
    let mut offset = FfiCssPixelPoint::default();
    if scroll_box.has_committed_box() {
        crate::layout::render_state_row_scroll_offset(scroll_box.host(), scroll_box.slot, &mut offset);
    }
    offset.into()
}

/// The scroll offset `offset` of the box as it is presented: rounded to whole device pixels where the translations of
/// the space it is painted in snap to them.
fn presented_scroll_offset(
    scroll_box: ScrollBox<'_>,
    offset: CssPixelPoint,
    facts: &GeometryReadFacts,
) -> CssPixelPoint {
    if !scroll_box.has_committed_box() || !facts.is_rendered {
        return offset;
    }
    let host = scroll_box.host();
    // SAFETY: The host is live, and this runs on its document's thread.
    let read = host.begun_read_of_script_call(forced_read());
    if !unsafe { render_state_translations_snap_to_device_pixels(host, read, scroll_box.slot) } {
        return offset;
    }
    let pixel_ratio = facts.device_pixels_per_css_pixel;
    let snap = |value: CssPixels| CssPixels::nearest_value_for((value.to_double() * pixel_ratio).round() / pixel_ratio);
    CssPixelPoint::new(snap(offset.x), snap(offset.y))
}

/// The scroll snapport of the box whose scrollport is `scrollport`.
fn scroll_snapport_rect(scroll_box: ScrollBox<'_>, scrollport: CssPixelRect) -> CssPixelRect {
    if !scroll_box.has_committed_box() {
        return scrollport;
    }
    layout_row_scroll_snapport_rect(scroll_box.host(), scroll_box.slot, scrollport)
}

/// `rect`, in the space the box is painted in, in the coordinates of the layout viewport.
fn rect_to_viewport(
    main_thread: &MainThread<'_>,
    scroll_box: ScrollBox<'_>,
    rect: CssPixelRect,
    facts: &GeometryReadFacts,
) -> CssPixelRect {
    if !scroll_box.has_committed_box() {
        return CssPixelRect::default();
    }
    let host = scroll_box.host();
    let mapping = if facts.is_rendered {
        let read = host.begun_read_of_script_call(forced_read());
        resolved_viewport_mapping(main_thread, host, read, facts.device_pixels_per_css_pixel as f32)
    } else {
        ResolvedViewportMapping::unmapped()
    };
    host.read_rows(forced_read(), false, |rows| {
        mapping
            .mapping()
            .rect_to_viewport(rows, scroll_box.slot, rect, ViewportSpace::LayoutViewport)
    })
}

/// Whether the box has a committed box with scrollable overflow.
fn has_scrollable_overflow(scroll_box: ScrollBox<'_>) -> bool {
    let mut overflow = FfiOptionalOverflowData::default();
    if scroll_box.has_committed_box() {
        render_state_paintable_scrollable_overflow(scroll_box.host(), scroll_box.slot, &mut overflow);
    }
    overflow.has_value && overflow.value.has_scrollable_overflow
}

/// https://drafts.csswg.org/cssom-view-1/#determine-the-scroll-into-view-position
#[expect(clippy::too_many_arguments)]
fn determine_the_scroll_into_view_position(
    cx: OnMainThreadByContract,
    main_thread: &mut MainThread<'_>,
    target: Target<'_>,
    target_bounding_border_box: CssPixelRect,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    scrolling_box: NodeRef,
    scroll_mode: ScrollIntoViewMode,
    steps: &dyn ScrollIntoViewSteps,
) -> CssPixelPoint {
    // To determine the scroll-into-view position of a target, which is an Element, pseudo-element, or Range, with a
    // block flow direction position block, an inline base direction position inline, and a scrolling box scrolling box,
    // run the following steps:

    let facts = hooks::prepare_geometry_read(main_thread, scrolling_box, GeometryRead::DocumentState);
    let document = scrolling_box.document();
    let document_cell = document.cell();
    let scrolling_box_layout_node = layout_box(cx, main_thread, document_cell, scrolling_box);
    let mut visible_scrollport_rect = CssPixelRect::default();
    let (scrolling_box_rect, current_scroll_position) = if scrolling_box.is_document() {
        // NB: Use the visual viewport as the scrolling box, this ensures that the target is scrolled into the visible
        //     region on screen when the page is pinch-zoomed.
        let (visual_viewport_offset, width, height) = steps.visual_viewport(document_cell);
        let mut scrolling_box_rect = CssPixelRect::new(
            visual_viewport_offset.x,
            visual_viewport_offset.y,
            CssPixels::nearest_value_for(width),
            CssPixels::nearest_value_for(height),
        );
        visible_scrollport_rect = scrolling_box_rect;
        let mut current_scroll_position = viewport_scroll_offset(&facts);
        if let Some(layout_node) = scrolling_box_layout_node {
            scrolling_box_rect = scroll_snapport_rect(layout_node, scrolling_box_rect);
            current_scroll_position = presented_scroll_offset(layout_node, current_scroll_position, &facts);
        }
        (scrolling_box_rect, add(current_scroll_position, visual_viewport_offset))
    } else if let Some(layout_node) = scrolling_box_layout_node.filter(|layout_node| layout_node.has_committed_box()) {
        let current_scroll_position = presented_scroll_offset(layout_node, scroll_offset(layout_node), &facts);
        let padding_box = layout_node.absolute_padding_box_rect();
        let scrolling_box_rect = rect_to_viewport(
            main_thread,
            layout_node,
            scroll_snapport_rect(layout_node, padding_box),
            &facts,
        );
        if scroll_mode == ScrollIntoViewMode::IfNeeded {
            visible_scrollport_rect = rect_to_viewport(
                main_thread,
                layout_node,
                layout_node.absolute_padding_box_rect(),
                &facts,
            );
        }
        (scrolling_box_rect, current_scroll_position)
    } else {
        return CssPixelPoint::default();
    };

    // NB: The block flow and inline base directions of the scrolling box decide which physical axis each runs along and
    //     which way.
    let (writing_mode, direction) = scrolling_box_layout_node
        .and_then(|layout_node| {
            layout_node.host().read_rows(forced_read(), false, |rows| {
                rows.node_style_if_live(layout_node.slot)
                    .map(|style| (style.writing_mode(), style.direction()))
            })
        })
        .unwrap_or((writing_mode::HORIZONTAL_TB, direction::LTR));

    // 1. Let target bounding border box be the box represented by the return value of invoking Element’s
    //    getBoundingClientRect(), if target is an Element, or Range’s getBoundingClientRect(),
    //    if target is a Range.
    // AD-HOC: The caller performs this step once and passes the result in, moving it outward as each scrolling box is
    //         scrolled, so that an outer scrolling box sees where the target is going to be.
    let scroll_margin = match target {
        Target::Element(element) => Some(
            element
                .read(main_thread)
                .as_element()
                .and_then(|element| element.installed_style())
                .map_or([0; 4], |style| {
                    let scroll_margin = &style.computed_values().misc_interaction().scroll_margin;
                    let zero = CssPixels::default();
                    [
                        scroll_margin.top.to_px(zero).raw_value(),
                        scroll_margin.right.to_px(zero).raw_value(),
                        scroll_margin.bottom.to_px(zero).raw_value(),
                        scroll_margin.left.to_px(zero).raw_value(),
                    ]
                }),
        ),
        Target::Range(_) => None,
    };
    let geometry = ScrollIntoViewGeometry {
        target_bounding_border_box: target_bounding_border_box.into(),
        scrolling_box_rect: scrolling_box_rect.into(),
        visible_scrollport_rect: visible_scrollport_rect.into(),
        current_scroll_x: current_scroll_position.x.raw_value(),
        current_scroll_y: current_scroll_position.y.raw_value(),
        scroll_margin,
        block_axis_is_horizontal: writing_mode != writing_mode::HORIZONTAL_TB,
        block_axis_is_reversed: writing_mode == writing_mode::VERTICAL_RL || writing_mode == writing_mode::SIDEWAYS_RL,
        inline_axis_is_reversed: (direction == direction::RTL) != (writing_mode == writing_mode::SIDEWAYS_LR),
        scroll_only_if_needed: scroll_mode == ScrollIntoViewMode::IfNeeded,
    };
    let (x, y) = scroll_into_view_position_from_geometry(&geometry, block, inline);
    CssPixelPoint::new(CssPixels::from_raw(x), CssPixels::from_raw(y))
}

/// Where the viewport of the navigable of the document of a read is scrolled to.
fn viewport_scroll_offset(facts: &GeometryReadFacts) -> CssPixelPoint {
    CssPixelPoint::new(
        CssPixels::from_raw(facts.viewport_x),
        CssPixels::from_raw(facts.viewport_y),
    )
}

fn add(a: CssPixelPoint, b: CssPixelPoint) -> CssPixelPoint {
    CssPixelPoint::new(a.x + b.x, a.y + b.y)
}

/// Whether scrolling a box goes on to the boxes around it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Iteration {
    Continue,
    ReachedContainer,
}

/// The state of the steps to scroll a target into view.
struct ScrollATargetIntoView<'a, 's> {
    cx: OnMainThreadByContract,
    main_thread: MainThread<'static>,
    target: Target<'a>,
    target_bounding_border_box: CssPixelRect,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    container: Option<NodeRef>,
    scroll_mode: ScrollIntoViewMode,
    steps: &'s mut dyn ScrollIntoViewSteps,
}

impl ScrollATargetIntoView<'_, '_> {
    /// Whether the box of the layout node of `node` is fixed to the viewport.
    // INTEROP: Scrolling the boxes outside a box that is fixed to the viewport cannot move it, so other engines do not
    //          scroll them to bring the box into view. A fixed box that compensates for the scroll of its default
    //          anchor moves with that scroll, so it is not fixed to the viewport.
    fn is_fixed_to_the_viewport(&self, node: NodeRef) -> bool {
        let document = node.document();
        let Some(layout_node) = layout_box(self.cx, &self.main_thread, document.cell(), node) else {
            return false;
        };
        let host = layout_node.host();
        if !host.read_rows(forced_read(), false, |rows| is_fixed_position(rows, layout_node.slot)) {
            return false;
        }
        let compensates_for_default_anchor_scroll =
            NodeFlag::CompensatesForHorizontalScroll as u32 | NodeFlag::CompensatesForVerticalScroll as u32;
        if layout_row_flags(host, layout_node.slot) & compensates_for_default_anchor_scroll != 0 {
            return false;
        }
        layout_node
            .containing_block()
            .is_some_and(|containing_block| containing_block.is_viewport())
    }

    fn target_is_fixed_to_the_viewport(&self) -> bool {
        let start = match self.target {
            Target::Element(element) => element,
            Target::Range(range) => start_node_and_common_ancestor(&self.main_thread, range).0,
        };
        core::iter::successors(Some(start), |&node| flat_tree_parent(node))
            .any(|node| self.is_fixed_to_the_viewport(node))
    }

    fn scroll_scrolling_box(&mut self, scrolling_box: NodeRef) -> Iteration {
        // 1. If the Document associated with target is not same origin with the Document associated with the element
        //    or viewport associated with scrolling box, abort any remaining iteration of this loop.
        // NB: Each scrolling box is of the Document of target, which is same origin with itself.

        // 2. Let position be the scroll position resulting from running the steps to determine the scroll-into-view
        //    position of target with behavior as the scroll behavior, block as the block flow position, inline as the
        //    inline base direction position and scrolling box as the scrolling box.
        let position = determine_the_scroll_into_view_position(
            self.cx,
            &mut self.main_thread,
            self.target,
            self.target_bounding_border_box,
            self.block,
            self.inline,
            scrolling_box,
            self.scroll_mode,
            &*self.steps,
        );

        let document = scrolling_box.document();
        let layout_node = layout_box(self.cx, &self.main_thread, document.cell(), scrolling_box);

        // AD-HOC: A smooth scroll leaves the scrolling box at its old scroll position while the outer scrolling boxes
        //         are considered, so move the target to where this scroll is going to leave it. The viewport is always
        //         the outermost scrolling box, so its own scroll cannot affect a later iteration.
        if !scrolling_box.is_document()
            && let Some(layout_node) = layout_node.filter(|layout_node| layout_node.has_committed_box())
        {
            let facts = hooks::prepare_geometry_read(&mut self.main_thread, scrolling_box, GeometryRead::DocumentState);
            // https://drafts.csswg.org/css-scroll-snap-1/#re-snap
            // NB: The scroll below selects a snap position from this same position, so the outer scrolling boxes
            //     bring the target into view where it ends up after snapping.
            let snapped_position = layout_node
                .select_snap_destination(position, &SnapSelectionStrategy::default())
                .position;
            let presented_scroll_offset = presented_scroll_offset(layout_node, scroll_offset(layout_node), &facts);
            let clamped_position = layout_node.clamp_scroll_offset(snapped_position);
            self.target_bounding_border_box = self.target_bounding_border_box.translated(
                presented_scroll_offset.x - clamped_position.x,
                presented_scroll_offset.y - clamped_position.y,
            );
            let scrollport_rect = rect_to_viewport(
                &self.main_thread,
                layout_node,
                layout_node.absolute_padding_box_rect(),
                &facts,
            );
            let visible_rect = self.target_bounding_border_box.intersected(scrollport_rect);
            if !visible_rect.is_empty() {
                self.target_bounding_border_box = visible_rect;
            }
        }

        // 3. If position is not the same as scrolling box's current scroll position, then:
        let current_scroll_position = if scrolling_box.is_document() {
            let facts = hooks::prepare_geometry_read(&mut self.main_thread, scrolling_box, GeometryRead::DocumentState);
            add(
                viewport_scroll_offset(&facts),
                self.steps.visual_viewport(document.cell()).0,
            )
        } else {
            layout_node.map_or_else(CssPixelPoint::default, scroll_offset)
        };
        if position != current_scroll_position {
            // -> If scrolling box is associated with an element
            if scrolling_box.is_element() {
                self.steps
                    .perform_a_scroll(document.cell(), Some(scrolling_box.cell()), position);
            }
            // -> If scrolling box is associated with a viewport
            else if scrolling_box.is_document() {
                // 1. Let document be the viewport’s associated Document.
                // FIXME: 2. Let root element be document’s root element, if there is one, or null otherwise.
                // FIXME: 3. Perform a scroll of the viewport to position, with root element as the associated element
                //           and behavior as the scroll behavior. Add the Promise returned from this step in the set
                //           ancestorPromises.
                self.steps.perform_a_scroll(document.cell(), None, position);
            }
        }

        // 4. If container is not null and either scrolling box is a shadow-including inclusive ancestor of container
        //    or is a viewport whose document is a shadow-including inclusive ancestor of container, abort any
        //    remaining iteration of this loop.
        // NB: Our viewports *are* Documents in the DOM, so both checks are equivalent.
        if self
            .container
            .is_some_and(|container| is_shadow_including_inclusive_descendant_of(container, scrolling_box))
        {
            return Iteration::ReachedContainer;
        }
        Iteration::Continue
    }
}

/// Runs the steps to scroll `target` into view with `block`, `inline` and `container`, which the caller runs with an
/// execution context and whose promise `steps` keeps. The behavior is that of the scrolls `steps` performs.
/// https://drafts.csswg.org/cssom-view-1/#scroll-a-target-into-view
pub fn scroll_a_target_into_view(
    cx: OnMainThreadByContract,
    target: ScrollIntoViewTarget<'_>,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    container: Option<&NodeCell>,
    scroll_mode: ScrollIntoViewMode,
    steps: &mut dyn ScrollIntoViewSteps,
) {
    let main_thread = MainThread::of(cx);
    // SAFETY: The caller holds the nodes.
    let node = |cell: &NodeCell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let target = match target {
        ScrollIntoViewTarget::Element(element) => Target::Element(node(element)),
        ScrollIntoViewTarget::Range(range) => Target::Range(range),
    };
    let container = container.map(node);
    let mut state = ScrollATargetIntoView {
        cx,
        target_bounding_border_box: target.bounding_border_box(cx),
        main_thread,
        target,
        block,
        inline,
        container,
        scroll_mode,
        steps,
    };

    // 1. Let ancestorPromises be an empty set of Promises.
    // NB: The caller keeps ancestorPromises, see ScrollIntoViewSteps::perform_a_scroll().

    // 2. For each ancestor element or viewport that establishes a scrolling box scrolling box, in order of innermost
    //    to outermost scrolling box, run these substeps:
    loop {
        let mut ancestor = match state.target {
            Target::Element(element) => flat_tree_parent(element),
            Target::Range(range) => Some(start_node_and_common_ancestor(&state.main_thread, range).1),
        };
        let target_is_fixed = state.target_is_fixed_to_the_viewport();
        while let Some(node) = ancestor.filter(|ancestor| !ancestor.is_document()) {
            let document = node.document();
            if layout_box(cx, &state.main_thread, document.cell(), node).is_some_and(has_scrollable_overflow)
                && state.scroll_scrolling_box(node) == Iteration::ReachedContainer
            {
                return;
            }
            if state.is_fixed_to_the_viewport(node) {
                break;
            }
            ancestor = flat_tree_parent(node);
        }

        let document = state.target.document(&state.main_thread);
        if !target_is_fixed && state.scroll_scrolling_box(document) == Iteration::ReachedContainer {
            return;
        }

        // Element scrolling retains CSSOM View's per-document behavior. Text-fragment ranges
        // additionally bubble through same-origin iframe containers to bring the match into view.
        if matches!(state.target, Target::Element(_)) {
            return;
        }
        let Some(container_element) = navigable_container_of(cx, document.cell()) else {
            return;
        };
        // SAFETY: The container of a navigable is live.
        let container_element = unsafe { NodeRef::from_cell(container_element.as_ref(), &state.main_thread) };
        if !state
            .steps
            .is_same_origin(document.cell(), container_element.document().cell())
        {
            return;
        }
        state.target = Target::Element(container_element);
        state.target_bounding_border_box = state.target.bounding_border_box(cx);
    }
}
