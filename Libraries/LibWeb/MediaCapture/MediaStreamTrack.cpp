/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/MediaStreamTrack.h>

namespace Web::MediaCapture {

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_stream_track.rs.
MediaStreamTrack* web_rust_media_stream_track_create(MediaStreamTrackKind, FlatPtr label, bool muted);
TrackMedia* web_rust_media_stream_track_media(MediaStreamTrack const*);
MediaStreamTrackKind web_rust_media_stream_track_kind(MediaStreamTrack const*);
FlatPtr web_rust_media_stream_track_id(MediaStreamTrack const*);
FlatPtr web_rust_media_stream_track_label(MediaStreamTrack const*);
MediaStreamTrackState web_rust_media_stream_track_ready_state(MediaStreamTrack const*);
bool web_rust_media_stream_track_enabled(MediaStreamTrack const*);
bool web_rust_media_stream_track_muted(MediaStreamTrack const*);
void web_rust_media_stream_track_set_muted(MediaStreamTrack*, bool muted);
void web_rust_media_stream_track_stop(MediaStreamTrack*);
void web_rust_media_stream_track_end(MediaStreamTrack*);
void web_rust_media_stream_track_set_microphone_settings(MediaStreamTrack*, FlatPtr device_id, u32 sample_rate, u32 channel_count);
void web_rust_media_stream_track_set_camera_settings(MediaStreamTrack*, FlatPtr device_id, u32 width, u32 height, u32 frame_rate);
void web_rust_media_stream_track_set_display_capture_settings(MediaStreamTrack*, FlatPtr device_id, ScreenCapture::SurfaceKind, bool has_frame_size, u32 width, u32 height, bool has_frame_rate, double frame_rate, bool shows_cursor);
}

GC::Ref<MediaStreamTrack> MediaStreamTrack::create(MediaStreamTrackKind kind, Utf16String label, bool muted)
{
    return *web_rust_media_stream_track_create(kind, move(label).into_raw(), muted);
}

TrackMedia& MediaStreamTrack::media() const
{
    return *web_rust_media_stream_track_media(this);
}

Utf16String MediaStreamTrack::id() const
{
    return Utf16String::adopt_raw(web_rust_media_stream_track_id(this));
}

Utf16String MediaStreamTrack::label() const
{
    return Utf16String::adopt_raw(web_rust_media_stream_track_label(this));
}

MediaStreamTrackKind MediaStreamTrack::track_kind() const
{
    return web_rust_media_stream_track_kind(this);
}

MediaStreamTrackState MediaStreamTrack::track_ready_state() const
{
    return web_rust_media_stream_track_ready_state(this);
}

bool MediaStreamTrack::enabled() const
{
    return web_rust_media_stream_track_enabled(this);
}

bool MediaStreamTrack::muted() const
{
    return web_rust_media_stream_track_muted(this);
}

void MediaStreamTrack::set_muted(bool muted)
{
    web_rust_media_stream_track_set_muted(this, muted);
}

void MediaStreamTrack::stop()
{
    web_rust_media_stream_track_stop(this);
}

void MediaStreamTrack::end()
{
    web_rust_media_stream_track_end(this);
}

void MediaStreamTrack::set_microphone_settings(Utf16String device_id, u32 sample_rate, u32 channel_count)
{
    web_rust_media_stream_track_set_microphone_settings(this, move(device_id).into_raw(), sample_rate, channel_count);
}

void MediaStreamTrack::set_camera_settings(Utf16String device_id, u32 width, u32 height, u32 frame_rate)
{
    web_rust_media_stream_track_set_camera_settings(this, move(device_id).into_raw(), width, height, frame_rate);
}

void MediaStreamTrack::set_display_capture_settings(Utf16String device_id, ScreenCapture::SurfaceKind surface, Optional<Gfx::IntSize> frame_size, Optional<double> frame_rate, bool shows_cursor)
{
    auto size = frame_size.value_or({});
    web_rust_media_stream_track_set_display_capture_settings(this, move(device_id).into_raw(), surface, frame_size.has_value(), static_cast<u32>(size.width()), static_cast<u32>(size.height()), frame_rate.has_value(), frame_rate.value_or(0), shows_cursor);
}

}
