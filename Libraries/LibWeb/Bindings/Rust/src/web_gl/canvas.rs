/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a WebGL context asks of the rest of LibWeb, which is C++, beside its canvas: the sources of texture images.
//! Libraries/LibWeb/WebGL/WebGLRenderingContextBase.cpp defines these functions.

use core::ffi::c_void;

use libgfx_rust::image_frame::ImageFrameHandle;

use crate::bindings::conversions::CppInterface;

/// The sources of texture images whose frame LibWeb reads, in the order of the C++ enum of the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TexImageSourceKind {
    HTMLImageElement,
    HTMLCanvasElement,
}

unsafe extern "C" {
    safe fn web_webgl_expose_experimental_interfaces() -> bool;
    fn web_webgl_texture_image_frame(source: *mut c_void, source_kind: TexImageSourceKind) -> *mut c_void;
    fn web_webgl_texture_canvas_2d_source(
        source: *mut c_void,
        source_kind: TexImageSourceKind,
        out_canvas_id: *mut u64,
    ) -> bool;
}

pub(crate) fn expose_experimental_interfaces() -> bool {
    web_webgl_expose_experimental_interfaces()
}

pub(crate) fn texture_canvas_2d_source(source: CppInterface, source_kind: TexImageSourceKind) -> Option<u64> {
    let mut canvas_id = 0;
    // SAFETY: The source is live and of the interface that the kind names.
    let is_2d_source =
        unsafe { web_webgl_texture_canvas_2d_source(source.cell_ptr().as_ptr(), source_kind, &raw mut canvas_id) };
    is_2d_source.then_some(canvas_id)
}

pub(crate) fn texture_image_frame(source: CppInterface, source_kind: TexImageSourceKind) -> Option<ImageFrameHandle> {
    // SAFETY: The source is live and of the interface that the kind names, and LibWeb hands over a frame that it
    //         allocated with new, or null.
    let frame = unsafe { web_webgl_texture_image_frame(source.cell_ptr().as_ptr(), source_kind) };
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}
