/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>

namespace Web::MediaSourceExtensions {

// The kinds of track lists, as Bindings/Rust/src/media_source_extensions/media_source.rs numbers them.
enum class TrackListKind : u8 {
    Audio,
    Video,
    Text,
};

extern "C" {
// Declared in Bindings/Rust/src/media_source_extensions/media_source.rs.
void web_media_source_queue_a_media_source_task(HTML::HTMLMediaElement*, GC::Cell*, void (*steps)(void*));
void web_media_source_queue_media_element_track_event(HTML::HTMLMediaElement&, TrackListKind, bool added, void* track);
}

void web_media_source_queue_a_media_source_task(HTML::HTMLMediaElement* media_element, GC::Cell* cell, void (*steps)(void*))
{
    GC::Ptr<DOM::Document> document = nullptr;
    if (media_element)
        document = media_element->document();

    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    HTML::queue_a_task(HTML::Task::Source::Unspecified, HTML::current_event_loop(), document, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

template<TrackListKind kind, typename Track>
static void queue_media_element_track_event(HTML::HTMLMediaElement& media_element, bool added, Track& track)
{
    HTML::queue_a_media_element_task(media_element, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { track }, added), [](auto& track, auto& added, HTML::HTMLMediaElement& media_element) {
        auto const& type = added ? HTML::EventNames::addtrack : HTML::EventNames::removetrack;
        auto event = HTML::create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(media_element)), type, track);
        if constexpr (kind == TrackListKind::Audio)
            HTML::media_audio_tracks(media_element)->event_target()->dispatch_event(event);
        else if constexpr (kind == TrackListKind::Video)
            HTML::media_video_tracks(media_element)->event_target()->dispatch_event(event);
        else
            HTML::media_text_tracks(media_element)->event_target()->dispatch_event(event);
    }));
}

void web_media_source_queue_media_element_track_event(HTML::HTMLMediaElement& media_element, TrackListKind kind, bool added, void* track)
{
    switch (kind) {
    case TrackListKind::Audio:
        queue_media_element_track_event<TrackListKind::Audio>(media_element, added, *static_cast<HTML::AudioTrack*>(track));
        return;
    case TrackListKind::Video:
        queue_media_element_track_event<TrackListKind::Video>(media_element, added, *static_cast<HTML::VideoTrack*>(track));
        return;
    case TrackListKind::Text:
        queue_media_element_track_event<TrackListKind::Text>(media_element, added, *static_cast<HTML::TextTrack*>(track));
        return;
    }
}

}
