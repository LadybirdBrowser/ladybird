/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Timer.h>
#include <LibGC/WeakInlines.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibMediaCodecs/I420Conversion.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>

namespace Web::MediaCapture {

// A canvas that is drawn to more often than this is captured this often, unless the page asked for less.
static constexpr double MAXIMUM_FRAME_RATE = 60;

NonnullRefPtr<CanvasCaptureSource> CanvasCaptureSource::create(HTML::HTMLCanvasElement& canvas, Optional<double> frame_request_rate)
{
    return adopt_ref(*new CanvasCaptureSource(canvas, frame_request_rate));
}

CanvasCaptureSource::CanvasCaptureSource(HTML::HTMLCanvasElement& canvas, Optional<double> frame_request_rate)
    : m_canvas(canvas)
    , m_frame_request_rate(frame_request_rate)
{
}

CanvasCaptureSource::~CanvasCaptureSource() = default;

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
    if (m_timer) {
        m_timer->stop();
        m_timer = nullptr;
    }
    m_last_capture_time = {};
    schedule_capture();
}

void CanvasCaptureSource::schedule_capture()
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

    m_timer = Core::Timer::create_single_shot(delay, [this] {
        m_timer = nullptr;
        capture();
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

void CanvasCaptureSource::capture()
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

    auto srgb_frame = canvas->get_srgb_frame_from_surface();
    if (srgb_frame.has_value() && !canvas->is_origin_clean()) {
        set_tracks_muted(*canvas, true);
        return;
    }

    if (!m_frame_pool) {
        auto pool = Media::VideoFramePool::create();
        if (pool.is_error())
            return;
        m_frame_pool = pool.release_value();
    }
    auto picture_size = srgb_frame.has_value() ? Gfx::IntSize { srgb_frame->width(), srgb_frame->height() } : size;
    auto to_fill = Media::acquire_video_frame_to_fill(*m_frame_pool, Media::i420_frame_metadata(picture_size, Media::SRGB_AS_BT601_LIMITED_RANGE));
    if (to_fill.is_error()) {
        dbgln("CanvasCaptureSource: Dropping a capture: {}", to_fill.error());
        return;
    }

    auto& planes = to_fill.value().planes;
    ErrorOr<void> written = Error::from_string_literal("Canvas has no bitmap");
    if (srgb_frame.has_value()) {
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
    } else {
        // A canvas that has had nothing drawn to it is transparent black, which a video shows as black.
        written = Media::fill_i420_with_black(planes);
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
