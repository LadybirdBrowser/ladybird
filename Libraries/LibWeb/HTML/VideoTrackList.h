/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/VideoTrackList.h>
#include <LibWeb/HTML/VideoTrack.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#videotracklist
class VideoTrackList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(VideoTrackList, video_track_list)

public:
    // Creates a list of video tracks, which is that of the media element if one is given.
    [[nodiscard]] static GC::Ref<VideoTrackList> create(GC::Ptr<HTMLMediaElement> = {});

    GC::Ref<DOM::EventTarget> event_target() const;

    void add_track(GC::Ref<VideoTrack>);
    bool remove_track(VideoTrack&);
    void remove_all_tracks();

    size_t length() const;
    GC::Ref<VideoTrack> item(size_t index) const;
    i32 selected_index() const;
};

}
