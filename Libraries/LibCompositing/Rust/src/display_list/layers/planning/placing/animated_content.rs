/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds where the content that each animation of a tree changes can show.

use super::*;

fn spatial_nodes_of_clip_chain(
    tree: &VisualContextTree,
    clip: ClipNodeIndex,
) -> impl Iterator<Item = SpatialNodeIndex> + '_ {
    tree.clip_chain_from(clip)
        .map(|clip| tree.clip_nodes[clip.0 as usize].spatial)
}

type ReachByAnimationAndSpace = BTreeMap<(u32, RasterSpaceIndex), IntRect>;

/// The most reaches of animated content a plan holds, one per animation and space. A plan holds none past it, and
/// the compositor then makes a frame for every animation.
const MAXIMUM_ANIMATED_CONTENT_REACH_COUNT_OF_PLAN: usize = 1 << 14;

// Appends transform animations on `node` or its ancestors to `animations`, jumping from each animated ancestor to the
// next via `nearest_animated_node_at_or_above`. Returns false if `node`'s parent chain is out of bounds or cyclic.
fn add_transform_animations_at_or_above(
    tree: &VisualContextTree,
    transform_animations_by_spatial_index: &[Vec<u32>],
    nearest_animated_node_at_or_above: &mut ValuesFoldedDownSpatialChains<Option<SpatialNodeIndex>>,
    node: SpatialNodeIndex,
    animations: &mut Vec<u32>,
) -> bool {
    let animated_node_or_none = |node: SpatialNodeIndex| {
        transform_animations_by_spatial_index
            .get(node.0 as usize)
            .is_some_and(|animations_of_node| !animations_of_node.is_empty())
            .then_some(node)
    };
    let mut node_on_chain = node;
    loop {
        let Some(nearest_animated_node) = nearest_animated_node_at_or_above.value_of(
            tree,
            node_on_chain,
            animated_node_or_none(VISUAL_VIEWPORT_NODE_INDEX),
            |node, nearest_animated_node_above| animated_node_or_none(node).or(nearest_animated_node_above),
        ) else {
            return false;
        };
        let Some(animated_node) = nearest_animated_node else {
            return true;
        };
        animations.extend_from_slice(&transform_animations_by_spatial_index[animated_node.0 as usize]);
        if animated_node == VISUAL_VIEWPORT_NODE_INDEX {
            return true;
        }
        node_on_chain = tree.spatial_nodes[animated_node.0 as usize].parent;
    }
}

impl ListBeingPlaced<'_> {
    /// Per visual animation and raster space, the region where pixels affected by that animation can appear (sorted by
    /// animation and space), or `None` if a spatial chain is invalid or the entry count exceeds the plan limit.
    pub(super) fn reach_of_animated_content(&self, placed: &PlacedScene) -> Option<Vec<AnimatedContentReach>> {
        if self.tree.visual_animations().is_empty() {
            return Some(Vec::new());
        }
        let (reach_by_animation_and_space, first_run_index_by_animation_index) =
            self.reach_and_first_run_of_what_each_animation_changes(placed)?;
        let widened_reach_by_animation_and_space = self.reaches_widened_by_backdrop_readers_painted_after(
            placed,
            reach_by_animation_and_space,
            &first_run_index_by_animation_index,
        );
        if widened_reach_by_animation_and_space.len() > MAXIMUM_ANIMATED_CONTENT_REACH_COUNT_OF_PLAN {
            return None;
        }
        Some(
            widened_reach_by_animation_and_space
                .into_iter()
                .filter(|(_, reach)| !reach.is_empty())
                .map(|((animation_index, raster_space_index), reach)| AnimatedContentReach {
                    animation_index,
                    raster_space_index,
                    reach,
                })
                .collect(),
        )
    }

    // Computes the direct reach of runs affected by each animation (per animation and space) and the earliest run
    // index each animation affects, or `None` if a spatial chain is invalid.
    //
    // A run is affected by opacity and filter animations on its enclosing effects, and by transform animations at or
    // above any spatial node used to draw, clip or composite it (its own spatial node, its clip chain and its enclosing
    // effects). Background-color animations cover the viewport. A run in an effect in which nothing ever shows
    // is not affected by any.
    fn reach_and_first_run_of_what_each_animation_changes(
        &self,
        placed: &PlacedScene,
    ) -> Option<(ReachByAnimationAndSpace, Vec<usize>)> {
        let (tree, list) = (self.tree, self.list);
        let animations = tree.visual_animations();
        let viewport_extent = self.geometries[RasterSpaceIndex::VIEWPORT.0].extent;
        let mut reach_by_animation_and_space = ReachByAnimationAndSpace::new();
        let mut first_run_index_by_animation_index = vec![usize::MAX; animations.len()];
        let mut opacity_and_filter_animations_by_effect_index: Vec<Vec<u32>> =
            vec![Vec::new(); tree.effect_nodes.len()];
        let mut transform_animations_by_spatial_index: Vec<Vec<u32>> = vec![Vec::new(); tree.spatial_nodes.len()];
        for (animation_index, animation) in animations.iter().enumerate() {
            let animation_index = animation_index as u32;
            let animations_by_target_index = match animation.target_kind {
                FfiVisualAnimationTargetKind::Opacity | FfiVisualAnimationTargetKind::Filter => {
                    &mut opacity_and_filter_animations_by_effect_index
                }
                FfiVisualAnimationTargetKind::Transform => &mut transform_animations_by_spatial_index,
                FfiVisualAnimationTargetKind::BackgroundColor => {
                    reach_by_animation_and_space.insert((animation_index, RasterSpaceIndex::VIEWPORT), viewport_extent);
                    continue;
                }
            };
            for &node_index in &animation.node_indices {
                if let Some(animations_of_target) = animations_by_target_index.get_mut(node_index as usize) {
                    animations_of_target.push(animation_index);
                }
            }
        }
        let some_transform_is_animated = transform_animations_by_spatial_index
            .iter()
            .any(|animations_of_node| !animations_of_node.is_empty());
        let mut nearest_transform_animated_node_at_or_above = ValuesFoldedDownSpatialChains::new();

        let mut animations_of_run: Vec<u32> = Vec::new();
        let mut spatial_nodes_of_run: Vec<SpatialNodeIndex> = Vec::new();
        for run_index in 0..list.run_count() {
            let context = list.run(run_index).context;
            if tree.nothing_ever_shows_in_effect(context.effect) {
                continue;
            }
            animations_of_run.clear();
            spatial_nodes_of_run.clear();
            spatial_nodes_of_run.push(context.spatial);
            spatial_nodes_of_run.extend(spatial_nodes_of_clip_chain(tree, context.clip));
            for effect in tree.effect_chain_from(context.effect) {
                let effect_node = &tree.effect_nodes[effect.0 as usize];
                animations_of_run.extend_from_slice(&opacity_and_filter_animations_by_effect_index[effect.0 as usize]);
                spatial_nodes_of_run.push(effect_node.spatial);
            }
            if some_transform_is_animated {
                spatial_nodes_of_run.sort_unstable();
                spatial_nodes_of_run.dedup();
                for &node in &spatial_nodes_of_run {
                    if !add_transform_animations_at_or_above(
                        tree,
                        &transform_animations_by_spatial_index,
                        &mut nearest_transform_animated_node_at_or_above,
                        node,
                        &mut animations_of_run,
                    ) {
                        return None;
                    }
                }
            }
            if animations_of_run.is_empty() {
                continue;
            }
            let Some((raster_space_index, reach)) = self.where_content_of_run_can_show(placed, run_index) else {
                continue;
            };
            animations_of_run.sort_unstable();
            animations_of_run.dedup();
            for &animation_index in &animations_of_run {
                let united_reach = reach_by_animation_and_space
                    .entry((animation_index, raster_space_index))
                    .or_default();
                *united_reach = united_reach.united(reach);
                let first_run_index = &mut first_run_index_by_animation_index[animation_index as usize];
                *first_run_index = (*first_run_index).min(run_index);
            }
        }
        Some((reach_by_animation_and_space, first_run_index_by_animation_index))
    }

    // A backdrop reader painted after an animated run can sample changed pixels and spread them by its filter read
    // radius, so each animation's reach is inflated by the summed read radii of all backdrop readers painted after its
    // first run (or expanded to the full viewport if any such reader has an unbounded read radius).
    fn reaches_widened_by_backdrop_readers_painted_after(
        &self,
        placed: &PlacedScene,
        reach_by_animation_and_space: ReachByAnimationAndSpace,
        first_run_index_by_animation_index: &[usize],
    ) -> ReachByAnimationAndSpace {
        // Suffix sum of per-pixel read radii across backdrop readers in paint order (`None` if any reader in the
        // suffix has an unknown radius).
        let reads = &placed.reads;
        let mut summed_read_spread_of_backdrop_readers_from: Vec<Option<i32>> = vec![Some(0); reads.len() + 1];
        for (position, read) in reads.iter().enumerate().rev() {
            summed_read_spread_of_backdrop_readers_from[position] = summed_read_spread_of_backdrop_readers_from
                [position + 1]
                .zip(self.how_far_backdrop_reader_reads_past_each_pixel(read.space, read.effect))
                .map(|(spread_of_later_readers, spread)| spread_of_later_readers.saturating_add(spread))
                .filter(|&summed_spread| {
                    summed_spread <= LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS
                });
        }
        let viewport_extent = self.geometries[RasterSpaceIndex::VIEWPORT.0].extent;
        let mut widened_reach_by_animation_and_space = ReachByAnimationAndSpace::new();
        for ((animation_index, raster_space_index), reach) in reach_by_animation_and_space {
            let first_run_index = first_run_index_by_animation_index[animation_index as usize];
            let position_of_first_reader_painted_after =
                reads.partition_point(|read| read.runs.start <= first_run_index);
            let (raster_space_index, reach) =
                match summed_read_spread_of_backdrop_readers_from[position_of_first_reader_painted_after] {
                    Some(0) => (raster_space_index, reach),
                    Some(spread) => (
                        raster_space_index,
                        rect_at_raster_scale(reach.inflated_edges(spread, spread, spread, spread), 1),
                    ),
                    None => (RasterSpaceIndex::VIEWPORT, viewport_extent),
                };
            let united_reach = widened_reach_by_animation_and_space
                .entry((animation_index, raster_space_index))
                .or_default();
            *united_reach = united_reach.united(reach);
        }
        widened_reach_by_animation_and_space
    }

    /// Where content of a run can show, in the raster coordinates of a space, or none where it draws nothing: where the
    /// run reaches within its clips, and where the backdrop filters around it read, or
    /// for a run of a space whose anchor the compositor animates, wherever the animation takes the space's content,
    /// which holds what the effects around the run that only blend draw. Where that is not known, it is the whole
    /// viewport.
    fn where_content_of_run_can_show(
        &self,
        placed: &PlacedScene,
        run_index: usize,
    ) -> Option<(RasterSpaceIndex, IntRect)> {
        let runs = &placed.placement.runs;
        let spaces = self.tables.spaces();
        let anywhere_in_viewport = Some((
            RasterSpaceIndex::VIEWPORT,
            self.geometries[RasterSpaceIndex::VIEWPORT.0].extent,
        ));
        let space = runs[run_index].location.raster_space_index;
        let space_is_animated = is_animated_space(&spaces[space.0]);
        let mut reach = runs[run_index].reach;
        for effect in self.tree.effect_chain_from(self.list.run(run_index).context.effect) {
            let Some(indices) = placed.reads_by_effect.get(effect.0 as usize) else {
                continue;
            };
            let position = indices.partition_point(|&i| placed.reads[i].runs.end <= run_index);
            let Some(read) = indices.get(position).map(|&i| &placed.reads[i]) else {
                continue;
            };
            let reads_only_pixels_it_draws = matches!(
                self.facts_of(effect).backdrop_reader,
                Some(BackdropReader {
                    effect_with_backdrop_filter: None
                })
            );
            match read.reach {
                Reach::Nothing => {}
                Reach::Within(_) if reads_only_pixels_it_draws && read.space != space => {}
                Reach::Within(read_reach) if read.space == space => {
                    if !space_is_animated {
                        reach = reach.united(read_reach);
                    } else if !reads_only_pixels_it_draws {
                        return anywhere_in_viewport;
                    }
                }
                _ => return anywhere_in_viewport,
            }
        }
        if reach.is_empty() {
            return None;
        }
        if spaces[space.0].is_of_a_plane() {
            let (mut space, mut reach) = (space, reach);
            while spaces[space.0].is_of_a_plane() {
                let Some(projected) = self.project_plane_rect(&spaces[space.0], reach) else {
                    return anywhere_in_viewport;
                };
                (space, reach) = (spaces[space.0].parent_index, projected);
            }
            return Some((space, reach));
        }
        if !space_is_animated {
            return Some((space, reach));
        }
        match placed.swept[space.0] {
            Some(swept_reach) => Some((spaces[space.0].parent_index, swept_reach)),
            None => anywhere_in_viewport,
        }
    }

    // How far a backdrop reader reads past each pixel it draws, in device pixels, or none where that is not known. One
    // that only blends reads the pixel it draws.
    fn how_far_backdrop_reader_reads_past_each_pixel(
        &self,
        space: RasterSpaceIndex,
        reader: EffectNodeIndex,
    ) -> Option<i32> {
        let Some(BackdropReader {
            effect_with_backdrop_filter: Some(effect_with_backdrop_filter),
        }) = &self.facts_of(reader).backdrop_reader
        else {
            return Some(0);
        };
        let effect_node = &self.tree.effect_nodes[effect_with_backdrop_filter.0 as usize];
        let EffectNodeData::Effects(effects) = &effect_node.data else {
            return None;
        };
        let backdrop_filter = effects.backdrop_filter.as_ref()?;
        if is_animated_space(&self.tables.spaces()[space.0])
            || self
                .tables
                .animation_samples_move_spatial_within_space(effect_node.spatial, space)
        {
            return None;
        }
        filter_read_reach_in_device_pixels(
            &backdrop_filter.filter,
            &self.geometries[space.0].raster.world.draw_matrix(effect_node.spatial),
        )
    }
}
