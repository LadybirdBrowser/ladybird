/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Performing a scroll of a navigable's boxes, https://drafts.csswg.org/cssom-view-1/#perform-a-scroll

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::ipc_types::{Compositing_RequestedSmoothScroll, Compositing_SmoothScrollInitiator};
use libcompositing_rust::scrolling::ScrollAnimationKind;
use libcompositing_rust::scrolling::smooth_scroll_animation::SmoothScrollAnimation;
use libjs_rust::api::{Value, Vm};
use libweb_rust::dom::cssom_view::{ScrollBoxFacts, ScrollLayoutUpdate};

use super::{
    CompositorScrollRequest, Document, InFlightScroll, MainThreadSmoothScroll, NavigableScrolling, NodeKind,
    PendingAsyncScrollOperation, ScrollBehavior, ScrollBox, ScrollBoxLookup, ScrollKind, ScrollTrigger,
    SnapPositionSelection, SnapSelectionStrategy, SnapSelectionStrategyType, StableId, add, cssom_view, on_main_thread,
    point, subtract,
};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{with_temporary_execution_context, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::wait_for_all;
use crate::bindings::world::StoredPromise;

/// Whether a programmatic scroll still needs a snap position selected for its destination, or was given a destination
/// that snap position selection already produced.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DestinationSnapping {
    #[default]
    SelectSnapPosition,
    DestinationIsSnapPosition,
}

/// Who asks the compositor for the instant part of a scroll: the scroll itself, or a caller that asks for several
/// scrolls as one.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum InstantScrollRequester {
    #[default]
    ThisScroll,
    Caller,
}

pub(super) struct ScrollOfScrollingBox {
    pub(super) position: CssPixelPoint,
    pub(super) behavior: ScrollBehavior,
    pub(super) trigger: ScrollTrigger,
    pub(super) associated_element: Option<CppCell>,
    pub(super) relative_displacement: Option<CssPixelPoint>,
    pub(super) destination_snapping: DestinationSnapping,
    pub(super) animation_kind: ScrollAnimationKind,
    pub(super) scroll_kind: ScrollKind,
    pub(super) instant_scroll_requester: InstantScrollRequester,
}

impl Default for ScrollOfScrollingBox {
    fn default() -> Self {
        Self {
            position: CssPixelPoint::default(),
            behavior: ScrollBehavior::Auto,
            trigger: ScrollTrigger::Programmatic,
            associated_element: None,
            relative_displacement: None,
            destination_snapping: DestinationSnapping::SelectSnapPosition,
            animation_kind: ScrollAnimationKind::SmoothScroll,
            scroll_kind: ScrollKind::Absolute,
            instant_scroll_requester: InstantScrollRequester::ThisScroll,
        }
    }
}

#[derive(Clone, Copy)]
enum SmoothScrollInFlight {
    /// The index of the operation of the compositor's smooth scroll.
    Compositor(usize),
    /// The index of this thread's smooth scroll.
    MainThread(usize),
}

pub(super) struct PerformedScroll {
    pub(super) promise: StoredPromise,
    /// Whether the scroll went to a snap position, which a scroll by a distance then goes to as an offset.
    destination_is_a_snap_position: bool,
}

fn scrolls_smoothly(behavior: ScrollBehavior, associated_element: Option<&CppCell>) -> bool {
    // SAFETY: The element is live, if there is one.
    let element = associated_element.map(|element| unsafe { &*element.as_ptr().cast::<super::NodeCell>() });
    cssom_view::scrolls_smoothly(on_main_thread(), behavior, element)
}

fn zero_axes_the_box_does_not_scroll(mut delta: CssPixelPoint, facts: &ScrollBoxFacts) -> CssPixelPoint {
    if !facts.scrolls_horizontally_by_wheel {
        delta.x = CssPixels::default();
    }
    if !facts.scrolls_vertically_by_wheel {
        delta.y = CssPixels::default();
    }
    delta
}

impl NavigableScrolling {
    pub(super) fn in_flight_scroll_for(&self, id: StableId) -> Option<InFlightScroll> {
        let mut in_flight_scroll: Option<InFlightScroll> = None;
        let mut consider = |trigger, destination_scroll_offset, animation_kind| {
            if in_flight_scroll.is_some_and(|scroll| scroll.trigger == ScrollTrigger::UserInput) {
                return;
            }
            in_flight_scroll = Some(InFlightScroll {
                trigger,
                destination_scroll_offset,
                animation_kind,
            });
        };
        for pending in self.pending_async_scroll_operations.borrow().iter() {
            if pending.stable_node_id == Some(id) {
                consider(
                    pending.trigger,
                    pending.destination_scroll_offset,
                    pending.animation_kind,
                );
            }
        }
        for smooth_scroll in self.main_thread_smooth_scrolls.borrow().iter() {
            if smooth_scroll.stable_node_id == id {
                consider(
                    smooth_scroll.trigger,
                    Some(smooth_scroll.destination_scroll_offset),
                    smooth_scroll.animation.kind(),
                );
            }
        }
        in_flight_scroll
    }

    pub(super) fn in_flight_user_scroll_destination(
        &self,
        id: StableId,
        animation_kind: ScrollAnimationKind,
    ) -> Option<CssPixelPoint> {
        let in_flight_scroll = self.in_flight_scroll_for(id)?;
        if in_flight_scroll.trigger != ScrollTrigger::UserInput || in_flight_scroll.animation_kind != animation_kind {
            return None;
        }
        in_flight_scroll.destination_scroll_offset
    }

    /// The smooth scroll of the box in flight for `trigger`, toward `position` if given, which the compositor runs or
    /// else this thread.
    fn smooth_scroll_in_flight(
        &self,
        id: StableId,
        trigger: ScrollTrigger,
        animation_kind: ScrollAnimationKind,
        position: Option<CssPixelPoint>,
    ) -> Option<SmoothScrollInFlight> {
        let heads_toward = |destination| position.is_none_or(|position| destination == Some(position));
        let pending_index = self
            .pending_async_scroll_operations
            .borrow()
            .iter()
            .position(|pending| {
                pending.stable_node_id == Some(id)
                    && heads_toward(pending.destination_scroll_offset)
                    && pending.trigger == trigger
                    && pending.animation_kind == animation_kind
            });
        if let Some(index) = pending_index {
            return Some(SmoothScrollInFlight::Compositor(index));
        }
        let smooth_scroll_index = self
            .main_thread_smooth_scrolls
            .borrow()
            .iter()
            .position(|smooth_scroll| {
                smooth_scroll.stable_node_id == id
                    && heads_toward(Some(smooth_scroll.destination_scroll_offset))
                    && smooth_scroll.trigger == trigger
                    && smooth_scroll.animation.kind() == animation_kind
            });
        smooth_scroll_index.map(SmoothScrollInFlight::MainThread)
    }

    /// Joins the smooth scroll of the box in flight toward the position with a new promise, if there is one.
    fn join_smooth_scroll_in_flight_toward(
        &self,
        id: StableId,
        position: CssPixelPoint,
        trigger: ScrollTrigger,
        animation_kind: ScrollAnimationKind,
        document: &Document,
    ) -> Option<StoredPromise> {
        let vm = self.vm();
        let in_flight = self.smooth_scroll_in_flight(id, trigger, animation_kind, Some(position))?;
        let promise = StoredPromise::create(vm, document.realm());
        match in_flight {
            SmoothScrollInFlight::Compositor(index) => self.pending_async_scroll_operations.borrow_mut(vm)[index]
                .promises
                .push(promise),
            SmoothScrollInFlight::MainThread(index) => self.main_thread_smooth_scrolls.borrow_mut(vm)[index]
                .promises
                .push(promise),
        }
        Some(promise)
    }

    pub(super) fn abort_in_flight_smooth_scrolls(&self, id: StableId) {
        if self.has_compositor_context() {
            self.request_abort_of_smooth_scroll(id);
        }
        self.resolve_pending_smooth_scrolls(id);
    }

    pub(super) fn abort_in_flight_smooth_scrolls_taken_over_by_user_input(
        &self,
        id: StableId,
        scroll_offset_at_gesture_start: CssPixelPoint,
    ) {
        // A user scroll that is still running belongs to the gesture this input continues, which goes on with the
        // box's sequence once the scroll is taken over from it.
        if self
            .in_flight_scroll_for(id)
            .is_some_and(|scroll| scroll.trigger == ScrollTrigger::UserInput)
        {
            self.note_user_scroll_gesture_of(
                id,
                Some(scroll_offset_at_gesture_start),
                false,
                SnapPositionSelection::AtGestureEnd,
            );
        }

        self.abort_in_flight_smooth_scrolls(id);
    }

    /// The smooth scroll to ask the compositor for, toward `position` or by `relative_displacement`.
    fn requested_smooth_scroll(
        &self,
        operation_id: u64,
        position: CssPixelPoint,
        relative_displacement: Option<CssPixelPoint>,
        animation_kind: ScrollAnimationKind,
    ) -> Compositing_RequestedSmoothScroll {
        Compositing_RequestedSmoothScroll {
            operation_id,
            destination_offset: self.device_scroll_offset(relative_displacement.unwrap_or(position)),
            destination_is_relative: relative_displacement.is_some(),
            relative_lower_bound: libgfx_rust::FloatPoint {
                x: f32::NEG_INFINITY,
                y: f32::NEG_INFINITY,
            },
            relative_upper_bound: libgfx_rust::FloatPoint {
                x: f32::INFINITY,
                y: f32::INFINITY,
            },
            animation_kind,
            initiator: Compositing_SmoothScrollInitiator::UserInput,
            retargets_operation: false,
            settled_user_input_scroll_count: None,
        }
    }

    /// Performs a programmatic scroll of the box of `element`, an element and its unique ID, or of the viewport without
    /// one, as a call in from C++.
    pub(super) fn perform_a_scroll(
        &self,
        element: Option<(CppCell, i64)>,
        position: CssPixelPoint,
        behavior: ScrollBehavior,
        relative_displacement: Option<CssPixelPoint>,
    ) -> StoredPromise {
        let _call_in = self.call_in();
        let Some((element, element_id)) = element else {
            return self.perform_a_scroll_of_the_viewport(
                position,
                behavior,
                None,
                relative_displacement,
                ScrollKind::Absolute,
                ScrollAnimationKind::SmoothScroll,
            );
        };
        self.perform_a_scroll_of_a_scrolling_box(
            StableId::of(element_id, NodeKind::Element),
            &ScrollOfScrollingBox {
                position,
                behavior,
                associated_element: Some(element),
                relative_displacement,
                ..ScrollOfScrollingBox::default()
            },
        )
        .promise
    }

    /// Performs the scroll with an execution context of the realm of the document, which steps that no script runs
    /// need.
    pub(super) fn perform_a_scroll_with_execution_context(
        &self,
        document: &Document,
        id: StableId,
        scroll: ScrollOfScrollingBox,
    ) {
        with_temporary_execution_context(document.realm(), || {
            self.perform_a_scroll_of_a_scrolling_box(id, &scroll);
        });
    }

    pub(super) fn perform_a_scroll_of_a_scrolling_box(
        &self,
        id: StableId,
        scroll: &ScrollOfScrollingBox,
    ) -> PerformedScroll {
        let document = self
            .active_document()
            .expect("a scrolled navigable has an active document");
        let Some(initial_scroll_offset) = self.scroll_offset_for(id) else {
            return PerformedScroll {
                promise: StoredPromise::create_resolved(self.vm(), document.realm(), Value::UNDEFINED),
                destination_is_a_snap_position: false,
            };
        };

        // The scroll joins the box's sequence, which ends without a scrollend event if no scroll in it moves the box.
        self.begin_scroll_sequence(id);
        // Nothing may be left running once the scroll is started, as for an instant scroll that no compositor answers.
        let performed = self.start_a_scroll_of_a_scrolling_box(&document, id, scroll, initial_scroll_offset);
        self.note_scroll_sequences_may_have_completed();
        performed
    }

    fn start_a_scroll_of_a_scrolling_box(
        &self,
        document: &Document,
        id: StableId,
        scroll: &ScrollOfScrollingBox,
        initial_scroll_offset: CssPixelPoint,
    ) -> PerformedScroll {
        let vm = self.vm();
        let &ScrollOfScrollingBox {
            mut position,
            behavior,
            relative_displacement,
            animation_kind,
            ..
        } = scroll;

        // The scroll that settles a gesture is the user's, and runs as one with the user's scrolls in flight.
        let settles_user_scroll_gesture = scroll.trigger == ScrollTrigger::GestureEndSnap;
        let trigger = if settles_user_scroll_gesture {
            ScrollTrigger::UserInput
        } else {
            scroll.trigger
        };
        if trigger == ScrollTrigger::UserInput
            && !settles_user_scroll_gesture
            && self.user_scroll_gesture_for(id).is_none()
        {
            self.note_user_scroll_gesture_of(
                id,
                Some(initial_scroll_offset),
                false,
                SnapPositionSelection::AtGestureEnd,
            );
        }

        // A scroll by a distance goes from wherever the compositor has the box, unless it came to rest at a snap
        // position: that one was selected from where the box is here.
        let mut goes_to_a_snap_position = scroll.destination_snapping == DestinationSnapping::DestinationIsSnapPosition;

        // https://drafts.csswg.org/css-scroll-snap-1/#snap-strictness
        // If a valid snap position exists then the scroll container must snap at the termination of a scroll (if none
        // exist then no snapping occurs).
        if trigger == ScrollTrigger::Programmatic
            && scroll.destination_snapping == DestinationSnapping::SelectSnapPosition
        {
            self.abandon_snapping_of_user_scroll_gesture(id);
            self.update_layout_for_scroll(document, ScrollLayoutUpdate::ElementScroll);
            let mut strategy = SnapSelectionStrategy::default();
            if let Some(displacement) = relative_displacement
                && !displacement.is_zero()
            {
                strategy = SnapSelectionStrategy {
                    r#type: SnapSelectionStrategyType::EndPositionAndDirection,
                    start_offset: Some(initial_scroll_offset),
                    displacement,
                    starting_positions_boundary: None,
                    is_page_scroll: false,
                };
            }
            if let Some(snap_destination) =
                document.select_snap_destination(id, ScrollBoxLookup::Layout, position, &strategy)
            {
                position = snap_destination.position;
                goes_to_a_snap_position = snap_destination.snapped_x || snap_destination.snapped_y;
            }
        }
        let performed = |promise| PerformedScroll {
            promise,
            destination_is_a_snap_position: goes_to_a_snap_position,
        };
        let relative_request_displacement =
            relative_displacement.filter(|_| !goes_to_a_snap_position && id.kind != NodeKind::VisualViewport);

        if scroll.scroll_kind == ScrollKind::Relative || relative_displacement.is_some() {
            // User input that continues a smooth scroll in flight scrolls on from where that scroll is headed.
            let mut relative_scroll_start = initial_scroll_offset;
            if trigger == ScrollTrigger::UserInput
                && behavior == ScrollBehavior::Smooth
                && let Some(destination) = self.in_flight_user_scroll_destination(id, animation_kind)
            {
                relative_scroll_start = destination;
            }
            if let Some(scrolling_box) = document.scroll_box(id, ScrollBoxLookup::Committed) {
                let clamped = scrolling_box.clamp_scroll_offset(position);
                document.record_relative_scroll(id, subtract(clamped, relative_scroll_start));
            }
        }

        let should_scroll_smoothly = scrolls_smoothly(behavior, scroll.associated_element.as_ref());

        // AD-HOC: A smooth scroll requested while a smooth scroll of the same scrolling box toward the same position is
        //         in flight continues that scroll instead of restarting it, matching other engines.
        if should_scroll_smoothly
            && let Some(scroll_promise) =
                self.join_smooth_scroll_in_flight_toward(id, position, trigger, animation_kind, document)
        {
            return performed(scroll_promise);
        }

        // AD-HOC: User input that arrives while the box is already scrolling smoothly under user input retargets that
        //         scroll instead of restarting it.
        if should_scroll_smoothly
            && trigger == ScrollTrigger::UserInput
            && let Some(scroll_promise) =
                self.continue_in_flight_user_smooth_scroll(id, position, relative_request_displacement, animation_kind)
        {
            return performed(scroll_promise);
        }

        // AD-HOC: A wheel step's gesture goes on once no further steps arrive.
        if should_scroll_smoothly
            && trigger == ScrollTrigger::UserInput
            && animation_kind == ScrollAnimationKind::Wheel
            && position == initial_scroll_offset
        {
            return performed(StoredPromise::create_resolved(vm, document.realm(), Value::UNDEFINED));
        }

        // https://drafts.csswg.org/cssom-view-1/#perform-a-scroll
        // 1. Abort any ongoing smooth scroll for box.
        // 2. Resolve all pending scroll promises for box.
        self.abort_in_flight_smooth_scrolls(id);

        // 3. Let scrollPromise be a new promise and return it while the remaining
        //    steps run in parallel.
        let scroll_promise = StoredPromise::create(vm, document.realm());

        // 4. If the user agent honors the scroll-behavior property and either the
        //    requested behavior or the associated element's computed behavior is
        //    smooth, perform a smooth scroll. Otherwise, perform an instant scroll.
        if !should_scroll_smoothly {
            self.store_scroll_offset_in_scroll_range(id, position, CompositorScrollRequest::None);
            // The compositor may have scrolled the box elsewhere since the main thread last heard, so the box jumps to
            // the position even where its offset here is unchanged.
            if self.has_compositor_context() && scroll.instant_scroll_requester == InstantScrollRequester::ThisScroll {
                match relative_request_displacement {
                    Some(displacement) => self.request_relative_scroll(id, displacement, trigger),
                    None => self.request_scroll_jump(id, trigger),
                }
            }
            // The compositor decides where a script's scroll leaves the box, which the scroll ends at once it says.
            if self.has_compositor_context() && trigger == ScrollTrigger::Programmatic {
                let request_id = self.last_scroll_request_id_for(id);
                self.instant_scrolls_awaiting_answers
                    .borrow_mut(vm)
                    .push(super::InstantScrollAwaitingAnswer {
                        stable_node_id: id,
                        request_id,
                        promise: scroll_promise,
                    });
                return performed(scroll_promise);
            }
            scroll_promise.resolve(vm, Value::UNDEFINED);
            return performed(scroll_promise);
        }

        // NB: The compositor has no scroll node for the visual viewport, so the main thread animates it.
        if self.has_compositor_context() && id.kind != NodeKind::VisualViewport {
            let operation_id = {
                let mut state = self.state.borrow_mut();
                state.last_requested_operation_id += 1;
                state.last_requested_operation_id
            };
            let settled_user_input_scroll_count = settles_user_scroll_gesture.then(|| {
                self.state
                    .borrow()
                    .compositor_user_input_scroll_counts
                    .get(&id)
                    .copied()
                    .unwrap_or(0)
            });
            let initiator = if trigger == ScrollTrigger::UserInput {
                Compositing_SmoothScrollInitiator::UserInput
            } else {
                Compositing_SmoothScrollInitiator::Programmatic
            };
            self.request_smooth_scroll(
                id,
                Compositing_RequestedSmoothScroll {
                    initiator,
                    settled_user_input_scroll_count,
                    ..self.requested_smooth_scroll(
                        operation_id,
                        position,
                        relative_request_displacement,
                        animation_kind,
                    )
                },
            );
            self.pending_async_scroll_operations
                .borrow_mut(vm)
                .push(PendingAsyncScrollOperation {
                    operation_id,
                    promises: vec![scroll_promise],
                    stable_node_id: Some(id),
                    destination_scroll_offset: Some(position),
                    trigger,
                    animation_kind,
                    box_clamped_by_layout: false,
                });
            return performed(scroll_promise);
        }

        if position == initial_scroll_offset {
            scroll_promise.resolve(vm, Value::UNDEFINED);
            return performed(scroll_promise);
        }
        let to_float = |offset: CssPixelPoint| libgfx_rust::FloatPoint {
            x: offset.x.to_float(),
            y: offset.y.to_float(),
        };
        self.main_thread_smooth_scrolls
            .borrow_mut(vm)
            .push(MainThreadSmoothScroll {
                stable_node_id: id,
                animation: SmoothScrollAnimation::new(
                    to_float(initial_scroll_offset),
                    to_float(position),
                    1.0,
                    animation_kind,
                ),
                last_tick: ak::time::MonotonicTime::now(),
                elapsed: ak::time::Duration::zero(),
                destination_scroll_offset: position,
                promises: vec![scroll_promise],
                trigger,
            });
        self.request_frame(None);
        performed(scroll_promise)
    }

    fn continue_in_flight_user_smooth_scroll(
        &self,
        id: StableId,
        position: CssPixelPoint,
        relative_displacement: Option<CssPixelPoint>,
        animation_kind: ScrollAnimationKind,
    ) -> Option<StoredPromise> {
        let vm = self.vm();
        let document = self.active_document()?;

        let in_flight = self.smooth_scroll_in_flight(id, ScrollTrigger::UserInput, animation_kind, None)?;
        if let SmoothScrollInFlight::Compositor(index) = in_flight {
            if !self.has_compositor_context() {
                return None;
            }
            let operation_id = self.pending_async_scroll_operations.borrow()[index].operation_id;

            self.request_smooth_scroll(
                id,
                Compositing_RequestedSmoothScroll {
                    retargets_operation: true,
                    ..self.requested_smooth_scroll(operation_id, position, relative_displacement, animation_kind)
                },
            );
            let scroll_promise = StoredPromise::create(vm, document.realm());
            let mut pending_operations = self.pending_async_scroll_operations.borrow_mut(vm);
            if let Some(pending) = pending_operations
                .iter_mut()
                .find(|pending| pending.operation_id == operation_id)
            {
                pending.destination_scroll_offset = Some(position);
                pending.promises.push(scroll_promise);
            }
            return Some(scroll_promise);
        }

        let SmoothScrollInFlight::MainThread(index) = in_flight else {
            unreachable!()
        };
        let scroll_promise = StoredPromise::create(vm, document.realm());
        {
            let mut smooth_scrolls = self.main_thread_smooth_scrolls.borrow_mut(vm);
            let smooth_scroll = &mut smooth_scrolls[index];
            let elapsed = smooth_scroll.elapsed;
            smooth_scroll.animation.retarget(
                libgfx_rust::FloatPoint {
                    x: position.x.to_float(),
                    y: position.y.to_float(),
                },
                elapsed,
            );
            smooth_scroll.destination_scroll_offset = position;
            smooth_scroll.promises.push(scroll_promise);
        }
        self.request_frame(None);
        Some(scroll_promise)
    }

    pub(super) fn perform_a_scroll_step_for_key_input(
        &self,
        scroll_container: ScrollBox,
        delta: CssPixelPoint,
        strategy_type: SnapSelectionStrategyType,
        is_page_scroll: bool,
    ) -> bool {
        if self.perform_a_snapped_scroll_for_key_input(
            scroll_container,
            delta,
            strategy_type,
            ScrollKind::Relative,
            is_page_scroll,
        ) {
            return true;
        }

        let scrolling_box = scroll_container.facts();
        let (Some(document), Some(id)) = (self.active_document(), scrolling_box.stable_id) else {
            return false;
        };
        let Some(current_scroll_offset) = self.scroll_offset_for(id) else {
            return false;
        };

        // A key continues the pending destination of a keyboard scroll, including a snap on the other axis, so a burst
        // of presses travels the sum of their distances however far the animation has progressed.
        let step_start = self
            .in_flight_user_scroll_destination(id, ScrollAnimationKind::Keyboard)
            .unwrap_or(current_scroll_offset);
        let destination = scroll_container.clamp_scroll_offset(add(step_start, delta));
        if destination == step_start {
            return true;
        }

        // NB: The compositor animates the key steps it performs regardless of scroll-behavior, so the steps it leaves
        //     to the main thread animate too.
        if scrolling_box.is_viewport {
            // NB: The viewport's scroll is expressed relative to the visual viewport's page position, which can be
            //     offset from the layout viewport's scroll offset while pinch-zoomed.
            self.scroll_viewport_by_delta(
                subtract(destination, step_start),
                ScrollBehavior::Smooth,
                ScrollKind::Relative,
                ScrollAnimationKind::Keyboard,
            );
            return true;
        }
        self.perform_a_scroll_with_execution_context(
            &document,
            id,
            ScrollOfScrollingBox {
                position: destination,
                behavior: ScrollBehavior::Smooth,
                trigger: ScrollTrigger::UserInput,
                relative_displacement: Some(delta),
                animation_kind: ScrollAnimationKind::Keyboard,
                scroll_kind: ScrollKind::Relative,
                ..ScrollOfScrollingBox::default()
            },
        );
        true
    }

    pub(super) fn perform_a_snapped_scroll_for_key_input(
        &self,
        scroll_container: ScrollBox,
        delta: CssPixelPoint,
        strategy_type: SnapSelectionStrategyType,
        scroll_kind: ScrollKind,
        is_page_scroll: bool,
    ) -> bool {
        let (Some(document), Some(id)) = (self.active_document(), scroll_container.facts().stable_id) else {
            return false;
        };
        let Some(current_scroll_offset) = self.scroll_offset_for(id) else {
            return false;
        };

        // A scroll started for any reason other than user input is going somewhere the gesture never asked for, so a
        // gesture's steps then travel from the scrolling box itself instead.
        let in_flight_destination = self
            .in_flight_scroll_for(id)
            .filter(|scroll| scroll.trigger == ScrollTrigger::UserInput)
            .and_then(|scroll| scroll.destination_scroll_offset);

        // A step selects its snap position from the offset the gesture's input deltas have reached rather than from
        // the snap position it is scrolling to, so a burst of steps advances by the distance they asked for instead
        // of by one snap position each.
        let latched_gesture = self.user_scroll_gesture_for(id);
        let step_start = match (latched_gesture, in_flight_destination) {
            (Some(gesture), Some(_)) => gesture.unsnapped_scroll_destination.unwrap_or(current_scroll_offset),
            _ => current_scroll_offset,
        };
        let unsnapped_destination = scroll_container.clamp_scroll_offset(add(step_start, delta));

        // https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
        // NOTE: Scroll snapping responds to a relative scroll by finding the nearest valid snap position in the
        //       intended direction (if possible), so a snapped element can't get "trapped" when the snap positions are
        //       far apart.
        let strategy = SnapSelectionStrategy {
            r#type: strategy_type,
            start_offset: Some(step_start),
            displacement: delta,
            // NB: A step with only an intended direction ignores every snap position up to the offset its input asked
            //     for. A step with an intended end position selects the snap position nearest that destination, so
            //     snap positions short of it remain selectable.
            starting_positions_boundary: (strategy_type == SnapSelectionStrategyType::Direction)
                .then_some(unsnapped_destination),
            is_page_scroll,
        };
        let destination = scroll_container.select_snap_destination(unsnapped_destination, &strategy);
        // NB: The step travels only along axes the container selects no snap position in, so it is left to the
        //     ordinary relative scroll.
        let zero = CssPixels::default();
        if !(destination.snapped_x && delta.x != zero) && !(destination.snapped_y && delta.y != zero) {
            return false;
        }
        document.record_snapped_areas(id, &destination);
        let snap_destination = destination.position;

        // NB: A step whose selected snap position is where the scrolling box already rests, or is already scrolling
        //     to, is consumed without disturbing where it is going.
        let step_rests_at_its_snap_position =
            snap_destination == in_flight_destination.unwrap_or(current_scroll_offset);
        if !step_rests_at_its_snap_position {
            self.note_user_scroll_gesture_of(id, Some(current_scroll_offset), false, SnapPositionSelection::PerScroll);
        }

        // NB: Noting the gesture above may have moved the sequence the offset is recorded on, so it is looked up again.
        self.update_user_scroll_gesture(id, |gesture| {
            gesture.unsnapped_scroll_destination = Some(unsnapped_destination);
        });

        if step_rests_at_its_snap_position {
            return true;
        }

        self.perform_a_scroll_with_execution_context(
            &document,
            id,
            ScrollOfScrollingBox {
                position: snap_destination,
                behavior: ScrollBehavior::Smooth,
                trigger: ScrollTrigger::UserInput,
                animation_kind: ScrollAnimationKind::Keyboard,
                scroll_kind,
                ..ScrollOfScrollingBox::default()
            },
        );
        true
    }

    pub(super) fn continued_scroll_step_moves(
        &self,
        scrolling_box: ScrollBox,
        delta: CssPixelPoint,
        animation_kind: ScrollAnimationKind,
    ) -> bool {
        let facts = scrolling_box.facts();
        let delta = zero_axes_the_box_does_not_scroll(delta, &facts);
        if delta.is_zero() {
            return false;
        }

        let mut step_start = facts.scroll_offset;
        if self.active_document().is_some()
            && let Some(id) = facts.stable_id
            && let Some(destination) = self.in_flight_user_scroll_destination(id, animation_kind)
        {
            step_start = destination;
            // A key travels from the offset its gesture's input deltas have reached while a snap scroll is in flight,
            // so a box scrolling to a snap position at its extent goes on taking keys until their input reaches it.
            if animation_kind == ScrollAnimationKind::Keyboard
                && let Some(unsnapped) = self
                    .user_scroll_gesture_for(id)
                    .and_then(|gesture| gesture.unsnapped_scroll_destination)
            {
                step_start = unsnapped;
            }
        }
        scrolling_box.clamp_scroll_offset(add(step_start, delta)) != step_start
    }

    pub(super) fn scroll_scrolling_box_by_delta(
        &self,
        scrolling_box: ScrollBox,
        delta: CssPixelPoint,
        scroll_kind: ScrollKind,
        animation_kind: ScrollAnimationKind,
    ) -> bool {
        let Some(document) = self.active_document() else {
            return false;
        };

        let facts = scrolling_box.facts();
        if facts.is_viewport {
            return false;
        }

        let delta = zero_axes_the_box_does_not_scroll(delta, &facts);
        if delta.is_zero() {
            return false;
        }

        let Some(id) = facts.stable_id else {
            return false;
        };

        let start_offset = self
            .in_flight_user_scroll_destination(id, animation_kind)
            .unwrap_or(facts.scroll_offset);
        let position = scrolling_box.clamp_scroll_offset(add(start_offset, delta));
        if position == start_offset {
            self.extend_user_scroll_gesture_of(id);
            return false;
        }

        let relative_displacement = (scroll_kind == ScrollKind::Relative).then_some(delta);
        self.perform_a_scroll_with_execution_context(
            &document,
            id,
            ScrollOfScrollingBox {
                position,
                behavior: ScrollBehavior::Smooth,
                trigger: ScrollTrigger::UserInput,
                relative_displacement,
                animation_kind,
                scroll_kind,
                ..ScrollOfScrollingBox::default()
            },
        );
        true
    }

    pub(super) fn scroll_viewport_by_delta(
        &self,
        delta: CssPixelPoint,
        behavior: ScrollBehavior,
        scroll_kind: ScrollKind,
        animation_kind: ScrollAnimationKind,
    ) -> bool {
        let document = self
            .active_document()
            .expect("a scrolled navigable has an active document");

        let in_flight_aware_page_position = || {
            let mut visual_viewport = document.visual_viewport();
            let mut page_position = point(
                CssPixels::nearest_value_for(visual_viewport.page_left()),
                CssPixels::nearest_value_for(visual_viewport.page_top()),
            );
            if behavior != ScrollBehavior::Smooth {
                return page_position;
            }
            if let Some(destination) = self.in_flight_user_scroll_destination(document.viewport_id(), animation_kind) {
                page_position = add(page_position, subtract(destination, self.viewport_scroll_offset()));
            }
            if let Some(destination) =
                self.in_flight_user_scroll_destination(document.visual_viewport_id(), animation_kind)
            {
                page_position = add(page_position, subtract(destination, visual_viewport.offset()));
            }
            page_position
        };

        let page_position = in_flight_aware_page_position();
        let relative_displacement = (scroll_kind == ScrollKind::Relative).then_some(delta);
        self.perform_a_scroll_of_the_viewport(
            add(page_position, delta),
            behavior,
            Some(delta),
            relative_displacement,
            scroll_kind,
            animation_kind,
        );

        in_flight_aware_page_position() != page_position
    }

    // https://drafts.csswg.org/cssom-view/#viewport-perform-a-scroll
    pub(super) fn perform_a_scroll_of_the_viewport(
        &self,
        position: CssPixelPoint,
        behavior: ScrollBehavior,
        user_input_delta: Option<CssPixelPoint>,
        relative_displacement: Option<CssPixelPoint>,
        scroll_kind: ScrollKind,
        animation_kind: ScrollAnimationKind,
    ) -> StoredPromise {
        let vm = self.vm();

        // 1. Let doc be the viewport’s associated Document.
        let doc = self
            .active_document()
            .expect("a scrolled navigable has an active document");

        // AD-HOC: User input keeps the scroll gesture in progress even when this scroll does not move the viewport,
        //         such as when a held scroll key repeats at the scroll extent.
        let trigger = if user_input_delta.is_some() {
            self.extend_user_scroll_gesture_of(doc.viewport_id());
            self.extend_user_scroll_gesture_of(doc.visual_viewport_id());
            ScrollTrigger::UserInput
        } else {
            ScrollTrigger::Programmatic
        };

        // 2. Let vv be the VisualViewport whose associated document is doc.
        let mut vv = doc.visual_viewport();

        let viewport_rect = self.viewport_rect();

        // 3. Let maxX be the difference between viewport’s scrolling box’s width and the value of vv’s width attribute.
        let max_x = viewport_rect.width.to_double() - vv.width();

        // 4. Let maxY be the difference between viewport’s scrolling box’s height and the value of vv’s height
        //    attribute.
        let max_y = viewport_rect.height.to_double() - vv.height();

        // 5. Let dx be the horizontal component of position - the value vv’s pageLeft attribute
        let dx = position.x.to_double() - vv.page_left();

        // 6. Let dy be the vertical component of position - the value of vv’s pageTop attribute
        let dy = position.y.to_double() - vv.page_top();

        // 7. Let visual x be the value of vv’s offsetLeft attribute.
        let visual_x = vv.offset_left();

        // 8. Let visual y be the value of vv’s offsetTop attribute.
        let visual_y = vv.offset_top();

        // 9. Let visual dx be min(maxX, max(0, visual x + dx)) - visual x.
        let visual_dx = max_x.min(0f64.max(visual_x + dx)) - visual_x;

        // 10. Let visual dy be min(maxY, max(0, visual y + dy)) - visual y.
        let visual_dy = max_y.min(0f64.max(visual_y + dy)) - visual_y;

        // 11. Let layout dx be dx - visual dx
        let layout_dx = dx - visual_dx;

        // 12. Let layout dy be dy - visual dy
        let layout_dy = dy - visual_dy;

        // 13. Let element be doc’s root element if there is one, null otherwise.
        let element = doc.document_element();

        let visual_delta = point(
            CssPixels::nearest_value_for(visual_dx),
            CssPixels::nearest_value_for(visual_dy),
        );

        // NB: The compositor may have the visual viewport somewhere this navigable has yet to hear of, so it splits an
        //     instant scroll by a distance itself, from where it has both viewports. The split here is what the main
        //     thread sees until the compositor answers.
        let compositor_splits_the_scroll = self.has_compositor_context()
            && relative_displacement.is_some()
            && !scrolls_smoothly(behavior, element.as_ref());
        let instant_scroll_requester = if compositor_splits_the_scroll {
            InstantScrollRequester::Caller
        } else {
            InstantScrollRequester::ThisScroll
        };

        // 14. Perform a scroll of the viewport’s scrolling box to its current scroll position + (layout dx, layout dy)
        //     with element as the associated element, and behavior as the scroll behavior. Let scrollPromise1 be the
        //     Promise returned from this step.
        let realm = doc.realm();
        with_temporary_execution_context(realm, || {
            let delta = point(
                CssPixels::nearest_value_for(layout_dx),
                CssPixels::nearest_value_for(layout_dy),
            );

            // NB: Must update layout before accessing paintables.
            self.update_layout_for_scroll(&doc, ScrollLayoutUpdate::ViewportScroll);

            let viewport_id = doc.viewport_id();
            let viewport = doc.scroll_box(viewport_id, ScrollBoxLookup::Layout);
            let scroll_visual_viewport = || {
                self.perform_a_scroll_of_a_scrolling_box(
                    doc.visual_viewport_id(),
                    &ScrollOfScrollingBox {
                        position: add(doc.visual_viewport().offset(), visual_delta),
                        behavior,
                        trigger,
                        associated_element: doc.document_element(),
                        animation_kind,
                        scroll_kind,
                        instant_scroll_requester,
                        ..ScrollOfScrollingBox::default()
                    },
                )
            };

            // Even a zero-distance layout scroll would interrupt a smooth scroll from script.
            if let Some(input_delta) = user_input_delta
                && viewport
                    .is_none_or(|viewport| zero_axes_the_box_does_not_scroll(input_delta, &viewport.facts()).is_zero())
            {
                if visual_delta.is_zero() {
                    return StoredPromise::create_resolved(vm, realm, Value::UNDEFINED);
                }
                return scroll_visual_viewport().promise;
            }

            let (minimum, maximum) = viewport.map(ScrollBox::scroll_range).unwrap_or_default();
            let viewport_scroll_offset = self.viewport_scroll_offset();
            // NOTE: Clamp to the scrolling area.
            let clamp_axis = |offset: CssPixels, delta: CssPixels, minimum: CssPixels, maximum: CssPixels| {
                CssPixels::nearest_value_for(
                    (offset.to_double() + delta.to_double()).clamp(minimum.to_double(), maximum.to_double()),
                )
            };
            let new_viewport_scroll_offset = point(
                clamp_axis(viewport_scroll_offset.x, delta.x, minimum.x, maximum.x),
                clamp_axis(viewport_scroll_offset.y, delta.y, minimum.y, maximum.y),
            );

            // A scroll of the viewport by a distance moves the layout viewport by the part the visual viewport does
            // not take.
            let mut layout_relative_displacement = relative_displacement.map(|_| delta);
            // A step of the user's goes on from where the user's scroll of the layout viewport is headed.
            if layout_relative_displacement.is_some()
                && trigger == ScrollTrigger::UserInput
                && behavior == ScrollBehavior::Smooth
                && let Some(destination) = self.in_flight_user_scroll_destination(viewport_id, animation_kind)
            {
                layout_relative_displacement = Some(subtract(add(viewport_scroll_offset, delta), destination));
            }

            let associated_element = doc.document_element();
            let layout_viewport_scroll = with_temporary_execution_context(realm, || {
                self.perform_a_scroll_of_a_scrolling_box(
                    viewport_id,
                    &ScrollOfScrollingBox {
                        position: new_viewport_scroll_offset,
                        behavior,
                        trigger,
                        associated_element,
                        relative_displacement: layout_relative_displacement,
                        animation_kind,
                        scroll_kind,
                        instant_scroll_requester,
                        ..ScrollOfScrollingBox::default()
                    },
                )
            });

            // 15. Perform a scroll of vv’s scrolling box to its current scroll position + (visual dx, visual dy) with
            //     element as the associated element, and behavior as the scroll behavior. Let scrollPromise2 be the
            //     Promise returned from this step.
            let visual_viewport_scroll = scroll_visual_viewport();

            if compositor_splits_the_scroll {
                // A layout viewport that came to rest at a snap position goes there, and the visual viewport with it.
                if layout_viewport_scroll.destination_is_a_snap_position {
                    self.request_scroll_jump(doc.viewport_id(), trigger);
                    self.request_scroll_jump(doc.visual_viewport_id(), trigger);
                } else {
                    self.request_viewport_scroll_by_a_distance(
                        relative_displacement.expect("the compositor splits a scroll by a distance"),
                        max_x,
                        max_y,
                        trigger,
                    );
                }
            }

            // 16. Let scrollPromise be a new Promise.
            let scroll_promise = StoredPromise::create(vm, realm);

            // 17. Return scrollPromise, and run the remaining steps in parallel.
            // 18. Resolve scrollPromise when both scrollPromise1 and scrollPromise2 have settled.
            with_temporary_execution_context_and_callbacks(realm, || {
                wait_for_all(
                    vm,
                    realm,
                    &[
                        layout_viewport_scroll.promise.raw(),
                        visual_viewport_scroll.promise.raw(),
                    ],
                    scroll_promise,
                    |vm: &Vm, scroll_promise| scroll_promise.resolve(vm, Value::UNDEFINED),
                    |vm: &Vm, scroll_promise, _| scroll_promise.resolve(vm, Value::UNDEFINED),
                );
            });
            scroll_promise
        })
    }

    // https://drafts.csswg.org/css-scroll-snap-1/#re-snap
    pub(super) fn re_snap_scroll_containers_after_layout_change(&self) {
        // If the content or layout of the document changes (e.g. content is added, moved, deleted, resized) such that
        // the content of a snapport changes, the UA must re-evaluate the resulting scroll position, and re-snap if
        // required.

        // NB: The scroll of a re-snap can lay the document out.
        if self.is_re_snapping_scroll_containers.get() {
            return;
        }
        let Some(document) = self.active_document() else {
            return;
        };
        let snap_containers = cssom_view::take_scroll_containers_to_re_snap(on_main_thread(), document.node());
        if snap_containers.is_empty() {
            return;
        }

        self.is_re_snapping_scroll_containers.set(true);
        let _call_in = self.call_in();
        let mut any_snap_container_deferred = false;
        for slot in snap_containers {
            let snap_container = super::exports::layout_box(document.node(), slot.index);
            if snap_container.has_committed_box() {
                any_snap_container_deferred |= self.re_snap(snap_container);
            }
        }
        self.is_re_snapping_scroll_containers.set(false);

        // A deferred snap container re-snaps once the scroll that owns it completes and settlement runs this again.
        if any_snap_container_deferred {
            cssom_view::schedule_scroll_container_resnap(on_main_thread(), document.node());
        }
    }

    /// Answers whether the re-snap waits for a scroll or a gesture of the box to settle.
    fn re_snap(&self, snap_container: ScrollBox<'_>) -> bool {
        let Some(id) = snap_container.facts().stable_id else {
            return false;
        };
        // A scrolling box that is being scrolled re-snaps once that scroll settles from wherever it comes to rest,
        // rather than having the position it is moving toward re-evaluated out from under it.
        if self.user_scroll_gesture_for(id).is_some() || self.in_flight_scroll_for(id).is_some() || self.is_held(id) {
            return true;
        }
        let (Some(current_scroll_offset), Some(document)) = (self.scroll_offset_for(id), self.active_document()) else {
            return false;
        };
        let (position, re_snapped_to_same_areas) = ScrollBox {
            document: document.node(),
            ..snap_container
        }
        .select_resnap_destination(&id, current_scroll_offset);
        if position == current_scroll_offset {
            return false;
        }

        // Scrolling behavior for re-snapping to the same box as before however, is UA-defined. The UA may, for
        // example, when snapped to the start of a section, choose not to animate the scroll to the section's new
        // position as content is dynamically added earlier in the document in order to create the illusion of not
        // scrolling.
        // NB: Re-snapping to snap areas the container was already snapped to is therefore instant.
        // Scrolling required by a re-snap operation to a new or different box must behave and animate the same way as
        // any other scroll-into-view operation, including honoring controls such as scroll-behavior.
        let behavior = if re_snapped_to_same_areas {
            ScrollBehavior::Instant
        } else {
            ScrollBehavior::Auto
        };
        let associated_element = if id.kind == NodeKind::Viewport {
            document.document_element()
        } else {
            // SAFETY: The element is live.
            cssom_view::element_of(on_main_thread(), document.node(), id.node_id)
                .map(|element| unsafe { CppCell::from_raw(element.as_ptr()) })
        };
        self.perform_a_scroll_with_execution_context(
            &document,
            id,
            ScrollOfScrollingBox {
                position,
                behavior,
                associated_element,
                destination_snapping: DestinationSnapping::DestinationIsSnapPosition,
                ..ScrollOfScrollingBox::default()
            },
        );
        false
    }
}
