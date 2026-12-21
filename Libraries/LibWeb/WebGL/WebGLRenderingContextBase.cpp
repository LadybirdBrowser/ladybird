/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2024-2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/WebGL/WebGL2RenderingContext.h>
#include <LibWeb/WebGL/WebGLRenderingContext.h>
#include <LibWeb/WebGL/WebGLRenderingContextBase.h>

namespace Web::WebGL {

extern "C" {

// Defined in Bindings/Rust/src/web_gl/exports.rs. A context is the cell of a context of either kind.
bool web_webgl_context_is_lost(void* context);
bool web_webgl_context_canvas_id(void* context, u64* out_canvas_id);
void web_webgl_context_set_size(void* context, i32 width, i32 height);
void web_webgl_context_flush_commands(void* context);
void web_webgl_context_present_for_compositing(void* context);

// What the Rust implementation asks of LibWeb, declared in Bindings/Rust/src/web_gl/canvas.rs.
bool web_webgl_expose_experimental_interfaces();
Gfx::DecodedImageFrame* web_webgl_texture_image_frame(HTML::HTMLImageElement*);
}

static void* cell_of(WebGLRenderingContextBase const& context)
{
    return const_cast<WebGLRenderingContextBase*>(&context);
}

bool WebGLRenderingContextBase::is_context_lost() const
{
    return web_webgl_context_is_lost(cell_of(*this));
}

Optional<Compositing::CanvasId> WebGLRenderingContextBase::canvas_id() const
{
    u64 canvas_id = 0;
    if (!web_webgl_context_canvas_id(cell_of(*this), &canvas_id))
        return {};
    return Compositing::CanvasId { canvas_id };
}

void WebGLRenderingContextBase::set_size(Gfx::IntSize const& size)
{
    web_webgl_context_set_size(this, size.width(), size.height());
}

void WebGLRenderingContextBase::flush_commands()
{
    web_webgl_context_flush_commands(this);
}

void WebGLRenderingContextBase::prepare_for_compositing()
{
    web_webgl_context_present_for_compositing(this);
}

bool web_webgl_expose_experimental_interfaces()
{
    return HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interfaces();
}

// The frame that a texture upload from an image takes, allocated with new, or null.
Gfx::DecodedImageFrame* web_webgl_texture_image_frame(HTML::HTMLImageElement* image)
{
    // FIXME: If source is null then an INVALID_VALUE error is generated.
    // NB: The frame of an animated image that the Compositor moves through has another id than this one.
    auto frame = HTML::shown_image_of(*image)->default_frame();
    // FIXME: Respect unpackColorSpace
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
