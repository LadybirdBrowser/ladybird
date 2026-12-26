/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the compositor scrolled that the main thread is yet to adopt.

use libcompositing_rust::scrolling::{CompositorContextId, PendingAsyncScrollUpdates};
use std::collections::HashMap;
use std::mem::take;

#[derive(Default)]
pub(super) struct ScrollUpdates(HashMap<CompositorContextId, PendingAsyncScrollUpdates>);

impl ScrollUpdates {
    pub(super) fn merge(&mut self, context_id: CompositorContextId, updates: PendingAsyncScrollUpdates) {
        let pending = self.0.entry(context_id).or_default();
        // Whether a gesture is in progress is a state, not an event: the newest publication decides it.
        let is_newest = updates.sequence >= pending.sequence;
        pending.sequence = pending.sequence.max(updates.sequence);
        pending.context_user_input_scroll_count = pending
            .context_user_input_scroll_count
            .max(updates.context_user_input_scroll_count);
        for scroll_offset in updates.scroll_offsets {
            let id = scroll_offset.stable_node_id;
            match pending.scroll_offsets.iter_mut().find(|it| it.stable_node_id == id) {
                Some(existing) => existing.merge_later_scroll(&scroll_offset),
                None => pending.scroll_offsets.push(scroll_offset),
            }
        }
        pending.completed_operation_ids.extend(updates.completed_operation_ids);
        pending
            .operation_ids_taken_over_by_user_input
            .extend(updates.operation_ids_taken_over_by_user_input);
        pending.started_user_scrolls.extend(updates.started_user_scrolls);
        pending.applied_scroll_requests.extend(updates.applied_scroll_requests);
        if is_newest {
            pending.document_id = updates.document_id;
            pending.boxes_in_user_scroll_gesture = updates.boxes_in_user_scroll_gesture;
            pending.wheel_latched_scroller = updates.wheel_latched_scroller;
        }
        for scroller in updates.boxes_whose_user_scroll_gesture_ended {
            if !pending.boxes_whose_user_scroll_gesture_ended.contains(&scroller) {
                pending.boxes_whose_user_scroll_gesture_ended.push(scroller);
            }
        }
    }

    pub(super) fn take(&mut self, context_id: CompositorContextId) -> Option<PendingAsyncScrollUpdates> {
        let pending = self.0.get_mut(&context_id)?;
        // Whether a gesture is in progress is a state that the compositor keeps current; the rest is consumed here.
        Some(PendingAsyncScrollUpdates {
            document_id: pending.document_id,
            sequence: pending.sequence,
            scroll_offsets: take(&mut pending.scroll_offsets),
            completed_operation_ids: take(&mut pending.completed_operation_ids),
            operation_ids_taken_over_by_user_input: take(&mut pending.operation_ids_taken_over_by_user_input),
            started_user_scrolls: take(&mut pending.started_user_scrolls),
            applied_scroll_requests: take(&mut pending.applied_scroll_requests),
            boxes_in_user_scroll_gesture: pending.boxes_in_user_scroll_gesture.clone(),
            boxes_whose_user_scroll_gesture_ended: take(&mut pending.boxes_whose_user_scroll_gesture_ended),
            wheel_latched_scroller: pending.wheel_latched_scroller,
            context_user_input_scroll_count: pending.context_user_input_scroll_count,
        })
    }

    pub(super) fn forget_context(&mut self, context_id: CompositorContextId) {
        self.0.remove(&context_id);
    }
}
