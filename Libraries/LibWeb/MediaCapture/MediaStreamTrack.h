/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibGfx/Size.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWebCommon/Bindings/MediaStreamTrack.h>

namespace Web::MediaCapture {

using MediaStreamTrackKind = Bindings::MediaStreamTrackKind;
using MediaStreamTrackState = Bindings::MediaStreamTrackState;

// https://w3c.github.io/mediacapture-main/#mediastreamtrack
// MediaStreamTrack is implemented in Bindings/Rust/src/media_capture/media_stream_track.rs.
class WEB_API MediaStreamTrack : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaStreamTrack, media_stream_track)

public:
    [[nodiscard]] static GC::Ref<MediaStreamTrack> create(MediaStreamTrackKind, Utf16String label = {}, bool muted = false);

    TrackMedia& media() const;

    Utf16String id() const;
    Utf16String label() const;

    MediaStreamTrackKind track_kind() const;
    bool is_audio() const { return track_kind() == MediaStreamTrackKind::Audio; }
    bool is_video() const { return track_kind() == MediaStreamTrackKind::Video; }

    MediaStreamTrackState track_ready_state() const;

    bool enabled() const;

    bool muted() const;
    // For the track's source to say whether it has media to give at the moment.
    void set_muted(bool);
    // https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    // the track's output is disabled, i.e. the track is disabled and/or muted
    bool output_is_disabled() const { return !enabled() || muted(); }

    void stop();
    void end();

    void set_microphone_settings(Utf16String device_id, u32 sample_rate, u32 channel_count);
    void set_camera_settings(Utf16String device_id, u32 width, u32 height, u32 frame_rate);
    // Of a display that the user selected, whose frames are of the size given at the rate given, once there are any.
    void set_display_capture_settings(Utf16String device_id, ScreenCapture::SurfaceKind, Optional<Gfx::IntSize> frame_size, Optional<double> frame_rate, bool shows_cursor);
};

}
