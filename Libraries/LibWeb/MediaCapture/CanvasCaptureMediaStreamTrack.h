/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/Bindings/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>

namespace Web::MediaCapture {

// What one call to captureStream() captures: the bitmap of a canvas, as it changes.
// https://w3c.github.io/mediacapture-fromelement/#html-canvas-element-media-capture-extensions
class CanvasCaptureSource final : public VideoPictureSource {
public:
    static NonnullRefPtr<CanvasCaptureSource> create(HTML::HTMLCanvasElement&, Optional<double> frame_request_rate);
    virtual ~CanvasCaptureSource() override;

    void canvas_content_changed();
    void did_create_backing_storage(Compositor::CompositorConnection&);
    virtual Optional<Gfx::IntSize> picture_size() const override;
    // Captures the canvas as it is, whether it has changed or not.
    void request_frame();

private:
    CanvasCaptureSource(HTML::HTMLCanvasElement&, Optional<double> frame_request_rate);

    virtual void did_create_remote_source(MediaClient::RemoteLivePictureSource&) override;
    virtual void did_lose_last_track() override;
    void schedule_capture();
    void capture();
    double maximum_frame_rate() const;
    bool capture_in_compositor(HTML::HTMLCanvasElement&, bool requested);
    bool capture_bitmap_in_compositor(HTML::HTMLCanvasElement&, bool requested);
    void attach_reader(MediaClient::RemoteLivePictureSource&);
    void set_tracks_muted(HTML::HTMLCanvasElement&, bool muted);

    GC::Weak<HTML::HTMLCanvasElement> m_canvas;
    u64 const m_capture_id;
    RefPtr<Compositor::CompositorConnection> m_compositor;
    // The connection whose capture feeds the current remote source.
    RefPtr<Compositor::CompositorConnection> m_compositor_of_reader;
    // The Compositor forgets a bitmap once nothing holds it here, and may capture this one only when it is due.
    Optional<Gfx::DecodedImageFrame> m_last_bitmap;
    Optional<double> m_frame_request_rate;
    bool m_capture_is_scheduled { false };
    bool m_frame_is_requested { false };
    // Set while the canvas is not origin-clean, which mutes its tracks.
    bool m_tracks_are_muted { false };
};

// https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack
// CanvasCaptureMediaStreamTrack is implemented in Bindings/Rust/src/media_capture/canvas_capture_media_stream_track.rs.
class CanvasCaptureMediaStreamTrack final : public MediaStreamTrack {
    WEB_RUST_INTERFACE(CanvasCaptureMediaStreamTrack, canvas_capture_media_stream_track)

public:
    [[nodiscard]] static GC::Ref<CanvasCaptureMediaStreamTrack> create(HTML::HTMLCanvasElement&, NonnullRefPtr<CanvasCaptureSource>);
};

}

GC_UNTRACED_CAPTURE(Web::MediaCapture::CanvasCaptureSource);
