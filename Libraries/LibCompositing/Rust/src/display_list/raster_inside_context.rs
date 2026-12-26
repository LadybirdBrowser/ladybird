/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Rasters of what a display list draws inside one visual context alone, such as the drag image of an element. What is
//! drawn inside the context lands in the coordinates of its spatial node, without the transforms, effects and clips
//! that the context is inside.

use crate::display_list::commands::{ContextRef, DisplayListCommandRun, EffectNodeIndex};
use crate::display_list::effect_geometry::{FiltersOfEffects, nearest_effects_at_or_above_where};
use crate::display_list::placement::{FiltersAndClipsOfList, RasterSpaceGeometry, WhatEverySpaceOfTreeShares};
use crate::display_list::reach::Reach;
use crate::display_list::replay::ReplaySelection;
use crate::visual_context::{
    EntriesWorkedOutAsRead, RasterRoot, SpatialNodeTransforms, VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::{FloatMatrix4x4, FloatPoint, FloatRect, translation_matrix};
use libipc_rust::wire::{Decode, Encode};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// The most device pixels that a snapshot has on a side.
pub const MAXIMUM_SNAPSHOT_LENGTH: i32 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct RasterInsideContext {
    pub context: ContextRef,
    /// The raster's pixels per unit of the coordinates of the context's spatial node.
    pub raster_scale: f32,
    /// Where the raster's top left is, in the coordinates of the context's spatial node times the scale.
    pub origin: FloatPoint,
}

impl RasterInsideContext {
    pub fn is_valid_under(&self, tree: &VisualContextTree) -> bool {
        tree.context_is_valid(self.context)
            && self.raster_scale.is_finite()
            && self.raster_scale > 0.0
            && self.origin.x.is_finite()
            && self.origin.y.is_finite()
    }

    pub fn composited_effect(&self) -> Option<EffectNodeIndex> {
        (!self.context.effect.is_none()).then_some(self.context.effect)
    }

    pub fn clips_left_to_composite(&self, tree: &VisualContextTree) -> Vec<bool> {
        tree.clips_at_and_above(self.context.clip)
    }

    /// Replays everything inside the context, in the coordinates of its spatial node. The context's effect and clip
    /// and those around them are left to the compositor, which composites none of them.
    pub fn replay_selection<'a>(&self, clips_left_to_composite: &'a [bool]) -> ReplaySelection<'a> {
        ReplaySelection {
            clips_left_to_composite: Some(clips_left_to_composite),
            composited_effect: self.composited_effect(),
            raster_root: Some(raster_root(self.context, self.raster_scale)),
            composites_nothing_left_out: true,
            ..ReplaySelection::default()
        }
    }

    /// The matrix the raster's canvas starts the replay with.
    pub fn canvas_matrix(&self) -> FloatMatrix4x4 {
        translation_matrix(-self.origin.x, -self.origin.y, 0.0)
    }
}

fn raster_root(context: ContextRef, raster_scale: f32) -> RasterRoot {
    RasterRoot {
        anchor: context.spatial,
        raster_scale,
        room_before_origin: 0.0,
    }
}

/// Where content drawn inside `context` lands in a raster of the context at its own scale under `scroll_offsets`,
/// before the raster moves it to its origin.
pub fn geometry_inside_context<'a>(
    tree: &'a VisualContextTree,
    scroll_offsets: &[FloatPoint],
    context: ContextRef,
) -> RasterSpaceGeometry<'a> {
    let clips_left_out = tree.clips_at_and_above(context.clip);
    let what_every_space_of_tree_shares = WhatEverySpaceOfTreeShares::of_tree_leaving_out(
        tree,
        &clips_left_out,
        &tree.effects_at_and_above(context.effect),
    );
    let scroll_offsets: Arc<[FloatPoint]> = scroll_offsets.into();
    let world = WorldTransformsWorkedOutAsRead::new(
        tree,
        scroll_offsets.clone(),
        Some(FloatMatrix4x4::identity()),
        Some(raster_root(context, 1.0)),
        EntriesWorkedOutAsRead::default(),
    );
    RasterSpaceGeometry::with_world_leaving_clips_to_composite(
        scroll_offsets,
        Rc::new(world),
        &what_every_space_of_tree_shares,
        clips_left_out.into(),
        false,
    )
}

/// The bounds of what `runs` draw inside `context`, through `geometry` from `geometry_inside_context`, spread by the
/// filters inside the context and within the clips inside it. A run whose filtered bounds cannot be mapped into the
/// raster is bounded by where its ink lands.
pub fn bounds_of_runs_inside_context(
    tree: &VisualContextTree,
    runs: &[DisplayListCommandRun],
    context: ContextRef,
    geometry: &RasterSpaceGeometry,
) -> Reach<FloatRect> {
    if !tree.display_list_contexts_are_valid(runs) {
        return Reach::Nothing;
    }
    let composited_effect = context.effect;
    let innermost_composited_effect_by_effect_index =
        nearest_effects_at_or_above_where(tree, |effect, _| effect == composited_effect);
    let filters_inside_context = FiltersOfEffects::of(tree, Some(&innermost_composited_effect_by_effect_index), false);
    let list = FiltersAndClipsOfList {
        tree,
        filters: &filters_inside_context,
    };
    let mut rastered_bounds_of_clips_by_first_and_end_clip = HashMap::new();
    let mut clips_without_rastered_bounds = Vec::new();
    runs.iter()
        .filter(|run| !run.ink_bounds.is_empty())
        .fold(Reach::Nothing, |bounds, run| {
            let ink_bounds = run.ink_bounds.to_float();
            let bounds_of_run = match geometry.bounds_of_content_inside_composited_effect(
                &list,
                &filters_inside_context,
                ink_bounds,
                run.context,
                composited_effect,
                None,
                |first_clip, end_clip| {
                    geometry.rastered_bounds_of_clips_from_up_to(
                        tree,
                        first_clip,
                        end_clip,
                        &mut rastered_bounds_of_clips_by_first_and_end_clip,
                        &mut clips_without_rastered_bounds,
                    )
                },
            ) {
                Reach::Anywhere => geometry
                    .world
                    .bounds_in_root_of_rect_drawn_in(run.context.spatial, ink_bounds)
                    .map_or(Reach::Nothing, Reach::Within),
                bounds_of_run => bounds_of_run,
            };
            bounds.united(bounds_of_run)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::commands::ClipNodeIndex;
    use crate::display_list::test_fixtures::{
        GREEN, ListOfOneChunk, effects, fill, transform, tree_with_document_scroller,
    };
    use crate::visual_context::{ClipNodeData, EffectNodeData, EffectsData, SpatialData};
    use libgfx_rust::{CompositingAndBlendingOperator, IntRect};

    fn blurred() -> EffectNodeData {
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: Some(std::sync::Arc::new(
                libgfx_rust::filter::Filter::blur(4.0, 4.0, None).serialize(),
            )),
            backdrop_filter: None,
        })
    }

    fn context_in_scrolled_scroller() -> (VisualContextTree, ContextRef, Vec<FloatPoint>) {
        let (mut tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(0, 0, 200, 200)]);
        let scroller = contexts[1];
        let clip = tree.append_clip(
            ClipNodeData::rect_clip(FloatRect::new(0.0, 0.0, 0.0, 0.0)),
            ClipNodeIndex::NONE,
            scroller.spatial,
        );
        let blur = tree.append_effect(blurred(), scroller.effect, scroller.spatial, clip);
        let fade = tree.append_effect(
            effects(0.5, CompositingAndBlendingOperator::Normal),
            blur,
            scroller.spatial,
            clip,
        );
        let context = ContextRef {
            spatial: scroller.spatial,
            clip,
            effect: fade,
        };
        let mut scroll_offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        scroll_offsets[scroller.spatial.0 as usize] = FloatPoint { x: 0.0, y: 300.0 };
        (tree, context, scroll_offsets)
    }

    fn bounds_of_fill_drawn_in(
        tree: &VisualContextTree,
        drawn_in: ContextRef,
        inside: ContextRef,
        scroll_offsets: &[FloatPoint],
    ) -> Reach<FloatRect> {
        let list = ListOfOneChunk::default().with(fill(IntRect::new(50, 700, 40, 20), GREEN), drawn_in);
        let runs: Vec<DisplayListCommandRun> = list.storage().runs().copied().collect();
        let geometry = geometry_inside_context(tree, scroll_offsets, inside);
        bounds_of_runs_inside_context(tree, &runs, inside, &geometry)
    }

    #[test]
    fn bounds_inside_a_context_leave_out_the_scrolling_clips_and_filters_around_it() {
        let (tree, context, scroll_offsets) = context_in_scrolled_scroller();
        assert_eq!(
            bounds_of_fill_drawn_in(&tree, context, context, &scroll_offsets),
            Reach::Within(FloatRect::new(50.0, 700.0, 40.0, 20.0))
        );
    }

    #[test]
    fn bounds_inside_a_context_spread_through_the_filters_inside_it() {
        let (mut tree, context, scroll_offsets) = context_in_scrolled_scroller();
        let blurred_inside = tree.append_effect_node_under(context, blurred());
        let unblurred = FloatRect::new(50.0, 700.0, 40.0, 20.0);
        let Reach::Within(bounds) = bounds_of_fill_drawn_in(&tree, blurred_inside, context, &scroll_offsets) else {
            panic!("a blurred fill has bounds");
        };
        assert!(bounds.contains_rect(unblurred) && bounds != unblurred);
    }

    #[test]
    fn bounds_inside_a_context_of_filtered_content_in_a_3d_space_are_where_its_ink_lands() {
        let (mut tree, context, scroll_offsets) = context_in_scrolled_scroller();
        let blurred_inside = tree.append_effect_node_under(context, blurred());
        let mut depth = transform(FloatRect::new(0.0, 0.0, 800.0, 600.0));
        depth.matrix = translation_matrix(0.0, 0.0, 1.0);
        let raised = ContextRef {
            spatial: tree.append_spatial(SpatialData::Transform(depth), context.spatial),
            ..blurred_inside
        };
        assert_eq!(
            bounds_of_fill_drawn_in(&tree, raised, context, &scroll_offsets),
            Reach::Within(FloatRect::new(50.0, 700.0, 40.0, 20.0))
        );
    }

    #[test]
    fn a_replay_inside_a_context_leaves_out_its_clip_and_effect_and_those_around_them() {
        let (tree, context, _) = context_in_scrolled_scroller();
        let inside_context = RasterInsideContext {
            context,
            raster_scale: 2.0,
            origin: FloatPoint { x: 100.0, y: 1400.0 },
        };
        let clips_left_to_composite = inside_context.clips_left_to_composite(&tree);
        let selection = inside_context.replay_selection(&clips_left_to_composite);
        assert_eq!(selection.composited_effect, Some(context.effect));
        assert!(selection.composites_nothing_left_out);
        assert_eq!(&*clips_left_to_composite, &[true][..]);
        assert_eq!(
            selection.raster_root,
            Some(RasterRoot {
                anchor: context.spatial,
                raster_scale: 2.0,
                room_before_origin: 0.0,
            })
        );
    }
}
