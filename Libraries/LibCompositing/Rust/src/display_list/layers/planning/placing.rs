/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Place paint-order scopes from their children outward. An effect can wrap layers in other raster
//! spaces. An effect replayed in tiles and a depth-sorted context each own one atomic record span.
//! Reaches are measured in the owning item's raster coordinates and include scroll and animation motion.

use super::LayerStackInputs;
use super::list_placement::{
    AnimatedNode, ListPlacement, PlacedMedia, PlacedMediaIndex, PlacedRun, WhyAnimationHasNoLayer,
    WhyEffectIsComposited, WhyMediaHasNoLayer,
};
use super::raster_spaces_for_placing::{RasterSpaceGeometryForPlacing, RasterSpacesForPlacing};
use crate::display_list::animated_transform_spaces::{
    SweepsOfTransformAnimations, effect_reads_below_it, spatial_nodes_under_transform_animations,
};
use crate::display_list::commands::{
    CanvasId, ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::effect_geometry::{
    FiltersOfEffects, KeyframeFiltersOfEffects, backdrop_filter_read_reach, filter_may_spread_at_some_sample,
    filter_read_reach_in_device_pixels,
};
use crate::display_list::layers::{
    AnimatedContentReach, CompositingNode, LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS,
    LayeredPlan, MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD, WhyCompositorCannotCompositeEffect,
    WhyListIsOneLayer, rect_at_raster_scale,
};
use crate::display_list::placement::{
    ANTIALIASING_MARGIN_IN_DEVICE_PIXELS, CompositeClip, DepthSorting, FiltersAndClipsOfList, RasterSpace,
    RasterSpaceAnchorKind, RasterSpaceIndex, ValuesFoldedDownSpatialChains, antialiased_reach_in_device_pixels,
    compositor_scroll_record_of,
};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{DisplayListStorage, RunIndexInList};
use crate::display_list::summary::LiveContent;

use crate::fast_hash::FastMap;
use crate::host::FfiVisualAnimationTargetKind;
use crate::visual_context::queries::{BackdropReader, NestingOfLiveEffects, backdrop_reader_by_reading_effect_index};
use crate::visual_context::{EffectNodeData, SpatialNodeTransforms, VisualContextTree};
use libgfx_rust::{FloatRect, IntRect};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

mod animated_content;
mod animated_spaces;
mod composited_effects;
mod media;
mod placement_tables;
mod scene;
mod scene_placement;

pub use composited_effects::MAXIMUM_ANIMATED_NODES_WITH_LAYERS;

use crate::display_list::layers::LayerPlacement;
use placement_tables::{PlacementTables, lowest_common_ancestor_space};
use scene::{Scene, SceneItem};
use scene_placement::PlacedScene;

// A plan past these gives the list one layer, which bounds the compositor's work for a hostile page.
pub(super) const MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN: usize = 1 << 16;
const MAXIMUM_RUN_SPAN_COUNT_OF_PAINTED_LAYER: usize = 1 << 20;

fn plan_holds_too_many_nodes_or_spans(plan: &LayeredPlan) -> bool {
    plan.groups.len() > MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN
        || plan.groups.iter().map(|g| g.0.len()).sum::<usize>() > MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN
        || plan.groups.iter().flat_map(|group| &group.0).any(
            |node| matches!(node, CompositingNode::Painted(layer) if layer.runs.len() > MAXIMUM_RUN_SPAN_COUNT_OF_PAINTED_LAYER),
        )
}

/// Choose raster spaces and pack the list. A reader moving with an animated transform can use that space
/// only if its tiles replay the reader with its backdrop.
pub(super) fn place_list(
    inputs: &LayerStackInputs<'_>,
    spaces: RasterSpacesForPlacing,
    geometries: &[RasterSpaceGeometryForPlacing],
    nesting_of_live_effects: &NestingOfLiveEffects<'_>,
) -> (ListPlacement, Result<LayeredPlan, WhyListIsOneLayer>) {
    let tree = inputs.tree;
    // Placing decides for the filter that the tree holds and for each filter that an animation can give the effect.
    let filters_at_some_sample = FiltersOfEffects::of(tree, None, true);
    let filters_and_clips = FiltersAndClipsOfList {
        tree,
        filters: &filters_at_some_sample,
    };
    let placing = ListBeingPlaced::new(inputs, spaces, geometries, nesting_of_live_effects, filters_and_clips);
    let scene = match Scene::new(&placing) {
        Ok(scene) => scene,
        Err(why) => return (ListPlacement::default(), Err(why)),
    };
    let (placed, groups) = placing.place_scene(&scene);
    let groups = match groups {
        Ok(groups) => groups,
        Err(why) => return (placed.placement, Err(why)),
    };
    let plan = LayeredPlan {
        groups,
        reach_of_animated_content: placing.reach_of_animated_content(&placed),
        swept_reach_in_parent_space_by_space_index: placed.swept,
        tiles_hold_content_moving_within_space_by_space_index: placed.moving_tiles,
    };
    if plan_holds_too_many_nodes_or_spans(&plan) {
        return (placed.placement, Err(WhyListIsOneLayer::PlanHoldsTooManyNodesOrSpans));
    }
    (placed.placement, Ok(plan))
}

fn is_animated_space(space: &RasterSpace) -> bool {
    matches!(space.anchor_kind, RasterSpaceAnchorKind::AnimatedTransform { .. })
}

// Properties of an effect node worked out before placement begins.
#[derive(Clone, Copy)]
struct EffectFacts {
    why_compositor_cannot_composite: Option<WhyCompositorCannotCompositeEffect>,
    /// The root isolation effect has no reason, and no reason passes through it to the effects inside it.
    why_compositor_cannot_composite_it_or_effect_around: Option<WhyCompositorCannotCompositeEffect>,
    backdrop_reader: Option<BackdropReader>,
}

// What placing a list reads: its inputs, and what is worked out of them alone before anything is placed.
struct ListBeingPlaced<'a> {
    tree: &'a VisualContextTree,
    list: &'a DisplayListStorage,
    depth_sorting: Arc<DepthSorting>,
    tables: PlacementTables,
    geometries: &'a [RasterSpaceGeometryForPlacing<'a>],
    nesting_of_live_effects: &'a NestingOfLiveEffects<'a>,
    filters_and_clips: FiltersAndClipsOfList<'a>,
    sweeps_of_transform_animations: SweepsOfTransformAnimations,
    some_space_is_animated: bool,
    effect_facts: Vec<EffectFacts>,
    filter_inputs: Option<(Vec<EffectNodeIndex>, FiltersOfEffects)>,
    effects_in_paint_order_with_outer_before_inner: Vec<EffectNodeIndex>,
    scrollbar_nodes_by_run: FastMap<usize, SpatialNodeIndex>,
    still_canvases: &'a [CanvasId],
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

// Lists effects that hold at least one run in paint order, with outer effects before inner ones.
fn effect_facts_and_effects_in_paint_order(
    tree: &VisualContextTree,
    list: &DisplayListStorage,
    tables: &PlacementTables,
    geometries: &[RasterSpaceGeometryForPlacing],
) -> (Vec<EffectFacts>, Vec<EffectNodeIndex>) {
    let keyframe_filters = KeyframeFiltersOfEffects::of(tree);
    let mut effect_facts: Vec<EffectFacts> = backdrop_reader_by_reading_effect_index(tree)
        .into_iter()
        .enumerate()
        .map(|(index, backdrop_reader)| EffectFacts {
            why_compositor_cannot_composite: why_compositor_cannot_composite_effect(
                tree,
                tables,
                geometries,
                &keyframe_filters,
                EffectNodeIndex(index as u32),
            ),
            why_compositor_cannot_composite_it_or_effect_around: None,
            backdrop_reader,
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
    let mut seen = vec![false; tree.effect_nodes.len()];
    let mut newly_reached_effects_inner_to_outer = Vec::new();
    for &innermost in &list.summary().effects_of_runs {
        for effect in tree.effect_chain_from(innermost) {
            if std::mem::replace(&mut seen[effect.0 as usize], true) {
                break;
            }
            newly_reached_effects_inner_to_outer.push(effect);
        }
        effects_in_paint_order_with_outer_before_inner.extend(newly_reached_effects_inner_to_outer.drain(..).rev());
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
        let tables = PlacementTables::new(tree, spaces, geometries);
        let some_space_is_animated = tables.spaces().iter().any(is_animated_space);
        let depth_sorting = list.depth_sorting(tree);
        let (effect_facts, effects_in_paint_order_with_outer_before_inner) =
            effect_facts_and_effects_in_paint_order(tree, list, &tables, geometries);
        let eligible_filter = |effect: EffectNodeIndex| {
            effect_facts[effect.0 as usize]
                .why_compositor_cannot_composite_it_or_effect_around
                .is_none()
                && filters_and_clips.filters.nearest_spreading_effect_at_or_above(effect) == effect
        };
        let filter_inputs = effects_in_paint_order_with_outer_before_inner
            .iter()
            .copied()
            .any(eligible_filter)
            .then(|| {
                let enclosing =
                    crate::display_list::effect_geometry::nearest_effects_at_or_above_where(tree, |effect, _| {
                        eligible_filter(effect)
                    });
                let inside = FiltersOfEffects::of(tree, Some(&enclosing), true);
                (enclosing, inside)
            });
        Self {
            tree,
            list,
            depth_sorting,
            tables,
            geometries,
            nesting_of_live_effects,
            filters_and_clips,
            sweeps_of_transform_animations: SweepsOfTransformAnimations::of(tree),
            some_space_is_animated,
            effect_facts,
            filter_inputs,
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
            still_canvases: inputs.still_canvases,
        }
    }

    fn context_moves_within_space(&self, context: ContextRef, space: RasterSpaceIndex) -> bool {
        self.tables
            .context_moves_within_space(self.tree, context, space, EffectNodeIndex::NONE)
    }

    /// Content that moves within a space can reach only as far as the clips fixed in that space.
    fn reach_within_fixed_clips(&self, space: RasterSpaceIndex, context: ContextRef) -> Reach<IntRect> {
        let geometry = &self.geometries[space.0];
        let clip = self.filters_and_clips.clip_bounding_filter_spread(context);
        let bounds = geometry
            .fixed_clip_bounds
            .borrow_mut()
            .for_clip(self.tree, clip, |clip| {
                let spatial = self.tree.clip_nodes[clip.0 as usize].spatial;
                if self.tables.spatial_moves_within_space(spatial, space) {
                    return None;
                }
                // The raster leaves clips from outside this space to the compositor.
                geometry.raster.rastered_affine_own_clip_bounds(self.tree, clip)
            });
        antialiased_reach_in_device_pixels(bounds)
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
        let reach_within_clips_fixed_in_space = self.reach_within_fixed_clips(space, context);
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
    // because of its spatial node, its clip chain, or the scroll node whose bar it draws.
    fn composite_clips_of_run_in(
        &self,
        run_index: usize,
        context: ContextRef,
        space: RasterSpaceIndex,
    ) -> Option<Arc<[CompositeClip]>> {
        if self.scrollbar_nodes_by_run.get(&run_index).is_some_and(|scroll_node| {
            let spaces = self.tables.spaces();
            crate::display_list::placement::space_and_ancestors_below_viewport(spaces, space)
                .any(|ancestor| spaces[ancestor.0].anchor == *scroll_node)
        }) {
            return None;
        }
        self.tables
            .composite_clips_in(self.tree, self.geometries, context, space)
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
}
