/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Gives canvases, videos, nested contexts, carets and scroll bars layers of their own.

use super::*;
use crate::display_list::storage::ListSpan;

impl ListBeingPlaced<'_> {
    pub(super) fn place_media(&self, runs: &[PlacedRun]) -> (Vec<PlacedMedia>, Vec<(LiveContent, WhyMediaHasNoLayer)>) {
        let (tree, list) = (self.tree, self.list);
        let mut placed_media: Vec<PlacedMedia> = Vec::new();
        let mut caret_and_scroll_bar_count = 0;
        let mut media_without_layers = Vec::new();
        let spatial_node_is_under_transform_animation_leaving_plane =
            spatial_nodes_under_transform_animations(tree, |node| tree.transform_animation_of_node_leaves_plane(node));
        for live_content_record in &list.summary().live_content_records {
            let content = live_content_record.content;
            if matches!(content, LiveContent::ImageFrame(_)) {
                continue;
            }
            let record = live_content_record.record;
            let run_index = RunIndexInList(record.run_index);
            let (chunk, local_index) = list.run_in_known_chunk(record.position.chunk_index, run_index);
            let run = &chunk.runs()[local_index.0 as usize];
            let why_no_layer = if self.depth_sorting.run_is_sorted_by_depth(record.run_index as usize) {
                Some(WhyMediaHasNoLayer::SortedByDepthInA3DSortingContext)
            } else if live_content_record.draw_offset_in_record != 0 {
                Some(WhyMediaHasNoLayer::DrawnInsideAnotherCommand)
            } else {
                self.why_media_has_no_layer(
                    &runs[record.run_index as usize],
                    content,
                    run.context,
                    spatial_node_is_under_transform_animation_leaving_plane
                        .get(run.context.spatial.0 as usize)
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
                    let record_span = ListSpan::of_run(record.position.chunk_index, run);
                    debug_assert_eq!(
                        record.position, record_span.begin,
                        "live content with a layer is alone in its run"
                    );
                    if content.is_drawn_by_its_record() {
                        caret_and_scroll_bar_count += 1;
                    }
                    placed_media.push(PlacedMedia {
                        content,
                        ordinal: 0,
                        record_span,
                        run_index,
                        // Only emitting a layer gives it a reach. A painted prefix may still absorb this candidate.
                        reach: IntRect::default(),
                    });
                }
                Some(why_no_layer) => media_without_layers.push((content, why_no_layer)),
            }
        }
        // The summary already visits records in paint order. Only sort when we have to choose which layers to keep.
        if caret_and_scroll_bar_count <= MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD {
            return (placed_media, media_without_layers);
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
        placed: &PlacedRun,
        content: LiveContent,
        context: ContextRef,
        is_under_transform_animation_leaving_plane: bool,
    ) -> Option<WhyMediaHasNoLayer> {
        let geometry = &self.geometries[placed.location.raster_space_index.0].raster;
        if is_under_transform_animation_leaving_plane || !geometry.world.draw_matrix(context.spatial).is_2d_affine() {
            return Some(WhyMediaHasNoLayer::UnderTransformThatIsNot2DAffine);
        }
        if content.is_drawn_by_its_record() {
            if !self
                .tree
                .content_under_effect_composites_into_root_group(context.effect)
            {
                return Some(WhyMediaHasNoLayer::InsideAnEffectThatPushesALayerAtReplay);
            }
            // Its reach is then wherever its fixed clips let it show.
            if placed.moves_within_space {
                return Some(WhyMediaHasNoLayer::MovesWithinItsSpace);
            }
        } else if let Some(why) = self.why_compositor_cannot_composite_effect_or_effects_around(context.effect) {
            return Some(WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if placed.reach.is_empty() {
            return Some(WhyMediaHasNoLayer::DrawsNothingVisible);
        }
        None
    }
}
