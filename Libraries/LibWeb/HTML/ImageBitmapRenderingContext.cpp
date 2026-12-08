/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/exports.rs.
Gfx::DecodedImageFrame const* web_image_bitmap_rendering_context_frame(void const* context);
bool web_image_bitmap_rendering_context_is_blank(void const* context);
bool web_image_bitmap_rendering_context_origin_clean(void const* context);
bool web_image_bitmap_rendering_context_alpha(void const* context);
}

Gfx::DecodedImageFrame const* ImageBitmapRenderingContext::frame() const
{
    return web_image_bitmap_rendering_context_frame(this);
}

bool ImageBitmapRenderingContext::is_blank() const
{
    return web_image_bitmap_rendering_context_is_blank(this);
}

bool ImageBitmapRenderingContext::origin_clean() const
{
    return web_image_bitmap_rendering_context_origin_clean(this);
}

bool ImageBitmapRenderingContext::alpha() const
{
    return web_image_bitmap_rendering_context_alpha(this);
}

}
