/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Geometry of runs in animated transform spaces and in the spaces of planes.

use super::*;
use crate::display_list::animated_transform_spaces::roots_of_transform_animations;
use crate::display_list::placement::{RasterOfPlane, enclosing_int_rect_within_extent_limit, is_finite_rect};
use crate::visual_context::world_transforms::bounds_of_projected_rect_if_corners_in_front_of_eye;

impl ListBeingPlaced<'_> {
    pub(super) fn animated_spaces(
        &self,
        without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> (Vec<Option<IntRect>>, Vec<Vec<usize>>) {
        let spaces = self.tables.spaces();
        let mut swept = vec![None; spaces.len()];
        let mut runs_of_space = vec![Vec::new(); spaces.len()];
        if self.some_space_is_animated {
            for (index, run) in self.list.runs().enumerate() {
                let space = self.tables.deepest_space_of(run.context.spatial);
                if is_animated_space(&spaces[space.0]) {
                    runs_of_space[space.0].push(index);
                }
            }
            for (index, runs) in runs_of_space.iter().enumerate().filter(|(_, runs)| !runs.is_empty()) {
                match self.swept_reach_of_animated_space_in_parent_space(RasterSpaceIndex(index), runs) {
                    Ok(reach) => swept[index] = Some(reach),
                    Err(why) => without_layers.push((AnimatedNode::Transform(spaces[index].anchor), why)),
                }
            }
        }
        (swept, runs_of_space)
    }

    // Where the runs can show in the raster coordinates of `space` wherever anything moves them within it: within the
    // clips fixed in the space.
    pub(super) fn reach_of_runs_within_clips_fixed_in_space(
        &self,
        space: RasterSpaceIndex,
        run_indices: impl Iterator<Item = usize>,
    ) -> Reach<IntRect> {
        run_indices.fold(Reach::Nothing, |reach, run_index| {
            reach.united(self.reach_within_fixed_clips(space, self.list.run(run_index).context))
        })
    }

    pub(super) fn sweep_animated_rect(&self, space: &RasterSpace, rect: IntRect) -> Option<IntRect> {
        let RasterSpaceAnchorKind::AnimatedTransform { raster_scale } = space.anchor_kind else {
            unreachable!("only animated spaces are swept through a transform");
        };
        let rect_in_anchor_space = FloatRect::new(
            rect.x as f32 / raster_scale,
            rect.y as f32 / raster_scale,
            rect.width as f32 / raster_scale,
            rect.height as f32 / raster_scale,
        );
        self.swept_reach_in_space(space.parent_index, space.anchor, rect_in_anchor_space)
    }

    /// Whether the compositor animates a transform of the tree, which can turn a plane to show its back face.
    pub(super) fn tree_has_transform_animations(&self) -> bool {
        roots_of_transform_animations(self.tree, |_| true).next().is_some()
    }

    /// Where content within `rect` of the raster of `space`, the space of a plane, shows in the raster coordinates of
    /// the space it is in, with what antialiasing draws around it. None where part of it lies behind the eye, or where a
    /// transform the compositor animates moves the plane within that space.
    pub(super) fn project_plane_rect(&self, space: &RasterSpace, rect: IntRect) -> Option<IntRect> {
        let raster_scale = match space.anchor_kind {
            RasterSpaceAnchorKind::Plane {
                raster: RasterOfPlane::InOwnCoordinates { raster_scale },
            } => raster_scale,
            RasterSpaceAnchorKind::Plane {
                raster: RasterOfPlane::AsContentOfSpaceAround,
            } => return Some(rect),
            _ => unreachable!("only the space of a plane is projected into the space it is in"),
        };
        let compositor_animates_plane = roots_of_transform_animations(self.tree, |node| node == space.anchor)
            .next()
            .is_some();
        if compositor_animates_plane
            || self
                .tables
                .animation_samples_move_spatial_within_space(space.anchor, space.parent_index)
        {
            return None;
        }
        let rect_in_plane = FloatRect::new(
            rect.x as f32 / raster_scale,
            rect.y as f32 / raster_scale,
            rect.width as f32 / raster_scale,
            rect.height as f32 / raster_scale,
        );
        let plane_to_parent = self.geometries[space.parent_index.0]
            .raster
            .world
            .draw_matrix(space.anchor);
        let bounds = bounds_of_projected_rect_if_corners_in_front_of_eye(plane_to_parent, rect_in_plane)
            .filter(|bounds| is_finite_rect(*bounds))?;
        let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
        Some(enclosing_int_rect_within_extent_limit(bounds).inflated_edges(margin, margin, margin, margin))
    }

    /// Where content of `space`, whose anchor the compositor animates, can show in the raster coordinates of the space
    /// it is in wherever the animation takes it, or why the space holds none of it: content that a frame cannot
    /// composite through the anchor's transform, or whose reach nothing bounds, which would cut every tile around it.
    pub(super) fn swept_reach_of_animated_space_in_parent_space(
        &self,
        space: RasterSpaceIndex,
        run_indices_of_space: &[usize],
    ) -> Result<IntRect, WhyAnimationHasNoLayer> {
        let (list, tables) = (self.list, &self.tables);
        let raster_space = tables.spaces()[space.0];
        let content_reach_in_space = run_indices_of_space.iter().fold(Reach::Nothing, |reach, &run_index| {
            let run = list.run(run_index);
            if run.ink_bounds.is_empty() {
                return reach;
            }
            reach.united(self.reach_of_content_in_space(
                space,
                run.ink_bounds.to_float(),
                run.context,
                self.context_moves_within_space(run.context, space),
            ))
        });
        let content_rect = match content_reach_in_space {
            Reach::Nothing => return Ok(IntRect::default()),
            Reach::Anywhere => return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves),
            Reach::Within(rect) => rect,
        };
        let parent_space = raster_space.parent_index;
        let reach_within_clips_fixed_in_parent_space =
            self.reach_of_runs_within_clips_fixed_in_space(parent_space, run_indices_of_space.iter().copied());
        let swept_reach = match self.sweep_animated_rect(&raster_space, content_rect) {
            Some(swept_rect) => reach_within_clips_fixed_in_parent_space.limited_to(swept_rect),
            None => reach_within_clips_fixed_in_parent_space,
        };
        if swept_reach == Reach::Anywhere {
            return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves);
        }
        Ok(self.geometries[parent_space.0].part_of_extent_reached_by(swept_reach))
    }
}
