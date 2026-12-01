/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibGC/Heap.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/VideoTrack.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/MediaSourceExtensions/SourceBuffer.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(VideoTrack);

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, HighResolutionTime::current_high_resolution_time(relevant_global_object(element)));
}

VideoTrack::VideoTrack(GC::Ref<HTMLMediaElement> media_element, Media::Track const& track)
    : MediaTrackBase(media_element, track)
{
}

GC::Ref<VideoTrack> VideoTrack::create(GC::Ref<HTMLMediaElement> media_element, Media::Track const& track)
{
    return GC::Heap::the().allocate<VideoTrack>(media_element, track);
}

VideoTrack::~VideoTrack() = default;

void VideoTrack::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_video_track_lists);
}

void VideoTrack::add_video_track_list(Badge<VideoTrackList>, VideoTrackList& video_track_list)
{
    m_video_track_lists.append(video_track_list);
}

void VideoTrack::remove_video_track_list(Badge<VideoTrackList>, VideoTrackList& video_track_list)
{
    m_video_track_lists.remove_first_matching([&](auto const& list) { return list.ptr() == &video_track_list; });
}

// https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-selected
void VideoTrack::set_selected(bool selected)
{
    // On setting, it must select the track if the new value is true, and unselect it otherwise.
    if (m_selected == selected)
        return;

    // If the track is in a VideoTrackList, then all the other VideoTrack objects in that list must be unselected. (If the track is
    // no longer in a VideoTrackList object, then the track being selected or unselected has no effect beyond changing the value of
    // the attribute on the VideoTrack object.)
    auto previously_unselected_track_is_selected = !m_selected && selected;
    auto selected_track_was_unselected_without_another_selection = m_selected && !selected;

    GC::Ptr<VideoTrack> previously_selected_track = m_selected ? this : nullptr;
    for (auto video_track_list : m_video_track_lists) {
        for (auto video_track : video_track_list->video_tracks()) {
            if (video_track.ptr() == this)
                continue;
            if (video_track->m_selected)
                previously_selected_track = video_track;
            video_track->m_selected = false;
        }

        // Whenever a track in a VideoTrackList that was previously not selected is selected, and whenever the selected track in a
        // VideoTrackList is unselected without a new track being selected in its stead, the user agent must queue a media element
        // task given the media element to fire an event named change at the VideoTrackList object. This task must be queued before
        // the task that fires the resize event, if any.
        if (previously_unselected_track_is_selected || selected_track_was_unselected_without_another_selection) {
            media_element().queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(*this, video_track_list), [](auto& self, auto& video_track_list, HTMLMediaElement&) {
                video_track_list->dispatch_event(create_event_for_element(self.media_element(), HTML::EventNames::change));
            }));
        }
    }

    m_selected = selected;

    // AD-HOC: Only the media element's list counts here, since a SourceBuffer's lists must not drive playback.
    if (!m_video_track_lists.contains_slow(media_element().video_tracks()))
        return;

    // AD-HOC: Inform the element node that we have (un)selected a video track for layout.
    media_element().set_selected_video_track({}, m_selected ? this : nullptr);

    if (auto source_buffer = source_buffer_in_attached_media_source()) {
        GC::Ptr<MediaSourceExtensions::SourceBuffer> previously_selected_track_source_buffer;
        if (previously_selected_track) {
            previously_selected_track_source_buffer = previously_selected_track->source_buffer_in_attached_media_source();
            VERIFY(previously_selected_track_source_buffer);
        }
        GC::Ptr<MediaSourceExtensions::SourceBuffer> newly_selected_track_source_buffer;
        if (m_selected)
            newly_selected_track_source_buffer = source_buffer;
        media_element().attached_media_source()->selected_video_track_changed({}, previously_selected_track_source_buffer, newly_selected_track_source_buffer);
    }
}

void VideoTrack::unselect_the_other_tracks_in_the_media_element(Badge<HTMLMediaElement>)
{
    VERIFY(m_selected);
    GC::Ptr<VideoTrack> previously_selected_track;
    for (auto video_track : media_element().video_tracks()->video_tracks()) {
        if (video_track.ptr() == this || !video_track->m_selected)
            continue;
        previously_selected_track = video_track;
        video_track->m_selected = false;
    }

    if (!previously_selected_track)
        return;

    // The other track's SourceBuffer list has no selected track in its stead, so that list's selection changed.
    for (auto video_track_list : previously_selected_track->m_video_track_lists) {
        if (m_video_track_lists.contains_slow(video_track_list))
            continue;
        media_element().queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(*this, video_track_list), [](auto& self, auto& video_track_list, HTMLMediaElement&) {
            video_track_list->dispatch_event(create_event_for_element(self.media_element(), HTML::EventNames::change));
        }));
    }

    // The other track's SourceBuffer may have been active only because of that track. Making this track's own
    // SourceBuffer active is left to the algorithm that selected it.
    if (auto previously_selected_track_source_buffer = previously_selected_track->source_buffer_in_attached_media_source())
        media_element().attached_media_source()->selected_video_track_changed({}, previously_selected_track_source_buffer, nullptr);
}

}
