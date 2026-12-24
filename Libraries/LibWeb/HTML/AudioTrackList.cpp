/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/HTMLMediaElement.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/audio_track_list.rs.
AudioTrackList* web_rust_audio_track_list_create(HTMLMediaElement*);
DOM::EventTarget* web_rust_audio_track_list_event_target(AudioTrackList const*);
size_t web_rust_audio_track_list_length(AudioTrackList const*);
bool web_rust_audio_track_list_has_enabled_track(AudioTrackList const*);
}

GC::Ref<AudioTrackList> AudioTrackList::create(GC::Ptr<HTMLMediaElement> media_element)
{
    return *web_rust_audio_track_list_create(media_element.ptr());
}

GC::Ref<DOM::EventTarget> AudioTrackList::event_target() const
{
    return *web_rust_audio_track_list_event_target(this);
}

size_t AudioTrackList::length() const
{
    return web_rust_audio_track_list_length(this);
}

bool AudioTrackList::has_enabled_track() const
{
    return web_rust_audio_track_list_has_enabled_track(this);
}

}
