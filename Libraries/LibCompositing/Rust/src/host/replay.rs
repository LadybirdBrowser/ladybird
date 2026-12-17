/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::commands::{
    ClipMode, DisplayListCommandType, DisplayListGradientSpreadMethod, ImageFrameResourceId, OptionalAffineTransform,
    OptionalColor, OptionalFloatRect, Repeat, ReplayClip, ReplayLayer,
};
use crate::display_list::replay::{Paint, PaintRaster, PaintSource, ReplayPainter, Shape};
use ak::Span;
use libgfx_rust::path::Path;
use libgfx_rust::path::ffi::PathGeometryData;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatPoint,
    FloatRect, FloatSize, FloatVector3, GradientInterpolationMethod, IntRect, IntSize, JoinStyle, ScalingMode,
    WindingRule,
};
use std::ffi::c_void;
use std::ptr::NonNull;

/// A rect fill whose color the replay resolved for the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ResolvedFillRect {
    pub rect: FloatRect,
    pub corner_radius: f32,
    pub color: Color,
    pub opacity: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub anti_aliased: bool,
}

/// A rounded rect fill whose color the replay resolved for the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ResolvedFillRectWithRoundedCorners {
    pub rect: IntRect,
    pub color: Color,
    pub corner_radii: CornerRadii,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ResolvedStrokeRect {
    pub rect: FloatRect,
    pub corner_radius: f32,
    pub color: Color,
    pub opacity: f32,
    pub line_width: f32,
}

/// The frame of another context drawn from the surface that holds it: the part of the surface the frame is in, and
/// where it goes, with its origin already snapped where it lands on whole pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct CompositedContextDraw {
    pub surface: *mut c_void,
    pub src_rect: FloatRect,
    pub dst_rect: FloatRect,
    pub scaling_mode: ScalingMode,
}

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
    pub transform: OptionalAffineTransform,
    pub colors: Span<'a, Color>,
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
    pub repeat: Repeat,
    pub transform: OptionalAffineTransform,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ShapeKind {
    #[default]
    EverythingInsideClip,
    Rect,
    Path,
    StrokedPath,
}

#[derive(Default)]
#[repr(C)]
pub struct FfiShape<'a> {
    pub kind: ShapeKind,
    pub rect: FloatRect,
    pub path_bytes: Span<'a, u8>,
    pub winding_rule: WindingRule,
    pub stroke: Stroke<'a>,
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
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub isolated_backdrop_color: OptionalColor,
    pub anti_aliased: bool,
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
    pub push_clip_path_bytes: unsafe extern "C" fn(*mut c_void, *const u8, usize, WindingRule, ClipMode),
    // Arguments: the command type, and the payload that starts with the command struct, with its size.
    pub play_command: unsafe extern "C" fn(*mut c_void, DisplayListCommandType, *const u8, usize),
    pub draw_glyph_run: unsafe extern "C" fn(*mut c_void, *const u8, usize, bool),
    pub fill_rect: unsafe extern "C" fn(*mut c_void, *const ResolvedFillRect),
    pub fill_rect_with_rounded_corners: unsafe extern "C" fn(*mut c_void, *const ResolvedFillRectWithRoundedCorners),
    pub stroke_rect: unsafe extern "C" fn(*mut c_void, *const ResolvedStrokeRect),
    pub draw_composited_context: unsafe extern "C" fn(*mut c_void, *const CompositedContextDraw),
    pub make_raster: unsafe extern "C" fn(
        *mut c_void,
        IntSize,
        *const CanvasAtStart,
        unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
        *mut c_void,
    ) -> *mut c_void,
    pub draw_raster: unsafe extern "C" fn(*mut c_void, *mut c_void, *const RasterDraw),
    pub play_command_with_raster:
        unsafe extern "C" fn(*mut c_void, DisplayListCommandType, *const u8, usize, *mut c_void),
    pub fill: unsafe extern "C" fn(*mut c_void, *const FfiShape, *const FfiPaint),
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

impl ReplayPainter for FfiRasterPainter {
    type Raster = FfiRaster;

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

    fn push_clip_path_bytes(&mut self, path_bytes: &[u8], winding_rule: WindingRule, mode: ClipMode) {
        // SAFETY: The C++ painter reads the serialized path synchronously.
        unsafe { (self.push_clip_path_bytes)(self.context, path_bytes.as_ptr(), path_bytes.len(), winding_rule, mode) };
    }

    fn play_command(&mut self, command_type: DisplayListCommandType, payload: &[u8]) {
        // SAFETY: The C++ painter reads the payload synchronously.
        unsafe { (self.play_command)(self.context, command_type, payload.as_ptr(), payload.len()) };
    }

    fn draw_glyph_run(&mut self, payload: &[u8], lcd_antialiased: bool) {
        // SAFETY: The C++ painter reads the payload synchronously.
        unsafe { (self.draw_glyph_run)(self.context, payload.as_ptr(), payload.len(), lcd_antialiased) };
    }

    fn fill_rect(&mut self, fill: &ResolvedFillRect) {
        // SAFETY: The C++ painter reads the fill synchronously.
        unsafe { (self.fill_rect)(self.context, fill) };
    }

    fn fill_rect_with_rounded_corners(&mut self, fill: &ResolvedFillRectWithRoundedCorners) {
        // SAFETY: The C++ painter reads the fill synchronously.
        unsafe { (self.fill_rect_with_rounded_corners)(self.context, fill) };
    }

    fn stroke_rect(&mut self, stroke: &ResolvedStrokeRect) {
        // SAFETY: The C++ painter reads the stroke synchronously.
        unsafe { (self.stroke_rect)(self.context, stroke) };
    }

    fn draw_composited_context(&mut self, draw: &CompositedContextDraw) {
        // SAFETY: The C++ painter reads the draw synchronously.
        unsafe { (self.draw_composited_context)(self.context, draw) };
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

    fn play_command_with_raster(
        &mut self,
        command_type: DisplayListCommandType,
        payload: &[u8],
        raster: Option<&FfiRaster>,
    ) {
        let raster = raster.map_or(std::ptr::null_mut(), |raster| raster.raster.as_ptr());
        // SAFETY: The raster is live or null, and the C++ painter reads the payload synchronously.
        unsafe { (self.play_command_with_raster)(self.context, command_type, payload.as_ptr(), payload.len(), raster) };
    }

    fn fill(&mut self, shape: &Shape<'_>, paint: &Paint<'_, FfiRaster>) {
        let shape = match *shape {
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
            Shape::StrokedPath { bytes, stroke } => FfiShape {
                kind: ShapeKind::StrokedPath,
                path_bytes: Span::new(bytes),
                stroke,
                ..Default::default()
            },
        };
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
        let paint = FfiPaint {
            opacity: paint.opacity,
            compositing_and_blending_operator: paint.compositing_and_blending_operator,
            isolated_backdrop_color: paint.isolated_backdrop_color,
            anti_aliased: paint.anti_aliased,
            ..source
        };
        // SAFETY: The raster of the paint is live, and the C++ painter reads the shape and the paint synchronously.
        unsafe { (self.fill)(self.context, &raw const shape, &raw const paint) };
    }

    fn draw_surface(&mut self, draw: &SurfaceDraw) {
        // SAFETY: The caller keeps the surface alive, and the C++ painter draws it synchronously.
        unsafe { (self.draw_surface)(self.context, draw) };
    }
}
