/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibGC/WeakInlines.h>
#include <LibMediaCodecs/Limits.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>
#include <LibWeb/Page/Page.h>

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
    if (auto compositor = move(m_compositor); compositor)
        Compositor::RustFFI::compositor_connection_stop_canvas_capture(compositor, m_capture_id);
    m_last_bitmap = {};
}

// A canvas without a context is transparent black, which a video shows as black.
static bool has_no_bitmap(HTML::HTMLCanvasElement const& canvas)
{
    return HTML::canvas_context_mode(canvas) == HTML::CanvasContextMode::None;
}

Optional<Gfx::IntSize> CanvasCaptureSource::picture_size() const
{
    if (auto canvas = m_canvas.ptr())
        return HTML::canvas_bitmap_size(*canvas);
    return {};
}

void CanvasCaptureSource::attach_reader(MediaClient::RemoteLivePictureSource& source)
{
    if (!m_compositor || !m_compositor->can_reach_compositor())
        return;
    m_compositor_of_reader = m_compositor;
    auto reader = source.create_feed();
    if (reader.is_error()) {
        dbgln("CanvasCaptureSource: Unable to connect the canvas to the media server: {}", reader.error());
        return;
    }
    MUST(reader.value().handle().hand_over_to_rust([&](auto pictures) {
        Compositor::RustFFI::compositor_connection_attach_canvas_capture_reader(m_compositor, m_capture_id, pictures);
    }));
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
    if (auto canvas = m_canvas.ptr(); canvas && has_no_bitmap(*canvas))
        source.add_black_picture(HTML::canvas_bitmap_size(*canvas));
    attach_reader(source);
}

// A blank output bitmap is captured as the transparent bitmap of the canvas's size, through the Compositor as well, so
// that it can't reach the media server ahead of a bitmap captured before it.
bool CanvasCaptureSource::capture_bitmap_in_compositor(HTML::HTMLCanvasElement& canvas, bool requested)
{
    auto frame = HTML::canvas_frame(canvas);
    if (!frame.has_value() || Media::video_frame_exceeds_limits(frame->width(), frame->height()))
        return false;
    if (!canvas.document().page().has_compositor_host())
        return false;
    auto* compositor = canvas.document().page().compositor_host().compositor_connection();
    if (!compositor || !Compositor::RustFFI::compositor_connection_capture_image_frame(compositor, m_capture_id, &*frame, maximum_frame_rate(), requested))
        return false;
    m_compositor = compositor;
    m_last_bitmap = move(frame);
    return true;
}

double CanvasCaptureSource::maximum_frame_rate() const
{
    return min(MAXIMUM_FRAME_RATE, m_frame_request_rate.value_or(MAXIMUM_FRAME_RATE));
}

bool CanvasCaptureSource::capture_in_compositor(HTML::HTMLCanvasElement& canvas, bool requested)
{
    if (HTML::canvas_context_mode(canvas) == HTML::CanvasContextMode::BitmapRenderer)
        return capture_bitmap_in_compositor(canvas, requested);
    if (!HTML::is_placeholder_canvas(canvas)) {
        auto size = HTML::canvas_bitmap_size(canvas);
        if (size.is_empty() || Media::video_frame_exceeds_limits(size.width(), size.height()))
            return false;
        HTML::ensure_canvas_backing_storage(canvas);
    }
    auto canvas_id = HTML::compositor_canvas_id(canvas);
    auto* compositor = HTML::canvas_compositor(canvas);
    if (!canvas_id.has_value() || !compositor)
        return false;
    if (!HTML::flush_canvas_webgl_commands(canvas))
        canvas.document().page().compositor_host().flush_canvas_2d_stream();
    if (!Compositor::RustFFI::compositor_connection_capture_canvas(compositor, m_capture_id, canvas_id->value(), maximum_frame_rate(), requested))
        return false;
    m_compositor = compositor;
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
    schedule_capture();
}

void CanvasCaptureSource::request_frame()
{
    // Explicit requests bypass the capture rate limit.
    m_frame_is_requested = true;
    schedule_capture();
}

void CanvasCaptureSource::schedule_capture()
{
    if (m_capture_is_scheduled || !has_tracks())
        return;

    // NB: The canvas shows all drawing of the current script once its task is over. The Compositor keeps to the frame
    //     rate, so that a capture never waits for the tasks after this one.
    m_capture_is_scheduled = true;
    auto& event_loop = HTML::main_thread_event_loop();
    event_loop.run_upon_reaching_step_1(GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }), [](auto& source) {
        source->capture();
    }));
    event_loop.schedule();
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

void CanvasCaptureSource::capture()
{
    m_capture_is_scheduled = false;
    auto requested = exchange(m_frame_is_requested, false);

    auto canvas = m_canvas.ptr();
    if (!canvas || !has_tracks())
        return;

    // A captured stream MUST immediately cease to capture content if the origin-clean flag of the source canvas becomes
    // false after the stream is created by captureStream(). The captured MediaStreamTrack MUST become muted, producing
    // no new content while the canvas remains in this state.
    if (!HTML::is_canvas_origin_clean(*canvas)) {
        set_tracks_muted(*canvas, true);
        return;
    }

    // NB: The size of a placeholder follows its frames a task later, so only the Compositor knows the size it has now.
    auto size = HTML::canvas_bitmap_size(*canvas);
    if (size.is_empty() && !HTML::is_placeholder_canvas(*canvas))
        return;

    if (has_no_bitmap(*canvas)) {
        if (remote_source())
            remote_source()->add_black_picture(size);
        return;
    }

    if (!capture_in_compositor(*canvas, requested))
        return;
    if (remote_source() && m_compositor_of_reader != m_compositor)
        attach_reader(*remote_source());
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
