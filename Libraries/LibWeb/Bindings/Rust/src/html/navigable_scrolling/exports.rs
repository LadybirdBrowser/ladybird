/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points C++ calls with a navigable's cell of scrolls.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::{FfiCssPixelPoint, FfiCssPixelRect};
use libcompositing_rust::scrolling::ScrollRequest;
use libcompositing_rust::scrolling::USER_SCROLL_SETTLE_DELAY;
use libipc_rust::wire::{Decoder, Encoder};
use libjs_rust::api::{EmbedderCell, Value, Vm};
use libweb_rust::dom::cssom_view::{self, KeyScroll};

use super::adopt::FfiAsyncScrollUpdates;
use super::gestures::ScrollGesturePhase;
use super::{
    CompositorScrollRequest, Deadline, NavigableFacts, NavigableScrolling, NodeCell, NodeSlotId, ScrollBehavior,
    ScrollBox, ScrollRequestState, ScrollTrigger, ScrollingWork, SnapPositionSelection, SnapSelectionStrategyType,
    StableId, create, on_main_thread, queue_resolution_of, scrolling_of_document,
};
use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::StoredPromise;

type Scrolling = EmbedderCell<NavigableScrolling>;

pub(super) fn layout_box(document: &NodeCell, slot: u32) -> ScrollBox<'_> {
    ScrollBox {
        cx: super::on_main_thread(),
        document,
        slot: NodeSlotId { index: slot },
    }
}

/// # Safety
///
/// `document` and `visual_viewport` must be a live document and its visual viewport, or both null.
unsafe fn document(document: *mut c_void, visual_viewport: *mut c_void) -> Option<super::Document> {
    // SAFETY: Guaranteed by the caller.
    (!document.is_null()).then(|| unsafe {
        super::Document {
            cell: CppCell::from_raw(document),
            visual_viewport: CppCell::from_raw(visual_viewport),
        }
    })
}

/// Makes the cell of the scrolls of the navigable, which the navigable traces. `work` lives as long as it.
///
/// # Safety
///
/// `navigable` must be a live HTML::LocalNavigable, and `active_document` its active document with its visual viewport
/// or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_create(
    navigable: NonNull<c_void>,
    active_document: *mut c_void,
    visual_viewport: *mut c_void,
    work: &mut *const ScrollingWork,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let (vm, navigable, active_document) = unsafe {
        (
            vm_of_cell(navigable.as_ptr()),
            CppCell::from_raw(navigable.as_ptr()),
            document(active_document, visual_viewport),
        )
    };
    let scrolling = create(vm, navigable, active_document);
    *work = scrolling.work.as_ptr();
    scrolling.as_non_null().cast()
}

/// # Safety
///
/// `document` must be the navigable's new active document with its visual viewport, or both null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_set_active_document(
    scrolling: &Scrolling,
    document: *mut c_void,
    visual_viewport: *mut c_void,
) {
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    *scrolling.active_document.borrow_mut(scrolling.vm()) = unsafe { self::document(document, visual_viewport) };
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_store_scroll_offset(
    scrolling: &Scrolling,
    id: StableId,
    offset: FfiCssPixelPoint,
    request: CompositorScrollRequest,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.store_scroll_offset(id, offset.into(), request)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_did_store_viewport_scroll_offset(
    scrolling: &Scrolling,
    id: StableId,
    request: CompositorScrollRequest,
    moved: bool,
) {
    let _call_in = scrolling.call_in(None);
    if moved {
        let request = match request {
            CompositorScrollRequest::ProgrammaticJumpEvenIfUnmoved => CompositorScrollRequest::ProgrammaticJump,
            request => request,
        };
        scrolling.did_store_scroll_offset(id, request);
    } else if request == CompositorScrollRequest::ProgrammaticJumpEvenIfUnmoved && scrolling.has_compositor_context() {
        scrolling.request_scroll_jump(id, ScrollTrigger::Programmatic);
    }
}

/// Answers whether the re-snap waits for a scroll or a gesture of the box to settle.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_re_snap(
    scrolling: &Scrolling,
    document: &NodeCell,
    slot: u32,
    focused_node: Option<&NodeCell>,
    targeted_element: Option<&NodeCell>,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.re_snap(layout_box(document, slot), focused_node, targeted_element)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_extend_user_scroll_gesture_of(scrolling: &Scrolling, id: StableId) {
    let _call_in = scrolling.call_in(None);
    scrolling.extend_user_scroll_gesture_of(id);
}

/// `updates` are the offsets the compositor holds now, which a wheel step it just took may have moved ahead of any
/// rendering update.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_note_wheel_event(
    scrolling: &Scrolling,
    facts: &NavigableFacts,
    updates: Option<&FfiAsyncScrollUpdates<'_>>,
    notes_phase: bool,
    phase: ScrollGesturePhase,
    intent: SnapSelectionStrategyType,
) {
    let _call_in = scrolling.call_in(Some(facts));
    if let Some(updates) = updates {
        scrolling.adopt_async_scroll_updates(updates);
    }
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

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_note_user_scroll_gesture_phase(
    scrolling: &Scrolling,
    phase: ScrollGesturePhase,
) {
    let _call_in = scrolling.call_in(None);
    scrolling.note_user_scroll_gesture_phase(phase);
}

/// Only a navigable with a hold of the gesture of its wheel input needs this called, see ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_did_handle_wheel_event(
    scrolling: &Scrolling,
    gesture_lasts_until_fingers_lift: bool,
) {
    let _call_in = scrolling.call_in(None);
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
    // The compositor latched the gesture to the box it scrolls before it handed the event on.
    if let Some(latched_scroller) = latched_scroller {
        scrolling.hold_with(|state| &state.wheel_user_scroll_gesture_hold, latched_scroller);
    }
    let expiry = (!gesture_lasts_until_fingers_lift).then(|| MonotonicTime::now() + USER_SCROLL_SETTLE_DELAY);
    scrolling.set_deadline(Deadline::WheelUserScrollGestureHoldExpiry, expiry);
}

/// Answers the last scroll request made for each box, which the wheel step the page lets through comes after.
///
/// # Safety
///
/// The arrays must hold `count` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_note_wheel_step_let_through(
    scrolling: &Scrolling,
    scroll_chain: *const StableId,
    last_scroll_request_ids: *mut u64,
    count: usize,
) {
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    let (scroll_chain, last_scroll_request_ids) = unsafe {
        (
            ak::slice_from_raw_parts(scroll_chain, count),
            ak::slice_from_raw_parts_mut(last_scroll_request_ids, count),
        )
    };
    let mut state = scrolling.state.borrow_mut();
    state.last_scroll_request_id_before_wheel_step = state.last_scroll_request_id;
    for (id, last_scroll_request_id) in scroll_chain.iter().zip(last_scroll_request_ids.iter_mut()) {
        *last_scroll_request_id = state
            .scroll_request_states
            .get(id)
            .map_or(0, |request_state| request_state.last_request_id);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_follow_async_scroll_operation(
    scrolling: &Scrolling,
    operation_id: u64,
    followed_before: Option<&Scrolling>,
    followed_operation_id: u64,
) {
    let _call_in = scrolling.call_in(None);
    if let Some(followed_before) = followed_before {
        let mut state = followed_before.state.borrow_mut();
        state
            .async_scroll_operations_with_expected_wait
            .remove(&followed_operation_id);
    }
    let mut state = scrolling.state.borrow_mut();
    state
        .async_scroll_operations_with_expected_wait
        .insert(operation_id, false);
}

/// # Safety
///
/// `promise` must be a live WebIDL::Promise.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_wait_for_async_scroll_operation(
    scrolling: &Scrolling,
    operation_id: u64,
    promise: *mut c_void,
    navigable_is_gone: bool,
) {
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    let promise = StoredPromise::from(unsafe { crate::bindings::promise::promise_from_abi(promise) });
    if navigable_is_gone {
        queue_resolution_of(scrolling.vm(), promise);
        return;
    }

    let ended = scrolling
        .state
        .borrow_mut()
        .async_scroll_operations_with_expected_wait
        .remove(&operation_id);
    if ended == Some(true) {
        queue_resolution_of(scrolling.vm(), promise);
        return;
    }

    // The compositor may have reported the scroll it started for this operation already, which registered it here.
    scrolling.ensure_pending_async_scroll_operation(operation_id, |pending| pending.promises.push(promise));
}

/// # Safety
///
/// `append` must take a WebIDL::Promise for `receiver`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_wait_for_wheel_scrolls(
    scrolling: &Scrolling,
    receiver: *mut c_void,
    append: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let _call_in = scrolling.call_in(None);
    scrolling.wait_for_wheel_scrolls(&mut |promise| {
        // SAFETY: Guaranteed by the caller.
        unsafe { append(receiver, promise.as_ptr().cast()) };
    });
}

/// Only updates that change something need this called, see ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_adopt_async_scroll_updates(
    scrolling: &Scrolling,
    facts: &NavigableFacts,
    updates: &FfiAsyncScrollUpdates<'_>,
) {
    let _call_in = scrolling.call_in(Some(facts));
    scrolling.adopt_async_scroll_updates(updates);
}

/// Only a navigable with such work needs this called, see ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_run_scrolls_for_rendering_update(
    scrolling: &Scrolling,
    facts: &NavigableFacts,
    updates: Option<&FfiAsyncScrollUpdates<'_>>,
) {
    let _call_in = scrolling.call_in(Some(facts));
    scrolling.process_main_thread_smooth_scrolls();
    if let Some(updates) = updates {
        scrolling.adopt_async_scroll_updates(updates);
    }
    if core::mem::take(&mut scrolling.state.borrow_mut().scroll_sequences_may_have_completed) {
        scrolling.end_completed_scroll_sequences();
    }
}

/// Only a navigable with gestures that await layout needs this called, see ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_snap_user_scroll_gestures_that_awaited_layout(scrolling: &Scrolling) {
    let _call_in = scrolling.call_in(None);
    let mut any_gesture_awaited_layout = false;
    let mut sequences = scrolling.sequences.borrow_mut(scrolling.vm());
    let gestures = sequences
        .iter_mut()
        .filter_map(|sequence| sequence.user_gesture.as_mut());
    for gesture in gestures.filter(|gesture| gesture.awaits_layout_for_snapping) {
        gesture.awaits_layout_for_snapping = false;
        gesture.waited_for_layout_for_snapping = true;
        any_gesture_awaited_layout = true;
    }
    drop(sequences);
    if any_gesture_awaited_layout {
        scrolling.end_completed_scroll_sequences();
    }
}

/// Only a navigable with a scroll of the user's in flight needs this called, see ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_leave_hover_update_to_end_of_user_scroll(scrolling: &Scrolling) -> bool {
    let _call_in = scrolling.call_in(None);
    // A user's scroll of a document this navigable no longer shows may never be reported as ended, since its scroll
    // node is gone: It holds back no hover of the active document.
    let Some(document) = scrolling.active_document() else {
        return false;
    };
    let mut index = 0;
    let holds_back_hover = loop {
        let user_scroll_id = {
            let pending_operations = scrolling.pending_async_scroll_operations.borrow();
            let Some(pending) = pending_operations.get(index) else {
                break false;
            };
            (pending.trigger == ScrollTrigger::UserInput).then_some(pending.stable_node_id)
        };
        if let Some(id) = user_scroll_id
            && id.is_none_or(|id| document.scroll_event_target(id).is_some())
        {
            break true;
        }
        index += 1;
    };
    if !holds_back_hover {
        return false;
    }
    scrolling.schedule_hover_update_after_async_scroll();
    true
}

/// Why the navigable lets go of its scrolls. Laid out as HTML::ScrollingTeardown.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "only C++ passes most of them"))]
pub enum ScrollingTeardown {
    /// Only the hover update waiting for a scroll to stop is let go of, ahead of the rest.
    HoverUpdate,
    Destroyed,
    RemovedFromAllLocalNavigables,
    DocumentReplaced,
    CompositorProcessReconnected,
    /// Only the key that scrolled last is let go of, as it is released.
    HeldScrollKey,
    AutoScroll,
    MiddleButtonScroll,
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_tear_down(scrolling: &Scrolling, teardown: ScrollingTeardown) {
    let _call_in = scrolling.call_in(None);
    match teardown {
        ScrollingTeardown::HoverUpdate => scrolling.cancel_hover_update_after_async_scroll(),
        ScrollingTeardown::Destroyed | ScrollingTeardown::RemovedFromAllLocalNavigables => {
            if teardown == ScrollingTeardown::Destroyed {
                scrolling.state.borrow_mut().has_been_destroyed = true;
            }
            scrolling.resolve_all_pending_async_scroll_operations();
            scrolling.cancel_scroll_sequences();
        }
        ScrollingTeardown::DocumentReplaced => {
            scrolling.cancel_hover_update_after_async_scroll();
            scrolling.cancel_scroll_sequences();
        }
        ScrollingTeardown::HeldScrollKey => scrolling.release_held_scroll_key(),
        ScrollingTeardown::AutoScroll => scrolling.stop_auto_scroll(),
        ScrollingTeardown::MiddleButtonScroll => scrolling.stop_middle_button_scroll(),
        ScrollingTeardown::CompositorProcessReconnected => {
            scrolling.resolve_all_pending_async_scroll_operations();
            // A new compositor process has applied none of the scrolls this navigable asked the old one for.
            let mut state = scrolling.state.borrow_mut();
            state.scroll_request_states.clear();
            state.compositor_user_input_scroll_counts.clear();
            state.compositor_context_user_input_scroll_count = 0;
        }
    }
}

/// Encodes the requests to go with the frame being sealed as a `Vector<Compositing::ScrollRequest>`, in the order of
/// their ids, which count up as the requests are made. The bytes stay there until the next call into the cell. Only a navigable with such requests needs this called, see
/// ScrollingWork.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_take_unsent_scroll_requests(
    scrolling: &Scrolling,
    bytes: &mut *const u8,
    size: &mut usize,
) {
    let _call_in = scrolling.call_in(None);
    let mut state = scrolling.state.borrow_mut();
    let mut requests: Vec<ScrollRequest> = state
        .scroll_request_states
        .values_mut()
        .filter_map(|request_state| request_state.unsent_request.take())
        .collect();
    requests.sort_unstable_by_key(|request| request.request_id);
    let mut encoder = Encoder::with_bytes(core::mem::take(&mut state.encoded_scroll_requests));
    encoder.encode_size(requests.len()).expect("the requests are few");
    for request in requests {
        encoder
            .encode_owned(request)
            .expect("scroll requests hold no attachment");
    }
    state.encoded_scroll_requests = encoder.finish().0;
    *bytes = state.encoded_scroll_requests.as_ptr();
    *size = state.encoded_scroll_requests.len();
}

/// A frame that went nowhere gives its requests back to be sent with the next one, ahead of anything asked for since.
///
/// # Safety
///
/// `bytes` must point to `size` bytes or be null with `size` 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_give_back_unsent_scroll_requests(
    scrolling: &Scrolling,
    bytes: *const u8,
    size: usize,
) {
    if size == 0 {
        return;
    }
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    let bytes = unsafe { ak::slice_from_raw_parts(bytes, size) };
    let scroll_requests: Vec<ScrollRequest> = Decoder::new(bytes, std::iter::empty())
        .decode()
        .expect("the scroll requests were encoded here");
    let gave_back_any = !scroll_requests.is_empty();
    {
        let mut state = scrolling.state.borrow_mut();
        for mut scroll_request in scroll_requests {
            let request_state: &mut ScrollRequestState = state
                .scroll_request_states
                .entry(StableId::from(scroll_request.stable_node_id))
                .or_default();
            if let Some(later) = request_state.unsent_request.take() {
                scroll_request.fold_later(later);
            }
            request_state.unsent_request = Some(scroll_request);
        }
    }
    if gave_back_any && let Some(document) = scrolling.active_document() {
        scrolling.request_frame(Some(&document));
    }
}

/// Performs a scroll of `element` to `position` with `behavior`, where its document has a navigable, as for the
/// displacement of a scrollBy() call where `relative_displacement` says so, and resolves `promise`, a promise or null,
/// with the promise that returns, or else resolves it.
///
/// # Safety
///
/// The element and the promise must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_element_perform_a_scroll(
    element: &NodeCell,
    position: &FfiCssPixelPoint,
    behavior: ScrollBehavior,
    relative_displacement: Option<&FfiCssPixelPoint>,
    promise: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let promise = (!promise.is_null()).then(|| StoredPromise::from(unsafe { promise_from_abi(promise) }));
    let document = cssom_view::node_document(on_main_thread(), element);
    // SAFETY: The node document of a live element is live.
    let Some(scrolling) = scrolling_of_document(unsafe { document.as_ref() }) else {
        if let Some(promise) = promise {
            promise.resolve(vm, Value::UNDEFINED);
        }
        return;
    };
    // SAFETY: The element is live.
    let cell = unsafe { CppCell::from_raw((&raw const *element).cast_mut().cast()) };
    let element = Some((cell, cssom_view::unique_id_of(on_main_thread(), element)));
    let relative_displacement = relative_displacement.map(|displacement| (*displacement).into());
    let scroll_promise = scrolling.perform_a_scroll(element, (*position).into(), behavior, relative_displacement);
    if let Some(promise) = promise {
        promise.resolve(vm, scroll_promise);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_viewport_page_step(document: &NodeCell) -> f64 {
    ScrollBox::of_node(on_main_thread(), document, document)
        .map_or(0.0, |viewport| viewport.page_scroll_distance().to_double())
}

/// The default action of a key that scrolls `document`, the active document, from `scroll_target`, which keeps the
/// gesture of each box it scrolls in progress until it is released.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_scroll_for_key(
    scrolling: &Scrolling,
    document: &NodeCell,
    scroll_target: Option<&NodeCell>,
    key: u32,
    scroll: KeyScroll,
) {
    let _call_in = scrolling.call_in(None);
    scrolling.scroll_for_key(document, scroll_target, key, scroll);
}

/// Scrolls by a wheel step from the box in the row `slot` that the compositor knows no scroller for.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_scroll_by_wheel_step(
    scrolling: &Scrolling,
    document: &NodeCell,
    slot: u32,
    delta_x: f64,
    delta_y: f64,
    performed_default_action: &mut bool,
) {
    let _call_in = scrolling.call_in(None);
    let viewport = ScrollBox::of_node(super::on_main_thread(), document, document);
    scrolling.scroll_by_wheel_step(
        layout_box(document, slot),
        viewport,
        delta_x,
        delta_y,
        performed_default_action,
    );
}

/// Starts an auto scroll of the selection whose caret is in the box in the row `caret_slot` of `document`.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_start_auto_scroll(
    scrolling: &Scrolling,
    document: &NodeCell,
    caret_slot: u32,
) {
    let _call_in = scrolling.call_in(None);
    scrolling.start_auto_scroll(layout_box(document, caret_slot));
}

/// Moves `mouse` to where the pointer of the selection the auto scroll scrolls for goes.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_move_auto_scroll_pointer(
    scrolling: &Scrolling,
    mouse: &mut FfiCssPixelPoint,
) {
    let _call_in = scrolling.call_in(None);
    *mouse = scrolling.move_auto_scroll_pointer((*mouse).into()).into();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_auto_scroll_scrollport(
    scrolling: &Scrolling,
    rect: &mut FfiCssPixelRect,
) -> bool {
    let _call_in = scrolling.call_in(None);
    let Some(scrollport) = scrolling.auto_scroll_scrollport() else {
        return false;
    };
    *rect = scrollport.into();
    true
}

/// Runs a tick of the auto scroll and the middle button scroll, and answers whether to extend the selection to
/// `selection_point` after the auto scroll scrolled.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_run_auto_scrolls(
    scrolling: &Scrolling,
    frame_timestamp: f64,
    is_handling_mouse_selection: bool,
    selection_point: &mut FfiCssPixelPoint,
) -> bool {
    let _call_in = scrolling.call_in(None);
    let Some(point) = scrolling.run_auto_scrolls(frame_timestamp, is_handling_mouse_selection) else {
        return false;
    };
    *selection_point = point.into();
    true
}

/// Starts a middle button scroll from the box in the row `hit_slot` of `document`, and answers whether it found a
/// scroller around it.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_start_middle_button_scroll(
    scrolling: &Scrolling,
    document: &NodeCell,
    hit_slot: u32,
    origin: &FfiCssPixelPoint,
    screen_origin: &FfiCssPixelPoint,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.start_middle_button_scroll(
        document,
        layout_box(document, hit_slot),
        (*origin).into(),
        (*screen_origin).into(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_move_middle_button_scroll_pointer(
    scrolling: &Scrolling,
    screen_position: &FfiCssPixelPoint,
) {
    let _call_in = scrolling.call_in(None);
    scrolling.move_middle_button_scroll_pointer((*screen_position).into());
}

/// How the visual viewport is zoomed. Laid out as HTML::VisualViewportZoom.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VisualViewportZoom {
    #[cfg_attr(web_idl_bindings, expect(dead_code, reason = "only C++ passes it"))]
    Reset,
    ByPinch,
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_zoom_visual_viewport(
    scrolling: &Scrolling,
    zoom: VisualViewportZoom,
    position: FfiCssPixelPoint,
    scale_delta: f64,
) {
    let _call_in = scrolling.call_in(None);
    let Some(document) = scrolling.active_document() else {
        return;
    };
    let visual_viewport = document.visual_viewport();
    let offset_before_zoom = visual_viewport.offset();
    if zoom == VisualViewportZoom::ByPinch {
        visual_viewport.zoom(position.into(), scale_delta);
    } else {
        visual_viewport.reset();
    }
    let id = document.visual_viewport_id();
    scrolling.did_store_scroll_offset(id, CompositorScrollRequest::ProgrammaticJump);
    // SAFETY: The navigable is live.
    unsafe { super::web_navigable_scrolling_decode_images_of_shown_documents_at_sizes_drawn(scrolling.navigable()) };
    if zoom == VisualViewportZoom::ByPinch && visual_viewport.offset() != offset_before_zoom {
        scrolling.note_user_scroll_gesture_of(id, None, true, SnapPositionSelection::AtGestureEnd);
    }
}
