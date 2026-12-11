/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::builder::{
    bounding_rect_computed_from_payload, for_each_command, inline_clips_of, inline_transform_of, read_command,
};
use crate::display_list::commands::{
    ClipMode, ClipNodeIndex, DisplayListCommandHeader, DisplayListCommandRun, DisplayListCommandType,
    DisplayListPaintStyleType, DrawCompositedContext, DrawIsolatedGroup, DrawRepeatedTile, EffectNodeIndex, FillPath,
    FillRect, FillRectWithRoundedCorners, InlineClipKind, LayerColorFilter, OptionalFloatRect, PaintCaret,
    PaintScrollBar, PaintVectorImage, PathPaintKind, ReplayClip, ReplayLayer, SpatialNodeIndex, StrokePath,
};
use crate::display_list::depth_sorted_plan::{
    DepthSortedReplayPlan, DepthSortedReplayStep, build_depth_sorted_replay_plan,
};
use crate::display_list::effect_geometry::{
    EffectGeometry, Extent, compute_effect_geometry, filter_read_reach_in_device_pixels,
    nearest_effects_at_or_above_where,
};
use crate::display_list::nested_records::{holds_nested_records, span_bytes};
use crate::display_list::paint_source::{CompositeStep, CompositeSteps};
use crate::display_list::placement::{CompositeClipPath, enclosing_int_rect_within_extent_limit, is_finite_rect};
use crate::display_list::storage::{ChunkIndexInList, DisplayListStorage, ListSpan};
use crate::host::{
    CanvasAtStart, CompositedContextDraw, PresentedScrollbar, ResolvedFillRect, ResolvedFillRectWithRoundedCorners,
    SurfaceDraw, TileRaster, VectorImagePlacement,
};
use crate::visual_context::queries::TreeCullingScratch;
use crate::visual_context::world_transforms::bounds_of_projected_rect_if_corners_in_front_of_eye;
use crate::visual_context::{
    ClipNodeData, ContextRef, EffectNodeData, EntriesWorkedOutAsRead, RasterRoot, RectMapping, SpatialNodeTransforms,
    VisualContextTree, WorldTransformsWorkedOutAsRead, device_offset_for_index,
    matrix_translates_by_whole_device_pixels, resolve_leaf_to_context_matrices,
};
use libgfx_rust::filter::Filter;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect,
    FloatVector3, IntRect, IntSize, MaskKind, WindingRule, affine_to_matrix,
};
use std::cell::{OnceCell, RefCell};
use std::hash::Hasher;

/// Paints what a raster holds through the painter of the raster, from the canvas that the raster starts with.
pub type PaintRaster<'a, Painter> = &'a mut dyn FnMut(&mut Painter, CanvasAtStart);

/// The raster primitives a replay draws through. Everything a painter is handed is resolved for the frame: it never
/// sees the visual context tree, the scroll offsets or the scrollbars of the frame. The replay asks it nothing of its
/// canvas, see `ReplayCanvas`.
pub trait ReplayPainter {
    fn set_matrix(&mut self, matrix: &FloatMatrix4x4);
    fn push_clip(&mut self, clip: &ReplayClip);
    fn push_clip_path(&mut self, path: &Path, winding_rule: WindingRule);
    fn push_layer(&mut self, layer: &ReplayLayer);
    fn pop(&mut self);
    fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3]);
    fn push_transform(&mut self, transform: &AffineTransform);
    fn push_clip_path_bytes(&mut self, path_bytes: &[u8], winding_rule: WindingRule, mode: ClipMode);
    /// Plays one command as it was recorded. `payload` starts with the command struct, whose spans point into it.
    fn play_command(&mut self, command_type: DisplayListCommandType, payload: &[u8]);
    fn fill_rect(&mut self, fill: &ResolvedFillRect);
    fn fill_rect_with_rounded_corners(&mut self, fill: &ResolvedFillRectWithRoundedCorners);
    fn paint_scrollbar(&mut self, scrollbar: &PresentedScrollbar);
    fn draw_composited_context(&mut self, draw: &CompositedContextDraw);
    /// Plays a command that draws with a raster of `tile`: one that repeats the tile, or one that paints a path with a
    /// pattern. A painter that holds no raster of the tile makes one, of the size of the tile scaled by its raster
    /// scale, and has `paint_tile` paint the tile through a painter of that raster.
    fn play_command_with_tile(
        &mut self,
        command_type: DisplayListCommandType,
        payload: &[u8],
        tile: &TileRaster,
        paint_tile: PaintRaster<'_, Self>,
    );
    /// Draws a vector image from a raster of its records, where the painter keeps such rasters and can show the image
    /// from one. A painter that has to make the raster has `paint_image` paint the records through a painter of that
    /// raster, which it only does where `may_make_raster`: a raster of some records can differ from replaying them.
    /// Answers whether nothing is left to draw of the image: it was drawn from a raster, or none of it shows.
    /// Otherwise the replay paints the records in place.
    fn draw_vector_image_from_raster(
        &mut self,
        placement: &VectorImagePlacement,
        may_make_raster: bool,
        paint_image: PaintRaster<'_, Self>,
    ) -> bool;
    /// Draws pixels of a surface of the compositor under the canvas's matrix and clip.
    fn draw_surface(&mut self, draw: &SurfaceDraw);

    fn execute_run<'t>(
        canvas: &mut ReplayCanvas<'_, Self>,
        _run_index: usize,
        records: &'t [u8],
        context: &RecordsContext<'_, 't>,
    ) {
        replay_records(records, context, canvas);
    }
}

/// What the replay knows of the canvas of the painter at one level of its save stack.
#[derive(Clone, Copy, Debug)]
struct CanvasLevel {
    matrix: FloatMatrix4x4,
    /// The node whose draw matrix the replay set `matrix` as, if it did.
    draw_space: Option<SpatialNodeIndex>,
    /// Pixels of the canvas outside of which the clips leave nothing, or None where nothing bounds them. They can hold
    /// more than the clips leave, never less.
    clip_bounds: Option<FloatRect>,
}

/// A painter, with the matrix of its canvas and bounds of its clip, which the replay works out from the canvas that the
/// paint starts with and from the calls that it makes, so that it culls and sizes what it draws without a question to
/// the painter. Every call that changes the matrix or the clip goes through here. Draws go to `painter`.
pub struct ReplayCanvas<'p, Painter: ReplayPainter + ?Sized> {
    pub painter: &'p mut Painter,
    level: CanvasLevel,
    saved: Vec<CanvasLevel>,
}

impl<'p, Painter: ReplayPainter + ?Sized> ReplayCanvas<'p, Painter> {
    pub fn new(painter: &'p mut Painter, start: CanvasAtStart) -> Self {
        Self::with_levels(painter, start, Vec::new())
    }

    fn with_levels(painter: &'p mut Painter, start: CanvasAtStart, saved: Vec<CanvasLevel>) -> Self {
        Self {
            painter,
            level: CanvasLevel {
                matrix: start.matrix,
                draw_space: None,
                clip_bounds: Some(start.clip_bounds.to_float()),
            },
            saved,
        }
    }

    fn into_levels(mut self) -> Vec<CanvasLevel> {
        self.saved.clear();
        self.saved
    }

    fn matrix(&self) -> FloatMatrix4x4 {
        self.level.matrix
    }

    fn draw_space(&self) -> Option<SpatialNodeIndex> {
        self.level.draw_space
    }

    fn visible_rect(&self) -> IntRect {
        visible_rect_of(self.level.clip_bounds)
    }

    fn hides(&self, matrix: &FloatMatrix4x4, rect: FloatRect) -> bool {
        bounds_hide(self.level.clip_bounds, matrix, rect)
    }

    fn save(&mut self) {
        self.saved.push(self.level);
    }

    fn restore(&mut self) {
        self.level = self.saved.pop().expect("the replay restores only what it saved");
    }

    fn clip_to(&mut self, rect: FloatRect) {
        self.level.clip_bounds = clip_bounds_cut_to(self.level.clip_bounds, &self.level.matrix, rect);
    }

    fn grow_by_reach_of(&mut self, filter: &[u8]) {
        self.level.clip_bounds = clip_bounds_grown_by_reach_of(self.level.clip_bounds, filter, &self.level.matrix);
    }

    /// Sets the matrix, which is the draw matrix of `draw_space` where one is given.
    fn set_matrix(&mut self, matrix: &FloatMatrix4x4, draw_space: Option<SpatialNodeIndex>) {
        self.level.matrix = *matrix;
        self.level.draw_space = draw_space;
        self.painter.set_matrix(matrix);
    }

    fn push_clip(&mut self, clip: &ReplayClip) {
        self.save();
        if clip.mode == ClipMode::Intersect {
            self.clip_to(clip.rect);
        }
        self.painter.push_clip(clip);
    }

    fn push_clip_path(&mut self, path: &Path, winding_rule: WindingRule) {
        self.save();
        if path
            .points()
            .iter()
            .all(|point| point.x.is_finite() && point.y.is_finite())
        {
            let [x, y, width, height] = path.bounding_box();
            self.clip_to(FloatRect::new(x, y, width, height));
        }
        self.painter.push_clip_path(path, winding_rule);
    }

    /// `bounds` hold the path, in the coordinates of the matrix.
    fn push_clip_path_bytes(
        &mut self,
        path_bytes: &[u8],
        winding_rule: WindingRule,
        mode: ClipMode,
        bounds: FloatRect,
    ) {
        self.save();
        if mode == ClipMode::Intersect {
            self.clip_to(bounds);
        }
        self.painter.push_clip_path_bytes(path_bytes, winding_rule, mode);
    }

    pub fn push_layer(&mut self, layer: &ReplayLayer) {
        self.save();
        // SAFETY: The replay hands a painter filter bytes that outlive the call.
        self.grow_by_reach_of(unsafe { ak::slice_from_raw_parts(layer.filter_bytes, layer.filter_bytes_size) });
        self.painter.push_layer(layer);
    }

    pub fn pop(&mut self) {
        self.restore();
        self.painter.pop();
    }

    /// The vertices are in pixels of the canvas, which the matrix leaves as they are until the clip is popped.
    fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3]) {
        self.save();
        self.level.matrix = FloatMatrix4x4::identity();
        self.level.draw_space = None;
        if let Some(first) = vertices.first() {
            let (left, top, right, bottom) = vertices.iter().fold(
                (first.x, first.y, first.x, first.y),
                |(left, top, right, bottom), vertex| {
                    (
                        left.min(vertex.x),
                        top.min(vertex.y),
                        right.max(vertex.x),
                        bottom.max(vertex.y),
                    )
                },
            );
            self.clip_to(FloatRect::new(left, top, right - left, bottom - top));
        }
        self.painter.push_device_space_plane_clip(vertices);
    }

    fn push_transform(&mut self, transform: &AffineTransform) {
        self.save();
        self.level.matrix = self.level.matrix.multiplied(affine_to_matrix(*transform));
        self.level.draw_space = None;
        self.painter.push_transform(transform);
    }
}

pub(crate) struct PlacedVectorImage {
    pub(crate) clip_rect: FloatRect,
    pub(crate) matrix: FloatMatrix4x4,
}

/// Where the matrix only scales by positive factors and translates, the rect is first rounded to whole pixels.
pub(crate) fn placed_vector_image(matrix: &FloatMatrix4x4, placement: &VectorImagePlacement) -> PlacedVectorImage {
    let rect = placement.rect;
    let (recorded_width, recorded_height) = (
        placement.recorded_size.width as f32,
        placement.recorded_size.height as f32,
    );
    let has_size = recorded_width > 0.0 && recorded_height > 0.0;
    let m = &matrix.elements;
    let scales_by_positive_factors_and_translates = m[3][0] == 0.0
        && m[3][1] == 0.0
        && m[3][3] == 1.0
        && m[0][1] == 0.0
        && m[1][0] == 0.0
        && m[0][0] > 0.0
        && m[1][1] > 0.0;
    if scales_by_positive_factors_and_translates && has_size {
        let [left, right] = [rect.x, rect.x + rect.width].map(|x| (x * m[0][0] + m[0][3]).round());
        let [top, bottom] = [rect.y, rect.y + rect.height].map(|y| (y * m[1][1] + m[1][3]).round());
        if right > left && bottom > top {
            let snapped = FloatMatrix4x4 {
                elements: [
                    [(right - left) / recorded_width, 0.0, 0.0, left],
                    [0.0, (bottom - top) / recorded_height, 0.0, top],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            };
            return PlacedVectorImage {
                clip_rect: FloatRect::new(
                    (left - m[0][3]) / m[0][0],
                    (top - m[1][3]) / m[1][1],
                    (right - left) / m[0][0],
                    (bottom - top) / m[1][1],
                ),
                matrix: snapped,
            };
        }
    }
    let (scale_x, scale_y) = if has_size && !rect.is_empty() {
        (rect.width / recorded_width, rect.height / recorded_height)
    } else {
        (1.0, 1.0)
    };
    PlacedVectorImage {
        clip_rect: rect,
        matrix: matrix.multiplied(affine_to_matrix(AffineTransform {
            values: [scale_x, 0.0, 0.0, scale_y, rect.x, rect.y],
        })),
    }
}

pub(crate) fn visible_rect_of(clip_bounds: Option<FloatRect>) -> IntRect {
    clip_bounds.map_or(
        IntRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2),
        enclosing_int_rect_within_extent_limit,
    )
}

/// The clip bounds include the pixel that antialiasing can touch. If a corner lies behind the viewer, the answer is no.
pub(crate) fn bounds_hide(clip_bounds: Option<FloatRect>, matrix: &FloatMatrix4x4, rect: FloatRect) -> bool {
    let Some(clip) = clip_bounds else {
        return false;
    };
    if clip.is_empty() {
        return true;
    }
    let Some(bounds) =
        bounds_of_projected_rect_if_corners_in_front_of_eye(*matrix, rect).filter(|bounds| is_finite_rect(*bounds))
    else {
        return false;
    };
    let clip = clip.inflated(2.0, 2.0);
    !(bounds.x < clip.right() && clip.x < bounds.right() && bounds.y < clip.bottom() && clip.y < bounds.bottom())
}

/// A rect that is not finite, or that the matrix puts partly behind the viewer, does not cut them.
pub(crate) fn clip_bounds_cut_to(
    clip_bounds: Option<FloatRect>,
    matrix: &FloatMatrix4x4,
    rect: FloatRect,
) -> Option<FloatRect> {
    let Some(bounds) =
        bounds_of_projected_rect_if_corners_in_front_of_eye(*matrix, rect).filter(|bounds| is_finite_rect(*bounds))
    else {
        return clip_bounds;
    };
    Some(match clip_bounds {
        Some(clip) => clip.intersected(bounds),
        None => bounds,
    })
}

/// what is drawn into the layer that far outside them can show through the filter
pub(crate) fn clip_bounds_grown_by_reach_of(
    clip_bounds: Option<FloatRect>,
    filter: &[u8],
    matrix: &FloatMatrix4x4,
) -> Option<FloatRect> {
    let Some(clip) = clip_bounds.filter(|clip| !filter.is_empty() && !clip.is_empty()) else {
        return clip_bounds;
    };
    filter_read_reach_in_device_pixels(filter, matrix)
        .map(|reach| clip.inflated(2.0 * reach as f32, 2.0 * reach as f32))
}

/// A scrollbar of the page as the frame presents it, which replaces the geometry its display list recorded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarShownByFrame {
    pub scroll_node_index: SpatialNodeIndex,
    pub vertical: bool,
    pub gutter_rect: FloatRect,
    pub thumb_rect: FloatRect,
    /// How far the scrollbar has grown from its thin geometry into its expanded one.
    pub expansion: f32,
    pub opacity: f32,
}

/// The scrollbar of the frame that a scrollbar command of the display list paints, if the frame shows it.
pub fn scrollbar_shown_by_frame<'a>(
    scrollbars: &'a [ScrollbarShownByFrame],
    command: &PaintScrollBar,
) -> Option<&'a ScrollbarShownByFrame> {
    scrollbars.iter().find(|scrollbar| {
        scrollbar.scroll_node_index == command.scroll_node_index && scrollbar.vertical == command.vertical
    })
}

/// The surface that shows the frame of a context drawn into another, and the part of it the frame is in.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedCompositedContext {
    pub surface: *mut std::ffi::c_void,
    pub content_rect: FloatRect,
    /// The part of `content_rect` the surface holds, which is less than all of it where the frame was too large to
    /// raster whole.
    pub held_content_rect: FloatRect,
}

#[derive(Clone, Copy, Debug)]
pub struct CompositedContextUnavailable;

/// Where a replay finds the frames of the contexts the list draws.
pub trait CompositedContexts {
    /// The frame of the child context as it is drawn into `destination_rect` under `canvas_matrix`, where the clips
    /// leave it `visible_device_rect` of the canvas; none where the context shows nothing there.
    fn resolve(
        &self,
        child_context_id: u64,
        destination_rect: FloatRect,
        canvas_matrix: &FloatMatrix4x4,
        visible_device_rect: IntRect,
    ) -> Result<Option<ResolvedCompositedContext>, CompositedContextUnavailable>;
}

/// The contexts of a replay that draws no other context.
pub struct NoCompositedContexts;

impl CompositedContexts for NoCompositedContexts {
    fn resolve(
        &self,
        _child_context_id: u64,
        _destination_rect: FloatRect,
        _canvas_matrix: &FloatMatrix4x4,
        _visible_device_rect: IntRect,
    ) -> Result<Option<ResolvedCompositedContext>, CompositedContextUnavailable> {
        Ok(None)
    }
}

/// The frame state a replay paints a display list with: where the frame presents the scroll containers and the
/// scrollbars, the time it shows a blinking caret at, and the frames of the contexts it draws.
#[derive(Clone, Copy)]
pub struct ReplayFrame<'a> {
    pub scroll_offsets: &'a [FloatPoint],
    pub scrollbars: &'a [ScrollbarShownByFrame],
    pub time_ns: i64,
    pub composited_contexts: &'a dyn CompositedContexts,
}

impl ReplayFrame<'_> {
    /// A frame that scrolls nothing, presents no scrollbar of its own, and draws no other context.
    pub fn unscrolled(time_ns: i64) -> Self {
        Self {
            scroll_offsets: &[],
            scrollbars: &[],
            time_ns,
            composited_contexts: &NoCompositedContexts,
        }
    }

    fn without_scroll_offsets(&self) -> Self {
        Self {
            scroll_offsets: &[],
            ..*self
        }
    }

    fn without_scroll_offsets_or_scrollbars(&self) -> Self {
        Self {
            scroll_offsets: &[],
            scrollbars: &[],
            ..*self
        }
    }
}

/// What playing a stream of records needs besides the records.
pub struct RecordsContext<'c, 't> {
    /// The tree the records were recorded against.
    pub tree: &'t VisualContextTree,
    pub frame: &'c ReplayFrame<'c>,
    /// The part of each scrollbar to draw, or none for all of it.
    pub scrollbar_part: Option<ScrollbarPart>,
}

const CARET_BLINK_INTERVAL_NS: i64 = 500_000_000;

pub(crate) fn caret_is_visible_at_time(caret: &PaintCaret, time_ns: i64) -> bool {
    if !caret.should_blink {
        return true;
    }
    let elapsed_ns = time_ns.saturating_sub(caret.blink_cycle_start_time_ns).max(0);
    (elapsed_ns / CARET_BLINK_INTERVAL_NS) % 2 == 0
}

/// A scroll offset outside the scroll range moves the thumb past an end of its track, where it is cut short instead.
pub fn thumb_rect_kept_inside_track(mut thumb_rect: IntRect, track_rect: IntRect, vertical: bool) -> IntRect {
    if vertical {
        let top = thumb_rect.y.max(track_rect.y);
        let bottom = thumb_rect.bottom().min(track_rect.bottom());
        thumb_rect.y = top;
        thumb_rect.height = 0.max(bottom - top);
    } else {
        let left = thumb_rect.x.max(track_rect.x);
        let right = thumb_rect.right().min(track_rect.right());
        thumb_rect.x = left;
        thumb_rect.width = 0.max(right - left);
    }
    thumb_rect
}

/// A part of a scrollbar. The layer of a scrollbar shows each from a surface of its own, so that a thumb that moves
/// along its track is painted into neither again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollbarPart {
    Gutter,
    Thumb,
}

/// The scrollbar a command paints, as the frame presents it: at the geometry the frame shows it with, or where the
/// frame does not show it, at the geometry recorded, with its thumb where `scroll_offsets` put it.
pub(crate) fn scrollbar_presented_by_frame(
    scrollbars: &[ScrollbarShownByFrame],
    scroll_offsets: &[FloatPoint],
    command: &PaintScrollBar,
) -> PresentedScrollbar {
    if let Some(scrollbar) = scrollbar_shown_by_frame(scrollbars, command) {
        let track_alpha_faded_in_by_expansion = (f32::from(command.track_color.alpha()) * scrollbar.expansion).round();
        return PresentedScrollbar {
            gutter_rect: scrollbar.gutter_rect,
            thumb_rect: scrollbar.thumb_rect,
            thumb_color: command.thumb_color,
            thumb_outline_color: command.thumb_outline_color,
            track_color: command.track_color.with_alpha(track_alpha_faded_in_by_expansion as u8),
            opacity: scrollbar.opacity,
        };
    }
    let scroll_offset_in_device_pixels = device_offset_for_index(scroll_offsets, command.scroll_node_index);
    let mut thumb_rect = command.thumb_rect;
    if command.vertical {
        let thumb_shift = (-f64::from(scroll_offset_in_device_pixels.y) * command.scroll_size) as i32;
        thumb_rect.y = thumb_rect.y.saturating_add(thumb_shift);
    } else {
        let thumb_shift = (-f64::from(scroll_offset_in_device_pixels.x) * command.scroll_size) as i32;
        thumb_rect.x = thumb_rect.x.saturating_add(thumb_shift);
    }
    PresentedScrollbar {
        gutter_rect: command.gutter_rect.to_float(),
        thumb_rect: thumb_rect_kept_inside_track(thumb_rect, command.track_rect, command.vertical).to_float(),
        thumb_color: command.thumb_color,
        thumb_outline_color: command.thumb_outline_color,
        track_color: command.track_color,
        opacity: 1.0,
    }
}

/// The scrollbar with nothing to paint but `part`.
fn only_part_of_scrollbar(mut scrollbar: PresentedScrollbar, part: ScrollbarPart) -> PresentedScrollbar {
    match part {
        ScrollbarPart::Gutter => scrollbar.thumb_rect = FloatRect::default(),
        ScrollbarPart::Thumb => scrollbar.track_color = scrollbar.track_color.with_alpha(0),
    }
    scrollbar
}

fn tile_raster_cache_key(tile_records: &[u8], tile_size: IntSize, raster_scale: i32) -> u64 {
    let mut hasher = crate::fast_hash::fast_hasher();
    hasher.write(tile_records);
    hasher.write_i32(tile_size.width);
    hasher.write_i32(tile_size.height);
    hasher.write_i32(raster_scale);
    hasher.finish()
}

/// The largest raster scale of content that is rastered once and shown scaled: that of frames that zoom the page most.
const LARGEST_RASTER_SCALE: i32 = 8;

/// The power of two, from 1 to `LARGEST_RASTER_SCALE`, at which a raster of content recorded at `recorded_size` and
/// drawn at `shown_width` x `shown_height` under `canvas_matrix` has a pixel for each pixel of the canvas. Content that
/// the canvas rotates, skews, mirrors or projects is rastered at 1.
fn raster_scale_to_show(
    canvas_matrix: &FloatMatrix4x4,
    shown_width: f32,
    shown_height: f32,
    recorded_size: IntSize,
) -> i32 {
    let m = &canvas_matrix.elements;
    if !canvas_matrix.is_2d_affine()
        || m[0][1] != 0.0
        || m[1][0] != 0.0
        || !(m[0][0] > 0.0 && m[1][1] > 0.0)
        || recorded_size.is_empty()
    {
        return 1;
    }
    let device_width = m[0][0] * shown_width;
    let device_height = m[1][1] * shown_height;
    // NB: The recorded size is rounded to whole pixels, so a raster one pixel smaller than the canvas shows it is not
    //     magnified.
    let raster_covers = |scale: i32| {
        (recorded_size.width as f32 + 1.0) * scale as f32 >= device_width
            && (recorded_size.height as f32 + 1.0) * scale as f32 >= device_height
    };
    let mut scale = 1;
    while scale < LARGEST_RASTER_SCALE && !raster_covers(scale) {
        scale *= 2;
    }
    scale
}

/// The raster scale of a repeated tile, which is rastered whole: that which shows it sharp, lowered until the raster
/// fits in one surface of at most 16 MiB.
fn raster_scale_of_repeated_tile(
    canvas_matrix: &FloatMatrix4x4,
    shown_width: f32,
    shown_height: f32,
    tile_size: IntSize,
) -> i32 {
    const LARGEST_DIMENSION: i64 = 16384;
    const LARGEST_BYTE_SIZE: i64 = 16 * 1024 * 1024;
    let fits = |scale: i32| {
        let width = i64::from(tile_size.width) * i64::from(scale);
        let height = i64::from(tile_size.height) * i64::from(scale);
        width <= LARGEST_DIMENSION && height <= LARGEST_DIMENSION && width * height * 4 <= LARGEST_BYTE_SIZE
    };
    let mut scale = raster_scale_to_show(canvas_matrix, shown_width, shown_height, tile_size);
    while scale > 1 && !fits(scale) {
        scale /= 2;
    }
    scale
}

/// The tile region includes the pixels that a filter reads past it. The whole raster is needed without an affine map back to it.
fn shown_part_of_repeated_tile(
    canvas_matrix: &FloatMatrix4x4,
    visible_rect: IntRect,
    command: &DrawRepeatedTile,
    raster_scale: i32,
) -> IntRect {
    const MARGIN: f64 = 2.0;
    let scale = raster_scale.max(1);
    let raster = IntSize {
        width: command.tile_size.width.saturating_mul(scale),
        height: command.tile_size.height.saturating_mul(scale),
    };
    let whole = IntRect::new(0, 0, raster.width, raster.height);
    let Some(to_local) = canvas_matrix
        .is_2d_affine()
        .then(|| canvas_matrix.extract_2d_affine().inverse())
        .flatten()
    else {
        return whole;
    };
    let local = to_local.map_rect(visible_rect.to_float());
    // On each axis: the first raster pixel and the pixel count, where a count of the whole raster shows all of it.
    let axis = |start: f32, length: f32, copy_start: f32, copy_length: f32, step: f32, repeats: bool, pixels: i32| {
        let [start, length, copy_start, copy_length, step] =
            [start, length, copy_start, copy_length, step].map(f64::from);
        let all = (0, pixels);
        if ![start, length, copy_start, copy_length, step]
            .iter()
            .all(|value| value.is_finite())
            || copy_length <= 0.0
            || (repeats && (step < copy_length || length >= step))
        {
            return all;
        }
        let pixels_per_unit = f64::from(pixels) / copy_length;
        // Where the visible range starts and ends in the copy that it starts in, which starts at 0. Where it reaches into
        // the next copy, its pixels go on past the raster, as the raster starts again there.
        let first = if repeats {
            (start - copy_start).rem_euclid(step)
        } else {
            start - copy_start
        };
        let last = first + length;
        let (from, to, wraps) = if repeats && last > step {
            let end = (last - step).min(copy_length) * pixels_per_unit;
            if first < copy_length {
                (first * pixels_per_unit, f64::from(pixels) + end, true)
            } else {
                (0.0, end, false)
            }
        } else if first < copy_length && last > 0.0 {
            (
                first.max(0.0) * pixels_per_unit,
                last.min(copy_length) * pixels_per_unit,
                false,
            )
        } else {
            return (0, 0);
        };
        let (from, to) = ((from - MARGIN).floor(), (to + MARGIN).ceil());
        if !wraps {
            let (from, to) = (from.max(0.0), to.min(f64::from(pixels)));
            return if to > from {
                (from as i32, (to - from) as i32)
            } else {
                (0, 0)
            };
        }
        let count = (to - from).min(f64::from(pixels));
        (from.rem_euclid(f64::from(pixels)) as i32, count as i32)
    };
    let destination = command.dst_rect;
    let (x, width) = axis(
        local.x,
        local.width,
        destination.x,
        destination.width,
        command.tile_step.width,
        command.repeat.x,
        raster.width,
    );
    let (y, height) = axis(
        local.y,
        local.height,
        destination.y,
        destination.height,
        command.tile_step.height,
        command.repeat.y,
        raster.height,
    );
    IntRect::new(x, y, width, height)
}

/// A clip to a rect whose edges cover in part the pixels that they cross.
fn anti_aliased_clip_to(rect: FloatRect) -> ReplayClip {
    ReplayClip {
        rect,
        corner_radii: CornerRadii::default(),
        mode: ClipMode::Intersect,
        anti_aliased: true,
    }
}

/// A clip to a rect whose edges follow whole pixels.
fn aliased_clip_to(rect: FloatRect) -> ReplayClip {
    ReplayClip {
        rect,
        corner_radii: CornerRadii::default(),
        mode: ClipMode::Intersect,
        anti_aliased: false,
    }
}

/// Replays the records of a vector image where the image is: clipped to its rect, under a matrix that maps its
/// recorded size into the rect.
///
/// Where the matrix of the canvas only scales by positive factors and translates, the rect is first rounded to whole
/// pixels, and a matrix that maps into the rounded rect replaces that of the canvas. Edges of the content that follow
/// the axes then land on the pixel grid, as rects of whole pixels drawn outside of an image do, where rounding along a
/// chain of transforms would leave slivers of antialiasing.
fn replay_vector_image_in_place<'t, Painter: ReplayPainter + ?Sized>(
    placement: &VectorImagePlacement,
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let rect = placement.rect;
    let canvas_matrix = canvas.matrix();
    let m = &canvas_matrix.elements;
    let has_no_perspective = m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0;

    if placement.apply_force_dark {
        // NB: Without bounds the layer would span the whole clip. A pixel of margin holds the rounded rect.
        let bounds_with_a_pixel_of_margin =
            has_no_perspective
                .then(|| canvas_matrix.extract_2d_affine())
                .and_then(|canvas_to_pixels| {
                    let rect_in_pixels = canvas_to_pixels.map_rect(rect).inflated(2.0, 2.0);
                    Some(canvas_to_pixels.inverse()?.map_rect(rect_in_pixels))
                });
        canvas.push_layer(&ReplayLayer {
            color_filter: LayerColorFilter::ForceDarkImage,
            ..plain_layer_of_bounds(bounds_with_a_pixel_of_margin)
        });
    }

    let placed = placed_vector_image(&canvas_matrix, placement);
    // The clip saves the matrix of the canvas, which popping it restores.
    canvas.push_clip(&aliased_clip_to(placed.clip_rect));
    canvas.set_matrix(&placed.matrix, None);
    replay_records(records, context, canvas);
    canvas.pop();
    if placement.apply_force_dark {
        canvas.pop();
    }
}

/// Plays a command that draws with a raster of `tile`, whose records are replayed where the painter has to make the
/// raster.
fn play_command_with_tile<'t, Painter: ReplayPainter + ?Sized>(
    header: &DisplayListCommandHeader,
    payload: &'t [u8],
    tile: &TileRaster,
    tile_records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let tile_frame = context.frame.without_scroll_offsets();
    let tile_context = RecordsContext {
        tree: context.tree,
        frame: &tile_frame,
        scrollbar_part: context.scrollbar_part,
    };
    canvas
        .painter
        .play_command_with_tile(header.command_type, payload, tile, &mut |tile_painter, start| {
            replay_records(tile_records, &tile_context, &mut ReplayCanvas::new(tile_painter, start));
        });
}

/// Plays a command that fills or strokes a path, with a raster of the tile of its pattern where it paints with one.
fn play_path_command<'t, Painter: ReplayPainter + ?Sized>(
    paint_kind: PathPaintKind,
    paint_style: &crate::display_list::commands::DisplayListPaintStyle,
    header: &DisplayListCommandHeader,
    payload: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let Some(tile) = pattern_tile_raster(paint_kind, paint_style) else {
        canvas.painter.play_command(header.command_type, payload);
        return;
    };
    let tile_records = span_bytes(payload, paint_style.pattern_tile);
    play_command_with_tile(header, payload, &tile, tile_records, context, canvas);
}

pub(crate) fn resolved_fill_rect(tree: &VisualContextTree, payload: &[u8]) -> ResolvedFillRect {
    let command = read_command::<FillRect>(payload);
    ResolvedFillRect {
        rect: command.rect,
        color: resolved_fill_color(tree, command.color, command.background_color_animation_effect),
        compositing_and_blending_operator: command.compositing_and_blending_operator,
    }
}

pub(crate) fn resolved_fill_rect_with_rounded_corners(
    tree: &VisualContextTree,
    payload: &[u8],
) -> ResolvedFillRectWithRoundedCorners {
    let command = read_command::<FillRectWithRoundedCorners>(payload);
    ResolvedFillRectWithRoundedCorners {
        rect: command.rect,
        color: resolved_fill_color(tree, command.color, command.background_color_animation_effect),
        corner_radii: command.corner_radii,
    }
}

fn resolved_fill_color(
    tree: &VisualContextTree,
    color: Color,
    background_color_animation_effect: EffectNodeIndex,
) -> Color {
    if background_color_animation_effect == EffectNodeIndex::NONE {
        return color;
    }
    tree.sampled_background_color(background_color_animation_effect)
        .unwrap_or(color)
}

pub(crate) fn presented_scrollbar(
    frame: &ReplayFrame<'_>,
    payload: &[u8],
    part: Option<ScrollbarPart>,
) -> PresentedScrollbar {
    let command = read_command::<PaintScrollBar>(payload);
    let scrollbar = scrollbar_presented_by_frame(frame.scrollbars, frame.scroll_offsets, &command);
    match part {
        Some(part) => only_part_of_scrollbar(scrollbar, part),
        None => scrollbar,
    }
}

pub(crate) fn composited_context_draw(
    tree: &VisualContextTree,
    payload: &[u8],
    resolve: impl FnOnce(u64, FloatRect) -> Result<Option<ResolvedCompositedContext>, CompositedContextUnavailable>,
) -> Result<Option<CompositedContextDraw>, CompositedContextUnavailable> {
    let command = read_command::<DrawCompositedContext>(payload);
    let mut dst_rect = command.dst_rect;
    // Where it does not snap, the fractional origin keeps the raster phase of surrounding content.
    let snaps_to_device_pixels =
        command.snap_origin_if_untransformed && tree.translations_snap_to_device_pixels(command.spatial_node_index);
    if snaps_to_device_pixels {
        dst_rect.x = dst_rect.x.round();
        dst_rect.y = dst_rect.y.round();
        dst_rect.width = dst_rect.width.round();
        dst_rect.height = dst_rect.height.round();
    }
    let Some(resolved_context) = resolve(command.child_context_id.0, dst_rect)? else {
        return Ok(None);
    };
    let (content_rect, held_rect) = (resolved_context.content_rect, resolved_context.held_content_rect);
    if content_rect.is_empty() || held_rect.is_empty() {
        return Ok(None);
    }
    if resolved_context.surface.is_null() {
        return Err(CompositedContextUnavailable);
    }
    // Only the part of the destination that shows the held part of the frame is drawn.
    let horizontal_scale = dst_rect.width / content_rect.width;
    let vertical_scale = dst_rect.height / content_rect.height;
    let held_dst_rect = FloatRect::new(
        dst_rect.x + (held_rect.x - content_rect.x) * horizontal_scale,
        dst_rect.y + (held_rect.y - content_rect.y) * vertical_scale,
        held_rect.width * horizontal_scale,
        held_rect.height * vertical_scale,
    );
    Ok(Some(CompositedContextDraw {
        surface: resolved_context.surface,
        src_rect: held_rect,
        dst_rect: held_dst_rect,
        scaling_mode: command.scaling_mode,
    }))
}

pub(crate) fn repeated_tile_raster<'t>(
    payload: &'t [u8],
    matrix: &FloatMatrix4x4,
    visible_rect: IntRect,
) -> Option<(TileRaster, &'t [u8])> {
    let command = read_command::<DrawRepeatedTile>(payload);
    if command.tile_size.is_empty() || command.dst_rect.is_empty() || command.tile_step.is_empty() {
        return None;
    }
    let tile_records = span_bytes(payload, command.tile);
    let raster_scale = raster_scale_of_repeated_tile(
        matrix,
        command.dst_rect.width,
        command.dst_rect.height,
        command.tile_size,
    );
    let tile = TileRaster {
        key: tile_raster_cache_key(tile_records, command.tile_size, raster_scale),
        size: command.tile_size,
        raster_scale,
        cacheable: true,
        shown: shown_part_of_repeated_tile(matrix, visible_rect, &command, raster_scale),
    };
    Some((tile, tile_records))
}

/// The raster of the tile of the pattern that a path is filled or stroked with, where the paint is a pattern.
pub(crate) fn pattern_tile_raster(
    paint_kind: PathPaintKind,
    paint_style: &crate::display_list::commands::DisplayListPaintStyle,
) -> Option<TileRaster> {
    if paint_kind != PathPaintKind::PaintStyle || paint_style.paint_style_type != DisplayListPaintStyleType::Pattern {
        return None;
    }
    let tile_rect = paint_style.pattern_tile_rect;
    let content_scale = paint_style.pattern_content_scale;
    let tile_size = IntSize {
        width: (tile_rect.width * content_scale.width).ceil() as i32,
        height: (tile_rect.height * content_scale.height).ceil() as i32,
    };
    if tile_size.is_empty() {
        return None;
    }
    // NB: The paint style maps the pattern's raster by its tile size.
    Some(TileRaster {
        key: 0,
        size: tile_size,
        raster_scale: 1,
        cacheable: false,
        shown: IntRect::new(0, 0, tile_size.width, tile_size.height),
    })
}

pub(crate) fn vector_image_placement(command: &PaintVectorImage, matrix: &FloatMatrix4x4) -> VectorImagePlacement {
    VectorImagePlacement {
        vector_image_id: command.vector_image_id.0,
        rect: command.rect,
        recorded_size: command.recorded_size,
        raster_scale: raster_scale_to_show(matrix, command.rect.width, command.rect.height, command.recorded_size),
        apply_force_dark: command.apply_force_dark,
    }
}

fn play_record_resolving_frame_state<'t, Painter: ReplayPainter + ?Sized>(
    header: &DisplayListCommandHeader,
    payload: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let tree = context.tree;
    match header.command_type {
        DisplayListCommandType::FillRect => canvas.painter.fill_rect(&resolved_fill_rect(tree, payload)),
        DisplayListCommandType::FillRectWithRoundedCorners => canvas
            .painter
            .fill_rect_with_rounded_corners(&resolved_fill_rect_with_rounded_corners(tree, payload)),
        DisplayListCommandType::PaintCaret => {
            let command = read_command::<PaintCaret>(payload);
            if caret_is_visible_at_time(&command, context.frame.time_ns) {
                canvas.painter.play_command(header.command_type, payload);
            }
        }
        DisplayListCommandType::PaintScrollBar => {
            canvas
                .painter
                .paint_scrollbar(&presented_scrollbar(context.frame, payload, context.scrollbar_part));
        }
        DisplayListCommandType::DrawCompositedContext => {
            let (matrix, visible_rect) = (canvas.matrix(), canvas.visible_rect());
            let resolve = |child_context_id, destination_rect| {
                context
                    .frame
                    .composited_contexts
                    .resolve(child_context_id, destination_rect, &matrix, visible_rect)
            };
            if let Ok(Some(draw)) = composited_context_draw(tree, payload, resolve) {
                canvas.painter.draw_composited_context(&draw);
            }
        }
        DisplayListCommandType::DrawIsolatedGroup => {
            let command = read_command::<DrawIsolatedGroup>(payload);
            let filter = span_bytes(payload, command.filter);
            canvas.push_clip(&anti_aliased_clip_to(command.clip_rect));
            let is_masked = command.mask.size != 0;
            canvas.push_layer(&ReplayLayer {
                opacity: command.opacity,
                blend_mode: command.compositing_and_blending_operator,
                filter_bytes: filter.as_ptr(),
                filter_bytes_size: filter.len(),
                is_masked,
                ..plain_layer_of_bounds(None)
            });
            replay_records(span_bytes(payload, command.content), context, canvas);
            if is_masked {
                canvas.push_layer(&layer_masking_the_layer_around_it(command.mask_kind));
                replay_records(span_bytes(payload, command.mask), context, canvas);
                canvas.pop();
            }
            canvas.pop();
            canvas.pop();
        }
        DisplayListCommandType::DrawRepeatedTile => {
            let Some((tile, tile_records)) = repeated_tile_raster(payload, &canvas.matrix(), canvas.visible_rect())
            else {
                return;
            };
            play_command_with_tile(header, payload, &tile, tile_records, context, canvas);
        }
        DisplayListCommandType::FillPath => {
            let command = read_command::<FillPath>(payload);
            play_path_command(
                command.paint_kind,
                &command.paint_style,
                header,
                payload,
                context,
                canvas,
            );
        }
        DisplayListCommandType::StrokePath => {
            let command = read_command::<StrokePath>(payload);
            play_path_command(
                command.paint_kind,
                &command.paint_style,
                header,
                payload,
                context,
                canvas,
            );
        }
        DisplayListCommandType::PaintVectorImage => {
            let command = read_command::<PaintVectorImage>(payload);
            let placement = vector_image_placement(&command, &canvas.matrix());
            let records = span_bytes(payload, command.records);
            let vector_image_frame = context.frame.without_scroll_offsets_or_scrollbars();
            let vector_image_context = RecordsContext {
                tree: context.tree,
                frame: &vector_image_frame,
                scrollbar_part: context.scrollbar_part,
            };
            let nothing_is_left_to_draw = canvas.painter.draw_vector_image_from_raster(
                &placement,
                !command.requires_direct_replay,
                &mut |painter_of_raster, start| {
                    replay_records(
                        records,
                        &vector_image_context,
                        &mut ReplayCanvas::new(painter_of_raster, start),
                    );
                },
            );
            if !nothing_is_left_to_draw {
                replay_vector_image_in_place(&placement, records, &vector_image_context, canvas);
            }
        }
        _ => canvas.painter.play_command(header.command_type, payload),
    }
}

/// Plays the drawing commands of a run or nested stream inside their inline clips and transforms.
pub fn replay_records<'t, Painter: ReplayPainter + ?Sized>(
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    for_each_command(records, |header, _, payload| {
        // NB: A mask composites the content it declares where the mask is, whatever the declaration is recorded under.
        if header.command_type.is_compositor_metadata()
            || header.command_type == DisplayListCommandType::DeclareMaskContent
        {
            return;
        }
        if holds_nested_records(header.command_type, payload) {
            let bounding_rect = bounding_rect_computed_from_payload(header, payload).unwrap_or_default();
            if bounding_rect.is_empty() || canvas.hides(&canvas.matrix(), bounding_rect.to_float()) {
                return;
            }
        }
        for clip in inline_clips_of(header, payload) {
            match clip.kind {
                InlineClipKind::Path => {
                    canvas.push_clip_path_bytes(
                        span_bytes(payload, clip.path_data),
                        clip.path_winding_rule,
                        clip.mode,
                        clip.clip_rect_or_path_device_bounds,
                    );
                }
                InlineClipKind::Rect | InlineClipKind::RoundedRect => canvas.push_clip(&ReplayClip {
                    rect: clip.clip_rect_or_path_device_bounds,
                    corner_radii: clip.corner_radii,
                    mode: clip.mode,
                    anti_aliased: true,
                }),
            }
        }
        let inline_transform = inline_transform_of(header, payload);
        if let Some(transform) = &inline_transform {
            canvas.push_transform(transform);
        }
        play_record_resolving_frame_state(header, payload, context, canvas);
        if inline_transform.is_some() {
            canvas.pop();
        }
        for _ in 0..header.inline_clip_count {
            canvas.pop();
        }
    });
}

// Recorded bounds are whole device pixels around geometry that antialiasing and glyph rounding
// can push past them by up to this much, and a layer's bounds clip what is drawn into it.
const LAYER_CONTENT_MARGIN_IN_DEVICE_PIXELS: f32 = 2.0;

// Spaces are entered with one absolute set_matrix, so only clips and effects go on the canvas stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CanvasStackEntry {
    Clip(ClipNodeIndex),
    Effect(EffectNodeIndex),
}

// Steady-state replays reuse the previous frame's capacity. A replay takes the storage out of the slot, so that
// re-entrant nested replays cannot clobber the outer driver's buffers.
#[derive(Default)]
pub(crate) struct ReplayScratchStorage {
    world: EntriesWorkedOutAsRead,
    culling: TreeCullingScratch,
    canvas_levels: Vec<CanvasLevel>,
    canvas_stack: Vec<CanvasStackEntry>,
    target_canvas_stack: Vec<CanvasStackEntry>,
    effect_geometry_by_effect_index: Vec<EffectGeometry>,
}

thread_local! {
    static WARM_REPLAY_SCRATCH_STORAGE: RefCell<Option<ReplayScratchStorage>> = const { RefCell::new(None) };
}

pub(crate) fn take_replay_scratch_storage() -> ReplayScratchStorage {
    WARM_REPLAY_SCRATCH_STORAGE.with(|slot| slot.borrow_mut().take().unwrap_or_default())
}

pub(crate) fn return_replay_scratch_storage(mut storage: ReplayScratchStorage) {
    storage.culling.clear();
    storage.canvas_stack.clear();
    storage.target_canvas_stack.clear();
    storage.effect_geometry_by_effect_index.clear();
    WARM_REPLAY_SCRATCH_STORAGE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let slot_has_larger_table = slot.as_ref().is_some_and(|cached| {
            cached.world.capacity_in_spatial_nodes() >= storage.world.capacity_in_spatial_nodes()
        });
        if !slot_has_larger_table {
            *slot = Some(storage);
        }
    });
}

/// Which records a replay plays, and what it leaves to the compositor.
#[derive(Clone, Copy, Default)]
pub struct ReplaySelection<'a> {
    /// The records to replay, in paint order, or none for the whole list.
    pub record_spans: Option<&'a [ListSpan]>,
    pub skip_root_isolation_layer: bool,
    pub allows_lcd_text: bool,
    pub gain_map_headroom: Option<f32>,
    /// Per clip node, whether the compositor applies it as it composites what the replay draws.
    pub clips_left_to_composite: Option<&'a [bool]>,
    /// The effect that the compositor composites the replayed records inside. The replay leaves it out, with the
    /// effects around it and the clips it is entered within, which the compositor applies as it composites.
    pub composited_effect: Option<EffectNodeIndex>,
    /// Where the frame is, in the coordinates of the list before the target's own transform, where the target is the
    /// surface of an effect the compositor precomposites: a blur of a backdrop composited into it mirrors at the edge
    /// of the frame there, as one composited into the frame's surface does at the edge of that surface.
    pub frame_edge_backdrop_blurs_mirror_at: Option<FloatRect>,
    /// The node whose subtree the replay draws in its own coordinates, for rasters of a space whose anchor the
    /// compositor animates.
    pub raster_root: Option<RasterRoot>,
    /// Whether the records are of one plane of a 3D rendering context, whose rasters the frame sorts by depth.
    pub records_are_of_one_plane: bool,
    /// Whether nothing applies the effects and clips the replay leaves to the compositor, so that they cull nothing.
    pub composites_nothing_left_out: bool,
    /// The part of each scrollbar the replay draws, or none for all of it.
    pub scrollbar_part: Option<ScrollbarPart>,
    /// The effect geometry of the list for the replays of one frame that share the scroll offsets and the raster root
    /// of this one, which the first of them to need it works out for them all.
    pub effect_geometry_shared_among_replays: Option<&'a EffectGeometrySharedAmongReplays>,
}

/// The effect geometry of a list as the replay that first needed it worked it out. The geometry of an effect is in
/// the effect's own space, so the matrix of the canvas a replay starts with, which is all that sets the replays that
/// share it apart, does not change it but for rounding.
#[derive(Default)]
pub struct EffectGeometrySharedAmongReplays {
    effect_geometry_by_effect_index: OnceCell<Vec<EffectGeometry>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SwitchResult {
    Switched,
    CulledByEffect,
}

pub(crate) struct ReplayGeometry<'a> {
    pub(crate) tree: &'a VisualContextTree,
    pub(crate) display_list: &'a DisplayListStorage,
    pub(crate) frame: &'a ReplayFrame<'a>,
    root_group_color: Color,
    pub(crate) selection: ReplaySelection<'a>,
    pub(crate) world: WorldTransformsWorkedOutAsRead<'a>,
    pub(crate) culling: TreeCullingScratch,
    tree_sorts_planes_by_depth: bool,
    pub(crate) replay_base_matrix: FloatMatrix4x4,
    effect_geometry_by_effect_index: Vec<EffectGeometry>,
    effect_geometry_is_computed: bool,
    effects_left_to_composite_around_composited_effect: Vec<bool>,
    clips_left_to_composite_around_composited_effect: Vec<bool>,
    content_reads_layer_by_effect_index: Option<Vec<bool>>,
    first_backdrop_drawn_by_masks_by_reading_mask: std::cell::OnceCell<Vec<EffectNodeIndex>>,
}

/// One step of a replay: the records of a run between two offsets of its chunk, or the push or the pop of the clip of
/// a part of a plane that the depth sort split, whose vertices are in `ReplaySteps::vertices`.
#[derive(Clone, Copy)]
pub(crate) enum ReplayStep {
    Records {
        run_index: usize,
        chunk_index: ChunkIndexInList,
        run: DisplayListCommandRun,
        begin_offset: u32,
        end_offset: u32,
    },
    PushPlaneClip {
        vertex_offset: u32,
        vertex_count: u32,
    },
    PopPlaneClip,
}

#[derive(Default)]
pub(crate) struct ReplaySteps {
    pub(crate) steps: Vec<ReplayStep>,
    pub(crate) vertices: Vec<FloatVector3>,
}

struct ReplayDriver<'a, Painter: ReplayPainter + ?Sized> {
    geometry: ReplayGeometry<'a>,
    canvas: ReplayCanvas<'a, Painter>,
    canvas_stack: Vec<CanvasStackEntry>,
    target_canvas_stack: Vec<CanvasStackEntry>,
    clip_and_effect_of_canvas_stack: Option<(ClipNodeIndex, EffectNodeIndex)>,
}

fn effects_and_clips_left_to_composite_around(
    tree: &VisualContextTree,
    composited_effect: Option<EffectNodeIndex>,
) -> (Vec<bool>, Vec<bool>) {
    let Some(composited_effect) = composited_effect else {
        return (Vec::new(), Vec::new());
    };
    (
        tree.effects_at_and_above(composited_effect),
        tree.clips_at_and_above(tree.effect_output_clip(composited_effect)),
    )
}

fn clip_is_left_to_composite(
    clips_left_to_composite: Option<&[bool]>,
    clips_left_to_composite_around_composited_effect: &[bool],
    clip: ClipNodeIndex,
) -> bool {
    let is_marked = |clips: &[bool]| clips.get(clip.0 as usize).copied().unwrap_or(false);
    clips_left_to_composite.is_some_and(is_marked) || is_marked(clips_left_to_composite_around_composited_effect)
}

fn replay_clip_of(clip: &crate::visual_context::ClipData) -> ReplayClip {
    ReplayClip {
        rect: clip.rect,
        corner_radii: clip.corner_radii,
        mode: clip.mode,
        anti_aliased: true,
    }
}

// An effect keeps its filters for as long as the tree keeps its structure.
pub fn layer_filter_cache_key(tree: &VisualContextTree, effect: EffectNodeIndex) -> u64 {
    let mut hasher = crate::fast_hash::fast_hasher();
    hasher.write_u64(tree.structural_epoch);
    hasher.write_u32(effect.0);
    hasher.finish()
}

fn replay_layer_of(
    effects: &crate::visual_context::EffectsData,
    filter_cache_key: u64,
    content_bounds: Option<FloatRect>,
) -> ReplayLayer {
    let (filter_bytes, filter_bytes_size) = match &effects.filter {
        Some(bytes) => (bytes.as_ptr(), bytes.len()),
        None => (std::ptr::null(), 0),
    };
    let (backdrop_filter_bytes, backdrop_filter_bytes_size, backdrop_region, backdrop_corner_radii) =
        match &effects.backdrop_filter {
            Some(backdrop) => (
                backdrop.filter.as_ptr(),
                backdrop.filter.len(),
                backdrop.region,
                backdrop.corner_radii,
            ),
            None => (std::ptr::null(), 0, IntRect::default(), CornerRadii::default()),
        };
    ReplayLayer {
        opacity: effects.opacity,
        blend_mode: effects.blend_mode,
        can_draw_directly_for_lcd_text: false,
        filter_bytes,
        filter_bytes_size,
        backdrop_filter_bytes,
        backdrop_filter_bytes_size,
        backdrop_region,
        backdrop_corner_radii,
        backdrop_base_color: Color::TRANSPARENT,
        backdrop_blur_edge: OptionalFloatRect::none(),
        filter_cache_key,
        content_bounds: OptionalFloatRect::from(content_bounds),
        color_filter: LayerColorFilter::None,
        is_masked: false,
    }
}

pub(crate) fn plain_layer_of_bounds(content_bounds: Option<FloatRect>) -> ReplayLayer {
    ReplayLayer {
        opacity: 1.0,
        blend_mode: libgfx_rust::CompositingAndBlendingOperator::Normal,
        can_draw_directly_for_lcd_text: false,
        filter_bytes: std::ptr::null(),
        filter_bytes_size: 0,
        backdrop_filter_bytes: std::ptr::null(),
        backdrop_filter_bytes_size: 0,
        backdrop_region: IntRect::default(),
        backdrop_corner_radii: CornerRadii::default(),
        backdrop_base_color: Color::TRANSPARENT,
        backdrop_blur_edge: OptionalFloatRect::none(),
        filter_cache_key: 0,
        content_bounds: OptionalFloatRect::from(content_bounds),
        color_filter: LayerColorFilter::None,
        is_masked: false,
    }
}

/// A layer that masks the layer around it: once it is popped, the layer around it keeps what it held only as far as
/// what was drawn into this one is opaque, or as far as that is light where the mask is one of luminance.
fn layer_masking_the_layer_around_it(kind: MaskKind) -> ReplayLayer {
    ReplayLayer {
        blend_mode: CompositingAndBlendingOperator::DestinationIn,
        color_filter: match kind {
            MaskKind::Alpha => LayerColorFilter::None,
            MaskKind::Luminance => LayerColorFilter::LuminanceToAlpha,
        },
        ..plain_layer_of_bounds(None)
    }
}

pub(crate) fn backdrop_is_drawn_by_masks(tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
    let node = &tree.effect_nodes[effect.0 as usize];
    matches!(&node.data, EffectNodeData::Effects(effects) if effects.backdrop_filter.is_some())
        && !node.parent.is_none()
        && matches!(&tree.effect_nodes[node.parent.0 as usize].data, EffectNodeData::Mask(mask) if mask.masks_backdrop)
}

// Per mask, the first effect whose backdrop the mask draws as the outermost of the masks of its box, if any. An effect
// that no run of the list enters contributes no backdrop.
fn first_backdrop_drawn_by_masks_by_reading_mask(
    tree: &VisualContextTree,
    list: &DisplayListStorage,
) -> Vec<EffectNodeIndex> {
    let entered = list.effects_entered(tree);
    let mut first_backdrop_by_reading_mask = vec![EffectNodeIndex::NONE; tree.effect_nodes.len()];
    let node_reading_backdrop_by_effect_index = tree.nodes_reading_the_backdrops_of_effects();
    for index in 0..tree.effect_nodes.len() {
        let effect = EffectNodeIndex(index as u32);
        if !backdrop_is_drawn_by_masks(tree, effect) || !entered[index] {
            continue;
        }
        let first_backdrop =
            &mut first_backdrop_by_reading_mask[node_reading_backdrop_by_effect_index[index].0 as usize];
        if first_backdrop.is_none() {
            *first_backdrop = effect;
        }
    }
    first_backdrop_by_reading_mask
}

impl ReplayGeometry<'_> {
    pub(crate) fn clip_is_left_to_composite(&self, clip: ClipNodeIndex) -> bool {
        clip_is_left_to_composite(
            self.selection.clips_left_to_composite,
            &self.clips_left_to_composite_around_composited_effect,
            clip,
        )
    }

    // https://drafts.fxtf.org/filter-effects-2/#BackdropRoot
    // An element with a backdrop filter is a backdrop root, so what reads the backdrop inside it reads only the
    // element's own content, not the filtered backdrop its layer starts with.
    pub(crate) fn effect_isolates_content_from_filtered_backdrop(&mut self, effect: EffectNodeIndex) -> bool {
        let tree = self.tree;
        if !matches!(&tree.effect_nodes[effect.0 as usize].data, EffectNodeData::Effects(effects)
            if effects.backdrop_filter.is_some())
            || backdrop_is_drawn_by_masks(tree, effect)
        {
            return false;
        }
        self.content_reads_layer_by_effect_index.get_or_insert_with(|| {
            let mut content_reads_layer_by_effect_index = vec![false; tree.effect_nodes.len()];
            let nearest_layer_by_effect_index =
                nearest_effects_at_or_above_where(tree, |effect, _| tree.effect_pushes_layer_at_replay(effect));
            let mut mark_layer_at_or_above_as_read = |effect: EffectNodeIndex| {
                let layer = nearest_layer_by_effect_index[effect.0 as usize];
                if !layer.is_none() {
                    content_reads_layer_by_effect_index[layer.0 as usize] = true;
                }
            };
            let mut node_reading_backdrop_by_effect_index = None;
            for (index, node) in tree.effect_nodes.iter().enumerate() {
                let EffectNodeData::Effects(effects) = &node.data else {
                    continue;
                };
                let reading_node = if effects.backdrop_filter.is_some() {
                    node_reading_backdrop_by_effect_index
                        .get_or_insert_with(|| tree.nodes_reading_the_backdrops_of_effects())[index]
                } else if effects.blend_mode != libgfx_rust::CompositingAndBlendingOperator::Normal {
                    EffectNodeIndex(index as u32)
                } else {
                    continue;
                };
                let effect_read_from = tree.effect_nodes[reading_node.0 as usize].parent;
                if !effect_read_from.is_none() {
                    mark_layer_at_or_above_as_read(effect_read_from);
                }
            }
            content_reads_layer_by_effect_index
        })[effect.0 as usize]
    }

    pub(crate) fn effect_is_left_to_composite(&self, effect: EffectNodeIndex) -> bool {
        self.effects_left_to_composite_around_composited_effect
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn effect_layer_is_pushed(&self, effect: EffectNodeIndex) -> bool {
        self.tree.effect_pushes_layer_at_replay(effect)
            && !(self.selection.skip_root_isolation_layer && self.tree.root_isolation_effect == Some(effect))
    }

    pub(crate) fn effect_geometry(&mut self, effect: EffectNodeIndex) -> EffectGeometry {
        if let Some(shared) = self.selection.effect_geometry_shared_among_replays {
            let effect_geometry_by_effect_index = shared.effect_geometry_by_effect_index.get_or_init(|| {
                let mut effect_geometry_by_effect_index = Vec::new();
                compute_effect_geometry(
                    self.tree,
                    self.display_list.runs(),
                    &self.world,
                    &mut effect_geometry_by_effect_index,
                );
                effect_geometry_by_effect_index
            });
            return effect_geometry_by_effect_index[effect.0 as usize];
        }
        if !self.effect_geometry_is_computed {
            compute_effect_geometry(
                self.tree,
                self.display_list.runs(),
                &self.world,
                &mut self.effect_geometry_by_effect_index,
            );
            self.effect_geometry_is_computed = true;
        }
        self.effect_geometry_by_effect_index[effect.0 as usize]
    }

    pub(crate) fn layer_content_bounds_in_effect_space(
        &mut self,
        effect: EffectNodeIndex,
        effect_space: SpatialNodeIndex,
    ) -> Option<FloatRect> {
        let Extent::Within(content) = self.effect_geometry(effect).content else {
            return None;
        };
        let effect_space_to_root = self.world.draw_matrix(effect_space);
        if !effect_space_to_root.is_2d_affine() {
            let content_in_root = self.world.bounds_in_root_of_rect_drawn_in(effect_space, content)?;
            let margin = 2.0 * LAYER_CONTENT_MARGIN_IN_DEVICE_PIXELS;
            return self
                .world
                .bounds_in_space_of_root_rect(effect_space, content_in_root.inflated(margin, margin));
        }
        let root_to_layer = effect_space_to_root.extract_2d_affine().inverse()?;
        let margin_x = LAYER_CONTENT_MARGIN_IN_DEVICE_PIXELS * (root_to_layer.a().abs() + root_to_layer.c().abs());
        let margin_y = LAYER_CONTENT_MARGIN_IN_DEVICE_PIXELS * (root_to_layer.b().abs() + root_to_layer.d().abs());
        let content_bounds_with_margin = FloatRect::new(
            content.x - margin_x,
            content.y - margin_y,
            content.width + 2.0 * margin_x,
            content.height + 2.0 * margin_y,
        );
        let bounds_are_finite = [
            content_bounds_with_margin.x,
            content_bounds_with_margin.y,
            content_bounds_with_margin.right(),
            content_bounds_with_margin.bottom(),
        ]
        .into_iter()
        .all(f32::is_finite);
        bounds_are_finite.then_some(content_bounds_with_margin)
    }

    pub(crate) fn steps(&self) -> ReplaySteps {
        let mut steps = ReplaySteps::default();
        if let Some(record_spans) = self.selection.record_spans
            && !(self.tree_sorts_planes_by_depth && self.spans_hold_records_sorted_by_depth(record_spans))
        {
            for span in record_spans {
                self.steps_of_span(*span, &mut steps.steps);
            }
        } else if !self.tree_sorts_planes_by_depth {
            self.steps_of_span(self.display_list.whole_span(), &mut steps.steps);
        } else {
            let depth_sorted_plan =
                depth_sorted_plan_of(self.tree, &self.world, &self.culling, self.display_list.runs());
            for &step in &depth_sorted_plan.steps {
                match step {
                    DepthSortedReplayStep::RunSpan { first_run, run_count } => {
                        let first_run_index = first_run as usize;
                        for run_index in first_run_index..first_run_index + run_count as usize {
                            self.steps_of_selected_records_of_run(run_index, &mut steps.steps);
                        }
                    }
                    DepthSortedReplayStep::PushPlaneClip {
                        vertex_offset,
                        vertex_count,
                    } => steps.steps.push(ReplayStep::PushPlaneClip {
                        vertex_offset,
                        vertex_count,
                    }),
                    DepthSortedReplayStep::PopPlaneClip => steps.steps.push(ReplayStep::PopPlaneClip),
                }
            }
            steps.vertices = depth_sorted_plan.vertices;
        }
        steps
    }

    fn spans_hold_records_sorted_by_depth(&self, record_spans: &[ListSpan]) -> bool {
        let display_list = self.display_list;
        let depth_sorting = display_list.depth_sorting(self.tree);
        record_spans.iter().any(|span| {
            display_list
                .parts_of_span(*span)
                .any(|(chunk_index, begin_offset, end_offset)| {
                    let chunk = display_list.chunk(chunk_index);
                    let first_run_index_in_chunk = chunk.index_of_first_run_ending_after(begin_offset);
                    chunk
                        .runs()
                        .iter()
                        .skip(first_run_index_in_chunk)
                        .take_while(|run| run.offset < end_offset)
                        .any(|run| depth_sorting.run_is_sorted_by_depth(run))
                })
        })
    }

    pub(crate) fn steps_of_span(&self, span: ListSpan, steps: &mut Vec<ReplayStep>) {
        let display_list = self.display_list;
        for (chunk_index, begin_offset, end_offset) in display_list.parts_of_span(span) {
            let chunk = display_list.chunk(chunk_index);
            let first_run_index_in_chunk = chunk.index_of_first_run_ending_after(begin_offset);
            for (run_index_in_chunk, run) in chunk.runs().iter().enumerate().skip(first_run_index_in_chunk) {
                if run.offset >= end_offset {
                    break;
                }
                steps.push(ReplayStep::Records {
                    run_index: display_list.first_run_of_chunk(chunk_index) + run_index_in_chunk,
                    chunk_index,
                    run: *run,
                    begin_offset: run.offset.max(begin_offset),
                    end_offset: (run.offset + run.size).min(end_offset),
                });
            }
        }
    }

    fn steps_of_selected_records_of_run(&self, run_index: usize, steps: &mut Vec<ReplayStep>) {
        let run_span = self.display_list.span_of_run(run_index);
        let Some(record_spans) = self.selection.record_spans else {
            self.steps_of_span(run_span, steps);
            return;
        };
        let first_span_index = record_spans.partition_point(|span| span.end <= run_span.begin);
        for span in &record_spans[first_span_index..] {
            if span.begin >= run_span.end {
                break;
            }
            self.steps_of_span(
                ListSpan {
                    begin: span.begin.max(run_span.begin),
                    end: span.end.min(run_span.end),
                },
                steps,
            );
        }
    }

    /// The layer that an effect pushes, and the plain layer inside it that isolates its content from its filtered
    /// backdrop, where it needs one.
    pub(crate) fn layers_of_effect(
        &mut self,
        effect: EffectNodeIndex,
        effects: &crate::visual_context::EffectsData,
    ) -> (ReplayLayer, Option<ReplayLayer>) {
        let tree = self.tree;
        let spatial = tree.effect_nodes[effect.0 as usize].spatial;
        let content_bounds = self.layer_content_bounds_in_effect_space(effect, spatial);
        let mut layer = replay_layer_of(effects, layer_filter_cache_key(tree, effect), content_bounds);
        if backdrop_is_drawn_by_masks(tree, effect) {
            // NB: The outermost mask layer draws the backdrop, and applies the opacity and
            //     blend mode to it and the masked content together.
            layer.backdrop_filter_bytes = std::ptr::null();
            layer.backdrop_filter_bytes_size = 0;
            layer.opacity = 1.0;
            layer.blend_mode = libgfx_rust::CompositingAndBlendingOperator::Normal;
        } else if effects.backdrop_filter.is_some() {
            layer.backdrop_base_color = self.backdrop_base_color(effect);
            layer.backdrop_blur_edge = self.backdrop_blur_edge(effect);
        }
        // The canvas fill was recorded before this group. Where it painted opaque pixels,
        // the painter can blend text directly into them.
        layer.can_draw_directly_for_lcd_text =
            self.selection.allows_lcd_text && tree.root_isolation_effect == Some(effect) && !effects.needs_layer();
        let isolation_layer = self
            .effect_isolates_content_from_filtered_backdrop(effect)
            .then(|| plain_layer_of_bounds(content_bounds));
        (layer, isolation_layer)
    }

    pub(crate) fn layer_standing_in_for(&mut self, effect: EffectNodeIndex) -> ReplayLayer {
        let spatial = self.tree.effect_nodes[effect.0 as usize].spatial;
        plain_layer_of_bounds(self.layer_content_bounds_in_effect_space(effect, spatial))
    }

    // https://drafts.fxtf.org/filter-effects-2/#backdrop-filter-operation
    // The masks of a box with a backdrop filter apply to the filtered backdrop too. Skia reads a layer's
    // backdrop from the layer's parent, so the outermost of the box's mask layers starts with the
    // filtered backdrop, and the box's effects layer below the masks draws none. Opacity and blending
    // come after masking, so the outermost mask layer applies them too. `backdrop_effect_inside` selects the backdrop
    // drawn by the mask.
    pub(crate) fn backdrop_layer_of_outermost_mask(
        &self,
        mask_effect: EffectNodeIndex,
        mask: &crate::visual_context::MaskData,
        backdrop_effect_inside: Option<EffectNodeIndex>,
    ) -> Option<ReplayLayer> {
        if !mask.masks_backdrop {
            return None;
        }
        let tree = self.tree;
        let parent = tree.effect_nodes[mask_effect.0 as usize].parent;
        let is_inside_outer_mask_of_backdrop = !parent.is_none()
            && matches!(&tree.effect_nodes[parent.0 as usize].data, EffectNodeData::Mask(data) if data.masks_backdrop);
        if is_inside_outer_mask_of_backdrop {
            return None;
        }
        // Compositing a mask's content enters the mask without the effect whose backdrop it draws.
        let backdrop_effect = backdrop_effect_inside.or_else(|| {
            let backdrop_effect = self
                .first_backdrop_drawn_by_masks_by_reading_mask
                .get_or_init(|| first_backdrop_drawn_by_masks_by_reading_mask(tree, self.display_list))
                [mask_effect.0 as usize];
            (!backdrop_effect.is_none()).then_some(backdrop_effect)
        })?;
        let EffectNodeData::Effects(effects) = &tree.effect_nodes[backdrop_effect.0 as usize].data else {
            unreachable!("a backdrop that masks draw is of an effects node");
        };
        let mut layer = replay_layer_of(effects, layer_filter_cache_key(tree, backdrop_effect), None);
        layer.filter_bytes = std::ptr::null();
        layer.filter_bytes_size = 0;
        layer.backdrop_base_color = self.backdrop_base_color(mask_effect);
        layer.backdrop_blur_edge = self.backdrop_blur_edge(backdrop_effect);
        Some(layer)
    }

    // https://drafts.csswg.org/filter-effects-2/#backdrop-filter-operation
    // If the filter functions list includes a blur() filter, the filter will be applied with edgeMode="mirror", with
    // the edge defined by the clipped, transformed border box of the element.
    // The clips come from the effect's clip chain and not from the canvas, whose clip also holds the rect a partial
    // repaint is limited to, and whose bounds lose the shape of a clip that turns along with the box.
    pub(crate) fn backdrop_blur_edge(&self, effect: EffectNodeIndex) -> OptionalFloatRect {
        let tree = self.tree;
        let node = &tree.effect_nodes[effect.0 as usize];
        let EffectNodeData::Effects(effects) = &node.data else {
            return OptionalFloatRect::none();
        };
        let Some(backdrop) = effects
            .backdrop_filter
            .as_ref()
            .filter(|backdrop| Filter::serialized_has_mirroring_blur(&backdrop.filter))
        else {
            return OptionalFloatRect::none();
        };
        let mut blur_edge = backdrop.region.to_float();
        if let Some(frame_rect) = self.selection.frame_edge_backdrop_blurs_mirror_at {
            let effect_to_target = self.world.draw_matrix(node.spatial);
            if effect_to_target.is_2d_affine()
                && self.replay_base_matrix.is_2d_affine()
                && let Some(target_to_effect) = effect_to_target.extract_2d_affine().inverse()
            {
                let frame_in_target = self.replay_base_matrix.extract_2d_affine().map_rect(frame_rect);
                blur_edge = blur_edge.intersected(target_to_effect.map_rect(frame_in_target));
            }
        }
        let mut clip = node.output_clip;
        while !clip.is_none() {
            let clip_node = &tree.clip_nodes[clip.0 as usize];
            let clip_rect = match &clip_node.data {
                ClipNodeData::Rect(data) if data.mode == ClipMode::Intersect => Some(data.rect),
                ClipNodeData::Path(path) => Some(path.bounding_rect.to_float()),
                _ => None,
            };
            if let Some(clip_rect) = clip_rect.and_then(|rect| {
                self.world
                    .map_rect_between_spaces(rect, clip_node.spatial, node.spatial)
            }) {
                blur_edge = blur_edge.intersected(clip_rect);
            }
            clip = clip_node.parent;
        }
        OptionalFloatRect::from(Some(blur_edge))
    }

    // https://drafts.fxtf.org/filter-effects-2/#BackdropRoot
    // The root element group is a backdrop root, yet engines read the canvas surface below it into the backdrop, see
    // https://github.com/w3c/fxtf-drafts/issues/557. Skia reads a backdrop from the parent layer only, so a layer
    // whose nearest enclosing effect is the root isolation effect reads its backdrop over the color the canvas holds
    // outside every layer. Any other effect is a backdrop root, even one that pushes no layer, such as will-change.
    pub(crate) fn backdrop_base_color(&self, layer_effect: EffectNodeIndex) -> Color {
        let tree = self.tree;
        let mut enclosing_effect = tree.effect_nodes[layer_effect.0 as usize].parent;
        while !enclosing_effect.is_none()
            && matches!(
                tree.effect_nodes[enclosing_effect.0 as usize].data,
                EffectNodeData::BackgroundColorAnimation
            )
        {
            enclosing_effect = tree.effect_nodes[enclosing_effect.0 as usize].parent;
        }
        if tree.root_isolation_effect == Some(enclosing_effect) {
            self.root_group_color
        } else {
            Color::TRANSPARENT
        }
    }
}

impl<Painter: ReplayPainter + ?Sized> ReplayDriver<'_, Painter> {
    // Under dynamic MSAA, antialiased edges can raster differently into a layer than into the surface, so tiles use a layer too.
    fn push_plain_layer_standing_in_for(&mut self, effect: EffectNodeIndex) {
        let spatial = self.geometry.tree.effect_nodes[effect.0 as usize].spatial;
        self.ensure_canvas_matrix_in_draw_space_of(spatial);
        let layer = self.geometry.layer_standing_in_for(effect);
        self.canvas.push_layer(&layer);
    }

    fn ensure_canvas_matrix_in_draw_space_of(&mut self, spatial: SpatialNodeIndex) {
        let draw_space = self.geometry.world.draw_space_of(spatial);
        if self.canvas.draw_space() != Some(draw_space) {
            self.canvas
                .set_matrix(&self.geometry.world.to_root_matrix(draw_space), Some(draw_space));
        }
    }

    fn backdrop_layer_of_outermost_mask(
        &self,
        mask_index_in_target_canvas_stack: usize,
        mask: &crate::visual_context::MaskData,
    ) -> Option<ReplayLayer> {
        let tree = self.geometry.tree;
        let CanvasStackEntry::Effect(mask_effect) = self.target_canvas_stack[mask_index_in_target_canvas_stack] else {
            unreachable!("a mask is an effect");
        };
        let backdrop_effect_in_target_canvas_stack = self.target_canvas_stack[mask_index_in_target_canvas_stack + 1..]
            .iter()
            .find_map(|entry| match *entry {
                CanvasStackEntry::Effect(effect) if backdrop_is_drawn_by_masks(tree, effect) => Some(effect),
                _ => None,
            });
        self.geometry
            .backdrop_layer_of_outermost_mask(mask_effect, mask, backdrop_effect_in_target_canvas_stack)
    }

    // Each effect goes right inside its output clip.
    fn build_target_canvas_stack(&mut self, context: ContextRef) {
        let tree = self.geometry.tree;
        self.target_canvas_stack.clear();
        let mut clip = context.clip;
        let mut effect = context.effect;
        while !effect.is_none() {
            let node = &tree.effect_nodes[effect.0 as usize];
            while clip != node.output_clip {
                debug_assert!(
                    !clip.is_none(),
                    "an effect's output clip lies on the context's clip chain"
                );
                self.target_canvas_stack.push(CanvasStackEntry::Clip(clip));
                clip = tree.clip_nodes[clip.0 as usize].parent;
            }
            self.target_canvas_stack.push(CanvasStackEntry::Effect(effect));
            effect = node.parent;
        }
        while !clip.is_none() {
            self.target_canvas_stack.push(CanvasStackEntry::Clip(clip));
            clip = tree.clip_nodes[clip.0 as usize].parent;
        }
        self.target_canvas_stack.reverse();
    }

    // Contexts in one effect share every layer, and their clip chains meet at or below the effect's output clip.
    fn build_target_clip_suffix(&mut self, mut entered_clip: ClipNodeIndex, mut target_clip: ClipNodeIndex) -> usize {
        self.target_canvas_stack.clear();
        let mut entered_clip_depth = self.geometry.culling.clip_depth(entered_clip);
        let mut target_clip_depth = self.geometry.culling.clip_depth(target_clip);
        let mut clips_to_pop = 0;
        while entered_clip != target_clip {
            if entered_clip_depth >= target_clip_depth {
                entered_clip = self.geometry.tree.clip_nodes[entered_clip.0 as usize].parent;
                entered_clip_depth -= 1;
                clips_to_pop += 1;
            } else {
                self.target_canvas_stack.push(CanvasStackEntry::Clip(target_clip));
                target_clip = self.geometry.tree.clip_nodes[target_clip.0 as usize].parent;
                target_clip_depth -= 1;
            }
        }
        self.target_canvas_stack.reverse();
        let common_prefix_length = self.canvas_stack.len() - clips_to_pop;
        debug_assert!(
            self.canvas_stack[common_prefix_length..]
                .iter()
                .all(|entry| matches!(entry, CanvasStackEntry::Clip(_)))
        );
        common_prefix_length
    }

    fn restore_canvas_stack_to_length(&mut self, length: usize) {
        let tree = self.geometry.tree;
        self.clip_and_effect_of_canvas_stack = None;
        while self.canvas_stack.len() > length {
            match self.canvas_stack.pop().expect("the canvas stack is not empty") {
                CanvasStackEntry::Clip(clip) if self.geometry.clip_is_left_to_composite(clip) => {}
                CanvasStackEntry::Clip(_) => self.canvas.pop(),
                CanvasStackEntry::Effect(effect) if self.geometry.effect_is_left_to_composite(effect) => {
                    if self.geometry.effect_layer_is_pushed(effect) {
                        self.canvas.pop();
                    }
                }
                CanvasStackEntry::Effect(effect) => {
                    let node = &tree.effect_nodes[effect.0 as usize];
                    match &node.data {
                        EffectNodeData::Effects(_) => {
                            if self.geometry.effect_layer_is_pushed(effect) {
                                if self.geometry.effect_isolates_content_from_filtered_backdrop(effect) {
                                    self.canvas.pop();
                                }
                                self.canvas.pop();
                            }
                        }
                        EffectNodeData::Mask(mask) => {
                            self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                            self.canvas.push_layer(&layer_masking_the_layer_around_it(mask.kind));
                            self.canvas.push_clip(&aliased_clip_to(mask.rect.to_float()));
                            if let Some(content) = self.geometry.display_list.records_of_mask_content(effect) {
                                let records_context = RecordsContext {
                                    tree,
                                    frame: self.geometry.frame,
                                    scrollbar_part: self.geometry.selection.scrollbar_part,
                                };
                                replay_records(content, &records_context, &mut self.canvas);
                            }
                            self.canvas.pop();
                            self.canvas.pop();
                            // The masked layer and the clip around it, which entering the mask pushed.
                            self.canvas.pop();
                            self.canvas.pop();
                        }
                        EffectNodeData::BackgroundColorAnimation => {}
                        EffectNodeData::Dead => unreachable!("a run never records under a tombstoned effect"),
                    }
                }
            }
        }
    }

    // OPTIMIZATION: A layer whose whole output the clips entered so far cull is not pushed, which spares off-screen
    //               elements a saveLayer/restore. Those clips are all outside the layer, so the test is conservative.
    fn switch_to_context(&mut self, context: ContextRef, may_cull_layers: bool) -> SwitchResult {
        if self.clip_and_effect_of_canvas_stack == Some((context.clip, context.effect)) {
            return SwitchResult::Switched;
        }

        let tree = self.geometry.tree;
        let (common_prefix_length, first_target_entry_to_enter) = if let Some((clip, effect)) =
            self.clip_and_effect_of_canvas_stack
            && effect == context.effect
        {
            (self.build_target_clip_suffix(clip, context.clip), 0)
        } else {
            self.build_target_canvas_stack(context);
            let common_prefix_length = self
                .canvas_stack
                .iter()
                .zip(&self.target_canvas_stack)
                .take_while(|(entered, target)| entered == target)
                .count();
            (common_prefix_length, common_prefix_length)
        };

        self.restore_canvas_stack_to_length(common_prefix_length);

        for target_entry_index in first_target_entry_to_enter..self.target_canvas_stack.len() {
            let entry = self.target_canvas_stack[target_entry_index];
            match entry {
                CanvasStackEntry::Clip(clip) if self.geometry.clip_is_left_to_composite(clip) => {}
                CanvasStackEntry::Clip(clip) => {
                    let node = &tree.clip_nodes[clip.0 as usize];
                    self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                    match &node.data {
                        ClipNodeData::Rect(clip) => self.canvas.push_clip(&replay_clip_of(clip)),
                        ClipNodeData::Path(clip_path) => {
                            self.canvas.push_clip_path(&clip_path.path, clip_path.fill_rule);
                        }
                        ClipNodeData::Dead => unreachable!("a run never records under a tombstoned clip"),
                    }
                }
                CanvasStackEntry::Effect(effect) if self.geometry.effect_is_left_to_composite(effect) => {
                    if self.geometry.effect_layer_is_pushed(effect) {
                        self.push_plain_layer_standing_in_for(effect);
                    }
                }
                CanvasStackEntry::Effect(effect) => {
                    let node = &tree.effect_nodes[effect.0 as usize];
                    if node.data.pushes_layer() && may_cull_layers {
                        let layer_output_is_culled = match self.geometry.effect_geometry(effect).output {
                            Extent::Nothing => true,
                            Extent::Within(output) => self
                                .canvas
                                .hides(&self.geometry.world.draw_matrix(node.spatial), output),
                            Extent::Anywhere => false,
                        };
                        if layer_output_is_culled {
                            // Unwinding forgets the context of the canvas stack, so the next switch skips the fast
                            // path yet still reuses the shared prefix.
                            self.restore_canvas_stack_to_length(common_prefix_length);
                            return SwitchResult::CulledByEffect;
                        }
                    }
                    match &node.data {
                        EffectNodeData::Effects(effects) => {
                            if self.geometry.effect_layer_is_pushed(effect) {
                                self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                                let (layer, isolation_layer) = self.geometry.layers_of_effect(effect, effects);
                                self.canvas.push_layer(&layer);
                                if let Some(isolation_layer) = isolation_layer {
                                    self.canvas.push_layer(&isolation_layer);
                                }
                            }
                        }
                        EffectNodeData::Mask(mask) => {
                            self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                            let masked_layer = self
                                .backdrop_layer_of_outermost_mask(target_entry_index, mask)
                                .unwrap_or_else(|| plain_layer_of_bounds(None));
                            self.canvas.push_clip(&anti_aliased_clip_to(mask.rect.to_float()));
                            self.canvas.push_layer(&ReplayLayer {
                                is_masked: true,
                                ..masked_layer
                            });
                        }
                        EffectNodeData::BackgroundColorAnimation => {}
                        EffectNodeData::Dead => unreachable!("a run never records under a tombstoned effect"),
                    }
                }
            }
            self.canvas_stack.push(entry);
        }

        self.clip_and_effect_of_canvas_stack = Some((context.clip, context.effect));
        SwitchResult::Switched
    }

    fn execute_record_span(&mut self, span: ListSpan) {
        let mut steps = Vec::new();
        self.geometry.steps_of_span(span, &mut steps);
        for step in steps {
            self.execute_step(step, &[]);
        }
    }

    fn execute_run_records(
        &mut self,
        run_index: usize,
        chunk_index: ChunkIndexInList,
        run: DisplayListCommandRun,
        begin_offset: u32,
        end_offset: u32,
    ) {
        if self.geometry.world.is_backface_culled(run.context.spatial) {
            return;
        }
        if self.geometry.culling.context_culls_everything(run.context) {
            return;
        }
        if run.ink_bounds.is_empty() {
            return;
        }
        if self.switch_to_context(run.context, true) == SwitchResult::CulledByEffect {
            return;
        }
        if self.canvas.hides(
            &self.geometry.world.draw_matrix(run.context.spatial),
            run.ink_bounds.to_float(),
        ) {
            return;
        }
        self.ensure_canvas_matrix_in_draw_space_of(run.context.spatial);
        let display_list = self.geometry.display_list;
        let records = &display_list.chunk(chunk_index).records()[begin_offset as usize..end_offset as usize];
        let records_context = RecordsContext {
            tree: self.geometry.tree,
            frame: self.geometry.frame,
            scrollbar_part: self.geometry.selection.scrollbar_part,
        };
        Painter::execute_run(&mut self.canvas, run_index, records, &records_context);
    }

    fn execute_step(&mut self, step: ReplayStep, vertices: &[FloatVector3]) {
        let tree = self.geometry.tree;
        let root_isolation_effect = tree.root_isolation_effect;
        let canvas_stack_length_below_plane_clips = usize::from(root_isolation_effect.is_some());
        match step {
            ReplayStep::Records {
                run_index,
                chunk_index,
                run,
                begin_offset,
                end_offset,
            } => self.execute_run_records(run_index, chunk_index, run, begin_offset, end_offset),
            ReplayStep::PushPlaneClip {
                vertex_offset,
                vertex_count,
            } => {
                // The root isolation effect is the root of the effect tree under no clip, so the plane clip
                // sits right above it.
                if let Some(root_isolation_effect) = root_isolation_effect {
                    self.switch_to_context(
                        ContextRef {
                            spatial: tree.effect_nodes[root_isolation_effect.0 as usize].spatial,
                            clip: ClipNodeIndex::NONE,
                            effect: root_isolation_effect,
                        },
                        false,
                    );
                }
                self.restore_canvas_stack_to_length(canvas_stack_length_below_plane_clips);
                let vertex_offset = vertex_offset as usize;
                self.canvas
                    .push_device_space_plane_clip(&vertices[vertex_offset..vertex_offset + vertex_count as usize]);
            }
            ReplayStep::PopPlaneClip => {
                self.restore_canvas_stack_to_length(canvas_stack_length_below_plane_clips);
                self.canvas.pop();
            }
        }
    }

    fn execute(&mut self) {
        let steps = self.geometry.steps();
        for step in &steps.steps {
            self.execute_step(*step, &steps.vertices);
        }

        self.restore_canvas_stack_to_length(0);
        // Spaces were entered by setting the canvas matrix outside any save, so no restore hands it back.
        let replay_base_matrix = self.geometry.replay_base_matrix;
        self.canvas.set_matrix(&replay_base_matrix, None);
    }
}

/// Replays the list into a painter whose canvas has `start` as it begins.
pub fn replay_display_list<Painter: ReplayPainter + ?Sized>(
    tree: &VisualContextTree,
    display_list: &DisplayListStorage,
    root_group_color: Color,
    frame: &ReplayFrame<'_>,
    selection: ReplaySelection<'_>,
    start: CanvasAtStart,
    painter: &mut Painter,
) {
    let mut driver = ReplayDriver::new(tree, display_list, root_group_color, frame, selection, start, painter);
    driver.execute();
    driver.return_scratch_storage();
}

impl<'a> ReplayGeometry<'a> {
    /// Takes the storage of the transforms, of the culling and of the effect geometry from `scratch`, which
    /// `into_scratch()` gives back.
    pub(crate) fn new(
        tree: &'a VisualContextTree,
        display_list: &'a DisplayListStorage,
        root_group_color: Color,
        frame: &'a ReplayFrame<'a>,
        selection: ReplaySelection<'a>,
        replay_base_matrix: FloatMatrix4x4,
        scratch: &mut ReplayScratchStorage,
    ) -> Self {
        let (effects_left_to_composite, clips_left_to_composite) =
            effects_and_clips_left_to_composite_around(tree, selection.composited_effect);
        let mut culling = std::mem::take(&mut scratch.culling);
        if selection.composites_nothing_left_out {
            tree.fill_culling_scratch_leaving_out(
                &mut culling,
                |clip| clip_is_left_to_composite(selection.clips_left_to_composite, &clips_left_to_composite, clip),
                |effect| {
                    effects_left_to_composite
                        .get(effect.0 as usize)
                        .copied()
                        .unwrap_or(false)
                },
            );
        } else {
            tree.fill_culling_scratch(&mut culling);
        }
        ReplayGeometry {
            tree,
            display_list,
            frame,
            root_group_color,
            selection,
            world: WorldTransformsWorkedOutAsRead::new(
                tree,
                frame.scroll_offsets,
                Some(replay_base_matrix),
                selection.raster_root,
                std::mem::take(&mut scratch.world),
            ),
            culling,
            tree_sorts_planes_by_depth: tree.sorts_planes_by_depth()
                && selection.raster_root.is_none()
                && !selection.records_are_of_one_plane,
            replay_base_matrix,
            effect_geometry_by_effect_index: std::mem::take(&mut scratch.effect_geometry_by_effect_index),
            effect_geometry_is_computed: false,
            effects_left_to_composite_around_composited_effect: effects_left_to_composite,
            clips_left_to_composite_around_composited_effect: clips_left_to_composite,
            content_reads_layer_by_effect_index: None,
            first_backdrop_drawn_by_masks_by_reading_mask: OnceCell::new(),
        }
    }

    pub(crate) fn into_scratch(self, scratch: &mut ReplayScratchStorage) {
        scratch.world = self.world.into_storage();
        scratch.culling = self.culling;
        scratch.effect_geometry_by_effect_index = self.effect_geometry_by_effect_index;
    }
}

impl<'a, Painter: ReplayPainter + ?Sized> ReplayDriver<'a, Painter> {
    fn new(
        tree: &'a VisualContextTree,
        display_list: &'a DisplayListStorage,
        root_group_color: Color,
        frame: &'a ReplayFrame<'a>,
        selection: ReplaySelection<'a>,
        start: CanvasAtStart,
        painter: &'a mut Painter,
    ) -> Self {
        let mut scratch = take_replay_scratch_storage();
        let geometry = ReplayGeometry::new(
            tree,
            display_list,
            root_group_color,
            frame,
            selection,
            start.matrix,
            &mut scratch,
        );
        ReplayDriver {
            geometry,
            canvas: ReplayCanvas::with_levels(painter, start, scratch.canvas_levels),
            canvas_stack: scratch.canvas_stack,
            target_canvas_stack: scratch.target_canvas_stack,
            clip_and_effect_of_canvas_stack: None,
        }
    }

    fn return_scratch_storage(self) {
        let mut scratch = ReplayScratchStorage {
            canvas_levels: self.canvas.into_levels(),
            canvas_stack: self.canvas_stack,
            target_canvas_stack: self.target_canvas_stack,
            ..ReplayScratchStorage::default()
        };
        self.geometry.into_scratch(&mut scratch);
        return_replay_scratch_storage(scratch);
    }
}

/// The compositing of rasters of a frame inside the effects the compositor applies to them as it composites them,
/// which it enters and leaves through the same context switches a replay of the list makes, so that every effect
/// composites as a replay of the list composites it.
struct CompositingInsideEffects<'d, 'a, Painter: ReplayPainter + ?Sized> {
    driver: &'d mut ReplayDriver<'a, Painter>,
    canvas_matrix_of_raster_pixels: FloatMatrix4x4,
    canvas_stack_lengths_inside_entered_effects: Vec<usize>,
}

impl<Painter: ReplayPainter + ?Sized> CompositingInsideEffects<'_, '_, Painter> {
    /// Enters `effect` from the innermost effect entered so far, which is one of the effects around it.
    fn enter_effect(&mut self, effect: EffectNodeIndex) {
        let node = &self.driver.geometry.tree.effect_nodes[effect.0 as usize];
        let context = ContextRef {
            spatial: node.spatial,
            clip: node.output_clip,
            effect,
        };
        self.driver.switch_to_context(context, false);
        self.canvas_stack_lengths_inside_entered_effects
            .push(self.driver.canvas_stack.len());
    }

    /// Leaves the innermost effect entered, which composites what was drawn inside it.
    fn leave_effect(&mut self) {
        self.canvas_stack_lengths_inside_entered_effects.pop();
        self.return_to_innermost_entered_effect();
    }

    fn return_to_innermost_entered_effect(&mut self) {
        let canvas_stack_length_inside_innermost_effect = self
            .canvas_stack_lengths_inside_entered_effects
            .last()
            .copied()
            .unwrap_or(0);
        self.driver
            .restore_canvas_stack_to_length(canvas_stack_length_inside_innermost_effect);
    }

    /// Draws the pixels of `source_rect` of a raster over `target_rect` of the surface, within `clips` of the surface,
    /// inside the innermost effect entered.
    fn draw_raster(
        &mut self,
        surface: *mut std::ffi::c_void,
        source_rect: IntRect,
        target_rect: IntRect,
        clips: CompositeClipsOfRaster<'_>,
        target_to_surface: Option<FloatMatrix4x4>,
        opaque: bool,
    ) {
        let filtered = target_to_surface.is_some()
            || !matrix_translates_by_whole_device_pixels(&self.canvas_matrix_of_raster_pixels);
        self.draw_at_raster_pixels_inside_innermost_effect(clips, target_rect, target_to_surface, |painter| {
            painter.draw_surface(&SurfaceDraw {
                surface,
                source_rect,
                target_rect,
                filtered,
                opaque,
            });
        });
    }

    /// Fills `rect` of the surface with `color` over what is below, within `clips` of the surface, inside the
    /// innermost effect entered, as a raster all of that color would draw.
    fn fill_rect(
        &mut self,
        rect: IntRect,
        color: Color,
        clips: CompositeClipsOfRaster<'_>,
        rect_to_surface: Option<FloatMatrix4x4>,
    ) {
        self.draw_at_raster_pixels_inside_innermost_effect(clips, rect, rect_to_surface, |painter| {
            painter.fill_rect(&ResolvedFillRect {
                rect,
                color,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
            });
        });
    }

    /// Draws through `drawn_to_raster_pixels`, which maps what `draw` draws to the surface's pixels, where it does not
    /// draw at them, within `clips`, which are at them. `draw` draws within `drawn_rect`.
    fn draw_at_raster_pixels_inside_innermost_effect(
        &mut self,
        clips: CompositeClipsOfRaster<'_>,
        drawn_rect: IntRect,
        drawn_to_raster_pixels: Option<FloatMatrix4x4>,
        draw: impl FnOnce(&mut Painter),
    ) {
        self.return_to_innermost_entered_effect();
        self.driver
            .canvas
            .set_matrix(&self.canvas_matrix_of_raster_pixels, None);
        let clips_to_push = clips
            .rect
            .map(|rect| (rect, CornerRadii::default()))
            .into_iter()
            .chain(clips.rounded_rects.iter().copied());
        let mut pushed_clip_count = 0;
        for (rect, corner_radii) in clips_to_push {
            self.driver.canvas.push_clip(&ReplayClip {
                rect: rect.to_float(),
                corner_radii,
                mode: ClipMode::Intersect,
                anti_aliased: true,
            });
            pushed_clip_count += 1;
        }
        // Clipping to a path costs more than clipping to a rect, and most rasters under a path lie well inside it.
        let raster_pixels_drawn_into = {
            let drawn_rect = drawn_rect.to_float();
            let drawn =
                drawn_to_raster_pixels.map_or(drawn_rect, |matrix| RectMapping::new(matrix).map_rect(drawn_rect));
            clips
                .rect
                .map_or(drawn, |clip_rect| drawn.intersected(clip_rect.to_float()))
        };
        let paths_that_may_cut_what_is_drawn = clips
            .paths
            .iter()
            .filter(|path| !path.leaves_all_of(raster_pixels_drawn_into));
        let mut canvas_matrix_is_of_raster_pixels = true;
        for path in paths_that_may_cut_what_is_drawn {
            let matrix = self
                .canvas_matrix_of_raster_pixels
                .multiplied(affine_to_matrix(path.path_to_clipped_pixels));
            self.driver.canvas.set_matrix(&matrix, None);
            self.driver.canvas.push_clip_path(&path.path, path.fill_rule);
            pushed_clip_count += 1;
            canvas_matrix_is_of_raster_pixels = false;
        }
        if drawn_to_raster_pixels.is_some() || !canvas_matrix_is_of_raster_pixels {
            let matrix = drawn_to_raster_pixels.map_or(self.canvas_matrix_of_raster_pixels, |matrix| {
                self.canvas_matrix_of_raster_pixels.multiplied(matrix)
            });
            self.driver.canvas.set_matrix(&matrix, None);
        }
        draw(self.driver.canvas.painter);
        for _ in 0..pushed_clip_count {
            self.driver.canvas.pop();
        }
    }

    /// Replays the records within `span` inside the innermost effect entered, which they are recorded within.
    fn replay_records(&mut self, span: ListSpan) {
        self.return_to_innermost_entered_effect();
        self.driver.execute_record_span(span);
    }

    /// Clips what is composited from now on to the polygon of `vertices`, in the pixels of the surface, until
    /// `pop_plane_clip`, inside the innermost effect entered, which is left only after that.
    pub fn push_plane_clip(&mut self, vertices: &[FloatVector3]) {
        self.return_to_innermost_entered_effect();
        self.driver.canvas.push_device_space_plane_clip(vertices);
    }

    pub fn pop_plane_clip(&mut self) {
        self.return_to_innermost_entered_effect();
        self.driver.canvas.pop();
    }
}

/// The plan that sorts the planes `runs` are drawn in by depth, under the matrices of the replay.
fn depth_sorted_plan_of<'r>(
    tree: &VisualContextTree,
    world: &WorldTransformsWorkedOutAsRead<'_>,
    culling: &TreeCullingScratch,
    runs: impl IntoIterator<Item = &'r DisplayListCommandRun>,
) -> DepthSortedReplayPlan {
    let spatial_dependency_order = tree.spatial_dependency_order();
    let sorting_contexts = tree.resolve_sorting_contexts_in_order(&spatial_dependency_order);
    let parent_by_spatial_node: Vec<SpatialNodeIndex> = tree.spatial_nodes.iter().map(|node| node.parent).collect();
    let spatial_nodes = || (0..tree.spatial_nodes.len() as u32).map(SpatialNodeIndex);
    let leaf_to_context_palette = resolve_leaf_to_context_matrices(
        &sorting_contexts,
        &spatial_dependency_order,
        &parent_by_spatial_node,
        &Vec::from_iter(spatial_nodes().map(|node| world.local_matrix(node))),
        &Vec::from_iter(spatial_nodes().map(|node| world.flattens_inherited_transform_at(node))),
    );
    build_depth_sorted_replay_plan(
        runs,
        &sorting_contexts,
        &Vec::from_iter(spatial_nodes().map(|node| world.to_root_matrix(node))),
        &leaf_to_context_palette,
        &Vec::from_iter(spatial_nodes().map(|node| world.draw_space_of(node))),
        &Vec::from_iter(spatial_nodes().map(|node| world.is_backface_culled(node))),
        culling,
    )
}

/// The geometry needed to sort the planes of a frame before either painter draws them.
pub struct PlaneGeometry<'a> {
    tree: &'a VisualContextTree,
    world: WorldTransformsWorkedOutAsRead<'a>,
    culling: TreeCullingScratch,
    canvas_matrix_of_raster_pixels: FloatMatrix4x4,
}

impl<'a> PlaneGeometry<'a> {
    pub fn new(tree: &'a VisualContextTree, scroll_offsets: &'a [FloatPoint], matrix: FloatMatrix4x4) -> Self {
        let mut culling = TreeCullingScratch::default();
        tree.fill_culling_scratch(&mut culling);
        Self {
            tree,
            world: WorldTransformsWorkedOutAsRead::new(tree, scroll_offsets, Some(matrix), None, Default::default()),
            culling,
            canvas_matrix_of_raster_pixels: matrix,
        }
    }

    /// The plan that sorts the rasters of planes of 3D rendering contexts by depth as a replay of the list sorts the
    /// content of the planes. `planes` gives in paint order the node whose content each raster holds, and the bounds of
    /// that content in the node's coordinates, and the run spans of the plan are of indices in `planes`, back to front.
    /// Its plane clips are in the pixels of the surface.
    pub fn depth_sorted_plan_of_planes(&self, planes: &[(SpatialNodeIndex, IntRect)]) -> DepthSortedReplayPlan {
        let runs: Vec<DisplayListCommandRun> = planes
            .iter()
            .map(|&(plane, bounds)| DisplayListCommandRun {
                context: ContextRef::spatial_only(plane),
                ink_bounds: bounds,
                ..Default::default()
            })
            .collect();
        depth_sorted_plan_of(self.tree, &self.world, &self.culling, &runs)
    }

    pub fn bounds_in_node_of_rect_of_raster_pixels(&self, node: SpatialNodeIndex, rect: IntRect) -> Option<FloatRect> {
        let rect_on_surface = RectMapping::new(self.canvas_matrix_of_raster_pixels).map_rect(rect.to_float());
        self.world.bounds_in_space_of_root_rect(node, rect_on_surface)
    }
}

/// The clips a raster is composited within, in the pixels of the surface it is composited into: a rect, and rounded
/// rects and paths within it.
#[derive(Clone, Copy, Default)]
pub struct CompositeClipsOfRaster<'a> {
    pub rect: Option<IntRect>,
    pub rounded_rects: &'a [(IntRect, CornerRadii)],
    pub paths: &'a [CompositeClipPath],
}

/// What rasters of a frame are composited into.
#[derive(Clone, Copy, Default)]
pub enum CompositedInto {
    /// The surface that holds the frame.
    #[default]
    SurfaceOfFrame,
    /// The surface of an effect the compositor precomposites, which the window server shows inside
    /// `effect_composited_around_surface`. Compositing into it leaves that effect out, with the effects around it and
    /// the clips it is entered within, as a replay inside a composited effect does.
    SurfaceOfPrecompositedEffect {
        effect_composited_around_surface: Option<EffectNodeIndex>,
        /// Where the frame is, in the coordinates of the list before the surface's own transform: a blur of a backdrop
        /// mirrors at the edge of the frame there, as it does at the edge of the frame's surface.
        frame_rect: FloatRect,
    },
}

impl CompositedInto {
    /// The effect that compositing into the surface leaves out, and where the frame is, where the surface is not the
    /// surface of the frame.
    pub(crate) fn effect_and_frame_rect(self) -> (Option<EffectNodeIndex>, Option<FloatRect>) {
        match self {
            CompositedInto::SurfaceOfFrame => (None, None),
            CompositedInto::SurfaceOfPrecompositedEffect {
                effect_composited_around_surface,
                frame_rect,
            } => (effect_composited_around_surface, Some(frame_rect)),
        }
    }
}

/// Composites outside the root isolation layer, which the destination surface stands for.
#[allow(clippy::too_many_arguments)]
pub fn composite_inside_effects<Painter: ReplayPainter + ?Sized>(
    tree: &VisualContextTree,
    display_list: &DisplayListStorage,
    root_group_color: Color,
    frame: &ReplayFrame<'_>,
    composited_into: CompositedInto,
    start: CanvasAtStart,
    painter: &mut Painter,
    steps: &CompositeSteps,
) {
    let canvas_matrix_of_raster_pixels = start.matrix;
    let (composited_effect, frame_edge_backdrop_blurs_mirror_at) = composited_into.effect_and_frame_rect();
    let mut driver = ReplayDriver::new(
        tree,
        display_list,
        root_group_color,
        frame,
        ReplaySelection {
            skip_root_isolation_layer: true,
            composited_effect,
            frame_edge_backdrop_blurs_mirror_at,
            ..ReplaySelection::default()
        },
        start,
        painter,
    );
    let mut compositing = CompositingInsideEffects {
        driver: &mut driver,
        canvas_matrix_of_raster_pixels,
        canvas_stack_lengths_inside_entered_effects: Vec::new(),
    };
    for step in &steps.steps {
        match *step {
            CompositeStep::EnterEffect(effect) => compositing.enter_effect(effect),
            CompositeStep::LeaveEffect => compositing.leave_effect(),
            CompositeStep::PushPlaneClip { first, count } => {
                compositing.push_plane_clip(steps.plane_clip(first, count));
            }
            CompositeStep::PopPlaneClip => compositing.pop_plane_clip(),
            CompositeStep::DrawRaster {
                surface,
                source_rect,
                target_rect,
                clips,
                target_to_surface,
                opaque,
            } => compositing.draw_raster(
                surface,
                source_rect,
                target_rect,
                steps.clips_of(&clips),
                target_to_surface,
                opaque,
            ),
            CompositeStep::FillRect {
                rect,
                color,
                clips,
                rect_to_surface,
            } => compositing.fill_rect(rect, color, steps.clips_of(&clips), rect_to_surface),
            CompositeStep::ReplayRecords(span) => compositing.replay_records(span),
        }
    }
    driver.restore_canvas_stack_to_length(0);
    driver.canvas.set_matrix(&canvas_matrix_of_raster_pixels, None);
    driver.return_scratch_storage();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::commands::ContextRef;
    use crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX;
    use crate::display_list::storage::ListPosition;
    use crate::display_list::test_fixtures::fill;
    use crate::node_slot_id::NodeSlotId;
    use crate::visual_context::test_nodes;
    use crate::visual_context::test_nodes::effects;
    use crate::visual_context::{
        BackdropFilterData, BackfaceVisibilityData, ClipMode, EffectsData, MaskData, MaskLayerOrigin, SpatialData,
        TransformData, WorldTransforms,
    };
    use ak::math;
    use libgfx_rust::{
        CompositingAndBlendingOperator, CornerRadii, FloatRect, MaskKind, perspective_matrix, scale_matrix,
        translation_matrix,
    };

    #[test]
    fn a_child_stored_below_its_parent_gets_the_same_palette_entry() {
        let root = test_nodes::transform(FloatMatrix4x4::identity());
        let translated = |x: f32, y: f32| {
            SpatialData::Transform(TransformData {
                matrix: translation_matrix(x, y, 0.0),
                ..root
            })
        };
        let flipped = SpatialData::Transform(TransformData {
            matrix: scale_matrix(-1.0, 1.0, -1.0),
            ..root
        });

        let mut in_order = VisualContextTree::create(root);
        let parent = in_order.append_spatial(translated(10.0, 0.0), VISUAL_VIEWPORT_NODE_INDEX);
        let child = in_order.append_spatial(translated(0.0, 5.0), parent);
        let plane = in_order.append_spatial(flipped.clone(), child);
        let marker = in_order.append_spatial(
            SpatialData::BackfaceVisibility(BackfaceVisibilityData {
                plane_root_index: child,
                flattens_inherited_transform: false,
            }),
            plane,
        );

        let mut permuted = VisualContextTree::create(root);
        let permuted_marker = permuted.append_spatial(
            SpatialData::BackfaceVisibility(BackfaceVisibilityData {
                plane_root_index: SpatialNodeIndex(3),
                flattens_inherited_transform: false,
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let permuted_plane = permuted.append_spatial(flipped, VISUAL_VIEWPORT_NODE_INDEX);
        let permuted_child = permuted.append_spatial(translated(0.0, 5.0), VISUAL_VIEWPORT_NODE_INDEX);
        let permuted_parent = permuted.append_spatial(translated(10.0, 0.0), VISUAL_VIEWPORT_NODE_INDEX);
        permuted.spatial_nodes[permuted_marker.0 as usize].parent = permuted_plane;
        permuted.spatial_nodes[permuted_plane.0 as usize].parent = permuted_child;
        permuted.spatial_nodes[permuted_child.0 as usize].parent = permuted_parent;

        let base = scale_matrix(2.0, 2.0, 1.0);
        let in_order_palette = WorldTransforms::new(&in_order, &[], Some(base));
        let permuted_palette = WorldTransforms::new(&permuted, &[], Some(base));
        let pairs = [
            (VISUAL_VIEWPORT_NODE_INDEX, VISUAL_VIEWPORT_NODE_INDEX),
            (parent, permuted_parent),
            (child, permuted_child),
            (plane, permuted_plane),
            (marker, permuted_marker),
        ];
        let map = |index: SpatialNodeIndex| pairs.iter().find(|(original, _)| *original == index).unwrap().1;
        for (original, mapped) in pairs {
            assert_eq!(
                permuted_palette.to_root_matrix(mapped),
                in_order_palette.to_root_matrix(original)
            );
            assert_eq!(
                permuted_palette.local_matrix(mapped),
                in_order_palette.local_matrix(original)
            );
            assert_eq!(
                permuted_palette.draw_space_of(mapped),
                map(in_order_palette.draw_space_of(original))
            );
            assert_eq!(
                permuted_palette.is_backface_culled(mapped),
                in_order_palette.is_backface_culled(original)
            );
            assert_eq!(
                permuted_palette.flattens_inherited_transform_at(mapped),
                in_order_palette.flattens_inherited_transform_at(original)
            );
        }
        assert!(in_order_palette.is_backface_culled(marker));
        assert_eq!(in_order_palette.draw_space_of(marker), plane);
    }

    #[derive(Debug, PartialEq)]
    enum PainterEvent {
        SetMatrix(FloatMatrix4x4),
        PushClip(FloatRect),
        PushLayer(f32),
        Pop,
        PushPlaneClip(usize),
        Run(usize),
    }

    struct RecordingPainter {
        events: Vec<PainterEvent>,
        base_matrix: FloatMatrix4x4,
        clip_bounds: IntRect,
        layer_content_bounds: Vec<Option<FloatRect>>,
        layers_that_can_draw_directly_for_lcd_text: Vec<bool>,
        backdrop_base_colors: Vec<Color>,
        masked_layers_starting_with_backdrop: Vec<bool>,
        run_record_sizes: Vec<usize>,
        filled_rects: Vec<IntRect>,
    }

    impl RecordingPainter {
        fn new() -> Self {
            Self {
                events: Vec::new(),
                base_matrix: translation_matrix(100.0, 200.0, 0.0),
                clip_bounds: IntRect::new(i32::MIN / 2, i32::MIN / 2, i32::MAX, i32::MAX),
                layer_content_bounds: Vec::new(),
                layers_that_can_draw_directly_for_lcd_text: Vec::new(),
                backdrop_base_colors: Vec::new(),
                masked_layers_starting_with_backdrop: Vec::new(),
                run_record_sizes: Vec::new(),
                filled_rects: Vec::new(),
            }
        }

        fn start(&self) -> CanvasAtStart {
            CanvasAtStart {
                matrix: self.base_matrix,
                clip_bounds: self.clip_bounds,
            }
        }

        /// A clip that the runs at x = 999 that the tests draw lie outside of.
        fn clipping_x_999_away(mut self) -> Self {
            self.clip_bounds = IntRect::new(0, 0, 1000, 1000);
            self
        }
    }

    impl ReplayPainter for RecordingPainter {
        fn set_matrix(&mut self, matrix: &FloatMatrix4x4) {
            self.events.push(PainterEvent::SetMatrix(*matrix));
        }
        fn push_clip(&mut self, clip: &ReplayClip) {
            self.events.push(PainterEvent::PushClip(clip.rect));
        }
        fn push_clip_path(&mut self, _path: &Path, _winding_rule: WindingRule) {
            unreachable!("these tests build no clip paths");
        }
        fn push_layer(&mut self, layer: &ReplayLayer) {
            self.events.push(PainterEvent::PushLayer(layer.opacity));
            self.layer_content_bounds.push(layer.content_bounds.get());
            self.layers_that_can_draw_directly_for_lcd_text
                .push(layer.can_draw_directly_for_lcd_text);
            if layer.backdrop_filter_bytes_size != 0 {
                self.backdrop_base_colors.push(layer.backdrop_base_color);
            }
            if layer.is_masked {
                self.masked_layers_starting_with_backdrop
                    .push(layer.backdrop_filter_bytes_size != 0);
            }
        }
        fn pop(&mut self) {
            self.events.push(PainterEvent::Pop);
        }
        fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3]) {
            self.events.push(PainterEvent::PushPlaneClip(vertices.len()));
        }
        fn push_transform(&mut self, _transform: &AffineTransform) {}

        fn push_clip_path_bytes(&mut self, _path_bytes: &[u8], _winding_rule: WindingRule, _mode: ClipMode) {}

        fn play_command(&mut self, _command_type: DisplayListCommandType, _payload: &[u8]) {}
        fn fill_rect(&mut self, fill: &ResolvedFillRect) {
            self.filled_rects.push(fill.rect);
        }
        fn fill_rect_with_rounded_corners(&mut self, _fill: &ResolvedFillRectWithRoundedCorners) {}
        fn paint_scrollbar(&mut self, _scrollbar: &PresentedScrollbar) {}
        fn draw_composited_context(&mut self, _draw: &CompositedContextDraw) {}
        fn play_command_with_tile(
            &mut self,
            _command_type: DisplayListCommandType,
            _payload: &[u8],
            _tile: &TileRaster,
            _paint_tile: PaintRaster<'_, Self>,
        ) {
        }
        fn draw_vector_image_from_raster(
            &mut self,
            _placement: &VectorImagePlacement,
            _may_make_raster: bool,
            _paint_image: PaintRaster<'_, Self>,
        ) -> bool {
            true
        }
        fn draw_surface(&mut self, _draw: &SurfaceDraw) {}

        fn execute_run<'t>(
            canvas: &mut ReplayCanvas<'_, Self>,
            run_index: usize,
            records: &'t [u8],
            _context: &RecordsContext<'_, 't>,
        ) {
            canvas.painter.events.push(PainterEvent::Run(run_index));
            canvas.painter.run_record_sizes.push(records.len());
        }
    }

    fn transform(matrix: FloatMatrix4x4, sorting_context_root_index: Option<SpatialNodeIndex>) -> SpatialData {
        SpatialData::Transform(TransformData {
            sorting_context_root_index,
            ..test_nodes::transform(matrix)
        })
    }

    fn identity_tree() -> VisualContextTree {
        VisualContextTree::create(test_nodes::transform(FloatMatrix4x4::identity()))
    }

    fn clip(rect: FloatRect) -> ClipNodeData {
        test_nodes::clip(rect, ClipMode::Intersect)
    }

    fn blurring(radius: f32) -> EffectNodeData {
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: Some(std::sync::Arc::new(
                libgfx_rust::filter::Filter::blur(radius, radius, None).serialize(),
            )),
            backdrop_filter: None,
        })
    }

    fn with_backdrop_filter(filter: Vec<u8>) -> EffectNodeData {
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: None,
            backdrop_filter: Some(BackdropFilterData {
                filter: std::sync::Arc::new(filter),
                region: visible_bounds(),
                corner_radii: CornerRadii::default(),
            }),
        })
    }

    fn mask(rect: IntRect) -> EffectNodeData {
        EffectNodeData::Mask(MaskData {
            rect,
            kind: MaskKind::Alpha,
            origin: MaskLayerOrigin::CssMaskLayers,
            masks_backdrop: false,
        })
    }

    fn root_clip(tree: &mut VisualContextTree, rect: FloatRect) -> ClipNodeIndex {
        tree.append_clip(clip(rect), ClipNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX)
    }

    fn effect_under(
        tree: &mut VisualContextTree,
        data: EffectNodeData,
        parent: EffectNodeIndex,
        output_clip: ClipNodeIndex,
    ) -> EffectNodeIndex {
        tree.append_effect(data, parent, VISUAL_VIEWPORT_NODE_INDEX, output_clip)
    }

    fn run(spatial: SpatialNodeIndex, context: ContextRef, ink_bounds: IntRect) -> DisplayListCommandRun {
        DisplayListCommandRun {
            offset: 0,
            size: 0,
            context: ContextRef { spatial, ..context },
            ink_bounds,
            has_compositor_metadata: false,
        }
    }

    fn context_of(clip: ClipNodeIndex, effect: EffectNodeIndex) -> ContextRef {
        ContextRef {
            clip,
            effect,
            ..ContextRef::default()
        }
    }

    fn rotate_y(degrees: f32) -> FloatMatrix4x4 {
        let (sin, cos) = math::sincos(degrees.to_radians());
        FloatMatrix4x4 {
            elements: [
                [cos, 0.0, sin, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [-sin, 0.0, cos, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    fn visible_bounds() -> IntRect {
        IntRect::new(0, 0, 10, 10)
    }

    fn replay_test_records(records: &[u8], painter: &mut RecordingPainter) {
        let tree = identity_tree();
        let frame = ReplayFrame::unscrolled(0);
        let start = painter.start();
        replay_records(
            records,
            &RecordsContext {
                tree: &tree,
                frame: &frame,
                scrollbar_part: None,
            },
            &mut ReplayCanvas::new(painter, start),
        );
    }

    fn list_of_one_chunk(record_bytes: &[u8], runs: &[DisplayListCommandRun]) -> std::sync::Arc<DisplayListStorage> {
        DisplayListStorage::of_chunks(vec![std::sync::Arc::new(
            crate::display_list::storage::ListChunk::copied(record_bytes, runs, 0),
        )])
        .unwrap()
    }

    // Lays the runs over a record each, as a recorded list holds no run without a record.
    fn list_of_runs(runs: &[DisplayListCommandRun]) -> std::sync::Arc<DisplayListStorage> {
        let mut builder = crate::display_list::builder::DisplayListBuilder::new();
        builder.append(&fill(visible_bounds(), Color::default()), &[], ContextRef::default());
        let record = builder.bytes();
        let runs: Vec<DisplayListCommandRun> = runs
            .iter()
            .enumerate()
            .map(|(index, run)| DisplayListCommandRun {
                offset: (index * record.len()) as u32,
                size: record.len() as u32,
                ..*run
            })
            .collect();
        list_of_one_chunk(&record.repeat(runs.len()), &runs)
    }

    fn replay(tree: &VisualContextTree, runs: &[DisplayListCommandRun], painter: &mut RecordingPainter) {
        replay_display_list(
            tree,
            &list_of_runs(runs),
            Color::TRANSPARENT,
            &ReplayFrame::unscrolled(0),
            ReplaySelection::default(),
            painter.start(),
            painter,
        );
    }

    fn offscreens_and_clips_of_data(
        tree: &VisualContextTree,
        runs: &[DisplayListCommandRun],
        painter: &RecordingPainter,
    ) -> (Vec<(Option<f32>, u32)>, Vec<String>) {
        use crate::display_list::paint_data::{ClipShape, OffscreenKind, build_paint_data};
        use crate::display_list::paint_source::PaintSource;
        let list = list_of_runs(runs);
        let source = PaintSource::List {
            tree,
            display_list: &list,
            root_group_color: Color::TRANSPARENT,
            frame: ReplayFrame::unscrolled(0),
            selection: ReplaySelection::default(),
        };
        let data = build_paint_data(&source, painter.start());
        let offscreens = data
            .offscreens
            .iter()
            .map(|offscreen| match offscreen.kind {
                OffscreenKind::Layer(layer) => (Some(layer.opacity), offscreen.clip),
                _ => (None, offscreen.clip),
            })
            .collect();
        let clips = data
            .clips
            .iter()
            .map(|clip| match clip.shape {
                ClipShape::Nothing => "nothing".to_string(),
                ClipShape::Rect(rect) => format!("rect {:?} in {}", rect.rect, clip.parent),
                ClipShape::Polygon { count, .. } => format!("polygon of {count} in {}", clip.parent),
                _ => "path".to_string(),
            })
            .collect();
        (offscreens, clips)
    }

    fn replay_selection(
        tree: &VisualContextTree,
        runs: &mut [DisplayListCommandRun],
        run_size: u32,
        selection: ReplaySelection<'_>,
    ) -> RecordingPainter {
        for (index, run) in runs.iter_mut().enumerate() {
            run.offset = index as u32 * run_size;
            run.size = run_size;
        }
        let record_bytes = vec![0u8; runs.len() * run_size as usize];
        let mut painter = RecordingPainter::new();
        replay_display_list(
            tree,
            &list_of_one_chunk(&record_bytes, runs),
            Color::TRANSPARENT,
            &ReplayFrame::unscrolled(0),
            selection,
            painter.start(),
            &mut painter,
        );
        painter
            .events
            .retain(|event| !matches!(event, PainterEvent::SetMatrix(_)));
        painter
    }

    #[test]
    fn a_span_replay_plays_only_its_runs_and_enters_their_contexts_from_what_it_played() {
        let mut tree = identity_tree();
        let rect = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        let clip = root_clip(&mut tree, rect);
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let clipped = context_of(clip, EffectNodeIndex::NONE);
        let in_layer = context_of(ClipNodeIndex::NONE, layer);
        let mut runs =
            [clipped, in_layer, clipped].map(|context| run(VISUAL_VIEWPORT_NODE_INDEX, context, visible_bounds()));
        let span = |begin, end| ListSpan {
            begin: ListPosition::new(ChunkIndexInList(0), begin),
            end: ListPosition::new(ChunkIndexInList(0), end),
        };
        let spans = [span(0, 8), span(16, 24)];
        let painter = replay_selection(
            &tree,
            &mut runs,
            8,
            ReplaySelection {
                record_spans: Some(&spans),
                ..Default::default()
            },
        );
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::PushClip(rect),
                PainterEvent::Run(0),
                PainterEvent::Run(2),
                PainterEvent::Pop,
            ]
        );
    }

    #[test]
    fn a_replay_enters_and_leaves_contexts_across_chunks_as_it_does_across_runs() {
        let mut tree = identity_tree();
        let rect = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        let clip = root_clip(&mut tree, rect);
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let clipped = context_of(clip, EffectNodeIndex::NONE);
        let in_layer = context_of(ClipNodeIndex::NONE, layer);
        let mut runs = [clipped, in_layer, in_layer, clipped]
            .map(|context| run(VISUAL_VIEWPORT_NODE_INDEX, context, visible_bounds()));
        for (index, run) in runs.iter_mut().enumerate() {
            run.offset = index as u32 * 16;
            run.size = 16;
        }
        let record_bytes = vec![0u8; 64];
        let one_chunk = list_of_one_chunk(&record_bytes, &runs);
        let two_chunks = DisplayListStorage::of_chunks(vec![
            std::sync::Arc::new(crate::display_list::storage::ListChunk::copied(
                &record_bytes[..32],
                &runs[..2],
                0,
            )),
            std::sync::Arc::new(crate::display_list::storage::ListChunk::copied(
                &record_bytes[32..],
                &runs[2..],
                32,
            )),
        ])
        .unwrap();
        let events_of = |list: &DisplayListStorage, spans: Option<&[ListSpan]>| {
            let mut painter = RecordingPainter::new();
            replay_display_list(
                &tree,
                list,
                Color::TRANSPARENT,
                &ReplayFrame::unscrolled(0),
                ReplaySelection {
                    record_spans: spans,
                    ..Default::default()
                },
                painter.start(),
                &mut painter,
            );
            painter
                .events
                .retain(|event| !matches!(event, PainterEvent::SetMatrix(_)));
            (painter.events, painter.run_record_sizes)
        };
        let whole_list = events_of(&one_chunk, None);
        assert_eq!(
            whole_list.0,
            vec![
                PainterEvent::PushClip(rect),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(1),
                PainterEvent::Run(2),
                PainterEvent::Pop,
                PainterEvent::PushClip(rect),
                PainterEvent::Run(3),
                PainterEvent::Pop,
            ]
        );
        assert_eq!(events_of(&two_chunks, None), whole_list);
        // A span that starts and ends inside runs plays the same records whichever chunks hold them.
        let span = |begin: ListPosition, end: ListPosition| [ListSpan { begin, end }];
        assert_eq!(
            events_of(
                &two_chunks,
                Some(&span(
                    ListPosition::new(ChunkIndexInList(0), 24),
                    ListPosition::new(ChunkIndexInList(1), 8)
                ))
            ),
            events_of(
                &one_chunk,
                Some(&span(
                    ListPosition::new(ChunkIndexInList(0), 24),
                    ListPosition::new(ChunkIndexInList(0), 40)
                ))
            )
        );
    }

    #[test]
    fn a_span_replay_plays_the_records_of_a_run_inside_the_span() {
        let mut runs = [ClipNodeIndex::NONE, ClipNodeIndex::NONE]
            .map(|_| run(VISUAL_VIEWPORT_NODE_INDEX, ContextRef::default(), visible_bounds()));
        runs[1].context.effect = EffectNodeIndex(0);
        let mut tree = identity_tree();
        effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let spans = [ListSpan {
            begin: ListPosition::new(ChunkIndexInList(0), 8),
            end: ListPosition::new(ChunkIndexInList(0), 24),
        }];
        let painter = replay_selection(
            &tree,
            &mut runs,
            16,
            ReplaySelection {
                record_spans: Some(&spans),
                ..Default::default()
            },
        );
        assert_eq!(painter.events, vec![PainterEvent::Run(0), PainterEvent::Run(1)]);
        assert_eq!(painter.run_record_sizes, vec![8, 8]);
    }

    #[test]
    fn a_replay_that_skips_the_root_isolation_layer_pushes_only_the_layers_inside_it() {
        let mut tree = identity_tree();
        let root = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root);
        let layer = effect_under(&mut tree, effects(0.5), root, ClipNodeIndex::NONE);
        let mut runs = [root, layer].map(|effect| {
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                context_of(ClipNodeIndex::NONE, effect),
                visible_bounds(),
            )
        });
        let painter = replay_selection(
            &tree,
            &mut runs,
            8,
            ReplaySelection {
                skip_root_isolation_layer: true,
                ..Default::default()
            },
        );
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::Run(0),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(1),
                PainterEvent::Pop,
            ]
        );
    }

    #[test]
    fn only_the_plain_root_layer_of_an_lcd_presentation_can_draw_directly() {
        let mut tree = identity_tree();
        let root = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root);
        let nested = effect_under(&mut tree, effects(0.5), root, ClipNodeIndex::NONE);
        let runs = [root, nested].map(|effect| {
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                context_of(ClipNodeIndex::NONE, effect),
                visible_bounds(),
            )
        });

        let white = Color::from_rgb(255, 255, 255);
        for (color, allows_lcd_text, expected) in [
            (white, true, [true, false]),
            (white, false, [false, false]),
            (Color::TRANSPARENT, true, [true, false]),
        ] {
            let mut painter = RecordingPainter::new();
            replay_display_list(
                &tree,
                &list_of_runs(&runs),
                color,
                &ReplayFrame::unscrolled(0),
                ReplaySelection {
                    allows_lcd_text,
                    ..Default::default()
                },
                painter.start(),
                &mut painter,
            );
            assert_eq!(painter.layers_that_can_draw_directly_for_lcd_text, expected);
        }
    }

    fn append_group_holding_a_fill(builder: &mut crate::display_list::builder::DisplayListBuilder, rect: IntRect) {
        let group = builder.begin_group::<DrawIsolatedGroup>(Vec::new());
        builder.append(&fill(rect, Color::default()), &[], ContextRef::default());
        let content = builder.group_content_span(&group);
        builder.finish_group(
            group,
            &DrawIsolatedGroup {
                clip_rect: rect.to_float(),
                content,
                mask: crate::display_list::commands::DisplayListDataSpan::default(),
                filter: crate::display_list::commands::DisplayListDataSpan::default(),
                opacity: 1.0,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                mask_kind: MaskKind::Alpha,
            },
            ContextRef::default(),
        );
    }

    #[test]
    fn a_group_outside_the_painter_clip_is_culled_with_its_nested_records() {
        let clipped_away = IntRect::new(999, 0, 10, 10);
        let visible = IntRect::new(0, 0, 10, 10);
        let mut builder = crate::display_list::builder::DisplayListBuilder::new();
        append_group_holding_a_fill(&mut builder, clipped_away);
        append_group_holding_a_fill(&mut builder, visible);
        let mut painter = RecordingPainter::new().clipping_x_999_away();
        replay_test_records(builder.bytes(), &mut painter);
        let layers_pushed_for_groups = painter
            .events
            .iter()
            .filter(|event| matches!(event, PainterEvent::PushLayer(_)))
            .count();
        assert_eq!(layers_pushed_for_groups, 1);
        assert_eq!(painter.filled_rects, vec![visible]);
    }

    #[test]
    fn a_plain_record_outside_the_painter_clip_still_plays() {
        let clipped_away = IntRect::new(999, 0, 10, 10);
        let mut builder = crate::display_list::builder::DisplayListBuilder::new();
        builder.append(&fill(clipped_away, Color::default()), &[], ContextRef::default());
        let mut painter = RecordingPainter::new().clipping_x_999_away();
        replay_test_records(builder.bytes(), &mut painter);
        assert_eq!(painter.filled_rects, vec![clipped_away]);
    }

    #[test]
    fn runs_sharing_a_stack_prefix_push_it_once_and_keep_the_matrix_that_a_pop_restores() {
        let mut tree = identity_tree();
        let clip_node = root_clip(&mut tree, FloatRect::new(1.0, 2.0, 3.0, 4.0));
        let clip_context = context_of(clip_node, EffectNodeIndex::NONE);
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, clip_node);
        let layer_context = context_of(clip_node, layer);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, clip_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, layer_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, clip_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(FloatRect::new(1.0, 2.0, 3.0, 4.0)),
                PainterEvent::Run(0),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Run(2),
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn a_run_under_an_empty_effective_clip_touches_nothing() {
        let mut tree = identity_tree();
        let empty_clip = root_clip(&mut tree, FloatRect::default());
        let empty_context = context_of(empty_clip, EffectNodeIndex::NONE);
        let empty_mask = effect_under(
            &mut tree,
            mask(IntRect::default()),
            EffectNodeIndex::NONE,
            ClipNodeIndex::NONE,
        );
        let empty_mask_context = context_of(ClipNodeIndex::NONE, empty_mask);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, empty_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, empty_mask_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(painter.events, vec![PainterEvent::SetMatrix(base)]);
    }

    #[test]
    fn a_fully_clipped_layer_is_culled_and_the_next_run_pushes_the_stack_again() {
        let mut tree = identity_tree();
        let clip_node = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 50.0, 50.0));
        let off_screen_layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, clip_node);
        let layer = effect_under(&mut tree, effects(0.25), EffectNodeIndex::NONE, clip_node);
        let context_in = |effect| context_of(clip_node, effect);
        let off_screen = IntRect::new(999, 0, 10, 10);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, context_in(off_screen_layer), off_screen),
            run(VISUAL_VIEWPORT_NODE_INDEX, context_in(layer), visible_bounds()),
        ];
        let mut painter = RecordingPainter::new().clipping_x_999_away();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::Pop,
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::PushLayer(0.25),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
        let (offscreens, clips) = offscreens_and_clips_of_data(&tree, &runs, &painter);
        assert_eq!(offscreens, vec![(Some(0.25), 1)]);
        assert_eq!(
            clips[1],
            format!("rect {:?} in 0", FloatRect::new(0.0, 0.0, 50.0, 50.0))
        );
    }

    #[test]
    fn a_layer_too_wide_for_device_pixel_bounds_is_not_culled_where_its_runs_are_on_the_canvas() {
        let mut tree = identity_tree();
        let far_left = tree.append_spatial(
            transform(translation_matrix(-4.0e9, 0.0, 0.0), None),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let layer_context = context_of(ClipNodeIndex::NONE, layer);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, layer_context, visible_bounds()),
            run(far_left, layer_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        assert!(painter.events.contains(&PainterEvent::PushLayer(0.5)));
        assert!(painter.events.contains(&PainterEvent::Run(0)));
        assert!(!painter.events.contains(&PainterEvent::Run(1)));
    }

    #[test]
    fn a_layer_whose_blur_reaches_the_clip_is_not_culled_by_its_unblurred_content() {
        let mut tree = identity_tree();
        let clip_node = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 50.0, 50.0));
        let blur = effect_under(&mut tree, blurring(2.0), EffectNodeIndex::NONE, clip_node);
        let blur_context = context_of(clip_node, blur);
        let runs = [run(
            VISUAL_VIEWPORT_NODE_INDEX,
            blur_context,
            IntRect::new(52, 0, 10, 10),
        )];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        // Inside the layer the bounds of the clip grow by what the blur reads, so the run is not culled either.
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::PushLayer(1.0),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    fn effect_context(effect: EffectNodeIndex) -> ContextRef {
        context_of(ClipNodeIndex::NONE, effect)
    }

    fn inflated_by_margin(rect: FloatRect, margin: f32) -> FloatRect {
        FloatRect::new(
            rect.x - margin,
            rect.y - margin,
            rect.width + 2.0 * margin,
            rect.height + 2.0 * margin,
        )
    }

    #[test]
    fn a_layer_is_bounded_by_everything_drawn_into_it() {
        let mut tree = identity_tree();
        let outer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let blur = effect_under(&mut tree, blurring(1.0), outer, ClipNodeIndex::NONE);
        let runs = [
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                effect_context(blur),
                IntRect::new(0, 0, 10, 10),
            ),
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                effect_context(outer),
                IntRect::new(20, 5, 10, 10),
            ),
        ];
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.layer_content_bounds,
            [
                Some(inflated_by_margin(FloatRect::new(-3.0, -3.0, 33.0, 18.0), 2.0)),
                Some(inflated_by_margin(FloatRect::new(0.0, 0.0, 10.0, 10.0), 2.0)),
            ]
        );
    }

    #[test]
    fn a_scaled_layer_widens_its_margin_to_keep_two_device_pixels() {
        let mut tree = identity_tree();
        let half = tree.append_spatial(transform(scale_matrix(0.5, 0.5, 1.0), None), VISUAL_VIEWPORT_NODE_INDEX);
        let double = tree.append_spatial(transform(scale_matrix(4.0, 4.0, 1.0), None), half);
        let layer = tree.append_effect(effects(0.5), EffectNodeIndex::NONE, half, ClipNodeIndex::NONE);
        let runs = [run(double, effect_context(layer), IntRect::new(0, 0, 10, 10))];
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.layer_content_bounds,
            [Some(inflated_by_margin(FloatRect::new(0.0, 0.0, 40.0, 40.0), 4.0))]
        );
    }

    fn assert_layer_bounds_are_approximately(layer_content_bounds: &[Option<FloatRect>], expected: &[FloatRect]) {
        assert_eq!(layer_content_bounds.len(), expected.len(), "{layer_content_bounds:?}");
        let edges = |rect: FloatRect| [rect.x, rect.y, rect.right(), rect.bottom()];
        for (bounds, expected) in layer_content_bounds.iter().zip(expected) {
            let bounds = bounds.unwrap_or_else(|| panic!("a layer has no bounds, not {expected:?}"));
            for (edge, expected_edge) in edges(bounds).into_iter().zip(edges(*expected)) {
                assert!((edge - expected_edge).abs() < 0.001, "{bounds:?} is not {expected:?}");
            }
        }
    }

    #[test]
    fn a_layer_over_or_in_a_tilted_space_is_bounded_where_its_content_projects() {
        let mut tree = identity_tree();
        let tilted = tree.append_spatial(transform(rotate_y(60.0), None), VISUAL_VIEWPORT_NODE_INDEX);
        let flat_layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let tilted_layer = tree.append_effect(effects(0.5), EffectNodeIndex::NONE, tilted, ClipNodeIndex::NONE);
        let runs = [
            run(tilted, effect_context(flat_layer), IntRect::new(0, 0, 10, 10)),
            run(tilted, effect_context(tilted_layer), IntRect::new(0, 0, 10, 10)),
        ];
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        assert_layer_bounds_are_approximately(
            &painter.layer_content_bounds,
            &[
                inflated_by_margin(FloatRect::new(0.0, 0.0, 5.0, 10.0), 2.0),
                FloatRect::new(-4.0, -2.0, 18.0, 14.0),
            ],
        );
    }

    #[test]
    fn a_layer_whose_content_lies_partly_behind_the_eye_has_no_bounds() {
        let mut tree = identity_tree();
        let tilted = tree.append_spatial(
            transform(perspective_matrix(100.0).multiplied(rotate_y(60.0)), None),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let flat_layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let tilted_layer = tree.append_effect(effects(0.5), EffectNodeIndex::NONE, tilted, ClipNodeIndex::NONE);
        let runs = [
            run(tilted, effect_context(flat_layer), IntRect::new(-1000, 0, 2000, 10)),
            run(tilted, effect_context(tilted_layer), IntRect::new(-1000, 0, 2000, 10)),
        ];
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        assert_eq!(painter.layer_content_bounds, [None, None]);
    }

    #[test]
    fn mask_effects_pop_with_their_effect_index() {
        let mut tree = identity_tree();
        let mask_effect = effect_under(
            &mut tree,
            mask(IntRect::new(0, 0, 20, 20)),
            EffectNodeIndex::NONE,
            ClipNodeIndex::NONE,
        );
        let mask_context = context_of(ClipNodeIndex::NONE, mask_effect);
        let runs = [run(VISUAL_VIEWPORT_NODE_INDEX, mask_context, visible_bounds())];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        let mask_rect = FloatRect::new(0.0, 0.0, 20.0, 20.0);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(mask_rect),
                PainterEvent::PushLayer(1.0),
                PainterEvent::Run(0),
                PainterEvent::PushLayer(1.0),
                PainterEvent::PushClip(mask_rect),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn an_escaping_absolute_child_under_an_opacity_layer_pushes_the_layer_once() {
        let mut tree = identity_tree();
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let overflow_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 100.0, 100.0));
        let normal_context = context_of(overflow_clip, layer);
        let escaping_context = context_of(ClipNodeIndex::NONE, layer);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, normal_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, escaping_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, normal_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushLayer(0.5),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 100.0, 100.0)),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::Run(1),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 100.0, 100.0)),
                PainterEvent::Run(2),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
        let (offscreens, _) = offscreens_and_clips_of_data(&tree, &runs, &painter);
        assert_eq!(offscreens, vec![(Some(0.5), 0)]);
    }

    #[test]
    fn a_layer_nothing_escapes_is_entered_inside_the_clips_its_contexts_share() {
        let mut tree = identity_tree();
        let outer_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 100.0, 100.0));
        let inner_clip = tree.append_clip(
            clip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
            outer_clip,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, outer_clip);
        let nested = effect_under(&mut tree, effects(0.25), layer, inner_clip);
        let outer_context = context_of(outer_clip, layer);
        let nested_context = context_of(inner_clip, nested);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, outer_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, nested_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 100.0, 100.0)),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(0),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::PushLayer(0.25),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn a_clip_inside_a_layer_is_re_pushed_when_switching_chains_without_popping_the_layer() {
        let mut tree = identity_tree();
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let own_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 10.0, 10.0));
        let escaping_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 20.0, 20.0));
        let own_context = context_of(own_clip, layer);
        let escaping_context = context_of(escaping_clip, layer);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, own_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, escaping_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, own_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushLayer(0.5),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 10.0, 10.0)),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 20.0, 20.0)),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 10.0, 10.0)),
                PainterEvent::Run(2),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn switching_clip_depths_inside_one_effect_keeps_the_layer_and_its_output_clip() {
        let mut tree = identity_tree();
        let outer_rect = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        let common_rect = FloatRect::new(0.0, 0.0, 90.0, 90.0);
        let deep_rect = FloatRect::new(0.0, 0.0, 80.0, 80.0);
        let other_rect = FloatRect::new(0.0, 0.0, 70.0, 70.0);
        let outer = root_clip(&mut tree, outer_rect);
        let common = tree.append_clip(clip(common_rect), outer, VISUAL_VIEWPORT_NODE_INDEX);
        let deep = tree.append_clip(clip(deep_rect), common, VISUAL_VIEWPORT_NODE_INDEX);
        let other = tree.append_clip(clip(other_rect), outer, VISUAL_VIEWPORT_NODE_INDEX);
        let effect = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, outer);
        let runs = [deep, other, outer, common]
            .map(|clip| run(VISUAL_VIEWPORT_NODE_INDEX, context_of(clip, effect), visible_bounds()));
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        let events: Vec<_> = painter
            .events
            .into_iter()
            .filter(|event| !matches!(event, PainterEvent::SetMatrix(_)))
            .collect();
        assert_eq!(
            events,
            vec![
                PainterEvent::PushClip(outer_rect),
                PainterEvent::PushLayer(0.5),
                PainterEvent::PushClip(common_rect),
                PainterEvent::PushClip(deep_rect),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::PushClip(other_rect),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Run(2),
                PainterEvent::PushClip(common_rect),
                PainterEvent::Run(3),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
            ]
        );
    }

    #[test]
    fn a_later_clip_escape_keeps_the_opacity_group_open() {
        let mut tree = identity_tree();
        let rect = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        let overflow_clip = root_clip(&mut tree, rect);
        let effect = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let runs = [overflow_clip, ClipNodeIndex::NONE]
            .map(|clip| run(VISUAL_VIEWPORT_NODE_INDEX, context_of(clip, effect), visible_bounds()));
        let mut painter = RecordingPainter::new();
        replay(&tree, &runs, &mut painter);
        let events: Vec<_> = painter
            .events
            .into_iter()
            .filter(|event| !matches!(event, PainterEvent::SetMatrix(_)))
            .collect();
        assert_eq!(
            events,
            vec![
                PainterEvent::PushLayer(0.5),
                PainterEvent::PushClip(rect),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::Run(1),
                PainterEvent::Pop,
            ]
        );
    }

    #[test]
    fn a_mask_nested_in_a_layer_pops_once_with_its_effect_index() {
        let mut tree = identity_tree();
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let overflow_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 100.0, 100.0));
        let mask_effect = effect_under(&mut tree, mask(IntRect::new(0, 0, 20, 20)), layer, ClipNodeIndex::NONE);
        let layer_context = context_of(overflow_clip, layer);
        let masked_context = context_of(overflow_clip, mask_effect);
        let escaping_masked_context = context_of(ClipNodeIndex::NONE, mask_effect);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, layer_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, masked_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, escaping_masked_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, layer_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        let overflow = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        let mask_rect = FloatRect::new(0.0, 0.0, 20.0, 20.0);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushLayer(0.5),
                PainterEvent::PushClip(overflow),
                PainterEvent::Run(0),
                PainterEvent::Pop,
                PainterEvent::PushClip(mask_rect),
                PainterEvent::PushLayer(1.0),
                PainterEvent::PushClip(overflow),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Run(2),
                PainterEvent::PushLayer(1.0),
                PainterEvent::PushClip(mask_rect),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::PushClip(overflow),
                PainterEvent::Run(3),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn a_mask_draws_only_the_backdrop_of_an_effect_its_list_draws_into() {
        let mut tree = identity_tree();
        let root = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root);
        let mask_drawing_backdrop = effect_under(
            &mut tree,
            EffectNodeData::Mask(MaskData {
                rect: visible_bounds(),
                kind: MaskKind::Alpha,
                origin: MaskLayerOrigin::CssMaskLayers,
                masks_backdrop: true,
            }),
            root,
            ClipNodeIndex::NONE,
        );
        let box_with_blurred_backdrop = effect_under(
            &mut tree,
            with_backdrop_filter(libgfx_rust::filter::Filter::blur(2.0, 2.0, None).serialize()),
            mask_drawing_backdrop,
            ClipNodeIndex::NONE,
        );
        let run_in = |effect| {
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                context_of(ClipNodeIndex::NONE, effect),
                visible_bounds(),
            )
        };

        // A list from another process can draw under the mask and nothing inside the box.
        let mut painter = RecordingPainter::new();
        replay(&tree, &[run_in(mask_drawing_backdrop)], &mut painter);
        assert!(painter.events.contains(&PainterEvent::Run(0)));
        assert_eq!(painter.masked_layers_starting_with_backdrop, vec![false]);

        let runs = [run_in(box_with_blurred_backdrop)];
        let mut painter = RecordingPainter::new();
        let mut steps = CompositeSteps::default();
        steps.enter_effect(mask_drawing_backdrop);
        steps.leave_effect();
        composite_inside_effects(
            &tree,
            &list_of_runs(&runs),
            Color::TRANSPARENT,
            &ReplayFrame::unscrolled(0),
            CompositedInto::SurfaceOfFrame,
            painter.start(),
            &mut painter,
            &steps,
        );
        assert_eq!(painter.masked_layers_starting_with_backdrop, vec![true]);
    }

    #[test]
    fn a_layer_carries_its_backdrop_filter() {
        let filter = std::sync::Arc::new(vec![1, 2, 3]);
        let region = IntRect::new(1, 2, 30, 40);
        let radii = CornerRadii::uniform(5);
        let with_backdrop = EffectsData {
            isolation: false,
            opacity: 0.5,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: None,
            backdrop_filter: Some(BackdropFilterData {
                filter: filter.clone(),
                region,
                corner_radii: radii,
            }),
        };
        let layer = replay_layer_of(&with_backdrop, 3, None);
        assert_eq!(layer.opacity, 0.5);
        assert_eq!(layer.backdrop_filter_bytes, filter.as_ptr());
        assert_eq!(layer.backdrop_filter_bytes_size, 3);
        assert_eq!(layer.backdrop_region, region);
        assert_eq!(layer.backdrop_corner_radii, radii);
        assert_eq!(layer.filter_cache_key, 3);

        let EffectNodeData::Effects(without_backdrop) = effects(0.5) else {
            unreachable!()
        };
        let layer = replay_layer_of(&without_backdrop, 4, None);
        assert!(layer.backdrop_filter_bytes.is_null());
        assert_eq!(layer.backdrop_filter_bytes_size, 0);
        assert_eq!(layer.backdrop_region, IntRect::default());
    }

    #[test]
    fn only_a_backdrop_whose_backdrop_root_is_the_root_isolation_effect_reads_the_root_group_color() {
        let mut tree = identity_tree();
        let root = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root);
        let will_change_without_layer = effect_under(&mut tree, effects(1.0), root, ClipNodeIndex::NONE);
        let backdrop = || with_backdrop_filter(vec![1]);
        let in_root = effect_under(&mut tree, backdrop(), root, ClipNodeIndex::NONE);
        let in_will_change = effect_under(&mut tree, backdrop(), will_change_without_layer, ClipNodeIndex::NONE);
        let runs = [in_root, in_will_change].map(|effect| {
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                context_of(ClipNodeIndex::NONE, effect),
                visible_bounds(),
            )
        });
        let white = Color::from_rgb(255, 255, 255);
        let mut painter = RecordingPainter::new();
        replay_display_list(
            &tree,
            &list_of_runs(&runs),
            white,
            &ReplayFrame::unscrolled(0),
            ReplaySelection::default(),
            painter.start(),
            &mut painter,
        );
        assert_eq!(painter.backdrop_base_colors, vec![white, Color::TRANSPARENT]);
    }

    #[test]
    fn a_replay_that_composites_nothing_left_out_is_not_culled_by_an_empty_clip_it_leaves_out() {
        let mut tree = identity_tree();
        let empty_clip = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 0.0, 0.0));
        let context = ContextRef {
            clip: empty_clip,
            ..ContextRef::default()
        };
        let list = list_of_runs(&[run(VISUAL_VIEWPORT_NODE_INDEX, context, visible_bounds())]);
        let clips_left_out = [true];
        let replays_the_run = |composites_nothing_left_out| {
            let mut painter = RecordingPainter::new();
            replay_display_list(
                &tree,
                &list,
                Color::TRANSPARENT,
                &ReplayFrame::unscrolled(0),
                ReplaySelection {
                    clips_left_to_composite: Some(&clips_left_out),
                    composites_nothing_left_out,
                    ..ReplaySelection::default()
                },
                painter.start(),
                &mut painter,
            );
            painter.events.iter().any(|event| matches!(event, PainterEvent::Run(_)))
        };
        assert!(!replays_the_run(false));
        assert!(replays_the_run(true));
    }

    #[test]
    fn a_replay_inside_a_composited_effect_leaves_out_the_effect_and_those_around_it() {
        let mut tree = identity_tree();
        let root = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root);
        let backdrop = || with_backdrop_filter(vec![1]);
        let composited_box = effect_under(&mut tree, backdrop(), root, ClipNodeIndex::NONE);
        let other_box = effect_under(&mut tree, backdrop(), root, ClipNodeIndex::NONE);
        let runs = [composited_box, other_box].map(|effect| {
            run(
                VISUAL_VIEWPORT_NODE_INDEX,
                context_of(ClipNodeIndex::NONE, effect),
                visible_bounds(),
            )
        });
        let white = Color::from_rgb(255, 255, 255);
        let mut painter = RecordingPainter::new();
        replay_display_list(
            &tree,
            &list_of_runs(&runs),
            white,
            &ReplayFrame::unscrolled(0),
            ReplaySelection {
                composited_effect: Some(composited_box),
                ..ReplaySelection::default()
            },
            painter.start(),
            &mut painter,
        );
        // The composited box and the root isolation layer get plain layers standing in for theirs, and only the other
        // box reads a backdrop.
        assert_eq!(
            painter
                .events
                .iter()
                .filter(|event| matches!(event, PainterEvent::PushLayer(_)))
                .count(),
            3
        );
        assert_eq!(painter.backdrop_base_colors, vec![white]);
    }

    #[test]
    fn a_background_color_animation_marker_pushes_nothing_and_keeps_the_matrix() {
        let mut tree = identity_tree();
        let layer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let marker = effect_under(
            &mut tree,
            EffectNodeData::BackgroundColorAnimation,
            layer,
            ClipNodeIndex::NONE,
        );
        let layer_context = context_of(ClipNodeIndex::NONE, layer);
        let marker_context = context_of(ClipNodeIndex::NONE, marker);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, marker_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, layer_context, visible_bounds()),
            run(VISUAL_VIEWPORT_NODE_INDEX, marker_context, visible_bounds()),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(0),
                PainterEvent::Run(1),
                PainterEvent::Run(2),
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn culling_the_second_of_two_new_layers_unwinds_to_the_shared_prefix() {
        let mut tree = identity_tree();
        let clip_node = root_clip(&mut tree, FloatRect::new(0.0, 0.0, 50.0, 50.0));
        let outer = effect_under(&mut tree, effects(0.5), EffectNodeIndex::NONE, clip_node);
        let inner = effect_under(&mut tree, effects(0.25), outer, clip_node);
        let context_in = |effect| context_of(clip_node, effect);
        let off_screen = IntRect::new(999, 0, 10, 10);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, context_in(inner), off_screen),
            run(VISUAL_VIEWPORT_NODE_INDEX, context_in(outer), visible_bounds()),
        ];
        let mut painter = RecordingPainter::new().clipping_x_999_away();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base),
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::PushClip(FloatRect::new(0.0, 0.0, 50.0, 50.0)),
                PainterEvent::PushLayer(0.5),
                PainterEvent::Run(1),
                PainterEvent::Pop,
                PainterEvent::Pop,
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn runs_on_a_culled_back_face_are_skipped_and_scroll_offsets_enter_the_palette() {
        let mut tree = identity_tree();
        let flipped = tree.append_spatial(
            transform(scale_matrix(-1.0, 1.0, -1.0), None),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let marker = tree.append_spatial(
            SpatialData::BackfaceVisibility(BackfaceVisibilityData {
                plane_root_index: VISUAL_VIEWPORT_NODE_INDEX,
                flattens_inherited_transform: false,
            }),
            flipped,
        );
        let scroll_node = tree.append_spatial(
            SpatialData::Scroll(crate::visual_context::ScrollData {
                state_slot: crate::visual_context::scroll_state::NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let runs = [
            run(marker, ContextRef::default(), visible_bounds()),
            run(scroll_node, ContextRef::default(), visible_bounds()),
        ];
        let mut scroll_offsets = vec![FloatPoint::default(); 4];
        scroll_offsets[scroll_node.0 as usize] = FloatPoint { x: 0.0, y: -30.7 };
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay_display_list(
            &tree,
            &list_of_runs(&runs),
            Color::TRANSPARENT,
            &ReplayFrame {
                scroll_offsets: &scroll_offsets,
                ..ReplayFrame::unscrolled(0)
            },
            ReplaySelection::default(),
            painter.start(),
            &mut painter,
        );
        assert_eq!(
            painter.events,
            vec![
                PainterEvent::SetMatrix(base.multiplied(translation_matrix(0.0, -31.0, 0.0))),
                PainterEvent::Run(1),
                PainterEvent::SetMatrix(base),
            ]
        );
    }

    #[test]
    fn intersecting_planes_of_a_sorting_context_replay_under_plane_clips() {
        let mut tree = identity_tree();
        let context_root = tree.append_spatial(transform(FloatMatrix4x4::identity(), None), VISUAL_VIEWPORT_NODE_INDEX);
        let first_plane = tree.append_spatial(transform(rotate_y(45.0), Some(context_root)), context_root);
        let second_plane = tree.append_spatial(transform(rotate_y(-45.0), Some(context_root)), context_root);
        let plane_bounds = IntRect::new(-50, -50, 100, 100);
        let runs = [
            run(first_plane, ContextRef::default(), plane_bounds),
            run(second_plane, ContextRef::default(), plane_bounds),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        let plane_clip_pushes = painter
            .events
            .iter()
            .filter(|event| matches!(event, PainterEvent::PushPlaneClip(_)))
            .count();
        let pops = painter
            .events
            .iter()
            .filter(|event| **event == PainterEvent::Pop)
            .count();
        let executed_runs = painter
            .events
            .iter()
            .filter(|event| matches!(event, PainterEvent::Run(_)))
            .count();
        assert!(plane_clip_pushes > 0);
        assert_eq!(pops, plane_clip_pushes);
        assert!(executed_runs >= runs.len());
        assert_eq!(painter.events.last(), Some(&PainterEvent::SetMatrix(base)));
        let (_, clips) = offscreens_and_clips_of_data(&tree, &runs, &painter);
        let polygons = clips.iter().filter(|clip| clip.starts_with("polygon")).count();
        assert_eq!(polygons, plane_clip_pushes);
    }

    #[test]
    fn rasters_of_planes_are_composited_back_to_front_and_cut_where_planes_cross() {
        let mut tree = identity_tree();
        let context_root = tree.append_spatial(transform(FloatMatrix4x4::identity(), None), VISUAL_VIEWPORT_NODE_INDEX);
        let plane_at_depth = |tree: &mut VisualContextTree, depth: f32| {
            tree.append_spatial(
                transform(libgfx_rust::translation_matrix(0.0, 0.0, depth), Some(context_root)),
                context_root,
            )
        };
        let near = plane_at_depth(&mut tree, 10.0);
        let far = plane_at_depth(&mut tree, -10.0);
        let turned = tree.append_spatial(transform(rotate_y(45.0), Some(context_root)), context_root);
        let bounds = IntRect::new(-50, -50, 100, 100);
        let runs = [run(near, ContextRef::default(), bounds)];
        let order_and_plane_clip_count = |planes: &[(SpatialNodeIndex, IntRect)]| {
            let mut painter = RecordingPainter::new();
            let mut order = Vec::new();
            let mut compositing = CompositeSteps::default();
            let plan = PlaneGeometry::new(&tree, &[], painter.start().matrix).depth_sorted_plan_of_planes(planes);
            for step in plan.steps {
                match step {
                    DepthSortedReplayStep::RunSpan { first_run, run_count } => {
                        order.extend(first_run as usize..(first_run + run_count) as usize);
                    }
                    DepthSortedReplayStep::PushPlaneClip {
                        vertex_offset,
                        vertex_count,
                    } => compositing.push_plane_clip(
                        &plan.vertices[vertex_offset as usize..(vertex_offset + vertex_count) as usize],
                    ),
                    DepthSortedReplayStep::PopPlaneClip => compositing.pop_plane_clip(),
                }
            }
            let source = crate::display_list::paint_source::PaintSource::Composite {
                tree: &tree,
                display_list: &list_of_runs(&runs),
                root_group_color: Color::TRANSPARENT,
                frame: ReplayFrame::unscrolled(0),
                composited_into: CompositedInto::SurfaceOfFrame,
                steps: &compositing,
            };
            let data = crate::display_list::paint_data::build_paint_data(&source, painter.start());
            crate::display_list::paint_source::play_paint_source(&source, painter.start(), &mut painter);
            let plane_clip_count = painter
                .events
                .iter()
                .filter(|event| matches!(event, PainterEvent::PushPlaneClip(_)))
                .count();
            assert_eq!(
                plane_clip_count,
                data.clips
                    .iter()
                    .filter(|clip| matches!(clip.shape, crate::display_list::paint_data::ClipShape::Polygon { .. }))
                    .count()
            );
            (order, plane_clip_count)
        };
        assert_eq!(
            order_and_plane_clip_count(&[(near, bounds), (far, bounds)]),
            (vec![1, 0], 0)
        );
        let (order, plane_clip_count) = order_and_plane_clip_count(&[(near, bounds), (turned, bounds)]);
        assert!(plane_clip_count > 0);
        assert!(order.len() > 2);
    }

    #[test]
    fn plane_clips_unwind_to_the_root_isolation_layer() {
        let mut tree = identity_tree();
        let root_layer = effect_under(&mut tree, effects(1.0), EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        tree.root_isolation_effect = Some(root_layer);
        let clip_node = root_clip(&mut tree, FloatRect::new(-100.0, -100.0, 300.0, 300.0));
        let clipped_context = context_of(clip_node, root_layer);
        let context_root = tree.append_spatial(transform(FloatMatrix4x4::identity(), None), VISUAL_VIEWPORT_NODE_INDEX);
        let first_plane = tree.append_spatial(transform(rotate_y(45.0), Some(context_root)), context_root);
        let second_plane = tree.append_spatial(transform(rotate_y(-45.0), Some(context_root)), context_root);
        let plane_bounds = IntRect::new(-50, -50, 100, 100);
        let runs = [
            run(first_plane, clipped_context, plane_bounds),
            run(second_plane, clipped_context, plane_bounds),
        ];
        let mut painter = RecordingPainter::new();
        let base = painter.base_matrix;
        replay(&tree, &runs, &mut painter);
        let layer_pushes = painter
            .events
            .iter()
            .filter(|event| matches!(event, PainterEvent::PushLayer(_)))
            .count();
        assert_eq!(layer_pushes, 1);
        let mut depth = 0i32;
        let mut plane_clip_pushes = 0;
        for event in &painter.events {
            match event {
                PainterEvent::PushPlaneClip(_) => {
                    assert_eq!(depth, 1, "a plane clip is pushed right above the root layer");
                    plane_clip_pushes += 1;
                    depth += 1;
                }
                PainterEvent::PushClip(_) | PainterEvent::PushLayer(_) => depth += 1,
                PainterEvent::Pop => depth -= 1,
                _ => {}
            }
        }
        assert!(plane_clip_pushes > 0);
        assert_eq!(depth, 0);
        assert_eq!(painter.events.last(), Some(&PainterEvent::SetMatrix(base)));
    }

    #[test]
    fn rasters_drawn_at_a_fraction_of_a_pixel_or_scaled_are_filtered() {
        assert!(matrix_translates_by_whole_device_pixels(&FloatMatrix4x4::identity()));
        assert!(matrix_translates_by_whole_device_pixels(&translation_matrix(
            3.0, -4.0, 0.0
        )));
        assert!(!matrix_translates_by_whole_device_pixels(&translation_matrix(
            0.5, 0.0, 0.0
        )));
        assert!(!matrix_translates_by_whole_device_pixels(&scale_matrix(2.0, 2.0, 1.0)));
    }

    fn size(width: i32, height: i32) -> IntSize {
        IntSize { width, height }
    }

    #[test]
    fn a_raster_at_the_scale_of_the_canvas_is_not_magnified() {
        let at = |scale: f32| translation_matrix(10.0, 20.0, 0.0).multiplied(scale_matrix(scale, scale, 1.0));
        // A recorded size rounded from the size the image is drawn at stays at 1.
        assert_eq!(raster_scale_to_show(&at(1.0), 100.4, 50.0, size(100, 50)), 1);
        assert_eq!(raster_scale_to_show(&at(1.0), 100.0, 50.0, size(100, 50)), 1);
        assert_eq!(raster_scale_to_show(&at(0.5), 100.0, 50.0, size(100, 50)), 1);
        assert_eq!(raster_scale_to_show(&at(2.0), 100.4, 50.0, size(100, 50)), 2);
        assert_eq!(raster_scale_to_show(&at(3.0), 100.0, 50.0, size(100, 50)), 4);
        assert_eq!(raster_scale_to_show(&at(4.0), 100.0, 50.0, size(100, 50)), 4);
        assert_eq!(raster_scale_to_show(&at(8.0), 100.4, 50.0, size(100, 50)), 8);
        assert_eq!(raster_scale_to_show(&at(32.0), 100.0, 50.0, size(100, 50)), 8);
        // The axis that the canvas magnifies most decides.
        assert_eq!(
            raster_scale_to_show(&scale_matrix(1.0, 4.0, 1.0), 100.0, 50.0, size(100, 50)),
            4
        );
        // Content recorded at the scale of a transform above it is drawn at that scale already.
        assert_eq!(raster_scale_to_show(&at(2.0), 50.0, 25.0, size(100, 50)), 1);
        assert_eq!(raster_scale_to_show(&at(4.0), 50.0, 25.0, size(100, 50)), 2);
    }

    #[test]
    fn a_raster_that_the_canvas_does_not_only_scale_and_move_stays_at_its_recorded_size() {
        let rotated = scale_matrix(4.0, 4.0, 1.0).multiplied(libgfx_rust::rotation_matrix(
            [0.0, 0.0, 1.0],
            std::f32::consts::FRAC_PI_4,
        ));
        assert_eq!(raster_scale_to_show(&rotated, 100.0, 50.0, size(100, 50)), 1);
        assert_eq!(
            raster_scale_to_show(&scale_matrix(-4.0, 4.0, 1.0), 100.0, 50.0, size(100, 50)),
            1
        );
        assert_eq!(
            raster_scale_to_show(
                &perspective_matrix(100.0).multiplied(scale_matrix(4.0, 4.0, 1.0)),
                100.0,
                50.0,
                size(100, 50)
            ),
            1
        );
        assert_eq!(
            raster_scale_to_show(&scale_matrix(4.0, 4.0, 1.0), 100.0, 50.0, size(0, 50)),
            1
        );
    }

    #[test]
    fn a_repeated_tile_is_rastered_at_a_lower_scale_where_it_would_not_fit_in_one_surface() {
        let at_8 = scale_matrix(8.0, 8.0, 1.0);
        assert_eq!(raster_scale_of_repeated_tile(&at_8, 16.0, 16.0, size(16, 16)), 8);
        // 1024 x 512 is 32 MiB at 4 and 8 MiB at 2. 4096 x 1024 is 64 MiB at 2 and 16 MiB at 1.
        assert_eq!(raster_scale_of_repeated_tile(&at_8, 1024.0, 512.0, size(1024, 512)), 2);
        assert_eq!(
            raster_scale_of_repeated_tile(&at_8, 4096.0, 1024.0, size(4096, 1024)),
            1
        );
        // A tile wider than one surface stays at 1.
        assert_eq!(raster_scale_of_repeated_tile(&at_8, 20000.0, 1.0, size(20000, 1)), 1);
    }
}
