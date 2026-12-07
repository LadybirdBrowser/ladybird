/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What placing a list reads of the raster spaces at a set of anchors: the clips that rasters of each visual context
//! leave to apply when they are composited, the effects that keep content out of a space, and the runs whose records
//! reach outside their visual context.

use crate::display_list::animated_transform_spaces::spatial_nodes_under_transform_animations;
use crate::display_list::chunks::ReachOutsideRunContext;
use crate::display_list::commands::{ClipMode, ContextRef, EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::effect_geometry::backdrop_filter_read_reach;
use crate::display_list::layers::planning::raster_spaces_for_placing::{
    RasterSpaceGeometryForPlacing, RasterSpacesForPlacing, rect_swept_over_translations,
};
use crate::display_list::placement::{
    CompositeClip, EXTENT_LIMIT_IN_DEVICE_PIXELS, MAXIMUM_ROUNDED_COMPOSITE_CLIP_COUNT_OF_NODE, RasterSpace,
    RasterSpaceAnchorKind, RasterSpaceIndex, space_and_ancestors_below_viewport, space_is_ancestor_or_self,
    translation_if_only_translates,
};
use crate::display_list::reach::Reach;
use crate::display_list::storage::{ChunkIndexInList, DisplayListStorage};
use crate::visual_context::{ClipNodeData, EffectNodeData, SpatialNodeTransforms, VisualContextTree};
use libgfx_rust::IntRect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS: f32 = 1.0 / 64.0;

impl CompositeClip {
    /// Whether the clip leaves all of `rect` unclipped: it lies within the clip's rect and outside its corner boxes.
    fn leaves_all_of(&self, rect: IntRect) -> bool {
        if !self.rect.contains_rect(rect) {
            return false;
        }
        let radii = self.corner_radii;
        let (left, top, right, bottom) = (self.rect.x, self.rect.y, self.rect.right(), self.rect.bottom());
        [
            IntRect::new(
                left,
                top,
                radii.top_left.horizontal_radius,
                radii.top_left.vertical_radius,
            ),
            IntRect::new(
                right - radii.top_right.horizontal_radius,
                top,
                radii.top_right.horizontal_radius,
                radii.top_right.vertical_radius,
            ),
            IntRect::new(
                right - radii.bottom_right.horizontal_radius,
                bottom - radii.bottom_right.vertical_radius,
                radii.bottom_right.horizontal_radius,
                radii.bottom_right.vertical_radius,
            ),
            IntRect::new(
                left,
                bottom - radii.bottom_left.vertical_radius,
                radii.bottom_left.horizontal_radius,
                radii.bottom_left.vertical_radius,
            ),
        ]
        .iter()
        .all(|corner_box| corner_box.is_empty() || corner_box.intersected(rect).is_empty())
    }
}

/// The clips a node keeps of `clips`, which hold no clip twice, in the order of their spaces. The clips of one space
/// move together, so of each space the node keeps one clip without rounded corners, the bounds of what every clip of
/// the space leaves, and after it each rounded clip whose corners cut into those bounds. A rounded clip of the same
/// rect as the bounds stands for them too.
pub(super) fn composite_clips_as_a_node_keeps_them(clips: &[CompositeClip]) -> Vec<CompositeClip> {
    let mut bounds_of_clips_of_each_space: Vec<CompositeClip> = Vec::new();
    for clip in clips {
        match bounds_of_clips_of_each_space
            .iter_mut()
            .find(|bounds| bounds.raster_space_index == clip.raster_space_index)
        {
            Some(bounds) => bounds.rect = bounds.rect.intersected(clip.rect),
            None => bounds_of_clips_of_each_space.push(CompositeClip {
                corner_radii: Default::default(),
                ..*clip
            }),
        }
    }
    bounds_of_clips_of_each_space.sort_by_key(|bounds| bounds.raster_space_index);
    let mut clips_of_node = Vec::with_capacity(clips.len());
    for bounds in bounds_of_clips_of_each_space {
        let rounded_clips_cutting_into_bounds = || {
            clips.iter().filter(|clip| {
                clip.raster_space_index == bounds.raster_space_index
                    && clip.is_rounded()
                    && !clip.leaves_all_of(bounds.rect)
            })
        };
        if rounded_clips_cutting_into_bounds().all(|clip| clip.rect != bounds.rect) {
            clips_of_node.push(bounds);
        }
        clips_of_node.extend(rounded_clips_cutting_into_bounds());
    }
    clips_of_node
}

pub(super) fn lowest_common_ancestor_space(
    spaces: &[RasterSpace],
    first: RasterSpaceIndex,
    second: RasterSpaceIndex,
) -> RasterSpaceIndex {
    let mut candidate = first;
    while !space_is_ancestor_or_self(spaces, candidate, second) {
        candidate = spaces[candidate.0].parent_index;
    }
    candidate
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SpacesOfRuns {
    NoRun,
    All(RasterSpaceIndex),
    Several,
}

pub(super) fn spaces_of_runs_by_effect_index(
    tree: &VisualContextTree,
    list: &DisplayListStorage,
    space_of_run: impl Fn(usize) -> RasterSpaceIndex,
) -> Vec<SpacesOfRuns> {
    let mut spaces_of_runs_by_effect_index = vec![SpacesOfRuns::NoRun; tree.effect_nodes.len()];
    for run_index in 0..list.run_count() {
        let space_of_run = space_of_run(run_index);
        for effect in tree.effect_chain_from(list.run(run_index).context.effect) {
            let spaces_of_runs = &mut spaces_of_runs_by_effect_index[effect.0 as usize];
            *spaces_of_runs = match *spaces_of_runs {
                SpacesOfRuns::NoRun => SpacesOfRuns::All(space_of_run),
                SpacesOfRuns::All(space) if space == space_of_run => SpacesOfRuns::All(space),
                _ => SpacesOfRuns::Several,
            };
        }
    }
    spaces_of_runs_by_effect_index
}

/// Cached placement of a context in a space: the clips left for the compositor to apply, and the ancestor effects
/// that prevent rastering in this space unless they hold content of several spaces. `None` if the context's spatial
/// node or clip chain prevents rastering in this space.
type ContextInSpace = Option<(Rc<[CompositeClip]>, Vec<EffectNodeIndex>)>;

/// Where content is placed among the spaces at a set of anchors: the spaces, the clips that can be left to apply when
/// rasters are composited, and the effects whose content reads its backdrop. Where each context is placed is worked out
/// as it is first asked for.
pub(super) struct PlacementTables {
    spaces: RasterSpacesForPlacing,
    /// Per spatial node, whether a sample of the compositor's animations can move it within the deepest space it is
    /// in, as it is under a node whose transform the compositor animates that anchors no space. Empty where the tree
    /// has no transform animations.
    spatial_node_moves_with_animation_samples: Vec<bool>,
    composite_form_of_clips: Vec<Option<CompositeClip>>,
    placement_constraint_of_effects: Vec<EffectPlacementConstraint>,
    deepest_space_and_backdrop_filter_read_rect_by_effect: Vec<Option<(RasterSpaceIndex, IntRect)>>,
    animated_space_holding_every_run_of_effect: Vec<Option<RasterSpaceIndex>>,
    cached_contexts_in_spaces: RefCell<HashMap<(ContextRef, RasterSpaceIndex), ContextInSpace>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EffectPlacementConstraint {
    ConstrainsNothing,
    MustMoveWithSpace,
    MustMoveWithSpaceAndKeepBackdropReadUncut,
}

impl PlacementTables {
    pub fn new(
        tree: &VisualContextTree,
        spaces: RasterSpacesForPlacing,
        geometries: &[RasterSpaceGeometryForPlacing],
    ) -> Self {
        let spatial_node_moves_with_animation_samples = spatial_nodes_under_transform_animations(tree, |node| {
            spaces.spaces().iter().skip(1).all(|space| space.anchor != node)
        });
        let composite_form_of_clips = tree
            .clip_nodes
            .iter()
            .map(|node| {
                let ClipNodeData::Rect(data) = &node.data else {
                    return None;
                };
                if data.mode != ClipMode::Intersect || spaces.spatial_moves_on_its_own(node.spatial) {
                    return None;
                }
                let clip_space = spaces.deepest_space_of(node.spatial);
                let world = &geometries[clip_space.0].raster.world;
                translation_if_only_translates(&world.draw_matrix(node.spatial))?;
                let rect = world.map_rect_to_root(node.spatial, data.rect);
                // A clip of one axis alone clips as much at the extent limit as at its far edges on the other axis.
                let [left, top, right, bottom] = [rect.x, rect.y, rect.right(), rect.bottom()]
                    .map(|edge| edge.clamp(-EXTENT_LIMIT_IN_DEVICE_PIXELS, EXTENT_LIMIT_IN_DEVICE_PIXELS));
                let edges_are_on_whole_device_pixels = [left, top, right, bottom]
                    .iter()
                    .all(|edge| (edge - edge.round()).abs() <= COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS);
                if !edges_are_on_whole_device_pixels {
                    return None;
                }
                Some(CompositeClip {
                    raster_space_index: clip_space,
                    rect: IntRect::new(
                        left.round() as i32,
                        top.round() as i32,
                        right.round() as i32 - left.round() as i32,
                        bottom.round() as i32 - top.round() as i32,
                    ),
                    corner_radii: data.corner_radii,
                })
            })
            .collect();
        let placement_constraint_of_effects = tree
            .effect_nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                if tree.root_isolation_effect == Some(EffectNodeIndex(index as u32))
                    || matches!(node.data, EffectNodeData::BackgroundColorAnimation)
                {
                    return EffectPlacementConstraint::ConstrainsNothing;
                }
                let reads_backdrop = match &node.data {
                    EffectNodeData::Effects(effects) => effects.backdrop_filter.is_some(),
                    EffectNodeData::Mask(mask) => mask.masks_backdrop,
                    _ => false,
                };
                if reads_backdrop {
                    EffectPlacementConstraint::MustMoveWithSpaceAndKeepBackdropReadUncut
                } else {
                    EffectPlacementConstraint::MustMoveWithSpace
                }
            })
            .collect();
        let deepest_space_and_backdrop_filter_read_rect_by_effect = tree
            .effect_nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                if spaces.spatial_moves_on_its_own(node.spatial) {
                    return None;
                }
                let space = spaces.deepest_space_of(node.spatial);
                match backdrop_filter_read_reach(tree, &geometries[space.0].raster, EffectNodeIndex(index as u32)) {
                    Reach::Within(read_rect) => Some((space, read_rect)),
                    _ => None,
                }
            })
            .collect();
        Self {
            spaces,
            spatial_node_moves_with_animation_samples,
            composite_form_of_clips,
            placement_constraint_of_effects,
            deepest_space_and_backdrop_filter_read_rect_by_effect,
            animated_space_holding_every_run_of_effect: Vec::new(),
            cached_contexts_in_spaces: RefCell::new(HashMap::new()),
        }
    }

    /// Notes, per effect node, the space whose anchor the compositor animates that holds every run of the list under
    /// the effect, if one does: content of that space can be placed in it under such an effect although the effect
    /// does not move with the space, as the compositor composites the effect around the space's rasters.
    pub fn note_animated_spaces_holding_every_run_of_effects(
        &mut self,
        tree: &VisualContextTree,
        list: &DisplayListStorage,
    ) {
        let spaces_of_runs_by_effect = spaces_of_runs_by_effect_index(tree, list, |run_index| {
            self.deepest_space_of(list.run(run_index).context.spatial)
        });
        let spaces = self.spaces.spaces();
        self.animated_space_holding_every_run_of_effect = spaces_of_runs_by_effect
            .into_iter()
            .map(|spaces_of_runs| match spaces_of_runs {
                SpacesOfRuns::All(space)
                    if matches!(
                        spaces[space.0].anchor_kind,
                        RasterSpaceAnchorKind::AnimatedTransform { .. }
                    ) =>
                {
                    Some(space)
                }
                _ => None,
            })
            .collect();
    }

    pub fn animated_space_holding_every_run_of_effect(&self, effect: EffectNodeIndex) -> Option<RasterSpaceIndex> {
        self.animated_space_holding_every_run_of_effect
            .get(effect.0 as usize)
            .copied()
            .flatten()
    }

    pub fn spaces(&self) -> &[RasterSpace] {
        self.spaces.spaces()
    }

    pub fn deepest_space_of(&self, spatial: SpatialNodeIndex) -> RasterSpaceIndex {
        self.spaces.deepest_space_of(spatial)
    }

    pub fn moves_with(&self, spatial: SpatialNodeIndex, space: RasterSpaceIndex) -> bool {
        self.spaces.moves_with(spatial, space)
    }

    /// The clips left for the compositor to apply when `context` is rastered in `space`, in clip-chain order, or
    /// `None` if `context` cannot be rastered in `space` (because its spatial node or an ancestor effect does not move
    /// with `space`, or a clip that does not move with `space` cannot be applied as a whole-pixel composite clip, or is
    /// in a space that `space` isn't inside, where no compositing of `space` happens, or more of those clips are
    /// rounded than a node keeps).
    /// Effects marked in `effect_holds_content_of_several_spaces` do not keep a context out of `space` (an empty slice
    /// marks none).
    pub fn composite_clips_in(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
        effect_holds_content_of_several_spaces: &[bool],
    ) -> Option<Rc<[CompositeClip]>> {
        let mut cached = self.cached_contexts_in_spaces.borrow_mut();
        let (composite_clips, effects_keeping_context_out) = cached
            .entry((context, space))
            .or_insert_with(|| self.context_in_space(tree, context, space))
            .as_ref()?;
        effects_keeping_context_out
            .iter()
            .all(|effect| effect_holds_content_of_several_spaces.get(effect.0 as usize) == Some(&true))
            .then(|| composite_clips.clone())
    }

    fn context_in_space(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
    ) -> ContextInSpace {
        if !self.moves_with(context.spatial, space) {
            return None;
        }
        let mut composite_clips = Vec::new();
        for clip in tree.clip_chain_from(context.clip) {
            if self.moves_with(tree.clip_nodes[clip.0 as usize].spatial, space) {
                continue;
            }
            let composite_clip = self.composite_form_of_clips[clip.0 as usize]?;
            if composite_clip.raster_space_index == space
                || !space_is_ancestor_or_self(self.spaces(), composite_clip.raster_space_index, space)
            {
                return None;
            }
            if composite_clips.contains(&composite_clip) {
                continue;
            }
            composite_clips.push(composite_clip);
        }
        let rounded_clip_count = composite_clips
            .iter()
            .filter(|clip: &&CompositeClip| clip.is_rounded())
            .count();
        if rounded_clip_count > MAXIMUM_ROUNDED_COMPOSITE_CLIP_COUNT_OF_NODE {
            return None;
        }
        let mut effects_keeping_context_out = Vec::new();
        for effect in tree.effect_chain_from(context.effect) {
            let node = &tree.effect_nodes[effect.0 as usize];
            match self.placement_constraint_of_effects[effect.0 as usize] {
                EffectPlacementConstraint::ConstrainsNothing => {}
                constraint => {
                    let composited_around_animated_space = constraint == EffectPlacementConstraint::MustMoveWithSpace
                        && self.animated_space_holding_every_run_of_effect(effect) == Some(space);
                    if (!self.moves_with(node.spatial, space) && !composited_around_animated_space)
                        || (constraint == EffectPlacementConstraint::MustMoveWithSpaceAndKeepBackdropReadUncut
                            && !self.composite_clips_cut_nothing_backdrop_filter_reads(effect, space, &composite_clips))
                    {
                        effects_keeping_context_out.push(effect);
                    }
                }
            }
        }
        Some((Rc::from(composite_clips), effects_keeping_context_out))
    }

    fn composite_clips_cut_nothing_backdrop_filter_reads(
        &self,
        effect: EffectNodeIndex,
        space: RasterSpaceIndex,
        composite_clips: &[CompositeClip],
    ) -> bool {
        if composite_clips.is_empty() {
            return true;
        }
        let Some((space_of_read_rect, read_rect)) =
            self.deepest_space_and_backdrop_filter_read_rect_by_effect[effect.0 as usize]
        else {
            return false;
        };
        if space_of_read_rect != space {
            return false;
        }
        let spaces = self.spaces.spaces();
        composite_clips.iter().all(|clip| {
            let mut read_rect_swept_over_anchor_translations = read_rect;
            let mut space_swept_through = space;
            while space_swept_through != clip.raster_space_index {
                // How far an animation takes what the filter reads is not worked out here.
                let anchor_is_animated = super::is_animated_space(&spaces[space_swept_through.0]);
                if space_swept_through == RasterSpaceIndex::VIEWPORT || anchor_is_animated {
                    return false;
                }
                read_rect_swept_over_anchor_translations = rect_swept_over_translations(
                    read_rect_swept_over_anchor_translations,
                    spaces[space_swept_through.0].lowest_anchor_translation,
                    spaces[space_swept_through.0].highest_anchor_translation,
                );
                space_swept_through = spaces[space_swept_through.0].parent_index;
            }
            clip.leaves_all_of(read_rect_swept_over_anchor_translations)
        })
    }

    /// Whether a sample of the compositor's animations can change how rasters of `space`, which `spatial` moves with,
    /// draw what is drawn in `spatial`, as a transform the compositor animates is between them.
    pub fn animation_samples_move_spatial_within_space(
        &self,
        spatial: SpatialNodeIndex,
        space: RasterSpaceIndex,
    ) -> bool {
        if self
            .spatial_node_moves_with_animation_samples
            .get(spatial.0 as usize)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        let spaces = self.spaces.spaces();
        let mut space_of_spatial = self.deepest_space_of(spatial);
        while space_of_spatial != space && space_of_spatial != RasterSpaceIndex::VIEWPORT {
            if matches!(
                spaces[space_of_spatial.0].anchor_kind,
                RasterSpaceAnchorKind::AnimatedTransform { .. }
            ) {
                return true;
            }
            space_of_spatial = spaces[space_of_spatial.0].parent_index;
        }
        false
    }

    /// Whether what is drawn in `spatial` moves within rasters of `space`: it is in a space inside it, or moves on its
    /// own.
    pub fn spatial_moves_within_space(&self, spatial: SpatialNodeIndex, space: RasterSpaceIndex) -> bool {
        let deepest = self.deepest_space_of(spatial);
        (deepest != space && space_is_ancestor_or_self(self.spaces.spaces(), space, deepest))
            || self.spaces.spatial_moves_on_its_own(spatial)
    }

    /// Whether content of `context` rastered in `space` moves within it as an anchor of a space inside it scrolls, a
    /// sticky box sticks or the compositor animates a transform or a filter, so that where it lands holds at the
    /// current values only. Effects that hold content of several spaces are composited outside the space's tiles, so
    /// their spatial nodes do not move content within `space`.
    pub fn context_moves_within_space(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
        effect_holds_content_of_several_spaces: &[bool],
    ) -> bool {
        let moves_within_space = |spatial: SpatialNodeIndex| self.spatial_moves_within_space(spatial, space);
        if self.spaces.effect_spread_moves_on_its_own(context.effect) {
            return true;
        }
        if moves_within_space(context.spatial) {
            return true;
        }
        if tree
            .clip_chain_from(context.clip)
            .any(|clip| moves_within_space(tree.clip_nodes[clip.0 as usize].spatial))
        {
            return true;
        }
        tree.effect_chain_from(context.effect).any(|effect| {
            tree.root_isolation_effect != Some(effect)
                && effect_holds_content_of_several_spaces.get(effect.0 as usize) != Some(&true)
                && moves_within_space(tree.effect_nodes[effect.0 as usize].spatial)
        })
    }
}

/// The records of runs that a space whose anchor what they draw does not move with cannot raster: records with inline
/// clips in spaces of their own, and scroll bars, alone in their runs, whose thumbs follow a scroll offset, as the
/// chunks they are in know.
pub(super) struct RunsReachingOutsideTheirContext {
    inline_clip_spaces_of_runs: HashMap<usize, Vec<SpatialNodeIndex>>,
    scroll_nodes_moving_scroll_bar_thumbs_of_runs: HashMap<usize, Vec<SpatialNodeIndex>>,
}

impl RunsReachingOutsideTheirContext {
    pub fn new(list: &DisplayListStorage) -> Self {
        let mut inline_clip_spaces_of_runs: HashMap<usize, Vec<SpatialNodeIndex>> = HashMap::new();
        let mut scroll_nodes_moving_scroll_bar_thumbs_of_runs: HashMap<usize, Vec<SpatialNodeIndex>> = HashMap::new();
        for (chunk_index, chunk) in list.chunks().iter().enumerate() {
            let first_run_index_of_chunk = list.first_run_of_chunk(ChunkIndexInList(chunk_index as u32));
            for record in chunk.records_reaching_outside_run_context() {
                let run_index = first_run_index_of_chunk + record.run_index as usize;
                match record.reach_outside_run_context {
                    ReachOutsideRunContext::InlineClipInSpaceOf(space) => {
                        inline_clip_spaces_of_runs.entry(run_index).or_default().push(space);
                    }
                    ReachOutsideRunContext::ScrollbarThumbFollowsScrollOffsetOf(scroll_node_index) => {
                        scroll_nodes_moving_scroll_bar_thumbs_of_runs
                            .entry(run_index)
                            .or_default()
                            .push(scroll_node_index);
                    }
                }
            }
        }
        Self {
            inline_clip_spaces_of_runs,
            scroll_nodes_moving_scroll_bar_thumbs_of_runs,
        }
    }

    /// The spaces of the inline clips of the run's records that apply in spaces of their own, one per clip, which may
    /// name nodes the tree does not hold.
    pub fn inline_clip_spaces_of_run(&self, run_index: usize) -> &[SpatialNodeIndex] {
        self.inline_clip_spaces_of_runs
            .get(&run_index)
            .map_or(&[], |clip_spaces| clip_spaces.as_slice())
    }

    /// Whether a record in the run prevents rastering it in `space`: either an inline clip in its own spatial node
    /// does not move with `space`, or a scrollbar thumb follows the scroll offset of `space`'s anchor (or an ancestor
    /// space's anchor).
    pub fn records_keep_run_out_of(
        &self,
        tree: &VisualContextTree,
        tables: &PlacementTables,
        run_index: usize,
        space: RasterSpaceIndex,
    ) -> bool {
        let has_inline_clip_not_moving_with_space =
            self.inline_clip_spaces_of_runs
                .get(&run_index)
                .is_some_and(|clip_spaces| {
                    clip_spaces.iter().any(|&clip_space| {
                        (clip_space.0 as usize) < tree.spatial_nodes.len() && !tables.moves_with(clip_space, space)
                    })
                });
        let has_scroll_bar_thumb_following_anchor_of_space = self
            .scroll_nodes_moving_scroll_bar_thumbs_of_runs
            .get(&run_index)
            .is_some_and(|scroll_nodes| {
                space_and_ancestors_below_viewport(tables.spaces(), space)
                    .any(|space_or_ancestor| scroll_nodes.contains(&tables.spaces()[space_or_ancestor.0].anchor))
            });
        has_inline_clip_not_moving_with_space || has_scroll_bar_thumb_following_anchor_of_space
    }

    /// Whether an inline clip of the run in a space of its own moves within rasters of `space`, which then read where
    /// the clip is.
    pub fn inline_clips_of_run_move_within_space(
        &self,
        tree: &VisualContextTree,
        tables: &PlacementTables,
        run_index: usize,
        space: RasterSpaceIndex,
    ) -> bool {
        self.inline_clip_spaces_of_runs
            .get(&run_index)
            .is_some_and(|clip_spaces| {
                clip_spaces.iter().any(|&clip_space| {
                    (clip_space.0 as usize) < tree.spatial_nodes.len()
                        && tables.spatial_moves_within_space(clip_space, space)
                })
            })
    }
}
