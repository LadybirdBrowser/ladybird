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

// What AudioTrack and VideoTrack share, which Bindings/Rust/src/html/media_track.rs implements.
class MediaTrackBase : public Bindings::RustInterfaceCell {
public:
    HTMLMediaElement& media_element() const;
    MediaClient::Track track_in_playback_manager() const;

    void set_id(Utf16View);
};

}
