/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tiled surfaces share exact edges. Bilinear filtering can read neighboring border texels past a tile's source rect. Explicit
//! image source rects use strict sampling.

use crate::raster_host::FfiCanvasState;
use crate::surfaces::image_textures::ImagePart;
use crate::surfaces::shape_draws::to_gpu_float_rect;
use compositor_renderer::{BlendMode, Draw, Filter, ImageGainMap, Rect, SourceConstraint, Texture, Tiling, Transform};
use libcompositing_rust::display_list::commands::DrawTiledDecodedImageFrame;
use libgfx_rust::{FloatMatrix4x4, FloatRect, IntRect, ScalingMode};
use std::sync::Arc;

const MOST_TILE_COPIES: i64 = 1024;

/// Places close to whole pixels count as whole pixels within floating-point error.
const WHOLE_PIXEL_TOLERANCE: f64 = 1.0 / 1024.0;

#[derive(Clone)]
pub struct ImageDraw {
    pub texture: Texture,
    pub shape: ImageShape,
    pub transform: Transform,
    pub filter: Filter,
    pub antialias: bool,
    pub blend_mode: BlendMode,
}

#[derive(Clone, Copy)]
pub enum ImageShape {
    Rect {
        source: Rect,
        destination: Rect,
        constraint: SourceConstraint,
    },
    Repeated {
        source: Rect,
        tiling: Tiling,
        area: Rect,
    },
}

impl ImageDraw {
    pub fn as_draw(&self) -> Draw<'_> {
        match self.shape {
            ImageShape::Rect {
                source,
                destination,
                constraint,
            } => Draw::DrawImage {
                texture: &self.texture,
                source,
                destination,
                transform: self.transform,
                filter: self.filter,
                constraint,
                antialias: self.antialias,
                clip: None,
                opacity: 1.0,
                blend_mode: self.blend_mode,
            },
            ImageShape::Repeated { source, tiling, area } => Draw::DrawImageRepeated {
                texture: &self.texture,
                source,
                tiling,
                area,
                transform: self.transform,
                filter: self.filter,
                antialias: self.antialias,
                clip: None,
                blend_mode: self.blend_mode,
            },
        }
    }
}

pub fn filter_of(scaling_mode: ScalingMode) -> Filter {
    match scaling_mode {
        ScalingMode::None | ScalingMode::NearestNeighbor => Filter::Nearest,
        ScalingMode::Bilinear => Filter::Bilinear,
        ScalingMode::BilinearMipmap => Filter::BilinearMipmap,
    }
}

pub(super) fn image_parts_bounds(parts: &[ImagePart]) -> Rect {
    parts.iter().fold(Rect::new(0.0, 0.0, 0.0, 0.0), |whole, part| {
        Rect::new(
            0.0,
            0.0,
            whole.width.max((part.rect.right() as f32 / part.scale[0]).round()),
            whole.height.max((part.rect.bottom() as f32 / part.scale[1]).round()),
        )
    })
}

pub(super) struct GainMapPlacement {
    map: Arc<ImageGainMap>,
    size: [f32; 2],
    crop: [f32; 4],
}

impl GainMapPlacement {
    pub fn new(map: Arc<ImageGainMap>, whole: Rect, source: Rect) -> Self {
        let x = |v: f32| (v / whole.width).clamp(0.0, 1.0);
        let y = |v: f32| (v / whole.height).clamp(0.0, 1.0);
        Self {
            map,
            size: [whole.width, whole.height],
            crop: [
                x(source.x),
                y(source.y),
                x(source.x + source.width),
                y(source.y + source.height),
            ],
        }
    }

    pub fn on_texture(&self, texture: Texture, scale: [f32; 2], origin: [f32; 2]) -> Texture {
        let uv_scale = [1.0 / (self.size[0] * scale[0]), 1.0 / (self.size[1] * scale[1])];
        let uv_origin = [origin[0] * uv_scale[0], origin[1] * uv_scale[1]];
        texture.with_gain_map(self.map.clone(), uv_scale, uv_origin, self.crop)
    }
}

/// The draws of the image parts, which sample across their shared edges using the border texels.
pub(super) fn image_part_draws(
    parts: Vec<ImagePart>,
    source: Rect,
    destination: Rect,
    transform: Transform,
    filter: Filter,
    blend_mode: BlendMode,
) -> impl Iterator<Item = ImageDraw> {
    image_part_draws_with_gain(parts, source, destination, transform, filter, blend_mode, None)
}

pub(super) fn image_part_draws_with_gain(
    parts: Vec<ImagePart>,
    source: Rect,
    destination: Rect,
    transform: Transform,
    filter: Filter,
    blend_mode: BlendMode,
    gain: Option<GainMapPlacement>,
) -> impl Iterator<Item = ImageDraw> {
    let [sx, sy] = parts.first().map_or([1.0; 2], |part| part.scale);
    let source = Rect::new(source.x * sx, source.y * sy, source.width * sx, source.height * sy);
    let single_reduced_image = parts.len() == 1 && [sx, sy] != [1.0; 2];
    let scale_x = destination.width / source.width;
    let scale_y = destination.height / source.height;
    let place_x = move |x| destination.x + (x - source.x) * scale_x;
    let place_y = move |y| destination.y + (y - source.y) * scale_y;
    parts.into_iter().filter_map(move |part| {
        let rect = part.rect;
        let left = source.x.max(rect.x as f32);
        let top = source.y.max(rect.y as f32);
        let right = (source.x + source.width).min(rect.right() as f32);
        let bottom = (source.y + source.height).min(rect.bottom() as f32);
        if !(left < right && top < bottom) {
            return None;
        }
        let (x, y) = (place_x(left), place_y(top));
        let (origin_x, origin_y) = (
            rect.x as f32 - part.inset[0] as f32,
            rect.y as f32 - part.inset[1] as f32,
        );
        let in_texture = |x, y, width, height| Rect::new(x - origin_x, y - origin_y, width, height);
        let constraint = if single_reduced_image && source == to_gpu_float_rect(rect) {
            SourceConstraint::Fast
        } else {
            SourceConstraint::Subset(in_texture(source.x, source.y, source.width, source.height))
        };
        let texture = match &gain {
            Some(gain) => gain.on_texture(part.texture, part.scale, [origin_x, origin_y]),
            None => part.texture,
        };
        Some(ImageDraw {
            texture,
            shape: ImageShape::Rect {
                source: in_texture(left, top, right - left, bottom - top),
                destination: Rect::new(x, y, place_x(right) - x, place_y(bottom) - y),
                constraint,
            },
            transform,
            filter,
            antialias: single_reduced_image,
            blend_mode,
        })
    })
}

/// The finite extent of a tiled image, with the clip in the coordinates of the command.
pub(super) fn tile_pattern(command: &DrawTiledDecodedImageFrame) -> FloatRect {
    let tile = command.tile_rect;
    let step = command.tile_step;
    let clip = command.clip_rect.to_float();
    let axis = |first: f32, period: f32, length: f32, count: Option<u32>, from: f32, to: f32| {
        count.map_or((from, to), |count| {
            (
                first.max(from),
                (first + count.saturating_sub(1) as f32 * period + length.min(period)).min(to),
            )
        })
    };
    let (left, right) = axis(
        tile.x,
        step.width,
        tile.width,
        command.tile_count_x.get(),
        clip.x,
        clip.right(),
    );
    let (top, bottom) = axis(
        tile.y,
        step.height,
        tile.height,
        command.tile_count_y.get(),
        clip.y,
        clip.bottom(),
    );
    FloatRect::new(left, top, right - left, bottom - top)
}

/// The draw of `source_rect` of a surface into `target_rect`, with the filter, under the transform, see the module
/// comment.
pub fn surface_draw(
    texture: Texture,
    source_rect: IntRect,
    target_rect: Rect,
    transform: Transform,
    filter: Filter,
) -> ImageDraw {
    ImageDraw {
        texture,
        shape: ImageShape::Rect {
            source: to_gpu_float_rect(source_rect),
            destination: target_rect,
            constraint: if filter == Filter::Nearest {
                SourceConstraint::Strict
            } else {
                SourceConstraint::Fast
            },
        },
        transform,
        filter,
        antialias: false,
        blend_mode: BlendMode::SourceOver,
    }
}

pub fn scale_translate_transform(state: &FfiCanvasState) -> Transform {
    let mut transform = Transform::translation(state.translate_x, state.translate_y);
    transform.elements[0][0] = state.scale_x;
    transform.elements[1][1] = state.scale_y;
    transform
}

pub fn is_outside_clip(state: &FfiCanvasState, rect: FloatRect, clip: IntRect) -> bool {
    let x0 = f64::from(rect.x) * f64::from(state.scale_x) + f64::from(state.translate_x);
    let x1 = f64::from(rect.x + rect.width) * f64::from(state.scale_x) + f64::from(state.translate_x);
    let y0 = f64::from(rect.y) * f64::from(state.scale_y) + f64::from(state.translate_y);
    let y1 = f64::from(rect.y + rect.height) * f64::from(state.scale_y) + f64::from(state.translate_y);
    // One pixel of margin keeps the antialiased edges.
    x0.max(x1) < f64::from(clip.x) - 1.0
        || x0.min(x1) > f64::from(clip.right()) + 1.0
        || y0.max(y1) < f64::from(clip.y) - 1.0
        || y0.min(y1) > f64::from(clip.bottom()) + 1.0
}

/// A rect in pixels of the target, under a matrix that only scales by positive factors and translates.
pub fn map_to_pixels(state: &FfiCanvasState, rect: FloatRect) -> Rect {
    let left = rect.x * state.scale_x + state.translate_x;
    let top = rect.y * state.scale_y + state.translate_y;
    let right = (rect.x + rect.width) * state.scale_x + state.translate_x;
    let bottom = (rect.y + rect.height) * state.scale_y + state.translate_y;
    Rect::new(left, top, right - left, bottom - top)
}

/// The rect in local space covers the clip and a pixel around it. None where it is not in front of the viewer.
pub fn local_area_of_clip(matrix: &FloatMatrix4x4, clip: IntRect) -> Option<Rect> {
    let m = matrix.elements.map(|row| row.map(f64::from));
    let forward = [
        [m[0][0], m[0][1], m[0][3]],
        [m[1][0], m[1][1], m[1][3]],
        [m[3][0], m[3][1], m[3][3]],
    ];
    let cofactor = |row: usize, column: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((column + 1) % 3, (column + 2) % 3);
        forward[r0][c0] * forward[r1][c1] - forward[r0][c1] * forward[r1][c0]
    };
    let determinant: f64 = (0..3).map(|column| forward[0][column] * cofactor(0, column)).sum();
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    let apply = |m: &[[f64; 3]; 3], x: f64, y: f64| m.map(|row| row[0] * x + row[1] * y + row[2]);
    let backward: [[f64; 3]; 3] =
        std::array::from_fn(|row| std::array::from_fn(|column| cofactor(column, row) / determinant));
    let (left, top) = (f64::from(clip.x) - 1.0, f64::from(clip.y) - 1.0);
    let (right, bottom) = (f64::from(clip.right()) + 1.0, f64::from(clip.bottom()) + 1.0);
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        let [x, y, w] = apply(&backward, x, y);
        if w.is_nan() || w <= 0.0 {
            return None;
        }
        bounds = [
            bounds[0].min(x / w),
            bounds[1].min(y / w),
            bounds[2].max(x / w),
            bounds[3].max(y / w),
        ];
    }
    // The map of w is a plane, so the bounds are in front of the viewer where their corners are.
    let in_front = [
        (bounds[0], bounds[1]),
        (bounds[2], bounds[1]),
        (bounds[0], bounds[3]),
        (bounds[2], bounds[3]),
    ]
    .iter()
    .all(|(x, y)| apply(&forward, *x, *y)[2] > 0.0);
    let area = Rect::new(
        bounds[0] as f32,
        bounds[1] as f32,
        (bounds[2] - bounds[0]) as f32,
        (bounds[3] - bounds[1]) as f32,
    );
    let finite = [area.x, area.y, area.width, area.height]
        .iter()
        .all(|value| value.is_finite());
    (in_front && finite).then_some(area)
}

/// The copy of a repeated tile nearest to the target origin keeps texel rounding the same across different clips.
pub fn first_copy_from_origin(tile: Rect, repeat_x: bool, repeat_y: bool) -> Rect {
    let first = |start: f32, step: f32, repeats: bool| {
        let (start, step) = (f64::from(start), f64::from(step));
        if !repeats || step <= 0.0 {
            return start as f32;
        }
        (start - (start / step).floor() * step) as f32
    };
    Rect::new(
        first(tile.x, tile.width, repeat_x),
        first(tile.y, tile.height, repeat_y),
        tile.width,
        tile.height,
    )
}

pub fn first_copy_from_origin_with_step(tile: Rect, step_x: f32, step_y: f32, repeat_x: bool, repeat_y: bool) -> Rect {
    let first = |start: f32, step: f32, repeats: bool| {
        let (start, step) = (f64::from(start), f64::from(step));
        if !repeats || step <= 0.0 || !step.is_finite() {
            return start as f32;
        }
        (start - (start / step).floor() * step) as f32
    };
    Rect::new(
        first(tile.x, step_x, repeat_x),
        first(tile.y, step_y, repeat_y),
        tile.width,
        tile.height,
    )
}

/// Where the copies of a tiled image land on the target, all on whole pixels.
pub struct TileCopies {
    pub scissor: IntRect,
    /// The first copy that lies within the scissor, the distance from one copy to the next, and the size of a copy, in
    /// pixels of the target.
    pub first: (i64, i64),
    pub step: (i64, i64),
    pub size: (i64, i64),
    pub count: (i64, i64),
}

impl TileCopies {
    /// The rect of each copy, in pixels of the target.
    pub fn rects(&self) -> impl Iterator<Item = Rect> + '_ {
        (0..self.count.1).flat_map(move |row| {
            (0..self.count.0).map(move |column| {
                Rect::new(
                    (self.first.0 + column * self.step.0) as f32,
                    (self.first.1 + row * self.step.1) as f32,
                    self.size.0 as f32,
                    self.size.1 as f32,
                )
            })
        })
    }
}

struct TileAxis {
    tile_start: f32,
    tile_length: f32,
    step: f32,
    count: Option<u32>,
    clip_start: i32,
    clip_end: i32,
    scale: f32,
    translate: f32,
}

/// One axis of the copies: the place of the first copy, the step and the length, and the pattern, in pixels.
struct AxisCopies {
    origin: i64,
    step: i64,
    length: i64,
    pattern: (i64, i64),
    single: bool,
}

pub(super) enum TilePlacement {
    Empty,
    Repeated,
    Copies(TileCopies),
}

pub(super) fn tile_copies(
    command: &DrawTiledDecodedImageFrame,
    state: &FfiCanvasState,
    clip: IntRect,
) -> TilePlacement {
    let axis = |vertical: bool| {
        let pick = |x: f32, y: f32| if vertical { y } else { x };
        TileAxis {
            tile_start: pick(command.tile_rect.x, command.tile_rect.y),
            tile_length: pick(command.tile_rect.width, command.tile_rect.height),
            step: pick(command.tile_step.width, command.tile_step.height),
            count: if vertical {
                command.tile_count_y.get()
            } else {
                command.tile_count_x.get()
            },
            clip_start: if vertical {
                command.clip_rect.y
            } else {
                command.clip_rect.x
            },
            clip_end: if vertical {
                command.clip_rect.bottom()
            } else {
                command.clip_rect.right()
            },
            scale: pick(state.scale_x, state.scale_y),
            translate: pick(state.translate_x, state.translate_y),
        }
    };
    let (horizontal, vertical) = (axis(false), axis(true));
    let (Some(x), Some(y)) = (axis_copies(&horizontal), axis_copies(&vertical)) else {
        return TilePlacement::Repeated;
    };
    let pattern = IntRect::new(
        x.pattern.0 as i32,
        y.pattern.0 as i32,
        (x.pattern.1 - x.pattern.0) as i32,
        (y.pattern.1 - y.pattern.0) as i32,
    );
    let scissor = pattern.intersected(clip);
    if scissor.is_empty() {
        return TilePlacement::Empty;
    }
    let range = |axis: &AxisCopies, start: i32, end: i32| {
        if axis.single {
            let inside = axis.origin < i64::from(end) && axis.origin + axis.length > i64::from(start);
            return (axis.origin, i64::from(inside));
        }
        let first = (i64::from(start) - axis.origin - axis.length).div_euclid(axis.step) + 1;
        let last = (i64::from(end) - 1 - axis.origin).div_euclid(axis.step);
        (axis.origin + first * axis.step, (last - first + 1).max(0))
    };
    let (first_x, columns) = range(&x, scissor.x, scissor.right());
    let (first_y, rows) = range(&y, scissor.y, scissor.bottom());
    if columns == 0 || rows == 0 {
        return TilePlacement::Empty;
    }
    if columns.saturating_mul(rows) > MOST_TILE_COPIES {
        return TilePlacement::Repeated;
    }
    TilePlacement::Copies(TileCopies {
        scissor,
        first: (first_x, first_y),
        step: (x.step, y.step),
        size: (x.length, y.length),
        count: (columns, rows),
    })
}

fn axis_copies(axis: &TileAxis) -> Option<AxisCopies> {
    let whole = |value: f64| {
        let rounded = value.round();
        ((value - rounded).abs() <= WHOLE_PIXEL_TOLERANCE && rounded.abs() < 1e9).then_some(rounded as i64)
    };
    let scale = f64::from(axis.scale);
    let origin = whole(scale * f64::from(axis.tile_start) + f64::from(axis.translate))?;
    let step = whole(scale * f64::from(axis.step))?;
    let length = whole(scale * f64::from(axis.tile_length))?;
    // A tile longer than the step is cut.
    if step <= 0 || length <= 0 || length > step {
        return None;
    }
    let clip_start = whole(scale * f64::from(axis.clip_start) + f64::from(axis.translate))?;
    let clip_end = whole(scale * f64::from(axis.clip_end) + f64::from(axis.translate))?;
    // The copies fill the pattern, which is the clip rect of the command on an axis without a count of tiles.
    let single = axis.count == Some(1);
    let pattern = match axis.count {
        Some(count) => (
            origin.max(clip_start),
            (origin + (i64::from(count) - 1) * step + length).min(clip_end),
        ),
        None => (clip_start, clip_end),
    };
    if pattern.1 - pattern.0 > i64::from(i32::MAX / 2) || pattern.0.abs() > i64::from(i32::MAX / 4) {
        return None;
    }
    Some(AxisCopies {
        origin,
        step,
        length,
        pattern: (pattern.0, pattern.1.max(pattern.0)),
        single,
    })
}
