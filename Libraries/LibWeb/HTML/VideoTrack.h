/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/VideoTrack.h>
#include <LibWeb/HTML/MediaTrackBase.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#videotrack
class VideoTrack final : public MediaTrackBase {
    WEB_RUST_INTERFACE(VideoTrack, video_track)

public:
    [[nodiscard]] static GC::Ref<VideoTrack> create(GC::Ref<HTMLMediaElement>, MediaClient::Track const&);

    bool selected() const;
    void set_selected(bool);

    // Unselects the other tracks in the media element's list of video tracks, where this track is selected.
    void unselect_the_other_tracks_in_the_media_element(VideoTrackList& media_element_video_tracks);
};

}
