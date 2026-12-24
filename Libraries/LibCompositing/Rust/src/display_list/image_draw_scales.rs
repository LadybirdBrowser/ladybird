/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How large a display list draws its images, which tells how many of an image's own pixels its draws need.

use super::builder::read_command;
use super::commands::*;
use super::storage::DisplayListStorage;
use super::summary::LiveContent;
use crate::visual_context::{IncludeVisualViewportTransform, VisualContextTree, WorldTransforms};
use libgfx_rust::{FloatRect, FloatSize, IntSize, ScalingMode};
use std::collections::HashMap;
use std::sync::Arc;

const INFINITE_SCALE: FloatSize = FloatSize {
    width: f32::INFINITY,
    height: f32::INFINITY,
};

/// How large `list` draws each of its images that `natural_size_of` gives the size of, in the image's own pixels: the
/// most device pixels one of the draws spreads each of these over, along either axis, infinite where a draw needs the
/// image at its full size. Pinch zoom is not in it. `world_transforms` gives the transforms of `tree`, wherever it is scrolled.
pub fn largest_draw_scales_of_images(
    list: &DisplayListStorage,
    tree: &VisualContextTree,
    world_transforms: impl Fn() -> Arc<WorldTransforms>,
    natural_size_of: impl Fn(ImageFrameResourceId) -> Option<IntSize>,
) -> HashMap<u64, f32> {
    let mut scales_of_spaces = None;
    let mut scales: HashMap<u64, f32> = HashMap::new();
    for draw in &list.summary().live_content_records {
        let LiveContent::ImageFrame(id) = draw.content else {
            continue;
        };
        let Some(natural_size) = natural_size_of(id) else {
            continue;
        };
        // An SVG mask, a pattern or another group of records in a record is rastered at a scale of its own.
        let is_nested = draw.draw_offset_in_record != 0;
        let scale_in_space = if is_nested {
            None
        } else {
            let (header, payload) = list.record_at(draw.record.position);
            scale_in_space_of_draw(header.command_type, payload, natural_size)
        };
        let scale = scale_in_space.map_or(f32::INFINITY, |scale| {
            let space = list.run(draw.record.run_index as usize).context.spatial;
            let scale_of_space = scales_of_spaces
                .get_or_insert_with(|| LargestScalesOfSpaces::new(tree, world_transforms()))
                .of(space);
            (scale.width * scale_of_space.width).max(scale.height * scale_of_space.height)
        });
        let largest_scale = scales.entry(id.0).or_insert(0.0);
        *largest_scale = largest_scale.max(scale);
    }
    scales
}

/// How many pixels of the space it is drawn in the draw spreads each of the image's own pixels over along each axis, or
/// none for a draw that shows each of these by itself.
fn scale_in_space_of_draw(
    command_type: DisplayListCommandType,
    payload: &[u8],
    natural_size: IntSize,
) -> Option<FloatSize> {
    let natural_size = FloatSize {
        width: natural_size.width as f32,
        height: natural_size.height as f32,
    };
    let size_of = |rect: FloatRect| FloatSize {
        width: rect.width,
        height: rect.height,
    };
    let (drawn_size, source_size, scaling_mode) = match command_type {
        DisplayListCommandType::DrawScaledDecodedImageFrame => {
            let draw = read_command::<DrawScaledDecodedImageFrame>(payload);
            let source_size = draw.src_rect.get().map_or(natural_size, size_of);
            (size_of(draw.dst_rect), source_size, draw.scaling_mode)
        }
        DisplayListCommandType::DrawRepeatedDecodedImageFrame => {
            let draw = read_command::<DrawRepeatedDecodedImageFrame>(payload);
            (size_of(draw.dst_rect.to_float()), natural_size, draw.scaling_mode)
        }
        DisplayListCommandType::DrawTiledDecodedImageFrame => {
            let draw = read_command::<DrawTiledDecodedImageFrame>(payload);
            (size_of(draw.tile_rect), size_of(draw.src_rect), draw.scaling_mode)
        }
        _ => return None,
    };
    (scaling_mode != ScalingMode::NearestNeighbor).then(|| FloatSize {
        width: drawn_size.width / source_size.width,
        height: drawn_size.height / source_size.height,
    })
}

/// The largest scale along each axis that the transforms of a space and the spaces above it show what the space holds
/// at, raised under the transform animations that the compositor runs to the most their keyframes scale by.
struct LargestScalesOfSpaces {
    world_transforms: Arc<WorldTransforms>,
    largest_scales_under_transform_animations: Vec<Option<f32>>,
}

impl LargestScalesOfSpaces {
    fn new(tree: &VisualContextTree, world_transforms: Arc<WorldTransforms>) -> Self {
        let largest_scales_under_transform_animations =
            super::animated_transform_spaces::largest_scales_under_transform_animations(tree, |node| {
                world_transforms.to_viewport_matrix(node, IncludeVisualViewportTransform::No)
            });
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
