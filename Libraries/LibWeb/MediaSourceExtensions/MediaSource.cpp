/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibMedia/MediaSourceExtensions/ISOBMFFByteStreamParser.h>
#include <LibMedia/MediaSourceExtensions/WebMByteStreamParser.h>
#include <LibMediaClient/Client.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaSourceExtensions/EventNames.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/MediaSourceExtensions/SourceBuffer.h>
#include <LibWeb/MediaSourceExtensions/SourceBufferList.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::MediaSourceExtensions {

GC_DEFINE_ALLOCATOR(MediaSource);

static void dispatch_removetrack_event(JS::Object& global_object, DOM::EventTarget& track_list, HTML::TrackType const& track)
{
    track_list.dispatch_event(HTML::create_track_event(HTML::relevant_realm(global_object), HTML::EventNames::removetrack, track));
}

template<typename Track>
static void queue_track_removal_events_at_source_buffer_list(MediaSource& media_source, GC::Ref<DOM::EventTarget> track_list, GC::Ref<Track> track, bool track_was_active)
{
    media_source.queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(media_source), track_list, track), [](auto& media_source, auto& track_list, auto& track) {
        dispatch_removetrack_event(media_source->relevant_global_object(), track_list, track);
    }));
    if (!track_was_active)
        return;
    media_source.queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(media_source), track_list), [](auto& media_source, auto& track_list) {
        track_list->dispatch_event(media_source->create_associated_event(HTML::EventNames::change));
    }));
}

template<typename Track>
static void queue_track_removal_events_at_media_element_list(HTML::HTMLMediaElement& media_element, GC::Ref<DOM::EventTarget> track_list, GC::Ref<Track> track, bool track_was_active)
{
    media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(track_list, track), [](auto& track_list, auto& track, HTML::HTMLMediaElement& media_element) {
        dispatch_removetrack_event(HTML::relevant_global_object(media_element), track_list, track);
    }));
    if (!track_was_active)
        return;
    media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(track_list), [](auto& track_list, HTML::HTMLMediaElement& media_element) {
        track_list->dispatch_event(DOM::Event::create(HTML::EventNames::change, HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(media_element))));
    }));
}

GC::Ref<MediaSource> MediaSource::create(GC::Ref<DOM::EventTarget> relevant_global_object)
{
    return GC::Heap::the().allocate<MediaSource>(relevant_global_object);
}

GC::Ref<MediaSource> MediaSource::create_for_constructor(JS::Object& relevant_global_object)
{
    auto* global_scope = HTML::window_or_worker_global_scope_from_global_object(relevant_global_object);
    VERIFY(global_scope);
    return create(global_scope->this_impl());
}

MediaSource::MediaSource(GC::Ref<DOM::EventTarget> relevant_global_object)
    : DOM::EventTarget()
    , m_source_buffers(GC::Heap::the().allocate<SourceBufferList>(*this))
    , m_active_source_buffers(GC::Heap::the().allocate<SourceBufferList>(*this))
    , m_global_object(relevant_global_object)
{
}

GC::Ptr<Bindings::Wrappable> MediaSource::relevant_global_impl() const
{
    return m_global_object;
}

MediaSource::~MediaSource() = default;

void MediaSource::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_media_element_assigned_to);
    visitor.visit(m_source_buffers);
    visitor.visit(m_active_source_buffers);
    visitor.visit(m_global_object);
}

JS::Object& MediaSource::relevant_global_object() const
{
    return HTML::relevant_global_object(HTML::relevant_window_or_worker_global_scope(*m_global_object));
}

GC::Ref<DOM::Event> MediaSource::create_associated_event(Utf16FlyString const& event_name) const
{
    return DOM::Event::create(event_name,
        HighResolutionTime::current_high_resolution_time(relevant_global_object()));
}

void MediaSource::queue_a_media_source_task(GC::Ref<GC::Function<void()>> task)
{
    // FIXME: The MSE spec does not say what task source to use for its tasks. Should this use the media element's
    //        task source? We may not have access to it if we're in a worker.
    GC::Ptr<DOM::Document> document = nullptr;
    if (media_element_assigned_to() != nullptr)
        document = media_element_assigned_to()->document();

    HTML::queue_a_task(HTML::Task::Source::Unspecified, HTML::current_event_loop(), document, task);
}

bool MediaSource::ready_state_is_closed() const
{
    return m_ready_state == ReadyState::Closed;
}

void MediaSource::set_has_ever_been_attached()
{
    m_has_ever_been_attached = true;
}

void MediaSource::set_ready_state_to_open_and_fire_sourceopen_event()
{
    m_ready_state = ReadyState::Open;

    // NB: [[live seekable range]] outlives an attachment, so a MediaSource attached again hands it to its new media
    //     element's playback manager.
    if (m_live_seekable_range.has_value() && m_media_element_assigned_to)
        m_media_element_assigned_to->playback_manager().set_live_seekable_range(m_live_seekable_range);

    // AD-HOC: Notify all demuxers that we have new data coming in and cannot consider the end of the buffer to be
    //         the end of the stream.
    for (size_t i = 0; i < m_source_buffers->length(); i++) {
        auto& source_buffer = *m_source_buffers->item(i);
        source_buffer.clear_reached_end_of_stream({});
    }

    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        auto event = self.create_associated_event(EventNames::sourceopen);
        self.dispatch_event(event);
    }));
}

void MediaSource::set_assigned_to_media_element(Badge<HTML::HTMLMediaElement>, HTML::HTMLMediaElement& media_element)
{
    m_media_element_assigned_to = media_element;
}

// https://w3c.github.io/media-source/#mediasource-detach
void MediaSource::detach_from_media_element(Badge<HTML::HTMLMediaElement>)
{
    // FIXME: 1. If the MediaSource was constructed in a DedicatedWorkerGlobalScope:
    //               1. Notify the MediaSource using an internal detach message posted to [[port to worker]].
    //               2. Set [[port to worker]] null.
    //               3. Set [[channel with worker]] null.
    //               4. The implicit message handler for this detach notification runs the remainder of these
    //                  steps in the DedicatedWorkerGlobalScope MediaSource.
    //           Otherwise, the MediaSource was constructed in a Window:
    //               Continue the remainder of these steps on the Window MediaSource.
    // FIXME: 2. Set [[port to main]] null.

    // 3. Set the readyState attribute to "closed".
    m_ready_state = ReadyState::Closed;

    // FIXME: 4. If this is a ManagedMediaSource and its streaming attribute is true, then run the following steps:
    //           1. Set streaming attribute to false.
    //           2. Queue a task to fire an event named endstreaming at the ManagedMediaSource.

    // 5. Update duration to NaN.
    m_duration = NAN;

    // AD-HOC: Abort the buffer-append algorithm of every SourceBuffer removed below. The spec steps (copied in below)
    //         don't say to do that, but other engines implement them by running the removeSourceBuffer() steps on every
    //         SourceBuffer — and those steps abort the buffer-append algorithm when the updating attribute is true.
    //         Without this, a buffer-append task queued before detaching would still run afterwards — against a media
    //         element that the media element load algorithm has reset.
    //         https://github.com/w3c/media-source/issues/378
    for (size_t i = 0; i < m_source_buffers->length(); i++)
        m_source_buffers->item(i)->abort_if_updating({});

    // 6. Remove all the SourceBuffer objects from activeSourceBuffers.
    m_active_source_buffers->remove_all_buffers({});

    // 7. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers.
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
        source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
    }));

    // 8. Remove all the SourceBuffer objects from sourceBuffers.
    m_source_buffers->remove_all_buffers({});

    // 9. Queue a task to fire an event named removesourcebuffer at sourceBuffers.
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_source_buffers), [](auto& media_source, auto& source_buffers) {
        source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
    }));

    // 10. Queue a task to fire an event named sourceclose at the MediaSource.
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.create_associated_event(EventNames::sourceclose));
    }));

    // AD-HOC: Sever the media element assignment that was established when this MediaSource was attached.
    m_media_element_assigned_to = nullptr;
}

GC::Ref<SourceBufferList> MediaSource::source_buffers()
{
    return m_source_buffers;
}

GC::Ref<SourceBufferList> MediaSource::active_source_buffers()
{
    return m_active_source_buffers;
}

Utf16String MediaSource::next_track_id()
{
    return Utf16String::number(m_next_track_id++);
}

// https://w3c.github.io/media-source/#active-source-buffer-changes
void MediaSource::selected_video_track_changed(GC::Ptr<SourceBuffer> previously_selected_track_source_buffer, GC::Ptr<SourceBuffer> newly_selected_track_source_buffer)
{
    // If the selected video track changes, then run the following steps:
    // 1. If the SourceBuffer associated with the previously selected video track is not associated with any other
    //    enabled tracks, run the following steps:
    auto previously_selected_track_source_buffer_became_inactive = [&] {
        if (!previously_selected_track_source_buffer || !m_active_source_buffers->contains(*previously_selected_track_source_buffer))
            return false;
        return !previously_selected_track_source_buffer->is_associated_with_an_enabled_or_selected_track();
    }();
    if (previously_selected_track_source_buffer_became_inactive) {
        // 1. Remove the SourceBuffer from activeSourceBuffers.
        m_active_source_buffers->remove(*previously_selected_track_source_buffer);

        // 2. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers
        queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
            source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
        }));
    }

    // 2. If the SourceBuffer associated with the newly selected video track is not already in activeSourceBuffers,
    //    run the following steps:
    if (newly_selected_track_source_buffer && !m_active_source_buffers->contains(*newly_selected_track_source_buffer)) {
        // 1. Add the SourceBuffer to activeSourceBuffers.
        m_active_source_buffers->insert_in_order_of(*newly_selected_track_source_buffer, m_source_buffers);

        // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers
        queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
            source_buffers->dispatch_event(media_source->create_associated_event(EventNames::addsourcebuffer));
        }));
    }
}

// https://w3c.github.io/media-source/#active-source-buffer-changes
void MediaSource::audio_track_enabled_changed(SourceBuffer& source_buffer, bool enabled)
{
    // If an audio track becomes disabled and the SourceBuffer associated with this track is not associated with any
    // other enabled or selected track, then run the following steps:
    if (!enabled && m_active_source_buffers->contains(source_buffer) && !source_buffer.is_associated_with_an_enabled_or_selected_track()) {
        // 1. Remove the SourceBuffer associated with the audio track from activeSourceBuffers
        m_active_source_buffers->remove(source_buffer);

        // 2. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers
        queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
            source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
        }));
    }

    // If an audio track becomes enabled and the SourceBuffer associated with this track is not already in
    // activeSourceBuffers, then run the following steps:
    if (enabled && !m_active_source_buffers->contains(source_buffer)) {
        // 1. Add the SourceBuffer associated with the audio track to activeSourceBuffers
        m_active_source_buffers->insert_in_order_of(source_buffer, m_source_buffers);

        // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers
        queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
            source_buffers->dispatch_event(media_source->create_associated_event(EventNames::addsourcebuffer));
        }));
    }
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceopen
void MediaSource::set_onsourceopen(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::sourceopen, event_handler);
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceopen
GC::Ptr<WebIDL::CallbackType> MediaSource::onsourceopen()
{
    return event_handler_attribute(EventNames::sourceopen);
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceended
void MediaSource::set_onsourceended(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::sourceended, event_handler);
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceended
GC::Ptr<WebIDL::CallbackType> MediaSource::onsourceended()
{
    return event_handler_attribute(EventNames::sourceended);
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceclose
void MediaSource::set_onsourceclose(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::sourceclose, event_handler);
}

// https://w3c.github.io/media-source/#dom-mediasource-onsourceclose
GC::Ptr<WebIDL::CallbackType> MediaSource::onsourceclose()
{
    return event_handler_attribute(EventNames::sourceclose);
}

// https://w3c.github.io/media-source/#addsourcebuffer-method
WebIDL::ExceptionOr<GC::Ref<SourceBuffer>> MediaSource::add_source_buffer(Utf16String const& type)
{
    // 1. If type is an empty string then throw a TypeError exception and abort these steps.
    if (type.is_empty()) {
        return WebIDL::SimpleException {
            WebIDL::SimpleExceptionType::TypeError,
            "SourceBuffer type must not be empty"_utf16
        };
    }

    // 2. If type contains a MIME type that is not supported or contains a MIME type that is not
    //    supported with the types specified for the other SourceBuffer objects in sourceBuffers,
    //    then throw a NotSupportedError exception and abort these steps.
    if (!is_type_supported(type.utf16_view())) {
        return WebIDL::NotSupportedError::create("Unsupported MIME type"_utf16);
    }

    // FIXME: 3. If the user agent can't handle any more SourceBuffer objects or if creating a SourceBuffer
    //           based on type would result in an unsupported SourceBuffer configuration, then throw a
    //           QuotaExceededError exception and abort these steps.

    // 4. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception and abort these steps.
    if (m_ready_state != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 5. Let buffer be a new instance of a ManagedSourceBuffer if this is a ManagedMediaSource, or
    //    a SourceBuffer otherwise, with their respective associated resources.
    auto buffer = SourceBuffer::create(
        *this,
        HTML::AudioTrackList::create(),
        HTML::VideoTrackList::create(),
        HTML::TextTrackList::create());
    buffer->set_content_type(type.utf16_view());

    // FIXME: 6. Set buffer's [[generate timestamps flag]] to the value in the "Generate Timestamps Flag"
    //           column of the Media Source Extensions™ Byte Stream Format Registry entry that is
    //           associated with type.
    // FIXME: 7. If buffer's [[generate timestamps flag]] is true, set buffer's mode to "sequence".
    //           Otherwise, set buffer's mode to "segments".
    // 8. Append buffer to this's sourceBuffers.
    m_source_buffers->append(buffer);

    // 9. Queue a task to fire an event named addsourcebuffer at this's sourceBuffers.
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_source_buffers), [](auto& media_source, auto& source_buffers) {
        source_buffers->dispatch_event(media_source->create_associated_event(EventNames::addsourcebuffer));
    }));

    // 10. Return buffer.
    return buffer;
}

// https://w3c.github.io/media-source/#dom-mediasource-removesourcebuffer
WebIDL::ExceptionOr<void> MediaSource::remove_source_buffer(GC::Ref<SourceBuffer> source_buffer)
{
    // 1. If sourceBuffer specifies an object that is not in sourceBuffers then throw a NotFoundError exception and
    //    abort these steps.
    if (!m_source_buffers->contains(source_buffer))
        return WebIDL::NotFoundError::create("SourceBuffer is not in this MediaSource"_utf16);

    // 2. If the sourceBuffer.updating attribute equals true, then run the following steps:
    // NB: abort_if_updating() runs these steps.
    source_buffer->abort_if_updating({});

    // 3. Run the appropriate steps from the following list:
    //    If the MediaSource was constructed in a Window:
    // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
    //        DedicatedWorkerGlobalScope.
    //        1. Let SourceBuffer audioTracks list equal the AudioTrackList object returned by
    //           sourceBuffer.audioTracks.
    auto source_buffer_audio_tracks = source_buffer->audio_tracks();

    //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
    auto& media_element = *media_element_assigned_to();

    //        3. Let HTMLMediaElement audioTracks list equal the AudioTrackList object returned by the audioTracks
    //           attribute on media element.
    auto media_element_audio_tracks = media_element.audio_tracks();

    //        4. For each audio track in the SourceBuffer audioTracks list, run the following steps:
    while (source_buffer_audio_tracks->length() > 0) {
        GC::Ref audio_track = source_buffer_audio_tracks->item(0);
        auto audio_track_was_enabled = audio_track->enabled();

        // 1. Set the sourceBuffer attribute on audio track to null.
        audio_track->clear_source_buffer({});

        // 2. Remove audio track from the SourceBuffer audioTracks list.
        source_buffer_audio_tracks->remove_track(audio_track);
        // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to audio track, at the SourceBuffer audioTracks
        //       list. If the enabled attribute on audio track was true at the beginning of this removal step, then
        //       this should also trigger AudioTrackList [HTML] logic to queue a task to fire an event named change at
        //       the SourceBuffer audioTracks list.
        queue_track_removal_events_at_source_buffer_list(*this, source_buffer_audio_tracks->event_target(), audio_track, audio_track_was_enabled);

        // 3. Remove audio track from the HTMLMediaElement audioTracks list.
        media_element.remove_audio_track(audio_track);
        // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to audio track, at the HTMLMediaElement
        //       audioTracks list. If the enabled attribute on audio track was true at the beginning of this removal
        //       step, then this should also trigger AudioTrackList [HTML] logic to queue a task to fire an event
        //       named change at the HTMLMediaElement audioTracks list.
        queue_track_removal_events_at_media_element_list(media_element, media_element_audio_tracks->event_target(), audio_track, audio_track_was_enabled);
    }

    // 4. Run the appropriate steps from the following list:
    //    If the MediaSource was constructed in a Window:
    // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
    //        DedicatedWorkerGlobalScope.
    //        1. Let SourceBuffer videoTracks list equal the VideoTrackList object returned by
    //           sourceBuffer.videoTracks.
    auto source_buffer_video_tracks = source_buffer->video_tracks();

    //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
    // NB: The media element from step 3.2 is reused.
    //        3. Let HTMLMediaElement videoTracks list equal the VideoTrackList object returned by the videoTracks
    //           attribute on media element.
    auto media_element_video_tracks = media_element.video_tracks();

    //        4. For each video track in the SourceBuffer videoTracks list, run the following steps:
    while (source_buffer_video_tracks->length() > 0) {
        GC::Ref video_track = source_buffer_video_tracks->item(0);
        auto video_track_was_selected = video_track->selected();

        // 1. Set the sourceBuffer attribute on video track to null.
        video_track->clear_source_buffer({});

        // 2. Remove video track from the SourceBuffer videoTracks list.
        source_buffer_video_tracks->remove_track(video_track);
        // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to video track, at the SourceBuffer videoTracks
        //       list. If the selected attribute on video track was true at the beginning of this removal step, then
        //       this should also trigger VideoTrackList [HTML] logic to queue a task to fire an event named change at
        //       the SourceBuffer videoTracks list.
        queue_track_removal_events_at_source_buffer_list(*this, source_buffer_video_tracks->event_target(), video_track, video_track_was_selected);

        // 3. Remove video track from the HTMLMediaElement videoTracks list.
        media_element.remove_video_track(video_track);
        // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to video track, at the HTMLMediaElement
        //       videoTracks list. If the selected attribute on video track was true at the beginning of this removal
        //       step, then this should also trigger VideoTrackList [HTML] logic to queue a task to fire an event
        //       named change at the HTMLMediaElement videoTracks list.
        queue_track_removal_events_at_media_element_list(media_element, media_element_video_tracks->event_target(), video_track, video_track_was_selected);
    }

    // 5. Run the appropriate steps from the following list:
    //    If the MediaSource was constructed in a Window:
    // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
    //        DedicatedWorkerGlobalScope.
    //        1. Let SourceBuffer textTracks list equal the TextTrackList object returned by sourceBuffer.textTracks.
    auto source_buffer_text_tracks = source_buffer->text_tracks();

    //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
    // NB: The media element from step 3.2 is reused.
    //        3. Let HTMLMediaElement textTracks list equal the TextTrackList object returned by the textTracks
    //           attribute on media element.
    auto media_element_text_tracks = media_element.text_tracks();

    //        4. For each text track in the SourceBuffer textTracks list, run the following steps:
    while (source_buffer_text_tracks->length() > 0) {
        auto text_track = source_buffer_text_tracks->item(0);
        auto text_track_mode = text_track->mode();
        auto text_track_was_showing_or_hidden = text_track_mode == HTML::TextTrackMode::Showing || text_track_mode == HTML::TextTrackMode::Hidden;

        // FIXME: 1. Set the sourceBuffer attribute on text track to null.

        // 2. Remove text track from the SourceBuffer textTracks list.
        source_buffer_text_tracks->remove_track(text_track);
        // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to text track, at the SourceBuffer textTracks
        //       list. If the mode attribute on text track was "showing" or "hidden" at the beginning of this removal
        //       step, then this should also trigger TextTrackList [HTML] logic to queue a task to fire an event named
        //       change at the SourceBuffer textTracks list.
        queue_track_removal_events_at_source_buffer_list(*this, source_buffer_text_tracks->event_target(), text_track, text_track_was_showing_or_hidden);

        // 3. Remove text track from the HTMLMediaElement textTracks list.
        media_element_text_tracks->remove_track(text_track);
        media_element.text_track_cue_or_text_track_removed();
        // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named removetrack
        //       using TrackEvent with the track attribute initialized to text track, at the HTMLMediaElement
        //       textTracks list. If the mode attribute on text track was "showing" or "hidden" at the beginning of
        //       this removal step, then this should also trigger TextTrackList [HTML] logic to queue a task to fire
        //       an event named change at the HTMLMediaElement textTracks list.
        queue_track_removal_events_at_media_element_list(media_element, media_element_text_tracks->event_target(), text_track, text_track_was_showing_or_hidden);
    }

    // 6. If sourceBuffer is in activeSourceBuffers, then remove sourceBuffer from activeSourceBuffers and queue a task
    //    to fire an event named removesourcebuffer at the SourceBufferList returned by activeSourceBuffers.
    if (m_active_source_buffers->contains(source_buffer)) {
        m_active_source_buffers->remove(source_buffer);
        queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_active_source_buffers), [](auto& media_source, auto& source_buffers) {
            source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
        }));
    }

    // 7. Remove sourceBuffer from sourceBuffers and queue a task to fire an event named removesourcebuffer at the
    //    SourceBufferList returned by sourceBuffers.
    m_source_buffers->remove(source_buffer);
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_source_buffers), [](auto& media_source, auto& source_buffers) {
        source_buffers->dispatch_event(media_source->create_associated_event(EventNames::removesourcebuffer));
    }));

    // 8. Destroy all resources for sourceBuffer.
    source_buffer->destroy_resources({});

    return {};
}

// https://w3c.github.io/media-source/#dom-mediasource-endofstream
WebIDL::ExceptionOr<void> MediaSource::end_of_stream(Optional<EndOfStreamError> const& error)
{
    // 1. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception
    //    and abort these steps.
    if (m_ready_state != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 2. If the updating attribute equals true on any SourceBuffer in sourceBuffers, then throw an
    //    InvalidStateError exception and abort these steps.
    for (size_t i = 0; i < m_source_buffers->length(); i++) {
        if (m_source_buffers->item(i)->updating())
            return WebIDL::InvalidStateError::create("A SourceBuffer is still updating"_utf16);
    }

    // 3. Run the end of stream algorithm with the error parameter set to error.
    run_end_of_stream_algorithm(error);

    return {};
}

// https://w3c.github.io/media-source/#end-of-stream-algorithm
void MediaSource::run_end_of_stream_algorithm(Optional<EndOfStreamError> const& error)
{
    // 1. Change the readyState attribute value to "ended".
    m_ready_state = ReadyState::Ended;

    // 2. Queue a task to fire an event named sourceended at the MediaSource.
    queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.create_associated_event(EventNames::sourceended));
    }));

    // AD-HOC: Notify all demuxers that end of stream was reached, so that they can return the requisite error and
    //         allow decoders to flush all their frames.
    for (size_t i = 0; i < m_source_buffers->length(); i++) {
        auto& source_buffer = *m_source_buffers->item(i);
        source_buffer.set_reached_end_of_stream({});
    }

    // 3. If error is not set:
    if (!error.has_value()) {
        // 1. Run the duration change algorithm with new duration set to the largest track buffer ranges
        //    end time across all the track buffers across all SourceBuffer objects in sourceBuffers.
        AK::Duration highest_end_time;
        for (size_t i = 0; i < m_source_buffers->length(); i++)
            highest_end_time = max(highest_end_time, m_source_buffers->item(i)->highest_end_time());
        assign_duration_change(highest_end_time.to_seconds_f64());

        // 2. Notify the media element that it now has all of the media data.
        // FIXME: Signal to the HTMLMediaElement that all data has been provided.
        return;
    }

    // 4. If error is set to "network":
    if (error.value() == EndOfStreamError::Network) {
        // FIXME: If the HTMLMediaElement's readyState attribute equals HAVE_NOTHING:
        //            Run the "If the media data cannot be fetched at all" steps of the resource fetch algorithm.
        //        Otherwise:
        //            Run the "If the connection is interrupted after some media data has been received" steps
        //            of the resource fetch algorithm.
        return;
    }

    // 5. If error is set to "decode":
    if (error.value() == EndOfStreamError::Decode) {
        // FIXME: If the HTMLMediaElement's readyState attribute equals HAVE_NOTHING:
        //            Run the "If the media data can be fetched but is found by inspection to be in an
        //            unsupported format" steps of the resource fetch algorithm.
        //        Otherwise:
        //            Run the "If the media data can be fetched but has fatal network errors" steps of the
        //            resource fetch algorithm.
        return;
    }
}

// https://w3c.github.io/media-source/#dom-mediasource-duration
double MediaSource::duration() const
{
    // 1. If the readyState attribute is "closed" then return NaN and abort these steps.
    if (m_ready_state == ReadyState::Closed)
        return NAN;

    // 2. Return the current value of the attribute.
    return m_duration;
}

// https://w3c.github.io/media-source/#dom-mediasource-duration
// https://w3c.github.io/media-source/#dom-mediasource-setliveseekablerange
WebIDL::ExceptionOr<void> MediaSource::set_live_seekable_range(double start, double end)
{
    // 1. If the readyState attribute is not "open" then throw an InvalidStateError exception and abort these steps.
    if (m_ready_state != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 2. If start is negative or greater than end, then throw a TypeError exception and abort these steps.
    if (start < 0 || start > end)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "start must not be negative or greater than end"_utf16 };

    // 3. Set [[live seekable range]] to be a new normalized TimeRanges object containing a single range whose start
    //    position is start and end position is end.
    m_live_seekable_range = Media::TimeRanges::Range { AK::Duration::from_seconds_f64(start), AK::Duration::from_seconds_f64(end) };
    media_element_assigned_to()->playback_manager().set_live_seekable_range(m_live_seekable_range);
    return {};
}

// https://w3c.github.io/media-source/#dom-mediasource-clearliveseekablerange
WebIDL::ExceptionOr<void> MediaSource::clear_live_seekable_range()
{
    // 1. If the readyState attribute is not "open" then throw an InvalidStateError exception and abort these steps.
    if (m_ready_state != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 2. If [[live seekable range]] contains a range, then set [[live seekable range]] to be a new empty TimeRanges
    //    object.
    m_live_seekable_range.clear();
    media_element_assigned_to()->playback_manager().set_live_seekable_range({});
    return {};
}

// https://w3c.github.io/media-source/#dom-mediasource-duration
WebIDL::ExceptionOr<void> MediaSource::set_duration(double new_duration)
{
    // 1. If the value being set is negative or NaN then throw a TypeError exception and abort these steps.
    if (new_duration < 0 || isnan(new_duration))
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "duration must not be negative or NaN"_utf16 };

    // 2. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception
    //    and abort these steps.
    if (m_ready_state != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 3. If the updating attribute equals true on any SourceBuffer in sourceBuffers, then throw an
    //    InvalidStateError exception and abort these steps.
    for (size_t i = 0; i < m_source_buffers->length(); i++) {
        if (m_source_buffers->item(i)->updating())
            return WebIDL::InvalidStateError::create("A SourceBuffer is still updating"_utf16);
    }

    // 4. Run the duration change algorithm with new duration set to the value being assigned to this attribute.
    TRY(run_duration_change_algorithm(new_duration));

    return {};
}

// https://w3c.github.io/media-source/#duration-change-algorithm
WebIDL::ExceptionOr<void> MediaSource::run_duration_change_algorithm(double new_duration)
{
    // 1. If the current value of duration is equal to new duration, then return.
    if (m_duration == new_duration)
        return {};

    // NB: Calculate the highest presentation timestamp and the highest end time for step 3 in one loop.
    AK::Duration highest_presentation_timestamp;
    AK::Duration highest_end_time;
    for (size_t i = 0; i < m_source_buffers->length(); i++) {
        auto source_buffer = m_source_buffers->item(i);
        highest_presentation_timestamp = max(highest_presentation_timestamp, source_buffer->highest_presentation_timestamp());
        highest_end_time = max(highest_end_time, source_buffer->highest_end_time());
    }

    // 2. If new duration is less than the highest presentation timestamp of any buffered coded frames for all
    //    SourceBuffer objects in sourceBuffers, then throw an InvalidStateError exception and abort these steps.
    // NOTE: Duration reductions that would truncate currently buffered media are disallowed. When truncation is
    //       necessary, use remove() to reduce the buffered range before updating duration.
    if (new_duration < highest_presentation_timestamp.to_seconds_f64())
        return WebIDL::InvalidStateError::create("Duration would truncate buffered coded frames"_utf16);

    // 3. Let highest end time be the largest track buffer ranges end time across all the track buffers across all
    //    SourceBuffer objects in sourceBuffers.
    // 4. If new duration is less than highest end time, then
    // NOTE: This condition can occur because the coded frame removal algorithm preserves coded frames that start
    //       before the start of the removal range.
    //     1. Update new duration to equal highest end time.
    new_duration = max(new_duration, highest_end_time.to_seconds_f64());

    assign_duration_change(new_duration);
    return {};
}

// https://w3c.github.io/media-source/#duration-change-algorithm
void MediaSource::assign_duration_change(double new_duration)
{
    // 5. Update duration to new duration.
    m_duration = new_duration;

    // 6. Use the mirror if necessary algorithm to run the following steps in Window to update the
    //    media element's duration:
    // FIXME: Mirror to the Window when workers are supported.
    //        Update the media element's duration to new duration.
    //        Run the HTMLMediaElement duration change algorithm.
    // NB: The element seeks if its playback position is past the new duration, and that seek reads the seekable ranges,
    //     which the playback manager computes from the duration. So the playback manager gets the new duration first,
    //     but the element compares the position from before the change: The playback manager caps a pending seek's
    //     target at its duration. An infinite duration, a live stream's, is unbounded for the playback manager.
    auto& media_element = *media_element_assigned_to();
    auto playback_position = media_element.current_playback_position();
    media_element.playback_manager().set_duration(isinf(new_duration) ? AK::Duration::max() : AK::Duration::from_seconds_f64(new_duration));
    media_element.set_duration({}, new_duration, playback_position);
}

// https://w3c.github.io/media-source/#dom-mediasource-istypesupported
bool MediaSource::mime_type_is_supported_in_a_byte_stream(MimeSniff::MimeType const& mime_type)
{
    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    if (mime_type.type() != "video" && mime_type.type() != "audio")
        return false;

    using SupportsCodec = bool (*)(StringView, Media::CodecID);
    auto supports_codec = [&]() -> SupportsCodec {
        if (mime_type.subtype() == "webm")
            return Media::MediaSourceExtensions::WebMByteStreamParser::supports_codec;
        if (mime_type.subtype() == "mp4")
            return Media::MediaSourceExtensions::ISOBMFFByteStreamParser::supports_codec;
        return nullptr;
    }();
    // NB: A subtype that no byte stream format handles is the media subtype half of the step above.
    if (!supports_codec)
        return false;

    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    auto codecs_iter = mime_type.parameters().find("codecs"sv);
    if (codecs_iter == mime_type.parameters().end())
        return false;

    auto codec_strings = codecs_iter->value.bytes_as_string_view().split_view(',', SplitBehavior::KeepEmpty);
    if (codec_strings.is_empty())
        return false;

    for (auto codec_string : codec_strings) {
        codec_string = codec_string.trim_whitespace();
        auto codec = Media::parse_codec_parameters_string(codec_string);
        if (!codec.has_value())
            return false;

        // AD-HOC: An underspecified codec string names a family rather than a specific codec, so we cannot confirm
        //         support in this case.
        if (!codec->is_fully_specified())
            return false;

        if (mime_type.type() == "audio" && Media::track_type_from_codec_id(codec->codec_id()) != Media::TrackType::Audio)
            return false;

        if (!supports_codec(codec_string, codec->codec_id()))
            return false;
    }

    // NB: Steps 4 and 5 also ask whether the codecs can be decoded, which the caller answers.
    return true;
}

// https://w3c.github.io/media-source/#dom-mediasource-istypesupported
bool MediaSource::is_type_supported(Utf16View type)
{
    // 1. If type is an empty string, then return false.
    if (type.is_empty())
        return false;

    // 2. If type does not contain a valid MIME type string, then return false.
    auto mime_type = MimeSniff::MimeType::parse(type);
    if (!mime_type.has_value())
        return false;

    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    if (!mime_type_is_supported_in_a_byte_stream(*mime_type))
        return false;

    auto media_client = MediaClient::Client::acquire();
    if (media_client.is_error())
        return false;
    if (!media_client.value()->query_decoder_capabilities(mime_type->parameters().get("codecs"sv)->bytes_as_string_view()).has_value())
        return false;

    // 6. Return true.
    return true;
}

}
