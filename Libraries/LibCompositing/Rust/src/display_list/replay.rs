/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::builder::{
    HEADER_SIZE, bounding_rect_computed_from_payload, for_each_command, inline_clips_of, inline_transform_of,
    read_command,
};
use crate::display_list::commands::{
    Blend, CanvasId, ClipMode, ClipNodeIndex, DisplayListCommandHeader, DisplayListCommandRun, DisplayListCommandType,
    DisplayListDataSpan, DisplayListGlyph, DisplayListGradientColorStops, DisplayListGradientSpreadMethod, DrawCanvas,
    DrawCompositedContext, DrawEllipse, DrawGlyphRun, DrawIsolatedGroup, DrawLine, DrawRect,
    DrawRepeatedDecodedImageFrame, DrawRepeatedTile, DrawScaledDecodedImageFrame, DrawTiledDecodedImageFrame,
    DrawVideoFrame, EffectNodeIndex, FillPath, FillRect, FillRectWithRoundedCorners, FillRoundedRectRing,
    ImageFrameResourceId, InlineClipKind, LayerColorFilter, OptionalFloatRect, PaintCaret, PaintConicGradient,
    PaintInnerBoxShadow, PaintLinearGradient, PaintOuterBoxShadow, PaintPathBoxShadow, PaintRadialGradient,
    PaintScrollBar, PaintTextShadow, PaintVectorImage, PathGradient, PathPaint, PathPaintStyle, Repeat, ReplayClip,
    ReplayLayer, SpatialNodeIndex, StrokePath, TextShadowLayer, UnclampedColor, VideoSinkHandle,
};
use crate::display_list::depth_sorted_plan::{
    DepthSortedReplayPlan, DepthSortedReplayStep, build_depth_sorted_replay_plan,
};
use crate::display_list::device_pixels::rounded_device_position;
use crate::display_list::effect_geometry::{
    EffectGeometry, Extent, compute_effect_geometry, filter_read_reach_in_device_pixels,
    nearest_effects_at_or_above_where,
};
use crate::display_list::nested_records::{holds_nested_records, span_bytes};
use crate::display_list::placement::{
    CompositeClipPath, enclosing_int_rect_within_extent_limit, is_finite_rect, translation_if_only_translates,
};
use crate::display_list::raster_caches::{RasterCaches, byte_size_of_raster};
use crate::display_list::storage::{ChunkIndexInList, DisplayListStorage, ListSpan};
use crate::display_list::summary::records_draw_live_content;
use crate::force_dark::ImageVerdict;
use crate::host::{
    CanvasAtStart, GlyphRunDraw, Gradient, GradientKind, ImageDraw, ImageFrameSource, ImagePattern, RasterDraw,
    RoundedRect, Stroke, SurfaceDraw,
};
use crate::visual_context::queries::TreeCullingScratch;
use crate::visual_context::world_transforms::bounds_of_projected_rect_if_corners_in_front_of_eye;
use crate::visual_context::{
    ClipNodeData, ContextRef, EffectNodeData, EntriesWorkedOutAsRead, RasterRoot, RectMapping, SpatialNodeTransforms,
    VisualContextTree, WorldTransforms, WorldTransformsWorkedOutAsRead, device_offset_for_index,
    matrix_translates_by_whole_device_pixels, resolve_leaf_to_context_matrices,
};
use ak::Span;
use ak::math;
use libgfx_rust::filter::Filter;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CompositingAndBlendingOperator, CornerRadii, CornerRadius, FloatMatrix4x4,
    FloatPoint, FloatRect, FloatSize, FloatVector3, GlyphRunOrientation, GradientInterpolationMethod, IntPoint,
    IntRect, IntSize, InterpolationColorSpace, LineStyle, MaskKind, ScalingMode, ShouldAntiAlias, WindingRule,
    affine_to_matrix, enclosed_int_rect, enclosing_int_rect, translated_then_multiplied,
};
use std::any::Any;
use std::cell::{OnceCell, RefCell};
use std::ffi::c_void;
use std::hash::Hasher;
use std::rc::Rc;
use std::sync::Arc;

/// Paints what a raster holds through the painter of the raster, from the canvas that the raster starts with.
pub type PaintRaster<'a, Painter> = &'a mut dyn FnMut(&mut Painter, CanvasAtStart);
pub type UseImage<'a, Painter> = &'a mut dyn FnMut(&mut Painter, &<Painter as ReplayPainter>::Image);

pub enum Shape<'a> {
    EverythingInsideClip,
    Rect(FloatRect),
    Path {
        bytes: &'a [u8],
        winding_rule: WindingRule,
    },
    Line {
        from: FloatPoint,
        to: FloatPoint,
    },
    Ellipse(FloatRect),
    RoundedRect(RoundedRect),
    /// The outer rounded rect without the inner one, whose rect lies within the outer one's.
    RoundedRectRing {
        outer: RoundedRect,
        inner: RoundedRect,
    },
    /// The path grown by `spread` (shrunk where it is negative) by the outline of a miter-joined stroke, or, with
    /// `cut_out_of`, what is left of that rect without it.
    SpreadPath {
        bytes: &'a [u8],
        spread: f32,
        cut_out_of: Option<FloatRect>,
    },
}

pub enum PaintSource<'a, Raster> {
    Color(Color),
    Gradient(Gradient<'a>),
    ImageFramePattern(ImageFrameResourceId, ImagePattern),
    RasterPattern(&'a Raster, ImagePattern),
}

/// A frame of a video, which only the painter looks into, and which lives for as long as a source shares it.
pub type OpaqueVideoFrame = Arc<dyn Any + Send + Sync>;

/// A surface of a canvas, which only the painter looks into, and which lives for as long as a source shares it.
pub type OpaqueSurface = Rc<dyn Any>;

pub enum ImageSource {
    ImageFrame(ImageFrameSource),
    /// The surface that holds the content of the canvas.
    Canvas(OpaqueSurface),
    /// The painter keeps the image it makes of the frame for as long as the frame is the one drawn last of the sink.
    VideoFrame {
        sink_handle: VideoSinkHandle,
        frame: OpaqueVideoFrame,
    },
    /// A surface that holds the frame of another context.
    Surface(*mut c_void),
}

pub struct Paint<'a, Raster> {
    pub source: PaintSource<'a, Raster>,
    pub opacity: f32,
    pub blend: Blend,
    pub anti_aliased: bool,
    /// The sigma of a Gaussian blur of what is drawn, in the coordinates of the shape. 0 for none.
    pub blur_sigma: f32,
    /// Whether the sigma is in pixels of the canvas instead, whatever the matrix.
    pub blur_ignores_matrix: bool,
    pub color_glyphs_as_silhouettes: bool,
    /// The serialized filter that what is drawn goes through before it is composited, or none where it is empty.
    pub filter_bytes: &'a [u8],
}

impl<Raster> Clone for PaintSource<'_, Raster> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<Raster> Copy for PaintSource<'_, Raster> {}

impl<Raster> Clone for Paint<'_, Raster> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<Raster> Copy for Paint<'_, Raster> {}

impl<'a, Raster> Paint<'a, Raster> {
    pub fn new(source: PaintSource<'a, Raster>) -> Self {
        Self {
            source,
            opacity: 1.0,
            blend: Blend::NORMAL,
            anti_aliased: true,
            blur_sigma: 0.0,
            blur_ignores_matrix: false,
            color_glyphs_as_silhouettes: false,
            filter_bytes: &[],
        }
    }
}

/// The raster primitives a replay draws through. Everything a painter is handed is resolved for the frame: it never
/// sees the visual context tree, the scroll offsets or the scrollbars of the frame. The replay asks it nothing of its
/// canvas, see `ReplayCanvas`.
pub trait ReplayPainter {
    type Raster;
    type Image;

    fn set_matrix(&mut self, matrix: &FloatMatrix4x4);
    fn push_clip(&mut self, clip: &ReplayClip);
    fn push_clip_path(&mut self, path: &Path, winding_rule: WindingRule);
    fn push_layer(&mut self, layer: &ReplayLayer);
    fn pop(&mut self);
    fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3]);
    fn push_transform(&mut self, transform: &AffineTransform);
    /// Saves the matrix and the clip, which the next `pop` brings back.
    fn push(&mut self);
    fn clip_path_bytes(&mut self, path_bytes: &[u8], winding_rule: WindingRule, mode: ClipMode);
    fn draw_glyph_run(&mut self, draw: &GlyphRunDraw<'_>, paint: &Paint<'_, Self::Raster>);
    /// The bounds of the glyphs as they are drawn, in the coordinates of the matrix.
    fn bounds_of_glyph_run(&mut self, draw: &GlyphRunDraw<'_>) -> FloatRect;
    /// Finds an image once, for all the draws that `use_image` makes of it. Without an image, it is not called.
    fn with_image(&mut self, source: &ImageSource, use_image: UseImage<'_, Self>);
    fn draw_image(&mut self, image: &Self::Image, draw: &ImageDraw<'_>);
    fn paints_on_gpu(&self) -> bool;
    fn make_raster(
        &mut self,
        size: IntSize,
        start: CanvasAtStart,
        paint: PaintRaster<'_, Self>,
    ) -> Option<Self::Raster>;
    fn draw_raster(&mut self, raster: &Self::Raster, draw: &RasterDraw);
    /// Paints an image frame on the CPU, whose pixels can be read.
    fn paint_image_frame(
        &mut self,
        size: IntSize,
        start: CanvasAtStart,
        paint: PaintRaster<'_, Self>,
    ) -> Option<ImageFrameHandle>;
    fn fill(&mut self, shape: &Shape<'_>, paint: &Paint<'_, Self::Raster>);
    fn stroke(&mut self, shape: &Shape<'_>, stroke: &Stroke<'_>, paint: &Paint<'_, Self::Raster>);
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
    path_clip: Option<(ClipNodeIndex, SpatialNodeIndex)>,
    draws_onto_lcd_text_target: bool,
}

fn layer_draws_its_content_onto_the_canvas_below(layer: &ReplayLayer) -> bool {
    let changes_its_content = layer.opacity < 1.0
        || layer.blend_mode != CompositingAndBlendingOperator::Normal
        || layer.filter_bytes_size != 0
        || layer.color_filter != LayerColorFilter::None;
    layer.backdrop_filter_bytes_size != 0 && !changes_its_content && !layer.is_masked
}

/// A painter, with the matrix of its canvas and bounds of its clip, which the replay works out from the canvas that the
/// paint starts with and from the calls that it makes, so that it culls and sizes what it draws without a question to
/// the painter. Every call that changes the matrix or the clip goes through here. Draws go to `painter`.
pub struct ReplayCanvas<'p, Painter: ReplayPainter + ?Sized> {
    pub painter: &'p mut Painter,
    rasters: &'p mut RasterCaches<Painter::Raster>,
    level: CanvasLevel,
    saved: Vec<CanvasLevel>,
    shown_rect: IntRect,
    opaque_text_background: IntRect,
}

impl<'p, Painter: ReplayPainter + ?Sized> ReplayCanvas<'p, Painter> {
    pub fn new(start: CanvasAtStart, painter: &'p mut Painter, rasters: &'p mut RasterCaches<Painter::Raster>) -> Self {
        Self {
            painter,
            rasters,
            level: CanvasLevel {
                matrix: start.matrix,
                draw_space: None,
                clip_bounds: Some(start.clip_bounds.to_float()),
                path_clip: None,
                draws_onto_lcd_text_target: start.allows_lcd_text,
            },
            saved: Vec::new(),
            shown_rect: start.shown_rect,
            opaque_text_background: IntRect::default(),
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

    /// The bounds of the clip in whole pixels, which are very large where nothing bounds the clip.
    fn visible_rect(&self) -> IntRect {
        self.level.clip_bounds.map_or(
            IntRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2),
            enclosing_int_rect_within_extent_limit,
        )
    }

    /// Whether nothing drawn within `rect` under `matrix` can show, as it lies outside the bounds of the clip grown by
    /// the pixel that antialiasing can touch. Where a corner of the rect is behind the viewer, this is not known, and
    /// the answer is no.
    fn hides(&self, matrix: &FloatMatrix4x4, rect: FloatRect) -> bool {
        let Some(clip) = self.level.clip_bounds else {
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

    fn save(&mut self) {
        self.saved.push(self.level);
    }

    fn restore(&mut self) {
        self.level = self.saved.pop().expect("the replay restores only what it saved");
    }

    /// Cuts the bounds of the clip to `rect` under the matrix. A rect that is not finite, or that the matrix puts partly
    /// behind the viewer, does not cut them.
    fn clip_to(&mut self, rect: FloatRect) {
        let Some(bounds) = bounds_of_projected_rect_if_corners_in_front_of_eye(self.level.matrix, rect)
            .filter(|bounds| is_finite_rect(*bounds))
        else {
            return;
        };
        self.level.clip_bounds = Some(match self.level.clip_bounds {
            Some(clip) => clip.intersected(bounds),
            None => bounds,
        });
    }

    /// Grows the bounds of the clip by how far the filter of a layer reads past each pixel: what is drawn into the
    /// layer that far outside them can show through the filter.
    fn grow_by_reach_of(&mut self, filter: &[u8]) {
        let Some(clip) = self
            .level
            .clip_bounds
            .filter(|clip| !filter.is_empty() && !clip.is_empty())
        else {
            return;
        };
        self.level.clip_bounds = filter_read_reach_in_device_pixels(filter, &self.level.matrix)
            .map(|reach| clip.inflated(2.0 * reach as f32, 2.0 * reach as f32));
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
        self.painter.push();
        self.painter.clip_path_bytes(path_bytes, winding_rule, mode);
    }

    pub fn push_layer(&mut self, layer: &ReplayLayer) {
        self.save();
        if layer.filter_bytes_size != 0 {
            self.level.path_clip = None;
        }
        // SAFETY: The replay hands a painter filter bytes that outlive the call.
        self.grow_by_reach_of(unsafe { ak::slice_from_raw_parts(layer.filter_bytes, layer.filter_bytes_size) });
        let draws_content_onto_canvas_below = layer_draws_its_content_onto_the_canvas_below(layer);
        if !draws_content_onto_canvas_below {
            self.level.draws_onto_lcd_text_target = false;
        }
        self.painter.push_layer(&ReplayLayer {
            draws_content_onto_canvas_below,
            ..*layer
        });
    }

    fn push_plain_layer_unless_over_opaque_text_background(&mut self, layer: &ReplayLayer) {
        if self.opaque_text_background.is_empty() {
            self.push_layer(layer);
        } else {
            self.push_transform(&AffineTransform::identity());
        }
    }

    pub fn pop(&mut self) {
        self.restore();
        self.painter.pop();
    }

    fn fill_rect_remembering_opaque_text_background(
        &mut self,
        rect: IntRect,
        color: Color,
        compositing_and_blending_operator: CompositingAndBlendingOperator,
    ) {
        let paint = Paint {
            blend: Blend::with_destination(compositing_and_blending_operator),
            ..color_paint(color, 1.0, ShouldAntiAlias::Yes)
        };
        self.painter.fill(&Shape::Rect(rect.to_float()), &paint);
        if color.alpha() == 255
            && compositing_and_blending_operator == CompositingAndBlendingOperator::Normal
            && self.saved.is_empty()
            && self.level.draws_onto_lcd_text_target
            && let Some(translation) = translation_if_only_translates(&self.level.matrix.flattened())
        {
            // This fill passed through only the compositor's damage clip, which also clips the text. Store the fill's
            // bounds independent of that clip so partial repaints use the same edging.
            let whole_pixels = enclosed_int_rect(rect.to_float().translated(translation.x, translation.y));
            if self.opaque_text_background.is_empty() || whole_pixels.contains_rect(self.opaque_text_background) {
                self.opaque_text_background = whole_pixels;
            }
        }
    }

    fn draws_glyph_run_with_lcd_antialiasing(&self, run: &DrawGlyphRun) -> bool {
        if self.opaque_text_background.is_empty()
            || run.stroke_width != 0.0
            || !matches!(run.orientation, GlyphRunOrientation::Horizontal)
            || !self.level.draws_onto_lcd_text_target
        {
            return false;
        }
        translation_if_only_translates(&self.level.matrix.flattened()).is_some_and(|translation| {
            let glyphs_and_two_pixels_around = run
                .glyph_bounding_rect
                .to_float()
                .inflated(4.0, 4.0)
                .translated(translation.x, translation.y);
            // The bounds of the glyphs have room for the largest glyph of the font, so those of text near an edge of the
            // page often reach over it, where no pixel is seen. The clip does not matter here, so that partial repaints
            // use the same edging.
            let shown_part = glyphs_and_two_pixels_around.intersected(self.shown_rect.to_float());
            self.opaque_text_background.to_float().contains_rect(shown_part)
        })
    }

    fn bounds_with_plane_clip(&self, vertices: &[FloatVector3]) -> Option<FloatRect> {
        let Some(first) = vertices.first() else {
            return self.level.clip_bounds;
        };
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
        let bounds = FloatRect::new(left, top, right - left, bottom - top);
        if !is_finite_rect(bounds) {
            return self.level.clip_bounds;
        }
        Some(self.level.clip_bounds.map_or(bounds, |clip| clip.intersected(bounds)))
    }

    /// The vertices are in pixels of the canvas, which the matrix leaves as they are until the clip is popped.
    fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3], clip_bounds: Option<FloatRect>) {
        self.save();
        self.level.matrix = FloatMatrix4x4::identity();
        self.level.draw_space = None;
        self.level.clip_bounds = clip_bounds;
        self.painter.push_device_space_plane_clip(vertices);
    }

    fn push_transform(&mut self, transform: &AffineTransform) {
        self.save();
        self.level.matrix = self.level.matrix.multiplied(affine_to_matrix(*transform));
        self.level.draw_space = None;
        self.painter.push_transform(transform);
    }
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
        (scrollbar.scroll_node_index, scrollbar.vertical) == (command.scroll_node_index, command.vertical)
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
    ) -> Option<ResolvedCompositedContext>;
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
    ) -> Option<ResolvedCompositedContext> {
        None
    }
}

/// The frame state a replay paints a display list with: where the frame presents the scroll containers and the
/// scrollbars, the time it shows a blinking caret at, and the frames of the contexts and the videos it draws.
#[derive(Clone, Copy)]
pub struct ReplayFrame<'a> {
    pub scroll_offsets: &'a [FloatPoint],
    pub scrollbars: &'a [ScrollbarShownByFrame],
    pub time_ns: i64,
    pub composited_contexts: &'a dyn CompositedContexts,
    pub stable_image: &'a dyn Fn(ImageFrameResourceId) -> bool,
    /// Answers the frame that a video sink shows now, which is none for a sink that shows none.
    pub current_video_frame: &'a dyn Fn(VideoSinkHandle) -> Option<OpaqueVideoFrame>,
    /// Answers the surface that a canvas shows now, which is none for a canvas that shows nothing.
    pub current_canvas_surface: &'a dyn Fn(CanvasId) -> Option<OpaqueSurface>,
}

impl ReplayFrame<'_> {
    /// A frame that scrolls nothing, presents no scrollbar of its own, and draws no other context, no video and no
    /// canvas.
    pub fn unscrolled(time_ns: i64) -> Self {
        Self {
            scroll_offsets: &[],
            scrollbars: &[],
            time_ns,
            composited_contexts: &NoCompositedContexts,
            stable_image: &|_| false,
            current_video_frame: &|_| None,
            current_canvas_surface: &|_| None,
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

/// The rect of a scrollbar's thumb, which is at `thumb_rect` where nothing is scrolled, at a scroll offset in device
/// pixels. The thumb moves by `scroll_size` for each of those.
pub fn thumb_rect_at_scroll_offset(
    mut thumb_rect: IntRect,
    scroll_offset: f32,
    scroll_size: f64,
    vertical: bool,
) -> IntRect {
    // NB: The recorded rect is rounded too, so a thumb comes to the same place whichever end of its track is offset 0.
    let thumb_shift = rounded_device_position(f64::from(scroll_offset) * scroll_size) as i32;
    if vertical {
        thumb_rect.y = thumb_rect.y.saturating_add(thumb_shift);
    } else {
        thumb_rect.x = thumb_rect.x.saturating_add(thumb_shift);
    }
    thumb_rect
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
    let content_offset = device_offset_for_index(scroll_offsets, command.scroll_node_index);
    let scroll_offset = if command.vertical {
        -content_offset.y
    } else {
        -content_offset.x
    };
    let thumb_rect =
        thumb_rect_at_scroll_offset(command.thumb_rect, scroll_offset, command.scroll_size, command.vertical);
    PresentedScrollbar {
        gutter_rect: command.gutter_rect.to_float(),
        thumb_rect: thumb_rect_kept_inside_track(thumb_rect, command.track_rect, command.vertical).to_float(),
        thumb_color: command.thumb_color,
        thumb_outline_color: command.thumb_outline_color,
        track_color: command.track_color,
        opacity: 1.0,
    }
}

/// A scrollbar as it is painted, somewhere between its thin and its expanded geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentedScrollbar {
    pub gutter_rect: FloatRect,
    pub thumb_rect: FloatRect,
    pub thumb_color: Color,
    pub thumb_outline_color: Color,
    pub track_color: Color,
    pub opacity: f32,
}

fn paint_scrollbar<Painter: ReplayPainter + ?Sized>(painter: &mut Painter, scrollbar: &PresentedScrollbar) {
    let opacity = scrollbar.opacity;
    if opacity <= 0.0 {
        return;
    }
    let lies_on_whole_pixels = |rect: FloatRect| {
        [rect.x, rect.y, rect.right(), rect.bottom()]
            .iter()
            .all(|edge| *edge == edge.round())
    };
    if scrollbar.track_color.alpha() != 0 {
        let paint = Paint {
            anti_aliased: !lies_on_whole_pixels(scrollbar.gutter_rect),
            ..color_paint(scrollbar.track_color, opacity, ShouldAntiAlias::Yes)
        };
        painter.fill(&Shape::Rect(scrollbar.gutter_rect), &paint);
    }
    let thumb = scrollbar.thumb_rect;
    if thumb.is_empty() {
        return;
    }
    let corner_radius = (thumb.right() - thumb.x) / 2.0;
    let thumb_shape = Shape::RoundedRect(RoundedRect {
        rect: thumb,
        corner_radii: [FloatSize {
            width: corner_radius,
            height: corner_radius,
        }; 4],
    });
    let paint = Paint {
        // A thumb that is growing or shrinking has edges between pixels.
        anti_aliased: !lies_on_whole_pixels(thumb),
        ..color_paint(scrollbar.thumb_color, opacity, ShouldAntiAlias::Yes)
    };
    painter.fill(&thumb_shape, &paint);
    let paint = color_paint(scrollbar.thumb_outline_color, opacity, ShouldAntiAlias::Yes);
    painter.stroke(&thumb_shape, &plain_stroke(1.0), &paint);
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

/// Fills the clip with the tiles of a pattern. On an axis with no repeat, the fill ends at the edges of the tile, which
/// are anti-aliased like those of any other rect.
fn fill_with_tiles<Painter: ReplayPainter + ?Sized>(
    source: PaintSource<'_, Painter::Raster>,
    pattern: &ImagePattern,
    clip_rect: IntRect,
    blend: Blend,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let mut paint = Paint {
        blend,
        ..Paint::new(source)
    };
    let (tile, repeat) = (pattern.tile_rect, pattern.repeat);
    if repeat.x && repeat.y {
        canvas.painter.fill(&Shape::EverythingInsideClip, &paint);
        return;
    }

    // NB: Where the clip cuts off the tiles, the edge of the fill stays outside of it. Two anti-aliased edges in one
    //     place would both lighten the same pixels.
    let clip = clip_rect.to_float();
    let span = |repeats: bool, start: f32, end: f32, clip_start: f32, clip_end: f32| {
        let clip_length = clip_end - clip_start;
        let start = if !repeats && start > clip_start {
            start
        } else {
            clip_start - clip_length
        };
        let end = if !repeats && end < clip_end {
            end
        } else {
            clip_end + clip_length
        };
        (start, (end - start).max(0.0))
    };
    let (x, width) = span(repeat.x, tile.x, tile.right(), clip.x, clip.right());
    let (y, height) = span(repeat.y, tile.y, tile.bottom(), clip.y, clip.bottom());
    let area = FloatRect::new(x, y, width, height);

    let backdrop = blend.isolated_backdrop_color();
    if let Some(color) = backdrop {
        canvas.push_layer(&ReplayLayer::default());
        canvas
            .painter
            .fill(&Shape::EverythingInsideClip, &Paint::new(PaintSource::Color(color)));
        paint.blend = Blend::with_destination(blend.compositing_and_blending_operator);
    }
    canvas.painter.fill(&Shape::Rect(area), &paint);
    if backdrop.is_some() {
        canvas.pop();
    }
}

fn visible_tile_range(start: f32, end: f32, origin: f32, length: f32, step: f32, repeat: bool) -> std::ops::Range<i64> {
    if !repeat {
        return 0..1;
    }
    let offset = |value: f32| (f64::from(value) - f64::from(origin)) / f64::from(step);
    let first = (offset(start) - f64::from(length) / f64::from(step)).floor() as i64;
    first.saturating_add(1)..offset(end).ceil() as i64
}

// Each edge of the device clip bounds a half-plane on the tile plane. Keeping the inequalities in
// homogeneous coordinates also works when the clip crosses the horizon of the projection.
fn projected_tile_clip(matrix: FloatMatrix4x4, bounds: FloatRect, clip: FloatRect) -> FloatRect {
    let m = matrix.elements;
    let mut polygon = vec![
        (clip.x as f64, clip.y as f64),
        (clip.right() as f64, clip.y as f64),
        (clip.right() as f64, clip.bottom() as f64),
        (clip.x as f64, clip.bottom() as f64),
    ];
    let mut output = Vec::with_capacity(8);
    for (axis, edge, sign) in [
        (0, bounds.x, 1.0),
        (0, bounds.right(), -1.0),
        (1, bounds.y, 1.0),
        (1, bounds.bottom(), -1.0),
    ] {
        let [a, b, c] = [0, 1, 3].map(|i| sign * (m[axis][i] as f64 - edge as f64 * m[3][i] as f64));
        let distance = |(x, y): (f64, f64)| a * x + b * y + c;
        let Some(mut previous) = polygon.last().copied() else {
            return FloatRect::default();
        };
        for &point in &polygon {
            let from = distance(previous);
            let to = distance(point);
            if (from < 0.0) != (to < 0.0) {
                let t = from / (from - to);
                output.push((
                    previous.0 + t * (point.0 - previous.0),
                    previous.1 + t * (point.1 - previous.1),
                ));
            }
            if to >= 0.0 {
                output.push(point);
            }
            previous = point;
        }
        std::mem::swap(&mut polygon, &mut output);
        output.clear();
    }
    let Some(&(x, y)) = polygon.first() else {
        return FloatRect::default();
    };
    let (mut left, mut right, mut top, mut bottom) = (x, x, y, y);
    for (x, y) in polygon {
        left = left.min(x);
        right = right.max(x);
        top = top.min(y);
        bottom = bottom.max(y);
    }
    FloatRect::new(left as f32, top as f32, (right - left) as f32, (bottom - top) as f32)
}

/// Whether the picture of a tile and the gap after it would lose detail, since it's too large to be rastered whole.
fn picture_of_spaced_tile_loses_detail(matrix: &FloatMatrix4x4, tile: FloatRect, step: FloatSize) -> bool {
    const LARGEST_DIMENSION: f32 = 8192.0;
    const LARGEST_AREA: f32 = 2048.0 * 2048.0;
    if (tile.width == step.width && tile.height == step.height) || !matrix.is_2d_affine() {
        return false;
    }
    let m = &matrix.elements;
    let width = step.width * ak::math::hypot(m[0][0], m[1][0]);
    let height = step.height * ak::math::hypot(m[0][1], m[1][1]);
    width > LARGEST_DIMENSION || height > LARGEST_DIMENSION || width * height > LARGEST_AREA
}

struct VisibleTiles {
    columns: std::ops::Range<i64>,
    rows: std::ops::Range<i64>,
}

impl VisibleTiles {
    /// Whether they're few enough to be drawn one at a time. More of them are too small on the canvas to need it.
    fn are_few(&self) -> bool {
        const LARGEST_COUNT: f64 = 4096.0;
        let length = |range: &std::ops::Range<i64>| (range.end as f64 - range.start as f64).max(0.0);
        length(&self.columns) * length(&self.rows) <= LARGEST_COUNT
    }
}

fn visible_tiles<Painter: ReplayPainter + ?Sized>(
    pattern: &ImagePattern,
    clip_rect: IntRect,
    canvas: &ReplayCanvas<'_, Painter>,
) -> VisibleTiles {
    let mut clip = clip_rect.to_float();
    let matrix = canvas.matrix();
    if let Some(bounds) = canvas.level.clip_bounds {
        let bounds = bounds.inflated(2.0, 2.0);
        if matrix.is_2d_affine()
            && let Some(inverse) = matrix.extract_2d_affine().inverse()
        {
            clip = clip.intersected(inverse.map_rect(bounds));
        } else {
            clip = projected_tile_clip(matrix, bounds, clip);
        }
    }
    let (tile, step, repeat) = (pattern.tile_rect, pattern.tile_step, pattern.repeat);
    let tiles = VisibleTiles {
        columns: visible_tile_range(clip.x, clip.right(), tile.x, tile.width, step.width, repeat.x),
        rows: visible_tile_range(clip.y, clip.bottom(), tile.y, tile.height, step.height, repeat.y),
    };
    if clip.is_empty() || tiles.columns.is_empty() || tiles.rows.is_empty() {
        return VisibleTiles {
            columns: 0..0,
            rows: 0..0,
        };
    }
    tiles
}

fn draw_tiles_one_by_one<Painter: ReplayPainter + ?Sized>(
    tiles: &VisibleTiles,
    pattern: &ImagePattern,
    clip_rect: IntRect,
    blend: Blend,
    canvas: &mut ReplayCanvas<'_, Painter>,
    draw_tile: &mut dyn FnMut(&mut ReplayCanvas<'_, Painter>, FloatRect),
) {
    let (tile, step) = (pattern.tile_rect, pattern.tile_step);
    let matrix = canvas.matrix();
    canvas.push_clip(&aliased_clip_to(clip_rect.to_float()));
    let blend_mode = blend.compositing_and_blending_operator;
    let backdrop = blend.isolated_backdrop_color();
    if let Some(color) = backdrop {
        canvas.push_layer(&ReplayLayer::default());
        canvas
            .painter
            .fill(&Shape::EverythingInsideClip, &Paint::new(PaintSource::Color(color)));
    }
    if blend_mode != CompositingAndBlendingOperator::Normal {
        canvas.push_layer(&ReplayLayer {
            blend_mode,
            ..Default::default()
        });
    }
    let position = |origin: f32, index: i64, step: f32| (f64::from(origin) + index as f64 * f64::from(step)) as f32;
    for row in tiles.rows.clone() {
        let y = position(tile.y, row, step.height);
        for column in tiles.columns.clone() {
            let x = position(tile.x, column, step.width);
            let rect = FloatRect::new(x, y, tile.width, tile.height);
            if canvas.hides(&matrix, rect) {
                continue;
            }
            draw_tile(canvas, rect);
        }
    }
    if blend_mode != CompositingAndBlendingOperator::Normal {
        canvas.pop();
    }
    if backdrop.is_some() {
        canvas.pop();
    }
    canvas.pop();
}

fn replay_large_tiles<'t, Painter: ReplayPainter + ?Sized>(
    command: &DrawRepeatedTile,
    tiles: &VisibleTiles,
    pattern: &ImagePattern,
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let tile_frame = context.frame.without_scroll_offsets();
    let tile_context = RecordsContext {
        tree: context.tree,
        frame: &tile_frame,
        scrollbar_part: context.scrollbar_part,
    };
    draw_tiles_one_by_one(
        tiles,
        pattern,
        command.clip_rect,
        command.blend,
        canvas,
        &mut |canvas, rect| {
            canvas.push_clip(&aliased_clip_to(rect));
            canvas.push_transform(&AffineTransform {
                values: [
                    rect.width / command.tile_size.width as f32,
                    0.0,
                    0.0,
                    rect.height / command.tile_size.height as f32,
                    rect.x,
                    rect.y,
                ],
            });
            replay_records(records, &tile_context, canvas);
            canvas.pop();
            canvas.pop();
        },
    );
}

const LARGEST_TILE_RASTER_DIMENSION: i64 = 16384;

fn tile_raster_fits(tile_size: IntSize, scale: i32) -> bool {
    const LARGEST_BYTE_SIZE: i64 = 16 * 1024 * 1024;
    let width = i64::from(tile_size.width) * i64::from(scale);
    let height = i64::from(tile_size.height) * i64::from(scale);
    width <= LARGEST_TILE_RASTER_DIMENSION
        && height <= LARGEST_TILE_RASTER_DIMENSION
        && width * height * 4 <= LARGEST_BYTE_SIZE
}

/// The raster scale of a repeated tile, which is rastered whole: that which shows it sharp, lowered until the raster
/// fits in one surface of at most 16 MiB.
fn raster_scale_of_repeated_tile(
    canvas_matrix: &FloatMatrix4x4,
    shown_width: f32,
    shown_height: f32,
    tile_size: IntSize,
) -> Option<i32> {
    let mut scale = raster_scale_to_show(canvas_matrix, shown_width, shown_height, tile_size);
    while scale > 1 && !tile_raster_fits(tile_size, scale) {
        scale /= 2;
    }
    tile_raster_fits(tile_size, scale).then_some(scale)
}

fn reduced_size_of_repeated_tile(tile_size: IntSize) -> IntSize {
    let mut size = IntSize {
        width: tile_size.width.min(LARGEST_TILE_RASTER_DIMENSION as i32),
        height: tile_size.height.min(LARGEST_TILE_RASTER_DIMENSION as i32),
    };
    while !tile_raster_fits(size, 1) {
        if size.width > size.height {
            size.width /= 2;
        } else {
            size.height /= 2;
        }
    }
    size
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
    command: &PaintVectorImage,
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let rect = command.rect;
    let (recorded_width, recorded_height) = (command.recorded_size.width as f32, command.recorded_size.height as f32);
    let has_size = recorded_width > 0.0 && recorded_height > 0.0;
    let canvas_matrix = canvas.matrix();
    let m = &canvas_matrix.elements;
    let has_no_perspective = m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0;

    if command.apply_force_dark {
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

    let scales_by_positive_factors_and_translates =
        has_no_perspective && m[0][1] == 0.0 && m[1][0] == 0.0 && m[0][0] > 0.0 && m[1][1] > 0.0;
    let rect_rounded_to_whole_pixels = (scales_by_positive_factors_and_translates && has_size)
        .then(|| {
            let [left, right] = [rect.x, rect.x + rect.width].map(|x| (x * m[0][0] + m[0][3]).round());
            let [top, bottom] = [rect.y, rect.y + rect.height].map(|y| (y * m[1][1] + m[1][3]).round());
            (left, top, right, bottom)
        })
        .filter(|(left, top, right, bottom)| right > left && bottom > top);
    let pushed_transform = match rect_rounded_to_whole_pixels {
        Some((left, top, right, bottom)) => {
            // NB: The clip goes in before the matrix does, so that popping it brings the matrix of the canvas back.
            canvas.push_clip(&aliased_clip_to(FloatRect::new(
                (left - m[0][3]) / m[0][0],
                (top - m[1][3]) / m[1][1],
                (right - left) / m[0][0],
                (bottom - top) / m[1][1],
            )));
            canvas.set_matrix(
                &FloatMatrix4x4 {
                    elements: [
                        [(right - left) / recorded_width, 0.0, 0.0, left],
                        [0.0, (bottom - top) / recorded_height, 0.0, top],
                        [0.0, 0.0, 1.0, 0.0],
                        [0.0, 0.0, 0.0, 1.0],
                    ],
                },
                None,
            );
            false
        }
        None => {
            canvas.push_clip(&aliased_clip_to(rect));
            let (scale_x, scale_y) = if has_size && !rect.is_empty() {
                (rect.width / recorded_width, rect.height / recorded_height)
            } else {
                (1.0, 1.0)
            };
            canvas.push_transform(&AffineTransform {
                values: [scale_x, 0.0, 0.0, scale_y, rect.x, rect.y],
            });
            true
        }
    };

    replay_records(records, context, canvas);

    if pushed_transform {
        canvas.pop();
    }
    canvas.pop();
    if command.apply_force_dark {
        canvas.pop();
    }
}

/// Whether force-dark inverts the image as a whole, going by a sample of its authored pixels as it does for an image
/// frame. An image that comes out as an icon or line art is inverted as one picture, which keeps the contrast between
/// its parts.
fn force_dark_inverts_vector_image<'t, Painter: ReplayPainter + ?Sized>(
    command: &PaintVectorImage,
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) -> bool {
    let image_id = command.vector_image_id.0;
    if let Some(inverts) = canvas.rasters.vector_images.force_dark_inverts(image_id) {
        return inverts;
    }
    // The verdict samples at most about a thousand pixels, so a sample this size shows it all it would see.
    const MAXIMUM_SAMPLE_DIMENSION: f32 = 64.0;
    let IntSize { width, height } = command.recorded_size;
    let scale = (MAXIMUM_SAMPLE_DIMENSION / width.max(height) as f32).min(1.0);
    let sample_dimension = |length: i32| ((length as f32 * scale).round() as i32).max(1);
    let sample_size = IntSize {
        width: sample_dimension(width),
        height: sample_dimension(height),
    };
    let sample = canvas.painter.paint_image_frame(
        sample_size,
        canvas_at_start_of_raster(sample_size, 1, IntPoint::default()),
        &mut |painter_of_sample, start| {
            let command = PaintVectorImage {
                rect: FloatRect::new(0.0, 0.0, sample_size.width as f32, sample_size.height as f32),
                apply_force_dark: false,
                ..*command
            };
            // NB: The rasters of the canvas are the GPU's, which a painter on the CPU cannot draw.
            let mut rasters = RasterCaches::default();
            replay_vector_image_in_place(
                &command,
                records,
                context,
                &mut ReplayCanvas::new(start, painter_of_sample, &mut rasters),
            );
        },
    );
    let inverts = sample.is_some_and(|sample| ImageVerdict::of(&sample).as_image);
    canvas.rasters.vector_images.keep_force_dark_verdict(image_id, inverts);
    inverts
}

struct VectorImageRasterPlacement {
    raster_bounds: IntRect,
    draws_pixel_exact: bool,
    device_rect: FloatRect,
    raster_to_device_pixels: AffineTransform,
    device_to_raster_pixels: AffineTransform,
}

impl VectorImageRasterPlacement {
    fn new(canvas_matrix: &FloatMatrix4x4, command: &PaintVectorImage, raster_scale: i32) -> Option<Self> {
        let m = &canvas_matrix.elements;
        let has_no_perspective = m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0;
        let canvas_to_device_pixels = canvas_matrix.extract_2d_affine();
        let scales_by_positive_factors_and_translates = has_no_perspective
            && canvas_to_device_pixels.b() == 0.0
            && canvas_to_device_pixels.c() == 0.0
            && canvas_to_device_pixels.a() > 0.0
            && canvas_to_device_pixels.d() > 0.0;
        if !scales_by_positive_factors_and_translates || command.rect.is_empty() || command.recorded_size.is_empty() {
            return None;
        }
        let raster_bounds = IntRect::new(
            0,
            0,
            command.recorded_size.width * raster_scale,
            command.recorded_size.height * raster_scale,
        );
        let device_rect = canvas_to_device_pixels.map_rect(command.rect);
        let (snapped_left, snapped_top) = (device_rect.x.round(), device_rect.y.round());
        let snapped_device_rect = FloatRect::new(
            snapped_left,
            snapped_top,
            device_rect.right().round() - snapped_left,
            device_rect.bottom().round() - snapped_top,
        );
        const PIXEL_EXACT_EPSILON: f32 = 1.0 / 64.0;
        let draws_pixel_exact = (device_rect.x - snapped_device_rect.x).abs() <= PIXEL_EXACT_EPSILON
            && (device_rect.y - snapped_device_rect.y).abs() <= PIXEL_EXACT_EPSILON
            && snapped_device_rect.width == raster_bounds.width as f32
            && snapped_device_rect.height == raster_bounds.height as f32;
        let device_rect = if draws_pixel_exact {
            snapped_device_rect
        } else {
            device_rect
        };
        if device_rect.is_empty() {
            return None;
        }
        let raster_to_device_pixels = AffineTransform::new(
            device_rect.width / raster_bounds.width as f32,
            0.0,
            0.0,
            device_rect.height / raster_bounds.height as f32,
            device_rect.x,
            device_rect.y,
        );
        Some(Self {
            raster_bounds,
            draws_pixel_exact,
            device_rect,
            raster_to_device_pixels,
            device_to_raster_pixels: raster_to_device_pixels.inverse()?,
        })
    }

    fn visible_rect_in_raster_pixels(&self, visible_device_rect: IntRect) -> Option<IntRect> {
        let visible = visible_device_rect.to_float().intersected(self.device_rect);
        if visible.is_empty() {
            return None;
        }
        let visible =
            enclosing_int_rect(self.device_to_raster_pixels.map_rect(visible)).intersected(self.raster_bounds);
        (!visible.is_empty()).then_some(visible)
    }

    fn draw(&self, visible_rect_in_raster_pixels: IntRect, raster_rect: IntRect, apply_force_dark: bool) -> RasterDraw {
        RasterDraw {
            source_rect: visible_rect_in_raster_pixels.translated(-raster_rect.x, -raster_rect.y),
            destination_rect: self
                .raster_to_device_pixels
                .map_rect(visible_rect_in_raster_pixels.to_float()),
            filtered: !self.draws_pixel_exact,
            apply_force_dark,
        }
    }
}

/// Rasterize the records of SVG images, which stay the same for as long as the image's id does, at the resolution they
/// were recorded at times the raster scale the replay gives, and reuse the snapshots.
/// The first paint of an image rasterizes only the visible portion, so images replaced every frame do not paint
/// clipped content. Later cache misses rasterize small images whole, so scrolled or sliced images hit one raster.
/// NB: Use this path from the first paint. Direct replay and a cached raster can produce different pixels,
///     especially when a screenshot targets a CPU bitmap while the cached raster is rendered on the GPU.
///     The number of previous paints must not change how the image is rendered.
/// Images with live content, or under rotated/skewed/mirrored transforms, are left to the replay, which paints their
/// records in place. Near-integer placements at the raster's resolution avoid filtering; other placements resample.
/// Answers whether nothing is left to draw of the image.
fn draw_vector_image_from_raster<'t, Painter: ReplayPainter + ?Sized>(
    command: &PaintVectorImage,
    records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) -> bool {
    if !canvas.painter.paints_on_gpu() {
        return false;
    }
    let canvas_matrix = canvas.matrix();
    let raster_scale = raster_scale_to_show(
        &canvas_matrix,
        command.rect.width,
        command.rect.height,
        command.recorded_size,
    );
    let Some(placement) = VectorImageRasterPlacement::new(&canvas_matrix, command, raster_scale) else {
        return false;
    };
    let Some(visible_rect_in_raster_pixels) = placement.visible_rect_in_raster_pixels(canvas.visible_rect()) else {
        return true;
    };
    let image_id = command.vector_image_id.0;
    let draw = |raster_rect| placement.draw(visible_rect_in_raster_pixels, raster_rect, command.apply_force_dark);
    if let Some((raster, raster_rect)) =
        canvas
            .rasters
            .vector_images
            .raster_holding(image_id, raster_scale, visible_rect_in_raster_pixels)
    {
        canvas.painter.draw_raster(&raster, &draw(raster_rect));
        return true;
    }
    if command.requires_direct_replay {
        return false;
    }

    const MAX_WHOLE_IMAGE_RASTER_BYTES: usize = 16 * 1024 * 1024;
    const MAX_WHOLE_IMAGE_RASTER_DIMENSION: i32 = 16384;
    const MAX_RASTER_BYTES: usize = 128 * 1024 * 1024;
    let raster_bounds = placement.raster_bounds;
    let rasterizes_whole_image = canvas.rasters.vector_images.has_raster_at_scale(image_id, raster_scale)
        && byte_size_of_raster(raster_bounds.width, raster_bounds.height) <= MAX_WHOLE_IMAGE_RASTER_BYTES
        && raster_bounds.width <= MAX_WHOLE_IMAGE_RASTER_DIMENSION
        && raster_bounds.height <= MAX_WHOLE_IMAGE_RASTER_DIMENSION;
    let raster_rect = if rasterizes_whole_image {
        raster_bounds
    } else {
        visible_rect_in_raster_pixels
    };
    if byte_size_of_raster(raster_rect.width, raster_rect.height) > MAX_RASTER_BYTES
        || !canvas.rasters.vector_images.reserve(raster_rect)
    {
        return false;
    }
    let raster_size = IntSize {
        width: raster_rect.width,
        height: raster_rect.height,
    };
    let rasters = &mut *canvas.rasters;
    let raster = canvas.painter.make_raster(
        raster_size,
        canvas_at_start_of_raster(
            raster_size,
            raster_scale,
            IntPoint {
                x: -raster_rect.x,
                y: -raster_rect.y,
            },
        ),
        &mut |painter_of_raster, start| {
            replay_records(
                records,
                context,
                &mut ReplayCanvas::new(start, painter_of_raster, rasters),
            );
        },
    );
    // NB: When the raster can't be allocated, the replay paints the records in place instead.
    let Some(raster) = rasters
        .vector_images
        .finish_reserved(image_id, raster_scale, raster_rect, raster)
    else {
        return false;
    };
    canvas.painter.draw_raster(&raster, &draw(raster_rect));
    true
}

/// The canvas of a raster that nothing clips, where what is drawn is scaled and then moved by `translation`.
fn canvas_at_start_of_raster(raster_size: IntSize, scale: i32, translation: IntPoint) -> CanvasAtStart {
    let mut matrix = FloatMatrix4x4::identity();
    matrix.elements[0][0] = scale as f32;
    matrix.elements[1][1] = scale as f32;
    matrix.elements[0][3] = translation.x as f32;
    matrix.elements[1][3] = translation.y as f32;
    // NB: Text in a raster is drawn without LCD antialiasing, as what the raster is drawn over is not known here.
    CanvasAtStart {
        matrix,
        clip_bounds: IntRect::new(0, 0, raster_size.width, raster_size.height),
        shown_rect: IntRect::new(0, 0, raster_size.width, raster_size.height),
        allows_lcd_text: false,
    }
}

/// A raster of tile records that a command repeats, or that a pattern paints with. A raster with a cache key stays the
/// same for as long as the key does, so a tile that draws live content has none.
struct TileRaster {
    cache_key: Option<u64>,
    size: IntSize,
    /// How many raster pixels the tile has for each pixel of `size`: a power of two, at which the raster has a pixel
    /// for each pixel of the canvas that shows it.
    raster_scale: i32,
    /// The size that the records were recorded at, where the raster shrinks them to `size`.
    recorded_size: Option<IntSize>,
}

/// A raster of `tile`, whose records are replayed where the replay holds no raster of the tile.
fn raster_of_tile<'t, Painter: ReplayPainter + ?Sized>(
    tile: &TileRaster,
    tile_records: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) -> Option<Rc<Painter::Raster>> {
    let raster_size = IntSize {
        width: tile.size.width * tile.raster_scale,
        height: tile.size.height * tile.raster_scale,
    };
    let cached_raster = tile
        .cache_key
        .and_then(|key| canvas.rasters.repeated_tiles.raster(key, raster_size));
    cached_raster.or_else(|| {
        let tile_frame = context.frame.without_scroll_offsets();
        let tile_context = RecordsContext {
            tree: context.tree,
            frame: &tile_frame,
            scrollbar_part: context.scrollbar_part,
        };
        let rasters = &mut *canvas.rasters;
        let raster = Rc::new(canvas.painter.make_raster(
            raster_size,
            canvas_at_start_of_raster(raster_size, tile.raster_scale, IntPoint::default()),
            &mut |tile_painter, start| {
                let mut canvas = ReplayCanvas::new(start, tile_painter, rasters);
                if let Some(recorded_size) = tile.recorded_size {
                    canvas.push_transform(&AffineTransform::identity().scaled(
                        tile.size.width as f32 / recorded_size.width as f32,
                        tile.size.height as f32 / recorded_size.height as f32,
                    ));
                }
                replay_records(tile_records, &tile_context, &mut canvas);
                if tile.recorded_size.is_some() {
                    canvas.pop();
                }
            },
        )?);
        if let Some(key) = tile.cache_key {
            rasters.repeated_tiles.keep(key, raster_size, raster.clone());
        }
        Some(raster)
    })
}

fn color_paint<'a, Raster>(color: Color, opacity: f32, should_anti_alias: ShouldAntiAlias) -> Paint<'a, Raster> {
    Paint {
        opacity,
        anti_aliased: should_anti_alias == ShouldAntiAlias::Yes,
        ..Paint::new(PaintSource::Color(color))
    }
}

fn rounded_rect(rect: IntRect, corner_radii: CornerRadii) -> RoundedRect {
    let radius = |corner: CornerRadius| FloatSize {
        width: corner.horizontal_radius as f32,
        height: corner.vertical_radius as f32,
    };
    let CornerRadii {
        top_left,
        top_right,
        bottom_right,
        bottom_left,
    } = corner_radii;
    RoundedRect {
        rect: rect.to_float(),
        corner_radii: [top_left, top_right, bottom_right, bottom_left].map(radius),
    }
}

fn fill_rounded_rect_ring<Painter: ReplayPainter + ?Sized>(
    canvas: &mut ReplayCanvas<'_, Painter>,
    tree: &VisualContextTree,
    command: &FillRoundedRectRing,
) {
    let rect = command.rect;
    let top = command.top_width.max(0).min(rect.height);
    let bottom = command.bottom_width.max(0).min(rect.height - top);
    let left = command.left_width.max(0).min(rect.width);
    let right = command.right_width.max(0).min(rect.width - left);
    let inner = IntRect::new(
        rect.x + left,
        rect.y + top,
        rect.width - left - right,
        rect.height - top - bottom,
    );
    let paint = color_paint(command.color, 1.0, ShouldAntiAlias::Yes);
    let radii = command.corner_radii;
    // Without curved corners the ring is four bands, which draw as plain rects. Their shared edges only stay invisible
    // while they land on whole device pixels, so under any other matrix the ring is drawn as one shape, whose coverage
    // is resolved once for the whole ring.
    if !radii.has_any_radius() && matrix_translates_by_whole_device_pixels(&canvas.matrix().flattened()) {
        let bands = [
            IntRect::new(rect.x, rect.y, rect.width, top),
            IntRect::new(rect.x, inner.bottom(), rect.width, bottom),
            IntRect::new(rect.x, inner.y, left, inner.height),
            IntRect::new(inner.right(), inner.y, right, inner.height),
        ];
        for band in bands.into_iter().filter(|band| !band.is_empty()) {
            canvas.painter.fill(&Shape::Rect(band.to_float()), &paint);
        }
        return;
    }
    if inner.is_empty() {
        canvas
            .painter
            .fill(&Shape::RoundedRect(rounded_rect(rect, radii)), &paint);
        return;
    }
    // An inner corner keeps its curve only while both radii stay positive after the adjacent edges are taken off, as a
    // corner with one zero radius is square.
    let inner_corner = |corner: CornerRadius, horizontal_edge_width: i32, vertical_edge_width: i32| CornerRadius {
        horizontal_radius: (corner.horizontal_radius - horizontal_edge_width).max(0),
        vertical_radius: (corner.vertical_radius - vertical_edge_width).max(0),
    };
    let inner_radii = CornerRadii {
        top_left: inner_corner(radii.top_left, left, top),
        top_right: inner_corner(radii.top_right, right, top),
        bottom_right: inner_corner(radii.bottom_right, right, bottom),
        bottom_left: inner_corner(radii.bottom_left, left, bottom),
    };
    let inner = rounded_rect(inner, inner_radii);
    if let Some((clip, space)) = canvas.level.path_clip
        && canvas.draw_space() == Some(space)
        && let ClipNodeData::Path(path) = &tree.clip_nodes[clip.0 as usize].data
        && path.path.matches_rounded_rect(inner.rect, inner.corner_radii)
    {
        return;
    }
    let ring = Shape::RoundedRectRing {
        outer: rounded_rect(rect, radii),
        inner,
    };
    canvas.painter.fill(&ring, &paint);
}

fn shadow_paint<'a, Raster>(color: Color, blur_radius: f32) -> Paint<'a, Raster> {
    Paint {
        blur_sigma: blur_radius / 2.0,
        ..color_paint(color, 1.0, ShouldAntiAlias::Yes)
    }
}

/// An outer shadow is drawn outside the shape and an inner one inside it, offset within that clip.
fn paint_path_box_shadow<Painter: ReplayPainter + ?Sized>(
    canvas: &mut ReplayCanvas<'_, Painter>,
    command: &PaintPathBoxShadow,
    payload: &[u8],
) {
    let shape = span_bytes(payload, command.shape_path_data);
    let bounds = command.shape_path_bounding_rect;
    let clip_mode = if command.inner {
        ClipMode::Intersect
    } else {
        ClipMode::Difference
    };
    canvas.push_clip_path_bytes(shape, WindingRule::Nonzero, clip_mode, bounds);
    let offset = command.offset;
    canvas.push_transform(&AffineTransform::identity().translated(offset.x, offset.y));
    // The spread distance grows the shape of an outer shadow, and shrinks the shape whose outside casts an inner one.
    let spread_shape = span_bytes(payload, command.spread_shadow_shape_path_data);
    let (bytes, spread) = match (spread_shape.is_empty(), command.inner) {
        (false, _) => (spread_shape, 0.0),
        (true, false) => (shape, command.spread_distance),
        (true, true) => (shape, -command.spread_distance),
    };
    // Everything outside the shape casts an inner shadow, so it is a rect reaching past the blur with the shape cut out.
    let margin = command.spread_distance.abs() + offset.x.abs() + offset.y.abs() + command.blur_radius * 2.0 + 1.0;
    let cut_out_of = command.inner.then(|| {
        bounds
            .inflated(margin * 2.0, margin * 2.0)
            .translated(-offset.x, -offset.y)
    });
    let shadow = Shape::SpreadPath {
        bytes,
        spread,
        cut_out_of,
    };
    let paint = shadow_paint(command.color, command.blur_radius);
    canvas.painter.fill(&shadow, &paint);
    canvas.pop();
    canvas.pop();
}

fn draw_glyph_run_along_orientation<Painter: ReplayPainter + ?Sized>(
    canvas: &mut ReplayCanvas<'_, Painter>,
    draw: &GlyphRunDraw<'_>,
    paint: &Paint<'_, Painter::Raster>,
    rect: IntRect,
    orientation: GlyphRunOrientation,
) {
    // The turn sets a run laid out as horizontal text, from the top-left corner of rect, along a vertical line. Turned
    // counterclockwise, the run starts at the bottom-left corner and runs upwards, with the tops of its glyphs facing
    // left.
    let rect = rect.to_float();
    let (degrees, shift) = match orientation {
        GlyphRunOrientation::Horizontal => return canvas.painter.draw_glyph_run(draw, paint),
        GlyphRunOrientation::VerticalCounterclockwise => (-90.0, FloatPoint { x: 0.0, y: rect.height }),
        GlyphRunOrientation::Vertical => (90.0, FloatPoint { x: rect.width, y: 0.0 }),
    };
    canvas.push_transform(&translated_then_multiplied(
        shift,
        rotation_about(rect.top_left(), degrees),
    ));
    canvas.painter.draw_glyph_run(draw, paint);
    canvas.pop();
}

fn plain_stroke<'a>(thickness: f32) -> Stroke<'a> {
    Stroke {
        thickness,
        miter_limit: 4.0,
        ..Default::default()
    }
}

fn draw_line<Painter: ReplayPainter + ?Sized>(painter: &mut Painter, command: &DrawLine) {
    let to_float = |point: IntPoint| FloatPoint {
        x: point.x as f32,
        y: point.y as f32,
    };
    let (mut from, mut to) = (to_float(command.from), to_float(command.to));
    let distance = from.distance_from(to);
    let direction = if distance == 0.0 {
        FloatPoint::default()
    } else {
        FloatPoint {
            x: (to.x - from.x) / distance,
            y: (to.y - from.y) / distance,
        }
    };
    let thickness = command.thickness as f32;
    let (cap_style, intervals) = match command.style {
        LineStyle::Solid => (CapStyle::Butt, None),
        LineStyle::Dotted => {
            let interval = distance / (distance / (thickness * 2.0)).floor();
            // A dot at the very end of the line is only drawn once the line reaches a little past it.
            to = to + direction.scaled(interval / 2.0);
            (CapStyle::Round, Some([0.0, interval]))
        }
        LineStyle::Dashed => {
            let length = distance + thickness;
            let interval = length / ((length / thickness / 4.0).floor() * 2.0 + 1.0);
            from = from - direction.scaled(thickness / 2.0);
            to = to + direction.scaled(thickness / 2.0);
            (CapStyle::Butt, Some([interval, interval]))
        }
    };
    let stroke = Stroke {
        cap_style,
        dash_array: Span::new(intervals.as_ref().map_or(&[], |intervals| intervals.as_slice())),
        ..plain_stroke(thickness)
    };
    let paint = color_paint(command.color, 1.0, ShouldAntiAlias::Yes);
    painter.stroke(&Shape::Line { from, to }, &stroke, &paint);
}

fn fill_or_stroke<Painter: ReplayPainter + ?Sized>(
    painter: &mut Painter,
    shape: &Shape<'_>,
    stroke: Option<&Stroke<'_>>,
    paint: &Paint<'_, Painter::Raster>,
) {
    match stroke {
        Some(stroke) => painter.stroke(shape, stroke, paint),
        None => painter.fill(shape, paint),
    }
}

fn path_gradient<'t>(kind: GradientKind, gradient: &PathGradient, payload: &'t [u8]) -> Gradient<'t> {
    Gradient {
        kind,
        start_point: gradient.start_point,
        start_radius: gradient.start_radius,
        end_point: gradient.end_point,
        end_radius: gradient.end_radius,
        transform: gradient.transform,
        colors: span_of_validated_values(payload, gradient.color_stops.colors),
        unclamped_colors: span_of_validated_values(payload, gradient.color_stops.unclamped_colors),
        positions: span_of_validated_values(payload, gradient.color_stops.positions),
        spread_method: gradient.spread_method,
        converts_linear_rgb_to_srgb: matches!(gradient.color_space, InterpolationColorSpace::LinearRGB),
        ..Default::default()
    }
}

fn paint_path<'t, Painter: ReplayPainter + ?Sized>(
    shape: &Shape<'t>,
    stroke: Option<&Stroke<'t>>,
    path_paint: PathPaint,
    paint: Paint<'t, Painter::Raster>,
    payload: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let raster;
    let source = match path_paint.read_style(payload) {
        PathPaintStyle::Color(color) => PaintSource::Color(color),
        PathPaintStyle::LinearGradient(gradient) => {
            PaintSource::Gradient(path_gradient(GradientKind::Linear, &gradient, payload))
        }
        PathPaintStyle::RadialGradient(gradient) => {
            PaintSource::Gradient(path_gradient(GradientKind::TwoCircleRadial, &gradient, payload))
        }
        PathPaintStyle::Pattern(pattern) => {
            let tile_rect = pattern.tile_rect;
            let tile_size = IntSize {
                width: (tile_rect.width * pattern.content_scale.width).ceil() as i32,
                height: (tile_rect.height * pattern.content_scale.height).ceil() as i32,
            };
            if tile_size.is_empty() {
                return;
            }
            let tile = TileRaster {
                cache_key: None,
                size: tile_size,
                raster_scale: 1,
                recorded_size: None,
            };
            raster = raster_of_tile(&tile, span_bytes(payload, pattern.tile), context, canvas);
            let Some(raster) = raster.as_deref() else {
                return;
            };
            let image_pattern = ImagePattern {
                tile_rect,
                tile_step: FloatSize {
                    width: tile_rect.width,
                    height: tile_rect.height,
                },
                repeat: Repeat { x: true, y: true },
                transform: pattern.transform,
                scaling_mode: ScalingMode::Bilinear,
                ..Default::default()
            };
            PaintSource::RasterPattern(raster, image_pattern)
        }
    };
    fill_or_stroke(canvas.painter, shape, stroke, &Paint { source, ..paint });
}

pub(crate) trait ValueOfAnyBits {}
impl ValueOfAnyBits for f32 {}
impl ValueOfAnyBits for Color {}
impl ValueOfAnyBits for UnclampedColor {}
impl ValueOfAnyBits for DisplayListGlyph {}
impl ValueOfAnyBits for TextShadowLayer {}

fn span_of_validated_values<T: ValueOfAnyBits>(payload: &[u8], span: DisplayListDataSpan) -> Span<'_, T> {
    // SAFETY: Any bits are a valid `T`, and `align_to` leaves out the bytes that are not aligned for one.
    let (unaligned_start, values, unaligned_end) = unsafe { span_bytes(payload, span).align_to::<T>() };
    assert!(unaligned_start.is_empty() && unaligned_end.is_empty());
    Span::new(values)
}

fn css_gradient(
    payload: &[u8],
    color_stops: DisplayListGradientColorStops,
    interpolation_method: GradientInterpolationMethod,
) -> Gradient<'_> {
    Gradient {
        colors: span_of_validated_values(payload, color_stops.colors),
        unclamped_colors: span_of_validated_values(payload, color_stops.unclamped_colors),
        positions: span_of_validated_values(payload, color_stops.positions),
        // NB: A gradient that does not repeat extends its first and last colors past its gradient line. Repeating it
        //     instead puts its first color where the edges of the box sample just past the end of the line.
        spread_method: if color_stops.repeating {
            DisplayListGradientSpreadMethod::Repeat
        } else {
            DisplayListGradientSpreadMethod::Pad
        },
        interpolation_method,
        interpolates_with_method: true,
        dithered: true,
        ..Default::default()
    }
}

fn radial_gradient_transform(center: FloatPoint, size: FloatSize) -> AffineTransform {
    let horizontal_scale = size.width / size.height;
    if !horizontal_scale.is_finite() || horizontal_scale <= 0.0 {
        return AffineTransform::identity();
    }
    let x = center.x - horizontal_scale * center.x;
    AffineTransform::new(horizontal_scale, 0.0, 0.0, 1.0, x, 0.0)
}

pub(crate) fn rotation_about(center: FloatPoint, degrees: f32) -> AffineTransform {
    let (sin, cos) = math::sincos(degrees.to_radians());
    // NB: A right angle given in radians, such as 3.1416rad, is seldom exact.
    let [sin, cos] = [sin, cos].map(|value| if value.abs() <= 1.0 / 4096.0 { 0.0 } else { value });
    let x = sin * center.y + (1.0 - cos) * center.x;
    let y = (1.0 - cos) * center.y - sin * center.x;
    AffineTransform::new(cos, sin, -sin, cos, x, y)
}

fn play_record_resolving_frame_state<'t, Painter: ReplayPainter + ?Sized>(
    header: &DisplayListCommandHeader,
    payload: &'t [u8],
    context: &RecordsContext<'_, 't>,
    canvas: &mut ReplayCanvas<'_, Painter>,
) {
    let tree = context.tree;
    match header.command_type {
        DisplayListCommandType::FillRect => {
            let command = read_command::<FillRect>(payload);
            let color = if command.background_color_animation_effect.is_none() {
                command.color
            } else {
                tree.sampled_background_color(command.background_color_animation_effect)
                    .unwrap_or(command.color)
            };
            canvas.fill_rect_remembering_opaque_text_background(
                command.rect,
                color,
                command.compositing_and_blending_operator,
            );
        }
        DisplayListCommandType::DrawGlyphRun => {
            let command = read_command::<DrawGlyphRun>(payload);
            let draw = GlyphRunDraw {
                font_id: command.font_id,
                glyphs: span_of_validated_values(payload, command.glyphs),
                baseline_start: command.translation,
                scale: command.scale,
                horizontal_scale: command.horizontal_scale,
                font_smoothing: command.font_smoothing,
                lcd_antialiased: canvas.draws_glyph_run_with_lcd_antialiasing(&command),
                stroke_width: command.stroke_width,
            };
            let paint = Paint::new(PaintSource::Color(command.color));
            draw_glyph_run_along_orientation(canvas, &draw, &paint, command.rect, command.orientation);
        }
        DisplayListCommandType::PaintTextShadow => {
            let command = read_command::<PaintTextShadow>(payload);
            for layer in span_of_validated_values::<TextShadowLayer>(payload, command.layers).as_slice() {
                // The offset moves the shadow on the page, so it applies outside the turn that sets a vertical run.
                canvas.push_transform(&AffineTransform::identity().translated(layer.offset.x, layer.offset.y));
                let draw = GlyphRunDraw {
                    font_id: command.font_id,
                    glyphs: span_of_validated_values(payload, command.glyphs),
                    baseline_start: command.translation,
                    scale: command.scale,
                    horizontal_scale: command.horizontal_scale,
                    font_smoothing: command.font_smoothing,
                    ..Default::default()
                };
                let paint = Paint {
                    blur_sigma: layer.blur_radius / 2.0,
                    color_glyphs_as_silhouettes: true,
                    ..Paint::new(PaintSource::Color(layer.color))
                };
                draw_glyph_run_along_orientation(canvas, &draw, &paint, command.rect, command.orientation);
                canvas.pop();
            }
        }
        DisplayListCommandType::FillRectWithRoundedCorners => {
            let command = read_command::<FillRectWithRoundedCorners>(payload);
            let color = if command.background_color_animation_effect.is_none() {
                command.color
            } else {
                tree.sampled_background_color(command.background_color_animation_effect)
                    .unwrap_or(command.color)
            };
            let shape = Shape::RoundedRect(rounded_rect(command.rect, command.corner_radii));
            canvas
                .painter
                .fill(&shape, &color_paint(color, 1.0, ShouldAntiAlias::Yes));
        }
        DisplayListCommandType::PaintCaret => {
            let command = read_command::<PaintCaret>(payload);
            if caret_is_visible_at_time(&command, context.frame.time_ns) {
                let paint = color_paint(command.color, 1.0, ShouldAntiAlias::Yes);
                canvas.painter.fill(&Shape::Rect(command.rect.to_float()), &paint);
            }
        }
        DisplayListCommandType::PaintScrollBar => {
            let command = read_command::<PaintScrollBar>(payload);
            let scrollbar =
                scrollbar_presented_by_frame(context.frame.scrollbars, context.frame.scroll_offsets, &command);
            paint_scrollbar(
                canvas.painter,
                &match context.scrollbar_part {
                    Some(part) => only_part_of_scrollbar(scrollbar, part),
                    None => scrollbar,
                },
            );
        }
        DisplayListCommandType::DrawCompositedContext => {
            let command = read_command::<DrawCompositedContext>(payload);
            let mut dst_rect = command.dst_rect;
            // Where it does not snap, the fractional origin keeps the raster phase of surrounding content.
            let snaps_to_device_pixels = command.snap_origin_if_untransformed
                && tree.translations_snap_to_device_pixels(command.spatial_node_index);
            if snaps_to_device_pixels {
                dst_rect.x = dst_rect.x.round();
                dst_rect.y = dst_rect.y.round();
                dst_rect.width = dst_rect.width.round();
                dst_rect.height = dst_rect.height.round();
            }
            let Some(resolved_context) = context.frame.composited_contexts.resolve(
                command.child_context_id.0,
                dst_rect,
                &canvas.matrix(),
                canvas.visible_rect(),
            ) else {
                return;
            };
            let (content_rect, held_rect) = (resolved_context.content_rect, resolved_context.held_content_rect);
            if resolved_context.surface.is_null() || content_rect.is_empty() || held_rect.is_empty() {
                return;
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
            let draw = ImageDraw {
                src_rect: OptionalFloatRect::some(held_rect),
                dst_rect: held_dst_rect,
                scaling_mode: command.scaling_mode,
                ..Default::default()
            };
            let source = ImageSource::Surface(resolved_context.surface);
            canvas
                .painter
                .with_image(&source, &mut |painter, image| painter.draw_image(image, &draw));
        }
        DisplayListCommandType::DrawScaledDecodedImageFrame => {
            let command = read_command::<DrawScaledDecodedImageFrame>(payload);
            let source = ImageSource::ImageFrame(ImageFrameSource {
                id: command.frame_id,
                apply_force_dark: command.apply_force_dark,
                force_dark_as_fill: command.force_dark_as_fill,
            });
            let draw = ImageDraw {
                src_rect: command.src_rect().into(),
                dst_rect: command.dst_rect,
                scaling_mode: command.scaling_mode,
                blend: command.blend,
                ..Default::default()
            };
            canvas
                .painter
                .with_image(&source, &mut |painter, image| painter.draw_image(image, &draw));
        }
        DisplayListCommandType::DrawCanvas => {
            let command = read_command::<DrawCanvas>(payload);
            let Some(surface) = (context.frame.current_canvas_surface)(command.canvas_id) else {
                return;
            };
            let draw = ImageDraw {
                dst_rect: command.dst_rect.to_float(),
                scaling_mode: command.scaling_mode,
                ..Default::default()
            };
            let source = ImageSource::Canvas(surface);
            canvas
                .painter
                .with_image(&source, &mut |painter, image| painter.draw_image(image, &draw));
        }
        DisplayListCommandType::DrawVideoFrame => {
            let command = read_command::<DrawVideoFrame>(payload);
            let sink_handle = command.video_sink_handle;
            let Some(frame) = (context.frame.current_video_frame)(sink_handle) else {
                return;
            };
            let draw = ImageDraw {
                dst_rect: command.dst_rect.to_float(),
                scaling_mode: command.scaling_mode,
                ..Default::default()
            };
            let source = ImageSource::VideoFrame { sink_handle, frame };
            canvas
                .painter
                .with_image(&source, &mut |painter, image| painter.draw_image(image, &draw));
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
                ..Default::default()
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
            let command = read_command::<DrawRepeatedTile>(payload);
            if command.tile_size.is_empty() || command.dst_rect.is_empty() || command.tile_step.is_empty() {
                return;
            }
            let tile_records = span_bytes(payload, command.tile);
            let pattern = ImagePattern {
                tile_rect: command.dst_rect,
                tile_step: command.tile_step,
                repeat: command.repeat,
                scaling_mode: command.scaling_mode,
                ..Default::default()
            };
            if picture_of_spaced_tile_loses_detail(&canvas.matrix(), command.dst_rect, command.tile_step)
                && let tiles = visible_tiles(&pattern, command.clip_rect, canvas)
                && tiles.are_few()
            {
                replay_large_tiles(&command, &tiles, &pattern, tile_records, context, canvas);
                return;
            }
            let raster_scale = raster_scale_of_repeated_tile(
                &canvas.matrix(),
                command.dst_rect.width,
                command.dst_rect.height,
                command.tile_size,
            );
            let (size, recorded_size) = if raster_scale.is_some() {
                (command.tile_size, None)
            } else {
                let tiles = visible_tiles(&pattern, command.clip_rect, canvas);
                if tiles.are_few() {
                    replay_large_tiles(&command, &tiles, &pattern, tile_records, context, canvas);
                    return;
                }
                (
                    reduced_size_of_repeated_tile(command.tile_size),
                    Some(command.tile_size),
                )
            };
            let raster_scale = raster_scale.unwrap_or(1);
            let tile = TileRaster {
                cache_key: (!records_draw_live_content(tile_records, context.frame.stable_image))
                    .then(|| tile_raster_cache_key(tile_records, command.tile_size, raster_scale)),
                size,
                raster_scale,
                recorded_size,
            };
            let Some(raster) = raster_of_tile(&tile, tile_records, context, canvas) else {
                let tiles = visible_tiles(&pattern, command.clip_rect, canvas);
                if tiles.are_few() {
                    replay_large_tiles(&command, &tiles, &pattern, tile_records, context, canvas);
                }
                return;
            };
            let source = PaintSource::RasterPattern(&*raster, pattern);
            fill_with_tiles(source, &pattern, command.clip_rect, command.blend, canvas);
        }
        DisplayListCommandType::DrawRepeatedDecodedImageFrame => {
            let command = read_command::<DrawRepeatedDecodedImageFrame>(payload);
            let pattern = ImagePattern {
                tile_rect: command.dst_rect,
                tile_step: command.tile_step,
                repeat: command.repeat,
                scaling_mode: command.scaling_mode,
                apply_force_dark: command.apply_force_dark,
                force_dark_as_fill: command.force_dark_as_fill,
                ..Default::default()
            };
            if picture_of_spaced_tile_loses_detail(&canvas.matrix(), command.dst_rect, command.tile_step)
                && let tiles = visible_tiles(&pattern, command.clip_rect, canvas)
                && tiles.are_few()
            {
                let source = ImageSource::ImageFrame(ImageFrameSource {
                    id: command.frame_id,
                    apply_force_dark: command.apply_force_dark,
                    force_dark_as_fill: command.force_dark_as_fill,
                });
                draw_tiles_one_by_one(
                    &tiles,
                    &pattern,
                    command.clip_rect,
                    command.blend,
                    canvas,
                    &mut |canvas, rect| {
                        let draw = ImageDraw {
                            dst_rect: rect,
                            scaling_mode: command.scaling_mode,
                            ..Default::default()
                        };
                        canvas
                            .painter
                            .with_image(&source, &mut |painter, image| painter.draw_image(image, &draw));
                    },
                );
                return;
            }
            let source = PaintSource::ImageFramePattern(command.frame_id, pattern);
            fill_with_tiles(source, &pattern, command.clip_rect, command.blend, canvas);
        }
        DisplayListCommandType::DrawTiledDecodedImageFrame => {
            let command = read_command::<DrawTiledDecodedImageFrame>(payload);
            let pattern = ImagePattern {
                source_rect: OptionalFloatRect::some(command.src_rect),
                tile_rect: command.tile_rect,
                tile_step: command.tile_step,
                repeat: command.repeat,
                scaling_mode: command.scaling_mode,
                apply_force_dark: command.apply_force_dark,
                ..Default::default()
            };
            canvas.painter.fill(
                &Shape::Rect(command.painted_rect),
                &Paint::new(PaintSource::ImageFramePattern(command.frame_id, pattern)),
            );
        }
        DisplayListCommandType::PaintVectorImage => {
            let mut command = read_command::<PaintVectorImage>(payload);
            let records = span_bytes(payload, command.records);
            let vector_image_frame = context.frame.without_scroll_offsets_or_scrollbars();
            let vector_image_context = RecordsContext {
                tree: context.tree,
                frame: &vector_image_frame,
                scrollbar_part: context.scrollbar_part,
            };
            command.apply_force_dark = command.apply_force_dark
                && force_dark_inverts_vector_image(&command, records, &vector_image_context, canvas);
            if !draw_vector_image_from_raster(&command, records, &vector_image_context, canvas) {
                replay_vector_image_in_place(&command, records, &vector_image_context, canvas);
            }
        }
        DisplayListCommandType::PaintLinearGradient => {
            let command = read_command::<PaintLinearGradient>(payload);
            let rect = command.gradient_rect;
            let (sin, cos) = math::sincos((90.0 - command.gradient_angle) * std::f32::consts::PI / 180.0);
            let length = (rect.height * sin).abs() + (rect.width * cos).abs();
            let center = FloatPoint {
                x: rect.x + rect.width / 2.0,
                y: rect.y + rect.height / 2.0,
            };
            // Starting and ending points before rotation (0deg / "to top")
            let start_point = FloatPoint {
                x: center.x,
                y: center.y + (0.5 - command.first_stop_position) * length,
            };
            let gradient = Gradient {
                start_point,
                end_point: FloatPoint {
                    x: start_point.x,
                    y: start_point.y + command.repeat_length * -length,
                },
                transform: rotation_about(center, command.gradient_angle),
                ..css_gradient(payload, command.color_stops, command.interpolation_method)
            };
            canvas.painter.fill(
                &Shape::Rect(rect),
                &Paint {
                    blend: command.blend,
                    anti_aliased: false,
                    ..Paint::new(PaintSource::Gradient(gradient))
                },
            );
        }
        DisplayListCommandType::PaintRadialGradient => {
            let command = read_command::<PaintRadialGradient>(payload);
            let center = FloatPoint {
                x: command.center.x + command.rect.x as f32,
                y: command.center.y + command.rect.y as f32,
            };
            let gradient = Gradient {
                kind: GradientKind::TwoCircleRadial,
                start_point: center,
                end_point: center,
                start_radius: command.size.height * command.start_radius,
                end_radius: command.size.height * command.end_radius,
                transform: radial_gradient_transform(center, command.size),
                ..css_gradient(payload, command.color_stops, command.interpolation_method)
            };
            canvas.painter.fill(
                &Shape::Rect(command.rect.to_float()),
                &Paint {
                    blend: command.blend,
                    ..Paint::new(PaintSource::Gradient(gradient))
                },
            );
        }
        DisplayListCommandType::PaintConicGradient => {
            let command = read_command::<PaintConicGradient>(payload);
            let center = FloatPoint {
                x: command.position.x + command.rect.x as f32,
                y: command.position.y + command.rect.y as f32,
            };
            let gradient = Gradient {
                kind: GradientKind::Sweep,
                start_point: center,
                // The stops run from the first stop's fraction of a turn across as many turns as the gradient's span.
                start_angle: command.first_stop_position * 360.0,
                end_angle: (command.first_stop_position + command.repeat_length) * 360.0,
                transform: rotation_about(center, -90.0 + command.start_angle),
                spread_method: DisplayListGradientSpreadMethod::Repeat,
                ..css_gradient(payload, command.color_stops, command.interpolation_method)
            };
            canvas.painter.fill(
                &Shape::Rect(command.rect.to_float()),
                &Paint {
                    blend: command.blend,
                    ..Paint::new(PaintSource::Gradient(gradient))
                },
            );
        }
        // The backdrop filter is applied by the layer of the effect the command records under.
        DisplayListCommandType::BackdropFilterRegion => {}
        DisplayListCommandType::FillPath => {
            let command = read_command::<FillPath>(payload);
            let shape = Shape::Path {
                bytes: span_bytes(payload, command.path_data),
                winding_rule: command.winding_rule,
            };
            let paint = color_paint(command.paint.color, command.opacity, command.should_anti_alias);
            paint_path(&shape, None, command.paint, paint, payload, context, canvas);
        }
        DisplayListCommandType::StrokePath => {
            let command = read_command::<StrokePath>(payload);
            let stroke = Stroke {
                thickness: command.thickness,
                cap_style: command.cap_style,
                join_style: command.join_style,
                miter_limit: command.miter_limit,
                dash_array: span_of_validated_values(payload, command.dash_array),
                dash_offset: command.dash_offset,
            };
            let shape = Shape::Path {
                bytes: span_bytes(payload, command.path_data),
                winding_rule: WindingRule::Nonzero,
            };
            let paint = color_paint(command.paint.color, command.opacity, command.should_anti_alias);
            paint_path(&shape, Some(&stroke), command.paint, paint, payload, context, canvas);
        }
        DisplayListCommandType::DrawLine => draw_line(canvas.painter, &read_command::<DrawLine>(payload)),
        DisplayListCommandType::FillRoundedRectRing => {
            fill_rounded_rect_ring(canvas, tree, &read_command::<FillRoundedRectRing>(payload));
        }
        DisplayListCommandType::PaintOuterBoxShadow => {
            let command = read_command::<PaintOuterBoxShadow>(payload);
            canvas.push_clip(&ReplayClip {
                rect: command.device_content_rect.to_float(),
                corner_radii: command.content_corner_radii,
                mode: ClipMode::Difference,
                anti_aliased: true,
            });
            let shadow = Shape::RoundedRect(rounded_rect(command.shadow_rect, command.shadow_corner_radii));
            let paint = shadow_paint(command.color, command.blur_radius);
            canvas.painter.fill(&shadow, &paint);
            canvas.pop();
        }
        DisplayListCommandType::PaintInnerBoxShadow => {
            let command = read_command::<PaintInnerBoxShadow>(payload);
            canvas.push_clip(&ReplayClip {
                rect: command.device_content_rect.to_float(),
                corner_radii: command.content_corner_radii,
                mode: ClipMode::Intersect,
                anti_aliased: true,
            });
            let inner = rounded_rect(command.inner_shadow_rect, command.inner_shadow_corner_radii);
            let shadow = Shape::RoundedRectRing {
                outer: RoundedRect {
                    rect: command.outer_shadow_rect.to_float().united(inner.rect),
                    corner_radii: Default::default(),
                },
                inner,
            };
            let paint = shadow_paint(command.color, command.blur_radius);
            canvas.painter.fill(&shadow, &paint);
            canvas.pop();
        }
        DisplayListCommandType::PaintPathBoxShadow => {
            paint_path_box_shadow(canvas, &read_command::<PaintPathBoxShadow>(payload), payload);
        }
        DisplayListCommandType::DrawEllipse => {
            let command = read_command::<DrawEllipse>(payload);
            let stroke = plain_stroke(command.thickness as f32);
            let shape = Shape::Ellipse(command.rect.to_float());
            let paint = color_paint(command.color, 1.0, ShouldAntiAlias::Yes);
            canvas.painter.stroke(&shape, &stroke, &paint);
        }
        DisplayListCommandType::DrawRect => {
            let command = read_command::<DrawRect>(payload);
            let stroke = plain_stroke(1.0);
            let shape = Shape::Rect(command.rect.to_float());
            let paint = color_paint(command.color, 1.0, ShouldAntiAlias::Yes);
            canvas.painter.stroke(&shape, &stroke, &paint);
        }
        DisplayListCommandType::DeclareMaskContent
        | DisplayListCommandType::CompositorWheelHitTestTarget
        | DisplayListCommandType::CompositorWheelHitTestTargetWithCornerRadii
        | DisplayListCommandType::CompositorMainThreadWheelEventRegion
        | DisplayListCommandType::CompositorScrollbar
        | DisplayListCommandType::CompositorBlockingWheelEventRegion
        | DisplayListCommandType::CompositorNestedContextWheelRegion => {
            unreachable!("the replay skips declarations of mask content and compositor metadata")
        }
        DisplayListCommandType::Canvas2DFillPath
        | DisplayListCommandType::Canvas2DSolidFillPath
        | DisplayListCommandType::Canvas2DSolidStrokePath
        | DisplayListCommandType::Canvas2DStrokePath
        | DisplayListCommandType::Canvas2DDrawGlyphRuns
        | DisplayListCommandType::Canvas2DClearRect
        | DisplayListCommandType::Canvas2DDrawImageFrame
        | DisplayListCommandType::Canvas2DDrawCanvas
        | DisplayListCommandType::Canvas2DDrawVideoFrame
        | DisplayListCommandType::Canvas2DSetTransform
        | DisplayListCommandType::Canvas2DSave
        | DisplayListCommandType::Canvas2DRestore
        | DisplayListCommandType::Canvas2DClipPath
        | DisplayListCommandType::Canvas2DReset
        | DisplayListCommandType::Canvas2DClearCanvas
        | DisplayListCommandType::Canvas2DPutImageFrame
        | DisplayListCommandType::Canvas2DPutPixels => {
            unreachable!("validation keeps the commands of the canvas 2D stream out of a display list")
        }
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
struct ReplayScratchStorage {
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

fn take_replay_scratch_storage() -> ReplayScratchStorage {
    WARM_REPLAY_SCRATCH_STORAGE.with(|slot| slot.borrow_mut().take().unwrap_or_default())
}

fn return_replay_scratch_storage(mut storage: ReplayScratchStorage) {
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
    /// The geometry of the list for the replays of one frame that share the scroll offsets and the raster root
    /// of this one, which the first of them to need it works out for them all.
    pub geometry_shared_among_replays: Option<&'a GeometrySharedAmongReplays>,
}

/// Geometry shared by the tiles of one raster space in a frame. Effect bounds are in the effect's own
/// space. The depth sort is in raster space, before the translation to a particular tile.
#[derive(Default)]
pub struct GeometrySharedAmongReplays {
    effect_geometry_by_effect_index: OnceCell<Vec<EffectGeometry>>,
    depth_sorted_plan: OnceCell<DepthSortedReplayPlan>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SwitchResult {
    Switched,
    CulledByEffect,
}

struct ReplayDriver<'a, Painter: ReplayPainter + ?Sized> {
    tree: &'a VisualContextTree,
    display_list: &'a DisplayListStorage,
    frame: &'a ReplayFrame<'a>,
    root_group_color: Color,
    selection: ReplaySelection<'a>,
    canvas: ReplayCanvas<'a, Painter>,
    world: WorldTransformsWorkedOutAsRead<'a>,
    culling: TreeCullingScratch,
    tree_sorts_planes_by_depth: bool,
    replay_base_matrix: FloatMatrix4x4,
    canvas_stack: Vec<CanvasStackEntry>,
    target_canvas_stack: Vec<CanvasStackEntry>,
    clip_and_effect_of_canvas_stack: Option<(ClipNodeIndex, EffectNodeIndex)>,
    effect_geometry_by_effect_index: Vec<EffectGeometry>,
    effect_geometry_is_computed: bool,
    effects_left_to_composite_around_composited_effect: Vec<bool>,
    clips_left_to_composite_around_composited_effect: Vec<bool>,
    content_reads_layer_by_effect_index: Option<Vec<bool>>,
    first_backdrop_drawn_by_masks_by_reading_mask: std::cell::OnceCell<Vec<EffectNodeIndex>>,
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
        filter_bytes,
        filter_bytes_size,
        backdrop_filter_bytes,
        backdrop_filter_bytes_size,
        backdrop_region,
        backdrop_corner_radii,
        filter_cache_key,
        content_bounds: OptionalFloatRect::from(content_bounds),
        ..Default::default()
    }
}

fn plain_layer_of_bounds(content_bounds: Option<FloatRect>) -> ReplayLayer {
    ReplayLayer {
        content_bounds: OptionalFloatRect::from(content_bounds),
        ..Default::default()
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
        ..Default::default()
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

impl<Painter: ReplayPainter + ?Sized> ReplayDriver<'_, Painter> {
    fn run_can_filter_image_directly(&self, run: ListSpan) -> bool {
        let (header, payload) = self.display_list.record_at(run.begin);
        if header.command_type != DisplayListCommandType::DrawScaledDecodedImageFrame
            || HEADER_SIZE + payload.len() != (run.end.offset - run.begin.offset) as usize
        {
            return false;
        }
        let image = read_command::<DrawScaledDecodedImageFrame>(payload);
        // Interpolated samples round to the surface precision before the filter is applied.
        // Keep the layer for those images so that the filter sees the same colors.
        matches!(image.scaling_mode, ScalingMode::None | ScalingMode::NearestNeighbor) && { image.blend }
            == Blend::NORMAL
    }

    fn clip_is_left_to_composite(&self, clip: ClipNodeIndex) -> bool {
        clip_is_left_to_composite(
            self.selection.clips_left_to_composite,
            &self.clips_left_to_composite_around_composited_effect,
            clip,
        )
    }

    // Under dynamic MSAA, Skia rasters some content, such as antialiased rounded rects, differently into a layer than
    // into the surface below it, so the tiles get the effect's content inside a layer too.
    fn push_plain_layer_standing_in_for(&mut self, effect: EffectNodeIndex) {
        let spatial = self.tree.effect_nodes[effect.0 as usize].spatial;
        self.ensure_canvas_matrix_in_draw_space_of(spatial);
        let content_bounds = self.layer_content_bounds_in_effect_space(effect, spatial);
        self.canvas.push_layer(&plain_layer_of_bounds(content_bounds));
    }

    // https://drafts.fxtf.org/filter-effects-2/#BackdropRoot
    // An element with a backdrop filter is a backdrop root, so what reads the backdrop inside it reads only the
    // element's own content, not the filtered backdrop its layer starts with.
    fn effect_isolates_content_from_filtered_backdrop(&mut self, effect: EffectNodeIndex) -> bool {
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

    fn effect_is_left_to_composite(&self, effect: EffectNodeIndex) -> bool {
        self.effects_left_to_composite_around_composited_effect
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    fn effect_layer_is_pushed(&self, effect: EffectNodeIndex) -> bool {
        self.tree.effect_pushes_layer_at_replay(effect)
            && !(self.selection.skip_root_isolation_layer && self.tree.root_isolation_effect == Some(effect))
    }

    fn ensure_canvas_matrix_in_draw_space_of(&mut self, spatial: SpatialNodeIndex) {
        let draw_space = self.world.draw_space_of(spatial);
        if self.canvas.draw_space() != Some(draw_space) {
            self.canvas
                .set_matrix(&self.world.to_root_matrix(draw_space), Some(draw_space));
        }
    }

    fn effect_geometry(&mut self, effect: EffectNodeIndex) -> EffectGeometry {
        if let Some(shared) = self.selection.geometry_shared_among_replays {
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

    fn layer_content_bounds_in_effect_space(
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

    // https://drafts.fxtf.org/filter-effects-2/#backdrop-filter-operation
    // The masks of a box with a backdrop filter apply to the filtered backdrop too. A layer reads its backdrop from
    // the layer around it, so the layer that the outermost of the box's masks is composited into starts with the
    // filtered backdrop, and the box's effects layer inside the masks draws none. Opacity and blending come after
    // masking, so that layer applies them too. The filter of the box stays with its effects layer.
    fn layer_with_backdrop_for_outermost_mask(
        &self,
        mask_index_in_target_canvas_stack: usize,
        mask: &crate::visual_context::MaskData,
    ) -> Option<ReplayLayer> {
        if !mask.masks_backdrop {
            return None;
        }
        let tree = self.tree;
        let CanvasStackEntry::Effect(mask_effect) = self.target_canvas_stack[mask_index_in_target_canvas_stack] else {
            unreachable!("a mask is an effect");
        };
        let parent = tree.effect_nodes[mask_effect.0 as usize].parent;
        let is_inside_outer_mask_of_backdrop = !parent.is_none()
            && matches!(&tree.effect_nodes[parent.0 as usize].data, EffectNodeData::Mask(data) if data.masks_backdrop);
        if is_inside_outer_mask_of_backdrop {
            return None;
        }
        let backdrop_effect_in_target_canvas_stack = self.target_canvas_stack[mask_index_in_target_canvas_stack + 1..]
            .iter()
            .find_map(|entry| match *entry {
                CanvasStackEntry::Effect(effect) if backdrop_is_drawn_by_masks(tree, effect) => Some(effect),
                _ => None,
            });
        // Compositing a mask's content enters the mask without the effect whose backdrop it draws.
        let backdrop_effect = backdrop_effect_in_target_canvas_stack.or_else(|| {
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
    fn backdrop_blur_edge(&self, effect: EffectNodeIndex) -> OptionalFloatRect {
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
        OptionalFloatRect::from(Some(blur_edge))
    }

    // https://drafts.fxtf.org/filter-effects-2/#BackdropRoot
    // The root element group is a backdrop root, yet engines read the canvas surface below it into the backdrop, see
    // https://github.com/w3c/fxtf-drafts/issues/557. Skia reads a backdrop from the parent layer only, so a layer
    // whose nearest enclosing effect is the root isolation effect reads its backdrop over the color the canvas holds
    // outside every layer. Any other effect is a backdrop root, even one that pushes no layer, such as will-change.
    fn backdrop_base_color(&self, layer_effect: EffectNodeIndex) -> Color {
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

    // Each effect goes right inside its output clip.
    fn build_target_canvas_stack(&mut self, context: ContextRef) {
        let tree = self.tree;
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
        let mut entered_clip_depth = self.culling.clip_depth(entered_clip);
        let mut target_clip_depth = self.culling.clip_depth(target_clip);
        let mut clips_to_pop = 0;
        while entered_clip != target_clip {
            if entered_clip_depth >= target_clip_depth {
                entered_clip = self.tree.clip_nodes[entered_clip.0 as usize].parent;
                entered_clip_depth -= 1;
                clips_to_pop += 1;
            } else {
                self.target_canvas_stack.push(CanvasStackEntry::Clip(target_clip));
                target_clip = self.tree.clip_nodes[target_clip.0 as usize].parent;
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
        let tree = self.tree;
        self.clip_and_effect_of_canvas_stack = None;
        while self.canvas_stack.len() > length {
            match self.canvas_stack.pop().expect("the canvas stack is not empty") {
                CanvasStackEntry::Clip(clip) if self.clip_is_left_to_composite(clip) => {}
                CanvasStackEntry::Clip(_) => self.canvas.pop(),
                CanvasStackEntry::Effect(effect) if self.effect_is_left_to_composite(effect) => {
                    if self.effect_layer_is_pushed(effect) {
                        self.canvas.pop();
                    }
                }
                CanvasStackEntry::Effect(effect) => {
                    let node = &tree.effect_nodes[effect.0 as usize];
                    match &node.data {
                        EffectNodeData::Effects(_) => {
                            if self.effect_layer_is_pushed(effect) {
                                if self.effect_isolates_content_from_filtered_backdrop(effect) {
                                    self.canvas.pop();
                                }
                                self.canvas.pop();
                            }
                        }
                        EffectNodeData::Mask(mask) => {
                            self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                            self.canvas.push_layer(&layer_masking_the_layer_around_it(mask.kind));
                            self.canvas.push_clip(&aliased_clip_to(mask.rect.to_float()));
                            if let Some(content) = self.display_list.records_of_mask_content(effect) {
                                let records_context = RecordsContext {
                                    tree,
                                    frame: self.frame,
                                    scrollbar_part: self.selection.scrollbar_part,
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
    fn switch_to_context(&mut self, context: ContextRef, run: Option<ListSpan>) -> SwitchResult {
        if self.clip_and_effect_of_canvas_stack == Some((context.clip, context.effect)) {
            return SwitchResult::Switched;
        }

        let tree = self.tree;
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
                CanvasStackEntry::Clip(clip) if self.clip_is_left_to_composite(clip) => {}
                CanvasStackEntry::Clip(clip) => {
                    let node = &tree.clip_nodes[clip.0 as usize];
                    self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                    match &node.data {
                        ClipNodeData::Rect(clip) => self.canvas.push_clip(&replay_clip_of(clip)),
                        ClipNodeData::Path(clip_path) => {
                            self.canvas.push_clip_path(&clip_path.path, clip_path.fill_rule);
                            self.canvas.level.path_clip = self.canvas.draw_space().map(|space| (clip, space));
                        }
                        ClipNodeData::Dead => unreachable!("a run never records under a tombstoned clip"),
                    }
                }
                CanvasStackEntry::Effect(effect) if self.effect_is_left_to_composite(effect) => {
                    if self.effect_layer_is_pushed(effect) {
                        self.push_plain_layer_standing_in_for(effect);
                    }
                }
                CanvasStackEntry::Effect(effect) => {
                    let node = &tree.effect_nodes[effect.0 as usize];
                    if node.data.pushes_layer() && run.is_some() {
                        let layer_output_is_culled = match self.effect_geometry(effect).output {
                            Extent::Nothing => true,
                            Extent::Within(output) => self.canvas.hides(&self.world.draw_matrix(node.spatial), output),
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
                            if self.effect_layer_is_pushed(effect) {
                                self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                                let content_bounds = self.layer_content_bounds_in_effect_space(effect, node.spatial);
                                let mut layer =
                                    replay_layer_of(effects, layer_filter_cache_key(tree, effect), content_bounds);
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
                                } else if effects.filter.is_some()
                                    && effects.opacity == 1.0
                                    && effects.blend_mode == CompositingAndBlendingOperator::Normal
                                    && effect == context.effect
                                    && let Some(run) = run
                                    && self.effect_geometry(effect).input_count == 1
                                {
                                    layer.filters_single_image = self.run_can_filter_image_directly(run);
                                }
                                // The canvas fill was recorded before this group. Where it painted opaque pixels,
                                // the painter can blend text directly into them.
                                if tree.root_isolation_effect == Some(effect) && !effects.needs_layer() {
                                    self.canvas.push_plain_layer_unless_over_opaque_text_background(&layer);
                                } else {
                                    self.canvas.push_layer(&layer);
                                }
                                if self.effect_isolates_content_from_filtered_backdrop(effect) {
                                    self.canvas.push_layer(&plain_layer_of_bounds(content_bounds));
                                }
                            }
                        }
                        EffectNodeData::Mask(mask) => {
                            self.ensure_canvas_matrix_in_draw_space_of(node.spatial);
                            let masked_layer = self
                                .layer_with_backdrop_for_outermost_mask(target_entry_index, mask)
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
        let display_list = self.display_list;
        for (chunk_index, begin_offset, end_offset) in display_list.parts_of_span(span) {
            let chunk = display_list.chunk(chunk_index);
            let first_run_index_in_chunk = chunk.index_of_first_run_ending_after(begin_offset);
            for (run_index_in_chunk, run) in chunk.runs().iter().enumerate().skip(first_run_index_in_chunk) {
                if run.offset >= end_offset {
                    break;
                }
                self.execute_run_records(
                    display_list.first_run_of_chunk(chunk_index) + run_index_in_chunk,
                    chunk_index,
                    *run,
                    run.offset.max(begin_offset),
                    (run.offset + run.size).min(end_offset),
                );
            }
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
        if self.world.is_backface_culled(run.context.spatial) {
            return;
        }
        if self.culling.context_culls_everything(run.context) {
            return;
        }
        if run.ink_bounds.is_empty() {
            return;
        }
        // NB: A tile may replay just part of the run. Only the whole run tells us whether an image is alone.
        let whole_run = ListSpan::of_run(chunk_index, &run);
        if self.switch_to_context(run.context, Some(whole_run)) == SwitchResult::CulledByEffect {
            return;
        }
        if self
            .canvas
            .hides(&self.world.draw_matrix(run.context.spatial), run.ink_bounds.to_float())
        {
            return;
        }
        self.ensure_canvas_matrix_in_draw_space_of(run.context.spatial);
        let display_list = self.display_list;
        let records = &display_list.chunk(chunk_index).records()[begin_offset as usize..end_offset as usize];
        let records_context = RecordsContext {
            tree: self.tree,
            frame: self.frame,
            scrollbar_part: self.selection.scrollbar_part,
        };
        Painter::execute_run(&mut self.canvas, run_index, records, &records_context);
    }

    fn execute_selected_records_of_run(&mut self, run_index: usize) {
        let run_span = self.display_list.span_of_run(run_index);
        let Some(record_spans) = self.selection.record_spans else {
            self.execute_record_span(run_span);
            return;
        };
        let first_span_index = record_spans.partition_point(|span| span.end <= run_span.begin);
        for span in &record_spans[first_span_index..] {
            if span.begin >= run_span.end {
                break;
            }
            self.execute_record_span(ListSpan {
                begin: span.begin.max(run_span.begin),
                end: span.end.min(run_span.end),
            });
        }
    }

    /// The plan that sorts the planes `runs` are drawn in by depth, under the matrices of `world`.
    fn depth_sorted_plan_of<'r>(
        &self,
        runs: impl IntoIterator<Item = &'r DisplayListCommandRun>,
        world: &impl SpatialNodeTransforms,
    ) -> DepthSortedReplayPlan {
        let tree = self.tree;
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
            &self.culling,
        )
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

    fn execute_depth_sorted_plan(&mut self, plan: &DepthSortedReplayPlan, translation: FloatVector3) {
        let tree = self.tree;
        let root_isolation_effect = tree.root_isolation_effect;
        let canvas_stack_length_below_plane_clips = usize::from(root_isolation_effect.is_some());
        let mut translated_vertices = Vec::new();
        // A split plane can itself contain a 3D rendering context. Skip everything within an empty
        // plane clip, including any nested clips, without building paths on the painter.
        let mut skipped_plane_clip_depth = 0usize;
        for &step in &plan.steps {
            if skipped_plane_clip_depth > 0 {
                match step {
                    DepthSortedReplayStep::PushPlaneClip { .. } => skipped_plane_clip_depth += 1,
                    DepthSortedReplayStep::PopPlaneClip => skipped_plane_clip_depth -= 1,
                    DepthSortedReplayStep::RunSpan { .. } => {}
                }
                continue;
            }
            match step {
                DepthSortedReplayStep::RunSpan { first_run, run_count } => {
                    let first_run_index = first_run as usize;
                    for run_index in first_run_index..first_run_index + run_count as usize {
                        self.execute_selected_records_of_run(run_index);
                    }
                }
                DepthSortedReplayStep::PushPlaneClip {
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
                            None,
                        );
                    }
                    self.restore_canvas_stack_to_length(canvas_stack_length_below_plane_clips);
                    let vertex_offset = vertex_offset as usize;
                    let vertices = &plan.vertices[vertex_offset..vertex_offset + vertex_count as usize];
                    let vertices = if translation == FloatVector3::default() {
                        vertices
                    } else {
                        translated_vertices.clear();
                        translated_vertices.extend(vertices.iter().map(|vertex| *vertex + translation));
                        &translated_vertices
                    };
                    let clip_bounds = self.canvas.bounds_with_plane_clip(vertices);
                    if clip_bounds.is_some_and(FloatRect::is_empty) {
                        skipped_plane_clip_depth = 1;
                        continue;
                    }
                    self.canvas.push_device_space_plane_clip(vertices, clip_bounds);
                }
                DepthSortedReplayStep::PopPlaneClip => {
                    self.restore_canvas_stack_to_length(canvas_stack_length_below_plane_clips);
                    self.canvas.pop();
                }
            }
        }
    }

    fn execute(&mut self) {
        if let Some(record_spans) = self.selection.record_spans
            && !(self.tree_sorts_planes_by_depth && self.spans_hold_records_sorted_by_depth(record_spans))
        {
            for span in record_spans {
                self.execute_record_span(*span);
            }
        } else if !self.tree_sorts_planes_by_depth {
            self.execute_record_span(self.display_list.whole_span());
        } else if let Some(shared) = self.selection.geometry_shared_among_replays
            && !self.selection.composites_nothing_left_out
            && matrix_translates_by_whole_device_pixels(&self.replay_base_matrix)
        {
            // The plane order and splits are the same in every tile. Sort once in raster space, then
            // translate the projected clips to the tile. A replay that omits clips or effects from
            // culling needs its own plan, since a different set of planes may take part in the sort.
            let plan = shared.depth_sorted_plan.get_or_init(|| {
                let world =
                    WorldTransforms::new(self.tree, self.frame.scroll_offsets, Some(FloatMatrix4x4::identity()));
                self.depth_sorted_plan_of(self.display_list.runs(), &world)
            });
            let translation = self.replay_base_matrix.extract_2d_affine();
            let offset = FloatVector3 {
                x: translation.e(),
                y: translation.f(),
                z: 0.0,
            };
            self.execute_depth_sorted_plan(plan, offset);
        } else {
            let plan = self.depth_sorted_plan_of(self.display_list.runs(), &self.world);
            self.execute_depth_sorted_plan(&plan, FloatVector3::default());
        }

        self.restore_canvas_stack_to_length(0);
        // Spaces were entered by setting the canvas matrix outside any save, so no restore hands it back.
        let replay_base_matrix = self.replay_base_matrix;
        self.canvas.set_matrix(&replay_base_matrix, None);
    }
}

/// Replays the list into `canvas`.
pub fn replay_display_list<Painter: ReplayPainter + ?Sized>(
    tree: &VisualContextTree,
    display_list: &DisplayListStorage,
    root_group_color: Color,
    frame: &ReplayFrame<'_>,
    selection: ReplaySelection<'_>,
    canvas: ReplayCanvas<'_, Painter>,
) {
    let mut driver = ReplayDriver::new(tree, display_list, root_group_color, frame, selection, canvas);
    driver.execute();
    driver.return_scratch_storage();
}

impl<'a, Painter: ReplayPainter + ?Sized> ReplayDriver<'a, Painter> {
    fn new(
        tree: &'a VisualContextTree,
        display_list: &'a DisplayListStorage,
        root_group_color: Color,
        frame: &'a ReplayFrame<'a>,
        selection: ReplaySelection<'a>,
        canvas: ReplayCanvas<'a, Painter>,
    ) -> Self {
        let replay_base_matrix = canvas.matrix();
        let mut scratch = take_replay_scratch_storage();
        let (effects_left_to_composite, clips_left_to_composite) =
            effects_and_clips_left_to_composite_around(tree, selection.composited_effect);
        if selection.composites_nothing_left_out {
            tree.fill_culling_scratch_leaving_out(
                &mut scratch.culling,
                |clip| clip_is_left_to_composite(selection.clips_left_to_composite, &clips_left_to_composite, clip),
                |effect| {
                    effects_left_to_composite
                        .get(effect.0 as usize)
                        .copied()
                        .unwrap_or(false)
                },
            );
        } else {
            tree.fill_culling_scratch(&mut scratch.culling);
        }
        ReplayDriver {
            tree,
            display_list,
            frame,
            root_group_color,
            selection,
            canvas: ReplayCanvas {
                saved: scratch.canvas_levels,
                ..canvas
            },
            world: WorldTransformsWorkedOutAsRead::new(
                tree,
                frame.scroll_offsets,
                Some(replay_base_matrix),
                selection.raster_root,
                scratch.world,
            ),
            culling: scratch.culling,
            tree_sorts_planes_by_depth: tree.sorts_planes_by_depth()
                && selection.raster_root.is_none()
                && !selection.records_are_of_one_plane,
            replay_base_matrix,
            canvas_stack: scratch.canvas_stack,
            target_canvas_stack: scratch.target_canvas_stack,
            clip_and_effect_of_canvas_stack: None,
            effect_geometry_by_effect_index: scratch.effect_geometry_by_effect_index,
            effect_geometry_is_computed: false,
            effects_left_to_composite_around_composited_effect: effects_left_to_composite,
            clips_left_to_composite_around_composited_effect: clips_left_to_composite,
            content_reads_layer_by_effect_index: None,
            first_backdrop_drawn_by_masks_by_reading_mask: OnceCell::new(),
        }
    }

    fn return_scratch_storage(self) {
        return_replay_scratch_storage(ReplayScratchStorage {
            world: self.world.into_storage(),
            culling: self.culling,
            canvas_levels: self.canvas.into_levels(),
            canvas_stack: self.canvas_stack,
            target_canvas_stack: self.target_canvas_stack,
            effect_geometry_by_effect_index: self.effect_geometry_by_effect_index,
        });
    }
}

/// The compositing of rasters of a frame inside the effects the compositor applies to them as it composites them,
/// which it enters and leaves through the same context switches a replay of the list makes, so that every effect
/// composites as a replay of the list composites it.
pub struct CompositingInsideEffects<'d, 'a, Painter: ReplayPainter + ?Sized> {
    driver: &'d mut ReplayDriver<'a, Painter>,
    canvas_matrix_of_raster_pixels: FloatMatrix4x4,
    canvas_stack_lengths_inside_entered_effects: Vec<usize>,
}

impl<Painter: ReplayPainter + ?Sized> CompositingInsideEffects<'_, '_, Painter> {
    /// Enters `effect` from the innermost effect entered so far, which is one of the effects around it.
    pub fn enter_effect(&mut self, effect: EffectNodeIndex) {
        let node = &self.driver.tree.effect_nodes[effect.0 as usize];
        let context = ContextRef {
            spatial: node.spatial,
            clip: node.output_clip,
            effect,
        };
        self.driver.switch_to_context(context, None);
        self.canvas_stack_lengths_inside_entered_effects
            .push(self.driver.canvas_stack.len());
    }

    /// Leaves the innermost effect entered, which composites what was drawn inside it.
    pub fn leave_effect(&mut self) {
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
    pub fn draw_raster(
        &mut self,
        surface: *mut std::ffi::c_void,
        source_rect: IntRect,
        target_rect: IntRect,
        clips: CompositeClipsOfRaster<'_>,
        target_to_surface: Option<FloatMatrix4x4>,
    ) {
        let filtered = target_to_surface.is_some()
            || !matrix_translates_by_whole_device_pixels(&self.canvas_matrix_of_raster_pixels);
        self.draw_at_raster_pixels_inside_innermost_effect(clips, target_rect, target_to_surface, |canvas| {
            canvas.painter.draw_surface(&SurfaceDraw {
                surface,
                source_rect,
                target_rect,
                filtered,
            });
        });
    }

    /// Fills `rect` of the surface with `color` over what is below, within `clips` of the surface, inside the
    /// innermost effect entered, as a raster all of that color would draw.
    pub fn fill_rect(
        &mut self,
        rect: IntRect,
        color: Color,
        clips: CompositeClipsOfRaster<'_>,
        rect_to_surface: Option<FloatMatrix4x4>,
    ) {
        self.draw_at_raster_pixels_inside_innermost_effect(clips, rect, rect_to_surface, |canvas| {
            canvas.fill_rect_remembering_opaque_text_background(rect, color, CompositingAndBlendingOperator::Normal);
        });
    }

    /// Draws through `drawn_to_raster_pixels`, which maps what `draw` draws to the surface's pixels, where it does not
    /// draw at them, within `clips`, which are at them. `draw` draws within `drawn_rect`.
    fn draw_at_raster_pixels_inside_innermost_effect(
        &mut self,
        clips: CompositeClipsOfRaster<'_>,
        drawn_rect: IntRect,
        drawn_to_raster_pixels: Option<FloatMatrix4x4>,
        draw: impl FnOnce(&mut ReplayCanvas<'_, Painter>),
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
        draw(&mut self.driver.canvas);
        for _ in 0..pushed_clip_count {
            self.driver.canvas.pop();
        }
    }

    /// Replays the records within `span` inside the innermost effect entered, which they are recorded within.
    pub fn replay_records(&mut self, span: ListSpan) {
        self.return_to_innermost_entered_effect();
        self.driver.execute_record_span(span);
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
        self.driver.depth_sorted_plan_of(&runs, &self.driver.world)
    }

    pub fn bounds_in_node_of_rect_of_raster_pixels(&self, node: SpatialNodeIndex, rect: IntRect) -> Option<FloatRect> {
        let rect_on_surface = RectMapping::new(self.canvas_matrix_of_raster_pixels).map_rect(rect.to_float());
        self.driver.world.bounds_in_space_of_root_rect(node, rect_on_surface)
    }

    /// Clips what is composited from now on to the polygon of `vertices`, in the pixels of the surface, until
    /// `pop_plane_clip`, inside the innermost effect entered, which is left only after that.
    pub fn push_plane_clip(&mut self, vertices: &[FloatVector3]) {
        self.return_to_innermost_entered_effect();
        let clip_bounds = self.driver.canvas.bounds_with_plane_clip(vertices);
        self.driver.canvas.push_device_space_plane_clip(vertices, clip_bounds);
    }

    pub fn pop_plane_clip(&mut self) {
        self.return_to_innermost_entered_effect();
        self.driver.canvas.pop();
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

/// Composites rasters of the frame into the surface of `canvas`, which is what `composited_into` says, through
/// `composite`, which draws them at the starting matrix of `canvas` and enters effects as a replay of the list under
/// that matrix would, outside the root isolation layer, which the surface stands for.
pub fn composite_inside_effects<Painter: ReplayPainter + ?Sized>(
    tree: &VisualContextTree,
    display_list: &DisplayListStorage,
    root_group_color: Color,
    frame: &ReplayFrame<'_>,
    composited_into: CompositedInto,
    canvas: ReplayCanvas<'_, Painter>,
    composite: impl FnOnce(&mut CompositingInsideEffects<'_, '_, Painter>),
) {
    let canvas_matrix_of_raster_pixels = canvas.matrix();
    let (composited_effect, frame_edge_backdrop_blurs_mirror_at) = match composited_into {
        CompositedInto::SurfaceOfFrame => (None, None),
        CompositedInto::SurfaceOfPrecompositedEffect {
            effect_composited_around_surface,
            frame_rect,
        } => (effect_composited_around_surface, Some(frame_rect)),
    };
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
        canvas,
    );
    let mut compositing = CompositingInsideEffects {
        driver: &mut driver,
        canvas_matrix_of_raster_pixels,
        canvas_stack_lengths_inside_entered_effects: Vec::new(),
    };
    composite(&mut compositing);
    driver.restore_canvas_stack_to_length(0);
    driver.canvas.set_matrix(&canvas_matrix_of_raster_pixels, None);
    driver.return_scratch_storage();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX;
    use crate::display_list::commands::{ContextRef, FontResourceId, FontSmoothing};
    use crate::display_list::storage::ListPosition;
    use crate::display_list::test_fixtures::fill;
    use crate::node_slot_id::NodeSlotId;
    use crate::visual_context::test_nodes;
    use crate::visual_context::test_nodes::effects;
    use crate::visual_context::{
        BackdropFilterData, BackfaceVisibilityData, ClipMode, EffectsData, MaskData, MaskLayerOrigin, SpatialData,
        TransformData,
    };
    use ak::math;
    use libgfx_rust::{
        CompositingAndBlendingOperator, CornerRadii, FloatRect, MaskKind, perspective_matrix, scale_matrix,
        translation_matrix,
    };

    #[test]
    fn radial_gradient_scale_handles_degenerate_radii() {
        let center = FloatPoint { x: 12.5, y: 25.0 };
        let transform = |width, height| radial_gradient_transform(center, FloatSize { width, height });
        for (width, height) in [(0.0, 0.0), (0.0, 20.0), (20.0, 0.0), (f32::NAN, 20.0), (-1.0, 20.0)] {
            assert_eq!(transform(width, height), AffineTransform::identity());
        }
        assert_eq!(
            transform(20.0, 40.0),
            AffineTransform::new(0.5, 0.0, 0.0, 1.0, 6.25, 0.0)
        );
    }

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
        PushPlaneClip(Vec<FloatVector3>),
        Run(usize),
    }

    struct RecordingPainter {
        events: Vec<PainterEvent>,
        base_matrix: FloatMatrix4x4,
        clip_bounds: IntRect,
        layer_content_bounds: Vec<Option<FloatRect>>,
        layers_filtering_one_image: Vec<bool>,
        backdrop_base_colors: Vec<Color>,
        masked_layers_starting_with_backdrop: Vec<bool>,
        run_record_sizes: Vec<usize>,
        filled_rects: Vec<FloatRect>,
    }

    impl RecordingPainter {
        fn new() -> Self {
            Self {
                events: Vec::new(),
                base_matrix: translation_matrix(100.0, 200.0, 0.0),
                clip_bounds: IntRect::new(i32::MIN / 2, i32::MIN / 2, i32::MAX, i32::MAX),
                layer_content_bounds: Vec::new(),
                layers_filtering_one_image: Vec::new(),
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
                shown_rect: self.clip_bounds,
                allows_lcd_text: false,
            }
        }

        /// A clip that the runs at x = 999 that the tests draw lie outside of.
        fn clipping_x_999_away(mut self) -> Self {
            self.clip_bounds = IntRect::new(0, 0, 1000, 1000);
            self
        }
    }

    impl ReplayPainter for RecordingPainter {
        type Raster = ();
        type Image = ();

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
            self.layers_filtering_one_image.push(layer.filters_single_image);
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
            self.events.push(PainterEvent::PushPlaneClip(vertices.to_vec()));
        }
        fn push_transform(&mut self, _transform: &AffineTransform) {}

        fn push(&mut self) {}
        fn clip_path_bytes(&mut self, _path_bytes: &[u8], _winding_rule: WindingRule, _mode: ClipMode) {}

        fn draw_glyph_run(&mut self, _draw: &GlyphRunDraw<'_>, _paint: &Paint<'_, ()>) {}
        fn bounds_of_glyph_run(&mut self, _draw: &GlyphRunDraw<'_>) -> FloatRect {
            FloatRect::default()
        }
        fn with_image(&mut self, _source: &ImageSource, _use_image: UseImage<'_, Self>) {}
        fn draw_image(&mut self, _image: &(), _draw: &ImageDraw<'_>) {}
        fn paints_on_gpu(&self) -> bool {
            false
        }
        fn make_raster(&mut self, _size: IntSize, _start: CanvasAtStart, _paint: PaintRaster<'_, Self>) -> Option<()> {
            None
        }
        fn draw_raster(&mut self, _raster: &(), _draw: &RasterDraw) {}
        fn paint_image_frame(
            &mut self,
            _size: IntSize,
            _start: CanvasAtStart,
            _paint: PaintRaster<'_, Self>,
        ) -> Option<ImageFrameHandle> {
            None
        }
        fn fill(&mut self, shape: &Shape<'_>, _paint: &Paint<'_, ()>) {
            if let Shape::Rect(rect) = shape {
                self.filled_rects.push(*rect);
            }
        }
        fn stroke(&mut self, _shape: &Shape<'_>, _stroke: &Stroke<'_>, _paint: &Paint<'_, ()>) {}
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

    #[test]
    fn lcd_text_needs_an_opaque_background_only_where_pixels_are_shown() {
        // As in a tile, whose border holds pixels around the page.
        let shown_rect = IntRect::new(1, 1, 200, 100);
        let start = CanvasAtStart {
            matrix: FloatMatrix4x4::identity(),
            // A partial repaint decides as a full one does.
            clip_bounds: IntRect::new(50, 0, 10, 10),
            shown_rect,
            allows_lcd_text: true,
        };
        let draws_with_lcd = |background: IntRect, glyph_bounding_rect: IntRect| {
            let mut painter = RecordingPainter::new();
            let mut rasters = RasterCaches::default();
            let mut canvas = ReplayCanvas::new(start, &mut painter, &mut rasters);
            canvas.fill_rect_remembering_opaque_text_background(
                background,
                Color::from_rgb(255, 255, 255),
                CompositingAndBlendingOperator::Normal,
            );
            canvas.draws_glyph_run_with_lcd_antialiasing(&DrawGlyphRun {
                stroke_width: 0.0,
                font_id: FontResourceId(1),
                glyphs: DisplayListDataSpan::default(),
                rect: glyph_bounding_rect,
                glyph_bounding_rect,
                translation: FloatPoint::default(),
                scale: 1.0,
                horizontal_scale: 1.0,
                color: Color::from_rgb(0, 0, 0),
                orientation: GlyphRunOrientation::Horizontal,
                font_smoothing: FontSmoothing::Auto,
            })
        };
        assert!(draws_with_lcd(shown_rect, IntRect::new(20, 20, 50, 20)));
        assert!(draws_with_lcd(shown_rect, IntRect::new(-10, 20, 300, 20)));
        let left_half = IntRect::new(1, 1, 100, 100);
        assert!(draws_with_lcd(left_half, IntRect::new(-10, 20, 50, 20)));
        assert!(!draws_with_lcd(left_half, IntRect::new(80, 20, 50, 20)));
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
        filtering(Filter::blur(radius, radius, None))
    }

    fn filtering(filter: Filter) -> EffectNodeData {
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: Some(std::sync::Arc::new(filter.serialize())),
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
            ..Default::default()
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
            &mut ReplayCanvas::new(start, painter, &mut RasterCaches::default()),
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
            ReplayCanvas::new(painter.start(), painter, &mut RasterCaches::default()),
        );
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
            ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
        );
        painter
            .events
            .retain(|event| !matches!(event, PainterEvent::SetMatrix(_)));
        painter
    }

    #[test]
    fn filtering_one_image_depends_on_the_whole_layer_even_when_replaying_a_span() {
        use crate::display_list::builder::{DisplayListBuilder, PendingInlineClip};

        let mut tree = identity_tree();
        let brightness = filtering(Filter::color(libgfx_rust::ColorFilterType::Brightness, 0.6, None));
        let layer = effect_under(&mut tree, brightness, EffectNodeIndex::NONE, ClipNodeIndex::NONE);
        let context = context_of(ClipNodeIndex::NONE, layer);
        let image = DrawScaledDecodedImageFrame {
            dst_rect: visible_bounds().to_float(),
            src_rect: FloatRect::default(),
            frame_id: ImageFrameResourceId(1),
            scaling_mode: ScalingMode::NearestNeighbor,
            blend: Blend::NORMAL,
            apply_force_dark: false,
            force_dark_as_fill: false,
        };
        let clip = root_clip(&mut tree, visible_bounds().to_float());
        let child = effect_under(&mut tree, effects(0.5), layer, ClipNodeIndex::NONE);
        let replay_image = |image: DrawScaledDecodedImageFrame, other_content: Option<ContextRef>| {
            let mut builder = DisplayListBuilder::new();
            builder.append_with_inline_clips(
                &image,
                &[],
                context,
                &[PendingInlineClip::intersecting_device_rect(visible_bounds())],
            );
            let image_span = ListSpan::of_run(ChunkIndexInList(0), &builder.command_runs()[0]);
            if let Some(other_content) = other_content {
                builder.append(&fill(visible_bounds(), Color::default()), &[], other_content);
            }
            let mut painter = RecordingPainter::new();
            replay_display_list(
                &tree,
                &list_of_one_chunk(builder.bytes(), builder.command_runs()),
                Color::TRANSPARENT,
                &ReplayFrame::unscrolled(0),
                ReplaySelection {
                    record_spans: Some(&[image_span]),
                    ..Default::default()
                },
                ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
            );
            painter.layers_filtering_one_image
        };
        assert_eq!(replay_image(image, None), [true]);
        let interpolated = DrawScaledDecodedImageFrame {
            scaling_mode: ScalingMode::Bilinear,
            ..image
        };
        assert_eq!(replay_image(interpolated, None), [false]);
        // A second draw in the same run, a different run, or a child effect all need the group.
        assert_eq!(replay_image(image, Some(context)), [false]);
        assert_eq!(replay_image(image, Some(context_of(clip, layer))), [false]);
        assert_eq!(
            replay_image(image, Some(context_of(ClipNodeIndex::NONE, child))),
            [false]
        );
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
                ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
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
        assert_eq!(painter.filled_rects, vec![visible.to_float()]);
    }

    #[test]
    fn a_plain_record_outside_the_painter_clip_still_plays() {
        let clipped_away = IntRect::new(999, 0, 10, 10);
        let mut builder = crate::display_list::builder::DisplayListBuilder::new();
        builder.append(&fill(clipped_away, Color::default()), &[], ContextRef::default());
        let mut painter = RecordingPainter::new().clipping_x_999_away();
        replay_test_records(builder.bytes(), &mut painter);
        assert_eq!(painter.filled_rects, vec![clipped_away.to_float()]);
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
        composite_inside_effects(
            &tree,
            &list_of_runs(&runs),
            Color::TRANSPARENT,
            &ReplayFrame::unscrolled(0),
            CompositedInto::SurfaceOfFrame,
            ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
            |compositing| {
                compositing.enter_effect(mask_drawing_backdrop);
                compositing.leave_effect();
            },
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
            ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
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
                ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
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
            ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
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
            ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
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

        // A tile to the right of the intersection sees the uncut plane and just one half of the split plane.
        let mut tile = RecordingPainter::new();
        tile.clip_bounds = IntRect::new(110, 200, 10, 10);
        replay(&tree, &runs, &mut tile);
        let count = |predicate: fn(&PainterEvent) -> bool| tile.events.iter().filter(|event| predicate(event)).count();
        assert_eq!(count(|event| matches!(event, PainterEvent::PushPlaneClip(_))), 1);
        assert_eq!(count(|event| matches!(event, PainterEvent::Pop)), 1);
        assert_eq!(count(|event| matches!(event, PainterEvent::Run(_))), 2);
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
            composite_inside_effects(
                &tree,
                &list_of_runs(&runs),
                Color::TRANSPARENT,
                &ReplayFrame::unscrolled(0),
                CompositedInto::SurfaceOfFrame,
                ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
                |compositing| {
                    let plan = compositing.depth_sorted_plan_of_planes(planes);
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
                },
            );
            let plane_clip_count = painter
                .events
                .iter()
                .filter(|event| matches!(event, PainterEvent::PushPlaneClip(_)))
                .count();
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
    fn tiles_share_depth_sorting_but_clip_in_their_own_device_space() {
        let mut tree = identity_tree();
        let context_root = tree.append_spatial(transform(FloatMatrix4x4::identity(), None), VISUAL_VIEWPORT_NODE_INDEX);
        let first = tree.append_spatial(transform(rotate_y(45.0), Some(context_root)), context_root);
        let second = tree.append_spatial(transform(rotate_y(-45.0), Some(context_root)), context_root);
        let list = list_of_runs(
            &[first, second].map(|plane| run(plane, ContextRef::default(), IntRect::new(-50, -50, 100, 100))),
        );
        let shared = GeometrySharedAmongReplays::default();
        // The two tiles see opposite halves of the split plane. A scaled target needs its own plan.
        for base_matrix in [
            translation_matrix(-20.0, 0.0, 0.0),
            translation_matrix(20.0, 0.0, 0.0),
            scale_matrix(2.0, 2.0, 1.0),
        ] {
            let paint = |geometry| {
                let mut painter = RecordingPainter::new();
                painter.clip_bounds = visible_bounds();
                painter.base_matrix = base_matrix;
                replay_display_list(
                    &tree,
                    &list,
                    Color::TRANSPARENT,
                    &ReplayFrame::unscrolled(0),
                    ReplaySelection {
                        geometry_shared_among_replays: geometry,
                        ..Default::default()
                    },
                    ReplayCanvas::new(painter.start(), &mut painter, &mut RasterCaches::default()),
                );
                painter.events
            };
            let events = paint(Some(&shared));
            assert!(shared.depth_sorted_plan.get().is_some());
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, PainterEvent::PushPlaneClip(_)))
            );
            assert_eq!(events, paint(None));
        }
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
    fn perspective_limits_replay_to_visible_columns() {
        let matrix =
            perspective_matrix(5000.0).multiplied(libgfx_rust::rotation_matrix([0.0, 1.0, 0.0], 15_f32.to_radians()));
        let clip = projected_tile_clip(
            matrix,
            FloatRect::new(0.0, 0.0, 100.0, 30.0),
            FloatRect::new(0.0, 0.0, 1000000.0, 30.0),
        );
        let columns = visible_tile_range(clip.x, clip.right(), 0.0, 1.0, 1.0, true);
        assert_eq!(columns.start, 0);
        assert!((103..106).contains(&columns.end));
    }

    #[test]
    fn only_stable_images_allow_reusing_a_tile() {
        let image = DrawScaledDecodedImageFrame {
            dst_rect: visible_bounds().to_float(),
            src_rect: FloatRect::default(),
            frame_id: ImageFrameResourceId(1),
            scaling_mode: ScalingMode::NearestNeighbor,
            blend: Blend::NORMAL,
            apply_force_dark: false,
            force_dark_as_fill: false,
        };
        let mut records = Vec::new();
        crate::display_list::builder::append_record(&mut records, &image, &[]);
        assert!(!records_draw_live_content(&records, &|id| id.0 == 1));
        assert!(records_draw_live_content(&records, &|_| false));
    }

    #[test]
    fn only_tiles_overlapping_the_clip_are_replayed() {
        assert_eq!(visible_tile_range(0.0, 10.0, 0.0, 1.0, 1.0, true), 0..10);
        assert_eq!(visible_tile_range(2.0, 4.0, 0.0, 2.0, 4.0, true), 1..1);
        assert_eq!(visible_tile_range(-5.0, 1.0, 0.0, 2.0, 4.0, true), -1..1);
        assert_eq!(visible_tile_range(0.0, 5.0, 0.0, 1.0, 1.0, false), 0..1);
    }

    #[test]
    fn a_spaced_tile_too_large_for_a_picture_is_drawn_by_itself() {
        let loses_detail = |scale: f32, tile: (f32, f32), step: (f32, f32)| {
            let step = FloatSize {
                width: step.0,
                height: step.1,
            };
            let tile = FloatRect::new(0.0, 0.0, tile.0, tile.1);
            picture_of_spaced_tile_loses_detail(&scale_matrix(scale, scale, 1.0), tile, step)
        };
        assert!(!loses_detail(1.0, (2000.0, 2000.0), (2048.0, 2048.0)));
        assert!(loses_detail(2.0, (1200.0, 900.0), (1250.0, 900.0)));
        assert!(loses_detail(1.0, (2.0, 10000.0), (2.5, 10000.0)));
        assert!(!loses_detail(2.0, (4000.0, 4000.0), (4000.0, 4000.0)));
    }

    #[test]
    fn many_oversized_tiles_share_one_smaller_raster() {
        let tiles = |columns, rows| VisibleTiles {
            columns: 0..columns,
            rows: 0..rows,
        };
        assert!(tiles(64, 64).are_few());
        assert!(!tiles(2441, 2441).are_few());
        assert!(!tiles(i64::MAX, 1).are_few());
        assert_eq!(reduced_size_of_repeated_tile(size(4097, 4097)), size(2048, 2048));
        assert_eq!(reduced_size_of_repeated_tile(size(1, 20000)), size(1, 16384));
    }

    #[test]
    fn a_repeated_tile_is_rastered_at_a_lower_scale_where_it_would_not_fit_in_one_surface() {
        let at_8 = scale_matrix(8.0, 8.0, 1.0);
        assert_eq!(raster_scale_of_repeated_tile(&at_8, 16.0, 16.0, size(16, 16)), Some(8));
        // 1024 x 512 is 32 MiB at 4 and 8 MiB at 2. 4096 x 1024 is 64 MiB at 2 and 16 MiB at 1.
        assert_eq!(
            raster_scale_of_repeated_tile(&at_8, 1024.0, 512.0, size(1024, 512)),
            Some(2)
        );
        assert_eq!(
            raster_scale_of_repeated_tile(&at_8, 4096.0, 1024.0, size(4096, 1024)),
            Some(1)
        );
        assert_eq!(raster_scale_of_repeated_tile(&at_8, 20000.0, 1.0, size(20000, 1)), None);
        assert_eq!(
            raster_scale_of_repeated_tile(&at_8, 4097.0, 4097.0, size(4097, 4097)),
            None
        );
    }
}
