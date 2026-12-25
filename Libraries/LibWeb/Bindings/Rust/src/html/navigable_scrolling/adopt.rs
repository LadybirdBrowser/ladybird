/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the compositor scrolled a navigable's boxes, which the navigable adopts before each rendering update.

use ak::Span;
use ak::time::{Duration, MonotonicTime};
use core::mem::MaybeUninit;
use core::ptr::NonNull;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::scrolling::{ScrollAnimationKind, StartedUserScroll};
use libgfx_rust::FloatPoint;
use libipc_rust::wire::Decoder;
use smallvec::SmallVec;

use super::{
    CompositorScrollRequest, Deadline, Document, NavigableScrolling, NodeKind, ScrollTrigger, SnapPositionSelection,
    SnapSelectionStrategyType, StableId, UserScrollGestureHold,
};

/// Laid out as AK::Optional<float>.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct FfiOptionalFloat {
    value: MaybeUninit<f32>,
    has_value: bool,
}

/// Laid out as Compositing::AsyncScrollOffset.
#[repr(C)]
pub(crate) struct FfiAsyncScrollOffset {
    stable_node_id: StableId,
    compositor_scroll_offset: FloatPoint,
    last_relative_scroll_delta: FloatPoint,
    device_pixels_per_css_pixel: f64,
    visual_viewport_scale: FfiOptionalFloat,
    applied_scroll_request_id: u64,
    user_input_scroll_count: u64,
}

/// Laid out as Compositing::AppliedScrollRequest.
#[repr(C)]
pub(crate) struct FfiAppliedScrollRequest {
    pub(super) stable_node_id: StableId,
    pub(super) request_id: u64,
    pub(super) moved_the_box: bool,
}

/// A Compositing::PendingAsyncScrollUpdates that C++ lends for the call it passes it to. The scrolls the compositor
/// started are IPC-encoded as a `Vector<Compositing::StartedUserScroll>`, and their bytes are empty when it started
/// none.
#[repr(C)]
pub(crate) struct FfiAsyncScrollUpdates<'a> {
    has_document_id: bool,
    document_id: i64,
    context_user_input_scroll_count: u64,
    has_wheel_latched_scroller: bool,
    wheel_latched_scroller: StableId,
    scroll_offsets: Span<'a, FfiAsyncScrollOffset>,
    completed_operation_ids: Span<'a, u64>,
    operation_ids_taken_over_by_user_input: Span<'a, u64>,
    applied_scroll_requests: Span<'a, FfiAppliedScrollRequest>,
    boxes_in_user_scroll_gesture: Span<'a, StableId>,
    boxes_whose_user_scroll_gesture_ended: Span<'a, StableId>,
    encoded_started_user_scrolls: Span<'a, u8>,
}

const HOVER_UPDATE_AFTER_ASYNC_SCROLL_DELAY: Duration = Duration::from_milliseconds(100);

fn async_scroll_offset_to_css_pixels(offset: FloatPoint, device_pixels_per_css_pixel: f64) -> CssPixelPoint {
    super::point(
        CssPixels::nearest_value_for(f64::from(offset.x) / device_pixels_per_css_pixel),
        CssPixels::nearest_value_for(f64::from(offset.y) / device_pixels_per_css_pixel),
    )
}

impl NavigableScrolling {
    pub(super) fn adopt_async_scroll_updates(&self, updates: &FfiAsyncScrollUpdates<'_>) {
        {
            let mut state = self.state.borrow_mut();
            state.compositor_context_user_input_scroll_count = state
                .compositor_context_user_input_scroll_count
                .max(updates.context_user_input_scroll_count);
        }

        // A gesture the compositor reports for a document that is no longer active ended with that document; updates
        // published before the active document's scroll tree was installed still describe the previous one.
        let document = self.active_document();
        let gesture_belongs_to_active_document = document
            .as_ref()
            .is_some_and(|document| updates.has_document_id && updates.document_id == document.id());
        if gesture_belongs_to_active_document {
            self.state.borrow_mut().compositor_wheel_latched_scroller = updates
                .has_wheel_latched_scroller
                .then_some(updates.wheel_latched_scroller);
        }

        // The hold mirrors the boxes whose gesture the compositor's own input keeps going. A box is let go of, and a
        // box whose gesture ended is told so, once the scrolls of this update are adopted, so that its gesture ends
        // here rather than once its input deadline passes.
        let boxes_in_user_scroll_gesture = updates.boxes_in_user_scroll_gesture.as_slice();
        if gesture_belongs_to_active_document {
            if self.state.borrow().compositor_user_scroll_gesture_hold.is_none() {
                let hold = UserScrollGestureHold::new(self.this(), false);
                self.state.borrow_mut().compositor_user_scroll_gesture_hold = Some(hold);
            }
            for held_box in boxes_in_user_scroll_gesture {
                self.hold_with(|state| &state.compositor_user_scroll_gesture_hold, *held_box);
            }
        }

        self.adopt_scrolls_of_async_scroll_updates(document.as_ref(), updates);

        if !gesture_belongs_to_active_document {
            return;
        }
        let hold = NonNull::from(
            self.state
                .borrow()
                .compositor_user_scroll_gesture_hold
                .as_deref()
                .expect("the compositor's input holds the boxes of its gestures"),
        );
        // SAFETY: The state owns the hold, which nothing adopting scrolls drops or replaces.
        let hold = unsafe { hold.as_ref() };
        let held_boxes: SmallVec<[StableId; 1]> = hold.held_boxes.borrow().clone();
        for held_box in held_boxes {
            if !boxes_in_user_scroll_gesture.contains(&held_box) {
                hold.release(held_box);
            }
        }
        for ended_box in updates.boxes_whose_user_scroll_gesture_ended.as_slice() {
            self.note_user_scroll_gesture_input_ended(*ended_box);
        }
    }

    fn adopt_scrolls_of_async_scroll_updates(&self, document: Option<&Document>, updates: &FfiAsyncScrollUpdates<'_>) {
        let scroll_offsets = updates.scroll_offsets.as_slice();
        let completed_operation_ids = updates.completed_operation_ids.as_slice();
        let applied_scroll_requests = updates.applied_scroll_requests.as_slice();
        let encoded_started_user_scrolls = updates.encoded_started_user_scrolls.as_slice();
        if scroll_offsets.is_empty()
            && completed_operation_ids.is_empty()
            && encoded_started_user_scrolls.is_empty()
            && applied_scroll_requests.is_empty()
        {
            return;
        }

        let Some(document) = document else {
            for operation_id in completed_operation_ids {
                self.resolve_async_scroll_operation(*operation_id);
            }
            for applied_scroll_request in applied_scroll_requests {
                self.finish_instant_scrolls_answered_by(applied_scroll_request);
            }
            return;
        };

        // https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
        // AD-HOC: The scrolling the compositor process performs on its own is panning and scrollbar thumb dragging,
        //         both of which report where the user's input came to rest, so their offsets settle as absolute scrolls
        //         even though the specification lists a panning gesture among the relative scrolls with both an
        //         intended direction and end position.
        if !scroll_offsets.is_empty() {
            self.note_user_scroll_input_intent(SnapSelectionStrategyType::EndPosition);
        }

        // The compositor process merges the progress of a scroll that user input took over and the delta of that input
        // into one offset per scrolling box, so a box that such input scrolled is recognized from the scroll it ended.
        let user_input_took_over_the_scroll_of = |id: StableId| {
            let taken_over = updates.operation_ids_taken_over_by_user_input.as_slice();
            self.pending_async_scroll_operations
                .borrow()
                .iter()
                .any(|pending| taken_over.contains(&pending.operation_id) && pending.stable_node_id == Some(id))
        };

        // A snap scroll the compositor started is registered before its offsets are adopted, so that they are adopted
        // the way a smooth scroll's are, and before it completes, so that its completion finds it.
        if !encoded_started_user_scrolls.is_empty() {
            let started_user_scrolls: Vec<StartedUserScroll> =
                Decoder::new(encoded_started_user_scrolls, std::iter::empty())
                    .decode()
                    .expect("C++ encodes the scrolls the compositor started");
            for started_user_scroll in &started_user_scrolls {
                self.adopt_started_user_scroll(document, started_user_scroll);
            }
        }

        let page_device_pixels_per_css_pixel = self.facts().device_pixels_per_css_pixel;
        let mut adopted_any_scroll_offset = false;
        for async_scroll_offset in scroll_offsets {
            let id = async_scroll_offset.stable_node_id;
            let user_input_scrolled_the_box = {
                let mut state = self.state.borrow_mut();
                let user_input_scroll_count = state.compositor_user_input_scroll_counts.entry(id).or_insert(0);
                let scrolled = async_scroll_offset.user_input_scroll_count > *user_input_scroll_count;
                *user_input_scroll_count = (*user_input_scroll_count).max(async_scroll_offset.user_input_scroll_count);
                scrolled
            };
            // User input the compositor scrolled the box for keeps the box's gesture going, even where the box stayed
            // put.
            if user_input_scrolled_the_box {
                self.extend_user_scroll_gesture_of(id);
            }

            // What the compositor reported of a box before it applied the last scroll this navigable asked of it
            // describes what that scroll replaced. Once it applied it, the compositor has the box's offset.
            if async_scroll_offset.applied_scroll_request_id < self.last_scroll_request_id_for(id) {
                continue;
            }
            if let Some(request_state) = self.state.borrow_mut().scroll_request_states.get_mut(&id) {
                request_state.awaits_offset_report = false;
            }

            let device_pixels_per_css_pixel = Some(async_scroll_offset.device_pixels_per_css_pixel)
                .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
                .unwrap_or(page_device_pixels_per_css_pixel);
            let css_scroll_offset = async_scroll_offset_to_css_pixels(
                async_scroll_offset.compositor_scroll_offset,
                device_pixels_per_css_pixel,
            );
            let has_in_flight_smooth_scroll = self.has_pending_async_scroll_operation_for(id);

            if id.kind == NodeKind::VisualViewport && id.node_id != document.id() {
                continue;
            }

            // The compositor process reports which of its scrolling was relative, since dragging a scrollbar thumb is
            // not.
            if !has_in_flight_smooth_scroll && id.kind != NodeKind::VisualViewport {
                document.record_relative_scroll(
                    id,
                    async_scroll_offset_to_css_pixels(
                        async_scroll_offset.last_relative_scroll_delta,
                        device_pixels_per_css_pixel,
                    ),
                );
            }

            let scroll_offset_before_scroll = self.scroll_offset_for(id);
            let scale = async_scroll_offset.visual_viewport_scale;
            // SAFETY: An AK::Optional that has a value initialized it.
            let scale = scale.has_value.then(|| unsafe { scale.value.assume_init() });
            let adopted_visual_viewport_scale = id.kind == NodeKind::VisualViewport
                && scale.is_some_and(|scale| self.adopt_compositor_visual_viewport_scale(document, scale));
            let moved_the_box = self.store_scroll_offset(id, css_scroll_offset, CompositorScrollRequest::None);
            adopted_any_scroll_offset |= moved_the_box || adopted_visual_viewport_scale;

            if has_in_flight_smooth_scroll {
                // The input that took the scroll over goes on with the box's sequence as a gesture of its own. So does
                // input the compositor applied once the scroll was done, which these updates report along with the
                // scroll's completion when they were merged while this process was busy: The box is no longer where
                // the scroll took it, and nothing else would snap it once that input ends.
                let user_input_moved_the_box_after_its_scroll = user_input_scrolled_the_box
                    && self.pending_async_scroll_operations.borrow().iter().any(|pending| {
                        pending.stable_node_id == Some(id)
                            && pending
                                .destination_scroll_offset
                                .is_some_and(|destination| destination != css_scroll_offset)
                            && completed_operation_ids.contains(&pending.operation_id)
                    });
                if user_input_moved_the_box_after_its_scroll || user_input_took_over_the_scroll_of(id) {
                    self.note_user_scroll_gesture_of(
                        id,
                        scroll_offset_before_scroll,
                        false,
                        SnapPositionSelection::AtGestureEnd,
                    );
                }
                continue;
            }

            if moved_the_box {
                let gesture_start = scroll_offset_before_scroll.filter(|_| id.kind != NodeKind::VisualViewport);
                self.note_user_scroll_gesture_of(id, gesture_start, true, SnapPositionSelection::AtGestureEnd);
            }
        }

        let mut moved_a_box_by_request = false;
        for applied_scroll_request in applied_scroll_requests {
            moved_a_box_by_request |= applied_scroll_request.moved_the_box;
            self.finish_instant_scrolls_answered_by(applied_scroll_request);
        }
        if adopted_any_scroll_offset || moved_a_box_by_request {
            self.schedule_hover_update_after_async_scroll();
        }

        for operation_id in completed_operation_ids {
            self.resolve_async_scroll_operation(*operation_id);
        }
        self.note_scroll_sequences_may_have_completed();
    }

    fn adopt_compositor_visual_viewport_scale(&self, document: &Document, scale: f32) -> bool {
        let mut visual_viewport = document.visual_viewport();
        let scale_before_adoption = visual_viewport.scale();
        visual_viewport.set_scale_zoomed_by_compositor(f64::from(scale));
        if visual_viewport.scale() == scale_before_adoption {
            return false;
        }
        self.did_store_scroll_offset(document.visual_viewport_id(), CompositorScrollRequest::None);
        true
    }

    fn adopt_started_user_scroll(&self, document: &Document, started_user_scroll: &StartedUserScroll) {
        let id = StableId::from(started_user_scroll.stable_node_id);

        // A programmatic scroll started since replaced the snap scroll, and the gesture abandoned snapping along with
        // it.
        let replaced_by_programmatic_scroll = self
            .in_flight_scroll_for(id)
            .is_some_and(|scroll| scroll.trigger == ScrollTrigger::Programmatic);

        // The scroll is in flight under the operation a caller may already be waiting for.
        self.begin_scroll_sequence(id);
        let destination = started_user_scroll.selection.position;
        let animation_kind: Option<ScrollAnimationKind> = started_user_scroll.animation_kind;
        self.ensure_pending_async_scroll_operation(started_user_scroll.operation_id, |pending| {
            pending.stable_node_id = Some(id);
            pending.destination_scroll_offset = Some(destination);
            pending.trigger = ScrollTrigger::UserInput;
            if let Some(animation_kind) = animation_kind {
                pending.animation_kind = animation_kind;
            }
        });

        if replaced_by_programmatic_scroll {
            return;
        }

        // A key step or a momentum snap scroll goes the way the user scrolled, while the snap a gesture settles with
        // goes wherever the nearest snap position is.
        if !started_user_scroll.settles_gesture && !started_user_scroll.is_absolute_scroll {
            document.record_relative_scroll(id, started_user_scroll.relative_scroll_delta);
        }

        document.record_snapped_areas(id, &started_user_scroll.selection);

        // A snap scroll that settles the gesture ends it, and the box's sequence ends with the snap scroll.
        if started_user_scroll.settles_gesture {
            if let Some(sequence) = self
                .sequences
                .borrow_mut(self.vm())
                .iter_mut()
                .find(|sequence| sequence.stable_node_id == id)
            {
                sequence.user_gesture = None;
            }
            return;
        }

        // The gesture's next step travels on from the offset its steps have asked for.
        self.note_user_scroll_gesture_of(
            id,
            Some(started_user_scroll.initial_scroll_offset),
            false,
            SnapPositionSelection::PerScroll,
        );
        let unsnapped_scroll_destination = started_user_scroll.unsnapped_scroll_destination;
        self.update_user_scroll_gesture(id, |gesture| {
            gesture.unsnapped_scroll_destination = Some(unsnapped_scroll_destination);
        });
    }

    pub(super) fn schedule_hover_update_after_async_scroll(&self) {
        self.set_deadline(
            Deadline::HoverUpdateAfterAsyncScroll,
            Some(MonotonicTime::now() + HOVER_UPDATE_AFTER_ASYNC_SCROLL_DELAY),
        );
    }

    pub(super) fn update_hover_after_async_scroll_stops(&self) {
        if self.has_been_destroyed() {
            return;
        }
        // SAFETY: The navigable is live.
        unsafe { super::web_navigable_scrolling_update_hover(self.navigable()) };
        self.forget_facts();
    }

    pub(super) fn cancel_hover_update_after_async_scroll(&self) {
        self.set_deadline(Deadline::HoverUpdateAfterAsyncScroll, None);
    }
}
