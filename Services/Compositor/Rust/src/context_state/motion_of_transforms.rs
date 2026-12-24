/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where a compositor context notes which transforms its page keeps changing, and tells its scene which are in motion.

use super::*;
use crate::transforms_in_motion::TIME_BETWEEN_CHECKS_OF_TRANSFORMS_IN_MOTION;
use libcompositing_rust::visual_context::VisualContextTree;
use std::sync::Arc;

impl ContextState {
    pub(super) fn note_transforms_the_page_changed(
        &mut self,
        previous_tree: Option<Arc<VisualContextTree>>,
        now: MonotonicTime,
    ) {
        let (Some(previous_tree), Some(tree)) = (previous_tree, self.scene.visual_context_tree()) else {
            return;
        };
        if Arc::ptr_eq(&previous_tree, tree) {
            return;
        }
        let no_check_is_scheduled = !self.transforms_in_motion.some_transform_keeps_changing();
        self.transforms_in_motion.tree_was_published(&previous_tree, tree, now);
        if no_check_is_scheduled {
            self.schedule_check_of_transforms_in_motion_if_needed();
        }
    }

    /// Answers whether some transform came to rest, which a frame is to raster with the page around it.
    pub(super) fn check_transforms_in_motion(&mut self, now: MonotonicTime) -> bool {
        let some_transform_came_to_rest = self.transforms_in_motion.check(now);
        self.schedule_check_of_transforms_in_motion_if_needed();
        some_transform_came_to_rest
    }

    pub(super) fn forget_transforms_in_motion(&mut self) {
        self.transforms_in_motion = Default::default();
        self.scene.set_nodes_in_motion(&[]);
        self.host
            .cancel_timer(self.context_id, ContextTimer::CheckOfTransformsInMotion);
    }

    pub(super) fn tell_scene_the_transforms_in_motion(&mut self, viewport_rect: IntRect) {
        let Some(changing_transforms) = self.transforms_in_motion.transforms_to_choose_among() else {
            return;
        };
        let transforms_with_visible_areas = self.scene.visible_areas_of_transforms_that_can_have_layers(
            &changing_transforms,
            viewport_rect,
            self.scroll_state_snapshot.device_offsets(),
        );
        let nodes_in_motion = self.transforms_in_motion.choose(&transforms_with_visible_areas);
        self.scene.set_nodes_in_motion(nodes_in_motion);
    }

    fn schedule_check_of_transforms_in_motion_if_needed(&self) {
        if self.transforms_in_motion.some_transform_keeps_changing() {
            self.host.set_timer(
                self.context_id,
                ContextTimer::CheckOfTransformsInMotion,
                TIME_BETWEEN_CHECKS_OF_TRANSFORMS_IN_MOTION,
            );
        }
    }
}
