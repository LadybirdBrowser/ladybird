/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The visual context tree as the scroll and input logic reads it, under the scroll offsets of a snapshot.

use super::{ContextRef, ScrollStateSnapshot, SpatialNodeIndex};
use crate::visual_context::{SpatialData, VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree};
use libgfx_rust::{FloatPoint, FloatRect};
use std::sync::Arc;

pub use crate::visual_context::ffi_types::FfiVisualViewportTransform as TransformWithOrigin;
pub use crate::visual_context::{ClipBehavior, IncludeVisualViewportTransform};

impl VisualContextTree {
    pub fn visual_viewport_transform(&self) -> TransformWithOrigin {
        let SpatialData::Transform(transform) = &self.spatial_nodes[VISUAL_VIEWPORT_NODE_INDEX.0 as usize].data else {
            unreachable!("the visual viewport node is a transform");
        };
        TransformWithOrigin {
            matrix: transform.matrix,
            origin: transform.origin,
        }
    }

    pub fn with_visual_viewport_transform(&self, transform: &TransformWithOrigin) -> Self {
        let mut copy = self.clone();
        copy.set_visual_viewport_matrix_and_origin(transform.matrix, transform.origin);
        copy
    }
}

impl ScrollStateSnapshot {
    pub fn transform_point_for_hit_test(
        &self,
        tree: &Arc<VisualContextTree>,
        context: ContextRef,
        screen_point: FloatPoint,
        clip_behavior: ClipBehavior,
    ) -> Option<FloatPoint> {
        tree.transform_point_for_hit_test(&self.world_transforms(tree), context, screen_point, clip_behavior)
    }

    pub fn transform_rect_to_viewport(
        &self,
        tree: &Arc<VisualContextTree>,
        index: SpatialNodeIndex,
        source_rect: FloatRect,
        include_visual_viewport_transform: IncludeVisualViewportTransform,
    ) -> FloatRect {
        self.world_transforms(tree)
            .transform_rect_to_viewport(index, source_rect, include_visual_viewport_transform)
    }
}

// Fills the snapshot entries of the tree's sticky nodes from the scroll containers' entries.
pub fn resolve_sticky_offsets(tree: &VisualContextTree, scroll_state: &mut ScrollStateSnapshot) {
    let resolved_sticky_entries = tree.resolve_sticky_offsets(scroll_state.device_offsets());
    for (node_index, offset) in resolved_sticky_entries {
        scroll_state.set_device_offset_for_index(node_index, offset);
    }
}
