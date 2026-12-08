/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/OffscreenCanvas.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

// `PlaceholderLink` of Bindings/Rust/src/html/offscreen_canvas.rs.
struct PlaceholderLink {
    u64 canvas_id { 0 };
    u64 secret { 0 };
};

extern "C" {

// Defined in Bindings/Rust/src/html/offscreen_canvas.rs.
void* web_offscreen_canvas_create(u64 width, u64 height, bool has_placeholder_link, PlaceholderLink);
void web_offscreen_canvas_dimensions(void const* offscreen_canvas, u64* out_width, u64* out_height);
bool web_offscreen_canvas_is_origin_clean(void const* offscreen_canvas);
Gfx::DecodedImageFrame* web_offscreen_canvas_frame_from_surface(void const* offscreen_canvas);
void web_offscreen_canvas_commit_to_placeholder(void const* offscreen_canvas);

// What Bindings/Rust/src/html/offscreen_canvas.rs asks of LibWeb.
bool web_offscreen_canvas_enqueue_placeholder_commit(EnvironmentSettingsObject&, OffscreenCanvas&);
void web_offscreen_canvas_commit_to_placeholder_canvas(EnvironmentSettingsObject&, PlaceholderLink, bool flush_canvas_2d_stream, bool has_source_canvas_id, u64 source_canvas_id, i32 width, i32 height, bool origin_clean);
}

GC::Ref<OffscreenCanvas> OffscreenCanvas::create(WebIDL::UnsignedLongLong width, WebIDL::UnsignedLongLong height, Optional<Compositor::PlaceholderCanvasLink> link)
{
    PlaceholderLink placeholder_link;
    if (link.has_value())
        placeholder_link = { link->canvas_id.value(), link->secret };
    return *static_cast<OffscreenCanvas*>(web_offscreen_canvas_create(width, height, link.has_value(), placeholder_link));
}

WebIDL::UnsignedLongLong OffscreenCanvas::width() const
{
    u64 width = 0;
    u64 height = 0;
    web_offscreen_canvas_dimensions(this, &width, &height);
    return width;
}

WebIDL::UnsignedLongLong OffscreenCanvas::height() const
{
    u64 width = 0;
    u64 height = 0;
    web_offscreen_canvas_dimensions(this, &width, &height);
    return height;
}

bool OffscreenCanvas::is_origin_clean() const
{
    return web_offscreen_canvas_is_origin_clean(this);
}

Optional<Gfx::DecodedImageFrame> OffscreenCanvas::get_frame_from_surface()
{
    auto frame = adopt_own_if_nonnull(web_offscreen_canvas_frame_from_surface(this));
    if (!frame)
        return {};
    return move(*frame);
}

void OffscreenCanvas::commit_to_placeholder()
{
    web_offscreen_canvas_commit_to_placeholder(this);
}

bool web_offscreen_canvas_enqueue_placeholder_commit(EnvironmentSettingsObject& settings_object, OffscreenCanvas& offscreen_canvas)
{
    // FIXME: Commit frames of OffscreenCanvases in shared and service workers.
    auto& global_object = global_window_or_worker_global_scope(settings_object).this_impl();
    auto* window = as_if<Window>(global_object);
    auto* dedicated_worker = as_if<DedicatedWorkerGlobalScope>(global_object);
    if (!window && !dedicated_worker)
        return false;

    auto& page = settings_object.page();
    page.enqueue_offscreen_canvas_placeholder_commit(offscreen_canvas);
    if (window)
        page.client().request_frame();
    else
        dedicated_worker->schedule_rendering_update();
    return true;
}

void web_offscreen_canvas_commit_to_placeholder_canvas(EnvironmentSettingsObject& settings_object, PlaceholderLink link, bool flush_canvas_2d_stream, bool has_source_canvas_id, u64 source_canvas_id, i32 width, i32 height, bool origin_clean)
{
    auto& page = settings_object.page();
    if (!page.has_compositor_host())
        return;
    if (flush_canvas_2d_stream)
        page.compositor_host().flush_canvas_2d_stream();
    Optional<Compositing::CanvasId> source;
    if (has_source_canvas_id)
        source = Compositing::CanvasId { source_canvas_id };
    page.compositor_host().commit_placeholder_canvas({ Compositing::CanvasId { link.canvas_id }, link.secret }, source, { width, height }, origin_clean);
}

}
