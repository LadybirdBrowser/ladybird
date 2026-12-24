/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibGC/Weak.h>
#include <LibGfx/Size.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/ScreenCaptureStream.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>

namespace Web::MediaCapture {

// A display that the user selected for a session that Hub granted a document, as the source of the video track that
// getDisplayMedia() makes and of its clones. The source has its stream of the session open from when it is made until
// its last track leaves, and closing that stream ends the session unless another stream of it is open.
// https://w3c.github.io/mediacapture-screen-share/
class DisplayCaptureVideoSource final : public VideoPictureSource {
public:
    using StartFailure = ScreenCaptureStream::OpenFailure;
    // Says once that the stream shows the source, as its frames start or as muted, or why it never will.
    using OnStarted = Function<void(DisplayCaptureVideoSource&, ErrorOr<void, StartFailure>)>;

    // The tracks of the source fire their events in the window's realm. Fails for a configuration that the server would
    // not take.
    static ErrorOr<NonnullRefPtr<DisplayCaptureVideoSource>> create(HTML::Window&, u64 session_id, ScreenCapture::SurfaceKind, ScreenCapture::StreamConfiguration const&, OnStarted);
    virtual ~DisplayCaptureVideoSource() override;

    virtual Optional<Gfx::IntSize> picture_size() const override { return m_frame_size; }

    // The settings of a track of the display, which the source keeps up to date in each of its tracks as the size of
    // its frames changes.
    void apply_settings_to(MediaStreamTrack&) const;

private:
    DisplayCaptureVideoSource(HTML::Window&, ScreenCapture::SurfaceKind, bool shows_cursor, OnStarted);

    virtual void did_create_remote_source(MediaClient::RemoteLivePictureSource&) override;
    virtual void did_lose_last_track() override;

    Optional<double> frame_rate() const { return m_frame_rate; }

    void stream_opened(double frame_rate);
    void stream_failed_to_open(StartFailure);
    void size_changed(Gfx::IntSize frame_size);
    void muted_changed(bool muted);
    void stream_ended();
    void finish_starting(ErrorOr<void, StartFailure>);

    GC::Weak<HTML::Window> m_window;
    // Tells the display apart from those of other sources, as a track's settings say.
    Utf16String m_device_id;
    ScreenCapture::SurfaceKind m_surface_kind;
    bool m_shows_cursor { false };
    RefPtr<ScreenCaptureStream> m_stream;
    OnStarted m_on_started;
    bool m_is_open { false };
    bool m_is_muted { false };
    Optional<double> m_frame_rate;
    Optional<Gfx::IntSize> m_frame_size;
};

}

// NB: The callback that says how the source started holds the cells it uses in roots.
GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::MediaCapture::DisplayCaptureVideoSource);
