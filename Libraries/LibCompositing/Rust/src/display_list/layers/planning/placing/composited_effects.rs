/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the effects that the compositor composites around layers, whatever those layers hold.

use super::*;

/// How many effects whose opacity or filter the compositor animates get layers of their own, first in paint order.
pub const MAXIMUM_ANIMATED_NODES_WITH_LAYERS: usize = 32;

// A backdrop reader that a composited effect painted before it, within its group, would get composited.
struct BackdropReaderAnAnimationMayCut {
    reader: EffectNodeIndex,
    backdrop_root: EffectNodeIndex,
    first_run_index: usize,
    read_tiles: Reach<IntRect>,
}

// Why each effect is composited whatever its layers hold, and the effects that are, in the order they became so.
pub(super) struct WhyEffectsAreCompositedRegardlessOfLayerContent {
    why_by_effect_index: Vec<Option<WhyEffectIsComposited>>,
    composited_effects: Vec<EffectNodeIndex>,
}

impl WhyEffectsAreCompositedRegardlessOfLayerContent {
    fn set(&mut self, effect: EffectNodeIndex, why: WhyEffectIsComposited) {
        let why_composited = &mut self.why_by_effect_index[effect.0 as usize];
        if why_composited.is_none() {
            self.composited_effects.push(effect);
        }
        *why_composited = Some(why);
    }

    fn set_unless_composited(&mut self, effect: EffectNodeIndex, why: WhyEffectIsComposited) {
        if self.why_by_effect_index[effect.0 as usize].is_none() {
            self.set(effect, why);
        }
    }

    fn mark_effects_around_as_composited(
        &mut self,
        tree: &VisualContextTree,
        mut effect_around: EffectNodeIndex,
        why: WhyEffectIsComposited,
    ) {
        while !effect_around.is_none() && tree.root_isolation_effect != Some(effect_around) {
            if tree.effect_pushes_layer_at_replay(effect_around) {
                self.set_unless_composited(effect_around, why);
            }
            effect_around = tree.effect_nodes[effect_around.0 as usize].parent;
        }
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
    pub(super) fn effects_composited_regardless_of_layer_content(
        &self,
        runs: &RunGroupsPlaced,
        placed_media: &[PlacedMedia],
        animations_without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> WhyEffectsAreCompositedRegardlessOfLayerContent {
        let (tree, list) = (self.tree, self.list);
        let spaces = self.tables.spaces();
        let mut why_composited_regardless_of_layer_content = WhyEffectsAreCompositedRegardlessOfLayerContent {
            why_by_effect_index: vec![None; tree.effect_nodes.len()],
            composited_effects: Vec::new(),
        };
        // Every group effect around one of these holds content of several spaces too, and comes before it.
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if self.effect_holds_content_of_several_spaces(effect) {
                why_composited_regardless_of_layer_content
                    .set(effect, WhyEffectIsComposited::ItHoldsContentOfSeveralSpaces);
            }
        }
        for media in placed_media {
            why_composited_regardless_of_layer_content.mark_effects_around_as_composited(
                tree,
                list.run(media.run_index.0 as usize).context.effect,
                WhyEffectIsComposited::ItHoldsMedia(media.content),
            );
        }

        let effect_reads_what_is_below_it = |effect: EffectNodeIndex| {
            self.backdrop_reader_by_effect_index[effect.0 as usize].is_some() || effect_reads_below_it(tree, effect)
        };
        let canvas_or_video_painted_before_can_show_under =
            |first_run_index: usize, raster_space_index: RasterSpaceIndex, reach: IntRect| {
                placed_media.iter().any(|media| {
                    matches!(media.content, LiveContent::Canvas(_) | LiveContent::VideoFrame(_))
                        && (media.run_index.0 as usize) < first_run_index
                        && (self.space_of_run(runs, media.run_index.0 as usize) != raster_space_index
                            || !media.reach.intersected(reach).is_empty())
                })
            };
        let mut animated_nodes_with_layers_count = 0;

        let space_holds_placed_content_by_space_index = std::cell::OnceCell::new();
        let space_holds_placed_content = |space: RasterSpaceIndex| {
            space_holds_placed_content_by_space_index.get_or_init(|| {
                let mut holds_by_space_index = vec![false; spaces.len()];
                for run_group in &runs.groups {
                    holds_by_space_index[run_group.raster_space_index.0] = true;
                }
                holds_by_space_index
            })[space.0]
        };
        if self.some_space_is_animated {
            for (index, effect_node) in tree.effect_nodes.iter().enumerate() {
                let effect = EffectNodeIndex(index as u32);
                let Some(space) = self.tables.animated_space_holding_every_run_of_effect(effect) else {
                    continue;
                };
                let applies_over_animated_transform = runs.swept_reach_in_parent_space_by_space_index[space.0]
                    .is_some()
                    && !self.tables.moves_with(effect_node.spatial, space)
                    && space_holds_placed_content(space);
                if !applies_over_animated_transform || !tree.effect_pushes_layer_at_replay(effect) {
                    continue;
                }
                why_composited_regardless_of_layer_content.set_unless_composited(
                    effect,
                    WhyEffectIsComposited::ItAppliesOverATransformTheCompositorAnimates,
                );
                why_composited_regardless_of_layer_content.mark_effects_around_as_composited(
                    tree,
                    effect_node.parent,
                    WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites,
                );
            }
        }

        let later_backdrop_readers_once_worked_out = std::cell::OnceCell::new();
        let later_backdrop_readers = || {
            later_backdrop_readers_once_worked_out
                .get_or_init(|| self.backdrop_readers_an_animation_may_cut(runs, placed_media))
        };
        let holds_effect_reading_what_is_below_it_once_worked_out = std::cell::OnceCell::new();
        let holds_effect_reading_what_is_below_it = |effect: EffectNodeIndex| {
            holds_effect_reading_what_is_below_it_once_worked_out.get_or_init(|| {
                let mut marks = [vec![false; tree.effect_nodes.len()]];
                for &effect in &self.effects_in_paint_order_with_outer_before_inner {
                    marks[0][effect.0 as usize] = effect_reads_what_is_below_it(effect);
                }
                mark_effects_around_marked_effects(tree, &mut marks);
                let [holds_by_effect_index] = marks;
                holds_by_effect_index
            })[effect.0 as usize]
        };
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if !tree.effect_opacity_or_filter_is_animated(effect) {
                continue;
            }
            let filter_is_animated = tree.effect_filter_is_animated(effect);
            let first_run_index = self.first_run_index_by_effect_index[effect.0 as usize];
            if tree.root_isolation_effect == Some(effect)
                || !matches!(tree.effect_nodes[effect.0 as usize].data, EffectNodeData::Effects(_))
            {
                continue;
            }
            let why_no_layer = (|| {
                if filter_is_animated && filter_may_spread_at_some_sample(tree, effect) {
                    return Some(WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters);
                }
                if let Some(why) = self.why_compositor_cannot_composite_effect_or_effects_around(effect) {
                    return Some(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
                }
                if self.effect_holds_run_sorted_by_depth_by_effect_index[effect.0 as usize] {
                    return Some(WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext);
                }
                if self.effect_holds_records_blending_with_what_is_below_them_by_effect_index[effect.0 as usize] {
                    return Some(WhyAnimationHasNoLayer::ItHoldsRecordsThatBlendWithWhatIsBelowThem);
                }
                if holds_effect_reading_what_is_below_it(effect) {
                    return Some(WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt);
                }
                if canvas_or_video_painted_before_can_show_under(
                    first_run_index,
                    self.space_of_effect(runs, effect),
                    self.reach_of_effect(runs, effect),
                ) {
                    return Some(WhyAnimationHasNoLayer::ItCanShowOverAnEarlierCanvasOrVideo);
                }
                if animated_nodes_with_layers_count == MAXIMUM_ANIMATED_NODES_WITH_LAYERS {
                    return Some(WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor);
                }
                // NB: This scans the backdrop readers, so it comes once the animation could still get a layer.
                if self.later_effect_reads_as_backdrop(
                    runs,
                    effect,
                    later_backdrop_readers(),
                    &why_composited_regardless_of_layer_content.composited_effects,
                ) {
                    return Some(WhyAnimationHasNoLayer::ALaterEffectReadsItAsBackdrop);
                }
                None
            })();
            if let Some(why_no_layer) = why_no_layer {
                animations_without_layers.push((AnimatedNode::Effect(effect), why_no_layer));
                continue;
            }
            animated_nodes_with_layers_count += 1;
            why_composited_regardless_of_layer_content
                .set_unless_composited(effect, WhyEffectIsComposited::TheCompositorAnimatesIt);
            why_composited_regardless_of_layer_content.mark_effects_around_as_composited(
                tree,
                tree.effect_nodes[effect.0 as usize].parent,
                WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites,
            );
        }
        why_composited_regardless_of_layer_content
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
        let run_group = &runs.groups[self.run_group_of_effect(effect).0];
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
                        Reach::Within(run_group.reach.inflated_edges(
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

    // The backdrop readers that a layer of an animation could get composited: those that read within a group of their
    // own, and that nothing but a composited effect painted before them would get composited, with the tiles they read.
    fn backdrop_readers_an_animation_may_cut(
        &self,
        runs: &RunGroupsPlaced,
        placed_media: &[PlacedMedia],
    ) -> Vec<BackdropReaderAnAnimationMayCut> {
        let list = self.list;
        let mut readers = Vec::new();
        for &reader in &self.effects_in_paint_order_with_outer_before_inner {
            let Some(backdrop_reader) = self.backdrop_reader_by_effect_index[reader.0 as usize] else {
                continue;
            };
            let Some(backdrop_root) = self.backdrop_root_of_reader(reader) else {
                continue;
            };
            if self.effect_holds_content_of_several_spaces(backdrop_root) {
                continue;
            }
            let (backdrop_read_reach, reads_nothing_past_mirrored_edge) =
                self.backdrop_read_reach(runs, reader, backdrop_reader);
            if !reads_nothing_past_mirrored_edge {
                continue;
            }
            let read_tiles = match backdrop_read_reach {
                Reach::Within(rect) => Reach::Within(CellRange::touched_by(rect).rect()),
                backdrop_read_reach => backdrop_read_reach,
            };
            let first_run_index = self.first_run_index_by_effect_index[reader.0 as usize];
            let read_tiles_cut_by_earlier_media = placed_media.iter().any(|media| {
                let effect_of_media = list.run(media.run_index.0 as usize).context.effect;
                (media.run_index.0 as usize) < first_run_index
                    && self
                        .nesting_of_live_effects
                        .is_or_is_inside(effect_of_media, backdrop_root)
                    && read_tiles.meets(Reach::Within(media.reach))
            });
            if read_tiles_cut_by_earlier_media {
                continue;
            }
            readers.push(BackdropReaderAnAnimationMayCut {
                reader,
                backdrop_root,
                first_run_index,
                read_tiles,
            });
        }
        readers
    }

    // Whether a composited effect cuts the tiles the reader reads, so that the reader reads what its own layer does not
    // hold, as `note_backdrop_readers` works out.
    fn composited_effect_cuts_read_tiles_of(
        &self,
        runs: &RunGroupsPlaced,
        composited: EffectNodeIndex,
        candidate: &BackdropReaderAnAnimationMayCut,
    ) -> bool {
        if composited == candidate.reader
            || self.first_run_index_by_effect_index[composited.0 as usize] >= candidate.first_run_index
            || !self
                .nesting_of_live_effects
                .is_strictly_inside(composited, candidate.backdrop_root)
            || self
                .nesting_of_live_effects
                .is_strictly_inside(candidate.reader, composited)
        {
            return false;
        }
        let mut reach = self.reach_of_effect(runs, composited);
        if let Some(backdrop_reader) = self.backdrop_reader_by_effect_index[composited.0 as usize]
            && let Reach::Within(rect) = self.backdrop_read_reach(runs, composited, backdrop_reader).0
        {
            reach = reach.united(rect);
        }
        candidate.read_tiles.meets(Reach::Within(reach))
    }

    // A layer of an animation of the effect composites the effect and every effect around it that pushes a layer. A
    // backdrop reader painted after the effect, and outside it, that reads where one of those reaches within its own
    // group would then be composited for reading what its own layer does not hold, and so would every effect around it,
    // as `note_backdrop_readers` works out. A reader composited already, or that an effect composited already cuts, is
    // composited anyway.
    fn later_effect_reads_as_backdrop(
        &self,
        runs: &RunGroupsPlaced,
        effect: EffectNodeIndex,
        later_backdrop_readers: &[BackdropReaderAnAnimationMayCut],
        composited_effects: &[EffectNodeIndex],
    ) -> bool {
        let tree = self.tree;
        let first_run_index = self.first_run_index_by_effect_index[effect.0 as usize];
        later_backdrop_readers.iter().any(|candidate| {
            if candidate.first_run_index <= first_run_index
                || self.nesting_of_live_effects.is_or_is_inside(candidate.reader, effect)
                || composited_effects.contains(&candidate.reader)
                || composited_effects
                    .iter()
                    .any(|&composited| self.composited_effect_cuts_read_tiles_of(runs, composited, candidate))
            {
                return false;
            }
            let mut composited = effect;
            while !composited.is_none() && tree.root_isolation_effect != Some(composited) {
                if (composited == effect || tree.effect_pushes_layer_at_replay(composited))
                    && self.composited_effect_cuts_read_tiles_of(runs, composited, candidate)
                {
                    return true;
                }
                composited = tree.effect_nodes[composited.0 as usize].parent;
            }
            false
        })
    }

    // What each backdrop reader reads, in paint order, and whether it reads the root group. An effect that reads what
    // its own layer does not hold is composited.
    pub(super) fn note_backdrop_readers(
        &self,
        runs: &RunGroupsPlaced,
        placed_media: &[PlacedMedia],
        why_composited_regardless_of_layer_content: &mut WhyEffectsAreCompositedRegardlessOfLayerContent,
    ) -> (Vec<Reach<IntRect>>, Vec<EffectNodeIndex>, Vec<bool>) {
        let (tree, list) = (self.tree, self.list);
        let mut backdrop_read_reach_by_effect_index = vec![Reach::Nothing; tree.effect_nodes.len()];
        let mut backdrop_readers_in_paint_order = Vec::new();
        // Empty until an effect reads the root group.
        let mut reads_root_group_by_effect_index: Vec<bool> = Vec::new();
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            let Some(backdrop_reader) = self.backdrop_reader_by_effect_index[effect.0 as usize] else {
                continue;
            };
            let (backdrop_read_reach, reads_nothing_past_mirrored_edge) =
                self.backdrop_read_reach(runs, effect, backdrop_reader);
            backdrop_read_reach_by_effect_index[effect.0 as usize] = backdrop_read_reach;
            let reading_effect_node = &tree.effect_nodes[effect.0 as usize];
            let backdrop_root = self.backdrop_root_of_reader(effect);
            let why_composited = if !reads_nothing_past_mirrored_edge {
                Some(WhyEffectIsComposited::ItsBackdropFilterReadsPastTheEdgeOfTheFrame)
            } else if backdrop_root.is_some_and(|root| self.effect_holds_content_of_several_spaces(root)) {
                // Its backdrop is in nodes of several spaces.
                Some(WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)
            } else if let Some(backdrop_root) = backdrop_root {
                let backdrop_read_tiles = match backdrop_read_reach {
                    Reach::Within(rect) => Reach::Within(CellRange::touched_by(rect).rect()),
                    backdrop_read_reach => backdrop_read_reach,
                };
                let read_tiles_cut_by_earlier_composited_effect = why_composited_regardless_of_layer_content
                    .composited_effects
                    .iter()
                    .any(|&other_effect| {
                        other_effect != effect
                            && self.first_run_index_by_effect_index[other_effect.0 as usize]
                                < self.first_run_index_by_effect_index[effect.0 as usize]
                            && self
                                .nesting_of_live_effects
                                .is_strictly_inside(other_effect, backdrop_root)
                            && !self.nesting_of_live_effects.is_strictly_inside(effect, other_effect)
                            && backdrop_read_tiles.meets(Reach::Within(
                                self.reach_of_effect(runs, other_effect).united(
                                    match backdrop_read_reach_by_effect_index[other_effect.0 as usize] {
                                        Reach::Within(rect) => rect,
                                        _ => IntRect::default(),
                                    },
                                ),
                            ))
                    });
                let read_tiles_cut_by_earlier_media = placed_media.iter().any(|media| {
                    let effect_of_media = list.run(media.run_index.0 as usize).context.effect;
                    (media.run_index.0 as usize) < self.first_run_index_by_effect_index[effect.0 as usize]
                        && self
                            .nesting_of_live_effects
                            .is_or_is_inside(effect_of_media, backdrop_root)
                        && backdrop_read_tiles.meets(Reach::Within(media.reach))
                });
                (read_tiles_cut_by_earlier_composited_effect || read_tiles_cut_by_earlier_media)
                    .then_some(WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)
            } else {
                None
            };
            backdrop_readers_in_paint_order.push(effect);
            if backdrop_root.is_none() {
                reads_root_group_by_effect_index.resize(tree.effect_nodes.len(), false);
                reads_root_group_by_effect_index[effect.0 as usize] = true;
            }
            let Some(why_composited) = why_composited else {
                continue;
            };
            why_composited_regardless_of_layer_content.set(effect, why_composited);
            why_composited_regardless_of_layer_content.mark_effects_around_as_composited(
                tree,
                reading_effect_node.parent,
                WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites,
            );
        }
        (
            backdrop_read_reach_by_effect_index,
            backdrop_readers_in_paint_order,
            reads_root_group_by_effect_index,
        )
    }

    pub(super) fn place_effects(
        &self,
        runs: &RunGroupsPlaced,
        why_composited_regardless_of_layer_content: &WhyEffectsAreCompositedRegardlessOfLayerContent,
        backdrop_read_reach_by_effect_index: &[Reach<IntRect>],
        reads_root_group_by_effect_index: &[bool],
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
            let why_composited_regardless_of_layer_content =
                why_composited_regardless_of_layer_content.why_by_effect_index[effect.0 as usize];
            let reads_root_group = reads_root_group_by_effect_index
                .get(effect.0 as usize)
                .copied()
                .unwrap_or(false);
            if why_composited_regardless_of_layer_content.is_none() && !reads_root_group {
                continue;
            }
            innermost_placed_effect_at_or_around_by_effect_index[effect.0 as usize] =
                Some(PlacedEffectIndex(placed_effects.len()));
            placed_effects.push(PlacedEffect {
                effect,
                placed_effect_around_index: innermost_placed_effect_around,
                reach: self.reach_of_effect(runs, effect),
                backdrop_read_reach: backdrop_read_reach_by_effect_index[effect.0 as usize],
                why_composited_regardless_of_layer_content,
                space_of_node_holding_content_of_several_spaces:
                    Self::node_of_effect_holding_content_of_several_spaces(runs, effect).map(|node| node.space),
            });
        }
        (placed_effects, innermost_placed_effect_at_or_around_by_effect_index)
    }
}
