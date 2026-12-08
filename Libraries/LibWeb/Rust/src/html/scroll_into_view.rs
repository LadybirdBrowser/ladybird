/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The geometry of determining the scroll-into-view position.
//! https://drafts.csswg.org/cssom-view-1/#determine-the-scroll-into-view-position
//!
//! The lengths are the raw values of C++'s CSSPixels, fixed-point numbers with six fractional bits whose arithmetic
//! saturates.

/// A rectangle of C++'s CSSPixelRect, as raw CSSPixels values.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScrollIntoViewRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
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

/// A logical position of ScrollIntoViewOptions.
/// https://drafts.csswg.org/cssom-view-1/#enumdef-scrolllogicalposition
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ passes them")]
pub enum ScrollIntoViewAlignment {
    Start,
    Center,
    End,
    Nearest,
}

/// What C++ knows of the scrolling box and the target as it determines the scroll-into-view position.
#[repr(C)]
pub struct ScrollIntoViewGeometry {
    /// The target bounding border box.
    pub target_bounding_border_box: ScrollIntoViewRect,
    /// The scrolling box, as its scroll snapport.
    pub scrolling_box_rect: ScrollIntoViewRect,
    /// The part of the scrolling box that is visible, which the target is compared with where it scrolls only if
    /// needed.
    pub visible_scrollport_rect: ScrollIntoViewRect,
    /// The scroll position of the scrolling box.
    pub current_scroll_x: i32,
    pub current_scroll_y: i32,
    /// The scroll-margin of the target, top, right, bottom and left, where it is an element.
    pub scroll_margin: [i32; 4],
    pub has_scroll_margin: bool,
    /// Whether the block flow direction of the scrolling box runs along the horizontal axis.
    pub block_axis_is_horizontal: bool,
    /// Whether the block flow direction of the scrolling box runs from right to left or from bottom to top.
    pub block_axis_is_reversed: bool,
    /// Whether the inline base direction of the scrolling box runs from right to left or from bottom to top.
    pub inline_axis_is_reversed: bool,
    /// Whether the target is scrolled into view only if it is not visible already.
    pub scroll_only_if_needed: bool,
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

/// Whether some of the span from `start` to `end` of the target lies within the span from `visible_start` to
/// `visible_end`.
fn is_partly_visible(start: i32, end: i32, visible_start: i32, visible_end: i32) -> bool {
    start < visible_end && end > visible_start
}

/// Steps 2 to 11 of determining the scroll-into-view position of a target with the block flow direction position
/// `block` and the inline base direction position `inline`, from what C++ knows of the scrolling box and the target.
/// https://drafts.csswg.org/cssom-view-1/#determine-the-scroll-into-view-position
fn determine_the_scroll_into_view_position(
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
    //         fully visible or covers the scrollport, and leave the horizontal axis unchanged as well if the target is
    //         partly visible on it. Align the nearest edge vertically if the target is partly visible there. Compare
    //         the border box without scroll-margin or scroll-padding.
    let (target_left, target_right) = (target_bounding_border_box.left(), target_bounding_border_box.right());
    let (target_top, target_bottom) = (target_bounding_border_box.top(), target_bounding_border_box.bottom());
    let (visible_left, visible_right) = (visible_scrollport_rect.left(), visible_scrollport_rect.right());
    let (visible_top, visible_bottom) = (visible_scrollport_rect.top(), visible_scrollport_rect.bottom());
    let preserve_x = geometry.scroll_only_if_needed
        && (is_fully_visible_or_covering(target_left, target_right, visible_left, visible_right)
            || is_partly_visible(target_left, target_right, visible_left, visible_right));
    let preserve_y = geometry.scroll_only_if_needed
        && is_fully_visible_or_covering(target_top, target_bottom, visible_top, visible_bottom);
    let align_nearest_y = geometry.scroll_only_if_needed
        && !preserve_y
        && is_partly_visible(target_top, target_bottom, visible_top, visible_bottom);
    let (block, inline) = match (align_nearest_y, block_axis_is_horizontal) {
        (false, _) => (block, inline),
        (true, false) => (ScrollIntoViewAlignment::Nearest, inline),
        (true, true) => (block, ScrollIntoViewAlignment::Nearest),
    };

    // AD-HOC: The spec doesn't specify when to do this, but we need to apply scroll-margin and scroll-margin to target
    //         bounding border box (https://drafts.csswg.org/cssom-view-1/#example-51af1565).
    if geometry.has_scroll_margin {
        let [top, right, bottom, left] = geometry.scroll_margin;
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

/// Writes the scroll-into-view position that `geometry`, `block` and `inline` give to `x` and `y`, as raw CSSPixels
/// values.
/// https://drafts.csswg.org/cssom-view-1/#determine-the-scroll-into-view-position
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_determine_the_scroll_into_view_position(
    geometry: &ScrollIntoViewGeometry,
    block: ScrollIntoViewAlignment,
    inline: ScrollIntoViewAlignment,
    x: &mut i32,
    y: &mut i32,
) {
    (*x, *y) = determine_the_scroll_into_view_position(geometry, block, inline);
}
