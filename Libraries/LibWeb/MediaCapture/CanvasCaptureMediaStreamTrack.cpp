/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/Timer.h>
#include <LibGC/WeakInlines.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/TransportHandle.h>
#include <LibMediaCodecs/Limits.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebGL/WebGLRenderingContextBase.h>

namespace Web::MediaCapture {

// A canvas that is drawn to more often than this is captured this often, unless the page asked for less.
static constexpr double MAXIMUM_FRAME_RATE = 60;
static Atomic<u64> s_next_capture_id { 1 };

NonnullRefPtr<CanvasCaptureSource> CanvasCaptureSource::create(HTML::HTMLCanvasElement& canvas, Optional<double> frame_request_rate)
{
    return adopt_ref(*new CanvasCaptureSource(canvas, frame_request_rate));
}

CanvasCaptureSource::CanvasCaptureSource(HTML::HTMLCanvasElement& canvas, Optional<double> frame_request_rate)
    : m_canvas(canvas)
    , m_capture_id(s_next_capture_id++)
    , m_frame_request_rate(frame_request_rate)
{
}

CanvasCaptureSource::~CanvasCaptureSource()
{
    did_lose_last_track();
}

void CanvasCaptureSource::did_lose_last_track()
{
    if (auto compositor = move(m_compositor); compositor && compositor->can_send_message_to_compositor())
        compositor->async_stop_canvas_capture(m_capture_id);
}

// A canvas without a context is transparent black, which a video shows as black.
static bool has_no_bitmap(HTML::HTMLCanvasElement const& canvas)
{
    return canvas.context().has<Empty>() && !canvas.is_placeholder();
}

Optional<Gfx::IntSize> CanvasCaptureSource::picture_size() const
{
    if (auto canvas = m_canvas.ptr())
        return canvas->bitmap_size_for_canvas();
    return {};
}

void CanvasCaptureSource::attach_reader(MediaClient::RemoteLivePictureSource& source)
{
    if (!m_compositor || !m_compositor->can_send_message_to_compositor())
        return;
    m_compositor_of_reader = m_compositor;
    auto reader = source.create_feed();
    if (reader.is_error())
        dbgln("CanvasCaptureSource: Unable to connect the canvas to the media server: {}", reader.error());
    else
        m_compositor->async_attach_canvas_capture_reader(m_capture_id, reader.release_value());
}

void CanvasCaptureSource::did_create_backing_storage(Compositor::CompositorConnection& connection)
{
    if (!m_compositor || m_compositor == &connection)
        return;
    m_compositor = connection;
    if (remote_source())
        attach_reader(*remote_source());
}

void CanvasCaptureSource::did_create_remote_source(MediaClient::RemoteLivePictureSource& source)
{
    // Muting fires events. Leave that to the scheduled task while a subscription is being made.
    auto canvas = m_canvas.ptr();
    if (m_skipped_capture && canvas && has_tracks() && canvas->is_origin_clean())
        capture_in_compositor(*canvas, true);
    if (canvas && has_no_bitmap(*canvas))
        source.add_black_picture(canvas->bitmap_size_for_canvas());
    attach_reader(source);
}

// A blank output bitmap is captured as the transparent bitmap of the canvas's size, through the Compositor as well, so
// that it can't reach the media server ahead of a bitmap captured before it.
bool CanvasCaptureSource::capture_bitmap_in_compositor(HTML::HTMLCanvasElement& canvas)
{
    auto frame = canvas.get_frame_from_surface();
    if (!frame.has_value() || Media::video_frame_exceeds_limits(frame->width(), frame->height()))
        return false;
    if (!canvas.canvas_page().has_compositor_host())
        return false;
    auto* compositor = canvas.canvas_page().compositor_host().compositor_connection();
    Gfx::DecodedImageFrame const* image_frames[] { &frame.value() };
    if (!compositor || !compositor->register_image_frames(image_frames))
        return false;
    compositor->async_capture_image_frame(m_capture_id, Compositing::ImageFrameResourceId { frame->id() });
    m_compositor = compositor;
    m_skipped_capture = false;
    return true;
}

double CanvasCaptureSource::maximum_frame_rate() const
{
    return min(MAXIMUM_FRAME_RATE, m_frame_request_rate.value_or(MAXIMUM_FRAME_RATE));
}

bool CanvasCaptureSource::capture_in_compositor(HTML::HTMLCanvasElement& canvas, bool requested)
{
    if (canvas.canvas_bitmap_renderer_context())
        return capture_bitmap_in_compositor(canvas);
    if (!canvas.is_placeholder()) {
        auto size = canvas.bitmap_size_for_canvas();
        if (size.is_empty() || Media::video_frame_exceeds_limits(size.width(), size.height()))
            return false;
        canvas.ensure_backing_storage();
    }
    auto canvas_id = canvas.canvas_id();
    auto* compositor = canvas.canvas_compositor();
    if (!canvas_id.has_value() || !compositor)
        return false;
    if (auto* webgl = canvas.canvas_webgl_context())
        webgl->flush_commands();
    else
        canvas.canvas_page().compositor_host().flush_canvas_2d_stream();
    if (!compositor->can_send_message_to_compositor())
        return false;
    // NB: Whether a 2D or WebGL canvas is origin-clean is only known here, so it has to be captured before it is drawn to
    //     again.
    compositor->async_capture_canvas(m_capture_id, *canvas_id, maximum_frame_rate(), requested || !canvas.is_placeholder());
    m_compositor = compositor;
    m_skipped_capture = false;
    return true;
}

// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
void CanvasCaptureSource::canvas_content_changed()
{
    // If frameRequestRate is not set, a new frame is captured each time the canvas changes. If it is set, it is an
    // upper bound on the rate at which frames are captured. If it is 0, frames are not captured automatically, and
    // are only captured when requestFrame() is called.
    if (m_frame_request_rate == 0.0)
        return;
    schedule_capture(false);
}

void CanvasCaptureSource::request_frame()
{
    // Explicit requests bypass the capture rate limit.
    if (m_timer) {
        m_timer->stop();
        m_timer = nullptr;
    }
    m_last_capture_time = {};
    schedule_capture(true);
}

void CanvasCaptureSource::schedule_capture(bool requested)
{
    if (m_timer || !has_tracks())
        return;

    // NB: Capture in a separate task to include all drawing from the current script.
    auto delay = AK::Duration::zero();
    if (m_last_capture_time.has_value()) {
        auto interval = AK::Duration::from_microseconds(static_cast<i64>(1'000'000 / maximum_frame_rate()));
        delay = max(delay, interval - (MonotonicTime::now() - *m_last_capture_time));
    }

    m_timer = Core::Timer::create_single_shot(delay, [this, requested] {
        m_timer = nullptr;
        capture(requested);
    });
    m_timer->start();
}

void CanvasCaptureSource::set_tracks_muted(HTML::HTMLCanvasElement& canvas, bool muted)
{
    if (m_tracks_are_muted == muted)
        return;
    m_tracks_are_muted = muted;
    // NB: The capture is not run from script.
    HTML::TemporaryExecutionContext context(HTML::relevant_settings_object(canvas));
    VideoPictureSource::set_tracks_muted(muted);
}

void CanvasCaptureSource::capture(bool requested)
{
    auto canvas = m_canvas.ptr();
    if (!canvas || !has_tracks())
        return;

    // A captured stream MUST immediately cease to capture content if the origin-clean flag of the source canvas becomes
    // false after the stream is created by captureStream(). The captured MediaStreamTrack MUST become muted, producing
    // no new content while the canvas remains in this state.
    if (!canvas->is_origin_clean()) {
        set_tracks_muted(*canvas, true);
        return;
    }

    // NB: The Compositor keeps to the rate of a placeholder.
    if (!canvas->is_placeholder())
        m_last_capture_time = MonotonicTime::now();

    // NB: The size of a placeholder follows its frames a task later, so only the Compositor knows the size it has now.
    auto size = canvas->bitmap_size_for_canvas();
    if (size.is_empty() && !canvas->is_placeholder())
        return;

    if (has_no_bitmap(*canvas)) {
        if (remote_source())
            remote_source()->add_black_picture(size);
        return;
    }

    if (!requested && !remote_source() && !canvas->is_placeholder()) {
        m_skipped_capture = true;
    } else {
        if (!capture_in_compositor(*canvas, requested))
            return;
        if (remote_source() && m_compositor_of_reader != m_compositor)
            attach_reader(*remote_source());
    }
    set_tracks_muted(*canvas, false);
}

extern "C" {
// Defined in Bindings/Rust/src/media_capture/canvas_capture_media_stream_track.rs.
CanvasCaptureMediaStreamTrack* web_rust_canvas_capture_media_stream_track_create(HTML::HTMLCanvasElement*);

// Called by Bindings/Rust/src/media_capture/canvas_capture_media_stream_track.rs.
void web_track_media_request_canvas_frame(TrackMedia*);
}

GC::Ref<CanvasCaptureMediaStreamTrack> CanvasCaptureMediaStreamTrack::create(HTML::HTMLCanvasElement& canvas, NonnullRefPtr<CanvasCaptureSource> source)
{
    GC::Ref track = *web_rust_canvas_capture_media_stream_track_create(&canvas);
    track->media().set_video_picture_source(move(source));
    return track;
}

void web_track_media_request_canvas_frame(TrackMedia* media)
{
    static_cast<CanvasCaptureSource&>(*media->video_picture_source()).request_frame();
}

}
