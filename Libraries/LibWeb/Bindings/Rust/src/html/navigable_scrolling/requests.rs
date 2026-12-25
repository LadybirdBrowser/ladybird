/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls a navigable has in flight, and what it asks the compositor for.

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::ipc_types::{Compositing_RequestedRelativeScroll, Compositing_RequestedSmoothScroll};
use libcompositing_rust::scrolling::{ScrollAnimationKind, ScrollRequest};
use libjs_rust::api::MarkedVec;

use super::{
    CompositorScrollRequest, InstantScrollAwaitingAnswer, NavigableScrolling, NodeKind, PendingAsyncScrollOperation,
    ScrollBoxLookup, ScrollTrigger, StableId, add, point,
};
use crate::bindings::world::StoredPromise;

impl NavigableScrolling {
    pub(super) fn has_pending_async_scroll_operation_for(&self, id: StableId) -> bool {
        self.pending_async_scroll_operations
            .borrow()
            .iter()
            .any(|pending| pending.stable_node_id == Some(id))
    }

    /// The registry entry of an operation, whether the scroll was registered when it was started or is first heard of
    /// from the compositor's report of it.
    pub(super) fn ensure_pending_async_scroll_operation(
        &self,
        operation_id: u64,
        update: impl FnOnce(&mut PendingAsyncScrollOperation),
    ) {
        let mut pending_operations = self.pending_async_scroll_operations.borrow_mut(self.vm());
        let index = pending_operations
            .iter()
            .position(|pending| pending.operation_id == operation_id)
            .unwrap_or_else(|| {
                pending_operations.push(PendingAsyncScrollOperation {
                    operation_id,
                    promises: Vec::new(),
                    stable_node_id: None,
                    destination_scroll_offset: None,
                    trigger: ScrollTrigger::Programmatic,
                    animation_kind: ScrollAnimationKind::SmoothScroll,
                    box_clamped_by_layout: false,
                });
                pending_operations.len() - 1
            });
        update(&mut pending_operations[index]);
    }

    /// Adds a promise to each wheel scroll in flight, which it resolves as it ends, and hands it to `wait`.
    pub(super) fn wait_for_wheel_scrolls(&self, wait: &mut dyn FnMut(StoredPromise)) {
        let Some(document) = self.active_document() else {
            return;
        };
        let realm = document.realm();
        let vm = self.vm();

        let pending_count = self.pending_async_scroll_operations.borrow().len();
        for index in 0..pending_count {
            if self.pending_async_scroll_operations.borrow()[index].animation_kind != ScrollAnimationKind::Wheel {
                continue;
            }
            let promise = StoredPromise::create(vm, realm);
            self.pending_async_scroll_operations.borrow_mut(vm)[index]
                .promises
                .push(promise);
            wait(promise);
        }
        let smooth_scroll_count = self.main_thread_smooth_scrolls.borrow().len();
        for index in 0..smooth_scroll_count {
            if self.main_thread_smooth_scrolls.borrow()[index].animation.kind() != ScrollAnimationKind::Wheel {
                continue;
            }
            let promise = StoredPromise::create(vm, realm);
            self.main_thread_smooth_scrolls.borrow_mut(vm)[index]
                .promises
                .push(promise);
            wait(promise);
        }
    }

    pub(super) fn resolve_async_scroll_operation(&self, operation_id: u64) {
        {
            let mut state = self.state.borrow_mut();
            if let Some(ended) = state.async_scroll_operations_with_expected_wait.get_mut(&operation_id) {
                *ended = true;
            }
        }

        // Notifying a scroll's completion can start the next scroll of the same scrolling box, so the finished scroll
        // leaves the list of scrolls in progress before it is reported.
        let promises = MarkedVec::new(self.vm());
        let (box_clamped_by_layout, stable_node_id) = {
            let mut pending_operations = self.pending_async_scroll_operations.borrow_mut(self.vm());
            let Some(index) = pending_operations
                .iter()
                .position(|pending| pending.operation_id == operation_id)
            else {
                return;
            };
            let finished = &pending_operations[index];
            promises.extend_from_slice(&finished.promises);
            let facts = (finished.box_clamped_by_layout, finished.stable_node_id);
            pending_operations.remove(index);
            facts
        };

        if box_clamped_by_layout && let Some(id) = stable_node_id {
            self.request_offset_report(id);
        }
        self.resolve_promises_of_finished_scroll(&promises);
        self.note_scroll_sequences_may_have_completed();
    }

    // https://drafts.csswg.org/cssom-view-1/#perform-a-scroll
    // 7. If scrollPromise is still in the pending state:
    //     1. If the scroll position changed as a result of this call, emit the scrollend event.
    //     2. Resolve scrollPromise.
    pub(super) fn finish_instant_scrolls_answered_by(
        &self,
        applied_scroll_request: &super::adopt::FfiAppliedScrollRequest,
    ) {
        // NB: The box's scroll sequence fires the scrollend event, if the compositor says the scroll moved the box,
        //     once nothing else keeps it going. The main thread's own write of the box, if it changed anything, said
        //     when.
        let id = applied_scroll_request.stable_node_id;
        if applied_scroll_request.moved_the_box
            && let Some(index) = self.scroll_sequence_index(id)
        {
            self.sequences.borrow_mut(self.vm())[index].moved = true;
        }
        self.finish_instant_scrolls(|instant_scroll| {
            instant_scroll.stable_node_id == id && instant_scroll.request_id <= applied_scroll_request.request_id
        });
    }

    fn finish_instant_scrolls(&self, finishes: impl Fn(&InstantScrollAwaitingAnswer) -> bool) {
        let finished = MarkedVec::new(self.vm());
        self.instant_scrolls_awaiting_answers
            .borrow_mut(self.vm())
            .retain(|instant_scroll| {
                if !finishes(instant_scroll) {
                    return true;
                }
                finished.push(instant_scroll.promise);
                false
            });
        self.resolve_promises_of_finished_scroll(&finished);
    }

    pub(super) fn resolve_all_pending_async_scroll_operations(&self) {
        let vm = self.vm();
        self.finish_instant_scrolls(|_| true);

        // NB: The scrolls finish last to first, each with its promises in order.
        let finished = MarkedVec::new(vm);
        let mut pending_operations = self.pending_async_scroll_operations.borrow_mut(vm);
        for pending in pending_operations.iter().rev() {
            finished.extend_from_slice(&pending.promises);
        }
        pending_operations.clear();
        drop(pending_operations);
        let mut smooth_scrolls = self.main_thread_smooth_scrolls.borrow_mut(vm);
        for smooth_scroll in smooth_scrolls.iter().rev() {
            finished.extend_from_slice(&smooth_scroll.promises);
        }
        smooth_scrolls.clear();
        drop(smooth_scrolls);
        self.resolve_promises_of_finished_scroll(&finished);

        self.note_scroll_sequences_may_have_completed();
    }

    pub(super) fn resolve_pending_smooth_scrolls(&self, id: StableId) {
        let vm = self.vm();
        // NB: A script's instant scroll that another scroll of the box replaces before the compositor answered ends
        //     with where this navigable has the box.
        self.finish_instant_scrolls(|instant_scroll| instant_scroll.stable_node_id == id);

        let finished = MarkedVec::new(vm);
        self.pending_async_scroll_operations.borrow_mut(vm).retain(|pending| {
            if pending.stable_node_id != Some(id) {
                return true;
            }
            finished.extend_from_slice(&pending.promises);
            false
        });
        self.main_thread_smooth_scrolls.borrow_mut(vm).retain(|smooth_scroll| {
            if smooth_scroll.stable_node_id != id {
                return true;
            }
            finished.extend_from_slice(&smooth_scroll.promises);
            false
        });
        self.resolve_promises_of_finished_scroll(&finished);

        self.note_scroll_sequences_may_have_completed();
    }

    pub(super) fn process_main_thread_smooth_scrolls(&self) {
        let vm = self.vm();
        let now = ak::time::MonotonicTime::now();
        let smooth_scroll_count = self.main_thread_smooth_scrolls.borrow().len();

        let finished = MarkedVec::new(vm);
        let mut index = 0;
        while index < self.main_thread_smooth_scrolls.borrow().len() {
            let id = self.main_thread_smooth_scrolls.borrow()[index].stable_node_id;
            if self.scroll_offset_for(id).is_none() {
                let promises = MarkedVec::new(vm);
                {
                    let mut smooth_scrolls = self.main_thread_smooth_scrolls.borrow_mut(vm);
                    promises.extend_from_slice(&smooth_scrolls[index].promises);
                    smooth_scrolls.remove(index);
                }
                self.resolve_promises_of_finished_scroll(&promises);
                continue;
            }

            let sample = {
                let mut smooth_scrolls = self.main_thread_smooth_scrolls.borrow_mut(vm);
                let smooth_scroll = &mut smooth_scrolls[index];
                smooth_scroll.elapsed += now - smooth_scroll.last_tick;
                smooth_scroll.last_tick = now;
                smooth_scroll.animation.sample(smooth_scroll.elapsed)
            };
            let offset = point(
                CssPixels::nearest_value_for_f32(sample.offset.x),
                CssPixels::nearest_value_for_f32(sample.offset.y),
            );
            self.store_scroll_offset_in_scroll_range(id, offset, CompositorScrollRequest::ProgrammaticJump);
            if sample.complete {
                let mut smooth_scrolls = self.main_thread_smooth_scrolls.borrow_mut(vm);
                finished.extend_from_slice(&smooth_scrolls[index].promises);
                smooth_scrolls.remove(index);
            } else {
                index += 1;
            }
        }

        self.resolve_promises_of_finished_scroll(&finished);

        // A scroll ends when it runs to its destination or when its scrolling box goes away.
        if self.main_thread_smooth_scrolls.borrow().len() != smooth_scroll_count {
            self.note_scroll_sequences_may_have_completed();
        }

        if !self.main_thread_smooth_scrolls.borrow().is_empty() {
            self.request_frame(None);
        }
    }

    /// Makes sure the box has a request to go with the next frame.
    fn unsent_scroll_request_for(&self, id: StableId) {
        let created = {
            let mut state = self.state.borrow_mut();
            let last_scroll_request_id_before_wheel_step = state.last_scroll_request_id_before_wheel_step;
            let mut last_scroll_request_id = state.last_scroll_request_id;
            let request_state = state.scroll_request_states.entry(id).or_default();
            // A request that changes after the page let a wheel step through takes a new id, so the step comes before
            // it.
            if let Some(unsent_request) = request_state.unsent_request.as_mut()
                && request_state.last_request_id <= last_scroll_request_id_before_wheel_step
            {
                last_scroll_request_id += 1;
                request_state.last_request_id = last_scroll_request_id;
                unsent_request.request_id = last_scroll_request_id;
            }
            let created = request_state.unsent_request.is_none();
            if created {
                last_scroll_request_id += 1;
                request_state.last_request_id = last_scroll_request_id;
                request_state.unsent_request = Some(ScrollRequest {
                    stable_node_id: id.into(),
                    request_id: last_scroll_request_id,
                    jump_offset: None,
                    visual_viewport_scale: None,
                    relative_scroll: None,
                    relative_scroll_moves_visual_viewport_first: false,
                    instant_scroll_is_for_user_input: false,
                    smooth_scroll: None,
                    takes_over_from_momentum: false,
                });
            }
            state.last_scroll_request_id = last_scroll_request_id;
            created
        };
        // The request goes with the next frame, which it takes one being committed for.
        if created && let Some(document) = self.active_document() {
            self.request_frame(Some(&document));
        }
        // SAFETY: The handler of the current input lends the hold for as long as it is set.
        let takes_over_momentum = self
            .input
            .get()
            .hold
            .is_some_and(|hold| unsafe { hold.as_ref() }.takes_over_momentum);
        if takes_over_momentum {
            self.unsent_request_mut(id, |request| request.takes_over_from_momentum = true);
        }
    }

    /// Changes the request of the box still to go with the next frame, which it has.
    fn unsent_request_mut<R>(&self, id: StableId, change: impl FnOnce(&mut ScrollRequest) -> R) -> R {
        let mut state = self.state.borrow_mut();
        change(
            state
                .scroll_request_states
                .get_mut(&id)
                .and_then(|request_state| request_state.unsent_request.as_mut())
                .expect("the box has an unsent request"),
        )
    }

    pub(super) fn last_scroll_request_id_for(&self, id: StableId) -> u64 {
        self.state
            .borrow()
            .scroll_request_states
            .get(&id)
            .map_or(0, |request_state| request_state.last_request_id)
    }

    // A smooth scroll that a later scroll of the same frame takes the place of never reaches the compositor, which is
    // never to report its end.
    fn drop_unsent_smooth_scroll(&self, id: StableId) {
        let operation_id = {
            let mut state = self.state.borrow_mut();
            let request = state
                .scroll_request_states
                .get_mut(&id)
                .and_then(|request_state| request_state.unsent_request.as_mut());
            let Some(smooth_scroll) = request.and_then(|request| request.smooth_scroll.take()) else {
                return;
            };
            smooth_scroll.operation_id
        };
        let finished = MarkedVec::new(self.vm());
        {
            let mut pending_operations = self.pending_async_scroll_operations.borrow_mut(self.vm());
            if let Some(index) = pending_operations
                .iter()
                .position(|pending| pending.operation_id == operation_id)
            {
                finished.extend_from_slice(&pending_operations[index].promises);
                pending_operations.remove(index);
            }
        }
        if !finished.is_empty() {
            self.resolve_promises_of_finished_scroll(&finished);
        }
        self.note_scroll_sequences_may_have_completed();
    }

    // NB: The compositor answers every request with where it keeps the box, even one that asks for nothing. So, a
    //     request waiting for the next frame answers this too, and keeps its place among wheel steps. And a request
    //     would abort a smooth scroll of this thread's, so the request waits for the scroll's end instead.
    pub(super) fn request_offset_report(&self, id: StableId) {
        if let Some(request_state) = self.state.borrow_mut().scroll_request_states.get_mut(&id)
            && request_state.unsent_request.is_some()
        {
            request_state.awaits_offset_report = true;
            return;
        }
        let mut runs_a_smooth_scroll_of_this_thread = false;
        for pending in self.pending_async_scroll_operations.borrow_mut(self.vm()).iter_mut() {
            if pending.stable_node_id == Some(id)
                && pending.operation_id >= super::FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS
            {
                pending.box_clamped_by_layout = true;
                runs_a_smooth_scroll_of_this_thread = true;
            }
        }
        if !runs_a_smooth_scroll_of_this_thread {
            self.unsent_scroll_request_for(id);
            if let Some(request_state) = self.state.borrow_mut().scroll_request_states.get_mut(&id) {
                request_state.awaits_offset_report = true;
            }
        }
    }

    /// Whether the box can leave the offset this thread has for it without another scroll being asked for: a smooth
    /// scroll of a script's is under way, or the compositor is to say where it keeps the box since a layout clamped it.
    pub(super) fn box_may_leave_its_offset(&self, id: StableId) -> bool {
        self.state
            .borrow()
            .scroll_request_states
            .get(&id)
            .is_some_and(|request_state| request_state.awaits_offset_report)
            || self.pending_async_scroll_operations.borrow().iter().any(|pending| {
                pending.stable_node_id == Some(id)
                    && (pending.trigger == ScrollTrigger::Programmatic || pending.box_clamped_by_layout)
            })
            || self
                .main_thread_smooth_scrolls
                .borrow()
                .iter()
                .any(|scroll| scroll.stable_node_id == id && scroll.trigger == ScrollTrigger::Programmatic)
    }

    pub(super) fn request_scroll_jump(&self, id: StableId, trigger: ScrollTrigger) {
        let Some(scroll_offset) = self.scroll_offset_for(id) else {
            return;
        };
        self.unsent_scroll_request_for(id);
        if let Some(request_state) = self.state.borrow_mut().scroll_request_states.get_mut(&id) {
            request_state.awaits_offset_report = false;
        }
        self.drop_unsent_smooth_scroll(id);
        let jump_offset = self.device_scroll_offset(scroll_offset);
        // NB: The compositor zooms on its own, so the scale this thread knows may be old. Only a change made here goes
        //     along.
        let visual_viewport_scale = if id.kind == NodeKind::VisualViewport {
            self.active_document()
                .and_then(|document| document.visual_viewport().take_scale_for_compositor())
        } else {
            None
        };
        self.unsent_request_mut(id, |request| {
            request.jump_offset = Some(jump_offset);
            request.relative_scroll = None;
            request.relative_scroll_moves_visual_viewport_first = false;
            request.instant_scroll_is_for_user_input = trigger != ScrollTrigger::Programmatic;
            if let Some(scale) = visual_viewport_scale {
                request.visual_viewport_scale = Some(scale as f32);
            }
        });
    }

    pub(super) fn request_smooth_scroll(&self, id: StableId, mut smooth_scroll: Compositing_RequestedSmoothScroll) {
        if smooth_scroll.destination_is_relative
            && let Some(document) = self.active_document()
            && let Some((minimum, maximum)) = document.scroll_range(id, ScrollBoxLookup::Committed)
        {
            smooth_scroll.relative_lower_bound = self.device_scroll_offset(minimum);
            smooth_scroll.relative_upper_bound = self.device_scroll_offset(maximum);
        }
        self.unsent_scroll_request_for(id);
        let folded = self.unsent_request_mut(id, |request| {
            // A scroll that continues the same operation folds into the request for it, whose promises carry over.
            let Some(existing) = request.smooth_scroll.as_mut() else {
                return false;
            };
            if existing.operation_id != smooth_scroll.operation_id {
                return false;
            }
            existing.fold_later(&smooth_scroll);
            true
        });
        if folded {
            return;
        }
        self.drop_unsent_smooth_scroll(id);
        self.unsent_request_mut(id, |request| request.smooth_scroll = Some(smooth_scroll));
    }

    pub(super) fn request_abort_of_smooth_scroll(&self, id: StableId) {
        self.unsent_scroll_request_for(id);
        self.drop_unsent_smooth_scroll(id);
    }

    pub(super) fn request_relative_scroll(&self, id: StableId, displacement: CssPixelPoint, trigger: ScrollTrigger) {
        let document = self
            .active_document()
            .expect("a scrolled navigable has an active document");
        let Some((minimum, maximum)) = document.scroll_range(id, ScrollBoxLookup::LayoutWithCommittedBox) else {
            self.request_scroll_jump(id, trigger);
            return;
        };
        self.request_relative_scroll_between(id, displacement, minimum, maximum, false, trigger);
    }

    fn request_relative_scroll_between(
        &self,
        id: StableId,
        displacement: CssPixelPoint,
        minimum: CssPixelPoint,
        maximum: CssPixelPoint,
        moves_visual_viewport_first: bool,
        trigger: ScrollTrigger,
    ) {
        let relative_scroll = Compositing_RequestedRelativeScroll {
            delta: self.device_scroll_offset(displacement),
            lower_bound: self.device_scroll_offset(minimum),
            upper_bound: self.device_scroll_offset(maximum),
        };
        self.unsent_scroll_request_for(id);
        self.drop_unsent_smooth_scroll(id);
        self.unsent_request_mut(id, |request| {
            assert!(if moves_visual_viewport_first {
                request.relative_scroll.is_none() || request.relative_scroll_moves_visual_viewport_first
            } else {
                !request.relative_scroll_moves_visual_viewport_first
            });
            match request.relative_scroll.as_mut() {
                Some(existing) => existing.then(&relative_scroll),
                None => request.relative_scroll = Some(relative_scroll),
            }
            request.relative_scroll_moves_visual_viewport_first = moves_visual_viewport_first;
            request.instant_scroll_is_for_user_input = trigger != ScrollTrigger::Programmatic;
        });
    }

    pub(super) fn request_viewport_scroll_by_a_distance(
        &self,
        displacement: CssPixelPoint,
        visual_viewport_max_x: f64,
        visual_viewport_max_y: f64,
        trigger: ScrollTrigger,
    ) {
        let document = self
            .active_document()
            .expect("a scrolled navigable has an active document");
        let viewport_id = document.viewport_id();
        let Some((minimum, maximum)) = document.scroll_range(viewport_id, ScrollBoxLookup::LayoutWithCommittedBox)
        else {
            self.request_scroll_jump(viewport_id, trigger);
            return;
        };
        // The visual viewport's position in the page ranges over the layout viewport's scroll range, plus how far the
        // visual viewport moves within the layout viewport.
        let maximum_page_position = add(
            maximum,
            point(
                CssPixels::nearest_value_for(visual_viewport_max_x),
                CssPixels::nearest_value_for(visual_viewport_max_y),
            ),
        );
        self.request_relative_scroll_between(viewport_id, displacement, minimum, maximum_page_position, true, trigger);
    }
}
