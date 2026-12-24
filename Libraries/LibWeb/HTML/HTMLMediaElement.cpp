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
#include <LibWeb/CSS/Invalidation/ElementStateInvalidator.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/MediaControls.h>
#include <LibWeb/HTML/MediaError.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/InvalidateDisplayList.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/ScreenWakeLockHandle.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/StorageAPI/StorageKey.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::HTML {

// The tasks that the element queues for its text tracks.
enum class TextTrackEventTask : u8 {
    Enter,
    Exit,
    CueChange,
    AddTrack,
    RemoveTrack,
};

extern "C" {
// Defined in Bindings/Rust/src/html/html_media_element.rs.
void* web_rust_html_media_element_buffered(DOM::Node const*);
void* web_rust_html_media_element_seekable(DOM::Node const*);
void web_rust_html_media_element_play(DOM::Node const*, WebIDL::Promise*);

// Defined in Bindings/Rust/src/html/text_track_list.rs.
void web_rust_text_track_list_set_blocked_on_parser(void* list);
void web_rust_text_track_list_media_element_popped_off_parser_stack(void* list);

// Declared in Bindings/Rust/src/html/text_track_list.rs.
void web_html_media_element_queue_text_track_event_task(HTMLMediaElement&, TextTrackEventTask, GC::Cell* target, void* other);
void web_html_media_element_queue_task(HTMLMediaElement&, GC::Cell*, void (*steps)(void*));
}

class ActiveVideoSink {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ActiveVideoSink(Compositing::VideoSinkHandle handle)
        : m_handle(handle)
    {
    }

    ~ActiveVideoSink()
    {
        unregister();
    }

    Compositing::VideoSinkHandle handle() const { return m_handle; }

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
    Compositing::VideoSinkHandle m_handle;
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

// What a media element keeps to show and control its playback.
struct MediaPresentation {
    AK_ALLOC_WITH_KMALLOC;

    // https://html.spec.whatwg.org/multipage/media.html#media-element-event-task-source
    UniqueTaskSource media_element_event_task_source;

    // Mirrors what PlaybackManager was last told. A freshly reserved sink is undecided, and leaves its input unstarted
    // until the first decision.
    Optional<bool> video_sink_is_ticking;
    bool video_frame_was_recently_captured { false };

    bool is_showing_statistics { false };

    RefPtr<Core::Timer> playback_position_update_timer;
    OwnPtr<ActiveVideoSink> active_video_sink;
    VideoFrameCounts frame_counts_of_released_video_sinks;
    VideoFrameCounts video_frame_counts_at_last_load;
    RefPtr<Core::Timer> video_frame_capture_keepalive_timer;
    Optional<ScreenWakeLockHandle> screen_wake_lock;

    OwnPtr<MediaControls> controls;
};

// NB: libweb_rust runs the algorithms of media elements over this, see Rust/src/html/media.rs.
static DOM::RustFFI::MediaCore& media_core(HTMLMediaElement const& element)
{
    return *DOM::RustFFI::rust_html_media_core(&element);
}

static MediaPresentation& presentation(HTMLMediaElement const& element)
{
    return *static_cast<MediaPresentation*>(media_core(element).presentation);
}

static bool has_media_flag(HTMLMediaElement const& element, u32 flag)
{
    return media_core(element).flags & flag;
}

static void release_active_video_sink(HTMLMediaElement&);
static void install_playback_debug_info_reporter(HTMLMediaElement&);
static void playback_debug_info_reported(HTMLMediaElement&);
static void update_audio_play_state(HTMLMediaElement&);
static void update_media_pending_activity(HTMLMediaElement&);
static bool is_media_allowed_to_play(HTMLMediaElement const&);
static void upon_has_ended_playback_possibly_changed(HTMLMediaElement&);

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

HTMLMediaElement::~HTMLMediaElement()
{
    DOM::RustFFI::rust_html_media_destroy_state(&m_media_core);
    (void)adopt_own_if_nonnull(static_cast<MediaPresentation*>(m_media_core.presentation));
}

static bool has_playback_manager(HTMLMediaElement const& element)
{
    return media_core(element).playback_manager.playback_manager() != nullptr;
}

static MediaClient::RemotePlaybackManager playback_manager_of(HTMLMediaElement const& element)
{
    VERIFY(has_playback_manager(element));
    return MediaClient::RemotePlaybackManager { *media_core(element).playback_manager.playback_manager() };
}

bool is_media_fetching(HTMLMediaElement const& element)
{
    return DOM::RustFFI::rust_html_media_is_fetching(&element);
}

GC::Ptr<MediaError> media_error(HTMLMediaElement const& element)
{
    return media_core(element).error;
}

Utf16String const& media_current_src(HTMLMediaElement const& element)
{
    return media_core(element).current_src;
}

bool has_media_stream_provider(HTMLMediaElement const& element)
{
    return media_core(element).assigned_media_provider_object_kind == DOM::RustFFI::MediaProviderKind::MediaStream;
}

MediaReadyState media_ready_state(HTMLMediaElement const& element)
{
    return static_cast<MediaReadyState>(media_core(element).ready_state);
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-media-element
bool is_media_blocked(HTMLMediaElement const& element)
{
    return media_ready_state(element) <= MediaReadyState::HaveCurrentData;
}

bool is_media_seeking(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_SEEKING);
}

double media_duration(HTMLMediaElement const& element)
{
    return media_core(element).duration;
}

bool media_shows_poster(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_SHOW_POSTER);
}

bool is_media_paused(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_PAUSED);
}

bool has_media_ended(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_ENDED);
}

// https://html.spec.whatwg.org/multipage/media.html#potentially-playing
bool is_media_potentially_playing(HTMLMediaElement const& element)
{
    return !is_media_paused(element) && !has_media_ended(element) && !media_error(element) && !is_media_blocked(element);
}

double media_volume(HTMLMediaElement const& element)
{
    return media_core(element).volume;
}

// NB: A MediaStream is not seekable, so the playback rate is 1.0 while one plays.
//     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
double media_playback_rate(HTMLMediaElement const& element)
{
    return has_media_stream_provider(element) ? 1.0 : media_core(element).playback_rate;
}

bool can_change_media_playback_rate(HTMLMediaElement const& element)
{
    return !has_media_stream_provider(element);
}

bool is_media_muted(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_MUTED);
}

bool is_media_playing_audio(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_IS_PLAYING_AUDIO);
}

GC::Ref<AudioTrackList> media_audio_tracks(HTMLMediaElement const& element)
{
    return media_core(element).audio_tracks.as_nonnull();
}

GC::Ref<VideoTrackList> media_video_tracks(HTMLMediaElement const& element)
{
    return media_core(element).video_tracks.as_nonnull();
}

GC::Ref<TextTrackList> media_text_tracks(HTMLMediaElement const& element)
{
    return media_core(element).text_tracks.as_nonnull();
}

Task::Source media_element_event_task_source(HTMLMediaElement const& element)
{
    return presentation(element).media_element_event_task_source.source;
}

bool video_sink_is_ticking_for_testing(HTMLMediaElement const& element)
{
    return presentation(element).video_sink_is_ticking.value_or(false);
}

bool is_media_showing_statistics(HTMLMediaElement const& element)
{
    return presentation(element).is_showing_statistics;
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-crossorigin
CORSSettingAttribute media_cors_setting(HTMLMediaElement const& element)
{
    return cors_setting_attribute_from_keyword(element.get_attribute_ns({}, AttributeNames::crossorigin).map([](auto const& value) { return value.utf16_view(); }));
}

void clear_playback_debug_info(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_clear_playback_debug_info(&media_core(element));
}

void HTMLMediaElement::initialize_element()
{
    m_media_core.presentation = make<MediaPresentation>().leak_ptr();
    m_media_core.audio_tracks = AudioTrackList::create(this);
    m_media_core.video_tracks = VideoTrackList::create(this);
    m_media_core.text_tracks = TextTrackList::create(this);
    m_media_core.document_observer = DOM::DocumentObserver::create(document());

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-82
    m_media_core.document_observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // If the media element's node document stops being a fully active document, then the playback will stop until
        // the document is active again.
        DOM::RustFFI::rust_html_media_pause_element(&self);

        DOM::RustFFI::rust_html_media_document_became_inactive(&self);

        detach_video_sink_edge(self);
        update_media_pending_activity(self);
    }));

    m_media_core.document_observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        DOM::RustFFI::rust_html_media_document_became_active(&self);

        add_current_video_sink(self);
        update_media_pending_activity(self);
    }));

    m_media_core.document_observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self, VisibilityState visibility_state) {
        auto sink_predicate_may_query_layout_node = visibility_state == VisibilityState::Hidden || self.document().layout_is_up_to_date();
        if (sink_predicate_may_query_layout_node)
            sync_video_sink_ticking(self);
        update_screen_wake_lock(self);
    }));

    static constexpr int capture_keepalive_timeout_ms = 5000;
    presentation(*this).video_frame_capture_keepalive_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(capture_keepalive_timeout_ms), GC::weak_callback(*this, [](auto& self) {
        presentation(self).video_frame_was_recently_captured = false;
        video_sink_ticking_inputs_changed(self);
    }));

    document().page().register_media_element(unique_id());
}

void HTMLMediaElement::finalize()
{
    Base::finalize();

    presentation(*this).screen_wake_lock.clear();

    DOM::RustFFI::rust_html_media_stop_listening_to_playback_manager(&m_media_core);
    release_active_video_sink(*this);

    if (presentation(*this).playback_position_update_timer) {
        presentation(*this).playback_position_update_timer->stop();
        presentation(*this).playback_position_update_timer = nullptr;
    }

    if (presentation(*this).video_frame_capture_keepalive_timer) {
        presentation(*this).video_frame_capture_keepalive_timer->stop();
        presentation(*this).video_frame_capture_keepalive_timer = nullptr;
    }

    // Tear down the controls eagerly so the Core::Timer they own (and the
    // closures it captures) cannot fire during the window between this GC
    // and our sweep, when our GC::Weak references to shadow tree nodes are
    // already cleared.
    presentation(*this).controls.clear();

    DOM::RustFFI::rust_html_media_release_playback(&m_media_core);

    document().page().unregister_media_element(unique_id());
}

// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
void queue_a_media_element_task(HTMLMediaElement& element, GC::Ref<GC::Function<void(HTMLMediaElement&)>> steps, Task::Retention retention)
{
    // To queue a media element task given element (a media element) and steps (a series of steps), queue an element task
    // on the media element's media element event task source given element and steps.
    // AD-HOC: The task's document is found from the element's node document when the task is checked, rather than from
    //         the element's relevant global object when it's queued, so the task follows the element when it's adopted.
    //         And a task whose loss would leave the element's state stuck (a promise pending, a seek unfinished, a flag
    //         set) or the resource selection algorithm stalled is kept while its document can't run it, rather than
    //         removed when that document is destroyed.
    auto task_steps = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { element }, steps), [](auto& weak_self, auto& steps) {
        if (weak_self)
            steps->function()(*weak_self);
    });
    main_thread_event_loop().task_queue().add(Task::create_following_element(media_element_event_task_source(element), element, task_steps, retention));
}

void HTMLMediaElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    DOM::RustFFI::rust_html_trace_media_element(&m_media_core, reinterpret_cast<GCVisitor*>(&visitor));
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
        media_exception_to_exception_or(DOM::RustFFI::rust_html_media_load_element(this, false)).release_value_but_fixme_should_propagate_errors();
    } else if (name == HTML::AttributeNames::controls) {
        update_media_controls(*this);
    } else if (name == HTML::AttributeNames::loop) {
        // AD-HOC: Other browsers reflect the loop attribute in the ended attribute immediately, rather than once the
        //         event loop reaches step 1.
        DOM::RustFFI::rust_html_media_update_ended_attribute(this);
    } else if (name == HTML::AttributeNames::preload || name == HTML::AttributeNames::autoplay) {
        DOM::RustFFI::rust_html_media_preload_or_autoplay_attribute_changed(this);
    } else if (!namespace_.has_value() && name == HTML::AttributeNames::muted) {
        DOM::RustFFI::rust_html_media_muted_attribute_changed(this);
        if (presentation(*this).controls)
            presentation(*this).controls->muted_attribute_changed();
    }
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
        DOM::RustFFI::rust_html_media_pause_element(&self);
    }));
}

void HTMLMediaElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    old_document.page().active_media_session_tracker().media_element_removed(*this);

    if (auto* video_element = as_if<HTMLVideoElement>(this); video_element && presentation(*this).active_video_sink) {
        old_document.stop_observing_video_viewport_intersection(*video_element);
        document().start_observing_video_viewport_intersection(*video_element);
    }

    // NB: The element's relevant global follows its node document, so the old document's global stops keeping it alive.
    set_has_pending_activity(old_document.relevant_settings_object(), *this, false);

    // NB: The became-inactive transition synthesized when moving into a document that is not fully active stops any
    //     in-flight fetch, and the became-active transition synthesized when moving back into a fully active document
    //     resumes it. Without the former, the latter would find a fetch controller that is still live and start a
    //     second fetch on top of it.
    m_media_core.document_observer->retarget_for_adoption(document());

    // The element's page keeps track of it, and is asked below whether the element's document is playing audio.
    if (&old_document.page() != &document().page()) {
        old_document.page().unregister_media_element(unique_id());
        document().page().register_media_element(unique_id());
    }

    auto& tracker = document().page().active_media_session_tracker();
    tracker.media_element_became_audible(*this);
    tracker.mark_dirty();

    // An element playing audio takes the timer exemption it earns its document along with it (see
    // Document::is_playing_audio()).
    if (is_media_playing_audio(*this)) {
        old_document.media_element_audio_play_state_changed();
        document().media_element_audio_play_state_changed();
    }

    // The element's sound plays for the page of the document it is in, without restarting its playback.
    if (has_playback_manager(*this) && &old_document.page() != &document().page())
        document().page().client().rebind_media_playback_manager(playback_manager_of(*this));

    DOM::RustFFI::rust_html_media_adopting_steps(this);

    // NB: The lock belongs to the old document's page, and the new document may differ in visibility.
    presentation(*this).screen_wake_lock.clear();
    update_screen_wake_lock(*this);

    update_media_pending_activity(*this);
}

bool run_media_step(DOM::Node* node, DOM::RustFFI::MediaStep step, double argument)
{
    using Step = DOM::RustFFI::MediaStep;
    auto& self = as<HTMLMediaElement>(*node);
    switch (step) {
    case Step::IsAllowedToPlay:
        return is_media_allowed_to_play(self);
    case Step::NodeDocumentAllowsAutoplay:
        return !has_flag(self.document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedAutomaticFeatures)
            && self.document().is_allowed_to_use_feature(DOM::PolicyControlledFeature::Autoplay);
    case Step::MarkMediaSessionDirty:
        self.document().page().active_media_session_tracker().mark_dirty();
        return false;
    case Step::RequestRenderingUpdateForVideoFrameCallbacks:
        if (auto* video_element = as_if<HTMLVideoElement>(self))
            video_element->request_rendering_update_for_video_frame_callbacks();
        return false;
    case Step::UpdateAudioPlayState:
        update_audio_play_state(self);
        return false;
    case Step::UpdateScreenWakeLock:
        update_screen_wake_lock(self);
        return false;
    case Step::UpdateRepresentation:
        if (auto* video_element = as_if<HTMLVideoElement>(self))
            video_element->update_representation();
        return false;
    case Step::UpdatePendingActivity:
        update_media_pending_activity(self);
        return false;
    case Step::SetPlaybackPositionUpdateTimer:
        if (argument == 0) {
            if (presentation(self).playback_position_update_timer)
                presentation(self).playback_position_update_timer->stop();
            return false;
        }
        if (!presentation(self).playback_position_update_timer) {
            auto interval = AK::Duration::from_milliseconds(static_cast<i64>(argument));
            presentation(self).playback_position_update_timer = Core::Timer::create_repeating(interval, GC::weak_callback(self, [](auto& element) {
                DOM::RustFFI::rust_html_media_upon_current_playback_position_possibly_changed(&element);
            }));
        }
        if (!presentation(self).playback_position_update_timer->is_active())
            presentation(self).playback_position_update_timer->start();
        return false;
    case Step::SeekableRangesChanged:
        if (presentation(self).controls)
            presentation(self).controls->seekable_ranges_changed();
        return false;
    case Step::PlaybackDebugInfoReported:
        playback_debug_info_reported(self);
        return false;
    case Step::InvalidateStyleAfterPausedChange:
        CSS::Invalidation::invalidate_style_after_media_paused_state_change(self, argument != 0);
        return false;
    case Step::InvalidateStyleAfterSeekingChange:
        CSS::Invalidation::invalidate_style_after_media_seeking_state_change(self, argument != 0);
        return false;
    case Step::InvalidateStyleAfterMutedChange:
        CSS::Invalidation::invalidate_style_after_media_muted_state_change(self, argument != 0);
        return false;
    case Step::InvalidateStyleAfterReadyStateChange:
        CSS::Invalidation::invalidate_style_after_media_ready_state_change(self, argument != 0);
        return false;
    case Step::NodeDocumentIsFullyActive:
        return self.document().is_fully_active();
    case Step::UponHasEndedPlaybackPossiblyChanged:
        upon_has_ended_playback_possibly_changed(self);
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
    case Step::RemovePendingTasks:
        // https://w3c.github.io/media-playback-quality/#concepts
        // NB: The total and dropped video frame counts are "reset to 0 when the media element load algorithm is invoked".
        presentation(self).video_frame_counts_at_last_load = video_frame_counts(self);

        main_thread_event_loop().task_queue().remove_tasks_matching([&](auto& task) {
            return task.source() == media_element_event_task_source(self);
        });
        return false;
    case Step::CreatePlaybackManager: {
        auto mode = argument != 0 ? MediaClient::PlaybackMode::Live : MediaClient::PlaybackMode::Default;
        DOM::RustFFI::rust_html_media_adopt_playback_manager(&media_core(self), self.document().page().client().create_media_playback_manager(mode).leak());
        install_playback_debug_info_reporter(self);
        return false;
    }
    case Step::ReleaseActiveVideoSink:
        release_active_video_sink(self);
        return false;
    case Step::ClearVideoDimensions:
        if (auto* video_element = as_if<HTMLVideoElement>(self))
            video_element->set_intrinsic_video_dimensions({});
        return false;
    case Step::FireChangeAtTextTracks:
        media_text_tracks(self)->event_target()->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::change));
        return false;
    case Step::NodeDocumentIsCompletelyLoaded:
        return self.document().readiness() == DocumentReadyState::Complete;
    case Step::NodeDocumentIsFullyActiveForItsObservers:
        return self.document().is_fully_active() && self.document().observers_consider_fully_active();
    }
    VERIFY_NOT_REACHED();
}

void set_media_error(DOM::Node* node, u8 code, size_t message)
{
    auto& self = as<HTMLMediaElement>(*node);
    media_core(self).error = MediaError::create(static_cast<MediaError::Code>(code), Utf16String::from_raw(message));
    media_core(self).error_code = code;
    self.document().page().active_media_session_tracker().mark_dirty();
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

void queue_media_task(DOM::Node* node, DOM::RustFFI::MediaTask task, u64 argument)
{
    using Task = DOM::RustFFI::MediaTask;
    auto& self = as<HTMLMediaElement>(*node);
    switch (task) {
    case Task::TimeUpdate:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_dispatch_time_update_event(&self);
        }));
        return;
    case Task::NotifyAboutPlaying:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), GC::captures(argument, media_current_playback_position(self)), [](auto promises_id, auto starting_position, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_notify_about_playing_task_ran(&self, promises_id, starting_position);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    case Task::SelectResourceInStableState:
    case Task::FailedWithElements:
    case Task::ContinueAfterFailure:
    case Task::StopDelayingTheLoadEventForWait:
    case Task::StopDelayingTheLoadEventWhileWaitingForAnImplementationDefinedEvent:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }),
            HTML::Task::Retention::KeptUntilNodeDocumentIsFullyActive);
        return;
    case Task::ResolvePendingPlayPromises:
    case Task::InternalPauseSteps:
    case Task::FinishSeeking:
    case Task::PauseIfEndedPlayback:
    case Task::NotifyAboutTextTrackChange:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
    case Task::ResumeWaitingSourceSelection:
    case Task::SetNetworkStateToLoadingForMediaData:
    case Task::FireSuspendWhileWaitingForAnImplementationDefinedEvent:
    case Task::UpdateReadyState:
    case Task::UpdateReadyStateIfHaveMetadata:
    case Task::RemoteBufferedRangesChanged:
    case Task::MediaSourceBufferedRangesChanged:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }));
        return;
    default:
        queue_a_media_element_task(self, GC::create_function(GC::Heap::the(), GC::captures(task), [](auto task, HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), event_name_of_media_task(task)));
        }));
        return;
    }
}

GC::Ref<TimeRanges> media_buffered(HTMLMediaElement const& element)
{
    return GC::Ref { *static_cast<TimeRanges*>(web_rust_html_media_element_buffered(&element)) };
}

GC::Ref<TimeRanges> media_seekable(HTMLMediaElement const& element)
{
    return GC::Ref { *static_cast<TimeRanges*>(web_rust_html_media_element_seekable(&element)) };
}

double media_current_time(HTMLMediaElement const& element)
{
    return DOM::RustFFI::rust_html_media_current_time(&element);
}

void set_media_current_time(HTMLMediaElement& element, double current_time)
{
    DOM::RustFFI::rust_html_media_set_current_time(&element, current_time);
}

void fast_seek_media(HTMLMediaElement& element, double time)
{
    DOM::RustFFI::rust_html_media_fast_seek(&element, time);
}

void seek_from_media_controls(HTMLMediaElement& element, double time)
{
    DOM::RustFFI::rust_html_media_seek_from_media_controls(&element, time);
}

double media_current_playback_position(HTMLMediaElement const& element)
{
    return DOM::RustFFI::rust_html_media_current_playback_position(&element);
}

void play_media(HTMLMediaElement& element, GC::Ref<WebIDL::Promise> promise)
{
    web_rust_html_media_element_play(&element, promise.ptr());
}

void play_media_from_user_interaction(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_play_element(&element);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
void pause_media(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_pause(&element);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
void set_media_volume(HTMLMediaElement& element, double volume)
{
    auto exception = DOM::RustFFI::rust_html_media_set_volume(&element, volume);
    VERIFY(exception == DOM::RustFFI::MediaException::None);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
void set_media_muted(HTMLMediaElement& element, bool muted)
{
    DOM::RustFFI::rust_html_media_set_muted(&element, muted);
}

void toggle_media_fullscreen(HTMLMediaElement& element)
{
    auto& document = element.document();

    if (document.fullscreen_element().ptr() == &element)
        document.exit_fullscreen();
    else
        element.request_fullscreen(nullptr);
}

// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
static double effective_media_volume(HTMLMediaElement const& element)
{
    return DOM::RustFFI::rust_html_media_effective_media_volume(&element);
}

void HTMLMediaElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);

    if (has_media_flag(*this, DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION)) {
        DOM::Node const* removed_child = nullptr;
        DOM::Node const* old_previous_sibling = nullptr;
        if (metadata.type == ChildrenChangedMetadata::Type::Removal) {
            removed_child = metadata.node.ptr();
            old_previous_sibling = metadata.old_previous_sibling.ptr();
        }
        DOM::RustFFI::rust_html_media_source_selection_children_changed(this, removed_child, old_previous_sibling, metadata.type == ChildrenChangedMetadata::Type::AllChildrenRemoved);
    }
}

void media_element_child_moved_out(HTMLMediaElement& element, DOM::Node const& child, GC::Ptr<DOM::Node> old_previous_sibling)
{
    if (!has_media_flag(element, DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION))
        return;
    DOM::RustFFI::rust_html_media_source_selection_child_moved_out(&element, &child, old_previous_sibling.ptr());
}

void media_element_child_moved_in(HTMLMediaElement& element)
{
    if (has_media_flag(element, DOM::RustFFI::MEDIA_HAS_SOURCE_SELECTION))
        DOM::RustFFI::rust_html_media_source_selection_children_changed(&element, nullptr, nullptr, false);
}

Optional<URL::URL> media_fetched_url(HTMLMediaElement const& element)
{
    Optional<URL::URL> fetched_url;
    DOM::RustFFI::rust_html_media_fetched_url(&element, &fetched_url, [](void* fetched_url, void const* raw_url) {
        URL::URL url;
        url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
        *static_cast<Optional<URL::URL>*>(fetched_url) = move(url);
    });
    return fetched_url;
}

static bool should_hold_screen_wake_lock(HTMLMediaElement const& element)
{
    if (!is<HTMLVideoElement>(element))
        return false;
    if (media_video_tracks(element)->selected_index() < 0)
        return false;
    if (!media_audio_tracks(element)->has_enabled_track())
        return false;
    if (element.document().hidden() && !element.is_picture_in_picture_element())
        return false;

    return is_media_potentially_playing(element);
}

void update_screen_wake_lock(HTMLMediaElement& element)
{
    if (should_hold_screen_wake_lock(element)) {
        if (!presentation(element).screen_wake_lock.has_value())
            presentation(element).screen_wake_lock.emplace(element.document().page());
        return;
    }

    presentation(element).screen_wake_lock.clear();
}

Optional<Compositing::VideoSinkHandle> video_sink_handle(HTMLMediaElement const& element)
{
    if (!presentation(element).active_video_sink)
        return {};
    return presentation(element).active_video_sink->handle();
}

// https://html.spec.whatwg.org/multipage/media.html#media-data
bool media_data_is_cors_cross_origin(HTMLMediaElement const& element)
{
    // NB: Media data from a MediaSource or a MediaStream is provided by the page itself.
    return has_media_flag(element, DOM::RustFFI::MEDIA_DATA_IS_CORS_CROSS_ORIGIN);
}

Optional<Compositing::CapturedVideoFrame> capture_current_video_frame(HTMLMediaElement const& element)
{
    if (!presentation(element).active_video_sink)
        return {};
    presentation(element).video_frame_was_recently_captured = true;
    presentation(element).video_frame_capture_keepalive_timer->restart();

    // NB: If the sink doesn't have an up-to-date frame, give it some time to catch up before capturing a stale or
    //     missing one instead. This blocks the main thread, so it must be bounded. After this initial wait, the
    //     sink will be kept ticking for a certain time, so subsequent captures won't block. Tests wait without a
    //     bound, so that a sink that never catches up times the test out rather than depending on load.
    static constexpr auto capture_catch_up_limit = AK::Duration::from_milliseconds(500);
    if (media_ready_state(element) >= MediaReadyState::HaveCurrentData && !presentation(element).active_video_sink->frame_is_up_to_date()) {
        sync_video_sink_ticking(element);
        Optional<MonotonicTime> deadline;
        if (!Window::in_test_mode())
            deadline = MonotonicTime::now() + capture_catch_up_limit;
        presentation(element).active_video_sink->bring_frame_up_to_date(deadline);
    }
    return presentation(element).active_video_sink->capture_current_frame();
}

VideoFrameCounts video_frame_counts(HTMLMediaElement const& element)
{
    auto frame_counts = presentation(element).frame_counts_of_released_video_sinks;
    if (presentation(element).active_video_sink)
        frame_counts += presentation(element).active_video_sink->frame_counts();
    return frame_counts;
}

Optional<PresentedVideoFrame> hold_presented_video_frame_for_callbacks(HTMLMediaElement& element)
{
    if (!presentation(element).active_video_sink)
        return {};
    auto presented_frame = presentation(element).active_video_sink->hold_presented_frame_for_video_frame_callbacks();
    if (presented_frame.has_value())
        presented_frame->presented_frames += presentation(element).frame_counts_of_released_video_sinks.presented;
    return presented_frame;
}

void release_presented_video_frame_held_for_callbacks(HTMLMediaElement& element)
{
    if (presentation(element).active_video_sink)
        presentation(element).active_video_sink->release_frame_held_for_video_frame_callbacks();
}

static void attach_selected_video_track_sink(HTMLMediaElement& element, u64 track_identifier)
{
    if (video_sink_handle(element).has_value())
        release_active_video_sink(element);
    auto handle = playback_manager_of(element).reserve_video_sink_handle(track_identifier);
    playback_manager_of(element).set_video_resize_handler(handle, GC::weak_callback(element, [](auto& self, Gfx::Size<u32> size) {
        if (auto* video_element = as_if<HTMLVideoElement>(&self))
            video_element->set_intrinsic_video_dimensions(size);
    }));
    presentation(element).active_video_sink = make<ActiveVideoSink>(handle);
    presentation(element).video_sink_is_ticking = {};
    if (auto* video_element = as_if<HTMLVideoElement>(&element))
        element.document().start_observing_video_viewport_intersection(*video_element);
    add_current_video_sink(element);
    // NB: The input is not started until the sink's ticking state is decided, which a visible document does in the next
    //     rendering update.
    video_sink_ticking_inputs_changed(element);
    if (auto* video_element = as_if<HTMLVideoElement>(&element))
        Painting::push_video_paint_facts(*video_element);
}

void add_current_video_sink(HTMLMediaElement& element)
{
    if (!presentation(element).active_video_sink)
        return;
    if (auto navigable = element.document().navigable(); navigable && navigable->has_compositor_context())
        presentation(element).active_video_sink->register_with(element.document().page().compositor_host());
}

void detach_video_sink_edge(HTMLMediaElement& element)
{
    if (!presentation(element).active_video_sink)
        return;
    presentation(element).active_video_sink->unregister();
}

static void release_active_video_sink(HTMLMediaElement& element)
{
    auto handle = video_sink_handle(element);
    if (presentation(element).active_video_sink)
        presentation(element).frame_counts_of_released_video_sinks += presentation(element).active_video_sink->frame_counts();
    presentation(element).active_video_sink.clear();
    if (has_playback_manager(element) && handle.has_value())
        playback_manager_of(element).disable_video_sink_by_handle(handle.value());
    if (auto* video_element = as_if<HTMLVideoElement>(&element)) {
        element.document().stop_observing_video_viewport_intersection(*video_element);
        Painting::push_video_paint_facts(*video_element);
    }
}

VideoFrameCounts video_frame_counts_since_last_load(HTMLMediaElement const& element)
{
    return video_frame_counts(element) - presentation(element).video_frame_counts_at_last_load;
}

static bool video_sink_should_tick(HTMLMediaElement const& element, DocumentWasLaidOut document_was_laid_out)
{
    Layout::ForcedReadScope read { element.document() };
    if (presentation(element).video_frame_was_recently_captured)
        return true;
    if (auto const* video_element = as_if<HTMLVideoElement>(element); video_element && video_element->has_video_frame_request_callbacks())
        return true;
    // Another element, such as one in a Picture-in-Picture window, shows the frames whatever happens to this one's box.
    if (auto const* video_element = as_if<HTMLVideoElement>(element); video_element && video_element->is_shown_elsewhere())
        return true;
    if (element.document().visibility_state() != VisibilityState::Visible)
        return false;
    // A document that the rendering update didn't lay out isn't rendered (one in a display: none iframe, e.g.), so
    // nothing of it is painted. Its layout isn't read either: A style update may be flying for it, which can make that
    // layout stale at any moment.
    if (document_was_laid_out == DocumentWasLaidOut::No)
        return false;
    auto const* layout_node = element.layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node) || !Painting::is_visible(*layout_node))
        return false;
    // A video far enough outside the viewport isn't decoded, and resumes from the current time as it comes back.
    if (auto const* video_element = as_if<HTMLVideoElement>(element))
        return element.document().video_intersects_viewport(*video_element);
    return true;
}

void sync_video_sink_ticking(HTMLMediaElement const& element, DocumentWasLaidOut document_was_laid_out)
{
    auto handle = video_sink_handle(element);
    if (!handle.has_value())
        return;

    auto should_tick = video_sink_should_tick(element, document_was_laid_out);
    if (presentation(element).video_sink_is_ticking == should_tick)
        return;
    presentation(element).video_sink_is_ticking = should_tick;

    if (has_playback_manager(element))
        playback_manager_of(element).set_video_sink_ticking(handle.value(), should_tick);
}

// Visible documents re-evaluate sink ticking in a rendering update, once layout has settled. Hidden documents skip
// that update, but decide without layout, so they re-evaluate right away.
void video_sink_ticking_inputs_changed(HTMLMediaElement& element)
{
    if (element.document().hidden()) {
        sync_video_sink_ticking(element);
        return;
    }
    element.document().page().client().request_frame();
}

void set_media_playback_rate_from_user(HTMLMediaElement& element, double playback_rate)
{
    DOM::RustFFI::rust_html_media_set_playback_rate_from_user(&element, playback_rate);
}

static void update_audio_play_state(HTMLMediaElement& element)
{
    // AD-HOC: The element counts as playing audio for its document's timer exemption only while it can produce audible
    //         output.
    auto const is_playing_audio = has_media_flag(element, DOM::RustFFI::MEDIA_HAS_STARTED_PLAYBACK)
        && media_audio_tracks(element)->has_enabled_track()
        && effective_media_volume(element) > 0;
    if (is_media_playing_audio(element) == is_playing_audio)
        return;

    media_core(element).flags ^= DOM::RustFFI::MEDIA_IS_PLAYING_AUDIO;
    auto& tracker = element.document().page().active_media_session_tracker();
    if (is_playing_audio)
        tracker.media_element_became_audible(element);
    tracker.mark_dirty();
    element.document().media_element_audio_play_state_changed();
}

bool is_media_stalled(HTMLMediaElement const&)
{
    // FIXME: Implement stall timeout. https://html.spec.whatwg.org/multipage/media.html#stall-timeout
    return false;
}

static void update_media_pending_activity(HTMLMediaElement& element)
{
    set_has_pending_activity(element.document().relevant_settings_object(), element, DOM::RustFFI::rust_html_media_should_be_kept_alive(&element));
}

// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
static bool is_media_allowed_to_play(HTMLMediaElement const& element)
{
    // A media element is said to be allowed to play if the user agent and the system allow media playback in the
    // current context.
    auto is_audible = effective_media_volume(element) == 0.0 ? IsAudible::No : IsAudible::Yes;
    return system_allows_media_playback(element.document(), is_audible);
}

static void upon_has_ended_playback_possibly_changed(HTMLMediaElement& element)
{
    run_when_event_loop_reaches_step_1(GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& self) {
        // The ended attribute must return true if, the last time the event loop reached step 1, the media element had ended
        // playback and the direction of playback was forwards, and false otherwise.
        DOM::RustFFI::rust_html_media_update_ended_attribute(&self);
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void set_media_blocked_on_parser(HTMLMediaElement& element)
{
    web_rust_text_track_list_set_blocked_on_parser(media_text_tracks(element).ptr());
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void media_element_did_pop_off_parser_stack_of_open_elements(HTMLMediaElement& element)
{
    web_rust_text_track_list_media_element_popped_off_parser_stack(media_text_tracks(element).ptr());
}

void web_html_media_element_queue_task(HTMLMediaElement& element, GC::Cell* cell, void (*steps)(void*))
{
    // NB: Losing the task with its document would leave the text tracks of the element unselected after it is adopted.
    queue_a_media_element_task(element, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps, HTMLMediaElement&) {
        steps(cell.ptr());
    }),
        Task::Retention::KeptUntilRunnable);
}

void web_html_media_element_queue_text_track_event_task(HTMLMediaElement& element, TextTrackEventTask task, GC::Cell* target, void* other)
{
    GC::Ref event_target = static_cast<DOM::EventTarget&>(*target);
    if (task == TextTrackEventTask::AddTrack || task == TextTrackEventTask::RemoveTrack) {
        GC::Ref track = *static_cast<TextTrack*>(other);
        queue_a_media_element_task(element, GC::create_function(GC::Heap::the(), GC::captures(task, event_target, track), [](auto& task, auto& target, auto& track, HTMLMediaElement& self) {
            auto const& name = task == TextTrackEventTask::AddTrack ? HTML::EventNames::addtrack : HTML::EventNames::removetrack;
            target->dispatch_event(create_track_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self)), name, track));
        }));
        return;
    }
    GC::Ptr track_element = static_cast<HTMLTrackElement*>(static_cast<GC::Cell*>(other));
    queue_a_media_element_task(element, GC::create_function(GC::Heap::the(), GC::captures(task, event_target, track_element), [](auto& task, auto& target, auto& track_element, HTMLMediaElement& self) {
        auto const& name = task == TextTrackEventTask::Enter ? HTML::EventNames::enter : task == TextTrackEventTask::Exit ? HTML::EventNames::exit
                                                                                                                          : HTML::EventNames::cuechange;
        target->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), name));
        if (track_element)
            track_element->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::cuechange));
    }));
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-controls
bool should_expose_media_user_interface(HTMLMediaElement const& element)
{
    // If the attribute is present, or if scripting is disabled for the media element, then the user agent should
    // expose a user interface to the user.
    return element.has_attribute(AttributeNames::controls) || element.is_scripting_disabled();
}

// The controls of an element that shows another element's frames play that element's media.
static HTMLMediaElement& media_element_for_controls(HTMLMediaElement& element)
{
    if (auto* video_element = as_if<HTMLVideoElement>(element); video_element && video_element->visual_source())
        return *video_element->visual_source();
    return element;
}

void update_media_controls(HTMLMediaElement& element)
{
    // The controls also show the Picture-in-Picture placeholder and the statistics overlay, so they exist while any of
    // them is shown.
    if (!should_expose_media_user_interface(element) && !element.is_picture_in_picture_element() && !presentation(element).is_showing_statistics) {
        presentation(element).controls.clear();
        return;
    }

    if (presentation(element).controls)
        presentation(element).controls->update_visibility();
    else
        presentation(element).controls = make<MediaControls>(element, media_element_for_controls(element));
}

void media_element_for_controls_changed(HTMLMediaElement& element)
{
    if (!presentation(element).controls)
        return;
    presentation(element).controls.clear();
    update_media_controls(element);
}

void set_media_showing_statistics(HTMLMediaElement& element, bool showing)
{
    if (presentation(element).is_showing_statistics == showing)
        return;
    presentation(element).is_showing_statistics = showing;
    update_media_controls(element);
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

static bool has_playback_debug_info_listener(HTMLMediaElement const& element)
{
    return any_of(playback_debug_info_listeners(), [&](auto const& listener) { return listener.element.ptr().ptr() == &element && listener.controls; });
}

void add_playback_debug_info_listener(HTMLMediaElement& element, MediaControls& controls)
{
    auto& listeners = playback_debug_info_listeners();
    listeners.remove_all_matching([](auto const& listener) { return !listener.element || !listener.controls; });
    if (any_of(listeners, [&](auto const& listener) { return listener.controls.ptr() == &controls; }))
        return;
    auto was_reporting = has_playback_debug_info_listener(element);
    listeners.append({ element, controls.make_weak_ptr() });
    if (!was_reporting)
        install_playback_debug_info_reporter(element);
}

void remove_playback_debug_info_listener(HTMLMediaElement& element, MediaControls& controls)
{
    if (!playback_debug_info_listeners().remove_first_matching([&](auto const& listener) { return listener.controls.ptr() == &controls; }))
        return;
    if (!has_playback_debug_info_listener(element))
        install_playback_debug_info_reporter(element);
}

static void install_playback_debug_info_reporter(HTMLMediaElement& element)
{
    DOM::RustFFI::rust_html_media_report_playback_debug_info(&element, has_playback_debug_info_listener(element));
}

static void playback_debug_info_reported(HTMLMediaElement& element)
{
    // A listener may stop listening in response.
    auto listeners = playback_debug_info_listeners();
    for (auto const& listener : listeners) {
        if (listener.element.ptr().ptr() == &element && listener.controls)
            listener.controls->playback_debug_info_reported();
    }
}

void set_picture_in_picture_window_controls_in_use(HTMLMediaElement& element, bool in_use)
{
    if (presentation(element).controls)
        presentation(element).controls->set_picture_in_picture_window_controls_in_use(in_use);
}

}

// NB: The exports for the Rust bindings of HTMLMediaElement, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/html_media_element.rs.
namespace Web::HTML {

extern "C" {
void web_html_media_element_attach_selected_video_track_sink(HTMLMediaElement*, u64 track_identifier);
bool web_html_media_element_release_active_video_sink(HTMLMediaElement*);
void web_html_media_element_set_intrinsic_video_dimensions(HTMLMediaElement*, u32 width, u32 height);

// Declared in Bindings/Rust/src/html/media_track.rs.
void web_html_media_element_queue_track_list_change_event(HTMLMediaElement&, DOM::EventTarget& list);
}

void web_html_media_element_attach_selected_video_track_sink(HTMLMediaElement* element, u64 track_identifier)
{
    attach_selected_video_track_sink(*element, track_identifier);
}

bool web_html_media_element_release_active_video_sink(HTMLMediaElement* element)
{
    if (!video_sink_handle(*element).has_value())
        return false;
    release_active_video_sink(*element);
    return true;
}

void web_html_media_element_set_intrinsic_video_dimensions(HTMLMediaElement* element, u32 width, u32 height)
{
    if (auto* video_element = as_if<HTMLVideoElement>(element))
        video_element->set_intrinsic_video_dimensions(Gfx::Size<u32>(width, height));
}

void web_html_media_element_queue_track_list_change_event(HTMLMediaElement& element, DOM::EventTarget& list)
{
    queue_a_media_element_task(element, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { list }), [](auto& list, HTMLMediaElement& element) {
        list->dispatch_event(DOM::Event::create(EventNames::change, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element))));
    }));
}

extern "C" {
Fetch::Infrastructure::FetchController* web_html_media_element_fetch(DOM::Node&, Fetch::Infrastructure::Request*, u64 first_byte, u32 fetch_generation);

// Defined in Bindings/Rust/src/html/html_media_element.rs.
void web_rust_html_media_element_process_response(DOM::Node*, Fetch::Infrastructure::ResponseView*, u64 first_byte, u32 fetch_generation);
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
Fetch::Infrastructure::FetchController* web_html_media_element_fetch(DOM::Node& element, Fetch::Infrastructure::Request* request, u64 first_byte, u32 fetch_generation)
{
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Weak { element }, first_byte, fetch_generation), [](auto& weak_element, auto& first_byte, auto& fetch_generation, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        if (weak_element)
            web_rust_html_media_element_process_response(weak_element.ptr().ptr(), response.ptr(), first_byte, fetch_generation);
    });

    return Fetch::Fetching::fetch(HTML::relevant_settings_object(element), *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

}

namespace Web::DOM::RustFFI {

void web_html_media_element_stop_fetch(void* fetch_controller)
{
    static_cast<Fetch::Infrastructure::FetchController*>(fetch_controller)->stop_fetch();
}

// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
bool web_html_media_element_obtain_media_provider_object(Node* element, void const* raw_url, void** media_source)
{
    URL::URL url_record;
    url_record.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    auto& document = element->document();

    // AD-HOC: Skip these steps if the URL has no blob URL entry. Otherwise, we'll access a nonexistent
    //         blob URL entry below.
    auto blob_url_entry = FileAPI::blob_url_entry_in_the_user_agent_store(document.page(), url_record);
    if (!blob_url_entry.has_value())
        return false;

    // 1. Let isTopLevelSelfFetch be false.
    auto is_top_level_self_fetch = false;
    // 2. Let settingsObject be the media element's node document's relevant settings object.
    auto& settings_object = document.relevant_settings_object();
    // 3. Let global be the media element's node document's relevant global object.
    auto const* global_window = as_if<HTML::Window>(*document.relevant_global_event_target());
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

    if (!object.has_value() || !object->has<FileAPI::SerializedBlobURLEntry::MediaSource>())
        return false;

    if (auto blob_entry = FileAPI::local_blob_url_entry(url_record); blob_entry.has_value())
        *media_source = blob_entry->object.get<GC::Ref<MediaSourceExtensions::MediaSource>>().ptr();
    return true;
}

}
