/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The bitmap of a canvas element or an OffscreenCanvas.

use ak::{Utf16String, Utf16StringUnits};
use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace, MAX_CANVAS_AREA};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntRect, IntSize};

use crate::canvas_2d::context::ContextState as Context2D;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use crate::web_gl::state::ContextState as WebGLContext;

unsafe extern "C" {
    /// A Gfx::DecodedImageFrame of transparent black pixels of the size, in sRGB, allocated with new for the caller to
    /// take over, or null if a bitmap cannot have the size.
    fn web_canvas_transparent_frame(width: i32, height: i32) -> *mut core::ffi::c_void;

    /// The frame with its pixels taken to be in sRGB, allocated with new.
    fn web_canvas_frame_reinterpreted_in_srgb(frame: *const core::ffi::c_void) -> *mut core::ffi::c_void;
}

/// A frame of transparent black pixels of the size, or None if a bitmap cannot have the size.
pub(crate) fn transparent_frame(size: IntSize) -> Option<ImageFrameHandle> {
    // SAFETY: The call takes plain values.
    let frame = unsafe { web_canvas_transparent_frame(size.width, size.height) };
    // SAFETY: LibWeb hands over a frame that it allocated with new, or null.
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}

/// The color space that a bitmap is read in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadIn {
    ColorSpaceOfContext,
    Srgb,
}

/// What draws the bitmap of a canvas.
#[derive(Clone, Copy)]
pub(crate) enum CanvasBitmap<'a> {
    TwoD(&'a Context2D),
    WebGL(&'a WebGLContext),
    BitmapRenderer(&'a ImageBitmapRenderingContext),
    /// Nothing, so the bitmap is transparent black.
    Nothing,
}

impl CanvasBitmap<'_> {
    /// A copy of the bitmap, which has the size, or None if it has no pixels.
    pub(crate) fn read(self, size: IntSize, read_in: ReadIn) -> Option<ImageFrameHandle> {
        if size.is_empty() {
            return None;
        }
        match self {
            Self::TwoD(context) => {
                let color_space = match read_in {
                    ReadIn::ColorSpaceOfContext => context.context_attributes.color_space.into(),
                    ReadIn::Srgb => ColorSpace::Srgb,
                };
                context.ensure_backing_storage();
                context
                    .read_pixels(
                        IntRect::new(0, 0, size.width, size.height),
                        AlphaType::Premultiplied,
                        color_space,
                    )
                    .filter(|pixels| (pixels.width(), pixels.height()) == (size.width, size.height))
            }
            Self::WebGL(context) => context.proxy.read_back_drawing_buffer(0, 0, size.width, size.height),
            Self::BitmapRenderer(context) => match context.valid_output_bitmap() {
                Some(frame) => match read_in {
                    ReadIn::ColorSpaceOfContext => frame,
                    // FIXME: Convert bitmap data that isn't in the sRGB color space.
                    // SAFETY: The handle keeps the frame live, and LibWeb hands over the one that it returns.
                    ReadIn::Srgb => frame.map(|frame| unsafe {
                        ImageFrameHandle::adopt(web_canvas_frame_reinterpreted_in_srgb(frame.as_raw()))
                    }),
                },
                None => transparent_frame(size),
            },
            Self::Nothing => transparent_frame(size),
        }
    }
}

/// The size of the bitmap of a canvas of the dimensions, which is empty if it is too large to be a canvas.
pub(crate) fn bitmap_size_for_dimensions(width: u64, height: u64) -> IntSize {
    let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
        return IntSize::default();
    };
    if i64::from(width) * i64::from(height) > MAX_CANVAS_AREA {
        return IntSize::default();
    }
    IntSize { width, height }
}

/// Whether the type is an ASCII case-insensitive match for "image/jpeg".
pub(crate) fn type_is_jpeg(r#type: &Utf16String) -> bool {
    let jpeg = b"image/jpeg";
    match r#type.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.eq_ignore_ascii_case(jpeg),
        Utf16StringUnits::Utf16(units) => {
            units.len() == jpeg.len()
                && units
                    .iter()
                    .zip(jpeg)
                    .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(byte)))
        }
    }
}

/// The color space that a serialization of the bitmap as a file of the type reads it in.
pub(crate) fn read_in_for_serialization(r#type: &Utf16String) -> ReadIn {
    // NB: The color space of a canvas is described by coding-independent code points, which PNG can carry and JPEG
    //     cannot. Every type that is not JPEG is serialized as PNG.
    if type_is_jpeg(r#type) {
        ReadIn::Srgb
    } else {
        ReadIn::ColorSpaceOfContext
    }
}
