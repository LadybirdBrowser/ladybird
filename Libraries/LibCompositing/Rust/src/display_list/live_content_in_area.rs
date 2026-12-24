/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which of its live content a display list draws in a part of the viewport.

use super::animated_transform_spaces::spatial_nodes_under_transform_animations;
use super::builder::bounding_rect_computed_from_payload;
use super::storage::DisplayListStorage;
use super::summary::LiveContent;
use crate::visual_context::{IncludeVisualViewportTransform, VisualContextTree, WorldTransforms};
use libgfx_rust::FloatRect;

/// The live content that `is_wanted` takes and that `list` may draw in `area` of the layout viewport, once for each draw.
/// `world_transforms` are those of `tree` as it is scrolled. What the compositor moves by an animation counts as drawn
/// there wherever it is, and so does what a clip hides.
pub fn live_content_in_area<'a>(
    list: &'a DisplayListStorage,
    tree: &VisualContextTree,
    world_transforms: &'a WorldTransforms,
    area: FloatRect,
    is_wanted: impl Fn(LiveContent) -> bool + 'a,
) -> impl Iterator<Item = LiveContent> + 'a {
    let is_moved_by_animation = spatial_nodes_under_transform_animations(tree, |_| true);
    list.summary()
        .live_content_records
        .iter()
        .filter(move |draw| is_wanted(draw.content))
        .filter(move |draw| {
            let space = list.run(draw.record.run_index as usize).context.spatial;
            if is_moved_by_animation.get(space.0 as usize) == Some(&true) {
                return true;
            }
            let (header, payload) = list.record_at(draw.record.position);
            bounding_rect_computed_from_payload(&header, payload).is_none_or(|rect| {
                let rect_in_viewport = world_transforms.transform_rect_to_viewport(
                    space,
                    rect.to_float(),
                    IncludeVisualViewportTransform::No,
                );
                !rect_in_viewport.intersected(area).is_empty()
            })
        })
        .map(|draw| draw.content)
}
