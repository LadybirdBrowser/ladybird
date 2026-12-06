/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::display_list::commands::SpatialNodeIndex;
use crate::painting::visual_context::{IncludeVisualViewportTransform, VisualContextTree, WorldTransforms};
use libgfx_rust::FloatSize;
use std::num::NonZeroU64;

/// A draw of an image that the host decodes at the size its draws need, as the chunk that draws it keeps it: how many
/// pixels of the space it is drawn in each of the image's own pixels covers along each axis, infinite for a draw that
/// needs the image at its full size. The transforms of that space are left out, so that the chunk does not depend on
/// them; the publication of a recording applies them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImageDraw {
    pub(crate) image_id: NonZeroU64,
    pub(crate) space: SpatialNodeIndex,
    pub(crate) scale: FloatSize,
}

pub(crate) const INFINITE_SCALE: FloatSize = FloatSize {
    width: f32::INFINITY,
    height: f32::INFINITY,
};

/// How large a recording draws an image that the host decodes at the size its draws need: the most device pixels one of
/// its draws spreads each of the image's own pixels over, along either axis, infinite where one of them needs the image
/// at its full size. Pinch zoom is not in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImageDrawScale {
    pub(crate) image_id: NonZeroU64,
    pub(crate) device_pixels_per_image_pixel: f32,
}

/// One draw for each image and space that `draws` hold, with the largest scale along each axis the image is drawn at in
/// that space.
pub(crate) fn largest_draw_of_each_image_in_each_space(mut draws: Vec<ImageDraw>) -> Vec<ImageDraw> {
    draws.sort_unstable_by_key(|draw| (draw.image_id, draw.space));
    draws.dedup_by(|later, earlier| {
        if (later.image_id, later.space) != (earlier.image_id, earlier.space) {
            return false;
        }
        earlier.scale.width = earlier.scale.width.max(later.scale.width);
        earlier.scale.height = earlier.scale.height.max(later.scale.height);
        true
    });
    draws
}

/// One scale for each image that `draws` draw in the spaces of `tree`, the largest it is drawn at, in order of image id.
pub(crate) fn largest_draw_scale_of_each_image<'a>(
    draws: impl Iterator<Item = &'a ImageDraw>,
    tree: Option<&VisualContextTree>,
) -> Vec<ImageDrawScale> {
    let mut largest_scales_of_spaces = None;
    let mut scales: Vec<ImageDrawScale> = draws
        .map(|draw| {
            // NB: Without a tree, nothing bounds the scale of a space.
            let scale_of_space = tree.map_or(INFINITE_SCALE, |tree| {
                largest_scales_of_spaces
                    .get_or_insert_with(|| LargestScalesOfSpaces::new(tree))
                    .of(draw.space)
            });
            ImageDrawScale {
                image_id: draw.image_id,
                device_pixels_per_image_pixel: (draw.scale.width * scale_of_space.width)
                    .max(draw.scale.height * scale_of_space.height),
            }
        })
        .collect();
    scales.sort_unstable_by_key(|scale| scale.image_id);
    scales.dedup_by(|later, earlier| {
        if later.image_id != earlier.image_id {
            return false;
        }
        earlier.device_pixels_per_image_pixel = earlier
            .device_pixels_per_image_pixel
            .max(later.device_pixels_per_image_pixel);
        true
    });
    scales
}

/// The largest scale along each axis that the transforms of a space and the spaces above it show what the space holds
/// at, raised under the transform animations that the compositor runs to the most their keyframes scale by.
struct LargestScalesOfSpaces {
    world_transforms: WorldTransforms,
    largest_scales_under_transform_animations: Vec<Option<f32>>,
}

impl LargestScalesOfSpaces {
    fn new(tree: &VisualContextTree) -> Self {
        let world_transforms = WorldTransforms::new(tree, &[], None);
        let largest_scales_under_transform_animations =
            libcompositing_rust::display_list::animated_transform_spaces::largest_scales_under_transform_animations(
                tree,
                |node| world_transforms.to_viewport_matrix(node, IncludeVisualViewportTransform::No),
            );
        Self {
            world_transforms,
            largest_scales_under_transform_animations,
        }
    }

    /// The scale of `space`, infinite where a perspective scales parts of it unevenly, or an animation can scale it by
    /// any amount.
    fn of(&self, space: SpatialNodeIndex) -> FloatSize {
        let flattened = self
            .world_transforms
            .to_viewport_matrix(space, IncludeVisualViewportTransform::No)
            .flattened();
        if !flattened.is_2d_affine() {
            return INFINITE_SCALE;
        }
        let affine = flattened.extract_2d_affine();
        let largest_scale_under_transform_animations = self
            .largest_scales_under_transform_animations
            .get(space.0 as usize)
            .copied()
            .flatten()
            .unwrap_or(0.0);
        FloatSize {
            width: affine.x_scale().max(largest_scale_under_transform_animations),
            height: affine.y_scale().max(largest_scale_under_transform_animations),
        }
    }
}
