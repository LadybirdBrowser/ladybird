/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the pointers of a navigable ask of its scrolls, by the active document of the navigable.
//!
//! A navigable whose scrolls are asked for has them made, so the pointers only ask where they know of a scroll.

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixelRect};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libweb_rust::dom::node::NodeCell;

use super::{ScrollingRef, exports, scrolling_of_document};

fn with_scrolling<R>(document: &NodeCell, body: impl FnOnce(&ScrollingRef) -> R) -> Option<R> {
    let scrolling = scrolling_of_document(document)?;
    let _call_in = scrolling.call_in(None);
    Some(body(&scrolling))
}

/// Starts an auto scroll of the selection whose caret is in the box `caret`.
pub(crate) fn start_auto_scroll(document: &NodeCell, caret: NodeSlotId) {
    with_scrolling(document, |scrolling| {
        scrolling.start_auto_scroll(exports::layout_box(document, caret.index));
    });
}

pub(crate) fn stop_auto_scroll(document: &NodeCell) {
    with_scrolling(document, |scrolling| scrolling.stop_auto_scroll());
}

/// Where the pointer of the selection the auto scroll scrolls for goes as the mouse moves to `mouse`.
pub(crate) fn move_auto_scroll_pointer(document: &NodeCell, mouse: CssPixelPoint) -> CssPixelPoint {
    with_scrolling(document, |scrolling| scrolling.move_auto_scroll_pointer(mouse)).unwrap_or(mouse)
}

pub(crate) fn auto_scroll_scrollport(document: &NodeCell) -> Option<CssPixelRect> {
    with_scrolling(document, |scrolling| scrolling.auto_scroll_scrollport()).flatten()
}

/// Runs a tick of the auto scroll and the middle button scroll, and answers where to extend the selection to, if the auto
/// scroll scrolled.
pub(crate) fn run_auto_scrolls(document: &NodeCell, frame_timestamp: f64, is_selecting: bool) -> Option<CssPixelPoint> {
    with_scrolling(document, |scrolling| {
        scrolling.run_auto_scrolls(frame_timestamp, is_selecting)
    })
    .flatten()
}

/// Starts a middle button scroll from the box `hit`, and answers whether it found a scroller around it.
pub(crate) fn start_middle_button_scroll(
    document: &NodeCell,
    hit: NodeSlotId,
    origin: CssPixelPoint,
    screen_origin: CssPixelPoint,
) -> bool {
    with_scrolling(document, |scrolling| {
        let hit = exports::layout_box(document, hit.index);
        scrolling.start_middle_button_scroll(document, hit, origin, screen_origin)
    })
    .unwrap_or(false)
}

/// Whether a scroll of the user's is in flight, whose end then has the hover follow what is under the mouse.
pub(crate) fn leave_hover_update_to_end_of_user_scroll(document: &NodeCell) -> bool {
    with_scrolling(document, |scrolling| {
        exports::leave_hover_update_to_end_of_user_scroll(scrolling)
    })
    .unwrap_or(false)
}
