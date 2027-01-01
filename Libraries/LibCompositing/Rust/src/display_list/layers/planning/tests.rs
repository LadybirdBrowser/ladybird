/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::lines_of_plan::{
    MAXIMUM_NOTE_LINE_COUNT_OF_PLAN, MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN, note_lines_a_plan_holds,
};
use super::placing::MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN;
use super::*;
use crate::display_list::animated_transform_spaces::{
    MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT, MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION, animated_transform_anchors,
    nodes_that_can_anchor_spaces_in_motion,
};
use crate::display_list::builder::DisplayListBuilder;
use crate::display_list::commands::{
    CanvasId, ClipNodeIndex, CompositorContextId, ContextRef, EffectNodeIndex, FillRoundedRectRing, SpatialNodeIndex,
    VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::layers::{
    AnimatedContentReach, LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS, LayerContent,
    LayerIdentity, LayerIndex, LayerPresentation, MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD,
    MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS, MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS,
    NodeNamesFromIndices, WhatWindowServerShowsOfFrame, WhyCompositorCannotCompositeEffect, WhyFrameHoldsLayer,
    WindowServerCompositing, WindowServerPresentationOfMedia, media_name,
};
use crate::display_list::placement::{RasterSpaceAnchorKind, RasterSpaceIndex, RasterSpaces, raster_space_anchors};
use crate::display_list::summary::LiveContent;
use crate::display_list::test_fixtures::{
    GREEN, ListOfOneChunk, VIEWPORT, animation_of, box_sticking_to_top_of_document, canvas, caret, chunk_of, effects,
    element_with_filter, fill, frosted_glass, nested_context, opacity_animation_of, scroll_bar, scroll_node,
    scroll_record, spinner_in, spinning, transform, transform_animation_of, tree_with_document_scroll,
    tree_with_document_scroller, tree_with_root_isolation_effect,
};
use crate::display_list::tiles::{CellRange, TILE_HEIGHT_IN_DEVICE_PIXELS};
use crate::node_slot_id::NodeSlotId;
use crate::visual_context::{
    CompositorScrollNodeRecord, CompositorScrollTable, SpatialData, SpatialNodeTransforms, TransformData,
    TransformInMotion,
};
use libgfx_rust::{Color, CompositingAndBlendingOperator, FloatMatrix4x4, FloatRect};

fn layer_kinds(stack: &LayerStack) -> Vec<String> {
    stack
        .layers()
        .enumerate()
        .map(|(index, layer)| {
            let space = stack.name_of_space(layer.placement.raster_space_index, &NodeNamesFromIndices);
            match layer.identity {
                LayerIdentity::Painted { .. } => {
                    let kind = if index == stack.base_layer.0 { "base" } else { "painted" };
                    format!("{kind} {space}")
                }
                LayerIdentity::Media { content, ordinal } => format!("{} #{ordinal} {space}", media_name(content)),
            }
        })
        .collect()
}

#[test]
fn samples_of_a_transform_animation_leave_the_placement_alike() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let moving = transformed_context(&mut tree, document, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(
        moving.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        400.0,
    )]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(500, 300, 200, 100), 1), document)
        .with(fill(IntRect::new(100, 300, 50, 50), GREEN), moving);
    let at_start = list.planned(&tree.with_visual_animation_samples(0), &[]);
    let halfway = list.planned(&tree.with_visual_animation_samples(500_000_000), &[]);
    assert_eq!(at_start.placement, halfway.placement);
    assert_eq!(
        at_start.stack.swept_reach_in_parent_space_by_space_index,
        halfway.stack.swept_reach_in_parent_space_by_space_index
    );
    assert_eq!(
        at_start.stack.tiles_hold_content_moving_within_space_by_space_index,
        halfway.stack.tiles_hold_content_moving_within_space_by_space_index
    );
    // The animation can take the box over the canvas, so the layer of the box is above the layer of the canvas.
    assert_eq!(
        layer_kinds(&halfway.stack),
        ["base document", "canvas #0 document", "painted animated@s2 in document"]
    );
}

#[test]
fn a_fixed_header_painted_after_a_scrolling_document_leaves_the_base_layer_in_the_document() {
    let (tree, viewport, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 800, 50), GREEN), viewport);
    let planned = list.planned(&tree, &[]);
    assert_eq!(layer_kinds(&planned.stack), ["base document", "painted viewport"]);
    assert!(planned.stack.layer_of_run(1).is_some());
}

#[test]
fn a_large_run_stays_above_an_overlapping_animated_layer() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let taller_than_the_cells_followed_one_by_one = IntRect::new(0, 0, 800, 4100 * TILE_HEIGHT_IN_DEVICE_PIXELS);
    let mut scroll_table = tree.compositor_scroll_table().clone();
    let mut document_scrolling_past_the_cells_followed_one_by_one = scroll_table.nodes.to_vec();
    document_scrolling_past_the_cells_followed_one_by_one[0]
        .max_scroll_offset
        .y = taller_than_the_cells_followed_one_by_one.height as f32;
    scroll_table.nodes = document_scrolling_past_the_cells_followed_one_by_one.into();
    assert!(tree.set_compositor_scroll_table(scroll_table));
    let sliding_panel = transformed_context(
        &mut tree,
        document,
        taller_than_the_cells_followed_one_by_one.to_float(),
    );
    tree.set_visual_animations(vec![sliding(sliding_panel.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(taller_than_the_cells_followed_one_by_one, GREEN), sliding_panel)
        .with(fill(taller_than_the_cells_followed_one_by_one, GREEN), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s2 in document", "painted document"]
    );
}

fn put_in_motion(tree: &mut VisualContextTree, nodes: &[SpatialNodeIndex]) {
    let in_motion = nodes
        .iter()
        .map(|&node| {
            let SpatialData::Transform(transform) = &tree.spatial_nodes[node.0 as usize].data else {
                panic!("only a transform is in motion");
            };
            TransformInMotion::starting_at(node, transform).unwrap()
        })
        .collect();
    tree.set_transforms_in_motion(in_motion);
}

#[test]
fn a_transform_in_motion_gets_a_layer_below_only_the_content_it_can_reach_within_its_bounds() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let moving = transformed_context(&mut tree, document, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    let list = |rect_painted_above: IntRect| {
        ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(100, 100, 50, 50), GREEN), moving)
            .with(fill(rect_painted_above, GREEN), document)
    };
    let (within_bounds, past_bounds) = (IntRect::new(180, 100, 50, 50), IntRect::new(400, 100, 50, 50));
    assert_eq!(layer_kinds(&list(within_bounds).stack(&tree, &[])), ["base document"]);
    put_in_motion(&mut tree, &[moving.spatial]);
    assert_eq!(
        layer_kinds(&list(within_bounds).stack(&tree, &[])),
        ["base document", "painted animated@s2 in document", "painted document"]
    );
    assert_eq!(
        layer_kinds(&list(past_bounds).stack(&tree, &[])),
        ["base document", "painted animated@s2 in document"]
    );
}

#[test]
fn only_the_outermost_transforms_in_motion_that_hold_no_animated_one_and_no_glass_can_anchor_spaces() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(0.0, 0.0, 50.0, 50.0);
    let outer = transformed_context(&mut tree, document, bounds);
    let inner = transformed_context(&mut tree, outer, bounds);
    let around_animated = transformed_context(&mut tree, document, bounds);
    let animated = transformed_context(&mut tree, around_animated, bounds);
    let inside_animated = transformed_context(&mut tree, animated, bounds);
    tree.set_visual_animations(vec![sliding(animated.spatial)]);
    let around_glass = transformed_context(&mut tree, document, bounds);
    let group = element_with_filter(&mut tree, around_glass, None);
    frosted_glass(&mut tree, group, IntRect::new(0, 0, 50, 50));
    let nodes = [outer, inner, around_animated, inside_animated, around_glass].map(|context| context.spatial);
    assert_eq!(nodes_that_can_anchor_spaces_in_motion(&tree, &nodes), [outer.spatial]);
    assert_eq!(
        nodes_that_can_anchor_spaces_in_motion(&tree, &nodes[1..]),
        [inner.spatial]
    );
}

#[test]
fn transforms_in_motion_take_no_layers_from_animations() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(0.0, 0.0, 50.0, 50.0);
    let mut contexts_of_boxes = || transformed_context(&mut tree, document, bounds);
    let in_motion: Vec<ContextRef> = (0..=MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION)
        .map(|_| contexts_of_boxes())
        .collect();
    let animated: Vec<ContextRef> = (0..MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT)
        .map(|_| contexts_of_boxes())
        .collect();
    tree.set_visual_animations(animated.iter().map(|context| sliding(context.spatial)).collect());
    let nodes_in_motion: Vec<SpatialNodeIndex> = in_motion.iter().map(|context| context.spatial).collect();
    put_in_motion(&mut tree, &nodes_in_motion);
    let anchors = animated_transform_anchors(&tree);
    let anchor_count_among = |contexts: &[ContextRef]| {
        contexts
            .iter()
            .filter(|context| anchors.contains(&context.spatial))
            .count()
    };
    assert_eq!(anchor_count_among(&animated), MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT);
    assert_eq!(anchor_count_among(&in_motion), MAXIMUM_COUNT_OF_TRANSFORMS_IN_MOTION);
}

fn sliding(node: SpatialNodeIndex) -> crate::visual_animation::VisualAnimation {
    transform_animation_of(
        node,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        300.0,
    )
}

fn transformed_context(tree: &mut VisualContextTree, parent: ContextRef, bounds: FloatRect) -> ContextRef {
    let spatial = tree.append_spatial(SpatialData::Transform(transform(bounds)), parent.spatial);
    ContextRef { spatial, ..parent }
}

fn clipped_context(
    tree: &mut VisualContextTree,
    parent: ContextRef,
    rect: IntRect,
    corner_radii: libgfx_rust::CornerRadii,
) -> ContextRef {
    let clip = tree.append_clip(
        crate::visual_context::ClipNodeData::Rect(crate::visual_context::ClipData {
            rect: rect.to_float(),
            corner_radii,
            mode: crate::display_list::commands::ClipMode::Intersect,
        }),
        parent.clip,
        parent.spatial,
    );
    ContextRef { clip, ..parent }
}

// LibWeb appends an element's effects node at the spatial node of its parent, above the element's transform.
fn element_with_own_effect(
    tree: &mut VisualContextTree,
    transformed: ContextRef,
    parent: ContextRef,
    opacity: f32,
) -> ContextRef {
    let effect = tree.append_effect(
        effects(opacity, CompositingAndBlendingOperator::Normal),
        parent.effect,
        parent.spatial,
        parent.clip,
    );
    ContextRef { effect, ..transformed }
}

fn layer_lines_without_window_server(planned: &PlannedLayers) -> Vec<String> {
    planned
        .layer_lines(
            &WindowServerPresentationOfMedia::default(),
            &NodeNamesFromIndices,
            |_| None,
        )
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

fn space_names(stack: &LayerStack) -> Vec<String> {
    (0..stack.spaces.len())
        .map(|index| stack.name_of_space(RasterSpaceIndex(index), &NodeNamesFromIndices))
        .collect()
}

#[test]
fn a_spinner_is_rastered_in_its_own_space_and_reaches_the_circle_it_turns_in() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .with(fill(IntRect::new(0, 100, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        layer_kinds(&stack),
        ["base viewport", "painted animated@s1 in viewport", "painted viewport"]
    );
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(34, 34, 72, 72))
    );
}

// A page inside an isolated wrapper, with a fixed box and a spinner in it.
#[test]
fn a_group_holding_content_of_several_spaces_keeps_them_around_a_spinner_inside_it() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let wrapper = tree.append_effect_node_under(document, effects(0.99, CompositingAndBlendingOperator::Normal));
    let fixed_box = ContextRef {
        effect: wrapper.effect,
        ..viewport
    };
    let spinner = spinner_in(&mut tree, wrapper, FloatRect::new(300.0, 300.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), wrapper)
        .with(fill(IntRect::new(300, 300, 40, 40), GREEN), spinner)
        .with(fill(IntRect::new(0, 0, 800, 50), GREEN), fixed_box);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(wrapper.effect, WhyEffectIsComposited::ItHoldsContentInAnotherSpace))
    );
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=document inside e1",
            "[L2] painted space=animated@s2 in document inside e1",
            "[L3] painted space=viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

#[test]
fn a_nested_scroller_holding_all_the_root_content_needs_no_effect_group() {
    let (tree, _, scrollers) = tree_with_document_scroller(&[VIEWPORT]);
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), scrollers[1])
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        ["[L0] base space=viewport", "[L1] painted space=scroller@s2 in document"]
    );
}

#[test]
fn an_effect_keeps_its_only_child_in_a_different_scrolling_space() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let wrapper = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let scrolled = ContextRef {
        effect: wrapper.effect,
        ..document
    };
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), scrolled)
        .planned(&tree, &[]);
    let group = planned
        .stack
        .groups()
        .find(|group| group.effect == wrapper.effect)
        .unwrap();
    assert_eq!(group.placement.raster_space_index, RasterSpaceIndex::VIEWPORT);
    assert_eq!(
        planned.stack.layer(group.first_layer).placement.raster_space_index,
        RasterSpaceIndex(1)
    );
}

#[test]
fn a_raster_only_filter_flattens_its_children_and_keeps_a_sibling_canvas() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let filter = libgfx_rust::filter::Filter::Offset {
        dx: 32.0,
        dy: 0.0,
        input: None,
    };
    let filtered = element_with_filter(&mut tree, viewport, Some(Arc::new(filter.serialize())));
    let scrolled = ContextRef {
        effect: filtered.effect,
        ..document
    };
    let glass = frosted_glass(&mut tree, scrolled, ELEMENT);
    let list = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), filtered)
        .with(canvas(ELEMENT, 1), scrolled)
        .with(fill(ELEMENT, GREEN), glass)
        .with(canvas(ELEMENT, 2), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(planned.stack.why_list_is_one_layer, None);
    assert_eq!(media_with_layers(&planned), [LiveContent::Canvas(CanvasId(2))]);
    assert!(planned.stack.groups().len() == 0);
    for run in 0..3 {
        assert_eq!(
            planned.placement.runs[run].location.raster_space_index,
            RasterSpaceIndex::VIEWPORT
        );
        assert_eq!(planned.stack.layer_of_run(run), Some(planned.stack.base_layer));
    }
    assert_eq!(
        planned.placement.runs[3].location.raster_space_index,
        RasterSpaceIndex(1)
    );
}

#[test]
fn demoting_a_reader_preserves_an_independent_animated_space() {
    let (mut tree, list, _, slide) = page_with_blending_element_in_slide_in_group(true);
    let root = ContextRef {
        effect: tree.root_isolation_effect.unwrap(),
        ..Default::default()
    };
    let spinner = transformed_context(&mut tree, root, ELEMENT.to_float());
    tree.set_visual_animations(vec![
        slide_played_once_after_a_delay(slide.spatial),
        spinning(spinner.spatial),
    ]);
    let planned = list.with(fill(ELEMENT, GREEN), spinner).planned(&tree, &[]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(slide.spatial),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        )]
    );
    assert_eq!(planned.stack.swept_reach_in_parent_space_by_space_index[1], None);
    assert!(planned.stack.swept_reach_in_parent_space_by_space_index[2].is_some());
    assert_eq!(
        planned.placement.runs.last().unwrap().location.raster_space_index,
        RasterSpaceIndex(2)
    );
}

#[test]
fn a_spinner_under_a_scale_far_below_the_smallest_raster_scale_is_rastered_at_the_smallest() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let shrunk = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 100.0, 100.0));
    let SpatialData::Transform(shrinking) = &mut tree.spatial_nodes[shrunk.spatial.0 as usize].data else {
        unreachable!()
    };
    shrinking.matrix = libgfx_rust::scale_matrix(0.001, 0.001, 1.0);
    let spinner = spinner_in(&mut tree, shrunk, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .stack(&tree, &[]);
    let raster_scales: Vec<f32> = stack
        .spaces
        .iter()
        .filter_map(|space| match space.anchor_kind {
            RasterSpaceAnchorKind::AnimatedTransform { raster_scale } => Some(raster_scale),
            _ => None,
        })
        .collect();
    assert_eq!(raster_scales, [1.0 / 64.0]);
}

#[test]
fn samples_of_a_spinner_leave_its_space_and_raster_geometry_alike() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    let geometry_of_spinner_space_at = |time_ns: i64| {
        let sample = tree.with_visual_animation_samples(time_ns);
        let (_, geometries) = spaces_with_geometries(
            &sample,
            &RasterSpaceAnchorsOfTree::of(&sample, Arc::default(), None),
            &[],
            VIEWPORT,
        );
        geometries[1].raster.world.draw_matrix(spinner.spatial)
    };
    assert_eq!(
        geometry_of_spinner_space_at(0),
        geometry_of_spinner_space_at(250_000_000)
    );
    let at_start = list.planned(&tree.with_visual_animation_samples(0), &[]);
    let a_quarter_in = list.planned(&tree.with_visual_animation_samples(250_000_000), &[]);
    assert_eq!(at_start, a_quarter_in);
}

#[test]
fn an_unclipped_slide_reaches_where_its_keyframes_take_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slider = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![sliding(slider.spatial)]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 356, 56))
    );
}

#[test]
fn a_slide_within_a_rounded_clip_is_composited_within_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let track = clipped_context(
        &mut tree,
        viewport,
        IntRect::new(0, 0, 200, 50),
        libgfx_rust::CornerRadii::uniform(10),
    );
    let slider = transformed_context(&mut tree, track, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![sliding(slider.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 50), GREEN), track)
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=animated@s1 in viewport composited within [0,0 200x50] radii=(10,10,10,10) of viewport"
        ]
    );
}

#[test]
fn a_slide_within_a_rounded_clip_and_another_clip_is_composited_within_those_that_cut_what_the_other_leaves() {
    const ROUNDED: (IntRect, i32) = (IntRect::new(0, 0, 200, 50), 10);
    const OF_THE_SAME_RECT: (IntRect, i32) = (IntRect::new(0, 0, 200, 50), 0);
    const BETWEEN_THE_CORNERS: (IntRect, i32) = (IntRect::new(10, 0, 180, 50), 0);
    const OVER_TWO_CORNERS: (IntRect, i32) = (IntRect::new(5, 0, 100, 50), 0);
    const ROUNDED_OVER_TWO_CORNERS: (IntRect, i32) = (IntRect::new(5, 0, 100, 50), 10);
    const WITHIN_ROUNDED: &str = " composited within [0,0 200x50] radii=(10,10,10,10) of viewport";
    const WITHIN_BETWEEN_THE_CORNERS: &str = " composited within [10,0 180x50] of viewport";
    const WITHIN_OVER_TWO_CORNERS: &str = " composited within [5,0 100x50] of viewport";
    const WITHIN_ROUNDED_OVER_TWO_CORNERS: &str = " composited within [5,0 100x50] radii=(10,10,10,10) of viewport";
    for (clips_from_outermost_in, composite_clips_of_layer) in [
        ([ROUNDED, OF_THE_SAME_RECT], [WITHIN_ROUNDED, ""]),
        ([OF_THE_SAME_RECT, ROUNDED], [WITHIN_ROUNDED, ""]),
        ([ROUNDED, BETWEEN_THE_CORNERS], [WITHIN_BETWEEN_THE_CORNERS, ""]),
        ([ROUNDED, OVER_TWO_CORNERS], [WITHIN_OVER_TWO_CORNERS, WITHIN_ROUNDED]),
        ([OVER_TWO_CORNERS, ROUNDED], [WITHIN_OVER_TWO_CORNERS, WITHIN_ROUNDED]),
        (
            [ROUNDED, ROUNDED_OVER_TWO_CORNERS],
            [WITHIN_ROUNDED_OVER_TWO_CORNERS, WITHIN_ROUNDED],
        ),
    ] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let mut track = viewport;
        for (rect, radius) in clips_from_outermost_in {
            track = clipped_context(&mut tree, track, rect, libgfx_rust::CornerRadii::uniform(radius));
        }
        let slider = transformed_context(&mut tree, track, FloatRect::new(0.0, 0.0, 50.0, 50.0));
        tree.set_visual_animations(vec![sliding(slider.spatial)]);
        let planned = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 50), GREEN), track)
            .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
            .planned(&tree, &[]);
        assert_eq!(
            layer_lines_without_window_server(&planned),
            [
                "[L0] base space=viewport".to_string(),
                format!(
                    "[L1] painted space=animated@s1 in viewport{}",
                    composite_clips_of_layer.concat()
                )
            ]
        );
    }
}

#[test]
fn a_fixed_slide_under_a_clip_of_the_scrolled_document_stays_in_the_tiles_of_the_viewport() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let clipped = clipped_context(
        &mut tree,
        document,
        IntRect::new(0, 0, 150, 150),
        libgfx_rust::CornerRadii::uniform(0),
    );
    let fixed_slider = ContextRef {
        clip: clipped.clip,
        ..transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 100.0, 100.0))
    };
    tree.set_visual_animations(vec![sliding(fixed_slider.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), fixed_slider)
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        ["[L0] base space=document", "[L1] painted space=viewport"]
    );
}

fn overshooting(mut animation: crate::visual_animation::VisualAnimation) -> crate::visual_animation::VisualAnimation {
    animation.keyframes[0].easing = crate::easing::Easing::CubicBezier {
        x1: 0.3,
        y1: 1.6,
        x2: 0.6,
        y2: 1.0,
    };
    animation
}

// Where the node of `context` puts content within `content_rect` at each of many samples of the animations of the tree.
fn where_samples_of_animations_put_content(
    tree: &VisualContextTree,
    context: ContextRef,
    content_rect: IntRect,
) -> Vec<FloatRect> {
    (0..=100)
        .map(|hundredth_of_duration| {
            let sampled = tree.with_visual_animation_samples(hundredth_of_duration * 10_000_000);
            let SpatialData::Transform(transform) = &sampled.spatial_nodes[context.spatial.0 as usize].data else {
                unreachable!("the context is that of a transform");
            };
            transform
                .matrix_including_origin()
                .extract_2d_affine()
                .map_rect(content_rect.to_float())
        })
        .collect()
}

#[test]
fn a_skew_or_an_overshooting_slide_gets_a_layer_reaching_wherever_it_takes_its_content() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let skewed_box = IntRect::new(100, 0, 50, 50);
    let sliding_box = IntRect::new(0, 100, 50, 50);
    let skewed = transformed_context(&mut tree, viewport, skewed_box.to_float());
    let slid_past_its_end = transformed_context(&mut tree, viewport, sliding_box.to_float());
    tree.set_visual_animations(vec![
        transform_animation_of(skewed.spatial, Kind::SkewX, -0.3, 0.3),
        overshooting(sliding(slid_past_its_end.spatial)),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(skewed_box, GREEN), skewed)
        .with(fill(sliding_box, GREEN), slid_past_its_end);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted animated@s1 in viewport",
            "painted animated@s2 in viewport"
        ]
    );
    assert!(planned.placement.animations_without_layers.is_empty());
    let swept_reaches = &planned.stack.swept_reach_in_parent_space_by_space_index;
    // The skew leans the box by the tangent of its angle times half its height to either side, and the easing takes
    // the slide a ninth of its length past its end.
    assert_eq!(swept_reaches[1], Some(IntRect::new(84, 0, 82, 57)));
    assert_eq!(swept_reaches[2], Some(IntRect::new(0, 94, 390, 62)));
    for (context, content_rect, swept_reach) in [
        (skewed, skewed_box, swept_reaches[1]),
        (slid_past_its_end, sliding_box, swept_reaches[2]),
    ] {
        let within_antialiasing_margin_of_viewport = VIEWPORT.inflated_edges(3, 3, 3, 3).to_float();
        for shown_at in where_samples_of_animations_put_content(&tree, context, content_rect) {
            assert!(
                swept_reach
                    .unwrap()
                    .to_float()
                    .contains_rect(shown_at.intersected(within_antialiasing_margin_of_viewport)),
                "{shown_at:?} is outside {swept_reach:?}"
            );
        }
    }
}

#[test]
fn a_skew_through_a_right_angle_stays_in_the_tiles_around_it() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let skewed = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(skewed.spatial, Kind::SkewX, 0.0, 2.0)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), skewed)
        .planned(&tree, &[]);
    assert_eq!(layer_kinds(&planned.stack), ["base viewport"]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(skewed.spatial),
            WhyAnimationHasNoLayer::NothingBoundsWhereItMoves
        )]
    );
}

#[test]
fn two_animations_of_one_transform_reach_wherever_either_takes_its_content() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let moving = transformed_context(&mut tree, viewport, ELEMENT.to_float());
    tree.set_visual_animations(vec![
        transform_animation_of(moving.spatial, Kind::TranslateX, 0.0, 300.0),
        transform_animation_of(moving.spatial, Kind::TranslateY, 0.0, 200.0),
    ]);
    let list = ListOfOneChunk::default().with(fill(ELEMENT, GREEN), moving);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(44, 44, 352, 252))
    );
}

#[test]
fn a_spinner_inside_a_slide_leaves_the_slide_its_layer() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slide = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 200.0, 200.0));
    let spinner = transformed_context(&mut tree, slide, ELEMENT.to_float());
    tree.set_visual_animations(vec![sliding(slide.spatial), spinning(spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), slide)
        .with(fill(ELEMENT, GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 506, 206))
    );
}

#[test]
fn a_spinner_whose_corners_pass_the_edge_of_the_slide_it_is_in_widens_the_reach_of_the_slide() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slide = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 100.0, 100.0, 100.0));
    let box_at_bottom_edge_of_slide = IntRect::new(30, 160, 40, 40);
    let spinner = transformed_context(&mut tree, slide, box_at_bottom_edge_of_slide.to_float());
    tree.set_visual_animations(vec![sliding(slide.spatial), spinning(spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 100, 100, 100), GREEN), slide)
        .with(fill(box_at_bottom_edge_of_slide, GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    // A corner of the spinning box comes as far below the middle of the box as half of its diagonal.
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 94, 406, 121))
    );
}

#[test]
fn a_spinner_with_its_own_opacity_is_composited_inside_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = transformed_context(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let translucent_spinner = element_with_own_effect(&mut tree, spinner, viewport, 0.5);
    tree.set_visual_animations(vec![spinning(spinner.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), translucent_spinner)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(
            translucent_spinner.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
}

#[test]
fn an_element_that_fades_and_spins_is_composited_through_both() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = transformed_context(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let fading_spinner = element_with_own_effect(&mut tree, spinner, viewport, 1.0);
    tree.set_visual_animations(vec![
        spinning(spinner.spatial),
        opacity_animation_of(fading_spinner.effect, 0.2, 1.0),
    ]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), fading_spinner)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(
        whys_of_composited_effects(&planned),
        // The fading effect pushes a layer at every sample, so it applies over the spinner at every sample.
        [(
            fading_spinner.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
}

#[test]
fn a_spinner_in_a_translucent_group_with_siblings_gets_a_layer_inside_the_group() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let spinner = spinner_in(&mut tree, group, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), group)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=viewport inside e1",
            "[L2] painted space=animated@s1 in viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

// A translucent wall of columns, each of which the compositor moves.
#[test]
fn a_translucent_group_around_several_spinners_is_composited_around_their_layers() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let first_spinner = transformed_context(&mut tree, group, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let second_spinner = transformed_context(&mut tree, group, FloatRect::new(250.0, 50.0, 40.0, 40.0));
    tree.set_visual_animations(vec![spinning(first_spinner.spatial), spinning(second_spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), first_spinner)
        .with(fill(IntRect::new(250, 50, 40, 40), GREEN), second_spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=animated@s1 in viewport inside e1",
            "[L2] painted space=animated@s2 in viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

#[test]
fn a_spinner_holding_a_canvas_gives_the_canvas_a_layer_in_its_space() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(canvas(IntRect::new(50, 50, 40, 40), 1), spinner)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base viewport", "canvas #0 animated@s1 in viewport"]
    );
}

#[test]
fn a_caret_gets_a_layer_of_its_own() {
    let (tree, _, document) = tree_with_document_scroll();
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(layer_kinds(&planned.stack), ["base document", "caret #0 document"]);
}

#[test]
fn only_overlapping_runs_painted_after_a_caret_go_above_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(fill(IntRect::new(10, 10, 100, 40), GREEN), document)
        .with(fill(IntRect::new(10, 1500, 100, 40), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
    let layer_above_caret = &stack.layer(LayerIndex(2));
    assert!(
        crate::display_list::tiles::TileCoord::new(0, 0)
            .cell_rect()
            .contains_rect(layer_above_caret.reach),
        "only the records in the tiles the caret touches go above it"
    );
}

// Text painted after a caret that it does not overlap stays in the base layer, where it takes LCD antialiasing.
#[test]
fn records_painted_after_a_caret_that_cannot_show_where_it_can_stay_below_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(fill(IntRect::new(10, 100, 100, 40), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(layer_kinds(&stack), ["base document", "caret #0 document"]);
}

// A focused text field draws its focus ring after its caret, around it.
#[test]
fn a_focus_ring_is_placed_by_its_outer_bounds() {
    let (tree, _, document) = tree_with_document_scroll();
    let focus_ring = FillRoundedRectRing {
        rect: IntRect::new(-2, -2, 74, 24),
        corner_radii: libgfx_rust::CornerRadii::uniform(4),
        top_width: 2,
        right_width: 2,
        bottom_width: 2,
        left_width: 2,
        color: GREEN,
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(19, 3, 1, 14)), document)
        .with(focus_ring, document)
        .with(fill(IntRect::new(0, 23, 24, 16), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
}

#[test]
fn a_focus_ring_whose_rounded_corner_can_show_over_a_caret_goes_above_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let focus_ring = FillRoundedRectRing {
        rect: IntRect::new(-2, -2, 74, 24),
        corner_radii: libgfx_rust::CornerRadii::uniform(12),
        top_width: 2,
        right_width: 2,
        bottom_width: 2,
        left_width: 2,
        color: GREEN,
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(4, 3, 1, 14)), document)
        .with(focus_ring, document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
}

#[test]
fn carets_are_numbered_by_the_carets_painted_before_them() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(caret(IntRect::new(20, 1000, 2, 16)), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "caret #1 document"]
    );
}

// Unlike a canvas, a caret does not get the effects around it composited.
#[test]
fn a_caret_inside_an_opacity_group_stays_in_the_tiles_around_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let faded = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), faded)
        .planned(&tree, &[]);
    assert!(planned.placement.placed_media.is_empty());
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Caret,
            WhyMediaHasNoLayer::InsideAnEffectThatPushesALayerAtReplay
        )]
    );
    assert!(planned.stack.groups().len() == 0);
}

#[test]
fn a_scroll_bar_gets_a_layer_of_its_own() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 300, 700), GREEN), scroller)
        .with(scroll_bar(scroller.spatial, IntRect::new(390, 100, 10, 200)), document)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document",
            "painted scroller@s2 in document",
            "vertical scroll bar #0 document"
        ]
    );
}

// Carets and scroll bars get layers however many canvases do, and past the most carets and scroll bars that get
// layers, carets keep theirs.
#[test]
fn carets_and_scroll_bars_count_against_a_limit_of_their_own() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let canvas_count = 10;
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..canvas_count {
        list = list.with(
            canvas(IntRect::new(10 + index as i32 * 60, 1000, 50, 50), index as u64 + 1),
            document,
        );
    }
    for index in 0..MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    let planned = list
        .with(caret(IntRect::new(20, 400, 2, 16)), document)
        .planned(&tree, &[]);
    let placed_count = |is_of_kind: fn(&LiveContent) -> bool| {
        planned
            .placement
            .placed_media
            .iter()
            .filter(|media| is_of_kind(&media.content))
            .count()
    };
    assert_eq!(
        placed_count(|content| matches!(content, LiveContent::Canvas(_))),
        canvas_count
    );
    assert_eq!(placed_count(|content| *content == LiveContent::Caret), 1);
    assert_eq!(
        placed_count(|content| matches!(content, LiveContent::ScrollBar { .. })),
        MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD - 1
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::ScrollBar {
                scroll_node: scroller.spatial,
                vertical: true
            },
            WhyMediaHasNoLayer::MoreMediaThanLayersFor
        )]
    );
}

// Canvases and nested contexts in turn, in rows, the first a canvas.
fn page_of_canvases_and_nested_contexts_in_rows(media_count: usize) -> (VisualContextTree, ListOfOneChunk) {
    let (tree, _, document) = tree_with_document_scroll();
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for (index, content) in canvases_and_nested_contexts_in_turn(media_count)
        .into_iter()
        .enumerate()
    {
        let rect = IntRect::new((index % 20) as i32 * 40, (index / 20) as i32 * 40, 30, 30);
        list = match content {
            LiveContent::Canvas(CanvasId(id)) => list.with(canvas(rect, id), document),
            LiveContent::CompositedContext(CompositorContextId(id)) => {
                list.with(nested_context(rect, id, document), document)
            }
            _ => unreachable!(),
        };
    }
    (tree, list)
}

fn canvases_and_nested_contexts_in_turn(media_count: usize) -> Vec<LiveContent> {
    (1..=media_count as u64)
        .map(|id| {
            if id % 2 == 1 {
                LiveContent::Canvas(CanvasId(id))
            } else {
                LiveContent::CompositedContext(CompositorContextId(id))
            }
        })
        .collect()
}

fn media_with_layers(planned: &PlannedLayers) -> Vec<LiveContent> {
    planned
        .placement
        .placed_media
        .iter()
        .map(|media| media.content)
        .collect()
}

#[test]
fn every_canvas_and_nested_context_gets_a_layer_however_many_a_page_paints() {
    let (tree, list) = page_of_canvases_and_nested_contexts_in_rows(400);
    let planned = list.planned(&tree, &[]);
    assert_eq!(planned.stack.why_list_is_one_layer, None);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(media_with_layers(&planned), canvases_and_nested_contexts_in_turn(400));
}

// A scroll bar of the viewport is drawn over the document in the space of the viewport, and does not scroll with
// the document.
#[test]
fn a_scroll_bar_of_the_viewport_gets_a_layer_of_its_own() {
    let (tree, viewport, document) = tree_with_document_scroll();
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(scroll_bar(document.spatial, IntRect::new(790, 0, 10, 600)), viewport)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base document", "vertical scroll bar #0 viewport"]
    );
}

// The scroll bars of the viewport are recorded after all else, and past the most carets and scroll bars that get
// layers, they keep theirs before the scroll bars of other scrollers.
#[test]
fn the_scroll_bars_of_the_viewport_keep_their_layers_before_those_of_other_scrollers() {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    let planned = list
        .with(scroll_bar(document.spatial, IntRect::new(790, 0, 10, 600)), viewport)
        .planned(&tree, &[]);
    let scroll_bar_of_viewport = LiveContent::ScrollBar {
        scroll_node: document.spatial,
        vertical: true,
    };
    assert!(
        planned
            .placement
            .placed_media
            .iter()
            .any(|media| media.content == scroll_bar_of_viewport)
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::ScrollBar {
                scroll_node: scroller.spatial,
                vertical: true
            },
            WhyMediaHasNoLayer::MoreMediaThanLayersFor
        )]
    );
}

#[test]
fn a_disjoint_run_after_a_canvas_returns_to_the_base_layer() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let fade = tree.append_effect_node_under(document, effects(0.9, CompositingAndBlendingOperator::Normal));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(20, 20, 100, 100), 1), document)
        .with(fill(IntRect::new(20, 200, 100, 40), GREEN), document)
        .with(fill(IntRect::new(20, 250, 100, 40), GREEN), fade);
    let stack = list.stack(&tree, &[]);
    assert_eq!(layer_kinds(&stack), ["base document", "canvas #0 document"]);
    assert_eq!(
        stack.layer(stack.base_layer).content,
        LayerContent::Painted(&[0..1, 2..4])
    );
}

#[test]
fn a_still_canvas_gets_no_layer_and_does_not_split_the_content_around_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(20, 20, 100, 100), 1), document)
        .with(fill(IntRect::new(40, 40, 100, 100), GREEN), document)
        .with(canvas(IntRect::new(20, 300, 100, 100), 2), document)
        .with(fill(IntRect::new(40, 320, 100, 100), GREEN), document);
    let (storage, tree) = (list.storage(), Arc::new(tree));
    let inputs = InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &[], VIEWPORT);
    assert_eq!(
        layer_kinds(&inputs.plan().stack),
        [
            "base document",
            "canvas #0 document",
            "painted document",
            "canvas #0 document",
            "painted document"
        ]
    );

    let inputs_with_still_canvas = InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &[], VIEWPORT)
        .with_still_canvases([CanvasId(1)].into());
    assert!(!inputs.plan_alike_as(&inputs_with_still_canvas));
    let planned = inputs_with_still_canvas.plan();
    assert_eq!(
        planned.placement.media_without_layers,
        [(LiveContent::Canvas(CanvasId(1)), WhyMediaHasNoLayer::CanvasIsStill)]
    );
    assert_eq!(media_with_layers(&planned), [LiveContent::Canvas(CanvasId(2))]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base document", "canvas #0 document", "painted document"]
    );
    assert!(matches!(
        planned.stack.layer(planned.stack.base_layer).content,
        LayerContent::Painted([runs]) if *runs == (0..3)
    ));

    let inputs_with_every_canvas_still = InputsOfLayerPlan::new(storage, tree, Arc::default(), &[], VIEWPORT)
        .with_still_canvases([CanvasId(1), CanvasId(2)].into());
    assert_eq!(
        layer_kinds(&inputs_with_every_canvas_still.plan().stack),
        ["base document"]
    );
}

#[test]
fn a_fade_over_an_earlier_canvas_gets_layers_above_the_canvas() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let controls = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![opacity_animation_of(controls.effect, 0.2, 1.0)]);
    let planned = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 200, 120), 1), viewport)
        .with(fill(IntRect::new(0, 80, 200, 40), GREEN), controls)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] canvas #0 space=viewport region=[0,0 203x123]",
            "[L2] painted space=viewport inside e1",
            "composited e1 space=viewport: the compositor animates it"
        ]
    );
}

#[test]
fn a_spinner_over_an_earlier_canvas_is_rastered_in_its_own_space_above_the_canvas() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let planned = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 200, 120), 1), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] canvas #0 space=viewport region=[0,0 203x123]",
            "[L2] painted space=animated@s1 in viewport"
        ]
    );
}

// Before the animation starts, at its first keyframe, between its keyframes, at its last keyframe and after its
// end, for an animation that `played_once_after_a_delay` gives.
const SAMPLE_TIMES_NS: [i64; 6] = [0, 200_000_000, 450_000_000, 700_000_000, 1_200_000_000, 2_000_000_000];

fn played_once_after_a_delay(
    animation: crate::visual_animation::VisualAnimation,
) -> crate::visual_animation::VisualAnimation {
    crate::visual_animation::VisualAnimation {
        timing: crate::animation_timing::AnimationEffectTiming {
            start_delay: crate::animation_timing::TimeValue::milliseconds(200.0),
            iteration_count: 1.0,
            ..animation.timing
        },
        ..animation
    }
}

fn layers_planned_alike_for_every_sample(list: &ListOfOneChunk, tree: &VisualContextTree) -> PlannedLayers {
    let planned = list.planned(tree, &[]);
    for time_ns in SAMPLE_TIMES_NS {
        assert!(
            list.planned(&tree.with_visual_animation_samples(time_ns), &[]) == planned,
            "the plan of the sample at {time_ns} ns differs from the plan of the tree"
        );
    }
    planned
}

fn filter_function(
    kind: crate::filter_bytes::FfiFilterFunctionKind,
    amount: f32,
) -> crate::filter_bytes::FfiFilterFunction {
    crate::filter_bytes::FfiFilterFunction {
        kind,
        amount,
        offset_x: 0.0,
        offset_y: 0.0,
        color: Color::TRANSPARENT,
        color_operation: libgfx_rust::ColorFilterType::Grayscale,
    }
}

fn grayscale(amount: f32) -> crate::filter_bytes::FfiFilterFunction {
    filter_function(crate::filter_bytes::FfiFilterFunctionKind::Color, amount)
}

fn blur(radius: f32) -> crate::filter_bytes::FfiFilterFunction {
    filter_function(crate::filter_bytes::FfiFilterFunctionKind::Blur, radius)
}

fn filter_bytes_of(functions: &[crate::filter_bytes::FfiFilterFunction]) -> Option<std::sync::Arc<Vec<u8>>> {
    crate::filter_bytes::filter_functions_graph(functions.iter().copied().map(libgfx_rust::filter::Filter::from))
        .map(|graph| std::sync::Arc::new(graph.serialize()))
}

fn filter_animation_of(
    effect: EffectNodeIndex,
    from: Vec<crate::filter_bytes::FfiFilterFunction>,
    to: Vec<crate::filter_bytes::FfiFilterFunction>,
) -> crate::visual_animation::VisualAnimation {
    let keyframe = |offset: f64, functions| crate::visual_animation::VisualAnimationKeyframe {
        offset,
        easing: crate::easing::Easing::default(),
        value: crate::visual_animation::VisualAnimationValue::Filter(functions),
    };
    animation_of(
        crate::host::FfiVisualAnimationTargetKind::Filter,
        effect.0,
        vec![keyframe(0.0, from), keyframe(1.0, to)],
    )
}

#[derive(Clone, Copy, Debug)]
enum Animated {
    OpacityFromOne,
    ColorFilter,
    BlurFilter,
    BlurFilterFromNone,
    Translation,
    Rotation,
    Scale,
    RotationOutOfPlane,
}

#[derive(Clone, Copy, Debug)]
enum UnderAnimatedNode {
    Fill,
    Canvas,
    BackdropFilter,
    /// A group of its own opacity, holding a fill under an element that blends with what is below it.
    BlendModeInIsolatedGroup,
    /// A group of its own opacity, holding a fill under frosted glass.
    BackdropFilterInIsolatedGroup,
    /// A group of its own opacity, holding a canvas under an element that blends with what is below it.
    BlendModeOverCanvasInIsolatedGroup,
}

const ELEMENT: IntRect = IntRect::new(50, 50, 40, 40);
const WRAPPER_AROUND_ELEMENT: IntRect = IntRect::new(0, 0, 800, 600);
const BLENDING_ELEMENT_IN_ANOTHER_CELL: IntRect = IntRect::new(600, TILE_HEIGHT_IN_DEVICE_PIXELS + 10, 150, 60);

// An element whose own value equals that of the first keyframe of its animation, between two fills of the page.
fn page_with_animated_element(
    animated: Animated,
    under_animated_node: UnderAnimatedNode,
) -> (VisualContextTree, ListOfOneChunk, ContextRef) {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let (element, animation) = match animated {
        Animated::OpacityFromOne => {
            let element = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
            (element, opacity_animation_of(element.effect, 1.0, 0.0))
        }
        Animated::ColorFilter => {
            let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[grayscale(0.0)]));
            let animation = filter_animation_of(element.effect, vec![grayscale(0.0)], vec![grayscale(1.0)]);
            (element, animation)
        }
        Animated::BlurFilter => {
            let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(0.0)]));
            let animation = filter_animation_of(element.effect, vec![blur(0.0)], vec![blur(4.0)]);
            (element, animation)
        }
        Animated::BlurFilterFromNone => {
            let element = element_with_filter(&mut tree, viewport, None);
            let animation = filter_animation_of(element.effect, Vec::new(), vec![blur(4.0)]);
            (element, animation)
        }
        Animated::Translation | Animated::Rotation | Animated::Scale | Animated::RotationOutOfPlane => {
            let element = transformed_context(&mut tree, viewport, ELEMENT.to_float());
            let (kind, from, to) = match animated {
                Animated::Translation => (Kind::TranslateX, 0.0, 100.0),
                Animated::Rotation => (Kind::Rotate, 0.0, 360.0),
                Animated::Scale => (Kind::Scale, 1.0, 2.0),
                _ => (Kind::RotateX, 0.0, 180.0),
            };
            (element, transform_animation_of(element.spatial, kind, from, to))
        }
    };
    tree.set_visual_animations(vec![played_once_after_a_delay(animation)]);
    let list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    let list = match under_animated_node {
        UnderAnimatedNode::Fill => list.with(fill(ELEMENT, GREEN), element),
        UnderAnimatedNode::Canvas => list.with(canvas(ELEMENT, 1), element),
        UnderAnimatedNode::BackdropFilter => {
            let glass = frosted_glass(&mut tree, element, ELEMENT);
            list.with(fill(ELEMENT, GREEN), glass)
        }
        UnderAnimatedNode::BlendModeInIsolatedGroup
        | UnderAnimatedNode::BackdropFilterInIsolatedGroup
        | UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup => {
            let group = tree.append_effect_node_under(element, effects(0.9, CompositingAndBlendingOperator::Normal));
            let reader = match under_animated_node {
                UnderAnimatedNode::BackdropFilterInIsolatedGroup => frosted_glass(&mut tree, group, ELEMENT),
                _ => tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply)),
            };
            let list = match under_animated_node {
                UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup => list.with(canvas(ELEMENT, 1), group),
                _ => list.with(fill(ELEMENT, GREEN), group),
            };
            list.with(fill(ELEMENT, GREEN), reader)
        }
    };
    let list = list.with(fill(IntRect::new(0, 150, 200, 50), GREEN), viewport);
    (tree, list, element)
}

#[test]
fn every_sample_of_an_animation_starting_at_the_value_of_the_tree_is_planned_as_the_tree_is() {
    for animated in [
        Animated::OpacityFromOne,
        Animated::ColorFilter,
        Animated::BlurFilter,
        Animated::BlurFilterFromNone,
        Animated::Translation,
        Animated::Rotation,
        Animated::Scale,
        Animated::RotationOutOfPlane,
    ] {
        for under_animated_node in [
            UnderAnimatedNode::Fill,
            UnderAnimatedNode::Canvas,
            UnderAnimatedNode::BackdropFilter,
            UnderAnimatedNode::BlendModeInIsolatedGroup,
            UnderAnimatedNode::BackdropFilterInIsolatedGroup,
            UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup,
        ] {
            let (tree, list, _) = page_with_animated_element(animated, under_animated_node);
            let stack = layers_planned_alike_for_every_sample(&list, &tree).stack;
            assert!(
                stack.why_list_is_one_layer.is_none(),
                "{animated:?} over {under_animated_node:?} is one layer: {:?}",
                stack.why_list_is_one_layer
            );
        }
    }
}

fn whys_of_composited_effects(planned: &PlannedLayers) -> Vec<(EffectNodeIndex, WhyEffectIsComposited)> {
    planned
        .composited_effects_with_why_and_backdrop_read_reach()
        .map(|(composited, why, _)| (composited.effect, why))
        .collect()
}

#[test]
fn an_opacity_animation_starting_opaque_is_composited_at_every_sample() {
    let (tree, list, element) = page_with_animated_element(Animated::OpacityFromOne, UnderAnimatedNode::Fill);
    assert!(
        tree.with_visual_animation_samples(0)
            .effect_pushes_layer_at_replay(element.effect)
    );
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)]
    );
}

#[test]
fn an_effect_reading_what_is_below_it_in_an_element_whose_opacity_is_animated_reads_the_layer_of_the_element() {
    for under_animated_node in [
        UnderAnimatedNode::BackdropFilter,
        UnderAnimatedNode::BlendModeInIsolatedGroup,
        UnderAnimatedNode::BackdropFilterInIsolatedGroup,
    ] {
        let (tree, list, element) = page_with_animated_element(Animated::OpacityFromOne, under_animated_node);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert!(planned.placement.animations_without_layers.is_empty());
        assert_eq!(
            whys_of_composited_effects(&planned),
            [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)],
            "{under_animated_node:?}"
        );
    }
}

#[test]
fn an_element_whose_opacity_is_animated_and_which_reads_what_is_below_it_has_no_layer() {
    for reads_through_backdrop_filter in [false, true] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let element = if reads_through_backdrop_filter {
            frosted_glass(&mut tree, viewport, ELEMENT)
        } else {
            tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Multiply))
        };
        tree.set_visual_animations(vec![played_once_after_a_delay(opacity_animation_of(
            element.effect,
            1.0,
            0.0,
        ))]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), element);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert_eq!(
            planned.placement.animations_without_layers,
            [(
                AnimatedNode::Effect(element.effect),
                WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt
            )]
        );
    }
}

// An element whose opacity is animated in a group, inside a wrapper of `wrapper_opacity` where there is one, under a
// later element of the group that blends with what is below it and draws `drawn_by_blending_element`.
fn group_with_animated_element_under_blending_element(
    wrapper_opacity: Option<f32>,
    drawn_by_blending_element: impl crate::display_list::commands::DisplayListCommand,
) -> (VisualContextTree, ListOfOneChunk, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.99, CompositingAndBlendingOperator::Normal));
    let wrapper = wrapper_opacity
        .map(|opacity| tree.append_effect_node_under(group, effects(opacity, CompositingAndBlendingOperator::Normal)));
    let element = tree.append_effect_node_under(
        wrapper.unwrap_or(group),
        effects(1.0, CompositingAndBlendingOperator::Normal),
    );
    let blending_element = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Overlay));
    tree.set_visual_animations(vec![played_once_after_a_delay(opacity_animation_of(
        element.effect,
        1.0,
        0.0,
    ))]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    if let Some(wrapper) = wrapper {
        list = list.with(fill(WRAPPER_AROUND_ELEMENT, GREEN), wrapper);
    }
    let list = list
        .with(fill(ELEMENT, GREEN), element)
        .with(drawn_by_blending_element, blending_element);
    (tree, list, element, blending_element)
}

#[test]
fn root_and_isolated_readers_are_promoted_only_where_their_backdrop_crosses_layers() {
    for isolated in [false, true] {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let group = if isolated {
            tree.append_effect_node_under(root, effects(0.9, CompositingAndBlendingOperator::Normal))
        } else {
            root
        };
        let reader = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply));
        for (top, overlaps) in [(50, true), (150, false)] {
            let plan = ListOfOneChunk::default()
                .with(fill(VIEWPORT, GREEN), group)
                .with(canvas(IntRect::new(10, 10, 100, 100), 1), group)
                .with(fill(IntRect::new(10, top, 600, 30), GREEN), reader)
                .planned(&tree, &[]);
            assert_eq!(plan.stack.why_list_is_one_layer, None);
            let promoted = plan.stack.groups().find(|node| node.effect == reader.effect);
            assert_eq!(promoted.is_some(), overlaps);
            if let Some(promoted) = promoted {
                assert_eq!(
                    promoted.parent.map(|parent| plan.stack.group(parent).effect),
                    isolated.then_some(group.effect)
                );
            }
        }
    }
}

#[test]
fn an_animated_backdrop_read_sweeps_its_blur_margin_in_the_parent_space() {
    let (mut tree, root) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(root, effects(0.9, CompositingAndBlendingOperator::Normal));
    let rect = IntRect::new(110, 20, 20, 20);
    let slide = transformed_context(&mut tree, group, rect.to_float());
    let glass = frosted_glass(&mut tree, slide, rect);
    tree.set_visual_animations(vec![transform_animation_of(
        slide.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    )]);
    let list = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 100, 100), 1), group)
        .with(fill(rect, GREEN), glass);
    let planned = list.planned(&tree, &[]);
    assert!(planned.stack.groups().any(|g| g.effect == glass.effect));
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
}

#[test]
fn a_list_that_enters_an_effect_twice_is_one_layer() {
    let (mut tree, root) = tree_with_root_isolation_effect(1.0);
    let translucent = tree.append_effect_node_under(root, effects(0.5, CompositingAndBlendingOperator::Normal));
    let rect = IntRect::new(10, 10, 100, 100);
    let planned = ListOfOneChunk::default()
        .with(fill(rect, GREEN), translucent)
        .with(fill(rect, GREEN), root)
        .with(canvas(rect, 1), translucent)
        .planned(&tree, &[]);
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::EffectIsEnteredTwice)
    );
}

#[test]
fn a_reader_of_an_earlier_animated_layer_is_composited() {
    let (tree, list, element, reader) =
        group_with_animated_element_under_blending_element(None, fill(IntRect::new(0, 0, 200, 200), GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let reasons = whys_of_composited_effects(&planned);
    assert!(reasons.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(reasons.contains(&(reader.effect, WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)));

    // Where the blending element reads nothing where the animated element reaches, the animation keeps its layer.
    let (tree, list, element, _) =
        group_with_animated_element_under_blending_element(None, fill(IntRect::new(0, 2000, 200, 200), GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt))
    );
}

#[test]
fn a_reader_of_the_wrapper_of_an_animated_layer_is_composited() {
    // The blending element reads nothing where the animated element reaches, but it reads where the wrapper around
    // it reaches, which a layer of the animation would composite.
    let (tree, list, element, reader) =
        group_with_animated_element_under_blending_element(Some(0.99), fill(BLENDING_ELEMENT_IN_ANOTHER_CELL, GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let reasons = whys_of_composited_effects(&planned);
    assert!(reasons.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(reasons.contains(&(reader.effect, WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)));
}

#[test]
fn an_animation_in_a_wrapper_that_pushes_no_layer_keeps_its_layer() {
    // The wrapper replays straight into its group, so a layer of the animation composites only the animated element,
    // which the blending element reads nothing of.
    let (tree, list, element, _) =
        group_with_animated_element_under_blending_element(Some(1.0), fill(BLENDING_ELEMENT_IN_ANOTHER_CELL, GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt))
    );
}

#[test]
fn an_animation_under_a_blending_element_composited_for_its_canvas_keeps_its_layer() {
    let (tree, list, element, blending_element) =
        group_with_animated_element_under_blending_element(None, canvas(IntRect::new(0, 0, 200, 200), 1));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    let whys = whys_of_composited_effects(&planned);
    assert!(whys.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(whys.iter().any(|&(effect, _)| effect == blending_element.effect));
}

#[test]
fn a_color_filter_animation_is_composited_and_a_blur_animation_is_not() {
    let (tree, list, element) = page_with_animated_element(Animated::ColorFilter, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)]
    );

    let (tree, list, element) = page_with_animated_element(Animated::BlurFilter, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().len() == 0);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );

    // Also where the tree holds no filter, as the first keyframe gives none.
    let (tree, list, element) = page_with_animated_element(Animated::BlurFilterFromNone, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );
}

#[test]
fn an_element_with_its_own_blur_animated_between_color_filters_is_planned_for_its_blur() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(5.0)]));
    tree.set_visual_animations(vec![filter_animation_of(
        element.effect,
        vec![grayscale(0.0)],
        vec![grayscale(1.0)],
    )]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(fill(ELEMENT, GREEN), element)
        .planned(&tree, &[]);
    assert!(planned.stack.groups().len() == 0);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );
}

#[test]
fn a_blur_animation_whose_easing_overshoots_reads_farther_than_is_known() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(0.0)]));
    let mut animation = filter_animation_of(element.effect, vec![blur(0.0)], vec![blur(4.0)]);
    animation.keyframes[0].easing = crate::easing::Easing::CubicBezier {
        x1: 0.3,
        y1: 1.6,
        x2: 0.6,
        y2: 1.0,
    };
    tree.set_visual_animations(vec![animation]);
    assert_eq!(
        ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(canvas(ELEMENT, 1), element)
            .planned(&tree, &[])
            .placement
            .media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(
                WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed
            )
        )]
    );
}

#[test]
fn transforms_that_stay_in_the_plane_get_spaces_and_one_that_leaves_it_keeps_its_canvas_from_a_layer() {
    for animated in [Animated::Translation, Animated::Rotation, Animated::Scale] {
        let (tree, list, element) = page_with_animated_element(animated, UnderAnimatedNode::Canvas);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert_eq!(
            space_names(&planned.stack),
            ["viewport", &format!("animated@s{} in viewport", element.spatial.0)]
        );
        assert!(planned.placement.media_without_layers.is_empty());
    }
    let (tree, list, _) = page_with_animated_element(Animated::RotationOutOfPlane, UnderAnimatedNode::Canvas);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(space_names(&planned.stack), ["viewport"]);
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::UnderTransformThatIsNot2DAffine
        )]
    );
}

#[test]
fn a_backdrop_filter_moved_by_a_transform_animation_reads_anywhere() {
    let (tree, list, _) = page_with_animated_element(Animated::Translation, UnderAnimatedNode::BackdropFilter);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(space_names(&planned.stack), ["viewport"]);
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, VIEWPORT)])
    );
}

#[test]
fn an_effect_reading_an_isolated_group_that_a_transform_animation_moves_is_drawn_in_the_space_of_the_animation() {
    for under_animated_node in [
        UnderAnimatedNode::BlendModeInIsolatedGroup,
        UnderAnimatedNode::BackdropFilterInIsolatedGroup,
    ] {
        for animated in [Animated::Translation, Animated::Rotation, Animated::Scale] {
            let (tree, list, _) = page_with_animated_element(animated, under_animated_node);
            let planned = layers_planned_alike_for_every_sample(&list, &tree);
            assert!(
                planned.placement.animations_without_layers.is_empty(),
                "{animated:?} over {under_animated_node:?}"
            );
            assert!(planned.stack.swept_reach_in_parent_space_by_space_index[1].is_some());
            assert!(planned.stack.groups().next().is_none());
        }
    }
}

fn slide_played_once_after_a_delay(slide: SpatialNodeIndex) -> crate::visual_animation::VisualAnimation {
    played_once_after_a_delay(transform_animation_of(
        slide,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    ))
}

// A translucent group that holds a slide, which holds an element that blends with what is below it. Gives the tree, the
// list, the group and the slide.
fn page_with_blending_element_in_slide_in_group(
    group_holds_more_than_slide: bool,
) -> (VisualContextTree, ListOfOneChunk, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.9, CompositingAndBlendingOperator::Normal));
    let slide = transformed_context(&mut tree, group, ELEMENT.to_float());
    let blending_element = tree.append_effect_node_under(slide, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![slide_played_once_after_a_delay(slide.spatial)]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    if group_holds_more_than_slide {
        list = list.with(fill(IntRect::new(0, 0, 200, 200), GREEN), group);
    }
    let list = list
        .with(fill(ELEMENT, GREEN), slide)
        .with(fill(ELEMENT, GREEN), blending_element);
    (tree, list, group, slide)
}

#[test]
fn an_effect_reading_a_group_that_holds_only_what_a_transform_animation_moves_is_drawn_in_the_space_of_the_animation() {
    let (tree, list, group, _) = page_with_blending_element_in_slide_in_group(false);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(group.effect, WhyEffectIsComposited::ItHoldsContentInAnotherSpace)]
    );
}

fn assert_transform_animation_has_no_layer_as_it_holds_a_reader(planned: &PlannedLayers, animated: SpatialNodeIndex) {
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(animated),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        )]
    );
    assert!(
        planned
            .placement
            .runs
            .iter()
            .all(|run| run.location.raster_space_index == RasterSpaceIndex::VIEWPORT)
    );
}

#[test]
fn a_transform_animation_has_no_space_where_a_canvas_cuts_what_an_effect_it_moves_reads() {
    let (tree, list, element) = page_with_animated_element(
        Animated::Translation,
        UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup,
    );
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, element.spatial);
}

#[test]
fn a_transform_animation_has_no_space_where_an_effect_it_moves_reads_a_group_that_holds_more_than_it_moves() {
    let (tree, list, _, slide) = page_with_blending_element_in_slide_in_group(true);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
}

#[test]
fn a_transform_animation_has_no_space_where_a_clip_around_it_can_cut_what_a_backdrop_filter_it_moves_reads() {
    for reader_has_backdrop_filter in [false, true] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let clipped = clipped_context(
            &mut tree,
            viewport,
            IntRect::new(0, 0, 100, 100),
            libgfx_rust::CornerRadii::default(),
        );
        let slide = transformed_context(&mut tree, clipped, ELEMENT.to_float());
        let group = tree.append_effect_node_under(slide, effects(0.9, CompositingAndBlendingOperator::Normal));
        let reader = if reader_has_backdrop_filter {
            frosted_glass(&mut tree, group, ELEMENT)
        } else {
            tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply))
        };
        tree.set_visual_animations(vec![slide_played_once_after_a_delay(slide.spatial)]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), group)
            .with(fill(ELEMENT, GREEN), reader);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        if reader_has_backdrop_filter {
            assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
        } else {
            assert!(planned.placement.animations_without_layers.is_empty());
            assert!(planned.stack.swept_reach_in_parent_space_by_space_index[1].is_some());
        }
    }
}

#[test]
fn a_plane_whose_animation_turns_it_out_of_its_sorting_context_is_sorted_by_depth_at_every_sample() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let plane_of = |tree: &mut VisualContextTree, parent: SpatialNodeIndex, root: Option<SpatialNodeIndex>| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                sorting_context_root_index: root,
                establishes_sorting_context: root.is_none(),
                ..transform(ELEMENT.to_float())
            }),
            parent,
        )
    };
    let root = plane_of(&mut tree, viewport.spatial, None);
    let still_plane = plane_of(&mut tree, root, Some(root));
    let turning_plane = plane_of(&mut tree, root, Some(root));
    tree.set_visual_animations(vec![played_once_after_a_delay(transform_animation_of(
        turning_plane,
        Kind::RotateY,
        0.0,
        180.0,
    ))]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(
            fill(ELEMENT, GREEN),
            ContextRef {
                spatial: still_plane,
                ..viewport
            },
        )
        .with(
            fill(ELEMENT, GREEN),
            ContextRef {
                spatial: turning_plane,
                ..viewport
            },
        );
    // Replay sorts the planes by depth where they leave the plane of their context in the frame.
    assert!(!tree.with_visual_animation_samples(0).sorts_planes_by_depth());
    assert!(tree.with_visual_animation_samples(700_000_000).sorts_planes_by_depth());
    let storage = DisplayListStorage::of_builder(&list.builder);
    for time_ns in SAMPLE_TIMES_NS {
        let sample = tree.with_visual_animation_samples(time_ns);
        assert!(sample.may_sort_planes_by_depth());
        assert_eq!(
            sample.roots_of_contexts_sorting_planes_by_depth()[turning_plane.0 as usize],
            Some(root)
        );
        let depth_sorting = storage.depth_sorting(&sample);
        assert!(!depth_sorting.run_is_sorted_by_depth(storage.run(0)));
        assert!(
            depth_sorting.run_is_sorted_by_depth(storage.run(1))
                && depth_sorting.run_is_sorted_by_depth(storage.run(2))
        );
    }
    let stack = layers_planned_alike_for_every_sample(&list, &tree).stack;
    assert!(stack.layering_obstacles.sorts_planes_by_depth);
    assert!(stack.why_list_is_one_layer.is_none());
}

fn tree_with_blending_element_in_plane_sorted_by_depth(
    blends_within_group_of_its_own: bool,
) -> (VisualContextTree, ContextRef, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let context_root = tree.append_spatial(
        SpatialData::Transform(TransformData {
            establishes_sorting_context: true,
            ..transform(VIEWPORT.to_float())
        }),
        viewport.spatial,
    );
    let mut moved_forward = FloatMatrix4x4::identity();
    moved_forward.elements[2][3] = 10.0;
    let plane = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Transform(TransformData {
                matrix: moved_forward,
                sorting_context_root_index: Some(context_root),
                ..transform(ELEMENT.to_float())
            }),
            context_root,
        ),
        ..viewport
    };
    let backdrop = if blends_within_group_of_its_own {
        tree.append_effect_node_under(plane, effects(0.99, CompositingAndBlendingOperator::Normal))
    } else {
        plane
    };
    let blending_element =
        tree.append_effect_node_under(backdrop, effects(1.0, CompositingAndBlendingOperator::Overlay));
    assert!(tree.sorts_planes_by_depth());
    (tree, viewport, backdrop, blending_element)
}

fn show_an_empty_plane_of_context_in_perspective(tree: &mut VisualContextTree, context_root: SpatialNodeIndex) {
    let mut receding = FloatMatrix4x4::identity();
    receding.elements[3][0] = 0.001;
    tree.append_spatial(
        SpatialData::Transform(TransformData {
            matrix: receding,
            sorting_context_root_index: Some(context_root),
            ..transform(ELEMENT.to_float())
        }),
        context_root,
    );
}

#[test]
fn the_planes_of_a_3d_rendering_context_get_layers_in_spaces_of_their_own() {
    let (mut tree, viewport, plane, _) = tree_with_blending_element_in_plane_sorted_by_depth(false);
    show_an_empty_plane_of_context_in_perspective(&mut tree, SpatialNodeIndex(1));
    let planned = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(ELEMENT, GREEN), plane)
        .with(fill(ELEMENT, GREEN), viewport)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted plane@s2 in plane@s1 in viewport",
            "painted viewport"
        ]
    );
    assert!(matches!(
        planned.stack.layer(LayerIndex(1)).content,
        LayerContent::Painted([runs]) if *runs == (1..2)
    ));
}

// A card whose element has an opacity, a plane of a context that a context of the card's face is nested in.
#[test]
fn the_effect_of_the_element_of_a_plane_is_composited_around_the_layers_of_the_plane_and_its_nested_context() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let root_of_context = |tree: &mut VisualContextTree, parent: SpatialNodeIndex| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                establishes_sorting_context: true,
                ..transform(ELEMENT.to_float())
            }),
            parent,
        )
    };
    let plane = |tree: &mut VisualContextTree, matrix: FloatMatrix4x4, root: SpatialNodeIndex| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                matrix,
                sorting_context_root_index: Some(root),
                ..transform(ELEMENT.to_float())
            }),
            root,
        )
    };
    let mut moved_forward = FloatMatrix4x4::identity();
    moved_forward.elements[2][3] = 10.0;
    let mut turned = FloatMatrix4x4::identity();
    turned.elements[0][2] = 0.5;
    turned.elements[2][0] = -0.5;
    let context_root = root_of_context(&mut tree, viewport.spatial);
    let card = plane(&mut tree, moved_forward, context_root);
    let root_of_face_context = root_of_context(&mut tree, card);
    let face = plane(&mut tree, turned, root_of_face_context);
    show_an_empty_plane_of_context_in_perspective(&mut tree, context_root);
    let faded = tree.append_effect_node_under(
        ContextRef {
            spatial: context_root,
            ..viewport
        },
        effects(0.5, CompositingAndBlendingOperator::Normal),
    );
    let planned = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(ELEMENT, GREEN), ContextRef { spatial: card, ..faded })
        .with(fill(ELEMENT, GREEN), ContextRef { spatial: face, ..faded })
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted plane@s2 in plane@s1 in viewport",
            "painted plane@s4 in plane@s3 in plane@s2 in plane@s1 in viewport"
        ]
    );
    for layer in [LayerIndex(1), LayerIndex(2)] {
        assert_eq!(planned.stack.effect_of_layer(layer), Some(faded.effect));
    }
}

#[test]
fn a_blending_element_in_a_plane_sorted_by_depth_blends_within_the_layer_of_its_plane() {
    for isolated in [false, true] {
        let (mut tree, viewport, backdrop, reader) = tree_with_blending_element_in_plane_sorted_by_depth(isolated);
        show_an_empty_plane_of_context_in_perspective(&mut tree, SpatialNodeIndex(1));
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), viewport)
            .with(fill(ELEMENT, GREEN), backdrop)
            .with(fill(ELEMENT, GREEN), reader);
        let planned = list.planned(&tree, &[]);
        assert_eq!(planned.stack.why_list_is_one_layer, None);
        assert!(planned.stack.groups().next().is_none());
        assert_eq!(
            layer_kinds(&planned.stack),
            ["base viewport", "painted plane@s2 in plane@s1 in viewport"]
        );
        assert!(matches!(
            planned.stack.layer(LayerIndex(1)).content,
            LayerContent::Painted([runs]) if *runs == (1..list.storage().run_count())
        ));
    }
}

#[test]
fn a_list_whose_depth_sort_replays_some_of_what_an_effect_applies_to_is_one_layer() {
    let (tree, viewport, translucent, _) = tree_with_blending_element_in_plane_sorted_by_depth(true);
    let outside_the_depth_sort = ContextRef {
        spatial: viewport.spatial,
        ..translucent
    };
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), translucent)
        .with(canvas(ELEMENT, 1), outside_the_depth_sort)
        .planned(&tree, &[]);
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::EffectIsEnteredTwice)
    );
}

#[test]
fn a_canvas_replayed_with_a_backdrop_leaves_the_first_foreign_layer_at_ordinal_zero() {
    let (mut tree, viewport, backdrop, _) = tree_with_blending_element_in_plane_sorted_by_depth(false);
    let reader = frosted_glass(&mut tree, backdrop, ELEMENT);
    let list = ListOfOneChunk::default()
        .with(canvas(ELEMENT, 1), viewport)
        .with(fill(ELEMENT, GREEN), backdrop)
        .with(fill(ELEMENT, GREEN), reader)
        .with(canvas(ELEMENT, 1), viewport)
        .with(canvas(ELEMENT, 1), viewport);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "canvas #0 viewport", "canvas #1 viewport"]
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::ReplayedWithBackdrop
        )]
    );
    assert!(matches!(
        planned.stack.layer(planned.stack.base_layer).content,
        LayerContent::Painted([runs]) if *runs == (0..3)
    ));
}

#[test]
fn a_rotation_out_of_the_plane_stays_in_it_only_where_it_keeps_its_angle() {
    use crate::display_list::animated_transform_spaces::transform_animation_stays_in_plane;
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let node = SpatialNodeIndex(1);
    assert!(transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::Rotate,
        0.0,
        360.0
    )));
    assert!(transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateX,
        0.0,
        0.0
    )));
    // Each keyframe is in the plane within the precision of a rotation matrix, but the angle changes.
    assert!(!transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateX,
        0.0,
        1e-8
    )));
    assert!(!transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateY,
        0.0,
        180.0
    )));
}

#[test]
fn a_plan_holds_wherever_a_sticky_box_that_anchors_a_space_is_held() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let sticky_data = box_sticking_to_top_of_document(document.spatial, 100.0, 50.0);
    let (_, highest_offset) = sticky_data.offset_range_without_sticky_ancestors();
    let sticky_node = tree.append_spatial(SpatialData::Sticky(sticky_data), document.spatial);
    let sticky = ContextRef {
        spatial: sticky_node,
        ..document
    };
    // The box comes over what the document paints after it only once the document is scrolled.
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 100, 800, 50), GREEN), sticky)
        .with(canvas(IntRect::new(10, 110, 30, 30), 1), sticky)
        .with(fill(IntRect::new(0, 900, 800, 100), GREEN), document);
    let stack_with_box_held_at = |offset: FloatPoint| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[sticky_node.0 as usize] = offset;
        list.stack(&tree, &offsets)
    };

    let stack = stack_with_box_held_at(FloatPoint::default());
    assert!(
        stack
            .spaces
            .iter()
            .any(|space| matches!(space.anchor_kind, RasterSpaceAnchorKind::StickyBox { .. }))
    );
    assert!(highest_offset.y > 800.0);
    // The compositor holds the box at offsets of its own as it scrolls the document.
    for y in [800.0, highest_offset.y] {
        assert_eq!(stack_with_box_held_at(FloatPoint { x: 0.0, y }), stack);
    }

    // WebContent does not plan again as it publishes where the box is held.
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let inputs_with_box_held_at = |y: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[sticky_node.0 as usize].y = y;
        InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &offsets, VIEWPORT)
    };
    assert!(inputs_with_box_held_at(0.0).plan_alike_as(&inputs_with_box_held_at(800.0)));
}

fn scroller_with_record(
    tree: &mut VisualContextTree,
    records: &mut Vec<CompositorScrollNodeRecord>,
    parent: ContextRef,
    scrollport: IntRect,
    max_scroll_offset_y: f32,
) -> ContextRef {
    let clipped_to_scrollport = clipped_context(tree, parent, scrollport, libgfx_rust::CornerRadii::default());
    let scroller = scroll_node(tree, parent.spatial);
    records.push(scroll_record(
        scroller,
        parent.spatial,
        scrollport,
        max_scroll_offset_y,
        false,
    ));
    ContextRef {
        spatial: scroller,
        ..clipped_to_scrollport
    }
}

#[test]
fn a_backdrop_filter_that_the_compositor_scrolls_within_a_space_is_not_placed_under_its_composite_clips() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let outer_scroller = scroller_with_record(&mut tree, &mut records, document, IntRect::new(0, 0, 400, 400), 10.0);
    for index in 0..5 {
        scroller_with_record(
            &mut tree,
            &mut records,
            document,
            IntRect::new(420, 80 * index, 300, 70),
            500.0,
        );
    }
    // The inner scroller is past the most scrollers that get spaces, so the compositor scrolls it within the space
    // of the outer scroller.
    let inner_scroller = scroller_with_record(
        &mut tree,
        &mut records,
        outer_scroller,
        IntRect::new(0, 100, 400, 200),
        500.0,
    );
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let glass = frosted_glass(&mut tree, inner_scroller, IntRect::new(50, 150, 100, 100));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 400, 1000), GREEN), outer_scroller)
        .with(fill(IntRect::new(50, 150, 100, 100), GREEN), glass)
        .planned(&tree, &[]);
    let space_of_outer_scroller = planned
        .stack
        .spaces
        .iter()
        .position(|space| space.anchor == outer_scroller.spatial)
        .expect("the outer scroller anchors a space");
    assert!(
        planned
            .stack
            .spaces
            .iter()
            .all(|space| space.anchor != inner_scroller.spatial)
    );
    // Scrolled to the end of its range, the inner scroller moves the glass far past the outer scrollport, which
    // would cut what the glass reads where it is composited in the space of the outer scroller.
    let run_of_glass = planned.placement.runs.last().expect("the run of the glass is placed");
    assert_ne!(run_of_glass.location.raster_space_index.0, space_of_outer_scroller);
}

#[test]
fn content_painted_after_a_sticky_toolbar_covers_a_spinner_in_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let toolbar_top = TILE_HEIGHT_IN_DEVICE_PIXELS - 60;
    let toolbar = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Sticky(box_sticking_to_top_of_document(
                document.spatial,
                toolbar_top as f32,
                120.0,
            )),
            document.spatial,
        ),
        ..document
    };
    // The label and the spinner of the toolbar are in different cells, and the card covers both of them.
    let label = IntRect::new(10, toolbar_top + 5, 100, 20);
    let spinner_box = IntRect::new(650, toolbar_top + 85, 20, 20);
    let card = IntRect::new(0, toolbar_top, 800, 120);
    assert_ne!(
        CellRange::touched_by(label),
        CellRange::touched_by(spinner_box),
        "the label and the spinner are in different cells"
    );
    let spinner = spinner_in(&mut tree, toolbar, spinner_box.to_float());
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(label, GREEN), toolbar)
        .with(fill(spinner_box, GREEN), spinner)
        .with(fill(card, GREEN), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        space_names(&planned.stack),
        [
            "viewport",
            "document",
            "sticky@s2 in document",
            "animated@s3 in sticky@s2 in document"
        ]
    );
    let layer_of_card = planned.stack.layer_of_run(3).unwrap();
    assert_ne!(layer_of_card, planned.stack.base_layer);
}

#[test]
fn raster_scale_preserves_run_ownership_and_scales_offsets() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(500, 490, 100, 40), 1), document)
        .with(fill(IntRect::new(400, 400, 400, 400), GREEN), document)
        .stack(&tree, &[]);
    let mut scroll_offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
    scroll_offsets[document.spatial.0 as usize] = FloatPoint { x: 0.0, y: 100.0 };
    let composite_offsets_of_plan = stack.composite_offsets(&scroll_offsets);
    for factor in [2, 4] {
        let stack_at_scale = stack.at_raster_scale(factor);
        assert_eq!(stack.layers().len(), stack_at_scale.layers().len());
        for (original, scaled) in stack.layers().zip(stack_at_scale.layers()) {
            assert_eq!(original.identity, scaled.identity);
        }
        for run in 0..3 {
            assert_eq!(stack.layer_of_run(run), stack_at_scale.layer_of_run(run));
        }
        let composite_offsets_at_scale: Vec<libgfx_rust::IntPoint> = composite_offsets_of_plan
            .iter()
            .map(|offset| libgfx_rust::IntPoint {
                x: offset.x * factor,
                y: offset.y * factor,
            })
            .collect();
        assert_eq!(
            stack_at_scale.composite_offsets(&scroll_offsets),
            composite_offsets_at_scale
        );
    }
}

#[test]
fn a_slide_farther_than_extents_reach_reaches_the_whole_viewport() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slider = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(
        slider.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        -3.0e9,
        3.0e9,
    )]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 800, 56))
    );
}

#[test]
fn a_slide_from_very_far_away_reaches_where_it_ends() {
    use crate::easing::FfiLinearEasingPoint;
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let slide_whose_keyframes_start_very_far_away = |node| transform_animation_of(node, Kind::TranslateX, -1.0e10, 0.0);
    let slide_whose_easing_starts_very_far_away = |node| {
        let mut animation = transform_animation_of(node, Kind::TranslateX, -20.0, 0.0);
        animation.keyframes[0].easing = crate::easing::Easing::Linear(
            [(0.0, -500_000_000.0), (0.5, 1.0), (1.0, 1.0)]
                .map(|(input, output)| FfiLinearEasingPoint { input, output })
                .to_vec(),
        );
        animation
    };
    let slides: [&dyn Fn(SpatialNodeIndex) -> crate::visual_animation::VisualAnimation; 2] = [
        &slide_whose_keyframes_start_very_far_away,
        &slide_whose_easing_starts_very_far_away,
    ];
    for slide_of in slides {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let track = clipped_context(
            &mut tree,
            viewport,
            IntRect::new(100, 0, 200, 50),
            libgfx_rust::CornerRadii::uniform(0),
        );
        let slider = transformed_context(&mut tree, track, FloatRect::new(100.0, 0.0, 50.0, 50.0));
        tree.set_visual_animations(vec![slide_of(slider.spatial)]);
        let stack = ListOfOneChunk::default()
            .with(fill(IntRect::new(100, 0, 50, 50), GREEN), slider)
            .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
            .stack(&tree, &[]);
        assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
        // From the left edge of the clip to where the slide ends, with what antialiasing draws around both.
        assert_eq!(
            stack.swept_reach_in_parent_space_by_space_index[1],
            Some(IntRect::new(97, 0, 59, 53))
        );
    }
}

#[test]
fn a_plan_holds_for_a_tree_that_differs_only_in_what_the_main_thread_keeps_of_its_nodes() {
    let (tree, _, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    let storage = DisplayListStorage::of_builder(&list.builder);
    let mut tree_of_other_paintable = tree.clone();
    let SpatialData::Scroll(scroll) = &mut tree_of_other_paintable.spatial_nodes[document.spatial.0 as usize].data
    else {
        unreachable!("the document scrolls");
    };
    scroll.state_slot = 3;
    scroll.owner_paintable = NodeSlotId::new(5, 1);
    let inputs = InputsOfLayerPlan::new(storage.clone(), Arc::new(tree), Arc::default(), &[], VIEWPORT);
    assert!(inputs.plan_alike_as(&InputsOfLayerPlan::new(
        storage,
        Arc::new(tree_of_other_paintable),
        Arc::default(),
        &[],
        VIEWPORT
    )));
}

#[test]
fn a_plan_holds_for_inputs_that_differ_only_in_what_it_does_not_read() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let scroller = scroll_node(&mut tree, document.spatial);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(
            fill(IntRect::new(0, 0, 100, 100), GREEN),
            ContextRef {
                spatial: scroller,
                ..document
            },
        );
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let offsets = |document_y: f32, scroller_y: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[document.spatial.0 as usize].y = document_y;
        offsets[scroller.0 as usize].y = scroller_y;
        offsets
    };
    let inputs = InputsOfLayerPlan::new(
        storage.clone(),
        tree.clone(),
        Arc::default(),
        &offsets(0.0, 0.0),
        VIEWPORT,
    );

    // A plan holds wherever the document is scrolled to, and not where a scroller that is not in use is.
    // Inputs made after these for the same tree and scrollers in use take what plans work out of those from them.
    let inputs_after = InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        &offsets(700.0, 0.0),
        VIEWPORT,
    );
    assert!(Arc::ptr_eq(&inputs.anchors_of_tree, &inputs_after.anchors_of_tree));
    assert!(inputs.plan_alike_as(&inputs_after));
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        &offsets(0.0, 30.0),
        VIEWPORT,
    )));
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        &offsets(0.0, 0.0),
        IntRect::new(0, 0, 800, 500),
    )));
    // A list is told apart by its chunks, and a tree by its content.
    let list_of_same_chunks = DisplayListStorage::of_builder(&list.builder);
    let tree_of_same_content = Arc::new((*tree).clone());
    assert!(inputs.plan_alike_as(&InputsOfLayerPlan::new(
        list_of_same_chunks,
        tree_of_same_content,
        Arc::default(),
        &[],
        VIEWPORT
    )));
    let mut tree_of_other_content = (*tree).clone();
    scroll_node(&mut tree_of_other_content, document.spatial);
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new(
        storage,
        Arc::new(tree_of_other_content),
        Arc::default(),
        &[],
        VIEWPORT
    )));
    let other_list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new(
        DisplayListStorage::of_builder(&other_list.builder),
        tree.clone(),
        Arc::default(),
        &[],
        VIEWPORT
    )));
    assert_eq!(inputs.plan().stack, list.stack(&tree, &offsets(700.0, 0.0)));
}

#[test]
fn the_content_of_a_scroller_gets_layers_that_follow_it_only_while_the_scroller_is_in_use() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 200, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 700), GREEN), scroller);
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let inputs = |scrollers_in_use: &[SpatialNodeIndex], scroll_offset_of_scroller: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[scroller.spatial.0 as usize].y = scroll_offset_of_scroller;
        InputsOfLayerPlan::new(
            storage.clone(),
            tree.clone(),
            scrollers_in_use.into(),
            &offsets,
            VIEWPORT,
        )
    };

    // What a scroller that is not in use holds is painted with what is around it, where the scroller is scrolled to.
    let inputs_with_no_scroller_in_use = inputs(&[], 0.0);
    assert_eq!(
        layer_kinds(&inputs_with_no_scroller_in_use.plan().stack),
        ["base document"]
    );
    assert!(!inputs_with_no_scroller_in_use.plan_alike_as(&inputs(&[], 30.0)));

    let inputs_with_scroller_in_use = inputs(&[scroller.spatial], 0.0);
    assert!(!inputs_with_no_scroller_in_use.plan_alike_as(&inputs_with_scroller_in_use));
    assert_eq!(
        layer_kinds(&inputs_with_scroller_in_use.plan().stack),
        ["base document", "painted scroller@s2 in document"]
    );
    assert!(inputs_with_scroller_in_use.plan_alike_as(&inputs(&[scroller.spatial], 30.0)));
}

fn reach_in_viewport(animation_index: u32, reach: IntRect) -> AnimatedContentReach {
    AnimatedContentReach {
        animation_index,
        raster_space_index: RasterSpaceIndex::VIEWPORT,
        reach,
    }
}

// Where the fill of `ELEMENT` can show in the viewport, antialiased.
const REACH_OF_ELEMENT: IntRect = IntRect::new(47, 47, 46, 46);

#[test]
fn an_opacity_animation_with_a_layer_reaches_where_its_content_shows() {
    let (tree, list, _) = page_with_animated_element(Animated::OpacityFromOne, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().next().is_some());
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, REACH_OF_ELEMENT)])
    );
}

#[test]
fn an_opacity_animation_without_a_layer_reaches_where_its_content_shows() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let blend = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![opacity_animation_of(blend.effect, 1.0, 0.0)]);
    let list = ListOfOneChunk::default().with(fill(ELEMENT, GREEN), blend);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().next().is_none());
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, REACH_OF_ELEMENT)])
    );
}

#[test]
fn a_translation_with_a_space_reaches_wherever_it_takes_its_content() {
    let (tree, list, _) = page_with_animated_element(Animated::Translation, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let swept_reach = planned.stack.swept_reach_in_parent_space_by_space_index[1]
        .expect("the translated element has a space of its own");
    assert!(swept_reach.contains_rect(ELEMENT.translated(100, 0)));
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept_reach)])
    );
}

#[test]
fn a_translation_holding_an_effect_that_blends_within_it_reaches_wherever_it_takes_its_content() {
    let (tree, list, _) =
        page_with_animated_element(Animated::Translation, UnderAnimatedNode::BlendModeInIsolatedGroup);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let swept_reach = planned.stack.swept_reach_in_parent_space_by_space_index[1]
        .expect("the translated element has a space of its own");
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept_reach)])
    );
}

#[test]
fn a_slide_clipped_out_of_the_viewport_that_holds_an_effect_blending_within_it_shows_nowhere() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let clipped_out_of_viewport = clipped_context(
        &mut tree,
        viewport,
        IntRect::new(-400, 0, 200, 100),
        libgfx_rust::CornerRadii::uniform(0),
    );
    let slide = transformed_context(
        &mut tree,
        clipped_out_of_viewport,
        FloatRect::new(-400.0, 0.0, 50.0, 50.0),
    );
    let group = tree.append_effect_node_under(slide, effects(0.9, CompositingAndBlendingOperator::Normal));
    let blending_element = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![transform_animation_of(
        slide.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    )]);
    let content = IntRect::new(-400, 0, 50, 50);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(fill(content, GREEN), group)
        .with(fill(content, GREEN), blending_element);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(space_names(&planned.stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(planned.stack.reach_of_animated_content, Some(Vec::new()));
}

#[test]
fn a_static_blend_composites_around_the_swept_reach_of_its_rotating_child() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let blending_with_what_is_below =
        tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Overlay));
    let spinner = spinner_in(
        &mut tree,
        blending_with_what_is_below,
        FloatRect::new(50.0, 50.0, 40.0, 40.0),
    );
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 120), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(
            blending_with_what_is_below.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
    assert_eq!(
        planned.placement.runs[1].location.raster_space_index,
        RasterSpaceIndex(1)
    );
    let swept = planned.stack.swept_reach_in_parent_space_by_space_index[1].unwrap();
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept)])
    );
}

#[test]
fn a_spinner_in_a_transparent_element_shows_nowhere() {
    let bounds = FloatRect::new(50.0, 50.0, 40.0, 40.0);
    let spinner_shows = |opacity: f32, opacity_is_animated: bool| {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let element = tree.append_effect_node_under(viewport, effects(opacity, CompositingAndBlendingOperator::Normal));
        let group = tree.append_effect_node_under(element, effects(1.0, CompositingAndBlendingOperator::Normal));
        let spinner = spinner_in(&mut tree, group, bounds);
        let mut animations = vec![spinning(spinner.spatial)];
        if opacity_is_animated {
            animations.push(opacity_animation_of(element.effect, 0.0, 1.0));
        }
        tree.set_visual_animations(animations);
        let stack = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), viewport)
            .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
            .stack(&tree, &[]);
        assert!(stack.why_list_is_one_layer.is_none());
        stack.running_animations_can_show_within(|index| index == 0, &stack.composite_offsets(&[]), VIEWPORT)
    };
    assert!(!spinner_shows(0.0, false));
    assert!(spinner_shows(0.5, false));
    // The opacity animation can show the spinner at any sample.
    assert!(spinner_shows(0.0, true));
}

#[test]
fn a_flood_around_a_transparent_element_shows() {
    let fading_flood_shows = |opacity_around_flood: f32| {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let around_flood = tree.append_effect_node_under(
            viewport,
            effects(opacity_around_flood, CompositingAndBlendingOperator::Normal),
        );
        let fading = tree.append_effect_node_under(around_flood, effects(1.0, CompositingAndBlendingOperator::Normal));
        let flood = libgfx_rust::filter::Filter::Flood {
            color: GREEN,
            opacity: 1.0,
        };
        let flooded = element_with_filter(&mut tree, fading, Some(Arc::new(flood.serialize())));
        let transparent = tree.append_effect_node_under(flooded, effects(0.0, CompositingAndBlendingOperator::Normal));
        tree.set_visual_animations(vec![opacity_animation_of(fading.effect, 0.0, 1.0)]);
        let stack = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), viewport)
            .with(fill(IntRect::new(50, 50, 40, 40), GREEN), transparent)
            .stack(&tree, &[]);
        assert!(stack.why_list_is_one_layer.is_none());
        stack.running_animations_can_show_within(|index| index == 0, &stack.composite_offsets(&[]), VIEWPORT)
    };
    assert!(fading_flood_shows(1.0));
    assert!(!fading_flood_shows(0.0));
}

#[test]
fn animated_content_follows_clip_nodes_in_other_spaces() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let scroll = scroll_node(&mut tree, VISUAL_VIEWPORT_NODE_INDEX);
    let rotating = transformed_context(&mut tree, viewport, VIEWPORT.to_float());
    let faded = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(faded.effect, 1.0, 0.0),
        spinning(rotating.spatial),
    ]);
    let (opacity_animation, rotation) = (0, 1);
    let mut can_show_in_viewport =
        |animation_index: u32, context: ContextRef, clip_space: SpatialNodeIndex, clip_rect: IntRect| {
            let clip = clipped_context(
                &mut tree,
                ContextRef {
                    spatial: clip_space,
                    ..context
                },
                clip_rect,
                Default::default(),
            )
            .clip;
            let list = ListOfOneChunk::default().with(fill(VIEWPORT, GREEN), ContextRef { clip, ..context });
            let stack = list.stack(&tree, &[]);
            assert!(stack.why_list_is_one_layer.is_none());
            stack.running_animations_can_show_within(
                |index| index == animation_index,
                &stack.composite_offsets(&[]),
                VIEWPORT,
            )
        };

    // An animated opacity only shows where the clip lets the draw show.
    let box_on_screen = IntRect::new(0, 10, 10, 10);
    let box_off_screen = IntRect::new(0, 2000, 10, 10);
    assert!(can_show_in_viewport(opacity_animation, faded, scroll, box_on_screen));
    assert!(!can_show_in_viewport(opacity_animation, faded, scroll, box_off_screen));

    // A clip in a rotating space moves the draw it clips, though the draw's own space stands still.
    assert!(can_show_in_viewport(
        rotation,
        viewport,
        rotating.spatial,
        box_on_screen
    ));
}

#[test]
fn a_background_color_animation_reaches_the_whole_viewport() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let animated_background = tree.append_effect(
        EffectNodeData::BackgroundColorAnimation,
        viewport.effect,
        VISUAL_VIEWPORT_NODE_INDEX,
        ClipNodeIndex::NONE,
    );
    let keyframe = |offset: f64, color: Color| crate::visual_animation::VisualAnimationKeyframe {
        offset,
        easing: crate::easing::Easing::default(),
        value: crate::visual_animation::VisualAnimationValue::BackgroundColor(color),
    };
    tree.set_visual_animations(vec![animation_of(
        crate::host::FfiVisualAnimationTargetKind::BackgroundColor,
        animated_background.0,
        vec![keyframe(0.0, GREEN), keyframe(1.0, Color::from_rgb(255, 0, 0))],
    )]);
    let box_far_below_the_viewport = crate::display_list::commands::FillRect {
        background_color_animation_effect: animated_background,
        ..fill(IntRect::new(100, 1500, 50, 50), GREEN)
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(box_far_below_the_viewport, document)
        .stack(&tree, &[]);
    assert!(stack.why_list_is_one_layer.is_none());
    assert_eq!(
        stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, VIEWPORT)])
    );
}

// An element whose opacity is animated, and a backdrop filter away from it, painted before or after it.
fn reach_of_fading_element_beside_frosted_glass(glass_is_painted_after_element: bool) -> IntRect {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![opacity_animation_of(element.effect, 1.0, 0.0)]);
    let glass_region = IntRect::new(300, 300, 100, 100);
    let glass = frosted_glass(&mut tree, viewport, glass_region);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 600), GREEN), viewport);
    if glass_is_painted_after_element {
        list = list
            .with(fill(ELEMENT, GREEN), element)
            .with(fill(glass_region, GREEN), glass);
    } else {
        list = list
            .with(fill(glass_region, GREEN), glass)
            .with(fill(ELEMENT, GREEN), element);
    }
    let stack = list.stack(&tree, &[]);
    assert!(stack.why_list_is_one_layer.is_none());
    let Some([animated_content]) = stack.reach_of_animated_content.as_deref() else {
        panic!("the animation reaches one space: {:?}", stack.reach_of_animated_content);
    };
    assert_eq!(animated_content.raster_space_index, RasterSpaceIndex::VIEWPORT);
    animated_content.reach
}

#[test]
fn a_backdrop_filter_painted_after_an_animation_widens_its_reach_by_how_far_it_reads() {
    assert_eq!(reach_of_fading_element_beside_frosted_glass(false), REACH_OF_ELEMENT);
    let widened_reach = reach_of_fading_element_beside_frosted_glass(true);
    let widening = REACH_OF_ELEMENT.x - widened_reach.x;
    assert!(widening > 0);
    assert_eq!(
        widened_reach,
        REACH_OF_ELEMENT.inflated_edges(widening, widening, widening, widening)
    );
}

struct Page {
    tree: VisualContextTree,
    list: Arc<DisplayListStorage>,
}

impl Page {
    fn of(tree: VisualContextTree, list: &ListOfOneChunk) -> Self {
        Self {
            tree,
            list: list.storage(),
        }
    }

    fn planned(&self) -> PlannedLayers {
        plan_layer_stack(&LayerStackInputs {
            list: &self.list,
            tree: &self.tree,
            scroll_offsets: &[],
            viewport_rect: VIEWPORT,
            scrollers_in_use: &self.tree.compositor_scroll_table().scrollers_a_wheel_can_scroll(),
            still_canvases: &[],
        })
    }
}

// A long page of fills in the document, each in a chunk of its own, under a header fixed to the viewport.
fn plain_page() -> Page {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut chunks = vec![chunk_of(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)];
    for line in 0..40 {
        chunks.push(chunk_of(
            fill(IntRect::new(10, 60 + line * 60, 700, 20), GREEN),
            document,
        ));
    }
    chunks.push(chunk_of(fill(IntRect::new(0, 0, 800, 50), GREEN), viewport));
    Page {
        tree,
        list: DisplayListStorage::of_chunks(chunks).unwrap(),
    }
}

// An element whose opacity the compositor animates holds another whose opacity it animates.
fn page_with_nested_composited_effects() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let outer = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let inner = tree.append_effect_node_under(outer, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(outer.effect, 1.0, 0.0),
        opacity_animation_of(inner.effect, 1.0, 0.0),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 300, 300), GREEN), outer)
        .with(fill(IntRect::new(150, 150, 100, 100), GREEN), inner)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// The background is painted below the root group, which a spinner holds all of, so the compositor composites the
// root isolation effect over the spinner's transform.
fn page_with_spinner_holding_the_root_group() -> Page {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), ContextRef::default())
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    Page::of(tree, &list)
}

fn page_under_translucent_root() -> Page {
    let (tree, viewport) = tree_with_root_isolation_effect(0.5);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 600), GREEN), viewport)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), viewport);
    Page::of(tree, &list)
}

// One canvas more than get layers, the last after a fill.
fn page_with_nine_canvases() -> Page {
    let (tree, viewport) = tree_with_root_isolation_effect(1.0);
    let mut list = ListOfOneChunk::default().with(fill(VIEWPORT, GREEN), viewport);
    for index in 0..9 {
        list = list
            .with(fill(IntRect::new(10 + index * 80, 10, 60, 60), GREEN), viewport)
            .with(
                canvas(IntRect::new(10 + index * 80, 100, 60, 60), index as u64 + 1),
                viewport,
            );
    }
    Page::of(tree, &list)
}

// One scroller with one scroll bar more than get layers, painted last.
fn page_with_one_scroll_bar_past_the_most_that_get_layers() -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..=MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    Page::of(tree, &list)
}

// Two elements side by side whose opacity the compositor animates.
fn page_with_two_fading_siblings() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let left = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let right = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(left.effect, 1.0, 0.0),
        opacity_animation_of(right.effect, 1.0, 0.0),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), left)
        .with(fill(IntRect::new(400, 100, 200, 200), GREEN), right)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// A backdrop filter inside a translucent group, which reads only its own layer there, and one over the page, which
// the compositor composites.
fn page_with_frosted_glass() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let translucent_group =
        tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let inside_group = frosted_glass(&mut tree, translucent_group, IntRect::new(400, 100, 200, 100));
    let over_canvas = frosted_glass(&mut tree, document, IntRect::new(100, 100, 200, 100));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(380, 80, 240, 140), GREEN), translucent_group)
        .with(fill(IntRect::new(400, 100, 200, 100), GREEN), inside_group)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), document)
        .with(fill(IntRect::new(100, 100, 200, 100), GREEN), over_canvas)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// Two carets, the first under a box painted over it.
fn page_with_carets() -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 420, 2, 16)), document)
        .with(caret(IntRect::new(20, 1420, 2, 16)), document)
        .with(fill(IntRect::new(0, 400, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// Translucent groups nested in each other, with a canvas in the group `canvas_depth` deep, so that the compositor
// composites the groups around it, and a fill in the innermost group.
fn page_with_canvas_in_nested_groups(group_count: usize, canvas_depth: usize) -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut groups = vec![document];
    for _ in 0..group_count {
        groups.push(tree.append_effect_node_under(
            groups[groups.len() - 1],
            effects(0.5, CompositingAndBlendingOperator::Normal),
        ));
    }
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), groups[canvas_depth])
        .with(fill(IntRect::new(150, 150, 200, 100), GREEN), groups[group_count])
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

fn media_layer_count(stack: &LayerStack) -> usize {
    stack
        .layers()
        .filter(|layer| matches!(layer.content, LayerContent::Media(_)))
        .count()
}

// Boxes of the document, each 1 px, alternating with boxes fixed to the viewport that overlap them, so that each fixed
// pair needs two distinct painted layers.
fn page_of_document_boxes_alternating_with_fixed_boxes(pair_count: usize) -> Page {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut builder = DisplayListBuilder::new();
    for _ in 0..pair_count {
        builder.append(&fill(IntRect::new(0, 0, 1, 1), GREEN), &[], document);
        builder.append(&fill(IntRect::new(0, 0, 1, 1), GREEN), &[], viewport);
    }
    Page {
        tree,
        list: DisplayListStorage::of_builder(&builder),
    }
}

#[test]
fn a_plan_holding_too_many_nodes_is_one_layer() {
    let page_at_limit = page_of_document_boxes_alternating_with_fixed_boxes(MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN / 2);
    let planned_at_limit = page_at_limit.planned();
    assert_eq!(planned_at_limit.stack.why_list_is_one_layer, None);
    assert_eq!(
        planned_at_limit.stack.layers().len(),
        MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN
    );

    let page = page_of_document_boxes_alternating_with_fixed_boxes((MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN / 2) + 1);
    let planned = page.planned();
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::PlanHoldsTooManyNodesOrSpans)
    );
}

// A page can nest composited effects deeper than a walk over the nodes of its plan can hold frames of on a stack.
#[test]
fn composited_effects_nested_far_past_the_limit_give_one_layer() {
    let page = page_with_canvas_in_nested_groups(100_000, 100_000);
    assert_eq!(
        page.planned().stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::CompositedEffectsNestTooDeep)
    );
}

#[test]
fn composited_effects_nest_in_a_plan_as_deep_as_the_limit() {
    let deepest = MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS;
    let page_at_limit = page_with_canvas_in_nested_groups(deepest, deepest);
    let planned = page_at_limit.planned();
    let stack = &planned.stack;
    assert_eq!(stack.why_list_is_one_layer, None);
    let (canvas_layer_index, _) = stack
        .layers()
        .enumerate()
        .find(|(_, layer)| matches!(layer.content, LayerContent::Media(_)))
        .expect("the canvas has a layer");
    assert_eq!(
        stack.groups_around_layer(LayerIndex(canvas_layer_index)).count(),
        deepest
    );

    let page_past_limit = page_with_canvas_in_nested_groups(deepest + 1, deepest + 1);
    assert_eq!(
        page_past_limit.planned().stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::CompositedEffectsNestTooDeep)
    );
}

#[test]
fn the_read_reaches_of_the_composited_filters_around_a_layer_add_up_to_at_most_the_largest_sum() {
    let stack = page_with_nested_composited_effects().planned().stack;
    let read_reach_of_one_filter = 5000;
    let read_reach_by_layer = stack.summed_read_reach_of_composited_filters_by_layer(|_, _| read_reach_of_one_filter);
    let largest = LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS;
    assert!(read_reach_of_one_filter < largest && 2 * read_reach_of_one_filter > largest);
    let expected: Vec<i32> = (0..stack.layers().len())
        .map(|layer_index| {
            let nesting = stack.groups_around_layer(LayerIndex(layer_index)).count() as i32;
            (nesting * read_reach_of_one_filter).min(largest)
        })
        .collect();
    assert_eq!(read_reach_by_layer, expected);
    assert!(read_reach_by_layer.contains(&read_reach_of_one_filter));
    assert!(read_reach_by_layer.contains(&largest));
}

#[test]
fn the_note_lines_of_a_plan_are_the_lines_the_overlay_of_layers_showed() {
    let lines_of = |page: Page| page.planned().note_lines_for_layers_overlay();
    assert_eq!(
        lines_of(page_with_nested_composited_effects()),
        [
            "composited e1 space=document: the compositor animates it",
            "composited e2 space=document inside e1: the compositor animates it",
        ]
    );
    assert_eq!(
        lines_of(page_with_spinner_holding_the_root_group()),
        ["composited e0 space=viewport: it holds content in another raster space"]
    );
    assert!(lines_of(page_with_nine_canvases()).is_empty());
    assert_eq!(
        lines_of(page_with_one_scroll_bar_past_the_most_that_get_layers()),
        ["no layer for vertical scroll bar: past the most media that get layers"]
    );
    assert_eq!(
        lines_of(page_with_two_fading_siblings()),
        [
            "composited e1 space=document: the compositor animates it",
            "composited e2 space=document: the compositor animates it",
        ]
    );
    assert_eq!(
        lines_of(page_with_frosted_glass()),
        [
            "composited e3 space=document reads=[85,85 230x130]: it filters the page below it",
            "e2 is not composited: it reads only its own layer",
        ]
    );
    assert!(lines_of(page_under_translucent_root()).is_empty());
    assert!(lines_of(plain_page()).is_empty());
}

#[test]
fn note_lines_past_what_a_plan_holds_are_cut() {
    // The last character that fits is cut in two at the length a line holds, so the line ends before it.
    let long_line = format!("a{}", "é".repeat(MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN));
    let lines = note_lines_a_plan_holds(std::iter::repeat_n(long_line, MAXIMUM_NOTE_LINE_COUNT_OF_PLAN + 1));
    assert_eq!(lines.len(), MAXIMUM_NOTE_LINE_COUNT_OF_PLAN);
    assert!(
        lines
            .iter()
            .all(|line| line.len() == MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN - 1)
    );
}

// Reads the stack as the compositor reads it for a frame over the whole viewport, and as the dump reads it.
// The window server shows a caret from a surface of its own, as it shows a tile, and the base layer with it.
#[test]
fn a_window_server_shows_carets_and_the_base_layer() {
    let stack = page_with_carets().planned().stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: true,
        },
        can_show_media_of_layer: &|_| true,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let caret_layers: Vec<LayerIndex> = (0..stack.layers().len())
        .map(LayerIndex)
        .filter(|&layer| matches!(stack.layer(layer).content, LayerContent::OwnSurface(_)))
        .collect();
    assert_eq!(caret_layers.len(), 2);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert_eq!(presentation[stack.base_layer.0], LayerPresentation::ShownByWindowServer);
    assert!(
        caret_layers
            .iter()
            .all(|layer| presentation[layer.0] == LayerPresentation::ShownByWindowServer)
    );
}

#[test]
fn a_window_server_is_given_no_canvas_it_cannot_show_below_the_viewport() {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(100, 2000, 200, 100), 1), document)
        .with(fill(IntRect::new(150, 2050, 200, 100), GREEN), document);
    let stack = Page::of(tree, &list).planned().stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: true,
        },
        can_show_media_of_layer: &|_| false,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    assert_eq!(media_layer_count(&stack), 1);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert_eq!(presentation[stack.base_layer.0], LayerPresentation::ShownByWindowServer);
    let layers_above_base = stack.layers().zip(&presentation).skip(stack.base_layer.0 + 1);
    for (layer, shown) in layers_above_base {
        assert_eq!(
            shown.is_held_by_frame(),
            matches!(layer.content, LayerContent::Media(_))
        );
    }
}

fn page_with_nested_context_between_fills(rect_of_nested_context: IntRect) -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(nested_context(rect_of_nested_context, 1, document), document)
        .with(fill(IntRect::new(150, 150, 200, 100), GREEN), document);
    Page::of(tree, &list)
}

fn layers_of_nested_contexts(stack: &LayerStack) -> Vec<LayerIndex> {
    (0..stack.layers().len())
        .map(LayerIndex)
        .filter(|&layer| {
            matches!(
                stack.layer(layer).identity,
                LayerIdentity::Media {
                    content: LiveContent::CompositedContext(_),
                    ..
                }
            )
        })
        .collect()
}

#[test]
fn a_window_server_shows_a_nested_context_from_a_surface_of_its_own_and_the_layers_below_it() {
    let stack = page_with_nested_context_between_fills(IntRect::new(100, 100, 200, 100))
        .planned()
        .stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: false,
        },
        can_show_media_of_layer: &|_| false,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let layers_of_nested_contexts = layers_of_nested_contexts(&stack);
    assert_eq!(layers_of_nested_contexts.len(), 1);
    assert!(matches!(
        stack.layer(layers_of_nested_contexts[0]).content,
        LayerContent::OwnSurface(_)
    ));
    assert_eq!(media_layer_count(&stack), 0);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert!(
        presentation
            .iter()
            .all(|&shown| shown == LayerPresentation::ShownByWindowServer)
    );
}

#[test]
fn the_frame_holds_a_nested_context_that_reaches_farther_than_a_surface_of_its_own_holds() {
    let height_past_what_a_surface_holds =
        MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS * VIEWPORT.height + 1;
    let stack = page_with_nested_context_between_fills(IntRect::new(100, 100, 200, height_past_what_a_surface_holds))
        .planned()
        .stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: false,
        },
        can_show_media_of_layer: &|_| true,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let layers_of_nested_contexts = layers_of_nested_contexts(&stack);
    assert_eq!(layers_of_nested_contexts.len(), 1);
    let layer_of_nested_context = layers_of_nested_contexts[0];
    assert_eq!(
        stack.why_frame_holds_layer(layer_of_nested_context, &window_server),
        WhyFrameHoldsLayer::ReachesFartherThanASurfaceOfItsOwnHolds
    );
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    for (index, choice) in presentation.iter().enumerate() {
        assert_eq!(choice.is_held_by_frame(), index <= layer_of_nested_context.0);
    }
}

// Scrollers get spaces shallowest first, and an animated transform that is turned away takes no space, so those
// after it still get one, however many are turned away.
#[test]
fn anchors_are_chosen_shallowest_first_and_past_candidates_that_are_turned_away() {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0].spatial;
    let scrollport = IntRect::new(0, 0, 100, 100);
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let mut scrollers_nested_in_one_another = Vec::new();
    let mut innermost_scroller = document;
    for _ in 0..9 {
        let node = scroll_node(&mut tree, innermost_scroller);
        records.push(scroll_record(node, innermost_scroller, scrollport, 300.0, false));
        scrollers_nested_in_one_another.push(node);
        innermost_scroller = node;
    }
    let scroller_in_document = scroll_node(&mut tree, document);
    records.push(scroll_record(scroller_in_document, document, scrollport, 300.0, false));
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let mut animations = Vec::new();
    for _ in 0..2000 {
        let node = tree.append_spatial(
            SpatialData::Transform(transform(FloatRect::new(0.0, 0.0, 10.0, 10.0))),
            document,
        );
        tree.append_effect(
            effects(1.0, CompositingAndBlendingOperator::Multiply),
            EffectNodeIndex::NONE,
            node,
            ClipNodeIndex::NONE,
        );
        animations.push(spinning(node));
    }
    let spinners: Vec<SpatialNodeIndex> = (0..3)
        .map(|_| {
            let node = tree.append_spatial(
                SpatialData::Transform(transform(FloatRect::new(0.0, 0.0, 10.0, 10.0))),
                document,
            );
            animations.push(spinning(node));
            node
        })
        .collect();
    tree.set_visual_animations(animations);

    let anchors = raster_space_anchors(&tree, &tree.compositor_scroll_table().scrollers_a_wheel_can_scroll());
    let [first, second, third, fourth, fifth, ..] = scrollers_nested_in_one_another[..] else {
        unreachable!();
    };
    let mut expected_anchors = vec![document, first, scroller_in_document, second, third, fourth, fifth];
    expected_anchors.extend(&spinners);
    assert_eq!(anchors, expected_anchors);
    let parent_indices: Vec<usize> = RasterSpaces::spaces_at_anchors(&tree, &anchors, |_| None, VIEWPORT)
        .iter()
        .skip(1)
        .map(|space| space.parent_index.0)
        .collect();
    assert_eq!(parent_indices, [0, 1, 1, 2, 4, 5, 6, 1, 1, 1]);
}
