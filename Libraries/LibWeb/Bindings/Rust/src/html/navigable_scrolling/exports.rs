/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points C++ calls with a navigable's cell of scrolls.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::{CssPixels, FfiCssPixelPoint};
use libcompositing_rust::scrolling::USER_SCROLL_SETTLE_DELAY;
use libcompositing_rust::scrolling::{ScrollAnimationKind, ScrollRequest};
use libipc_rust::wire::{Decoder, Encoder};
use libjs_rust::api::EmbedderCell;

use super::adopt::FfiAsyncScrollUpdates;
use super::gestures::ScrollGesturePhase;
use super::perform::ScrollOfScrollingBox;
use super::{
    CompositorScrollRequest, Deadline, NavigableFacts, NavigableScrolling, NodeCell, NodeKind, NodeSlotId,
    ScrollBehavior, ScrollBox, ScrollKind, ScrollRequestState, ScrollTrigger, ScrollingWork, SnapPositionSelection,
    SnapSelectionStrategyType, StableId, UserScrollGestureHold, UserScrollInput, create, point, queue_resolution_of,
    subtract,
};
use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::world::StoredPromise;

type Scrolling = EmbedderCell<NavigableScrolling>;

fn layout_box(document: &NodeCell, slot: u32) -> ScrollBox<'_> {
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

/// Makes the cell of the scrolls of the navigable, which the navigable traces. `work` and `input` live as long as it.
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
    input: &mut *mut UserScrollInput,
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
    *input = scrolling.input.as_ptr();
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

/// Scrolls the viewport for no element, in which case the navigable must have an active document.
///
/// # Safety
///
/// `element` must be a live element or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_perform_a_scroll(
    scrolling: &Scrolling,
    element: *mut c_void,
    element_id: i64,
    position: FfiCssPixelPoint,
    behavior: ScrollBehavior,
    has_relative_displacement: bool,
    relative_displacement: FfiCssPixelPoint,
) -> NonNull<c_void> {
    let _call_in = scrolling.call_in(None);
    let relative_displacement = has_relative_displacement.then(|| relative_displacement.into());
    let promise = if element.is_null() {
        scrolling.perform_a_scroll_of_the_viewport(
            position.into(),
            behavior,
            ScrollTrigger::Programmatic,
            relative_displacement,
            ScrollKind::Absolute,
            ScrollAnimationKind::SmoothScroll,
        )
    } else {
        // SAFETY: Guaranteed by the caller.
        let element = unsafe { CppCell::from_raw(element) };
        scrolling
            .perform_a_scroll_of_a_scrolling_box(
                StableId::of(element_id, NodeKind::Element),
                &ScrollOfScrollingBox {
                    position: position.into(),
                    behavior,
                    associated_element: Some(element),
                    relative_displacement,
                    ..ScrollOfScrollingBox::default()
                },
            )
            .promise
    };
    promise.raw().as_non_null().cast()
}

/// # Safety
///
/// `slots` must hold `count` rows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_first_box_a_continued_scroll_step_moves(
    scrolling: &Scrolling,
    document: &NodeCell,
    slots: *const u32,
    count: usize,
    delta: FfiCssPixelPoint,
    animation_kind: ScrollAnimationKind,
) -> usize {
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    let slots = unsafe { ak::slice_from_raw_parts(slots, count) };
    slots
        .iter()
        .position(|slot| {
            scrolling.continued_scroll_step_moves(layout_box(document, *slot), delta.into(), animation_kind)
        })
        .unwrap_or(count)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_scroll_scrolling_box_by_delta(
    scrolling: &Scrolling,
    document: &NodeCell,
    slot: u32,
    delta: FfiCssPixelPoint,
    scroll_kind: ScrollKind,
    animation_kind: ScrollAnimationKind,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.scroll_scrolling_box_by_delta(layout_box(document, slot), delta.into(), scroll_kind, animation_kind)
}

/// The navigable must have an active document.
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_scroll_viewport_by_delta(
    scrolling: &Scrolling,
    delta: FfiCssPixelPoint,
    scroll_kind: ScrollKind,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.scroll_viewport_by_delta(
        delta.into(),
        ScrollBehavior::Smooth,
        scroll_kind,
        ScrollAnimationKind::Keyboard,
    )
}

/// # Safety
///
/// `slots` must point at `count` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_perform_a_scroll_step_for_key_input(
    scrolling: &Scrolling,
    document: &NodeCell,
    slots: *const u32,
    count: usize,
    delta: FfiCssPixelPoint,
    strategy_type: SnapSelectionStrategyType,
) -> bool {
    let _call_in = scrolling.call_in(None);
    // SAFETY: Guaranteed by the caller.
    let slots = unsafe { ak::slice_from_raw_parts(slots, count) };
    let delta = delta.into();
    let Some(slot) = slots.iter().find(|slot| {
        scrolling.continued_scroll_step_moves(layout_box(document, **slot), delta, ScrollAnimationKind::Keyboard)
    }) else {
        return false;
    };
    scrolling.perform_a_scroll_step_for_key_input(layout_box(document, *slot), delta, strategy_type)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_perform_a_snapped_scroll_for_key_input(
    scrolling: &Scrolling,
    document: &NodeCell,
    slot: u32,
    delta: FfiCssPixelPoint,
    strategy_type: SnapSelectionStrategyType,
    scroll_kind: ScrollKind,
) -> bool {
    let _call_in = scrolling.call_in(None);
    scrolling.perform_a_snapped_scroll_for_key_input(
        layout_box(document, slot),
        delta.into(),
        strategy_type,
        scroll_kind,
    )
}

/// The caller destroys the hold with web_navigable_scrolling_destroy_user_scroll_gesture_hold().
#[unsafe(no_mangle)]
pub extern "C" fn web_navigable_scrolling_create_user_scroll_gesture_hold(
    scrolling: &Scrolling,
    takes_over_momentum: bool,
) -> NonNull<UserScrollGestureHold> {
    NonNull::from(Box::leak(UserScrollGestureHold::new(
        scrolling.this(),
        takes_over_momentum,
    )))
}

/// # Safety
///
/// `hold` must be a hold that web_navigable_scrolling_create_user_scroll_gesture_hold() made, which nothing lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_destroy_user_scroll_gesture_hold(
    hold: NonNull<UserScrollGestureHold>,
) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(hold.as_ptr()) });
}

/// Scrolls the box by user input, which keeps its gesture going even where it does not move the box.
///
/// # Safety
///
/// `hold` must be a live hold that web_navigable_scrolling_create_user_scroll_gesture_hold() made, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_navigable_scrolling_scroll_box_by_user_input(
    scrolling: &Scrolling,
    hold: Option<NonNull<UserScrollGestureHold>>,
    document: &NodeCell,
    slot: u32,
    delta_x: f64,
    delta_y: f64,
) -> bool {
    let _call_in = scrolling.call_in(None);
    let scrolling_box = layout_box(document, slot);
    if let Some(hold) = hold
        && let Some(id) = scrolling_box.facts().stable_id
    {
        // SAFETY: Guaranteed by the caller.
        unsafe { hold.as_ref() }.hold(id);
    }
    scrolling.note_user_scroll_input_intent(SnapSelectionStrategyType::EndPosition);
    let facts = scrolling_box.facts();
    // A scroll by nothing is not user input: it neither takes over a scroll in flight nor keeps a gesture going.
    if !facts.has_committed_box || (delta_x == 0.0 && delta_y == 0.0) {
        return false;
    }
    let (Some(id), Some(document)) = (facts.stable_id, scrolling.active_document()) else {
        return false;
    };
    let before = facts.scroll_offset;
    scrolling.abort_in_flight_smooth_scrolls_taken_over_by_user_input(id, before);
    let offset = point(
        before.x + CssPixels::nearest_value_for(delta_x),
        before.y + CssPixels::nearest_value_for(delta_y),
    );
    if !scrolling.set_scroll_offset(scrolling_box, offset, CompositorScrollRequest::UserInputJump) {
        scrolling.extend_user_scroll_gesture_of(id);
        return false;
    }
    document.record_relative_scroll(id, subtract(scrolling_box.facts().scroll_offset, before));
    scrolling.note_user_scroll_gesture_of(id, Some(before), true, SnapPositionSelection::AtGestureEnd);
    true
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
