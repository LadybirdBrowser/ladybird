/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the effects that the compositor composites regardless of layer content.

use super::*;

/// How many effects whose opacity or filter the compositor animates get layers of their own, first in paint order.
pub const MAXIMUM_ANIMATED_NODES_WITH_LAYERS: usize = 32;

/// The region read from below by a backdrop-filter or blending effect.
pub(super) struct BackdropRead {
    pub(super) effect: EffectNodeIndex,
    pub(super) first_run_index: usize,
    /// Enclosing isolated group effect that bounds the backdrop, or `None` when reading from the root group.
    backdrop_root: Option<EffectNodeIndex>,
    /// Read region in the raster coordinates of the effect's run group's space.
    reach: Reach<IntRect>,
    reads_nothing_past_mirrored_edge: bool,
}

pub(super) struct BackdropReads {
    pub(super) in_paint_order: Vec<BackdropRead>,
    position_in_paint_order_by_effect_index: Vec<Option<usize>>,
}

impl BackdropReads {
    fn of_effect(&self, effect: EffectNodeIndex) -> Option<&BackdropRead> {
        self.position_in_paint_order_by_effect_index[effect.0 as usize].map(|position| &self.in_paint_order[position])
    }

    /// Nothing for an effect that reads nothing below it.
    pub(super) fn reach_of(&self, effect: EffectNodeIndex) -> Reach<IntRect> {
        self.of_effect(effect).map_or(Reach::Nothing, |read| read.reach)
    }
}

// Per-effect reason for compositing regardless of layer content, and those effects in the order they were added.
pub(super) struct WhyEffectsAreCompositedRegardlessOfLayerContent {
    why_by_effect_index: Vec<Option<WhyEffectIsComposited>>,
}

impl WhyEffectsAreCompositedRegardlessOfLayerContent {
    // Keeps the first reason if the effect is already marked as composited.
    fn composite(&mut self, effect: EffectNodeIndex, why: WhyEffectIsComposited) {
        self.why_by_effect_index[effect.0 as usize].get_or_insert(why);
    }

    // Composites each effect that pushes a layer at replay, from `innermost` out to the root group.
    fn composite_from(&mut self, tree: &VisualContextTree, innermost: EffectNodeIndex, why: WhyEffectIsComposited) {
        for effect in tree
            .effect_chain_from(innermost)
            .take_while(|&effect| tree.root_isolation_effect != Some(effect))
        {
            if tree.effect_pushes_layer_at_replay(effect) {
                self.composite(effect, why);
            }
        }
    }

    fn composite_around(&mut self, tree: &VisualContextTree, composited: EffectNodeIndex) {
        self.composite_from(
            tree,
            tree.effect_nodes[composited.0 as usize].parent,
            WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites,
        );
    }
}

/// Whether a backdrop filter reads nothing past each pixel, or only through blurs that mirror at the edge of what they
/// read, so that what it reads past the edge of the frame does not show.
fn backdrop_filter_reads_nothing_past_mirrored_edge(filter: &[u8]) -> bool {
    let probe = FloatRect::new(0.0, 0.0, 1.0, 1.0);
    let reads_past_each_pixel =
        libgfx_rust::filter::Filter::serialized_changed_output_bounds(filter, probe) != Some(probe);
    !reads_past_each_pixel || libgfx_rust::filter::Filter::serialized_has_mirroring_blur(filter)
}

impl ListBeingPlaced<'_> {
    /// Decides which effects must be composited regardless of what shares their layer, and why. Steps run in
    /// dependency order because later steps inspect which effects earlier steps marked as composited.
    pub(super) fn effects_composited_regardless_of_layer_content(
        &self,
        placed: &PlacedBeforeEffects,
        animations_without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> WhyEffectsAreCompositedRegardlessOfLayerContent {
        let (tree, list) = (self.tree, self.list);
        let mut why_composited = WhyEffectsAreCompositedRegardlessOfLayerContent {
            why_by_effect_index: vec![None; tree.effect_nodes.len()],
        };
        // Every group effect around one of these holds content of several spaces too, and comes before it.
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if self.effect_holds_content_of_several_spaces(effect) {
                why_composited.composite(effect, WhyEffectIsComposited::ItHoldsContentOfSeveralSpaces);
            }
        }
        for media in &placed.media {
            let effect_of_media = list.run(media.run_index.0 as usize).context.effect;
            why_composited.composite_from(
                tree,
                effect_of_media,
                WhyEffectIsComposited::ItHoldsMedia(media.content),
            );
        }
        self.composite_effects_over_animated_transforms(&placed.runs, &mut why_composited);
        self.composite_animated_effects(&mut why_composited, animations_without_layers);
        for read in &placed.backdrop_reads.in_paint_order {
            if !read.reads_nothing_past_mirrored_edge {
                why_composited.why_by_effect_index[read.effect.0 as usize] =
                    Some(WhyEffectIsComposited::ItsBackdropFilterReadsPastTheEdgeOfTheFrame);
                why_composited.composite_around(tree, read.effect);
            }
        }
        why_composited
    }

    // A layer-pushing effect whose runs all belong to a single animated space is composited around that space's
    // rasters, unless the effect itself moves with the space.
    fn composite_effects_over_animated_transforms(
        &self,
        runs: &RunGroupsPlaced,
        why_composited: &mut WhyEffectsAreCompositedRegardlessOfLayerContent,
    ) {
        if !self.some_space_is_animated {
            return;
        }
        let tree = self.tree;
        let mut space_holds_placed_content_by_space_index = vec![false; self.tables.spaces().len()];
        for run_group in &runs.groups {
            space_holds_placed_content_by_space_index[run_group.raster_space_index.0] = true;
        }
        for (index, effect_node) in tree.effect_nodes.iter().enumerate() {
            let effect = EffectNodeIndex(index as u32);
            let Some(space) = self.tables.animated_space_holding_every_run_of_effect(effect) else {
                continue;
            };
            let applies_over_animated_transform = runs.swept_reach_in_parent_space_by_space_index[space.0].is_some()
                && !self.tables.moves_with(effect_node.spatial, space)
                && space_holds_placed_content_by_space_index[space.0];
            if applies_over_animated_transform && tree.effect_pushes_layer_at_replay(effect) {
                why_composited.composite(
                    effect,
                    WhyEffectIsComposited::ItAppliesOverATransformTheCompositorAnimates,
                );
                why_composited.composite_around(tree, effect);
            }
        }
    }

    // An effect whose opacity or filter the compositor animates gets layers of its own, unless a reason keeps it in
    // the tiles of the layers around it.
    fn composite_animated_effects(
        &self,
        why_composited: &mut WhyEffectsAreCompositedRegardlessOfLayerContent,
        animations_without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) {
        let tree = self.tree;
        let mut animated_effects_with_layers_count = 0;
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if !tree.effect_opacity_or_filter_is_animated(effect)
                || tree.root_isolation_effect == Some(effect)
                || !matches!(tree.effect_nodes[effect.0 as usize].data, EffectNodeData::Effects(_))
            {
                continue;
            }
            let why_no_layer = self.why_animated_effect_cannot_have_layer(effect).or_else(|| {
                (animated_effects_with_layers_count == MAXIMUM_ANIMATED_NODES_WITH_LAYERS)
                    .then_some(WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor)
            });
            if let Some(why_no_layer) = why_no_layer {
                animations_without_layers.push((AnimatedNode::Effect(effect), why_no_layer));
                continue;
            }
            animated_effects_with_layers_count += 1;
            why_composited.composite(effect, WhyEffectIsComposited::TheCompositorAnimatesIt);
            why_composited.composite_around(tree, effect);
        }
    }

    // Checks whether the effect's filter, what it reads, its ancestors or its content prevent giving its opacity or
    // filter animation a layer.
    fn why_animated_effect_cannot_have_layer(&self, effect: EffectNodeIndex) -> Option<WhyAnimationHasNoLayer> {
        let (tree, facts) = (self.tree, self.facts_of(effect));
        if tree.effect_filter_is_animated(effect) && filter_may_spread_at_some_sample(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters);
        }
        if let Some(why) = facts.why_compositor_cannot_composite_it_or_effect_around {
            return Some(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if facts.holds_run_sorted_by_depth {
            return Some(WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext);
        }
        // Only the animated effect itself is asked: an effect inside it that reads what is below it reads the content
        // of the animated effect alone, which is a group of its own at every sample.
        if effect_reads_below_it(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt);
        }
        None
    }

    /// The spaces whose anchors the compositor animates that got content though an effect moving with the anchor reads
    /// what is below it and the tiles of the space do not draw it: the compositor composites it, or it is kept out of
    /// the space.
    pub(super) fn readers_moving_with_animated_spaces(
        &self,
        placed: &PlacedBeforeEffects,
    ) -> Vec<(RasterSpaceIndex, EffectNodeIndex, bool)> {
        if !self.some_space_is_animated {
            return Vec::new();
        }
        placed
            .backdrop_reads
            .in_paint_order
            .iter()
            .filter_map(|read| {
                let space = self
                    .tables
                    .deepest_space_of(self.tree.effect_nodes[read.effect.0 as usize].spatial);
                let can_replay =
                    read.backdrop_root.is_some() && self.space_of_effect(&placed.runs, read.effect) == space;
                placed.runs.swept_reach_in_parent_space_by_space_index[space.0]
                    .is_some()
                    .then_some((space, read.effect, can_replay))
            })
            .collect()
    }

    /// Where the effect reads the backdrop it filters or blends with, and whether its backdrop filter reads nothing
    /// past the edge it mirrors.
    fn backdrop_read_reach(
        &self,
        runs: &RunGroupsPlaced,
        effect: EffectNodeIndex,
        backdrop_reader: BackdropReader,
    ) -> (Reach<IntRect>, bool) {
        let tree = self.tree;
        let run_group_index = self.run_group_of_effect(effect);
        let run_group = &runs.groups[run_group_index.0];
        let geometry = &self.geometries[run_group.raster_space_index.0];
        let reach_of_reading_effect = self.reach_of_effect(runs, effect);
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
                    .animation_samples_move_spatial_within_space(effect_node.spatial, run_group.raster_space_index)
                {
                    Reach::Anywhere
                } else if run_group.moves_within_space {
                    filter_read_reach_in_device_pixels(
                        &backdrop_filter.filter,
                        &geometry.raster.world.draw_matrix(effect_node.spatial),
                    )
                    .map_or(Reach::Anywhere, |read_reach_in_device_pixels| {
                        // The backdrop filter can draw past what the runs of the group draw.
                        let reach_of_run_group_wherever_it_moves =
                            self.reach_of_run_group_within_clips_fixed_in_its_space(runs, run_group_index);
                        Reach::Within(reach_of_run_group_wherever_it_moves.inflated_edges(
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

    /// The effect whose group the effect reads the backdrop within, or None where it reads the root group.
    fn backdrop_root_of_reader(&self, effect: EffectNodeIndex) -> Option<EffectNodeIndex> {
        let tree = self.tree;
        let reading_effect_node = &tree.effect_nodes[effect.0 as usize];
        if reading_effect_node.parent.is_none() {
            return None;
        }
        tree.nearest_layer_at_or_above(reading_effect_node.parent)
            .filter(|root| tree.root_isolation_effect != Some(*root))
    }

    pub(super) fn backdrop_reads(&self, runs: &RunGroupsPlaced) -> BackdropReads {
        let mut reads = BackdropReads {
            in_paint_order: Vec::new(),
            position_in_paint_order_by_effect_index: vec![None; self.tree.effect_nodes.len()],
        };
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            let Some(backdrop_reader) = self.facts_of(effect).backdrop_reader else {
                continue;
            };
            let (reach, reads_nothing_past_mirrored_edge) = self.backdrop_read_reach(runs, effect, backdrop_reader);
            reads.position_in_paint_order_by_effect_index[effect.0 as usize] = Some(reads.in_paint_order.len());
            reads.in_paint_order.push(BackdropRead {
                effect,
                first_run_index: self.facts_of(effect).first_run_index,
                backdrop_root: self.backdrop_root_of_reader(effect),
                reach,
                reads_nothing_past_mirrored_edge,
            });
        }
        reads
    }

    pub(super) fn place_effects(
        &self,
        placed: &PlacedBeforeEffects,
        why_composited_regardless_of_layer_content: &WhyEffectsAreCompositedRegardlessOfLayerContent,
    ) -> (Vec<PlacedEffect>, Vec<Option<PlacedEffectIndex>>) {
        let tree = self.tree;
        // Effects come after the effects around them, so the innermost placed effect at or around each is known by
        // then.
        let mut innermost_placed_effect_at_or_around_by_effect_index: Vec<Option<PlacedEffectIndex>> =
            vec![None; tree.effect_nodes.len()];
        let mut placed_effects: Vec<PlacedEffect> = Vec::new();
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            let parent = tree.effect_nodes[effect.0 as usize].parent;
            let innermost_placed_effect_around = innermost_placed_effect_at_or_around_by_effect_index
                .get(parent.0 as usize)
                .copied()
                .flatten();
            innermost_placed_effect_at_or_around_by_effect_index[effect.0 as usize] = innermost_placed_effect_around;
            let why = why_composited_regardless_of_layer_content.why_by_effect_index[effect.0 as usize];
            // A reader inside an isolation group that stays in tiles is replayed with that whole group.
            let reads_packed_group = placed.backdrop_reads.of_effect(effect).is_some_and(|read| {
                read.backdrop_root.is_none_or(|root| {
                    why_composited_regardless_of_layer_content.why_by_effect_index[root.0 as usize].is_some()
                })
            });
            if why.is_none() && !reads_packed_group {
                continue;
            }
            innermost_placed_effect_at_or_around_by_effect_index[effect.0 as usize] =
                Some(PlacedEffectIndex(placed_effects.len()));
            placed_effects.push(PlacedEffect {
                effect,
                placed_effect_around_index: innermost_placed_effect_around,
                reach: self.reach_of_effect(&placed.runs, effect),
                backdrop_read_reach: placed.backdrop_reads.reach_of(effect),
                why_composited_regardless_of_layer_content: why,
                space_of_node_holding_content_of_several_spaces:
                    Self::node_of_effect_holding_content_of_several_spaces(&placed.runs, effect).map(|node| node.space),
            });
        }
        (placed_effects, innermost_placed_effect_at_or_around_by_effect_index)
    }
}
