/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pack paint-ordered siblings against their draw and backdrop-read bounds in their lowest common raster space.

use super::ListPlacement;
use super::placing::WhatPlacingCarriesIntoPlan;
use super::raster_spaces_for_placing::rect_swept_over_translations;
use crate::display_list::layers::wire::plan_holds_more_than_compositor_decodes;
use crate::display_list::layers::{
    CompositingNode, ForeignLayer, GroupChildren, GroupIndex, LayerPlacement, LayeredPlan,
    MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS, PaintedLayer, WhyListIsOneLayer,
};
use crate::display_list::placement::{RasterSpace, RasterSpaceAnchorKind, RasterSpaceIndex};
use crate::display_list::reach::Reach;
use libgfx_rust::IntRect;

pub(super) struct SpaceGraph<'a> {
    pub(super) spaces: &'a [RasterSpace],
    pub(super) sweep_animated_rect: &'a dyn Fn(&RasterSpace, IntRect) -> Option<IntRect>,
}

impl LayerPlacement {
    pub(super) fn in_parent_space(&self, parent: RasterSpaceIndex) -> Self {
        Self {
            raster_space_index: parent,
            composite_clips: self
                .composite_clips
                .iter()
                .copied()
                .filter(|clip| clip.raster_space_index != parent)
                .collect(),
        }
    }
}

impl SpaceGraph<'_> {
    pub(super) fn lift(
        &self,
        space: &mut RasterSpaceIndex,
        reach: Reach<IntRect>,
        placement: &LayerPlacement,
    ) -> Reach<IntRect> {
        let raster = &self.spaces[space.0];
        let reach = match (raster.anchor_kind, reach) {
            (_, Reach::Nothing) => Reach::Nothing,
            (_, Reach::Within(rect)) if rect.is_empty() => Reach::Nothing,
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

    pub(super) fn swept_overlap(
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

pub(super) struct SiblingBounds {
    pub location: LayerPlacement,
    pub ordering: Reach<IntRect>,
    pub backdrop: Reach<IntRect>,
    pub painted: bool,
}

// Prefer the lowest reachable compatible layer. In particular a disjoint run can pass a painted overlay
// with the same placement and rejoin the base, even after an earlier run needed that overlay.
pub(super) fn merge_target(
    graph: &SpaceGraph,
    siblings: &[SiblingBounds],
    placement: &LayerPlacement,
    reach: Reach<IntRect>,
) -> Option<usize> {
    let mut target = None;
    for (index, sibling) in siblings.iter().enumerate().rev() {
        if sibling.painted && &sibling.location == placement {
            target = Some(index);
        }
        if graph.swept_overlap(placement, reach, &sibling.location, sibling.ordering) {
            break;
        }
    }
    target
}

// Placement assigned each item its sibling slot while resolving its backdrop. Serialize those
// slots directly. A group with no visible records does not need a wire node.
fn groups_of_placement(
    placement: &ListPlacement,
    base_space: RasterSpaceIndex,
) -> Result<Vec<GroupChildren>, WhyListIsOneLayer> {
    use std::collections::BTreeMap;
    let base = CompositingNode::Painted(PaintedLayer {
        placement: LayerPlacement {
            raster_space_index: base_space,
            composite_clips: Default::default(),
        },
        reach: IntRect::default(),
        runs: Vec::new(),
    });
    let mut groups = vec![BTreeMap::from([(0, base)])];
    let mut group_of_effect = vec![None; placement.placed_effects.len()];
    let mut unopened = Vec::new();
    for stretch in &placement.record_stretches {
        if stretch.reach.is_empty() {
            continue;
        }
        let run = &placement.runs[stretch.first_run.0 as usize];
        let location = &run.location;
        let mut enclosing = stretch.placed_effect_index;
        let (mut parent, mut depth) = loop {
            let Some(index) = enclosing else {
                break (GroupIndex(0), 0);
            };
            if let Some(group) = group_of_effect[index.0] {
                break group;
            }
            unopened.push(index);
            enclosing = placement.placed_effects[index.0].placed_effect_around_index;
        };
        for index in unopened.drain(..).rev() {
            let effect = &placement.placed_effects[index.0];
            let reach = Reach::Within(effect.reach).united(effect.backdrop_read_reach);
            if depth == MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS {
                return Err(WhyListIsOneLayer::CompositedEffectsNestTooDeep);
            }
            depth += 1;
            let children = GroupIndex(groups.len());
            groups[parent.0].insert(
                effect.slot,
                CompositingNode::EffectGroup {
                    effect: effect.effect,
                    placement: effect.location.clone(),
                    reach,
                    children,
                },
            );
            groups.push(BTreeMap::new());
            parent = children;
            group_of_effect[index.0] = Some((children, depth));
        }
        let siblings = &mut groups[parent.0];
        if let Some(index) = stretch.placed_media_index {
            let media = &placement.placed_media[index.0];
            siblings.insert(
                stretch.slot,
                CompositingNode::Foreign(ForeignLayer {
                    placement: location.clone(),
                    reach: stretch.reach,
                    content: media.content,
                    ordinal: media.ordinal,
                    record_span: media.record_span,
                }),
            );
        } else {
            let layer = siblings.entry(stretch.slot).or_insert_with(|| {
                CompositingNode::Painted(PaintedLayer {
                    placement: location.clone(),
                    reach: IntRect::default(),
                    runs: Vec::new(),
                })
            });
            let CompositingNode::Painted(layer) = layer else {
                unreachable!("a painted slot holds painted runs");
            };
            debug_assert_eq!(&layer.placement, location);
            layer.reach = layer.reach.united(stretch.reach);
            if let Some(last) = layer.runs.last_mut()
                && last.end == stretch.record_span.begin
            {
                last.end = stretch.record_span.end;
            } else {
                layer.runs.push(stretch.record_span);
            }
        }
    }
    Ok(groups
        .into_iter()
        .map(|nodes| GroupChildren(nodes.into_values().collect()))
        .collect())
}

pub(super) fn assemble_plan(
    placement: &ListPlacement,
    carried: WhatPlacingCarriesIntoPlan,
    base_space: RasterSpaceIndex,
) -> Result<LayeredPlan, WhyListIsOneLayer> {
    let groups = groups_of_placement(placement, base_space)?;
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
