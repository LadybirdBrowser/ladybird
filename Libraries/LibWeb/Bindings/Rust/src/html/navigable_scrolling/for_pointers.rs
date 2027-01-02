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
use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libcompositing_rust::node_slot_id::NodeSlotId;
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;
use libcompositing_rust::scrolling::{AsyncScrollNodeStableID, CompositorContextId, USER_SCROLL_SETTLE_DELAY};
use libjs_rust::api::Gc;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::cssom_view::{KeyScroll, ScrollBox, ScrollLayoutUpdate};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::html::key_input::is_scroll_key;
use libweb_rust::html::navigable::LocalNavigableRef;

use super::gestures::ScrollGesturePhase;
use super::{Deadline, ScrollingRef, exports, on_main_thread, scrolling_of_document};

fn with_scrolling<R>(document: &NodeCell, body: impl FnOnce(&ScrollingRef) -> R) -> Option<R> {
    let scrolling = scrolling_of_document(document)?;
    let _call_in = scrolling.call_in();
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
        let _call_in = scrolls.call_in();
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
        let _call_in = scrolling.call_in();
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
        let _call_in = self.0.call_in();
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
        let _call_in = scrolling.call_in();
        // The compositor latched the gesture to the box it scrolls before it handed the event on.
        if let Some(latched_scroller) = latched_scroller {
            scrolling.hold_with(|state| &state.wheel_user_scroll_gesture_hold, latched_scroller);
        }
        let expiry = (!gesture_lasts_until_fingers_lift).then(|| MonotonicTime::now() + USER_SCROLL_SETTLE_DELAY);
        scrolling.set_deadline(Deadline::WheelUserScrollGestureHoldExpiry, expiry);
    }

    /// The last scroll request made for each scroller of the chain, which the step the page lets through comes after.
    pub(crate) fn note_step_let_through(&self, scroll_chain: &[AsyncScrollNodeStableID]) -> Vec<u64> {
        let _call_in = self.0.call_in();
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
        let _call_in = self.0.call_in();
        let viewport = ScrollBox::of_node(start.cx, start.document, start.document);
        self.0.scroll_by_wheel_step(start, viewport, delta.0, delta.1)
    }
}

pub(crate) fn adopt_offsets_of_compositor(document: &NodeCell) {
    // SAFETY: The document is live.
    unsafe { web_page_adopt_async_scroll_offsets(document) };
}

fn local_documents_from(document: &NodeCell) -> impl Iterator<Item = (LocalNavigableRef, NodeRef)> {
    let start = dom_bindings::document_node_navigable(on_main_thread(), document).and_then(|nav| nav.as_local());
    // FIXME: Pass unused scroll keys on to a parent hosted in another process.
    core::iter::successors(start, |nav| nav.parent()?.as_local()).map_while(|nav| Some((nav, nav.active_document()?)))
}

/// The default action of a key that scrolls from `scroll_target` in `document`, the active document of a navigable,
/// and can pass on to its ancestors. The key keeps the gesture of each box it scrolls in progress until it's released.
pub(crate) fn scroll_for_key(document: &NodeCell, scroll_target: Option<&NodeCell>, key: u32, scroll: KeyScroll) {
    let cx = on_main_thread();
    if !dom_bindings::is_in_an_active_document(cx, document) {
        return;
    }
    let mut child: Option<LocalNavigableRef> = None;
    for (navigable, active) in local_documents_from(document) {
        if navigable.has_been_destroyed() || !dom_bindings::document_is_fully_active(cx, active.cell()) {
            return;
        }
        let Some(scrolling) = scrolling_of_document(active.cell()) else {
            return;
        };
        let _call_in = scrolling.call_in();
        let Some(document) = scrolling.active_document() else {
            return;
        };
        scrolling.update_layout_for_scroll(&document, ScrollLayoutUpdate::KeyScroll);
        let layout_box = |node: &NodeCell| ScrollBox::of_node(cx, active.cell(), node);
        let Some(viewport) = layout_box(active.cell()) else {
            return;
        };
        // Only the original scroll target falls back to the document's box when it has no box of its own.
        let start = if let Some(child) = child {
            let Some(start) = child
                .container()
                .filter(|container| container.document() == active)
                .and_then(|container| layout_box(container.cell()))
            else {
                return;
            };
            start
        } else {
            scroll_target.and_then(layout_box).unwrap_or(viewport)
        };
        let can_pass_on = key != KeyCode::Key_Space as u32 && navigable.parent().is_some();
        if scrolling.scroll_for_key(start, viewport, key, scroll, can_pass_on) {
            return;
        }
        child = Some(navigable);
    }
}

/// Ends the scroll gestures that holding `key` keeps in progress in the navigable of `document` and its ancestors.
pub(crate) fn release_scroll_key(document: &NodeCell, key: u32) {
    if !is_scroll_key(key) {
        return;
    }
    for (_, active) in local_documents_from(document) {
        if let Some(scrolling) = scrolling_of_document(active.cell())
            && scrolling.state.borrow().held_scroll_key == Some(key)
        {
            let _call_in = scrolling.call_in();
            scrolling.release_held_scroll_key();
        }
    }
}
