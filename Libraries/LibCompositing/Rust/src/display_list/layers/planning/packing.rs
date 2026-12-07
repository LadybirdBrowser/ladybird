/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pack paint-ordered siblings against their draw and backdrop-read bounds in their lowest common raster space.

use super::placing::WhatPlacingCarriesIntoPlan;
use super::raster_spaces_for_placing::rect_swept_over_translations;
use super::{LayerStackInputs, ListPlacement, PlacedEffectIndex, PlacedRecordStretch};
use crate::display_list::commands::EffectNodeIndex;
use crate::display_list::layers::wire::plan_holds_more_than_compositor_decodes;
use crate::display_list::layers::{
    CompositingNode, ForeignLayer, GroupChildren, GroupIndex, LayerPlacement, LayeredPlan, LayeringObstacles,
    MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS, PaintedLayer, WhyListIsOneLayer,
};
use crate::display_list::placement::{RasterSpace, RasterSpaceAnchorKind, RasterSpaceIndex};
use crate::display_list::reach::Reach;
use crate::visual_context::EffectNodeData;
use libgfx_rust::IntRect;

struct SpaceGraph<'a> {
    spaces: &'a [RasterSpace],
    sweep_animated_rect: &'a dyn Fn(&RasterSpace, IntRect) -> Option<IntRect>,
}

impl SpaceGraph<'_> {
    fn lift(&self, space: &mut RasterSpaceIndex, reach: Reach<IntRect>, placement: &LayerPlacement) -> Reach<IntRect> {
        let raster = &self.spaces[space.0];
        let reach = match (raster.anchor_kind, reach) {
            (_, Reach::Nothing) => Reach::Nothing,
            (RasterSpaceAnchorKind::AnimatedTransform { .. }, Reach::Within(rect)) => {
                // A backdrop read can extend outside the swept ink of this space.
                (self.sweep_animated_rect)(raster, rect).map_or(Reach::Anywhere, Reach::Within)
            }
            (_, Reach::Within(rect)) => Reach::Within(rect_swept_over_translations(
                rect,
                raster.lowest_anchor_translation,
                raster.highest_anchor_translation,
            )),
            (_, Reach::Anywhere) => Reach::Anywhere,
        };
        *space = raster.parent_index;
        placement
            .composite_clips
            .iter()
            .filter(|clip| clip.raster_space_index == *space)
            .fold(reach, |reach, clip| reach.limited_to(clip.rect))
    }

    fn swept_overlap(
        &self,
        first: &LayerPlacement,
        mut first_reach: Reach<IntRect>,
        second: &LayerPlacement,
        mut second_reach: Reach<IntRect>,
    ) -> bool {
        let (mut first_space, mut second_space) = (first.raster_space_index, second.raster_space_index);
        // Space indices are topologically ordered, so lifting the larger one meets at the lowest common ancestor.
        while first_space != second_space {
            if first_space.0 > second_space.0 {
                first_reach = self.lift(&mut first_space, first_reach, first);
            } else {
                second_reach = self.lift(&mut second_space, second_reach, second);
            }
        }
        first_reach.meets(second_reach)
    }
}

struct PendingNode {
    node: CompositingNode,
    // Includes reads by effects replayed in the layer. Later records cannot sink below those reads.
    ordering_reach: Reach<IntRect>,
    // The canvas background below the root isolation effect does not participate in its backdrop.
    backdrop_reach: Reach<IntRect>,
}

// Prefer the lowest reachable compatible layer. In particular a disjoint run can pass a painted overlay
// with the same placement and rejoin the base, even after an earlier run needed that overlay.
fn merge_target(
    graph: &SpaceGraph,
    siblings: &[PendingNode],
    placement: &LayerPlacement,
    reach: Reach<IntRect>,
) -> Option<usize> {
    let mut target = None;
    for (index, sibling) in siblings.iter().enumerate().rev() {
        if matches!(sibling.node, CompositingNode::Painted(_)) && sibling.node.placement() == placement {
            target = Some(index);
        }
        if graph.swept_overlap(placement, reach, sibling.node.placement(), sibling.ordering_reach) {
            break;
        }
    }
    target
}

fn pack_stretch(
    graph: &SpaceGraph<'_>,
    siblings: &mut Vec<PendingNode>,
    placement: &ListPlacement,
    stretch: &PlacedRecordStretch,
    location: LayerPlacement,
    ordering_reach: Reach<IntRect>,
    contributes_to_backdrop: bool,
) {
    let backdrop_reach = if contributes_to_backdrop {
        ordering_reach
    } else {
        Reach::Nothing
    };
    let node = if let Some(index) = stretch.placed_media_index {
        let media = &placement.placed_media[index.0];
        CompositingNode::Foreign(ForeignLayer {
            placement: location,
            reach: stretch.reach,
            content: media.content,
            ordinal: media.ordinal,
            record_span: stretch.record_span,
        })
    } else if let Some(index) = merge_target(graph, siblings, &location, ordering_reach) {
        let sibling = &mut siblings[index];
        let CompositingNode::Painted(layer) = &mut sibling.node else {
            unreachable!()
        };
        layer.reach = layer.reach.united(stretch.reach);
        if let Some(last) = layer.runs.last_mut()
            && last.end == stretch.record_span.begin
        {
            last.end = stretch.record_span.end;
        } else {
            layer.runs.push(stretch.record_span);
        }
        sibling.ordering_reach = sibling.ordering_reach.united(ordering_reach);
        sibling.backdrop_reach = sibling.backdrop_reach.united(backdrop_reach);
        return;
    } else {
        CompositingNode::Painted(PaintedLayer {
            placement: location,
            reach: stretch.reach,
            runs: vec![stretch.record_span],
        })
    };
    siblings.push(PendingNode {
        node,
        ordering_reach,
        backdrop_reach,
    });
}

fn pack_groups(
    graph: &SpaceGraph<'_>,
    placement: &ListPlacement,
    base_space: RasterSpaceIndex,
    needs_group: &mut [bool],
) -> Result<Option<Vec<GroupChildren>>, WhyListIsOneLayer> {
    let mut placed_in_tiles = vec![false; placement.placed_effects.len()];
    let mut repack = false;
    let mut groups = vec![vec![PendingNode {
        node: CompositingNode::Painted(PaintedLayer {
            placement: LayerPlacement {
                raster_space_index: base_space,
                composite_clips: Default::default(),
            },
            reach: IntRect::default(),
            runs: Vec::new(),
        }),
        ordering_reach: Reach::Nothing,
        backdrop_reach: Reach::Nothing,
    }]];
    // An effect is re-entered as a new group when intervening content has left it.
    let mut open: Vec<(PlacedEffectIndex, GroupIndex)> = Vec::new();
    let mut path = Vec::new();
    for stretch in &placement.record_stretches {
        if stretch.reach.is_empty() {
            continue;
        }
        let run = &placement.run_groups[stretch.run_group_index.0];
        let location = LayerPlacement {
            raster_space_index: run.raster_space_index,
            composite_clips: smallvec::SmallVec::from_slice(&run.composite_clips),
        };
        path.clear();
        path.extend(std::iter::successors(stretch.placed_effect_index, |index| {
            placement.placed_effects[index.0].placed_effect_around_index
        }));
        path.reverse();
        let shared = open
            .iter()
            .zip(&path)
            .take_while(|((effect, _), next)| effect == *next)
            .count();
        open.truncate(shared);
        let mut parent = open.last().map_or(GroupIndex(0), |entry| entry.1);
        let mut ordering_reach = Reach::Within(stretch.reach);
        for &index in &path[shared..] {
            let effect = &placement.placed_effects[index.0];
            let reach = Reach::Within(effect.reach).united(effect.backdrop_read_reach);
            if !needs_group[index.0] {
                let siblings = &groups[parent.0];
                let target = merge_target(graph, siblings, &location, reach);
                if siblings.iter().enumerate().all(|(i, sibling)| {
                    Some(i) == target
                        || !graph.swept_overlap(
                            &location,
                            effect.backdrop_read_reach,
                            sibling.node.placement(),
                            sibling.backdrop_reach,
                        )
                }) {
                    placed_in_tiles[index.0] = true;
                    ordering_reach = ordering_reach.united(reach);
                    break;
                }
            }
            // Tile geometry is cached by effect. If a reader is re-entered after another layer has
            // become part of its backdrop, all its occurrences must agree on where it is applied.
            repack |= placed_in_tiles[index.0];
            needs_group[index.0] = true;
            if open.len() >= MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS {
                return Err(WhyListIsOneLayer::CompositedEffectsNestTooDeep);
            }
            if let Some(why) = placement.why_compositor_cannot_composite_by_effect_index[effect.effect.0 as usize] {
                return Err(WhyListIsOneLayer::EffectTheCompositorCannotCompositeIsComposited(why));
            }
            let children = GroupIndex(groups.len());
            let effect_placement = effect.space_of_node_holding_content_of_several_spaces.map_or_else(
                || location.clone(),
                |space| LayerPlacement {
                    raster_space_index: space,
                    composite_clips: Default::default(),
                },
            );
            groups[parent.0].push(PendingNode {
                node: CompositingNode::EffectGroup {
                    effect: effect.effect,
                    placement: effect_placement,
                    reach,
                    children,
                },
                ordering_reach: reach,
                backdrop_reach: if run.paints_within_root_group || parent.0 != 0 {
                    reach
                } else {
                    Reach::Nothing
                },
            });
            groups.push(Vec::new());
            parent = children;
            open.push((index, children));
        }
        pack_stretch(
            graph,
            &mut groups[parent.0],
            placement,
            stretch,
            location,
            ordering_reach,
            run.paints_within_root_group || parent.0 != 0,
        );
    }
    if repack {
        return Ok(None);
    }
    Ok(Some(
        groups
            .into_iter()
            .map(|nodes| GroupChildren(nodes.into_iter().map(|pending| pending.node).collect()))
            .collect(),
    ))
}

pub(super) fn assemble_plan(
    inputs: &LayerStackInputs<'_>,
    placement: &ListPlacement,
    carried: WhatPlacingCarriesIntoPlan,
    spaces: &[RasterSpace],
    obstacles: &LayeringObstacles,
    sweep_animated_rect: &dyn Fn(&RasterSpace, IntRect) -> Option<IntRect>,
) -> Result<LayeredPlan, WhyListIsOneLayer> {
    let graph = SpaceGraph {
        spaces,
        sweep_animated_rect,
    };
    let base_space = placement
        .record_stretches
        .iter()
        .find(|stretch| !stretch.reach.is_empty())
        .filter(|stretch| stretch.placed_effect_index.is_none())
        .map(|stretch| &placement.run_groups[stretch.run_group_index.0])
        .filter(|run| {
            run.composite_clips.is_empty()
                && matches!(
                    spaces[run.raster_space_index.0].anchor_kind,
                    RasterSpaceAnchorKind::Viewport | RasterSpaceAnchorKind::ViewportScroller
                )
        })
        .map_or(RasterSpaceIndex::VIEWPORT, |run| run.raster_space_index);
    let mut needs_group: Vec<_> = placement
        .placed_effects
        .iter()
        .map(|effect| effect.why_composited_regardless_of_layer_content.is_some())
        .collect();
    let groups = loop {
        if let Some(groups) = pack_groups(&graph, placement, base_space, &mut needs_group)? {
            break groups;
        }
    };
    if obstacles.sorts_planes_by_depth
        && contexts_sorting_planes_by_depth_hold_effects_their_tiles_cannot_replay(inputs, placement, &groups)
    {
        return Err(WhyListIsOneLayer::SortingContext3D);
    }
    let plan = LayeredPlan {
        groups,
        tiles_hold_content_moving_within_space_by_space_index: carried
            .tiles_hold_content_moving_within_space_by_space_index,
        swept_reach_in_parent_space_by_space_index: carried.swept_reach_in_parent_space_by_space_index,
        reach_of_animated_content: carried.reach_of_animated_content,
    };
    if plan_holds_more_than_compositor_decodes(&plan) {
        return Err(WhyListIsOneLayer::PlanHoldsMoreThanCompositorDecodes);
    }
    Ok(plan)
}

// A 3D sorting context that sorts its planes by depth is placed whole into the tiles of one layer, which replay it
// whole, as sorting its planes reads all of them. That holds only where nothing inside it is composited apart from it
// or reads what another layer can hold below it. An effect that blends within a group of its own reads only what the
// group draws below it, which the tiles replay with the context.
fn contexts_sorting_planes_by_depth_hold_effects_their_tiles_cannot_replay(
    inputs: &LayerStackInputs<'_>,
    placement: &ListPlacement,
    groups: &[GroupChildren],
) -> bool {
    let tree = inputs.tree;
    let run_groups = inputs.list.run_groups(tree);
    let mut effect_holds_run_sorted_by_depth_by_effect_index = vec![false; tree.effect_nodes.len()];
    for (run_index, run) in inputs.list.runs().enumerate() {
        if !run_groups.run_is_sorted_by_depth(run_index) {
            continue;
        }
        for effect in tree.effect_chain_from(run.context.effect) {
            if std::mem::replace(
                &mut effect_holds_run_sorted_by_depth_by_effect_index[effect.0 as usize],
                true,
            ) {
                break;
            }
        }
    }
    let blends_within_group_of_its_own = |reader: &EffectNodeIndex| {
        let reader_node = &tree.effect_nodes[reader.0 as usize];
        matches!(&reader_node.data, EffectNodeData::Effects(effects) if effects.backdrop_filter.is_none())
            && !reader_node.parent.is_none()
            && !tree.content_under_effect_composites_into_root_group(reader_node.parent)
    };
    placement
        .backdrop_readers_in_paint_order
        .iter()
        .copied()
        .filter(|reader| !blends_within_group_of_its_own(reader))
        .chain(groups.iter().flat_map(|group| &group.0).filter_map(|node| match node {
            CompositingNode::EffectGroup { effect, .. } => Some(*effect),
            _ => None,
        }))
        .any(|effect| effect_holds_run_sorted_by_depth_by_effect_index[effect.0 as usize])
}
