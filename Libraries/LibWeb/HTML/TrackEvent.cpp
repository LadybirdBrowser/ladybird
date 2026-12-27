/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/AudioTrack.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrack.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/track_event.rs.
DOM::Event* web_rust_track_event_create(FlatPtr type, void* track);
}

GC::Ref<DOM::Event> create_track_event(Utf16FlyString const& type, TrackType const& track)
{
    auto* track_cell = track.visit([](auto const& track) -> void* { return track.ptr(); });
    return *web_rust_track_event_create(type.raw_identity(), track_cell);
}

}
