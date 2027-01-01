/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of media elements that run over the media data of their media resource: the decisions of the resource
//! fetch algorithm about when to fetch, the media data processing steps list, the dedicated media source failure steps,
//! the ready state that the buffered media data gives, and whether an element keeps itself alive.
//! https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
//!
//! The Rust bindings make the request for the fetch, read its response, and keep the tracks and the playback of a
//! MediaStream, see [`MediaElementOps`].

use crate::bindings_hooks::bindings_hooks;
use crate::dom::entry_node::EntryNode;
use crate::html::media::pause_element;
use crate::html::media::{fire_media_event, is_allowed_to_play, node_document_allows_autoplay};
use crate::html::media_controls;
use crate::html::media_fragment;
use crate::html::media_presentation::{register_video_sink, unregister_video_sink};
use ak::Generation;
use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;
use std::rc::Weak;

use ak::Utf16String;
use ak::Utf16StringUnits;
use ak::time::Duration;
use ak::time::MonotonicTime;
use libgc_api::WeakImpl;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::track::Track;
use libmediaclient_rust::remote_media_stream::RemoteMediaStream;
use liburl_rust::RustUrl;
use liburl_rust::Url;

use crate::dom::document::is_fully_active;
use crate::dom::hooks;
use crate::dom::hooks::MediaStep;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::dom::trace::InterfaceObjectRef;
use crate::dom::weak_node::{NodeTimer, Repeats, WeakNode};
use crate::html::event_loop::task::TaskRetention;
use crate::html::event_loop::task::queue_a_media_element_task;
use crate::html::html_video_element::VideoFrameCallbackMetadata;
use crate::html::media::HAVE_CURRENT_DATA;
use crate::html::media::HAVE_ENOUGH_DATA;
use crate::html::media::HAVE_FUTURE_DATA;
use crate::html::media::HAVE_METADATA;
use crate::html::media::HAVE_NOTHING;
use crate::html::media::MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT;
use crate::html::media::MEDIA_DATA_IS_CORS_CROSS_ORIGIN;
use crate::html::media::MEDIA_ENDED;
use crate::html::media::MEDIA_ERROR_NONE;
use crate::html::media::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK;
use crate::html::media::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK;
use crate::html::media::MEDIA_PLAYS_MEDIA_STREAM;
use crate::html::media::MEDIA_SEEKING;
use crate::html::media::MEDIA_SHOW_POSTER;
use crate::html::media::MEDIA_STREAM_HAS_BEEN_ACTIVE;
use crate::html::media::MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT;
use crate::html::media::MediaProviderKind;
use crate::html::media::MediaStreamPlayback;
use crate::html::media::NETWORK_EMPTY;
use crate::html::media::NETWORK_IDLE;
use crate::html::media::NETWORK_LOADING;
use crate::html::media::NETWORK_NO_SOURCE;
use crate::html::media::PlaybackManagerSource;
use crate::html::media::detach_attached_media_source;
use crate::html::media::end_source_selection;
use crate::html::media::failed_with_attribute;
use crate::html::media::failed_with_elements;
use crate::html::media::failed_with_media_provider;
use crate::html::media::forget_media_resource_specific_tracks;
use crate::html::media::has_content_attribute;
use crate::html::media::is_delaying_the_load_event;
use crate::html::media::is_eligible_for_autoplay;
use crate::html::media::listen_for_playback_manager_errors;
use crate::html::media::listen_to_playback_manager;
use crate::html::media::media_core;
use crate::html::media::media_duration_in_seconds;
use crate::html::media::media_stream_playback;
use crate::html::media::play_element;
use crate::html::media::playback_manager;
use crate::html::media::playback_manager_state;
use crate::html::media::process_next_candidate;
use crate::html::media::reject_pending_play_promises;
use crate::html::media::seek_element_accurately;
use crate::html::media::set_delaying_the_load_event;
use crate::html::media::set_duration;
use crate::html::media::set_is_currently_stalled;
use crate::html::media::set_network_state;
use crate::html::media::set_official_playback_position;
use crate::html::media::set_ready_state;
use crate::html::media::set_show_poster;
use crate::html::media::start_played_range;
use crate::html::media::step;
use crate::html::media::take_pending_play_promises;
use crate::html::presentational_hints::attribute;
use crate::stage::MayRunScript;
use crate::stage::{MainThread, ScriptHook};

/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_network
const MEDIA_ERR_NETWORK: u8 = 2;
/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_decode
const MEDIA_ERR_DECODE: u8 = 3;
/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_src_not_supported
pub const MEDIA_ERR_SRC_NOT_SUPPORTED: u8 = 4;

/// How far the fetch of a media resource got, for the media data processing steps list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaFetchingStatus {
    /// Media data arrived, and more may follow.
    Ongoing,
    /// The entire media resource has been fetched.
    Complete,
    /// The connection was interrupted.
    Interrupted,
}

/// The media data processing steps that the end of stream algorithm of an attached MediaSource runs.
/// https://w3c.github.io/media-source/#end-of-stream-algorithm
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSourceFailureSteps {
    MediaDataCannotBeFetched,
    ConnectionInterrupted,
    UnsupportedFormat,
    MediaDataIsCorrupted,
}

/// The steps of the resource selection algorithm that a failure of the resource fetch algorithm returns to.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureSteps {
    MediaProvider,
    Attribute,
    /// For the run of the algorithm in its children mode that the number names.
    Elements(Generation),
}

/// The fetch of the media resource of a media element, whatever ranges of it are requested.
pub struct RemoteFetchData {
    pub url_record: Url,
    pub stream: Rc<RemoteMediaStream>,
    fetch_controller: RefCell<Option<WeakImpl>>,
    pub accepts_byte_ranges: Cell<bool>,
    pub offset: Cell<u64>,
    pub range_end: Cell<Option<u64>>,
    pub resource_length: Cell<Option<u64>>,
    resource_was_complete: Cell<bool>,
    download_is_suspended: Cell<bool>,
    may_suspend_after_first_frame: Cell<bool>,
    fetching_was_interrupted: Cell<bool>,
}

impl RemoteFetchData {
    fn fetch_controller(&self) -> Option<NonNull<c_void>> {
        self.fetch_controller.borrow().as_ref().and_then(WeakImpl::cell)
    }

    pub fn clear_fetch_controller(&self) {
        self.fetch_controller.replace(None);
    }

    fn stop_fetch(&self) {
        let fetch_controller = self.fetch_controller.take();
        if let Some(fetch_controller) = fetch_controller.as_ref().and_then(WeakImpl::cell) {
            // SAFETY: The fetch controller is live.
            unsafe { super::link::web_fetch_controller_stop(fetch_controller) };
        }
    }
}

impl Drop for RemoteFetchData {
    fn drop(&mut self) {
        self.stream.set_data_request_callback(None);
        self.stream.set_server_replacement_callback(None);
        self.stop_fetch();
    }
}

/// How the current playback position that the time marches on steps run for was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeMarchesOnReason {
    /// Through its usual monotonic increase during normal playback.
    NormalPlayback,
    Other,
}

/// The lists of tracks that a media element has from its creation on.
pub struct MediaTrackLists {
    pub audio_tracks: InterfaceObjectRef,
    pub video_tracks: InterfaceObjectRef,
    pub text_tracks: InterfaceObjectRef,
}

/// What the Rust bindings do for media elements.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct MediaElementOps {
    /// Has the page of the element know the element, from its creation until its finalization.
    pub created: fn(element: &NodeCell),
    pub finalized: fn(element: &NodeCell),
    pub adopted: fn(element: &NodeCell, old_document: &NodeCell),
    /// Has the relevant global object of the element keep it alive, or no longer do so.
    pub set_has_pending_activity: fn(element: &NodeCell, has_pending_activity: bool),
    /// Whether the user agent and the system allow media playback in the document.
    pub system_allows_media_playback: fn(document: &NodeCell, is_audible: bool) -> bool,
    pub document_is_allowed_to_use_autoplay: fn(document: &NodeCell) -> bool,
    /// Has the page update the state of the media session that the element may control.
    pub media_session_changed: fn(element: &NodeCell),
    /// As media_session_changed, where the element may meet the conditions now to activate the session.
    pub may_have_become_audible: fn(element: &NodeCell),
    /// Tells the page and the document of the element that it counts as playing audio now, or no longer does.
    pub audio_play_state_changed: fn(element: &NodeCell),
    pub create_track_lists: fn(element: &NodeCell) -> MediaTrackLists,
    /// Fetches the media resource of the element from a byte offset on, for the fetch that a generation names, and
    /// returns the fetch controller.
    pub fetch_media_resource: fn(element: &NodeCell, first_byte: u64, fetch_generation: Generation) -> NonNull<c_void>,
    pub media_source_ready_state_is_closed: fn(media_source: InterfaceObjectRef) -> bool,
    pub media_source_set_has_ever_been_attached: fn(media_source: InterfaceObjectRef),
    pub media_source_set_assigned_to_media_element: fn(media_source: InterfaceObjectRef, element: &NodeCell),
    pub media_source_set_ready_state_to_open_and_fire_sourceopen_event:
        ScriptHook<fn(media_source: InterfaceObjectRef)>,
    pub media_source_detach_from_media_element: fn(media_source: InterfaceObjectRef),
    /// Plays the MediaStream through the playback manager of the element.
    pub create_media_stream_playback: fn(element: &NodeCell, stream: InterfaceObjectRef) -> Rc<dyn MediaStreamPlayback>,
    /// Runs the steps for where the media resource of the element is found to have the audio or video track.
    pub audio_track_added: fn(element: &NodeCell, track: &Track),
    pub video_track_added: fn(element: &NodeCell, track: &Track),
    /// For a video element, sets its videoWidth and videoHeight attributes from its selected video track, if any.
    pub set_video_dimensions_from_selected_video_track: ScriptHook<fn(element: &NodeCell)>,
    pub enable_an_audio_track_if_none_is_enabled: ScriptHook<fn(element: &NodeCell)>,
    pub select_a_video_track_if_none_is_selected: ScriptHook<fn(element: &NodeCell)>,
    pub has_audio_track: fn(element: &NodeCell) -> bool,
    pub has_video_track: fn(element: &NodeCell) -> bool,
    pub has_enabled_audio_track: fn(element: &NodeCell) -> bool,
    pub has_selected_video_track: fn(element: &NodeCell) -> bool,
    pub remove_all_audio_and_video_tracks: ScriptHook<fn(element: &NodeCell)>,
    pub time_marches_on: ScriptHook<fn(element: &NodeCell, reason: TimeMarchesOnReason)>,
    /// Sets the blocked-on-parser flag of the element, as an HTML or XML parser creates it.
    /// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    pub set_blocked_on_parser: fn(element: &NodeCell),
    /// Runs the steps for the element as an HTML or XML parser pops it off its stack of open elements, which unset the
    /// flag.
    pub popped_off_parser_stack: ScriptHook<fn(element: &NodeCell)>,
    pub fire_change_at_text_tracks: ScriptHook<fn(element: &NodeCell)>,
    pub create_media_error: fn(code: u8, message: &Utf16String) -> InterfaceObjectRef,
    pub media_error_message: fn(media_error: InterfaceObjectRef) -> Utf16String,
    /// Unsets the text track cue active flag of the cues of the text tracks of the element.
    pub unset_active_flag_of_cues: fn(element: &NodeCell),
    /// Queues the task again that performs automatic text track selection, if the load algorithm removed it.
    pub text_track_tasks_removed: fn(element: &NodeCell),
    /// Invokes each callback that the video element runs, in order, unless it is canceled, with the timestamp and the
    /// metadata.
    pub invoke_video_frame_request_callbacks:
        ScriptHook<fn(video: &NodeCell, now: f64, metadata: &VideoFrameCallbackMetadata)>,
}

pub(crate) fn ops() -> &'static MediaElementOps {
    &bindings_hooks().media_elements
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Obtains the object of `url`, a RustUrl that may be a blob URL, for `element`, and answers whether it is a media
    /// provider object. `media_source` is then the MediaSource, or null where another process created it.
    fn web_html_media_element_obtain_media_provider_object(
        element: RawNodeRef,
        url: *const c_void,
        media_source: *mut *mut c_void,
    ) -> bool;
}

/// Sets the error attribute of `element` to the result of creating a MediaError with `code` and `message`.
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
fn set_error(_: &mut MainThread<'_>, element: NodeRef, code: u8, message: &Utf16String) {
    let core = media_core(&element);
    core.error.set((ops().create_media_error)(code, message));
    core.error_code.set(code);
    (ops().media_session_changed)(element.cell());
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
fn preload_attribute_is_in_none_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a media element is an element");
    attribute(element, ak::fly_string_raw!("preload"))
        .is_some_and(|preload| equals_ignoring_ascii_case(preload.units(), Utf16StringUnits::Ascii(b"none")))
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
fn preload_attribute_is_in_automatic_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // The attribute's empty value default is the Automatic state.
    // NB: The missing value default and invalid value default are the Metadata state, as the spec suggests.
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a media element is an element");
    attribute(element, ak::fly_string_raw!("preload")).is_some_and(|preload| {
        preload.is_empty() || equals_ignoring_ascii_case(preload.units(), Utf16StringUnits::Ascii(b"auto"))
    })
}

/// Whether `element` has an autoplay attribute that it may act on. That holds for one that is no longer eligible for
/// autoplay, since a script paused it, as well.
/// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
fn autoplay_attribute_overrides_preload_attribute(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // The autoplay attribute can override the preload attribute (since if the media plays, it naturally has to buffer
    // first, regardless of the hint given by the preload attribute).
    has_content_attribute(main_thread, element, ak::fly_string_raw!("autoplay"))
        && node_document_allows_autoplay(element)
        && is_allowed_to_play(element)
}

/// Whether the download of the media resource of `element` should be suspended.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn should_suspend_the_download(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return false;
    }

    // NB: Once the media has been played, seeked or had its tracks changed, it is likely to be played again, so we
    //     keep fetching for the rest of the load. Gecko and Blink do the same.
    let remote_fetch_may_suspend = remote_fetch_data(&element).is_some_and(|fetch_data| {
        !fetch_data.resource_was_complete.get()
            && fetch_data.may_suspend_after_first_frame.get()
            && fetch_data.accepts_byte_ranges.get()
    });
    if !remote_fetch_may_suspend {
        return false;
    }

    // NB: The Metadata state hints that fetching the resource metadata, and maybe even the first few frames, is
    //     reasonable. Once something made us fetch in the None state anyway, the same amount is enough there too.
    if preload_attribute_is_in_automatic_state(main_thread, element) {
        return false;
    }

    // NB: A media element that is playing, seeking or set to autoplay needs data regardless of the hint. As with the
    //     None state, autoplay that isn't allowed to play doesn't keep the download going.
    let core = media_core(&element);
    if !core.paused() || core.has(MEDIA_SEEKING) {
        return false;
    }
    if autoplay_attribute_overrides_preload_attribute(main_thread, element) {
        return false;
    }

    media_core(&element).ready_state.get() >= HAVE_CURRENT_DATA
}

/// The fetch of the media resource of `element`, where its resource fetch algorithm runs in its remote mode.
pub(crate) fn remote_fetch_data(element: &NodeRef) -> Option<Rc<RemoteFetchData>> {
    media_core(element).state.get()?.remote_fetch_data.borrow().clone()
}

/// Whether `fetch_data` is the fetch of the media resource of `element`, which a later load replaces.
fn is_current_remote_fetch(element: &NodeRef, fetch_data: &Weak<RemoteFetchData>) -> bool {
    remote_fetch_data(element).is_some_and(|current| core::ptr::eq(Rc::as_ptr(&current), fetch_data.as_ptr()))
}

pub(crate) fn is_current_fetch_generation(element: &NodeRef, fetch_generation: Generation) -> bool {
    media_core(element).state.ensure().current_fetch_generation.current() == fetch_generation
}

/// Names the next fetch of the media resource of `element`, so that what the one before it queued does nothing more.
fn next_fetch_generation(element: &NodeRef) -> Generation {
    let current_fetch_generation = &media_core(element).state.ensure().current_fetch_generation;
    current_fetch_generation.advance();
    current_fetch_generation.current()
}

pub(crate) fn download_is_suspended(element: &NodeRef) -> bool {
    remote_fetch_data(element).is_some_and(|fetch_data| fetch_data.download_is_suspended.get())
}

pub(crate) fn cancel_the_fetching_process(element: NodeRef) {
    next_fetch_generation(&element);
    let core = media_core(&element);
    core.set(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, false);
    let fetch_data = core.state.ensure().remote_fetch_data.take();
    drop(fetch_data);
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn update_download_suspension(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let Some(fetch_data) = remote_fetch_data(&element) else {
        return;
    };

    let should_suspend = should_suspend_the_download(main_thread, element);
    if fetch_data.download_is_suspended.get() == should_suspend {
        return;
    }
    fetch_data.download_is_suspended.set(should_suspend);

    // NB: The stream lets any reads that are waiting finish before it stops the fetch, and when the download resumes,
    //     it fetches what reads are waiting on. An inactive document's stream stays idle until it becomes active.
    if is_fully_active(element.document()) {
        fetch_data.stream.set_may_idle(should_suspend);
    }

    let suspended_fetch_data = Rc::downgrade(&fetch_data);
    drop(fetch_data);

    if !should_suspend {
        restart_stall_timer(element);
        queue_a_media_element_task(
            main_thread,
            element,
            TaskRetention::KeptUntilRunnable,
            move |main_thread, element| {
                if is_current_remote_fetch(&element, &suspended_fetch_data) {
                    set_network_state_of_resumed_fetch(main_thread, element);
                }
            },
        );
        // NB: Data beyond the current playback position may no longer be enough.
        update_ready_state(main_thread, element);
        return;
    }

    // When a media element's download has been suspended, the user agent must queue a media element task given the
    // media element to set the networkState to NETWORK_IDLE and fire an event named suspend at the element.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |main_thread, element| {
            if !is_current_remote_fetch(&element, &suspended_fetch_data) || !download_is_suspended(&element) {
                return;
            }
            set_network_state(main_thread, element, NETWORK_IDLE);
            // NB: A suspended download lets the readyState reach HAVE_ENOUGH_DATA.
            update_ready_state(main_thread, element);
            fire_media_event(main_thread, element, ak::fly_string_raw!("suspend"));
        },
    );

    // NB: The spec also stops delaying the load event when a download is suspended, but we only suspend at
    //     HAVE_CURRENT_DATA, and reaching that state already stopped delaying it.
}

pub(crate) fn stop_suspending_the_download_after_first_frame(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let Some(fetch_data) = remote_fetch_data(&element) else {
        return;
    };
    fetch_data.may_suspend_after_first_frame.set(false);
    drop(fetch_data);
    update_download_suspension(main_thread, element);
}

/// Whether the resource fetch algorithm of `element` runs its optional substeps that wait for an
/// implementation-defined event before it fetches the resource, as the preload attribute in its None state suggests.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn should_wait_for_an_implementation_defined_event_before_fetching_the_resource(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> bool {
    // INTEROP: This is not specified, but matches Chromium and Firefox. An explicit load() call requests that loading
    //          start, so do not run the optional preload=none deferral steps.
    if media_core(&element).has(MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT) {
        return false;
    }

    if !preload_attribute_is_in_none_state(main_thread, element) {
        return false;
    }

    if !media_core(&element).paused() {
        return false;
    }

    if autoplay_attribute_overrides_preload_attribute(main_thread, element) {
        return false;
    }

    true
}

/// The optional substeps of the resource fetch algorithm of `element` in its remote mode, for the fetch that
/// `fetch_generation` names.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn wait_for_an_implementation_defined_event_before_fetching_the_resource(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    fetch_generation: Generation,
) {
    media_core(&element).set(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, true);

    // 1. Set the networkState to NETWORK_IDLE.
    set_network_state(main_thread, element, NETWORK_IDLE);

    // 2. Queue a media element task given the media element to fire an event named suspend at the element.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        move |main_thread, element| {
            if still_waits_for_an_implementation_defined_event(&element, fetch_generation) {
                fire_media_event(main_thread, element, ak::fly_string_raw!("suspend"));
            }
        },
    );

    // 3. Queue a media element task given the media element to set the element's delaying-the-load-event flag to
    //    false. This stops delaying the load event.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| {
            if still_waits_for_an_implementation_defined_event(&element, fetch_generation) {
                set_delaying_the_load_event(main_thread, element, false);
            }
        },
    );

    // 4. Wait for the task to be run.
    // 5. Wait for an implementation-defined event (e.g., the user requesting that the media element begin playback).
    // NB: Step 4 is implemented by letting the media element task queued above clear the load event delayer. Step 5 is
    //     represented by the MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT flag; the callers of
    //     continue_fetching_the_resource_after_an_implementation_defined_event() provide our implementation-defined
    //     events.
}

/// Whether the resource fetch algorithm of `element` still waits for an implementation-defined event in the fetch
/// that `fetch_generation` names.
fn still_waits_for_an_implementation_defined_event(element: &NodeRef, fetch_generation: Generation) -> bool {
    is_current_fetch_generation(element, fetch_generation)
        && media_core(element).has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT)
}

/// The steps of the resource fetch algorithm of `element` after it waited for an implementation-defined event.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn continue_fetching_the_resource_after_an_implementation_defined_event(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
) {
    let core = media_core(&element);
    if !core.has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT) {
        return;
    }

    core.set(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, false);

    // 6. Set the element's delaying-the-load-event flag back to true (this delays the load event again, in case it
    //    hasn't been fired yet).
    if element.document_core().readiness() != DocumentReadyState::Complete {
        set_delaying_the_load_event(main_thread, element, true);
    }

    // 7. Set the networkState to NETWORK_LOADING.
    set_network_state(main_thread, element, NETWORK_LOADING);

    let fetch_generation = next_fetch_generation(&element);
    run_remote_mode_resource_fetch_steps(main_thread, element, 0, fetch_generation);
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn load_url_resource(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    url_record: Url,
    failure_steps: FailureSteps,
) {
    media_core(&element)
        .state
        .ensure()
        .failure_steps
        .set(Some(failure_steps));

    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // NB: We invoke load_local_resource() directly when a media provider object is being loaded.

    //    Otherwise:
    // NB: C++ runs the first six of these steps.
    let mut media_source = core::ptr::null_mut();
    // SAFETY: The element is live, and the URL and the MediaSource are borrowed for the call.
    let object_is_a_media_provider_object = unsafe {
        let url_record = RustUrl::from_url(&url_record);
        web_html_media_element_obtain_media_provider_object(
            element,
            (&raw const url_record).cast(),
            &raw mut media_source,
        )
    };

    // 7. If object is a media provider object, then set mode to local.
    if object_is_a_media_provider_object {
        // NB: A MediaSource is only usable from the process that created it.
        let Some(media_source) = NonNull::new(media_source) else {
            resource_fetch_failed(
                main_thread,
                element,
                Utf16String::from_ascii(b"Media provider object was created by another process"),
            );
            return;
        };
        // SAFETY: C++ returns a live MediaSource.
        let media_source = unsafe { InterfaceObjectRef::from_cell(media_source) };
        load_local_resource(main_thread, element, MediaProviderKind::MediaSource, media_source);
        return;
    }

    // This is only reached via a media element task that runs only once the node document is fully active.
    // The observer callbacks that stop/restart the fetch depend on this invariant, so ensure it here.
    assert!(is_fully_active(element.document()));

    let stream = RemoteMediaStream::create();
    let weak = WeakNode::new(element);
    stream.set_data_request_callback(Some(Rc::new(move |offset| {
        // SAFETY: The event loop runs the callback.
        unsafe {
            weak.with_live_for_script(|main_thread, element| {
                handle_data_request(main_thread, element, offset);
            });
        }
    })));
    let weak = WeakNode::new(element);
    stream.set_server_replacement_callback(Some(Rc::new(move || {
        weak.with_live(fetch_again_for_another_media_server);
    })));
    let fetch_data = Rc::new(RemoteFetchData {
        url_record,
        stream,
        fetch_controller: RefCell::default(),
        accepts_byte_ranges: Cell::new(false),
        offset: Cell::new(0),
        range_end: Cell::new(None),
        resource_length: Cell::new(None),
        resource_was_complete: Cell::new(false),
        download_is_suspended: Cell::new(false),
        // AD-HOC: If the poster is cleared, that means we've started playing or seeked, so continue the download.
        may_suspend_after_first_frame: Cell::new(media_core(&element).has(MEDIA_SHOW_POSTER)),
        fetching_was_interrupted: Cell::new(false),
    });
    let old_fetch_data = media_core(&element)
        .state
        .ensure()
        .remote_fetch_data
        .replace(Some(fetch_data));
    drop(old_fetch_data);

    load_remote_resource(main_thread, element, 0);
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn load_remote_resource(main_thread: &mut MayRunScript<'_>, element: NodeRef, first_byte: u64) {
    let fetch_generation = next_fetch_generation(&element);

    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // 3. If mode is remote, then let the current media resource be the resource given by the URL record passed to this
    //    algorithm; otherwise, let the current media resource be the resource given by the media provider object.
    //    Either way, the current media resource is now the element's media resource.
    // NB: Mode is already determined to be remote, so only the "mode is remote" steps apply.

    // FIXME: 4. Remove all media-resource-specific text tracks from the media element's list of pending text tracks,
    //           if any.

    // 5. Run the appropriate steps from the following list:
    // -> If mode is remote
    // 1. Optionally, run the following substeps. This is the expected behavior if the user agent intends to not
    //    attempt to fetch the resource until the user requests it explicitly (e.g. as a way to implement the preload
    //    attribute's none keyword).
    if should_wait_for_an_implementation_defined_event_before_fetching_the_resource(main_thread, element) {
        wait_for_an_implementation_defined_event_before_fetching_the_resource(main_thread, element, fetch_generation);
        return;
    }

    run_remote_mode_resource_fetch_steps(main_thread, element, first_byte, fetch_generation);
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn run_remote_mode_resource_fetch_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    first_byte: u64,
    fetch_generation: Generation,
) {
    if !media_core(&element).playback_manager.is_set() {
        set_up_playback_manager_for_remote(main_thread, element);
    }

    // NB: The bindings run the steps from here on.
    let fetch_controller = (ops().fetch_media_resource)(element.cell(), first_byte, fetch_generation);
    // SAFETY: The bindings return a live fetch controller.
    let fetch_controller = unsafe { WeakImpl::for_cell(fetch_controller) };
    remote_fetch_data(&element)
        .expect("the element fetches its media resource")
        .fetch_controller
        .replace(Some(fetch_controller));
    set_network_state_of_resumed_fetch(main_thread, element);
    restart_stall_timer(element);
}

/// Sets the networkState back to NETWORK_LOADING where a fetch goes on after the download was suspended, or after the
/// fetch before it ended.
fn set_network_state_of_resumed_fetch(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if media_core(&element).network_state.get() == NETWORK_IDLE && is_fetching_media_data(&element) {
        set_network_state(main_thread, element, NETWORK_LOADING);
    }
}

/// Whether a fetch of the media resource of `element` goes on, without its download being suspended.
fn is_fetching_media_data(element: &NodeRef) -> bool {
    remote_fetch_data(element)
        .is_some_and(|fetch_data| fetch_data.fetch_controller().is_some() && !fetch_data.download_is_suspended.get())
}

/// Measures the media element stall timeout of `element` from now on.
/// https://html.spec.whatwg.org/multipage/media.html#stall-timeout
fn restart_stall_timer(element: NodeRef) {
    // The media element stall timeout is an implementation-defined length of time, which should be about three seconds.
    const STALL_TIMEOUT_MS: i64 = 3000;
    media_core(&element)
        .state
        .ensure()
        .stall_timer
        .get_or_init(|| NodeTimer::new(element, STALL_TIMEOUT_MS, Repeats::No, stall_timeout_elapsed))
        .timer
        .restart();
}

/// https://html.spec.whatwg.org/multipage/media.html#stall-timeout
fn stall_timeout_elapsed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NB: No data is expected of a fetch that has ended or stopped, or of a suspended download.
    let is_obtaining_media_data = |element: &NodeRef| {
        media_core(element).network_state.get() == NETWORK_LOADING && is_fetching_media_data(element)
    };
    if !is_obtaining_media_data(&element) {
        return;
    }

    // When a media element that is actively attempting to obtain media data has failed to receive any data for a
    // duration equal to the media element stall timeout, the user agent must queue a media element task given the
    // media element to:
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        move |main_thread, element| {
            if !is_obtaining_media_data(&element) {
                return;
            }

            // 1. Set the element's is currently stalled to true.
            set_is_currently_stalled(element, true);

            // 2. Fire an event named stalled at the element.
            fire_media_event(main_thread, element, ak::fly_string_raw!("stalled"));
        },
    );
}

/// The steps of updateMedia, with the bytes of the media data that arrived in the fetch from `first_byte` on.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn update_media(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    first_byte: u64,
    response_is_cors_cross_origin: bool,
    mut media_bytes: &[u8],
) {
    let fetch_data = remote_fetch_data(&element).expect("the element fetches its media resource");

    // AD-HOC: A body can run on past the end of its Content-Range, where its bytes have no known place in the
    //         resource. Drop them, and end the fetch there.
    let mut reached_range_end = false;
    if let Some(range_end) = fetch_data.range_end.get() {
        let bytes_left_in_range = range_end - fetch_data.offset.get();
        if media_bytes.len() as u64 >= bytes_left_in_range {
            media_bytes = &media_bytes[..usize::try_from(bytes_left_in_range).expect("the bytes are in memory")];
            reached_range_end = true;
        }
    }

    // 6. Update the media data with the contents of response's unsafe response obtained in this fashion. response can
    //    be CORS-same-origin or CORS-cross-origin; this affects whether subtitles referenced in the media data are
    //    exposed in the API and, for video elements, whether a canvas gets tainted when the video is drawn on it.
    if response_is_cors_cross_origin {
        media_core(&element).set(MEDIA_DATA_IS_CORS_CROSS_ORIGIN, true);
    }
    // AD-HOC: Media data that would end past the largest byte offset has nowhere to go, so the fetch fails.
    if fetch_data
        .stream
        .add_chunk_at(fetch_data.offset.get(), media_bytes)
        .is_err()
    {
        queue_interrupted_fetch_steps(main_thread, element);
        return;
    }
    fetch_data
        .offset
        .set(fetch_data.offset.get() + media_bytes.len() as u64);
    restart_stall_timer(element);

    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        |main_thread, element| {
            process_media_data(main_thread, element, MediaFetchingStatus::Ongoing);
        },
    );

    if reached_range_end {
        // NB: Tasks that the stopped fetch already queued must not continue it.
        next_fetch_generation(&element);
        fetch_data.stop_fetch();
        drop(fetch_data);
        process_end_of_remote_media(main_thread, element, first_byte, true);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn process_end_of_remote_media(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    first_byte: u64,
    response_is_partial: bool,
) {
    let fetch_data = remote_fetch_data(&element).expect("the element fetches its media resource");
    fetch_data.clear_fetch_controller();

    // AD-HOC: A server may send only part of the range that was requested, and leave the client to request the
    //         rest (RFC 9110, section 15.3.7).
    let offset = fetch_data.offset.get();
    let received_data = offset > first_byte;
    let reached_resource_end = fetch_data
        .resource_length
        .get()
        .is_some_and(|resource_length| offset >= resource_length);
    if response_is_partial && received_data && !reached_resource_end {
        let fetch_generation = next_fetch_generation(&element);
        run_remote_mode_resource_fetch_steps(main_thread, element, offset, fetch_generation);
        return;
    }

    // AD-HOC: A partial response that sent none of its range leaves the bytes from there unavailable.
    if response_is_partial && !received_data && !reached_resource_end {
        if media_core(&element).ready_state.get() == HAVE_NOTHING {
            fetch_data.stream.close();
            let message = Utf16String::from_utf8(&format!("Partial response from byte {first_byte} has no data"));
            resource_fetch_failed(main_thread, element, message);
            return;
        }
        queue_interrupted_fetch_steps(main_thread, element);
        return;
    }

    fetch_data.stream.close();
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn load_local_resource(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    media_provider_kind: MediaProviderKind,
    media_provider: InterfaceObjectRef,
) {
    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // 3. If mode is remote, then let the current media resource be the resource given by the URL record passed to this
    //    algorithm; otherwise, let the current media resource be the resource given by the media provider object.
    //    Either way, the current media resource is now the element's media resource.
    // NB: The mode is already determined to be local, so only the "mode is local" steps apply.

    // FIXME: 4. Remove all media-resource-specific text tracks from the media element's list of pending text tracks,
    //           if any.

    // 5. Run the appropriate steps from the following list:
    //    -> If mode is remote
    //    -> Otherwise (mode is local)

    // https://w3c.github.io/media-source/#mediasource-attach
    // At the beginning of the "Otherwise (mode is local)" section of the resource fetch algorithm,
    // execute the additional steps, below.

    match media_provider_kind {
        // 1. If the resource fetch algorithm was invoked with a media provider object that is a MediaSource object, a
        //    MediaSourceHandle object or a URL record whose object is a MediaSource object, then:
        MediaProviderKind::MediaSource => {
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
            if !(ops().media_source_ready_state_is_closed)(media_provider) {
                // Run the "If the media data cannot be fetched at all, due to network errors, causing the user agent to
                // give up trying to fetch the resource" steps of the resource fetch algorithm's media data processing
                // steps list.
                resource_fetch_failed(
                    main_thread,
                    element,
                    Utf16String::from_ascii(b"MediaSource is not closed"),
                );
            }
            // -> Otherwise
            else {
                // 1. Set the MediaSource's [[has ever been attached]] internal slot to true.
                (ops().media_source_set_has_ever_been_attached)(media_provider);

                // 2. Set the media element's delaying-the-load-event-flag to false.
                set_delaying_the_load_event(main_thread, element, false);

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

                (ops().media_source_set_assigned_to_media_element)(media_provider, element.cell());
                media_core(&element).attached_media_source.set(media_provider);
                update_pending_activity(main_thread, element);
                set_up_playback_manager_for_local(main_thread, element);

                // 4. Set the readyState attribute to "open".
                // 5. Queue a task to fire an event named sourceopen at the MediaSource.
                (ops()
                    .media_source_set_ready_state_to_open_and_fire_sourceopen_event
                    .get(main_thread))(media_provider);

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
        }
        MediaProviderKind::MediaStream => {
            // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
            // NB: The stream's tracks play through the playback manager like any other media, so that it keeps them in
            //     sync and the element's controls apply to them.
            hooks::media_step(main_thread, element, MediaStep::CreatePlaybackManager, 1.0);
            media_controls::update_debug_info_reports(main_thread, element);
            let core = media_core(&element);
            core.set(MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, false);
            core.set(MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, false);
            listen_for_playback_manager_errors(main_thread, element);
            listen_to_playback_manager(main_thread, element, PlaybackManagerSource::MediaStream);
            play_media_stream(main_thread, element, media_provider);
        }
        MediaProviderKind::Blob => {
            // FIXME: Support File objects.
            resource_fetch_failed(
                main_thread,
                element,
                Utf16String::from_ascii(b"File objects are not supported"),
            );
        }
        MediaProviderKind::None => {}
    }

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

/// Runs the steps that a failure of the resource fetch algorithm of `element` returns to, with `message` for the
/// MediaError.
pub(crate) fn resource_fetch_failed(main_thread: &mut MainThread<'_>, element: NodeRef, message: Utf16String) {
    let failure_steps = media_core(&element).state.ensure().failure_steps.get();
    match failure_steps {
        Some(FailureSteps::MediaProvider) => failed_with_media_provider(main_thread, element, message),
        Some(FailureSteps::Attribute) => failed_with_attribute(main_thread, element, message),
        // NB: The failure of a run that a later one replaced queues a task that finds it so.
        Some(FailureSteps::Elements(selection)) => {
            failed_with_elements(main_thread, element, selection);
        }
        None => {}
    }
}

/// Fetches the media resource of `element` from `offset` on, as its stream asks for, or stops the fetch.
fn handle_data_request(main_thread: &mut MayRunScript<'_>, element: NodeRef, offset: Option<u64>) {
    let fetch_data = remote_fetch_data(&element).expect("the element fetches its media resource");

    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE || fetch_data.fetching_was_interrupted.get() {
        return;
    }

    let Some(offset) = offset else {
        fetch_data.stop_fetch();
        // Tasks that the stopped fetch already queued must not continue it.
        next_fetch_generation(&element);
        return;
    };

    if !fetch_data.accepts_byte_ranges.get() {
        if fetch_data.fetch_controller().is_none() {
            load_remote_resource(main_thread, element, 0);
        }
        return;
    }

    fetch_data.stop_fetch();
    load_remote_resource(main_thread, element, offset);
}

/// Fetches the media resource of `element` from its start, as another media server has none of what was fetched.
fn fetch_again_for_another_media_server(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let fetch_data = remote_fetch_data(&element).expect("the element fetches its media resource");
    fetch_data.stop_fetch();
    // Tasks that the stopped fetch already queued must not continue it.
    next_fetch_generation(&element);
    fetch_data.resource_was_complete.set(false);
    fetch_data.download_is_suspended.set(false);
    fetch_data.fetching_was_interrupted.set(false);

    let fetch_data = Rc::downgrade(&fetch_data);
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| {
            if !is_current_remote_fetch(&element, &fetch_data) {
                return;
            }
            // NB: The compositor needs a channel to that media server.
            register_video_sink(main_thread, element);
            let fetch_generation = next_fetch_generation(&element);
            run_remote_mode_resource_fetch_steps(main_thread, element, 0, fetch_generation);
        },
    );
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
fn play_media_stream(main_thread: &mut MayRunScript<'_>, element: NodeRef, stream: InterfaceObjectRef) {
    let media_stream_playback = (ops().create_media_stream_playback)(element.cell(), stream);
    let core = media_core(&element);
    core.state
        .ensure()
        .media_stream_playback
        .replace(Some(Rc::clone(&media_stream_playback)));
    core.set(MEDIA_PLAYS_MEDIA_STREAM, true);
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    playback_manager.set_volume(media_core(&element).effective_media_volume());
    playback_manager.start();

    media_core(&element).set(MEDIA_STREAM_HAS_BEEN_ACTIVE, false);
    // NB: A stream that has no track yet may never get one, so it doesn't hold up the document's load event, nor
    //     count as a load in progress.
    set_network_state(main_thread, element, NETWORK_IDLE);
    set_delaying_the_load_event(main_thread, element, false);
    if media_stream_playback.stream_is_active() {
        on_media_stream_active_change(main_thread, element, true);
    }
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub(crate) fn on_media_stream_active_change(main_thread: &mut MayRunScript<'_>, element: NodeRef, active: bool) {
    if media_stream_playback(&element).is_none() {
        return;
    }

    if active && !media_core(&element).has(MEDIA_STREAM_HAS_BEEN_ACTIVE) {
        media_core(&element).set(MEDIA_STREAM_HAS_BEEN_ACTIVE, true);
        update_media_stream_ready_state(main_thread, element);
        return;
    }

    // NB: A stream that has stopped being active ends playback once the media it gave has played out, at which point
    //     the playback manager has ended. See has_ended_playback().
    if active
        && playback_manager_state(main_thread, element) == PlaybackState::Ended
        && has_content_attribute(main_thread, element, ak::fly_string_raw!("autoplay"))
    {
        // Once playback has ended, it won't resume if new MediaStreamTracks are added to the MediaStream unless
        // autoplay is true or the element is restarted, e.g., by the web application calling play().
        // NB: Resuming by itself is autoplaying, which the user agent has to allow as it would at first.
        if is_allowed_to_play(element) {
            play_element(main_thread, element);
        }
    }
    step(main_thread, element, MediaStep::UponHasEndedPlaybackPossiblyChanged);
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
pub(crate) fn update_media_stream_ready_state(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let Some(media_stream_playback) = media_stream_playback(&element) else {
        return;
    };
    let core = media_core(&element);
    if !core.has(MEDIA_STREAM_HAS_BEEN_ACTIVE) || core.ready_state.get() >= HAVE_METADATA {
        return;
    }

    // -> Once enough of the media data has been fetched to determine the duration of the media resource, its
    //    dimensions, and other metadata
    // NB: Like other browsers, the element has the metadata of a stream once the stream has a track to play, and once
    //     its tracks have been added, video tracks with their dimensions.
    if media_stream_playback.is_adding_tracks() {
        return;
    }

    // NB: A MediaStream is live and unbounded, so its duration is infinite and its data is always as complete as it
    //     will get.
    set_duration(main_thread, element, f64::INFINITY, None);
    set_ready_state(main_thread, element, HAVE_METADATA);
    set_ready_state(main_thread, element, HAVE_ENOUGH_DATA);
}

/// Gives `element` a new playback manager for media that a fetch or a MediaSource provides.
fn create_playback_manager(main_thread: &mut MainThread<'_>, element: NodeRef) {
    step(main_thread, element, MediaStep::CreatePlaybackManager);
    media_controls::update_debug_info_reports(main_thread, element);
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    let core = media_core(&element);
    #[allow(clippy::cast_possible_truncation)]
    playback_manager.set_playback_rate(core.playback_rate.get() as f32);
    playback_manager.set_volume(core.effective_media_volume());

    core.set(MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK, false);
    core.set(MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK, false);
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn set_up_playback_manager_for_remote(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    create_playback_manager(main_thread, element);

    // NB: The spec is unclear on whether the following media resource track conditions should trigger multiple
    //     times on one media resource, but it is implied to be possible by the start of the "Media elements"
    //     section, where it says that a "media resource can have multiple audio and video tracks."
    //     https://html.spec.whatwg.org/multipage/media.html#media-elements
    //     Therefore, we enumerate all the available tracks into our VideoTrackList and AudioTrackList.

    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    let stream = Rc::clone(
        &remote_fetch_data(&element)
            .expect("the element fetches its media resource")
            .stream,
    );
    let playback_manager_generation = media_core(&element).playback_manager.generation_of_current();
    let weak = WeakNode::new(element);
    let weak_for_rejection = WeakNode::new(element);
    playback_manager
        .add_media_source(&stream)
        .when_resolved(move |added_tracks| {
            // SAFETY: The event loop runs the callback.
            unsafe {
                weak.with_live_for_script(|main_thread, element| {
                    let playback_manager_is_gone =
                        || media_core(&element).playback_manager.generation_of_current() != playback_manager_generation;
                    listen_for_playback_manager_errors(main_thread, element);

                    // -> If the media resource is found to have an audio track
                    for track in &added_tracks.audio_tracks {
                        (ops().audio_track_added)(element.cell(), track);
                        if playback_manager_is_gone() {
                            return;
                        }
                    }

                    // -> If the media resource is found to have a video track
                    for track in &added_tracks.video_tracks {
                        (ops().video_track_added)(element.cell(), track);
                        if playback_manager_is_gone() {
                            return;
                        }
                    }

                    // -> Once enough of the media data has been fetched to determine the duration of the media resource,
                    //    its dimensions, and other metadata
                    metadata_parsed(main_thread, element, true);

                    // NB: The initial source state may already contain a complete scan, with no later change.
                    queue_a_media_element_task(
                        main_thread,
                        element,
                        TaskRetention::DroppedWithDocument,
                        maybe_complete_remote_fetch,
                    );
                });
            }
        })
        .when_rejected(move |error| {
            // SAFETY: The event loop runs the callback.
            unsafe {
                weak_for_rejection.with_live_for_script(|main_thread, element| {
                    handle_playback_manager_error(main_thread, element, Utf16String::from_utf8(error.description()));
                });
            }
        });

    listen_to_playback_manager(main_thread, element, PlaybackManagerSource::Remote);
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn set_up_playback_manager_for_local(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    create_playback_manager(main_thread, element);

    // NB: The Media Source Extensions spec creates the tracks in its initialization segment received algorithm, and
    //     SourceBuffer runs the steps once enough of the media data has been fetched to determine its metadata.

    listen_for_playback_manager_errors(main_thread, element);
    listen_to_playback_manager(main_thread, element, PlaybackManagerSource::MediaSource);
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
pub(crate) fn handle_playback_manager_error(main_thread: &mut MainThread<'_>, element: NodeRef, message: Utf16String) {
    let playback_manager_generation = media_core(&element).playback_manager.generation_of_current();

    // NB: Queue a task for this so that we don't destroy the playback manager within one of its callbacks when we
    //     forget the media element's media-resource-specific tracks.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |main_thread, element| {
            if !plays_through_playback_manager(&element, playback_manager_generation) {
                return;
            }

            // NB: Failures to add a media source and failures during playback are both handled here, so the ready state
            //     decides which of the failure steps below apply: until metadata arrives the resource was never
            //     established as usable.

            // -> If the media data is corrupted
            if media_core(&element).ready_state.get() != HAVE_NOTHING {
                set_decoder_error(main_thread, element, &message);
                return;
            }

            // -> If the media data can be fetched but is found by inspection to be in an unsupported format, or can
            //    otherwise not be rendered at all
            media_data_cannot_be_used(main_thread, element, message);
        },
    );
}

/// Whether `element` still plays through the playback manager that `generation` names, and has no error.
fn plays_through_playback_manager(element: &NodeRef, generation: Option<u64>) -> bool {
    let core = media_core(element);
    core.error_code.get() == MEDIA_ERROR_NONE
        && generation.is_some()
        && core.playback_manager.generation_of_current() == generation
}

/// The steps of the media data processing steps list for where the media data cannot be fetched at all, or is found by
/// inspection to be in an unsupported format, or can otherwise not be rendered at all.
/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn media_data_cannot_be_used(main_thread: &mut MainThread<'_>, element: NodeRef, message: Utf16String) {
    // NB: The first failure takes the failure steps. Later failures find the dedicated media source failure steps
    //     already queued, and those set the error.
    let state = media_core(&element).state.ensure();
    if state.failure_steps.get().is_none() {
        return;
    }

    // 1. The user agent should cancel the fetching process.
    cancel_the_fetching_process(element);

    // 2. Abort this subalgorithm, returning to the resource selection algorithm.
    resource_fetch_failed(main_thread, element, message);
    state.failure_steps.set(None);
}

pub(crate) fn queue_media_source_failure_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    failure_steps: MediaSourceFailureSteps,
) {
    let playback_manager_generation = media_core(&element).playback_manager.generation_of_current();
    if playback_manager_generation.is_none() {
        return;
    }

    // The MediaSource runs its end of stream algorithm from within media client callbacks, so the steps run in a task
    // as the playback manager's errors do.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |main_thread, element| {
            if !plays_through_playback_manager(&element, playback_manager_generation) {
                return;
            }

            match failure_steps {
                MediaSourceFailureSteps::MediaDataCannotBeFetched => {
                    let message = Utf16String::from_ascii(b"MediaSource ended with a network error");
                    media_data_cannot_be_used(main_thread, element, message);
                }
                MediaSourceFailureSteps::ConnectionInterrupted => {
                    process_media_data(main_thread, element, MediaFetchingStatus::Interrupted);
                }
                MediaSourceFailureSteps::UnsupportedFormat => {
                    let message = Utf16String::from_ascii(b"MediaSource ended with a decode error");
                    media_data_cannot_be_used(main_thread, element, message);
                }
                MediaSourceFailureSteps::MediaDataIsCorrupted => {
                    let message = Utf16String::from_ascii(b"MediaSource ended with a decode error");
                    set_decoder_error(main_thread, element, &message);
                }
            }
        },
    );
}

pub(crate) fn queue_interrupted_fetch_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let fetch_data = remote_fetch_data(&element).expect("the element fetches its media resource");
    fetch_data.stop_fetch();
    fetch_data.fetching_was_interrupted.set(true);

    let fetch_data = Rc::downgrade(&fetch_data);
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |main_thread, element| {
            // NB: For another media server, the fetch starts again.
            let is_still_interrupted = fetch_data
                .upgrade()
                .is_some_and(|fetch_data| fetch_data.fetching_was_interrupted.get());
            if !is_still_interrupted
                || !is_current_remote_fetch(&element, &fetch_data)
                || media_core(&element).error_code.get() != MEDIA_ERROR_NONE
            {
                return;
            }
            process_media_data(main_thread, element, MediaFetchingStatus::Interrupted);
        },
    );
}

fn maybe_complete_remote_fetch(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return;
    }
    let (Some(fetch_data), Some(playback_manager)) =
        (remote_fetch_data(&element), playback_manager(main_thread, element))
    else {
        return;
    };
    let resource_is_complete = playback_manager.buffered_time_ranges().resource_is_complete;
    drop(playback_manager);
    if fetch_data.resource_was_complete.get() == resource_is_complete {
        return;
    }
    // NB: Record the transition before dispatching events, which can synchronously start another load.
    fetch_data.resource_was_complete.set(resource_is_complete);
    drop(fetch_data);
    update_download_suspension(main_thread, element);
    if resource_is_complete {
        process_media_data(main_thread, element, MediaFetchingStatus::Complete);
    }
}

/// The steps that run where the fatal errors of the media data processing steps list occur after the user agent has
/// established whether the current media resource is usable (i.e. once the media element's readyState attribute is no
/// longer HAVE_NOTHING), with `code` and `message` for the MediaError.
/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn fatal_error_after_metadata(main_thread: &mut MayRunScript<'_>, element: NodeRef, code: u8, message: &Utf16String) {
    // 1. The user agent should cancel the fetching process.
    cancel_the_fetching_process(element);

    // 2. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_NETWORK (or MEDIA_ERR_DECODE).
    set_error(main_thread, element, code, message);

    // 3. Set the element's networkState attribute to the NETWORK_IDLE value.
    set_network_state(main_thread, element, NETWORK_IDLE);

    // 4. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
    set_delaying_the_load_event(main_thread, element, false);

    // 5. Fire an event named error at the media element.
    fire_media_event(main_thread, element, ak::fly_string_raw!("error"));

    // 6. Abort the overall resource selection algorithm.
    // NB: Cancelling the fetching process stops the resource selection algorithm when the error is set.
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn process_media_data(main_thread: &mut MayRunScript<'_>, element: NodeRef, fetching_status: MediaFetchingStatus) {
    match fetching_status {
        // -> Once the entire media resource has been fetched (but potentially before any of it has been decoded)
        MediaFetchingStatus::Complete => {
            // Fire an event named progress at the media element.
            // NB: Like for every other progress event, the element is no longer stalled.
            set_is_currently_stalled(element, false);
            fire_media_event(main_thread, element, ak::fly_string_raw!("progress"));

            // AD-HOC: Don't reset network state to idle if a new load started. The remote fetch data is installed in
            //         a task after the load starts, so a check that there is one suffices.
            if remote_fetch_data(&element).is_none() {
                return;
            }

            // Set the networkState to NETWORK_IDLE and fire an event named suspend at the media element.
            set_network_state(main_thread, element, NETWORK_IDLE);
            fire_media_event(main_thread, element, ak::fly_string_raw!("suspend"));

            update_ready_state(main_thread, element);
        }
        MediaFetchingStatus::Ongoing => {
            // If the user agent ever discards any media data and then needs to resume the network activity to obtain
            // it again, then it must queue a media element task given the media element to set the networkState to
            // NETWORK_LOADING.
            queue_a_media_element_task(
                main_thread,
                element,
                TaskRetention::DroppedWithDocument,
                |main_thread, element| {
                    // NB: Once an error has been set in the meantime, the network state stays where that error left it.
                    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
                        return;
                    }
                    // NB: Data that arrives after we suspended the download only satisfies reads that were already
                    //     waiting for it, so the download stays suspended.
                    if download_is_suspended(&element) {
                        return;
                    }
                    // NB: The end of the resource may have been processed in the meantime.
                    if remote_fetch_data(&element).is_some_and(|fetch_data| fetch_data.resource_was_complete.get()) {
                        return;
                    }
                    set_network_state(main_thread, element, NETWORK_LOADING);
                },
            );

            // While the load is not suspended (see below), every 350ms (±200ms) or for every byte received, whichever
            // is least frequent, queue a media element task given the media element to:
            let now = MonotonicTime::now();
            let last = media_core(&element).last_progress_event_time_ns.get();
            if last < 0 || now - MonotonicTime::from_nanoseconds(last) > Duration::from_milliseconds(350) {
                if !download_is_suspended(&element) {
                    media_core(&element).last_progress_event_time_ns.set(now.nanoseconds());
                    // NB: The stall timeout can elapse before this runs. The task below would then hide that stall, so the
                    //     timeout starts over.
                    restart_stall_timer(element);
                    queue_a_media_element_task(
                        main_thread,
                        element,
                        TaskRetention::DroppedWithDocument,
                        |main_thread, element| {
                            // 1. Set the element's is currently stalled to false.
                            set_is_currently_stalled(element, false);

                            // 2. Fire an event named progress at the element.
                            fire_media_event(main_thread, element, ak::fly_string_raw!("progress"));
                        },
                    );
                }

                update_ready_state(main_thread, element);
            }
        }
        // -> If the connection is interrupted after some media data has been received, causing the user agent to give
        //    up trying to fetch the resource
        MediaFetchingStatus::Interrupted => {
            // Fatal network errors that occur after the user agent has established whether the current media resource
            // is usable (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must cause the
            // user agent to execute the following steps:
            if media_core(&element).ready_state.get() > HAVE_NOTHING {
                assert_eq!(media_core(&element).error_code.get(), MEDIA_ERROR_NONE);
                let message = ak::Utf16String::from_ascii(b"Connection interrupted");
                fatal_error_after_metadata(main_thread, element, MEDIA_ERR_NETWORK, &message);
            } else {
                // NB: Before the metadata is known, only the end of the stream lets the demuxer finish or fail.
                remote_fetch_data(&element)
                    .expect("the element fetches its media resource")
                    .stream
                    .close();
            }
        }
    }

    // FIXME: -> If the media data fetching process is aborted by the user
    // FIXME: -> If the media data can be fetched but has non-fatal errors or uses, in part, codecs that are
    //           unsupported, preventing the user agent from rendering the content completely correctly but not
    //           preventing playback altogether
    // FIXME: -> If the media resource is found to declare a media-resource-specific text track that the user agent
    //           supports
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-have_enough_data
fn waiting_longer_will_not_result_in_further_data_being_obtained(element: &NodeRef) -> bool {
    media_core(element).network_state.get() == NETWORK_IDLE && download_is_suspended(element)
}

/// https://w3c.github.io/media-source/#buffer-monitoring
pub(crate) fn update_ready_state(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // AD-HOC: This method is invoked by our versions of the following Media Source Extensions algorithms to fulfill
    //         the necessary changes to the ready state.
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing (steps 2-4)
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-removal (step 3.5)
    //          - https://w3c.github.io/media-source/#sourcebuffer-init-segment-received (steps 8-9)
    //         We intentionally share this logic between local and remote playback, since it's the most specified
    //         algorithm regarding ready states during playback.

    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return;
    };

    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    // The User Agent MUST always play the current data from the MediaStream and MUST NOT buffer.
    // NB: The current data is there for any position, as silence or black where the tracks have none, so a stream has
    //     enough data once it has its metadata. Its buffered ranges are empty, and say nothing of that.
    if media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM) {
        return;
    }

    // AD-HOC: The playback manager reports a seek's target as the current position before the seek has been decided,
    //         but the seek only sets the current playback position, which informs the ready state after queuing the
    //         seeking event.
    if playback_manager.state() == PlaybackState::BeginningSeek {
        return;
    }

    // -> If the HTMLMediaElement's readyState attribute is HAVE_NOTHING:
    if media_core(&element).ready_state.get() == HAVE_NOTHING {
        // 1. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered does not contain a TimeRanges for the current playback position:
    let current_time = playback_manager.current_time();
    let current_range = playback_manager
        .buffered_time_ranges()
        .time_ranges
        .range_at_or_after(current_time);
    let current_range_end = current_range.map_or(Duration::zero(), |range| range.end);
    let available_data = playback_manager.available_data();
    drop(playback_manager);
    if available_data == AvailableData::None || (available_data == AvailableData::Current && current_range.is_none()) {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_METADATA.
        set_ready_state(main_thread, element, HAVE_METADATA);
        // 2. Abort these steps.
        return;
    }

    // FIXME: It may be worth turning this into a heuristic based on the rate of change of the playback position and
    //        the buffered head.
    const HAVE_ENOUGH_DATA_DURATION_IN_NANOSECONDS: i64 = 5_000_000_000;

    let playable_duration = Duration::zero().max(current_range_end - current_time).to_nanoseconds();
    let is_buffered_to_end_of_media = current_range_end.to_seconds_f64() >= media_core(&element).duration.get();

    // AD-HOC: HAVE_ENOUGH_DATA also applies once "waiting longer will not result in further data being obtained".
    let has_enough_data_while_suspended = waiting_longer_will_not_result_in_further_data_being_obtained(&element);

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    enough data to ensure uninterrupted playback:
    if available_data == AvailableData::Future
        && (playable_duration >= HAVE_ENOUGH_DATA_DURATION_IN_NANOSECONDS
            || is_buffered_to_end_of_media
            || has_enough_data_while_suspended)
    {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_ENOUGH_DATA.
        set_ready_state(main_thread, element, HAVE_ENOUGH_DATA);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    some time beyond the current playback position:
    if available_data == AvailableData::Future && playable_duration > 0 {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_FUTURE_DATA.
        set_ready_state(main_thread, element, HAVE_FUTURE_DATA);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that ends at the current playback position and
    //    does not have a range covering the time immediately after:
    // 1. Set the HTMLMediaElement's readyState attribute to HAVE_CURRENT_DATA.
    set_ready_state(main_thread, element, HAVE_CURRENT_DATA);

    // 2. Playback is suspended at this point since the media element doesn't have enough data to advance the media
    //    timeline.
    // NB: Playback is suspended by PlaybackManager being in buffering/seeking states.

    // 3. Abort these steps.
}

/// The steps of the media data processing steps list once enough of the media data has been fetched to determine the
/// duration of the media resource, its dimensions, and other metadata, where `source_is_remote` says whether the
/// resource fetch algorithm runs in its remote mode.
/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
pub(crate) fn metadata_parsed(main_thread: &mut MayRunScript<'_>, element: NodeRef, source_is_remote: bool) {
    // AD-HOC: After selecting a track, the resource selection algorithm in its children mode needs to go on no more.
    end_source_selection(element);

    // FIXME: 1. Establish the media timeline for the purposes of the current playback position and the earliest
    //           possible position, based on the media data.
    // 2. Update the timeline offset to the date and time that corresponds to the zero time in the media timeline
    //    established in the previous step, if any. If no explicit time and date is given by the media resource, the
    //    timeline offset must be set to Not-a-Number (NaN).
    let timeline_offset = playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .start_time_realtime();
    #[allow(clippy::cast_precision_loss)]
    let timeline_offset = timeline_offset.map_or(f64::NAN, |time| time.milliseconds_since_epoch() as f64);
    media_core(&element).timeline_offset.set(timeline_offset);

    // 3. Set the current playback position and the official playback position to the earliest possible position.
    // NB: The current playback position is read live from the freshly-created playback manager, which starts at the
    //     earliest possible position.
    let earliest_possible_position = playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .earliest_possible_position()
        .to_seconds_f64();
    set_official_playback_position(main_thread, element, earliest_possible_position);
    start_played_range(element, earliest_possible_position);

    // 4. Update the duration attribute with the time of the last frame of the resource, if known, on the media
    //    timeline established above. If it is not known (e.g. a stream that is in principle infinite), update the
    //    duration attribute to the value positive Infinity.
    // NB: In local mode, the MediaSource spec itself dictates how the duration changes.
    if source_is_remote {
        let duration = media_duration_in_seconds(
            playback_manager(main_thread, element)
                .expect("the element has a playback manager")
                .duration(),
        );
        set_duration(main_thread, element, duration, None);

        // NB: Register the duration change handler here so that we don't set the duration when the playback manager
        //     updates the duration after parsing.
        follow_duration_changes_of_playback_manager(main_thread, element);
    }

    // 5. For video elements, set the videoWidth and videoHeight attributes, and queue a media element task given the
    //    media element to fire an event named resize at the media element.
    (ops().set_video_dimensions_from_selected_video_track.get(main_thread))(element.cell());

    // 6. Set the readyState attribute to HAVE_METADATA.
    set_ready_state(main_thread, element, HAVE_METADATA);

    // 7. Let jumped be false.
    // 8. If the media element's default playback start position is greater than zero, then seek to that time, and let
    //    jumped be true.
    let default_playback_start_position = media_core(&element).default_playback_start_position.get();
    let jumped = if default_playback_start_position > 0.0 {
        seek_element_accurately(main_thread, element, default_playback_start_position);
        true
    } else {
        false
    };

    // 9. Set the media element's default playback start position to zero.
    media_core(&element).default_playback_start_position.set(0.0);

    // 10. Let the initial playback position be 0.
    // 11. If either the media resource or the URL of the current media resource indicate a particular start time, then
    //     set the initial playback position to that time and, if jumped is still false, seek to that time.
    // FIXME: Support media resources that indicate a start time themselves.
    let current_src = String::from_utf16_lossy(&media_core(&element).current_src.to_utf16_string().to_utf16());
    let initial_playback_position = current_src
        .split_once('#')
        .and_then(|(_, fragment)| media_fragment::start_time(fragment))
        .unwrap_or(0.0);
    if !jumped && initial_playback_position > 0.0 {
        seek_element_accurately(main_thread, element, initial_playback_position);
    }

    // 12. If there is no enabled audio track, then enable an audio track. This will cause a change event to be fired.
    (ops().enable_an_audio_track_if_none_is_enabled.get(main_thread))(element.cell());

    // 13. If there is no selected video track, then select a video track. This will cause a change event to be fired.
    (ops().select_a_video_track_if_none_is_selected.get(main_thread))(element.cell());

    // AD-HOC: Now that we've enabled one of each available track type, the playback manager can be started. If this
    //         causes the playback manager to exit the initial state, the ready state should change.
    playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .start();
    update_ready_state(main_thread, element);
}

fn follow_duration_changes_of_playback_manager(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    let weak = WeakNode::new(element);
    playback_manager.set_on_duration_change(Some(Rc::new(move |duration| {
        // SAFETY: The event loop runs the callback.
        unsafe {
            weak.with_live_for_script(|main_thread, element| {
                set_duration(main_thread, element, media_duration_in_seconds(duration), None);
            });
        }
    })));
}

/// https://html.spec.whatwg.org/multipage/media.html#fatal-decode-error
fn set_decoder_error(main_thread: &mut MayRunScript<'_>, element: NodeRef, message: &Utf16String) {
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return;
    }

    // -> If the media data is corrupted
    // Fatal errors in decoding the media data that occur after the user agent has established whether the current
    // media resource is usable (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must
    // cause the user agent to execute the following steps:

    // NB: The playback manager's error handler only takes this branch once the ready state says we have the metadata.
    assert_ne!(media_core(&element).ready_state.get(), HAVE_NOTHING);

    fatal_error_after_metadata(main_thread, element, MEDIA_ERR_DECODE, message);
}

/// https://html.spec.whatwg.org/multipage/media.html#dedicated-media-source-failure-steps
pub(crate) fn dedicated_media_source_failure_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    message: &Utf16String,
) {
    let promises = take_pending_play_promises(element);

    // 1. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_SRC_NOT_SUPPORTED.
    set_error(main_thread, element, MEDIA_ERR_SRC_NOT_SUPPORTED, message);

    // NB: Detach the attached MediaSource before the next step forgets the tracks, which drops the playback manager
    //     the MediaSource talks to. Otherwise the MediaSource stays attached and "open" with nothing behind it, and the
    //     next duration change or addSourceBuffer() call reaches a playback manager the element no longer has.
    //     The MSE spec writes its detach algorithm for the transition to NETWORK_EMPTY, and these steps end at the
    //     NETWORK_NO_SOURCE state. But the note under that algorithm says it MAY also run on resource fetch algorithm
    //     failures, which is what brings us here, excepting only the fetch algorithm's "Final step". WebKit/Blink
    //     detach in these steps too: Blink NoneSupported()/CloseMediaSource(), WebKit
    //     noneSupported()/detachMediaSource(). The HTML spec still has no such call; the two issues below track that.
    //     https://w3c.github.io/media-source/#mediasource-detach
    //     https://github.com/w3c/media-source/issues/18
    //     https://github.com/whatwg/html/issues/1098
    detach_attached_media_source(main_thread, element);

    // 2. Forget the media element's media-resource-specific tracks.
    forget_media_resource_specific_tracks(main_thread, element);

    // 3. Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(main_thread, element, NETWORK_NO_SOURCE);

    // 4. Set the element's show poster flag to true.
    set_show_poster(main_thread, element, true);

    // 5. Fire an event named error at the media element.
    fire_media_event(main_thread, element, ak::fly_string_raw!("error"));

    // NB: If the error has been reset, that means we've entered the media element load algorithm within the error
    //     event handler. If that's the case, as part of the resource selection algorithm, these steps must abort.
    if media_core(&element).error_code.get() == MEDIA_ERROR_NONE {
        // AD-HOC: The load algorithm aborted these steps after the promises were taken, so it couldn't reject them.
        //         Reject them as it rejects pending play promises.
        reject_pending_play_promises(
            main_thread,
            element,
            &promises,
            "AbortError",
            "Media playback was aborted",
        );
        return;
    }

    // 6. Reject pending play promises with promises and a "NotSupportedError" DOMException.
    reject_pending_play_promises(
        main_thread,
        element,
        &promises,
        "NotSupportedError",
        "Media is not supported",
    );

    // 7. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
    set_delaying_the_load_event(main_thread, element, false);
}

/// Updates whether `element` keeps itself alive.
pub(crate) fn update_pending_activity(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let should_be_kept_alive = should_be_kept_alive(main_thread, element);
    (ops().set_has_pending_activity)(element.cell(), should_be_kept_alive);
}

/// Whether `element` keeps itself alive.
/// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
fn should_be_kept_alive(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // Media elements must not stop playing just because all references to them have been removed; only once a media
    // element is in a state where no further audio could ever be played by that element may the element be garbage
    // collected.
    // NB: Playback stops while the node document is not fully active, and resumes only if something reaches the
    //     element. Document observers learn that the document stopped being fully active while it unloads, when it is
    //     still its navigable's active document, and pause the element then. Nothing reconsiders the element after the
    //     unload, so it must stop keeping itself alive as soon as the observers are told.
    if !is_fully_active(element.document()) || !element.document_core().observers_consider_document_fully_active().get()
    {
        return false;
    }

    // NB: The load may still fire events, and reach the readyState at which the element starts playing.
    if is_delaying_the_load_event(element) {
        return true;
    }

    // NB: The fetch may still fire events, e.g. a suspend event whose listener begins playback. An attached
    //     MediaSource keeps the networkState at NETWORK_LOADING for as long as it is open, so it does not count.
    if media_core(&element).network_state.get() == NETWORK_LOADING
        && media_core(&element).attached_media_source.get().is_none()
    {
        return true;
    }

    // NB: After an error, only a new load can fire further events or play, and that needs a reference to the element.
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return false;
    }

    // NB: Data that has not yet made its way through the pipeline may still raise the readyState.
    if playback_manager(main_thread, element)
        .is_some_and(|playback_manager| !playback_manager.playback_state_is_settled())
    {
        return true;
    }

    // NB: A track that is still being added may still fire events, and raise the readyState.
    if media_stream_playback(&element).is_some_and(|playback| playback.is_adding_tracks()) {
        return true;
    }

    let core = media_core(&element);
    if core.has(MEDIA_SEEKING) {
        return true;
    }

    if !core.paused() && !core.has(MEDIA_ENDED) {
        return true;
    }

    // NB: Autoplay starts playback once the readyState reaches HAVE_ENOUGH_DATA.
    is_eligible_for_autoplay(main_thread, element)
        && media_core(&element).ready_state.get() != HAVE_ENOUGH_DATA
        && media_core(&element).network_state.get() != NETWORK_EMPTY
}

pub(super) fn remote_buffered_ranges_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    maybe_complete_remote_fetch(main_thread, element);
    update_ready_state(main_thread, element);
}

pub(super) fn media_source_buffered_ranges_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NB: Detaching a MediaSource empties its buffered ranges, which is heard of here once the element has let go of it.
    if media_core(&element).attached_media_source.get().is_none() {
        return;
    }
    process_media_data(main_thread, element, MediaFetchingStatus::Ongoing);
    update_ready_state(main_thread, element);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_is_fetching(element: EntryNode<'_>) -> bool {
    let (_main_thread, element) = element.enter();
    remote_fetch_data(&element).is_some_and(|fetch_data| fetch_data.fetch_controller().is_some())
}

/// Hands `receive_url` the URL that the media resource of `element` is fetched from, a RustUrl, if there is one.
///
/// # Safety
///
/// `receive_url` must be callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_fetched_url(
    element: EntryNode<'_>,
    context: *mut c_void,
    receive_url: unsafe extern "C" fn(context: *mut c_void, url: *const c_void),
) {
    let (_main_thread, element) = element.enter();
    if let Some(fetch_data) = remote_fetch_data(&element) {
        let url = RustUrl::from_url(&fetch_data.url_record);
        // SAFETY: Guaranteed by the caller, and the URL is lent for the call.
        unsafe { receive_url(context, (&raw const url).cast()) };
    }
}

pub(crate) fn stop_suspending_the_download_after_a_track_change(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NB: The initial track selection happens before the first frame is available, and doesn't count as a change.
    if media_core(&element).ready_state.get() < HAVE_CURRENT_DATA {
        return;
    }
    stop_suspending_the_download_after_first_frame(main_thread, element);
}

pub(super) fn document_became_inactive(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-82
    // If the media element's node document stops being a fully active document, then the playback will stop until
    // the document is active again.
    pause_element(main_thread, element);

    // AD-HOC: Let the fetch stop while the document is inactive.
    // FIXME: Add a heuristic to also go idle when enough data is buffered ahead.
    if let Some(fetch_data) = remote_fetch_data(&element) {
        fetch_data.stream.set_may_idle(true);
    }

    unregister_video_sink(element);
    update_pending_activity(main_thread, element);
}

/// Goes on with the load of `element` now that its node document is fully active.
pub(super) fn document_became_active(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // AD-HOC: Now that the document is active again, let the stream notify us when to start fetching again, unless
    //         the download is suspended.
    if let Some(fetch_data) = remote_fetch_data(&element) {
        fetch_data.stream.set_may_idle(fetch_data.download_is_suspended.get());
    }

    process_next_candidate(main_thread, element);

    // NB: Make up for fetch and readiness updates that the event loop dropped while the window's document was
    //     destroyed. Both derive their state afresh, so they do nothing when none was dropped.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        remote_buffered_ranges_changed,
    );

    register_video_sink(main_thread, element);
    update_pending_activity(main_thread, element);
}

pub(super) fn preload_or_autoplay_attribute_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    if media_core(&element).has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT)
        && !should_wait_for_an_implementation_defined_event_before_fetching_the_resource(main_thread, element)
    {
        // NB: This is an implementation-defined event. See the NB in
        //     wait_for_an_implementation_defined_event_before_fetching_the_resource().
        continue_fetching_the_resource_after_an_implementation_defined_event(main_thread, element);
    }
    update_download_suspension(main_thread, element);
    update_pending_activity(main_thread, element);
}
