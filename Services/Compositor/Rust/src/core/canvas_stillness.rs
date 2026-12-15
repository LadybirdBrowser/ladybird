/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tells contexts which of the canvases they draw are still, and has 2D canvases at rest give up the surfaces they
//! present from.

use super::CompositorCore;
use super::messages::display_list_timing_enabled;
use crate::canvas_activity::LONGEST_WAIT_FOR_MORE_CANVASES_TO_COME_TO_REST;
use crate::context_state::ContextState;
use crate::host::{Timer, WebContentClientId};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CanvasId;
use std::cell::RefCell;
use std::io::Write;

impl CompositorCore {
    /// A WebGL canvas that was just made counts as changed.
    pub fn canvases_changed(&self, client: WebContentClientId, canvases: &[CanvasId], now: MonotonicTime) {
        if canvases.is_empty() {
            return;
        }
        let _entered = self.enter();

        self.note_canvas_changes(client, canvases, now);
        self.finish_entry(now);
    }

    /// Most 2D canvases are drawn once, or anew now and then, so a new one is still until it turns out to be animated.
    pub fn canvas_2d_was_created(&self, client: WebContentClientId, canvas: CanvasId) {
        self.canvas_activity
            .borrow_mut()
            .still_canvas_was_created(client, canvas);
    }

    pub fn canvas_was_destroyed(&self, client: WebContentClientId, canvas: CanvasId) {
        self.canvas_activity.borrow_mut().canvas_was_destroyed(client, canvas);
    }

    pub fn forget_canvases_of_client(&self, client: WebContentClientId) {
        self.canvas_activity.borrow_mut().forget_client(client);
    }

    pub(super) fn note_canvas_changes(&self, client: WebContentClientId, canvases: &[CanvasId], now: MonotonicTime) {
        let mut some_canvas_stopped_being_still = false;
        for &canvas in canvases {
            let stopped_being_still = self.canvas_activity.borrow_mut().canvas_changed(client, canvas, now);
            some_canvas_stopped_being_still |= stopped_being_still;
            if stopped_being_still && display_list_timing_enabled() {
                let _ = writeln!(std::io::stderr(), "CANVAS_ANIMATED canvas={}", canvas.0);
            }
            // An animated canvas presents from surfaces of its own, which the window server can show as they are.
            if !self.canvas_activity.borrow().is_still(client, canvas) {
                self.canvas_2d_contexts()
                    .double_buffer_again_if_presented(client, &self.raster, canvas);
            }
        }
        if some_canvas_stopped_being_still {
            self.still_canvases_of_client_changed(client, now);
        }
        self.schedule_canvases_coming_to_rest(now);
    }

    fn schedule_canvases_coming_to_rest(&self, now: MonotonicTime) {
        // A change only moves the time its canvas comes to rest later, so a timer that is set fires early enough.
        if self.canvases_coming_to_rest_timer_is_set.get() {
            return;
        }
        let Some(time) = self.canvas_activity.borrow().time_next_canvas_comes_to_rest() else {
            return;
        };
        self.canvases_coming_to_rest_timer_is_set.set(true);
        let delay = (time - now).max(Duration::zero()) + LONGEST_WAIT_FOR_MORE_CANVASES_TO_COME_TO_REST;
        self.host.schedule(Timer::CanvasesComeToRest, delay);
    }

    pub(super) fn canvases_coming_to_rest_timer_fired(&self, now: MonotonicTime) {
        self.canvases_coming_to_rest_timer_is_set.set(false);
        let canvases_that_came_to_rest = self.canvas_activity.borrow_mut().take_canvases_that_came_to_rest(now);
        let mut clients_whose_still_canvases_changed: Vec<WebContentClientId> = Vec::new();
        for canvas in &canvases_that_came_to_rest {
            self.canvas_2d_contexts()
                .stop_double_buffering(canvas.client, &self.raster, canvas.canvas, || {
                    self.some_context_draws_canvas(canvas.client, canvas.canvas)
                });
            if canvas.became_still && !clients_whose_still_canvases_changed.contains(&canvas.client) {
                clients_whose_still_canvases_changed.push(canvas.client);
            }
        }
        if display_list_timing_enabled() && !canvases_that_came_to_rest.is_empty() {
            let _ = writeln!(
                std::io::stderr(),
                "CANVASES_AT_REST count={} became_still={}",
                canvases_that_came_to_rest.len(),
                canvases_that_came_to_rest
                    .iter()
                    .filter(|canvas| canvas.became_still)
                    .count(),
            );
        }
        for client in clients_whose_still_canvases_changed {
            self.still_canvases_of_client_changed(client, now);
        }
        self.schedule_canvases_coming_to_rest(now);
    }

    pub(crate) fn some_context_draws_canvas(&self, client: WebContentClientId, canvas: CanvasId) -> bool {
        self.contexts_of_client(client).any(|(context_id, context)| {
            context
                .borrow()
                .display_list()
                .is_some_and(|list| list.storage().summary().canvas_ids.binary_search(&canvas.0).is_ok())
                || self
                    .presenting_of(context_id)
                    .is_some_and(|presenting| presenting.borrow().draws_canvas(canvas.0))
        })
    }

    fn still_canvases_of_client_changed(&self, client: WebContentClientId, now: MonotonicTime) {
        for (context_id, context) in self.contexts_of_client(client) {
            if self.tell_context_its_still_canvases(context) {
                self.present_changed_live_content(context_id, now);
            }
        }
    }

    /// Answers whether other canvases are still than the context knew.
    pub(super) fn tell_context_its_still_canvases(&self, context: &RefCell<ContextState>) -> bool {
        let mut context = context.borrow_mut();
        let client = context.web_content_client_id();
        let still_canvases = context.display_list().map_or_else(Vec::new, |list| {
            self.canvas_activity
                .borrow()
                .still_canvases_among(client, &list.storage().summary().canvas_ids)
        });
        context.set_still_canvases(still_canvases)
    }
}
