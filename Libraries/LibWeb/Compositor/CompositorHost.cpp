/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/LayoutRustFFI.h>

// The Paint stage keeps what the compositor keeps of the display lists sent for each context.
extern "C" void paint_stage_forget_destroyed_compositor_context(u64 context_id);

namespace Web::Compositor {

template<typename T>
static u64 const* to_ffi(Optional<T> const& id)
{
    return id.has_value() ? &id->value() : nullptr;
}

static Layout::RustFFI::FfiTargetBitmap ffi_target_bitmap(Gfx::Bitmap const& bitmap)
{
    // The compositor draws straight into the target, so it has to be memory both processes can map.
    VERIFY(bitmap.anonymous_buffer().is_valid());
    return {
        .pixels = bitmap.anonymous_buffer().handle().native(),
        .size = bitmap.size(),
        .format = static_cast<u32>(bitmap.format()),
        .alpha_type = static_cast<u32>(bitmap.alpha_type()),
    };
}

RustFFI::FfiAnswerReceiver answer_receiver(Function<void(bool)> on_answer)
{
    return {
        .receiver = new Function<void(bool)>(move(on_answer)),
        .answer = [](void* receiver, bool answer) { (*static_cast<Function<void(bool)>*>(receiver))(answer); },
        .destroy = [](void* receiver) { delete static_cast<Function<void(bool)>*>(receiver); },
    };
}

CompositorContextHandle::CompositorContextHandle(CompositorHost& host, Web::CompositorContextId context_id)
    : m_host(host)
    , m_context_id(context_id)
{
}

CompositorContextHandle::~CompositorContextHandle()
{
    paint_stage_forget_destroyed_compositor_context(m_context_id.value());
    if (auto* connection = m_host.compositor_connection()) {
        RustFFI::compositor_connection_destroy_context(connection, m_context_id.value());
        // A connection attached the render clock, whose lanes of the context hear of it no more.
        RustFFI::render_clock_forget_context(m_context_id.value());
    }
    m_host.context_was_destroyed(m_context_id);
}

void CompositorContextHandle::set_parent_context(Optional<Web::CompositorContextId> parent_context_id)
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_set_parent_context(connection, m_context_id.value(), to_ffi(parent_context_id));
}

void CompositorContextHandle::stop_presenting_to_client()
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_stop_presenting_to_client(connection, m_context_id.value());
}

CompositorConnection* CompositorContextHandle::connection() const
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
        RustFFI::compositor_connection_invalidate_keyboard_scroll_state(connection, m_context_id.value(), generation);
}

void CompositorContextHandle::invalidate_wheel_event_listener_state(u64 generation)
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_invalidate_wheel_event_listener_state(connection, m_context_id.value(), generation);
}

String CompositorContextHandle::scroll_state_for_testing(Web::AsyncScrollNodeStableID stretched_scroller)
{
    String scroll_state;
    IPC::MessageBuffer encoded_scroller;
    MUST(IPC::Encoder { encoded_scroller }.encode(stretched_scroller));
    if (auto* connection = m_host.compositor_connection()) {
        RustFFI::compositor_connection_scroll_state_for_testing(connection, m_context_id.value(), encoded_scroller.data().span(), &scroll_state, [](void* scroll_state, ReadonlyBytes json) {
            *static_cast<String*>(scroll_state) = MUST(String::from_utf8(json));
        });
    }
    return scroll_state;
}

void CompositorContextHandle::synchronize_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_synchronize_for_testing(connection);
}

Optional<Compositing::FirstWheelStepRouteForTesting> CompositorContextHandle::route_first_wheel_step_for_testing(Gfx::FloatPoint position, Gfx::FloatPoint delta_in_css_pixels)
{
    Optional<Compositing::FirstWheelStepRouteForTesting> route;
    if (auto* connection = m_host.compositor_connection()) {
        RustFFI::compositor_connection_route_first_wheel_step_for_testing(connection, m_context_id.value(), position, delta_in_css_pixels, &route, [](void* route, ReadonlyBytes bytes) {
            FixedMemoryStream stream { bytes };
            Queue<IPC::Attachment> attachments;
            IPC::Decoder decoder { stream, attachments };
            auto decision = MUST(decoder.decode<Optional<InputRoutingDecision>>());
            auto scroller = MUST(decoder.decode<Optional<AsyncScrollNodeStableID>>());
            auto document_id = MUST(decoder.decode<Optional<UniqueNodeID>>());
            if (decision.has_value())
                *static_cast<Optional<Compositing::FirstWheelStepRouteForTesting>*>(route) = Compositing::FirstWheelStepRouteForTesting { .route = { *decision, scroller }, .document_id = document_id };
        });
    }
    return route;
}

void CompositorContextHandle::begin_input_trace_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_begin_input_trace_for_testing(connection, m_context_id.value());
}

void CompositorContextHandle::clear_per_test_input_state_for_testing()
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_clear_per_test_input_state_for_testing(connection, m_context_id.value());
}

Vector<Web::InputTraceRecord> CompositorContextHandle::take_input_trace_for_testing()
{
    Vector<InputTraceRecord> records;
    if (auto* connection = m_host.compositor_connection()) {
        RustFFI::compositor_connection_take_input_trace_for_testing(connection, m_context_id.value(), &records, [](void* records, ReadonlyBytes bytes) {
            FixedMemoryStream stream { bytes };
            Queue<IPC::Attachment> attachments;
            IPC::Decoder decoder { stream, attachments };
            *static_cast<Vector<InputTraceRecord>*>(records) = MUST(decoder.decode<Vector<InputTraceRecord>>());
        });
    }
    return records;
}

void CompositorContextHandle::viewport_size_updated(Gfx::IntSize viewport_size, double device_pixel_ratio, Compositing::WindowResizingInProgress window_resize_in_progress)
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_viewport_size_updated(connection, m_context_id.value(), viewport_size, device_pixel_ratio, window_resize_in_progress == Compositing::WindowResizingInProgress::Yes);
}

bool CompositorContextHandle::request_rendering_opportunity(double maximum_frames_per_second)
{
    auto* connection = m_host.compositor_connection();
    return connection && RustFFI::compositor_connection_request_rendering_opportunity(connection, m_context_id.value(), maximum_frames_per_second);
}

void CompositorContextHandle::hurry_rendering_opportunity()
{
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_hurry_rendering_opportunity(connection, m_context_id.value());
}

void CompositorContextHandle::prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId request_id, Function<void()>&& callback)
{
    auto* connection = m_host.compositor_connection();
    if (!connection) {
        callback();
        return;
    }
    RustFFI::compositor_connection_prepare_remote_descendants_for_screenshot(connection, request_id.value(), m_context_id.value(), answer_receiver([callback = move(callback)](bool) { callback(); }));
}

bool CompositorContextHandle::name_screenshot_frame(Compositing::ScreenshotRequestId request_id, Gfx::IntSize size, Gfx::IntPoint origin, bool relative_to_document)
{
    m_host.flush_canvas_2d_stream();
    auto* connection = m_host.compositor_connection();
    return connection && RustFFI::compositor_connection_name_screenshot_frame(connection, request_id.value(), m_context_id.value(), size, origin, relative_to_document);
}

Optional<Gfx::FloatRect> CompositorContextHandle::drag_image_for_testing(Gfx::IntPoint pixel, Optional<Gfx::Color>& pixel_color)
{
    RustFFI::DragImageState state {};
    if (auto* connection = m_host.compositor_connection())
        RustFFI::compositor_connection_drag_image_for_testing(connection, m_context_id.value(), pixel, &state);
    if (state.has_pixel_color)
        pixel_color = state.pixel_color;
    return state.is_shown ? state.rect : Optional<Gfx::FloatRect> {};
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
        RustFFI::compositor_connection_commit_placeholder_canvas(connection, link.canvas_id.value(), link.secret, to_ffi(source_canvas_id), size, origin_clean);
}

bool CompositorHost::rasterize_image(Layout::RustFFI::FfiImageRasterization const& image, NonnullRefPtr<Gfx::Bitmap> target) const
{
    auto* connection = compositor_connection();
    return connection && Layout::RustFFI::render_state_rasterize_image(connection, &image, ffi_target_bitmap(target));
}

bool CompositorHost::rasterize_last_recording(Layout::RustFFI::DocumentHost const& document_host, Layout::BegunRead const& read, NonnullRefPtr<Gfx::Bitmap> target) const
{
    auto* connection = compositor_connection();
    return connection && Layout::RustFFI::render_state_rasterize_last_recording(connection, &document_host, &read, ffi_target_bitmap(target));
}

Optional<Snapshot> CompositorHost::snapshot_image(Layout::RustFFI::FfiImageRasterization const& image, Gfx::IntSize size) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    auto token = Layout::RustFFI::render_state_snapshot_image(connection, &image, size);
    if (!token)
        return {};
    return Snapshot { *connection, token };
}

Optional<Snapshot> CompositorHost::snapshot_element(DOM::Document const& document, Layout::RustFFI::DocumentHost const& document_host, Layout::BegunRead const& read, Compositing::RustFFI::NodeSlotId viewport, Layout::RustFFI::FfiRecordingInputs const& inputs, Compositing::RustFFI::NodeSlotId element, Layout::RustFFI::FfiRecordingPublishCallbacks const& publish, Optional<CSSPixelSize> maximum_size, Optional<CSSPixelPoint> point_in_viewport, CSSPixelSize& size, CSSPixelPoint& point_in_raster) const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    auto token = Layout::RustFFI::render_state_snapshot_element(connection, &document, &document_host, &read, viewport, inputs, element, publish, maximum_size.has_value() ? &*maximum_size : nullptr, point_in_viewport.has_value() ? &*point_in_viewport : nullptr, &size, &point_in_raster);
    if (!token)
        return {};
    return Snapshot { *connection, token };
}

bool CompositorHost::add_video_sink(Compositing::VideoSinkHandle video_sink_handle, NonnullRefPtr<Compositing::VideoFramePresentationPage> presentation_page)
{
    auto* connection = compositor_connection();
    if (!connection)
        return false;
    auto const& page = presentation_page->buffer();
    RustFFI::compositor_connection_add_video_sink(connection, video_sink_handle.value(), page.handle().native(), page.size());
    return true;
}

void CompositorHost::remove_video_sink(Compositing::VideoSinkHandle video_sink_handle)
{
    if (auto* connection = compositor_connection())
        RustFFI::compositor_connection_remove_video_sink(connection, video_sink_handle.value());
}

void CompositorHost::bring_video_sink_up_to_date(Compositing::VideoSinkHandle video_sink_handle, Optional<MonotonicTime> deadline)
{
    auto deadline_in_nanoseconds = deadline.has_value() ? deadline->nanoseconds() : 0;
    if (auto* connection = compositor_connection())
        RustFFI::compositor_connection_bring_video_sink_up_to_date(connection, video_sink_handle.value(), deadline.has_value() ? &deadline_in_nanoseconds : nullptr);
}

Compositing::VideoFrameHold::ReleaseThroughCompositor CompositorHost::video_frame_hold_releaser_for_current_connection() const
{
    auto* connection = compositor_connection();
    if (!connection)
        return {};
    return [connection = NonnullRefPtr { *connection }](Compositing::VideoSinkHandle video_sink_handle, u64 generation) {
        RustFFI::compositor_connection_release_video_frame_hold(connection, video_sink_handle.value(), generation);
    };
}

}
