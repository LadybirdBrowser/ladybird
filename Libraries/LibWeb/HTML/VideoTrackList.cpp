/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/VideoTrackList.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/video_track_list.rs.
VideoTrackList* web_rust_video_track_list_create(HTMLMediaElement*);
DOM::EventTarget* web_rust_video_track_list_event_target(VideoTrackList const*);
size_t web_rust_video_track_list_length(VideoTrackList const*);
i32 web_rust_video_track_list_selected_index(VideoTrackList const*);
}

GC::Ref<VideoTrackList> VideoTrackList::create(GC::Ptr<HTMLMediaElement> media_element)
{
    return *web_rust_video_track_list_create(media_element.ptr());
}

GC::Ref<DOM::EventTarget> VideoTrackList::event_target() const
{
    return *web_rust_video_track_list_event_target(this);
}

size_t VideoTrackList::length() const
{
    return web_rust_video_track_list_length(this);
}

i32 VideoTrackList::selected_index() const
{
    return web_rust_video_track_list_selected_index(this);
}

}
