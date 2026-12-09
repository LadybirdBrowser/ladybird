/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Gives canvases, videos, nested contexts, carets and scroll bars layers of their own.

use super::*;

impl ListBeingPlaced<'_> {
    pub(super) fn place_media(&self, runs: &[PlacedRun]) -> (Vec<PlacedMedia>, Vec<(LiveContent, WhyMediaHasNoLayer)>) {
        let (tree, list) = (self.tree, self.list);
        let mut placed_media: Vec<PlacedMedia> = Vec::new();
        let mut media_without_layers = Vec::new();
        let spatial_node_is_under_transform_animation_leaving_plane =
            spatial_nodes_under_transform_animations(tree, |node| tree.transform_animation_of_node_leaves_plane(node));
        for live_content_record in &list.summary().live_content_records {
            let content = live_content_record.content;
            if matches!(content, LiveContent::ImageFrame(_)) {
                continue;
            }
            let record: IndexedRecord = live_content_record.record;
            let (run_index, record_position) = (record.run_index, record.position);
            let why_no_layer = if self.depth_sorting.run_is_sorted_by_depth(run_index as usize) {
                Some(WhyMediaHasNoLayer::SortedByDepthInA3DSortingContext)
            } else {
                self.why_media_has_no_layer(
                    runs,
                    content,
                    record,
                    spatial_node_is_under_transform_animation_leaving_plane
                        .get(list.run(run_index as usize).context.spatial.0 as usize)
                        .copied()
                        .unwrap_or(false),
                )
            };
            let why_no_layer = why_no_layer.or_else(|| {
                self.canvas_is_still(content)
                    .then_some(WhyMediaHasNoLayer::CanvasIsStill)
            });
            match why_no_layer {
                None => {
                    let record_span = list.span_of_run(run_index as usize);
                    debug_assert_eq!(
                        record_position, record_span.begin,
                        "live content with a layer is alone in its run"
                    );
                    let reach = runs[run_index as usize].reach;
                    placed_media.push(PlacedMedia {
                        content,
                        ordinal: 0,
                        record_span,
                        run_index: RunIndexInList(run_index),
                        reach,
                    });
                }
                Some(why_no_layer) => media_without_layers.push((content, why_no_layer)),
            }
        }
        // Past the most layers that carets and scroll bars get, carets keep theirs before scroll bars, and the scroll bars
        // of the viewport before those of other scrollers.
        let order_among_others_of_its_kind = |media: &PlacedMedia| match media.content {
            LiveContent::ScrollBar { scroll_node, .. } => {
                if compositor_scroll_record_of(tree, scroll_node).is_some_and(|record| record.is_viewport) {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        };
        placed_media.sort_by_key(order_among_others_of_its_kind);
        let mut layer_count_of_live_content_drawn_by_its_record = 0;
        placed_media.retain(|media| {
            if !media.content.is_drawn_by_its_record() {
                return true;
            }
            layer_count_of_live_content_drawn_by_its_record += 1;
            let gets_layer = layer_count_of_live_content_drawn_by_its_record
                <= MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD;
            if !gets_layer {
                media_without_layers.push((media.content, WhyMediaHasNoLayer::MoreMediaThanLayersFor));
            }
            gets_layer
        });
        placed_media.sort_by_key(|media| media.record_span.begin);
        (placed_media, media_without_layers)
    }

    fn canvas_is_still(&self, content: LiveContent) -> bool {
        matches!(content, LiveContent::Canvas(canvas) if self.still_canvases.binary_search(&canvas).is_ok())
    }

    // Under a transform animation that leaves the plane, a sample can draw the media through a matrix that is not 2D
    // affine, whatever the tree holds. A caret or a scroll bar does not get the effects around it composited, as other
    // live content does: it has no layer inside an effect that a replay draws into a layer of its own.
    fn why_media_has_no_layer(
        &self,
        runs: &[PlacedRun],
        content: LiveContent,
        record: IndexedRecord,
        is_under_transform_animation_leaving_plane: bool,
    ) -> Option<WhyMediaHasNoLayer> {
        let run_index = record.run_index as usize;
        let (header, _) = self.list.record_at(record.position);
        // Live content nested in another command is noted at the top-level record around it.
        if !header.command_type.is_alone_in_its_run() {
            return Some(WhyMediaHasNoLayer::DrawnInsideAnotherCommand);
        }
        let run = self.list.run(run_index);
        let geometry = &self.geometries[runs[run_index].location.raster_space_index.0].raster;
        if is_under_transform_animation_leaving_plane || !geometry.world.draw_matrix(run.context.spatial).is_2d_affine()
        {
            return Some(WhyMediaHasNoLayer::UnderTransformThatIsNot2DAffine);
        }
        if content.is_drawn_by_its_record() {
            if !self
                .tree
                .content_under_effect_composites_into_root_group(run.context.effect)
            {
                return Some(WhyMediaHasNoLayer::InsideAnEffectThatPushesALayerAtReplay);
            }
            // Its reach is then wherever its fixed clips let it show.
            if runs[run_index].moves_within_space {
                return Some(WhyMediaHasNoLayer::MovesWithinItsSpace);
            }
        } else if let Some(why) = self.why_compositor_cannot_composite_effect_or_effects_around(run.context.effect) {
            return Some(WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if runs[run_index].reach.is_empty() {
            return Some(WhyMediaHasNoLayer::DrawsNothingVisible);
        }
        None
    }
}
