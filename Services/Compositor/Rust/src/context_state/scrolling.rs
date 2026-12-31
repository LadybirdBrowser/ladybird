/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scroll requests and animations for a compositor context.

use super::*;
use libgfx_rust::{scale_matrix, translation_matrix};

impl ContextState {
    pub fn handle_pinch_event(&mut self, event: &PinchEvent) -> ContextUpdateResult {
        if !self.presents_to_client() || !self.has_async_scrolling_state {
            return Default::default();
        }
        if self.scene.visual_context_tree().is_none() {
            return Default::default();
        }
        // NB: A step with nothing to zoom, as at a limit of the scale, is the compositor's all the same: the main thread,
        //     whose scale may lag behind, must not zoom for it.
        let scale = 1.0 + event.scale_delta;
        if scale == 1.0 {
            return ContextUpdateResult {
                accepted: true,
                ..Default::default()
            };
        }
        let mut transform = self.scene.visual_viewport_transform();
        let old_scale = transform.matrix.elements[0][0];
        if old_scale <= 0.0 {
            return Default::default();
        }
        let new_scale = clamp(old_scale as f64 * scale, 1.0, 5.0);
        let applied_scale = (new_scale / old_scale as f64) as f32;
        if applied_scale == 1.0 {
            return ContextUpdateResult {
                accepted: true,
                ..Default::default()
            };
        }
        let position = FloatPoint {
            x: event.position.x as f32,
            y: event.position.y as f32,
        };
        let gesture_transform = translation_matrix(position.x, position.y, 0.0)
            .multiplied(scale_matrix(applied_scale, applied_scale, 1.0))
            .multiplied(translation_matrix(-position.x, -position.y, 0.0));
        transform.matrix = gesture_transform.multiplied(transform.matrix);
        clamp_visual_viewport_transform_to_viewport(&mut transform, self.async_scroll_tree.state().viewport_rect);
        self.move_visual_viewport(
            self.async_scroll_tree.document_id(),
            transform,
            VisualViewportMoveCause::Pinch,
        );
        ContextUpdateResult {
            accepted: true,
            frame_to_present: Some(PendingFrame::within(self.async_scrolling_viewport_rect)),
            should_request_rendering_update: false,
            ..Default::default()
        }
    }

    pub(super) fn start_snap_scroll(
        &mut self,
        scroll_node_index: SpatialNodeIndex,
        snap_scroll: SnapScrollStart,
        settles_gesture: bool,
        now: MonotonicTime,
    ) -> AsyncScrollOperationID {
        let stable_node_id = snap_scroll.stable_node_id;
        // A snap scroll of this context's own that is still running is replaced by the new one; any other scroll of the
        // box is taken over by the input.
        let running_animation = self
            .smooth_scroll_animations
            .iter()
            .find(|animation| animation.stable_node_id == stable_node_id);
        if let Some(running_animation) = running_animation {
            if !self
                .scroll_snap_controller
                .is_snap_scroll(stable_node_id, running_animation.operation_id)
            {
                self.async_scroll_update_outbox
                    .note_operation_taken_over_by_user_input(running_animation.operation_id);
            }
            // Keep the accumulation state the controller just recorded when selecting this snap destination.
            self.retire_smooth_scroll_animation(stable_node_id);
        }
        let current_offset = self
            .async_scroll_tree
            .scroll_offset_for_node(scroll_node_index, &self.scroll_state_snapshot);
        assert!(current_offset.is_some());
        let destination = snap_scroll.selection.position;
        let operation_id = self.async_scroll_update_outbox.allocate_operation_id();
        self.smooth_scroll_animations.push(ActiveSmoothScrollAnimation {
            stable_node_id,
            operation_id,
            animation: self.user_scroll_animation(
                current_offset.unwrap(),
                self.async_scroll_tree.device_offset_from_css_pixels(destination),
                snap_scroll.animation_kind,
            ),
            started_at: now,
            last_sampled_at: now,
            is_user_scroll: true,
            heads_to_end_of_scroll_range: false,
        });
        self.scroll_snap_controller
            .did_start_snap_scroll(stable_node_id, operation_id, destination);
        self.note_user_input_scrolled(stable_node_id);
        self.async_scroll_update_outbox
            .record_started_user_scroll(StartedUserScroll {
                stable_node_id,
                operation_id,
                initial_scroll_offset: snap_scroll.initial_scroll_offset,
                unsnapped_scroll_destination: snap_scroll.unsnapped_scroll_destination,
                relative_scroll_delta: snap_scroll.relative_scroll_delta,
                selection: snap_scroll.selection,
                settles_gesture,
                is_absolute_scroll: snap_scroll.is_absolute_scroll,
                animation_kind: Some(snap_scroll.animation_kind),
            });
        operation_id
    }

    /// The end of a gesture snaps the boxes it panned; the first snap scroll it starts is the operation a caller
    /// follows.
    pub(super) fn snap_at_gesture_end(&mut self, now: MonotonicTime) -> Option<AsyncScrollOperationID> {
        let mut operation_id = None;
        for snap in self
            .scroll_snap_controller
            .decide_gesture_end(&self.async_scroll_tree, &self.scroll_state_snapshot)
        {
            let started_operation_id = self.start_snap_scroll(snap.scroll_node_index, snap.snap_scroll, true, now);
            if operation_id.is_none() {
                operation_id = Some(started_operation_id);
            }
        }
        operation_id
    }

    /// A step of a wheel gesture that is latched to the node. A stretch of the node is relaxed before the visual
    /// viewport is panned, the node only scrolls by what both leave of the step, and what the node cannot scroll by
    /// either is what pulls it past its edge.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn perform_wheel_scroll_of_node(
        &mut self,
        scroll_node_index: SpatialNodeIndex,
        delta: FloatPoint,
        wheel_delta_precision: WheelDeltaPrecision,
        scroll_gesture_phase: ScrollGesturePhase,
        operation_tracking: AsyncScrollOperationTracking,
        scroll_chaining: ScrollChaining,
        visual_viewport_panning: VisualViewportPanning,
        now: MonotonicTime,
    ) -> WheelScrollOutcome {
        let pans_visual_viewport = visual_viewport_panning == VisualViewportPanning::BeforeScrolling;
        let magnification = if pans_visual_viewport {
            self.scene.visual_viewport_magnification()
        } else {
            1.0
        };
        let step_delta = delta.scaled(1.0 / magnification);
        let latched_node = self.async_scroll_tree.scroll_node_for_index(scroll_node_index).copied();
        // A step that finds the scroller at the end of its scroll range stretches it without scrolling it.
        if let Some(latched_node) = &latched_node {
            self.note_use_of_scroller(latched_node);
        }
        let step_can_stretch_elastically =
            self.wheel_step_can_stretch_elastically(wheel_delta_precision, scroll_gesture_phase);
        let fingers_can_stretch_latched_scroller = step_can_stretch_elastically
            && scroll_gesture_phase == ScrollGesturePhase::Ongoing
            && latched_node.is_some();
        let mut momentum_can_bounce_latched_scroller = step_can_stretch_elastically
            && scroll_gesture_phase == ScrollGesturePhase::Momentum
            && latched_node.is_some()
            && self
                .wheel_gesture_routing
                .momentum_of_latched_gesture_can_spring_scroller_back();
        let presented_stretch_of_latched_scroller = |controller: &ElasticOverscrollController| {
            latched_node.map_or(FloatPoint::default(), |node| controller.stretch_of(node.stable_node_id))
        };
        let stretch_before_step = presented_stretch_of_latched_scroller(&self.elastic_overscroll_controller);
        // Momentum only arrives once the fingers have lifted, and its first step can be the first sign that they did.
        if step_can_stretch_elastically && scroll_gesture_phase == ScrollGesturePhase::Momentum {
            self.elastic_overscroll_controller.release_held_by_fingers(now);
        }
        if momentum_can_bounce_latched_scroller
            && self
                .elastic_overscroll_controller
                .has_active_overscroll_of(latched_node.as_ref().unwrap().stable_node_id)
        {
            // The fingers lifted from a stretched scroller, which this momentum already springs back with.
            self.wheel_gesture_routing
                .set_momentum_of_latched_gesture_has_sprung_scroller_back(true);
            momentum_can_bounce_latched_scroller = false;
        }
        // A stretched scroller is past the edge of everything the gesture moves, so the fingers relax the stretch before
        // they pan the visual viewport away from its own edge.
        let mut delta_left = delta;
        if fingers_can_stretch_latched_scroller {
            self.wheel_gesture_routing
                .set_momentum_of_latched_gesture_has_sprung_scroller_back(false);
            let step_delta_left = self
                .elastic_overscroll_controller
                .relax_by(latched_node.as_ref().unwrap().stable_node_id, step_delta);
            if step_delta_left != step_delta {
                delta_left = step_delta_left.scaled(magnification);
            }
        }
        let mut outcome = WheelScrollOutcome::default();
        let mut visual_viewport_took_rest_of_step = false;
        if pans_visual_viewport {
            let panned_delta = self.pan_visual_viewport_by(delta_left);
            if !panned_delta.is_zero() {
                delta_left = delta_left - panned_delta;
                visual_viewport_took_rest_of_step = delta_left.is_zero();
                outcome.viewport_rect_to_present = Some(self.async_scrolling_viewport_rect);
            }
        }
        let mut delta_the_scroller_did_not_scroll_by = None;
        if !visual_viewport_took_rest_of_step {
            let node_scroll = self.scroll_node_by_wheel_delta(
                scroll_node_index,
                delta_left.scaled(1.0 / magnification),
                wheel_delta_precision,
                scroll_gesture_phase,
                operation_tracking,
                scroll_chaining,
                now,
            );
            outcome.operation_id = node_scroll.outcome.operation_id;
            if node_scroll.outcome.viewport_rect_to_present.is_some() {
                outcome.viewport_rect_to_present = node_scroll.outcome.viewport_rect_to_present;
            }
            delta_the_scroller_did_not_scroll_by = node_scroll.delta_the_node_did_not_scroll_by;
        }
        if let Some(delta_left) = delta_the_scroller_did_not_scroll_by {
            if fingers_can_stretch_latched_scroller {
                self.pull_elastic_overscroll_by(latched_node.as_ref().unwrap(), step_delta, delta_left);
            } else if momentum_can_bounce_latched_scroller
                && self.pull_elastic_overscroll_by(latched_node.as_ref().unwrap(), step_delta, delta_left)
            {
                // Momentum that carries a scroller into its edge bounces it: the velocity it arrives with takes the
                // rebound out past the edge before the rebound brings it back.
                self.elastic_overscroll_controller.release_held_by_fingers(now);
                self.wheel_gesture_routing
                    .set_momentum_of_latched_gesture_has_sprung_scroller_back(true);
            }
        }
        if outcome.viewport_rect_to_present.is_none()
            && presented_stretch_of_latched_scroller(&self.elastic_overscroll_controller) != stretch_before_step
        {
            outcome.viewport_rect_to_present = Some(self.async_scrolling_viewport_rect);
            outcome.only_elastic_overscroll_changed = true;
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn scroll_node_by_wheel_delta(
        &mut self,
        mut scroll_node_index: SpatialNodeIndex,
        delta: FloatPoint,
        wheel_delta_precision: WheelDeltaPrecision,
        scroll_gesture_phase: ScrollGesturePhase,
        operation_tracking: AsyncScrollOperationTracking,
        scroll_chaining: ScrollChaining,
        now: MonotonicTime,
    ) -> NodeScrollByWheelDelta {
        let mut outcome = WheelScrollOutcome::default();
        let mut wheel_scroll_target = None;
        if wheel_delta_precision == WheelDeltaPrecision::Discrete {
            wheel_scroll_target = self.async_scroll_tree.select_wheel_scroll_target(
                scroll_node_index,
                delta,
                &self.scroll_state_snapshot,
                &|stable_node_id| self.in_flight_wheel_destination(stable_node_id),
                scroll_chaining,
            );
            if let Some(target) = &wheel_scroll_target {
                let Some(index) = self
                    .async_scroll_tree
                    .scroll_node_index_for_stable_id(target.stable_node_id)
                else {
                    return NodeScrollByWheelDelta {
                        outcome,
                        delta_the_node_did_not_scroll_by: None,
                    };
                };
                scroll_node_index = index;
                self.wheel_gesture_routing.relatch_to(target.stable_node_id);
            }
        }
        let css_delta = self.async_scroll_tree.css_pixels_from_device_offset(delta);
        let mut decision = None;
        if wheel_delta_precision == WheelDeltaPrecision::Discrete {
            let mut scroll_in_flight_destination = None;
            if let Some(node) = self.async_scroll_tree.scroll_node_for_index(scroll_node_index) {
                scroll_in_flight_destination = self
                    .in_flight_wheel_destination(node.stable_node_id)
                    .map(|offset| self.async_scroll_tree.css_pixels_from_device_offset(offset));
            }
            decision = self.scroll_snap_controller.decide_discrete_step(
                &self.async_scroll_tree,
                &self.scroll_state_snapshot,
                scroll_node_index,
                css_delta,
                scroll_in_flight_destination,
                now,
            );
        } else if scroll_gesture_phase == ScrollGesturePhase::Momentum {
            decision = self.scroll_snap_controller.decide_momentum_delta(
                &self.async_scroll_tree,
                &self.scroll_state_snapshot,
                scroll_node_index,
                css_delta,
            );
        }
        if let Some(decision) = decision {
            self.schedule_end_of_scroll_step_gestures(now);
            if let StepDecision::SnapScrollStart(mut snap_scroll) = decision {
                if wheel_delta_precision == WheelDeltaPrecision::Discrete {
                    snap_scroll.animation_kind = ScrollAnimationKind::Wheel;
                }
                let operation_id = self.start_snap_scroll(scroll_node_index, snap_scroll, false, now);
                if operation_tracking == AsyncScrollOperationTracking::Yes {
                    outcome.operation_id = Some(operation_id);
                }
                outcome.viewport_rect_to_present = Some(self.async_scrolling_viewport_rect);
                return NodeScrollByWheelDelta {
                    outcome,
                    delta_the_node_did_not_scroll_by: None,
                };
            }
            if operation_tracking == AsyncScrollOperationTracking::Yes {
                outcome.operation_id = Some(self.async_scroll_update_outbox.allocate_operation_id());
                self.async_scroll_update_outbox
                    .complete_operation(outcome.operation_id.unwrap());
            }
            return NodeScrollByWheelDelta {
                outcome,
                delta_the_node_did_not_scroll_by: None,
            };
        }
        if wheel_delta_precision == WheelDeltaPrecision::Discrete {
            outcome.operation_id = Some(self.smooth_wheel_scroll_by(wheel_scroll_target.as_ref(), now));
            if wheel_scroll_target.is_some() {
                outcome.viewport_rect_to_present = Some(self.async_scrolling_viewport_rect);
            }
            return NodeScrollByWheelDelta {
                outcome,
                delta_the_node_did_not_scroll_by: None,
            };
        }
        self.cancel_smooth_scroll_taken_over_by_user_input(scroll_node_index);
        if operation_tracking == AsyncScrollOperationTracking::Yes {
            outcome.operation_id = Some(self.async_scroll_update_outbox.allocate_operation_id());
        }
        let scroller_move = self
            .async_scroll_tree
            .scroll_destination_for_delta(scroll_node_index, delta, &self.scroll_state_snapshot, scroll_chaining)
            .and_then(|(moved_scroll_node_index, destination)| {
                self.move_scroller(
                    moved_scroll_node_index,
                    destination,
                    ScrollerMoveCause::WheelStep { scroll_gesture_phase },
                )
                .map(|scroller_move| (moved_scroll_node_index, scroller_move))
            });
        let Some((moved_scroll_node_index, scroller_move)) = scroller_move else {
            if let Some(id) = outcome.operation_id {
                self.async_scroll_update_outbox.complete_operation(id);
            }
            return NodeScrollByWheelDelta {
                outcome,
                delta_the_node_did_not_scroll_by: Some(delta),
            };
        };
        self.resolve_stale_sticky_offsets();
        // On the first step of a gesture, scroll node chaining may have scrolled an ancestor instead, which took the delta.
        let mut delta_the_node_did_not_scroll_by = None;
        if moved_scroll_node_index == scroll_node_index {
            delta_the_node_did_not_scroll_by = Some(delta - (scroller_move.offset_after - scroller_move.offset_before));
        }
        if let Some(id) = outcome.operation_id {
            self.async_scroll_update_outbox.complete_operation(id);
        }
        outcome.viewport_rect_to_present = Some(self.async_scrolling_viewport_rect);
        NodeScrollByWheelDelta {
            outcome,
            delta_the_node_did_not_scroll_by,
        }
    }

    pub(super) fn note_user_input_scrolled(&mut self, stable_node_id: AsyncScrollNodeStableID) {
        let count = self.user_input_scroll_counts.entry(stable_node_id).or_default();
        *count = count.wrapping_add(1);
        self.context_user_input_scroll_count = self.context_user_input_scroll_count.wrapping_add(1);
    }

    fn axis_held_by_scrollbar_of(&self, scroll_node_index: SpatialNodeIndex) -> Option<Orientation> {
        // Paging steps toward the pointer like keys do, and takes a script's scroll along like them.
        let scrollbar_index = self.scrollbar_controller.captured_scrollbar_index();
        if scrollbar_index.is_none() || self.scrollbar_paging.is_some() {
            return None;
        }
        let scrollbar = self.scrollbar_controller.scrollbars().get(scrollbar_index.unwrap())?;
        if scrollbar.scroll_node_index != scroll_node_index {
            return None;
        }
        Some(if scrollbar.vertical {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        })
    }

    pub fn apply_scroll_requests(
        &mut self,
        scroll_requests: &[ScrollRequest],
        now: MonotonicTime,
    ) -> Option<PendingFrame> {
        let mut answered_any_request = false;
        for scroll_request in scroll_requests {
            // The box's offsets are reported as of this request from here on, whether or not the box is here yet.
            self.applied_scroll_request_ids
                .insert(scroll_request.stable_node_id, scroll_request.request_id);
            let mut moved_the_box = false;
            let note_request_applied = |state: &mut Self, moved_the_box| {
                state
                    .async_scroll_update_outbox
                    .note_scroll_request_applied(AppliedScrollRequest {
                        stable_node_id: scroll_request.stable_node_id,
                        request_id: scroll_request.request_id,
                        moved_the_box,
                    });
            };
            if scroll_request.stable_node_id.kind == AsyncScrollNodeKind::VisualViewport {
                moved_the_box = self.apply_visual_viewport_scroll_request(scroll_request, &mut answered_any_request);
                note_request_applied(self, moved_the_box);
                continue;
            }
            let mut scroll_node_index = None;
            if self.has_async_scrolling_state {
                scroll_node_index = self
                    .async_scroll_tree
                    .scroll_node_index_for_stable_id(scroll_request.stable_node_id);
            }
            let old_offset = scroll_node_index.and_then(|index| {
                self.async_scroll_tree
                    .scroll_offset_for_node(index, &self.scroll_state_snapshot)
            });
            let Some(old_offset) = old_offset else {
                if let Some(smooth_scroll) = &scroll_request.smooth_scroll {
                    self.async_scroll_update_outbox
                        .complete_operation(smooth_scroll.operation_id);
                }
                note_request_applied(self, moved_the_box);
                continue;
            };
            let scroll_node_index = scroll_node_index.unwrap();
            // The answer tells the main thread where the box went for the request, even where it stayed where it was.
            let answer_with_the_offset_of_the_box =
                |state: &mut Self, answered_any_request: &mut bool, moved_the_box: &mut bool| {
                    let new_offset = state
                        .async_scroll_tree
                        .scroll_offset_for_node(scroll_node_index, &state.scroll_state_snapshot)
                        .unwrap();
                    *moved_the_box = new_offset != old_offset;
                    state.record_scroll_offset_report(scroll_request.stable_node_id, new_offset);
                    *answered_any_request = true;
                };
            // A request aborts the box's smooth scroll, unless it heads that very scroll somewhere else.
            let mut retargeted_operation_id = None;
            if let Some(smooth_scroll) = &scroll_request.smooth_scroll
                && smooth_scroll.retargets_operation
            {
                retargeted_operation_id = Some(smooth_scroll.operation_id);
            }
            let running_animation = self
                .smooth_scroll_animations
                .iter()
                .position(|animation| animation.stable_node_id == scroll_request.stable_node_id);
            let retargets_running_animation = running_animation.is_some_and(|index| {
                Some(self.smooth_scroll_animations[index].operation_id) == retargeted_operation_id
            });
            // A step of the user's by a distance goes on from where the user's scroll of the same kind is headed, unless the
            // box jumped or scrolled elsewhere first.
            let mut destination_of_running_user_scroll = None;
            if let Some(index) = running_animation
                && let Some(smooth_scroll) = &scroll_request.smooth_scroll
                && self.smooth_scroll_animations[index].is_user_scroll
                && self.smooth_scroll_animations[index].animation.kind() == smooth_scroll.animation_kind
                && scroll_request.jump_offset.is_none()
                && scroll_request.relative_scroll.is_none()
            {
                destination_of_running_user_scroll =
                    Some(self.smooth_scroll_animations[index].animation.destination_offset());
            }
            // The main thread settled the user's gesture once it heard of no more input for the box. User input this
            // context took since then carries the gesture on, and the box goes where that input takes it instead.
            let mut smooth_scroll = scroll_request.smooth_scroll.as_ref();
            if let Some(scroll) = smooth_scroll
                && let Some(settled_count) = scroll.settled_user_input_scroll_count
                && !retargets_running_animation
                && self
                    .user_input_scroll_counts
                    .get(&scroll_request.stable_node_id)
                    .copied()
                    .unwrap_or(0)
                    > settled_count
            {
                self.async_scroll_update_outbox
                    .note_operation_taken_over_by_user_input(scroll.operation_id);
                self.async_scroll_update_outbox.complete_operation(scroll.operation_id);
                smooth_scroll = None;
                if scroll_request.jump_offset.is_none() && scroll_request.relative_scroll.is_none() {
                    answer_with_the_offset_of_the_box(self, &mut answered_any_request, &mut moved_the_box);
                    note_request_applied(self, moved_the_box);
                    continue;
                }
            }
            let has_instant_scroll = scroll_request.jump_offset.is_some() || scroll_request.relative_scroll.is_some();
            let instant_scroll_is_for_script = has_instant_scroll && !scroll_request.instant_scroll_is_for_user_input;
            let mut smooth_scroll_is_for_script =
                smooth_scroll.is_some_and(|scroll| scroll.initiator == SmoothScrollInitiator::Programmatic);
            // The thumb of a scrollbar that the user holds stays under the pointer: the user scrolls the box along that axis
            // from the moment a script does, which aborts a smooth scroll of the script's.
            let axis_held_by_scrollbar = self.axis_held_by_scrollbar_of(scroll_node_index);
            if axis_held_by_scrollbar.is_some() && smooth_scroll_is_for_script {
                let scroll = smooth_scroll.unwrap();
                self.async_scroll_update_outbox
                    .note_operation_taken_over_by_user_input(scroll.operation_id);
                self.async_scroll_update_outbox.complete_operation(scroll.operation_id);
                smooth_scroll = None;
                smooth_scroll_is_for_script = false;
            }
            // A smooth scroll in progress is aborted by any other, and by an instant scroll, except that a script's instant
            // scroll carries the steps of the user's scroll along with it. A request that only aborts is for the main
            // thread's own scrolls.
            let mut shifts_running_animation = false;
            let mut user_scroll_is_running = false;
            // A request the page made before it let wheel steps scroll the box comes before them, even where it arrives
            // after them. So, it doesn't abort the user's scroll: The steps go again from wherever it moves the box.
            let wheel_steps_after_request = self
                .wheel_steps_after_scroll_requests
                .get(&scroll_request.stable_node_id)
                .copied()
                .filter(|steps| scroll_request.request_id <= steps.last_request_id);
            // A relative scroll goes from wherever the steps have taken the box, so only a jump takes them over again.
            let wheel_steps_after_jump = wheel_steps_after_request.filter(|_| scroll_request.jump_offset.is_some());
            if self
                .wheel_steps_after_scroll_requests
                .get(&scroll_request.stable_node_id)
                .is_some_and(|steps| scroll_request.request_id >= steps.last_request_id)
            {
                self.wheel_steps_after_scroll_requests
                    .remove(&scroll_request.stable_node_id);
            }
            if wheel_steps_after_request.is_some()
                && let Some(scroll) = smooth_scroll.take()
            {
                self.async_scroll_update_outbox
                    .note_operation_taken_over_by_user_input(scroll.operation_id);
                self.async_scroll_update_outbox.complete_operation(scroll.operation_id);
                smooth_scroll_is_for_script = false;
            }
            if let Some(index) = running_animation
                && !retargets_running_animation
            {
                let animation = &self.smooth_scroll_animations[index];
                let running_animation_is_requested =
                    animation.operation_id >= FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS;
                let running_animation_is_snap_scroll = self
                    .scroll_snap_controller
                    .is_snap_scroll(scroll_request.stable_node_id, animation.operation_id);
                let running_animation_is_user_step = animation.is_user_scroll
                    && animation.animation.kind() != ScrollAnimationKind::Momentum
                    && !running_animation_is_snap_scroll;
                if wheel_steps_after_request.is_some() && animation.is_user_scroll {
                    user_scroll_is_running = true;
                    shifts_running_animation = has_instant_scroll && scroll_request.jump_offset.is_none();
                } else if smooth_scroll.is_some() {
                    self.cancel_smooth_scroll(scroll_request.stable_node_id);
                } else if has_instant_scroll && instant_scroll_is_for_script && running_animation_is_user_step {
                    shifts_running_animation = true;
                } else if has_instant_scroll || running_animation_is_requested {
                    self.cancel_smooth_scroll(scroll_request.stable_node_id);
                }
            } else if !retargets_running_animation && smooth_scroll.is_some() {
                self.scroll_snap_controller
                    .did_start_main_thread_scroll(scroll_request.stable_node_id);
            }
            let offset_before_instant_scroll = self
                .async_scroll_tree
                .scroll_offset_for_node(scroll_node_index, &self.scroll_state_snapshot)
                .unwrap();
            let mut instant_scroll_destination = offset_before_instant_scroll;
            if let Some(jump_offset) = scroll_request.jump_offset {
                instant_scroll_destination = self
                    .async_scroll_tree
                    .clamped_scroll_offset_for_node(scroll_node_index, jump_offset);
            }
            // A box new to this context took its offset from the frame's snapshot, which has the frame's scrolls in it.
            let offset_has_the_request_in_it = self
                .scroll_nodes_seeded_by_last_frame
                .contains(&scroll_request.stable_node_id);
            if let Some(relative_scroll) = &scroll_request.relative_scroll
                && !offset_has_the_request_in_it
            {
                let relative_scroll_destination = if scroll_request.relative_scroll_moves_visual_viewport_first
                    && self.async_scroll_tree.scroll_node_is_viewport(scroll_node_index)
                {
                    self.scroll_visual_viewport_position_in_page(instant_scroll_destination, relative_scroll)
                } else {
                    relative_scroll.applied_to(instant_scroll_destination)
                };
                instant_scroll_destination = self
                    .async_scroll_tree
                    .clamped_scroll_offset_for_node(scroll_node_index, relative_scroll_destination);
            }
            if let Some(axis) = axis_held_by_scrollbar
                && instant_scroll_is_for_script
            {
                instant_scroll_destination.set_primary_offset_for_orientation(
                    axis,
                    offset_before_instant_scroll.primary_offset_for_orientation(axis),
                );
                instant_scroll_destination = self
                    .async_scroll_tree
                    .clamped_scroll_offset_for_node(scroll_node_index, instant_scroll_destination);
            }
            // A request that leaves the box where it is leaves the user's scroll running.
            let mut wheel_steps_travel = None;
            if let Some(steps) = wheel_steps_after_jump
                && !shifts_running_animation
                && (!user_scroll_is_running || instant_scroll_destination != offset_before_instant_scroll)
            {
                self.cancel_smooth_scroll(scroll_request.stable_node_id);
                if steps.delta_in_css_pixels != FloatPoint::default() {
                    wheel_steps_travel = Some(steps);
                }
            }
            self.move_scroller(
                scroll_node_index,
                instant_scroll_destination,
                ScrollerMoveCause::ScrollRequest {
                    is_for_script: instant_scroll_is_for_script,
                },
            );
            if let Some(steps) = wheel_steps_travel {
                // The steps go again on their own, so the gesture under way stays latched where it is.
                let latched_scroller = self.wheel_latched_scroller();
                let delta = steps
                    .delta_in_css_pixels
                    .scaled(self.async_scroll_tree.device_pixels_per_css_pixel() as f32);
                self.scroll_node_by_wheel_delta(
                    scroll_node_index,
                    delta,
                    steps.wheel_delta_precision.unwrap_or(WheelDeltaPrecision::Discrete),
                    if steps.is_momentum {
                        ScrollGesturePhase::Momentum
                    } else {
                        ScrollGesturePhase::None
                    },
                    AsyncScrollOperationTracking::No,
                    ScrollChaining::None,
                    now,
                );
                if let Some(latched_scroller) = latched_scroller {
                    self.wheel_gesture_routing.relatch_to(latched_scroller);
                }
            }
            let instant_scroll_delta = instant_scroll_destination - offset_before_instant_scroll;
            if shifts_running_animation {
                let animation = &mut self.smooth_scroll_animations[running_animation.unwrap()];
                // A step that goes to an end of the scroll range still goes there.
                if !animation.heads_to_end_of_scroll_range {
                    animation.animation.shift_by(instant_scroll_delta);
                    let destination_offset = animation.animation.destination_offset();
                    let clamped_destination_offset = self
                        .async_scroll_tree
                        .clamped_scroll_offset_for_node(scroll_node_index, destination_offset);
                    if clamped_destination_offset != destination_offset {
                        animation.retarget_from_last_sample(clamped_destination_offset);
                    }
                }
            }
            if smooth_scroll_is_for_script {
                self.elastic_overscroll_controller
                    .release_stretch_of(scroll_request.stable_node_id, now);
            }
            if let Some(smooth_scroll) = smooth_scroll {
                let mut destination_offset = smooth_scroll.destination_offset;
                if smooth_scroll.destination_is_relative {
                    let mut relative_scroll_start = self
                        .async_scroll_tree
                        .scroll_offset_for_node(scroll_node_index, &self.scroll_state_snapshot)
                        .unwrap();
                    if smooth_scroll.initiator == SmoothScrollInitiator::UserInput
                        && let Some(destination) = destination_of_running_user_scroll
                    {
                        relative_scroll_start = destination;
                    }
                    destination_offset = smooth_scroll.relative_scroll().applied_to(relative_scroll_start);
                }
                destination_offset = self
                    .async_scroll_tree
                    .clamped_scroll_offset_for_node(scroll_node_index, destination_offset);
                if retargets_running_animation {
                    self.retarget_user_scroll(running_animation.unwrap(), destination_offset);
                } else {
                    let start_offset = self
                        .async_scroll_tree
                        .scroll_offset_for_node(scroll_node_index, &self.scroll_state_snapshot)
                        .unwrap();
                    let mut animation = SmoothScrollAnimation::new(
                        start_offset,
                        destination_offset,
                        self.async_scroll_tree.device_pixels_per_css_pixel(),
                        smooth_scroll.animation_kind,
                    );
                    let is_user_scroll = smooth_scroll.initiator == SmoothScrollInitiator::UserInput;
                    if animation.duration().is_zero() {
                        self.async_scroll_update_outbox
                            .complete_operation(smooth_scroll.operation_id);
                    } else {
                        if is_user_scroll {
                            animation.set_jumps(self.user_scrolls_jump);
                        }
                        self.smooth_scroll_animations.push(ActiveSmoothScrollAnimation {
                            stable_node_id: scroll_request.stable_node_id,
                            operation_id: smooth_scroll.operation_id,
                            animation,
                            started_at: now,
                            last_sampled_at: now,
                            is_user_scroll,
                            heads_to_end_of_scroll_range: false,
                        });
                    }
                }
            }
            answer_with_the_offset_of_the_box(self, &mut answered_any_request, &mut moved_the_box);
            note_request_applied(self, moved_the_box);
        }
        self.resolve_stale_sticky_offsets();
        if !answered_any_request {
            self.request_rendering_update();
            return None;
        }
        self.request_rendering_update();
        Some(PendingFrame::within(self.async_scrolling_viewport_rect))
    }

    // https://drafts.csswg.org/cssom-view/#viewport-perform-a-scroll
    // The visual viewport takes as much of the scroll as it can before the layout viewport takes the rest.
    fn scroll_visual_viewport_position_in_page(
        &mut self,
        layout_viewport_offset: FloatPoint,
        relative_scroll: &RequestedRelativeScroll,
    ) -> FloatPoint {
        let Some(document_id) = self.async_scroll_tree.document_id() else {
            return layout_viewport_offset;
        };
        let mut transform = self.scene.visual_viewport_transform();
        let scale = transform.matrix.elements[0][0];
        let old_visual_viewport_offset = visual_viewport_scroll_offset(&transform);
        let page_position = layout_viewport_offset + old_visual_viewport_offset;
        let delta = relative_scroll.applied_to(page_position) - page_position;
        let share_of_viewport_the_visual_viewport_moves_over = if scale <= 1.0 { 0.0 } else { (scale - 1.0) / scale };
        let viewport = self.async_scroll_tree.state().viewport_rect;
        let maximum_visual_viewport_offset = FloatPoint {
            x: viewport.width as f32 * share_of_viewport_the_visual_viewport_moves_over,
            y: viewport.height as f32 * share_of_viewport_the_visual_viewport_moves_over,
        };
        let new_visual_viewport_offset = FloatPoint {
            x: clamp(
                old_visual_viewport_offset.x + delta.x,
                0.0,
                maximum_visual_viewport_offset.x,
            ),
            y: clamp(
                old_visual_viewport_offset.y + delta.y,
                0.0,
                maximum_visual_viewport_offset.y,
            ),
        };
        let visual_delta = new_visual_viewport_offset - old_visual_viewport_offset;
        let layout_viewport_destination = layout_viewport_offset + (delta - visual_delta);
        if visual_delta.is_zero() {
            return layout_viewport_destination;
        }
        transform.matrix.elements[0][3] = -new_visual_viewport_offset.x * scale;
        transform.matrix.elements[1][3] = -new_visual_viewport_offset.y * scale;
        self.move_visual_viewport(Some(document_id), transform, VisualViewportMoveCause::ScrollRequest);
        layout_viewport_destination
    }

    fn apply_visual_viewport_scroll_request(
        &mut self,
        scroll_request: &ScrollRequest,
        answered_any_request: &mut bool,
    ) -> bool {
        // The main thread animates the visual viewport itself, one jump at a time.
        if let Some(scroll) = &scroll_request.smooth_scroll {
            self.async_scroll_update_outbox.complete_operation(scroll.operation_id);
        }
        if self.scene.visual_context_tree().is_none()
            || Some(scroll_request.stable_node_id.node_id) != self.async_scroll_tree.document_id()
        {
            return false;
        }
        let mut transform = self.scene.visual_viewport_transform();
        let old_scroll_offset = visual_viewport_scroll_offset(&transform);
        if let Some(jump_offset) = scroll_request.jump_offset {
            let scale = scroll_request
                .visual_viewport_scale
                .unwrap_or(transform.matrix.elements[0][0]);
            transform.matrix.elements[0][0] = scale;
            transform.matrix.elements[1][1] = scale;
            transform.matrix.elements[0][3] = -jump_offset.x * scale;
            transform.matrix.elements[1][3] = -jump_offset.y * scale;
            clamp_visual_viewport_transform_to_viewport(&mut transform, self.async_scroll_tree.state().viewport_rect);
            self.move_visual_viewport(
                Some(scroll_request.stable_node_id.node_id),
                transform,
                VisualViewportMoveCause::ScrollRequest,
            );
        } else {
            self.record_visual_viewport_offset_report(scroll_request.stable_node_id.node_id, &transform);
        }
        let new_scroll_offset = visual_viewport_scroll_offset(&transform);
        *answered_any_request = true;
        new_scroll_offset != old_scroll_offset
    }

    pub(super) fn in_flight_wheel_destination(&self, stable_node_id: AsyncScrollNodeStableID) -> Option<FloatPoint> {
        for animation in &self.smooth_scroll_animations {
            if animation.stable_node_id == stable_node_id && animation.animation.kind() == ScrollAnimationKind::Wheel {
                return Some(animation.animation.destination_offset());
            }
        }
        None
    }

    fn smooth_wheel_scroll_by(
        &mut self,
        scroll_target: Option<&WheelScrollTarget>,
        now: MonotonicTime,
    ) -> AsyncScrollOperationID {
        let Some(scroll_target) = scroll_target else {
            let operation_id = self.async_scroll_update_outbox.allocate_operation_id();
            self.async_scroll_update_outbox.complete_operation(operation_id);
            return operation_id;
        };
        for index in 0..self.smooth_scroll_animations.len() {
            let active_animation = &self.smooth_scroll_animations[index];
            if active_animation.stable_node_id != scroll_target.stable_node_id {
                continue;
            }
            if active_animation.animation.kind() == ScrollAnimationKind::Wheel {
                self.retarget_user_scroll(index, scroll_target.destination_offset);
                let operation_id = self.smooth_scroll_animations[index].operation_id;
                let kind = self.smooth_scroll_animations[index].animation.kind();
                self.report_started_user_scroll(
                    operation_id,
                    scroll_target.stable_node_id,
                    scroll_target.start_offset,
                    scroll_target.destination_offset,
                    kind,
                    false,
                );
                return operation_id;
            }
            self.async_scroll_update_outbox
                .note_operation_taken_over_by_user_input(active_animation.operation_id);
            self.cancel_smooth_scroll(scroll_target.stable_node_id);
            break;
        }
        let operation_id = self.async_scroll_update_outbox.allocate_operation_id();
        self.smooth_scroll_animations.push(ActiveSmoothScrollAnimation {
            stable_node_id: scroll_target.stable_node_id,
            operation_id,
            animation: self.user_scroll_animation(
                scroll_target.current_offset,
                scroll_target.destination_offset,
                ScrollAnimationKind::Wheel,
            ),
            started_at: now,
            last_sampled_at: now,
            is_user_scroll: true,
            heads_to_end_of_scroll_range: false,
        });
        self.report_started_user_scroll(
            operation_id,
            scroll_target.stable_node_id,
            scroll_target.start_offset,
            scroll_target.destination_offset,
            ScrollAnimationKind::Wheel,
            false,
        );
        operation_id
    }

    pub(super) fn user_scroll_animation(
        &self,
        start_offset: FloatPoint,
        destination_offset: FloatPoint,
        kind: ScrollAnimationKind,
    ) -> SmoothScrollAnimation {
        let mut animation = SmoothScrollAnimation::new(
            start_offset,
            destination_offset,
            self.async_scroll_tree.device_pixels_per_css_pixel(),
            kind,
        );
        animation.set_jumps(self.user_scrolls_jump);
        animation
    }

    pub(super) fn retarget_user_scroll(&mut self, index: usize, destination_offset: FloatPoint) {
        let running_animation = &mut self.smooth_scroll_animations[index];
        self.scroll_snap_controller
            .did_retarget_scroll(running_animation.stable_node_id, running_animation.operation_id);
        running_animation.animation.set_jumps(self.user_scrolls_jump);
        running_animation.retarget_from_last_sample(destination_offset);
    }

    pub fn cancel_smooth_scroll(&mut self, stable_node_id: AsyncScrollNodeStableID) {
        self.retire_smooth_scroll_animation(stable_node_id);
        self.scroll_snap_controller.did_start_main_thread_scroll(stable_node_id);
    }

    fn retire_smooth_scroll_animation(&mut self, stable_node_id: AsyncScrollNodeStableID) {
        for index in 0..self.smooth_scroll_animations.len() {
            let animation = &self.smooth_scroll_animations[index];
            if animation.stable_node_id != stable_node_id {
                continue;
            }
            if self
                .scroll_snap_controller
                .is_snap_scroll(stable_node_id, animation.operation_id)
            {
                let scrolling_box_remains = self
                    .async_scroll_tree
                    .scroll_node_index_for_stable_id(stable_node_id)
                    .is_some();
                self.scroll_snap_controller.did_end_snap_scroll(
                    stable_node_id,
                    animation.operation_id,
                    scrolling_box_remains,
                );
            }
            self.async_scroll_update_outbox
                .complete_operation(animation.operation_id);
            self.smooth_scroll_animations.remove(index);
            self.request_rendering_update();
            return;
        }
    }

    pub fn advance_smooth_scroll_animations(&mut self, now: MonotonicTime) -> Option<IntRect> {
        let mut changed_scroll_offset = false;
        let mut completed_operation = false;
        let mut index = 0;
        while index < self.smooth_scroll_animations.len() {
            let active_animation = &mut self.smooth_scroll_animations[index];
            let scroll_node_index = self
                .async_scroll_tree
                .scroll_node_index_for_stable_id(active_animation.stable_node_id);
            let Some(scroll_node_index) = scroll_node_index else {
                self.async_scroll_update_outbox
                    .complete_operation(active_animation.operation_id);
                completed_operation = true;
                self.smooth_scroll_animations.remove(index);
                continue;
            };
            if self
                .async_scroll_tree
                .scroll_offset_for_node(scroll_node_index, &self.scroll_state_snapshot)
                .is_none()
            {
                self.async_scroll_update_outbox
                    .complete_operation(active_animation.operation_id);
                completed_operation = true;
                self.smooth_scroll_animations.remove(index);
                continue;
            }
            let sample = active_animation.sample(now);
            let stable_node_id = active_animation.stable_node_id;
            let operation_id = active_animation.operation_id;
            if self
                .move_scroller(
                    scroll_node_index,
                    sample.offset,
                    ScrollerMoveCause::SmoothScrollAnimationTick,
                )
                .is_some()
            {
                changed_scroll_offset = true;
            }
            if sample.complete {
                self.scroll_snap_controller
                    .did_end_snap_scroll(stable_node_id, operation_id, true);
                self.async_scroll_update_outbox.complete_operation(operation_id);
                completed_operation = true;
                self.smooth_scroll_animations.remove(index);
            } else {
                index += 1;
            }
        }
        self.resolve_stale_sticky_offsets();
        if changed_scroll_offset || completed_operation {
            self.request_rendering_update();
        }
        if changed_scroll_offset {
            return Some(self.async_scrolling_viewport_rect);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{FfiCompositorCoreHost, FfiOverlayLabel};
    use crate::raster_host::NativeHandle;
    use libcompositing_rust::display_list::commands::{
        ClipNodeIndex, CompositorContextId, ContextRef, EffectNodeIndex, UniqueNodeId,
    };
    use libcompositing_rust::display_list::storage::DisplayListStorage;
    use libcompositing_rust::node_slot_id::NodeSlotId;
    use libcompositing_rust::visual_context::{
        ScrollData, SpatialData, VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree, scroll_state::NO_SCROLL_STATE_SLOT,
    };
    use libgfx_rust::font::FontFacts;
    use libipc_rust::transport_handle_ffi::FfiTransportHandle;
    use libipc_rust::wire::{Decoder, EndpointMessage, decode_message_header};
    use std::ffi::c_void;
    use std::sync::Arc;

    extern "C" fn worker_started() {}
    unsafe extern "C" fn create_canvas_host(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn destroy_canvas_host(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn set_font_service(_: *mut c_void, _: FfiTransportHandle, _: NativeHandle, _: u64, _: u64) {}
    unsafe extern "C" fn set_timer(_: *mut c_void, _: u64, _: i64) {}
    unsafe extern "C" fn cancel_timer(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn destroy_timer(_: *mut c_void, _: u64) {}
    unsafe extern "C" fn shape_overlay_label(
        _: *const FontFacts,
        _: f64,
        _: ak::Span<'_, u8>,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, *const FfiOverlayLabel<'_>),
    ) {
    }
    #[derive(Default)]
    struct RecordedAsyncScrollUpdates {
        completed_operation_ids: Vec<AsyncScrollOperationID>,
        scroll_offsets: Vec<AsyncScrollOffset>,
    }

    struct WheelTest {
        context: ContextState,
        node_index: SpatialNodeIndex,
    }

    impl WheelTest {
        fn new(kind: AsyncScrollNodeKind) -> Self {
            // SAFETY: The callbacks do nothing.
            let host = unsafe {
                Host::new(
                    FfiCompositorCoreHost {
                        host: std::ptr::null_mut(),
                        worker_started,
                        create_canvas_host,
                        destroy_canvas_host,
                        set_font_service,
                        set_timer,
                        cancel_timer,
                        destroy_timer,
                        shape_overlay_label,
                    },
                    Rc::default(),
                )
            };
            let mut context = ContextState::new(
                CompositorContextId(1),
                Some(1),
                WebContentClientId(1),
                Rc::new(host),
                Rc::new(WheelGestureIdAllocator::default()),
                false,
            );
            let mut tree = VisualContextTree::create_identity();
            let node_index = tree.append_spatial(
                SpatialData::Scroll(ScrollData {
                    state_slot: NO_SCROLL_STATE_SLOT,
                    owner_paintable: NodeSlotId::INVALID,
                }),
                VISUAL_VIEWPORT_NODE_INDEX,
            );
            let tree = Arc::new(tree);
            context.scroll_state_snapshot.set_node_count(tree.spatial_nodes.len());
            let display_list = DisplayList::new(
                DisplayListStorage::empty(),
                1,
                tree.structural_epoch,
                None,
                None,
                Default::default(),
            );
            context.scene.install(
                Rc::new(display_list),
                PreparedVisualContextTree::new(tree),
                MonotonicTime::default(),
            );
            context.async_scrolling_viewport_rect = IntRect::new(0, 0, 100, 100);
            context.async_scroll_tree.set_state(AsyncScrollingState {
                document_id: Some(UniqueNodeId(1)),
                scroll_nodes: vec![AsyncScrollNode {
                    scroll_node_index: node_index,
                    stable_node_id: scroller_of_kind(kind),
                    parent_scroll_node_index: None,
                    scrollport_rect: IntRect::new(0, 0, 100, 100),
                    page_step: FloatPoint { x: 87.5, y: 87.5 },
                    min_scroll_offset: FloatPoint::default(),
                    max_scroll_offset: FloatPoint { x: 0.0, y: 1000.0 },
                    is_viewport: kind == AsyncScrollNodeKind::Viewport,
                    can_be_wheel_scrolled_horizontally: false,
                    can_be_wheel_scrolled_vertically: true,
                    chains_scroll_to_ancestors_horizontally: false,
                    chains_scroll_to_ancestors_vertically: false,
                    shows_overscroll_effect_horizontally: false,
                    shows_overscroll_effect_vertically: false,
                }],
                ..Default::default()
            });
            Self { context, node_index }
        }

        fn recorded_updates(&self) -> RecordedAsyncScrollUpdates {
            type Updates = compositor_web_content_client::messages::AsyncScrollUpdates;
            let mut recorded = RecordedAsyncScrollUpdates::default();
            for bytes in self.context.host.unsent_to_web_content.borrow().iter() {
                let mut decoder = Decoder::new(bytes, []);
                if decode_message_header(&mut decoder).unwrap() == (Updates::ENDPOINT_MAGIC, Updates::MESSAGE_ID) {
                    let updates = decoder.decode::<Updates>().unwrap().updates;
                    recorded.completed_operation_ids.extend(updates.completed_operation_ids);
                    recorded.scroll_offsets.extend(updates.scroll_offsets);
                }
            }
            recorded
        }

        fn step(&mut self, now: MonotonicTime) -> AsyncScrollOperationID {
            self.context
                .scroll_node_by_wheel_delta(
                    self.node_index,
                    FloatPoint { x: 0.0, y: 120.0 },
                    WheelDeltaPrecision::Discrete,
                    ScrollGesturePhase::None,
                    AsyncScrollOperationTracking::Yes,
                    ScrollChaining::None,
                    now,
                )
                .outcome
                .operation_id
                .unwrap()
        }

        fn assert_only_operation_completed_is(&self, operation: AsyncScrollOperationID) {
            assert_eq!(self.recorded_updates().completed_operation_ids.as_slice(), &[operation]);
            assert!(self.context.smooth_scroll_animations.is_empty());
        }

        fn offset(&self) -> FloatPoint {
            self.context
                .async_scroll_tree
                .scroll_offset_for_node(self.node_index, &self.context.scroll_state_snapshot)
                .unwrap()
        }
<<<<<<< HEAD
=======

        // A scrollbar at the right edge of the scrollport.
        fn vertical_scrollbar(&self, kind: AsyncScrollNodeKind) -> AsyncScrollbar {
            AsyncScrollbar {
                scroller_stable_node_id: Some(scroller_of_kind(kind)),
                scroll_node_index: self.node_index,
                context: ContextRef {
                    spatial: VISUAL_VIEWPORT_NODE_INDEX,
                    clip: ClipNodeIndex::NONE,
                    effect: EffectNodeIndex::NONE,
                },
                thumb_rect: IntRect::new(90, 0, 10, 25),
                track_rect: IntRect::new(90, 0, 10, 100),
                expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
                expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
                scroll_size: 0.075,
                expanded_scroll_size: 0.075,
                max_scroll_offset: 1000.0,
                vertical: true,
                scrolls_viewport: kind == AsyncScrollNodeKind::Viewport,
                ..Default::default()
            }
        }

        fn set_scrollbar(&mut self, always_shown: bool, scrollbar: AsyncScrollbar) {
            self.context.scrollbar_controller = ScrollbarController::new(always_shown);
            self.context.scrollbar_controller.set_scrollbars(&[scrollbar]);
            self.context.rebuild_wheel_hit_test_targets();
        }
    }

    // An event at a point that the scrollbar covers.
    fn mouse_event(r#type: MouseEventType, button: MouseButton) -> MouseEvent {
        MouseEvent {
            r#type,
            position: DevicePixelPoint { x: 95, y: 10 },
            screen_position: DevicePixelPoint { x: 95, y: 10 },
            button,
            buttons: button,
            modifiers: KeyModifier::Mod_None,
            wheel_delta_x: 0.0,
            wheel_delta_y: 0.0,
            wheel_tick_120ths_x: 0.0,
            wheel_tick_120ths_y: 0.0,
            wheel_delta_precision: WheelDeltaPrecision::Discrete,
            scroll_gesture_phase: ScrollGesturePhase::None,
            click_count: 1,
            async_scroll_performed_default_action: false,
            id: 1,
            scrollbar_dragged_by_compositor: None,
            pointer_data: PointerInputData { properties: None },
            wheel_gesture_mark: None,
            locked_pointer_movement: None,
            ends_middle_button_scroll: false,
            ui_took_over_scroll_gesture: false,
        }
>>>>>>> edaf1b58c (LibWebCommon+Compositor: Let the UI end a scroll gesture with no fling)
    }

    fn scroller_of_kind(kind: AsyncScrollNodeKind) -> AsyncScrollNodeStableID {
        AsyncScrollNodeStableID {
            node_id: UniqueNodeId(1),
            kind,
            pseudo_element_type: 0,
        }
    }

    fn scroll_state_with_offset(node_index: SpatialNodeIndex, offset: FloatPoint) -> ScrollStateSnapshot {
        let mut scroll_state = ScrollStateSnapshot::default();
        scroll_state.set_device_offset_for_index(
            node_index,
            FloatPoint {
                x: -offset.x,
                y: -offset.y,
            },
        );
        scroll_state
    }

    fn keyboard_scroll_state_targeting_element() -> KeyboardScrollState {
        KeyboardScrollState {
            generation: 1,
            target: Some(scroller_of_kind(AsyncScrollNodeKind::Element)),
            page_scroll_distance: 100.0,
            arrow_scroll_distance: 40.0,
        }
    }

    #[test]
    fn a_scroll_state_built_for_another_visual_context_tree_is_dropped() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        let installed_epoch = test.context.scene.current_visual_context_tree().structural_epoch;
        let offset = FloatPoint { x: 0.0, y: 50.0 };

        assert!(!test.context.update_scroll_state(
            installed_epoch + 1,
            scroll_state_with_offset(test.node_index, offset),
            keyboard_scroll_state_targeting_element(),
        ));
        assert_eq!(test.offset(), FloatPoint::default());
        assert!(test.context.update_scroll_state(
            installed_epoch,
            scroll_state_with_offset(test.node_index, offset),
            keyboard_scroll_state_targeting_element(),
        ));
        assert_eq!(test.offset(), offset);

        test.context.has_async_scrolling_state = true;
        test.context.keyboard_scroll_controller = KeyboardScrollController::default();
        assert!(!test.context.update_scroll_state(
            installed_epoch + 1,
            ScrollStateSnapshot::default(),
            keyboard_scroll_state_targeting_element(),
        ));
        assert!(!test.context.keyboard_scroll_controller.has_target());
        assert!(test.context.update_scroll_state(
            installed_epoch,
            ScrollStateSnapshot::default(),
            keyboard_scroll_state_targeting_element(),
        ));
        assert!(test.context.keyboard_scroll_controller.has_target());
    }

    #[test]
    fn the_scroll_state_of_a_refused_visual_context_tree_is_dropped_with_it() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        let mut tree_of_another_structure = test.context.scene.current_visual_context_tree().as_ref().clone();
        tree_of_another_structure.structural_epoch += 1;

        assert!(!test.context.update_visual_context_tree(
            PreparedVisualContextTree::new(Arc::new(tree_of_another_structure)),
            scroll_state_with_offset(test.node_index, FloatPoint { x: 0.0, y: 50.0 }),
            keyboard_scroll_state_targeting_element(),
            MonotonicTime::default(),
        ));
        assert_eq!(test.offset(), FloatPoint::default());
    }

    #[test]
    fn user_input_that_moves_no_box_still_publishes_the_context_user_input_scroll_count() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        assert!(!test.context.has_pending_async_scroll_updates());

        test.context
            .note_user_input_scrolled(scroller_of_kind(AsyncScrollNodeKind::Element));
        assert!(test.context.has_pending_async_scroll_updates());
        let updates = test.context.take_pending_async_scroll_updates();
        assert!(updates.scroll_offsets.is_empty());
        assert_eq!(updates.context_user_input_scroll_count, 1);
        assert!(!test.context.has_pending_async_scroll_updates());
    }

    fn scroll_request_jumping_to(request_id: u64, jump_offset: FloatPoint) -> ScrollRequest {
        ScrollRequest {
            stable_node_id: scroller_of_kind(AsyncScrollNodeKind::Element),
            request_id,
            jump_offset: Some(jump_offset),
            visual_viewport_scale: None,
            relative_scroll: None,
            relative_scroll_moves_visual_viewport_first: false,
            instant_scroll_is_for_user_input: false,
            smooth_scroll: None,
            takes_over_from_momentum: false,
        }
    }

    #[test]
    fn scrolling_keeps_the_page_rect_and_only_moves_the_viewport_for_a_viewport_scroll() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let context = &mut test.context;
            let page = IntRect::new(0, 25, 800, 600);
            let mut presenting = crate::presenting::ContextPresenting::new(true);
            presenting.did_submit_prepared_frame(IntRect::new(0, 0, 100, 100));
            crate::core::CompositorCore::queue_frame_of_page(context, &mut presenting, page, 7);
            let state = AsyncScrollingState {
                document_id: Some(UniqueNodeId(1)),
                viewport_rect: IntRect::new(0, 0, 100, 100),
                scroll_nodes: context.async_scroll_tree.scroll_nodes().to_vec(),
                ..Default::default()
            };
            context.adopt_scrolling_state(state, &HashMap::new(), None);
            let mut request = scroll_request_jumping_to(1, FloatPoint { x: 0.0, y: 75.0 });
            request.stable_node_id = scroller_of_kind(kind);
            let frame = context
                .apply_scroll_requests(&[request], MonotonicTime::default())
                .unwrap();
            assert_eq!(test.offset().y, 75.0);
            let y = if kind == AsyncScrollNodeKind::Viewport {
                75
            } else {
                page.y
            };
            assert_eq!(frame.viewport_rect, IntRect::new(0, y, page.width, page.height));
            presenting.queue_present_frame(frame);
            assert!(presenting.queue_frame_for_changed_content());
            assert_eq!(presenting.latest_page_generation, 7);
            assert_eq!(presenting.frame_rect_to_repaint(), Some(frame.viewport_rect));
        }
    }

    #[test]
    fn a_batch_of_scroll_requests_for_one_box_reports_it_once_as_of_the_last_request() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        test.context.has_async_scrolling_state = true;
        test.context.apply_scroll_requests(
            &[
                scroll_request_jumping_to(1, FloatPoint { x: 0.0, y: 100.0 }),
                scroll_request_jumping_to(2, FloatPoint { x: 0.0, y: 300.0 }),
            ],
            MonotonicTime::default(),
        );
        assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 300.0 });
        let recorded = test.recorded_updates();
        assert_eq!(recorded.scroll_offsets.len(), 1);
        assert_eq!(
            recorded.scroll_offsets[0].compositor_scroll_offset,
            FloatPoint { x: 0.0, y: 300.0 }
        );
        assert_eq!(recorded.scroll_offsets[0].applied_scroll_request_id, 2);
    }

    #[test]
    fn a_jump_before_wheel_steps_that_cancel_out_still_ends_their_animation() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        test.context.has_async_scrolling_state = true;
        let start = MonotonicTime::from_nanoseconds(1_000_000_000);
        test.context
            .apply_scroll_requests(&[scroll_request_jumping_to(1, FloatPoint { x: 0.0, y: 200.0 })], start);
        for delta in [120.0, -120.0] {
            test.context.scroll_node_by_wheel_delta(
                test.node_index,
                FloatPoint { x: 0.0, y: delta },
                WheelDeltaPrecision::Discrete,
                ScrollGesturePhase::None,
                AsyncScrollOperationTracking::Yes,
                ScrollChaining::None,
                start,
            );
            test.context.note_wheel_step_the_page_let_through(
                scroller_of_kind(AsyncScrollNodeKind::Element),
                2,
                &WheelStepAfterScrollRequests {
                    delta_in_css_pixels: FloatPoint { x: 0.0, y: delta },
                    wheel_delta_precision: WheelDeltaPrecision::Discrete,
                    scroll_gesture_phase: ScrollGesturePhase::None,
                },
            );
        }
        test.context
            .apply_scroll_requests(&[scroll_request_jumping_to(2, FloatPoint { x: 0.0, y: 400.0 })], start);
        test.context
            .advance_smooth_scroll_animations(start + Duration::from_milliseconds(500));
        assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 400.0 });
    }

    #[test]
    fn a_smooth_scroll_sample_that_leaves_the_box_where_it_is_reports_nothing() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        let start = MonotonicTime::from_nanoseconds(1_000_000_000);
        test.step(start);
        test.context
            .advance_smooth_scroll_animations(start + Duration::from_milliseconds(100));
        test.context.publish_pending_async_scroll_updates();
        let reports_while_animating = test.recorded_updates().scroll_offsets.len();
        assert_eq!(reports_while_animating, 1);

        test.context
            .advance_smooth_scroll_animations(start + Duration::from_milliseconds(100));
        test.context.publish_pending_async_scroll_updates();
        assert_eq!(test.recorded_updates().scroll_offsets.len(), reports_while_animating);
        assert!(!test.context.sticky_offsets_are_stale);
    }

    #[test]
    fn a_precise_wheel_step_reports_its_relative_delta_and_counts_as_user_input() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        test.context.scroll_node_by_wheel_delta(
            test.node_index,
            FloatPoint { x: 0.0, y: 40.0 },
            WheelDeltaPrecision::Precise,
            ScrollGesturePhase::Ongoing,
            AsyncScrollOperationTracking::No,
            ScrollChaining::None,
            MonotonicTime::default(),
        );
        assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 40.0 });
        let updates = test.context.take_pending_async_scroll_updates();
        assert_eq!(updates.scroll_offsets.len(), 1);
        assert_eq!(
            updates.scroll_offsets[0].last_relative_scroll_delta,
            FloatPoint { x: 0.0, y: 40.0 }
        );
        assert_eq!(updates.scroll_offsets[0].user_input_scroll_count, 1);
        assert_eq!(updates.context_user_input_scroll_count, 1);
        assert!(!test.context.sticky_offsets_are_stale);
        assert!(test.context.async_scroll_tree.cached_viewport_rects_are_stale());
    }

    fn scroll_key_down(key: KeyCode) -> KeyEvent {
        KeyEvent {
            r#type: KeyEventType::KeyDown,
            key,
            modifiers: KeyModifier::Mod_None,
            code_point: 0,
            repeat: false,
            should_insert_text: false,
            async_scroll_performed_default_action: false,
            user_input_scroll_count_with_nothing_to_scroll: None,
            id: 1,
            editing_commands: Vec::new(),
            native_editing_binding_resolved: false,
            physical_key: key,
            unmodified_key: key,
        }
    }

    #[test]
    fn keyboard_scrolls_take_150ms_regardless_of_distance() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        test.context
            .adopt_keyboard_scroll_state(keyboard_scroll_state_targeting_element());
        let mut start = MonotonicTime::from_nanoseconds(1_000_000_000);
        for (key, destination) in [
            (KeyCode::Key_End, 1000.0),
            (KeyCode::Key_Home, 0.0),
            (KeyCode::Key_Down, 40.0),
        ] {
            let initial_offset = test.offset().y;
            let mut event = scroll_key_down(key);
            assert!(test.context.handle_key_event(&event, start).accepted);
            event.r#type = KeyEventType::KeyUp;
            assert!(test.context.handle_key_event(&event, start).accepted);

            test.context
                .advance_smooth_scroll_animations(start + Duration::from_milliseconds(75));
            assert_eq!(test.offset().y, (initial_offset + destination) / 2.0);
            start += Duration::from_milliseconds(150);
            test.context.advance_smooth_scroll_animations(start);
            assert_eq!(test.offset().y, destination);
            assert!(test.context.smooth_scroll_animations.is_empty());
        }
    }

    #[test]
    fn a_repeated_key_continues_from_the_pending_destination() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Element);
        test.context
            .adopt_keyboard_scroll_state(keyboard_scroll_state_targeting_element());
        let start = MonotonicTime::from_nanoseconds(1_000_000_000);
        let mut event = scroll_key_down(KeyCode::Key_Down);
        assert!(test.context.handle_key_event(&event, start).accepted);
        let repeat = start + Duration::from_milliseconds(75);
        test.context.advance_smooth_scroll_animations(repeat);
        assert_eq!(test.offset().y, 20.0);

        event.repeat = true;
        assert!(test.context.handle_key_event(&event, repeat).accepted);
        test.context
            .advance_smooth_scroll_animations(repeat + Duration::from_milliseconds(150));
        assert_eq!(test.offset().y, 80.0);
    }

    #[test]
    fn discrete_wheel_step_animates_until_200ms() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let operation = test.step(start);
            assert_eq!(test.offset(), FloatPoint::default());
            assert!(test.recorded_updates().completed_operation_ids.is_empty());

            test.context
                .advance_smooth_scroll_animations(start + Duration::from_milliseconds(100));
            let offset = test.offset();
            assert_eq!(offset.x, 0.0);
            assert!(offset.y > 0.0 && offset.y < 120.0);
            assert!(test.recorded_updates().completed_operation_ids.is_empty());

            test.context
                .advance_smooth_scroll_animations(start + Duration::from_milliseconds(200));
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 120.0 });
            test.assert_only_operation_completed_is(operation);
        }
    }

    #[test]
    fn discrete_wheel_step_completes_on_a_delayed_first_sample() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let operation = test.step(start);

            // A delayed compositor tick can finish a smooth scroll without presenting an intermediate offset.
            test.context
                .advance_smooth_scroll_animations(start + Duration::from_milliseconds(250));
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 120.0 });
            test.assert_only_operation_completed_is(operation);
        }
    }

    #[test]
    fn discrete_wheel_steps_accumulate_while_animating() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let operation = test.step(start);
            let second_step_time = start + Duration::from_milliseconds(50);
            test.context.advance_smooth_scroll_animations(second_step_time);
            assert!(test.offset().y > 0.0 && test.offset().y < 120.0);
            assert_eq!(test.step(second_step_time), operation);
            assert!(test.recorded_updates().completed_operation_ids.is_empty());

            test.context
                .advance_smooth_scroll_animations(second_step_time + Duration::from_milliseconds(200));
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 240.0 });
            test.assert_only_operation_completed_is(operation);
        }
    }

    #[test]
    fn a_wheel_step_between_frames_continues_from_the_frame_before_it() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let frame_time = start + Duration::from_milliseconds(96);
            let next_frame_time = start + Duration::from_milliseconds(112);
            let offsets_with_second_step_after = |milliseconds: i64| {
                let mut test = WheelTest::new(kind);
                test.step(start);
                test.context.advance_smooth_scroll_animations(frame_time);
                let shown_offset = test.offset().y;
                test.step(frame_time + Duration::from_milliseconds(milliseconds));
                assert_eq!(test.offset().y, shown_offset);
                test.context.advance_smooth_scroll_animations(next_frame_time);
                (shown_offset, test.offset().y)
            };

            let with_step_at_frame = offsets_with_second_step_after(0);
            assert!(with_step_at_frame.1 > with_step_at_frame.0);
            for milliseconds in [5, 15, 20] {
                assert_eq!(offsets_with_second_step_after(milliseconds), with_step_at_frame);
            }
        }
    }

    #[test]
    fn discrete_wheel_steps_jump_under_reduced_motion() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            test.context.set_scroll_capabilities(
                &ScrollCapabilities {
                    user_scrolls_jump: true,
                    ..Default::default()
                },
                MonotonicTime::default(),
            );
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let operation = test.step(start);
            assert_eq!(test.step(start), operation);

            test.context.advance_smooth_scroll_animations(start);
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 240.0 });
            test.assert_only_operation_completed_is(operation);
        }
    }

    #[test]
    fn a_wheel_step_follows_the_motion_preference_in_effect_when_it_arrives() {
        let set_user_scrolls_jump = |test: &mut WheelTest, jump: bool| {
            test.context.set_scroll_capabilities(
                &ScrollCapabilities {
                    user_scrolls_jump: jump,
                    ..Default::default()
                },
                MonotonicTime::default(),
            );
        };
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let start = MonotonicTime::from_nanoseconds(1_000_000_000);
            let operation = test.step(start);
            let second_step_time = start + Duration::from_milliseconds(50);
            test.context.advance_smooth_scroll_animations(second_step_time);
            set_user_scrolls_jump(&mut test, true);
            assert_eq!(test.step(second_step_time), operation);
            test.context.advance_smooth_scroll_animations(second_step_time);
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 240.0 });
            test.assert_only_operation_completed_is(operation);

            let mut test = WheelTest::new(kind);
            set_user_scrolls_jump(&mut test, true);
            let operation = test.step(start);
            set_user_scrolls_jump(&mut test, false);
            assert_eq!(test.step(start), operation);
            test.context.advance_smooth_scroll_animations(second_step_time);
            assert!(test.offset().y > 0.0 && test.offset().y < 240.0);
            assert!(test.recorded_updates().completed_operation_ids.is_empty());

            let mut test = WheelTest::new(kind);
            let operation = test.step(start);
            test.context.advance_smooth_scroll_animations(second_step_time);
            assert!(test.offset().y > 0.0 && test.offset().y < 120.0);
            set_user_scrolls_jump(&mut test, true);
            test.context
                .advance_smooth_scroll_animations(second_step_time + Duration::from_milliseconds(16));
            assert_eq!(test.offset(), FloatPoint { x: 0.0, y: 120.0 });
            test.assert_only_operation_completed_is(operation);
        }
    }

    #[test]
    fn moving_the_pointer_onto_a_hidden_overlay_scrollbar_shows_it() {
        let mut test = WheelTest::new(AsyncScrollNodeKind::Viewport);
        test.context.scrollbar_controller = ScrollbarController::new(false);
        test.context.scrollbar_controller.set_scrollbars(&[AsyncScrollbar {
            scroller_stable_node_id: Some(scroller_of_kind(AsyncScrollNodeKind::Viewport)),
            scroll_node_index: test.node_index,
            context: ContextRef {
                spatial: VISUAL_VIEWPORT_NODE_INDEX,
                clip: ClipNodeIndex::NONE,
                effect: EffectNodeIndex::NONE,
            },
            thumb_rect: IntRect::new(90, 0, 10, 25),
            track_rect: IntRect::new(90, 0, 10, 100),
            expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
            expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
            scroll_size: 0.075,
            expanded_scroll_size: 0.075,
            max_scroll_offset: 1000.0,
            vertical: true,
            scrolls_viewport: true,
            ..Default::default()
        }]);
        test.context.rebuild_wheel_hit_test_targets();
        let now = MonotonicTime::from_nanoseconds(1_000_000_000);
        test.context
            .scrollbar_controller
            .update_visibility(&test.context.scroll_state_snapshot, now);
        assert!(!test.context.scrollbar_controller.is_shown(0));

        let moved = test.context.handle_mouse_event_from_containing_context(
            &MouseEvent {
                r#type: MouseEventType::MouseMove,
                position: DevicePixelPoint { x: 95, y: 10 },
                screen_position: DevicePixelPoint { x: 95, y: 10 },
                button: MouseButton::None,
                buttons: MouseButton::None,
                modifiers: KeyModifier::Mod_None,
                wheel_delta_x: 0.0,
                wheel_delta_y: 0.0,
                wheel_tick_120ths_x: 0.0,
                wheel_tick_120ths_y: 0.0,
                wheel_delta_precision: WheelDeltaPrecision::Discrete,
                scroll_gesture_phase: ScrollGesturePhase::None,
                click_count: 1,
                async_scroll_performed_default_action: false,
                id: 1,
                scrollbar_dragged_by_compositor: None,
                pointer_data: PointerInputData { properties: None },
                wheel_gesture_mark: None,
                locked_pointer_movement: None,
                ends_middle_button_scroll: false,
            },
            FloatPoint { x: 95.0, y: 10.0 },
            now,
        );
        assert_eq!(
            moved.routing_decision,
            Some(InputRoutingDecision::HoveringViewportScrollbar)
        );
        test.context
            .scrollbar_controller
            .update_visibility(&test.context.scroll_state_snapshot, now);
        assert!(test.context.scrollbar_controller.is_shown(0));
    }

    // The compositor drags a scrollbar of the viewport by itself, and the page sees neither the pointer moving over it
    // nor a press on it. A scrollbar of an element is part of the element, so the page sees both.
    #[test]
    fn the_page_sees_the_pointer_on_a_scrollbar_of_an_element_only() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let scrolls_viewport = kind == AsyncScrollNodeKind::Viewport;
            test.context.scrollbar_controller = ScrollbarController::new(true);
            test.context.scrollbar_controller.set_scrollbars(&[AsyncScrollbar {
                scroller_stable_node_id: Some(scroller_of_kind(kind)),
                scroll_node_index: test.node_index,
                context: ContextRef {
                    spatial: VISUAL_VIEWPORT_NODE_INDEX,
                    clip: ClipNodeIndex::NONE,
                    effect: EffectNodeIndex::NONE,
                },
                thumb_rect: IntRect::new(90, 0, 10, 25),
                track_rect: IntRect::new(90, 0, 10, 100),
                expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
                expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
                scroll_size: 0.075,
                expanded_scroll_size: 0.075,
                max_scroll_offset: 1000.0,
                vertical: true,
                scrolls_viewport,
                ..Default::default()
            }]);
            test.context.rebuild_wheel_hit_test_targets();
            let position = FloatPoint { x: 95.0, y: 10.0 };
            let mouse_event = |r#type, button| MouseEvent {
                r#type,
                position: DevicePixelPoint { x: 95, y: 10 },
                screen_position: DevicePixelPoint { x: 95, y: 10 },
                button,
                buttons: button,
                modifiers: KeyModifier::Mod_None,
                wheel_delta_x: 0.0,
                wheel_delta_y: 0.0,
                wheel_tick_120ths_x: 0.0,
                wheel_tick_120ths_y: 0.0,
                wheel_delta_precision: WheelDeltaPrecision::Discrete,
                scroll_gesture_phase: ScrollGesturePhase::None,
                click_count: 1,
                async_scroll_performed_default_action: false,
                id: 1,
                scrollbar_dragged_by_compositor: None,
                pointer_data: PointerInputData { properties: None },
                wheel_gesture_mark: None,
                locked_pointer_movement: None,
                ends_middle_button_scroll: false,
            };
            let now = MonotonicTime::from_nanoseconds(1_000_000_000);
            let hovered = test.context.handle_mouse_event_from_containing_context(
                &mouse_event(MouseEventType::MouseMove, MouseButton::None),
                position,
                now,
            );
            assert_eq!(
                hovered.routing_decision,
                Some(if scrolls_viewport {
                    InputRoutingDecision::HoveringViewportScrollbar
                } else {
                    InputRoutingDecision::HoveringElementScrollbar
                })
            );
            assert_eq!(hovered.accepted, scrolls_viewport);

            let pressed = test.context.handle_mouse_event_from_containing_context(
                &mouse_event(MouseEventType::MouseDown, MouseButton::Primary),
                position,
                now,
            );
            assert_eq!(pressed.routing_decision, Some(InputRoutingDecision::BeganScrollbarDrag));
            assert_eq!(pressed.scrollbar_dragged_by_compositor.is_some(), !scrolls_viewport);
        }
    }

    // A scrollbar the main thread wouldn't hit test (an inert scroller's, e.g.) is given to the compositor only to fade.
    #[test]
    fn a_scrollbar_that_takes_no_pointer_input_is_not_hovered() {
        for kind in [AsyncScrollNodeKind::Viewport, AsyncScrollNodeKind::Element] {
            let mut test = WheelTest::new(kind);
            let scrolls_viewport = kind == AsyncScrollNodeKind::Viewport;
            test.context.scrollbar_controller = ScrollbarController::new(true);
            test.context.scrollbar_controller.set_scrollbars(&[AsyncScrollbar {
                scroller_stable_node_id: Some(scroller_of_kind(kind)),
                scroll_node_index: test.node_index,
                context: ContextRef {
                    spatial: VISUAL_VIEWPORT_NODE_INDEX,
                    clip: ClipNodeIndex::NONE,
                    effect: EffectNodeIndex::NONE,
                },
                thumb_rect: IntRect::new(90, 0, 10, 25),
                track_rect: IntRect::new(90, 0, 10, 100),
                expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
                expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
                scroll_size: 0.075,
                expanded_scroll_size: 0.075,
                max_scroll_offset: 1000.0,
                vertical: true,
                scrolls_viewport,
                ignores_pointer_input: true,
                ..Default::default()
            }]);
            test.context.rebuild_wheel_hit_test_targets();
            let position = FloatPoint { x: 95.0, y: 10.0 };
            let mouse_event = |r#type, button| MouseEvent {
                r#type,
                position: DevicePixelPoint { x: 95, y: 10 },
                screen_position: DevicePixelPoint { x: 95, y: 10 },
                button,
                buttons: button,
                modifiers: KeyModifier::Mod_None,
                wheel_delta_x: 0.0,
                wheel_delta_y: 0.0,
                wheel_tick_120ths_x: 0.0,
                wheel_tick_120ths_y: 0.0,
                wheel_delta_precision: WheelDeltaPrecision::Discrete,
                scroll_gesture_phase: ScrollGesturePhase::None,
                click_count: 1,
                async_scroll_performed_default_action: false,
                id: 1,
                scrollbar_dragged_by_compositor: None,
                pointer_data: PointerInputData { properties: None },
                wheel_gesture_mark: None,
                locked_pointer_movement: None,
                ends_middle_button_scroll: false,
            };
            let now = MonotonicTime::from_nanoseconds(1_000_000_000);
            let hovered = test.context.handle_mouse_event_from_containing_context(
                &mouse_event(MouseEventType::MouseMove, MouseButton::None),
                position,
                now,
            );
            assert!(!matches!(
                hovered.routing_decision,
                Some(InputRoutingDecision::HoveringViewportScrollbar | InputRoutingDecision::HoveringElementScrollbar)
            ));
        }
    }
}
