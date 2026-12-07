/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Places the parts of a display list among the raster spaces of a tree. `place_list` runs the steps in order.
//!
//! Terminology used across placement (alongside the layer-stack terms in `layers`):
//!
//! - **Run / run group**: A run is a contiguous sequence of records sharing one visual context. A run group is a
//!   range of runs kept together by an outermost group effect or a depth-sorted 3D sorting context; the entire group
//!   is placed in a single raster space.
//! - **Reach**: The bounding rect in a space's raster coordinates where content can appear across all compositor
//!   scroll offsets and animation samples.
//! - **Moves within its space**: Content whose position in its space changes when something other than the space's
//!   anchor moves (a deeper space the content could not enter, an unpromoted scroller, or an animation). Its tiles
//!   must be re-rastered as that state changes.
//! - **Composite clip**: A clip omitted when rastering tiles in a space and applied by the compositor instead.
//! - **Media / placed media**: Live content—a canvas, video, nested context, caret or scrollbar. Placed media gets
//!   its own layer.
//! - **Root group**: The isolated group of `tree.root_isolation_effect`, or the whole frame if there is none. Content
//!   composites into the root group when no enclosing effect between it and the root pushes a replay layer.
//! - **Backdrop reader**: An effect node that reads pixels painted below its layer: either a non-normal blend mode,
//!   or a backdrop filter (attributed to the outermost backdrop-masking node of its box when masked).
//! - **Effect holding content of several spaces**: A group effect whose runs land in multiple raster spaces. The
//!   compositor applies it around the layers of those spaces, so it does not merge its runs into one run
//!   group (see `effects_holding_several_spaces`).
//! - **Composited effect**: An effect applied by the compositor around its content's layers; all other effects are
//!   baked into tiles.
//! - **Placed effect**: Either an unconditionally composited effect, or a backdrop reader whose placement depends on earlier
//!   siblings in its enclosing group.
//! - **Record stretch**: A contiguous span of records from one run group sharing the same enclosing placed effects,
//!   or the single-record run of a placed media item.

use super::LayerStackInputs;
use super::list_placement::{
    AnimatedNode, ListPlacement, PlacedEffect, PlacedEffectIndex, PlacedMedia, PlacedMediaIndex, PlacedRecordStretch,
    PlacedRunGroup, WhyAnimationHasNoLayer, WhyEffectIsComposited, WhyMediaHasNoLayer,
};
use super::raster_spaces_for_placing::{RasterSpaceGeometryForPlacing, RasterSpacesForPlacing};
use crate::display_list::animated_transform_spaces::{
    SweepsOfTransformAnimations, effect_reads_below_it, spatial_nodes_under_transform_animations,
};
use crate::display_list::commands::{
    ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::effect_geometry::{
    FiltersOfEffects, KeyframeFiltersOfEffects, backdrop_filter_read_reach, filter_may_spread_at_some_sample,
    filter_read_reach_in_device_pixels,
};
use crate::display_list::layers::wire::MAXIMUM_ANIMATED_CONTENT_REACH_COUNT_OF_RECEIVED_STACK;
use crate::display_list::layers::{
    AnimatedContentReach, LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS,
    MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD, WhyCompositorCannotCompositeEffect, rect_at_raster_scale,
};
use crate::display_list::placement::{
    ANTIALIASING_MARGIN_IN_DEVICE_PIXELS, CompositeClip, FiltersAndClipsOfList, RasterSpace, RasterSpaceAnchorKind,
    RasterSpaceIndex, RunGroupIndex, RunGroups, ValuesFoldedDownSpatialChains, compositor_scroll_record_of,
};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{DisplayListStorage, RunIndexInList};
use crate::display_list::summary::{IndexedRecord, LiveContent};

use crate::host::FfiVisualAnimationTargetKind;
use crate::visual_context::queries::{BackdropReader, NestingOfLiveEffects, backdrop_reader_by_reading_effect_index};
use crate::visual_context::{EffectNodeData, SpatialNodeTransforms, VisualContextTree};
use libgfx_rust::{FloatRect, IntRect};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

mod animated_content;
mod composited_effects;
mod effects_holding_several_spaces;
mod media;
mod placement_tables;
mod run_groups;

pub use composited_effects::MAXIMUM_ANIMATED_NODES_WITH_LAYERS;

use composited_effects::BackdropReads;

use effects_holding_several_spaces::NodeOfEffectHoldingContentOfSeveralSpaces;
use placement_tables::{
    PlacementTables, SpacesOfRuns, composite_clips_as_a_node_keeps_them, lowest_common_ancestor_space,
    spaces_of_runs_by_effect_index,
};

/// What placing a list works out per raster space and per animation that a plan carries beside where the parts of the
/// list are placed, as `LayerStack` holds it.
pub(super) struct WhatPlacingCarriesIntoPlan {
    pub(super) swept_reach_in_parent_space_by_space_index: Vec<Option<IntRect>>,
    pub(super) tiles_hold_content_moving_within_space_by_space_index: Vec<bool>,
    pub(super) reach_of_animated_content: Option<Vec<AnimatedContentReach>>,
}

/// Choose raster spaces and pack the list. A reader moving with an animated transform can use that space
/// only if its tiles replay the reader with its backdrop.
pub(super) fn place_list(
    inputs: &LayerStackInputs<'_>,
    spaces: RasterSpacesForPlacing,
    geometries: &[RasterSpaceGeometryForPlacing],
    nesting_of_live_effects: &NestingOfLiveEffects<'_>,
    obstacles: &super::LayeringObstacles,
) -> (ListPlacement, Result<super::LayeredPlan, super::WhyListIsOneLayer>) {
    let tree = inputs.tree;
    // Placing decides for the filter that the tree holds and for each filter that an animation can give the effect.
    let filters_at_some_sample = FiltersOfEffects::of(tree, None, true);
    let filters_and_clips = FiltersAndClipsOfList {
        tree,
        filters: &filters_at_some_sample,
    };
    let placing = ListBeingPlaced::new(inputs, spaces, geometries, nesting_of_live_effects, filters_and_clips)
        .with_effects_holding_content_of_several_spaces();
    // The tiles of a space whose anchor the compositor animates draw the effects inside it that read what is below
    // them, which is only known to hold once the effects around them are placed. A space where it does not hold gets
    // no content, and the list is placed again without it.
    let mut animated_spaces_holding_readers_their_tiles_cannot_draw = Vec::new();
    loop {
        let (runs, mut animations_without_layers) =
            placing.place_run_groups(&animated_spaces_holding_readers_their_tiles_cannot_draw);
        let (media, media_without_layers) = placing.place_media(&runs);
        let backdrop_reads = placing.backdrop_reads(&runs);
        let placed = PlacedBeforeEffects {
            runs,
            media,
            backdrop_reads,
        };
        let why_composited_regardless_of_layer_content =
            placing.effects_composited_regardless_of_layer_content(&placed, &mut animations_without_layers);
        let moving_readers = placing.readers_moving_with_animated_spaces(&placed);
        let reach_of_animated_content = placing.reach_of_animated_content(&placed);
        let (placed_effects, innermost_placed_effect_at_or_around_by_effect_index) =
            placing.place_effects(&placed, &why_composited_regardless_of_layer_content);
        let (record_stretches, tiles_hold_content_moving_within_space_by_space_index) = placing.place_record_stretches(
            &placed,
            &placed_effects,
            &innermost_placed_effect_at_or_around_by_effect_index,
        );
        let placement = ListPlacement {
            run_groups: placed.runs.groups,
            record_stretches,
            placed_media: placed.media,
            media_without_layers,
            animations_without_layers,
            placed_effects,
            backdrop_readers_in_paint_order: placed
                .backdrop_reads
                .in_paint_order
                .iter()
                .map(|read| read.effect)
                .collect(),
            why_compositor_cannot_composite_by_effect_index: placing
                .effect_facts
                .iter()
                .map(|facts| facts.why_compositor_cannot_composite)
                .collect(),
        };
        let carried = WhatPlacingCarriesIntoPlan {
            swept_reach_in_parent_space_by_space_index: placed.runs.swept_reach_in_parent_space_by_space_index,
            tiles_hold_content_moving_within_space_by_space_index,
            reach_of_animated_content,
        };
        let plan = super::assemble_plan(
            inputs,
            &placement,
            carried,
            placing.tables.spaces(),
            obstacles,
            &|space, rect| placing.sweep_animated_rect(space, rect),
        );
        if let Ok(plan) = &plan
            && !moving_readers.is_empty()
        {
            let composited: std::collections::HashSet<_> = plan
                .groups
                .iter()
                .flat_map(|group| &group.0)
                .filter_map(|node| match node {
                    crate::display_list::layers::CompositingNode::EffectGroup { effect, .. } => Some(*effect),
                    _ => None,
                })
                .collect();
            let count_before = animated_spaces_holding_readers_their_tiles_cannot_draw.len();
            for (space, reader, can_replay) in moving_readers {
                if (!can_replay || composited.contains(&reader))
                    && !animated_spaces_holding_readers_their_tiles_cannot_draw.contains(&space)
                {
                    animated_spaces_holding_readers_their_tiles_cannot_draw.push(space);
                }
            }
            if animated_spaces_holding_readers_their_tiles_cannot_draw.len() != count_before {
                continue;
            }
        }
        return (placement, plan);
    }
}

fn is_animated_space(space: &RasterSpace) -> bool {
    matches!(space.anchor_kind, RasterSpaceAnchorKind::AnimatedTransform { .. })
}

// Properties of an effect node worked out before placement begins.
#[derive(Clone, Copy)]
struct EffectFacts {
    /// `usize::MAX` for an effect that holds no run.
    first_run_index: usize,
    why_compositor_cannot_composite: Option<WhyCompositorCannotCompositeEffect>,
    /// The root isolation effect has no reason, and no reason passes through it to the effects inside it.
    why_compositor_cannot_composite_it_or_effect_around: Option<WhyCompositorCannotCompositeEffect>,
    backdrop_reader: Option<BackdropReader>,
    holds_run_sorted_by_depth: bool,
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
    sweeps_of_transform_animations: SweepsOfTransformAnimations,
    some_space_is_animated: bool,
    effect_facts: Vec<EffectFacts>,
    effects_in_paint_order_with_outer_before_inner: Vec<EffectNodeIndex>,
    scrollbar_nodes_by_run: HashMap<usize, SpatialNodeIndex>,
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
    reach_within_clips_fixed_in_space_once_worked_out_by_group_index: Vec<std::cell::OnceCell<IntRect>>,
    /// Empty where no effect holds content of several spaces.
    node_by_effect_holding_content_of_several_spaces: Vec<Option<NodeOfEffectHoldingContentOfSeveralSpaces>>,
}

// An animated-transform space rasters at its own scale, so a filter's read reach in tile pixels depends on the
// filter's deepest space. If another animated transform inside that space can scale the filter, the reach is unknown.
fn why_compositor_cannot_composite_effect(
    tree: &VisualContextTree,
    tables: &PlacementTables,
    geometries: &[RasterSpaceGeometryForPlacing],
    keyframe_filters: &KeyframeFiltersOfEffects,
    effect: EffectNodeIndex,
) -> Option<WhyCompositorCannotCompositeEffect> {
    if keyframe_filters.filter_may_move_what_it_filters(tree, effect) {
        return Some(WhyCompositorCannotCompositeEffect::FilterMovesWhatItFilters);
    }
    if !filter_may_spread_at_some_sample(tree, effect) {
        return None;
    }
    let spatial = tree.effect_nodes[effect.0 as usize].spatial;
    let deepest_space = tables.deepest_space_of(spatial);
    let read_reach_in_device_pixels = (!tables.animation_samples_move_spatial_within_space(spatial, deepest_space))
        .then(|| {
            let effect_to_device = geometries[deepest_space.0].raster.world.draw_matrix(spatial);
            keyframe_filters.filter_read_reach_in_device_pixels(tree, effect, &effect_to_device)
        })
        .flatten();
    read_reach_in_device_pixels
        .is_none()
        .then_some(WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed)
}

struct PlacedBeforeEffects {
    runs: RunGroupsPlaced,
    media: Vec<PlacedMedia>,
    backdrop_reads: BackdropReads,
}

// Lists effects that hold at least one run in paint order, with outer effects before inner ones.
fn effect_facts_and_effects_in_paint_order(
    tree: &VisualContextTree,
    list: &DisplayListStorage,
    tables: &PlacementTables,
    geometries: &[RasterSpaceGeometryForPlacing],
    run_groups: &RunGroups,
) -> (Vec<EffectFacts>, Vec<EffectNodeIndex>) {
    let keyframe_filters = KeyframeFiltersOfEffects::of(tree);
    let mut effect_facts: Vec<EffectFacts> = backdrop_reader_by_reading_effect_index(tree)
        .into_iter()
        .enumerate()
        .map(|(index, backdrop_reader)| EffectFacts {
            first_run_index: usize::MAX,
            why_compositor_cannot_composite: why_compositor_cannot_composite_effect(
                tree,
                tables,
                geometries,
                &keyframe_filters,
                EffectNodeIndex(index as u32),
            ),
            why_compositor_cannot_composite_it_or_effect_around: None,
            backdrop_reader,
            holds_run_sorted_by_depth: false,
        })
        .collect();
    tree.visit_effect_nodes_parents_first(|index| {
        if tree.root_isolation_effect == Some(EffectNodeIndex(index as u32)) {
            return;
        }
        let why_of_effect_around = effect_facts
            .get(tree.effect_nodes[index].parent.0 as usize)
            .and_then(|facts| facts.why_compositor_cannot_composite_it_or_effect_around);
        let facts = &mut effect_facts[index];
        facts.why_compositor_cannot_composite_it_or_effect_around =
            facts.why_compositor_cannot_composite.or(why_of_effect_around);
    });
    let mut effects_in_paint_order_with_outer_before_inner = Vec::new();
    for (run_index, run) in list.runs().enumerate() {
        let mut newly_reached_effects_inner_to_outer = Vec::new();
        for effect in tree.effect_chain_from(run.context.effect) {
            let facts = &mut effect_facts[effect.0 as usize];
            if facts.first_run_index != usize::MAX {
                break;
            }
            facts.first_run_index = run_index;
            newly_reached_effects_inner_to_outer.push(effect);
        }
        effects_in_paint_order_with_outer_before_inner.extend(newly_reached_effects_inner_to_outer.into_iter().rev());
        if run_groups.run_is_sorted_by_depth(run_index) {
            for effect in tree.effect_chain_from(run.context.effect) {
                if std::mem::replace(&mut effect_facts[effect.0 as usize].holds_run_sorted_by_depth, true) {
                    break;
                }
            }
        }
    }
    (effect_facts, effects_in_paint_order_with_outer_before_inner)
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
        let run_groups = list.run_groups(tree);
        let (effect_facts, effects_in_paint_order_with_outer_before_inner) =
            effect_facts_and_effects_in_paint_order(tree, list, &tables, geometries, &run_groups);
        Self {
            tree,
            list,
            run_groups,
            tables,
            geometries,
            nesting_of_live_effects,
            filters_and_clips,
            sweeps_of_transform_animations: SweepsOfTransformAnimations::of(tree),
            some_space_is_animated,
            effect_facts,
            effects_in_paint_order_with_outer_before_inner,
            scrollbar_nodes_by_run: list
                .summary()
                .live_content_records
                .iter()
                .filter_map(|entry| {
                    let LiveContent::ScrollBar { scroll_node, .. } = entry.content else {
                        return None;
                    };
                    // Only a top-level scrollbar occupies a run of its own.
                    let (header, _) = list.record_at(entry.record.position);
                    (header.command_type == crate::display_list::commands::DisplayListCommandType::PaintScrollBar)
                        .then_some((entry.record.run_index as usize, scroll_node))
                })
                .collect(),
            effect_holds_content_of_several_spaces_by_effect_index: Vec::new(),
        }
    }

    fn context_moves_within_space(&self, context: ContextRef, space: RasterSpaceIndex) -> bool {
        self.tables.context_moves_within_space(
            self.tree,
            context,
            space,
            &self.effect_holds_content_of_several_spaces_by_effect_index,
        )
    }

    /// Where content of `context` drawn within `drawn_within` can show in the raster coordinates of `space`. Content
    /// that moves within the space can show wherever the transform animations that move it take it, or where
    /// something else moves it or a filter spreads it, wherever the clips fixed in the space let it show.
    fn reach_of_content_in_space(
        &self,
        space: RasterSpaceIndex,
        drawn_within: FloatRect,
        context: ContextRef,
        moves_within_space: bool,
    ) -> Reach<IntRect> {
        let geometry = &self.geometries[space.0];
        if !moves_within_space {
            return geometry
                .raster
                .reach_of_content(&self.filters_and_clips, drawn_within, context);
        }
        let reach_within_clips_fixed_in_space =
            geometry.reach_of_content_within_clips_fixed_in_space(&self.filters_and_clips, context);
        let a_filter_spreads_content = !self
            .filters_and_clips
            .filters
            .nearest_spreading_effect_at_or_above(context.effect)
            .is_none();
        if a_filter_spreads_content {
            return reach_within_clips_fixed_in_space;
        }
        let Some(swept_reach) = self.swept_reach_in_space(space, context.spatial, drawn_within) else {
            return reach_within_clips_fixed_in_space;
        };
        let part_swept = reach_within_clips_fixed_in_space.part_of(swept_reach);
        if part_swept.is_empty() {
            Reach::Nothing
        } else {
            Reach::Within(part_swept)
        }
    }

    /// Where content within `content_rect` of `node` can show in the raster coordinates of `space` wherever the
    /// transform animations that move it within the space take it, with what antialiasing draws around it. None
    /// where something other than transform animations moves it within the space, or they take it without bound.
    fn swept_reach_in_space(
        &self,
        space: RasterSpaceIndex,
        node: SpatialNodeIndex,
        content_rect: FloatRect,
    ) -> Option<IntRect> {
        let (node_fixed_in_space, swept_bounds) = self.sweeps_of_transform_animations.swept_bounds_at_nearest_node(
            self.tree,
            node,
            content_rect,
            |node| !self.tables.spatial_moves_within_space(node, space),
        )?;
        let draw_matrix = self.geometries[space.0].raster.world.draw_matrix(node_fixed_in_space);
        let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
        Some(
            swept_bounds
                .mapped_through(draw_matrix)?
                .enclosing_int_rect_within_extent_limit()
                .inflated_edges(margin, margin, margin, margin),
        )
    }

    // The composite clips left when rastering the run in `space`, or `None` if `space` cannot raster the run
    // (including when `space` is a refused animated space).
    fn composite_clips_of_run_in(
        &self,
        run_index: usize,
        space: RasterSpaceIndex,
        animated_space_is_refused: &[bool],
        effect_holds_content_of_several_spaces: &[bool],
    ) -> Option<Rc<[CompositeClip]>> {
        if animated_space_is_refused[space.0]
            || self.scrollbar_nodes_by_run.get(&run_index).is_some_and(|scroll_node| {
                let spaces = self.tables.spaces();
                crate::display_list::placement::space_and_ancestors_below_viewport(spaces, space)
                    .any(|ancestor| spaces[ancestor.0].anchor == *scroll_node)
            })
        {
            return None;
        }
        let context = self.list.run(run_index).context;
        self.tables
            .composite_clips_in(self.tree, context, space, effect_holds_content_of_several_spaces)
    }

    fn deepest_space_of_run(
        &self,
        run_index: usize,
        animated_space_is_refused: &[bool],
        effect_holds_content_of_several_spaces: &[bool],
    ) -> RasterSpaceIndex {
        let mut space = self.tables.deepest_space_of(self.list.run(run_index).context.spatial);
        while space != RasterSpaceIndex::VIEWPORT
            && self
                .composite_clips_of_run_in(
                    run_index,
                    space,
                    animated_space_is_refused,
                    effect_holds_content_of_several_spaces,
                )
                .is_none()
        {
            space = self.tables.spaces()[space.0].parent_index;
        }
        space
    }

    fn facts_of(&self, effect: EffectNodeIndex) -> &EffectFacts {
        &self.effect_facts[effect.0 as usize]
    }

    fn why_compositor_cannot_composite_effect_or_effects_around(
        &self,
        effect: EffectNodeIndex,
    ) -> Option<WhyCompositorCannotCompositeEffect> {
        self.effect_facts
            .get(effect.0 as usize)
            .and_then(|facts| facts.why_compositor_cannot_composite_it_or_effect_around)
    }

    fn run_group_of_effect(&self, effect: EffectNodeIndex) -> RunGroupIndex {
        self.run_groups.group_of_run(self.facts_of(effect).first_run_index)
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
                for effect in tree.effect_chain_from(list.run(run_index).context.effect) {
                    if self.run_group_of_effect(effect) == self.run_groups.group_of_run(run_index) {
                        let reach_of_effect = &mut reach_by_effect_index[effect.0 as usize];
                        *reach_of_effect = reach_of_effect.united(reach_of_run);
                    }
                }
            }
            reach_by_effect_index
        })[effect.0 as usize]
    }

    fn place_record_stretches(
        &self,
        placed: &PlacedBeforeEffects,
        placed_effects: &[PlacedEffect],
        innermost_placed_effect_at_or_around_by_effect_index: &[Option<PlacedEffectIndex>],
    ) -> (Vec<PlacedRecordStretch>, Vec<bool>) {
        let list = self.list;
        let (runs, placed_media) = (&placed.runs, &placed.media);
        let innermost_placed_effect_of_run = |run_index: usize| {
            innermost_placed_effect_at_or_around_by_effect_index
                .get(list.run(run_index).context.effect.0 as usize)
                .copied()
                .flatten()
        };

        let packing_groups = placed_effects
            .iter()
            .any(|effect| effect.why_composited_regardless_of_layer_content.is_some())
            .then(|| {
                let mut composited = vec![false; self.tree.effect_nodes.len()];
                for placed in placed_effects {
                    composited[placed.effect.0 as usize] = placed.why_composited_regardless_of_layer_content.is_some();
                }
                RunGroups::new_leaving_runs_of_effects_ungrouped(self.tree, list.runs(), &composited)
            });
        let packing_groups = packing_groups.as_ref().unwrap_or(&self.run_groups);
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
            // A spreading filter may pull source pixels from outside its output clip. Preserve the whole
            // effect's reach in that case, since run bounds already include that clip.
            let reach_of_run_in_stretch = match innermost_placed_effect {
                _ if run_draws_nothing => IntRect::default(),
                Some(index)
                    if placed_effects[index.0]
                        .space_of_node_holding_content_of_several_spaces
                        .is_none()
                        && !self
                            .filters_and_clips
                            .filters
                            .nearest_spreading_effect_at_or_above(placed_effects[index.0].effect)
                            .is_none() =>
                {
                    placed_effects[index.0].reach
                }
                _ => runs.reach_of_run_by_run_index[run_index],
            };
            match record_stretches.last_mut() {
                Some(last)
                    if packing_groups.group_of_run(run_index - 1) == packing_groups.group_of_run(run_index)
                        && last.run_group_index == run_group_index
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
