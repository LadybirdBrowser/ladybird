/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaCapture/DisplayCaptureVideoSource.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>

namespace Web::MediaCapture {

extern "C" {
// Defined in Bindings/Rust/src/media_capture/display_capture_source.rs.
void web_rust_display_capture_source_set_video_source(DisplayCaptureSource const*, DisplayCaptureVideoSource*);
void web_rust_display_capture_source_drop(DisplayCaptureSource const*);
bool web_rust_display_capture_source_frame_size(DisplayCaptureSource const*, u32* width, u32* height);
void web_rust_display_capture_source_attach_reader(DisplayCaptureSource const*, LadybirdIPCTransportHandle reader);
void web_rust_display_capture_source_close(DisplayCaptureSource const*);

// Called by Bindings/Rust/src/media_capture/display_capture_source.rs.
void web_display_capture_source_add_to_track(DisplayCaptureSource const*, TrackMedia*);
void web_display_capture_source_for_each_track(DisplayCaptureVideoSource const*, void* context, void (*steps)(void*, MediaStreamTrack*));
void web_display_capture_source_set_tracks_muted(DisplayCaptureVideoSource*, bool muted);
void web_display_capture_source_end_tracks(DisplayCaptureVideoSource*);

// Called by Libraries/LibScreenCapture/Rust/src/connection.rs.
bool screen_capture_client_connect_to_server(LadybirdIPCTransportHandle client);
}

DisplayCaptureVideoSource::DisplayCaptureVideoSource(DisplayCaptureSource const* source)
    : m_source(source)
{
    web_rust_display_capture_source_set_video_source(m_source, this);
}

DisplayCaptureVideoSource::~DisplayCaptureVideoSource()
{
    web_rust_display_capture_source_drop(m_source);
}

Optional<Gfx::IntSize> DisplayCaptureVideoSource::picture_size() const
{
    // NB: The client takes no size beyond the limits of a video frame, which fit an int.
    u32 width = 0;
    u32 height = 0;
    if (!web_rust_display_capture_source_frame_size(m_source, &width, &height))
        return {};
    return Gfx::IntSize { static_cast<int>(width), static_cast<int>(height) };
}

void DisplayCaptureVideoSource::did_create_remote_source(MediaClient::RemoteLivePictureSource& source)
{
    auto reader = source.create_feed();
    if (reader.is_error()) {
        dbgln("DisplayCaptureVideoSource: Unable to connect the display to the media server: {}", reader.error());
        return;
    }
    auto result = reader.value().handle().hand_over_to_rust([this](LadybirdIPCTransportHandle handle) {
        web_rust_display_capture_source_attach_reader(m_source, handle);
    });
    if (result.is_error())
        dbgln("DisplayCaptureVideoSource: Unable to connect the display to the media server: {}", result.error());
}

void DisplayCaptureVideoSource::did_lose_last_track()
{
    web_rust_display_capture_source_close(m_source);
}

void web_display_capture_source_add_to_track(DisplayCaptureSource const* source, TrackMedia* track_media)
{
    track_media->set_video_picture_source(adopt_ref(*new DisplayCaptureVideoSource(source)));
}

void web_display_capture_source_for_each_track(DisplayCaptureVideoSource const* source, void* context, void (*steps)(void*, MediaStreamTrack*))
{
    for (auto const& track : source->tracks()) {
        if (track)
            steps(context, track.ptr().ptr());
    }
}

// NB: A track that its page stops as it hears of the change can be the last owner of the source.
void web_display_capture_source_set_tracks_muted(DisplayCaptureVideoSource* source, bool muted)
{
    NonnullRefPtr { *source }->set_tracks_muted(muted);
}

void web_display_capture_source_end_tracks(DisplayCaptureVideoSource* source)
{
    NonnullRefPtr { *source }->end_tracks_for_lost_source();
}

using ServerConnector = Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)>;

// A connection serves the thread that made it.
static thread_local NeverDestroyed<ServerConnector> s_server_connector;

void set_screen_capture_server_connector(ServerConnector connector)
{
    *s_server_connector = move(connector);
}

// False if this thread has no connector.
bool screen_capture_client_connect_to_server(LadybirdIPCTransportHandle client)
{
    IPC::ChannelEnd<ScreenCaptureServerEndpoint> client_end { IPC::transport_handle_from_ffi(client) };
    if (!*s_server_connector)
        return false;
    (*s_server_connector)(move(client_end));
    return true;
}

}
