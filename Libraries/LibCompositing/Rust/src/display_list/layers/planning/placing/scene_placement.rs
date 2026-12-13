/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::super::packing::{SiblingBounds, SpaceGraph, merge_target};
use super::*;
use crate::display_list::commands::DisplayListCommandRun;
use crate::display_list::layers::GroupChildren;
use crate::display_list::window_server_placement::backdrop_holds_what_is_drawn_outside_every_layer;
use std::collections::HashSet;
use std::ops::Range;

mod output;

pub(super) struct BackdropRead {
    pub runs: Range<usize>,
    pub effect: EffectNodeIndex,
    pub space: RasterSpaceIndex,
    pub reach: Reach<IntRect>,
}

// The raster space and ink bounds of each composited reader.
pub(super) type CompositedReaderBounds = HashMap<EffectNodeIndex, (RasterSpaceIndex, IntRect)>;

pub(super) struct PlacedScene {
    pub placement: ListPlacement,
    pub moving_tiles: Vec<bool>,
    pub swept: Vec<Option<IntRect>>,
    pub reads: Vec<BackdropRead>,
    pub reads_by_effect: Vec<Vec<usize>>,
}

struct Resolved {
    slot: Option<usize>,
    location: LayerPlacement,
    reach: IntRect,
    read: Reach<IntRect>,
    group: Option<WhyEffectIsComposited>,
    media: Option<PlacedMediaIndex>,
    // A depth sort or a raster-only filter must replay an external backdrop in the same tiles.
    needs_backdrop_in_tiles: bool,
    // A paint-order prefix whose backdrop and reader must raster together.
    flat_prefix: Option<Box<PaintedPrefix>>,
    // For a 3D rendering context whose planes have spaces, the layers of its planes in paint order.
    planes: Option<Vec<PlaneLayer>>,
}

impl Resolved {
    fn is_painted(&self) -> bool {
        self.group.is_none() && self.media.is_none()
    }
}

// The stretches of `planes` that the frame composites as one node at `level` of the effects composited around them:
// the planes inside one effect there, or one layer that no effect at `level` is around.
fn nodes_of_planes_at(planes: &[PlaneLayer], level: usize) -> Vec<Range<usize>> {
    let mut nodes: Vec<Range<usize>> = Vec::new();
    for (index, plane) in planes.iter().enumerate() {
        let effect = plane.effects_composited_around.get(level);
        match nodes.last_mut() {
            Some(last) if effect.is_some() && planes[last.start].effects_composited_around.get(level) == effect => {
                last.end = index + 1;
            }
            _ => nodes.push(index..index + 1),
        }
    }
    nodes
}

// The runs of a stretch of a 3D rendering context that share a plane, the clips the plane is composited within, and
// the effects of the elements of planes around the stretch, which the frame composites around it, outermost first.
struct PlaneLayer {
    runs: Range<usize>,
    location: LayerPlacement,
    reach: IntRect,
    effects_composited_around: Vec<EffectNodeIndex>,
}

struct PaintedPrefix {
    runs: Range<usize>,
    location: LayerPlacement,
    slot: usize,
}

struct ScenePlacement<'a, 'tree> {
    placing: &'a ListBeingPlaced<'tree>,
    scene: &'a Scene,
    graph: SpaceGraph<'a>,
    resolved: Vec<Resolved>,
    base: RasterSpaceIndex,
    result: PlacedScene,
    next_media: usize,
    animated_effect: Vec<bool>,
    // Only animated anchors need reverse indices. A rejected anchor is drained once.
    runs_in_space: Vec<Vec<usize>>,
    items_in_space: Vec<Vec<usize>>,
}

impl ListBeingPlaced<'_> {
    fn common_location(&self, runs: Range<usize>, space: RasterSpaceIndex) -> LayerPlacement {
        self.location_for_contexts(runs.map(|i| (i, self.list.run(i).context)), space)
    }

    fn location_for_contexts(
        &self,
        runs: impl Iterator<Item = (usize, ContextRef)> + Clone,
        mut space: RasterSpaceIndex,
    ) -> LayerPlacement {
        loop {
            let mut clips = runs
                .clone()
                .map(|(i, context)| self.composite_clips_of_run_in(i, context, space));
            if let Some(Some(first)) = clips.next()
                && clips.all(|other| other.as_deref() == Some(&*first))
            {
                return LayerPlacement {
                    raster_space_index: space,
                    composite_clips: first,
                };
            }
            if space == RasterSpaceIndex::VIEWPORT {
                return LayerPlacement {
                    raster_space_index: space,
                    composite_clips: Default::default(),
                };
            }
            space = self.tables.spaces()[space.0].parent_index;
        }
    }

    fn place_run_at_or_above(&self, index: usize, run: &DisplayListCommandRun, space: RasterSpaceIndex) -> PlacedRun {
        let location = self.location_for_contexts(std::iter::once((index, run.context)), space);
        self.placed_run(run, location)
    }

    fn placed_run(&self, run: &DisplayListCommandRun, location: LayerPlacement) -> PlacedRun {
        let space = location.raster_space_index;
        let moves_within_space = self.context_moves_within_space(run.context, space);
        PlacedRun {
            location,
            moves_within_space,
            reach: self.reach_of_run(run, space, moves_within_space),
            paints_within_root_group: self
                .tree
                .root_isolation_effect
                .is_none_or(|root| self.nesting_of_live_effects.is_or_is_inside(run.context.effect, root)),
        }
    }

    fn reach_of_run(&self, run: &DisplayListCommandRun, space: RasterSpaceIndex, moves_within_space: bool) -> IntRect {
        if run.ink_bounds.is_empty() {
            return IntRect::default();
        }
        let geometry = &self.geometries[space.0];
        let ink_bounds = run.ink_bounds.to_float();
        let mut reach = geometry.part_of_extent_reached_by(self.reach_of_content_in_space(
            space,
            ink_bounds,
            run.context,
            moves_within_space,
        ));
        if let Some((enclosing, inside)) = self.filter_inputs.as_ref()
            && let Some(&filter) = enclosing.get(run.context.effect.0 as usize)
            && !filter.is_none()
        {
            // Grouping is decided after the leaves. Include both the filtered output and the source
            // that a composited filter could sample outside its output clip.
            let source = if moves_within_space {
                if inside
                    .nearest_spreading_effect_at_or_above(run.context.effect)
                    .is_none()
                {
                    self.swept_reach_in_space(space, run.context.spatial, ink_bounds)
                        .map_or(Reach::Anywhere, Reach::Within)
                } else {
                    Reach::Anywhere
                }
            } else {
                geometry.raster.reach_of_content_inside_composited_effect(
                    &self.filters_and_clips,
                    inside,
                    ink_bounds,
                    run.context,
                    filter,
                    None,
                    |_, _| None,
                )
            };
            reach = reach.united(geometry.part_of_extent_reached_by(source));
        }
        reach
    }

    pub(super) fn place_scene(&self, scene: &Scene) -> (PlacedScene, Result<Vec<GroupChildren>, WhyListIsOneLayer>) {
        let spaces = self.tables.spaces();
        let mut placement = ListPlacement {
            runs: Vec::with_capacity(self.list.run_count()),
            ..Default::default()
        };
        let (swept, runs_of_space) = self.animated_spaces(&mut placement.animations_without_layers);
        for (i, run) in self.list.runs().enumerate() {
            let mut space = self.tables.deepest_space_of(run.context.spatial);
            if is_animated_space(&spaces[space.0]) && swept[space.0].is_none() {
                space = spaces[space.0].parent_index;
            }
            placement.runs.push(self.place_run_at_or_above(i, run, space));
        }
        (placement.placed_media, placement.media_without_layers) = self.place_media(&placement.runs);
        let animated_effect = self.animated_effects_with_layers(scene, &mut placement.animations_without_layers);
        let mut state = ScenePlacement {
            placing: self,
            scene,
            graph: SpaceGraph {
                spaces,
                sweep_animated_rect: &|space, rect| self.sweep_animated_rect(space, rect),
                project_plane_rect: &|space, rect| self.project_plane_rect(space, rect),
            },
            resolved: Vec::with_capacity(scene.items.len()),
            base: RasterSpaceIndex::VIEWPORT,
            next_media: 0,
            animated_effect,
            runs_in_space: runs_of_space,
            items_in_space: vec![Vec::new(); spaces.len()],
            result: PlacedScene {
                placement,
                swept,
                moving_tiles: vec![false; spaces.len()],
                reads: Vec::new(),
                reads_by_effect: Vec::new(),
            },
        };
        for index in 0..scene.items.len() {
            let item = state.resolve(index);
            let space = item.location.raster_space_index;
            if is_animated_space(&spaces[space.0]) {
                state.items_in_space[space.0].push(index);
            }
            state.resolved.push(item);
        }
        debug_assert_eq!(state.next_media, state.result.placement.placed_media.len());
        let mut roots = Vec::new();
        for &index in &scene.roots {
            match &scene.items[index].kind {
                SceneItem::EffectScope { effect, children }
                    if Some(*effect) == self.tree.root_isolation_effect && state.resolved[index].group.is_none() =>
                {
                    roots.extend(children);
                }
                _ => roots.push(index),
            }
        }
        let prefix = state.pack_children(&roots, None);
        let mut composited_reader_bounds = CompositedReaderBounds::new();
        let groups = state.emit(&roots, prefix, &mut composited_reader_bounds);
        state.finish_placement();
        self.collect_backdrop_reads(&mut state.result, &composited_reader_bounds);
        (state.result, groups)
    }
}

impl ScenePlacement<'_, '_> {
    fn frame_can_use_as_base(&self, space: RasterSpaceIndex) -> bool {
        matches!(
            self.graph.spaces[space.0].anchor_kind,
            RasterSpaceAnchorKind::Viewport | RasterSpaceAnchorKind::ViewportScroller
        )
    }

    fn effect_location(&self, context: ContextRef, mut space: RasterSpaceIndex) -> LayerPlacement {
        loop {
            if (!is_animated_space(&self.graph.spaces[space.0]) || self.result.swept[space.0].is_some())
                && let Some(clips) =
                    self.placing
                        .tables
                        .composite_clips_in(self.placing.tree, self.placing.geometries, context, space)
            {
                return LayerPlacement {
                    raster_space_index: space,
                    composite_clips: clips,
                };
            }
            space = self.graph.spaces[space.0].parent_index;
        }
    }

    fn lca(&self, a: RasterSpaceIndex, b: RasterSpaceIndex) -> RasterSpaceIndex {
        lowest_common_ancestor_space(self.graph.spaces, a, b)
    }

    fn reach_in(&self, index: usize, space: RasterSpaceIndex) -> IntRect {
        let item = &self.resolved[index];
        if let Some(planes) = &item.planes {
            return planes.iter().fold(IntRect::default(), |reach, plane| {
                reach.united(self.reach_lifted_into(&plane.location, plane.reach, space))
            });
        }
        self.reach_lifted_into(&item.location, item.reach, space)
    }

    fn reach_lifted_into(&self, location: &LayerPlacement, reach: IntRect, space: RasterSpaceIndex) -> IntRect {
        let mut from = location.raster_space_index;
        let mut reach = Reach::Within(reach);
        while from != space {
            reach = self.graph.lift(&mut from, reach, location);
        }
        self.placing.geometries[space.0].part_of_extent_reached_by(reach)
    }

    fn nearest_space_outside_planes(&self, mut space: RasterSpaceIndex) -> RasterSpaceIndex {
        while self.graph.spaces[space.0].is_of_a_plane() {
            space = self.graph.spaces[space.0].parent_index;
        }
        space
    }

    // The layers of the planes of a 3D rendering context, one for each stretch of its runs that shares a location and
    // the effects composited around it. Each effect below `enclosing` that a run is inside is either of the run's own
    // plane, which the rasters of the plane apply, or one of the element of a plane around it, an opacity or isolation
    // that holds one stretch of whole planes, which the frame composites around their layers. None where a run is not
    // in the space of its own plane, as one under a clip inside a plane that a context nested in it does not follow is
    // not, where any other effect is around a run, or where a backdrop filter or a mask of the backdrop inside a plane
    // reads past the plane. A plane is a stacking context, which a blend mode inside it blends within, but no backdrop
    // root, so a backdrop filter reads through it.
    fn planes_of_context(&self, runs: Range<usize>, enclosing: EffectNodeIndex) -> Option<Vec<PlaneLayer>> {
        let p = self.placing;
        let mut planes: Vec<PlaneLayer> = Vec::new();
        let mut last_run_inside_effect_composited_around: HashMap<EffectNodeIndex, usize> = HashMap::new();
        let mut effects_of_planes: HashSet<EffectNodeIndex> = HashSet::new();
        let mut effects_composited_around = Vec::new();
        for i in runs {
            let placed = &self.result.placement.runs[i];
            let space = &self.graph.spaces[placed.location.raster_space_index.0];
            let run = p.list.run(i);
            let plane = p.depth_sorting.plane_of(run.context.spatial)?;
            if !space.is_of_a_plane() || space.anchor != plane {
                return None;
            }
            effects_composited_around.clear();
            let mut effect = p
                .tree
                .nearest_layer_at_or_above(run.context.effect)
                .unwrap_or(EffectNodeIndex::NONE);
            while effect != enclosing && !effect.is_none() {
                let node = &p.tree.effect_nodes[effect.0 as usize];
                let parent = p
                    .tree
                    .nearest_layer_at_or_above(node.parent)
                    .unwrap_or(EffectNodeIndex::NONE);
                if p.depth_sorting.plane_of(node.spatial) == Some(plane) && effects_composited_around.is_empty() {
                    let reads_backdrop_past_what_it_draws = match &node.data {
                        EffectNodeData::Effects(effects) => effects.backdrop_filter.is_some(),
                        EffectNodeData::Mask(mask) => mask.masks_backdrop,
                        _ => false,
                    };
                    let parent_is_of_the_plane = parent != enclosing
                        && !parent.is_none()
                        && p.depth_sorting.plane_of(p.tree.effect_nodes[parent.0 as usize].spatial) == Some(plane);
                    if (reads_backdrop_past_what_it_draws && !parent_is_of_the_plane)
                        || last_run_inside_effect_composited_around.contains_key(&effect)
                    {
                        return None;
                    }
                    effects_of_planes.insert(effect);
                } else {
                    let is_opacity_or_isolation = matches!(&node.data, EffectNodeData::Effects(effects)
                        if effects.filter.is_none()
                            && effects.backdrop_filter.is_none()
                            && effects.blend_mode == libgfx_rust::CompositingAndBlendingOperator::Normal);
                    let holds_one_stretch = last_run_inside_effect_composited_around
                        .insert(effect, i)
                        .is_none_or(|last_run| last_run + 1 == i);
                    if !is_opacity_or_isolation
                        || !holds_one_stretch
                        || effects_of_planes.contains(&effect)
                        || p.facts_of(effect)
                            .why_compositor_cannot_composite_it_or_effect_around
                            .is_some()
                    {
                        return None;
                    }
                    effects_composited_around.push(effect);
                }
                effect = parent;
            }
            effects_composited_around.reverse();
            match planes.last_mut() {
                Some(last)
                    if last.location == placed.location
                        && last.effects_composited_around == effects_composited_around =>
                {
                    last.runs.end = i + 1;
                    last.reach = last.reach.united(placed.reach);
                }
                _ => planes.push(PlaneLayer {
                    runs: i..i + 1,
                    location: placed.location.clone(),
                    reach: placed.reach,
                    effects_composited_around: effects_composited_around.clone(),
                }),
            }
        }
        Some(planes)
    }

    // Where the frame composites a node of the layers of planes that `nodes_of_planes_at` gives at `level`, and where
    // it reaches there. The effect of the element of a plane is composited in the space of the plane the effect's node
    // is in, within the clips the effect is entered within, around the layers it holds.
    fn location_and_reach_of_node_of_planes(&self, planes: &[PlaneLayer], level: usize) -> (LayerPlacement, IntRect) {
        let Some(&effect) = planes[0].effects_composited_around.get(level) else {
            return (planes[0].location.clone(), planes[0].reach);
        };
        let p = self.placing;
        let node = &p.tree.effect_nodes[effect.0 as usize];
        let effect_context = ContextRef {
            spatial: node.spatial,
            clip: node.output_clip,
            effect,
        };
        let location = self.effect_location(effect_context, p.tables.deepest_space_of(node.spatial));
        let reach = planes.iter().fold(IntRect::default(), |reach, plane| {
            reach.united(self.reach_lifted_into(&plane.location, plane.reach, location.raster_space_index))
        });
        (location, reach)
    }

    fn rasterize(&mut self, runs: Range<usize>, location: &LayerPlacement) -> IntRect {
        let mut reach = IntRect::default();
        for i in runs {
            let run = &mut self.result.placement.runs[i];
            if &run.location != location {
                *run = self.placing.placed_run(self.placing.list.run(i), location.clone());
            }
            reach = reach.united(run.reach);
        }
        reach
    }

    fn resolve(&mut self, index: usize) -> Resolved {
        let p = self.placing;
        let item = &self.scene.items[index];
        let runs = item.runs.clone();
        let placement = &self.result.placement;
        let first = &placement.runs[runs.start];
        let mut result = Resolved {
            slot: None,
            location: first.location.clone(),
            reach: first.reach,
            read: Reach::Nothing,
            group: None,
            media: None,
            needs_backdrop_in_tiles: false,
            flat_prefix: None,
            planes: None,
        };
        match &item.kind {
            SceneItem::DrawRun => {
                // Draws and media candidates are both in paint order. A depth sort never has a candidate.
                if let Some(media) = placement.placed_media.get(self.next_media)
                    && media.run_index.0 as usize == runs.start
                {
                    result.media = Some(PlacedMediaIndex(self.next_media));
                    self.next_media += 1;
                }
            }
            SceneItem::SortingContext3D { root, enclosing } => {
                if let Some(planes) = self.planes_of_context(runs.clone(), *enclosing) {
                    result.location = planes[0].location.clone();
                    result.reach = planes
                        .iter()
                        .fold(IntRect::default(), |reach, plane| reach.united(plane.reach));
                    result.planes = Some(planes);
                    return result;
                }
                let mut space = self.nearest_space_outside_planes(p.tables.deepest_space_of(*root));
                for i in runs.clone() {
                    space = self.lca(space, self.result.placement.runs[i].location.raster_space_index);
                }
                result.location = p.common_location(runs.clone(), space);
                let space = result.location.raster_space_index;
                result.reach = self.rasterize(runs.clone(), &result.location);
                // Only a reader of the enclosing scope needs pixels from before this atomic interval.
                for i in runs {
                    for effect in p
                        .tree
                        .effect_chain_from(p.list.run(i).context.effect)
                        .take_while(|effect| effect != enclosing)
                    {
                        let Some(reader) = p.facts_of(effect).backdrop_reader else {
                            continue;
                        };
                        let parent = p.tree.effect_nodes[effect.0 as usize].parent;
                        if p.tree
                            .nearest_layer_at_or_above(parent)
                            .unwrap_or(EffectNodeIndex::NONE)
                            == *enclosing
                        {
                            let (read, _) = p.backdrop_read_reach(i..i + 1, space, result.reach, reader);
                            result.read = result.read.united(read);
                            result.needs_backdrop_in_tiles = true;
                        }
                    }
                }
            }
            SceneItem::EffectScope { effect, children } => {
                let root = Some(*effect) == p.tree.root_isolation_effect;
                // The plain root normally shares the frame's layers with the canvas background.
                // Keep it explicit when an animated transform carries the whole root independently.
                if root {
                    let first = &self.resolved[children[0]].location;
                    if !is_animated_space(&self.graph.spaces[first.raster_space_index.0])
                        || children.iter().any(|&i| self.resolved[i].location != *first)
                    {
                        return result;
                    }
                }
                result.flat_prefix = self.pack_children(children, Some(*effect)).map(Box::new);
                let node = &p.tree.effect_nodes[effect.0 as usize];
                let effect_context = ContextRef {
                    spatial: node.spatial,
                    clip: node.output_clip,
                    effect: *effect,
                };
                let output_location = self.effect_location(effect_context, p.tables.deepest_space_of(node.spatial));
                let own = output_location.raster_space_index;
                let mut space = own;
                let prefix_end = result.flat_prefix.as_ref().map_or(runs.start, |prefix| prefix.runs.end);
                let mut why_child = None;
                let mut all_in_own_space = true;
                let mut common = None;
                let mut same_clips = true;
                for &child in children {
                    let child_placement = &self.resolved[child];
                    let location = if self.scene.items[child].runs.start < prefix_end {
                        &result.flat_prefix.as_ref().unwrap().location
                    } else {
                        why_child = why_child
                            .or_else(|| {
                                child_placement.media.map(|i| {
                                    WhyEffectIsComposited::ItHoldsMedia(self.result.placement.placed_media[i.0].content)
                                })
                            })
                            .or_else(|| {
                                child_placement.group.map(|why| match why {
                                    WhyEffectIsComposited::ItHoldsMedia(_) => why,
                                    _ => WhyEffectIsComposited::ItHoldsAnEffectTheCompositorComposites,
                                })
                            });
                        &child_placement.location
                    };
                    all_in_own_space &= location.raster_space_index == own;
                    space = self.lca(space, location.raster_space_index);
                    same_clips &= common.is_none_or(|first| first == location);
                    common.get_or_insert(location);
                }
                let can_composite = p
                    .facts_of(*effect)
                    .why_compositor_cannot_composite_it_or_effect_around
                    .is_none();
                if can_composite {
                    result.group = if !all_in_own_space {
                        Some(WhyEffectIsComposited::ItHoldsContentInAnotherSpace)
                    } else if !same_clips {
                        Some(WhyEffectIsComposited::ItsContentHasDifferentCompositeClips)
                    } else if self.animated_effect[effect.0 as usize] {
                        Some(WhyEffectIsComposited::TheCompositorAnimatesIt)
                    } else {
                        why_child
                    };
                }
                result.location = if all_in_own_space && same_clips {
                    common.unwrap().clone()
                } else {
                    LayerPlacement {
                        raster_space_index: space,
                        composite_clips: Default::default(),
                    }
                };
                if result.group.is_some() || p.facts_of(*effect).backdrop_reader.is_some() && can_composite {
                    let output = if space == own {
                        output_location
                    } else {
                        self.effect_location(effect_context, space)
                    };
                    // A backdrop layer is entered inside its output clip. Clips belonging to the
                    // source remain on the children when those differ from the clip of the reader.
                    if result.group.is_none() && output != result.location {
                        result.group = Some(WhyEffectIsComposited::ItsContentHasDifferentCompositeClips);
                    }
                    result.location = output;
                    space = result.location.raster_space_index;
                }
                if !root && result.group.is_none() && (!all_in_own_space || !same_clips) {
                    result.location = p.common_location(runs.clone(), space);
                    result.reach = self.rasterize(runs.clone(), &result.location);
                } else {
                    result.reach = IntRect::default();
                    for &child in children {
                        if self.scene.items[child].runs.start >= prefix_end {
                            result.reach = result.reach.united(self.reach_in(child, space));
                        }
                    }
                    if let Some(prefix) = &result.flat_prefix {
                        let location = &prefix.location;
                        let rect = self.rasterize(prefix.runs.clone(), location);
                        let mut from = location.raster_space_index;
                        let mut reach = Reach::Within(rect);
                        while from != space {
                            reach = self.graph.lift(&mut from, reach, location);
                        }
                        result.reach = result
                            .reach
                            .united(p.geometries[space.0].part_of_extent_reached_by(reach));
                    }
                }
                if let Some(reader) = p.facts_of(*effect).backdrop_reader {
                    let (read, mirrored) =
                        p.backdrop_read_reach(runs, result.location.raster_space_index, result.reach, reader);
                    result.read = read;
                    result.needs_backdrop_in_tiles = !can_composite;
                    if can_composite && !mirrored {
                        result.group = Some(WhyEffectIsComposited::ItsBackdropFilterReadsPastTheEdgeOfTheFrame);
                    } else if can_composite
                        && result.group.is_none()
                        && read != Reach::Nothing
                        && reader.effect_with_backdrop_filter.is_some()
                        && backdrop_holds_what_is_drawn_outside_every_layer(p.tree, *effect)
                    {
                        // A tile that held a filter of the page would be rastered with the page around it, as far as
                        // the filter reads, each time it is rastered.
                        result.group = Some(WhyEffectIsComposited::ItFiltersThePageBelowIt);
                    }
                }
            }
        }
        result
    }

    fn destination(&self, child: &Resolved, siblings: &[SiblingBounds]) -> (Option<usize>, bool) {
        // Only painted children can merge. A backdrop reader also needs the target to tell
        // whether it reads across layers, even if it already has a group of its own.
        if !child.is_painted() && child.read == Reach::Nothing {
            return (None, false);
        }
        let target = merge_target(
            &self.graph,
            siblings,
            &child.location,
            Reach::Within(child.reach).united(child.read),
        );
        let crosses_layers = child.read != Reach::Nothing
            && siblings.iter().enumerate().any(|(i, sibling)| {
                Some(i) != target
                    && self
                        .graph
                        .swept_overlap(&child.location, child.read, &sibling.location, sibling.backdrop)
            });
        (target, crosses_layers)
    }

    // A reader sees only the earlier children of its nearest isolation scope. Resolve it while those
    // siblings are available. An animated reader that needs a composited backdrop must draw in its
    // parent space, where the compositor can sample the backdrop at the current animation position.
    fn pack_children(&mut self, children: &[usize], enclosing: Option<EffectNodeIndex>) -> Option<PaintedPrefix> {
        let mut siblings: Vec<SiblingBounds> = Vec::new();
        if enclosing.is_none() {
            let first = children
                .iter()
                .map(|&i| &self.resolved[i])
                .find(|r| !r.reach.is_empty());
            let base = first
                .filter(|r| r.group.is_none() && r.location.composite_clips.is_empty())
                .map(|r| r.location.raster_space_index)
                .filter(|&space| self.frame_can_use_as_base(space))
                .unwrap_or(RasterSpaceIndex::VIEWPORT);
            self.base = base;
            siblings.push(SiblingBounds {
                location: LayerPlacement {
                    raster_space_index: base,
                    composite_clips: Default::default(),
                },
                ordering: Reach::Nothing,
                backdrop: Reach::Nothing,
                painted: true,
            });
        }
        let mut prefix: Option<PaintedPrefix> = None;
        for &i in children {
            let item = &self.scene.items[i];
            let mut child = &self.resolved[i];
            if child.reach.is_empty() {
                self.resolved[i].slot = None;
                continue;
            }
            if let Some(planes) = &child.planes {
                let slot = siblings.len();
                for node in nodes_of_planes_at(planes, 0) {
                    let (location, reach) = self.location_and_reach_of_node_of_planes(&planes[node.clone()], 0);
                    let ordering = Reach::Within(reach);
                    let backdrop = if enclosing.is_some()
                        || self.result.placement.runs[planes[node.start].runs.start].paints_within_root_group
                    {
                        ordering
                    } else {
                        Reach::Nothing
                    };
                    siblings.push(SiblingBounds {
                        location,
                        ordering,
                        backdrop,
                        painted: false,
                    });
                }
                self.resolved[i].slot = Some(slot);
                continue;
            }
            let (mut target, mut needs_backdrop_layer) = self.destination(child, &siblings);
            if let SceneItem::EffectScope { effect, .. } = item.kind
                && child.read != Reach::Nothing
            {
                let p = self.placing;
                let native = p
                    .tables
                    .deepest_space_of(p.tree.effect_nodes[effect.0 as usize].spatial);
                if is_animated_space(&self.graph.spaces[native.0])
                    && self.result.swept[native.0].is_some()
                    && (enclosing.is_none()
                        || enclosing == p.tree.root_isolation_effect
                        || needs_backdrop_layer
                        || child.group.is_some()
                        || child.location.raster_space_index != native)
                {
                    self.demote_animated_space(native, &mut siblings);
                    if let Some(prefix) = &mut prefix
                        && prefix.location.raster_space_index == native
                    {
                        prefix.location = prefix
                            .location
                            .in_parent_space(self.graph.spaces[native.0].parent_index);
                    }
                    child = &self.resolved[i];
                    (target, needs_backdrop_layer) = self.destination(child, &siblings);
                }
            }
            if child.needs_backdrop_in_tiles && needs_backdrop_layer {
                let runs = self.scene.items[children[0]].runs.start..item.runs.end;
                let space = siblings
                    .iter()
                    .filter(|sibling| sibling.ordering != Reach::Nothing)
                    .fold(child.location.raster_space_index, |space, sibling| {
                        self.lca(space, sibling.location.raster_space_index)
                    });
                let location = self.placing.common_location(runs.clone(), space);
                self.rasterize(runs.clone(), &location);
                // The raster-only reader and everything it can sample are one indivisible painted prefix.
                siblings.truncate(usize::from(enclosing.is_none()));
                if let Some(base) = siblings.first_mut() {
                    base.ordering = Reach::Nothing;
                    base.backdrop = Reach::Nothing;
                }
                let slot = if siblings.first().is_some_and(|s| s.location == location) {
                    siblings.clear();
                    0
                } else {
                    siblings.len()
                };
                siblings.push(SiblingBounds {
                    location: location.clone(),
                    ordering: Reach::Anywhere,
                    backdrop: Reach::Anywhere,
                    painted: true,
                });
                prefix = Some(PaintedPrefix { runs, location, slot });
                continue;
            }
            if needs_backdrop_layer && child.group.is_none() && !child.needs_backdrop_in_tiles {
                self.resolved[i].group = Some(WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold);
            }
            let child = &self.resolved[i];
            let ordering = Reach::Within(child.reach).united(child.read);
            let painted = child.is_painted();
            let backdrop =
                if enclosing.is_some() || self.result.placement.runs[item.runs.start].paints_within_root_group {
                    ordering
                } else {
                    Reach::Nothing
                };
            if painted && let Some(target) = target {
                siblings[target].ordering = siblings[target].ordering.united(ordering);
                siblings[target].backdrop = siblings[target].backdrop.united(backdrop);
                self.resolved[i].slot = Some(target);
            } else {
                siblings.push(SiblingBounds {
                    location: child.location.clone(),
                    ordering,
                    backdrop,
                    painted,
                });
                self.resolved[i].slot = Some(siblings.len() - 1);
            }
        }
        prefix
    }

    fn demote_animated_space(&mut self, native: RasterSpaceIndex, siblings: &mut [SiblingBounds]) {
        let p = self.placing;
        let space = &self.graph.spaces[native.0];
        self.result.swept[native.0] = None;
        self.result.placement.animations_without_layers.push((
            AnimatedNode::Transform(space.anchor),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt,
        ));
        for i in std::mem::take(&mut self.runs_in_space[native.0]) {
            if self.result.placement.runs[i].location.raster_space_index == native {
                self.result.placement.runs[i] = p.place_run_at_or_above(i, p.list.run(i), space.parent_index);
            }
        }
        // Keep each already packed layer's records and paint order while lifting its coordinates.
        // Subsequent leaves start in the parent and cannot re-enter the rejected space.
        for i in std::mem::take(&mut self.items_in_space[native.0]) {
            let item = &self.scene.items[i];
            let child = &mut self.resolved[i];
            let mut from = native;
            let reach = self.graph.lift(&mut from, Reach::Within(child.reach), &child.location);
            child.reach = p.geometries[from.0].part_of_extent_reached_by(reach);
            child.location = child.location.in_parent_space(from);
            if let SceneItem::EffectScope { effect, .. } = item.kind
                && let Some(reader) = p.facts_of(effect).backdrop_reader
            {
                (child.read, _) = p.backdrop_read_reach(item.runs.clone(), from, child.reach, reader);
            }
        }
        for sibling in siblings
            .iter_mut()
            .filter(|sibling| sibling.location.raster_space_index == native)
        {
            let mut from = native;
            sibling.ordering = self.graph.lift(&mut from, sibling.ordering, &sibling.location);
            let mut from = native;
            sibling.backdrop = self.graph.lift(&mut from, sibling.backdrop, &sibling.location);
            sibling.location = sibling.location.in_parent_space(from);
        }
    }
}
