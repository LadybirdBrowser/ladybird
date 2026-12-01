/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/QuickSort.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGC/RootVector.h>
#include <LibJS/Runtime/Date.h>
#include <LibJS/Runtime/Promise.h>
#include <LibMedia/MediaSupport.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Track.h>
#include <LibMediaClient/Client.h>
#include <LibMediaClient/RemoteMediaStream.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/HTMLMediaElement.h>
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/AudioTrack.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLAudioElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSourceElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/MediaError.h>
#include <LibWeb/HTML/MediaStreamPlayback.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackCue.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrack.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/InvalidateDisplayList.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/ScreenWakeLockHandle.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/StorageAPI/StorageKey.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

// NB: The media elements are not to grow.
static_assert(sizeof(HTMLMediaElement) == 1208);
static_assert(sizeof(HTMLAudioElement) == 1208);
static_assert(sizeof(HTMLSourceElement) == 320);

class HTMLMediaElement::ActiveVideoSink {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ActiveVideoSink(Media::VideoSinkHandle handle)
        : m_handle(handle)
    {
    }

    ~ActiveVideoSink()
    {
        unregister();
    }

    Media::VideoSinkHandle handle() const { return m_handle; }

    void register_with(Compositor::CompositorHost& compositor_host)
    {
        if (m_compositor_host == &compositor_host)
            return;
        unregister();
        auto presentation_page = MUST(Compositing::VideoFramePresentationPage::create());
        // Without a compositor to hear of it, the sink is registered when one connects.
        if (!compositor_host.add_video_sink(m_handle, presentation_page))
            return;
        m_compositor_host = &compositor_host;
        m_frame_counts_of_earlier_pages += exchange(m_frame_counts_of_this_page, {});
        m_presentation_page = move(presentation_page);
    }

    void unregister()
    {
        if (!m_compositor_host)
            return;
        m_compositor_host->remove_video_sink(m_handle);
        m_compositor_host = nullptr;
        m_presentation_page = nullptr;
        m_latest_hold = nullptr;
        m_hold_for_video_frame_callbacks = nullptr;
    }

    bool frame_is_up_to_date() const
    {
        if (!m_presentation_page)
            return true;
        auto presented_frame = m_presentation_page->presented_frame();
        return presented_frame.has_value() && presented_frame->frame_is_up_to_date;
    }

    void bring_frame_up_to_date(Optional<MonotonicTime> deadline)
    {
        if (m_compositor_host)
            m_compositor_host->bring_video_sink_up_to_date(m_handle, deadline);
    }

    Optional<Compositing::CapturedVideoFrame> capture_current_frame()
    {
        if (!m_compositor_host || !m_presentation_page)
            return {};
        if (m_hold_for_video_frame_callbacks)
            return Compositing::CapturedVideoFrame { .sink_handle = m_handle, .generation = m_hold_for_video_frame_callbacks->generation(), .hold = m_hold_for_video_frame_callbacks };
        auto hold = m_latest_hold.strong_ref();
        if (!hold || hold->generation() != m_presentation_page->current_generation()) {
            hold = Compositing::VideoFrameHold::hold_current_frame(*m_presentation_page, m_handle, m_compositor_host->video_frame_hold_releaser_for_current_connection());
            if (!hold)
                return {};
            m_latest_hold = *hold;
        }
        return Compositing::CapturedVideoFrame { .sink_handle = m_handle, .generation = hold->generation(), .hold = hold };
    }

    Optional<PresentedVideoFrame> hold_presented_frame_for_video_frame_callbacks()
    {
        static constexpr size_t max_attempts_while_frames_are_presented = 8;
        if (!m_compositor_host || !m_presentation_page)
            return {};
        for (size_t attempt = 0; attempt < max_attempts_while_frames_are_presented; attempt++) {
            auto presented_frame = m_presentation_page->presented_frame();
            if (!presented_frame.has_value())
                return {};
            note_frame_counts(*presented_frame);
            if (presented_frame->presented_frame_count == 0)
                return {};
            auto hold = Compositing::VideoFrameHold::hold_frame_of_generation(*m_presentation_page, m_handle, presented_frame->generation, m_compositor_host->video_frame_hold_releaser_for_current_connection());
            if (!hold)
                continue;
            m_hold_for_video_frame_callbacks = move(hold);
            return PresentedVideoFrame {
                .presented_frames = m_frame_counts_of_earlier_pages.presented + presented_frame->presented_frame_count,
                .media_time = presented_frame->media_time,
                .presentation_time = presented_frame->presentation_time,
                .width = presented_frame->width,
                .height = presented_frame->height,
            };
        }
        return {};
    }

    void release_frame_held_for_video_frame_callbacks() { m_hold_for_video_frame_callbacks = nullptr; }

    VideoFrameCounts frame_counts()
    {
        if (m_presentation_page) {
            if (auto presented_frame = m_presentation_page->presented_frame(); presented_frame.has_value())
                note_frame_counts(*presented_frame);
        }
        return m_frame_counts_of_earlier_pages + m_frame_counts_of_this_page;
    }

private:
    Media::VideoSinkHandle m_handle;
    Compositor::CompositorHost* m_compositor_host { nullptr };
    RefPtr<Compositing::VideoFramePresentationPage> m_presentation_page;
    WeakPtr<Compositing::VideoFrameHold> m_latest_hold;
    RefPtr<Compositing::VideoFrameHold> m_hold_for_video_frame_callbacks;
    void note_frame_counts(Compositing::VideoFramePresentationPage::PresentedFrame const& presented_frame)
    {
        m_frame_counts_of_this_page = { .presented = presented_frame.presented_frame_count, .dropped = presented_frame.dropped_frame_count };
    }

    VideoFrameCounts m_frame_counts_of_earlier_pages;
    VideoFrameCounts m_frame_counts_of_this_page;
};

static u64 s_next_remote_fetch_data_id = 0;

struct HTMLMediaElement::RemoteFetchData {
    AK_ALLOC_WITH_KMALLOC;

    // Tells one resource fetch from the next one, whatever range fetches each of them makes.
    u64 id { s_next_remote_fetch_data_id++ };
    URL::URL url_record;
    RefPtr<MediaClient::RemoteMediaStream> stream;
    GC::Weak<Fetch::Infrastructure::FetchController> fetch_controller;
    GC::Ptr<GC::Function<void(Utf16String)>> failure_callback;
    bool accepts_byte_ranges { false };
    u64 offset { 0 };
    bool resource_was_complete { false };
    bool download_is_suspended { false };
    bool may_suspend_after_first_frame { true };
    bool fetching_was_interrupted { false };

    ~RemoteFetchData()
    {
        if (stream)
            stream->set_data_request_callback(nullptr);

        if (fetch_controller)
            fetch_controller->stop_fetch();
    }
};

static HighResolutionTime::DOMHighResTimeStamp event_time_stamp_for_element(HTMLElement& element)
{
    return HighResolutionTime::current_high_resolution_time(relevant_global_object(element));
}

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, event_time_stamp_for_element(element));
}

HTMLMediaElement::HTMLMediaElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLMediaElement::~HTMLMediaElement() = default;

// Fetch callbacks and queued media-element tasks retain the element while a
// detached load can still produce an observable completion event.

bool HTMLMediaElement::is_fetching() const
{
    return m_remote_fetch_data && m_remote_fetch_data->fetch_controller;
}

void HTMLMediaElement::initialize_element()
{
    m_audio_tracks = AudioTrackList::create();
    m_video_tracks = VideoTrackList::create(this);
    m_text_tracks = TextTrackList::create();
    m_document_observer = DOM::DocumentObserver::create(document());

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-82
    m_document_observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // If the media element's node document stops being a fully active document, then the playback will stop until
        // the document is active again.
        self.pause_element();

        // AD-HOC: Let the fetch stop while the document is inactive.
        // FIXME: Add a heuristic to also go idle when enough data is buffered ahead.
        if (self.m_remote_fetch_data)
            self.m_remote_fetch_data->stream->set_may_idle(true);

        self.detach_video_sink_edge();
        self.update_pending_activity();
    }));

    m_document_observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // AD-HOC: Now that the document is active again, let the stream notify us when to start fetching again, unless
        //         the download is suspended.
        if (self.m_remote_fetch_data)
            self.m_remote_fetch_data->stream->set_may_idle(self.m_remote_fetch_data->download_is_suspended);

        self.add_current_video_sink();
        self.update_pending_activity();
    }));

    m_document_observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, VisibilityState visibility_state) {
        auto sink_predicate_may_query_layout_node = visibility_state == VisibilityState::Hidden || self.document().layout_is_up_to_date();
        if (sink_predicate_may_query_layout_node)
            self.sync_video_sink_ticking();
        self.update_screen_wake_lock();
    }));

    static constexpr int capture_keepalive_timeout_ms = 5000;
    m_video_frame_capture_keepalive_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(capture_keepalive_timeout_ms), GC::weak_callback(*this, [](auto& self) {
        self.m_video_frame_was_recently_captured = false;
        self.video_sink_ticking_inputs_changed();
    }));

    document().page().register_media_element({}, unique_id());
}

void HTMLMediaElement::finalize()
{
    Base::finalize();

    m_screen_wake_lock.clear();

    if (m_playback_manager) {
        m_playback_manager->on_playback_state_change = nullptr;
        m_playback_manager->on_seek_decided = nullptr;
        m_playback_manager->on_playback_state_settled_change = nullptr;
        m_playback_manager->on_buffered_ranges_change = nullptr;
        m_playback_manager->on_seekable_ranges_change = nullptr;
    }
    release_active_video_sink();

    if (m_playback_position_update_timer) {
        m_playback_position_update_timer->stop();
        m_playback_position_update_timer = nullptr;
    }

    if (m_video_frame_capture_keepalive_timer) {
        m_video_frame_capture_keepalive_timer->stop();
        m_video_frame_capture_keepalive_timer = nullptr;
    }

    // Tear down the controls eagerly so the Core::Timer they own (and the
    // closures it captures) cannot fire during the window between this GC
    // and our sweep, when our GC::Weak references to shadow tree nodes are
    // already cleared.
    m_controls.clear();

    document().page().unregister_media_element({}, unique_id());
}

// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
void HTMLMediaElement::queue_a_media_element_task(GC::Ref<GC::Function<void(HTMLMediaElement&)>> steps)
{
    m_pending_media_element_tasks.append({ .key = ++m_next_media_element_task_key, .task_id = {}, .steps = steps });
    queue_pending_media_element_task(m_pending_media_element_tasks.last());
}

void HTMLMediaElement::queue_pending_media_element_task(PendingMediaElementTask& pending_task)
{
    // To queue a media element task with a media element element and a series of steps steps, queue an element task on the media element's
    // media element event task source given element and steps.
    pending_task.task_id = queue_an_element_task(media_element_event_task_source(), GC::create_function(GC::Heap::the(), GC::captures(*this, pending_task.key), [](auto& self, auto key) {
        // NB: A task that doesn't run here stays pending, so that it can run once the element is adopted into a
        //     document that's fully active.
        if (!self.document().is_fully_active())
            return;
        auto index = self.m_pending_media_element_tasks.find_first_index_if([key](auto const& pending_task) { return pending_task.key == key; });
        if (!index.has_value())
            return;
        auto steps = self.m_pending_media_element_tasks.take(*index).steps;
        steps->function()(self);
    }));
}

// NB: Tasks are queued for the document of the element's relevant global object at the time. So once the element is
//     adopted, the tasks it still has pending won't run while the old document isn't fully active, and are removed if
//     that document is destroyed. Instead, take them out of the queue, and queue them again, in the same order, for
//     the document that adopted the element.
void HTMLMediaElement::requeue_pending_media_element_tasks()
{
    main_thread_event_loop().task_queue().remove_tasks_matching([&](auto const& task) {
        return task.source() == media_element_event_task_source()
            && any_of(m_pending_media_element_tasks, [&](auto const& pending_task) { return pending_task.task_id == task.id(); });
    });
    for (auto& pending_task : m_pending_media_element_tasks)
        queue_pending_media_element_task(pending_task);
}

void HTMLMediaElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_error);
    visitor.visit(m_audio_tracks);
    visitor.visit(m_video_tracks);
    visitor.visit(m_text_tracks);
    visitor.visit(m_list_of_newly_introduced_cues);
    visitor.visit(m_document_observer);
    visitor.visit(m_source_element_selector);
    for (auto const& pending_task : m_pending_media_element_tasks)
        visitor.visit(pending_task.steps);
    visitor.visit(m_pending_play_promises);
    visitor.visit(m_selected_video_track);
    visitor.visit(m_attached_media_source);
    visitor.visit(m_assigned_media_provider_object);
    visitor.visit(m_playback_manager_failure_callback);
    if (m_remote_fetch_data)
        visitor.visit(m_remote_fetch_data->failure_callback);
    if (m_controls.has_value())
        m_controls->visit_edges(visitor);
    if (m_screen_wake_lock.has_value())
        m_screen_wake_lock->visit_edges(visitor);
}

WebIDL::ExceptionOr<void> HTMLMediaElement::cloned(DOM::Node& copy, bool subtree) const
{
    TRY(Base::cloned(copy, subtree));

    // https://html.spec.whatwg.org/multipage/media.html#user-interface:attr-media-muted
    // When a media element is created, if the element has a muted content attribute specified, then the muted IDL
    // attribute should be set to true.
    // NB: A clone is created before its content attributes are copied, so this runs once they are present.
    auto& media_copy = as<HTMLMediaElement>(copy);
    if (media_copy.has_attribute_ns({}, HTML::AttributeNames::muted))
        media_copy.set_muted(true);
    return {};
}

void HTMLMediaElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name == HTML::AttributeNames::src) {
        // https://html.spec.whatwg.org/multipage/media.html#attr-media-src
        // If a src attribute of a media element is set or changed, the user agent must invoke the
        // media element's media element load algorithm. (Removing the src attribute does not do
        // this, even if there are source elements present.)
        if (!value.has_value())
            return;
        load_element().release_value_but_fixme_should_propagate_errors();
    } else if (!namespace_.has_value() && name == HTML::AttributeNames::crossorigin) {
        m_crossorigin = cors_setting_attribute_from_keyword(value.map([](auto const& value) { return value.utf16_view(); }));
    } else if (name == HTML::AttributeNames::controls) {
        update_controls();
    } else if (name == HTML::AttributeNames::loop) {
        // AD-HOC: Other browsers reflect the loop attribute in the ended attribute immediately, rather than once the
        //         event loop reaches step 1.
        update_ended_attribute();
    } else if (name == HTML::AttributeNames::preload || name == HTML::AttributeNames::autoplay) {
        if (m_waiting_for_an_implementation_defined_event_to_fetch_the_resource
            && !should_wait_for_an_implementation_defined_event_before_fetching_the_resource()) {
            // NB: This is an implementation-defined event. See the NB in
            //     wait_for_an_implementation_defined_event_before_fetching_the_resource().
            continue_fetching_the_resource_after_an_implementation_defined_event();
        }
        update_download_suspension();
        update_pending_activity();
    }
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
MediaProvider HTMLMediaElement::src_object() const
{
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider
    // object, if any, or null otherwise.
    return m_assigned_media_provider_object;
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
WebIDL::ExceptionOr<void> HTMLMediaElement::set_src_object(MediaProvider src_object)
{
    // On setting, it must set the element's assigned media provider object to the new value,
    m_assigned_media_provider_object = move(src_object);

    // and then invoke the element's media element load algorithm.
    return load_element();
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-83
void HTMLMediaElement::removed_from(IsSubtreeRoot is_subtree_root, DOM::Node* old_ancestor, DOM::Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);

    // When a media element is removed from a Document, the user agent must run the following steps:

    // 1. Await a stable state, allowing the task that removed the media element from the Document to continue. The
    //    synchronous section consists of all the remaining steps of this algorithm. (Steps in the synchronous section
    //    are marked with ⌛.)
    queue_a_microtask(&document(), GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // 2. ⌛ If the media element is in a document, return.
        if (self.in_a_document_tree())
            return;

        // 3. ⌛ Run the internal pause steps for the media element.
        self.pause_element();
    }));
}

void HTMLMediaElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    old_document.page().active_media_session_tracker().media_element_removed(*this);

    if (auto* video_element = as_if<HTMLVideoElement>(this); video_element && m_active_video_sink) {
        old_document.stop_observing_video_viewport_intersection(*video_element);
        document().start_observing_video_viewport_intersection(*video_element);
    }

    // NB: The element's relevant global follows its node document, so the old document's global stops keeping it alive.
    relevant_window_or_worker_global_scope(old_document).set_has_pending_activity(*this, false);

    // NB: The became-inactive transition synthesized when moving into a document that is not fully active stops any
    //     in-flight fetch, and the became-active transition synthesized when moving back into a fully active document
    //     resumes it. Without the former, the latter would find a fetch controller that is still live and start a
    //     second fetch on top of it.
    m_document_observer->retarget_for_adoption(document());

    // The element's page keeps track of it, and is asked below whether the element's document is playing audio.
    if (&old_document.page() != &document().page()) {
        old_document.page().unregister_media_element({}, unique_id());
        document().page().register_media_element({}, unique_id());
    }

    auto& tracker = document().page().active_media_session_tracker();
    tracker.media_element_became_audible(*this);
    tracker.mark_dirty();

    // An element playing audio takes the timer exemption it earns its document along with it (see
    // Document::is_playing_audio()).
    if (m_is_playing_audio) {
        old_document.media_element_audio_play_state_changed({});
        document().media_element_audio_play_state_changed({});
    }

    // The element's sound plays for the page of the document it is in, without restarting its playback.
    if (m_playback_manager && &old_document.page() != &document().page())
        document().page().client().rebind_media_playback_manager(*m_playback_manager);

    // https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    // While the delaying-the-load-event flag is true, the element must delay the load event of its document.
    // NB: The flag delays the load event of the element's current node document, so it follows the element when it is
    //     adopted into another document.
    if (m_delaying_the_load_event.has_value())
        m_delaying_the_load_event.emplace(document());

    // NB: So a load that's under way when the element is adopted carries on in the document that adopted it, and
    //     delays that document's load event until it's done. Once a fetch is in flight, the activity transitions
    //     synthesized above stop and resume it.
    requeue_pending_media_element_tasks();

    // NB: The lock belongs to the old document's page, and the new document may differ in visibility.
    m_screen_wake_lock.clear();
    update_screen_wake_lock();

    update_pending_activity();
}

void HTMLMediaElement::cancel_the_fetching_process()
{
    m_current_fetch_generation++;
    m_waiting_for_an_implementation_defined_event_to_fetch_the_resource = false;
    m_remote_fetch_data.clear();
}

// https://html.spec.whatwg.org/multipage/media.html#fatal-decode-error
void HTMLMediaElement::set_decoder_error(Utf16String error_message)
{
    if (m_error)
        return;

    // -> If the media data is corrupted

    // Fatal errors in decoding the media data that occur after the user agent has established whether the current media
    // resource is usable (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must cause the
    // user agent to execute the following steps:

    // NB: The playback manager's error handler only takes this branch once the ready state says we have the metadata.
    VERIFY(m_ready_state != ReadyState::HaveNothing);

    // 1. The user agent should cancel the fetching process.
    cancel_the_fetching_process();

    // 2. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_DECODE.
    m_error = MediaError::create(MediaError::Code::Decode, error_message);
    document().page().active_media_session_tracker().mark_dirty();

    // 3. Set the element's networkState attribute to the NETWORK_IDLE value.
    set_network_state(NetworkState::Idle);

    // 4. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
    set_delaying_the_load_event(false);

    // 5. Fire an event named error at the media element.
    dispatch_event(create_event_for_element(*this, HTML::EventNames::error));

    // 6. Abort the overall resource selection algorithm.
    // NB: Cancelling the fetching process stops the resource selection algorithm when the error is set.
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
GC::Ref<TimeRanges> HTMLMediaElement::buffered() const
{
    // https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
    // The buffered attribute must return a new static normalized TimeRanges object that represents the ranges of the
    // media resource, if any, that the user agent has buffered, at the time the attribute is evaluated.
    if (!m_playback_manager)
        return TimeRanges::create();
    auto const& ranges = m_playback_manager->buffered_time_ranges().time_ranges;
    Vector<TimeRanges::Range> time_ranges;
    time_ranges.ensure_capacity(ranges.size());
    for (auto const& range : ranges)
        time_ranges.unchecked_append({ range.start.to_seconds_f64(), range.end.to_seconds_f64() });
    return TimeRanges::create(time_ranges);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
GC::Ref<TimeRanges> HTMLMediaElement::played() const
{
    // The played attribute must return a new static normalized TimeRanges object that represents the ranges of points on the media timeline of the media resource reached through the
    // usual monotonic increase of the current playback position during normal playback, if any, at the time the attribute is evaluated.
    // FIXME: Actually add the correct ranges
    return TimeRanges::create();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
GC::Ref<TimeRanges> HTMLMediaElement::seekable() const
{
    // The seekable attribute must return a new static normalized TimeRanges object that represents the ranges of the media resource, if any, that the
    // user agent is able to seek to, at the time the attribute is evaluated.
    // NB: A MediaStream only has the present to play.
    if (m_media_stream_playback)
        return TimeRanges::create();

    // https://w3c.github.io/media-source/#htmlmediaelement-extensions-seekable
    // If recent duration equals NaN:
    //     Return an empty TimeRanges object.
    if (isnan(m_duration))
        return TimeRanges::create();

    if (!m_playback_manager) {
        TimeRanges::Range range { 0, m_duration };
        return TimeRanges::create({ &range, 1 });
    }
    if (auto range = m_playback_manager->seekable_time_ranges(); range.has_value()) {
        TimeRanges::Range time_range { range->start.to_seconds_f64(), range->end.to_seconds_f64() };
        return TimeRanges::create({ &time_range, 1 });
    }
    return TimeRanges::create();
}

// https://html.spec.whatwg.org/multipage/media.html#earliest-possible-position
double HTMLMediaElement::earliest_possible_position() const
{
    // The earliest possible position is not explicitly exposed in the API; it corresponds to the start time of the
    // first range in the seekable attribute's TimeRanges object, if any, or the current playback position otherwise.
    auto ranges = seekable();
    if (ranges->length() > 0)
        return ranges->range(0).start;
    return current_playback_position();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
Bindings::CanPlayTypeResult HTMLMediaElement::can_play_type(Utf16View type) const
{
    // The canPlayType(type) method must:
    // - return the empty string if type is a type that the user agent knows it cannot render or is the type "application/octet-stream"
    // - return "probably" if the user agent is confident that the type represents a media resource that it can render if used in with this audio or video element
    // - return "maybe" otherwise. Implementers are encouraged to return "maybe" unless the type can be confidently established as being supported or not
    // Generally, a user agent should never return "probably" for a type that allows the codecs parameter if that parameter is not present.
    if (type == u"application/octet-stream"sv)
        return Bindings::CanPlayTypeResult::Empty;

    auto mime_type = MimeSniff::MimeType::parse(type);

    if (!mime_type.has_value())
        return Bindings::CanPlayTypeResult::Empty;

    auto media_client = MediaClient::Client::acquire();
    if (media_client.is_error())
        return Bindings::CanPlayTypeResult::Empty;
    auto support = media_client.value()->query_file_media_support(mime_type->type(), mime_type->subtype(), mime_type->parameters().get("codecs"sv).copy());
    switch (support.support) {
    case Media::MediaSupport::NotSupported:
        return Bindings::CanPlayTypeResult::Empty;
    case Media::MediaSupport::Maybe:
        return Bindings::CanPlayTypeResult::Maybe;
    case Media::MediaSupport::Probably:
        return Bindings::CanPlayTypeResult::Probably;
    }
    VERIFY_NOT_REACHED();
}

void HTMLMediaElement::set_seeking(bool seeking)
{
    if (m_seeking == seeking)
        return;
    m_seeking = seeking;
    CSS::Invalidation::invalidate_style_after_media_seeking_state_change(*this, seeking);
    update_download_suspension();
    update_pending_activity();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
WebIDL::ExceptionOr<void> HTMLMediaElement::load()
{
    // When the load() method on a media element is invoked, the user agent must run the media element load algorithm.
    TRY(load_element());

    // INTEROP: This is not specified, but matches Chromium and Firefox. An explicit load() call requests that the
    //          pending resource selection start fetching even if preload=none.
    promote_current_resource_selection_to_explicit();
    return {};
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
double HTMLMediaElement::current_time() const
{
    // The currentTime attribute must, on getting, return the media element's default playback start position, unless that is zero,
    // in which case it must return the element's official playback position. The returned value must be expressed in seconds.
    if (m_default_playback_start_position != 0)
        return m_default_playback_start_position;

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:official-playback-position-2
    // Any time the user agent provides a stable state, the official playback position must be set to the current
    // playback position.
    auto task_generation = main_thread_event_loop().task_generation();
    if (m_official_playback_position_task_generation != task_generation) {
        m_official_playback_position_task_generation = task_generation;
        m_official_playback_position = current_playback_position();
    }

    return m_official_playback_position;
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
void HTMLMediaElement::set_current_time(double current_time)
{
    // On setting, if the media element's readyState is HAVE_NOTHING, then it must set the media element's default playback start
    // position to the new value; otherwise, it must set the official playback position to the new value and then seek to the new
    // value. The new value must be interpreted as being in seconds.
    // NB: For a MediaStream, any attempt to alter it MUST be ignored.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (has_media_stream_provider())
        return;
    if (m_ready_state == ReadyState::HaveNothing) {
        m_default_playback_start_position = current_time;
    } else {
        // AD-HOC: seek_element() sets the official playback position, once the playback manager has begun seeking.
        seek_element(current_time);
    }
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
void HTMLMediaElement::fast_seek(double time)
{
    // NB: Any calls to the fastSeek() method on a HTMLMediaElement whose provider is a MediaStream must be ignored.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (has_media_stream_provider())
        return;

    // The fastSeek(time) method must seek to the time given by time, with the approximate-for-speed flag set.
    seek_element(time, MediaSeekMode::ApproximateForSpeed);
}

void HTMLMediaElement::seek_from_media_controls(double time)
{
    set_current_time(time);
    m_prevent_next_loop_while_paused = true;
}

// https://html.spec.whatwg.org/multipage/media.html#current-playback-position
double HTMLMediaElement::current_playback_position() const
{
    if (!m_playback_manager)
        return 0;
    return m_playback_manager->current_time().to_seconds_f64();
}

void HTMLMediaElement::set_official_playback_position(double position)
{
    m_official_playback_position = position;
    m_official_playback_position_task_generation = main_thread_event_loop().task_generation();

    // AD-HOC: Other browsers keep the ended attribute in line with the official playback position, so that a seek or
    //         load within a task is reflected by both, rather than only once the event loop reaches step 1.
    //         See https://github.com/whatwg/html/issues/11773
    update_ended_attribute();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
double HTMLMediaElement::duration() const
{
    // The duration attribute must return the time of the end of the media resource, in seconds, on the media timeline. If no media data is available,
    // then the attributes must return the Not-a-Number (NaN) value. If the media resource is not known to be bounded (e.g. streaming radio, or a live
    // event with no announced end time), then the attribute must return the positive Infinity value.

    // FIXME: Handle unbounded media resources.
    return m_duration;
}

JS::Object* HTMLMediaElement::get_start_date(JS::Object& relevant_global_object) const
{
    // The getStartDate() method must return a new Date object representing the current timeline offset.
    auto start_date_value = m_timeline_offset.has_value()
        ? static_cast<double>(m_timeline_offset->milliseconds_since_epoch())
        : NAN;
    return JS::Date::create(HTML::relevant_realm(relevant_global_object), start_date_value).ptr();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
bool HTMLMediaElement::ended() const
{
    // The ended attribute must return true if, the last time the event loop reached step 1, the media element had ended
    // playback and the direction of playback was forwards, and false otherwise.
    // NOTE: We queue a task to set this at event loop step 1 whenever something happens that may affect the resulting value.
    //       Currently, that is when the ready state changes, when the current playback position changes, or the duration
    //       changes.
    return m_ended;
}

// https://html.spec.whatwg.org/multipage/media.html#durationChange
void HTMLMediaElement::set_duration(double duration, Optional<double> playback_position_before_the_change)
{
    // When the length of the media resource changes to a known value (e.g. from being unknown to known, or from a previously established length to a new
    // length), the user agent must queue a media element task given the media element to fire an event named durationchange at the media element. (The event
    // is not fired when the duration is reset as part of loading a new media resource.) If the duration is changed such that the current playback position
    // ends up being greater than the time of the end of the media resource, then the user agent must also seek to the time of the end of the media resource.
    if (!isnan(duration)) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::durationchange));
        }));

        if (playback_position_before_the_change.value_or(current_playback_position()) > duration)
            seek_element(duration);
    }

    m_duration = duration;

    auto& tracker = document().page().active_media_session_tracker();
    tracker.media_element_became_audible(*this);
    tracker.mark_dirty();

    upon_has_ended_playback_possibly_changed();

    set_needs_repaint(InvalidateDisplayList::PaintCommands);
}

void HTMLMediaElement::play(GC::Ref<WebIDL::Promise> promise)
{
    // 1. If the media element is not allowed to play, then return a promise rejected with a "NotAllowedError" DOMException.
    if (!is_allowed_to_play()) {
        auto exception = WebIDL::NotAllowedError::create("Media playback is not allowed without user interaction"_utf16);
        WebIDL::reject_promise(promise, exception);
        return;
    }

    // 2. If the media element's error attribute is not null and its code is MEDIA_ERR_SRC_NOT_SUPPORTED, then return a promise
    //    rejected with a "NotSupportedError" DOMException.
    if (m_error && m_error->code() == MediaError::Code::SrcNotSupported) {
        auto exception = WebIDL::NotSupportedError::create(m_error->message());
        WebIDL::reject_promise(promise, exception);
        return;
    }

    // 3. Let promise be a new promise and append promise to the list of pending play promises.
    m_pending_play_promises.append(promise);

    // 4. Run the internal play steps for the media element.
    play_element();
}

void HTMLMediaElement::play_from_user_interaction()
{
    play_element();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
void HTMLMediaElement::pause()
{
    // 1. If the media element's networkState attribute has the value NETWORK_EMPTY, invoke the media element's resource
    //    selection algorithm.
    if (m_network_state == NetworkState::Empty)
        select_resource();

    // 2. Run the internal pause steps for the media element.
    pause_element();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
WebIDL::ExceptionOr<void> HTMLMediaElement::set_volume(double volume)
{
    if (m_volume == volume)
        return {};

    // On setting, if the new value is in the range 0.0 to 1.0 inclusive, the media element's playback volume must be
    // set to the new value. If the new value is outside the range 0.0 to 1.0 inclusive, then, on setting, an
    // "IndexSizeError" DOMException must be thrown instead.
    if (volume < 0.0 || volume > 1.0)
        return WebIDL::IndexSizeError::create("Volume must be in the range 0.0 to 1.0, inclusive"_utf16);

    m_volume = volume;
    volume_or_muted_attribute_changed();

    return {};
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
void HTMLMediaElement::set_muted(bool muted)
{
    if (m_muted == muted)
        return;

    m_muted = muted;
    document().page().active_media_session_tracker().mark_dirty();
    volume_or_muted_attribute_changed();
    CSS::Invalidation::invalidate_style_after_media_muted_state_change(*this, muted);
}

void HTMLMediaElement::toggle_fullscreen()
{
    auto& document = this->document();

    if (document.fullscreen_element().ptr() == this)
        document.exit_fullscreen(nullptr);
    else
        request_fullscreen(nullptr);
}

// https://html.spec.whatwg.org/multipage/media.html#user-interface:dom-media-volume-3
void HTMLMediaElement::volume_or_muted_attribute_changed()
{
    // Whenever either of the values that would be returned by the volume and muted IDL attributes change, the user
    // agent must queue a media element task given the media element to fire an event named volumechange at the media
    // element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::volumechange));
    }));

    // Then, if the media element is not allowed to play, the user agent must run the internal pause steps for the
    // media element.
    if (!is_allowed_to_play())
        pause_element();

    update_volume();
    update_audio_play_state();
}

// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
double HTMLMediaElement::effective_media_volume() const
{
    // 1. If the user has indicated that the user agent is to override the volume of the element, then return the
    //    volume desired by the user.
    // NB: The user mutes a tab in the AudioServer, which a compromised renderer can't bypass.

    // 2. If the element's audio output is muted, then return zero.
    if (m_muted)
        return 0.0;

    // 3. Let volume be the playback volume of the audio portions of the media element, in range 0.0 (silent) to
    //    1.0 (loudest).
    auto volume = clamp(m_volume, 0.0, 1.0);

    // 4. Return volume, interpreted relative to the range 0.0 to 1.0, with 0.0 being silent, and 1.0 being the loudest
    //    setting, values in between increasing in loudness. The range need not be linear. The loudest setting may be
    //    lower than the system's loudest possible setting; for example the user could have set a maximum volume.
    return volume;
}

void HTMLMediaElement::update_volume()
{
    if (m_playback_manager)
        m_playback_manager->set_volume(effective_media_volume());
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-addtexttrack
GC::Ref<TextTrack> HTMLMediaElement::add_text_track(Bindings::TextTrackKind kind, Utf16View label, Utf16View language)
{
    // 1. Create a new TextTrack object.
    auto text_track = TextTrack::create();

    // 2. Create a new text track corresponding to the new object, and set its text track kind to kind, its text track
    //    label to label, its text track language to language, its text track readiness state to the text track loaded
    //    state, its text track mode to the text track hidden mode, and its text track list of cues to an empty list.
    text_track->set_kind(kind);
    text_track->set_label(label);
    text_track->set_language(language);
    text_track->set_readiness_state(TextTrack::ReadinessState::Loaded);
    text_track->set_mode(TextTrackMode::Hidden);

    // FIXME: 3. Initially, the text track list of cues is not associated with any rules for updating the text track rendering.
    //    When a text track cue is added to it, the text track list of cues has its rules permanently set accordingly.

    // 4. Add the new text track to the media element's list of text tracks.
    m_text_tracks->add_track(text_track);
    text_track->set_media_element(this);

    // 5. Queue a media element task given the media element to fire an event named addtrack at the media element's
    //    textTracks attribute's TextTrackList object, using TrackEvent, with the track attribute initialized to the new
    //    text track's TextTrack object.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(text_track), [](auto& text_track, HTMLMediaElement& self) {
        auto event = create_track_event(HTML::relevant_realm(self), HTML::EventNames::addtrack, text_track);
        self.m_text_tracks->dispatch_event(event);
    }));

    // 6. Return the new TextTrack object.
    return text_track;
}

// https://html.spec.whatwg.org/multipage/media.html#media-element-load-algorithm
WebIDL::ExceptionOr<void> HTMLMediaElement::load_element()
{
    m_has_fired_loadeddata = false;

    // https://w3c.github.io/media-playback-quality/#concepts
    // NB: The total and dropped video frame counts are "reset to 0 when the media element load algorithm is invoked".
    m_video_frame_counts_at_last_load = video_frame_counts();

    // FIXME: 1. Set this element's is currently stalled to false.

    // 2. Abort any already-running instance of the resource selection algorithm for this element.
    //    NOTE: All deferred subroutines of the resource selection algorithm will be queued under the media element task
    //          source, or run as part of the fetch. Step 3 will remove any subroutine from the queue. Step 7.2 will stop
    //          any ongoing fetch operation. Therefore, all resource selection algorithms will be cancelled before a new
    //          one begins.
    // NB: A source element selector also resumes from changes to the element's children, so drop it too.
    m_source_element_selector = nullptr;

    // 3. Let pending tasks be a list of all tasks from the media element's media element event task source in one of
    //    the task queues.
    // FIXME: 4. For each task in pending tasks that would resolve pending play promises or reject pending play promises,
    //    immediately resolve or reject those promises in the order the corresponding tasks were queued.
    // 5. Remove each task in pending tasks from its task queue.
    main_thread_event_loop().task_queue().remove_tasks_matching([&](auto& task) {
        return task.source() == media_element_event_task_source();
    });
    m_pending_media_element_tasks.clear();

    // 6. If the media element's networkState is set to NETWORK_LOADING or NETWORK_IDLE, queue a media element task given the media element to
    //    fire an event named abort at the media element.
    if (m_network_state == NetworkState::Loading || m_network_state == NetworkState::Idle) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::abort));
        }));
    }

    // 7. If the media element's networkState is not set to NETWORK_EMPTY:
    if (m_network_state != NetworkState::Empty) {
        // 1. Queue a media element task given the media element to fire an event named emptied at the media element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::emptied));
        }));

        // 2. If a fetching process is in progress for the media element, the user agent should stop it.
        cancel_the_fetching_process();

        // 3. If the media element's assigned media provider object is a MediaSource object, then detach it.
        // AD-HOC: We detach the attached MediaSource whether or not it's the assigned media provider object — since a
        //         MediaSource can also be attached through a blob URL. The MSE spec runs its detaching steps "in any
        //         case where the media element is going to transition to NETWORK_EMPTY and queue a task to fire an
        //         event named emptied at the media element" — which covers both ways of attaching one.
        //         https://w3c.github.io/media-source/#mediasource-detach
        //         This step is also unusable as written: The srcObject setter sets the new value before invoking this.
        //         So, the assigned media provider object here is already the incoming one — not the one being replaced.
        //         https://github.com/whatwg/html/issues/12757
        detach_attached_media_source();

        // 4. Forget the media element's media-resource-specific tracks.
        forget_media_resource_specific_tracks();

        // 5. If readyState is not set to HAVE_NOTHING, then set it to that state.
        if (m_ready_state != ReadyState::HaveNothing)
            set_ready_state(ReadyState::HaveNothing);

        // 6. If the paused attribute is false:
        if (!paused()) {
            // 1. Set the paused attribute to true.
            set_paused(true);

            // 2. Take pending play promises and reject pending play promises with the result and an "AbortError" DOMException.
            auto promises = take_pending_play_promises();
            reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback was aborted"_utf16);
        }

        // 7. If seeking is true, set it to false.
        if (seeking())
            set_seeking(false);

        // 8. Set the current playback position to 0.
        // NB: The current playback position is read live from the playback manager, which this algorithm resets.

        if (m_official_playback_position != 0) {
            // Set the official playback position to 0.
            set_official_playback_position(0);

            // If this changed the official playback position, then queue a media element task given the media element to fire an
            // event named timeupdate at the media element.
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_time_update_event();
            }));
        }

        // 9. Set the timeline offset to Not-a-Number (NaN).
        m_timeline_offset = {};

        // 10. Update the duration attribute to Not-a-Number (NaN).
        set_duration(NAN);
    }

    // 8. Set the playbackRate attribute to the value of the defaultPlaybackRate attribute.
    TRY(set_playback_rate(m_default_playback_rate));

    // 9. Set the error attribute to null and the can autoplay flag to true.
    m_error = nullptr;
    document().page().active_media_session_tracker().mark_dirty();
    set_can_autoplay(true);

    // 10. Invoke the media element's resource selection algorithm.
    select_resource();

    // 11. NOTE: Playback of any previously playing media resource for this element stops.
    return {};
}

enum class SelectMode : u8 {
    Object,
    Attribute,
    Children,
};

class SourceElementSelector final : public JS::Cell {
    GC_CELL(SourceElementSelector, JS::Cell);
    GC_DECLARE_ALLOCATOR(SourceElementSelector);

public:
    static GC::Ref<SourceElementSelector> create(GC::Ref<HTMLMediaElement> media_element, GC::Ref<HTMLSourceElement> candidate)
    {
        return GC::Heap::the().allocate<SourceElementSelector>(media_element, candidate);
    }

    SourceElementSelector(GC::Ref<HTMLMediaElement> media_element, GC::Ref<HTMLSourceElement> candidate)
        : m_media_element(media_element)
        , m_candidate(candidate)
        , m_node_before_pointer(candidate)
    {
    }

    virtual void visit_edges(Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_media_element);
        visitor.visit(m_candidate);
        visitor.visit(m_node_before_pointer);
    }

    void process_candidate()
    {
        // 2. ⌛ Process candidate: If candidate does not have a src attribute, or if its src attribute's value is the
        //    empty string, then end the synchronous section, and jump down to the failed with elements step below.
        auto& candidate = *m_candidate;
        Utf16String candidate_src;
        if (auto maybe_src = candidate.get_attribute(HTML::AttributeNames::src); maybe_src.has_value())
            candidate_src = maybe_src.release_value();

        if (candidate_src.is_empty()) {
            failed_with_elements();
            return;
        }

        // FIXME: 3: ⌛ If candidate has a media attribute whose value does not match the environment,
        //           then end the synchronous section, and jump down to the failed with elements step below.

        // 4. ⌛ Let urlRecord be the result of encoding-parsing a URL given candidate's src attribute's value, relative to candidate's node document when the src attribute was last changed.
        auto url_record = candidate.document().encoding_parse_url(candidate_src);

        // 5. ⌛ If urlRecord is failure, then end the synchronous section, and jump down to the failed with elements step below.
        if (!url_record.has_value()) {
            failed_with_elements();
            return;
        }

        // 6. ⌛ If candidate has a type attribute whose value, when parsed as a MIME type (including any codecs described by
        //    the codecs parameter, for types that define that parameter), represents a type that the user agent knows it
        //    cannot render, then end the synchronous section, and jump down to the failed with elements step below.
        // NB: An empty type attribute names no type, so unlike an unparseable one, it doesn't rule the source out.
        if (auto type = candidate.get_attribute(HTML::AttributeNames::type); type.has_value() && !type->is_empty()) {
            if (m_media_element->can_play_type(*type) == Bindings::CanPlayTypeResult::Empty) {
                failed_with_elements();
                return;
            }
        }

        // 7. ⌛ Set the currentSrc attribute to the result of applying the URL serializer to urlRecord.
        m_media_element->m_current_src = utf16_string_from_url_ascii(url_record->serialize());

        // 8. End the synchronous section, continuing the remaining steps in parallel.

        // 9. Run the resource fetch algorithm with urlRecord. If that algorithm returns without aborting this one, then
        //    the load failed.
        // NB: The callback holds the selector weakly — so a fetch that outlives the selection doesn't keep the element
        // and its whole document alive. The element itself holds the selector until on_metadata_parsed(), and that's as
        // long as the callback can run: Once readyState is past HAVE_NOTHING, every failure takes the media data
        // processing steps instead (MEDIA_ERR_NETWORK or MEDIA_ERR_DECODE). Gecko/WebKit/Blink do so too.
        m_media_element->load_url_resource(*url_record, GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }), [](auto& weak_selector, Utf16String) {
            if (weak_selector)
                weak_selector->failed_with_elements();
        }));
    }

    void process_next_candidate()
    {
        if (!m_waiting)
            return;

        // NB: Resume from a media element task, which runs only while the document is fully active: A selection
        //     resumed synchronously would fetch a candidate for a document that isn't (one whose iframe was removed,
        //     e.g.). The pointer itself is still kept in place synchronously, by node_removed(). Each change queues a
        //     task of its own, and once one task has resumed the selection, the rest find it no longer waiting.
        m_media_element->queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& selector, HTMLMediaElement&) {
            // A later load replaced this selector, and that selection decides what loads now.
            if (!selector.is_current() || !selector.m_waiting)
                return;
            selector.wait_for_next_candidate();
        }));
    }

    // If the node before pointer is removed: Let pointer be the point between the node after pointer and the node
    // before the node after pointer. In other words, pointer doesn't move relative to the remaining nodes.
    void node_removed(DOM::Node const& node, GC::Ptr<DOM::Node> old_previous_sibling)
    {
        if (m_node_before_pointer.ptr() == &node)
            m_node_before_pointer = old_previous_sibling;
    }

    void all_children_removed()
    {
        m_node_before_pointer = nullptr;
        m_candidate = nullptr;
    }

    // If candidate is removed from the media element, or moved out of it, then set candidate to null.
    void node_left(DOM::Node const& node)
    {
        if (m_candidate.ptr() == &node)
            m_candidate = nullptr;
    }

private:
    bool is_current() const { return m_media_element->m_source_element_selector.ptr() == this; }

    void failed_with_elements()
    {
        // 9. Failed with elements: If candidate is not null, then queue a media element task given the media element to
        //    fire an event named error at candidate.
        // NB: The steps after this one run in that same task (see the FIXME below), so it's queued even when candidate
        //     is null, and checks candidate when it runs.
        m_media_element->queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& selector, HTMLMediaElement&) {
            // A later load replaced this selector, and that selection decides what loads now.
            if (!selector.is_current())
                return;

            if (selector.m_candidate)
                selector.m_candidate->dispatch_event(DOM::Event::create(HTML::relevant_global_object(*selector.m_candidate), HTML::EventNames::error));

            // NB: An error listener that invoked the load algorithm (by setting src, e.g.) aborted this selection.
            if (!selector.is_current())
                return;

            // NB: An error listener can also adopt the element into a document that isn't fully active, where nothing can
            //     be fetched. So go on from a media element task instead, which waits until the element is back in a
            //     fully active document.
            if (!selector.m_media_element->document().is_fully_active()) {
                selector.m_media_element->queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(selector), [](auto& selector, HTMLMediaElement&) {
                    if (selector.is_current())
                        selector.continue_after_failure();
                }));
                return;
            }

            selector.continue_after_failure();
        }));
    }

    void continue_after_failure()
    {
        // 10. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm until
        //     the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked with ⌛.)
        // FIXME: Also run the next steps within this task, instead of waiting for a stable state.
        //        This seems to match the intent in https://github.com/whatwg/html/issues/2882#issuecomment-1108531815.
        //        Update this if the spec is clarified in regard to this step.

        // 11. ⌛ Forget the media element's media-resource-specific tracks.
        m_media_element->forget_media_resource_specific_tracks();

        find_next_candidate();
    }

    GC::Ptr<DOM::Node> node_after(GC::Ptr<DOM::Node> node_before_pointer) const
    {
        return node_before_pointer ? node_before_pointer->next_sibling() : m_media_element->first_child();
    }

    void find_next_candidate()
    {
        // 12. ⌛ Find next candidate: Let candidate be null.
        GC::Ptr<HTMLSourceElement> candidate;

        while (!candidate) {
            // 13. ⌛ Search loop: If the node after pointer is the end of the list, then jump to the waiting step below.
            auto node_after_pointer = node_after(m_node_before_pointer);
            if (!node_after_pointer) {
                waiting();
                return;
            }

            // 14. ⌛ If the node after pointer is a source element, let candidate be that element.
            candidate = as_if<HTMLSourceElement>(*node_after_pointer);

            // 15. ⌛ Advance pointer so that the node before pointer is now the node that was after pointer, and the node
            //     after pointer is the node after the node that used to be after pointer, if any.
            m_node_before_pointer = node_after_pointer;

            // 16. ⌛ If candidate is null, jump back to the search loop step. Otherwise, jump back to the process candidate step.
        }

        m_candidate = *candidate;
        process_candidate();
    }

    void waiting()
    {
        // 17. ⌛ Waiting: Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
        m_media_element->set_network_state(HTMLMediaElement::NetworkState::NoSource);

        // 18. ⌛ Set the element's show poster flag to true.
        m_media_element->set_show_poster(true);

        // 19. ⌛ Queue a media element task given the media element to set the element's delaying-the-load-event flag
        //     to false. This stops delaying the load event.
        // NB: Only if this same wait still goes on when the task runs: Once it ends, the fetch it went on to start
        //     delays the load event, and a later wait queues a task of its own.
        auto wait = ++m_wait_count;
        m_media_element->queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(*this, wait), [](auto& selector, auto wait, HTMLMediaElement&) {
            if (selector.is_current() && selector.m_waiting && selector.m_wait_count == wait)
                selector.m_media_element->set_delaying_the_load_event(false);
        }));

        // 20. End the synchronous section, continuing the remaining steps in parallel.

        // 21. Wait until the node after pointer is a node other than the end of the list. (This step might wait forever.)
        wait_for_next_candidate();
    }

    void wait_for_next_candidate()
    {
        // NOTE: If there isn't another candidate to check, we implement the "waiting" step by returning until the media
        //       element's children have changed.
        if (!node_after(m_node_before_pointer)) {
            m_waiting = true;
            return;
        }

        m_waiting = false;

        // FIXME: 22. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm until
        //            the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked with ⌛.)

        // 23. ⌛ Set the element's delaying-the-load-event flag back to true (this delays the load event again, in case
        //     it hasn't been fired yet).
        m_media_element->set_delaying_the_load_event(true);

        // 24. ⌛ Set the networkState back to NETWORK_LOADING.
        m_media_element->set_network_state(HTMLMediaElement::NetworkState::Loading);

        // 25. ⌛ Jump back to the find next candidate step above.
        find_next_candidate();
    }

    GC::Ref<HTMLMediaElement> m_media_element;
    GC::Ptr<HTMLSourceElement> m_candidate;
    bool m_waiting { false };
    u64 m_wait_count { 0 };
    GC::Ptr<DOM::Node> m_node_before_pointer;
};

GC_DEFINE_ALLOCATOR(SourceElementSelector);

void HTMLMediaElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    if (m_source_element_selector) {
        if (metadata.type == ChildrenChangedMetadata::Type::Removal) {
            m_source_element_selector->node_removed(*metadata.node, metadata.old_previous_sibling);
            m_source_element_selector->node_left(*metadata.node);
        } else if (metadata.type == ChildrenChangedMetadata::Type::AllChildrenRemoved)
            m_source_element_selector->all_children_removed();
        m_source_element_selector->process_next_candidate();
    }
}

void HTMLMediaElement::child_moved_out(DOM::Node const& child, GC::Ptr<DOM::Node> old_previous_sibling)
{
    if (!m_source_element_selector)
        return;
    m_source_element_selector->node_removed(child, old_previous_sibling);
    // NB: A child moved within this element is still in it, so it stays the candidate.
    if (child.parent() != this)
        m_source_element_selector->node_left(child);
    m_source_element_selector->process_next_candidate();
}

void HTMLMediaElement::child_moved_in()
{
    if (m_source_element_selector)
        m_source_element_selector->process_next_candidate();
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
void HTMLMediaElement::select_resource()
{
    m_current_resource_selection_is_explicit = false;
    select_resource_for_current_load();
}

void HTMLMediaElement::select_resource_for_current_load()
{
    // 1. Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(NetworkState::NoSource);

    // 2. Set the element's show poster flag to true.
    set_show_poster(true);

    // 3. Set the media element's delaying-the-load-event flag to true (this delays the load event).
    set_delaying_the_load_event(true);

    // 4. Await a stable state, allowing the task that invoked this algorithm to continue. The synchronous section consists of all the remaining
    // steps of this algorithm until the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked with ⌛.)

    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        // FIXME: 5. ⌛ If the media element's blocked-on-parser flag is false, then populate the list of pending text tracks.

        Optional<SelectMode> mode;
        GC::Ptr<HTMLSourceElement> candidate;

        // 6. ⌛ If the media element has an assigned media provider object, then let mode be object.
        if (!self.m_assigned_media_provider_object.has<Empty>()) {
            mode = SelectMode::Object;
        }
        // ⌛ Otherwise, if the media element has no assigned media provider object but has a src attribute, then let mode be attribute.
        else if (self.has_attribute(HTML::AttributeNames::src)) {
            mode = SelectMode::Attribute;
        }
        // ⌛ Otherwise, if the media element does not have an assigned media provider object and does not have a src attribute, but does have
        // a source element child, then let mode be children and let candidate be the first such source element child in tree order.
        else if (auto* source_element = self.first_child_of_type<HTMLSourceElement>()) {
            mode = SelectMode::Children;
            candidate = source_element;
        }
        // ⌛ Otherwise the media element has no assigned media provider object and has neither a src attribute nor a source element child:
        else {
            // 1. ⌛ Set the networkState to NETWORK_EMPTY.
            self.set_network_state(NetworkState::Empty);

            // 2. ⌛ Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
            self.set_delaying_the_load_event(false);

            // 3. End the synchronous section and return.
            return;
        }

        // 7. ⌛ Set the media element's networkState to NETWORK_LOADING.
        self.set_network_state(NetworkState::Loading);

        // 8. ⌛ Queue a media element task given the media element to fire an event named loadstart at the media element.
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::loadstart));
        }));

        // 9. Run the appropriate steps from the following list:
        switch (*mode) {
        // -> If mode is object
        case SelectMode::Object: {
            auto failed_with_media_provider = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { self }), [](auto& weak_self, Utf16String error_message) {
                if (!weak_self)
                    return;
                auto& self = *weak_self;

                // 4. Failed with media provider: Reaching this step indicates that the media resource failed to load. Take pending play promises and queue
                //    a media element task given the media element to run the dedicated media source failure steps with the result.
                self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(error_message)), [](auto& error_message, HTMLMediaElement& self) {
                    auto promises = self.take_pending_play_promises();
                    self.handle_media_source_failure(promises, move(error_message));
                }));

                // 5. Wait for the task queued by the previous step to have executed.
                // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
            });

            // 1. ⌛ Set the currentSrc attribute to the empty string.
            self.m_current_src = {};

            // 2. End the synchronous section, continuing the remaining steps in parallel.

            // 3. Run the resource fetch algorithm with the assigned media provider object. If that algorithm returns without aborting this one,
            //    then the load failed.
            VERIFY(!self.m_assigned_media_provider_object.has<Empty>());
            self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(failed_with_media_provider), [](auto& failed_with_media_provider, HTMLMediaElement& self) {
                self.load_local_resource(self.m_assigned_media_provider_object, failed_with_media_provider);
            }));

            // 6. Return. The element won't attempt to load another resource until this algorithm is triggered again.
            return;
        }

        // -> If mode is attribute
        case SelectMode::Attribute: {
            auto failed_with_attribute = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { self }), [](auto& weak_self, Utf16String error_message) {
                if (!weak_self)
                    return;
                auto& self = *weak_self;

                // 6. Failed with attribute: Reaching this step indicates that the media resource failed to load or that the given URL could not be parsed. Take
                //    pending play promises and queue a media element task given the media element to run the dedicated media source failure steps with the result.
                self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(error_message)), [](auto& error_message, HTMLMediaElement& self) {
                    auto promises = self.take_pending_play_promises();
                    self.handle_media_source_failure(promises, move(error_message));
                }));

                // 7. Wait for the task queued by the previous step to have executed.
                // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
            });

            // 1. ⌛ If the src attribute's value is the empty string, then end the synchronous section, and jump down to the failed with attribute step below.
            auto source = self.attribute(HTML::AttributeNames::src).value_or({});
            if (source.is_empty()) {
                failed_with_attribute->function()("The 'src' attribute is empty"_utf16);
                return;
            }

            // 2. ⌛ Let urlRecord be the result of encoding-parsing a URL given the src attribute's value,
            //    relative to the media element's node document when the src attribute was last changed.
            auto url_record = self.document().encoding_parse_url(source);

            // 3. ⌛ If urlRecord is not failure, then set the currentSrc attribute to the result of applying the URL serializer to urlRecord.
            if (url_record.has_value())
                self.m_current_src = utf16_string_from_url_ascii(url_record->serialize());

            // 4. End the synchronous section, continuing the remaining steps in parallel.

            // 5. If urlRecord was obtained successfully, run the resource fetch algorithm with urlRecord. If that algorithm returns without aborting this one,
            //    then the load failed.
            self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(url_record), failed_with_attribute), [](auto& url_record, auto& failed_with_attribute, HTMLMediaElement& self) {
                if (url_record.has_value()) {
                    self.load_url_resource(*url_record, failed_with_attribute);
                    return;
                }
            }));

            // 8. Return. The element won't attempt to load another resource until this algorithm is triggered again.
            return;
        }

        // -> Otherwise (mode is children)
        case SelectMode::Children:
            VERIFY(candidate);

            // 1. ⌛ Let pointer be a position defined by two adjacent nodes in the media element's child list, treating the start of the list (before the
            //    first child in the list, if any) and end of the list (after the last child in the list, if any) as nodes in their own right. One node is
            //    the node before pointer, and the other node is the node after pointer. Initially, let pointer be the position between the candidate node
            //    and the next node, if there are any, or the end of the list, if it is the last node.
            //
            //    As nodes are inserted and removed into the media element, pointer must be updated as follows:
            //
            //    If a new node is inserted between the two nodes that define pointer
            //        Let pointer be the point between the node before pointer and the new node. In other words, insertions at pointer go after pointer.
            //    If the node before pointer is removed
            //        Let pointer be the point between the node after pointer and the node before the node after pointer. In other words, pointer doesn't
            //        move relative to the remaining nodes.
            //    If the node after pointer is removed
            //        Let pointer be the point between the node before pointer and the node after the node before pointer. Just as with the previous case,
            //        pointer doesn't move relative to the remaining nodes.
            //    Other changes don't affect pointer.

            // NOTE: We do not bother with maintaining this pointer. We inspect the DOM tree on the fly, rather than dealing
            //       with the headache of auto-updating this pointer as the DOM changes.

            self.m_source_element_selector = GC::Heap::the().allocate<SourceElementSelector>(self, *candidate);
            self.m_source_element_selector->process_candidate();

            break;
        }
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::load_url_resource(URL::URL const& url_record, GC::Ref<GC::Function<void(Utf16String)>> failure_callback)
{
    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // NB: We invoke load_local_resource() directly when a media provider object is being loaded.

    //    Otherwise:
    // AD-HOC: Skip these steps if the URL has no blob URL entry. Otherwise, we'll access a nonexistent
    //         blob URL entry below.
    if (auto blob_url_entry = FileAPI::blob_url_entry_in_the_user_agent_store(document().page(), url_record); blob_url_entry.has_value()) {
        // 1. Let isTopLevelSelfFetch be false.
        auto is_top_level_self_fetch = false;
        // 2. Let settingsObject be the media element's node document's relevant settings object.
        auto& settings_object = document().relevant_settings_object();
        // 3. Let global be the media element's node document's relevant global object.
        auto const* global_window = window_from_global_object(relevant_global_object(document()));
        // 4. If all of the following conditions are true:
        if (
            // global is a Window object;
            global_window != nullptr &&
            // global's navigable is not null;
            global_window->navigable() != nullptr &&
            // global's navigable's parent is null; and
            global_window->navigable()->parent() == nullptr &&
            // settingsObject's creation URL equals the URL record,
            settings_object.creation_url == url_record) {
            // then set isTopLevelSelfFetch to true.
            is_top_level_self_fetch = true;
        }

        // 5. Let stringOrEnvironment be "top-level-self-fetch" if isTopLevelSelfFetch is true; otherwise settingsObject.
        // AD-HOC: settingsObject is given as its storage key for non-storage purposes, the only part of it that
        //         obtaining a blob object reads.
        auto string_or_environment = [&] -> Variant<StorageAPI::StorageKey, FileAPI::TopLevelSelfFetch> {
            if (is_top_level_self_fetch)
                return FileAPI::TopLevelSelfFetch();
            return StorageAPI::obtain_a_storage_key_for_non_storage_purposes(settings_object);
        }();

        // 6. Let object be the result of obtaining a blob object using the URL record's blob URL entry and stringOrEnvironment.
        auto object = FileAPI::obtain_a_blob_object(*blob_url_entry, string_or_environment);
        // 7. If object is a media provider object,
        if (object.has_value() && object->has<FileAPI::SerializedBlobURLEntry::MediaSource>()) {
            // then set mode to local.

            // NB: The subsequent steps for local resources are contained in load_local_resource().
            // NB: A MediaSource is only usable from the process that created it.
            auto blob_entry = FileAPI::local_blob_url_entry(url_record);
            if (!blob_entry.has_value()) {
                failure_callback->function()(u"Media provider object was created by another process"_utf16);
                return;
            }
            load_local_resource(blob_entry->object.get<GC::Ref<MediaSourceExtensions::MediaSource>>(), failure_callback);
            return;
        }
    }

    // This is only reached via a media element task which is only processed once the document is fully active.
    // The observer callbacks that stop/restart the fetch depend on this invariant, so ensure it here.
    VERIFY(document().is_fully_active());

    m_remote_fetch_data = make<RemoteFetchData>();
    m_remote_fetch_data->url_record = url_record;
    m_remote_fetch_data->stream = MediaClient::RemoteMediaStream::create();
    m_remote_fetch_data->stream->set_data_request_callback(GC::weak_callback(*this, [](auto& self, Optional<u64> offset) {
        self.handle_data_request(offset);
    }));
    m_remote_fetch_data->failure_callback = failure_callback;

    // AD-HOC: If the poster is cleared, that means we've started playing or seeked, so continue the download.
    m_remote_fetch_data->may_suspend_after_first_frame = m_show_poster;

    load_remote_resource(EntireResource {});
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
bool HTMLMediaElement::preload_attribute_is_in_none_state() const
{
    auto preload = attribute(HTML::AttributeNames::preload);
    return preload.has_value() && preload->equals_ignoring_ascii_case(u"none"sv);
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
bool HTMLMediaElement::preload_attribute_is_in_automatic_state() const
{
    // The attribute's empty value default is the Automatic state.
    // NB: The missing value default and invalid value default are the Metadata state, as the spec suggests.
    auto preload = attribute(HTML::AttributeNames::preload);
    return preload.has_value() && (preload->is_empty() || preload->equals_ignoring_ascii_case(u"auto"sv));
}

bool HTMLMediaElement::should_suspend_the_download() const
{
    if (!m_remote_fetch_data || m_remote_fetch_data->resource_was_complete || m_error)
        return false;

    // NB: Once the media has been played, seeked or had its tracks changed, it is likely to be played again, so we
    //     keep fetching for the rest of the load. Gecko and Blink do the same.
    if (!m_remote_fetch_data->may_suspend_after_first_frame)
        return false;

    // NB: The Metadata state hints that fetching the resource metadata, and maybe even the first few frames, is
    //     reasonable. Once something made us fetch in the None state anyway, the same amount is enough there too.
    if (preload_attribute_is_in_automatic_state())
        return false;

    // NB: A media element that is playing, seeking or about to autoplay needs data regardless of the hint. As with the
    //     None state, autoplay that isn't allowed to play doesn't keep the download going.
    if (!paused() || seeking())
        return false;
    if (is_eligible_for_autoplay() && is_allowed_to_play())
        return false;

    return m_ready_state >= ReadyState::HaveCurrentData;
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::update_download_suspension()
{
    if (!m_remote_fetch_data)
        return;

    auto should_suspend = should_suspend_the_download();
    if (m_remote_fetch_data->download_is_suspended == should_suspend)
        return;
    m_remote_fetch_data->download_is_suspended = should_suspend;

    // NB: The stream lets any reads that are waiting finish before it stops the fetch, and when the download resumes,
    //     it fetches what reads are waiting on. An inactive document's stream stays idle until it becomes active.
    if (document().is_fully_active())
        m_remote_fetch_data->stream->set_may_idle(should_suspend);

    // NB: When the download resumes, processing the next media data sets the networkState back to NETWORK_LOADING.
    if (!should_suspend)
        return;

    // When a media element's download has been suspended, the user agent must queue a media element task given the
    // media element to set the networkState to NETWORK_IDLE and fire an event named suspend at the element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(m_remote_fetch_data->id), [](auto& fetch_data_id, HTMLMediaElement& self) {
        if (!self.m_remote_fetch_data || self.m_remote_fetch_data->id != fetch_data_id || !self.m_remote_fetch_data->download_is_suspended)
            return;
        self.set_network_state(NetworkState::Idle);
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::suspend));
    }));

    // NB: The spec also stops delaying the load event when a download is suspended, but we only suspend at
    //     HAVE_CURRENT_DATA, and reaching that state already stopped delaying it.
}

void HTMLMediaElement::stop_suspending_the_download_after_first_frame()
{
    if (!m_remote_fetch_data)
        return;
    m_remote_fetch_data->may_suspend_after_first_frame = false;
    update_download_suspension();
}

void HTMLMediaElement::stop_suspending_the_download_after_a_track_change()
{
    // NB: The initial track selection happens before the first frame is available, and doesn't count as a change.
    if (m_ready_state < ReadyState::HaveCurrentData)
        return;
    stop_suspending_the_download_after_first_frame();
}

bool HTMLMediaElement::should_wait_for_an_implementation_defined_event_before_fetching_the_resource() const
{
    // INTEROP: This is not specified, but matches Chromium and Firefox. An explicit load() call requests that loading
    //          start, so do not run the optional preload=none deferral steps.
    if (m_current_resource_selection_is_explicit)
        return false;

    if (!preload_attribute_is_in_none_state())
        return false;

    if (!paused())
        return false;

    if (is_eligible_for_autoplay() && is_allowed_to_play())
        return false;

    return true;
}

void HTMLMediaElement::promote_current_resource_selection_to_explicit()
{
    m_current_resource_selection_is_explicit = true;
}

void HTMLMediaElement::wait_for_an_implementation_defined_event_before_fetching_the_resource(u32 fetch_generation)
{
    m_waiting_for_an_implementation_defined_event_to_fetch_the_resource = true;

    // 1. Set the networkState to NETWORK_IDLE.
    set_network_state(NetworkState::Idle);

    // 2. Queue a media element task given the media element to fire an event named suspend at the element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(fetch_generation), [](auto& fetch_generation, HTMLMediaElement& self) {
        if (fetch_generation != self.m_current_fetch_generation
            || !self.m_waiting_for_an_implementation_defined_event_to_fetch_the_resource) {
            return;
        }
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::suspend));
    }));

    // 3. Queue a media element task given the media element to set the element's delaying-the-load-event flag to false. This stops delaying
    //    the load event.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(fetch_generation), [](auto& fetch_generation, HTMLMediaElement& self) {
        if (fetch_generation != self.m_current_fetch_generation
            || !self.m_waiting_for_an_implementation_defined_event_to_fetch_the_resource) {
            return;
        }
        self.set_delaying_the_load_event(false);
    }));

    // 4. Wait for the task to be run.
    // 5. Wait for an implementation-defined event (e.g., the user requesting that the media element begin playback).
    // NB: Step 4 is implemented by letting the media element task queued above clear the load event delayer. Step 5 is
    //     represented by m_waiting_for_an_implementation_defined_event_to_fetch_the_resource; the callers of
    //     continue_fetching_the_resource_after_an_implementation_defined_event() provide our implementation-defined events.
}

void HTMLMediaElement::continue_fetching_the_resource_after_an_implementation_defined_event()
{
    if (!m_waiting_for_an_implementation_defined_event_to_fetch_the_resource)
        return;

    VERIFY(m_remote_fetch_data);
    m_waiting_for_an_implementation_defined_event_to_fetch_the_resource = false;

    // 6. Set the element's delaying-the-load-event flag back to true (this delays the load event again, in case it hasn't been fired yet).
    if (document().readiness() != DocumentReadyState::Complete)
        set_delaying_the_load_event(true);

    // 7. Set the networkState to NETWORK_LOADING.
    set_network_state(NetworkState::Loading);

    run_remote_mode_resource_fetch_steps(EntireResource {}, ++m_current_fetch_generation);
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::load_remote_resource(ByteRange const& byte_range)
{
    auto fetch_generation = ++m_current_fetch_generation;

    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // 3. If mode is remote, then let the current media resource be the resource given by the URL record passed to this
    //    algorithm; otherwise, let the current media resource be the resource given by the media provider object.
    //    Either way, the current media resource is now the element's media resource.
    // NB: Mode is already determined to be remote, so only the "mode is remote" steps apply.

    // FIXME: 4. Remove all media-resource-specific text tracks from the media element's list of pending text tracks, if any.

    // 5. Run the appropriate steps from the following list:
    // -> If mode is remote
    {
        // 1. Optionally, run the following substeps. This is the expected behavior if the user agent intends to not attempt to fetch the resource until
        //    the user requests it explicitly (e.g. as a way to implement the preload attribute's none keyword).
        if (should_wait_for_an_implementation_defined_event_before_fetching_the_resource()) {
            wait_for_an_implementation_defined_event_before_fetching_the_resource(fetch_generation);
            return;
        }

        run_remote_mode_resource_fetch_steps(byte_range, fetch_generation);
    }
}

void HTMLMediaElement::run_remote_mode_resource_fetch_steps(ByteRange byte_range, u32 fetch_generation)
{
    auto& realm = HTML::relevant_realm(*this);

    auto const& url_record = m_remote_fetch_data->url_record;

    if (!m_playback_manager)
        set_up_playback_manager_for_remote();

    // 2. Let destination be "audio" if the media element is an audio element, or "video" otherwise.
    auto destination = is<HTMLAudioElement>(*this)
        ? Fetch::Infrastructure::Request::Destination::Audio
        : Fetch::Infrastructure::Request::Destination::Video;

    // 3. Let request be the result of creating a potential-CORS request given current media resource's URL record, destination, and the current state
    //    of the media element's crossorigin content attribute.
    auto request = create_potential_CORS_request(url_record, destination, m_crossorigin);

    // 4. Set request's client to the media element's node document's relevant settings object.
    request->set_client(document().relevant_settings_object().address());

    // 5. Set request's initiator type to destination.
    request->set_initiator_type(destination == Fetch::Infrastructure::Request::Destination::Audio
            ? Fetch::Infrastructure::Request::InitiatorType::Audio
            : Fetch::Infrastructure::Request::InitiatorType::Video);

    // 6. Let byteRange, which is "entire resource" or a (number, number or "until end") tuple, be the byte range required to satisfy missing data in
    //    media data. This value is implementation-defined and may rely on codec, network conditions or other heuristics. The user-agent may determine
    //    to fetch the resource in full, in which case byteRange would be "entire resource", to fetch from a byte offset until the end, in which case
    //    byteRange would be (number, "until end"), or to fetch a range between two byte offsets, in which case byteRange would be a (number, number)
    //    tuple representing the two offsets.
    // NB: byte_range is passed as a parameter.

    // 7. If byteRange is not "entire resource", then:
    m_remote_fetch_data->offset = 0;

    if (!byte_range.has<EntireResource>()) {
        // 1. If byteRange[1] is "until end", then add a range header to request given byteRange[0].
        if (byte_range.has<UntilEnd>()) {
            auto const& range = byte_range.get<UntilEnd>();
            request->add_range_header(range.first, {});
            m_remote_fetch_data->offset = range.first;
        } else {
            // 2. Otherwise, add a range header to request given byteRange[0] and byteRange[1].
            // NB: We don't currently have any need to request a range with a delimited end.
            VERIFY_NOT_REACHED();
        }
    }

    // 8. Fetch request, with processResponse set to the following steps given response response:
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };

    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak(*this), move(byte_range), fetch_generation), [](auto& weak_self, auto& byte_range, auto& fetch_generation, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        if (!weak_self)
            return;
        GC::Ref self = *weak_self;
        auto& fetch_data = self->m_remote_fetch_data;

        auto response_is_cors_cross_origin = response->is_cors_cross_origin();

        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        response = response->unsafe_response();

        // 1. Let global be the media element's node document's relevant global object.
        auto& global = HTML::relevant_realm(*self).global_object();

        if (auto accept_ranges = response->header_list()->extract_header_list_values("Accept-Ranges"sv); accept_ranges.template has<Vector<ByteString>>())
            fetch_data->accepts_byte_ranges = accept_ranges.template get<Vector<ByteString>>().contains([](auto const& units) { return units == "bytes"sv; });

        // 4. If the result of verifying response given the current media resource and byteRange is false, then abort these steps.
        // NOTE: We do this step before creating the updateMedia task so that we can invoke the failure callback.
        auto maybe_verify_response_failure = self->verify_response_or_get_failure_reason(response, byte_range);
        if (maybe_verify_response_failure.has_value()) {
            // NB: A response to a range fetch that a later one has replaced has nothing left to report.
            if (fetch_generation != self->m_current_fetch_generation)
                return;

            // -> If the media data cannot be fetched at all, due to network errors, causing the user agent to give up trying to
            //    fetch the resource
            if (self->m_ready_state == ReadyState::HaveNothing) {
                fetch_data->stream->close();
                fetch_data->failure_callback->function()(maybe_verify_response_failure.release_value());
                return;
            }

            // -> If the connection is interrupted after some media data has been received, causing the user agent to give up trying
            //    to fetch the resource
            // NB: Once readyState is past HAVE_NOTHING, a failed response answers a refetch the playback manager asked
            //     for. So it's a fatal network error, not a candidate to fail over from. Gecko/WebKit/Blink do so too.
            self->queue_interrupted_fetch_steps();
            return;
        }

        // 2. Let updateMedia be to queue a media element task given the media element to run the first appropriate steps from the media data processing
        //    steps list below. (A new task is used for this so that the work described below occurs relative to the appropriate media element event task
        //    source rather than using the networking task source.)
        auto update_media = GC::create_function(self->heap(), GC::captures(GC::Weak(self), fetch_generation, response_is_cors_cross_origin), [](auto& weak_self, auto& fetch_generation, auto& response_is_cors_cross_origin, ByteBuffer media_data) {
            if (!weak_self)
                return;
            if (fetch_generation != weak_self->m_current_fetch_generation)
                return;
            auto& fetch_data = weak_self->m_remote_fetch_data;

            // 6. Update the media data with the contents of response's unsafe response obtained in this fashion. response can be CORS-same-origin or
            //    CORS-cross-origin; this affects whether subtitles referenced in the media data are exposed in the API and, for video elements, whether
            //    a canvas gets tainted when the video is drawn on it.
            if (response_is_cors_cross_origin)
                weak_self->m_media_data_is_cors_cross_origin = true;
            fetch_data->stream->add_chunk_at(fetch_data->offset, media_data.bytes());
            fetch_data->offset += media_data.size();

            weak_self->queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.process_media_data(FetchingStatus::Ongoing);
            }));
        });

        // 3. Let processEndOfMedia be the following step: If the fetching process has completes without errors, including decoding the media data,
        //    and if all of the data is available to the user agent without network access, then, the user agent must move on to the final step below.
        //    This might never happen, e.g. when streaming an infinite resource such as web radio, or if the resource is longer than the user agent's
        //    ability to cache data.
        auto process_end_of_media = GC::create_function(self->heap(), GC::captures(GC::Weak(self), fetch_generation), [](auto& weak_self, auto& fetch_generation) {
            if (!weak_self)
                return;
            if (fetch_generation != weak_self->m_current_fetch_generation)
                return;

            weak_self->m_remote_fetch_data->fetch_controller = nullptr;
            weak_self->m_remote_fetch_data->stream->close();
        });

        // 5. Otherwise, incrementally read response's body given updateMedia, processEndOfMedia, an empty algorithm, and global.

        // AD-HOC: We need to pass a non-empty error algorithm in order to invoke the requisite steps.
        auto process_body_error = GC::create_function(self->heap(), GC::captures(GC::Weak(self), fetch_generation), [](auto& weak_self, auto& fetch_generation, JS::Value) {
            if (!weak_self)
                return;
            if (fetch_generation != weak_self->m_current_fetch_generation)
                return;

            weak_self->queue_interrupted_fetch_steps();
        });

        // AD-HOC: A response with a null body status (204, 205, 304) has nothing to read, so treat the resource as
        //         complete with no content, so that it fails to parse metadata.
        if (!response->body()) {
            process_end_of_media->function()();
            return;
        }

        response->body()->incrementally_read(HTML::relevant_realm(*self), update_media, process_end_of_media, process_body_error, GC::Ref { global });
    });

    m_remote_fetch_data->fetch_controller = Fetch::Fetching::fetch(realm, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::load_local_resource(MediaProvider const& media_provider, GC::Ref<GC::Function<void(Utf16String)>> failure_callback)
{
    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // 3. If mode is remote, then let the current media resource be the resource given by the URL record passed to this
    //    algorithm; otherwise, let the current media resource be the resource given by the media provider object.
    //    Either way, the current media resource is now the element's media resource.
    // NB: The mode is already determined to be local, so only the "mode is local" steps apply.

    // FIXME: 4. Remove all media-resource-specific text tracks from the media element's list of pending text tracks, if any.

    // 5. Run the appropriate steps from the following list:
    //    -> If mode is remote
    //    -> Otherwise (mode is local)

    // https://w3c.github.io/media-source/#mediasource-attach
    // At the beginning of the "Otherwise (mode is local)" section of the resource fetch algorithm,
    // execute the additional steps, below.

    media_provider.visit(
        // 1. If the resource fetch algorithm was invoked with a media provider object that is a MediaSource object, a
        //    MediaSourceHandle object or a URL record whose object is a MediaSource object, then:
        [&](GC::Ref<MediaSourceExtensions::MediaSource> media_source) {
            // FIXME: -> If the media provider object is a URL record whose object is a MediaSource that was constructed in
            //           a DedicatedWorkerGlobalScope, such as would occur if attempting to use a MediaSource object URL
            //           from a DedicatedWorkerGlobalScope MediaSource
            //               Run the "If the media data cannot be fetched at all, due to network errors, causing the user
            //               agent to give up trying to fetch the resource" steps of the resource fetch algorithm's media
            //               data processing steps list.

            // FIXME: -> If the media provider object is a MediaSourceHandle whose [[Detached]] internal slot is true
            //               Run the "If the media data cannot be fetched at all, due to network errors, causing the user
            //               agent to give up trying to fetch the resource" steps of the resource fetch algorithm's media
            //               data processing steps list.

            // FIXME: -> If the media provider object is a MediaSourceHandle whose underlying MediaSource's [[has ever been
            //           attached]] internal slot is true
            //               Run the "If the media data cannot be fetched at all, due to network errors, causing the user
            //               agent to give up trying to fetch the resource" steps of the resource fetch algorithm's media
            //               data processing steps list.

            // -> If readyState is NOT set to "closed"
            if (!media_source->ready_state_is_closed()) {
                // Run the "If the media data cannot be fetched at all, due to network errors, causing the user agent to
                // give up trying to fetch the resource" steps of the resource fetch algorithm's media data processing
                // steps list.
                failure_callback->function()("MediaSource is not closed"_utf16);
            }
            // -> Otherwise
            else {
                // 1. Set the MediaSource's [[has ever been attached]] internal slot to true.
                media_source->set_has_ever_been_attached();

                // 2. Set the media element's delaying-the-load-event-flag to false.
                set_delaying_the_load_event(false);

                // FIXME: 3. If the MediaSource was constructed in a DedicatedWorkerGlobalScope, then setup worker
                //           attachment communication and open the MediaSource:
                //            1. Set [[channel with worker]] to be a new MessageChannel.
                //            2. Set [[port to worker]] to the port1 value of [[channel with worker]].
                //            3. Execute StructuredSerializeWithTransfer with the port2 of [[channel with worker]] as both
                //               the value and the sole member of the transferList, and let the result be serialized port2.
                //            4. Queue a task on the MediaSource's DedicatedWorkerGlobalScope that will
                //                1. Execute StructuredDeserializeWithTransfer with serialized port2 and
                //                   DedicatedWorkerGlobalScope's realm, and set [[port to main]] to be the resulting
                //                   deserialized clone of the transferred port2 value of [[channel with worker]].
                //                2. Set the readyState attribute to "open".
                //                3. Queue a task to fire an event named sourceopen at the MediaSource.

                // Otherwise, the MediaSource was constructed in a Window:
                // FIXME: 1. Set [[channel with worker]] null.
                //        2. Set [[port to worker]] null.
                //        3. Set [[port to main]] null.

                media_source->set_assigned_to_media_element({}, *this);
                m_attached_media_source = media_source;
                update_pending_activity();
                set_up_playback_manager_for_local(failure_callback);

                // 4. Set the readyState attribute to "open".
                // 5. Queue a task to fire an event named sourceopen at the MediaSource.
                media_source->set_ready_state_to_open_and_fire_sourceopen_event();

                // FIXME: 4. Continue the resource fetch algorithm by running the remaining "Otherwise (mode is local)"
                //           steps, with these requirements:
                //            1. Text in the resource fetch algorithm or the media data processing steps list that refers
                //               to "the download", "bytes received", or "whenever new data for the current media resource
                //               becomes available" refers to data passed in via appendBuffer().
                //            2. References to HTTP in the resource fetch algorithm and the media data processing steps
                //               list shall not apply because the HTMLMediaElement does not fetch media data via HTTP when
                //               a MediaSource is attached.

                // NB: Since we haven't created a RemoteFetchData instance and assigned it here, we won't do anything
                //     further with regard to the HTTP fetch. Data received, etc. is handled largely through
                //     the demuxers that our PlaybackManager is given.
            }
        },
        [&](GC::Ref<MediaCapture::MediaStream> stream) {
            // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
            // NB: The stream's tracks play through the playback manager like any other media, so that it keeps them in
            //     sync and the element's controls apply to them.
            m_playback_manager = document().page().client().create_media_playback_manager();
            m_playback_manager->set_is_live();
            m_has_enabled_preferred_audio_track = false;
            m_has_selected_preferred_video_track = false;

            m_playback_manager_failure_callback = GC::create_function(GC::Heap::the(), GC::captures(failure_callback), [](auto& failure_callback, Utf16String error_message) {
                failure_callback->function()(move(error_message));
            });
            listen_for_playback_manager_errors();
            m_playback_manager->on_playback_state_change = GC::weak_callback(*this, [](auto& self) {
                self.on_playback_manager_state_change();
            });
            m_playback_manager->on_seek_decided = GC::weak_callback(*this, [](auto& self, Media::SeekDecision decision) {
                self.on_playback_manager_seek_decided(decision);
            });
            m_playback_manager->on_playback_state_settled_change = GC::weak_callback(*this, [](auto& self) {
                self.update_pending_activity();
            });

            // NB: An audio element has ended playback once the stream is inaudible, and a video element once it is inactive.
            auto activity_of = is<HTMLAudioElement>(*this) ? MediaStreamPlayback::ActivityOf::AudioTracks : MediaStreamPlayback::ActivityOf::AnyTrack;
            m_media_stream_playback = MediaStreamPlayback::create(*m_playback_manager, stream, activity_of);
            m_media_stream_playback->on_track_added = GC::weak_callback(*this, [](auto& self, Media::Track const& track, Utf16String const& media_stream_track_id) {
                self.on_media_stream_track_added(track, media_stream_track_id);
            });
            m_media_stream_playback->on_track_removed = GC::weak_callback(*this, [](auto& self, u64 track_identifier) {
                self.on_media_stream_track_removed(track_identifier);
            });
            m_media_stream_playback->on_active_change = GC::weak_callback(*this, [](auto& self, bool active) {
                self.on_media_stream_active_change(active);
            });
            update_volume();
            m_playback_manager->start();

            m_media_stream_has_been_active = false;
            m_media_stream_became_inactive_since_play = false;
            // NB: A stream that has no track yet may never get one, so it doesn't hold up the document's load event, nor
            //     count as a load in progress.
            set_network_state(NetworkState::Idle);
            set_delaying_the_load_event(false);
            if (m_media_stream_playback->stream_is_active())
                on_media_stream_active_change(true);
        },
        [&](GC::Ref<FileAPI::Blob>) {
            // FIXME: Support File objects.
            failure_callback->function()("File objects are not supported"_utf16);
        },
        [](Empty) { });

    // The resource described by the current media resource, if any, contains the media data. It is
    // CORS-same-origin.
    //
    // If the current media resource is a raw data stream (e.g. from a File object), then to determine the
    // format of the media resource, the user agent must use the rules for sniffing audio and video
    // specifically. Otherwise, if the data stream is pre-decoded, then the format is the format given by the
    // relevant specification.
    //
    // Whenever new data for the current media resource becomes available, queue a media element task given the
    // media element to run the first appropriate steps from the media data processing steps list below.
    //
    // When the current media resource is permanently exhausted (e.g. all the bytes of a Blob have been processed),
    // if there were no decoding errors, then the user agent must move on to the final step below. This might never
    // happen, e.g. if the current media resource is a MediaStream.
}

// https://html.spec.whatwg.org/multipage/media.html#verify-a-media-response
Optional<Utf16String> HTMLMediaElement::verify_response_or_get_failure_reason(GC::Ref<Fetch::Infrastructure::ResponseView> response, ByteRange const& byte_range)
{
    // 1. If response is a network error, then return false.
    if (response->is_network_error()) {
        VERIFY(response->network_error_message().has_value());
        return Utf16String::from_utf8(*response->network_error_message());
    }

    auto set_expected_size_from_content_length = [&] {
        if (auto content_length = response->header_list()->extract_length(); content_length.has<u64>())
            m_remote_fetch_data->stream->set_expected_size(content_length.get<u64>());
    };

    // 2. If byteRange is "entire resource", then return true.
    if (byte_range.has<EntireResource>()) {
        set_expected_size_from_content_length();
        return {};
    }

    // 3. Let internalResponse be response's unsafe response.
    auto internal_response = response->unsafe_response();

    // 4. If internalResponse's status is 200, then return true.
    if (internal_response->status() == 200) {
        m_remote_fetch_data->offset = 0;
        set_expected_size_from_content_length();
        // NB: The server sent the entire resource for a range request, whatever its Accept-Ranges header says. So
        //     later requests for data wait for this fetch to reach it, rather than starting it over from the beginning.
        m_remote_fetch_data->accepts_byte_ranges = false;
        return {};
    }

    // 5. If internalResponse's status is not 206, then return false.
    if (internal_response->status() != 206)
        return Utf16String::formatted("Unexpected status code: {}", internal_response->status());

    // 6. If the result of extracting content-range values from internalResponse is failure, then return false.
    auto maybe_content_range = internal_response->header_list()->extract_content_range_values();
    if (!maybe_content_range.has<HTTP::HeaderList::ContentRangeValues>())
        return Utf16String::formatted("Failed to extract values from Content-Range: {}", internal_response->header_list()->get("Content-Range"sv));

    auto const& content_range = maybe_content_range.get<HTTP::HeaderList::ContentRangeValues>();

    // AD-HOC: The server chooses where its bytes land in the resource, so hold it to the range that was asked for.
    //         Otherwise a response could place bytes anywhere, including past the end of the representable resource.
    if (content_range.last_byte_pos < content_range.first_byte_pos)
        return Utf16String::formatted("Content-Range ends before it begins: {}", internal_response->header_list()->get("Content-Range"sv));
    if (content_range.complete_length.has_value() && content_range.last_byte_pos >= content_range.complete_length.value())
        return Utf16String::formatted("Content-Range extends past the complete length: {}", internal_response->header_list()->get("Content-Range"sv));
    if (content_range.first_byte_pos != byte_range.get<UntilEnd>().first)
        return Utf16String::formatted("Content-Range does not begin at the requested byte {}: {}", byte_range.get<UntilEnd>().first, internal_response->header_list()->get("Content-Range"sv));

    m_remote_fetch_data->offset = content_range.first_byte_pos;
    if (content_range.complete_length.has_value())
        m_remote_fetch_data->stream->set_expected_size(content_range.complete_length.value());

    return {};
}

bool HTMLMediaElement::should_hold_screen_wake_lock() const
{
    if (!is<HTMLVideoElement>(*this))
        return false;
    if (m_video_tracks->selected_index() < 0)
        return false;
    if (!m_audio_tracks->has_enabled_track())
        return false;
    if (document().hidden() && !is_picture_in_picture_element())
        return false;

    return potentially_playing();
}

void HTMLMediaElement::update_screen_wake_lock()
{
    if (should_hold_screen_wake_lock()) {
        if (!m_screen_wake_lock.has_value())
            m_screen_wake_lock.emplace(document().page());
        return;
    }

    m_screen_wake_lock.clear();
}

void HTMLMediaElement::handle_data_request(Optional<u64> offset)
{
    VERIFY(m_remote_fetch_data);

    if (m_error || m_remote_fetch_data->fetching_was_interrupted)
        return;

    auto& fetch_controller = m_remote_fetch_data->fetch_controller;

    if (!offset.has_value()) {
        if (fetch_controller) {
            fetch_controller->stop_fetch();
            fetch_controller = nullptr;
        }
        return;
    }

    if (!m_remote_fetch_data->accepts_byte_ranges) {
        if (!fetch_controller)
            load_remote_resource(EntireResource {});
        return;
    }

    if (fetch_controller) {
        fetch_controller->stop_fetch();
        fetch_controller = nullptr;
    }

    load_remote_resource(UntilEnd { *offset });
}

void HTMLMediaElement::set_audio_track_enabled(Badge<AudioTrack>, GC::Ptr<HTML::AudioTrack> audio_track, bool enabled)
{
    update_playback_of_audio_track(*audio_track, enabled);
}

void HTMLMediaElement::add_audio_track(AudioTrack& audio_track)
{
    m_audio_tracks->add_track(audio_track);
    if (audio_track.enabled())
        update_playback_of_audio_track(audio_track, true);
}

void HTMLMediaElement::remove_audio_track(AudioTrack& audio_track)
{
    if (m_audio_tracks->remove_track(audio_track) && audio_track.enabled())
        update_playback_of_audio_track(audio_track, false);
}

void HTMLMediaElement::update_playback_of_audio_track(AudioTrack const& audio_track, bool enabled)
{
    if (!m_playback_manager)
        return;

    if (m_playback_manager->audio_tracks().contains_slow(audio_track.track_in_playback_manager())) {
        if (enabled)
            m_playback_manager->enable_an_audio_track(audio_track.track_in_playback_manager());
        else
            m_playback_manager->disable_an_audio_track(audio_track.track_in_playback_manager());
        stop_suspending_the_download_after_a_track_change();
    }

    update_audio_play_state();
    update_screen_wake_lock();
}

Optional<Media::VideoSinkHandle> HTMLMediaElement::video_sink_handle() const
{
    if (!m_active_video_sink)
        return {};
    return m_active_video_sink->handle();
}

// https://html.spec.whatwg.org/multipage/media.html#media-data
bool HTMLMediaElement::media_data_is_cors_cross_origin() const
{
    // NB: Media data from a MediaSource or a MediaStream is provided by the page itself.
    return m_media_data_is_cors_cross_origin;
}

Optional<Compositing::CapturedVideoFrame> HTMLMediaElement::capture_current_video_frame() const
{
    if (!m_active_video_sink)
        return {};
    note_frame_captured();

    // NB: If the sink doesn't have an up-to-date frame, give it some time to catch up before capturing a stale or
    //     missing one instead. This blocks the main thread, so it must be bounded. After this initial wait, the
    //     sink will be kept ticking for a certain time, so subsequent captures won't block. Tests wait without a
    //     bound, so that a sink that never catches up times the test out rather than depending on load.
    static constexpr auto capture_catch_up_limit = AK::Duration::from_milliseconds(500);
    if (m_ready_state >= ReadyState::HaveCurrentData && !m_active_video_sink->frame_is_up_to_date()) {
        sync_video_sink_ticking();
        Optional<MonotonicTime> deadline;
        if (!Window::in_test_mode())
            deadline = MonotonicTime::now() + capture_catch_up_limit;
        m_active_video_sink->bring_frame_up_to_date(deadline);
    }
    return m_active_video_sink->capture_current_frame();
}

HTMLMediaElement::VideoFrameCounts HTMLMediaElement::video_frame_counts() const
{
    auto frame_counts = m_frame_counts_of_released_video_sinks;
    if (m_active_video_sink)
        frame_counts += m_active_video_sink->frame_counts();
    return frame_counts;
}

Optional<HTMLMediaElement::PresentedVideoFrame> HTMLMediaElement::hold_presented_video_frame_for_callbacks()
{
    if (!m_active_video_sink)
        return {};
    auto presented_frame = m_active_video_sink->hold_presented_frame_for_video_frame_callbacks();
    if (presented_frame.has_value())
        presented_frame->presented_frames += m_frame_counts_of_released_video_sinks.presented;
    return presented_frame;
}

void HTMLMediaElement::release_presented_video_frame_held_for_callbacks()
{
    if (m_active_video_sink)
        m_active_video_sink->release_frame_held_for_video_frame_callbacks();
}

void HTMLMediaElement::attach_selected_video_track_sink(Media::Track const& track)
{
    if (video_sink_handle().has_value())
        release_active_video_sink();
    auto handle = m_playback_manager->reserve_video_sink_handle(track);
    m_playback_manager->set_video_resize_handler(handle, GC::weak_callback(*this, [](auto& self, Gfx::Size<u32> size) {
        if (auto* video_element = as_if<HTMLVideoElement>(&self))
            video_element->set_intrinsic_video_dimensions(size);
    }));
    m_active_video_sink = make<ActiveVideoSink>(handle);
    m_video_sink_is_ticking = {};
    if (auto* video_element = as_if<HTMLVideoElement>(this))
        document().start_observing_video_viewport_intersection(*video_element);
    add_current_video_sink(handle);
    // NB: The input is not started until the sink's ticking state is decided, which a visible document does in the next
    //     rendering update.
    video_sink_ticking_inputs_changed();
    if (auto* video_element = as_if<HTMLVideoElement>(this))
        Painting::push_video_paint_facts(*video_element);
}

void HTMLMediaElement::add_current_video_sink(Media::VideoSinkHandle handle)
{
    VERIFY(m_active_video_sink);
    VERIFY(m_active_video_sink->handle() == handle);
    if (auto navigable = document().navigable(); navigable && navigable->has_compositor_context())
        m_active_video_sink->register_with(document().page().compositor_host());
}

void HTMLMediaElement::add_current_video_sink()
{
    if (auto handle = video_sink_handle(); handle.has_value())
        add_current_video_sink(*handle);
}

void HTMLMediaElement::detach_video_sink_edge()
{
    if (!m_active_video_sink)
        return;
    m_active_video_sink->unregister();
}

void HTMLMediaElement::release_active_video_sink()
{
    auto handle = video_sink_handle();
    if (m_active_video_sink)
        m_frame_counts_of_released_video_sinks += m_active_video_sink->frame_counts();
    m_active_video_sink.clear();
    if (m_playback_manager && handle.has_value())
        m_playback_manager->disable_video_sink_by_handle(*handle);
    if (auto* video_element = as_if<HTMLVideoElement>(this)) {
        document().stop_observing_video_viewport_intersection(*video_element);
        Painting::push_video_paint_facts(*video_element);
    }
}

void HTMLMediaElement::set_selected_video_track(Badge<VideoTrack>, GC::Ptr<HTML::VideoTrack> video_track)
{
    select_video_track(video_track);
}

void HTMLMediaElement::add_video_track(VideoTrack& video_track)
{
    m_video_tracks->add_track(video_track);
    if (!video_track.selected())
        return;
    // A SourceBuffer selects its first video track before the track is in this list, so another SourceBuffer's track
    // may be selected here already.
    video_track.unselect_the_other_tracks_in_the_media_element({});
    select_video_track(video_track);
}

void HTMLMediaElement::remove_video_track(VideoTrack& video_track)
{
    if (m_video_tracks->remove_track(video_track) && m_selected_video_track.ptr() == &video_track)
        select_video_track(nullptr);
}

void HTMLMediaElement::select_video_track(GC::Ptr<VideoTrack> video_track)
{
    if (!m_playback_manager)
        return;

    if (video_track && !m_playback_manager->video_tracks().contains_slow(video_track->track_in_playback_manager()))
        return;

    m_selected_video_track = video_track;
    stop_suspending_the_download_after_a_track_change();
    if (video_track) {
        attach_selected_video_track_sink(video_track->track_in_playback_manager());
        if (auto* video_element = as_if<HTMLVideoElement>(this)) {
            auto const& video_data = video_track->track_in_playback_manager().video_data();
            // NB: The size of a MediaStream's video is only known from its frames, which report it as they are shown.
            if (video_data.pixel_width != 0 && video_data.pixel_height != 0)
                video_element->set_intrinsic_video_dimensions(Gfx::Size<u32>(video_data.pixel_width, video_data.pixel_height));
        }
    } else {
        if (auto handle = video_sink_handle(); handle.has_value()) {
            release_active_video_sink();
            if (auto* video_element = as_if<HTMLVideoElement>(this))
                video_element->set_intrinsic_video_dimensions({});
        }
    }

    update_screen_wake_lock();
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:current-playback-position-13
void HTMLMediaElement::upon_current_playback_position_possibly_changed()
{
    if (!m_playback_manager)
        return;

    // Wait for the seek to complete before updating the timestamp, otherwise we'll display the timestamp from
    // before the seek when the user lets go of the left mouse button.
    if (seeking())
        return;

    auto current_position = current_playback_position();
    if (m_last_known_current_playback_position == current_position)
        return;

    auto is_first_observation = !m_last_known_current_playback_position.has_value();
    m_last_known_current_playback_position = current_position;
    if (is_first_observation)
        return;

    // When the current playback position of a media element changes (e.g. due to playback or seeking), the user agent
    // must run the time marches on steps. To support use cases that depend on the timing accuracy of cue event firing,
    // such as synchronizing captions with shot changes in a video, user agents should fire cue events as close as
    // possible to their position on the media timeline, and ideally within 20 milliseconds. If the current playback
    // position changes while the steps are running, then the user agent must wait for the steps to complete, and then
    // must immediately rerun the steps. These steps are thus run as often as possible or needed.
    // FIXME: Detect "the current playback position changes while the steps are running".
    time_marches_on();

    upon_has_ended_playback_possibly_changed();

    // AD-HOC: Run the SourceBuffer monitoring algorithm to update readyState based on buffered data relative to
    //         the current playback position. This satisfies the periodic buffer monitoring in MSE:
    //         https://w3c.github.io/media-source/#buffer-monitoring
    //         This is queued as a task to ensure that any tasks queued to fire events based on prior ready state
    //         changes occur before it is changed again.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        self.update_ready_state();
    }));
}

void HTMLMediaElement::start_or_stop_playback_position_update_timer()
{
    static constexpr int playback_position_update_interval_ms = 20;

    if (!m_playback_manager || !m_playback_manager->is_playing()) {
        if (m_playback_position_update_timer)
            m_playback_position_update_timer->stop();
        return;
    }

    if (!m_playback_position_update_timer) {
        m_playback_position_update_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(playback_position_update_interval_ms), GC::weak_callback(*this, [](auto& self) {
            self.upon_current_playback_position_possibly_changed();
        }));
    }
    if (!m_playback_position_update_timer->is_active())
        m_playback_position_update_timer->start();
}

void HTMLMediaElement::on_audio_track_added(Media::Track const& track)
{
    // 1. Create an AudioTrack object to represent the audio track.
    auto audio_track = AudioTrack::create(*this, track);

    // 2. Update the media element's audioTracks attribute's AudioTrackList object with the new AudioTrack object.
    m_audio_tracks->add_track(audio_track);

    // 3. Let enable be unknown.
    auto enable = TriState::Unknown;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of audio tracks to enable, or if
    //    the user agent has information that would facilitate the selection of specific audio tracks to improve the user's experience, then:
    //    if this audio track is one of the ones to enable, then set enable to true, otherwise, set enable to false.
    if (auto preferred_audio_track = m_playback_manager->preferred_audio_track(); preferred_audio_track.has_value()) {
        if (track == preferred_audio_track && !m_has_enabled_preferred_audio_track) {
            enable = TriState::True;
            m_has_enabled_preferred_audio_track = true;
        } else {
            enable = TriState::False;
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have an enabled audio track, then set enable to true, otherwise,
    //    set enable to false.
    if (enable == TriState::Unknown)
        enable = !m_audio_tracks->has_enabled_track() ? TriState::True : TriState::False;

    // 6. If enable is true, then enable this audio track, otherwise, do not enable this audio track.
    if (enable == TriState::True)
        audio_track->set_enabled(true);

    // 7. Fire an event named addtrack at this AudioTrackList object, using TrackEvent, with the track attribute initialized to the new AudioTrack object.
    auto event = create_track_event(relevant_realm(*this), EventNames::addtrack, audio_track);
    m_audio_tracks->dispatch_event(event);
}

void HTMLMediaElement::on_video_track_added(Media::Track const& track)
{
    // 1. Create a VideoTrack object to represent the video track.
    auto video_track = VideoTrack::create(*this, track);

    // 2. Update the media element's videoTracks attribute's VideoTrackList object with the new VideoTrack object.
    m_video_tracks->add_track(video_track);

    // 3. Let enable be unknown.
    auto enable = TriState::Unknown;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of video tracks to enable, or if
    //    the user agent has information that would facilitate the selection of specific video tracks to improve the user's experience, then:
    //    if this video track is the first such video track, then set enable to true, otherwise, set enable to false.
    if (auto preferred_video_track = m_playback_manager->preferred_video_track(); preferred_video_track.has_value()) {
        if (track == preferred_video_track && !m_has_selected_preferred_video_track) {
            enable = TriState::True;
            m_has_selected_preferred_video_track = true;
        } else {
            enable = TriState::False;
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have a selected video track, then set enable to true, otherwise, set
    //    enable to false.
    if (enable == TriState::Unknown)
        enable = m_video_tracks->selected_index() == -1 ? TriState::True : TriState::False;

    // 6. If enable is true, then select this track and unselect any previously selected video tracks, otherwise, do not select this video track.
    //    If other tracks are unselected, then a change event will be fired.
    if (enable == TriState::True)
        video_track->set_selected(true);

    // 7. Fire an event named addtrack at this VideoTrackList object, using TrackEvent, with the track attribute initialized to the new VideoTrack object.
    auto event = create_track_event(relevant_realm(*this), HTML::EventNames::addtrack, video_track);
    m_video_tracks->dispatch_event(event);
}

// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
void HTMLMediaElement::on_media_stream_track_added(Media::Track const& track, Utf16String const& media_stream_track_id)
{
    if (!m_playback_manager || !m_media_stream_playback)
        return;

    // Whenever an AudioTrack or a VideoTrack is created, the id and label attributes must be initialized to the
    // corresponding attributes of the MediaStreamTrack, the kind attribute must be initialized to "main" and the
    // language attribute to the empty string.
    // NB: The label and kind are the playback's track's already.
    if (track.type() == Media::TrackType::Video) {
        auto video_track = VideoTrack::create(*this, track);
        video_track->set_id(media_stream_track_id);
        m_video_tracks->add_track(video_track);
        // NB: The first video track of the stream is selected, which is whichever is added while none is. The playback
        //     manager's preferred track is not asked about, as a stream's tracks can leave before they are added.
        if (m_video_tracks->selected_index() == -1)
            video_track->set_selected(true);
        m_video_tracks->dispatch_event(create_track_event(relevant_realm(*this), EventNames::addtrack, video_track));
        return;
    }

    // All of the stream's audio tracks are enabled, and play mixed together.
    auto audio_track = AudioTrack::create(*this, track);
    audio_track->set_id(media_stream_track_id);
    m_audio_tracks->add_track(audio_track);
    audio_track->set_enabled(true);

    m_audio_tracks->dispatch_event(create_track_event(relevant_realm(*this), EventNames::addtrack, audio_track));
}

// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
void HTMLMediaElement::on_media_stream_active_change(bool active)
{
    if (!m_media_stream_playback)
        return;

    if (active && !m_media_stream_has_been_active) {
        m_media_stream_has_been_active = true;

        // NB: Like other browsers, the element has the metadata of a stream once the stream has a track to play, and
        //     not before. A MediaStream is live and unbounded, so its duration is infinite and its data is always as
        //     complete as it will get.
        set_duration(AK::Infinity<double>);
        set_ready_state(ReadyState::HaveMetadata);
        set_ready_state(ReadyState::HaveEnoughData);
        return;
    }

    if (!active) {
        // The MediaStream state is inactive after having been active.
        m_media_stream_became_inactive_since_play = true;
        upon_current_playback_position_possibly_changed();
        reached_end_of_media_playback();
    } else if (m_media_stream_became_inactive_since_play && has_attribute(HTML::AttributeNames::autoplay)) {
        // Once playback has ended, it won't resume if new MediaStreamTracks are added to the MediaStream unless
        // autoplay is true or the element is restarted, e.g., by the web application calling play().
        // NB: Resuming by itself is autoplaying, which the user agent has to allow as it would at first.
        if (is_allowed_to_play())
            play_element();
    }
    upon_has_ended_playback_possibly_changed();
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
void HTMLMediaElement::on_media_stream_track_removed(u64 track_identifier)
{
    // NB: A MediaStreamTrack that leaves the stream ends the track that played it, all of whose media data is then
    //     before the earliest possible position, as a stream has only the present to play.
    // If at any time the user agent learns that an audio or video track has ended and all media data relating to that
    // track corresponds to parts of the media timeline that are before the earliest possible position, the user agent
    // may queue a media element task given the media element to run these steps:
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(track_identifier), [](u64 track_identifier, HTMLMediaElement& self) {
        if (!self.m_media_stream_playback)
            return;

        // 1. Remove the track from the audioTracks attribute's AudioTrackList object or the videoTracks attribute's
        //    VideoTrackList object as appropriate.
        GC::Ptr<VideoTrack> video_track;
        self.m_video_tracks->for_each_track([&](auto& candidate) {
            if (candidate.track_in_playback_manager().identifier() == track_identifier)
                video_track = candidate;
            return IterationDecision::Continue;
        });
        if (video_track) {
            auto was_selected = video_track->selected();
            self.remove_video_track(*video_track);

            // 2. Fire an event named removetrack at the media element's aforementioned AudioTrackList or VideoTrackList
            //    object, using TrackEvent, with the track attribute initialized to the AudioTrack or VideoTrack object
            //    representing the track.
            self.m_video_tracks->dispatch_event(create_track_event(relevant_realm(self), EventNames::removetrack, GC::Ref { *video_track }));

            // NB: Like other browsers, the element goes on to show another of the stream's video tracks, rather than
            //     none.
            if (was_selected && self.m_video_tracks->selected_index() == -1) {
                if (auto next_track = self.m_video_tracks->item(0))
                    next_track->set_selected(true);
            }
            return;
        }

        GC::Ptr<AudioTrack> audio_track;
        self.m_audio_tracks->for_each_track([&](auto& candidate) {
            if (candidate.track_in_playback_manager().identifier() == track_identifier)
                audio_track = candidate;
            return IterationDecision::Continue;
        });
        if (!audio_track)
            return;
        self.remove_audio_track(*audio_track);
        self.m_audio_tracks->dispatch_event(create_track_event(relevant_realm(self), EventNames::removetrack, GC::Ref { *audio_track }));
    }));
}

void HTMLMediaElement::on_metadata_parsed(SourceType source_type)
{
    // FIXME: Move this to setup_playback_manager()
    update_volume();

    // AD-HOC: After selecting a track, we do not need the source element selector anymore.
    m_source_element_selector = nullptr;

    // FIXME: 1. Establish the media timeline for the purposes of the current playback position and the earliest possible position, based on the media data.
    // 2. Update the timeline offset to the date and time that corresponds to the zero time in the media timeline established in the previous step,
    //    if any. If no explicit time and date is given by the media resource, the timeline offset must be set to Not-a-Number (NaN).
    m_timeline_offset = m_playback_manager->start_time_realtime();

    // 3. Set the current playback position and the official playback position to the earliest possible position.
    // NB: The current playback position is read live from the freshly-created playback manager, which starts at the
    //     earliest possible position.
    set_official_playback_position(m_playback_manager->earliest_possible_position().to_seconds_f64());

    // 4. Update the duration attribute with the time of the last frame of the resource, if known, on the media timeline established above. If it is
    //    not known (e.g. a stream that is in principle infinite), update the duration attribute to the value positive Infinity.
    // FIXME: Handle unbounded media resources.
    // NB: In local mode, the MediaSource spec itself dictates how the duration changes.
    if (source_type == SourceType::Remote) {
        set_duration(m_playback_manager->duration().to_seconds_f64());

        // NB: Register the duration change handler here so that we don't set the duration when the
        //     playback manager updates the duration after parsing.
        m_playback_manager->on_duration_change = GC::weak_callback(*this, [](auto& self, AK::Duration duration) {
            self.set_duration(duration.to_seconds_f64());
        });
    }

    // 5. For video elements, set the videoWidth and videoHeight attributes, and queue a media element task given the media element to fire an event
    //    named resize at the media element.
    auto* video_element = as_if<HTMLVideoElement>(*this);
    if (m_selected_video_track && video_element) {
        auto const& video_data = m_selected_video_track->track_in_playback_manager().video_data();
        video_element->set_intrinsic_video_dimensions(Gfx::Size<u32>(video_data.pixel_width, video_data.pixel_height));
    }

    // 6. Set the readyState attribute to HAVE_METADATA.
    set_ready_state(ReadyState::HaveMetadata);

    // 7. Let jumped be false.
    [[maybe_unused]] auto jumped = false;

    // 8. If the media element's default playback start position is greater than zero, then seek to that time, and let jumped be true.
    if (m_default_playback_start_position > 0) {
        seek_element(m_default_playback_start_position);
        jumped = true;
    }

    // 9. Set the media element's default playback start position to zero.
    m_default_playback_start_position = 0;

    // FIXME: 10. Let the initial playback position be 0.
    // FIXME: 11. If either the media resource or the URL of the current media resource indicate a particular start time, then set the initial playback
    //            position to that time and, if jumped is still false, seek to that time.

    // 12. If there is no enabled audio track, then enable an audio track. This will cause a change event to be fired.
    if (!m_audio_tracks->has_enabled_track()) {
        m_audio_tracks->for_each_track([](auto& track) {
            track.set_enabled(true);
            return IterationDecision::Break;
        });
    }

    // 13. If there is no selected video track, then select a video track. This will cause a change event to be fired.
    if (m_video_tracks->selected_index() == -1) {
        m_video_tracks->for_each_track([](auto& track) {
            track.set_selected(true);
            return IterationDecision::Break;
        });
    }

    // AD-HOC: Now that we've enabled one of each available track type, the playback manager can be started. If this
    //         causes the playback manager to exit the initial state, the ready state should change.
    m_playback_manager->start();
    update_ready_state();
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::set_up_playback_manager_for_remote()
{
    m_playback_manager = document().page().client().create_media_playback_manager();

    m_playback_manager->set_playback_rate(static_cast<float>(m_playback_rate));

    m_has_enabled_preferred_audio_track = false;
    m_has_selected_preferred_video_track = false;

    // NB: The spec is unclear on whether the following media resource track conditions should trigger multiple
    //     times on one media resource, but it is implied to be possible by the start of the "Media elements"
    //     section, where it says that a "media resource can have multiple audio and video tracks."
    //     https://html.spec.whatwg.org/multipage/media.html#media-elements
    //     Therefore, we enumerate all the available tracks into our VideoTrackList and AudioTrackList.

    m_playback_manager_failure_callback = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }), [](auto& weak_self, Utf16String error_message) {
        if (!weak_self)
            return;
        auto& self = *weak_self;

        // 1. The user agent should cancel the fetching process.
        VERIFY(self.m_remote_fetch_data);
        auto failure_callback = exchange(self.m_remote_fetch_data->failure_callback, nullptr);
        self.cancel_the_fetching_process();

        // 2. Abort this subalgorithm, returning to the resource selection algorithm.
        failure_callback->function()(move(error_message));
    });

    m_playback_manager->add_media_source(*m_remote_fetch_data->stream)
        ->when_resolved(GC::weak_callback(*this, [weak_manager = m_playback_manager->make_weak_ptr()](auto& self, MediaClient::RemotePlaybackManager::AddedTracks& added_tracks) {
            self.listen_for_playback_manager_errors();

            // -> If the media resource is found to have an audio track
            for (auto const& track : added_tracks.audio_tracks) {
                self.on_audio_track_added(track);
                if (!weak_manager)
                    return;
            }

            // -> If the media resource is found to have a video track
            for (auto const& track : added_tracks.video_tracks) {
                self.on_video_track_added(track);
                if (!weak_manager)
                    return;
            }

            // -> Once enough of the media data has been fetched to determine the duration of the media resource, its dimensions, and other metadata
            self.on_metadata_parsed(SourceType::Remote);

            // NB: The initial source state may already contain a complete scan, with no later change.
            self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.maybe_complete_remote_fetch();
            }));
        }))
        .when_rejected(GC::weak_callback(*this, [](auto& self, Media::DecoderError& error) {
            self.handle_playback_manager_error(move(error));
        }));

    m_playback_manager->on_playback_state_change = GC::weak_callback(*this, [](auto& self) {
        self.on_playback_manager_state_change();
    });
    m_playback_manager->on_seek_decided = GC::weak_callback(*this, [](auto& self, Media::SeekDecision decision) {
        self.on_playback_manager_seek_decided(decision);
    });
    m_playback_manager->on_playback_state_settled_change = GC::weak_callback(*this, [](auto& self) {
        self.update_pending_activity();
    });

    m_playback_manager->on_buffered_ranges_change = GC::weak_callback(*this, [](auto& self) {
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.maybe_complete_remote_fetch();
            self.update_ready_state();
        }));
    });

    m_playback_manager->on_seekable_ranges_change = GC::weak_callback(*this, [](auto& self) {
        if (self.m_controls.has_value())
            self.m_controls->seekable_ranges_changed();
    });
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::listen_for_playback_manager_errors()
{
    m_playback_manager->on_error = GC::weak_callback(*this, [](auto& self, Media::DecoderError&& error) {
        self.handle_playback_manager_error(move(error));
    });
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::handle_playback_manager_error(Media::DecoderError&& error)
{
    auto weak_playback_manager = m_playback_manager ? m_playback_manager->make_weak_ptr() : WeakPtr<MediaClient::RemotePlaybackManager> {};

    // NB: Queue a task for this so that we don't destroy the PlaybackManager within one of its callbacks when we
    //     call forget_media_resource_specific_tracks().
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(Utf16String::from_utf8(error.description()), move(weak_playback_manager)), [](auto& error_description, auto& weak_playback_manager, HTMLMediaElement& self) {
        if (self.m_error)
            return;
        if (!weak_playback_manager || weak_playback_manager.ptr() != self.m_playback_manager.ptr())
            return;

        // NB: Failures to add a media source and failures during playback are both handled here, so the ready state
        //     decides which of the failure steps below apply: until metadata arrives the resource was never established
        //     as usable.

        // -> If the media data is corrupted
        if (self.m_ready_state != ReadyState::HaveNothing) {
            self.set_decoder_error(move(error_description));
            return;
        }

        // -> If the media data can be fetched but is found by inspection to be in an unsupported format, or can otherwise not be rendered at all
        VERIFY(self.m_playback_manager_failure_callback);
        auto failure_callback = exchange(self.m_playback_manager_failure_callback, nullptr);
        failure_callback->function()(move(error_description));
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::set_up_playback_manager_for_local(GC::Ref<GC::Function<void(Utf16String)>> failure_callback)
{
    m_playback_manager = document().page().client().create_media_playback_manager();

    m_playback_manager->set_playback_rate(static_cast<float>(m_playback_rate));

    m_has_enabled_preferred_audio_track = false;
    m_has_selected_preferred_video_track = false;

    // NB: The Media Source Extensions spec creates the tracks in its initialization segment received algorithm, and
    //     SourceBuffer runs the steps once enough of the media data has been fetched to determine its metadata.

    m_playback_manager_failure_callback = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }, failure_callback), [](auto& weak_self, auto& failure_callback, Utf16String error_message) {
        if (!weak_self)
            return;
        auto& self = *weak_self;

        // 1. The user agent should cancel the fetching process.
        self.cancel_the_fetching_process();

        // 2. Abort this subalgorithm, returning to the resource selection algorithm.
        failure_callback->function()(move(error_message));
    });
    listen_for_playback_manager_errors();

    m_playback_manager->on_playback_state_change = GC::weak_callback(*this, [](auto& self) {
        self.on_playback_manager_state_change();
    });
    m_playback_manager->on_seek_decided = GC::weak_callback(*this, [](auto& self, Media::SeekDecision decision) {
        self.on_playback_manager_seek_decided(decision);
    });
    m_playback_manager->on_playback_state_settled_change = GC::weak_callback(*this, [](auto& self) {
        self.update_pending_activity();
    });

    m_playback_manager->on_buffered_ranges_change = GC::weak_callback(*this, [](auto& self) {
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.process_media_data(FetchingStatus::Ongoing);
            self.update_ready_state();
        }));
    });

    m_playback_manager->on_seekable_ranges_change = GC::weak_callback(*this, [](auto& self) {
        if (self.m_controls.has_value())
            self.m_controls->seekable_ranges_changed();
    });
}

void HTMLMediaElement::queue_interrupted_fetch_steps()
{
    VERIFY(m_remote_fetch_data);
    if (auto& fetch_controller = m_remote_fetch_data->fetch_controller) {
        fetch_controller->stop_fetch();
        fetch_controller = nullptr;
    }
    m_remote_fetch_data->fetching_was_interrupted = true;

    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(m_remote_fetch_data->id), [](auto& fetch_data_id, HTMLMediaElement& self) {
        if (!self.m_remote_fetch_data || self.m_remote_fetch_data->id != fetch_data_id || self.m_error)
            return;
        self.process_media_data(FetchingStatus::Interrupted);
    }));
}

void HTMLMediaElement::maybe_complete_remote_fetch()
{
    if (m_error || !m_remote_fetch_data || !m_playback_manager)
        return;
    auto& fetch_data = *m_remote_fetch_data;
    auto resource_is_complete = m_playback_manager->buffered_time_ranges().resource_is_complete;
    if (fetch_data.resource_was_complete == resource_is_complete)
        return;
    // NB: Record the transition before dispatching events, which can synchronously start another load.
    fetch_data.resource_was_complete = resource_is_complete;
    update_download_suspension();
    if (resource_is_complete)
        process_media_data(FetchingStatus::Complete);
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::process_media_data(FetchingStatus fetching_status)
{
    // -> Once the entire media resource has been fetched (but potentially before any of it has been decoded)
    if (fetching_status == FetchingStatus::Complete) {
        // Fire an event named progress at the media element.
        dispatch_event(create_event_for_element(*this, HTML::EventNames::progress));

        // AD-HOC: Don't reset network state to idle if a new load started. The remote fetch data is installed in
        //         a task after the load starts, so a null check suffices.
        if (!m_remote_fetch_data)
            return;

        // Set the networkState to NETWORK_IDLE and fire an event named suspend at the media element.
        set_network_state(NetworkState::Idle);
        dispatch_event(create_event_for_element(*this, HTML::EventNames::suspend));

        update_ready_state();
    } else if (fetching_status == FetchingStatus::Ongoing) {
        // If the user agent ever discards any media data and then needs to resume the network activity to obtain it
        // again, then it must queue a media element task given the media element to set the networkState to NETWORK_LOADING.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            // NB: Once an error has been set in the meantime, the network state stays where that error left it.
            if (self.m_error)
                return;
            // NB: Data that arrives after we suspended the download only satisfies reads that were already waiting for
            //     it, so the download stays suspended.
            if (self.m_remote_fetch_data && self.m_remote_fetch_data->download_is_suspended)
                return;
            self.set_network_state(NetworkState::Loading);
        }));

        // While the load is not suspended (see below), every 350ms (±200ms) or for every byte received, whichever is
        // least frequent, queue a media element task given the media element to:
        auto now = MonotonicTime::now();
        if (!m_last_progress_event_time.has_value() || now - m_last_progress_event_time.value() > AK::Duration::from_milliseconds(350)) {
            if (!m_remote_fetch_data || !m_remote_fetch_data->download_is_suspended) {
                m_last_progress_event_time = now;
                queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                    // FIXME: 1. Set the element's is currently stalled to false.
                    // 2. Fire an event named progress at the element.
                    self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::progress));
                }));
            }

            update_ready_state();
        }
    }

    // -> If the connection is interrupted after some media data has been received, causing the user agent to give up trying
    //    to fetch the resource
    if (fetching_status == FetchingStatus::Interrupted) {
        // Fatal network errors that occur after the user agent has established whether the current media resource is usable
        // (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must cause the user agent to
        // execute the following steps:
        if (m_ready_state > ReadyState::HaveNothing) {
            VERIFY(!m_error);

            // 1. The user agent should cancel the fetching process.
            cancel_the_fetching_process();

            // 2. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_NETWORK.
            m_error = MediaError::create(MediaError::Code::Network, "Connection interrupted"_utf16);
            document().page().active_media_session_tracker().mark_dirty();

            // 3. Set the element's networkState attribute to the NETWORK_IDLE value.
            set_network_state(NetworkState::Idle);

            // 4. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
            set_delaying_the_load_event(false);

            // 5. Fire an event named error at the media element.
            dispatch_event(create_event_for_element(*this, HTML::EventNames::error));

            // 6. Abort the overall resource selection algorithm.
            // NB: Stopping the fetch stops the resource selection algorithm when the error is set.
        } else {
            // NB: Before the metadata is known, only the end of the stream lets the demuxer finish or fail.
            m_remote_fetch_data->stream->close();
        }
    }

    // FIXME: -> If the media data fetching process is aborted by the user
    // FIXME: -> If the media data can be fetched but has non-fatal errors or uses, in part, codecs that are unsupported, preventing the user agent from
    //           rendering the content completely correctly but not preventing playback altogether
    // FIXME: -> If the media resource is found to declare a media-resource-specific text track that the user agent supports
}

// https://html.spec.whatwg.org/multipage/media.html#dedicated-media-source-failure-steps
void HTMLMediaElement::handle_media_source_failure(Span<GC::Ref<WebIDL::Promise>> promises, Utf16String error_message)
{
    // 1. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_SRC_NOT_SUPPORTED.
    m_error = MediaError::create(MediaError::Code::SrcNotSupported, error_message);
    document().page().active_media_session_tracker().mark_dirty();

    // Detach the attached MediaSource before the next step forgets the tracks — which drops the playback manager the
    // MediaSource talks to. Otherwise the MediaSource stays attached and "open" with nothing behind it, and the next
    // duration change or addSourceBuffer() call reaches a playback manager the element no longer has.
    // NB: The MSE spec writes its detach algorithm for the transition to NETWORK_EMPTY, and these steps end at the
    // NETWORK_NO_SOURCE state. But the note under that algorithm says it MAY also run on resource fetch algorithm
    // failures — which is what brings us here — excepting only the fetch algorithm's "Final step". WebKit/Blink detach
    // in these steps too: Blink NoneSupported()/CloseMediaSource(), WebKit noneSupported()/detachMediaSource(). The
    // HTML spec still has no such call; the two issues below track that.
    // https://w3c.github.io/media-source/#mediasource-detach
    // https://github.com/w3c/media-source/issues/18
    // https://github.com/whatwg/html/issues/1098
    detach_attached_media_source();

    // 2. Forget the media element's media-resource-specific tracks.
    forget_media_resource_specific_tracks();

    // 3. Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(NetworkState::NoSource);

    // 4. Set the element's show poster flag to true.
    set_show_poster(true);

    // 5. Fire an event named error at the media element.
    dispatch_event(create_event_for_element(*this, HTML::EventNames::error));

    // NB: If the error has been reset, that means we've entered load_element() within the error
    //     event handler. If that's the case, as part of the resource selection algorithm, these
    //     steps must abort.
    if (!m_error)
        return;

    // 6. Reject pending play promises with promises and a "NotSupportedError" DOMException.
    reject_pending_play_promises<WebIDL::NotSupportedError>(promises, "Media is not supported"_utf16);

    // 7. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
    set_delaying_the_load_event(false);
}

// https://w3c.github.io/media-source/#mediasource-detach
void HTMLMediaElement::detach_attached_media_source()
{
    if (!m_attached_media_source)
        return;
    m_attached_media_source->detach_from_media_element({});
    m_attached_media_source = nullptr;
    update_pending_activity();
}

// https://html.spec.whatwg.org/multipage/media.html#forget-the-media-element's-media-resource-specific-tracks
void HTMLMediaElement::forget_media_resource_specific_tracks()
{
    // When a media element is to forget the media element's media-resource-specific tracks, the user agent must remove from the media element's list
    // of text tracks all the media-resource-specific text tracks, then empty the media element's audioTracks attribute's AudioTrackList object, then
    // empty the media element's videoTracks attribute's VideoTrackList object. No events (in particular, no removetrack events) are fired as part of
    // this; the error and emptied events, fired by the algorithms that invoke this one, can be used instead.
    if (m_playback_manager) {
        m_playback_manager->on_playback_state_change = nullptr;
        m_playback_manager->on_seek_decided = nullptr;
        m_playback_manager->on_playback_state_settled_change = nullptr;
    }
    release_active_video_sink();
    m_media_data_is_cors_cross_origin = false;
    m_audio_tracks->remove_all_tracks();
    m_video_tracks->remove_all_tracks();
    update_audio_play_state();
    if (m_media_stream_playback) {
        m_media_stream_playback->stop();
        m_media_stream_playback.clear();
    }
    m_playback_manager.clear();
    update_pending_activity();
    m_last_known_current_playback_position = {};
    start_or_stop_playback_position_update_timer();
    update_screen_wake_lock();

    // NB: At this point, we no longer have any selected tracks to derive the video dimensions from.
    if (auto* video_element = as_if<HTMLVideoElement>(this))
        video_element->set_intrinsic_video_dimensions({});
}

// https://html.spec.whatwg.org/multipage/media.html#ready-states:media-element-3
void HTMLMediaElement::set_ready_state(ReadyState ready_state)
{
    if (m_ready_state == ready_state)
        return;

    auto was_potentially_playing = potentially_playing();
    auto was_buffering = blocked();
    auto old_ready_state = m_ready_state;
    m_ready_state = ready_state;
    document().page().active_media_session_tracker().mark_dirty();
    CSS::Invalidation::invalidate_style_after_media_ready_state_change(*this, was_buffering);
    request_rendering_update_for_video_frame_callbacks();

    // https://html.spec.whatwg.org/multipage/media.html#text-track-cue-active-flag
    if (m_ready_state == ReadyState::HaveNothing) {
        for (size_t i = 0; i < m_text_tracks->length(); ++i)
            m_text_tracks->item(i)->unset_active_flag_of_cues();
    }

    ScopeGuard guard { [&] {
        upon_has_ended_playback_possibly_changed();
        update_screen_wake_lock();
        update_representation();
        update_download_suspension();
        update_pending_activity();
    } };

    // When the ready state of a media element whose networkState is not NETWORK_EMPTY changes, the user agent must
    // follow the steps given below:
    if (m_network_state == NetworkState::Empty)
        return;

    // 1. Apply the first applicable set of substeps from the following list:
    // -> If the previous ready state was HAVE_NOTHING, and the new ready state is HAVE_METADATA
    if (old_ready_state == ReadyState::HaveNothing && ready_state == ReadyState::HaveMetadata) {
        // Queue a media element task given the media element to fire an event named loadedmetadata at the element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::loadedmetadata));
        }));

        return;
    }

    // -> If the previous ready state was HAVE_METADATA and the new ready state is HAVE_CURRENT_DATA or greater
    if (old_ready_state == ReadyState::HaveMetadata && ready_state >= ReadyState::HaveCurrentData) {
        // If this is the first time this occurs for this media element since the load() algorithm was last invoked, the user agent must queue a media
        // element task given the media element to fire an event named loadeddata at the element.
        if (!m_has_fired_loadeddata) {
            m_has_fired_loadeddata = true;

            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::loadeddata));
            }));
        }

        // https://html.spec.whatwg.org/multipage/media.html#loading-the-media-resource:dom-media-readystate-4
        // Once the readyState attribute reaches HAVE_CURRENT_DATA, after the loadeddata event has been fired, set the
        // element's delaying-the-load-event flag to false. This stops delaying the load event.
        set_delaying_the_load_event(false);

        // If the new ready state is HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA, then the relevant steps below must then be run also.
        if (ready_state != ReadyState::HaveFutureData && ready_state != ReadyState::HaveEnoughData)
            return;
    }

    // -> If the previous ready state was HAVE_FUTURE_DATA or more, and the new ready state is HAVE_CURRENT_DATA or less
    if (old_ready_state >= ReadyState::HaveFutureData && ready_state <= ReadyState::HaveCurrentData) {
        // If
        if (
            // the media element was potentially playing before its readyState attribute changed to a value lower than
            // HAVE_FUTURE_DATA, and
            was_potentially_playing &&
            // the element has not ended playback, and
            !ended() &&
            // playback has not stopped due to errors,
            !error()
            // FIXME: paused for user interaction, or paused for in-band content,
        ) {
            // the user agent must queue a media element task given the media element to fire an event named timeupdate
            // at the element, and
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_time_update_event();
            }));
            // queue a media element task given the media element to fire an event named waiting at the element.
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::waiting));
            }));
        }
        return;
    }

    // -> If the previous ready state was HAVE_CURRENT_DATA or less, and the new ready state is HAVE_FUTURE_DATA
    if (old_ready_state <= ReadyState::HaveCurrentData && ready_state == ReadyState::HaveFutureData) {
        // The user agent must queue a media element task given the media element to fire an event named canplay at the element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::canplay));
        }));

        // If the element's paused attribute is false, the user agent must notify about playing for the element.
        if (!paused())
            notify_about_playing();

        return;
    }

    // -> If the new ready state is HAVE_ENOUGH_DATA
    if (ready_state == ReadyState::HaveEnoughData) {
        // If the previous ready state was HAVE_CURRENT_DATA or less, the user agent must queue a media element task given the media element to fire an event
        // named canplay at the element, and, if the element's paused attribute is false, notify about playing for the element.
        if (old_ready_state <= ReadyState::HaveCurrentData) {
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::canplay));
            }));

            if (!paused())
                notify_about_playing();
        }

        // The user agent must queue a media element task given the media element to fire an event named canplaythrough at the element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::canplaythrough));
        }));

        // If the element is not eligible for autoplay, then the user agent must abort these substeps.
        if (!is_eligible_for_autoplay())
            return;

        // The user agent may run the following substeps:
        if (is_allowed_to_play()) {
            // Set the paused attribute to false.
            set_paused(false);

            // If the element's show poster flag is true, set it to false and run the time marches on steps.
            if (m_show_poster) {
                set_show_poster(false);
                time_marches_on();

                // AD-HOC: Playing indicates user interaction that should allow loading data ahead.
                stop_suspending_the_download_after_first_frame();
            }

            // Queue a media element task given the element to fire an event named play at the element.
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::play));
            }));

            // Notify about playing for the element.
            notify_about_playing();
        }

        // FIXME: Alternatively, if the element is a video element, the user agent may start observing whether the element intersects the viewport. When the
        //        element starts intersecting the viewport, if the element is still eligible for autoplay, run the substeps above. Optionally, when the element
        //        stops intersecting the viewport, if the can autoplay flag is still true and the autoplay attribute is still specified, run the following substeps:
        //            Run the internal pause steps and set the can autoplay flag to true.
        //            Queue a media element task given the element to fire an event named pause at the element.
        return;
    }
}

// https://w3c.github.io/media-source/#buffer-monitoring
void HTMLMediaElement::update_ready_state()
{
    // AD-HOC: This method is invoked by our versions of the following Media Source Extensions algorithms to fulfill
    //         the necessary changes to the ready state.
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing (steps 2-4)
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-removal (step 3.5)
    //          - https://w3c.github.io/media-source/#sourcebuffer-init-segment-received (steps 8-9)
    //         We intentionally share this logic between local and remote playback, since it's the most specified
    //         algorithm regarding ready states during playback.

    if (!m_playback_manager)
        return;

    // NB: A MediaStream holds nothing ahead of what it is playing, and is as ready as it will get from the start.
    if (m_media_stream_playback)
        return;

    // AD-HOC: The playback manager reports a seek's target as the current position before the seek has been decided,
    //         but the seek only sets the current playback position, which informs the ready state after queuing the
    //         seeking event.
    if (m_playback_manager->state() == Media::PlaybackState::BeginningSeek)
        return;

    // -> If the HTMLMediaElement's readyState attribute is HAVE_NOTHING:
    if (m_ready_state == ReadyState::HaveNothing) {
        // 1. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered does not contain a TimeRanges for the current playback position:
    auto current_time = m_playback_manager->current_time();
    auto ranges = m_playback_manager->buffered_time_ranges().time_ranges;
    auto current_range = ranges.range_at_or_after(current_time);
    auto available_data = m_playback_manager->available_data();

    if (available_data == Media::AvailableData::None
        || (available_data == Media::AvailableData::Current && !current_range.has_value())) {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_METADATA.
        set_ready_state(ReadyState::HaveMetadata);
        // 2. Abort these steps.
        return;
    }

    // FIXME: It may be worth turning this into a heuristic based on the rate of change of the playback position and
    //        the buffered head.
    constexpr auto have_enough_data_duration = AK::Duration::from_seconds(5);

    auto current_range_end = AK::Duration::zero();
    if (current_range.has_value())
        current_range_end = current_range->end;
    auto playable_duration = max(AK::Duration::zero(), current_range_end - current_time);
    auto is_buffered_to_end_of_media = current_range_end.to_seconds_f64() >= m_duration;

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    enough data to ensure uninterrupted playback:
    if (available_data == Media::AvailableData::Future && (playable_duration >= have_enough_data_duration || is_buffered_to_end_of_media)) {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_ENOUGH_DATA.
        set_ready_state(ReadyState::HaveEnoughData);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    some time beyond the current playback position:
    if (available_data == Media::AvailableData::Future && playable_duration > AK::Duration::zero()) {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_FUTURE_DATA.
        set_ready_state(ReadyState::HaveFutureData);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that ends at the current playback position and
    //    does not have a range covering the time immediately after:
    {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_CURRENT_DATA.
        set_ready_state(ReadyState::HaveCurrentData);

        // 2. Playback is suspended at this point since the media element doesn't have enough data to advance the media timeline.
        // NB: Playback is suspended by PlaybackManager being in buffering/seeking states.

        // 3. Abort these steps.
        return;
    }
}

bool HTMLMediaElement::video_sink_should_tick(DocumentWasLaidOut document_was_laid_out) const
{
    Layout::ForcedReadScope read { document() };
    if (m_video_frame_was_recently_captured)
        return true;
    if (auto const* video_element = as_if<HTMLVideoElement>(*this); video_element && video_element->has_video_frame_request_callbacks())
        return true;
    // Another element, such as one in a Picture-in-Picture window, shows the frames whatever happens to this one's box.
    if (is_shown_elsewhere())
        return true;
    if (document().visibility_state() != VisibilityState::Visible)
        return false;
    // A document that the rendering update didn't lay out isn't rendered (one in a display: none iframe, e.g.), so
    // nothing of it is painted. Its layout isn't read either: A style update may be flying for it, which can make that
    // layout stale at any moment.
    if (document_was_laid_out == DocumentWasLaidOut::No)
        return false;
    auto const* layout_node = this->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node) || !Painting::is_visible(*layout_node))
        return false;
    // A video far enough outside the viewport isn't decoded, and resumes from the current time as it comes back.
    if (auto const* video_element = as_if<HTMLVideoElement>(*this))
        return document().video_intersects_viewport(*video_element);
    return true;
}

void HTMLMediaElement::sync_video_sink_ticking(DocumentWasLaidOut document_was_laid_out) const
{
    auto handle = video_sink_handle();
    if (!handle.has_value())
        return;

    auto should_tick = video_sink_should_tick(document_was_laid_out);
    if (m_video_sink_is_ticking == should_tick)
        return;
    m_video_sink_is_ticking = should_tick;

    if (m_playback_manager)
        m_playback_manager->set_video_sink_ticking(*handle, should_tick);
}

// Visible documents re-evaluate sink ticking in a rendering update, once layout has settled. Hidden documents skip
// that update, but decide without layout, so they re-evaluate right away.
void HTMLMediaElement::video_sink_ticking_inputs_changed()
{
    if (document().hidden()) {
        sync_video_sink_ticking();
        return;
    }
    document().page().client().request_frame();
}

void HTMLMediaElement::note_frame_captured() const
{
    m_video_frame_was_recently_captured = true;
    m_video_frame_capture_keepalive_timer->restart();
}

void HTMLMediaElement::on_playback_manager_state_change()
{
    // NB: Queue the readyState update as a task so that it will never run before the durationchange and loadedmetadata
    //     events are fired. This ensures that readyState has a deterministic value in those events.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        if (self.m_ready_state >= ReadyState::HaveMetadata)
            self.update_ready_state();
    }));

    VERIFY(m_playback_manager);
    auto state = m_playback_manager->state();
    if (seeking() && !first_is_one_of(state, Media::PlaybackState::BeginningSeek, Media::PlaybackState::Seeking))
        finish_seeking_element();

    start_or_stop_playback_position_update_timer();

    // NB: A MediaStream that has no tracks to play has not ended, since it may be given tracks later.
    if (state == Media::PlaybackState::Ended && !m_error && !m_media_stream_playback) {
        upon_current_playback_position_possibly_changed();
        reached_end_of_media_playback();
    }

    upon_has_ended_playback_possibly_changed();
}

// https://html.spec.whatwg.org/multipage/media.html#internal-play-steps
void HTMLMediaElement::play_element()
{
    // 1. If the media element's networkState attribute has the value NETWORK_EMPTY, invoke the media element's resource
    //    selection algorithm.
    if (m_network_state == NetworkState::Empty)
        select_resource();

    if (m_waiting_for_an_implementation_defined_event_to_fetch_the_resource) {
        // NB: This is an implementation-defined event. See the NB in
        //     wait_for_an_implementation_defined_event_before_fetching_the_resource().
        continue_fetching_the_resource_after_an_implementation_defined_event();
    }

    // NB: A MediaStream's playback is ended by it having become inactive after play() was last called.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (m_media_stream_playback) {
        m_media_stream_became_inactive_since_play = false;
        upon_has_ended_playback_possibly_changed();
    }

    // 2. If the playback has ended and the direction of playback is forwards, seek to the earliest possible position
    //    of the media resource.
    // AD-HOC: Ignore the loop attribute here, so that playback restarts from the beginning if it was specified after
    //         playback ended.
    //         See https://github.com/whatwg/html/issues/4487
    // NB: A MediaStream has only the present to play.
    if (!m_media_stream_playback && has_ended_playback(IgnoreLoopAttribute::Yes) && direction_of_playback() == PlaybackDirection::Forwards) {
        // AD-HOC: Seek to zero instead of the earliest possible position. Seeking clamps to the earliest possible
        //         position already, and it cannot be less than zero.
        seek_element(0);
    }

    // 3. If the media element's paused attribute is true, then:
    if (paused()) {
        // 1. Change the value of paused to false.
        set_paused(false);

        // 2. If the show poster flag is true, set the element's show poster flag to false and run the time marches on steps.
        if (m_show_poster) {
            set_show_poster(false);
            time_marches_on();

            // AD-HOC: Playing indicates user interaction that should allow loading data ahead.
            stop_suspending_the_download_after_first_frame();
        }

        // 3. Queue a media element task given the media element to fire an event named play at the element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::play));
        }));

        // 4. If the media element's readyState attribute has the value HAVE_NOTHING, HAVE_METADATA, or HAVE_CURRENT_DATA,
        //    queue a media element task given the media element to fire an event named waiting at the element.
        if (m_ready_state == ReadyState::HaveNothing || m_ready_state == ReadyState::HaveMetadata || m_ready_state == ReadyState::HaveCurrentData) {
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::waiting));
            }));
        }
        //    Otherwise, the media element's readyState attribute has the value HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA:
        //    notify about playing for the element.
        else {
            notify_about_playing();
        }
    }

    // 4. Otherwise, if the media element's readyState attribute has the value HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA, take
    //    pending play promises and queue a media element task given the media element to resolve pending play promises
    //    with the result.
    else if (m_ready_state == ReadyState::HaveFutureData || m_ready_state == ReadyState::HaveEnoughData) {
        auto promises = take_pending_play_promises();

        queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(promises)), [](auto& promises, HTMLMediaElement& self) {
            self.resolve_pending_play_promises(promises);
        }));
    }

    // 5. Set the media element's can autoplay flag to false.
    set_can_autoplay(false);
}

// https://html.spec.whatwg.org/multipage/media.html#internal-pause-steps
void HTMLMediaElement::pause_element()
{
    // 1. Set the media element's can autoplay flag to false.
    set_can_autoplay(false);

    // 2. If the media element's paused attribute is false, run the following steps:
    if (!paused()) {
        // 1. Change the value of paused to true.
        set_paused(true);

        // 2. Take pending play promises and let promises be the result.
        auto promises = take_pending_play_promises();

        // 3. Queue a media element task given the media element and the following steps:
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(promises)), [](auto& promises, HTMLMediaElement& self) {
            // 1. Fire an event named timeupdate at the element.
            self.dispatch_time_update_event();

            // 2. Fire an event named pause at the element.
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::pause));

            // 3. Reject pending play promises with promises and an "AbortError" DOMException.
            self.reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback was paused"_utf16);
        }));

        // 4. Set the official playback position to the current playback position.
        set_official_playback_position(current_playback_position());
    }
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
void HTMLMediaElement::seek_element(double playback_position, MediaSeekMode seek_mode)
{
    m_prevent_next_loop_while_paused = false;

    // 1. Set the media element's show poster flag to false.
    set_show_poster(false);

    // AD-HOC: A seek that clears the poster indicates user interaction that should allow loading data ahead.
    stop_suspending_the_download_after_first_frame();

    // 2. If the media element's readyState is HAVE_NOTHING, return.
    if (m_ready_state == ReadyState::HaveNothing)
        return;

    // 3. If the element's seeking IDL attribute is true, then another instance of this algorithm is already running.
    //    Abort that other instance of the algorithm without waiting for the step that it is running to complete.
    // NOTE: PlaybackManager will restart any ongoing seek, and only exit the seeking state once, so we don't need to
    //       check the seeking attribute here.

    // 4. Set the seeking IDL attribute to true.
    set_seeking(true);

    request_rendering_update_for_video_frame_callbacks();

    // 5. If the seek was in response to a DOM method call or setting of an IDL attribute, then continue the script. The
    //    remainder of these steps must be run in parallel. With the exception of the steps marked with ⌛, they could be
    //    aborted at any time by another instance of this algorithm being invoked.
    // NOTE: We implement the async nature of seeking through PlaybackManager, and the steps here are implemented as options
    //       that define how PlaybackManager's seeking behaves.

    // NB: Steps 5 through 9 are handled by PlaybackManager.

    // 10. Queue a media element task given the media element to fire an event named seeking at the element.
    // NB: This happens once the playback manager has decided whether the seek goes ahead, in
    //     on_playback_manager_seek_decided().

    // 11. Set the current playback position to the new playback position.
    if (m_playback_manager) {
        auto timestamp = AK::Duration::from_seconds_f64(playback_position);
        auto manager_seek_mode = Media::SeekMode::Accurate;
        if (seek_mode == MediaSeekMode::ApproximateForSpeed)
            manager_seek_mode = Media::SeekMode::ApproximateForSpeed;
        m_playback_manager->seek(timestamp, manager_seek_mode);
    }

    // AD-HOC: Set the official playback position to the requested position, as the currentTime setter would. Doing it
    //         here also covers fastSeek(), which other browsers reflect in currentTime immediately, and ensures the
    //         ended attribute is updated after the playback manager has left its ended state.
    //         See https://github.com/whatwg/html/issues/11773
    set_official_playback_position(playback_position);

    // 12. Wait until the user agent has established whether or not the media data for the new playback position is
    //     available, and, if it is, until it has decoded enough data to play back that position.
    // 13. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm. (Steps in the
    //     synchronous section are marked with ⌛.)
    if (m_playback_manager) {
        // NB: The final steps are triggered by our playback manager exiting the seeking state its playing/paused state.
    } else {
        // NB: Queue a media element task to ensure that that the seeking attribute is true while the seeking event fires.
        //     Awaiting a stable state seems to require a task to be queued anyway, and we use media element tasks to cancel
        //     ongoing operations when load_element() is called.
        //     See: https://github.com/whatwg/html/issues/2882#issuecomment-1108531815
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.finish_seeking_element();
        }));
    }
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
void HTMLMediaElement::on_playback_manager_seek_decided(Media::SeekDecision decision)
{
    // NB: The playback manager runs steps 6 through 9, and reports whether step 8 returned.
    switch (decision) {
    case Media::SeekDecision::Skip:
        // 8. ... If there are no ranges given in the seekable attribute, then set the seeking IDL attribute to false and
        //    return.
        set_seeking(false);
        // NB: The official playback position was set to the requested position, but the playback position didn't move.
        set_official_playback_position(current_playback_position());
        return;
    case Media::SeekDecision::Seek:
        // 10. Queue a media element task given the media element to fire an event named seeking at the element.
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::seeking));
        }));
        return;
    }
    VERIFY_NOT_REACHED();
}

void HTMLMediaElement::finish_seeking_element()
{
    document().page().active_media_session_tracker().mark_dirty();

    // 14. ⌛ Set the seeking IDL attribute to false.
    set_seeking(false);

    // NOTE: We deferred setting the current playback position until the async steps have completed.
    //       This fulfills step 11.
    upon_current_playback_position_possibly_changed();

    // 15. ⌛ Run the time marches on steps.
    time_marches_on(TimeMarchesOnReason::Other);

    // 16. ⌛ Queue a media element task given the media element to fire an event named timeupdate at the element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        self.dispatch_time_update_event();
    }));

    // 17. ⌛ Queue a media element task given the media element to fire an event named seeked at the element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::seeked));
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#notify-about-playing
void HTMLMediaElement::notify_about_playing()
{
    // 1. Take pending play promises and let promises be the result.
    auto promises = take_pending_play_promises();

    // 2. Queue a media element task given the element and the following steps:
    // AD-HOC: The playback clock starts running below, before this task runs, so scripts observing the start of
    //         playback would read a position sampled at an arbitrary later time. Give them the position that
    //         playback begins from instead.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(promises), current_playback_position()), [](auto& promises, auto& starting_position, HTMLMediaElement& self) {
        self.set_official_playback_position(starting_position);

        // 1. Fire an event named playing at the element.
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::playing));

        // 2. Resolve pending play promises with promises.
        self.resolve_pending_play_promises(promises);
    }));

    if (m_playback_manager)
        m_playback_manager->play();

    m_has_started_playback = true;
    update_audio_play_state();

    update_screen_wake_lock();
}

void HTMLMediaElement::update_audio_play_state()
{
    // AD-HOC: The element counts as playing audio for its document's timer exemption only while it can produce audible
    //         output.
    auto const is_playing_audio = m_has_started_playback
        && m_audio_tracks->has_enabled_track()
        && effective_media_volume() > 0;
    if (m_is_playing_audio == is_playing_audio)
        return;

    m_is_playing_audio = is_playing_audio;
    auto& tracker = document().page().active_media_session_tracker();
    if (is_playing_audio)
        tracker.media_element_became_audible(*this);
    tracker.mark_dirty();
    document().media_element_audio_play_state_changed({});
}

void HTMLMediaElement::set_show_poster(bool show_poster)
{
    if (m_show_poster == show_poster)
        return;

    m_show_poster = show_poster;

    update_representation();
}

void HTMLMediaElement::set_paused(bool paused)
{
    if (m_paused == paused)
        return;

    m_paused = paused;
    document().page().active_media_session_tracker().mark_dirty();
    request_rendering_update_for_video_frame_callbacks();

    if (m_paused) {
        m_has_started_playback = false;

        if (m_playback_manager)
            m_playback_manager->pause();

        update_audio_play_state();
    }

    update_screen_wake_lock();

    update_representation();
    CSS::Invalidation::invalidate_style_after_media_paused_state_change(*this, paused);
    update_pending_activity();
}

void HTMLMediaElement::set_ended(bool ended)
{
    if (m_ended == ended)
        return;

    m_ended = ended;
    document().page().active_media_session_tracker().mark_dirty();

    update_screen_wake_lock();
    update_pending_activity();
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
void HTMLMediaElement::set_default_playback_rate(double new_value)
{
    // NB: For a MediaStream, any attempt to alter it MUST be ignored, which also means that the ratechange event will
    //     not fire. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (has_media_stream_provider())
        return;

    // When the defaultPlaybackRate or playbackRate attributes change value (either by being set by script or by being changed directly by the user agent, e.g. in response to user
    // control), the user agent must queue a media element task given the media element to fire an event named ratechange at the media element.
    if (m_default_playback_rate != new_value) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::ratechange));
        }));
    }

    // on setting the attribute must be set to the new value.
    m_default_playback_rate = new_value;
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
WebIDL::ExceptionOr<void> HTMLMediaElement::set_playback_rate(double new_value)
{
    // NB: For a MediaStream, any attempt to alter it MUST be ignored, which also means that the ratechange event will
    //     not fire. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (has_media_stream_provider())
        return {};

    // on setting, the user agent must follow these steps:

    // 1. If the given value is not supported by the user agent, then throw a "NotSupportedError" DOMException.
    if (!isfinite(new_value) || new_value < 0.0 || new_value > 64.0)
        return WebIDL::NotSupportedError::create("Playback rate is outside of the supported range."_utf16);

    // When the defaultPlaybackRate or playbackRate attributes change value (either by being set by script or by being changed directly by the user agent, e.g. in response to user
    // control), the user agent must queue a media element task given the media element to fire an event named ratechange at the media element.
    if (m_playback_rate != new_value) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::ratechange));
        }));
    }

    // 2. Set playbackRate to the new value, and if the element is potentially playing, change the playback speed.
    m_playback_rate = new_value;
    document().page().active_media_session_tracker().mark_dirty();
    // AD-HOC: Set the playback rate even when not potentially playing. The spec mandates that the media time advances
    //         by playbackRate units of media time per unit time on the clock. There's no reason this shouldn't be set
    //         always.
    // NB: A MediaStream plays at the rate it is produced at.
    if (m_playback_manager && !m_media_stream_playback)
        m_playback_manager->set_playback_rate(static_cast<float>(new_value));

    return {};
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-media-element
bool HTMLMediaElement::blocked() const
{
    // A media element is a blocked media element if its readyState attribute is in the HAVE_NOTHING state, the HAVE_METADATA
    // state, or the HAVE_CURRENT_DATA state, or if the element has paused for user interaction or paused for in-band content.
    switch (m_ready_state) {
    case ReadyState::HaveNothing:
    case ReadyState::HaveMetadata:
    case ReadyState::HaveCurrentData:
        return true;
    default:
        break;
    }

    // FIXME: Implement "paused for user interaction" (namely "the user agent has reached a point in the media resource
    //        where the user has to make a selection for the resource to continue").
    // FIXME: Implement "paused for in-band content".
    return false;
}

bool HTMLMediaElement::stalled() const
{
    // FIXME: Implement stall timeout. https://html.spec.whatwg.org/multipage/media.html#stall-timeout
    return false;
}

// https://html.spec.whatwg.org/multipage/media.html#potentially-playing
bool HTMLMediaElement::potentially_playing() const
{
    // A media element is said to be potentially playing when its paused attribute is false, the element has not ended
    // playback, playback has not stopped due to errors, and the element is not a blocked media element.
    return !paused() && !ended() && !error() && !blocked();
}

// https://html.spec.whatwg.org/multipage/media.html#eligible-for-autoplay
bool HTMLMediaElement::is_eligible_for_autoplay() const
{
    // A media element is said to be eligible for autoplay when all of the following conditions are met:
    return (
        // Its can autoplay flag is true.
        m_can_autoplay &&

        // Its paused attribute is true.
        paused() &&

        // It has an autoplay attribute specified.
        has_attribute(HTML::AttributeNames::autoplay) &&

        // Its node document's active sandboxing flag set does not have the sandboxed automatic features browsing context flag set.
        !has_flag(document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedAutomaticFeatures) &&

        // Its node document is allowed to use the "autoplay" feature.
        document().is_allowed_to_use_feature(DOM::PolicyControlledFeature::Autoplay));
}

void HTMLMediaElement::set_network_state(NetworkState network_state)
{
    m_network_state = network_state;
    update_pending_activity();
}

void HTMLMediaElement::set_can_autoplay(bool can_autoplay)
{
    m_can_autoplay = can_autoplay;
    update_pending_activity();
}

void HTMLMediaElement::set_delaying_the_load_event(bool delaying)
{
    if (delaying)
        m_delaying_the_load_event.emplace(document());
    else
        m_delaying_the_load_event.clear();
    update_pending_activity();
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
bool HTMLMediaElement::should_be_kept_alive() const
{
    // Media elements must not stop playing just because all references to them have been removed; only once a media
    // element is in a state where no further audio could ever be played by that element may the element be garbage
    // collected.
    // NB: Playback stops while the node document is not fully active, and resumes only if something reaches the element.
    //     Document observers learn that the document stopped being fully active while it unloads, when it is still its
    //     navigable's active document, and pause the element then. Nothing reconsiders the element after the unload, so
    //     it must stop keeping itself alive as soon as the observers are told.
    if (!document().is_fully_active() || !document().observers_consider_fully_active())
        return false;

    // NB: The load may still fire events, and reach the readyState at which the element starts playing.
    if (m_delaying_the_load_event.has_value())
        return true;

    // NB: The fetch may still fire events, e.g. a suspend event whose listener begins playback. An attached
    //     MediaSource keeps the networkState at NETWORK_LOADING for as long as it is open, so it does not count.
    if (m_network_state == NetworkState::Loading && !m_attached_media_source)
        return true;

    // NB: After an error, only a new load can fire further events or play, and that needs a reference to the element.
    if (error())
        return false;

    // NB: Data that has not yet made its way through the pipeline may still raise the readyState.
    if (m_playback_manager && !m_playback_manager->playback_state_is_settled())
        return true;

    if (seeking())
        return true;

    if (!paused() && !ended())
        return true;

    // NB: Autoplay starts playback once the readyState reaches HAVE_ENOUGH_DATA.
    return is_eligible_for_autoplay() && m_ready_state != ReadyState::HaveEnoughData && m_network_state != NetworkState::Empty;
}

void HTMLMediaElement::update_pending_activity()
{
    relevant_window_or_worker_global_scope(*this).set_has_pending_activity(*this, should_be_kept_alive());
}

// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
bool HTMLMediaElement::is_allowed_to_play() const
{
    // A media element is said to be allowed to play if the user agent and the system allow media playback in the
    // current context.
    auto is_audible = effective_media_volume() == 0.0 ? IsAudible::No : IsAudible::Yes;
    return system_allows_media_playback(document(), is_audible);
}

HTMLMediaElement::PlaybackDirection HTMLMediaElement::direction_of_playback() const
{
    return m_playback_rate >= 0 ? PlaybackDirection::Forwards : PlaybackDirection::Backwards;
}

// https://html.spec.whatwg.org/multipage/media.html#ended-playback
bool HTMLMediaElement::has_ended_playback(IgnoreLoopAttribute ignore_loop_attribute) const
{
    // A media element is said to have ended playback when:

    // The element's readyState attribute is HAVE_METADATA or greater, and
    if (m_ready_state < ReadyState::HaveMetadata)
        return false;

    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (m_media_stream_playback) {
        // The MediaStream state is inactive after having been active, or
        if (!m_media_stream_playback->stream_is_active())
            return m_media_stream_has_been_active;
        // The MediaStream state is active after having been inactive after having been active after play() was last
        // called, and autoplay is false.
        return m_media_stream_became_inactive_since_play && !has_attribute(HTML::AttributeNames::autoplay);
    }

    VERIFY(m_playback_manager != nullptr);
    // Either:
    if (
        // The current playback position is the end of the media resource, and
        // NB: This is represented by the playback manager's Ended state, which is only entered once the pipeline has
        //     consumed all real media data.
        m_playback_manager->state() == Media::PlaybackState::Ended &&

        // The direction of playback is forwards, and
        direction_of_playback() == PlaybackDirection::Forwards &&

        // The media element does not have a loop attribute specified.
        (ignore_loop_attribute == IgnoreLoopAttribute::Yes || !has_attribute(HTML::AttributeNames::loop))) {
        return true;
    }

    // Or:
    if (
        // The current playback position is the earliest possible position, and
        current_playback_position() == earliest_possible_position() &&

        // The direction of playback is backwards.
        direction_of_playback() == PlaybackDirection::Backwards) {
        return true;
    }

    return false;
}

void HTMLMediaElement::upon_has_ended_playback_possibly_changed()
{
    run_when_event_loop_reaches_step_1(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // The ended attribute must return true if, the last time the event loop reached step 1, the media element had ended
        // playback and the direction of playback was forwards, and false otherwise.
        self.update_ended_attribute();
    }));
}

void HTMLMediaElement::update_ended_attribute()
{
    // NB: Forgetting the media resource releases the playback manager before the readyState returns to HAVE_NOTHING.
    if (!m_playback_manager) {
        set_ended(false);
        return;
    }
    set_ended(has_ended_playback(IgnoreLoopAttribute::No) && direction_of_playback() == PlaybackDirection::Forwards);
}

// https://html.spec.whatwg.org/multipage/media.html#reaches-the-end
void HTMLMediaElement::reached_end_of_media_playback()
{
    // 1. If the media element has a loop attribute specified,
    // NB: Setting the loop attribute has no effect since a MediaStream has no defined end and therefore cannot be
    //     looped. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if (has_attribute(HTML::AttributeNames::loop) && !m_media_stream_playback) {
        // then seek to the earliest possible position of the media resource and return.

        // AD-HOC: Don't seek back to the start while scrubbing from the media controls. Playing will restart it.
        if (m_prevent_next_loop_while_paused) {
            if (paused())
                return;
            m_prevent_next_loop_while_paused = false;
        }

        // AD-HOC: Use zero here in place of the earliest possible position. Seeking clamps to the earliest possible
        //         position already, and it cannot be less than zero.
        seek_element(0);
        // FIXME: Tell PlaybackManager that we're looping to allow data providers to decode frames ahead when looping
        //        and remove any delay in displaying the first frame again.
        return;
    }

    // 2. As defined above, the ended IDL attribute starts returning true once the event loop returns to step 1.

    // 3. Queue a media element task given the media element and the following steps:
    // AD-HOC: Queue each step in its own task, so that loading a new resource in the timeupdate or pause handlers
    //         removes the remaining tasks instead of firing ended at the new resource.

    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        // 1. Fire an event named timeupdate at the media element.
        self.dispatch_time_update_event();
    }));

    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        // 2. If the media element has ended playback, the direction of playback is forwards, and paused is false, then:
        if (self.has_ended_playback(IgnoreLoopAttribute::No) && self.direction_of_playback() == PlaybackDirection::Forwards && !self.paused()) {
            // 1. Set the paused attribute to true.
            self.set_paused(true);

            // AD-HOC: Take the pending play promises before firing pause, so that play() calls in the pause handler
            //         are not rejected.
            auto promises = self.take_pending_play_promises();

            // 2. Fire an event named pause at the media element.
            self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::pause));

            // 3. Take pending play promises and reject pending play promises with the result and an "AbortError" DOMException.
            self.reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback has ended"_utf16);
        }
    }));

    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        // 3. Fire an event named ended at the media element.
        self.dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::ended));
    }));
}

void HTMLMediaElement::dispatch_time_update_event()
{
    ScopeGuard guard { [this] { m_running_time_update_event_handler = false; } };
    m_running_time_update_event_handler = true;

    m_last_time_update_event_time = MonotonicTime::now();

    dispatch_event(create_event_for_element(*this, HTML::EventNames::timeupdate));
}

// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
void HTMLMediaElement::time_marches_on(TimeMarchesOnReason reason)
{
    auto current_position = current_playback_position();

    auto for_each_cue_of_hidden_or_showing_text_tracks = [&](auto callback) {
        for (size_t i = 0; i < m_text_tracks->length(); ++i) {
            auto text_track = m_text_tracks->item(i);
            if (text_track->mode() == TextTrackMode::Disabled)
                continue;
            for (auto const& cue : text_track->text_track_list_of_cues())
                callback(cue);
        }
    };

    // 1. Let current cues be a list of cues, initialized to contain all the cues of all the hidden or showing text tracks
    //    of the media element (not the disabled ones) whose start times are less than or equal to the current playback
    //    position and whose end times are greater than the current playback position.
    // 2. Let other cues be a list of cues, initialized to contain all the cues of hidden and showing text tracks of the
    //    media element that are not present in current cues.
    GC::RootVector<GC::Ref<TextTrackCue>> current_cues;
    GC::RootVector<GC::Ref<TextTrackCue>> other_cues;
    for_each_cue_of_hidden_or_showing_text_tracks([&](GC::Ref<TextTrackCue> cue) {
        if (cue->start_time() <= current_position && cue->end_time() > current_position)
            current_cues.append(cue);
        else
            other_cues.append(cue);
    });

    // 3. Let last time be the current playback position at the time this algorithm was last run for this media element,
    //    if this is not the first time it has run.
    auto last_time = m_time_marches_on_last_time;
    m_time_marches_on_last_time = current_position;

    // 4. If the current playback position has, since the last time this algorithm was run, only changed through its usual
    //    monotonic increase during normal playback, then let missed cues be the list of cues in other cues whose start times
    //    are greater than or equal to last time and whose end times are less than or equal to the current playback position.
    //    Otherwise, let missed cues be an empty list.
    GC::RootVector<GC::Ref<TextTrackCue>> missed_cues;
    if (reason == TimeMarchesOnReason::NormalPlayback && last_time.has_value()) {
        for (auto const& cue : other_cues) {
            if (cue->start_time() >= *last_time && cue->end_time() <= current_position)
                missed_cues.append(cue);
        }
    }

    // 5. Remove all the cues in missed cues that are also in the media element's list of newly introduced cues, and then
    //    empty the element's list of newly introduced cues.
    missed_cues.remove_all_matching([&](auto const& cue) { return m_list_of_newly_introduced_cues.contains_slow(cue); });
    m_list_of_newly_introduced_cues.clear();

    // 6. If the time was reached through the usual monotonic increase of the current playback position during normal
    //    playback, and if the user agent has not fired a timeupdate event at the element in the past 15 to 250ms and is
    //    not still running event handlers for such an event, then the user agent must queue a media element task given
    //    the media element to fire an event named timeupdate at the element. (In the other cases, such as explicit seeks,
    //    relevant events get fired as part of the overall process of changing the current playback position.)
    if (reason == TimeMarchesOnReason::NormalPlayback && !m_running_time_update_event_handler) {
        constexpr auto interval = AK::Duration::from_milliseconds(250);
        auto dispatch_event = true;

        auto now = MonotonicTime::now();
        if (m_last_time_update_event_time.has_value()) {
            auto time_since_last_event = now - *m_last_time_update_event_time;
            dispatch_event = time_since_last_event > interval;
        }

        if (dispatch_event) {
            m_last_time_update_event_time = now;
            queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.dispatch_time_update_event();
            }));
        }
    }

    // 7. If all of the cues in current cues have their text track cue active flag set, none of the cues in other cues have
    //    their text track cue active flag set, and missed cues is empty, then return.
    if (all_of(current_cues, [](auto const& cue) { return cue->is_active(); })
        && !any_of(other_cues, [](auto const& cue) { return cue->is_active(); })
        && missed_cues.is_empty()) {
        return;
    }

    // 8. If the time was reached through the usual monotonic increase of the current playback position during normal playback,
    //    and there are cues in other cues that have their text track cue pause-on-exit flag set and that either have their
    //    text track cue active flag set or are also in missed cues, then immediately pause the media element.
    if (reason == TimeMarchesOnReason::NormalPlayback) {
        auto should_pause = any_of(other_cues, [&](auto const& cue) {
            return cue->pause_on_exit() && (cue->is_active() || missed_cues.contains_slow(cue));
        });
        if (should_pause)
            pause_element();
    }

    // 9. Let events be a list of tasks, initially empty. Each task in this list will be associated with a text track, a
    //    text track cue, and a time, which are used to sort the list before the tasks are queued.
    //
    //    Let affected tracks be a list of text tracks, initially empty.
    struct CueEvent {
        Utf16FlyString name;
        GC::Ref<TextTrackCue> target;
        double time { 0 };

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(target); }
    };
    GC::RootVector<CueEvent> events;
    GC::RootVector<GC::Ref<TextTrack>> affected_tracks;

    //    When the steps below say to prepare an event named event for a text track cue target with a time time, the user
    //    agent must run these steps:
    auto prepare_an_event = [&](Utf16FlyString const& event, GC::Ref<TextTrackCue> target, double time) {
        // 1. Let track be the text track with which the text track cue target is associated.
        auto track = target->track();
        VERIFY(track);

        // 2. Create a task to fire an event named event at target.
        // 3. Add the newly created task to events, associated with the time time, the text track track, and the text
        //    track cue target.
        events.append({ event, target, time });

        // 4. Add track to affected tracks.
        if (!affected_tracks.contains_slow(GC::Ref { *track }))
            affected_tracks.append(*track);
    };

    // 10. For each text track cue in missed cues, prepare an event named enter for the TextTrackCue object with the text
    //     track cue start time.
    for (auto const& cue : missed_cues)
        prepare_an_event(HTML::EventNames::enter, cue, cue->start_time());

    // 11. For each text track cue in other cues that either has its text track cue active flag set or is in missed cues,
    //     prepare an event named exit for the TextTrackCue object with the later of the text track cue end time and the
    //     text track cue start time.
    for (auto const& cue : other_cues) {
        if (cue->is_active() || missed_cues.contains_slow(cue))
            prepare_an_event(HTML::EventNames::exit, cue, max(cue->end_time(), cue->start_time()));
    }

    // 12. For each text track cue in current cues that does not have its text track cue active flag set, prepare an event
    //     named enter for the TextTrackCue object with the text track cue start time.
    for (auto const& cue : current_cues) {
        if (!cue->is_active())
            prepare_an_event(HTML::EventNames::enter, cue, cue->start_time());
    }

    // 13. Sort the tasks in events in ascending time order (tasks with earlier times first).
    //
    //     Further sort tasks in events that have the same time by the relative text track cue order of the text track cues
    //     associated with these tasks.
    //
    //     Finally, sort tasks in events that have the same time and same text track cue order by placing tasks that fire
    //     enter events before those that fire exit events.
    auto text_track_index = [&](TextTrack const& text_track) {
        for (size_t i = 0; i < m_text_tracks->length(); ++i) {
            if (m_text_tracks->item(i).ptr() == &text_track)
                return i;
        }
        VERIFY_NOT_REACHED();
    };
    auto index_in_text_track_list_of_cues = [&](TextTrackCue const& cue) {
        auto cues = cue.track()->text_track_list_of_cues();
        for (size_t i = 0; i < cues.size(); ++i) {
            if (cues[i].ptr() == &cue)
                return i;
        }
        VERIFY_NOT_REACHED();
    };
    quick_sort(events, [&](auto const& a, auto const& b) {
        if (a.time != b.time)
            return a.time < b.time;
        auto a_track_index = text_track_index(*a.target->track());
        auto b_track_index = text_track_index(*b.target->track());
        if (a_track_index != b_track_index)
            return a_track_index < b_track_index;
        auto a_cue_index = index_in_text_track_list_of_cues(a.target);
        auto b_cue_index = index_in_text_track_list_of_cues(b.target);
        if (a_cue_index != b_cue_index)
            return a_cue_index < b_cue_index;
        return a.name == HTML::EventNames::enter && b.name == HTML::EventNames::exit;
    });

    // 14. Queue a media element task given the media element for each task in events, in list order.
    for (auto& event : events) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(event.name), event.target), [](auto& name, auto& target, HTMLMediaElement& self) {
            target->event_target()->dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), name));
        }));
    }

    // 15. Sort affected tracks in the same order as the text tracks appear in the media element's list of text tracks, and
    //     remove duplicates.
    quick_sort(affected_tracks, [&](auto const& a, auto const& b) {
        return text_track_index(a) < text_track_index(b);
    });

    // 16. For each text track in affected tracks, in the list order, queue a media element task given the media element to
    //     fire an event named cuechange at the TextTrack object, and, if the text track has a corresponding track element,
    //     to then fire an event named cuechange at the track element as well.
    for (auto const& text_track : affected_tracks) {
        queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(text_track), [](auto& text_track, HTMLMediaElement& self) {
            text_track->dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::cuechange));
            if (auto track_element = text_track->track_element())
                track_element->dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::cuechange));
        }));
    }

    // 17. Set the text track cue active flag of all the cues in the current cues, and unset the text track cue active flag
    //     of all the cues in the other cues.
    for (auto const& cue : current_cues)
        cue->set_active(true);
    for (auto const& cue : other_cues)
        cue->set_active(false);

    // FIXME: 18. Run the rules for updating the text track rendering of each of the text tracks in affected tracks that are showing,
    //            providing the text track's text track language as the fallback language if it is not the empty string. For example,
    //            for text tracks based on WebVTT, the rules for updating the display of WebVTT text tracks.
}

// https://html.spec.whatwg.org/multipage/media.html#list-of-newly-introduced-cues
void HTMLMediaElement::add_newly_introduced_cues(ReadonlySpan<GC::Ref<TextTrackCue>> cues)
{
    if (cues.is_empty())
        return;

    // Whenever a text track cue is added to the list of cues of a text track that is in the list of text tracks for a
    // media element, that cue must be added to the media element's list of newly introduced cues. Whenever a text track
    // is added to the list of text tracks for a media element, all of the cues in that text track's list of cues must
    // be added to the media element's list of newly introduced cues.
    for (auto const& cue : cues)
        m_list_of_newly_introduced_cues.append(cue);

    // When a media element's list of newly introduced cues has new cues added while the media element's show poster flag
    // is not set, then the user agent must run the time marches on steps.
    if (!m_show_poster)
        time_marches_on(TimeMarchesOnReason::Other);
}

// https://html.spec.whatwg.org/multipage/media.html#list-of-newly-introduced-cues
void HTMLMediaElement::text_track_cue_or_text_track_removed()
{
    // When a text track cue is removed from the list of cues of a text track that is in the list of text tracks for a
    // media element, and whenever a text track is removed from the list of text tracks of a media element, if the
    // media element's show poster flag is not set, then the user agent must run the time marches on steps.
    if (!m_show_poster)
        time_marches_on(TimeMarchesOnReason::Other);
}

// https://html.spec.whatwg.org/multipage/media.html#pending-text-track-change-notification-flag
void HTMLMediaElement::text_track_mode_changed()
{
    // Whenever a text track that is in a media element's list of text tracks has its text track mode change value, the
    // user agent must run the following steps for the media element:

    // 1. If the media element's pending text track change notification flag is set, return.
    if (m_pending_text_track_change_notification_flag)
        return;

    // 2. Set the media element's pending text track change notification flag.
    m_pending_text_track_change_notification_flag = true;

    // 3. Queue a media element task given the media element to run these steps:
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        // 1. Unset the media element's pending text track change notification flag.
        self.m_pending_text_track_change_notification_flag = false;

        // 2. Fire an event named change at the media element's textTracks attribute's TextTrackList object.
        self.m_text_tracks->dispatch_event(DOM::Event::create(HTML::relevant_global_object(self), HTML::EventNames::change));
    }));

    // 4. If the media element's show poster flag is not set, run the time marches on steps.
    if (!m_show_poster)
        time_marches_on(TimeMarchesOnReason::Other);
}

// https://html.spec.whatwg.org/multipage/media.html#take-pending-play-promises
GC::RootVector<GC::Ref<WebIDL::Promise>> HTMLMediaElement::take_pending_play_promises()
{
    // 1. Let promises be an empty list of promises.
    // 2. Copy the media element's list of pending play promises to promises.
    // 3. Clear the media element's list of pending play promises.
    GC::RootVector<GC::Ref<WebIDL::Promise>> promises;
    promises.extend(move(m_pending_play_promises));

    // 4. Return promises.
    return promises;
}

// https://html.spec.whatwg.org/multipage/media.html#resolve-pending-play-promises
void HTMLMediaElement::resolve_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises)
{
    auto& realm = HTML::relevant_realm(*this);

    // AD-HOC: An execution context is required for Promise resolving hooks.
    TemporaryExecutionContext execution_context { realm };

    // To resolve pending play promises for a media element with a list of promises promises, the user agent
    // must resolve each promise in promises with undefined.
    for (auto const& promise : promises)
        WebIDL::resolve_promise(promise);
}

// https://html.spec.whatwg.org/multipage/media.html#reject-pending-play-promises
void HTMLMediaElement::reject_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises, GC::Ref<WebIDL::DOMException> error)
{
    auto& realm = HTML::relevant_realm(*this);

    // AD-HOC: An execution context is required for Promise rejection hooks.
    TemporaryExecutionContext execution_context { realm };

    // To reject pending play promises for a media element with a list of promise promises and an exception name
    // error, the user agent must reject each promise in promises with error.
    for (auto const& promise : promises)
        WebIDL::reject_promise(promise, error);
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-controls
bool HTMLMediaElement::should_expose_user_interface() const
{
    // If the attribute is present, or if scripting is disabled for the media element, then the user agent should
    // expose a user interface to the user.
    return has_attribute(AttributeNames::controls) || is_scripting_disabled();
}

void HTMLMediaElement::update_controls()
{
    // The controls also show the Picture-in-Picture placeholder, so they exist while either is shown.
    if (!should_expose_user_interface() && !is_picture_in_picture_element()) {
        m_controls.clear();
        return;
    }

    if (m_controls.has_value())
        m_controls->update_visibility();
    else
        m_controls.emplace(*this, media_element_for_controls());
}

void HTMLMediaElement::media_element_for_controls_changed()
{
    if (!m_controls.has_value())
        return;
    m_controls.clear();
    update_controls();
}

void HTMLMediaElement::set_picture_in_picture_window_controls_in_use(bool in_use)
{
    if (m_controls.has_value())
        m_controls->set_picture_in_picture_window_controls_in_use(in_use);
}

}
