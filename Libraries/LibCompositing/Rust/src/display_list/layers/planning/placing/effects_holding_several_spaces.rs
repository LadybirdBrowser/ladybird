/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A group effect placed whole is rastered in the lowest space holding all of its content, where content of the spaces
//! inside that one moves as they scroll, stick or are animated by the compositor, and is rastered anew for every frame
//! they move in. So an effect whose content is in several spaces is composited around nodes of those spaces instead,
//! where the compositor can composite it, which a group effect around it must be too. That leaves out an effect that
//! reads what is below it or that content inside it reads, as what each reads is told in the space of its run group.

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

    pub(super) fn note_effects_holding_content_of_several_spaces(&mut self) {
        let (tree, list) = (self.tree, self.list);
        let groups_runs = |effect: EffectNodeIndex| {
            tree.effect_nodes[effect.0 as usize].data.pushes_layer() && tree.root_isolation_effect != Some(effect)
        };
        let mut may_hold_content_of_several_spaces = vec![false; tree.effect_nodes.len()];
        tree.visit_effect_nodes_parents_first(|index| {
            let effect = EffectNodeIndex(index as u32);
            let node = &tree.effect_nodes[index];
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
                && self.backdrop_reader_by_effect_index[index].is_none()
                && !filter_may_spread_at_some_sample(tree, effect)
                && self
                    .why_compositor_cannot_composite_effect_or_effects_around(effect)
                    .is_none()
                && !self.effect_holds_records_blending_with_what_is_below_them_by_effect_index[index]
                && !self.effect_holds_run_sorted_by_depth_by_effect_index[index];
        });
        if !may_hold_content_of_several_spaces.contains(&true) {
            return;
        }

        // Where an effect is composited around its content, the content can go into spaces deeper than the effect's.
        self.tables
            .note_effects_composited_around_content_of_several_spaces(may_hold_content_of_several_spaces.clone());
        let spaces_of_runs_by_effect_index = spaces_of_runs_by_effect_index(tree, list, |run_index| {
            self.runs_reaching_outside
                .deepest_space_of_run(tree, &self.tables, run_index, list.run(run_index))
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
        if !holds_content_of_several_spaces.contains(&true) {
            self.tables
                .note_effects_composited_around_content_of_several_spaces(Vec::new());
            return;
        }
        self.tables
            .note_effects_composited_around_content_of_several_spaces(holds_content_of_several_spaces.clone());
        self.run_groups = Arc::new(RunGroups::new_leaving_runs_of_effects_ungrouped(
            tree,
            list.runs(),
            &holds_content_of_several_spaces,
        ));
        self.effect_holds_content_of_several_spaces_by_effect_index = holds_content_of_several_spaces;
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

    // Per effect node, the innermost effect at or around it that holds content of several spaces, or none. Empty where
    // no effect holds content of several spaces.
    pub(super) fn innermost_effect_holding_content_of_several_spaces_at_or_around_by_effect_index(
        &self,
    ) -> Vec<EffectNodeIndex> {
        if self.effect_holds_content_of_several_spaces_by_effect_index.is_empty() {
            return Vec::new();
        }
        nearest_effects_at_or_above_where(self.tree, |effect, _| {
            self.effect_holds_content_of_several_spaces_by_effect_index[effect.0 as usize]
        })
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
            let mut effect = list.run(run_index).context.effect;
            while !effect.is_none() {
                if self.effect_holds_content_of_several_spaces(effect) {
                    let space = &mut space_by_effect_index[effect.0 as usize];
                    *space = Some(match *space {
                        None => space_of_run(run_index),
                        Some(space) => lowest_common_ancestor_space(tables.spaces(), space, space_of_run(run_index)),
                    });
                }
                effect = tree.effect_nodes[effect.0 as usize].parent;
            }
        }
        let mut reach_by_effect_index = vec![IntRect::default(); tree.effect_nodes.len()];
        for (run_index, &reach_of_run) in reach_of_run_by_run_index.iter().enumerate() {
            let run = list.run(run_index);
            if run.ink_bounds.is_empty() {
                continue;
            }
            let mut effect = run.context.effect;
            while !effect.is_none() {
                if let Some(space_of_node) = space_by_effect_index[effect.0 as usize] {
                    let reach_in_space_of_node = if space_of_run(run_index) == space_of_node {
                        reach_of_run
                    } else {
                        let geometry = &self.geometries[space_of_node.0];
                        let drawn_within = (!tables.context_moves_within_space(tree, run.context, space_of_node))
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
                effect = tree.effect_nodes[effect.0 as usize].parent;
            }
        }
        space_by_effect_index
            .into_iter()
            .zip(reach_by_effect_index)
            .map(|(space, reach)| space.map(|space| NodeOfEffectHoldingContentOfSeveralSpaces { space, reach }))
            .collect()
    }
}
