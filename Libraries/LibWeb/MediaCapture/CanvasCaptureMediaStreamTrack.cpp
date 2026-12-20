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
#include <LibMediaCodecs/I420Conversion.h>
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

static bool captures_in_compositor(HTML::HTMLCanvasElement const& canvas)
{
    return canvas.canvas_2d_context() || canvas.canvas_webgl_context();
}

// A canvas without a context is transparent black, which a video shows as black.
static bool has_no_bitmap(HTML::HTMLCanvasElement const& canvas)
{
    return canvas.context().has<Empty>() && !canvas.is_placeholder();
}

Optional<Gfx::IntSize> CanvasCaptureSource::picture_size() const
{
    if (auto canvas = m_canvas.ptr(); canvas && (captures_in_compositor(*canvas) || has_no_bitmap(*canvas)))
        return canvas->bitmap_size_for_canvas();
    return VideoPictureSource::picture_size();
}

void CanvasCaptureSource::attach_reader(MediaClient::RemoteLivePictureSource& source)
{
    if (!m_compositor || !m_compositor->can_send_message_to_compositor())
        return;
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
        capture_in_compositor(*canvas, MonotonicTime::now());
    if (canvas && has_no_bitmap(*canvas))
        source.add_black_picture(canvas->bitmap_size_for_canvas());
    attach_reader(source);
}

bool CanvasCaptureSource::capture_in_compositor(HTML::HTMLCanvasElement& canvas, MonotonicTime captured_at)
{
    auto size = canvas.bitmap_size_for_canvas();
    if (size.is_empty() || Media::video_frame_exceeds_limits(size.width(), size.height()))
        return false;
    canvas.ensure_backing_storage();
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
    compositor->async_capture_canvas(m_capture_id, *canvas_id, captured_at);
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
    auto frame_rate = MAXIMUM_FRAME_RATE;
    if (m_frame_request_rate.has_value() && *m_frame_request_rate > 0)
        frame_rate = min(frame_rate, *m_frame_request_rate);
    auto interval = AK::Duration::from_microseconds(static_cast<i64>(1'000'000 / frame_rate));
    auto delay = AK::Duration::zero();
    if (m_last_capture_time.has_value())
        delay = max(delay, interval - (MonotonicTime::now() - *m_last_capture_time));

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

    auto captured_at = MonotonicTime::now();
    m_last_capture_time = captured_at;

    auto size = canvas->bitmap_size_for_canvas();
    if (size.is_empty())
        return;

    if (captures_in_compositor(*canvas)) {
        NonnullRefPtr protector { *this };
        if (!requested && !remote_source()) {
            m_skipped_capture = true;
        } else {
            bool first_capture = !m_compositor;
            if (!capture_in_compositor(*canvas, captured_at))
                return;
            if (first_capture && remote_source())
                attach_reader(*remote_source());
        }
        set_tracks_muted(*canvas, false);
        if (has_tracks())
            notify_tracks_about_picture(exchange(m_last_picture_size, size) != size);
        return;
    }

    if (has_no_bitmap(*canvas)) {
        if (remote_source())
            remote_source()->add_black_picture(size);
        notify_tracks_about_picture(exchange(m_last_picture_size, size) != size);
        return;
    }

    auto srgb_frame = canvas->get_srgb_frame_from_surface();
    if (!srgb_frame.has_value())
        return;
    if (!canvas->is_origin_clean()) {
        set_tracks_muted(*canvas, true);
        return;
    }

    if (!m_frame_pool) {
        auto pool = Media::VideoFramePool::create();
        if (pool.is_error())
            return;
        m_frame_pool = pool.release_value();
    }
    Gfx::IntSize picture_size { srgb_frame->width(), srgb_frame->height() };
    auto to_fill = Media::acquire_video_frame_to_fill(*m_frame_pool, Media::i420_frame_metadata(picture_size, Media::SRGB_AS_BT601_LIMITED_RANGE));
    if (to_fill.is_error()) {
        dbgln("CanvasCaptureSource: Dropping a capture: {}", to_fill.error());
        return;
    }

    auto& planes = to_fill.value().planes;
    ErrorOr<void> written = Error::from_string_literal("Canvas has no bitmap");
    switch (srgb_frame->format()) {
    case Gfx::BitmapFormat::BGRx8888:
    case Gfx::BitmapFormat::BGRA8888:
        written = Media::write_bgra_as_i420(srgb_frame->pixels(), srgb_frame->pitch(), planes);
        break;
    case Gfx::BitmapFormat::RGBx8888:
    case Gfx::BitmapFormat::RGBA8888:
        written = Media::write_rgba_as_i420(srgb_frame->pixels(), srgb_frame->pitch(), planes);
        break;
    case Gfx::BitmapFormat::Invalid:
        break;
    }
    if (written.is_error())
        return;

    // Delivering the picture can stop the last of the tracks that keep this source going.
    NonnullRefPtr protector { *this };
    // NB: Content that is origin-clean again is captured again, and its tracks are unmuted, whose handlers may stop them.
    set_tracks_muted(*canvas, false);
    if (!has_tracks())
        return;
    deliver(move(to_fill.value().frame), captured_at);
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
