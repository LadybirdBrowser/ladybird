/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaClient/Track.h>

namespace Web::HTML {

// The track of the playback manager that an AudioTrack or a VideoTrack stands for, and the size of its pictures if it
// is a video track. Bindings/Rust/src/html/media_track.rs defines the same structure.
struct TrackInPlaybackManager {
    u64 identifier;
    u64 video_pixel_width;
    u64 video_pixel_height;
};

// What AudioTrack and VideoTrack share, which Bindings/Rust/src/html/media_track.rs implements.
class MediaTrackBase : public Bindings::RustInterfaceCell {
public:
    HTMLMediaElement& media_element() const;
    TrackInPlaybackManager track_in_playback_manager() const;

    void set_id(Utf16View);
};

}
