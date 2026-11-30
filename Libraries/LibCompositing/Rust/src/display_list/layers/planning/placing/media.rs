/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Gives canvases, videos, nested contexts, carets and scroll bars layers of their own.

use super::*;

impl ListBeingPlaced<'_> {
    pub(super) fn place_media(
        &self,
        runs: &RunGroupsPlaced,
        most_canvas_video_and_nested_context_layers: Option<usize>,
    ) -> (Vec<PlacedMedia>, Vec<(LiveContent, WhyMediaHasNoLayer)>) {
        let (tree, list, run_groups) = (self.tree, self.list, &*self.run_groups);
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
            let why_no_layer = if run_groups.run_is_sorted_by_depth(run_index as usize) {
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
            match why_no_layer {
                None => {
                    let record_span = list.span_of_run(run_index as usize);
                    debug_assert_eq!(
                        record_position, record_span.begin,
                        "live content with a layer is alone in its run"
                    );
                    let reach = runs.reach_of_run_by_run_index[run_index as usize];
                    placed_media.push(PlacedMedia {
                        content,
                        ordinal: 0,
                        record_span,
                        run_index: RunIndexInList(run_index),
                        reach,
                        cuts_band: self.record_painted_after_can_show_over(runs, run_index as usize, reach),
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
        let mut layer_count_of_canvases_videos_and_nested_contexts = 0;
        placed_media.retain(|media| {
            let (layer_count, maximum_layer_count) = if media.content.is_drawn_by_its_record() {
                (
                    &mut layer_count_of_live_content_drawn_by_its_record,
                    Some(MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD),
                )
            } else {
                (
                    &mut layer_count_of_canvases_videos_and_nested_contexts,
                    most_canvas_video_and_nested_context_layers,
                )
            };
            *layer_count += 1;
            let gets_layer = maximum_layer_count.is_none_or(|maximum| *layer_count <= maximum);
            if !gets_layer {
                media_without_layers.push((media.content, WhyMediaHasNoLayer::MoreMediaThanLayersFor));
            }
            gets_layer
        });
        placed_media.sort_by_key(|media| media.record_span.begin);
        let mut drawings_painted_before_by_content: HashMap<LiveContent, u32> = HashMap::new();
        for media in &mut placed_media {
            let drawings_painted_before = drawings_painted_before_by_content.entry(media.content).or_insert(0);
            media.ordinal = *drawings_painted_before;
            *drawings_painted_before += 1;
        }
        (placed_media, media_without_layers)
    }

    // Under a transform animation that leaves the plane, a sample can draw the media through a matrix that is not 2D
    // affine, whatever the tree holds. A caret or a scroll bar does not get the effects around it composited, as other
    // live content does: it has no layer inside an effect that a replay draws into a layer of its own.
    fn why_media_has_no_layer(
        &self,
        runs: &RunGroupsPlaced,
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
        let geometry = &self.geometries[self.space_of_run(runs, run_index).0].raster;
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
            if runs.run_moves_within_space_by_run_index[run_index] {
                return Some(WhyMediaHasNoLayer::MovesWithinItsSpace);
            }
        } else if let Some(why) = self.why_compositor_cannot_composite_effect_or_effects_around(run.context.effect) {
            return Some(WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if runs.reach_of_run_by_run_index[run_index].is_empty() {
            return Some(WhyMediaHasNoLayer::DrawsNothingVisible);
        }
        None
    }

    // Whether a record painted after the media alone in run `run_index`, which can show within `reach`, can show where
    // the media can, so that the media cuts the tiles of its band that it touches. Records of other spaces go into
    // other bands. A record of a run on the same spatial node can show where its bounds meet those of the media, and
    // one of a run on another node wherever its run can.
    fn record_painted_after_can_show_over(&self, runs: &RunGroupsPlaced, run_index: usize, reach: IntRect) -> bool {
        let list = self.list;
        let space = self.space_of_run(runs, run_index);
        let spatial = list.run(run_index).context.spatial;
        let (header, payload) = list.record_at(list.span_of_run(run_index).begin);
        let Some(bounds) = bounding_rect_computed_from_payload(&header, payload) else {
            return true;
        };
        let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
        let bounds = bounds.inflated_edges(margin, margin, margin, margin);
        (run_index + 1..list.run_count()).any(|later_run_index| {
            if self.space_of_run(runs, later_run_index) != space
                || runs.reach_of_run_by_run_index[later_run_index]
                    .intersected(reach)
                    .is_empty()
            {
                return false;
            }
            if list.run(later_run_index).context.spatial != spatial {
                return true;
            }
            let (chunk_index, run_index_in_chunk) = list.chunk_of_run(later_run_index);
            let chunk = list.chunk(chunk_index);
            let table = chunk.record_table();
            table
                .records_in(table.record_indices_of_run(RunIndexInChunk(run_index_in_chunk as u32)))
                .iter()
                .any(|record| {
                    let (header, payload) = chunk.record_at(record.offset);
                    !record.bounding_rect.intersected(bounds).is_empty()
                        && record_can_paint_within(&header, payload, bounds)
                })
        })
    }
}
