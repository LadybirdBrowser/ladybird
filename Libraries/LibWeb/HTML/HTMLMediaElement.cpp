/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGC/RootVector.h>
#include <LibMedia/MediaSupport.h>
#include <LibMedia/PlaybackDebugInfo.h>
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
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrack.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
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
#if defined(AK_OS_LINUX)
static_assert(sizeof(HTMLMediaElement) == 648);
static_assert(sizeof(HTMLAudioElement) == 648);
static_assert(sizeof(HTMLSourceElement) == 184);
#endif

// The tasks that the element queues for its text tracks.
enum class TextTrackEventTask : u8 {
    Enter,
    Exit,
    CueChange,
    AddTrack,
    RemoveTrack,
};

extern "C" {
// Defined in Bindings/Rust/src/html/text_track_list.rs.
void web_rust_text_track_list_time_marches_on(void* list, HTMLMediaElement::TimeMarchesOnReason);
void web_rust_text_track_list_unset_active_flag_of_cues(void* list);
void web_rust_text_track_list_set_blocked_on_parser(void* list);
void web_rust_text_track_list_media_element_popped_off_parser_stack(void* list);
void web_rust_text_track_list_media_element_tasks_removed(void* list);

// Declared in Bindings/Rust/src/html/text_track_list.rs.
double web_html_media_element_current_playback_position(HTMLMediaElement&);
bool web_html_media_element_show_poster(HTMLMediaElement&);
void web_html_media_element_pause_element(HTMLMediaElement&);
void web_html_media_element_queue_time_update_event_if_due(HTMLMediaElement&);
void web_html_media_element_text_track_mode_changed(HTMLMediaElement&);
void web_html_media_element_queue_text_track_event_task(HTMLMediaElement&, TextTrackEventTask, GC::Cell* target, void* other);
void web_html_media_element_queue_task(HTMLMediaElement&, GC::Cell*, void (*steps)(void*));
}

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
    Optional<u64> resource_length;
    bool resource_was_complete { false };
    bool download_is_suspended { false };
    bool may_suspend_after_first_frame { true };
    bool fetching_was_interrupted { false };
    RefPtr<Core::Timer> stall_timer;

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
    return HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element));
}

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, event_time_stamp_for_element(element));
}

static double media_duration_in_seconds(AK::Duration duration)
{
    if (duration == AK::Duration::max())
        return AK::Infinity<double>;
    return duration.to_seconds_f64();
}

HTMLMediaElement::HTMLMediaElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    // NB: libweb_rust finds the MediaCore of the element right after its HTMLElement base, see
    //     Rust/src/html/media.rs.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
    static_assert(offsetof(HTMLMediaElement, m_media_core) == sizeof(DOM::RustFFI::HTMLElementPrefix));
#pragma GCC diagnostic pop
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
    m_audio_tracks = AudioTrackList::create(this);
    m_video_tracks = VideoTrackList::create(this);
    m_text_tracks = TextTrackList::create(this);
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

        DOM::RustFFI::rust_html_media_resume_source_selection(&self);

        // NB: Make up for fetch and readiness updates that the event loop dropped while the window's document was
        //     destroyed. Both derive their state afresh, so they do nothing when none was dropped.
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.maybe_complete_remote_fetch();
            self.update_ready_state();
        }));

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
void HTMLMediaElement::queue_a_media_element_task(GC::Ref<GC::Function<void(HTMLMediaElement&)>> steps, Task::Retention retention)
{
    // To queue a media element task with a media element element and a series of steps steps, queue an element task on the media element's
    // media element event task source given element and steps.
    // AD-HOC: The task's document is found from the element's node document when the task is checked, rather than from
    //         the element's relevant global object when it's queued, so the task follows the element when it's adopted.
    //         And a task whose loss would leave the element's state stuck (a promise pending, a seek unfinished, a flag
    //         set) or the resource selection algorithm stalled is kept while its document can't run it, rather than
    //         removed when that document is destroyed.
    auto task_steps = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }, steps), [](auto& weak_self, auto& steps) {
        if (weak_self)
            steps->function()(*weak_self);
    });
    main_thread_event_loop().task_queue().add(Task::create_following_element(media_element_event_task_source(), *this, task_steps, retention));
}

void HTMLMediaElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_error);
    visitor.visit(m_audio_tracks);
    visitor.visit(m_video_tracks);
    visitor.visit(m_text_tracks);
    visitor.visit(m_document_observer);
    visitor.visit(m_media_core.source_candidate);
    visitor.visit(m_media_core.node_before_pointer);
    visitor.visit(m_pending_play_promises);
    for (auto const& promises : m_play_promises_held_for_kept_tasks)
        visitor.visit(promises.value);
    visitor.visit(m_selected_video_track);
    visitor.visit(m_attached_media_source);
    visitor.visit(m_assigned_media_provider_object);
    visitor.visit(m_playback_manager_failure_callback);
    if (m_remote_fetch_data)
        visitor.visit(m_remote_fetch_data->failure_callback);
    if (m_controls)
        m_controls->visit_edges(visitor);
    if (m_screen_wake_lock.has_value())
        m_screen_wake_lock->visit_edges(visitor);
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
        DOM::RustFFI::rust_html_media_preload_or_autoplay_attribute_changed(this);
    } else if (!namespace_.has_value() && name == HTML::AttributeNames::muted) {
        DOM::RustFFI::rust_html_media_muted_attribute_changed(this);
        if (m_controls)
            m_controls->muted_attribute_changed();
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
    set_media_flag(DOM::RustFFI::MEDIA_HAS_MEDIA_STREAM_PROVIDER, m_assigned_media_provider_object.has<GC::Ref<MediaCapture::MediaStream>>());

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
    if (is_playing_audio()) {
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

    // NB: The lock belongs to the old document's page, and the new document may differ in visibility.
    m_screen_wake_lock.clear();
    update_screen_wake_lock();

    update_pending_activity();
}

void HTMLMediaElement::cancel_the_fetching_process()
{
    m_current_fetch_generation++;
    set_media_flag(DOM::RustFFI::MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, false);
    m_remote_fetch_data.clear();
}

void HTMLMediaElement::set_error(GC::Ptr<MediaError> error)
{
    m_error = error;
    m_media_core.error_code = error ? static_cast<u8>(error->code()) : DOM::RustFFI::MEDIA_ERROR_NONE;
    document().page().active_media_session_tracker().mark_dirty();
}

static WebIDL::ExceptionOr<void> media_exception_to_exception_or(DOM::RustFFI::MediaException exception)
{
    switch (exception) {
    case DOM::RustFFI::MediaException::None:
        return {};
    case DOM::RustFFI::MediaException::IndexSizeError:
        return WebIDL::IndexSizeError::create("Volume must be in the range 0.0 to 1.0, inclusive"_utf16);
    case DOM::RustFFI::MediaException::NotSupportedError:
        return WebIDL::NotSupportedError::create("Playback rate is outside of the supported range."_utf16);
    }
    VERIFY_NOT_REACHED();
}

static Utf16FlyString const& event_name_of_media_task(DOM::RustFFI::MediaTask);

bool HTMLMediaElement::rust_media_step(DOM::Node* node, DOM::RustFFI::MediaStep step, double argument)
{
    using Step = DOM::RustFFI::MediaStep;
    auto& self = as<HTMLMediaElement>(*node);
    switch (step) {
    case Step::HasPlaybackManager:
        return self.m_playback_manager != nullptr;
    case Step::PlaybackManagerHasEnded:
        VERIFY(self.m_playback_manager != nullptr);
        return self.m_playback_manager->state() == Media::PlaybackState::Ended;
    case Step::IsAllowedToPlay:
        return self.is_allowed_to_play();
    case Step::NodeDocumentAllowsAutoplay:
        return !has_flag(self.document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedAutomaticFeatures)
            && self.document().is_allowed_to_use_feature(DOM::PolicyControlledFeature::Autoplay);
    case Step::MarkMediaSessionDirty:
        self.document().page().active_media_session_tracker().mark_dirty();
        return false;
    case Step::RequestRenderingUpdateForVideoFrameCallbacks:
        self.request_rendering_update_for_video_frame_callbacks();
        return false;
    case Step::PausePlaybackManager:
        if (self.m_playback_manager)
            self.m_playback_manager->pause();
        return false;
    case Step::PlayPlaybackManager:
        if (self.m_playback_manager)
            self.m_playback_manager->play();
        return false;
    case Step::UpdateAudioPlayState:
        self.update_audio_play_state();
        return false;
    case Step::UpdateScreenWakeLock:
        self.update_screen_wake_lock();
        return false;
    case Step::UpdateRepresentation:
        self.update_representation();
        return false;
    case Step::UpdateDownloadSuspension:
        self.update_download_suspension();
        return false;
    case Step::UpdatePendingActivity:
        // NB: This follows every change to the networkState.
        self.update_pending_activity();
        self.update_loading_state_pseudo_classes();
        return false;
    case Step::UpdateVolume:
        self.update_volume();
        return false;
    case Step::SetPlaybackManagerRate:
        if (self.m_playback_manager)
            self.m_playback_manager->set_playback_rate(static_cast<float>(argument));
        return false;
    case Step::SeekPlaybackManager:
    case Step::SeekPlaybackManagerApproximatelyForSpeed: {
        if (!self.m_playback_manager)
            return false;
        auto timestamp = AK::Duration::from_seconds_f64(argument);
        auto manager_seek_mode = Media::SeekMode::Accurate;
        if (step == Step::SeekPlaybackManagerApproximatelyForSpeed)
            manager_seek_mode = Media::SeekMode::ApproximateForSpeed;
        self.m_playback_manager->seek(timestamp, manager_seek_mode);
        return true;
    }
    case Step::InvalidateStyleAfterPausedChange:
        CSS::Invalidation::invalidate_style_after_media_paused_state_change(self, argument != 0);
        self.update_loading_state_pseudo_classes();
        return false;
    case Step::InvalidateStyleAfterSeekingChange:
        CSS::Invalidation::invalidate_style_after_media_seeking_state_change(self, argument != 0);
        return false;
    case Step::InvalidateStyleAfterMutedChange:
        CSS::Invalidation::invalidate_style_after_media_muted_state_change(self, argument != 0);
        return false;
    case Step::InvalidateStyleAfterReadyStateChange:
        self.update_loading_state_pseudo_classes();
        return false;
    case Step::StopSuspendingTheDownloadAfterFirstFrame:
        self.stop_suspending_the_download_after_first_frame();
        return false;
    case Step::HasAssignedMediaProviderObject:
        return !self.m_assigned_media_provider_object.has<Empty>();
    case Step::LoadAssignedMediaProviderObject:
        self.load_assigned_media_provider_object();
        return false;
    case Step::LoadSrcAttribute:
        self.load_src_attribute();
        return false;
    case Step::NodeDocumentIsFullyActive:
        return self.document().is_fully_active();
    case Step::FetchSourceCandidate:
        return self.fetch_source_candidate();
    case Step::FireErrorAtSourceCandidate: {
        auto& candidate = *self.m_media_core.source_candidate;
        candidate.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(candidate), HTML::EventNames::error));
        return false;
    }
    case Step::TimeMarchesOn:
        self.time_marches_on();
        return false;
    case Step::TimeMarchesOnForOtherReason:
        self.time_marches_on(TimeMarchesOnReason::Other);
        return false;
    case Step::UnsetActiveFlagOfCues:
        web_rust_text_track_list_unset_active_flag_of_cues(self.m_text_tracks.ptr());
        return false;
    case Step::UponCurrentPlaybackPositionPossiblyChanged:
        self.upon_current_playback_position_possibly_changed();
        return false;
    case Step::UponHasEndedPlaybackPossiblyChanged:
        self.upon_has_ended_playback_possibly_changed();
        return false;
    case Step::SetDelayingTheLoadEvent:
        self.set_delaying_the_load_event(argument != 0);
        return false;
    case Step::SetOfficialPlaybackPosition:
        self.set_official_playback_position(argument);
        return false;
    case Step::DurationChanged: {
        auto& tracker = self.document().page().active_media_session_tracker();
        tracker.media_element_became_audible(self);
        tracker.mark_dirty();
        return false;
    }
    case Step::SetNeedsRepaint:
        self.set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return false;
    case Step::AbortTheResourceSelectionAndPendingTasks:
        // https://w3c.github.io/media-playback-quality/#concepts
        // NB: The total and dropped video frame counts are "reset to 0 when the media element load algorithm is invoked".
        self.m_video_frame_counts_at_last_load = self.video_frame_counts();

        // NB: The resource selection algorithm in its children mode also resumes from changes to the element's
        //     children, so end it too.
        self.end_source_selection();

        main_thread_event_loop().task_queue().remove_tasks_matching([&](auto& task) {
            return task.source() == self.media_element_event_task_source();
        });
        self.m_play_promises_held_for_kept_tasks.clear();
        // AD-HOC: The task that performs automatic text track selection after a track element's text track is added
        //         is on the same task source, but nothing in the load algorithm queues it again. Queue it again, so
        //         that a track added in the same task as a load is still selected.
        web_rust_text_track_list_media_element_tasks_removed(self.m_text_tracks.ptr());
        return false;
    case Step::CancelTheFetchingProcess:
        self.cancel_the_fetching_process();
        return false;
    case Step::DetachAttachedMediaSource:
        self.detach_attached_media_source();
        return false;
    case Step::ForgetMediaResourceSpecificTracks:
        self.forget_media_resource_specific_tracks();
        return false;
    case Step::RejectPendingPlayPromisesForAbortedLoad: {
        auto promises = self.take_pending_play_promises();
        self.reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback was aborted"_utf16);
        return false;
    }
    case Step::FirePauseAndRejectPendingPlayPromisesForEndedPlayback: {
        auto promises = self.take_pending_play_promises();
        self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::pause));
        self.reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback has ended"_utf16);
        return false;
    }
    case Step::ResetTimelineOffset:
        self.m_timeline_offset = {};
        return false;
    case Step::ClearError:
        self.set_error(nullptr);
        return false;
    case Step::FireChangeAtTextTracks:
        self.m_text_tracks->event_target()->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::change));
        return false;
    case Step::FireEvent:
        self.dispatch_event(create_event_for_element(self, event_name_of_media_task(static_cast<DOM::RustFFI::MediaTask>(argument))));
        return false;
    case Step::RemoteFetchMaySuspend: {
        auto const& fetch_data = self.m_remote_fetch_data;
        if (!fetch_data || fetch_data->resource_was_complete || !fetch_data->may_suspend_after_first_frame)
            return false;
        return fetch_data->accepts_byte_ranges;
    }
    case Step::IsCurrentFetchGeneration:
        return argument == self.m_current_fetch_generation;
    case Step::NodeDocumentIsCompletelyLoaded:
        return self.document().readiness() == DocumentReadyState::Complete;
    case Step::FetchTheEntireRemoteResource:
        VERIFY(self.m_remote_fetch_data);
        self.run_remote_mode_resource_fetch_steps(0, ++self.m_current_fetch_generation);
        return false;
    case Step::HasRemoteFetch:
        return self.m_remote_fetch_data != nullptr;
    case Step::ProgressEventIsDue:
        return !self.m_last_progress_event_time.has_value() || MonotonicTime::now() - self.m_last_progress_event_time.value() > AK::Duration::from_milliseconds(350);
    case Step::DownloadIsSuspended:
        return self.m_remote_fetch_data && self.m_remote_fetch_data->download_is_suspended;
    case Step::RecordProgressEventTime:
        self.m_last_progress_event_time = MonotonicTime::now();
        return false;
    case Step::CloseRemoteStream:
        self.m_remote_fetch_data->stream->close();
        return false;
    case Step::PlaybackManagerIsBeginningSeek:
        return self.m_playback_manager->state() == Media::PlaybackState::BeginningSeek;
    case Step::UpdateTimelineOffsetFromMediaData:
        self.m_timeline_offset = self.m_playback_manager->start_time_realtime();
        return false;
    case Step::FollowDurationChangesOfPlaybackManager:
        self.m_playback_manager->on_duration_change = GC::weak_callback(self, [](auto& self, AK::Duration duration) {
            self.set_duration(media_duration_in_seconds(duration));
        });
        return false;
    case Step::SetVideoDimensionsFromSelectedVideoTrack:
        if (auto* video_element = as_if<HTMLVideoElement>(self); video_element && self.m_selected_video_track) {
            auto const& video_data = self.m_selected_video_track->track_in_playback_manager().video_data();
            video_element->set_intrinsic_video_dimensions(Gfx::Size<u32>(video_data.pixel_width, video_data.pixel_height));
        }
        return false;
    case Step::EnableAnAudioTrackIfNoneIsEnabled:
        if (!self.m_audio_tracks->has_enabled_track() && self.m_audio_tracks->length() > 0)
            self.m_audio_tracks->item(0)->set_enabled(true);
        return false;
    case Step::SelectAVideoTrackIfNoneIsSelected:
        if (self.m_video_tracks->selected_index() == -1 && self.m_video_tracks->length() > 0)
            self.m_video_tracks->item(0)->set_selected(true);
        return false;
    case Step::StartPlaybackManager:
        self.m_playback_manager->start();
        return false;
    case Step::NodeDocumentIsFullyActiveForItsObservers:
        return self.document().is_fully_active() && self.document().observers_consider_fully_active();
    case Step::IsDelayingTheLoadEvent:
        return self.m_delaying_the_load_event.has_value();
    case Step::HasAttachedMediaSource:
        return self.m_attached_media_source != nullptr;
    case Step::PlaybackStateIsUnsettled:
        return self.m_playback_manager && !self.m_playback_manager->playback_state_is_settled();
    }
    VERIFY_NOT_REACHED();
}

DOM::RustFFI::MediaBufferedAhead HTMLMediaElement::rust_media_buffered_ahead(DOM::Node* node)
{
    auto& self = as<HTMLMediaElement>(*node);
    auto current_time = self.m_playback_manager->current_time();
    auto current_range = self.m_playback_manager->buffered_time_ranges().time_ranges.range_at_or_after(current_time);
    auto current_range_end = current_range.has_value() ? current_range->end : AK::Duration::zero();
    u8 available_data = DOM::RustFFI::MEDIA_AVAILABLE_DATA_NONE;
    switch (self.m_playback_manager->available_data()) {
    case Media::AvailableData::None:
        break;
    case Media::AvailableData::Current:
        available_data = DOM::RustFFI::MEDIA_AVAILABLE_DATA_CURRENT;
        break;
    case Media::AvailableData::Future:
        available_data = DOM::RustFFI::MEDIA_AVAILABLE_DATA_FUTURE;
        break;
    }
    return {
        .available_data = available_data,
        .has_current_range = current_range.has_value(),
        .current_range_end = current_range_end.to_seconds_f64(),
        .playable_duration_in_nanoseconds = max(AK::Duration::zero(), current_range_end - current_time).to_nanoseconds(),
    };
}

void HTMLMediaElement::rust_set_media_error(DOM::Node* node, u8 code, size_t message)
{
    as<HTMLMediaElement>(*node).set_error(MediaError::create(static_cast<MediaError::Code>(code), Utf16String::from_raw(message)));
}

double HTMLMediaElement::rust_media_position(DOM::Node* node, DOM::RustFFI::MediaPosition position)
{
    auto& self = as<HTMLMediaElement>(*node);
    switch (position) {
    case DOM::RustFFI::MediaPosition::CurrentPlaybackPosition:
        return self.current_playback_position();
    case DOM::RustFFI::MediaPosition::EarliestPossiblePosition:
        return self.earliest_possible_position();
    case DOM::RustFFI::MediaPosition::PlaybackManagerEarliestPossiblePosition:
        return self.m_playback_manager->earliest_possible_position().to_seconds_f64();
    case DOM::RustFFI::MediaPosition::PlaybackManagerDuration:
        return media_duration_in_seconds(self.m_playback_manager->duration());
    }
    VERIFY_NOT_REACHED();
}

static Utf16FlyString const& event_name_of_media_task(DOM::RustFFI::MediaTask task)
{
    using Task = DOM::RustFFI::MediaTask;
    switch (task) {
    case Task::FireAbort:
        return HTML::EventNames::abort;
    case Task::FireCanplay:
        return HTML::EventNames::canplay;
    case Task::FireCanplaythrough:
        return HTML::EventNames::canplaythrough;
    case Task::FireDurationchange:
        return HTML::EventNames::durationchange;
    case Task::FireEmptied:
        return HTML::EventNames::emptied;
    case Task::FireEnded:
        return HTML::EventNames::ended;
    case Task::FireLoadeddata:
        return HTML::EventNames::loadeddata;
    case Task::FireLoadedmetadata:
        return HTML::EventNames::loadedmetadata;
    case Task::FireLoadstart:
        return HTML::EventNames::loadstart;
    case Task::FirePlay:
        return HTML::EventNames::play;
    case Task::FireRatechange:
        return HTML::EventNames::ratechange;
    case Task::FireSeeked:
        return HTML::EventNames::seeked;
    case Task::FireSeeking:
        return HTML::EventNames::seeking;
    case Task::FireVolumechange:
        return HTML::EventNames::volumechange;
    case Task::FireWaiting:
        return HTML::EventNames::waiting;
    case Task::FireError:
        return HTML::EventNames::error;
    case Task::FireProgress:
        return HTML::EventNames::progress;
    case Task::FireSuspend:
        return HTML::EventNames::suspend;
    default:
        VERIFY_NOT_REACHED();
    }
}

void HTMLMediaElement::rust_queue_media_element_task(DOM::Node* node, DOM::RustFFI::MediaTask task, u64 argument)
{
    using Task = DOM::RustFFI::MediaTask;
    auto& self = as<HTMLMediaElement>(*node);
    switch (task) {
    case Task::TimeUpdate:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            self.dispatch_time_update_event();
        }));
        return;
    case Task::ResolvePendingPlayPromises: {
        auto promises_id = self.hold_pending_play_promises_for_kept_task();
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(promises_id), [](auto promises_id, HTMLMediaElement& self) {
            auto promises = self.take_play_promises_held_for_kept_task(promises_id);
            self.resolve_pending_play_promises(promises);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    }
    case Task::InternalPauseSteps: {
        auto promises_id = self.hold_pending_play_promises_for_kept_task();
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(promises_id), [](auto promises_id, HTMLMediaElement& self) {
            auto promises = self.take_play_promises_held_for_kept_task(promises_id);

            // 1. Fire an event named timeupdate at the element.
            self.dispatch_time_update_event();

            // 2. Fire an event named pause at the element.
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::pause));

            // 3. Reject pending play promises with promises and an "AbortError" DOMException.
            self.reject_pending_play_promises<WebIDL::AbortError>(promises, "Media playback was paused"_utf16);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    }
    case Task::NotifyAboutPlaying: {
        auto promises_id = self.hold_pending_play_promises_for_kept_task();
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(promises_id, self.current_playback_position()), [](auto promises_id, auto& starting_position, HTMLMediaElement& self) {
            auto promises = self.take_play_promises_held_for_kept_task(promises_id);
            self.set_official_playback_position(starting_position);

            // 1. Fire an event named playing at the element.
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::playing));

            // 2. Resolve pending play promises with promises.
            self.resolve_pending_play_promises(promises);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    }
    case Task::SelectResourceInStableState:
    case Task::FailedWithElements:
    case Task::ContinueAfterFailure:
    case Task::StopDelayingTheLoadEventForWait:
    case Task::StopDelayingTheLoadEventWhileWaitingForAnImplementationDefinedEvent:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }),
            HTML::Task::Retention::KeptUntilNodeDocumentIsFullyActive);
        return;
    case Task::FinishSeeking:
    case Task::PauseIfEndedPlayback:
    case Task::NotifyAboutTextTrackChange:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    case Task::ResumeWaitingSourceSelection:
    case Task::SetNetworkStateToLoadingForMediaData:
    case Task::FireSuspendWhileWaitingForAnImplementationDefinedEvent:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }));
        return;
    default:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task), [](auto task, HTMLMediaElement& self) {
            // NB: The task that fires progress while the media data is fetched first sets is currently stalled to false.
            if (task == Task::FireProgress)
                self.set_is_currently_stalled(false);
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), event_name_of_media_task(task)));
        }));
        return;
    }
}

// https://html.spec.whatwg.org/multipage/media.html#fatal-decode-error
void HTMLMediaElement::set_decoder_error(Utf16String error_message)
{
    DOM::RustFFI::rust_html_media_set_decoder_error(this, error_message.raw_identity());
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
GC::Ref<TimeRanges> HTMLMediaElement::buffered() const
{
    // https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
    // The buffered attribute must return a new static normalized TimeRanges object that represents the ranges of the
    // media resource, if any, that the user agent has buffered, at the time the attribute is evaluated.
    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    // buffered.length MUST return 0.
    if (!m_playback_manager || m_media_stream_playback)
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
    if (isnan(duration()))
        return TimeRanges::create();

    if (!m_playback_manager) {
        TimeRanges::Range range { 0, duration() };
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

// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
double HTMLMediaElement::current_time() const
{
    // The currentTime attribute must, on getting, return the media element's default playback start position, unless that is zero,
    // in which case it must return the element's official playback position. The returned value must be expressed in seconds.
    if (m_media_core.default_playback_start_position != 0)
        return m_media_core.default_playback_start_position;

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:official-playback-position-2
    // Any time the user agent provides a stable state, the official playback position must be set to the current
    // playback position.
    auto task_generation = main_thread_event_loop().task_generation();
    if (m_media_core.official_playback_position_task_generation != task_generation) {
        m_media_core.official_playback_position_task_generation = task_generation;
        m_media_core.official_playback_position = current_playback_position();
    }

    return m_media_core.official_playback_position;
}

void HTMLMediaElement::set_current_time(double current_time)
{
    DOM::RustFFI::rust_html_media_set_current_time(this, current_time);
}

void HTMLMediaElement::fast_seek(double time)
{
    DOM::RustFFI::rust_html_media_fast_seek(this, time);
}

void HTMLMediaElement::seek_from_media_controls(double time)
{
    DOM::RustFFI::rust_html_media_seek_from_media_controls(this, time);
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
    m_media_core.official_playback_position = position;
    m_media_core.official_playback_position_task_generation = main_thread_event_loop().task_generation();

    // AD-HOC: Other browsers keep the ended attribute in line with the official playback position, so that a seek or
    //         load within a task is reflected by both, rather than only once the event loop reaches step 1.
    //         See https://github.com/whatwg/html/issues/11773
    update_ended_attribute();
}

double HTMLMediaElement::timeline_offset_in_milliseconds() const
{
    return m_timeline_offset.has_value()
        ? static_cast<double>(m_timeline_offset->milliseconds_since_epoch())
        : NAN;
}

void HTMLMediaElement::set_duration(double duration, Optional<double> playback_position_before_the_change)
{
    DOM::RustFFI::rust_html_media_set_duration(this, duration, playback_position_before_the_change.has_value(), playback_position_before_the_change.value_or(0));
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
    DOM::RustFFI::rust_html_media_pause(this);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
WebIDL::ExceptionOr<void> HTMLMediaElement::set_volume(double volume)
{
    return media_exception_to_exception_or(DOM::RustFFI::rust_html_media_set_volume(this, volume));
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
void HTMLMediaElement::set_muted(bool muted)
{
    DOM::RustFFI::rust_html_media_set_muted(this, muted);
}

void HTMLMediaElement::toggle_fullscreen()
{
    auto& document = this->document();

    if (document.fullscreen_element().ptr() == this)
        document.exit_fullscreen(nullptr);
    else
        request_fullscreen(nullptr);
}

// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
double HTMLMediaElement::effective_media_volume() const
{
    return DOM::RustFFI::rust_html_media_effective_media_volume(this);
}

void HTMLMediaElement::update_volume()
{
    if (m_playback_manager)
        m_playback_manager->set_volume(effective_media_volume());
}

// https://html.spec.whatwg.org/multipage/media.html#media-element-load-algorithm
WebIDL::ExceptionOr<void> HTMLMediaElement::load_element()
{
    // 1. Set this element's is currently stalled to false.
    set_media_flag(DOM::RustFFI::MEDIA_IS_CURRENTLY_STALLED, false);

    auto exception = DOM::RustFFI::rust_html_media_load_element(this, false);
    update_loading_state_pseudo_classes();
    return media_exception_to_exception_or(exception);
}

void HTMLMediaElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    if (has_media_flag(DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION)) {
        DOM::Node const* removed_child = nullptr;
        DOM::Node const* old_previous_sibling = nullptr;
        if (metadata.type == ChildrenChangedMetadata::Type::Removal) {
            removed_child = metadata.node.ptr();
            old_previous_sibling = metadata.old_previous_sibling.ptr();
        }
        DOM::RustFFI::rust_html_media_source_selection_children_changed(this, removed_child, old_previous_sibling, metadata.type == ChildrenChangedMetadata::Type::AllChildrenRemoved);
    }
}

void HTMLMediaElement::child_moved_out(DOM::Node const& child, GC::Ptr<DOM::Node> old_previous_sibling)
{
    if (!has_media_flag(DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION))
        return;
    DOM::RustFFI::rust_html_media_source_selection_child_moved_out(this, &child, old_previous_sibling.ptr());
}

void HTMLMediaElement::child_moved_in()
{
    if (has_media_flag(DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION))
        DOM::RustFFI::rust_html_media_source_selection_children_changed(this, nullptr, nullptr, false);
}

void HTMLMediaElement::end_source_selection()
{
    set_media_flag(DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION, false);
    m_media_core.source_candidate = nullptr;
    m_media_core.node_before_pointer = nullptr;
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
void HTMLMediaElement::load_assigned_media_provider_object()
{
    // -> If mode is object
    auto failed_with_media_provider = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }), [](auto& weak_self, Utf16String error_message) {
        if (!weak_self)
            return;
        auto& self = *weak_self;

        // 4. Failed with media provider: Reaching this step indicates that the media resource failed to load. Take pending play promises and queue
        //    a media element task given the media element to run the dedicated media source failure steps with the result.
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(error_message)), [](auto& error_message, HTMLMediaElement& self) {
            self.handle_media_source_failure(error_message);
        }),
            Task::Retention::KeptUntilNodeDocumentIsFullyActive);

        // 5. Wait for the task queued by the previous step to have executed.
        // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
    });

    // 1. ⌛ Set the currentSrc attribute to the empty string.
    m_media_core.current_src = {};

    // 2. End the synchronous section, continuing the remaining steps in parallel.

    // 3. Run the resource fetch algorithm with the assigned media provider object. If that algorithm returns without aborting this one,
    //    then the load failed.
    VERIFY(!m_assigned_media_provider_object.has<Empty>());
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(failed_with_media_provider), [](auto& failed_with_media_provider, HTMLMediaElement& self) {
        self.load_local_resource(self.m_assigned_media_provider_object, failed_with_media_provider);
    }),
        Task::Retention::KeptUntilNodeDocumentIsFullyActive);

    // 6. Return. The element won't attempt to load another resource until this algorithm is triggered again.
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
void HTMLMediaElement::load_src_attribute()
{
    // -> If mode is attribute
    auto failed_with_attribute = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }), [](auto& weak_self, Utf16String error_message) {
        if (!weak_self)
            return;
        auto& self = *weak_self;

        // 6. Failed with attribute: Reaching this step indicates that the media resource failed to load or that the given URL could not be parsed. Take
        //    pending play promises and queue a media element task given the media element to run the dedicated media source failure steps with the result.
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(error_message)), [](auto& error_message, HTMLMediaElement& self) {
            self.handle_media_source_failure(error_message);
        }),
            Task::Retention::KeptUntilNodeDocumentIsFullyActive);

        // 7. Wait for the task queued by the previous step to have executed.
        // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
    });

    // 1. ⌛ If the src attribute's value is the empty string, then end the synchronous section, and jump down to the failed with attribute step below.
    auto source = attribute(HTML::AttributeNames::src).value_or({});
    if (source.is_empty()) {
        failed_with_attribute->function()("The 'src' attribute is empty"_utf16);
        return;
    }

    // 2. ⌛ Let urlRecord be the result of encoding-parsing a URL given the src attribute's value,
    //    relative to the media element's node document when the src attribute was last changed.
    auto url_record = document().encoding_parse_url(source);

    // 3. ⌛ If urlRecord is not failure, then set the currentSrc attribute to the result of applying the URL serializer to urlRecord.
    if (url_record.has_value())
        m_media_core.current_src = utf16_string_from_url_ascii(url_record->serialize());

    // 4. End the synchronous section, continuing the remaining steps in parallel.

    // 5. If urlRecord was obtained successfully, run the resource fetch algorithm with urlRecord. If that algorithm returns without aborting this one,
    //    then the load failed.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(move(url_record), failed_with_attribute), [](auto& url_record, auto& failed_with_attribute, HTMLMediaElement& self) {
        if (url_record.has_value()) {
            self.load_url_resource(*url_record, failed_with_attribute);
            return;
        }
    }),
        Task::Retention::KeptUntilNodeDocumentIsFullyActive);

    // 8. Return. The element won't attempt to load another resource until this algorithm is triggered again.
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
bool HTMLMediaElement::fetch_source_candidate()
{
    auto& candidate = as<HTMLSourceElement>(*m_media_core.source_candidate);
    auto candidate_src = candidate.get_attribute(HTML::AttributeNames::src).value_or({});

    // 4. ⌛ Let urlRecord be the result of encoding-parsing a URL given candidate's src attribute's value, relative to candidate's node document when the src attribute was last changed.
    auto url_record = candidate.document().encoding_parse_url(candidate_src);

    // 5. ⌛ If urlRecord is failure, then end the synchronous section, and jump down to the failed with elements step below.
    if (!url_record.has_value())
        return false;

    // 6. ⌛ If candidate has a type attribute whose value, when parsed as a MIME type (including any codecs described by
    //    the codecs parameter, for types that define that parameter), represents a type that the user agent knows it
    //    cannot render, then end the synchronous section, and jump down to the failed with elements step below.
    // NB: An empty type attribute names no type, so unlike an unparseable one, it doesn't rule the source out.
    if (auto type = candidate.get_attribute(HTML::AttributeNames::type); type.has_value() && !type->is_empty()) {
        if (can_play_type(*type) == Bindings::CanPlayTypeResult::Empty)
            return false;
    }

    // 7. ⌛ Set the currentSrc attribute to the result of applying the URL serializer to urlRecord.
    m_media_core.current_src = utf16_string_from_url_ascii(url_record->serialize());

    // 8. End the synchronous section, continuing the remaining steps in parallel.

    // 9. Run the resource fetch algorithm with urlRecord. If that algorithm returns without aborting this one, then
    //    the load failed.
    // NB: The callback holds the element weakly, so a fetch that outlives the selection doesn't keep the element and
    //     its whole document alive. The element goes on with the selection until on_metadata_parsed(), and that's as
    //     long as the callback can run: Once readyState is past HAVE_NOTHING, every failure takes the media data
    //     processing steps instead (MEDIA_ERR_NETWORK or MEDIA_ERR_DECODE). Gecko/WebKit/Blink do so too.
    load_url_resource(*url_record, GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { *this }, m_media_core.source_selection), [](auto& weak_self, auto selection, Utf16String) {
        if (weak_self)
            DOM::RustFFI::rust_html_media_source_candidate_failed(&*weak_self, selection);
    }));
    return true;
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
        auto const* global_window = as_if<Window>(*document().relevant_global_event_target());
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

    // This is only reached via a media element task that runs only once the node document is fully active.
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
    m_remote_fetch_data->may_suspend_after_first_frame = show_poster();

    load_remote_resource(0);
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::update_download_suspension()
{
    if (!m_remote_fetch_data)
        return;

    auto should_suspend = DOM::RustFFI::rust_html_media_should_suspend_the_download(this);
    if (m_remote_fetch_data->download_is_suspended == should_suspend)
        return;
    m_remote_fetch_data->download_is_suspended = should_suspend;

    // NB: The stream lets any reads that are waiting finish before it stops the fetch, and when the download resumes,
    //     it fetches what reads are waiting on. An inactive document's stream stays idle until it becomes active.
    if (document().is_fully_active())
        m_remote_fetch_data->stream->set_may_idle(should_suspend);

    // NB: When the download resumes, processing the next media data sets the networkState back to NETWORK_LOADING.
    if (!should_suspend) {
        restart_stall_timeout();
        return;
    }

    // When a media element's download has been suspended, the user agent must queue a media element task given the
    // media element to set the networkState to NETWORK_IDLE and fire an event named suspend at the element.
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(m_remote_fetch_data->id), [](auto& fetch_data_id, HTMLMediaElement& self) {
        if (!self.m_remote_fetch_data || self.m_remote_fetch_data->id != fetch_data_id || !self.m_remote_fetch_data->download_is_suspended)
            return;
        self.set_network_state(NetworkState::Idle);
        self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::suspend));
    }),
        Task::Retention::KeptUntilRunnable);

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
    if (ready_state() < ReadyState::HaveCurrentData)
        return;
    stop_suspending_the_download_after_first_frame();
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
void HTMLMediaElement::load_remote_resource(u64 first_byte)
{
    auto fetch_generation = ++m_current_fetch_generation;
    if (DOM::RustFFI::rust_html_media_fetch_remote_resource(this, fetch_generation))
        run_remote_mode_resource_fetch_steps(first_byte, fetch_generation);
}

void HTMLMediaElement::run_remote_mode_resource_fetch_steps(u64 first_byte, u32 fetch_generation)
{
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

    // 7. If byteRange is not "entire resource", then:
    // NB: byteRange never "entire resource". We request a range even from the start of the resource,
    //     since some servers end the response early when it has no Range header.

    //    1. If byteRange[1] is "until end", then add a range header to request given byteRange[0].
    request->add_range_header(first_byte, {});
    m_remote_fetch_data->offset = first_byte;
    //    2. Otherwise, add a range header to request given byteRange[0] and byteRange[1].
    //    NB: We don't currently have any need to request a range with a delimited end.

    // 8. Fetch request, with processResponse set to the following steps given response response:
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };

    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak(*this), first_byte, fetch_generation), [](auto& weak_self, auto& first_byte, auto& fetch_generation, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        if (!weak_self)
            return;
        GC::Ref self = *weak_self;
        auto& fetch_data = self->m_remote_fetch_data;

        auto response_is_cors_cross_origin = response->is_cors_cross_origin();

        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        response = response->unsafe_response();

        // 1. Let global be the media element's node document's relevant global object.
        // NB: The task destination of a read is the relevant settings object of global.
        auto& global_settings_object = HTML::relevant_settings_object(*self);

        if (auto accept_ranges = response->header_list()->extract_header_list_values("Accept-Ranges"sv); accept_ranges.template has<Vector<ByteString>>())
            fetch_data->accepts_byte_ranges = accept_ranges.template get<Vector<ByteString>>().contains([](auto const& units) { return units == "bytes"sv; });

        // 4. If the result of verifying response given the current media resource and byteRange is false, then abort these steps.
        // NOTE: We do this step before creating the updateMedia task so that we can invoke the failure callback.
        auto maybe_verify_response_failure = self->verify_response_or_get_failure_reason(response, first_byte);
        if (maybe_verify_response_failure.has_value()) {
            // NB: A response to a range fetch that a later one has replaced has nothing left to report.
            if (fetch_generation != self->m_current_fetch_generation)
                return;

            // AD-HOC: A server answers 416 when no bytes exist from the start of the range, so the resource ends there.
            if (response->status() == 416) {
                fetch_data->fetch_controller = nullptr;
                fetch_data->stream->close();
                return;
            }

            // -> If the media data cannot be fetched at all, due to network errors, causing the user agent to give up trying to
            //    fetch the resource
            if (self->ready_state() == ReadyState::HaveNothing) {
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
                weak_self->set_media_flag(DOM::RustFFI::MEDIA_DATA_IS_CORS_CROSS_ORIGIN, true);
            fetch_data->stream->add_chunk_at(fetch_data->offset, media_data.bytes());
            fetch_data->offset += media_data.size();
            weak_self->restart_stall_timeout();

            weak_self->queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
                self.process_media_data(DOM::RustFFI::MediaFetchingStatus::Ongoing);
            }));
        });

        // 3. Let processEndOfMedia be the following step: If the fetching process has completes without errors, including decoding the media data,
        //    and if all of the data is available to the user agent without network access, then, the user agent must move on to the final step below.
        //    This might never happen, e.g. when streaming an infinite resource such as web radio, or if the resource is longer than the user agent's
        //    ability to cache data.
        auto response_is_partial = response->status() == 206;
        auto process_end_of_media = GC::create_function(self->heap(), GC::captures(GC::Weak(self), first_byte, fetch_generation, response_is_partial), [](auto& weak_self, auto& first_byte, auto& fetch_generation, auto& response_is_partial) {
            if (!weak_self)
                return;
            if (fetch_generation != weak_self->m_current_fetch_generation)
                return;

            auto& fetch_data = weak_self->m_remote_fetch_data;
            fetch_data->fetch_controller = nullptr;

            // AD-HOC: A server may send only part of the range that was requested, and leave the client to request the
            //         rest (RFC 9110, section 15.3.7).
            auto received_data = fetch_data->offset > first_byte;
            auto reached_resource_end = fetch_data->resource_length.has_value() && fetch_data->offset >= fetch_data->resource_length.value();
            if (response_is_partial && received_data && !reached_resource_end) {
                weak_self->run_remote_mode_resource_fetch_steps(fetch_data->offset, ++weak_self->m_current_fetch_generation);
                return;
            }

            fetch_data->stream->close();
        });

        // 5. Otherwise, incrementally read response's body given updateMedia, processEndOfMedia, an empty algorithm, and global.

        // AD-HOC: We need to pass a non-empty error algorithm in order to invoke the requisite steps.
        auto process_body_error = GC::create_function(self->heap(), GC::captures(GC::Weak(self), fetch_generation), [](auto& weak_self, auto& fetch_generation, Streams::StreamError) {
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

        response->body()->incrementally_read(HTML::relevant_settings_object(*self), update_media, process_end_of_media, process_body_error, GC::Ref { global_settings_object });
    });

    m_remote_fetch_data->fetch_controller = Fetch::Fetching::fetch(HTML::relevant_settings_object(*this), request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
    restart_stall_timeout();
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

                media_source->set_assigned_to_media_element(*this);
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
            m_playback_manager = document().page().client().create_media_playback_manager(Media::PlaybackMode::Live);
            install_playback_debug_info_reporter();
            set_media_flag(DOM::RustFFI::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, false);
            set_media_flag(DOM::RustFFI::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, false);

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
            set_media_flag(DOM::RustFFI::MEDIA_PLAYS_MEDIA_STREAM, true);
            m_media_stream_playback->on_track_added = GC::weak_callback(*this, [](auto& self, Media::Track const& track, Utf16String const& media_stream_track_id) {
                self.on_media_stream_track_added(track, media_stream_track_id);
            });
            m_media_stream_playback->on_track_removed = GC::weak_callback(*this, [](auto& self, u64 track_identifier) {
                self.on_media_stream_track_removed(track_identifier);
            });
            m_media_stream_playback->on_active_change = GC::weak_callback(*this, [](auto& self, bool active) {
                self.on_media_stream_active_change(active);
            });
            m_media_stream_playback->on_track_failed = GC::weak_callback(*this, [](auto& self) {
                self.update_media_stream_ready_state();
            });
            update_volume();
            m_playback_manager->start();

            set_media_flag(DOM::RustFFI::MEDIA_STREAM_HAS_BEEN_ACTIVE, false);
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
Optional<Utf16String> HTMLMediaElement::verify_response_or_get_failure_reason(GC::Ref<Fetch::Infrastructure::ResponseView> response, u64 first_byte)
{
    // 1. If response is a network error, then return false.
    if (response->is_network_error()) {
        VERIFY(response->network_error_message().has_value());
        return Utf16String::from_utf8(*response->network_error_message());
    }

    // 2. If byteRange is "entire resource", then return true.
    // NB: We always fetch a range.

    // 3. Let internalResponse be response's unsafe response.
    auto internal_response = response->unsafe_response();

    // 4. If internalResponse's status is 200, then return true.
    if (internal_response->status() == 200) {
        m_remote_fetch_data->offset = 0;
        if (auto content_length = internal_response->header_list()->extract_length(); content_length.has<u64>())
            m_remote_fetch_data->stream->set_expected_size(content_length.get<u64>());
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
    if (content_range.first_byte_pos != first_byte)
        return Utf16String::formatted("Content-Range does not begin at the requested byte {}: {}", first_byte, internal_response->header_list()->get("Content-Range"sv));

    m_remote_fetch_data->offset = content_range.first_byte_pos;
    if (content_range.complete_length.has_value()) {
        m_remote_fetch_data->resource_length = content_range.complete_length.value();
        m_remote_fetch_data->stream->set_expected_size(content_range.complete_length.value());
    }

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
        // Tasks that the stopped fetch already queued must not continue it.
        m_current_fetch_generation++;
        return;
    }

    if (!m_remote_fetch_data->accepts_byte_ranges) {
        if (!fetch_controller)
            load_remote_resource(0);
        return;
    }

    if (fetch_controller) {
        fetch_controller->stop_fetch();
        fetch_controller = nullptr;
    }

    load_remote_resource(offset.value());
}

void HTMLMediaElement::set_audio_track_enabled(AudioTrack& audio_track, bool enabled)
{
    update_playback_of_audio_track(audio_track, enabled);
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
    return has_media_flag(DOM::RustFFI::MEDIA_DATA_IS_CORS_CROSS_ORIGIN);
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
    if (ready_state() >= ReadyState::HaveCurrentData && !m_active_video_sink->frame_is_up_to_date()) {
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

void HTMLMediaElement::set_selected_video_track(GC::Ptr<HTML::VideoTrack> video_track)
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
    video_track.unselect_the_other_tracks_in_the_media_element(*m_video_tracks);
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
        if (track == preferred_audio_track && !has_media_flag(DOM::RustFFI::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK)) {
            enable = TriState::True;
            set_media_flag(DOM::RustFFI::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, true);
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
    auto event = create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)), EventNames::addtrack, audio_track);
    m_audio_tracks->event_target()->dispatch_event(event);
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
        if (track == preferred_video_track && !has_media_flag(DOM::RustFFI::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK)) {
            enable = TriState::True;
            set_media_flag(DOM::RustFFI::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, true);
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
    auto event = create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)), HTML::EventNames::addtrack, video_track);
    m_video_tracks->event_target()->dispatch_event(event);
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
        m_video_tracks->event_target()->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)), EventNames::addtrack, video_track));
        update_media_stream_ready_state();
        return;
    }

    // All of the stream's audio tracks are enabled, and play mixed together.
    auto audio_track = AudioTrack::create(*this, track);
    audio_track->set_id(media_stream_track_id);
    m_audio_tracks->add_track(audio_track);
    audio_track->set_enabled(true);

    m_audio_tracks->event_target()->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)), EventNames::addtrack, audio_track));
    update_media_stream_ready_state();
}

// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
void HTMLMediaElement::on_media_stream_active_change(bool active)
{
    if (!m_media_stream_playback)
        return;

    if (active && !has_media_flag(DOM::RustFFI::MEDIA_STREAM_HAS_BEEN_ACTIVE)) {
        set_media_flag(DOM::RustFFI::MEDIA_STREAM_HAS_BEEN_ACTIVE, true);
        update_media_stream_ready_state();
        return;
    }

    // NB: A stream that has stopped being active ends playback once the media it gave has played out, at which point
    //     the playback manager has ended. See has_ended_playback().
    if (active && m_playback_manager->state() == Media::PlaybackState::Ended && has_attribute(HTML::AttributeNames::autoplay)) {
        // Once playback has ended, it won't resume if new MediaStreamTracks are added to the MediaStream unless
        // autoplay is true or the element is restarted, e.g., by the web application calling play().
        // NB: Resuming by itself is autoplaying, which the user agent has to allow as it would at first.
        if (is_allowed_to_play())
            play_element();
    }
    upon_has_ended_playback_possibly_changed();
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::update_media_stream_ready_state()
{
    if (!m_media_stream_playback || !has_media_flag(DOM::RustFFI::MEDIA_STREAM_HAS_BEEN_ACTIVE) || ready_state() >= ReadyState::HaveMetadata)
        return;

    // -> Once enough of the media data has been fetched to determine the duration of the media resource, its
    //    dimensions, and other metadata
    // NB: Like other browsers, the element has the metadata of a stream once the stream has a track to play, and once
    //     its tracks have been added, video tracks with their dimensions.
    if (m_media_stream_playback->is_adding_tracks())
        return;

    // NB: A MediaStream is live and unbounded, so its duration is infinite and its data is always as complete as it
    //     will get.
    set_duration(AK::Infinity<double>);
    set_ready_state(ReadyState::HaveMetadata);
    set_ready_state(ReadyState::HaveEnoughData);
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
void HTMLMediaElement::on_media_stream_track_removed(u64 track_identifier)
{
    // NB: A MediaStreamTrack that leaves the stream, or ends while the stream goes on, ends the track that played it,
    //     all of whose media data is then before the earliest possible position, as a stream has only the present to
    //     play.
    // If at any time the user agent learns that an audio or video track has ended and all media data relating to that
    // track corresponds to parts of the media timeline that are before the earliest possible position, the user agent
    // may queue a media element task given the media element to run these steps:
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(track_identifier), [](u64 track_identifier, HTMLMediaElement& self) {
        if (!self.m_media_stream_playback)
            return;

        // 1. Remove the track from the audioTracks attribute's AudioTrackList object or the videoTracks attribute's
        //    VideoTrackList object as appropriate.
        GC::Ptr<VideoTrack> video_track;
        for (size_t i = 0; i < self.m_video_tracks->length(); ++i) {
            if (auto candidate = self.m_video_tracks->item(i); candidate->track_in_playback_manager().identifier() == track_identifier)
                video_track = candidate;
        }
        if (video_track) {
            auto was_selected = video_track->selected();
            self.remove_video_track(*video_track);

            // 2. Fire an event named removetrack at the media element's aforementioned AudioTrackList or VideoTrackList
            //    object, using TrackEvent, with the track attribute initialized to the AudioTrack or VideoTrack object
            //    representing the track.
            self.m_video_tracks->event_target()->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)), EventNames::removetrack, GC::Ref { *video_track }));

            // NB: Like other browsers, the element goes on to show another of the stream's video tracks, rather than
            //     none.
            if (was_selected && self.m_video_tracks->selected_index() == -1 && self.m_video_tracks->length() > 0)
                self.m_video_tracks->item(0)->set_selected(true);
            return;
        }

        GC::Ptr<AudioTrack> audio_track;
        for (size_t i = 0; i < self.m_audio_tracks->length(); ++i) {
            if (auto candidate = self.m_audio_tracks->item(i); candidate->track_in_playback_manager().identifier() == track_identifier)
                audio_track = candidate;
        }
        if (!audio_track) {
            // NB: The track may have left before it was added, while the element was waiting for it.
            self.update_media_stream_ready_state();
            return;
        }
        self.remove_audio_track(*audio_track);
        self.m_audio_tracks->event_target()->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)), EventNames::removetrack, GC::Ref { *audio_track }));
    }),
        Task::Retention::KeptUntilRunnable);
}

void HTMLMediaElement::on_metadata_parsed(SourceType source_type)
{
    DOM::RustFFI::rust_html_media_metadata_parsed(this, source_type == SourceType::Remote);
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::set_up_playback_manager_for_remote()
{
    m_playback_manager = document().page().client().create_media_playback_manager();
    install_playback_debug_info_reporter();

    m_playback_manager->set_playback_rate(static_cast<float>(m_media_core.playback_rate));
    update_volume();

    set_media_flag(DOM::RustFFI::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, false);
    set_media_flag(DOM::RustFFI::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, false);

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
        if (self.m_controls)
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
        if (self.ready_state() != ReadyState::HaveNothing) {
            self.set_decoder_error(move(error_description));
            return;
        }

        // -> If the media data can be fetched but is found by inspection to be in an unsupported format, or can otherwise not be rendered at all
        VERIFY(self.m_playback_manager_failure_callback);
        auto failure_callback = exchange(self.m_playback_manager_failure_callback, nullptr);
        failure_callback->function()(move(error_description));
    }),
        Task::Retention::KeptUntilRunnable);
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::set_up_playback_manager_for_local(GC::Ref<GC::Function<void(Utf16String)>> failure_callback)
{
    m_playback_manager = document().page().client().create_media_playback_manager();
    install_playback_debug_info_reporter();

    m_playback_manager->set_playback_rate(static_cast<float>(m_media_core.playback_rate));
    update_volume();

    set_media_flag(DOM::RustFFI::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, false);
    set_media_flag(DOM::RustFFI::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, false);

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
            self.process_media_data(DOM::RustFFI::MediaFetchingStatus::Ongoing);
            self.update_ready_state();
        }));
    });

    m_playback_manager->on_seekable_ranges_change = GC::weak_callback(*this, [](auto& self) {
        if (self.m_controls)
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
        self.process_media_data(DOM::RustFFI::MediaFetchingStatus::Interrupted);
    }),
        Task::Retention::KeptUntilRunnable);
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
        process_media_data(DOM::RustFFI::MediaFetchingStatus::Complete);
}

// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
void HTMLMediaElement::process_media_data(DOM::RustFFI::MediaFetchingStatus fetching_status)
{
    DOM::RustFFI::rust_html_media_process_media_data(this, fetching_status);
}

// https://html.spec.whatwg.org/multipage/media.html#dedicated-media-source-failure-steps
void HTMLMediaElement::handle_media_source_failure(Utf16String const& error_message)
{
    auto promises = take_pending_play_promises();
    if (!DOM::RustFFI::rust_html_media_dedicated_media_source_failure_steps(this, error_message.raw_identity()))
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
    m_attached_media_source->detach_from_media_element();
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
    set_media_flag(DOM::RustFFI::MEDIA_DATA_IS_CORS_CROSS_ORIGIN, false);
    m_audio_tracks->remove_all_tracks();
    m_video_tracks->remove_all_tracks();
    update_audio_play_state();
    if (m_media_stream_playback) {
        m_media_stream_playback->stop();
        m_media_stream_playback.clear();
        set_media_flag(DOM::RustFFI::MEDIA_PLAYS_MEDIA_STREAM, false);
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

void HTMLMediaElement::set_ready_state(ReadyState ready_state)
{
    DOM::RustFFI::rust_html_media_set_ready_state(this, to_underlying(ready_state));
}

// https://w3c.github.io/media-source/#buffer-monitoring
void HTMLMediaElement::update_ready_state()
{
    DOM::RustFFI::rust_html_media_update_ready_state(this);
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
        if (self.ready_state() >= ReadyState::HaveMetadata)
            self.update_ready_state();
    }));

    VERIFY(m_playback_manager);
    auto state = m_playback_manager->state();
    if (seeking() && !first_is_one_of(state, Media::PlaybackState::BeginningSeek, Media::PlaybackState::Seeking))
        finish_seeking_element();

    start_or_stop_playback_position_update_timer();

    if (state == Media::PlaybackState::Ended && !m_error) {
        upon_current_playback_position_possibly_changed();
        reached_end_of_media_playback();
    }

    upon_has_ended_playback_possibly_changed();
}

void HTMLMediaElement::play_element()
{
    DOM::RustFFI::rust_html_media_play_element(this);
}

void HTMLMediaElement::pause_element()
{
    DOM::RustFFI::rust_html_media_pause_element(this);
}

void HTMLMediaElement::set_playback_rate_from_user(double playback_rate)
{
    DOM::RustFFI::rust_html_media_set_playback_rate_from_user(this, playback_rate);
}

void HTMLMediaElement::seek_element(double playback_position)
{
    DOM::RustFFI::rust_html_media_seek_element(this, playback_position);
}

void HTMLMediaElement::on_playback_manager_seek_decided(Media::SeekDecision decision)
{
    DOM::RustFFI::rust_html_media_seek_decided(this, decision == Media::SeekDecision::Seek);
}

void HTMLMediaElement::finish_seeking_element()
{
    DOM::RustFFI::rust_html_media_finish_seeking_element(this);
}

void HTMLMediaElement::update_audio_play_state()
{
    // AD-HOC: The element counts as playing audio for its document's timer exemption only while it can produce audible
    //         output.
    auto const is_playing_audio = has_media_flag(DOM::RustFFI::MEDIA_HAS_STARTED_PLAYBACK)
        && m_audio_tracks->has_enabled_track()
        && effective_media_volume() > 0;
    if (this->is_playing_audio() == is_playing_audio)
        return;

    set_media_flag(DOM::RustFFI::MEDIA_IS_PLAYING_AUDIO, is_playing_audio);
    auto& tracker = document().page().active_media_session_tracker();
    if (is_playing_audio)
        tracker.media_element_became_audible(*this);
    tracker.mark_dirty();
    document().media_element_audio_play_state_changed({});
}

void HTMLMediaElement::set_show_poster(bool show_poster)
{
    DOM::RustFFI::rust_html_media_set_show_poster(this, show_poster);
}

void HTMLMediaElement::set_paused(bool paused)
{
    DOM::RustFFI::rust_html_media_set_paused(this, paused);
}

void HTMLMediaElement::set_seeking(bool seeking)
{
    DOM::RustFFI::rust_html_media_set_seeking(this, seeking);
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-buffering
bool HTMLMediaElement::matches_buffering_pseudo_class() const
{
    // The :buffering pseudo-class must match all media elements whose paused attribute is false, networkState
    // attribute is NETWORK_LOADING, and ready state is HAVE_CURRENT_DATA or less.
    return !paused() && network_state() == NetworkState::Loading && ready_state() <= ReadyState::HaveCurrentData;
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-stalled
bool HTMLMediaElement::matches_stalled_pseudo_class() const
{
    // The :stalled pseudo-class must match all media elements that match the :buffering pseudo-class and whose is
    // currently stalled is true.
    return matches_buffering_pseudo_class() && has_media_flag(DOM::RustFFI::MEDIA_IS_CURRENTLY_STALLED);
}

// https://html.spec.whatwg.org/multipage/media.html#stall-timeout
void HTMLMediaElement::restart_stall_timeout()
{
    auto& fetch_data = *m_remote_fetch_data;
    if (fetch_data.stall_timer) {
        fetch_data.stall_timer->restart();
        return;
    }

    // The media element stall timeout is an implementation-defined length of time, which should be about three seconds.
    static constexpr int STALL_TIMEOUT_MS = 3000;
    fetch_data.stall_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(STALL_TIMEOUT_MS), GC::weak_callback(*this, [](auto& self) {
        // When a media element that is actively attempting to obtain media data has failed to receive any data for a
        // duration equal to the media element stall timeout, the user agent must queue a media element task given the
        // media element to:
        auto const& fetch_data = self.m_remote_fetch_data;
        if (!fetch_data || !fetch_data->fetch_controller || fetch_data->download_is_suspended)
            return;
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(fetch_data->id), [](auto& fetch_data_id, HTMLMediaElement& self) {
            if (!self.m_remote_fetch_data || self.m_remote_fetch_data->id != fetch_data_id)
                return;

            // 1. Set the element's is currently stalled to true.
            self.set_is_currently_stalled(true);

            // 2. Fire an event named stalled at the element.
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::stalled));
        }));
    }));
    fetch_data.stall_timer->start();
}

void HTMLMediaElement::set_is_currently_stalled(bool is_currently_stalled)
{
    set_media_flag(DOM::RustFFI::MEDIA_IS_CURRENTLY_STALLED, is_currently_stalled);
    update_loading_state_pseudo_classes();
}

void HTMLMediaElement::update_loading_state_pseudo_classes()
{
    auto was_buffering = has_media_flag(DOM::RustFFI::MEDIA_MATCHED_BUFFERING_PSEUDO_CLASS);
    auto was_stalled = has_media_flag(DOM::RustFFI::MEDIA_MATCHED_STALLED_PSEUDO_CLASS);
    set_media_flag(DOM::RustFFI::MEDIA_MATCHED_BUFFERING_PSEUDO_CLASS, matches_buffering_pseudo_class());
    set_media_flag(DOM::RustFFI::MEDIA_MATCHED_STALLED_PSEUDO_CLASS, matches_stalled_pseudo_class());
    CSS::Invalidation::invalidate_style_after_media_loading_state_change(*this, was_buffering, was_stalled);
}

// https://html.spec.whatwg.org/multipage/media.html#eligible-for-autoplay
bool HTMLMediaElement::is_eligible_for_autoplay() const
{
    return DOM::RustFFI::rust_html_media_is_eligible_for_autoplay(this);
}

void HTMLMediaElement::set_network_state(NetworkState network_state)
{
    m_media_core.network_state = to_underlying(network_state);
    update_pending_activity();
    update_loading_state_pseudo_classes();
}

void HTMLMediaElement::set_delaying_the_load_event(bool delaying)
{
    if (delaying)
        m_delaying_the_load_event.emplace(document());
    else
        m_delaying_the_load_event.clear();
    update_pending_activity();
}

void HTMLMediaElement::update_pending_activity()
{
    relevant_window_or_worker_global_scope(*this).set_has_pending_activity(*this, DOM::RustFFI::rust_html_media_should_be_kept_alive(this));
}

// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
bool HTMLMediaElement::is_allowed_to_play() const
{
    // A media element is said to be allowed to play if the user agent and the system allow media playback in the
    // current context.
    auto is_audible = effective_media_volume() == 0.0 ? IsAudible::No : IsAudible::Yes;
    return system_allows_media_playback(document(), is_audible);
}

void HTMLMediaElement::upon_has_ended_playback_possibly_changed()
{
    run_when_event_loop_reaches_step_1(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // The ended attribute must return true if, the last time the event loop reached step 1, the media element had ended
        // playback and the direction of playback was forwards, and false otherwise.
        self.update_ended_attribute();
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
void HTMLMediaElement::update_ended_attribute()
{
    DOM::RustFFI::rust_html_media_update_ended_attribute(this);
}

// https://html.spec.whatwg.org/multipage/media.html#reaches-the-end
void HTMLMediaElement::reached_end_of_media_playback()
{
    DOM::RustFFI::rust_html_media_reached_end_of_media_playback(this);
}

void HTMLMediaElement::dispatch_time_update_event()
{
    ScopeGuard guard { [this] { set_media_flag(DOM::RustFFI::MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER, false); } };
    set_media_flag(DOM::RustFFI::MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER, true);

    m_last_time_update_event_time = MonotonicTime::now();

    dispatch_event(create_event_for_element(*this, HTML::EventNames::timeupdate));
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void HTMLMediaElement::set_blocked_on_parser()
{
    web_rust_text_track_list_set_blocked_on_parser(m_text_tracks.ptr());
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void HTMLMediaElement::did_pop_off_parser_stack_of_open_elements()
{
    web_rust_text_track_list_media_element_popped_off_parser_stack(m_text_tracks.ptr());
}

// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
void HTMLMediaElement::time_marches_on(TimeMarchesOnReason reason)
{
    web_rust_text_track_list_time_marches_on(m_text_tracks.ptr(), reason);
}

double web_html_media_element_current_playback_position(HTMLMediaElement& element)
{
    return element.current_playback_position();
}

bool web_html_media_element_show_poster(HTMLMediaElement& element)
{
    return element.show_poster();
}

void web_html_media_element_pause_element(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_pause_element(&element);
}

// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
void HTMLMediaElement::queue_time_update_event_if_due()
{
    // 6. ...if the user agent has not fired a timeupdate event at the element in the past 15 to 250ms and is not still
    //    running event handlers for such an event, then the user agent must queue a media element task given the media
    //    element to fire an event named timeupdate at the element.
    if (has_media_flag(DOM::RustFFI::MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER))
        return;

    constexpr auto interval = AK::Duration::from_milliseconds(250);
    auto now = MonotonicTime::now();
    if (m_last_time_update_event_time.has_value() && now - *m_last_time_update_event_time <= interval)
        return;

    m_last_time_update_event_time = now;
    queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
        self.dispatch_time_update_event();
    }));
}

void web_html_media_element_queue_time_update_event_if_due(HTMLMediaElement& element)
{
    element.queue_time_update_event_if_due();
}

// https://html.spec.whatwg.org/multipage/media.html#pending-text-track-change-notification-flag
void web_html_media_element_text_track_mode_changed(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_text_track_mode_changed(&element);
}

void web_html_media_element_queue_task(HTMLMediaElement& element, GC::Cell* cell, void (*steps)(void*))
{
    // NB: Losing the task with its document would leave the text tracks of the element unselected after it is adopted.
    element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps, HTMLMediaElement&) {
        steps(cell.ptr());
    }),
        Task::Retention::KeptUntilRunnable);
}

void web_html_media_element_queue_text_track_event_task(HTMLMediaElement& element, TextTrackEventTask task, GC::Cell* target, void* other)
{
    GC::Ref event_target = static_cast<DOM::EventTarget&>(*target);
    if (task == TextTrackEventTask::AddTrack || task == TextTrackEventTask::RemoveTrack) {
        GC::Ref track = *static_cast<TextTrack*>(other);
        element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, event_target, track), [](auto& task, auto& target, auto& track, HTMLMediaElement& self) {
            auto const& name = task == TextTrackEventTask::AddTrack ? HTML::EventNames::addtrack : HTML::EventNames::removetrack;
            target->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)), name, track));
        }));
        return;
    }
    GC::Ptr track_element = static_cast<HTMLTrackElement*>(static_cast<GC::Cell*>(other));
    element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, event_target, track_element), [](auto& task, auto& target, auto& track_element, HTMLMediaElement& self) {
        auto const& name = task == TextTrackEventTask::Enter ? HTML::EventNames::enter : task == TextTrackEventTask::Exit ? HTML::EventNames::exit
                                                                                                                          : HTML::EventNames::cuechange;
        target->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), name));
        if (track_element)
            track_element->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::cuechange));
    }));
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

u64 HTMLMediaElement::hold_pending_play_promises_for_kept_task()
{
    auto id = ++m_next_held_play_promises_id;
    m_play_promises_held_for_kept_tasks.set(id, move(m_pending_play_promises));
    return id;
}

GC::RootVector<GC::Ref<WebIDL::Promise>> HTMLMediaElement::take_play_promises_held_for_kept_task(u64 id)
{
    GC::RootVector<GC::Ref<WebIDL::Promise>> promises;
    if (auto it = m_play_promises_held_for_kept_tasks.find(id); it != m_play_promises_held_for_kept_tasks.end()) {
        promises.extend(move(it->value));
        m_play_promises_held_for_kept_tasks.remove(it);
    }
    return promises;
}

// https://html.spec.whatwg.org/multipage/media.html#resolve-pending-play-promises
void HTMLMediaElement::resolve_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises)
{
    // AD-HOC: An execution context is required for Promise resolving hooks.
    TemporaryExecutionContext execution_context { relevant_settings_object(*this) };

    // To resolve pending play promises for a media element with a list of promises promises, the user agent
    // must resolve each promise in promises with undefined.
    for (auto const& promise : promises)
        WebIDL::resolve_promise(promise);
}

// https://html.spec.whatwg.org/multipage/media.html#reject-pending-play-promises
void HTMLMediaElement::reject_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises, GC::Ref<WebIDL::DOMException> error)
{
    // AD-HOC: An execution context is required for Promise rejection hooks.
    TemporaryExecutionContext execution_context { relevant_settings_object(*this) };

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
    // The controls also show the Picture-in-Picture placeholder and the statistics overlay, so they exist while any of
    // them is shown.
    if (!should_expose_user_interface() && !is_picture_in_picture_element() && !m_is_showing_statistics) {
        m_controls.clear();
        return;
    }

    if (m_controls)
        m_controls->update_visibility();
    else
        m_controls = make<MediaControls>(*this, media_element_for_controls());
}

void HTMLMediaElement::media_element_for_controls_changed()
{
    if (!m_controls)
        return;
    m_controls.clear();
    update_controls();
}

void HTMLMediaElement::set_showing_statistics(bool showing)
{
    if (m_is_showing_statistics == showing)
        return;
    m_is_showing_statistics = showing;
    update_controls();
}

// Only the few controls that show statistics listen, so they are kept here rather than on every media element.
struct PlaybackDebugInfoListener {
    GC::Weak<HTMLMediaElement> element;
    WeakPtr<MediaControls> controls;
};

static Vector<PlaybackDebugInfoListener>& playback_debug_info_listeners()
{
    static NeverDestroyed<Vector<PlaybackDebugInfoListener>> listeners;
    return *listeners;
}

bool HTMLMediaElement::has_playback_debug_info_listener() const
{
    return any_of(playback_debug_info_listeners(), [&](auto const& listener) { return listener.element.ptr().ptr() == this && listener.controls; });
}

void HTMLMediaElement::add_playback_debug_info_listener(MediaControls& controls)
{
    auto& listeners = playback_debug_info_listeners();
    listeners.remove_all_matching([](auto const& listener) { return !listener.element || !listener.controls; });
    if (any_of(listeners, [&](auto const& listener) { return listener.controls.ptr() == &controls; }))
        return;
    auto was_reporting = has_playback_debug_info_listener();
    listeners.append({ *this, controls.make_weak_ptr() });
    if (!was_reporting)
        install_playback_debug_info_reporter();
}

void HTMLMediaElement::remove_playback_debug_info_listener(MediaControls& controls)
{
    if (!playback_debug_info_listeners().remove_first_matching([&](auto const& listener) { return listener.controls.ptr() == &controls; }))
        return;
    if (!has_playback_debug_info_listener())
        install_playback_debug_info_reporter();
}

void HTMLMediaElement::install_playback_debug_info_reporter()
{
    if (!m_playback_manager)
        return;
    if (!has_playback_debug_info_listener()) {
        m_playback_manager->set_debug_info_reporter(nullptr);
        return;
    }
    m_playback_manager->set_debug_info_reporter([weak_element = GC::Weak { *this }](Media::PlaybackDebugInfo info) {
        if (!weak_element)
            return;
        // A listener may stop listening in response.
        auto listeners = playback_debug_info_listeners();
        for (auto const& listener : listeners) {
            if (listener.element.ptr() == weak_element.ptr() && listener.controls)
                listener.controls->playback_debug_info_reported(info);
        }
    });
}

void HTMLMediaElement::set_picture_in_picture_window_controls_in_use(bool in_use)
{
    if (m_controls)
        m_controls->set_picture_in_picture_window_controls_in_use(in_use);
}

}

// NB: The exports for the Rust bindings of HTMLMediaElement, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/html_media_element.rs.
namespace Web::HTML {

enum class MediaProviderKind : u8 {
    None,
    MediaStream,
    MediaSource,
    Blob,
};

extern "C" {
double web_html_media_element_current_time(HTMLMediaElement*);
u8 web_html_media_element_can_play_type(HTMLMediaElement*, FlatPtr type);
double web_html_media_element_timeline_offset(HTMLMediaElement*);
void web_html_media_element_play(HTMLMediaElement*, WebIDL::Promise*);
MediaProviderKind web_html_media_element_src_object(HTMLMediaElement*, void** provider);
bool web_html_media_element_set_src_object(DOM::RustFFI::HookException*, HTMLMediaElement*, MediaProviderKind, void* provider);
void* web_html_media_element_text_tracks(HTMLMediaElement*);
}

double web_html_media_element_current_time(HTMLMediaElement* element)
{
    return element->current_time();
}

u8 web_html_media_element_can_play_type(HTMLMediaElement* element, FlatPtr type)
{
    auto string = Utf16String::from_raw(type);
    switch (element->can_play_type(string)) {
    case Bindings::CanPlayTypeResult::Empty:
        return 0;
    case Bindings::CanPlayTypeResult::Maybe:
        return 1;
    case Bindings::CanPlayTypeResult::Probably:
        return 2;
    }
    VERIFY_NOT_REACHED();
}

double web_html_media_element_timeline_offset(HTMLMediaElement* element)
{
    return element->timeline_offset_in_milliseconds();
}

void web_html_media_element_play(HTMLMediaElement* element, WebIDL::Promise* promise)
{
    element->play(*promise);
}

MediaProviderKind web_html_media_element_src_object(HTMLMediaElement* element, void** provider)
{
    *provider = nullptr;
    return element->src_object().visit(
        [](Empty) { return MediaProviderKind::None; },
        [&](GC::Ref<MediaCapture::MediaStream> stream) {
            *provider = static_cast<Bindings::RustInterfaceCell*>(stream.ptr());
            return MediaProviderKind::MediaStream;
        },
        [&](GC::Ref<MediaSourceExtensions::MediaSource> source) {
            *provider = static_cast<Bindings::RustInterfaceCell*>(source.ptr());
            return MediaProviderKind::MediaSource;
        },
        [&](GC::Ref<FileAPI::Blob> blob) {
            *provider = static_cast<Bindings::RustInterfaceCell*>(blob.ptr());
            return MediaProviderKind::Blob;
        });
}

bool web_html_media_element_set_src_object(DOM::RustFFI::HookException* exception, HTMLMediaElement* element, MediaProviderKind kind, void* provider)
{
    auto* cell = static_cast<Bindings::RustInterfaceCell*>(provider);
    MediaProvider media_provider;
    switch (kind) {
    case MediaProviderKind::None:
        break;
    case MediaProviderKind::MediaStream:
        media_provider = GC::Ref { static_cast<MediaCapture::MediaStream&>(*cell) };
        break;
    case MediaProviderKind::MediaSource:
        media_provider = GC::Ref { static_cast<MediaSourceExtensions::MediaSource&>(*cell) };
        break;
    case MediaProviderKind::Blob:
        media_provider = GC::Ref { static_cast<FileAPI::Blob&>(*cell) };
        break;
    }
    auto result = element->set_src_object(move(media_provider));
    return DOM::completed_normally(*exception, result);
}

void* web_html_media_element_text_tracks(HTMLMediaElement* element)
{
    return static_cast<Bindings::RustInterfaceCell*>(element->text_tracks().ptr());
}

}
