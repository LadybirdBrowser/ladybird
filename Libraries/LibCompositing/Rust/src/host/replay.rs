/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::commands::{ClipMode, DisplayListCommandType, ReplayClip, ReplayLayer};
use crate::display_list::replay::{PaintRaster, ReplayPainter};
use libgfx_rust::path::Path;
use libgfx_rust::path::ffi::PathGeometryData;
use libgfx_rust::{
    AffineTransform, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatRect, FloatVector3,
    IntRect, IntSize, ScalingMode, WindingRule,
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

/// Where the records of an SVG image are painted, and the size they were recorded at. The records stay the same for as
/// long as the id does.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct VectorImagePlacement {
    pub vector_image_id: u64,
    pub rect: FloatRect,
    pub recorded_size: IntSize,
    /// How many raster pixels a raster of the records has for each pixel of `recorded_size`: a power of two, at which
    /// the raster has a pixel for each pixel of the canvas that shows it.
    pub raster_scale: i32,
    /// Whether the image is drawn with its lightness inverted, as force dark draws a raster image it classifies so. A
    /// raster the painter keeps of the records stays as authored.
    pub apply_force_dark: bool,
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
/// the rasters it makes, and whether it drew a vector image from a raster.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiRasterPainter {
    pub context: *mut c_void,
    /// The canvas of the target as the paint begins, which the replay starts from.
    pub start: CanvasAtStart,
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
    pub play_command_with_raster:
        unsafe extern "C" fn(*mut c_void, DisplayListCommandType, *const u8, usize, *mut c_void),
    pub release_raster: unsafe extern "C" fn(*mut c_void),
    /// Draws a vector image from a raster of its records. Arguments: the placement, whether a raster may be made of
    /// records that the painter holds none of, and what paints the records with the context that it takes. A painter
    /// that makes the raster calls that with a painter of the raster, which it made for the call. Answers whether
    /// nothing is left to draw of the image; otherwise the replay paints the records in place.
    pub draw_vector_image_from_raster: unsafe extern "C" fn(
        *mut c_void,
        *const VectorImagePlacement,
        bool,
        unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
        *mut c_void,
    ) -> bool,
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

    fn draw_vector_image_from_raster(
        &mut self,
        placement: &VectorImagePlacement,
        may_make_raster: bool,
        mut paint_image: PaintRaster<'_, Self>,
    ) -> bool {
        // SAFETY: The C++ painter reads the placement, and has the image painted, before it returns.
        unsafe {
            (self.draw_vector_image_from_raster)(
                self.context,
                placement,
                may_make_raster,
                paint_raster_through_its_painter,
                (&raw mut paint_image).cast(),
            )
        }
    }

    fn draw_surface(&mut self, draw: &SurfaceDraw) {
        // SAFETY: The caller keeps the surface alive, and the C++ painter draws it synchronously.
        unsafe { (self.draw_surface)(self.context, draw) };
    }
}
