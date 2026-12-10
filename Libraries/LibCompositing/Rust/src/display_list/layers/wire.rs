/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks on the planner's output before building a layer stack, and limits on what a plan holds.

use super::{
    COORDINATE_LIMIT_IN_DEVICE_PIXELS, CompositingNode, LayerPlacement, LayerStack, LayeredPlan, LayeringObstacles,
    MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD, MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS,
};
use crate::display_list::commands::EffectNodeIndex;
use crate::display_list::effect_geometry::nearest_effects_at_or_above_where;
use crate::display_list::placement::{RasterSpace, RasterSpaceAnchorKind};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{DisplayListStorage, ListPosition, ListSpan};
use crate::display_list::summary::{LiveContent, live_content_of};
use crate::display_list::tape::DisplayListCommandRun;
use crate::visual_context::VisualContextTree;
use crate::visual_context::queries::NestingOfLiveEffects;
use libgfx_rust::IntRect;
use std::collections::HashMap;

// Bound the planner's compositing arena and the run spans owned by each painted layer.
pub(super) const MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK: usize = 1 << 16;
pub(super) const MAXIMUM_SPAN_COUNT_OF_RECEIVED_LAYER: usize = 1 << 20;
/// The most reaches of animated content a plan holds, one per animation and space. A plan holds none past it, and
/// the compositor then makes a frame for every animation.
pub(super) const MAXIMUM_ANIMATED_CONTENT_REACH_COUNT_OF_RECEIVED_STACK: usize = 1 << 14;
// The most note lines a plan holds, and the most bytes a line holds. A plan holds only the first lines, each cut to that
// length, to bound the overlay description the compositor keeps.
const MAXIMUM_NOTE_LINE_COUNT_OF_PLAN: usize = 1 << 10;
const MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN: usize = 1 << 10;

/// The note lines a plan holds of `lines`: as many of the first lines as a plan holds, each cut at a character boundary
/// to the length a plan holds.
pub(super) fn note_lines_a_plan_holds(lines: impl Iterator<Item = String>) -> Vec<String> {
    lines
        .take(MAXIMUM_NOTE_LINE_COUNT_OF_PLAN)
        .map(|mut line| {
            line.truncate(line.floor_char_boundary(MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN));
            line
        })
        .collect()
}

fn rect_is_within_coordinate_limit(rect: IntRect) -> bool {
    let limit = i64::from(COORDINATE_LIMIT_IN_DEVICE_PIXELS);
    let (x, y, width, height) = (
        i64::from(rect.x),
        i64::from(rect.y),
        i64::from(rect.width),
        i64::from(rect.height),
    );
    width >= 0 && height >= 0 && x >= -limit && y >= -limit && x + width <= limit && y + height <= limit
}

fn reach_is_within_coordinate_limit(reach: Reach<IntRect>) -> bool {
    match reach {
        Reach::Within(rect) => rect_is_within_coordinate_limit(rect),
        Reach::Nothing | Reach::Anywhere => true,
    }
}

fn run_starting_at(list: &DisplayListStorage, position: ListPosition) -> Option<&DisplayListCommandRun> {
    list.chunks()
        .get(position.chunk_index.0 as usize)?
        .run_starting_at(position.offset)
}

fn position_ends_run(list: &DisplayListStorage, position: ListPosition) -> bool {
    let Some(chunk) = list.chunks().get(position.chunk_index.0 as usize) else {
        return false;
    };
    let runs_ending_at_or_before_position = &chunk.runs()[..chunk.index_of_first_run_ending_after(position.offset)];
    runs_ending_at_or_before_position
        .last()
        .is_some_and(|run| run.offset.checked_add(run.size) == Some(position.offset))
}

fn span_is_of_whole_runs(list: &DisplayListStorage, span: ListSpan) -> bool {
    span.begin <= span.end && run_starting_at(list, span.begin).is_some() && position_ends_run(list, span.end)
}

// The span of live content with a layer is one run of the list, which starts with a record that draws that content.
fn runs_of_span(list: &DisplayListStorage, span: ListSpan) -> impl Iterator<Item = &DisplayListCommandRun> {
    list.parts_of_span(span).flat_map(move |(chunk, begin, end)| {
        let chunk = list.chunk(chunk);
        chunk.runs()[chunk.index_of_first_run_ending_after(begin)..]
            .iter()
            .take_while(move |run| run.offset < end)
    })
}

fn span_is_run_drawing_content(list: &DisplayListStorage, span: ListSpan, content: LiveContent) -> bool {
    if matches!(content, LiveContent::ImageFrame(_)) {
        return false;
    }
    let Some(run) = run_starting_at(list, span.begin) else {
        return false;
    };
    if run.size == 0 || span.end != ListPosition::new(span.begin.chunk_index, run.offset.saturating_add(run.size)) {
        return false;
    }
    let (header, payload) = list.record_at(span.begin);
    live_content_of(header.command_type, payload) == Some(content)
}

pub(super) fn plan_holds_more_than_compositor_decodes(plan: &LayeredPlan) -> bool {
    plan.groups.len() > MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK ||
        plan.groups.iter().map(|g| g.0.len()).sum::<usize>() > MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK ||
        plan.groups.iter().flat_map(|group| &group.0).any(|node| matches!(node, CompositingNode::Painted(layer) if layer.runs.len() > MAXIMUM_SPAN_COUNT_OF_RECEIVED_LAYER))
}

fn check_viewport_rect(viewport_rect: IntRect) -> Result<(), &'static str> {
    if !rect_is_within_coordinate_limit(viewport_rect) {
        return Err("the viewport of the plan lies past the limit a plan keeps to");
    }
    Ok(())
}

fn check_rects_and_coordinates(plan: &LayeredPlan) -> Result<(), &'static str> {
    let within = rect_is_within_coordinate_limit;
    let radius_limit = i64::from(COORDINATE_LIMIT_IN_DEVICE_PIXELS);
    let radius_is_within = |radius: i32| i64::from(radius) >= 0 && i64::from(radius) <= radius_limit;
    let nodes_are_within = plan.groups.iter().flat_map(|group| &group.0).all(|node| {
        let (placement, reach) = match node {
            CompositingNode::Painted(layer) => (&layer.placement, Reach::Within(layer.reach)),
            CompositingNode::Foreign(layer) => (&layer.placement, Reach::Within(layer.reach)),
            CompositingNode::EffectGroup { placement, reach, .. } => (placement, *reach),
        };
        reach_is_within_coordinate_limit(reach)
            && placement.composite_clips.iter().all(|clip| {
                let radii = clip.corner_radii;
                within(clip.rect)
                    && [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left]
                        .iter()
                        .all(|corner| {
                            radius_is_within(corner.horizontal_radius) && radius_is_within(corner.vertical_radius)
                        })
                    && clip
                        .path
                        .as_ref()
                        .is_none_or(|path| path.path_to_clipped_pixels.values.iter().all(|value| value.is_finite()))
            })
    });
    let swept_reaches_are_within = plan
        .swept_reach_in_parent_space_by_space_index
        .iter()
        .flatten()
        .all(|swept_reach| within(*swept_reach));
    let reaches_of_animated_content_are_within = plan
        .reach_of_animated_content
        .iter()
        .flatten()
        .all(|animated_content| within(animated_content.reach));
    if !nodes_are_within || !swept_reaches_are_within || !reaches_of_animated_content_are_within {
        return Err("a rect or a coordinate of the stack lies past the limit a plan keeps to");
    }
    Ok(())
}

fn check_values_per_space(plan: &LayeredPlan, spaces: &[RasterSpace]) -> Result<(), &'static str> {
    if plan.tiles_hold_content_moving_within_space_by_space_index.len() != spaces.len()
        || plan.swept_reach_in_parent_space_by_space_index.len() != spaces.len()
    {
        return Err("a value the stack holds per space is not there for every space");
    }
    let only_animated_spaces_are_swept =
        spaces
            .iter()
            .zip(&plan.swept_reach_in_parent_space_by_space_index)
            .all(|(space, swept_reach)| {
                swept_reach.is_none() || matches!(space.anchor_kind, RasterSpaceAnchorKind::AnimatedTransform { .. })
            });
    if !only_animated_spaces_are_swept {
        return Err("a space whose anchor the compositor does not animate has a swept reach");
    }
    Ok(())
}

fn check_reach_of_animated_content(
    plan: &LayeredPlan,
    spaces: &[RasterSpace],
    tree: &VisualContextTree,
) -> Result<(), &'static str> {
    let animation_count = tree.visual_animations().len();
    let names_animations_and_spaces_the_stack_holds =
        plan.reach_of_animated_content.iter().flatten().all(|animated_content| {
            (animated_content.animation_index as usize) < animation_count
                && animated_content.raster_space_index.0 < spaces.len()
        });
    if !names_animations_and_spaces_the_stack_holds {
        return Err("animated content is of an animation the tree does not hold or in a space the stack does not hold");
    }
    Ok(())
}

fn check_tree(
    plan: &LayeredPlan,
    spaces: &[RasterSpace],
    list: &DisplayListStorage,
    tree: &VisualContextTree,
    nesting: &NestingOfLiveEffects<'_>,
) -> Result<(), &'static str> {
    if plan.groups.is_empty() || plan_holds_more_than_compositor_decodes(plan) {
        return Err("invalid size of compositing tree");
    }
    if !matches!(plan.groups[0].0.first(), Some(CompositingNode::Painted(layer))
        if layer.placement.composite_clips.is_empty() && spaces.get(layer.placement.raster_space_index.0).is_some_and(|space| matches!(space.anchor_kind, RasterSpaceAnchorKind::Viewport | RasterSpaceAnchorKind::ViewportScroller)))
    {
        return Err("the root must start with an unclipped viewport or document base layer");
    }
    let mut parents = vec![None; plan.groups.len()];
    let mut is_composited_by_effect_index = vec![false; tree.effect_nodes.len()];
    let entered = std::cell::OnceCell::new();
    let mut spans: Vec<ListSpan> = Vec::new();
    let mut media = Vec::new();
    let mut own_surfaces = 0;
    for (index, group) in plan.groups.iter().enumerate() {
        let (parent, depth) = match parents[index] {
            Some((parent, depth)) => (Some(parent), depth),
            None if index == 0 => (None, 0),
            None => return Err("unreachable effect group"),
        };
        for (position, node) in group.0.iter().enumerate() {
            let placement = match node {
                CompositingNode::Painted(layer) => {
                    if (layer.runs.is_empty() && (index != 0 || position != 0))
                        || !layer
                            .runs
                            .iter()
                            .all(|span| span.begin < span.end && span_is_of_whole_runs(list, *span))
                        || !layer.runs.windows(2).all(|pair| pair[0].end <= pair[1].begin)
                    {
                        return Err("painted layer spans must hold whole runs in paint order");
                    }
                    if spans.len().saturating_add(layer.runs.len()) > list.run_count() {
                        return Err("more spans than display list runs");
                    }
                    spans.extend_from_slice(&layer.runs);
                    &layer.placement
                }
                CompositingNode::Foreign(layer) => {
                    if !span_is_run_drawing_content(list, layer.record_span, layer.content) {
                        return Err("foreign layer does not name its run");
                    }
                    own_surfaces += usize::from(layer.content.is_drawn_by_its_record());
                    media.push((layer.record_span.begin, layer.content, layer.ordinal));
                    spans.push(layer.record_span);
                    &layer.placement
                }
                CompositingNode::EffectGroup {
                    effect,
                    placement,
                    children,
                    ..
                } => {
                    if !tree.effect_is_live(*effect)
                        || !entered.get_or_init(|| list.effects_entered(tree))[effect.0 as usize]
                        || parent.is_some_and(|parent| !nesting.is_strictly_inside(*effect, parent))
                    {
                        return Err("composited effect is not entered within its enclosing effect");
                    }
                    if std::mem::replace(&mut is_composited_by_effect_index[effect.0 as usize], true) {
                        return Err("two effect groups composite one effect");
                    }
                    if children.0 <= index
                        || children.0 >= plan.groups.len()
                        || plan.groups[children.0].0.is_empty()
                        || parents[children.0].replace((*effect, depth + 1)).is_some()
                        || depth >= MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS
                    {
                        return Err("invalid child list or depth of effect group");
                    }
                    placement
                }
            };
            check_placement(placement, spaces)?;
        }
    }
    if own_surfaces > MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD {
        return Err("too many caret or scrollbar surfaces");
    }
    spans.sort_unstable_by_key(|span| span.begin);
    if spans.windows(2).any(|pair| pair[0].end > pair[1].begin) {
        return Err("two layers own the same record");
    }
    check_runs_of_layers_are_inside_their_groups_only(plan, &parents, &is_composited_by_effect_index, list, tree)?;
    check_ordinals_of_media(media)
}

// The tiles of a layer replay the effects around each of its runs up to the innermost one the compositor composites,
// and compositing applies the effects from the group of the layer outwards. A run whose innermost composited effect
// is not that group would have effects applied to it twice or not at all.
fn check_runs_of_layers_are_inside_their_groups_only(
    plan: &LayeredPlan,
    parents: &[Option<(EffectNodeIndex, usize)>],
    is_composited_by_effect_index: &[bool],
    list: &DisplayListStorage,
    tree: &VisualContextTree,
) -> Result<(), &'static str> {
    if plan.groups.len() == 1 {
        return Ok(());
    }
    let innermost_composited_effect_by_effect_index =
        nearest_effects_at_or_above_where(tree, |effect, _| is_composited_by_effect_index[effect.0 as usize]);
    for (group, parent) in plan.groups.iter().zip(parents) {
        let effect_of_group = parent.map_or(EffectNodeIndex::NONE, |(effect, _)| effect);
        for node in &group.0 {
            let spans = match node {
                CompositingNode::Painted(layer) => layer.runs.as_slice(),
                CompositingNode::Foreign(layer) => std::slice::from_ref(&layer.record_span),
                CompositingNode::EffectGroup { .. } => &[],
            };
            let runs_are_inside_the_group_only = spans.iter().all(|&span| {
                runs_of_span(list, span).all(|run| {
                    innermost_composited_effect_by_effect_index
                        .get(run.context.effect.0 as usize)
                        .copied()
                        .unwrap_or(EffectNodeIndex::NONE)
                        == effect_of_group
                })
            });
            if !runs_are_inside_the_group_only {
                return Err("a layer holds a run whose innermost composited effect is not the group of the layer");
            }
        }
    }
    Ok(())
}

fn check_placement(placement: &LayerPlacement, spaces: &[RasterSpace]) -> Result<(), &'static str> {
    if placement.raster_space_index.0 >= spaces.len()
        || placement
            .composite_clips
            .iter()
            .any(|clip| clip.raster_space_index.0 >= spaces.len())
    {
        return Err("compositing node references a missing raster space");
    }
    if !placement.composite_clips.windows(2).all(|pair| {
        pair[0].raster_space_index < pair[1].raster_space_index
            || (pair[0].raster_space_index == pair[1].raster_space_index && !pair[1].is_plain_rect())
    }) {
        return Err("composite clips are not ordered by raster space");
    }
    Ok(())
}

// A plan numbers the drawings of live content that have layers in paint order: each has as its ordinal how many of them
// with the same content are painted before it. The window server tells the media apart by
// their ordinals.
fn check_ordinals_of_media(mut media_of_layers: Vec<(ListPosition, LiveContent, u32)>) -> Result<(), &'static str> {
    media_of_layers.sort_unstable_by_key(|(position, _, _)| *position);
    let mut drawings_painted_before_by_content: HashMap<LiveContent, u32> = HashMap::new();
    for (_, content, ordinal) in media_of_layers {
        let drawings_painted_before = drawings_painted_before_by_content.entry(content).or_insert(0);
        if ordinal != *drawings_painted_before {
            return Err("live content is not numbered by the drawings of it painted before it");
        }
        *drawings_painted_before += 1;
    }
    Ok(())
}

impl LayerStack {
    /// Checks the planner's output before building the compositor's layer and effect lookups.
    pub(super) fn of_plan_passing_checks(
        plan: LayeredPlan,
        spaces: Vec<RasterSpace>,
        list: &DisplayListStorage,
        tree: &VisualContextTree,
        viewport_rect: IntRect,
        layering_obstacles: LayeringObstacles,
        nesting_of_live_effects: &NestingOfLiveEffects<'_>,
    ) -> Result<LayerStack, &'static str> {
        check_viewport_rect(viewport_rect)?;
        check_rects_and_coordinates(&plan)?;
        check_values_per_space(&plan, &spaces)?;
        check_reach_of_animated_content(&plan, &spaces, tree)?;
        check_tree(&plan, &spaces, list, tree, nesting_of_live_effects)?;
        let stack = LayerStack::of_layered_plan(plan, spaces, tree, layering_obstacles);
        Ok(stack)
    }
}

/// Whether the compositor takes a plan made within `viewport_rect`, of one layer or more.
pub fn compositor_takes_plans_within(viewport_rect: IntRect) -> bool {
    check_viewport_rect(viewport_rect).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::DisplayListBuilder;
    use crate::display_list::commands::{
        CanvasId, ClipNodeIndex, ContextRef, ImageFrameResourceId, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
    };
    use crate::display_list::layers::planning::{LayerStackInputs, PlannedLayers, plan_layer_stack};
    use crate::display_list::layers::{
        AnimatedContentReach, ForeignLayer, GroupChildren, GroupIndex,
        LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS, LayerContent, LayerIdentity, LayerIndex,
        PaintedLayer, WhatWindowServerShowsOfFrame, WhyListIsOneLayer, WindowServerCompositing,
    };
    use crate::display_list::placement::{
        CompositeClip, MAXIMUM_RASTER_SPACE_COUNT, RasterSpaceIndex, RasterSpaces, raster_space_anchors,
    };
    use crate::display_list::storage::ChunkIndexInList;
    use crate::display_list::test_fixtures::{
        GREEN, ListOfOneChunk, VIEWPORT, box_sticking_to_top_of_document, canvas, caret, chunk_of, effects, fill,
        frosted_glass, opacity_animation_of, scroll_bar, scroll_node, scroll_record, spinner_in, spinning, transform,
        tree_with_document_scroller, tree_with_root_isolation_effect,
    };
    use crate::visual_context::{CompositorScrollTable, SpatialData};
    use libgfx_rust::{CompositingAndBlendingOperator, FloatPoint, FloatRect};
    use std::sync::Arc;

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
                scrollers_in_use: &self.scrollers_in_use(),
                still_canvases: &[],
            })
        }

        fn scrollers_in_use(&self) -> Vec<SpatialNodeIndex> {
            self.tree.compositor_scroll_table().scrollers_a_wheel_can_scroll()
        }

        fn planned_plan(&self) -> LayeredPlan {
            let stack = self.planned().stack;
            assert!(stack.why_list_is_one_layer.is_none());
            LayeredPlan {
                groups: stack.tree,
                tiles_hold_content_moving_within_space_by_space_index: stack
                    .tiles_hold_content_moving_within_space_by_space_index,
                swept_reach_in_parent_space_by_space_index: stack.swept_reach_in_parent_space_by_space_index,
                reach_of_animated_content: stack.reach_of_animated_content,
            }
        }

        fn validated_plan(&self, plan: LayeredPlan) -> Result<LayerStack, &'static str> {
            LayerStack::of_plan_passing_checks(
                plan,
                RasterSpaces::spaces_at_anchors(
                    &self.tree,
                    &raster_space_anchors(&self.tree, &self.scrollers_in_use()),
                    VIEWPORT,
                ),
                &self.list,
                &self.tree,
                VIEWPORT,
                LayeringObstacles::of(&self.tree),
                &NestingOfLiveEffects::of(&self.tree),
            )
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

    fn page_with_two_canvases() -> Page {
        let (tree, _, contexts) = tree_with_document_scroller(&[]);
        let document = contexts[0];
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(canvas(IntRect::new(100, 100, 200, 100), 1), document)
            .with(fill(IntRect::new(150, 150, 200, 100), GREEN), document)
            .with(canvas(IntRect::new(100, 400, 200, 100), 2), document)
            .with(fill(IntRect::new(150, 450, 200, 100), GREEN), document);
        Page::of(tree, &list)
    }

    fn page_drawing_one_canvas_twice() -> Page {
        let (tree, _, contexts) = tree_with_document_scroller(&[]);
        let document = contexts[0];
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(canvas(IntRect::new(100, 100, 200, 100), 1), document)
            .with(fill(IntRect::new(150, 150, 200, 100), GREEN), document)
            .with(canvas(IntRect::new(100, 400, 200, 100), 1), document);
        Page::of(tree, &list)
    }

    fn page_with_canvas_in_nested_scroller() -> Page {
        let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
        let (document, nested) = (contexts[0], contexts[1]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(100, 100, 300, 700), GREEN), nested)
            .with(canvas(IntRect::new(120, 150, 100, 100), 1), nested)
            .with(fill(IntRect::new(150, 200, 100, 100), GREEN), nested)
            .with(fill(IntRect::new(0, 900, 800, 100), GREEN), document);
        Page::of(tree, &list)
    }

    fn page_with_sticky_header() -> Page {
        let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
        let document = contexts[0];
        let sticky_node = tree.append_spatial(
            SpatialData::Sticky(box_sticking_to_top_of_document(document.spatial, 100.0, 50.0)),
            document.spatial,
        );
        let sticky = ContextRef {
            spatial: sticky_node,
            ..document
        };
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(0, 100, 800, 50), GREEN), sticky)
            .with(fill(IntRect::new(0, 300, 800, 50), GREEN), document);
        Page::of(tree, &list)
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

    fn page_with_spinner() -> Page {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
            .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
            .with(fill(IntRect::new(0, 100, 100, 100), GREEN), viewport);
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

    fn page_without_records() -> Page {
        let (tree, _) = tree_with_root_isolation_effect(1.0);
        Page {
            tree,
            list: DisplayListStorage::of_chunks(Vec::new()).unwrap(),
        }
    }

    // A record that draws nothing leaves only the viewport clear color.
    fn page_whose_records_draw_nothing() -> Page {
        let (tree, viewport) = tree_with_root_isolation_effect(1.0);
        let list = ListOfOneChunk::default().with(fill(IntRect::new(10, 10, 0, 0), GREEN), viewport);
        Page::of(tree, &list)
    }

    // More scrollers in the document than get spaces.
    const NESTED_SCROLLER_COUNT_OF_CROWDED_PAGE: i32 = 80;

    fn page_with_many_nested_scrollers() -> Page {
        let scrollport_rects: Vec<IntRect> = (0..NESTED_SCROLLER_COUNT_OF_CROWDED_PAGE)
            .map(|index| IntRect::new(10, 100 + index * 220, 300, 200))
            .collect();
        let (tree, _, contexts) = tree_with_document_scroller(&scrollport_rects);
        let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 20000), GREEN), contexts[0]);
        for (scrollport_rect, context) in scrollport_rects.iter().zip(&contexts[1..]) {
            list = list.with(fill(*scrollport_rect, GREEN), *context);
        }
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

    // A nested scroller with its vertical scroll bar.
    fn page_with_scroll_bar() -> Page {
        let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
        let (document, nested) = (contexts[0], contexts[1]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(100, 100, 300, 700), GREEN), nested)
            .with(scroll_bar(nested.spatial, IntRect::new(390, 100, 10, 200)), document);
        Page::of(tree, &list)
    }

    // A spinner in a group scaled up eighty times, whose space a plan rasters at that scale.
    fn page_with_spinner_in_large_scale() -> Page {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let mut scaling = transform(FloatRect::new(0.0, 0.0, 10.0, 10.0));
        scaling.matrix = libgfx_rust::scale_matrix(80.0, 80.0, 1.0);
        let scaled = ContextRef {
            spatial: tree.append_spatial(SpatialData::Transform(scaling), VISUAL_VIEWPORT_NODE_INDEX),
            ..viewport
        };
        let spinner = spinner_in(&mut tree, scaled, FloatRect::new(1.0, 1.0, 4.0, 4.0));
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
            .with(fill(IntRect::new(1, 1, 4, 4), GREEN), spinner)
            .with(fill(IntRect::new(0, 100, 100, 100), GREEN), viewport);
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

    fn kinds_of_anchors(stack: &LayerStack) -> Vec<&'static str> {
        stack
            .spaces
            .iter()
            .map(|space| match space.anchor_kind {
                RasterSpaceAnchorKind::Viewport => "viewport",
                RasterSpaceAnchorKind::ViewportScroller => "document",
                RasterSpaceAnchorKind::Scroller => "scroller",
                RasterSpaceAnchorKind::StickyBox { .. } => "sticky",
                RasterSpaceAnchorKind::AnimatedTransform { .. } => "animated",
            })
            .collect()
    }

    fn media_layer_count(stack: &LayerStack) -> usize {
        stack
            .layers()
            .filter(|layer| matches!(layer.content, LayerContent::Media { .. }))
            .count()
    }

    #[test]
    fn the_pages_plan_the_stacks_the_tests_are_about() {
        let stack_of = |page: Page| page.planned().stack;
        let plain = stack_of(plain_page());
        assert_eq!(kinds_of_anchors(&plain), ["viewport", "document"]);
        assert!(plain.why_list_is_one_layer.is_none());
        assert_eq!(media_layer_count(&stack_of(page_with_two_canvases())), 2);
        let media_identities_of_one_canvas_drawn_twice: Vec<LayerIdentity> = stack_of(page_drawing_one_canvas_twice())
            .layers()
            .filter(|layer| matches!(layer.content, LayerContent::Media { .. }))
            .map(|layer| layer.identity)
            .collect();
        let drawing = |ordinal| LayerIdentity::Media {
            content: LiveContent::Canvas(CanvasId(1)),
            ordinal,
        };
        assert_eq!(media_identities_of_one_canvas_drawn_twice, [drawing(0), drawing(1)]);
        let nested = stack_of(page_with_canvas_in_nested_scroller());
        assert_eq!(kinds_of_anchors(&nested), ["viewport", "document", "scroller"]);
        assert_eq!(media_layer_count(&nested), 1);
        assert_eq!(
            kinds_of_anchors(&stack_of(page_with_sticky_header())),
            ["viewport", "document", "sticky"]
        );
        let composited = stack_of(page_with_nested_composited_effects());
        assert_eq!(composited.groups().len(), 2);
        let spinner = stack_of(page_with_spinner());
        assert_eq!(kinds_of_anchors(&spinner), ["viewport", "animated"]);
        assert!(matches!(
            spinner.reach_of_animated_content.as_deref(),
            Some([AnimatedContentReach {
                animation_index: 0,
                raster_space_index: RasterSpaceIndex::VIEWPORT,
                ..
            }])
        ));
        let root_page = page_with_spinner_holding_the_root_group();
        let root_effect = root_page.tree.root_isolation_effect;
        let composited_effects_of_root_page: Vec<EffectNodeIndex> = stack_of(root_page)
            .groups()
            .map(|composited| composited.effect)
            .collect();
        assert_eq!(composited_effects_of_root_page, Vec::from_iter(root_effect));
        assert_eq!(
            stack_of(page_under_translucent_root()).why_list_is_one_layer,
            Some(WhyListIsOneLayer::RootIsolationEffectIsNotPlainGroup)
        );
        assert_eq!(
            stack_of(page_without_records()).why_list_is_one_layer,
            Some(WhyListIsOneLayer::EmptyDisplayList)
        );
        let nothing_drawn = stack_of(page_whose_records_draw_nothing());
        assert!(nothing_drawn.why_list_is_one_layer.is_none());
        assert_eq!(nothing_drawn.layers().len(), 1);
        assert!(nothing_drawn.layer(LayerIndex(0)).record_spans.is_empty());
        let carets = stack_of(page_with_carets());
        let caret_layers: Vec<_> = carets
            .layers()
            .map(|layer| layer.identity)
            .filter(|identity| matches!(identity, LayerIdentity::Media { .. }))
            .collect();
        let caret = |ordinal| LayerIdentity::Media {
            content: LiveContent::Caret,
            ordinal,
        };
        assert_eq!(caret_layers, [caret(0), caret(1)]);
        let scroll_bar_layers: Vec<LayerIdentity> = stack_of(page_with_scroll_bar())
            .layers()
            .filter(|layer| matches!(layer.content, LayerContent::OwnSurface { .. }))
            .map(|layer| layer.identity)
            .collect();
        assert!(matches!(
            scroll_bar_layers[..],
            [LayerIdentity::Media {
                content: LiveContent::ScrollBar { vertical: true, .. },
                ordinal: 0
            }]
        ));
        let crowded = stack_of(page_with_many_nested_scrollers());
        assert_eq!(kinds_of_anchors(&crowded)[2..], ["scroller"; 6]);
        let nested_scrollers_without_spaces = NESTED_SCROLLER_COUNT_OF_CROWDED_PAGE as usize - 6;
        assert!(crowded.spaces.len() + nested_scrollers_without_spaces > MAXIMUM_RASTER_SPACE_COUNT);
        let nine_canvases = stack_of(page_with_nine_canvases());
        assert!(nine_canvases.groups().len() == 0);
        assert_eq!(media_layer_count(&nine_canvases), 9);
        let siblings = stack_of(page_with_two_fading_siblings());
        let parents_of_composited_nodes: Vec<Option<GroupIndex>> =
            siblings.groups().map(|composited| composited.parent).collect();
        assert_eq!(parents_of_composited_nodes.len(), 2);
        assert_eq!(parents_of_composited_nodes[0], parents_of_composited_nodes[1]);
        let frosted = stack_of(page_with_frosted_glass());
        let reads_of_composited_effects: Vec<bool> = frosted
            .groups()
            .map(|composited| composited.reads_what_is_composited_below_it)
            .collect();
        assert_eq!(reads_of_composited_effects, [true]);
        // The spinner is rastered at the scale of its group, far past four times the scale of the viewport.
        let large_scale = stack_of(page_with_spinner_in_large_scale());
        assert!(matches!(
            large_scale.spaces[1..],
            [RasterSpace {
                anchor_kind: RasterSpaceAnchorKind::AnimatedTransform { raster_scale },
                ..
            }] if raster_scale > 64.0
        ));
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
    fn a_plan_holding_more_than_the_compositor_decodes_is_one_layer() {
        let page_at_limit =
            page_of_document_boxes_alternating_with_fixed_boxes(MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK / 2);
        let planned_at_limit = page_at_limit.planned();
        assert_eq!(planned_at_limit.stack.why_list_is_one_layer, None);
        assert_eq!(
            planned_at_limit.stack.layers().len(),
            MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK
        );

        let page = page_of_document_boxes_alternating_with_fixed_boxes((MAXIMUM_NODE_COUNT_OF_RECEIVED_STACK / 2) + 1);
        let planned = page.planned();
        assert_eq!(
            planned.stack.why_list_is_one_layer,
            Some(WhyListIsOneLayer::PlanHoldsMoreThanCompositorDecodes)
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
            .find(|(_, layer)| matches!(layer.content, LayerContent::Media { .. }))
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

        // The innermost group holds only a fill, so it is not composited, until a plan says it is.
        let page_with_group_past_limit = page_with_canvas_in_nested_groups(deepest + 1, deepest);
        let mut plan = page_with_group_past_limit.planned_plan();
        assert!(page_with_group_past_limit.validated_plan(plan.clone()).is_ok());
        let innermost_group = EffectNodeIndex(page_with_group_past_limit.tree.effect_nodes.len() as u32 - 1);
        let group_around = EffectNodeIndex(innermost_group.0 - 1);
        let (children, placement) = plan
            .groups
            .iter()
            .flat_map(|group| &group.0)
            .find_map(|node| match node {
                CompositingNode::EffectGroup {
                    effect,
                    children,
                    placement,
                    ..
                } if *effect == group_around => Some((*children, placement.clone())),
                _ => None,
            })
            .unwrap();
        let new_index = GroupIndex(plan.groups.len());
        let child = plan.groups[children.0].0.pop().unwrap();
        plan.groups.push(GroupChildren(vec![child]));
        plan.groups[children.0].0.push(CompositingNode::EffectGroup {
            effect: innermost_group,
            placement,
            reach: Reach::Nothing,
            children: new_index,
        });
        assert!(page_with_group_past_limit.validated_plan(plan).is_err());
    }

    #[test]
    fn the_read_reaches_of_the_composited_filters_around_a_layer_add_up_to_at_most_the_largest_sum() {
        let stack = page_with_nested_composited_effects().planned().stack;
        let read_reach_of_one_filter = 5000;
        let read_reach_by_layer =
            stack.summed_read_reach_of_composited_filters_by_layer(|_, _| read_reach_of_one_filter);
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
    fn a_plan_for_a_viewport_past_the_coordinate_limit_is_refused() {
        let viewport_past_limit = IntRect::new(0, 0, COORDINATE_LIMIT_IN_DEVICE_PIXELS + 1, 600);
        assert!(compositor_takes_plans_within(VIEWPORT));
        assert!(!compositor_takes_plans_within(viewport_past_limit));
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

    fn first_painted(plan: &mut LayeredPlan) -> &mut PaintedLayer {
        plan.groups
            .iter_mut()
            .flat_map(|g| &mut g.0)
            .find_map(|node| match node {
                CompositingNode::Painted(layer) => Some(layer),
                _ => None,
            })
            .unwrap()
    }
    fn first_foreign(plan: &mut LayeredPlan) -> &mut ForeignLayer {
        plan.groups
            .iter_mut()
            .flat_map(|g| &mut g.0)
            .find_map(|node| match node {
                CompositingNode::Foreign(layer) => Some(layer),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn malformed_compositing_trees_are_rejected() {
        type Mutation = fn(&mut LayeredPlan);
        let page = page_with_nested_composited_effects();
        let mutations: &[Mutation] = &[
            |p| p.groups.clear(),
            |p| p.groups.push(GroupChildren::default()),
            |p| {
                let n = p.groups[0]
                    .0
                    .iter()
                    .find(|n| matches!(n, CompositingNode::EffectGroup { .. }))
                    .unwrap()
                    .clone();
                p.groups[0].0.push(n);
            },
            |p| {
                for node in &mut p.groups[0].0 {
                    if let CompositingNode::EffectGroup { children, .. } = node {
                        children.0 = 0;
                    }
                }
            },
            |p| {
                for node in &mut p.groups[0].0 {
                    if let CompositingNode::EffectGroup { effect, .. } = node {
                        *effect = EffectNodeIndex::NONE;
                    }
                }
            },
            |p| first_painted(p).placement.raster_space_index = RasterSpaceIndex(usize::MAX),
            |p| {
                p.groups[0].0.remove(0);
            },
            |p| first_painted(p).runs[0].begin.offset += 1,
            |p| first_painted(p).runs[0].end.chunk_index = ChunkIndexInList(u32::MAX),
            |p| {
                let layer = first_painted(p).clone();
                p.groups[0].0.push(CompositingNode::Painted(layer));
            },
            |p| {
                let layer = first_painted(p);
                layer.runs[0].end = layer.runs[0].begin;
            },
            |p| first_painted(p).reach = IntRect::new(i32::MAX, 0, 1, 1),
            |p| {
                first_painted(p).placement.composite_clips.push(CompositeClip {
                    rect: VIEWPORT,
                    raster_space_index: RasterSpaceIndex::VIEWPORT,
                    corner_radii: libgfx_rust::CornerRadii::uniform(-5),
                    path: None,
                });
            },
            |p| p.tiles_hold_content_moving_within_space_by_space_index.clear(),
            |p| p.swept_reach_in_parent_space_by_space_index[0] = Some(VIEWPORT),
        ];
        for (index, mutate) in mutations.iter().enumerate() {
            let mut plan = page.planned_plan();
            mutate(&mut plan);
            assert!(page.validated_plan(plan).is_err(), "mutation {index}");
        }
        let page = page_with_two_canvases();
        for mutate in [
            (|p| first_foreign(p).ordinal += 1) as Mutation,
            |p| first_foreign(p).content = LiveContent::ImageFrame(ImageFrameResourceId(1)),
            |p| first_foreign(p).record_span.begin.offset += 1,
            |p| {
                let span = first_foreign(p).record_span;
                first_painted(p).runs = vec![span];
            },
        ] {
            let mut plan = page.planned_plan();
            mutate(&mut plan);
            assert!(page.validated_plan(plan).is_err());
        }
        let page = page_with_spinner();
        for mutate in [
            (|p| p.reach_of_animated_content.as_mut().unwrap()[0].animation_index = u32::MAX) as Mutation,
            |p| p.reach_of_animated_content.as_mut().unwrap()[0].raster_space_index = RasterSpaceIndex(usize::MAX),
            |p| p.reach_of_animated_content.as_mut().unwrap()[0].reach = IntRect::new(i32::MAX, 0, 1, 1),
            |p| p.swept_reach_in_parent_space_by_space_index[1] = Some(IntRect::new(i32::MAX, 0, 1, 1)),
        ] {
            let mut plan = page.planned_plan();
            mutate(&mut plan);
            assert!(page.validated_plan(plan).is_err());
        }

        let page = page_with_two_fading_siblings();
        fn effects_of_first_two_groups(plan: &mut LayeredPlan) -> (&mut EffectNodeIndex, &mut EffectNodeIndex) {
            let mut effects = plan.groups[0].0.iter_mut().filter_map(|node| match node {
                CompositingNode::EffectGroup { effect, .. } => Some(effect),
                _ => None,
            });
            (effects.next().unwrap(), effects.next().unwrap())
        }
        let mut plan = page.planned_plan();
        let (left, right) = effects_of_first_two_groups(&mut plan);
        *right = *left;
        assert_eq!(page.validated_plan(plan), Err("two effect groups composite one effect"));
        let mut plan = page.planned_plan();
        let (left, right) = effects_of_first_two_groups(&mut plan);
        std::mem::swap(left, right);
        assert_eq!(
            page.validated_plan(plan),
            Err("a layer holds a run whose innermost composited effect is not the group of the layer")
        );

        let page = page_with_one_scroll_bar_past_the_most_that_get_layers();
        let mut plan = page.planned_plan();
        let mut extra = first_foreign(&mut plan).clone();
        extra.record_span = page.list.span_of_run(page.list.run_count() - 1);
        extra.ordinal = MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as u32;
        plan.groups[0].0.push(CompositingNode::Foreign(extra));
        assert_eq!(page.validated_plan(plan), Err("too many caret or scrollbar surfaces"));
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
            .filter(|&layer| matches!(stack.layer(layer).content, LayerContent::OwnSurface { .. }))
            .collect();
        assert_eq!(caret_layers.len(), 2);
        let shown_by_window_server = stack.layers_the_window_server_shows(&composite_offsets, &window_server);
        assert!(shown_by_window_server[stack.base_layer.0]);
        assert!(caret_layers.iter().all(|layer| shown_by_window_server[layer.0]));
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
        let shown_by_window_server = stack.layers_the_window_server_shows(&composite_offsets, &window_server);
        assert!(shown_by_window_server[stack.base_layer.0]);
        let layers_above_base = stack.layers().zip(&shown_by_window_server).skip(stack.base_layer.0 + 1);
        for (layer, shown) in layers_above_base {
            assert_eq!(*shown, !matches!(layer.content, LayerContent::Media { .. }));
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
        let parent_indices: Vec<usize> = RasterSpaces::spaces_at_anchors(&tree, &anchors, VIEWPORT)
            .iter()
            .skip(1)
            .map(|space| space.parent_index.0)
            .collect();
        assert_eq!(parent_indices, [0, 1, 1, 2, 4, 5, 6, 1, 1, 1]);
    }
}
