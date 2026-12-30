/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/StorageAPI/StorageKey.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/HTML/CORSSettingAttribute.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/html_media_element.rs.
void web_rust_html_media_element_play(DOM::Node const*, WebIDL::Promise*);
}

// NB: libweb_rust runs the algorithms of media elements over this, see Rust/src/html/media.rs.
static DOM::RustFFI::MediaCore& media_core(HTMLMediaElement const& element)
{
    return *DOM::RustFFI::rust_html_media_core(&element);
}

static bool has_media_flag(HTMLMediaElement const& element, u32 flag)
{
    return media_core(element).flags & flag;
}

static void update_media_pending_activity(HTMLMediaElement&);
static bool is_media_allowed_to_play(HTMLMediaElement const&);
static void upon_has_ended_playback_possibly_changed(HTMLMediaElement&);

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

double media_duration(HTMLMediaElement const& element)
{
    return media_core(element).duration;
}

bool is_media_paused(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_PAUSED);
}

// https://html.spec.whatwg.org/multipage/media.html#potentially-playing
bool is_media_potentially_playing(HTMLMediaElement const& element)
{
    return !is_media_paused(element) && !has_media_flag(element, DOM::RustFFI::MEDIA_ENDED) && media_core(element).error_code == DOM::RustFFI::MEDIA_ERROR_NONE && !is_media_blocked(element);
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

Task::Source media_element_event_task_source(HTMLMediaElement const& element)
{
    return media_core(element).event_task_source->source;
}

bool is_media_showing_statistics(HTMLMediaElement const& element)
{
    return has_media_flag(element, DOM::RustFFI::MEDIA_SHOWS_STATISTICS);
}

// https://html.spec.whatwg.org/multipage/media.html#attr-media-crossorigin
CORSSettingAttribute media_cors_setting(HTMLMediaElement const& element)
{
    return cors_setting_attribute_from_keyword(element.get_attribute_ns({}, AttributeNames::crossorigin).map([](auto const& value) { return value.utf16_view(); }));
}

static void run_creation_steps(HTMLMediaElement& element)
{
    auto& core = media_core(element);
    core.document_observer = DOM::DocumentObserver::create(element.document());
    core.document_observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& self) {
        DOM::RustFFI::rust_html_media_document_became_inactive(&self);
    }));
    core.document_observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& self) {
        DOM::RustFFI::rust_html_media_document_became_active(&self);
    }));
    core.document_observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(element), [](auto& self, VisibilityState) {
        DOM::RustFFI::rust_html_media_document_visibility_changed(&self);
    }));

    element.document().page().register_media_element(element.unique_id());
}

static void finalize(HTMLMediaElement& element)
{
    element.document().page().unregister_media_element(element.unique_id());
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

static void run_adopting_steps(HTMLMediaElement& element, DOM::Document& old_document)
{
    auto& document = element.document();

    old_document.page().active_media_session_tracker().media_element_removed(element);

    // NB: The element's relevant global follows its node document, so the old document's global stops keeping it alive.
    set_has_pending_activity(old_document.relevant_settings_object(), element, false);

    // NB: The became-inactive transition synthesized when moving into a document that is not fully active stops any
    //     in-flight fetch, and the became-active transition synthesized when moving back into a fully active document
    //     resumes it. Without the former, the latter would find a fetch controller that is still live and start a
    //     second fetch on top of it.
    media_core(element).document_observer->retarget_for_adoption(document);

    // The element's page keeps track of it, and is asked below whether the element's document is playing audio.
    if (&old_document.page() != &document.page()) {
        old_document.page().unregister_media_element(element.unique_id());
        document.page().register_media_element(element.unique_id());
    }

    auto& tracker = document.page().active_media_session_tracker();
    tracker.media_element_became_audible(element);
    tracker.mark_dirty();

    // An element playing audio takes the timer exemption it earns its document along with it (see
    // Document::is_playing_audio()).
    if (is_media_playing_audio(element)) {
        old_document.media_element_audio_play_state_changed();
        document.media_element_audio_play_state_changed();
    }

    // The element's sound plays for the page of the document it is in, without restarting its playback.
    if (has_playback_manager(element) && &old_document.page() != &document.page())
        document.page().client().rebind_media_playback_manager(playback_manager_of(element));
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
    case Step::AudioPlayStateChanged: {
        auto& tracker = self.document().page().active_media_session_tracker();
        if (is_media_playing_audio(self))
            tracker.media_element_became_audible(self);
        tracker.mark_dirty();
        self.document().media_element_audio_play_state_changed();
        return false;
    }
    case Step::UpdatePendingActivity:
        update_media_pending_activity(self);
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
    case Step::UponHasEndedPlaybackPossiblyChanged:
        upon_has_ended_playback_possibly_changed(self);
        return false;
    case Step::DurationChanged: {
        auto& tracker = self.document().page().active_media_session_tracker();
        tracker.media_element_became_audible(self);
        tracker.mark_dirty();
        return false;
    }
    case Step::RemovePendingTasks:
        main_thread_event_loop().task_queue().remove_tasks_matching([&](auto& task) {
            return task.source() == media_element_event_task_source(self);
        });
        return false;
    case Step::CreatePlaybackManager: {
        auto mode = argument != 0 ? MediaClient::PlaybackMode::Live : MediaClient::PlaybackMode::Default;
        DOM::RustFFI::rust_html_media_adopt_playback_manager(&media_core(self), self.document().page().client().create_media_playback_manager(mode).leak());
        return false;
    }
    case Step::NodeDocumentIsCompletelyLoaded:
        return self.document().readiness() == DocumentReadyState::Complete;
    case Step::PictureInPicturePlayerControlsVisibilityChanged:
        self.document().page().client().page_did_change_picture_in_picture_player_controls_visibility(argument != 0);
        return false;
    case Step::RequestFrame:
        self.document().page().client().request_frame();
        return false;
    case Step::VideoSizeDidChange: {
        auto& video = as<HTMLVideoElement>(self);
        self.document().page().picture_in_picture_controller().video_size_did_change(video, natural_video_media_size(video)->to_type<int>());
        return false;
    }
    case Step::ExitPictureInPicture:
        self.document().page().picture_in_picture_controller().enqueue_exit(self.document(), nullptr);
        return false;
    }
    VERIFY_NOT_REACHED();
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

// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
void set_media_muted(HTMLMediaElement& element, bool muted)
{
    DOM::RustFFI::rust_html_media_set_muted(&element, muted);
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

// https://html.spec.whatwg.org/multipage/media.html#media-data
bool media_data_is_cors_cross_origin(HTMLMediaElement const& element)
{
    // NB: Media data from a MediaSource or a MediaStream is provided by the page itself.
    return has_media_flag(element, DOM::RustFFI::MEDIA_DATA_IS_CORS_CROSS_ORIGIN);
}

void set_media_playback_rate_from_user(HTMLMediaElement& element, double playback_rate)
{
    DOM::RustFFI::rust_html_media_set_playback_rate_from_user(&element, playback_rate);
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
    auto is_audible = DOM::RustFFI::rust_html_media_effective_media_volume(&element) == 0.0 ? IsAudible::No : IsAudible::Yes;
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

}

// NB: The exports for the Rust bindings of HTMLMediaElement, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/html_media_element.rs.
namespace Web::HTML {

extern "C" {
void web_html_media_element_queue_task(HTMLMediaElement&, Task::Retention, GC::Cell*, void (*steps)(void*));
}

// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
void web_html_media_element_queue_task(HTMLMediaElement& element, Task::Retention retention, GC::Cell* cell, void (*steps)(void*))
{
    queue_a_media_element_task(element, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps, HTMLMediaElement&) {
        steps(cell.ptr());
    }),
        retention);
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

Compositor::CompositorConnection const* web_html_media_element_compositor_connection(Node* element)
{
    auto navigable = element->document().navigable();
    if (!navigable || !navigable->has_compositor_context())
        return nullptr;
    return element->document().page().compositor_host().compositor_connection();
}

void web_html_media_element_creation_steps(Node* element)
{
    HTML::run_creation_steps(as<HTML::HTMLMediaElement>(*element));
}

void web_html_media_element_finalize(Node* element)
{
    HTML::finalize(as<HTML::HTMLMediaElement>(*element));
}

void web_html_media_element_adopting_steps(Node* element, Node* old_document)
{
    HTML::run_adopting_steps(as<HTML::HTMLMediaElement>(*element), as<Document>(*old_document));
}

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
        settings_object.creation_url() == url_record) {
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

void web_html_media_element_copy_statistics(Node* element, ReadonlyBytes text)
{
    Vector<Clipboard::SystemClipboardRepresentation> representations;
    representations.empend("text/plain"_string, ByteString { text });
    element->document().page().client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, {});
}

}
