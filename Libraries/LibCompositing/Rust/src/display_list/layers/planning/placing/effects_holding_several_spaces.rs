/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! If a group effect is placed as a single run group, it must be rastered in the lowest common ancestor space of its
//! runs, so content in deeper scrolling, sticky or animated spaces has to be re-rastered whenever those spaces move.
//! Instead, when the compositor can apply a group effect (and every enclosing group effect) itself, it composites the
//! effect around separate placement nodes for those spaces. Effects that read their backdrop, or whose group a
//! descendant reads as its backdrop, are excluded because backdrop reads are computed in a single run group's space.

use super::*;

// Where the node of an effect that holds content of several spaces is, as `PlacedEffect` tells it.
#[derive(Clone, Copy)]
pub(super) struct NodeOfEffectHoldingContentOfSeveralSpaces {
    pub(super) space: RasterSpaceIndex,
    pub(super) reach: IntRect,
}

impl ListBeingPlaced<'_> {
    pub(super) fn effect_holds_content_of_several_spaces(&self, effect: EffectNodeIndex) -> bool {
        self.effect_holds_content_of_several_spaces_by_effect_index
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    // Finds group effects that hold content in multiple spaces and rebuilds `run_groups` so those effects no longer
    // force their runs into a single group.
    pub(super) fn with_effects_holding_content_of_several_spaces(self) -> Self {
        let Some(effect_holds_content_of_several_spaces_by_effect_index) =
            self.effects_holding_content_of_several_spaces()
        else {
            return self;
        };
        Self {
            run_groups: Arc::new(RunGroups::new_leaving_runs_of_effects_ungrouped(
                self.tree,
                self.list.runs(),
                &effect_holds_content_of_several_spaces_by_effect_index,
            )),
            effect_holds_content_of_several_spaces_by_effect_index,
            ..self
        }
    }

    // Per effect node, whether it holds content in more than one space, or `None` if no effect does. First finds
    // candidate group effects that the compositor could apply around multiple spaces, then places each run assuming no
    // candidate keeps it out of a deeper space; a candidate qualifies when its runs land in more than one space (and
    // every enclosing group effect also qualifies). Animated spaces are only refused later during `place_run_groups`.
    fn effects_holding_content_of_several_spaces(&self) -> Option<Vec<bool>> {
        let (tree, list) = (self.tree, self.list);
        let groups_runs = |effect: EffectNodeIndex| {
            tree.effect_nodes[effect.0 as usize].data.pushes_layer() && tree.root_isolation_effect != Some(effect)
        };
        let mut may_hold_content_of_several_spaces = vec![false; tree.effect_nodes.len()];
        tree.visit_effect_nodes_parents_first(|index| {
            let effect = EffectNodeIndex(index as u32);
            let (node, facts) = (&tree.effect_nodes[index], &self.effect_facts[index]);
            let EffectNodeData::Effects(effects) = &node.data else {
                return;
            };
            let every_group_effect_around_may = node.parent.is_none()
                || !groups_runs(node.parent)
                || may_hold_content_of_several_spaces[node.parent.0 as usize];
            may_hold_content_of_several_spaces[index] = every_group_effect_around_may
                && groups_runs(effect)
                && effects.blend_mode == libgfx_rust::CompositingAndBlendingOperator::Normal
                && effects.backdrop_filter.is_none()
                && facts.backdrop_reader.is_none()
                && !filter_may_spread_at_some_sample(tree, effect)
                && facts.why_compositor_cannot_composite_it_or_effect_around.is_none()
                && !facts.holds_records_blending_with_what_is_below_them
                && !facts.holds_run_sorted_by_depth;
        });
        if !may_hold_content_of_several_spaces.contains(&true) {
            return None;
        }

        let no_space_is_refused_yet = vec![false; self.tables.spaces().len()];
        let spaces_of_runs_by_effect_index = spaces_of_runs_by_effect_index(tree, list, |run_index| {
            self.deepest_space_of_run(run_index, &no_space_is_refused_yet, &may_hold_content_of_several_spaces)
        });
        let mut holds_content_of_several_spaces = vec![false; tree.effect_nodes.len()];
        tree.visit_effect_nodes_parents_first(|index| {
            let parent = tree.effect_nodes[index].parent;
            let every_group_effect_around_does =
                parent.is_none() || !groups_runs(parent) || holds_content_of_several_spaces[parent.0 as usize];
            holds_content_of_several_spaces[index] = every_group_effect_around_does
                && may_hold_content_of_several_spaces[index]
                && spaces_of_runs_by_effect_index[index] == SpacesOfRuns::Several;
        });
        holds_content_of_several_spaces
            .contains(&true)
            .then_some(holds_content_of_several_spaces)
    }

    pub(super) fn node_of_effect_holding_content_of_several_spaces(
        runs: &RunGroupsPlaced,
        effect: EffectNodeIndex,
    ) -> Option<NodeOfEffectHoldingContentOfSeveralSpaces> {
        runs.node_by_effect_holding_content_of_several_spaces
            .get(effect.0 as usize)
            .copied()
            .flatten()
    }

    // The node of each effect that holds content of several spaces is in the lowest space that holds the run groups of
    // its content, and reaches where that content can show in that space, wherever the spaces inside it take it.
    pub(super) fn place_nodes_of_effects_holding_content_of_several_spaces(
        &self,
        placed_run_groups: &[PlacedRunGroup],
        reach_of_run_by_run_index: &[IntRect],
    ) -> Vec<Option<NodeOfEffectHoldingContentOfSeveralSpaces>> {
        let (tree, list, tables) = (self.tree, self.list, &self.tables);
        if self.effect_holds_content_of_several_spaces_by_effect_index.is_empty() {
            return Vec::new();
        }
        let space_of_run =
            |run_index: usize| placed_run_groups[self.run_groups.group_of_run(run_index).0].raster_space_index;
        let mut space_by_effect_index: Vec<Option<RasterSpaceIndex>> = vec![None; tree.effect_nodes.len()];
        for run_index in 0..list.run_count() {
            for effect in tree.effect_chain_from(list.run(run_index).context.effect) {
                if self.effect_holds_content_of_several_spaces(effect) {
                    let space = &mut space_by_effect_index[effect.0 as usize];
                    *space = Some(match *space {
                        None => space_of_run(run_index),
                        Some(space) => lowest_common_ancestor_space(tables.spaces(), space, space_of_run(run_index)),
                    });
                }
            }
        }
        let mut reach_by_effect_index = vec![IntRect::default(); tree.effect_nodes.len()];
        for (run_index, &reach_of_run) in reach_of_run_by_run_index.iter().enumerate() {
            let run = list.run(run_index);
            if run.ink_bounds.is_empty() {
                continue;
            }
            for effect in tree.effect_chain_from(run.context.effect) {
                if let Some(space_of_node) = space_by_effect_index[effect.0 as usize] {
                    let reach_in_space_of_node = if space_of_run(run_index) == space_of_node {
                        reach_of_run
                    } else {
                        let geometry = &self.geometries[space_of_node.0];
                        let drawn_within = (!self.context_moves_within_space(run.context, space_of_node))
                            .then(|| run.ink_bounds.to_float());
                        geometry.part_of_extent_reached_by(geometry.reach_of_content(
                            &self.filters_and_clips,
                            drawn_within,
                            run.context,
                        ))
                    };
                    let reach = &mut reach_by_effect_index[effect.0 as usize];
                    *reach = reach.united(reach_in_space_of_node);
                }
            }
        }
        space_by_effect_index
            .into_iter()
            .zip(reach_by_effect_index)
            .map(|(space, reach)| space.map(|space| NodeOfEffectHoldingContentOfSeveralSpaces { space, reach }))
            .collect()
    }
}
