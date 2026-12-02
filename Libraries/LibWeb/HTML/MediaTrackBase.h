/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Utf16View.h>
#include <LibGC/Ptr.h>
#include <LibMedia/Track.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// What AudioTrack and VideoTrack share, which Bindings/Rust/src/html/media_track.rs implements.
class MediaTrackBase : public Bindings::RustInterfaceCell {
public:
    HTMLMediaElement& media_element() const;
    Media::Track const& track_in_playback_manager() const;

    void set_id(Utf16View);
    void set_kind(Media::Track::Kind);

    GC::Ptr<MediaSourceExtensions::SourceBuffer> source_buffer_in_attached_media_source() const;
    void set_source_buffer(Badge<MediaSourceExtensions::SourceBuffer>, MediaSourceExtensions::SourceBuffer&);
    void clear_source_buffer(Badge<MediaSourceExtensions::MediaSource>);
};

}
