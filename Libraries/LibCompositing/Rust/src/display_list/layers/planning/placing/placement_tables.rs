/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What placing a list reads of the raster spaces at a set of anchors: the clips that rasters of each visual context
//! leave to apply when they are composited, and the effects that keep content out of a space.

use crate::display_list::animated_transform_spaces::spatial_nodes_under_transform_animations;
use crate::display_list::commands::{ClipMode, ContextRef, EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::effect_geometry::backdrop_filter_read_reach;
use crate::display_list::layers::planning::raster_spaces_for_placing::{
    RasterSpaceGeometryForPlacing, RasterSpacesForPlacing, rect_swept_over_translations,
};
use crate::display_list::placement::{
    CompositeClip, EXTENT_LIMIT_IN_DEVICE_PIXELS, MAXIMUM_ROUNDED_COMPOSITE_CLIP_COUNT_OF_NODE, RasterSpace,
    RasterSpaceAnchorKind, RasterSpaceIndex, space_is_ancestor_or_self, translation_if_only_translates,
};
use crate::display_list::reach::Reach;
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

type ContextInSpace = Option<Rc<[CompositeClip]>>;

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
    nearest_backdrop_to_keep_uncut: Vec<EffectNodeIndex>,
    deepest_space_and_backdrop_filter_read_rect_by_effect: Vec<Option<(RasterSpaceIndex, IntRect)>>,
    cached_contexts_in_spaces: RefCell<HashMap<(ContextRef, RasterSpaceIndex), ContextInSpace>>,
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
        let nearest_backdrop_to_keep_uncut =
            crate::display_list::effect_geometry::nearest_effects_at_or_above_where(tree, |effect, node| {
                Some(effect) != tree.root_isolation_effect
                    && match &node.data {
                        EffectNodeData::Effects(effects) => effects.backdrop_filter.is_some(),
                        EffectNodeData::Mask(mask) => mask.masks_backdrop,
                        _ => false,
                    }
            });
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
            nearest_backdrop_to_keep_uncut,
            deepest_space_and_backdrop_filter_read_rect_by_effect,
            cached_contexts_in_spaces: RefCell::new(HashMap::new()),
        }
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

    /// Clips to apply to the item's layer, or none if the space cannot represent its spatial node,
    /// its clips, or the area an enclosing backdrop filter needs to sample.
    pub fn composite_clips_in(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
    ) -> ContextInSpace {
        self.cached_contexts_in_spaces
            .borrow_mut()
            .entry((context, space))
            .or_insert_with(|| self.context_in_space(tree, context, space))
            .clone()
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
        if space == RasterSpaceIndex::VIEWPORT {
            return Some(Rc::default());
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
        if !composite_clips.is_empty() {
            let nearest = |from: EffectNodeIndex| {
                self.nearest_backdrop_to_keep_uncut
                    .get(from.0 as usize)
                    .copied()
                    .unwrap_or(EffectNodeIndex::NONE)
            };
            let mut effect = nearest(context.effect);
            while !effect.is_none() {
                if !self.composite_clips_cut_nothing_backdrop_filter_reads(effect, space, &composite_clips) {
                    return None;
                }
                effect = nearest(tree.effect_nodes[effect.0 as usize].parent);
            }
        }
        Some(composite_clips_as_a_node_keeps_them(&composite_clips).into())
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
    /// current values only.
    pub fn context_moves_within_space(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
        composited_boundary: EffectNodeIndex,
    ) -> bool {
        let moves_within_space = |spatial: SpatialNodeIndex| self.spatial_moves_within_space(spatial, space);
        let rastered_effects = || {
            tree.effect_chain_from(context.effect)
                .take_while(|&effect| effect != composited_boundary)
        };
        if self.spaces.effect_spread_moves_on_its_own(context.effect)
            && (composited_boundary.is_none()
                || rastered_effects().any(|effect| {
                    tree.effect_filter_is_animated(effect)
                        && crate::display_list::effect_geometry::filter_may_spread_at_some_sample(tree, effect)
                }))
        {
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
        rastered_effects().any(|effect| {
            tree.root_isolation_effect != Some(effect)
                && moves_within_space(tree.effect_nodes[effect.0 as usize].spatial)
        })
    }
}
