/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/canvas.html#offscreenrenderingcontext

use crate::bindings::interface::Ref;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use crate::html::offscreen_canvas_rendering_context2d::OffscreenCanvasRenderingContext2D;
use crate::web_gl::web_gl_rendering_context::WebGLRenderingContext;
use crate::web_gl::web_gl2_rendering_context::WebGL2RenderingContext;

/// https://html.spec.whatwg.org/multipage/canvas.html#offscreenrenderingcontext
pub(crate) enum OffscreenRenderingContext {
    OffscreenCanvasRenderingContext2D(Ref<OffscreenCanvasRenderingContext2D>),
    ImageBitmapRenderingContext(Ref<ImageBitmapRenderingContext>),
    WebGLRenderingContext(Ref<WebGLRenderingContext>),
    WebGL2RenderingContext(Ref<WebGL2RenderingContext>),
}
