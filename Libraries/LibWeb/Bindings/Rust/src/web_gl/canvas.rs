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

unsafe extern "C" {
    safe fn web_webgl_expose_experimental_interfaces() -> bool;
    fn web_webgl_texture_image_frame(image: *mut c_void, premultiply_alpha: bool) -> *mut c_void;
}

pub(crate) fn expose_experimental_interfaces() -> bool {
    web_webgl_expose_experimental_interfaces()
}

pub(crate) fn texture_image_frame(image: CppInterface, premultiply_alpha: bool) -> Option<ImageFrameHandle> {
    // SAFETY: The image is a live HTMLImageElement, and LibWeb hands over a frame that it allocated with new, or null.
    let frame = unsafe { web_webgl_texture_image_frame(image.cell_ptr().as_ptr(), premultiply_alpha) };
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}
