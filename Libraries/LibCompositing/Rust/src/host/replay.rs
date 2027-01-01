/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::commands::{
    Blend, ClipMode, DisplayListGlyph, DisplayListGradientSpreadMethod, FontResourceId, FontSmoothing,
    ImageFrameResourceId, OptionalFloatRect, Repeat, ReplayClip, ReplayLayer, UnclampedColor, VideoSinkHandle,
};
use crate::display_list::replay::{ImageSource, Paint, PaintRaster, PaintSource, ReplayPainter, Shape, UseImage};
use ak::Span;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::path::Path;
use libgfx_rust::path::ffi::PathGeometryData;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize, FloatVector3,
    GradientInterpolationMethod, IntRect, IntSize, JoinStyle, ScalingMode, WindingRule,
};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

/// Pixels of a surface of the compositor, such as a tile of a layer, drawn without resampling where the two rects have
/// one size and the painter's matrix only translates by whole pixels: those of `source_rect`, over `target_rect`.
/// Drawn `filtered`, they are sampled bilinearly, as a tile of a layer that the frame composites through a transform
/// is, never past `source_rect` and without antialiasing its edges, so that tiles meet without seams.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SurfaceDraw {
    pub surface: *mut c_void,
    pub source_rect: IntRect,
    pub target_rect: IntRect,
    pub filtered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct RasterDraw {
    pub source_rect: IntRect,
    pub destination_rect: FloatRect,
    pub filtered: bool,
    pub apply_force_dark: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum GradientKind {
    #[default]
    Linear,
    TwoCircleRadial,
    Sweep,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Gradient<'a> {
    pub kind: GradientKind,
    pub start_point: FloatPoint,
    pub end_point: FloatPoint,
    pub start_radius: f32,
    pub end_radius: f32,
    pub start_angle: f32,
    pub end_angle: f32,
    pub transform: AffineTransform,
    pub colors: Span<'a, Color>,
    /// The colors to paint in place of `colors`, unless there are none.
    pub unclamped_colors: Span<'a, UnclampedColor>,
    pub positions: Span<'a, f32>,
    pub spread_method: DisplayListGradientSpreadMethod,
    pub interpolation_method: GradientInterpolationMethod,
    pub interpolates_with_method: bool,
    pub converts_linear_rgb_to_srgb: bool,
    pub dithered: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct ImagePattern {
    pub source_rect: OptionalFloatRect,
    pub tile_rect: FloatRect,
    pub tile_step: FloatSize,
    /// Whether each tile is the whole picture at its own size, from the origin, in place of what the rects say.
    pub tiles_at_picture_size: bool,
    pub repeat: Repeat,
    pub transform: AffineTransform,
    pub scaling_mode: ScalingMode,
    pub apply_force_dark: bool,
    pub force_dark_as_fill: bool,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Stroke<'a> {
    pub thickness: f32,
    pub cap_style: CapStyle,
    pub join_style: JoinStyle,
    pub miter_limit: f32,
    pub dash_array: Span<'a, f32>,
    pub dash_offset: f32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct GlyphRunDraw<'a> {
    pub font_id: FontResourceId,
    pub glyphs: Span<'a, DisplayListGlyph>,
    pub baseline_start: FloatPoint,
    pub scale: f32,
    /// Condenses the glyphs and their positions towards the start of the baseline.
    pub horizontal_scale: f32,
    pub font_smoothing: FontSmoothing,
    pub lcd_antialiased: bool,
    pub stroke_width: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct RoundedRect {
    pub rect: FloatRect,
    /// The horizontal and vertical radius of each corner, clockwise from the top-left one.
    pub corner_radii: [FloatSize; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ShapeKind {
    #[default]
    EverythingInsideClip,
    Rect,
    Path,
    Line,
    Ellipse,
    RoundedRect,
    RoundedRectRing,
    SpreadPath,
}

#[derive(Default)]
#[repr(C)]
pub struct FfiShape<'a> {
    pub kind: ShapeKind,
    pub rect: FloatRect,
    pub path_bytes: Span<'a, u8>,
    pub winding_rule: WindingRule,
    pub from: FloatPoint,
    pub to: FloatPoint,
    pub rounded_rect: RoundedRect,
    pub inner_rounded_rect: RoundedRect,
    pub spread: f32,
    pub cut_out_of: OptionalFloatRect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PaintSourceKind {
    #[default]
    Color,
    Gradient,
    ImageFramePattern,
    RasterPattern,
}

#[repr(C)]
pub struct ImageDraw<'a> {
    /// The part of the picture to draw, or none for the whole picture.
    pub src_rect: OptionalFloatRect,
    pub dst_rect: FloatRect,
    pub scaling_mode: ScalingMode,
    pub blend: Blend,
    pub opacity: f32,
    pub anti_aliased: bool,
    pub filter_bytes: Span<'a, u8>,
}

impl Default for ImageDraw<'_> {
    fn default() -> Self {
        Self {
            src_rect: OptionalFloatRect::default(),
            dst_rect: FloatRect::default(),
            scaling_mode: ScalingMode::default(),
            blend: Blend::NORMAL,
            opacity: 1.0,
            anti_aliased: true,
            filter_bytes: Span::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct ImageFrameSource {
    pub id: ImageFrameResourceId,
    pub apply_force_dark: bool,
    pub force_dark_as_fill: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageSourceKind {
    #[default]
    ImageFrame,
    Canvas,
    VideoFrame,
    Surface,
}

#[derive(Default)]
#[repr(C)]
pub struct FfiImageSource {
    pub kind: ImageSourceKind,
    pub image_frame: ImageFrameSource,
    pub video_sink_handle: VideoSinkHandle,
    /// What an `OpaqueVideoFrame` points to, lent for the call.
    pub video_frame: Option<NonNull<c_void>>,
    /// The surface of a canvas or of the frame of another context, lent for the call.
    pub surface: Option<NonNull<c_void>>,
}

#[derive(Default)]
#[repr(C)]
pub struct FfiPaint<'a> {
    pub source_kind: PaintSourceKind,
    pub color: Color,
    pub gradient: Gradient<'a>,
    pub image_frame_id: ImageFrameResourceId,
    pub raster: Option<NonNull<c_void>>,
    pub pattern: ImagePattern,
    pub opacity: f32,
    pub blend: Blend,
    pub anti_aliased: bool,
    pub blur_sigma: f32,
    pub blur_ignores_matrix: bool,
    pub color_glyphs_as_silhouettes: bool,
    pub filter_bytes: Span<'a, u8>,
}

pub struct FfiRaster {
    raster: NonNull<c_void>,
    release_raster: unsafe extern "C" fn(*mut c_void),
}

impl Drop for FfiRaster {
    fn drop(&mut self) {
        // SAFETY: The raster holds the one reference that the C++ painter handed over with it.
        unsafe { (self.release_raster)(self.raster.as_ptr()) };
    }
}

/// The matrix of the canvas of a target and the bounds of its clip, in pixels of the target, where a paint begins.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct CanvasAtStart {
    pub matrix: FloatMatrix4x4,
    pub clip_bounds: IntRect,
    /// The pixels of the target that can come to be seen, also the ones outside of the clip.
    pub shown_rect: IntRect,
    pub allows_lcd_text: bool,
}

/// The raster primitives the replay drives a C++ painter through. The painter knows nothing of the visual context
/// tree, of scroll offsets or of the frame: every value it gets is resolved for what it draws. It answers nothing but
/// the rasters it makes.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiRasterPainter {
    pub context: *mut c_void,
    /// The canvas of the target as the paint begins, which the replay starts from.
    pub start: CanvasAtStart,
    pub paints_on_gpu: bool,
    pub set_matrix: unsafe extern "C" fn(*mut c_void, *const FloatMatrix4x4),
    pub push_clip: unsafe extern "C" fn(*mut c_void, *const ReplayClip),
    /// Takes the contours of the path, the identity of the path, and the fill rule.
    pub push_clip_path: unsafe extern "C" fn(*mut c_void, *const PathGeometryData, u64, WindingRule),
    pub push_layer: unsafe extern "C" fn(*mut c_void, *const ReplayLayer),
    pub pop: unsafe extern "C" fn(*mut c_void),
    pub push_device_space_plane_clip: unsafe extern "C" fn(*mut c_void, *const FloatVector3, usize),
    pub push_transform: unsafe extern "C" fn(*mut c_void, *const AffineTransform),
    pub push: unsafe extern "C" fn(*mut c_void),
    pub clip_path_bytes: unsafe extern "C" fn(*mut c_void, *const u8, usize, WindingRule, ClipMode),
    pub draw_glyph_run: unsafe extern "C" fn(*mut c_void, *const GlyphRunDraw, *const FfiPaint),
    pub bounds_of_glyph_run: unsafe extern "C" fn(*mut c_void, *const GlyphRunDraw, *mut FloatRect),
    /// Calls back with the image it found, which lives through that call, or not at all.
    pub with_image: unsafe extern "C" fn(
        *mut c_void,
        *const FfiImageSource,
        unsafe extern "C" fn(*mut c_void, *const c_void),
        *mut c_void,
    ),
    pub draw_image: unsafe extern "C" fn(*mut c_void, *const c_void, *const ImageDraw),
    pub make_raster: unsafe extern "C" fn(
        *mut c_void,
        IntSize,
        *const CanvasAtStart,
        unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
        *mut c_void,
    ) -> *mut c_void,
    pub draw_raster: unsafe extern "C" fn(*mut c_void, *mut c_void, *const RasterDraw),
    /// Gives a `Gfx::DecodedImageFrame` allocated with `new`, or null.
    pub paint_image_frame: unsafe extern "C" fn(
        *mut c_void,
        IntSize,
        *const CanvasAtStart,
        unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
        *mut c_void,
    ) -> *mut c_void,
    pub fill: unsafe extern "C" fn(*mut c_void, *const FfiShape, *const FfiPaint),
    pub stroke: unsafe extern "C" fn(*mut c_void, *const FfiShape, *const Stroke, *const FfiPaint),
    pub release_raster: unsafe extern "C" fn(*mut c_void),
    pub draw_surface: unsafe extern "C" fn(*mut c_void, *const SurfaceDraw),
}

/// What a C++ painter calls to have a raster painted, with the painter that it made for the raster.
///
/// # Safety
/// `paint_raster` points to the `PaintRaster` that the C++ painter was handed this function with, and `painter` to a
/// painter. Both live through the call, and nothing else uses them during it.
unsafe extern "C" fn paint_raster_through_its_painter(paint_raster: *mut c_void, painter: *mut FfiRasterPainter) {
    // SAFETY: See above.
    let (paint_raster, painter) = unsafe {
        (
            &mut *paint_raster.cast::<PaintRaster<'_, FfiRasterPainter>>(),
            &mut *painter,
        )
    };
    let start = painter.start;
    paint_raster(painter, start);
}

pub struct FfiImage(*const c_void);

struct ImageUse<'a> {
    painter: &'a mut FfiRasterPainter,
    use_image: UseImage<'a, FfiRasterPainter>,
}

/// What a C++ painter calls with the image that it found.
///
/// # Safety
/// `image_use` points to the `ImageUse` that the C++ painter was handed this function with, and `image` to what it
/// found. Both live through the call, and nothing else uses them during it.
unsafe extern "C" fn use_image_with_its_painter(image_use: *mut c_void, image: *const c_void) {
    // SAFETY: See above.
    let ImageUse { painter, use_image } = unsafe { &mut *image_use.cast::<ImageUse<'_>>() };
    use_image(painter, &FfiImage(image));
}

impl ReplayPainter for FfiRasterPainter {
    type Raster = FfiRaster;
    type Image = FfiImage;

    fn set_matrix(&mut self, matrix: &FloatMatrix4x4) {
        // SAFETY: The C++ painter reads the matrix synchronously.
        unsafe { (self.set_matrix)(self.context, matrix) };
    }

    fn push_clip(&mut self, clip: &ReplayClip) {
        // SAFETY: The C++ painter reads the clip synchronously.
        unsafe { (self.push_clip)(self.context, clip) };
    }

    fn push_clip_path(&mut self, path: &Path, winding_rule: WindingRule) {
        let data = path.geometry_data();
        // SAFETY: The C++ painter reads the contours synchronously; the tree keeps the path alive.
        unsafe { (self.push_clip_path)(self.context, &raw const data, path.identity(), winding_rule) };
    }

    fn push_layer(&mut self, layer: &ReplayLayer) {
        // SAFETY: The C++ painter reads the layer and its filter bytes synchronously; the tree keeps them alive.
        unsafe { (self.push_layer)(self.context, layer) };
    }

    fn pop(&mut self) {
        // SAFETY: The C++ painter pops synchronously.
        unsafe { (self.pop)(self.context) };
    }

    fn push_device_space_plane_clip(&mut self, vertices: &[FloatVector3]) {
        // SAFETY: The C++ painter reads the vertices synchronously.
        unsafe { (self.push_device_space_plane_clip)(self.context, vertices.as_ptr(), vertices.len()) };
    }

    fn push_transform(&mut self, transform: &AffineTransform) {
        // SAFETY: The C++ painter reads the transform synchronously.
        unsafe { (self.push_transform)(self.context, transform) };
    }

    fn push(&mut self) {
        // SAFETY: The C++ painter pushes synchronously.
        unsafe { (self.push)(self.context) };
    }

    fn clip_path_bytes(&mut self, path_bytes: &[u8], winding_rule: WindingRule, mode: ClipMode) {
        // SAFETY: The C++ painter reads the serialized path synchronously.
        unsafe { (self.clip_path_bytes)(self.context, path_bytes.as_ptr(), path_bytes.len(), winding_rule, mode) };
    }

    fn draw_glyph_run(&mut self, draw: &GlyphRunDraw<'_>, paint: &Paint<'_, FfiRaster>) {
        let paint = ffi_paint(paint);
        // SAFETY: The C++ painter reads the draw, its glyphs and the paint synchronously.
        unsafe { (self.draw_glyph_run)(self.context, draw, &raw const paint) };
    }

    fn bounds_of_glyph_run(&mut self, draw: &GlyphRunDraw<'_>) -> FloatRect {
        let mut bounds = FloatRect::default();
        // SAFETY: The C++ painter reads the draw and its glyphs, and writes the bounds, synchronously.
        unsafe { (self.bounds_of_glyph_run)(self.context, draw, &raw mut bounds) };
        bounds
    }

    fn with_image(&mut self, source: &ImageSource, use_image: UseImage<'_, Self>) {
        let source = ffi_image_source(source);
        let (with_image, context) = (self.with_image, self.context);
        let mut image_use = ImageUse {
            painter: self,
            use_image,
        };
        // SAFETY: The C++ painter reads the source, and has the image used, before it returns.
        unsafe {
            with_image(
                context,
                &raw const source,
                use_image_with_its_painter,
                (&raw mut image_use).cast(),
            );
        };
    }

    fn draw_image(&mut self, image: &FfiImage, draw: &ImageDraw<'_>) {
        // SAFETY: The image lives while it is used, and the C++ painter reads the draw synchronously.
        unsafe { (self.draw_image)(self.context, image.0, draw) };
    }

    fn paints_on_gpu(&self) -> bool {
        self.paints_on_gpu
    }

    fn make_raster(
        &mut self,
        size: IntSize,
        start: CanvasAtStart,
        mut paint: PaintRaster<'_, Self>,
    ) -> Option<FfiRaster> {
        // SAFETY: The C++ painter reads the canvas, and has the raster painted, before it returns.
        let raster = unsafe {
            (self.make_raster)(
                self.context,
                size,
                &raw const start,
                paint_raster_through_its_painter,
                (&raw mut paint).cast(),
            )
        };
        Some(FfiRaster {
            raster: NonNull::new(raster)?,
            release_raster: self.release_raster,
        })
    }

    fn draw_raster(&mut self, raster: &FfiRaster, draw: &RasterDraw) {
        // SAFETY: The raster is live, and the C++ painter reads the draw synchronously.
        unsafe { (self.draw_raster)(self.context, raster.raster.as_ptr(), draw) };
    }

    fn paint_image_frame(
        &mut self,
        size: IntSize,
        start: CanvasAtStart,
        mut paint: PaintRaster<'_, Self>,
    ) -> Option<ImageFrameHandle> {
        // SAFETY: The C++ painter reads the canvas, and has the frame painted, before it returns, and hands the frame
        //         over.
        unsafe {
            let frame = (self.paint_image_frame)(
                self.context,
                size,
                &raw const start,
                paint_raster_through_its_painter,
                (&raw mut paint).cast(),
            );
            (!frame.is_null()).then(|| ImageFrameHandle::adopt(frame))
        }
    }

    fn fill(&mut self, shape: &Shape<'_>, paint: &Paint<'_, FfiRaster>) {
        let (shape, paint) = (ffi_shape(shape), ffi_paint(paint));
        // SAFETY: The raster of the paint is live, and the C++ painter reads the shape and the paint synchronously.
        unsafe { (self.fill)(self.context, &raw const shape, &raw const paint) };
    }

    fn stroke(&mut self, shape: &Shape<'_>, stroke: &Stroke<'_>, paint: &Paint<'_, FfiRaster>) {
        let (shape, paint) = (ffi_shape(shape), ffi_paint(paint));
        // SAFETY: The raster of the paint is live, and the C++ painter reads its arguments synchronously.
        unsafe { (self.stroke)(self.context, &raw const shape, stroke, &raw const paint) };
    }

    fn draw_surface(&mut self, draw: &SurfaceDraw) {
        // SAFETY: The caller keeps the surface alive, and the C++ painter draws it synchronously.
        unsafe { (self.draw_surface)(self.context, draw) };
    }
}

fn ffi_shape<'a>(shape: &Shape<'a>) -> FfiShape<'a> {
    match *shape {
        Shape::EverythingInsideClip => FfiShape::default(),
        Shape::Rect(rect) => FfiShape {
            kind: ShapeKind::Rect,
            rect,
            ..Default::default()
        },
        Shape::Path { bytes, winding_rule } => FfiShape {
            kind: ShapeKind::Path,
            path_bytes: Span::new(bytes),
            winding_rule,
            ..Default::default()
        },
        Shape::Line { from, to } => FfiShape {
            kind: ShapeKind::Line,
            from,
            to,
            ..Default::default()
        },
        Shape::Ellipse(rect) => FfiShape {
            kind: ShapeKind::Ellipse,
            rect,
            ..Default::default()
        },
        Shape::RoundedRect(rounded_rect) => FfiShape {
            kind: ShapeKind::RoundedRect,
            rounded_rect,
            ..Default::default()
        },
        Shape::RoundedRectRing { outer, inner } => FfiShape {
            kind: ShapeKind::RoundedRectRing,
            rounded_rect: outer,
            inner_rounded_rect: inner,
            ..Default::default()
        },
        Shape::SpreadPath {
            bytes,
            spread,
            cut_out_of,
        } => FfiShape {
            kind: ShapeKind::SpreadPath,
            path_bytes: Span::new(bytes),
            spread,
            cut_out_of: cut_out_of.into(),
            ..Default::default()
        },
    }
}

fn ffi_image_source(source: &ImageSource) -> FfiImageSource {
    match *source {
        ImageSource::ImageFrame(image_frame) => FfiImageSource {
            image_frame,
            ..Default::default()
        },
        ImageSource::Canvas(ref surface) => FfiImageSource {
            kind: ImageSourceKind::Canvas,
            surface: NonNull::new(Rc::as_ptr(surface).cast_mut().cast()),
            ..Default::default()
        },
        ImageSource::VideoFrame { sink_handle, ref frame } => FfiImageSource {
            kind: ImageSourceKind::VideoFrame,
            video_sink_handle: sink_handle,
            video_frame: NonNull::new(Arc::as_ptr(frame).cast_mut().cast()),
            ..Default::default()
        },
        ImageSource::Surface(surface) => FfiImageSource {
            kind: ImageSourceKind::Surface,
            surface: NonNull::new(surface),
            ..Default::default()
        },
    }
}

fn ffi_paint<'a>(paint: &Paint<'a, FfiRaster>) -> FfiPaint<'a> {
    let source = match paint.source {
        PaintSource::Color(color) => FfiPaint {
            color,
            ..Default::default()
        },
        PaintSource::Gradient(gradient) => FfiPaint {
            source_kind: PaintSourceKind::Gradient,
            gradient,
            ..Default::default()
        },
        PaintSource::ImageFramePattern(image_frame_id, pattern) => FfiPaint {
            source_kind: PaintSourceKind::ImageFramePattern,
            image_frame_id,
            pattern,
            ..Default::default()
        },
        PaintSource::RasterPattern(raster, pattern) => FfiPaint {
            source_kind: PaintSourceKind::RasterPattern,
            raster: Some(raster.raster),
            pattern,
            ..Default::default()
        },
    };
    FfiPaint {
        opacity: paint.opacity,
        blend: paint.blend,
        anti_aliased: paint.anti_aliased,
        blur_sigma: paint.blur_sigma,
        blur_ignores_matrix: paint.blur_ignores_matrix,
        color_glyphs_as_silhouettes: paint.color_glyphs_as_silhouettes,
        filter_bytes: Span::new(paint.filter_bytes),
        ..source
    }
}
