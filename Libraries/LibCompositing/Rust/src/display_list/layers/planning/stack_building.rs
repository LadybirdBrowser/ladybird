/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Builds the layer stack of a plan from a `ListPlacement`: its placement nodes, the bands each node's records are
//! cut into, and the barrier cuts within each band. `assemble_plan` runs four steps:
//!
//! 1. `add_nodes_of_run_groups` creates placement nodes for the viewport, each run group, and each effect holding
//!    content of several spaces.
//! 2. `limit_reach_of_moving_space_nodes_to_content_swept_over_how_they_move` tightens the parent-space reach of
//!    sticky and animated-transform nodes to their swept content bounds.
//! 3. `cut_into_bands` assigns record stretches to bands in paint order, creating nodes for remaining composited
//!    effects when their first stretch is reached.
//! 4. `emit_band` serializes the bands and computes each cut's painted-layer reach.
//!
//! If any step finds an obstacle that prevents layering, `assemble_plan` returns `Err(WhyListIsOneLayer)` so the
//! list falls back to a single full-replay layer.

use super::placing::WhatPlacingCarriesIntoPlan;
use super::raster_spaces_for_placing::rect_swept_over_translations;
use super::{LayerStackInputs, ListPlacement, PlacedEffect, PlacedEffectIndex, PlacedRecordStretch};
use crate::display_list::commands::EffectNodeIndex;
use crate::display_list::layers::wire::plan_holds_more_than_compositor_decodes;
use crate::display_list::layers::{
    BandOfPlan, BarrierCut, BarrierOfPlan, CutOfPlan, LayerIndex, LayeredPlan, LayeringObstacles,
    MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS, NodeOfPlan, PlacementNodeIndex, WhyListIsOneLayer,
};
use crate::display_list::placement::{CompositeClip, RasterSpace, RasterSpaceAnchorKind, RasterSpaceIndex};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{ListPosition, ListSpan};
use crate::display_list::tiles::{CellRange, reaches_too_many_cells_to_follow_one_by_one, tile_coords_touching};
use crate::visual_context::EffectNodeData;
use libgfx_rust::IntRect;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RecordStretchIndex(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct BandBeingBuiltIndex(usize);

struct BandBeingBuilt {
    placement_node_index: PlacementNodeIndex,
    barriers: Vec<BarrierBeingBuilt>,
    own_record_stretch_indices: Vec<RecordStretchIndex>,
    first_record_stretch_index: RecordStretchIndex,
    root_group_reach_so_far: Reach<IntRect>,
}

#[derive(Clone, Copy)]
enum BarrierBeingBuilt {
    Media {
        record_stretch_index: RecordStretchIndex,
    },
    NestedNodeBand {
        band_being_built_index: BandBeingBuiltIndex,
    },
}

// Calls `for_layer_and_part_of_reach` with each layer that records of a band at `record_position` go into, and the part
// of `reach` they go into it in: per tile, the layer above the last of `cuts` painted before them that cuts the tile, or
// where they reach too many tiles to follow one by one, each layer above a cut painted before them, and the layer below
// all cuts unless one of those cuts every tile, in all of `reach`.
pub(super) fn for_each_layer_records_go_into(
    cuts: &[BarrierCut],
    layer_below_all_cuts: LayerIndex,
    record_position: ListPosition,
    reach: IntRect,
    mut for_layer_and_part_of_reach: impl FnMut(LayerIndex, IntRect),
) {
    let count_of_cuts_painted_before = cuts
        .iter()
        .take_while(|cut| cut.barrier_first_record_position <= record_position)
        .count();
    let cuts_painted_before = &cuts[..count_of_cuts_painted_before];
    if cuts_painted_before.is_empty() || reaches_too_many_cells_to_follow_one_by_one(reach) {
        let cells_reached = CellRange::touched_by(reach);
        let a_cut_painted_before_cuts_every_cell_reached = cuts_painted_before.iter().any(|cut| match cut.cut_reach {
            Reach::Anywhere => true,
            Reach::Within(cut_rect) => CellRange::touched_by(cut_rect).holds_every_cell_of(cells_reached),
            Reach::Nothing => false,
        });
        if !a_cut_painted_before_cuts_every_cell_reached {
            for_layer_and_part_of_reach(layer_below_all_cuts, reach);
        }
        for cut in cuts_painted_before {
            for_layer_and_part_of_reach(cut.layer_above_cut, reach);
        }
        return;
    }
    for coord in tile_coords_touching(reach) {
        let cell = coord.cell_rect();
        let layer_in_cell = cuts_painted_before
            .iter()
            .rev()
            .find(|cut| cut.cuts_cell(cell))
            .map_or(layer_below_all_cuts, |cut| cut.layer_above_cut);
        for_layer_and_part_of_reach(layer_in_cell, reach.intersected(cell));
    }
}

#[derive(Clone, Copy)]
enum WhereEffectIsApplied {
    /// Baked into the tiles of the layer receiving its content.
    InTiles,
    /// Applied by the compositor around the layers of its own placement node.
    InCompositedNode(PlacementNodeIndex),
}

struct StackBeingBuilt<'a> {
    placement: &'a ListPlacement,
    spaces: &'a [RasterSpace],
    nodes: Vec<NodeOfPlan>,
    node_of_run_group: Vec<PlacementNodeIndex>,
    children_of_node: Vec<Vec<PlacementNodeIndex>>,
    bands_being_built: Vec<BandBeingBuilt>,
    /// Per node, the band that the next records of the node go into, if the node has one open.
    open_band_by_node_index: Vec<Option<BandBeingBuiltIndex>>,
    composited_nodes_whose_bands_may_be_open: Vec<PlacementNodeIndex>,
    where_placed_effect_is_applied_once_decided: Vec<Option<WhereEffectIsApplied>>,
    composited_effects_around_node_by_node_index: Vec<usize>,
    innermost_composited_node_around_by_node_index: Vec<Option<PlacementNodeIndex>>,
}

impl StackBeingBuilt<'_> {
    fn add_node(&mut self, node: NodeOfPlan) -> PlacementNodeIndex {
        let parent_index = node.parent_index;
        let composited_effects_around_parent = parent_index.map_or(0, |parent_index| {
            self.composited_effects_around_node_by_node_index[parent_index.0]
        });
        self.composited_effects_around_node_by_node_index
            .push(composited_effects_around_parent + usize::from(node.composited_effect.is_some()));
        let innermost_composited_node_around = parent_index.and_then(|parent_index| {
            if self.nodes[parent_index.0].composited_effect.is_some() {
                Some(parent_index)
            } else {
                self.innermost_composited_node_around_by_node_index[parent_index.0]
            }
        });
        self.innermost_composited_node_around_by_node_index
            .push(innermost_composited_node_around);
        self.nodes.push(node);
        self.children_of_node.push(Vec::new());
        self.open_band_by_node_index.push(None);
        let node_index = PlacementNodeIndex(self.nodes.len() - 1);
        if let Some(parent_index) = parent_index {
            self.children_of_node[parent_index.0].push(node_index);
        }
        node_index
    }

    // The node of the space composited within the clips inside the composited node `container`, or outside every
    // composited node where there is none, with the nodes of the spaces between them. The space of a container holds
    // the space of each node inside it.
    fn find_or_add_node_inside(
        &mut self,
        container: Option<PlacementNodeIndex>,
        raster_space_index: RasterSpaceIndex,
        composite_clips: &[CompositeClip],
    ) -> PlacementNodeIndex {
        let space_of_container = container.map(|container| self.nodes[container.0].raster_space_index);
        if let Some(container) = container
            && space_of_container == Some(raster_space_index)
            && self.nodes[container.0].composite_clips == composite_clips
        {
            return container;
        }
        if let Some(existing_node_index) = (0..self.nodes.len()).find(|&index| {
            let node = &self.nodes[index];
            node.raster_space_index == raster_space_index
                && node.composite_clips == composite_clips
                && node.composited_effect.is_none()
                && self.innermost_composited_node_around_by_node_index[index] == container
        }) {
            return PlacementNodeIndex(existing_node_index);
        }
        let spaces = self.spaces;
        let (parent_index, reach_in_parent_node) = if space_of_container == Some(raster_space_index) {
            // Composited within clips the container is not.
            (container, Reach::Anywhere)
        } else if raster_space_index == RasterSpaceIndex::VIEWPORT {
            debug_assert!(
                container.is_none(),
                "the space of a container holds the spaces of the nodes inside it"
            );
            (None, Reach::Anywhere)
        } else {
            let parent_space = spaces[raster_space_index.0].parent_index;
            let reach_in_parent_node = composite_clips
                .iter()
                .filter(|clip| clip.raster_space_index == parent_space)
                .map(|clip| clip.rect)
                .reduce(|bounds, rect| bounds.intersected(rect))
                .map_or(Reach::Anywhere, Reach::Within);
            let composite_clips_of_parent_node: Vec<CompositeClip> = composite_clips
                .iter()
                .filter(|clip| clip.raster_space_index != parent_space)
                .copied()
                .collect();
            (
                Some(self.find_or_add_node_inside(container, parent_space, &composite_clips_of_parent_node)),
                reach_in_parent_node,
            )
        };
        self.add_node(NodeOfPlan {
            raster_space_index,
            composite_clips: composite_clips.to_vec(),
            composited_effect: None,
            parent_index,
            reach_in_parent_node,
        })
    }

    fn add_composited_node_inside(
        &mut self,
        parent_index: PlacementNodeIndex,
        effect: EffectNodeIndex,
        reach_in_parent_node: Reach<IntRect>,
    ) -> PlacementNodeIndex {
        let parent_node = &self.nodes[parent_index.0];
        let composited_node = NodeOfPlan {
            raster_space_index: parent_node.raster_space_index,
            composite_clips: parent_node.composite_clips.clone(),
            composited_effect: Some(effect),
            parent_index: Some(parent_index),
            reach_in_parent_node,
        };
        self.add_node(composited_node)
    }

    // The composited node of a placed effect that holds content of several spaces, in the node of its space inside the
    // node of the one around it, if there is one. Each is added before the stack is cut into bands.
    fn node_of_effect_holding_content_of_several_spaces(
        &mut self,
        placed_effect_index: PlacedEffectIndex,
    ) -> Result<PlacementNodeIndex, WhyListIsOneLayer> {
        if let Some(WhereEffectIsApplied::InCompositedNode(node_index)) =
            self.where_placed_effect_is_applied_once_decided[placed_effect_index.0]
        {
            return Ok(node_index);
        }
        let placed_effect = self.placement.placed_effects[placed_effect_index.0];
        let space = placed_effect
            .space_of_node_holding_content_of_several_spaces
            .expect("the effect holds content of several spaces");
        // Every placed effect around it holds content of several spaces too.
        let container = match placed_effect.placed_effect_around_index {
            Some(placed_effect_around_index) => {
                Some(self.node_of_effect_holding_content_of_several_spaces(placed_effect_around_index)?)
            }
            None => None,
        };
        let parent_index = self.find_or_add_node_inside(container, space, &[]);
        if self.composited_effects_around_node_by_node_index[parent_index.0] >= MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS {
            return Err(WhyListIsOneLayer::CompositedEffectsNestTooDeep);
        }
        let draw_and_read_reach = self.draw_and_read_reach_of_placed_effect(placed_effect_index);
        let node_index = self.add_composited_node_inside(parent_index, placed_effect.effect, draw_and_read_reach);
        self.where_placed_effect_is_applied_once_decided[placed_effect_index.0] =
            Some(WhereEffectIsApplied::InCompositedNode(node_index));
        Ok(node_index)
    }

    // Creates the root viewport node and a placement node for each run group (nested inside the composited node of
    // any enclosing multi-space effect).
    fn add_nodes_of_run_groups(&mut self) -> Result<(), WhyListIsOneLayer> {
        let placement = self.placement;
        self.find_or_add_node_inside(None, RasterSpaceIndex::VIEWPORT, &[]);
        let placed_effect_index_by_effect_holding_content_of_several_spaces: HashMap<_, _> = placement
            .placed_effects
            .iter()
            .enumerate()
            .filter(|(_, placed_effect)| placed_effect.space_of_node_holding_content_of_several_spaces.is_some())
            .map(|(index, placed_effect)| (placed_effect.effect, PlacedEffectIndex(index)))
            .collect();
        for run_group in &placement.run_groups {
            let container = match run_group.inside_effect_holding_content_of_several_spaces {
                Some(effect) => Some(self.node_of_effect_holding_content_of_several_spaces(
                    placed_effect_index_by_effect_holding_content_of_several_spaces[&effect],
                )?),
                None => None,
            };
            let node_index =
                self.find_or_add_node_inside(container, run_group.raster_space_index, &run_group.composite_clips);
            self.node_of_run_group.push(node_index);
        }
        Ok(())
    }

    fn placed_effects_around_stretch_outermost_first(&self, stretch: &PlacedRecordStretch) -> Vec<PlacedEffectIndex> {
        let mut placed_effects_around_stretch: Vec<PlacedEffectIndex> =
            std::iter::successors(stretch.placed_effect_index, |&placed_effect_index| {
                self.placement.placed_effects[placed_effect_index.0].placed_effect_around_index
            })
            .collect();
        placed_effects_around_stretch.reverse();
        placed_effects_around_stretch
    }

    fn reach_of_stretch_with_what_effects_around_it_read(&self, stretch: &PlacedRecordStretch) -> Reach<IntRect> {
        self.placed_effects_around_stretch_outermost_first(stretch)
            .into_iter()
            .fold(Reach::Within(stretch.reach), |reach, placed_effect_index| {
                reach.united(self.placement.placed_effects[placed_effect_index.0].backdrop_read_reach)
            })
    }

    fn draw_and_read_reach_of_placed_effect(&self, placed_effect_index: PlacedEffectIndex) -> Reach<IntRect> {
        let placed_effect = &self.placement.placed_effects[placed_effect_index.0];
        Reach::Within(placed_effect.reach).united(placed_effect.backdrop_read_reach)
    }

    // A node of a space whose anchor the compositor animates reaches only where its content can show wherever the
    // animation takes it, and a node of a sticky box only where its content, with the nodes of the spaces in it, can
    // show wherever the box is held. Nodes come after the nodes they are in, so a walk from the last node sees the final
    // reach of each node before the node it is in.
    fn limit_reach_of_moving_space_nodes_to_content_swept_over_how_they_move(
        &mut self,
        swept_reach_in_parent_space_by_space_index: &[Option<IntRect>],
    ) {
        let (placement, spaces) = (self.placement, self.spaces);
        let mut content_reach_by_node_index = vec![Reach::Nothing; self.nodes.len()];
        for stretch in &placement.record_stretches {
            let node_index = self.node_of_run_group[stretch.run_group_index.0];
            content_reach_by_node_index[node_index.0] = content_reach_by_node_index[node_index.0]
                .united(self.reach_of_stretch_with_what_effects_around_it_read(stretch));
        }
        for node_index in (0..self.nodes.len()).rev() {
            let node = &mut self.nodes[node_index];
            if node.composited_effect.is_some() {
                if let Some(parent_index) = node.parent_index {
                    content_reach_by_node_index[parent_index.0] =
                        content_reach_by_node_index[parent_index.0].united(node.reach_in_parent_node);
                }
                continue;
            }
            if let Some(Some(swept_reach)) = swept_reach_in_parent_space_by_space_index.get(node.raster_space_index.0) {
                node.reach_in_parent_node = node.reach_in_parent_node.limited_to(*swept_reach);
            }
            let raster_space = &spaces[node.raster_space_index.0];
            if matches!(raster_space.anchor_kind, RasterSpaceAnchorKind::StickyBox { .. })
                && let Reach::Within(content_reach) = content_reach_by_node_index[node_index]
            {
                let content_reach_swept_over_offset_range = rect_swept_over_translations(
                    content_reach,
                    raster_space.lowest_anchor_translation,
                    raster_space.highest_anchor_translation,
                );
                node.reach_in_parent_node = node
                    .reach_in_parent_node
                    .limited_to(content_reach_swept_over_offset_range);
            }
            if let Some(parent_index) = node.parent_index {
                let reach_in_parent_node = node.reach_in_parent_node;
                content_reach_by_node_index[parent_index.0] =
                    content_reach_by_node_index[parent_index.0].united(reach_in_parent_node);
            }
        }
    }

    fn path_from_root_to(&self, mut node_index: PlacementNodeIndex) -> Vec<PlacementNodeIndex> {
        let mut path = vec![node_index];
        while let Some(parent_index) = self.nodes[node_index.0].parent_index {
            path.push(parent_index);
            node_index = parent_index;
        }
        path.reverse();
        path
    }

    fn open_band(
        &mut self,
        placement_node_index: PlacementNodeIndex,
        first_record_stretch_index: RecordStretchIndex,
    ) -> BandBeingBuiltIndex {
        self.bands_being_built.push(BandBeingBuilt {
            placement_node_index,
            barriers: Vec::new(),
            own_record_stretch_indices: Vec::new(),
            first_record_stretch_index,
            root_group_reach_so_far: Reach::Nothing,
        });
        let band_being_built_index = BandBeingBuiltIndex(self.bands_being_built.len() - 1);
        self.open_band_by_node_index[placement_node_index.0] = Some(band_being_built_index);
        if self.nodes[placement_node_index.0].composited_effect.is_some() {
            self.composited_nodes_whose_bands_may_be_open.push(placement_node_index);
        }
        band_being_built_index
    }

    fn reach_can_meet_tiles(
        &self,
        node_of_reach: PlacementNodeIndex,
        reach_in_node: Reach<IntRect>,
        path_from_root_to_node_of_tiles: &[PlacementNodeIndex],
        tiles_in_node: IntRect,
    ) -> bool {
        if reach_in_node == Reach::Nothing {
            return false;
        }
        let path_from_root_to_node_of_reach = self.path_from_root_to(node_of_reach);
        let length_of_shared_path = path_from_root_to_node_of_reach
            .iter()
            .zip(path_from_root_to_node_of_tiles)
            .take_while(|(first, second)| first == second)
            .count();
        let reach_in_lowest_shared_node = match path_from_root_to_node_of_reach.get(length_of_shared_path) {
            Some(&child_of_lowest_shared_node) => self.nodes[child_of_lowest_shared_node.0].reach_in_parent_node,
            None => reach_in_node,
        };
        let tiles_in_lowest_shared_node = match path_from_root_to_node_of_tiles.get(length_of_shared_path) {
            Some(&child_of_lowest_shared_node) => self.nodes[child_of_lowest_shared_node.0].reach_in_parent_node,
            None => Reach::Within(tiles_in_node),
        };
        reach_in_lowest_shared_node.meets(tiles_in_lowest_shared_node)
    }

    fn reader_painted_next_finds_all_it_reads_in_own_layer(
        &self,
        reader_node: PlacementNodeIndex,
        read_tiles: IntRect,
    ) -> bool {
        let open_band_of_reader_node = self.open_band_by_node_index[reader_node.0];
        let path_from_root_to_reader_node = self.path_from_root_to(reader_node);
        let another_band_shows_root_group_in_read_tiles =
            self.bands_being_built.iter().enumerate().any(|(index, band)| {
                Some(BandBeingBuiltIndex(index)) != open_band_of_reader_node
                    && self.reach_can_meet_tiles(
                        band.placement_node_index,
                        band.root_group_reach_so_far,
                        &path_from_root_to_reader_node,
                        read_tiles,
                    )
            });
        if another_band_shows_root_group_in_read_tiles {
            return false;
        }
        let Some(open_band_of_reader_node) = open_band_of_reader_node else {
            return true;
        };
        self.bands_being_built[open_band_of_reader_node.0]
            .barriers
            .iter()
            .all(|barrier| {
                let reach_of_barrier = match *barrier {
                    BarrierBeingBuilt::Media { record_stretch_index } => {
                        Reach::Within(self.placement.record_stretches[record_stretch_index.0].reach)
                    }
                    BarrierBeingBuilt::NestedNodeBand { band_being_built_index } => {
                        let nested_node_index = self.bands_being_built[band_being_built_index.0].placement_node_index;
                        self.nodes[nested_node_index.0].reach_in_parent_node
                    }
                };
                !reach_of_barrier.touches(read_tiles)
            })
    }

    // Borrows only the two fields it touches so callers can iterate other fields of `self` at the same time.
    fn close_bands_of_node_and_nodes_inside(
        children_of_node: &[Vec<PlacementNodeIndex>],
        open_band_by_node_index: &mut [Option<BandBeingBuiltIndex>],
        node_index: PlacementNodeIndex,
    ) {
        let mut nodes_to_close = vec![node_index];
        while let Some(node_index) = nodes_to_close.pop() {
            open_band_by_node_index[node_index.0] = None;
            nodes_to_close.extend_from_slice(&children_of_node[node_index.0]);
        }
    }

    fn placed_effect_is_composited(
        &self,
        placed_effect: &PlacedEffect,
        node_of_first_stretch_painted_next: PlacementNodeIndex,
    ) -> bool {
        if placed_effect.why_composited_regardless_of_layer_content.is_some() {
            return true;
        }
        let finds_all_it_reads_in_own_layer = match placed_effect.backdrop_read_reach {
            Reach::Nothing => true,
            Reach::Within(backdrop_read_rect) => self.reader_painted_next_finds_all_it_reads_in_own_layer(
                node_of_first_stretch_painted_next,
                CellRange::touched_by(backdrop_read_rect).rect(),
            ),
            Reach::Anywhere => false,
        };
        !finds_all_it_reads_in_own_layer
    }

    // Decides how `placed_effect_index` is applied when its first stretch is about to be painted into `node_index`,
    // creating its composited child node if needed.
    fn decide_where_placed_effect_is_applied(
        &mut self,
        placed_effect_index: PlacedEffectIndex,
        node_index: PlacementNodeIndex,
    ) -> Result<WhereEffectIsApplied, WhyListIsOneLayer> {
        let placed_effect = self.placement.placed_effects[placed_effect_index.0];
        if !self.placed_effect_is_composited(&placed_effect, node_index) {
            return Ok(WhereEffectIsApplied::InTiles);
        }
        if self.composited_effects_around_node_by_node_index[node_index.0] >= MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS {
            return Err(WhyListIsOneLayer::CompositedEffectsNestTooDeep);
        }
        // Media and animations get no layer inside an effect the compositor cannot composite, but an effect that reads
        // what is below its layer can still make one composited.
        if let Some(why) =
            self.placement.why_compositor_cannot_composite_by_effect_index[placed_effect.effect.0 as usize]
        {
            return Err(WhyListIsOneLayer::EffectTheCompositorCannotCompositeIsComposited(why));
        }
        let draw_and_read_reach = self.draw_and_read_reach_of_placed_effect(placed_effect_index);
        Ok(WhereEffectIsApplied::InCompositedNode(self.add_composited_node_inside(
            node_index,
            placed_effect.effect,
            draw_and_read_reach,
        )))
    }

    // Returns the placement node for `stretch`: starts at the stretch's run-group node and walks down through
    // enclosing composited effects, stopping at the first placed effect that stays in tiles.
    fn node_of_stretch(&mut self, stretch: &PlacedRecordStretch) -> Result<PlacementNodeIndex, WhyListIsOneLayer> {
        let mut node_index = self.node_of_run_group[stretch.run_group_index.0];
        for placed_effect_index in self.placed_effects_around_stretch_outermost_first(stretch) {
            if self.placement.placed_effects[placed_effect_index.0]
                .space_of_node_holding_content_of_several_spaces
                .is_some()
            {
                continue;
            }
            let where_effect_is_applied = match self.where_placed_effect_is_applied_once_decided[placed_effect_index.0]
            {
                Some(where_effect_is_applied) => where_effect_is_applied,
                None => {
                    let where_effect_is_applied =
                        self.decide_where_placed_effect_is_applied(placed_effect_index, node_index)?;
                    self.where_placed_effect_is_applied_once_decided[placed_effect_index.0] =
                        Some(where_effect_is_applied);
                    where_effect_is_applied
                }
            };
            match where_effect_is_applied {
                WhereEffectIsApplied::InCompositedNode(composited_node_index) => node_index = composited_node_index,
                WhereEffectIsApplied::InTiles => break,
            }
        }
        Ok(node_index)
    }

    // Records that blend with the root group read what is below them where they draw.
    fn records_blending_with_root_group_find_all_they_read_in_own_layer(
        &self,
        stretch: &PlacedRecordStretch,
        node_of_stretch: PlacementNodeIndex,
    ) -> bool {
        match self.placement.run_groups[stretch.run_group_index.0].reach_read_by_records_blending_with_root_group {
            Reach::Nothing => true,
            Reach::Within(read_rect) => self.reader_painted_next_finds_all_it_reads_in_own_layer(
                node_of_stretch,
                CellRange::touched_by(stretch.reach.united(read_rect)).rect(),
            ),
            Reach::Anywhere => false,
        }
    }

    // A replay of the list composites an effect anew wherever content outside it is painted, so the bands of its node
    // end at each stretch outside the node.
    fn close_bands_of_composited_nodes_not_on(&mut self, path_from_root_to_node_of_stretch: &[PlacementNodeIndex]) {
        self.composited_nodes_whose_bands_may_be_open
            .retain(|node| self.open_band_by_node_index[node.0].is_some());
        for &composited_node_index in &self.composited_nodes_whose_bands_may_be_open {
            if self.open_band_by_node_index[composited_node_index.0].is_some()
                && !path_from_root_to_node_of_stretch.contains(&composited_node_index)
            {
                Self::close_bands_of_node_and_nodes_inside(
                    &self.children_of_node,
                    &mut self.open_band_by_node_index,
                    composited_node_index,
                );
            }
        }
    }

    // Places `stretch` along the path from the root node to its target node. Along the way, any sibling child node
    // whose reach overlaps the stretch's reach has its open bands closed, and any ancestor on the path without an open
    // band opens a new one (recorded as a barrier in its parent's band). At the target node, placed media is added as
    // a barrier and ordinary records are appended to the band.
    fn put_stretch_into_bands_along(
        &mut self,
        path_from_root_to_node_of_stretch: &[PlacementNodeIndex],
        stretch_index: RecordStretchIndex,
        stretch: &PlacedRecordStretch,
    ) {
        for depth in 0..path_from_root_to_node_of_stretch.len() {
            let node_on_path = path_from_root_to_node_of_stretch[depth];
            let open_band_of_node_on_path =
                self.open_band_by_node_index[node_on_path.0].expect("the bands along the path of a stretch are open");
            let next_node_on_path = path_from_root_to_node_of_stretch.get(depth + 1).copied();
            let reach_of_stretch_in_node_on_path = match next_node_on_path {
                Some(next_node) => self.nodes[next_node.0].reach_in_parent_node,
                None => Reach::Within(stretch.reach),
            };
            for &other_child in &self.children_of_node[node_on_path.0] {
                if Some(other_child) == next_node_on_path || self.open_band_by_node_index[other_child.0].is_none() {
                    continue;
                }
                if reach_of_stretch_in_node_on_path.meets(self.nodes[other_child.0].reach_in_parent_node) {
                    Self::close_bands_of_node_and_nodes_inside(
                        &self.children_of_node,
                        &mut self.open_band_by_node_index,
                        other_child,
                    );
                }
            }
            match next_node_on_path {
                Some(next_node) if self.open_band_by_node_index[next_node.0].is_none() => {
                    let band_being_built_index = self.open_band(next_node, stretch_index);
                    self.bands_being_built[open_band_of_node_on_path.0]
                        .barriers
                        .push(BarrierBeingBuilt::NestedNodeBand { band_being_built_index });
                }
                Some(_) => {}
                None if stretch.placed_media_index.is_some() => {
                    self.bands_being_built[open_band_of_node_on_path.0]
                        .barriers
                        .push(BarrierBeingBuilt::Media {
                            record_stretch_index: stretch_index,
                        });
                }
                None => self.bands_being_built[open_band_of_node_on_path.0]
                    .own_record_stretch_indices
                    .push(stretch_index),
            }
        }
    }

    fn cut_into_bands(&mut self) -> Result<(), WhyListIsOneLayer> {
        let placement = self.placement;
        self.open_band(PlacementNodeIndex(0), RecordStretchIndex(0));
        for (index, stretch) in placement.record_stretches.iter().enumerate() {
            if stretch.reach.is_empty() {
                continue;
            }
            let node_of_stretch = self.node_of_stretch(stretch)?;
            if !self.records_blending_with_root_group_find_all_they_read_in_own_layer(stretch, node_of_stretch) {
                return Err(WhyListIsOneLayer::RecordsBlendWithWhatOtherLayersHoldBelowThem);
            }
            let path_from_root_to_node_of_stretch = self.path_from_root_to(node_of_stretch);
            self.close_bands_of_composited_nodes_not_on(&path_from_root_to_node_of_stretch);
            self.put_stretch_into_bands_along(&path_from_root_to_node_of_stretch, RecordStretchIndex(index), stretch);
            if placement.run_groups[stretch.run_group_index.0].paints_within_root_group {
                let open_band_of_stretch = self.open_band_by_node_index[node_of_stretch.0]
                    .expect("the band of a stretch is open once it is placed");
                let band_of_stretch = &mut self.bands_being_built[open_band_of_stretch.0];
                band_of_stretch.root_group_reach_so_far = band_of_stretch
                    .root_group_reach_so_far
                    .united(Reach::Within(stretch.reach));
            }
        }
        Ok(())
    }

    // Puts the band into `bands`, and after it the bands nested in it, in the order of a walk that enters a nested band
    // at its barrier.
    fn emit_band(&mut self, band_being_built_index: BandBeingBuiltIndex, bands: &mut Vec<BandOfPlan>) {
        let placement = self.placement;
        let band_being_built = &mut self.bands_being_built[band_being_built_index.0];
        let placement_node_index = band_being_built.placement_node_index;
        let own_record_stretch_indices = std::mem::take(&mut band_being_built.own_record_stretch_indices);
        let barriers = std::mem::take(&mut band_being_built.barriers);
        let band_position = bands.len();
        bands.push(BandOfPlan {
            placement_node_index,
            record_spans: Vec::new(),
            reach_of_layer_below_all_cuts: IntRect::default(),
            cuts: Vec::new(),
        });
        // Here a layer index counts the band's painted layers: the one below all cuts, then the one above each cut.
        let mut cuts = Vec::with_capacity(barriers.len());
        let mut barriers_of_plan = Vec::with_capacity(barriers.len());
        for barrier in barriers {
            let (barrier_of_plan, barrier_first_record_position, cut_reach) = match barrier {
                BarrierBeingBuilt::Media { record_stretch_index } => {
                    let media_stretch = &placement.record_stretches[record_stretch_index.0];
                    let media = &placement.placed_media[media_stretch
                        .placed_media_index
                        .expect("a media barrier is a media stretch")
                        .0];
                    let barrier_of_plan = BarrierOfPlan::Media {
                        content: media.content,
                        ordinal: media.ordinal,
                        record_span: media_stretch.record_span,
                        reach: media_stretch.reach,
                        cuts_band: media.cuts_band,
                    };
                    let cut_reach = if media.cuts_band {
                        Reach::Within(media_stretch.reach)
                    } else {
                        Reach::Nothing
                    };
                    (barrier_of_plan, media_stretch.record_span.begin, cut_reach)
                }
                BarrierBeingBuilt::NestedNodeBand {
                    band_being_built_index: nested_band_being_built_index,
                } => {
                    let nested_band = &self.bands_being_built[nested_band_being_built_index.0];
                    let first_record_position_of_nested_band = placement.record_stretches
                        [nested_band.first_record_stretch_index.0]
                        .record_span
                        .begin;
                    let cut_reach = self.nodes[nested_band.placement_node_index.0].reach_in_parent_node;
                    self.emit_band(nested_band_being_built_index, bands);
                    (
                        BarrierOfPlan::NestedBand,
                        first_record_position_of_nested_band,
                        cut_reach,
                    )
                }
            };
            cuts.push(BarrierCut {
                barrier_first_record_position,
                cut_reach,
                layer_above_cut: LayerIndex(cuts.len() + 1),
            });
            barriers_of_plan.push(barrier_of_plan);
        }

        // A record draws nothing past the reach of its stretch, so the layers it is replayed into anywhere else stay
        // empty.
        let mut reach_of_painted_layers = vec![IntRect::default(); cuts.len() + 1];
        let mut record_spans: Vec<ListSpan> = Vec::with_capacity(own_record_stretch_indices.len());
        for &stretch_index in &own_record_stretch_indices {
            let stretch = &placement.record_stretches[stretch_index.0];
            let stretch_span = stretch.record_span;
            for_each_layer_records_go_into(
                &cuts,
                LayerIndex(0),
                stretch_span.begin,
                stretch.reach,
                |layer, part_of_reach| {
                    reach_of_painted_layers[layer.0] = reach_of_painted_layers[layer.0].united(part_of_reach);
                },
            );
            match record_spans.last_mut() {
                Some(last) if last.end == stretch_span.begin => last.end = stretch_span.end,
                _ => record_spans.push(stretch_span),
            }
        }
        let band = &mut bands[band_position];
        band.record_spans = record_spans;
        band.reach_of_layer_below_all_cuts = reach_of_painted_layers[0];
        band.cuts = barriers_of_plan
            .into_iter()
            .zip(&reach_of_painted_layers[1..])
            .map(|(barrier, &reach_of_layer_above_cut)| CutOfPlan {
                barrier,
                reach_of_layer_above_cut,
            })
            .collect();
    }
}

// The plan of the stack, or the first reason found while the stack is cut into bands why the list goes as one layer
// after all.
pub(super) fn assemble_plan(
    inputs: &LayerStackInputs<'_>,
    placement: &ListPlacement,
    carried_into_plan: WhatPlacingCarriesIntoPlan,
    spaces: &[RasterSpace],
    layering_obstacles: &LayeringObstacles,
) -> Result<LayeredPlan, WhyListIsOneLayer> {
    let WhatPlacingCarriesIntoPlan {
        swept_reach_in_parent_space_by_space_index,
        tiles_hold_content_moving_within_space_by_space_index,
        reach_of_animated_content,
    } = carried_into_plan;
    let mut stack_being_built = StackBeingBuilt {
        placement,
        spaces,
        nodes: Vec::new(),
        node_of_run_group: Vec::new(),
        children_of_node: Vec::new(),
        bands_being_built: Vec::new(),
        open_band_by_node_index: Vec::new(),
        composited_nodes_whose_bands_may_be_open: Vec::new(),
        where_placed_effect_is_applied_once_decided: vec![None; placement.placed_effects.len()],
        composited_effects_around_node_by_node_index: Vec::new(),
        innermost_composited_node_around_by_node_index: Vec::new(),
    };
    stack_being_built.add_nodes_of_run_groups()?;
    stack_being_built.limit_reach_of_moving_space_nodes_to_content_swept_over_how_they_move(
        &swept_reach_in_parent_space_by_space_index,
    );
    stack_being_built.cut_into_bands()?;
    if layering_obstacles.sorts_planes_by_depth
        && contexts_sorting_planes_by_depth_hold_effects_their_tiles_cannot_replay(
            inputs,
            placement,
            &stack_being_built.nodes,
        )
    {
        return Err(WhyListIsOneLayer::SortingContext3D);
    }
    let mut bands = Vec::with_capacity(stack_being_built.bands_being_built.len());
    stack_being_built.emit_band(BandBeingBuiltIndex(0), &mut bands);

    let plan = LayeredPlan {
        nodes: stack_being_built.nodes,
        bands,
        tiles_hold_content_moving_within_space_by_space_index,
        swept_reach_in_parent_space_by_space_index,
        reach_of_animated_content,
    };
    if plan_holds_more_than_compositor_decodes(&plan) {
        return Err(WhyListIsOneLayer::PlanHoldsMoreThanCompositorDecodes);
    }
    Ok(plan)
}

// A 3D sorting context that sorts its planes by depth is placed whole into the tiles of one band, which replay it
// whole, as sorting its planes reads all of them. That holds only where nothing inside it is composited apart from it
// or reads what another layer can hold below it. An effect that blends within a group of its own reads only what the
// group draws below it, which the tiles replay with the context.
fn contexts_sorting_planes_by_depth_hold_effects_their_tiles_cannot_replay(
    inputs: &LayerStackInputs<'_>,
    placement: &ListPlacement,
    nodes: &[NodeOfPlan],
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
        .chain(nodes.iter().filter_map(|node| node.composited_effect))
        .any(|effect| effect_holds_run_sorted_by_depth_by_effect_index[effect.0 as usize])
}
