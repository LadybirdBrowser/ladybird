/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the pointers of a navigable ask of its scrolls, by the active document of the navigable.
//!
//! A navigable whose scrolls are asked for has them made, so the pointers only ask where they know of a scroll.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixelRect};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;
use libcompositing_rust::scrolling::{AsyncScrollNodeStableID, CompositorContextId, USER_SCROLL_SETTLE_DELAY};
use libjs_rust::api::Gc;
use libweb_rust::dom::cssom_view::{KeyScroll, ScrollBox};
use libweb_rust::dom::node::NodeCell;

use super::gestures::ScrollGesturePhase;
use super::{Deadline, ScrollingRef, exports, scrolling_of_document};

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

unsafe extern "C" {
    /// Has the scrolls of the navigable of `document` adopt the offsets that the compositor holds now.
    fn web_page_adopt_async_scroll_offsets(document: &NodeCell);
    /// The cell of the scrolls of the navigable of the page of `document` that the compositor shows in the context, or
    /// null if this process has none.
    fn web_page_scrolling_of_compositor_context(document: &NodeCell, id: CompositorContextId) -> *mut c_void;
}

/// A scroll that the compositor runs for a wheel event, which a test waits for. Laid out as AsyncScrollOperation in
/// Page/Pointers.h.
#[repr(C)]
pub(crate) struct AsyncScrollOperation {
    /// The cell of the scrolls of the navigable that scrolls, or null.
    scrolling: *mut c_void,
    id: u64,
}

impl AsyncScrollOperation {
    /// Follows the operation of the context instead, whose page is that of `document`.
    pub(crate) fn follow(&mut self, document: &NodeCell, context_id: CompositorContextId, id: u64) {
        let cell = |scrolling: *mut c_void| -> Option<ScrollingRef> {
            // SAFETY: LibWeb keeps the cells of the scrolls alive for the call.
            NonNull::new(scrolling).map(|scrolling| unsafe { Gc::from_non_null(scrolling.cast()) })
        };
        // SAFETY: The document is live.
        let scrolling = unsafe { web_page_scrolling_of_compositor_context(document, context_id) };
        let Some(scrolls) = cell(scrolling) else {
            return;
        };
        let _call_in = scrolls.call_in(None);
        // The operation may end, and the navigable adopt its end, before the event is handled.
        if let Some(followed_before) = cell(self.scrolling) {
            let mut state = followed_before.state.borrow_mut();
            state.async_scroll_operations_with_expected_wait.remove(&self.id);
        }
        let mut state = scrolls.state.borrow_mut();
        state.async_scroll_operations_with_expected_wait.insert(id, false);
        *self = Self { scrolling, id };
    }
}

/// The scrolls of a navigable while it handles a wheel event.
pub(crate) struct WheelScrolls(ScrollingRef);

impl WheelScrolls {
    pub(crate) fn of(document: &NodeCell) -> Option<Self> {
        scrolling_of_document(document).map(Self)
    }

    /// Notes the event, whose step is routed against the offsets the compositor holds now, which a step it just took may
    /// have moved ahead of any rendering update.
    pub(crate) fn note_event(
        &self,
        document: &NodeCell,
        notes_phase: bool,
        phase: ScrollGesturePhase,
        intent: SnapSelectionStrategyType,
    ) {
        let scrolling = &self.0;
        let _call_in = scrolling.call_in(None);
        adopt_offsets_of_compositor(document);
        if notes_phase {
            scrolling.note_user_scroll_gesture_phase(phase);
        }
        // Wheel activity marks the scroll gesture as still in progress even when it no longer moves any scrolling box. The
        // end of the gesture is not such activity.
        if phase != ScrollGesturePhase::Ended {
            scrolling.extend_wheel_user_scroll_gesture();
        }
        scrolling.note_user_scroll_input_intent(intent);
    }

    pub(crate) fn note_gesture_ended(&self) {
        let _call_in = self.0.call_in(None);
        self.0.note_user_scroll_gesture_phase(ScrollGesturePhase::Ended);
    }

    /// Measures the pause after which the gesture ends from here, unless it lasts until the fingers lift.
    pub(crate) fn did_handle_event(&self, gesture_lasts_until_fingers_lift: bool) {
        let scrolling = &self.0;
        let (has_hold, latched_scroller) = {
            let state = scrolling.state.borrow();
            (
                state.wheel_user_scroll_gesture_hold.is_some(),
                state.compositor_wheel_latched_scroller,
            )
        };
        if !has_hold {
            return;
        }
        let _call_in = scrolling.call_in(None);
        // The compositor latched the gesture to the box it scrolls before it handed the event on.
        if let Some(latched_scroller) = latched_scroller {
            scrolling.hold_with(|state| &state.wheel_user_scroll_gesture_hold, latched_scroller);
        }
        let expiry = (!gesture_lasts_until_fingers_lift).then(|| MonotonicTime::now() + USER_SCROLL_SETTLE_DELAY);
        scrolling.set_deadline(Deadline::WheelUserScrollGestureHoldExpiry, expiry);
    }

    /// The last scroll request made for each scroller of the chain, which the step the page lets through comes after.
    pub(crate) fn note_step_let_through(&self, scroll_chain: &[AsyncScrollNodeStableID]) -> Vec<u64> {
        let _call_in = self.0.call_in(None);
        let mut state = self.0.state.borrow_mut();
        state.last_scroll_request_id_before_wheel_step = state.last_scroll_request_id;
        let last_request_id = |&id: &AsyncScrollNodeStableID| {
            let request_state = state.scroll_request_states.get(&id.into());
            request_state.map_or(0, |request_state| request_state.last_request_id)
        };
        scroll_chain.iter().map(last_request_id).collect()
    }

    /// Scrolls by a wheel step from the box that the compositor knows no scroller for, and answers whether that scrolled.
    pub(crate) fn scroll_by_step(&self, start: ScrollBox<'_>, delta: (f64, f64)) -> bool {
        let _call_in = self.0.call_in(None);
        let viewport = ScrollBox::of_node(start.cx, start.document, start.document);
        self.0.scroll_by_wheel_step(start, viewport, delta.0, delta.1)
    }
}

pub(crate) fn adopt_offsets_of_compositor(document: &NodeCell) {
    // SAFETY: The document is live.
    unsafe { web_page_adopt_async_scroll_offsets(document) };
}

/// The default action of a key that scrolls `document`, the active document of a navigable, from `scroll_target`, which
/// keeps the gesture of each box it scrolls in progress until it is released.
pub(crate) fn scroll_for_key(document: &NodeCell, scroll_target: Option<&NodeCell>, key: u32, scroll: KeyScroll) {
    if let Some(scrolling) = scrolling_of_document(document) {
        let _call_in = scrolling.call_in(None);
        scrolling.scroll_for_key(document, scroll_target, key, scroll);
    }
}

/// Ends the scroll gesture that holding `key` in the navigable of `document` keeps in progress, if it does.
pub(crate) fn release_scroll_key(document: &NodeCell, key: u32) {
    if let Some(scrolling) = scrolling_of_document(document)
        && scrolling.state.borrow().held_scroll_key == Some(key)
    {
        let _call_in = scrolling.call_in(None);
        scrolling.release_held_scroll_key();
    }
}
