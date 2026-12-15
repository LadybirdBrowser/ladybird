/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The sequences of scrolls of a navigable's boxes, the user's gestures in them, and the held input that keeps a
//! gesture going.

use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::CssPixelPoint;
use libcompositing_rust::scrolling::USER_SCROLL_SETTLE_DELAY;

use super::perform::ScrollOfScrollingBox;
use super::{
    Deadline, Document, NavigableScrolling, ScrollBehavior, ScrollBoxLookup, ScrollSequence, ScrollTrigger,
    SnapPositionSelection, SnapSelectionStrategy, SnapSelectionStrategyType, StableId, UserScrollGesture,
    UserScrollGestureHold, UserScrollInput, subtract,
};

/// Laid out as Web::ScrollGesturePhase.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollGesturePhase {
    None,
    Ongoing,
    Momentum,
    Ended,
}

impl NavigableScrolling {
    pub(super) fn scroll_sequence_index(&self, id: StableId) -> Option<usize> {
        self.sequences
            .borrow()
            .iter()
            .position(|sequence| sequence.stable_node_id == id)
    }

    /// Begins the sequence of the box, or answers whether it has one already. False if the box has no scroll event
    /// target in the active document.
    pub(super) fn begin_scroll_sequence(&self, id: StableId) -> bool {
        if self.scroll_sequence_index(id).is_some() {
            return true;
        }
        let Some(document) = self.active_document() else {
            return false;
        };
        let Some(target) = document.scroll_event_target(id) else {
            return false;
        };
        self.sequences.borrow_mut(self.vm()).push(ScrollSequence {
            target,
            stable_node_id: id,
            moved: false,
            last_moved_ordinal: 0,
            user_gesture: None,
        });
        true
    }

    pub(super) fn note_scroll_sequence_moved(&self, id: StableId) {
        if let Some(index) = self.scroll_sequence_index(id) {
            self.mark_scroll_sequence_moved(index);
        }
    }

    fn mark_scroll_sequence_moved(&self, index: usize) {
        let ordinal = {
            let mut state = self.state.borrow_mut();
            state.last_scroll_move_ordinal = state.last_scroll_move_ordinal.wrapping_add(1);
            state.last_scroll_move_ordinal
        };
        let mut sequences = self.sequences.borrow_mut(self.vm());
        sequences[index].moved = true;
        sequences[index].last_moved_ordinal = ordinal;
    }

    pub(super) fn user_scroll_gesture_for(&self, id: StableId) -> Option<UserScrollGesture> {
        self.sequences
            .borrow()
            .iter()
            .find(|sequence| sequence.stable_node_id == id)
            .and_then(|sequence| sequence.user_gesture)
    }

    /// Answers whether the box has a gesture to update.
    pub(super) fn update_user_scroll_gesture(&self, id: StableId, update: impl FnOnce(&mut UserScrollGesture)) -> bool {
        let mut sequences = self.sequences.borrow_mut(self.vm());
        let gesture = sequences
            .iter_mut()
            .find(|sequence| sequence.stable_node_id == id)
            .and_then(|sequence| sequence.user_gesture.as_mut());
        gesture.map(update).is_some()
    }

    pub(super) fn note_user_scroll_gesture_of(
        &self,
        id: StableId,
        scroll_offset_at_gesture_start: Option<CssPixelPoint>,
        moved_box: bool,
        snap_position_selection: SnapPositionSelection,
    ) {
        if !self.begin_scroll_sequence(id) {
            return;
        }
        let index = self.scroll_sequence_index(id).expect("the sequence was begun");
        if moved_box {
            self.mark_scroll_sequence_moved(index);
        }

        let intent = self.input.get().intent;
        let travels_under_momentum = self.state.borrow().user_scroll_gesture_travels_under_momentum;
        {
            let mut sequences = self.sequences.borrow_mut(self.vm());
            let gesture = sequences[index]
                .user_gesture
                .get_or_insert_with(UserScrollGesture::default);
            if gesture.scroll_offset_at_gesture_start.is_none() {
                gesture.scroll_offset_at_gesture_start = scroll_offset_at_gesture_start;
            }
            gesture.intent = intent;
            gesture.travels_under_momentum = travels_under_momentum;
            gesture.snap_position_selection = snap_position_selection;
            gesture.abandoned_snapping = false;
            gesture.awaits_layout_for_snapping = false;
            gesture.waited_for_layout_for_snapping = false;
            gesture.input_deadline = Some(MonotonicTime::now() + USER_SCROLL_SETTLE_DELAY);
        }

        if let Some(hold) = self.input.get().hold {
            // SAFETY: The handler of the current input lends the hold for as long as it is set.
            unsafe { hold.as_ref() }.hold(id);
        }
        self.schedule_end_of_user_scroll_gesture_input();
    }

    pub(super) fn note_user_scroll_input_intent(&self, intent: SnapSelectionStrategyType) {
        self.input.set(UserScrollInput {
            intent,
            ..self.input.get()
        });
    }

    // User input activity postpones the end of a gesture that is going on, but never begins one, so scrolling boxes
    // that do not move still receive no scrollend event.
    pub(super) fn extend_user_scroll_gesture_of(&self, id: StableId) {
        if self.update_user_scroll_gesture(id, |gesture| {
            gesture.input_deadline = Some(MonotonicTime::now() + USER_SCROLL_SETTLE_DELAY);
        }) {
            self.schedule_end_of_user_scroll_gesture_input();
        }
    }

    pub(super) fn extend_wheel_user_scroll_gesture(&self) {
        let latched_scroller = self.state.borrow().compositor_wheel_latched_scroller;
        if let Some(latched_scroller) = latched_scroller {
            self.extend_user_scroll_gesture_of(latched_scroller);
        }
        let held_box = |index| {
            let state = self.state.borrow();
            state.wheel_user_scroll_gesture_hold.as_ref()?.held_box(index)
        };
        for held_box in (0..).map_while(held_box) {
            self.extend_user_scroll_gesture_of(held_box);
        }
    }

    pub(super) fn note_user_scroll_gesture_phase(&self, phase: ScrollGesturePhase) {
        match phase {
            ScrollGesturePhase::None => {
                self.state.borrow_mut().user_scroll_gesture_travels_under_momentum = false;
                self.release_wheel_user_scroll_gesture_hold();
            }
            ScrollGesturePhase::Ongoing | ScrollGesturePhase::Momentum => {
                let travels_under_momentum = phase == ScrollGesturePhase::Momentum;

                // Fingers that touch down during momentum start another gesture, which settles the flicked one.
                let settles_flicked_gesture = {
                    let state = self.state.borrow();
                    state.wheel_user_scroll_gesture_hold.is_some()
                        && state.user_scroll_gesture_travels_under_momentum
                        && !travels_under_momentum
                };
                if settles_flicked_gesture {
                    self.release_wheel_user_scroll_gesture_hold();
                }
                self.state.borrow_mut().user_scroll_gesture_travels_under_momentum = travels_under_momentum;

                if self.state.borrow().wheel_user_scroll_gesture_hold.is_none() {
                    let hold = UserScrollGestureHold::new(self.this(), false);
                    self.state.borrow_mut().wheel_user_scroll_gesture_hold = Some(hold);
                }
            }
            ScrollGesturePhase::Ended => {
                self.state.borrow_mut().user_scroll_gesture_travels_under_momentum = false;
                if self.state.borrow().wheel_user_scroll_gesture_hold.is_some() {
                    self.release_wheel_user_scroll_gesture_hold();
                    return;
                }
                self.note_scroll_sequences_may_have_completed();
            }
        }
    }

    fn release_wheel_user_scroll_gesture_hold(&self) {
        self.set_deadline(Deadline::WheelUserScrollGestureHoldExpiry, None);
        let hold = self.state.borrow_mut().wheel_user_scroll_gesture_hold.take();
        drop(hold);
    }

    pub(super) fn cancel_scroll_sequences(&self) {
        self.set_deadline(Deadline::UserScrollGestureInput, None);
        self.sequences.borrow_mut(self.vm()).clear();
        let hold = self.state.borrow_mut().compositor_user_scroll_gesture_hold.take();
        drop(hold);
        self.release_wheel_user_scroll_gesture_hold();
    }

    pub(super) fn end_user_scroll_gesture_hold(&self, id: StableId) {
        {
            let mut state = self.state.borrow_mut();
            let count = state
                .user_scroll_gesture_hold_counts
                .get_mut(&id)
                .expect("a held box has a count");
            *count -= 1;
            if *count > 0 {
                return;
            }
            state.user_scroll_gesture_hold_counts.remove(&id);
        }

        // The release of the last input holding the box completes its gesture.
        self.note_user_scroll_gesture_input_ended(id);
    }

    pub(super) fn is_held(&self, id: StableId) -> bool {
        self.state.borrow().user_scroll_gesture_hold_counts.contains_key(&id)
    }

    pub(super) fn note_user_scroll_gesture_input_ended(&self, id: StableId) {
        self.update_user_scroll_gesture(id, |gesture| gesture.input_deadline = None);
        self.note_scroll_sequences_may_have_completed();
    }

    pub(super) fn abandon_snapping_of_user_scroll_gesture(&self, id: StableId) {
        self.update_user_scroll_gesture(id, |gesture| {
            gesture.scroll_offset_at_gesture_start = None;
            gesture.unsnapped_scroll_destination = None;
            gesture.intent = SnapSelectionStrategyType::EndPosition;
            gesture.snap_position_selection = SnapPositionSelection::AtGestureEnd;
            gesture.abandoned_snapping = true;
        });
    }

    fn has_scroll_in_progress(&self, id: StableId, gesture: Option<&UserScrollGesture>, now: MonotonicTime) -> bool {
        self.is_held(id)
            || self.has_pending_async_scroll_operation_for(id)
            || self
                .main_thread_smooth_scrolls
                .borrow()
                .iter()
                .any(|smooth_scroll| smooth_scroll.stable_node_id == id)
            || self
                .instant_scrolls_awaiting_answers
                .borrow()
                .iter()
                .any(|instant| instant.stable_node_id == id)
            || gesture.is_some_and(|gesture| {
                gesture.awaits_layout_for_snapping || gesture.input_deadline.is_some_and(|deadline| now < deadline)
            })
    }

    pub(super) fn schedule_end_of_user_scroll_gesture_input(&self) {
        let earliest_deadline = self
            .sequences
            .borrow()
            .iter()
            .filter_map(|sequence| sequence.user_gesture.and_then(|gesture| gesture.input_deadline))
            .min();
        self.set_deadline(Deadline::UserScrollGestureInput, earliest_deadline);
    }

    // Returns whether the sequence goes on, with the scroll to the snap position its gesture ends at or until layout
    // is up to date to select one.
    fn snap_at_end_of_user_scroll_gesture(&self, index: usize, document: &Document, can_snap: bool) -> bool {
        // https://drafts.csswg.org/css-scroll-snap-1/#snap-strictness
        // If a valid snap position exists then the scroll container must snap at the termination of a scroll (if none
        // exist then no snapping occurs).
        // NB: A gesture whose snap position cannot be selected yet snaps once layout is up to date. One that already
        //     waited for layout once takes what it can get, so that a scrolling box cannot stay in its gesture.
        let (stable_node_id, gesture) = {
            let mut sequences = self.sequences.borrow_mut(self.vm());
            let sequence = &mut sequences[index];
            let gesture = sequence.user_gesture.as_mut().expect("the sequence has a gesture");
            if !can_snap && !gesture.waited_for_layout_for_snapping {
                gesture.awaits_layout_for_snapping = true;
                drop(sequences);
                self.request_frame(None);
                return true;
            }
            (
                sequence.stable_node_id,
                sequence.user_gesture.take().expect("the sequence has a gesture"),
            )
        };
        if !can_snap {
            return false;
        }

        let Some(current_scroll_offset) = self.scroll_offset_for(stable_node_id) else {
            return false;
        };

        let mut strategy = SnapSelectionStrategy::default();
        if let Some(start) = gesture.scroll_offset_at_gesture_start
            && gesture.snap_position_selection == SnapPositionSelection::AtGestureEnd
        {
            let displacement = subtract(current_scroll_offset, start);
            strategy.displacement = displacement;
            if !displacement.is_zero() {
                strategy.r#type = gesture.intent;
                if gesture.intent != SnapSelectionStrategyType::EndPosition || gesture.travels_under_momentum {
                    strategy.start_offset = Some(start);
                }
            }
        }
        // NB: A box that is gone has no snap position, and its sequence ends.
        let Some(snap_destination) = document.select_snap_destination(
            stable_node_id,
            ScrollBoxLookup::Layout,
            current_scroll_offset,
            &strategy,
        ) else {
            return false;
        };
        if snap_destination.position == current_scroll_offset {
            return false;
        }

        self.perform_a_scroll_with_execution_context(
            document,
            stable_node_id,
            ScrollOfScrollingBox {
                position: snap_destination.position,
                behavior: ScrollBehavior::Smooth,
                trigger: ScrollTrigger::GestureEndSnap,
                ..ScrollOfScrollingBox::default()
            },
        );
        true
    }

    // Sequences end as late as they can, just before the scroll steps of the next frame fire their events, so that a
    // scroll that starts before then joins the sequence of its box rather than following a scrollend event.
    pub(super) fn note_scroll_sequences_may_have_completed(&self) {
        self.state.borrow_mut().scroll_sequences_may_have_completed = true;
        self.request_frame(None);
    }

    // https://drafts.csswg.org/cssom-view-1/#scroll-completed
    pub(super) fn end_completed_scroll_sequences(&self) {
        if self.has_been_destroyed() {
            return;
        }

        let Some(document) = self.active_document() else {
            return;
        };

        // Snapping geometry is only consulted when layout is already up to date.
        let can_snap = document.layout_is_usable();

        // The boxes end in the order they last moved. The ordinals compare as serial numbers, which survive a wrap.
        insertion_sort_by_last_move(&mut self.sequences.borrow_mut(self.vm()));

        let mut queued_any_scrollend_event = false;
        let now = MonotonicTime::now();
        let mut index = 0;
        while index < self.sequences.borrow().len() {
            let (target, stable_node_id) = {
                let sequences = self.sequences.borrow();
                (sequences[index].target.clone(), sequences[index].stable_node_id)
            };
            if !document.target_is_in_document(&target) {
                self.sequences.borrow_mut(self.vm()).remove(index);
                continue;
            }

            // Input that went quiet no longer holds the gesture, and must not wake the deadline timer again.
            let gesture = {
                let mut sequences = self.sequences.borrow_mut(self.vm());
                if let Some(gesture) = sequences[index].user_gesture.as_mut()
                    && gesture.input_deadline.is_some_and(|deadline| now >= deadline)
                {
                    gesture.input_deadline = None;
                }
                sequences[index].user_gesture
            };

            if self.has_scroll_in_progress(stable_node_id, gesture.as_ref(), now) {
                index += 1;
                continue;
            }

            // NB: The snap scroll joins this sequence rather than beginning another, so the index stays valid.
            if gesture.is_some_and(|gesture| !gesture.abandoned_snapping)
                && self.snap_at_end_of_user_scroll_gesture(index, &document, can_snap)
            {
                index += 1;
                continue;
            }

            let ended_sequence = self.sequences.borrow_mut(self.vm()).remove(index);
            if ended_sequence.moved && document.append_scrollend_event(&ended_sequence.target) {
                queued_any_scrollend_event = true;
            }
        }

        if queued_any_scrollend_event {
            self.request_frame(None);
        }
        self.schedule_end_of_user_scroll_gesture_input();
    }
}

fn insertion_sort_by_last_move(sequences: &mut [ScrollSequence]) {
    let moved_before = |a: &ScrollSequence, b: &ScrollSequence| {
        a.last_moved_ordinal != b.last_moved_ordinal
            && b.last_moved_ordinal.wrapping_sub(a.last_moved_ordinal) < (1 << 63)
    };
    for i in 1..sequences.len() {
        let mut j = i;
        while j > 0 && moved_before(&sequences[j], &sequences[j - 1]) {
            sequences.swap(j, j - 1);
            j -= 1;
        }
    }
}
