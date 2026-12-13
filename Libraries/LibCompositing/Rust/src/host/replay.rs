/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::display_list::commands::{ClipMode, DisplayListCommandType, ReplayClip, ReplayLayer, ReplayMask};
use crate::display_list::replay::{PaintRaster, ReplayPainter};
use libgfx_rust::path::Path;
use libgfx_rust::path::ffi::PathGeometryData;
use libgfx_rust::{
    AffineTransform, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatRect, FloatVector3,
    IntRect, IntSize, MaskKind, ScalingMode, WindingRule,
};
use std::ffi::c_void;

/// A rect fill whose color the replay resolved for the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ResolvedFillRect {
    pub rect: IntRect,
    pub color: Color,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
}

/// A rounded rect fill whose color the replay resolved for the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ResolvedFillRectWithRoundedCorners {
    pub rect: IntRect,
    pub color: Color,
    pub corner_radii: CornerRadii,
}

/// A scrollbar as it is painted, somewhere between its thin and its expanded geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct PresentedScrollbar {
    pub gutter_rect: FloatRect,
    pub thumb_rect: FloatRect,
    pub thumb_color: Color,
    pub thumb_outline_color: Color,
    pub track_color: Color,
    pub opacity: f32,
}

impl Default for PresentedScrollbar {
    fn default() -> Self {
        Self {
            gutter_rect: Default::default(),
            thumb_rect: Default::default(),
            thumb_color: Default::default(),
            thumb_outline_color: Default::default(),
            track_color: Default::default(),
            opacity: 1.0,
        }
    }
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

/// A group of records that is composited as one: inside `clip_rect`, with the opacity, the blend mode and the filter.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct IsolatedGroup {
    pub clip_rect: FloatRect,
    pub opacity: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub filter_bytes: *const u8,
    pub filter_bytes_size: usize,
}

/// A raster of tile records that a command repeats, or that a pattern paints with. A cacheable raster stays the same
/// for as long as its key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct TileRaster {
    pub key: u64,
    pub size: IntSize,
    /// How many raster pixels the tile has for each pixel of `size`: a power of two, at which the raster has a pixel
    /// for each pixel of the canvas that shows it.
    pub raster_scale: i32,
    pub cacheable: bool,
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

/// How the painter takes the records of an SVG image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum VectorImageReplay {
    /// The painter drew the image from a raster it keeps, or it draws nothing of it.
    Skipped,
    /// The records are replayed into a raster the painter keeps, which it draws once the replay ends.
    IntoRaster,
    /// The replay paints the records in place, with nothing more asked of the painter.
    Directly,
}

/// The matrix of the canvas of a target and the bounds of its clip, in pixels of the target, where a paint begins.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct CanvasAtStart {
    pub matrix: FloatMatrix4x4,
    pub clip_bounds: IntRect,
}

/// The raster primitives the replay drives a C++ painter through. The painter knows nothing of the visual context
/// tree, of scroll offsets or of the frame: every value it gets is resolved for what it draws. It answers nothing but
/// how it takes a vector image.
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
    // Arguments: the mask, and the layer whose backdrop filter the mask's layer starts with, or null.
    pub push_mask: unsafe extern "C" fn(*mut c_void, *const ReplayMask, *const ReplayLayer),
    /// Starts the content that masks the layer `push_mask` opened; `pop_mask` closes both.
    pub begin_mask_content: unsafe extern "C" fn(*mut c_void, *const ReplayMask),
    pub pop_mask: unsafe extern "C" fn(*mut c_void),
    pub pop: unsafe extern "C" fn(*mut c_void),
    pub push_device_space_plane_clip: unsafe extern "C" fn(*mut c_void, *const FloatVector3, usize),
    pub push_transform: unsafe extern "C" fn(*mut c_void, *const AffineTransform),
    pub push_clip_path_bytes: unsafe extern "C" fn(*mut c_void, *const u8, usize, WindingRule, ClipMode),
    // Arguments: the command type, and the payload that starts with the command struct, with its size.
    pub play_command: unsafe extern "C" fn(*mut c_void, DisplayListCommandType, *const u8, usize),
    pub fill_rect: unsafe extern "C" fn(*mut c_void, *const ResolvedFillRect),
    pub fill_rect_with_rounded_corners: unsafe extern "C" fn(*mut c_void, *const ResolvedFillRectWithRoundedCorners),
    pub paint_scrollbar: unsafe extern "C" fn(*mut c_void, *const PresentedScrollbar),
    pub draw_composited_context: unsafe extern "C" fn(*mut c_void, *const CompositedContextDraw),
    pub begin_isolated_group: unsafe extern "C" fn(*mut c_void, *const IsolatedGroup),
    pub begin_isolated_group_mask: unsafe extern "C" fn(*mut c_void, MaskKind),
    pub end_isolated_group_mask: unsafe extern "C" fn(*mut c_void),
    pub end_isolated_group: unsafe extern "C" fn(*mut c_void),
    /// Plays a command that draws with a raster of a tile. Arguments: the command type, the payload with its size, the
    /// tile, and what paints the tile with the context that it takes. A painter that holds no raster of the tile makes
    /// one, and calls that with a painter of the raster, which it made for the call.
    pub play_command_with_tile: unsafe extern "C" fn(
        *mut c_void,
        DisplayListCommandType,
        *const u8,
        usize,
        *const TileRaster,
        unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
        *mut c_void,
    ),
    /// Arguments: the placement, and whether a raster of the image's records can differ from replaying them. The
    /// replay of records into a raster is followed by `end_vector_image`.
    pub begin_vector_image: unsafe extern "C" fn(*mut c_void, *const VectorImagePlacement, bool) -> VectorImageReplay,
    pub end_vector_image: unsafe extern "C" fn(*mut c_void),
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

    fn push_mask(&mut self, mask: &ReplayMask, backdrop: Option<&ReplayLayer>) {
        let backdrop = backdrop.map_or(std::ptr::null(), |backdrop| backdrop as *const ReplayLayer);
        // SAFETY: The C++ painter reads the mask, the layer and its filter bytes synchronously; the tree keeps
        //         them alive.
        unsafe { (self.push_mask)(self.context, mask, backdrop) };
    }

    fn begin_mask_content(&mut self, mask: &ReplayMask) {
        // SAFETY: The C++ painter reads the mask synchronously.
        unsafe { (self.begin_mask_content)(self.context, mask) };
    }

    fn pop_mask(&mut self) {
        // SAFETY: The C++ painter pops synchronously.
        unsafe { (self.pop_mask)(self.context) };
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

    fn fill_rect(&mut self, fill: &ResolvedFillRect) {
        // SAFETY: The C++ painter reads the fill synchronously.
        unsafe { (self.fill_rect)(self.context, fill) };
    }

    fn fill_rect_with_rounded_corners(&mut self, fill: &ResolvedFillRectWithRoundedCorners) {
        // SAFETY: The C++ painter reads the fill synchronously.
        unsafe { (self.fill_rect_with_rounded_corners)(self.context, fill) };
    }

    fn paint_scrollbar(&mut self, scrollbar: &PresentedScrollbar) {
        // SAFETY: The C++ painter reads the scrollbar synchronously.
        unsafe { (self.paint_scrollbar)(self.context, scrollbar) };
    }

    fn draw_composited_context(&mut self, draw: &CompositedContextDraw) {
        // SAFETY: The C++ painter reads the draw synchronously.
        unsafe { (self.draw_composited_context)(self.context, draw) };
    }

    fn begin_isolated_group(&mut self, group: &IsolatedGroup) {
        // SAFETY: The C++ painter reads the group and its filter bytes synchronously; the tape keeps them alive.
        unsafe { (self.begin_isolated_group)(self.context, group) };
    }

    fn begin_isolated_group_mask(&mut self, kind: MaskKind) {
        // SAFETY: The C++ painter starts the mask synchronously.
        unsafe { (self.begin_isolated_group_mask)(self.context, kind) };
    }

    fn end_isolated_group_mask(&mut self) {
        // SAFETY: The C++ painter ends the mask synchronously.
        unsafe { (self.end_isolated_group_mask)(self.context) };
    }

    fn end_isolated_group(&mut self) {
        // SAFETY: The C++ painter ends the group synchronously.
        unsafe { (self.end_isolated_group)(self.context) };
    }

    fn play_command_with_tile(
        &mut self,
        command_type: DisplayListCommandType,
        payload: &[u8],
        tile: &TileRaster,
        mut paint_tile: PaintRaster<'_, Self>,
    ) {
        // SAFETY: The C++ painter reads the payload and the tile, and has the tile painted, before it returns.
        unsafe {
            (self.play_command_with_tile)(
                self.context,
                command_type,
                payload.as_ptr(),
                payload.len(),
                tile,
                paint_raster_through_its_painter,
                (&raw mut paint_tile).cast(),
            );
        };
    }

    fn begin_vector_image(
        &mut self,
        placement: &VectorImagePlacement,
        requires_direct_replay: bool,
    ) -> VectorImageReplay {
        // SAFETY: The C++ painter answers synchronously.
        unsafe { (self.begin_vector_image)(self.context, placement, requires_direct_replay) }
    }

    fn end_vector_image(&mut self) {
        // SAFETY: The C++ painter finishes the image synchronously.
        unsafe { (self.end_vector_image)(self.context) };
    }

    fn draw_surface(&mut self, draw: &SurfaceDraw) {
        // SAFETY: The caller keeps the surface alive, and the C++ painter draws it synchronously.
        unsafe { (self.draw_surface)(self.context, draw) };
    }
}
