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
#include <LibWeb/HTML/HTMLAudioElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLSourceElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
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

// NB: The media elements are not to grow.
#if defined(AK_OS_LINUX)
static_assert(sizeof(HTMLMediaElement) == 472);
static_assert(sizeof(HTMLAudioElement) == 472);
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

class HTMLMediaElement::ActiveVideoSink {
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
}

// Fetch callbacks and queued media-element tasks retain the element while a
// detached load can still produce an observable completion event.

MediaClient::RemotePlaybackManager HTMLMediaElement::playback_manager() const
{
    VERIFY(has_playback_manager());
    return MediaClient::RemotePlaybackManager { *m_media_core.playback_manager.playback_manager() };
}

bool HTMLMediaElement::is_fetching() const
{
    return DOM::RustFFI::rust_html_media_is_fetching(this);
}

void HTMLMediaElement::initialize_element()
{
    m_media_core.audio_tracks = AudioTrackList::create(this);
    m_media_core.video_tracks = VideoTrackList::create(this);
    m_media_core.text_tracks = TextTrackList::create(this);
    m_document_observer = DOM::DocumentObserver::create(document());

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-82
    m_document_observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        // If the media element's node document stops being a fully active document, then the playback will stop until
        // the document is active again.
        self.pause_element();

        DOM::RustFFI::rust_html_media_document_became_inactive(&self);

        self.detach_video_sink_edge();
        self.update_pending_activity();
    }));

    m_document_observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
        DOM::RustFFI::rust_html_media_document_became_active(&self);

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

    DOM::RustFFI::rust_html_media_stop_listening_to_playback_manager(&m_media_core);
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

    DOM::RustFFI::rust_html_media_release_playback(&m_media_core);

    document().page().unregister_media_element({}, unique_id());
}

// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
void HTMLMediaElement::queue_a_media_element_task(GC::Ref<GC::Function<void(HTMLMediaElement&)>> steps, Task::Retention retention)
{
    // To queue a media element task given element (a media element) and steps (a series of steps), queue an element task
    // on the media element's media element event task source given element and steps.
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
    DOM::RustFFI::rust_html_trace_media_element(&m_media_core, reinterpret_cast<GCVisitor*>(&visitor));
    visitor.visit(m_document_observer);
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

// https://html.spec.whatwg.org/multipage/media.html#assigned-media-provider-object
MediaProvider HTMLMediaElement::assigned_media_provider_object() const
{
    auto const& object = m_media_core.assigned_media_provider_object;
    switch (m_media_core.assigned_media_provider_object_kind) {
    case DOM::RustFFI::MediaProviderKind::None:
        return Empty {};
    case DOM::RustFFI::MediaProviderKind::MediaStream:
        return GC::Ref { static_cast<MediaCapture::MediaStream&>(*object) };
    case DOM::RustFFI::MediaProviderKind::MediaSource:
        return GC::Ref { static_cast<MediaSourceExtensions::MediaSource&>(*object) };
    case DOM::RustFFI::MediaProviderKind::Blob:
        return GC::Ref { static_cast<FileAPI::Blob&>(*object) };
    }
    VERIFY_NOT_REACHED();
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
    set_has_pending_activity(old_document.relevant_settings_object(), *this, false);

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
    if (has_playback_manager() && &old_document.page() != &document().page())
        document().page().client().rebind_media_playback_manager(playback_manager());

    DOM::RustFFI::rust_html_media_adopting_steps(this);

    // NB: The lock belongs to the old document's page, and the new document may differ in visibility.
    m_screen_wake_lock.clear();
    update_screen_wake_lock();

    update_pending_activity();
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

bool HTMLMediaElement::rust_media_step(DOM::Node* node, DOM::RustFFI::MediaStep step, double argument)
{
    using Step = DOM::RustFFI::MediaStep;
    auto& self = as<HTMLMediaElement>(*node);
    switch (step) {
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
    case Step::UpdateAudioPlayState:
        self.update_audio_play_state();
        return false;
    case Step::UpdateScreenWakeLock:
        self.update_screen_wake_lock();
        return false;
    case Step::UpdateRepresentation:
        self.update_representation();
        return false;
    case Step::UpdatePendingActivity:
        self.update_pending_activity();
        return false;
    case Step::SetPlaybackPositionUpdateTimer:
        if (argument == 0) {
            if (self.m_playback_position_update_timer)
                self.m_playback_position_update_timer->stop();
            return false;
        }
        if (!self.m_playback_position_update_timer) {
            auto interval = AK::Duration::from_milliseconds(static_cast<i64>(argument));
            self.m_playback_position_update_timer = Core::Timer::create_repeating(interval, GC::weak_callback(self, [](auto& element) {
                DOM::RustFFI::rust_html_media_upon_current_playback_position_possibly_changed(&element);
            }));
        }
        if (!self.m_playback_position_update_timer->is_active())
            self.m_playback_position_update_timer->start();
        return false;
    case Step::SeekableRangesChanged:
        if (self.m_controls)
            self.m_controls->seekable_ranges_changed();
        return false;
    case Step::PlaybackDebugInfoReported:
        self.playback_debug_info_reported();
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
        self.upon_has_ended_playback_possibly_changed();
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
        self.m_video_frame_counts_at_last_load = self.video_frame_counts();

        main_thread_event_loop().task_queue().remove_tasks_matching([&](auto& task) {
            return task.source() == self.media_element_event_task_source();
        });
        return false;
    case Step::CreatePlaybackManager: {
        auto mode = argument != 0 ? MediaClient::PlaybackMode::Live : MediaClient::PlaybackMode::Default;
        DOM::RustFFI::rust_html_media_adopt_playback_manager(&self.m_media_core, self.document().page().client().create_media_playback_manager(mode).leak());
        self.install_playback_debug_info_reporter();
        return false;
    }
    case Step::ReleaseActiveVideoSink:
        self.release_active_video_sink();
        return false;
    case Step::ClearVideoDimensions:
        if (auto* video_element = as_if<HTMLVideoElement>(self))
            video_element->set_intrinsic_video_dimensions({});
        return false;
    case Step::FireChangeAtTextTracks:
        self.text_tracks()->event_target()->dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), HTML::EventNames::change));
        return false;
    case Step::NodeDocumentIsCompletelyLoaded:
        return self.document().readiness() == DocumentReadyState::Complete;
    case Step::NodeDocumentIsFullyActiveForItsObservers:
        return self.document().is_fully_active() && self.document().observers_consider_fully_active();
    }
    VERIFY_NOT_REACHED();
}

void HTMLMediaElement::rust_set_media_error(DOM::Node* node, u8 code, size_t message)
{
    auto& self = as<HTMLMediaElement>(*node);
    self.m_media_core.error = MediaError::create(static_cast<MediaError::Code>(code), Utf16String::from_raw(message));
    self.m_media_core.error_code = code;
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

void HTMLMediaElement::rust_queue_media_element_task(DOM::Node* node, DOM::RustFFI::MediaTask task, u64 argument)
{
    using Task = DOM::RustFFI::MediaTask;
    auto& self = as<HTMLMediaElement>(*node);
    switch (task) {
    case Task::TimeUpdate:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), [](HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_dispatch_time_update_event(&self);
        }));
        return;
    case Task::NotifyAboutPlaying:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(argument, self.current_playback_position()), [](auto promises_id, auto starting_position, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_notify_about_playing_task_ran(&self, promises_id, starting_position);
        }),
            HTML::Task::Retention::KeptUntilRunnable);
        return;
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
    case Task::ResolvePendingPlayPromises:
    case Task::InternalPauseSteps:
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
    case Task::UpdateReadyState:
    case Task::UpdateReadyStateIfHaveMetadata:
    case Task::RemoteBufferedRangesChanged:
    case Task::MediaSourceBufferedRangesChanged:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task, argument), [](auto task, auto argument, HTMLMediaElement& self) {
            DOM::RustFFI::rust_html_media_element_task_ran(&self, task, argument);
        }));
        return;
    default:
        self.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(task), [](auto task, HTMLMediaElement& self) {
            self.dispatch_event(DOM::Event::create(HTML::relevant_settings_object(self), event_name_of_media_task(task)));
        }));
        return;
    }
}

GC::Ref<TimeRanges> HTMLMediaElement::buffered() const
{
    return GC::Ref { *static_cast<TimeRanges*>(web_rust_html_media_element_buffered(this)) };
}

GC::Ref<TimeRanges> HTMLMediaElement::seekable() const
{
    return GC::Ref { *static_cast<TimeRanges*>(web_rust_html_media_element_seekable(this)) };
}

double HTMLMediaElement::current_time() const
{
    return DOM::RustFFI::rust_html_media_current_time(this);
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

double HTMLMediaElement::current_playback_position() const
{
    return DOM::RustFFI::rust_html_media_current_playback_position(this);
}

double HTMLMediaElement::timeline_offset_in_milliseconds() const
{
    return m_media_core.timeline_offset;
}

void HTMLMediaElement::play(GC::Ref<WebIDL::Promise> promise)
{
    web_rust_html_media_element_play(this, promise.ptr());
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
        document.exit_fullscreen();
    else
        request_fullscreen(nullptr);
}

// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
double HTMLMediaElement::effective_media_volume() const
{
    return DOM::RustFFI::rust_html_media_effective_media_volume(this);
}

// https://html.spec.whatwg.org/multipage/media.html#media-element-load-algorithm
WebIDL::ExceptionOr<void> HTMLMediaElement::load_element()
{
    return media_exception_to_exception_or(DOM::RustFFI::rust_html_media_load_element(this, false));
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

Optional<URL::URL> HTMLMediaElement::fetched_url() const
{
    Optional<URL::URL> fetched_url;
    DOM::RustFFI::rust_html_media_fetched_url(this, &fetched_url, [](void* fetched_url, void const* raw_url) {
        URL::URL url;
        url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
        *static_cast<Optional<URL::URL>*>(fetched_url) = move(url);
    });
    return fetched_url;
}

bool HTMLMediaElement::should_hold_screen_wake_lock() const
{
    if (!is<HTMLVideoElement>(*this))
        return false;
    if (video_tracks()->selected_index() < 0)
        return false;
    if (!audio_tracks()->has_enabled_track())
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

Optional<Compositing::VideoSinkHandle> HTMLMediaElement::video_sink_handle() const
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

void HTMLMediaElement::attach_selected_video_track_sink(u64 track_identifier)
{
    if (video_sink_handle().has_value())
        release_active_video_sink();
    auto handle = playback_manager().reserve_video_sink_handle(track_identifier);
    playback_manager().set_video_resize_handler(handle, GC::weak_callback(*this, [](auto& self, Gfx::Size<u32> size) {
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

void HTMLMediaElement::add_current_video_sink(Compositing::VideoSinkHandle handle)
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
    if (has_playback_manager() && handle.has_value())
        playback_manager().disable_video_sink_by_handle(handle.value());
    if (auto* video_element = as_if<HTMLVideoElement>(this)) {
        document().stop_observing_video_viewport_intersection(*video_element);
        Painting::push_video_paint_facts(*video_element);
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

    if (has_playback_manager())
        playback_manager().set_video_sink_ticking(handle.value(), should_tick);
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

void HTMLMediaElement::finish_seeking_element()
{
    DOM::RustFFI::rust_html_media_finish_seeking_element(this);
}

void HTMLMediaElement::update_audio_play_state()
{
    // AD-HOC: The element counts as playing audio for its document's timer exemption only while it can produce audible
    //         output.
    auto const is_playing_audio = has_media_flag(DOM::RustFFI::MEDIA_HAS_STARTED_PLAYBACK)
        && audio_tracks()->has_enabled_track()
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

bool HTMLMediaElement::stalled() const
{
    // FIXME: Implement stall timeout. https://html.spec.whatwg.org/multipage/media.html#stall-timeout
    return false;
}

// https://html.spec.whatwg.org/multipage/media.html#eligible-for-autoplay
bool HTMLMediaElement::is_eligible_for_autoplay() const
{
    return DOM::RustFFI::rust_html_media_is_eligible_for_autoplay(this);
}

void HTMLMediaElement::update_pending_activity()
{
    set_has_pending_activity(document().relevant_settings_object(), *this, DOM::RustFFI::rust_html_media_should_be_kept_alive(this));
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

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void HTMLMediaElement::set_blocked_on_parser()
{
    web_rust_text_track_list_set_blocked_on_parser(text_tracks().ptr());
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void HTMLMediaElement::did_pop_off_parser_stack_of_open_elements()
{
    web_rust_text_track_list_media_element_popped_off_parser_stack(text_tracks().ptr());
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
    DOM::RustFFI::rust_html_media_report_playback_debug_info(this, has_playback_debug_info_listener());
}

void HTMLMediaElement::playback_debug_info_reported()
{
    // A listener may stop listening in response.
    auto listeners = playback_debug_info_listeners();
    for (auto const& listener : listeners) {
        if (listener.element.ptr().ptr() == this && listener.controls)
            listener.controls->playback_debug_info_reported();
    }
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

extern "C" {
double web_html_media_element_timeline_offset(HTMLMediaElement*);
void web_html_media_element_attach_selected_video_track_sink(HTMLMediaElement*, u64 track_identifier);
bool web_html_media_element_release_active_video_sink(HTMLMediaElement*);
void web_html_media_element_set_intrinsic_video_dimensions(HTMLMediaElement*, u32 width, u32 height);

// Declared in Bindings/Rust/src/html/media_track.rs.
void web_html_media_element_queue_track_list_change_event(HTMLMediaElement&, DOM::EventTarget& list);
}

double web_html_media_element_timeline_offset(HTMLMediaElement* element)
{
    return element->timeline_offset_in_milliseconds();
}

void web_html_media_element_attach_selected_video_track_sink(HTMLMediaElement* element, u64 track_identifier)
{
    element->attach_selected_video_track_sink(track_identifier);
}

bool web_html_media_element_release_active_video_sink(HTMLMediaElement* element)
{
    if (!element->video_sink_handle().has_value())
        return false;
    element->release_active_video_sink();
    return true;
}

void web_html_media_element_set_intrinsic_video_dimensions(HTMLMediaElement* element, u32 width, u32 height)
{
    if (auto* video_element = as_if<HTMLVideoElement>(element))
        video_element->set_intrinsic_video_dimensions(Gfx::Size<u32>(width, height));
}

void web_html_media_element_queue_track_list_change_event(HTMLMediaElement& element, DOM::EventTarget& list)
{
    element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { list }), [](auto& list, HTMLMediaElement& element) {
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
