/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Places the parts of a list among the raster spaces of a tree.

use super::LayerStackInputs;
use super::list_placement::{
    AnimatedNode, ListPlacement, PlacedEffect, PlacedEffectIndex, PlacedMedia, PlacedMediaIndex, PlacedRecordStretch,
    PlacedRunGroup, WhyAnimationHasNoLayer, WhyEffectIsComposited, WhyMediaHasNoLayer,
};
use super::raster_spaces_for_placing::{RasterSpaceGeometryForPlacing, RasterSpacesForPlacing};
use crate::display_list::animated_transform_spaces::{effect_reads_below_it, spatial_nodes_under_transform_animations};
use crate::display_list::builder::{
    bounding_rect_computed_from_payload, for_each_command, has_inline_clip_in_its_own_space, record_can_paint_within,
};
use crate::display_list::commands::{ClipNodeIndex, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
use crate::display_list::effect_geometry::{
    FiltersOfEffects, KeyframeFiltersOfEffects, backdrop_filter_read_reach, filter_may_spread_at_some_sample,
    filter_read_reach_in_device_pixels, nearest_effects_at_or_above_where,
};
use crate::display_list::layers::wire::MAXIMUM_ANIMATED_CONTENT_REACH_COUNT_OF_RECEIVED_STACK;
use crate::display_list::layers::{
    AnimatedContentReach, LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS,
    MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD, WhyCompositorCannotCompositeEffect, rect_at_raster_scale,
};
use crate::display_list::placement::{
    ANTIALIASING_MARGIN_IN_DEVICE_PIXELS, CompositeClip, FiltersAndClipsOfList, RasterSpace, RasterSpaceAnchorKind,
    RasterSpaceIndex, RunGroupIndex, RunGroups, ValuesFoldedDownSpatialChains, compositor_scroll_record_of,
    enclosing_int_rect_within_extent_limit, is_finite_rect,
};
use crate::display_list::reach::Reach;
use crate::display_list::replay::{OwnSpaceClipExtent, own_space_clip_extent};
use crate::display_list::storage::{DisplayListStorage, RunIndexInChunk, RunIndexInList};
use crate::display_list::summary::{IndexedRecord, LiveContent};
use crate::display_list::tiles::CellRange;
use crate::host::FfiVisualAnimationTargetKind;
use crate::visual_context::queries::{BackdropReader, NestingOfLiveEffects, backdrop_reader_by_reading_effect_index};
use crate::visual_context::{EffectNodeData, SpatialNodeTransforms, VisualContextTree};
use libgfx_rust::{FloatRect, IntRect};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

mod animated_content;
mod composited_effects;
mod effects_holding_several_spaces;
mod media;
mod placement_tables;
mod run_groups;

pub use composited_effects::MAXIMUM_ANIMATED_NODES_WITH_LAYERS;

use effects_holding_several_spaces::NodeOfEffectHoldingContentOfSeveralSpaces;
use placement_tables::{
    PlacementTables, RunsReachingOutsideTheirContext, SpacesOfRuns, lowest_common_ancestor_space,
    spaces_of_runs_by_effect_index,
};

/// What placing a list works out per raster space and per animation that a plan carries beside where the parts of the
/// list are placed, as `LayerStack` holds it.
pub(super) struct WhatPlacingCarriesIntoPlan {
    pub(super) swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>>,
    pub(super) tiles_hold_content_moving_within_space_by_space_index: Vec<bool>,
    pub(super) reach_of_animated_content: Option<Vec<AnimatedContentReach>>,
}

/// Where each part of the list is placed among `spaces`, given the geometry of each of them, with what the stack holds
/// per space of them and per animation of the tree. Canvases, videos and nested contexts past
/// `most_canvas_video_and_nested_context_layers`, in paint order, get no layers.
pub(super) fn place_list(
    inputs: &LayerStackInputs<'_>,
    spaces: RasterSpacesForPlacing,
    geometries: &[RasterSpaceGeometryForPlacing],
    nesting_of_live_effects: &NestingOfLiveEffects<'_>,
    most_canvas_video_and_nested_context_layers: Option<usize>,
) -> (ListPlacement, WhatPlacingCarriesIntoPlan) {
    let tree = inputs.tree;
    // Placing decides for the filter that the tree holds and for each filter that an animation can give the effect.
    let filters_at_some_sample = FiltersOfEffects::of(tree, None, true);
    let filters_and_clips = FiltersAndClipsOfList {
        tree,
        filters: &filters_at_some_sample,
        effect_clips: inputs.list.effect_clip_plan(tree),
    };
    let placing = ListBeingPlaced::new(inputs, spaces, geometries, nesting_of_live_effects, filters_and_clips);
    let (runs, mut animations_without_layers) = placing.place_run_groups();
    let (placed_media, media_without_layers) = placing.place_media(&runs, most_canvas_video_and_nested_context_layers);
    let mut why_composited_regardless_of_layer_content =
        placing.effects_composited_regardless_of_layer_content(&runs, &placed_media, &mut animations_without_layers);
    let (backdrop_read_reach_by_effect_index, backdrop_readers_in_paint_order, reads_root_group_by_effect_index) =
        placing.note_backdrop_readers(&runs, &placed_media, &mut why_composited_regardless_of_layer_content);
    let reach_of_animated_content = placing.reach_of_animated_content(
        &runs,
        &backdrop_read_reach_by_effect_index,
        &backdrop_readers_in_paint_order,
    );
    let (placed_effects, innermost_placed_effect_at_or_around_by_effect_index) = placing.place_effects(
        &runs,
        &why_composited_regardless_of_layer_content,
        &backdrop_read_reach_by_effect_index,
        &reads_root_group_by_effect_index,
    );
    let (record_stretches, tiles_hold_content_moving_within_space_by_space_index) = placing.place_record_stretches(
        &runs,
        &placed_media,
        &placed_effects,
        &innermost_placed_effect_at_or_around_by_effect_index,
    );
    let placement = ListPlacement {
        run_groups: runs.groups,
        record_stretches,
        placed_media,
        media_without_layers,
        animations_without_layers,
        placed_effects,
        backdrop_readers_in_paint_order,
        why_compositor_cannot_composite_by_effect_index: placing.why_compositor_cannot_composite_by_effect_index,
    };
    (
        placement,
        WhatPlacingCarriesIntoPlan {
            swept_reach_in_parent_space_by_space_index: runs.swept_reach_in_parent_space_by_space_index,
            tiles_hold_content_moving_within_space_by_space_index,
            reach_of_animated_content,
        },
    )
}

fn is_animated_space(space: &RasterSpace) -> bool {
    matches!(space.anchor_kind, RasterSpaceAnchorKind::AnimatedTransform { .. })
}

// What placing a list reads: its inputs, and what is worked out of them alone before anything is placed.
struct ListBeingPlaced<'a> {
    tree: &'a VisualContextTree,
    list: &'a DisplayListStorage,
    run_groups: Arc<RunGroups>,
    tables: PlacementTables,
    geometries: &'a [RasterSpaceGeometryForPlacing<'a>],
    nesting_of_live_effects: &'a NestingOfLiveEffects<'a>,
    filters_and_clips: FiltersAndClipsOfList<'a>,
    some_space_is_animated: bool,
    why_compositor_cannot_composite_by_effect_index: Vec<Option<WhyCompositorCannotCompositeEffect>>,
    why_compositor_cannot_composite_effect_or_effect_around_by_effect_index:
        std::cell::OnceCell<Vec<Option<WhyCompositorCannotCompositeEffect>>>,
    backdrop_reader_by_effect_index: Vec<Option<BackdropReader>>,
    first_run_index_by_effect_index: Vec<usize>,
    effects_in_paint_order_with_outer_before_inner: Vec<EffectNodeIndex>,
    runs_reaching_outside: RunsReachingOutsideTheirContext,
    /// Per effect node, whether it is or holds the effect of a run sorted by depth, and of a record that blends with what
    /// is below it.
    effect_holds_run_sorted_by_depth_by_effect_index: Vec<bool>,
    effect_holds_records_blending_with_what_is_below_them_by_effect_index: Vec<bool>,
    /// Empty where no effect holds content of several spaces.
    effect_holds_content_of_several_spaces_by_effect_index: Vec<bool>,
}

// What placing the run groups of a list works out, which the phases after it read.
struct RunGroupsPlaced {
    groups: Vec<PlacedRunGroup>,
    reach_of_run_by_run_index: Vec<IntRect>,
    run_moves_within_space_by_run_index: Vec<bool>,
    swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>>,
    reach_by_effect_index_once_worked_out: std::cell::OnceCell<Vec<IntRect>>,
    /// Empty where no effect holds content of several spaces.
    node_by_effect_holding_content_of_several_spaces: Vec<Option<NodeOfEffectHoldingContentOfSeveralSpaces>>,
}

// Marks in each of `marks_by_effect_index` every effect node that holds a node marked there, in one walk of the tree.
pub(super) fn mark_effects_around_marked_effects<const MARK_KIND_COUNT: usize>(
    tree: &VisualContextTree,
    marks_by_effect_index: &mut [Vec<bool>; MARK_KIND_COUNT],
) {
    let mut live_effects_parents_first = Vec::with_capacity(tree.effect_nodes.len());
    tree.visit_effect_nodes_parents_first(|index| live_effects_parents_first.push(index));
    for &index in live_effects_parents_first.iter().rev() {
        let parent = tree.effect_nodes[index].parent;
        if parent.is_none() {
            continue;
        }
        for marked_by_effect_index in marks_by_effect_index.iter_mut() {
            if marked_by_effect_index[index] {
                marked_by_effect_index[parent.0 as usize] = true;
            }
        }
    }
}

// Marks the effect of each run that `marks_run` marks.
pub(super) fn effects_of_marked_runs(
    list: &DisplayListStorage,
    tree: &VisualContextTree,
    marks_run: impl Fn(usize) -> bool,
) -> Vec<bool> {
    let mut marked_by_effect_index = vec![false; tree.effect_nodes.len()];
    for (run_index, run) in list.runs().enumerate() {
        if !run.context.effect.is_none() && marks_run(run_index) {
            marked_by_effect_index[run.context.effect.0 as usize] = true;
        }
    }
    marked_by_effect_index
}

impl<'a> ListBeingPlaced<'a> {
    fn new(
        inputs: &LayerStackInputs<'a>,
        spaces: RasterSpacesForPlacing,
        geometries: &'a [RasterSpaceGeometryForPlacing<'a>],
        nesting_of_live_effects: &'a NestingOfLiveEffects<'a>,
        filters_and_clips: FiltersAndClipsOfList<'a>,
    ) -> Self {
        let (tree, list) = (inputs.tree, inputs.list);
        let mut tables = PlacementTables::new(tree, spaces, geometries);
        let some_space_is_animated = tables.spaces().iter().any(is_animated_space);
        if some_space_is_animated {
            tables.note_animated_spaces_holding_every_run_of_effects(tree, list);
        }
        let keyframe_filters = KeyframeFiltersOfEffects::of(tree);
        // A space whose anchor the compositor animates rasters at a scale of its own, so how far a filter reads in the
        // pixels of tiles is told by the deepest space of the filter. Where a transform the compositor animates within
        // that space scales the filter, it is not known.
        let why_compositor_cannot_composite_by_effect_index: Vec<Option<WhyCompositorCannotCompositeEffect>> = tree
            .effect_nodes
            .iter()
            .enumerate()
            .map(|(index, effect_node)| {
                let effect = EffectNodeIndex(index as u32);
                if keyframe_filters.filter_may_move_what_it_filters(tree, effect) {
                    return Some(WhyCompositorCannotCompositeEffect::FilterMovesWhatItFilters);
                }
                if !filter_may_spread_at_some_sample(tree, effect) {
                    return None;
                }
                let deepest_space = tables.deepest_space_of(effect_node.spatial);
                let read_reach_in_device_pixels = (!tables
                    .animation_samples_move_spatial_within_space(effect_node.spatial, deepest_space))
                .then(|| {
                    keyframe_filters.filter_read_reach_in_device_pixels(
                        tree,
                        effect,
                        &geometries[deepest_space.0]
                            .raster
                            .world
                            .draw_matrix(effect_node.spatial),
                    )
                })
                .flatten();
                read_reach_in_device_pixels
                    .is_none()
                    .then_some(WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed)
            })
            .collect();
        let mut first_run_index_by_effect_index = vec![usize::MAX; tree.effect_nodes.len()];
        let mut effects_in_paint_order_with_outer_before_inner = Vec::new();
        for run_index in 0..list.run_count() {
            let mut effect = list.run(run_index).context.effect;
            let mut newly_reached_effects_inner_to_outer = Vec::new();
            while !effect.is_none() && first_run_index_by_effect_index[effect.0 as usize] == usize::MAX {
                first_run_index_by_effect_index[effect.0 as usize] = run_index;
                newly_reached_effects_inner_to_outer.push(effect);
                effect = tree.effect_nodes[effect.0 as usize].parent;
            }
            effects_in_paint_order_with_outer_before_inner
                .extend(newly_reached_effects_inner_to_outer.into_iter().rev());
        }
        let run_groups = list.run_groups(tree);
        let mut runs_holding_records_blending_with_what_is_below_them = vec![false; list.run_count()];
        for record in &list.summary().destination_blending_records {
            runs_holding_records_blending_with_what_is_below_them[record.run_index as usize] = true;
        }
        let mut marks = [
            effects_of_marked_runs(list, tree, |run_index| run_groups.run_is_sorted_by_depth(run_index)),
            effects_of_marked_runs(list, tree, |run_index| {
                runs_holding_records_blending_with_what_is_below_them[run_index]
            }),
        ];
        mark_effects_around_marked_effects(tree, &mut marks);
        let [
            effect_holds_run_sorted_by_depth_by_effect_index,
            effect_holds_records_blending_with_what_is_below_them_by_effect_index,
        ] = marks;
        let mut placing = Self {
            tree,
            list,
            run_groups,
            tables,
            geometries,
            nesting_of_live_effects,
            filters_and_clips,
            some_space_is_animated,
            why_compositor_cannot_composite_by_effect_index,
            why_compositor_cannot_composite_effect_or_effect_around_by_effect_index: std::cell::OnceCell::new(),
            backdrop_reader_by_effect_index: backdrop_reader_by_reading_effect_index(tree),
            first_run_index_by_effect_index,
            effects_in_paint_order_with_outer_before_inner,
            runs_reaching_outside: RunsReachingOutsideTheirContext::new(list),
            effect_holds_run_sorted_by_depth_by_effect_index,
            effect_holds_records_blending_with_what_is_below_them_by_effect_index,
            effect_holds_content_of_several_spaces_by_effect_index: Vec::new(),
        };
        placing.note_effects_holding_content_of_several_spaces();
        placing
    }

    // The walk up from an effect stops at the root isolation effect, which holds no reason.
    fn why_compositor_cannot_composite_effect_or_effects_around(
        &self,
        effect: EffectNodeIndex,
    ) -> Option<WhyCompositorCannotCompositeEffect> {
        let tree = self.tree;
        self.why_compositor_cannot_composite_effect_or_effect_around_by_effect_index
            .get_or_init(|| {
                let mut why_by_effect_index: Vec<Option<WhyCompositorCannotCompositeEffect>> =
                    vec![None; tree.effect_nodes.len()];
                tree.visit_effect_nodes_parents_first(|index| {
                    if tree.root_isolation_effect == Some(EffectNodeIndex(index as u32)) {
                        return;
                    }
                    let parent = tree.effect_nodes[index].parent;
                    why_by_effect_index[index] = self.why_compositor_cannot_composite_by_effect_index[index]
                        .or_else(|| why_by_effect_index.get(parent.0 as usize).copied().flatten());
                });
                why_by_effect_index
            })
            .get(effect.0 as usize)
            .copied()
            .flatten()
    }

    fn run_group_of_effect(&self, effect: EffectNodeIndex) -> RunGroupIndex {
        self.run_groups
            .group_of_run(self.first_run_index_by_effect_index[effect.0 as usize])
    }

    fn space_of_run(&self, runs: &RunGroupsPlaced, run_index: usize) -> RasterSpaceIndex {
        runs.groups[self.run_groups.group_of_run(run_index).0].raster_space_index
    }

    // The space whose raster coordinates `reach_of_effect` is in.
    fn space_of_effect(&self, runs: &RunGroupsPlaced, effect: EffectNodeIndex) -> RasterSpaceIndex {
        match Self::node_of_effect_holding_content_of_several_spaces(runs, effect) {
            Some(node) => node.space,
            None => runs.groups[self.run_group_of_effect(effect).0].raster_space_index,
        }
    }

    fn reach_of_effect(&self, runs: &RunGroupsPlaced, effect: EffectNodeIndex) -> IntRect {
        if let Some(node) = Self::node_of_effect_holding_content_of_several_spaces(runs, effect) {
            return node.reach;
        }
        let (tree, list) = (self.tree, self.list);
        runs.reach_by_effect_index_once_worked_out.get_or_init(|| {
            let mut reach_by_effect_index = vec![IntRect::default(); tree.effect_nodes.len()];
            for (run_index, &reach_of_run) in runs.reach_of_run_by_run_index.iter().enumerate() {
                let mut effect = list.run(run_index).context.effect;
                while !effect.is_none() {
                    if self.run_group_of_effect(effect) == self.run_groups.group_of_run(run_index) {
                        let reach_of_effect = &mut reach_by_effect_index[effect.0 as usize];
                        *reach_of_effect = reach_of_effect.united(reach_of_run);
                    }
                    effect = tree.effect_nodes[effect.0 as usize].parent;
                }
            }
            reach_by_effect_index
        })[effect.0 as usize]
    }

    fn place_record_stretches(
        &self,
        runs: &RunGroupsPlaced,
        placed_media: &[PlacedMedia],
        placed_effects: &[PlacedEffect],
        innermost_placed_effect_at_or_around_by_effect_index: &[Option<PlacedEffectIndex>],
    ) -> (Vec<PlacedRecordStretch>, Vec<bool>) {
        let list = self.list;
        let innermost_placed_effect_of_run = |run_index: usize| {
            innermost_placed_effect_at_or_around_by_effect_index
                .get(list.run(run_index).context.effect.0 as usize)
                .copied()
                .flatten()
        };

        let mut record_stretches: Vec<PlacedRecordStretch> = Vec::with_capacity(runs.groups.len());
        let mut remaining_placed_media = placed_media.iter().enumerate().peekable();
        let mut tiles_hold_content_moving_within_space_by_space_index = vec![false; self.tables.spaces().len()];
        for run_index in 0..list.run_count() {
            let run_group_index = self.run_groups.group_of_run(run_index);
            let innermost_placed_effect = innermost_placed_effect_of_run(run_index);
            if let Some((placed_media_index, media)) =
                remaining_placed_media.next_if(|(_, media)| media.run_index.0 as usize == run_index)
            {
                record_stretches.push(PlacedRecordStretch {
                    record_span: media.record_span,
                    run_group_index,
                    reach: media.reach,
                    placed_media_index: Some(PlacedMediaIndex(placed_media_index)),
                    placed_effect_index: innermost_placed_effect,
                });
                continue;
            }
            if runs.run_moves_within_space_by_run_index[run_index] {
                tiles_hold_content_moving_within_space_by_space_index[self.space_of_run(runs, run_index).0] = true;
            }
            let run_span = list.span_of_run(run_index);
            let run_draws_nothing = list.run(run_index).ink_bounds.is_empty();
            // The reach of an effect holding content of several spaces is in the space of its node.
            let reach_of_run_in_stretch = match innermost_placed_effect {
                _ if run_draws_nothing => IntRect::default(),
                Some(placed_effect_index)
                    if placed_effects[placed_effect_index.0]
                        .space_of_node_holding_content_of_several_spaces
                        .is_none() =>
                {
                    placed_effects[placed_effect_index.0].reach
                }
                _ => runs.reach_of_run_by_run_index[run_index],
            };
            match record_stretches.last_mut() {
                Some(last)
                    if last.run_group_index == run_group_index
                        && last.placed_effect_index == innermost_placed_effect
                        && last.placed_media_index.is_none() =>
                {
                    last.record_span.end = run_span.end;
                    last.reach = last.reach.united(reach_of_run_in_stretch);
                }
                _ => record_stretches.push(PlacedRecordStretch {
                    record_span: run_span,
                    run_group_index,
                    reach: reach_of_run_in_stretch,
                    placed_media_index: None,
                    placed_effect_index: innermost_placed_effect,
                }),
            }
        }
        (record_stretches, tiles_hold_content_moving_within_space_by_space_index)
    }
}
