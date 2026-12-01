/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibMedia/MediaSourceExtensions/SourceBufferProcessor.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaClient/RemoteSourceBuffer.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaSourceExtensions/EventNames.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/MediaSourceExtensions/SourceBuffer.h>
#include <LibWeb/MediaSourceExtensions/SourceBufferList.h>
#include <LibWeb/WebIDL/Buffers.h>
#include <LibWeb/WebIDL/QuotaExceededError.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::MediaSourceExtensions {

static void dispatch_addtrack_event(JS::Object& global_object, DOM::EventTarget& track_list, HTML::TrackType const& track)
{
    auto event = HTML::create_track_event(HTML::relevant_realm(global_object), HTML::EventNames::addtrack, track);
    track_list.dispatch_event(event);
}

GC_DEFINE_ALLOCATOR(SourceBuffer);

static Bindings::AppendMode to_bindings_append_mode(Media::MediaSourceExtensions::AppendMode mode)
{
    using enum Media::MediaSourceExtensions::AppendMode;
    switch (mode) {
    case Segments:
        return Bindings::AppendMode::Segments;
    case Sequence:
        return Bindings::AppendMode::Sequence;
    }
    VERIFY_NOT_REACHED();
}

static Media::MediaSourceExtensions::AppendMode append_mode_from_bindings(Bindings::AppendMode mode)
{
    using enum Bindings::AppendMode;
    switch (mode) {
    case Segments:
        return Media::MediaSourceExtensions::AppendMode::Segments;
    case Sequence:
        return Media::MediaSourceExtensions::AppendMode::Sequence;
    }
    VERIFY_NOT_REACHED();
}

GC::Ref<SourceBuffer> SourceBuffer::create(MediaSource& media_source, GC::Ref<HTML::AudioTrackList> audio_tracks, GC::Ref<HTML::VideoTrackList> video_tracks, GC::Ref<HTML::TextTrackList> text_tracks)
{
    return GC::Heap::the().allocate<SourceBuffer>(media_source, audio_tracks, video_tracks, text_tracks);
}

SourceBuffer::SourceBuffer(MediaSource& media_source, GC::Ref<HTML::AudioTrackList> audio_tracks, GC::Ref<HTML::VideoTrackList> video_tracks, GC::Ref<HTML::TextTrackList> text_tracks)
    : DOM::EventTarget()
    , m_media_source(media_source)
    , m_remote_source_buffer(MediaClient::RemoteSourceBuffer::create(media_source.media_element_assigned_to()->playback_manager()))
    , m_audio_tracks(audio_tracks)
    , m_video_tracks(video_tracks)
    , m_text_tracks(text_tracks)
{
    m_remote_source_buffer->on_duration_received = [self = GC::Weak(*this)](double new_duration) {
        if (!self)
            return;
        // https://w3c.github.io/media-source/#sourcebuffer-init-segment-received
        // 1. Update the duration attribute if it currently equals NaN:
        if (isnan(self->m_media_source->duration()))
            self->m_media_source->assign_duration_change(new_duration);
    };

    m_remote_source_buffer->on_first_initialization_segment_received = [self = GC::Weak(*this)](Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Vector<Media::Track> text_tracks) {
        if (!self)
            return;
        self->on_first_initialization_segment_processed(audio_tracks, video_tracks, text_tracks);
    };

    // NB: An append that abort_buffer_append_algorithm() abandoned after the media server ran it still reports back;
    //     its outcome is ignored, since abort() and the append error algorithm fire their own events.
    m_remote_source_buffer->on_append_failed = [self = GC::Weak(*this)](u64 append_generation) {
        if (!self || append_generation != self->m_append_generation)
            return;
        self->run_append_error_algorithm();
    };

    m_remote_source_buffer->on_coded_frames_processed = [self = GC::Weak(*this)](AK::Duration group_end_timestamp) {
        if (!self)
            return;
        self->update_ready_state_and_duration_after_coded_frame_processing(group_end_timestamp);
    };

    m_remote_source_buffer->on_append_completed = [self = GC::Weak(*this)](u64 append_generation) {
        if (!self || append_generation != self->m_append_generation)
            return;
        self->finish_buffer_append();
    };

    m_remote_source_buffer->on_removal_completed = [self = GC::Weak(*this)] {
        if (!self)
            return;
        self->finish_range_removal();
    };
}

GC::Ptr<Bindings::Wrappable> SourceBuffer::relevant_global_impl() const
{
    return static_cast<Bindings::Wrappable&>(*m_media_source).relevant_global_impl();
}

SourceBuffer::~SourceBuffer() = default;

static HTML::TextTrackKind media_track_kind_to_text_track_kind(Media::Track::Kind kind)
{
    switch (kind) {
    case Media::Track::Kind::Captions:
        return HTML::TextTrackKind::Captions;
    case Media::Track::Kind::Descriptions:
        return HTML::TextTrackKind::Descriptions;
    case Media::Track::Kind::Metadata:
        return HTML::TextTrackKind::Metadata;
    case Media::Track::Kind::Subtitles:
        return HTML::TextTrackKind::Subtitles;
    default:
        return HTML::TextTrackKind::Metadata;
    }
}

void SourceBuffer::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_media_source);
    visitor.visit(m_audio_tracks);
    visitor.visit(m_video_tracks);
    visitor.visit(m_text_tracks);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdatestart
void SourceBuffer::set_onupdatestart(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::updatestart, event_handler);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdatestart
GC::Ptr<WebIDL::CallbackType> SourceBuffer::onupdatestart()
{
    return event_handler_attribute(EventNames::updatestart);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdate
void SourceBuffer::set_onupdate(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::update, event_handler);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdate
GC::Ptr<WebIDL::CallbackType> SourceBuffer::onupdate()
{
    return event_handler_attribute(EventNames::update);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdateend
void SourceBuffer::set_onupdateend(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::updateend, event_handler);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onupdateend
GC::Ptr<WebIDL::CallbackType> SourceBuffer::onupdateend()
{
    return event_handler_attribute(EventNames::updateend);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onerror
void SourceBuffer::set_onerror(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::error, event_handler);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onerror
GC::Ptr<WebIDL::CallbackType> SourceBuffer::onerror()
{
    return event_handler_attribute(EventNames::error);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onabort
void SourceBuffer::set_onabort(GC::Ptr<WebIDL::CallbackType> event_handler)
{
    set_event_handler_attribute(EventNames::abort, event_handler);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-onabort
GC::Ptr<WebIDL::CallbackType> SourceBuffer::onabort()
{
    return event_handler_attribute(EventNames::abort);
}

void SourceBuffer::set_content_type(Utf16View type)
{
    auto mime_type = MimeSniff::MimeType::parse(type);
    VERIFY(mime_type.has_value());
    m_remote_source_buffer->set_content_type_subtype(mime_type->subtype());
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-mode
Bindings::AppendMode SourceBuffer::mode() const
{
    return to_bindings_append_mode(published_state().mode);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
double SourceBuffer::timestamp_offset() const
{
    // NB: The media server keeps the offset in nanoseconds, so reading it back would round the value that was
    //     assigned. Scripts compare the two to decide whether to assign it again, so hand back the assigned value
    //     until coded frame processing moves the offset elsewhere.
    auto published_timestamp_offset = published_state().timestamp_offset;
    if (published_timestamp_offset == AK::Duration::from_seconds_f64(m_timestamp_offset_assigned_by_script))
        return m_timestamp_offset_assigned_by_script;
    return published_timestamp_offset.to_seconds_f64();
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
WebIDL::ExceptionOr<void> SourceBuffer::set_timestamp_offset(double timestamp_offset)
{
    // 1. Let new timestamp offset equal the new value being assigned to this attribute.

    // 2. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw
    //    an InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 3. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 4. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
    if (m_media_source->ready_state() == Bindings::ReadyState::Ended) {
        // 1. Set the readyState attribute of the parent media source to "open"
        // 2. Queue a task to fire an event named sourceopen at the parent media source.
        m_media_source->set_ready_state_to_open_and_fire_sourceopen_event();
    }

    // 5. If the [[append state]] equals PARSING_MEDIA_SEGMENT, then throw an InvalidStateError exception and abort
    //    these steps.
    if (published_state().append_state == Media::MediaSourceExtensions::AppendState::ParsingMediaSegment)
        return WebIDL::InvalidStateError::create("Cannot set timestampOffset while parsing a media segment"_utf16);

    // 6. If the mode attribute equals "sequence", then set the [[group start timestamp]] to new timestamp offset.
    // 7. Update the attribute to new timestamp offset.
    m_timestamp_offset_assigned_by_script = timestamp_offset;
    m_remote_source_buffer->set_timestamp_offset(AK::Duration::from_seconds_f64(timestamp_offset));

    return {};
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart
WebIDL::ExceptionOr<void> SourceBuffer::set_append_window_start(double append_window_start)
{
    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw an
    //    InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 3. If the new value is less than 0 or greater than or equal to appendWindowEnd then throw a TypeError exception
    //    and abort these steps.
    if (append_window_start < 0 || append_window_start >= m_append_window_end)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "appendWindowStart must be at least 0 and less than appendWindowEnd"_utf16 };

    // 4. Update the attribute to the new value.
    m_append_window_start = append_window_start;
    send_append_window();
    return {};
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend
WebIDL::ExceptionOr<void> SourceBuffer::set_append_window_end(double append_window_end)
{
    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw an
    //    InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 3. If the new value equals NaN, then throw a TypeError and abort these steps.
    if (isnan(append_window_end))
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "appendWindowEnd must not be NaN"_utf16 };

    // 4. If the new value is less than or equal to appendWindowStart then throw a TypeError exception and abort these
    //    steps.
    if (append_window_end <= m_append_window_start)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "appendWindowEnd must be greater than appendWindowStart"_utf16 };

    // 5. Update the attribute to the new value.
    m_append_window_end = append_window_end;
    send_append_window();
    return {};
}

void SourceBuffer::send_append_window()
{
    auto end = AK::Duration::max();
    if (!isinf(m_append_window_end))
        end = AK::Duration::from_seconds_f64(m_append_window_end);
    m_remote_source_buffer->set_append_window(AK::Duration::from_seconds_f64(m_append_window_start), end);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-updating
bool SourceBuffer::updating() const
{
    return m_updating;
}

Media::MediaSourceExtensions::PublishedState const& SourceBuffer::published_state() const
{
    if (!m_remote_source_buffer)
        return m_published_state_after_destruction;
    return m_remote_source_buffer->published_state();
}

void SourceBuffer::set_updating(bool updating)
{
    m_updating = updating;

    // NB: The operation's events may still begin playback, so they keep this, its MediaSource and the media element
    //     alive.
    HTML::relevant_window_or_worker_global_scope(m_media_source->relevant_global_object()).set_has_pending_activity(*this, updating);
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-buffered
WebIDL::ExceptionOr<GC::Ref<HTML::TimeRanges>> SourceBuffer::buffered()
{
    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source then throw an
    //    InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // NB: The remaining steps are implemented by DemuxerScanState::buffered_ranges(), which the media server also uses
    //     to limit playback. The track buffer ranges are published after each command, so this read never observes a
    //     partial append, and the end of the stream is tracked here, so readyState changes take effect at once.
    auto ranges = m_remote_source_buffer->scan_state().buffered_ranges();
    Vector<HTML::TimeRanges::Range> time_ranges;
    time_ranges.ensure_capacity(ranges.size());
    for (auto const& range : ranges)
        time_ranges.unchecked_append({ range.start.to_seconds_f64(), range.end.to_seconds_f64() });

    return HTML::TimeRanges::create(time_ranges);
}

AK::Duration SourceBuffer::highest_presentation_timestamp() const
{
    return published_state().highest_presentation_timestamp;
}

AK::Duration SourceBuffer::highest_end_time() const
{
    return published_state().highest_end_time;
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-mode
WebIDL::ExceptionOr<void> SourceBuffer::set_mode(Bindings::AppendMode bindings_mode)
{
    auto mode = append_mode_from_bindings(bindings_mode);

    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source
    //    then throw an InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 3. If the [[generate timestamps flag]] equals true and the new value equals "segments",
    //    then throw a TypeError exception and abort these steps.
    if (published_state().generate_timestamps_flag && mode == Media::MediaSourceExtensions::AppendMode::Segments)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Cannot set mode to 'segments' when generate timestamps flag is true"_utf16 };

    // 4. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
    if (m_media_source->ready_state() == ReadyState::Ended) {
        // 1. Set the readyState attribute of the parent media source to "open"
        // 2. Queue a task to fire an event named sourceopen at the parent media source.
        m_media_source->set_ready_state_to_open_and_fire_sourceopen_event();
    }

    // 5. If the [[append state]] equals PARSING_MEDIA_SEGMENT, then throw an InvalidStateError exception
    //    and abort these steps.
    if (published_state().append_state == Media::MediaSourceExtensions::AppendState::ParsingMediaSegment)
        return WebIDL::InvalidStateError::create("Cannot change mode while parsing a media segment"_utf16);

    // 6. If the new value equals "sequence", then set the [[group start timestamp]] to the [[group end timestamp]].
    // 7. Update the attribute to the new value.
    m_remote_source_buffer->set_mode(mode);

    return {};
}

// https://w3c.github.io/media-source/#sourcebuffer-prepare-append
WebIDL::ExceptionOr<void> SourceBuffer::prepare_append(size_t new_data_size)
{
    // 1. If the SourceBuffer has been removed from the sourceBuffers attribute of the parent media source then throw an
    //    InvalidStateError exception and abort these steps.
    // NB: This covers appending to a SourceBuffer whose parent media source has been detached from its media element —
    //     since detaching removes all SourceBuffer objects from the sourceBuffers attribute.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // FIXME: Support MediaSourceExtensions in workers.
    if (!m_media_source->media_element_assigned_to())
        return WebIDL::InvalidStateError::create("Unsupported in workers"_utf16);

    // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is already updating"_utf16);

    // 3. Let recent element error be determined as follows:
    auto recent_element_error = [&] {
        // If the MediaSource was constructed in a Window
        if (m_media_source->media_element_assigned_to()) {
            // Let recent element error be true if the HTMLMediaElement's error attribute is not null.
            // If that attribute is null, then let recent element error be false.
            return m_media_source->media_element_assigned_to()->error() != nullptr;
        }
        // Otherwise
        // FIXME: Let recent element error be the value resulting from the steps for the Window case,
        //        but run on the Window HTMLMediaElement on any change to its error attribute and
        //        communicated by using [[port to worker]] implicit messages.
        //        If such a message has not yet been received, then let recent element error be false.
        VERIFY_NOT_REACHED();
    }();

    // 4. If recent element error is true, then throw an InvalidStateError exception and abort these steps.
    if (recent_element_error)
        return WebIDL::InvalidStateError::create("Element has a recent error"_utf16);

    // 5. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
    if (m_media_source->ready_state() == ReadyState::Ended) {
        // 1. Set the readyState attribute of the parent media source to "open"
        // 2. Queue a task to fire an event named sourceopen at the parent media source.
        m_media_source->set_ready_state_to_open_and_fire_sourceopen_event();
    }

    // 6. Run the coded frame eviction algorithm.
    // AD-HOC: Decide whether to run the eviction synchronously. The estimate here errs on the side of synchronous
    //         eviction, so that the [[buffer full flag]], which we opt to set proactively during an eviction that
    //         cannot free enough space, will be updated before we decide whether to throw the QuotaExceededError.
    //         An eviction that is estimated to make room will clear the flag, so it can run asynchronously even
    //         while the flag is set.
    auto const& state = published_state();
    auto must_wait_for_eviction = [&] {
        // NB: Before the first initialization segment, there are no track buffers to fill or evict from.
        if (state.capacity_bytes == 0)
            return false;
        return state.buffered_bytes - m_remote_source_buffer->evictable_bytes_lower_bound() + new_data_size > state.capacity_bytes;
    }();
    if (must_wait_for_eviction) {
        dbgln("SourceBuffer: Waiting for coded frame eviction (buffer full: {}, buffered: {}, evictable: {}, new: {}, capacity: {})",
            state.buffer_full, state.buffered_bytes, m_remote_source_buffer->evictable_bytes_lower_bound(), new_data_size, state.capacity_bytes);
        m_remote_source_buffer->run_coded_frame_eviction_synchronously(new_data_size);
    } else {
        m_remote_source_buffer->run_coded_frame_eviction_known_to_make_room(new_data_size);
    }

    // 7. If the [[buffer full flag]] equals true, then throw a QuotaExceededError exception and abort these steps.
    if (published_state().buffer_full)
        return WebIDL::QuotaExceededError::create("Buffer is full"_utf16);

    return {};
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-appendbuffer
WebIDL::ExceptionOr<void> SourceBuffer::append_buffer(WebIDL::BufferSourceVariant const& data)
{
    WebIDL::BufferSource buffer_source { data };

    // 1. Run the prepare append algorithm.
    TRY(prepare_append(buffer_source.byte_length()));

    // 2. Add data to the end of the [[input buffer]].
    // NB: The bytes are copied here because the array buffer may be detached before the buffer
    //     append algorithm runs; the copy reaches the [[input buffer]] as part of that algorithm.
    ByteBuffer appended_data;
    if (auto array_buffer = buffer_source.viewed_array_buffer(); array_buffer && !array_buffer->is_detached()) {
        array_buffer->with_readonly_bytes(buffer_source.byte_offset(), buffer_source.byte_length(), [&](ReadonlyBytes bytes) {
            appended_data = MUST(ByteBuffer::copy(bytes));
        });
    }

    // 3. Set the updating attribute to true.
    set_updating(true);

    // 4. Queue a task to fire an event named updatestart at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updatestart));
    }));

    // 5. Asynchronously run the buffer append algorithm.
    // NB: The queued task captures the current append generation, so a bump by abort_buffer_append_algorithm()
    //     before the task runs makes the task do nothing; see run_buffer_append_algorithm().
    m_remote_source_buffer->enqueue_append(move(appended_data));
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this, m_append_generation), [](auto& self, auto& append_generation) {
        self.run_buffer_append_algorithm(append_generation);
    }));

    return {};
}

// https://w3c.github.io/media-source/#sourcebuffer-buffer-append
void SourceBuffer::abort_buffer_append_algorithm()
{
    // NB: The abandoned append fires neither update nor updateend: one still held here never reaches the media
    //     server, and the outcome of one it already ran is ignored, since abort() and the append error algorithm fire
    //     their own events instead.
    ++m_append_generation;
    m_remote_source_buffer->abandon_append();
}

// https://w3c.github.io/media-source/#dom-mediasource-removesourcebuffer
void SourceBuffer::abort_if_updating(Badge<MediaSource>)
{
    // From the removeSourceBuffer() steps:
    // 2. If the sourceBuffer.updating attribute equals true, then run the following steps:
    if (!updating())
        return;

    // 2.1. Abort the buffer append algorithm if it is running.
    abort_buffer_append_algorithm();

    // 2.2. Set the sourceBuffer.updating attribute to false.
    set_updating(false);

    // 2.3. Queue a task to fire an event named abort at sourceBuffer.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::abort));
    }));

    // 2.4. Queue a task to fire an event named updateend at sourceBuffer.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updateend));
    }));
}

void SourceBuffer::destroy_resources(Badge<MediaSource>)
{
    if (auto* playback_manager = m_remote_source_buffer->playback_manager())
        playback_manager->remove_media_source(*m_remote_source_buffer);
    m_published_state_after_destruction = m_remote_source_buffer->published_state();
    m_remote_source_buffer = nullptr;
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-abort
WebIDL::ExceptionOr<void> SourceBuffer::abort()
{
    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source
    //    then throw an InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 2. If the readyState attribute of the parent media source is not in the "open" state
    //    then throw an InvalidStateError exception and abort these steps.
    if (m_media_source->ready_state() != ReadyState::Open)
        return WebIDL::InvalidStateError::create("MediaSource is not open"_utf16);

    // 3. If the range removal algorithm is running, then throw an InvalidStateError exception and abort these steps.
    if (m_range_removal_running)
        return WebIDL::InvalidStateError::create("SourceBuffer is removing a range"_utf16);

    // 4. If the updating attribute equals true, then run the following steps:
    if (updating()) {
        // 4.1. Abort the buffer append algorithm if it is running.
        abort_buffer_append_algorithm();

        // 4.2. Set the updating attribute to false.
        set_updating(false);

        // 4.3. Queue a task to fire an event named abort at this SourceBuffer object.
        m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            self.dispatch_event(self.m_media_source->create_associated_event(EventNames::abort));
        }));

        // 4.4. Queue a task to fire an event named updateend at this SourceBuffer object.
        m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updateend));
        }));
    }

    // 5. Run the reset parser state algorithm.
    m_remote_source_buffer->reset_parser_state();

    // 6. Set appendWindowStart to the presentation start time.
    m_append_window_start = 0;

    // 7. Set appendWindowEnd to positive Infinity.
    m_append_window_end = AK::Infinity<double>;
    send_append_window();

    return {};
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-changetype
WebIDL::ExceptionOr<void> SourceBuffer::change_type(Utf16String const& type)
{
    // 1. If type is an empty string then throw a TypeError exception and abort these steps.
    if (type.is_empty())
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Type cannot be empty"_utf16 };

    // 2. If this object has been removed from the sourceBuffers attribute of the parent media source,
    //    then throw an InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 3. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 4. If type contains a MIME type that is not supported or contains a MIME type that is not supported
    //    with the types specified (currently or previously) of SourceBuffer objects in the sourceBuffers
    //    attribute of the parent media source, then throw a NotSupportedError exception and abort these steps.
    if (!MediaSource::is_type_supported(type.utf16_view()))
        return WebIDL::NotSupportedError::create("Type is not supported"_utf16);

    // 5. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
    if (m_media_source->ready_state() == ReadyState::Ended) {
        // 5.1. Set the readyState attribute of the parent media source to "open"
        // 5.2. Queue a task to fire an event named sourceopen at the parent media source.
        m_media_source->set_ready_state_to_open_and_fire_sourceopen_event();
    }

    // 6. Run the reset parser state algorithm.
    m_remote_source_buffer->reset_parser_state();

    // AD-HOC: Recreate the byte stream parser for the new type.
    set_content_type(type.utf16_view());

    // 7. Update the [[generate timestamps flag]] on this SourceBuffer object to the value in the
    //    "Generate Timestamps Flag" column of the byte stream format registry entry that is associated with type.
    // FIXME: Look up the generate timestamps flag from the registry
    // For now, assume false for most formats
    m_remote_source_buffer->set_generate_timestamps_flag(false);

    // 8. If the [[generate timestamps flag]] equals true:
    //       Set the mode attribute on this SourceBuffer object to "sequence", including running the
    //       associated steps for that attribute being set.
    //    Otherwise:
    //       Keep the previous value of the mode attribute on this SourceBuffer object, without running
    //       any associated steps for that attribute being set.
    if (published_state().generate_timestamps_flag)
        TRY(set_mode(Bindings::AppendMode::Sequence));

    // 9. Set the [[pending initialization segment for changeType flag]] on this SourceBuffer object to true.
    m_remote_source_buffer->set_pending_initialization_segment_for_change_type_flag(true);

    return {};
}

// https://w3c.github.io/media-source/#dom-sourcebuffer-remove
WebIDL::ExceptionOr<void> SourceBuffer::remove(double start, double end)
{
    // 1. If this object has been removed from the sourceBuffers attribute of the parent media source then throw an
    //    InvalidStateError exception and abort these steps.
    if (!m_media_source->source_buffers()->contains(*this))
        return WebIDL::InvalidStateError::create("SourceBuffer has been removed"_utf16);

    // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
    if (updating())
        return WebIDL::InvalidStateError::create("SourceBuffer is updating"_utf16);

    // 3. If duration equals NaN, then throw a TypeError exception and abort these steps.
    auto duration = m_media_source->duration();
    if (isnan(duration))
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "MediaSource duration is NaN"_utf16 };

    // 4. If start is negative or greater than duration, then throw a TypeError exception and abort these steps.
    if (start < 0 || start > duration)
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Removal range start is outside of the duration"_utf16 };

    // 5. If end is less than or equal to start or end equals NaN, then throw a TypeError exception and abort
    //    these steps.
    if (end <= start || isnan(end))
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Removal range end does not follow its start"_utf16 };

    // 6. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
    if (m_media_source->ready_state() == Bindings::ReadyState::Ended) {
        // 1. Set the readyState attribute of the parent media source to "open"
        // 2. Queue a task to fire an event named sourceopen at the parent media source.
        m_media_source->set_ready_state_to_open_and_fire_sourceopen_event();
    }

    // 7. Run the range removal algorithm with start and end as the start and end of the removal range.
    run_range_removal(AK::Duration::from_seconds_f64(start), AK::Duration::from_seconds_f64(end));

    return {};
}

void SourceBuffer::set_reached_end_of_stream(Badge<MediaSource>)
{
    m_remote_source_buffer->set_reached_end_of_stream(true);
}

void SourceBuffer::clear_reached_end_of_stream(Badge<MediaSource>)
{
    m_remote_source_buffer->set_reached_end_of_stream(false);
}

// https://w3c.github.io/media-source/#sourcebuffer-buffer-append
void SourceBuffer::run_buffer_append_algorithm(u64 append_generation)
{
    // NB: An append abandoned before this task ran must stop here, or a later append would be sent in its place,
    //     ahead of the events that precede it.
    if (append_generation != m_append_generation)
        return;

    // 1. Run the segment parser loop algorithm.
    // 2. If the segment parser loop algorithm in the previous step was aborted, then abort this algorithm.
    // NB: The media server runs the loop and reports its outcome, which runs finish_buffer_append() for the remaining
    //     steps only when it wasn't aborted.
    m_remote_source_buffer->send_pending_append(append_generation);
}

// https://w3c.github.io/media-source/#sourcebuffer-range-removal
void SourceBuffer::run_range_removal(AK::Duration start, AK::Duration end)
{
    // 1. Let start equal the starting presentation timestamp for the removal range, in seconds measured from
    //    presentation start time.
    // 2. Let end equal the end presentation timestamp for the removal range, in seconds measured from presentation
    //    start time.

    m_range_removal_running = true;

    // 3. Set the updating attribute to true.
    set_updating(true);

    // 4. Queue a task to fire an event named updatestart at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updatestart));
    }));

    // 5. Return control to the caller and run the rest of the steps asynchronously.
    m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(*this, start, end), [](auto& self, auto& start, auto& end) {
        // NB: Removing this SourceBuffer from the parent media source runs the removeSourceBuffer() steps, which abort
        //     this algorithm and fire the abort and updateend events in place of the ones below.
        if (!self.m_media_source->source_buffers()->contains(self)) {
            self.m_range_removal_running = false;
            return;
        }

        // 6. Run the coded frame removal algorithm with start and end as the start and end of the removal range.
        // NB: The media server reports its completion, which runs finish_range_removal() for the remaining steps.
        self.m_remote_source_buffer->remove_coded_frames(start, end);
    }));
}

// https://w3c.github.io/media-source/#sourcebuffer-range-removal
void SourceBuffer::finish_range_removal()
{
    if (!m_range_removal_running)
        return;

    // NB: Step 3.5 of the coded frame removal algorithm is completed here, once frames have been removed from
    //     every track buffer.
    auto media_element = m_media_source->media_element_assigned_to();
    VERIFY(media_element);
    media_element->update_ready_state();

    m_range_removal_running = false;

    // 7. Set the updating attribute to false.
    set_updating(false);

    // 8. Queue a task to fire an event named update at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::update));
    }));

    // 9. Queue a task to fire an event named updateend at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updateend));
    }));
}

// https://w3c.github.io/media-source/#sourcebuffer-append-error
void SourceBuffer::run_append_error_algorithm()
{
    // 1. Run the reset parser state algorithm.
    m_remote_source_buffer->reset_parser_state();

    // 2. Set the updating attribute to false.
    set_updating(false);

    // 3. Queue a task to fire an event named error at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::error));
    }));

    // 4. Queue a task to fire an event named updateend at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updateend));
    }));

    // 5. Run the end of stream algorithm with the error parameter set to "decode".
    m_media_source->run_end_of_stream_algorithm({}, EndOfStreamError::Decode);
}

// https://w3c.github.io/media-source/#sourcebuffer-init-segment-received
void SourceBuffer::on_first_initialization_segment_processed(Vector<Media::Track> const& audio_tracks, Vector<Media::Track> const& video_tracks, Vector<Media::Track> const& text_tracks)
{
    // 4. Let active track flag equal false.
    bool active_track_flag = false;

    // 5. If the [[first initialization segment received flag]] is false, then run the following steps:
    {
        // FIXME: 1. If the initialization segment contains tracks with codecs the user agent does not support,
        //           then run the append error algorithm and abort these steps.

        // 2. For each audio track in the initialization segment, run following steps:
        for (auto const& audio_track : audio_tracks) {

            // 1. Let audio byte stream track ID be the Track ID for the current track being processed.
            // NB: Used by the processor when creating the track buffer.

            // 2. Let audio language be a BCP 47 language tag for the language specified in the initialization
            //    segment for this track or an empty string if no language info is present.
            // 3. If audio language equals the 'und' BCP 47 value, then assign an empty string to audio language.
            // 4. Let audio label be a label specified in the initialization segment for this track or an empty
            //    string if no label info is present.
            // NB: All of the above is handled by the MediaTrackBase constructor.

            // 5. Let audio kinds be a sequence of kind strings specified in the initialization segment for this
            //    track or a sequence with a single empty string element in it if no kind information is provided.
            Array audio_kinds = { audio_track.kind() };

            // 6. For each value in audio kinds, run the following steps:
            for (auto const& current_audio_kind : audio_kinds) {
                // 1. Let current audio kind equal the value from audio kinds for this iteration of the loop.

                // 2. Let audio track default enabled flag be false.
                auto audio_track_default_enabled_flag = false;

                // 3. If this SourceBuffer object's [[audio track added flag]] internal slot is false, then run the
                //    following steps:
                if (!m_audio_track_added) {
                    // 1. Set audio track default enabled flag to true.
                    audio_track_default_enabled_flag = true;

                    // 2. Set active track flag to true.
                    active_track_flag = true;
                }

                // 4. Set this SourceBuffer object's [[audio track added flag]] internal slot to true.
                m_audio_track_added = true;

                // 5. Create the AudioTrack on the Window HTMLMediaElement, running the following steps in Window:
                //    If the parent media source was constructed in a Window:
                // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                //        was constructed in a DedicatedWorkerGlobalScope.
                //        1. Let new audio track be a new AudioTrack object.
                auto new_audio_track = HTML::AudioTrack::create(*m_media_source->media_element_assigned_to(), audio_track);

                //        2. Generate a unique ID and assign it to the id property on new audio track.
                new_audio_track->set_id(m_media_source->next_track_id());

                //        3. Assign audio language, audio label and current audio kind to the language, label and kind
                //           properties on new audio track respectively.
                // NB: The MediaTrackBase constructor assigns the language and label.
                new_audio_track->set_kind(current_audio_kind);

                //        4. If audio track default enabled flag is true, then set the enabled property on new audio
                //           track to true.
                if (audio_track_default_enabled_flag)
                    new_audio_track->set_enabled(true);

                //        5. Add new audio track to the audioTracks attribute on this SourceBuffer object.
                m_audio_tracks->add_track(new_audio_track);
                new_audio_track->set_source_buffer({}, *this);
                // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named
                //       addtrack using TrackEvent with the track attribute initialized to new audio track, at the
                //       AudioTrackList object referenced by the audioTracks attribute on this SourceBuffer object.
                m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(m_media_source, m_audio_tracks, new_audio_track), [](auto& media_source, auto& audio_tracks, auto& new_audio_track) {
                    dispatch_addtrack_event(media_source->relevant_global_object(), audio_tracks, new_audio_track);
                }));

                //        6. Let media element be the media element that this SourceBuffer object's parent media source
                //           is attached to.
                auto& media_element = *m_media_source->media_element_assigned_to();

                //        7. Add new audio track to the audioTracks attribute on media element.
                media_element.add_audio_track(new_audio_track);
                // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named
                //       addtrack using TrackEvent with the track attribute initialized to new audio track, at the
                //       AudioTrackList object referenced by the audioTracks attribute on media element.
                media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(new_audio_track), [](auto& new_audio_track, HTML::HTMLMediaElement& media_element) {
                    dispatch_addtrack_event(HTML::relevant_global_object(media_element), media_element.audio_tracks(), new_audio_track);
                }));
            }

            // 7. Create a new track buffer to store coded frames for this track.
            // 8. Add the track description for this track to the track buffer.
            // NB: Track buffers live in the media server, which feeds them to the playback session's decoders.
        }

        // 3. For each video track in the initialization segment, run following steps:
        for (auto const& video_track : video_tracks) {

            // 1. Let video byte stream track ID be the Track ID for the current track being processed.
            // NB: Used by the processor when creating the track buffer.

            // 2. Let video language be a BCP 47 language tag for the language specified in the initialization
            //    segment for this track or an empty string if no language info is present.
            // 3. If video language equals the 'und' BCP 47 value, then assign an empty string to video language.
            // 4. Let video label be a label specified in the initialization segment for this track or an empty
            //    string if no label info is present.
            // NB: All of the above is handled by the MediaTrackBase constructor.

            // 5. Let video kinds be a sequence of kind strings specified in the initialization segment for this
            //    track or a sequence with a single empty string element in it if no kind information is provided.
            Array video_kinds = { video_track.kind() };

            // 6. For each value in video kinds, run the following steps:
            for (auto const& current_video_kind : video_kinds) {
                // 1. Let current video kind equal the value from video kinds for this iteration of the loop.

                // 2. Let video track default selected flag be false.
                auto video_track_default_selected_flag = false;

                // 3. If this SourceBuffer object's [[video track added flag]] internal slot is false, then run the
                //    following steps:
                if (!m_video_track_added) {
                    // 1. Set video track default selected flag to true.
                    video_track_default_selected_flag = true;

                    // 2. Set active track flag to true.
                    active_track_flag = true;
                }

                // 4. Set this SourceBuffer object's [[video track added flag]] internal slot to true.
                m_video_track_added = true;

                // 5. Create the VideoTrack on the Window HTMLMediaElement, running the following steps in Window:
                //    If the parent media source was constructed in a Window:
                // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                //        was constructed in a DedicatedWorkerGlobalScope.
                //        1. Let new video track be a new VideoTrack object.
                auto new_video_track = HTML::VideoTrack::create(*m_media_source->media_element_assigned_to(), video_track);

                //        2. Generate a unique ID and assign it to the id property on new video track.
                new_video_track->set_id(m_media_source->next_track_id());

                //        3. Assign video language, video label and current video kind to the language, label and kind
                //           properties on new video track respectively.
                // NB: The MediaTrackBase constructor assigns the language and label.
                new_video_track->set_kind(current_video_kind);

                //        4. If video track default selected flag is true, then set the selected property on new video
                //           track to true.
                if (video_track_default_selected_flag)
                    new_video_track->set_selected(true);

                //        5. Add new video track to the videoTracks attribute on this SourceBuffer object.
                m_video_tracks->add_track(new_video_track);
                new_video_track->set_source_buffer({}, *this);
                // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named addtrack
                //       using TrackEvent with the track attribute initialized to new video track, at the VideoTrackList
                //       object referenced by the videoTracks attribute on this SourceBuffer object.
                m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(m_media_source, m_video_tracks, new_video_track), [](auto& media_source, auto& video_tracks, auto& new_video_track) {
                    dispatch_addtrack_event(media_source->relevant_global_object(), video_tracks, new_video_track);
                }));

                //        6. Let media element be the media element that this SourceBuffer object's parent media source
                //           is attached to.
                auto& media_element = *m_media_source->media_element_assigned_to();

                //        7. Add new video track to the videoTracks attribute on media element.
                media_element.add_video_track(new_video_track);
                // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named addtrack
                //       using TrackEvent with the track attribute initialized to new video track, at the VideoTrackList
                //       object referenced by the videoTracks attribute on media element.
                media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(new_video_track), [](auto& new_video_track, HTML::HTMLMediaElement& media_element) {
                    dispatch_addtrack_event(HTML::relevant_global_object(media_element), media_element.video_tracks(), new_video_track);
                }));
            }

            // 7. Create a new track buffer to store coded frames for this track.
            // 8. Add the track description for this track to the track buffer.
            // NB: Track buffers live in the media server, which feeds them to the playback session's decoders.
        }

        // 4. For each text track in the initialization segment, run following steps:
        for (auto const& text_track : text_tracks) {

            // 1. Let text byte stream track ID be the Track ID for the current track being processed.
            // NB: Used by the processor when creating the track buffer.

            // 2. Let text language be a BCP 47 language tag for the language specified in the initialization
            //    segment for this track or an empty string if no language info is present.
            auto text_language = text_track.language();
            // 3. If text language equals the 'und' BCP 47 value, then assign an empty string to text language.
            if (text_language == u"und"sv)
                text_language = ""_utf16;

            // 4. Let text label be a label specified in the initialization segment for this track or an empty
            //    string if no label info is present.
            auto const& text_label = text_track.label();

            // 5. Let text kinds be a sequence of kind strings specified in the initialization segment for this
            //    track or a sequence with a single empty string element in it if no kind information is provided.
            Array text_kinds = { text_track.kind() };

            // 6. For each value in text kinds, run the following steps:
            for (auto const& current_text_kind : text_kinds) {
                // 1. Let current text kind equal the value from text kinds for this iteration of the loop.

                // FIXME: 2. Let text track mode be the mode value determined for this track from the initialization
                //           segment.

                // FIXME: 3. If text track mode equals "showing" or "hidden", then set active track flag to true.

                // 4. Create the TextTrack on the Window HTMLMediaElement, running the following steps in Window:
                //    If the parent media source was constructed in a Window:
                // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                //        was constructed in a DedicatedWorkerGlobalScope.
                //        1. Let new text track be a new TextTrack object.
                auto new_text_track = HTML::TextTrack::create();

                //        2. Generate a unique ID and assign it to the id property on new text track.
                new_text_track->set_id(m_media_source->next_track_id());

                //        3. Assign text language, text label and current text kind to the language, label and kind
                //           properties on new text track respectively.
                new_text_track->set_language(text_language);
                new_text_track->set_label(text_label);
                new_text_track->set_kind(media_track_kind_to_text_track_kind(current_text_kind));

                //        4. Set the mode property on new text track to text track mode, and populate the remaining
                //           properties on new text track with the appropriate information determined from the
                //           initialization segment for this track.
                // FIXME: Determine the text track mode and the remaining properties from the initialization segment.

                //        5. Add new text track to the textTracks attribute on this SourceBuffer object.
                m_text_tracks->add_track(new_text_track);
                // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named addtrack
                //       using TrackEvent with the track attribute initialized to new text track, at the TextTrackList
                //       object referenced by the textTracks attribute on this SourceBuffer object.
                m_media_source->queue_a_media_source_task(GC::create_function(heap(), GC::captures(m_media_source, m_text_tracks, new_text_track), [](auto& media_source, auto& text_tracks, auto& new_text_track) {
                    dispatch_addtrack_event(media_source->relevant_global_object(), text_tracks, new_text_track);
                }));

                //        6. Let media element be the media element that this SourceBuffer object's parent media source
                //           is attached to.
                auto& media_element = *m_media_source->media_element_assigned_to();

                //        7. Add new text track to the textTracks attribute on media element.
                media_element.text_tracks()->add_track(new_text_track);
                // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named addtrack
                //       using TrackEvent with the track attribute initialized to new text track, at the TextTrackList
                //       object referenced by the textTracks attribute on media element.
                media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(new_text_track), [](auto& new_text_track, HTML::HTMLMediaElement& media_element) {
                    dispatch_addtrack_event(HTML::relevant_global_object(media_element), media_element.text_tracks(), new_text_track);
                }));
            }

            // 7. Create a new track buffer to store coded frames for this track.
            // 8. Add the track description for this track to the track buffer.
            // NB: Track buffers live in the media server. Text tracks are not decoded.
        }

        // 5. If active track flag equals true, then run the following steps:
        if (active_track_flag) {
            // 1. Add this SourceBuffer to activeSourceBuffers.
            // NB: activeSourceBuffers must keep the order of sourceBuffers, see
            //     https://w3c.github.io/media-source/#dom-mediasource-activesourcebuffers
            m_media_source->active_source_buffers()->insert_in_order_of(*this, m_media_source->source_buffers());

            // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers.
            m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*m_media_source), m_media_source->active_source_buffers()), [](auto& media_source, auto& source_buffers) {
                source_buffers->dispatch_event(media_source->create_associated_event(EventNames::addsourcebuffer));
            }));
        }

        // 6. Set [[first initialization segment received flag]] to true.
        m_first_initialization_segment_received = true;
    }

    // 6. Set [[pending initialization segment for changeType flag]] to false.
    // AD-HOC: This is handled within SourceBufferProcessor, same as the above inner step 6.

    // FIXME: Mirror the following steps to the Window when workers are supported.
    auto& media_element = *m_media_source->media_element_assigned_to();

    // 7. If the active track flag equals true, then run the following steps:
    // AD-HOC: The spec lists step 8 after this one, but it is meant to be its only substep.
    //         See https://github.com/w3c/media-source/issues/380
    if (active_track_flag) {
        // 8. Use the parent media source's mirror if necessary algorithm to run the following step in Window:
        //        If the HTMLMediaElement's readyState attribute is greater than HAVE_CURRENT_DATA, then set
        //        the HTMLMediaElement's readyState attribute to HAVE_METADATA.
        // NB: This step is handled by the unified readyState update method on HTMLMediaElement, based on conditions
        //     that Media Source Extensions requires.
        media_element.update_ready_state();
    }

    // 9. If each object in sourceBuffers of the parent media source has [[first initialization segment received
    //    flag]] equal to true, then use the parent media source's mirror if necessary algorithm to run the
    //    following step in Window:
    auto all_source_buffers_received_first_initialization_segment = [&] {
        auto& source_buffers = *m_media_source->source_buffers();
        for (size_t i = 0; i < source_buffers.length(); i++) {
            if (!source_buffers.item(i)->first_initialization_segment_received())
                return false;
        }
        return true;
    }();
    if (all_source_buffers_received_first_initialization_segment) {
        //    If the HTMLMediaElement's readyState attribute is HAVE_NOTHING, then set the HTMLMediaElement's
        //    readyState attribute to HAVE_METADATA.
        // NB: The media data processing steps for when "enough of the media data has been fetched to determine the
        //     duration of the media resource, its dimensions, and other metadata" set the readyState, and also apply
        //     to a media source.
        if (media_element.ready_state() == HTML::HTMLMediaElement::ReadyState::HaveNothing)
            media_element.media_source_metadata_available({});
    }
}

bool SourceBuffer::is_associated_with_an_enabled_or_selected_track() const
{
    return m_audio_tracks->has_enabled_track() || m_video_tracks->selected_index() != -1;
}

// https://w3c.github.io/media-source/#sourcebuffer-buffer-append
void SourceBuffer::finish_buffer_append()
{
    // 3. Set the updating attribute to false.
    set_updating(false);

    // 4. Queue a task to fire an event named update at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::update));
    }));

    // 5. Queue a task to fire an event named updateend at this SourceBuffer object.
    m_media_source->queue_a_media_source_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        self.dispatch_event(self.m_media_source->create_associated_event(EventNames::updateend));
    }));
}

// https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing
void SourceBuffer::update_ready_state_and_duration_after_coded_frame_processing(AK::Duration group_end_timestamp)
{
    auto media_element = m_media_source->media_element_assigned_to();
    VERIFY(media_element);

    // AD-HOC: Steps 2-4 (readyState transitions based on new coded frames) are covered by the unified
    //         readyState update method on HTMLMediaElement.
    media_element->update_ready_state();

    // 5. If the media segment contains data beyond the current duration, then run the duration change algorithm with
    //    new duration set to the maximum of the current duration and the group end timestamp.
    auto group_end_timestamp_seconds = group_end_timestamp.to_seconds_f64();
    auto duration = m_media_source->duration();
    if (group_end_timestamp_seconds > duration)
        m_media_source->assign_duration_change(group_end_timestamp_seconds);
}

}
