/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Plans the layers of a display list. WebContent's Paint thread plans them and sends the plan to the compositor. The
//! compositor takes a plan as it is, once the plan passes the checks of its wire form, and never plans.
//!
//! A plan is made in four steps:
//!
//! 1. `raster_spaces_for_placing` makes the raster spaces that the tree offers, and the geometry of each. A space is
//!    anchored at the viewport, a scroller, a sticky box, or a node whose transform the compositor animates.
//! 2. `placing` puts each part of the list into one of those spaces. It produces a `ListPlacement` (defined in
//!    `list_placement`) along with per-space and per-animation reach metadata. Its modules, in the order in which
//!    `place_list` first reaches them:
//!    - `effects_holding_several_spaces` finds group effects that can be composited around content in multiple spaces.
//!    - `run_groups` gives each run group its space, its composite clips and its reach.
//!    - `media` gives canvases, videos, nested contexts, carets and scroll bars layers of their own.
//!    - `composited_effects` computes backdrop reads and decides which effects the compositor must composite.
//!    - `animated_content` computes the regions where each visual animation can change pixels.
//!
//!    `placing` then merges consecutive compatible runs into record stretches. `placement_tables` tells the steps
//!    which spaces can raster a visual context.
//! 3. `stack_building` makes the placement nodes, cuts the stretches of each node into bands, and cuts each band at
//!    its barriers, producing the plan sent to the compositor.
//! 4. `LayerStack::of_plan_passing_checks` builds and validates the `LayerStack` from the plan using the same checks
//!    the compositor runs.
//!
//! A list that cannot be layered falls back to a single layer that replays the whole list, with a `WhyListIsOneLayer`
//! giving the reason. If a plan exceeds the compositor's wire limits and has more canvas, video and nested-context
//! layers than a single band's cut budget, planning retries once with that cap applied. `lines_of_plan` formats a plan
//! for layer dumps and the debug overlay.
//!
//! A nested node's band closes whenever later content outside that node can overlap the band, so stacking layers in
//! barrier paint order preserves the display list's pixel order as long as nothing inside a layer reads below it.
//! Accordingly, a backdrop filter or blend that finds everything it reads within its own layer stays in tiles, while
//! one that reads across layers gets its own composited node so the compositor applies the effect over the layers
//! below. Effects whose opacity or filter the compositor animates also get composited nodes so animation samples
//! update compositing rather than re-rastering tiles.

use super::wire::CANVAS_VIDEO_AND_NESTED_CONTEXT_LAYERS_A_BAND_LEAVES_CUTS_FOR;
use super::{LayerStack, LayeringObstacles, StackOnWire, WhyListIsOneLayer};
use crate::display_list::placement::RasterSpace;
use crate::display_list::storage::DisplayListStorage;
use crate::visual_context::queries::NestingOfLiveEffects;
use crate::visual_context::{EffectNodeData, VisualContextTree};
use libgfx_rust::{FloatPoint, IntRect};
use std::sync::Arc;

mod lines_of_plan;
mod list_placement;
mod placing;
mod raster_spaces_for_placing;
mod stack_building;
#[cfg(test)]
mod tests;

pub use list_placement::{
    AnimatedNode, ListPlacement, PlacedEffect, PlacedEffectIndex, PlacedMedia, PlacedMediaIndex, PlacedRecordStretch,
    PlacedRunGroup, WhyAnimationHasNoLayer, WhyEffectIsComposited, WhyMediaHasNoLayer,
};
pub use placing::MAXIMUM_ANIMATED_NODES_WITH_LAYERS;

use placing::{WhatPlacingCarriesIntoPlan, place_list};
use raster_spaces_for_placing::{RasterSpaceAnchorsOfTree, spaces_with_geometries};
use stack_building::assemble_plan;

/// A plan of the layers of a list: the stack the compositor composites frames from, what of the stack a plan carries
/// to the compositor, and where the parts of the list are placed among the spaces of the stack, which only the dump,
/// the overlay of layers and the tests read.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedLayers {
    pub stack: LayerStack,
    pub stack_on_wire: StackOnWire,
    pub placement: ListPlacement,
}

/// What a plan of the layers of a list reads, all of which WebContent publishes.
pub struct LayerStackInputs<'a> {
    pub list: &'a DisplayListStorage,
    /// The tree as WebContent published it, without the samples of the compositor's animations, with its visual
    /// viewport at identity: plans are made in the device pixels of the layout viewport and hold wherever the visual
    /// viewport is.
    pub tree: &'a VisualContextTree,
    /// The scroll offsets WebContent published with the tree. A plan reads only those that
    /// `RasterSpaceAnchorsOfTree::leaves_out_scroll_offset_of_node` does not name.
    pub scroll_offsets: &'a [FloatPoint],
    /// The viewport in device pixels.
    pub viewport_rect: IntRect,
}

// An animation of the opacity or filter of the root isolation effect makes it more than a plain group at some sample.
fn root_isolation_effect_is_plain_group(tree: &VisualContextTree) -> bool {
    let Some(root) = tree.root_isolation_effect else {
        return true;
    };
    match &tree.effect_nodes[root.0 as usize].data {
        EffectNodeData::Effects(effects) => {
            effects.opacity == 1.0
                && effects.blend_mode == libgfx_rust::CompositingAndBlendingOperator::Normal
                && effects.filter.is_none()
                && effects.backdrop_filter.is_none()
                && !tree.effect_opacity_or_filter_is_animated(root)
        }
        _ => false,
    }
}

/// Why a list cannot be layered at all.
fn why_list_cannot_be_layered(inputs: &LayerStackInputs<'_>) -> Option<WhyListIsOneLayer> {
    if inputs.viewport_rect.is_empty() {
        return Some(WhyListIsOneLayer::EmptyViewport);
    }
    if inputs.list.run_count() == 0 {
        return Some(WhyListIsOneLayer::EmptyDisplayList);
    }
    if !root_isolation_effect_is_plain_group(inputs.tree) {
        return Some(WhyListIsOneLayer::RootIsolationEffectIsNotPlainGroup);
    }
    None
}

/// Works out the layers of a list from where `place_list` placed its parts among `spaces`, whose extents are not filled
/// in.
///
/// A plan of more nodes, bands, cuts or spans than the compositor decodes, or of composited effects nested deeper than
/// `MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS`, gives the list one layer. Within those limits no layer that an effect the
/// compositor composites or a canvas, video or nested context needs is given up, as that would draw the list wrong,
/// and a layer holds tiles only where its content reaches, which the pool of tiles gives back.
///
/// A plan of more layers that fails the checks the compositor runs on a plan it receives is a bug of the planner. A
/// build with debug assertions panics on it, and other builds give the list one layer.
fn build_layer_stack(
    inputs: &LayerStackInputs<'_>,
    placement: ListPlacement,
    carried_into_plan: WhatPlacingCarriesIntoPlan,
    spaces: Vec<RasterSpace>,
    layering_obstacles: LayeringObstacles,
    nesting_of_live_effects: &NestingOfLiveEffects<'_>,
) -> PlannedLayers {
    let plan = assemble_plan(inputs, &placement, carried_into_plan, &spaces, &layering_obstacles);
    let stack_of_plan = plan.and_then(|plan| {
        let stack_on_wire = StackOnWire::Layered(plan.clone());
        LayerStack::of_plan_passing_checks(
            plan,
            spaces,
            inputs.list,
            inputs.tree,
            inputs.viewport_rect,
            layering_obstacles,
            nesting_of_live_effects,
        )
        .map(|stack| (stack, stack_on_wire))
        .map_err(|why_plan_fails_checks| {
            debug_assert!(
                false,
                "the compositor refuses a plan of layers the planner made: {why_plan_fails_checks}"
            );
            ak::warnln!(
                "WebContent: Sending one layer, as the compositor refuses the plan of layers: {why_plan_fails_checks}"
            );
            WhyListIsOneLayer::PlanFailsChecksOfCompositor
        })
    });
    match stack_of_plan {
        Ok((stack, stack_on_wire)) => PlannedLayers {
            stack,
            stack_on_wire,
            placement,
        },
        Err(why_list_is_one_layer) => one_layer(inputs, why_list_is_one_layer, layering_obstacles, placement),
    }
}

fn one_layer(
    inputs: &LayerStackInputs<'_>,
    why_list_is_one_layer: WhyListIsOneLayer,
    layering_obstacles: LayeringObstacles,
    placement: ListPlacement,
) -> PlannedLayers {
    PlannedLayers {
        stack: LayerStack::one_layer_replaying_whole_list(
            inputs.viewport_rect,
            inputs.list.whole_span(),
            Some(why_list_is_one_layer),
            layering_obstacles,
        ),
        stack_on_wire: StackOnWire::OneLayer(why_list_is_one_layer),
        placement,
    }
}

// The scroll offsets a plan reads of `scroll_offsets`: zero for each node that `leaves_out_scroll_offset_of_node` names.
fn scroll_offsets_layer_plans_read(
    scroll_offsets: &[FloatPoint],
    leaves_out_scroll_offset_of_node: &[bool],
) -> Vec<FloatPoint> {
    scroll_offsets
        .iter()
        .enumerate()
        .map(|(node_index, &scroll_offset)| {
            if leaves_out_scroll_offset_of_node
                .get(node_index)
                .copied()
                .unwrap_or(false)
            {
                FloatPoint::default()
            } else {
                scroll_offset
            }
        })
        .collect()
}

/// Plans the layers of a list, and gives the stack with where it placed the parts of the list. The plan holds for every
/// sample of the compositor's animations and wherever the compositor scrolls the nodes it scrolls. Where the window
/// server can show the media of the stack is left to be worked out for each frame.
pub fn plan_layer_stack(inputs: &LayerStackInputs<'_>) -> PlannedLayers {
    let anchors_of_tree = RasterSpaceAnchorsOfTree::of(inputs.tree);
    let scroll_offsets_read =
        scroll_offsets_layer_plans_read(inputs.scroll_offsets, &anchors_of_tree.leaves_out_scroll_offset_of_node);
    plan_layer_stack_at_anchors(
        &LayerStackInputs {
            scroll_offsets: &scroll_offsets_read,
            ..*inputs
        },
        &anchors_of_tree,
    )
}

// `anchors_of_tree` are those of `inputs.tree`, and `inputs.scroll_offsets` hold zero for each node whose offset
// `RasterSpaceAnchorsOfTree::leaves_out_scroll_offset_of_node` names.
fn plan_layer_stack_at_anchors(
    inputs: &LayerStackInputs<'_>,
    anchors_of_tree: &RasterSpaceAnchorsOfTree,
) -> PlannedLayers {
    let nesting_of_live_effects = NestingOfLiveEffects::of(inputs.tree);
    let layering_obstacles = LayeringObstacles::of(inputs.tree);
    if let Some(why) = why_list_cannot_be_layered(inputs) {
        return one_layer(inputs, why, layering_obstacles, ListPlacement::default());
    }
    let plan_giving_layers_to_at_most = |most_canvas_video_and_nested_context_layers: Option<usize>| {
        let (spaces, geometries) = spaces_with_geometries(
            inputs.tree,
            anchors_of_tree,
            inputs.scroll_offsets,
            inputs.viewport_rect,
        );
        let spaces_of_stack = spaces.spaces().to_vec();
        let (placement, carried_into_plan) = place_list(
            inputs,
            spaces,
            &geometries,
            &nesting_of_live_effects,
            most_canvas_video_and_nested_context_layers,
        );
        build_layer_stack(
            inputs,
            placement,
            carried_into_plan,
            spaces_of_stack,
            layering_obstacles,
            &nesting_of_live_effects,
        )
    };
    let planned_with_layers_for_all = plan_giving_layers_to_at_most(None);
    let canvases_videos_and_nested_contexts_cut_bands_more_than_compositor_decodes =
        planned_with_layers_for_all.stack.why_list_is_one_layer
            == Some(WhyListIsOneLayer::PlanHoldsMoreThanCompositorDecodes)
            && planned_with_layers_for_all
                .placement
                .placed_media
                .iter()
                .filter(|media| !media.content.is_drawn_by_its_record())
                .count()
                > CANVAS_VIDEO_AND_NESTED_CONTEXT_LAYERS_A_BAND_LEAVES_CUTS_FOR;
    if canvases_videos_and_nested_contexts_cut_bands_more_than_compositor_decodes {
        return plan_giving_layers_to_at_most(Some(CANVAS_VIDEO_AND_NESTED_CONTEXT_LAYERS_A_BAND_LEAVES_CUTS_FOR));
    }
    planned_with_layers_for_all
}

/// What a plan of the layers of a list is made from, all of which WebContent publishes: the list, the tree, the viewport
/// rect, and of the scroll offsets, those the plan reads. A plan made from inputs holds for others that plan alike.
pub struct InputsOfLayerPlan {
    list: Arc<DisplayListStorage>,
    tree: Arc<VisualContextTree>,
    viewport_rect: IntRect,
    anchors_of_tree: Arc<RasterSpaceAnchorsOfTree>,
    scroll_offsets_plan_reads: Vec<FloatPoint>,
}

impl InputsOfLayerPlan {
    pub fn new(
        list: Arc<DisplayListStorage>,
        tree: Arc<VisualContextTree>,
        scroll_offsets: &[FloatPoint],
        viewport_rect: IntRect,
    ) -> Self {
        Self::new_after(None, list, tree, scroll_offsets, viewport_rect)
    }

    /// As `new`, but where `earlier` inputs were made for the same tree, what plans work out of the tree alone comes
    /// from them.
    pub fn new_after(
        earlier: Option<&Self>,
        list: Arc<DisplayListStorage>,
        tree: Arc<VisualContextTree>,
        scroll_offsets: &[FloatPoint],
        viewport_rect: IntRect,
    ) -> Self {
        let tree = VisualContextTree::tree_of_layer_plans_for(&tree, earlier.map(|earlier| &earlier.tree));
        let anchors_of_tree = match earlier {
            Some(earlier) if Arc::ptr_eq(&earlier.tree, &tree) => earlier.anchors_of_tree.clone(),
            _ => Arc::new(RasterSpaceAnchorsOfTree::of(&tree)),
        };
        Self {
            scroll_offsets_plan_reads: scroll_offsets_layer_plans_read(
                scroll_offsets,
                &anchors_of_tree.leaves_out_scroll_offset_of_node,
            ),
            list,
            tree,
            viewport_rect,
            anchors_of_tree,
        }
    }

    /// The inputs of the same list and tree under other scroll offsets and another viewport rect.
    pub fn with_scroll_offsets_and_viewport_rect(&self, scroll_offsets: &[FloatPoint], viewport_rect: IntRect) -> Self {
        Self::new_after(
            Some(self),
            self.list.clone(),
            self.tree.clone(),
            scroll_offsets,
            viewport_rect,
        )
    }

    pub fn viewport_rect(&self) -> IntRect {
        self.viewport_rect
    }

    /// Whether a plan made from these inputs is the plan of `other`: the lists hold the same chunks in the same order,
    /// the trees have the same content, the viewport rects are the same, and the plan reads the same scroll offsets.
    pub fn plan_alike_as(&self, other: &Self) -> bool {
        // A list of scroll offsets leaves out the zero offsets of the nodes past its end.
        let offset_at =
            |offsets: &[FloatPoint], node_index: usize| offsets.get(node_index).copied().unwrap_or_default();
        let node_count = self
            .scroll_offsets_plan_reads
            .len()
            .max(other.scroll_offsets_plan_reads.len());
        self.viewport_rect == other.viewport_rect
            && (0..node_count).all(|node_index| {
                offset_at(&self.scroll_offsets_plan_reads, node_index)
                    == offset_at(&other.scroll_offsets_plan_reads, node_index)
            })
            && (Arc::ptr_eq(&self.list, &other.list) || self.list.holds_same_chunks_in_same_order_as(&other.list))
            && (Arc::ptr_eq(&self.tree, &other.tree) || self.tree.has_same_content_as(&other.tree))
    }

    /// Plans the layers of the list under these inputs.
    pub fn plan(&self) -> PlannedLayers {
        plan_layer_stack_at_anchors(
            &LayerStackInputs {
                list: &self.list,
                tree: &self.tree,
                scroll_offsets: &self.scroll_offsets_plan_reads,
                viewport_rect: self.viewport_rect,
            },
            &self.anchors_of_tree,
        )
    }
}
