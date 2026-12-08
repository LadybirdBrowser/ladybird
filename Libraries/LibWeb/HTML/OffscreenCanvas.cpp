/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Compositor/CompositorHost.h>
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
void web_offscreen_canvas_commit_to_placeholder(void const* offscreen_canvas);

// What Bindings/Rust/src/html/offscreen_canvas.rs asks of LibWeb.
bool web_offscreen_canvas_enqueue_placeholder_commit(EnvironmentSettingsObject&, OffscreenCanvas&);
void web_offscreen_canvas_commit_to_placeholder_canvas(EnvironmentSettingsObject&, PlaceholderLink, bool flush_canvas_2d_stream, bool has_source_canvas_id, u64 source_canvas_id, i32 width, i32 height, bool origin_clean);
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
