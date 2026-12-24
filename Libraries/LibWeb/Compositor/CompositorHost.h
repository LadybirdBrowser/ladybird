/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/Types.h>
#include <LibCompositing/Video/VideoFrameHold.h>
#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/Point.h>
#include <LibGfx/Rect.h>
#include <LibGfx/Size.h>
#include <LibWeb/Compositor/Snapshot.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Page/InputTrace.h>
#include <LibWebCommon/PixelUnits.h>

namespace Compositing::RustFFI {

struct NodeSlotId;

}

namespace Web::Layout::RustFFI {

struct DocumentHost;
struct FfiImageRasterization;
struct FfiRecordingInputs;
struct FfiRecordingPublishCallbacks;

}

namespace Web::Compositor {

class CompositorHost;

// Whether this process named the frame of a screenshot the Browser asked for to the compositor.
enum class ScreenshotResult : u8 {
    FrameNamed,
    Failed,
};

struct PlaceholderCanvasLink {
    Compositing::CanvasId canvas_id;
    u64 secret { 0 };
};

class WEB_API CompositorContextHandle {
    AK_MAKE_NONCOPYABLE(CompositorContextHandle);
    AK_MAKE_NONMOVABLE(CompositorContextHandle);

public:
    AK_ALLOC_WITH_KMALLOC;

    ~CompositorContextHandle();

    Web::CompositorContextId id() const { return m_context_id; }
    void set_parent_context(Optional<Web::CompositorContextId>);
    void stop_presenting_to_client();

    void invalidate_wheel_event_listener_state(u64 generation);
    void invalidate_keyboard_scroll_state(u64 generation);
    String scroll_state_for_testing(Web::AsyncScrollNodeStableID stretched_scroller);
    void synchronize_for_testing();
    Optional<Compositing::FirstWheelStepRouteForTesting> route_first_wheel_step_for_testing(Gfx::FloatPoint position, Gfx::FloatPoint delta_in_css_pixels);
    void begin_input_trace_for_testing();
    void clear_per_test_input_state_for_testing();
    Vector<Web::InputTraceRecord> take_input_trace_for_testing();
    Compositing::PendingAsyncScrollUpdates take_pending_async_scroll_updates(Compositing::AsyncScrollUpdateFreshness);
    void viewport_size_updated(Gfx::IntSize, double device_pixel_ratio, Compositing::WindowResizingInProgress);
    bool request_rendering_opportunity(double maximum_frames_per_second);
    void hurry_rendering_opportunity();
    void prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId, Function<void()>&& callback);
    [[nodiscard]] bool name_screenshot_frame(Compositing::ScreenshotRequestId, Gfx::IntSize, Gfx::IntPoint origin);
    // Sends the canvas commands a frame may sample ahead of it, and answers whether the compositor can be reached.
    bool ready_for_frame();
    bool has_compositor_connection() const;

private:
    friend class CompositorHost;

    CompositorContextHandle(CompositorHost&, Web::CompositorContextId);

    CompositorHost& m_host;
    Web::CompositorContextId m_context_id;
};

class WEB_API CompositorHost {
    AK_MAKE_NONCOPYABLE(CompositorHost);
    AK_MAKE_NONMOVABLE(CompositorHost);

public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~CompositorHost();

    OwnPtr<CompositorContextHandle> create_context(Web::CompositorContextId);

    virtual CompositorConnection* compositor_connection() const = 0;

    struct Canvas2DTransport {
        void* stream { nullptr };
        CompositorConnection* connection { nullptr };
    };
    Optional<Canvas2DTransport> create_canvas_2d_transport();
    void flush_canvas_2d_stream();
    void discard_canvas_2d_stream();

    void commit_placeholder_canvas(PlaceholderCanvasLink, Optional<Compositing::CanvasId> source_canvas_id, Gfx::IntSize, bool origin_clean);

    // Has the compositor draw an image into the target, which must be a shareable BGRA8888 bitmap with premultiplied
    // alpha. Returns false if nothing was drawn.
    bool rasterize_image(Layout::RustFFI::FfiImageRasterization const&, NonnullRefPtr<Gfx::Bitmap> target) const;
    // Has the compositor draw the recording the document of the host took in last into the target, a bitmap as
    // rasterize_image() takes, the size of the document's viewport. Does not wait for it: the target holds the raster
    // for what is sent to the compositor after this. Returns false if nothing will be drawn.
    bool rasterize_last_recording(Layout::RustFFI::DocumentHost const&, Layout::BegunRead const&, NonnullRefPtr<Gfx::Bitmap> target) const;
    // Has the compositor keep a snapshot of an image of the size, or of what an element draws. Returns none if the
    // compositor makes none.
    Optional<Snapshot> snapshot_image(Layout::RustFFI::FfiImageRasterization const&, Gfx::IntSize) const;
    Optional<Snapshot> snapshot_element(DOM::Document const&, Layout::RustFFI::DocumentHost const&, Layout::BegunRead const&, Compositing::RustFFI::NodeSlotId viewport, Layout::RustFFI::FfiRecordingInputs const&, ReadonlySpan<GC::Ref<DOM::Range>> text_fragment_ranges, Compositing::RustFFI::NodeSlotId element, Layout::RustFFI::FfiRecordingPublishCallbacks const&, Optional<CSSPixelSize> maximum_size, Optional<CSSPixelPoint> point_in_viewport, CSSPixelSize& size, CSSPixelPoint& point_in_raster) const;
    // The rect of the drag image shown over the outermost context that the context is nested in, in device pixels, and
    // the color of a pixel of its snapshot.
    Optional<Gfx::FloatRect> drag_image_for_testing(Web::CompositorContextId, Gfx::IntPoint pixel, Optional<Gfx::Color>& pixel_color);

    void destroy_context(Web::CompositorContextId);
    void set_parent_context(Web::CompositorContextId, Optional<Web::CompositorContextId>);
    void stop_presenting_to_client(Web::CompositorContextId);

    // Returns whether a compositor heard of the sink, which one that connects later will not have.
    [[nodiscard]] bool add_video_sink(Compositing::VideoSinkHandle, NonnullRefPtr<Compositing::VideoFramePresentationPage>);
    void remove_video_sink(Compositing::VideoSinkHandle);
    void bring_video_sink_up_to_date(Compositing::VideoSinkHandle, Optional<MonotonicTime> deadline);
    Compositing::VideoFrameHold::ReleaseThroughCompositor video_frame_hold_releaser_for_current_connection() const;
    void invalidate_wheel_event_listener_state(Web::CompositorContextId, u64 generation);
    void invalidate_keyboard_scroll_state(Web::CompositorContextId, u64 generation);
    String scroll_state_for_testing(Web::CompositorContextId, Web::AsyncScrollNodeStableID stretched_scroller);
    void synchronize_for_testing();
    Optional<Compositing::FirstWheelStepRouteForTesting> route_first_wheel_step_for_testing(Web::CompositorContextId, Gfx::FloatPoint position, Gfx::FloatPoint delta_in_css_pixels);
    void begin_input_trace_for_testing(Web::CompositorContextId);
    void clear_per_test_input_state_for_testing(Web::CompositorContextId);
    Vector<Web::InputTraceRecord> take_input_trace_for_testing(Web::CompositorContextId);
    Compositing::PendingAsyncScrollUpdates take_pending_async_scroll_updates(Web::CompositorContextId, Compositing::AsyncScrollUpdateFreshness);
    void viewport_size_updated(Web::CompositorContextId, Gfx::IntSize, double device_pixel_ratio, Compositing::WindowResizingInProgress);
    bool request_rendering_opportunity(Web::CompositorContextId, double maximum_frames_per_second);
    void hurry_rendering_opportunity(Web::CompositorContextId);
    void prepare_remote_descendants_for_screenshot(Web::CompositorContextId, Compositing::ScreenshotRequestId, Function<void()>&& callback);
    [[nodiscard]] bool name_screenshot_frame(Web::CompositorContextId, Compositing::ScreenshotRequestId, Gfx::IntSize, Gfx::IntPoint origin);

protected:
    CompositorHost();

    // The first connection to the compositor process, waited for while there's never been one, or none if it's late.
    virtual CompositorConnection* wait_for_first_compositor_connection() { return nullptr; }
    virtual void context_was_destroyed(Web::CompositorContextId) { }

private:
    friend class CompositorContextHandle;

    void* m_canvas_2d_stream { nullptr };
};

}
