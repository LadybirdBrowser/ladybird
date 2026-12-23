/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLCanvasElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Optional.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>
#include <LibWeb/DOM/RustFFI.h>

// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
Gfx::DecodedImageFrame const* web_html_canvas_element_bitmap_renderer_frame(Web::DOM::Node const*);
bool web_html_canvas_element_is_origin_clean(Web::DOM::Node const*);
void web_html_canvas_element_prepare_for_compositing(Web::DOM::Node*);
void web_html_canvas_element_present(Web::DOM::Node*);
bool web_html_canvas_element_flush_webgl_commands(Web::DOM::Node*);
void web_html_canvas_element_ensure_backing_storage(Web::DOM::Node*);
void web_html_canvas_element_notify_backing_storage_lost(Web::DOM::Node*);
}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
using CanvasContextMode = DOM::RustFFI::CanvasContextMode;
inline CanvasContextMode canvas_context_mode(HTMLCanvasElement const& canvas)
{
    return DOM::RustFFI::rust_html_canvas_context_mode(&canvas);
}

inline bool is_placeholder_canvas(HTMLCanvasElement const& canvas)
{
    return canvas_context_mode(canvas) == CanvasContextMode::Placeholder;
}

inline bool is_canvas_origin_clean(HTMLCanvasElement const& canvas)
{
    return web_html_canvas_element_is_origin_clean(&canvas);
}

Gfx::IntSize canvas_bitmap_size(HTMLCanvasElement const&);

Optional<Gfx::DecodedImageFrame> canvas_frame(HTMLCanvasElement const&);

// Valid until the output bitmap changes.
inline Gfx::DecodedImageFrame const* canvas_bitmap_renderer_frame(HTMLCanvasElement const& canvas)
{
    return web_html_canvas_element_bitmap_renderer_frame(&canvas);
}

Optional<Compositing::CanvasId> compositor_canvas_id(HTMLCanvasElement const&);
Compositor::CompositorConnection* canvas_compositor(HTMLCanvasElement const&);
Optional<Gfx::IntSize> canvas_surface_content_size(HTMLCanvasElement const&);

void canvas_content_changed(HTMLCanvasElement&);
void did_create_canvas_backing_storage(HTMLCanvasElement&);
void placeholder_canvas_frame_committed(Compositing::CanvasId, Gfx::IntSize, bool origin_clean);

inline void prepare_canvas_for_compositing(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_prepare_for_compositing(&canvas);
}

inline void present_canvas_context(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_present(&canvas);
}

// Returns whether the canvas has a WebGL context.
inline bool flush_canvas_webgl_commands(HTMLCanvasElement& canvas)
{
    return web_html_canvas_element_flush_webgl_commands(&canvas);
}

inline void ensure_canvas_backing_storage(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_ensure_backing_storage(&canvas);
}

inline void notify_canvas_backing_storage_lost(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_notify_backing_storage_lost(&canvas);
}

}
