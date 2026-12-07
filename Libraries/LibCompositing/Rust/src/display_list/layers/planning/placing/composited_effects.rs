/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the effects that the compositor composites regardless of layer content.

use super::*;

/// How many effects whose opacity or filter the compositor animates get layers of their own, first in paint order.
pub const MAXIMUM_ANIMATED_NODES_WITH_LAYERS: usize = 32;

/// Whether a backdrop filter reads nothing past each pixel, or only through blurs that mirror at the edge of what they
/// read, so that what it reads past the edge of the frame does not show.
fn backdrop_filter_reads_nothing_past_mirrored_edge(filter: &[u8]) -> bool {
    let probe = FloatRect::new(0.0, 0.0, 1.0, 1.0);
    let reads_past_each_pixel =
        libgfx_rust::filter::Filter::serialized_changed_output_bounds(filter, probe) != Some(probe);
    !reads_past_each_pixel || libgfx_rust::filter::Filter::serialized_has_mirroring_blur(filter)
}

impl ListBeingPlaced<'_> {
    pub(super) fn animated_effects_with_layers(
        &self,
        scene: &Scene,
        without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> Vec<bool> {
        let mut animated_effect = vec![false; self.tree.effect_nodes.len()];
        let mut count = 0;
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if !self.tree.effect_opacity_or_filter_is_animated(effect)
                || Some(effect) == self.tree.root_isolation_effect
            {
                continue;
            }
            if let Some(why) = self.why_animated_effect_cannot_have_layer(effect, scene).or_else(|| {
                (count == MAXIMUM_ANIMATED_NODES_WITH_LAYERS)
                    .then_some(WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor)
            }) {
                without_layers.push((AnimatedNode::Effect(effect), why));
            } else {
                animated_effect[effect.0 as usize] = true;
                count += 1;
            }
        }
        animated_effect
    }

    // Tile selection needs the read region in the final raster coordinates, including for readers
    // inside an atomic depth sort. Keep separate occurrences when an effect is re-entered.
    pub(super) fn collect_backdrop_reads(&self, placed: &mut PlacedScene) {
        placed.placement.backdrop_readers_in_paint_order = self
            .effects_in_paint_order_with_outer_before_inner
            .iter()
            .copied()
            .filter(|&effect| self.facts_of(effect).backdrop_reader.is_some())
            .collect();
        if self.tree.visual_animations().is_empty() || placed.placement.backdrop_readers_in_paint_order.is_empty() {
            return;
        }
        let nearest =
            crate::display_list::effect_geometry::nearest_effects_at_or_above_where(self.tree, |effect, _| {
                self.facts_of(effect).backdrop_reader.is_some()
            });
        let nearest_reader = |effect: EffectNodeIndex| {
            nearest
                .get(effect.0 as usize)
                .copied()
                .filter(|effect| !effect.is_none())
        };
        placed
            .reads_by_effect
            .resize_with(self.tree.effect_nodes.len(), Vec::new);
        for (i, run) in self.list.runs().enumerate() {
            let mut reader = nearest_reader(run.context.effect);
            while let Some(effect) = reader {
                let indices = &mut placed.reads_by_effect[effect.0 as usize];
                if let Some(&last) = indices.last()
                    && placed.reads[last].runs.end == i
                {
                    placed.reads[last].runs.end += 1;
                } else {
                    indices.push(placed.reads.len());
                    placed.reads.push(scene_placement::BackdropRead {
                        runs: i..i + 1,
                        effect,
                        space: placed.placement.runs[i].location.raster_space_index,
                        reach: Reach::Nothing,
                    });
                }
                reader = nearest_reader(self.tree.effect_nodes[effect.0 as usize].parent);
            }
        }
        let groups: HashMap<_, _> = placed
            .placement
            .placed_effects
            .iter()
            .map(|group| ((group.first_record, group.effect), group))
            .collect();
        for read in &mut placed.reads {
            let reach = if let Some(group) = groups.get(&(self.list.span_of_run(read.runs.start).begin, read.effect)) {
                read.space = group.location.raster_space_index;
                group.reach
            } else {
                placed.placement.runs[read.runs.clone()]
                    .iter()
                    .fold(IntRect::default(), |reach, run| reach.united(run.reach))
            };
            read.reach = self
                .backdrop_read_reach(
                    read.runs.clone(),
                    read.space,
                    reach,
                    self.facts_of(read.effect).backdrop_reader.unwrap(),
                )
                .0;
        }
    }

    // Checks whether the effect's filter, what it reads, its ancestors or its content prevent giving its opacity or
    // filter animation a layer.
    fn why_animated_effect_cannot_have_layer(
        &self,
        effect: EffectNodeIndex,
        scene: &Scene,
    ) -> Option<WhyAnimationHasNoLayer> {
        let (tree, facts) = (self.tree, self.facts_of(effect));
        if tree.effect_filter_is_animated(effect) && filter_may_spread_at_some_sample(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters);
        }
        if let Some(why) = facts.why_compositor_cannot_composite_it_or_effect_around {
            return Some(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if scene.occurrences[effect.0 as usize] == 0 {
            return Some(WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext);
        }
        // Only the animated effect itself is asked: an effect inside it that reads what is below it reads the content
        // of the animated effect alone, which is a group of its own at every sample.
        if effect_reads_below_it(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt);
        }
        None
    }

    /// Where the effect reads the backdrop it filters or blends with, and whether its backdrop filter reads nothing
    /// past the edge it mirrors.
    pub(super) fn backdrop_read_reach(
        &self,
        runs: std::ops::Range<usize>,
        space: RasterSpaceIndex,
        reach_of_reading_effect: IntRect,
        backdrop_reader: BackdropReader,
    ) -> (Reach<IntRect>, bool) {
        let tree = self.tree;
        let geometry = &self.geometries[space.0];
        match backdrop_reader.effect_with_backdrop_filter {
            Some(effect_with_backdrop_filter) => {
                let effect_node = &tree.effect_nodes[effect_with_backdrop_filter.0 as usize];
                let EffectNodeData::Effects(effects) = &effect_node.data else {
                    unreachable!("a backdrop filter belongs to an effects node");
                };
                let backdrop_filter = effects
                    .backdrop_filter
                    .as_ref()
                    .expect("a reader with a backdrop filter has one");
                // Where a transform the compositor animates moves or scales the backdrop filter within the
                // space, a sample can read anywhere.
                let backdrop_read_reach = if self
                    .tables
                    .animation_samples_move_spatial_within_space(effect_node.spatial, space)
                {
                    Reach::Anywhere
                } else if runs
                    .clone()
                    .any(|i| self.context_moves_within_space(self.list.run(i).context, space))
                {
                    filter_read_reach_in_device_pixels(
                        &backdrop_filter.filter,
                        &geometry.raster.world.draw_matrix(effect_node.spatial),
                    )
                    .map_or(Reach::Anywhere, |read_reach_in_device_pixels| {
                        // The backdrop filter can draw past what the runs of the group draw.
                        let moving_reach = geometry
                            .part_of_extent_reached_by(self.reach_of_runs_within_clips_fixed_in_space(space, runs));
                        Reach::Within(moving_reach.inflated_edges(
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                        ))
                    })
                } else {
                    backdrop_filter_read_reach(tree, &geometry.raster, effect_with_backdrop_filter)
                };
                (
                    backdrop_read_reach,
                    backdrop_filter_reads_nothing_past_mirrored_edge(&backdrop_filter.filter),
                )
            }
            None => (Reach::Within(reach_of_reading_effect), true),
        }
    }
}
