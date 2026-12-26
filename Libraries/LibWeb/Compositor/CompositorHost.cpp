/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/RenderClock.h>
#include <LibWeb/Layout/LayoutRustFFI.h>

// The Paint stage keeps what the compositor keeps of the display lists sent for each context.
extern "C" void paint_stage_forget_destroyed_compositor_context(u64 context_id);

namespace Web::Compositor {

CompositorContextHandle::CompositorContextHandle(CompositorHost& host, Web::CompositorContextId context_id)
    : m_host(host)
    , m_context_id(context_id)
{
}

CompositorContextHandle::~CompositorContextHandle()
{
    paint_stage_forget_destroyed_compositor_context(m_context_id.value());
    if (auto* connection = m_host.compositor_connection()) {
        connection->destroy_context(m_context_id);
        // A connection attached the render clock, whose lanes of the context hear of it no more.
        RenderClock::the().forget_context(m_context_id);
    }
    m_host.context_was_destroyed(m_context_id);
}

void CompositorContextHandle::set_parent_context(Optional<Web::CompositorContextId> parent_context_id)
{
    if (auto* connection = m_host.compositor_connection())
        connection->set_parent_context(m_context_id, parent_context_id);
}

void CompositorContextHandle::stop_presenting_to_client()
{
    if (auto* connection = m_host.compositor_connection())
        connection->stop_presenting_to_client(m_context_id);
}

bool CompositorContextHandle::has_compositor_connection() const
{
    return m_host.compositor_connection();
}

bool CompositorContextHandle::ready_for_frame()
{
    m_host.flush_canvas_2d_stream();
    return m_host.compositor_connection();
}

void CompositorContextHandle::invalidate_keyboard_scroll_state(u64 generation)
{
    if (auto* connection = m_host.compositor_connection())
        connection->invalidate_keyboard_scroll_state(m_context_id, generation);
}

void CompositorContextHandle::invalidate_wheel_event_listener_state(u64 generation)
{
    if (auto* connection = m_host.compositor_connection())
        connection->invalidate_wheel_event_listener_state(m_context_id, generation);
}

String CompositorContextHandle::scroll_state_for_testing(Web::AsyncScrollNodeStableID stretched_scroller)
{
    if (auto* connection = m_host.compositor_connection())
        return connection->scroll_state_for_testing(m_context_id, stretched_scroller);
    return {};
}

void CompositorContextHandle::synchronize_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        connection->synchronize_for_testing();
}

Optional<Compositing::FirstWheelStepRouteForTesting> CompositorContextHandle::route_first_wheel_step_for_testing(Gfx::FloatPoint position, Gfx::FloatPoint delta_in_css_pixels)
{
    if (auto* connection = m_host.compositor_connection())
        return connection->route_first_wheel_step_for_testing(m_context_id, position, delta_in_css_pixels);
    return {};
}

void CompositorContextHandle::begin_input_trace_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        connection->begin_input_trace_for_testing(m_context_id);
}

void CompositorContextHandle::clear_per_test_input_state_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        connection->clear_per_test_input_state_for_testing(m_context_id);
}

Vector<Web::InputTraceRecord> CompositorContextHandle::take_input_trace_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        return connection->take_input_trace_for_testing(m_context_id);
    return {};
}

Compositing::PendingAsyncScrollUpdates CompositorContextHandle::take_pending_async_scroll_updates(Compositing::AsyncScrollUpdateFreshness freshness)
{
    if (auto* connection = m_host.compositor_connection())
        return connection->take_pending_async_scroll_updates(m_context_id, freshness);
    return {};
}

void CompositorContextHandle::viewport_size_updated(Gfx::IntSize viewport_size, double device_pixel_ratio, Compositing::WindowResizingInProgress window_resize_in_progress)
{
    if (auto* connection = m_host.compositor_connection())
        connection->viewport_size_updated(m_context_id, viewport_size, device_pixel_ratio, window_resize_in_progress);
}

bool CompositorContextHandle::request_rendering_opportunity(double maximum_frames_per_second)
{
    if (auto* connection = m_host.compositor_connection())
        return connection->request_rendering_opportunity(m_context_id, maximum_frames_per_second);
    return false;
}

void CompositorContextHandle::hurry_rendering_opportunity()
{
    if (auto* connection = m_host.compositor_connection())
        connection->hurry_rendering_opportunity(m_context_id);
}

void CompositorContextHandle::prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId request_id, Function<void()>&& callback)
{
    if (auto* connection = m_host.compositor_connection())
        connection->prepare_remote_descendants_for_screenshot(m_context_id, request_id, move(callback));
    else
        callback();
}

bool CompositorContextHandle::name_screenshot_frame(Compositing::ScreenshotRequestId request_id, Gfx::IntSize size, Gfx::IntPoint origin)
{
    m_host.flush_canvas_2d_stream();
    auto* connection = m_host.compositor_connection();
    return connection && connection->name_screenshot_frame(m_context_id, request_id, size, origin);
}

Optional<Gfx::FloatRect> CompositorContextHandle::drag_image_for_testing(Gfx::IntPoint pixel, Optional<Gfx::Color>& pixel_color)
{
    if (auto* connection = m_host.compositor_connection())
        return connection->drag_image_for_testing(m_context_id, pixel, pixel_color);
    return {};
}

extern "C" {

void* web_canvas_2d_stream_create();
void web_canvas_2d_stream_destroy(void* stream);
void web_canvas_2d_stream_flush(void* stream, CompositorConnection* connection);
void web_canvas_2d_stream_discard(void* stream);
}

CompositorHost::CompositorHost()
    : m_canvas_2d_stream(web_canvas_2d_stream_create())
{
}

CompositorHost::~CompositorHost()
{
    web_canvas_2d_stream_destroy(m_canvas_2d_stream);
}

OwnPtr<CompositorContextHandle> CompositorHost::create_context(Web::CompositorContextId context_id)
{
    return adopt_own(*new CompositorContextHandle(*this, context_id));
}

Optional<CompositorHost::Canvas2DTransport> CompositorHost::create_canvas_2d_transport()
{
    auto* connection = compositor_connection();
    if (!connection)
        connection = wait_for_first_compositor_connection();
    if (!connection)
        return {};
    connection->ref();
    return Canvas2DTransport { .stream = m_canvas_2d_stream, .connection = connection };
}

void CompositorHost::flush_canvas_2d_stream()
{
    if (auto* connection = compositor_connection())
        web_canvas_2d_stream_flush(m_canvas_2d_stream, connection);
}

void CompositorHost::discard_canvas_2d_stream()
{
    web_canvas_2d_stream_discard(m_canvas_2d_stream);
}

void CompositorHost::commit_placeholder_canvas(Web::Compositor::PlaceholderCanvasLink link, Optional<Compositing::CanvasId> source_canvas_id, Gfx::IntSize size, bool origin_clean)
{
    if (auto* connection = compositor_connection())
        connection->commit_placeholder_canvas(link, source_canvas_id, size, origin_clean);
}

bool CompositorHost::rasterize_image(Layout::RustFFI::FfiImageRasterization const& image, NonnullRefPtr<Gfx::Bitmap> target) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return false;
    return connection->rasterize_image(image, move(target));
}

bool CompositorHost::rasterize_last_recording(Layout::RustFFI::DocumentHost const& document_host, Layout::BegunRead const& read, NonnullRefPtr<Gfx::Bitmap> target) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return false;
    return connection->rasterize_last_recording(document_host, read, move(target));
}

Optional<Snapshot> CompositorHost::snapshot_image(Layout::RustFFI::FfiImageRasterization const& image, Gfx::IntSize size) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    return connection->snapshot_image(image, size);
}

Optional<Snapshot> CompositorHost::snapshot_element(DOM::Document const& document, Layout::RustFFI::DocumentHost const& document_host, Layout::BegunRead const& read, Compositing::RustFFI::NodeSlotId viewport, Layout::RustFFI::FfiRecordingInputs const& inputs, Compositing::RustFFI::NodeSlotId element, Layout::RustFFI::FfiRecordingPublishCallbacks const& publish, Optional<CSSPixelSize> maximum_size, Optional<CSSPixelPoint> point_in_viewport, CSSPixelSize& size, CSSPixelPoint& point_in_raster) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    return connection->snapshot_element(document, document_host, read, viewport, inputs, element, publish, maximum_size, point_in_viewport, size, point_in_raster);
}

bool CompositorHost::add_video_sink(Compositing::VideoSinkHandle video_sink_handle, NonnullRefPtr<Compositing::VideoFramePresentationPage> presentation_page)
{
    auto* connection = compositor_connection();
    if (!connection)
        return false;
    connection->add_video_sink(video_sink_handle, move(presentation_page));
    return true;
}

void CompositorHost::remove_video_sink(Compositing::VideoSinkHandle video_sink_handle)
{
    if (auto* connection = compositor_connection())
        connection->remove_video_sink(video_sink_handle);
}

void CompositorHost::bring_video_sink_up_to_date(Compositing::VideoSinkHandle video_sink_handle, Optional<MonotonicTime> deadline)
{
    if (auto* connection = compositor_connection())
        connection->bring_video_sink_up_to_date(video_sink_handle, deadline);
}

Compositing::VideoFrameHold::ReleaseThroughCompositor CompositorHost::video_frame_hold_releaser_for_current_connection() const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    return [weak_connection = connection->make_weak_ptr<CompositorConnection>()](Compositing::VideoSinkHandle video_sink_handle, u64 generation) {
        if (auto connection = weak_connection.strong_ref())
            connection->release_video_frame_hold(video_sink_handle, generation);
    };
}

}
