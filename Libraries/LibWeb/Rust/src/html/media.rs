/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of media elements, and the algorithms of the HTML spec that run over it,
//! https://html.spec.whatwg.org/multipage/media.html#media-elements

use crate::dom::entry_node::EntryNode;
use crate::html::media_controls::{self, MediaControls};
use ak::{Generation, GenerationCounter};
use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;

use ak::Utf16StringUnits;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libgc_api::Trace;
use libgc_api::Visitor;
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekDecision;
use libmediaclient_rust::client::Client;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::dispatch::fire_an_event;
use crate::dom::document::is_fully_active;
use crate::dom::document::serialized_url;
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::MediaStep;
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::promise::{self, PromiseMember, PromiseRef, PromiseRoots};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::fields_without_cells;
use crate::dom::trace::{InterfaceObjectMember, InterfaceObjectRef};
use crate::dom::weak_node::{NodeTimer, Repeats, WeakNode};
use crate::html::document_followers;
use crate::html::event_loop::task::TaskRetention;
use crate::html::event_loop::task::TaskSource;
use crate::html::event_loop::task::UniqueTaskSource;
use crate::html::event_loop::task::queue_a_media_element_task;
use crate::html::event_loop::task::queue_a_task_without_a_document;
use crate::html::html_video_element;
use crate::html::link::code_points;
use crate::html::media_data::RemoteFetchData;
use crate::html::media_data::TimeMarchesOnReason;
use crate::html::media_data::cancel_the_fetching_process;
use crate::html::media_data::dedicated_media_source_failure_steps;
use crate::html::media_data::handle_playback_manager_error;
use crate::html::media_data::load_local_resource;
use crate::html::media_data::load_url_resource;
use crate::html::media_data::media_source_buffered_ranges_changed;
use crate::html::media_data::ops;
use crate::html::media_data::preload_or_autoplay_attribute_changed;
use crate::html::media_data::remote_buffered_ranges_changed;
use crate::html::media_data::stop_suspending_the_download_after_first_frame;
use crate::html::media_data::update_download_suspension;
use crate::html::media_data::update_ready_state;
use crate::html::media_data::{FailureSteps, update_pending_activity};
use crate::html::media_presentation;
use crate::html::media_presentation::{
    VideoSinkState, release_active_video_sink, release_screen_wake_lock, reset_video_frame_counts,
    update_audio_play_state, update_screen_wake_lock,
};
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;
use crate::stage::TreeChange;

crate::stage::main_thread_ffi_entries!(without_host);

// NB: C++ sees these as GC::Members of the object they hold, see build.rs.
type InterfaceCellMember = InterfaceObjectMember;
type MediaSourceMember = InterfaceObjectMember;

fields_without_cells!(PlaybackManagerField, MediaProviderKind, UniqueTaskSource);

/// The state of a media element, which its payload starts with.
#[derive(Trace)]
#[repr(C)]
pub struct MediaCore {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
    pub current_src: StringField,
    /// https://html.spec.whatwg.org/multipage/media.html#official-playback-position
    pub official_playback_position: Cell<f64>,
    /// The generation of the tasks of the event loop that the official playback position was last set in.
    pub official_playback_position_task_generation: Cell<u64>,
    // NaN until the first observation of each media resource.
    pub last_known_current_playback_position: Cell<f64>,
    // Monotonic nanoseconds, or -1 before the first timeupdate.
    pub last_time_update_event_time_ns: Cell<i64>,
    // Monotonic nanoseconds, or -1 before the first progress event.
    pub last_progress_event_time_ns: Cell<i64>,
    /// https://html.spec.whatwg.org/multipage/media.html#default-playback-start-position
    pub default_playback_start_position: Cell<f64>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
    pub duration: Cell<f64>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
    pub default_playback_rate: Cell<f64>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
    pub playback_rate: Cell<f64>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
    pub volume: Cell<f64>,
    // https://html.spec.whatwg.org/multipage/media.html#timeline-offset, in milliseconds since the epoch, or NaN.
    pub timeline_offset: Cell<f64>,
    // The playback manager that decodes and plays the media data of the element.
    pub playback_manager: PlaybackManagerField,
    // Tells each playback manager that the element had from the ones before it.
    pub playback_manager_generation: Cell<u64>,
    /// The MEDIA_* flags of the element.
    pub flags: Cell<u32>,
    /// Moves on as the resource selection algorithm of the element reaches its waiting step, or starts over, which tells
    /// one wait from the next.
    #[gc(untraced)]
    pub source_selection_wait: GenerationCounter,
    /// The candidate of the resource selection algorithm of the element in its children mode, a source element child
    /// of the element, or null.
    /// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
    pub source_candidate: NodeMember,
    /// The node before the pointer of the resource selection algorithm of the element in its children mode, or null
    /// where the pointer is at the start of the children of the element.
    pub node_before_pointer: NodeMember,
    /// Which run of the resource selection algorithm of the element in its children mode is the one that goes on,
    /// where MEDIA_HAS_SOURCE_SELECTION says that one does.
    #[gc(untraced)]
    pub source_selection: GenerationCounter,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
    pub network_state: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
    pub ready_state: Cell<u8>,
    /// The code of the MediaError that the error attribute of the element returns, or MEDIA_ERROR_NONE where it
    /// returns null.
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
    pub error_code: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
    pub(crate) error: InterfaceCellMember,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
    pub(crate) audio_tracks: InterfaceCellMember,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
    pub(crate) video_tracks: InterfaceCellMember,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
    pub(crate) text_tracks: InterfaceCellMember,
    /// https://html.spec.whatwg.org/multipage/media.html#assigned-media-provider-object
    pub(crate) assigned_media_provider_object: InterfaceCellMember,
    /// https://w3c.github.io/media-source/#mediasource-attach
    // NB: Unlike the assigned media provider object, this is also set when a MediaSource is attached through a blob
    //     URL — so that the media element load algorithm can detach it.
    pub(crate) attached_media_source: MediaSourceMember,
    pub(crate) assigned_media_provider_object_kind: Cell<MediaProviderKind>,
    pub(crate) state: MediaElementStateField,
    /// https://html.spec.whatwg.org/multipage/media.html#media-element-event-task-source
    pub(crate) event_task_source: UniqueTaskSource,
}

impl RustPayload for MediaCore {
    const NAME: &'static str = "HTMLAudioElement";

    fn new() -> Self {
        Self {
            current_src: StringField::from_owned(ak::Utf16String::default()),
            official_playback_position: Cell::new(0.0),
            official_playback_position_task_generation: Cell::new(0),
            last_known_current_playback_position: Cell::new(f64::NAN),
            last_time_update_event_time_ns: Cell::new(-1),
            last_progress_event_time_ns: Cell::new(-1),
            default_playback_start_position: Cell::new(0.0),
            duration: Cell::new(f64::NAN),
            default_playback_rate: Cell::new(1.0),
            playback_rate: Cell::new(1.0),
            volume: Cell::new(1.0),
            timeline_offset: Cell::new(f64::NAN),
            playback_manager: PlaybackManagerField(Cell::new(None)),
            playback_manager_generation: Cell::new(0),
            flags: Cell::new(MEDIA_INITIAL_FLAGS),
            source_selection_wait: GenerationCounter::new(),
            source_candidate: NodeMember::null(),
            node_before_pointer: NodeMember::null(),
            source_selection: GenerationCounter::new(),
            network_state: Cell::new(NETWORK_EMPTY),
            ready_state: Cell::new(HAVE_NOTHING),
            error_code: Cell::new(MEDIA_ERROR_NONE),
            error: InterfaceObjectMember::null(),
            audio_tracks: InterfaceObjectMember::null(),
            video_tracks: InterfaceObjectMember::null(),
            text_tracks: InterfaceObjectMember::null(),
            assigned_media_provider_object: InterfaceObjectMember::null(),
            attached_media_source: InterfaceObjectMember::null(),
            assigned_media_provider_object_kind: Cell::new(MediaProviderKind::None),
            state: MediaElementStateField(Cell::new(core::ptr::null_mut())),
            event_task_source: UniqueTaskSource::new(),
        }
    }

    fn release(&self) {
        // SAFETY: Nothing reads the string of an element that is being destroyed.
        drop(unsafe { self.current_src.take() });
    }
}

pub(crate) static AUDIO_PAYLOAD: PayloadClass = payload_class::<MediaCore>();

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_audio_playback_group_of_page(document: RawNodeRef) -> u64;
}

/// The state of a media element that only Rust reads.
#[derive(Default)]
pub(crate) struct MediaElementState {
    /// https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    delaying_the_load_event: RefCell<Option<DocumentLoadEventDelayer>>,
    /// https://html.spec.whatwg.org/multipage/media.html#list-of-pending-play-promises
    pending_play_promises: RefCell<Vec<PromiseMember>>,
    // NB: Play promises that a kept task took, until it runs. The element holds them rather than the task, so that a
    //     promise reaction that refers to the element can't keep it alive through a task that never runs.
    play_promises_held_for_kept_tasks: RefCell<HashMap<u64, Vec<PromiseMember>>>,
    next_held_play_promises_id: Cell<u64>,
    pub(super) remote_fetch_data: RefCell<Option<Rc<RemoteFetchData>>>,
    pub(super) current_fetch_generation: GenerationCounter,
    /// The steps that a failure of the resource fetch algorithm returns to, until one has.
    pub(super) failure_steps: Cell<Option<FailureSteps>>,
    pub(crate) selected_video_track: InterfaceObjectMember,
    pub(super) media_stream_playback: RefCell<Option<Rc<dyn MediaStreamPlayback>>>,
    pub(super) controls: RefCell<Option<Rc<MediaControls>>>,
    /// Whether the element has the event listeners of its controls, which it keeps.
    pub(super) controls_listen_to_host: Cell<bool>,
    /// Whether the document has the event listener of the controls of the element for changes of the selection.
    pub(super) controls_listen_to_selection: Cell<bool>,
    /// The document in whose next animation frame the controls of the element update their timeline, if any.
    pub(super) timeline_update_document: RefCell<Option<WeakNode>>,
    /// The serial number of the latest request for that. The earlier ones do nothing.
    pub(super) timeline_update_serial: Cell<u64>,
    pub(super) video_sink: VideoSinkState,
    playback_position_update_timer: OnceCell<NodeTimer>,
    /// The ranges of the media timeline that were played, in order and apart from each other, without what was played
    /// since playback last jumped.
    played_ranges: RefCell<Vec<(f64, f64)>>,
    /// The position that playback last jumped to, unless it is still jumping.
    played_range_start: Cell<Option<f64>>,
    /// Runs out once the fetch of the media resource received no data for the media element stall timeout.
    /// https://html.spec.whatwg.org/multipage/media.html#stall-timeout
    pub(super) stall_timer: OnceCell<NodeTimer>,
}

/// The playback of the MediaStream that a media element plays, which the Rust bindings implement.
/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub trait MediaStreamPlayback {
    /// Whether the stream is active, or audible for an audio element.
    fn stream_is_active(&self) -> bool;

    /// Whether the playback manager has yet to add a track of the stream.
    fn is_adding_tracks(&self) -> bool;

    fn stop(&self);
}

/// A MediaElementState, allocated when first needed.
#[repr(transparent)]
pub(crate) struct MediaElementStateField(Cell<*mut MediaElementState>);

impl MediaElementStateField {
    pub(crate) fn get(&self) -> Option<&MediaElementState> {
        // SAFETY: Only this module allocates and frees the state, which lives as long as the element.
        unsafe { self.0.get().as_ref() }
    }

    pub(crate) fn ensure(&self) -> &MediaElementState {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::default()));
        }
        self.get().expect("the state was allocated")
    }
}

impl Drop for MediaElementStateField {
    fn drop(&mut self) {
        let state = self.0.get();
        if !state.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(state) });
        }
    }
}

// SAFETY: Visits the promises and the parts of the controls in place, in memory that the element owns, which nothing
//         changes while a collection runs. The delayer holds its document weakly.
unsafe impl Trace for MediaElementStateField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(state) = self.get() {
            // SAFETY: See above.
            unsafe {
                (*state.pending_play_promises.as_ptr()).trace(visitor);
                (*state.play_promises_held_for_kept_tasks.as_ptr()).trace(visitor);
                if let Some(controls) = &*state.controls.as_ptr() {
                    controls.trace(visitor);
                }
            }
            state.selected_video_track.trace(visitor);
        }
    }
}

/// The types of https://html.spec.whatwg.org/multipage/media.html#mediaprovider, and None for null.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaProviderKind {
    None,
    MediaStream,
    MediaSource,
    Blob,
}

/// Whether the loadeddata event has been fired since the media element load algorithm last ran.
pub const MEDIA_HAS_FIRED_LOADEDDATA: u32 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/media.html#media-data
pub const MEDIA_DATA_IS_CORS_CROSS_ORIGIN: u32 = 1 << 1;
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
pub const MEDIA_SEEKING: u32 = 1 << 2;
/// Whether the media controls seeked while paused, which keeps the loop attribute from seeking back to the start until
/// playback resumes.
pub const MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED: u32 = 1 << 3;
/// https://html.spec.whatwg.org/multipage/media.html#show-poster-flag
pub const MEDIA_SHOW_POSTER: u32 = 1 << 4;
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-paused
pub const MEDIA_PAUSED: u32 = 1 << 5;
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
pub const MEDIA_ENDED: u32 = 1 << 6;
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub const MEDIA_MUTED: u32 = 1 << 7;
/// Whether playback has started since the element was last paused.
pub const MEDIA_HAS_STARTED_PLAYBACK: u32 = 1 << 8;
/// Whether the element counts as playing audio for the timer exemption of its document.
pub const MEDIA_IS_PLAYING_AUDIO: u32 = 1 << 9;
/// https://html.spec.whatwg.org/multipage/media.html#pending-text-track-change-notification-flag
pub const MEDIA_PENDING_TEXT_TRACK_CHANGE_NOTIFICATION: u32 = 1 << 10;
/// https://html.spec.whatwg.org/multipage/media.html#can-autoplay-flag
pub const MEDIA_CAN_AUTOPLAY: u32 = 1 << 11;
/// Whether the event handlers of a timeupdate event are running.
pub const MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER: u32 = 1 << 12;
/// Whether the resource fetch algorithm waits for an implementation-defined event before it fetches the resource.
pub const MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT: u32 = 1 << 13;
/// Whether load() requested the current resource selection, which then fetches the resource whatever the preload
/// attribute says.
pub const MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT: u32 = 1 << 14;
/// Whether the MediaStream the element plays has been active.
/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub const MEDIA_STREAM_HAS_BEEN_ACTIVE: u32 = 1 << 15;
/// Whether the audio track that the playback manager prefers has been enabled for the current media resource.
pub const MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK: u32 = 1 << 17;
/// https://html.spec.whatwg.org/multipage/media.html#is-currently-stalled
pub const MEDIA_IS_CURRENTLY_STALLED: u32 = 1 << 16;
/// Whether the video track that the playback manager prefers has been selected for the current media resource.
pub const MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK: u32 = 1 << 18;
/// Whether the element plays a MediaStream.
pub const MEDIA_PLAYS_MEDIA_STREAM: u32 = 1 << 20;
/// Whether a run of the resource selection algorithm in its children mode goes on for the element, which
/// MediaCore::source_selection names.
pub const MEDIA_HAS_SOURCE_SELECTION: u32 = 1 << 21;
/// Whether the resource selection algorithm of the element in its children mode waits until the node after its pointer
/// is a node other than the end of the list.
pub const MEDIA_SOURCE_SELECTION_IS_WAITING: u32 = 1 << 22;
/// Whether the muted state of the element is true or false, which MEDIA_MUTED then holds, rather than "default".
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-muted-state
pub const MEDIA_MUTED_STATE_IS_SET: u32 = 1 << 23;
/// Whether the controls of the element show the statistics, which describe how the media is decoded and played, for
/// people diagnosing playback.
pub const MEDIA_SHOWS_STATISTICS: u32 = 1 << 24;
/// Whether the page of the element holds a screen wake lock for it.
pub const MEDIA_HOLDS_SCREEN_WAKE_LOCK: u32 = 1 << 25;
/// Whether a response for the media resource was CORS-cross-origin, even if it supplied no media data.
pub const MEDIA_HAS_CORS_CROSS_ORIGIN_RESPONSE: u32 = 1 << 26;

/// The flags of a media element as it is created.
pub const MEDIA_INITIAL_FLAGS: u32 = MEDIA_SHOW_POSTER | MEDIA_PAUSED | MEDIA_CAN_AUTOPLAY;

// NB: C++ alone reads some of the flags, which keep their bits here so that no two flags share one.
const _: () = {
    let flags = [
        MEDIA_HAS_FIRED_LOADEDDATA,
        MEDIA_DATA_IS_CORS_CROSS_ORIGIN,
        MEDIA_SEEKING,
        MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED,
        MEDIA_SHOW_POSTER,
        MEDIA_PAUSED,
        MEDIA_ENDED,
        MEDIA_MUTED,
        MEDIA_HAS_STARTED_PLAYBACK,
        MEDIA_IS_PLAYING_AUDIO,
        MEDIA_PENDING_TEXT_TRACK_CHANGE_NOTIFICATION,
        MEDIA_CAN_AUTOPLAY,
        MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER,
        MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT,
        MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT,
        MEDIA_STREAM_HAS_BEEN_ACTIVE,
        MEDIA_IS_CURRENTLY_STALLED,
        MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK,
        MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK,
        MEDIA_PLAYS_MEDIA_STREAM,
        MEDIA_HAS_SOURCE_SELECTION,
        MEDIA_SOURCE_SELECTION_IS_WAITING,
        MEDIA_MUTED_STATE_IS_SET,
        MEDIA_SHOWS_STATISTICS,
        MEDIA_HAS_CORS_CROSS_ORIGIN_RESPONSE,
    ];
    let mut seen = 0;
    let mut index = 0;
    while index < flags.len() {
        assert!(flags[index].count_ones() == 1 && seen & flags[index] == 0);
        seen |= flags[index];
        index += 1;
    }
    assert!(MEDIA_INITIAL_FLAGS & !seen == 0);
};

/// The error attribute of the element returns null.
pub const MEDIA_ERROR_NONE: u8 = 0;

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
pub const NETWORK_EMPTY: u8 = 0;
pub const NETWORK_IDLE: u8 = 1;
pub const NETWORK_LOADING: u8 = 2;
pub const NETWORK_NO_SOURCE: u8 = 3;

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
pub const HAVE_NOTHING: u8 = 0;
pub const HAVE_METADATA: u8 = 1;
pub const HAVE_CURRENT_DATA: u8 = 2;
pub const HAVE_FUTURE_DATA: u8 = 3;
pub const HAVE_ENOUGH_DATA: u8 = 4;

/// Where the MediaCore of a media element starts, which is first in its payload.
pub(super) const MEDIA_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET;

/// An exception that setting an attribute of a media element throws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaException {
    /// The setter ran to the end.
    None,
    /// An "IndexSizeError" DOMException.
    IndexSizeError,
    /// A "NotSupportedError" DOMException.
    NotSupportedError,
}

/// How a seek finds its new playback position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeekMode {
    Accurate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
    ApproximateForSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IgnoreLoopAttribute {
    No,
    Yes,
}

/// A reference to the playback manager of a media element.
#[repr(transparent)]
pub struct PlaybackManagerField(Cell<Option<Rc<RemotePlaybackManager>>>);

impl PlaybackManagerField {
    fn get(&self) -> Option<Rc<RemotePlaybackManager>> {
        let playback_manager = self.0.take();
        self.0.set(playback_manager.clone());
        playback_manager
    }

    fn clear(&self) {
        let Some(playback_manager) = self.0.take() else { return };
        playback_manager.set_on_playback_state_change(None);
        playback_manager.set_on_playback_state_settled_change(None);
        playback_manager.set_on_duration_change(None);
        playback_manager.set_on_buffered_ranges_change(None);
        playback_manager.set_on_seek_decided(None);
        playback_manager.set_on_seekable_ranges_change(None);
        playback_manager.set_on_error(None);
    }
}

impl Drop for PlaybackManagerField {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The core of `element`, a media element.
#[inline(always)]
pub(crate) fn media_core(element: &NodeRef) -> &MediaCore {
    assert!(element.class_id().is_a(NodeClassId::HTMLMediaElement));
    // SAFETY: The payload of every media element holds a MediaCore at MEDIA_CORE_OFFSET, which lives for as long as the
    //         element does.
    unsafe {
        NonNull::from(element.cell())
            .cast::<u8>()
            .add(MEDIA_CORE_OFFSET)
            .cast::<MediaCore>()
            .as_ref()
    }
}

impl MediaCore {
    /// Which of the playback managers that the element had is its one now, if it has one.
    pub(super) fn current_playback_manager_generation(&self) -> Option<u64> {
        self.playback_manager
            .get()
            .map(|_| self.playback_manager_generation.get())
    }

    #[inline(always)]
    pub(crate) fn has(&self, flag: u32) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    pub(crate) fn set(&self, flag: u32, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    #[inline(always)]
    pub(crate) fn paused(&self) -> bool {
        self.has(MEDIA_PAUSED)
    }

    // NB: What the element's attributes do while a MediaStream is its provider applies from when it is assigned, before
    //     the resource selection algorithm gets to it.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    #[inline(always)]
    pub(crate) fn has_media_stream_provider(&self) -> bool {
        self.assigned_media_provider_object_kind.get() == MediaProviderKind::MediaStream
    }

    /// The rate that the element plays at, which its playbackRate IDL attribute returns.
    pub(crate) fn effective_playback_rate(&self) -> f64 {
        // NB: A media element whose assigned media provider object is a MediaStream always plays at the rate 1.0.
        //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
        if self.has_media_stream_provider() {
            return 1.0;
        }
        self.playback_rate.get()
    }

    /// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
    pub(crate) fn effective_media_volume(&self) -> f64 {
        // 1. If the user has indicated that the user agent is to override the volume of the element, then return the
        //    volume desired by the user.
        // NB: The user mutes a tab in the AudioServer, which a compromised renderer can't bypass.

        // 2. If the element's audio output is muted, then return zero.
        if self.has(MEDIA_MUTED) {
            return 0.0;
        }

        // 3. Let volume be the playback volume of the audio portions of the media element, in range 0.0 (silent) to
        //    1.0 (loudest).
        let volume = self.volume.get().clamp(0.0, 1.0);

        // 4. Return volume, interpreted relative to the range 0.0 to 1.0, with 0.0 being silent, and 1.0 being the
        //    loudest setting, values in between increasing in loudness. The range need not be linear. The loudest
        //    setting may be lower than the system's loudest possible setting; for example the user could have set a
        //    maximum volume.
        volume
    }

    /// https://html.spec.whatwg.org/multipage/media.html#blocked-media-element
    #[inline(always)]
    pub(crate) fn blocked(&self) -> bool {
        // A media element is a blocked media element if its readyState attribute is in the HAVE_NOTHING state, the
        // HAVE_METADATA state, or the HAVE_CURRENT_DATA state, or if the element has paused for user interaction or
        // paused for in-band content.
        // FIXME: Implement "paused for user interaction" (namely "the user agent has reached a point in the media
        //        resource where the user has to make a selection for the resource to continue").
        // FIXME: Implement "paused for in-band content".
        self.ready_state.get() <= HAVE_CURRENT_DATA
    }

    /// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-buffering
    pub(crate) fn matches_buffering(&self) -> bool {
        // The :buffering pseudo-class must match all media elements whose paused attribute is false, networkState
        // attribute is NETWORK_LOADING, and ready state is HAVE_CURRENT_DATA or less.
        !self.paused() && self.network_state.get() == NETWORK_LOADING && self.ready_state.get() <= HAVE_CURRENT_DATA
    }

    /// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-stalled
    pub(crate) fn matches_stalled(&self) -> bool {
        // The :stalled pseudo-class must match all media elements that match the :buffering pseudo-class and whose is
        // currently stalled is true.
        self.matches_buffering() && self.has(MEDIA_IS_CURRENTLY_STALLED)
    }

    /// https://html.spec.whatwg.org/multipage/media.html#potentially-playing
    #[inline(always)]
    pub(crate) fn potentially_playing(&self) -> bool {
        // A media element is said to be potentially playing when its paused attribute is false, the element has not
        // ended playback, playback has not stopped due to errors, and the element is not a blocked media element.
        !self.paused() && !self.has(MEDIA_ENDED) && self.error_code.get() == MEDIA_ERROR_NONE && !self.blocked()
    }

    /// Whether the direction of playback is forwards.
    /// https://html.spec.whatwg.org/multipage/media.html#direction-of-playback
    #[inline(always)]
    fn direction_of_playback_is_forwards(&self) -> bool {
        self.playback_rate.get() >= 0.0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_core(element: EntryNode<'_>) -> NonNull<MediaCore> {
    let (_, element) = element.enter();
    NonNull::from(media_core(&element))
}

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let lists = (ops().create_track_lists)(element.cell());
    let core = media_core(&element);
    core.audio_tracks.set(lists.audio_tracks);
    core.video_tracks.set(lists.video_tracks);
    core.text_tracks.set(lists.text_tracks);

    document_followers::follow(main_thread, element);
    (ops().created)(element.cell());
}

pub(crate) fn finalize(element: NodeRef) {
    document_followers::unfollow(element, element.document());
    let core = media_core(&element);
    stop_listening_to_playback_manager(core);
    // SAFETY: The collector finalizes on the main thread.
    media_presentation::finalize(&mut unsafe { main_thread() }, element);
    (ops().finalized)(element.cell());
    release_playback(core);
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _: Option<BorrowedString>,
    _: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("src") {
        // https://html.spec.whatwg.org/multipage/media.html#attr-media-src
        // If a src attribute of a media element is set or changed, the user agent must invoke the media element's media
        // element load algorithm. (Removing the src attribute does not do this, even if there are source elements
        // present.)
        if changed_attribute_value(main_thread, element, name, |_| ()).is_none() {
            return;
        }
        // FIXME: Propagate the exception.
        load_element(main_thread, element);
    } else if local_name == ak::fly_string_raw!("controls") {
        media_controls::update(main_thread, element);
    } else if local_name == ak::fly_string_raw!("loop") {
        // AD-HOC: Other browsers reflect the loop attribute in the ended attribute immediately, rather than once the
        //         event loop reaches step 1.
        update_ended_attribute(main_thread, element);
    } else if local_name == ak::fly_string_raw!("preload") || local_name == ak::fly_string_raw!("autoplay") {
        preload_or_autoplay_attribute_changed(main_thread, element);
    } else if local_name == ak::fly_string_raw!("muted") {
        muted_attribute_changed(main_thread, element);
        media_controls::volume_state_changed(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:media-element-83
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    element: NodeRef,
    _: IsSubtreeRoot,
    _: NodeRef,
    _: NodeRef,
) {
    // When a media element is removed from a Document, the user agent must run the following steps:
    // AD-HOC: This also covers an element whose old parent wasn't in a document, which the spec leaves out.
    //         See https://github.com/whatwg/html/issues/4928

    // 1. Await a stable state, allowing the task that removed the media element from the Document to continue. The
    //    synchronous section consists of all the remaining steps of this algorithm. (Steps in the synchronous section
    //    are marked with ⌛.)
    // AD-HOC: By the spec, a stable state is the next microtask. But pages also put the element back from a later one,
    //         and expect it to go on playing. So, the synchronous section waits for a task instead.
    queue_a_task_without_a_document(tree, element, TaskSource::DOMManipulation, |tree, element| {
        // 2. ⌛ If the media element is in a document, return.
        if element.is_connected() {
            return;
        }

        // 3. ⌛ Run the internal pause steps for the media element.
        pause_element(tree, element);
    });
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
pub(crate) fn children_changed_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    kind: ChildrenChangeKind,
    removed_child: Option<NodeRef>,
    old_previous_sibling: Option<NodeRef>,
) {
    let core = media_core(&element);
    if !core.has(MEDIA_HAS_SOURCE_SELECTION) {
        return;
    }

    if let Some(removed_child) = removed_child {
        source_element_child_removed(element, removed_child, old_previous_sibling);
        source_element_child_left(element, removed_child);
    } else if kind == ChildrenChangeKind::AllChildrenRemoved {
        core.node_before_pointer.set(None);
        core.source_candidate.set(None);
    }
    process_next_candidate(main_thread, element);
}

pub(super) fn has_content_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: usize) -> bool {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a media element is an element");
    has_attribute(element, name)
}

#[inline(always)]
pub(crate) fn step(main_thread: &mut MainThread<'_>, element: NodeRef, step: MediaStep) {
    hooks::media_step(main_thread, element, step, 0.0);
}

/// Queues a media element task given `element` to fire an event of the type `event_type`, the raw word of an interned
/// string that is never freed, at `element`.
pub(super) fn queue_firing_an_event(main_thread: &mut MainThread<'_>, element: NodeRef, event_type: usize) {
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        move |main_thread, element| {
            fire_media_event(main_thread, element, event_type);
        },
    );
}

/// Fires an event of the type `event_type`, the raw word of an interned string that is never freed, at `element`, which
/// the controls that play its media follow before the page hears of it.
pub(super) fn fire_media_event(main_thread: &mut MayRunScript<'_>, element: NodeRef, event_type: usize) {
    media_controls::follow_media_event(main_thread, element, event_type);
    fire_an_event(main_thread, element, event_type, 0);
}

fn queue_time_update_event(main_thread: &mut MainThread<'_>, element: NodeRef) {
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        dispatch_time_update_event,
    );
}

/// Runs `change`, which can change whether `element` matches :buffering and :stalled.
fn change_loading_state(element: NodeRef, change: impl FnOnce(&MediaCore)) {
    let core = media_core(&element);
    let was_buffering = core.matches_buffering();
    let was_stalled = core.matches_stalled();
    change(core);
    if core.matches_buffering() != was_buffering {
        record_element_state_changed(element, StateFact::Buffering, !was_buffering);
    }
    if core.matches_stalled() != was_stalled {
        record_element_state_changed(element, StateFact::Stalled, !was_stalled);
    }
}

pub(super) fn set_is_currently_stalled(element: NodeRef, is_currently_stalled: bool) {
    change_loading_state(element, |core| {
        core.set(MEDIA_IS_CURRENTLY_STALLED, is_currently_stalled);
    });
}

pub(crate) fn set_network_state(main_thread: &mut MainThread<'_>, element: NodeRef, network_state: u8) {
    change_loading_state(element, |core| core.network_state.set(network_state));
    update_pending_activity(main_thread, element);
}

fn set_can_autoplay(main_thread: &mut MainThread<'_>, element: NodeRef, can_autoplay: bool) {
    media_core(&element).set(MEDIA_CAN_AUTOPLAY, can_autoplay);
    update_pending_activity(main_thread, element);
}

pub(crate) fn set_delaying_the_load_event(main_thread: &mut MainThread<'_>, element: NodeRef, delaying: bool) {
    let delayer = delaying.then(|| DocumentLoadEventDelayer::new(element.document()));
    drop(
        media_core(&element)
            .state
            .ensure()
            .delaying_the_load_event
            .replace(delayer),
    );
    update_pending_activity(main_thread, element);
}

pub(crate) fn is_delaying_the_load_event(element: NodeRef) -> bool {
    media_core(&element)
        .state
        .get()
        .is_some_and(|state| state.delaying_the_load_event.borrow().is_some())
}

pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, element: NodeRef, old_document: NodeRef) {
    // NB: The page of the old document counts the lock, and moving into a document that is not fully active pauses the
    //     element below, which releases any lock it still holds from the page of the new one.
    release_screen_wake_lock(element, old_document);

    // NB: Moving into a document that is not fully active stops any in-flight fetch, and moving back into a fully
    //     active document resumes it. Without the former, the latter would find a fetch controller that is still live
    //     and start a second fetch on top of it.
    document_followers::adopting_steps(tree, element, old_document);
    // The element's sound plays for the page of the document it is in, without restarting its playback.
    if let Some(playback_manager) = media_core(&element).playback_manager.get() {
        let audio_group = audio_playback_group_of_page(element.document());
        if audio_group != audio_playback_group_of_page(old_document) {
            playback_manager.set_audio_group(audio_group);
        }
    }
    (ops().adopted)(element.cell(), old_document.cell());
    media_presentation::adopting_steps(tree, element, old_document);

    // https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    // While the delaying-the-load-event flag is true, the element must delay the load event of its document.
    // NB: The flag delays the load event of the element's current node document, so it follows the element when it is
    //     adopted into another document.
    if is_delaying_the_load_event(element) {
        let delayer = DocumentLoadEventDelayer::new(element.document());
        drop(
            media_core(&element)
                .state
                .ensure()
                .delaying_the_load_event
                .replace(Some(delayer)),
        );
    }

    update_pending_activity(tree, element);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn current_time(main_thread: &mut MainThread<'_>, element: NodeRef) -> f64 {
    let core = media_core(&element);

    // The currentTime attribute must, on getting, return the media element's default playback start position, unless
    // that is zero, in which case it must return the element's official playback position. The returned value must
    // be expressed in seconds.
    let default_playback_start_position = core.default_playback_start_position.get();
    if default_playback_start_position != 0.0 {
        return default_playback_start_position;
    }

    // https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:official-playback-position-2
    // Any time the user agent provides a stable state, the official playback position must be set to the current
    // playback position.
    let task_generation = hooks::main_thread_task_generation(main_thread);
    if core.official_playback_position_task_generation.get() != task_generation {
        core.official_playback_position_task_generation.set(task_generation);
        core.official_playback_position
            .set(current_playback_position(main_thread, element));
    }
    core.official_playback_position.get()
}

// https://html.spec.whatwg.org/multipage/media.html#official-playback-position
pub(crate) fn set_official_playback_position(main_thread: &mut MainThread<'_>, element: NodeRef, position: f64) {
    let core = media_core(&element);
    core.official_playback_position.set(position);
    core.official_playback_position_task_generation
        .set(hooks::main_thread_task_generation(main_thread));

    // AD-HOC: Match ended to a seek or load within the same task (https://github.com/whatwg/html/issues/11773).
    update_ended_attribute(main_thread, element);
}

/// Has `playback_manager` play. It can say at once that its state changed, whose steps can run script.
#[expect(clippy::disallowed_methods, reason = "this takes the token that the method needs")]
fn play(_: &mut MayRunScript<'_>, playback_manager: &RemotePlaybackManager) {
    playback_manager.play();
}

/// Has `playback_manager` seek. It can decide the seek at once, whose steps can run script.
#[expect(clippy::disallowed_methods, reason = "this takes the token that the method needs")]
fn seek_playback_manager(
    _: &mut MayRunScript<'_>,
    playback_manager: &Rc<RemotePlaybackManager>,
    timestamp: Duration,
    mode: libmedia_rust::seek_mode::SeekMode,
) {
    playback_manager.seek(timestamp, mode);
}

// The playback manager of `element`, which may be gone once anything else is done for the element.
pub(crate) fn playback_manager(
    _main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<Rc<RemotePlaybackManager>> {
    media_core(&element).playback_manager.get()
}

/// The playback manager of `element`, a media element, which has one while a media source is attached to it.
pub fn media_element_playback_manager(cx: impl OnMainThread, element: &NodeCell) -> Option<Rc<RemotePlaybackManager>> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    playback_manager(&mut main_thread, element)
}

pub(crate) fn has_playback_manager(_main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    media_core(&element).playback_manager.get().is_some()
}

pub(crate) fn playback_manager_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> PlaybackState {
    playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .state()
}

pub(crate) fn media_duration_in_seconds(duration: Duration) -> f64 {
    if duration == Duration::max() {
        return f64::INFINITY;
    }
    duration.to_seconds_f64()
}

// https://html.spec.whatwg.org/multipage/media.html#current-playback-position
pub(crate) fn current_playback_position(main_thread: &mut MainThread<'_>, element: NodeRef) -> f64 {
    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return 0.0;
    };
    playback_manager.current_time().to_seconds_f64()
}

/// Notes that playback goes on from `position` after a jump to there.
pub(super) fn start_played_range(element: NodeRef, position: f64) {
    media_core(&element)
        .state
        .ensure()
        .played_range_start
        .set(Some(position));
}

/// Adds what was played since playback last jumped, up to the position that `end` gives, to the played ranges of
/// `element`.
fn add_current_played_range(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    end: fn(&mut MainThread<'_>, NodeRef) -> f64,
) {
    let core = media_core(&element);
    // NB: The clock can still show the old timestamp during a seek.
    if core.has(MEDIA_SEEKING) || core.has(MEDIA_PLAYS_MEDIA_STREAM) || !has_playback_manager(main_thread, element) {
        return;
    }
    let Some(start) = core.state.get().and_then(|state| state.played_range_start.get()) else {
        return;
    };
    let end = end(main_thread, element).min(core.duration.get());
    if end > start {
        add_range(&mut core.state.ensure().played_ranges.borrow_mut(), (start, end));
    }
}

/// Adds `range` to `ranges`, which stay in order and apart from each other.
fn add_range(ranges: &mut Vec<(f64, f64)>, mut range: (f64, f64)) {
    ranges.retain(|other| {
        let is_apart = other.1 < range.0 || range.1 < other.0;
        if !is_apart {
            range = (range.0.min(other.0), range.1.max(other.1));
        }
        is_apart
    });
    let index = ranges.partition_point(|other| other.0 < range.0);
    ranges.insert(index, range);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
pub(crate) fn played_ranges(main_thread: &mut MainThread<'_>, element: NodeRef) -> Vec<(f64, f64)> {
    // NB: The range ends at the currentTime that script sees, which stays the same while a task runs.
    add_current_played_range(main_thread, element, current_time);
    let state = media_core(&element).state.get();
    state.map_or_else(Vec::new, |state| state.played_ranges.borrow().clone())
}

// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource:current-playback-position-13
fn upon_current_playback_position_possibly_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let core = media_core(&element);
    // NB: The clock can still show the old timestamp during a seek.
    if !has_playback_manager(main_thread, element) || core.has(MEDIA_SEEKING) {
        return;
    }

    let current_position = current_playback_position(main_thread, element);
    let previous_position = core.last_known_current_playback_position.get();
    if previous_position == current_position {
        return;
    }
    core.last_known_current_playback_position.set(current_position);
    if previous_position.is_nan() {
        return;
    }

    // When the current playback position of a media element changes (e.g. due to playback or seeking), the user agent
    // must run the time marches on steps. To support use cases that depend on the timing accuracy of cue event firing,
    // such as synchronizing captions with shot changes in a video, user agents should fire cue events as close as
    // possible to their position on the media timeline, and ideally within 20 milliseconds. If the current playback
    // position changes while the steps are running, then the user agent must wait for the steps to complete, and then
    // must immediately rerun the steps. These steps are thus run as often as possible or needed.
    // FIXME: Detect "the current playback position changes while the steps are running".
    (ops().time_marches_on.get(main_thread))(element.cell(), TimeMarchesOnReason::NormalPlayback);
    upon_has_ended_playback_possibly_changed(main_thread, element);

    // AD-HOC: Run the SourceBuffer monitoring algorithm to update readyState based on buffered data relative to the
    //         current playback position. This satisfies the periodic buffer monitoring in MSE:
    //         https://w3c.github.io/media-source/#buffer-monitoring
    //         This is queued as a task to ensure that any tasks queued to fire events based on prior ready state
    //         changes occur before it is changed again.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        update_ready_state,
    );
}

fn start_or_stop_playback_position_update_timer(main_thread: &mut MainThread<'_>, element: NodeRef) {
    const PLAYBACK_POSITION_UPDATE_INTERVAL_MS: i64 = 20;
    let core = media_core(&element);
    if !playback_manager(main_thread, element).is_some_and(|manager| manager.is_playing()) {
        if let Some(timer) = core
            .state
            .get()
            .and_then(|state| state.playback_position_update_timer.get())
        {
            timer.timer.stop();
        }
        return;
    }
    let timer = core.state.ensure().playback_position_update_timer.get_or_init(|| {
        NodeTimer::new(
            element,
            PLAYBACK_POSITION_UPDATE_INTERVAL_MS,
            Repeats::Yes,
            upon_current_playback_position_possibly_changed,
        )
    });
    if !timer.timer.is_active() {
        timer.timer.start();
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
pub(crate) fn queue_time_update_event_if_due(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 6. ...if the user agent has not fired a timeupdate event at the element in the past 15 to 250ms and is not still
    //    running event handlers for such an event, then the user agent must queue a media element task given the media
    //    element to fire an event named timeupdate at the element.
    let core = media_core(&element);
    if core.has(MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER) {
        return;
    }

    let now = MonotonicTime::now();
    let last = core.last_time_update_event_time_ns.get();
    if last >= 0 && now - MonotonicTime::from_nanoseconds(last) <= Duration::from_milliseconds(250) {
        return;
    }

    // NB: Throttle pending tasks too, in case the event loop is busy.
    core.last_time_update_event_time_ns.set(now.nanoseconds());
    queue_time_update_event(main_thread, element);
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
pub(crate) fn buffered_ranges(main_thread: &mut MainThread<'_>, element: NodeRef) -> Vec<(f64, f64)> {
    // The buffered attribute must return a new static normalized TimeRanges object that represents the ranges of the
    // media resource, if any, that the user agent has buffered, at the time the attribute is evaluated.
    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    // buffered.length MUST return 0.
    if media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM) {
        return Vec::new();
    }
    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return Vec::new();
    };
    playback_manager
        .buffered_time_ranges()
        .time_ranges
        .iter()
        .map(|range| (range.start.to_seconds_f64(), range.end.to_seconds_f64()))
        .collect()
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
pub(crate) fn seekable_range(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<(f64, f64)> {
    // The seekable attribute must return a new static normalized TimeRanges object that represents the ranges of the
    // media resource, if any, that the user agent is able to seek to, at the time the attribute is evaluated.
    // NB: A MediaStream only has the present to play.
    if media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM) {
        return None;
    }

    // https://w3c.github.io/media-source/#htmlmediaelement-extensions-seekable
    // If recent duration equals NaN:
    //     Return an empty TimeRanges object.
    let duration = media_core(&element).duration.get();
    if duration.is_nan() {
        return None;
    }

    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return Some((0.0, duration));
    };
    let range = playback_manager.seekable_time_ranges()?;
    Some((range.start.to_seconds_f64(), range.end.to_seconds_f64()))
}

// https://html.spec.whatwg.org/multipage/media.html#earliest-possible-position
fn earliest_possible_position(main_thread: &mut MainThread<'_>, element: NodeRef) -> f64 {
    // The earliest possible position is not explicitly exposed in the API; it corresponds to the start time of the
    // first range in the seekable attribute's TimeRanges object, if any, or the current playback position otherwise.
    if let Some((start, _)) = seekable_range(main_thread, element) {
        return start;
    }
    current_playback_position(main_thread, element)
}

pub(crate) fn update_representation(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.class_id() == NodeClassId::HTMLVideoElement {
        html_video_element::update_representation(main_thread, element);
    }
}

fn request_rendering_update_for_video_frame_callbacks(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.class_id() == NodeClassId::HTMLVideoElement {
        html_video_element::request_rendering_update_for_video_frame_callbacks(main_thread, element);
    }
}

pub(crate) fn set_show_poster(main_thread: &mut MainThread<'_>, element: NodeRef, show_poster: bool) {
    let core = media_core(&element);
    if core.has(MEDIA_SHOW_POSTER) == show_poster {
        return;
    }

    core.set(MEDIA_SHOW_POSTER, show_poster);

    update_representation(main_thread, element);
}

pub(crate) fn set_paused(main_thread: &mut MainThread<'_>, element: NodeRef, paused: bool) {
    let core = media_core(&element);
    if core.paused() == paused {
        return;
    }

    change_loading_state(element, |core| core.set(MEDIA_PAUSED, paused));
    (ops().media_session_changed)(element.cell());
    request_rendering_update_for_video_frame_callbacks(main_thread, element);

    if paused {
        media_core(&element).set(MEDIA_HAS_STARTED_PLAYBACK, false);

        if let Some(playback_manager) = playback_manager(main_thread, element) {
            playback_manager.pause();
        }

        update_audio_play_state(main_thread, element);
    }

    update_screen_wake_lock(main_thread, element);

    update_representation(main_thread, element);
    record_element_state_changed(element, StateFact::Paused, paused);
    record_element_state_changed(element, StateFact::Playing, !paused);
    update_pending_activity(main_thread, element);
}

fn set_ended(main_thread: &mut MainThread<'_>, element: NodeRef, ended: bool) {
    let core = media_core(&element);
    if core.has(MEDIA_ENDED) == ended {
        return;
    }

    core.set(MEDIA_ENDED, ended);
    (ops().media_session_changed)(element.cell());

    update_screen_wake_lock(main_thread, element);
    update_pending_activity(main_thread, element);
}

pub(crate) fn set_seeking(main_thread: &mut MayRunScript<'_>, element: NodeRef, seeking: bool) {
    let core = media_core(&element);
    if core.has(MEDIA_SEEKING) == seeking {
        return;
    }
    core.set(MEDIA_SEEKING, seeking);
    record_element_state_changed(element, StateFact::Seeking, seeking);
    update_download_suspension(main_thread, element);
    update_pending_activity(main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
pub(crate) fn is_allowed_to_play(element: NodeRef) -> bool {
    // A media element is said to be allowed to play if the user agent and the system allow media playback in the
    // current context.
    let is_audible = media_core(&element).effective_media_volume() != 0.0;
    (ops().system_allows_media_playback)(element.document().cell(), is_audible)
}

/// Whether the node document of `element` meets its conditions for the element to be eligible for autoplay.
pub(crate) fn node_document_allows_autoplay(element: NodeRef) -> bool {
    // Its node document's active sandboxing flag set does not have the sandboxed automatic features browsing
    // context flag set.
    !element
        .document_core()
        .active_sandboxing_flag_set()
        .contains(SandboxingFlagSet::SANDBOXED_AUTOMATIC_FEATURES)
        // Its node document is allowed to use the "autoplay" feature.
        && (ops().document_is_allowed_to_use_autoplay)(element.document().cell())
}

/// https://html.spec.whatwg.org/multipage/media.html#eligible-for-autoplay
pub(crate) fn is_eligible_for_autoplay(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let core = media_core(&element);
    // A media element is said to be eligible for autoplay when all of the following conditions are met:
    // Its can autoplay flag is true.
    core.has(MEDIA_CAN_AUTOPLAY)
        // Its paused attribute is true.
        && core.paused()
        // It has an autoplay attribute specified.
        && has_content_attribute(main_thread, element, ak::fly_string_raw!("autoplay"))
        && node_document_allows_autoplay(element)
}

/// https://html.spec.whatwg.org/multipage/media.html#ended-playback
fn has_ended_playback(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    ignore_loop_attribute: IgnoreLoopAttribute,
) -> bool {
    let core = media_core(&element);

    // A media element is said to have ended playback when:

    // The element's readyState attribute is HAVE_METADATA or greater, and
    if core.ready_state.get() < HAVE_METADATA {
        return false;
    }

    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if core.has(MEDIA_PLAYS_MEDIA_STREAM) {
        // The MediaStream state is inactive after having been active, or
        // The MediaStream state is active after having been inactive after having been active after play() was last
        // called, and autoplay is false.
        // NB: The playback's tracks all end when the stream stops being active, so the playback manager has ended once
        //     their media has played out. It stays ended until play() resumes it, or autoplay does once the stream is
        //     active again.
        return playback_manager_state(main_thread, element) == PlaybackState::Ended;
    }

    // Either:
    if
    // The current playback position is the end of the media resource, and
    // NB: This is represented by the playback manager's Ended state, which is only entered once the pipeline has
    //     consumed all real media data.
    playback_manager_state(main_thread, element) == PlaybackState::Ended
        // The direction of playback is forwards, and
        && media_core(&element).direction_of_playback_is_forwards()
        // The media element does not have a loop attribute specified.
        && (ignore_loop_attribute == IgnoreLoopAttribute::Yes || !has_content_attribute(main_thread, element, ak::fly_string_raw!("loop")))
    {
        return true;
    }

    // Or:
    // The current playback position is the earliest possible position, and
    // The direction of playback is backwards.
    let current_position = current_playback_position(main_thread, element);
    let earliest_possible_position = earliest_possible_position(main_thread, element);
    current_position == earliest_possible_position && !media_core(&element).direction_of_playback_is_forwards()
}

pub(crate) fn append_pending_play_promise(element: NodeRef, promise: PromiseRef) {
    media_core(&element)
        .state
        .ensure()
        .pending_play_promises
        .borrow_mut()
        .push(promise.into());
}

/// https://html.spec.whatwg.org/multipage/media.html#take-pending-play-promises
pub(crate) fn take_pending_play_promises(element: NodeRef) -> PromiseRoots {
    // 1. Let promises be an empty list of promises.
    // 2. Copy element's list of pending play promises to promises.
    // 3. Clear element's list of pending play promises.
    let promises = media_core(&element).state.ensure().pending_play_promises.take();

    // 4. Return promises.
    PromiseRoots::new(&promises)
}

fn hold_pending_play_promises_for_kept_task(element: NodeRef) -> u64 {
    let state = media_core(&element).state.ensure();
    let id = state.next_held_play_promises_id.get() + 1;
    state.next_held_play_promises_id.set(id);
    let promises = state.pending_play_promises.take();
    state
        .play_promises_held_for_kept_tasks
        .borrow_mut()
        .insert(id, promises);
    id
}

fn take_play_promises_held_for_kept_task(element: NodeRef, id: u64) -> PromiseRoots {
    let promises = media_core(&element)
        .state
        .ensure()
        .play_promises_held_for_kept_tasks
        .borrow_mut()
        .remove(&id);
    PromiseRoots::new(&promises.unwrap_or_default())
}

/// https://html.spec.whatwg.org/multipage/media.html#resolve-pending-play-promises
fn resolve_pending_play_promises(main_thread: &mut MayRunScript<'_>, element: NodeRef, promises: &PromiseRoots) {
    // AD-HOC: An execution context is required for Promise resolving hooks.
    with_temporary_execution_context(main_thread, element, |main_thread| {
        // To resolve pending play promises for a media element given promises (a list of promises), the user agent must
        // resolve each promise in promises with undefined.
        for promise in promises.promises() {
            (promise::hooks().resolve.get(main_thread))(promise);
        }
    });
}

/// https://html.spec.whatwg.org/multipage/media.html#reject-pending-play-promises
pub(crate) fn reject_pending_play_promises(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    promises: &PromiseRoots,
    error: &str,
    message: &str,
) {
    // AD-HOC: An execution context is required for Promise rejection hooks.
    with_temporary_execution_context(main_thread, element, |main_thread| {
        // To reject pending play promises for a media element given promises (a list of promises) and error (an
        // exception name), the user agent must reject each promise in promises with error.
        (promise::hooks().reject.get(main_thread))(&promises.promises(), error, message);
    });
}

/// Updates the ended attribute of `element` as of the event loop reaching step 1.
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
fn update_ended_attribute(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // NB: Forgetting the media resource releases the playback manager before the readyState returns to HAVE_NOTHING.
    if !has_playback_manager(main_thread, element) {
        set_ended(main_thread, element, false);
        return;
    }
    let ended = has_ended_playback(main_thread, element, IgnoreLoopAttribute::No)
        && media_core(&element).direction_of_playback_is_forwards();
    set_ended(main_thread, element, ended);
}

/// https://html.spec.whatwg.org/multipage/media.html#notify-about-playing
fn notify_about_playing(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. Take pending play promises and let promises be the result.
    let promises_id = hold_pending_play_promises_for_kept_task(element);

    // 2. Queue a media element task given element and the following steps:
    // AD-HOC: The playback clock starts running below, before this task runs, so scripts observing the start of
    //         playback would read a position sampled at an arbitrary later time. Give them the position that
    //         playback begins from instead.
    let starting_position = current_playback_position(main_thread, element);
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |main_thread, element| {
            let promises = take_play_promises_held_for_kept_task(element, promises_id);
            set_official_playback_position(main_thread, element, starting_position);

            // 1. Fire an event named playing at element.
            fire_media_event(main_thread, element, ak::fly_string_raw!("playing"));

            // 2. Resolve pending play promises with promises.
            resolve_pending_play_promises(main_thread, element, &promises);
        },
    );

    if let Some(playback_manager) = playback_manager(main_thread, element) {
        play(main_thread, &playback_manager);
    }

    media_core(&element).set(MEDIA_HAS_STARTED_PLAYBACK, true);
    update_audio_play_state(main_thread, element);

    update_screen_wake_lock(main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#ready-states:media-element-3
pub(crate) fn set_ready_state(main_thread: &mut MayRunScript<'_>, element: NodeRef, ready_state: u8) {
    let core = media_core(&element);
    if core.ready_state.get() == ready_state {
        return;
    }

    let was_potentially_playing = core.potentially_playing();
    let old_ready_state = core.ready_state.get();
    change_loading_state(element, |core| core.ready_state.set(ready_state));
    (ops().media_session_changed)(element.cell());
    request_rendering_update_for_video_frame_callbacks(main_thread, element);

    // https://html.spec.whatwg.org/multipage/media.html#text-track-cue-active-flag
    if ready_state == HAVE_NOTHING {
        (ops().unset_active_flag_of_cues)(element.cell());
    }

    ready_state_change_steps(
        main_thread,
        element,
        old_ready_state,
        ready_state,
        was_potentially_playing,
    );

    upon_has_ended_playback_possibly_changed(main_thread, element);
    update_screen_wake_lock(main_thread, element);
    update_representation(main_thread, element);
    update_download_suspension(main_thread, element);
    update_pending_activity(main_thread, element);
}

fn ready_state_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    old_ready_state: u8,
    ready_state: u8,
    was_potentially_playing: bool,
) {
    // When the ready state of a media element whose networkState is not NETWORK_EMPTY changes, the user agent must
    // follow the steps given below:
    if media_core(&element).network_state.get() == NETWORK_EMPTY {
        return;
    }

    // 1. Apply the first applicable set of substeps from the following list:
    // -> If the previous ready state was HAVE_NOTHING, and the new ready state is HAVE_METADATA
    if old_ready_state == HAVE_NOTHING && ready_state == HAVE_METADATA {
        // Queue a media element task given the media element to fire an event named loadedmetadata at the element.
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("loadedmetadata"));

        return;
    }

    // -> If the previous ready state was HAVE_METADATA and the new ready state is HAVE_CURRENT_DATA or greater
    if old_ready_state == HAVE_METADATA && ready_state >= HAVE_CURRENT_DATA {
        // If this is the first time this occurs for this media element since the load() algorithm was last invoked,
        // the user agent must queue a media element task given the media element to fire an event named loadeddata
        // at the element.
        let core = media_core(&element);
        if !core.has(MEDIA_HAS_FIRED_LOADEDDATA) {
            core.set(MEDIA_HAS_FIRED_LOADEDDATA, true);

            queue_firing_an_event(main_thread, element, ak::fly_string_raw!("loadeddata"));
        }

        // https://html.spec.whatwg.org/multipage/media.html#loading-the-media-resource:dom-media-readystate-4
        // Once the readyState attribute reaches HAVE_CURRENT_DATA, after the loadeddata event has been fired, set the
        // element's delaying-the-load-event flag to false. This stops delaying the load event.
        set_delaying_the_load_event(main_thread, element, false);

        // If the new ready state is HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA, then the relevant steps below must then be
        // run also.
        if ready_state != HAVE_FUTURE_DATA && ready_state != HAVE_ENOUGH_DATA {
            return;
        }
    }

    // -> If the previous ready state was HAVE_FUTURE_DATA or more, and the new ready state is HAVE_CURRENT_DATA or less
    if old_ready_state >= HAVE_FUTURE_DATA && ready_state <= HAVE_CURRENT_DATA {
        let core = media_core(&element);
        // If
        if
        // the media element was potentially playing before its readyState attribute changed to a value lower than
        // HAVE_FUTURE_DATA, and
        was_potentially_playing
            // the element has not ended playback, and
            && !core.has(MEDIA_ENDED)
            // playback has not stopped due to errors,
            && core.error_code.get() == MEDIA_ERROR_NONE
        // FIXME: paused for user interaction, or paused for in-band content,
        {
            // the user agent must queue a media element task given the media element to fire an event named
            // timeupdate at the element, and
            queue_time_update_event(main_thread, element);
            // queue a media element task given the media element to fire an event named waiting at the element.
            queue_firing_an_event(main_thread, element, ak::fly_string_raw!("waiting"));
        }
        return;
    }

    // -> If the previous ready state was HAVE_CURRENT_DATA or less, and the new ready state is HAVE_FUTURE_DATA
    if old_ready_state <= HAVE_CURRENT_DATA && ready_state == HAVE_FUTURE_DATA {
        // The user agent must queue a media element task given the media element to fire an event named canplay at
        // the element.
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("canplay"));

        // If the element's paused attribute is false, the user agent must notify about playing for the element.
        if !media_core(&element).paused() {
            notify_about_playing(main_thread, element);
        }

        return;
    }

    // -> If the new ready state is HAVE_ENOUGH_DATA
    if ready_state == HAVE_ENOUGH_DATA {
        // If the previous ready state was HAVE_CURRENT_DATA or less, the user agent must queue a media element task
        // given the media element to fire an event named canplay at the element, and, if the element's paused
        // attribute is false, notify about playing for the element.
        if old_ready_state <= HAVE_CURRENT_DATA {
            queue_firing_an_event(main_thread, element, ak::fly_string_raw!("canplay"));

            if !media_core(&element).paused() {
                notify_about_playing(main_thread, element);
            }
        }

        // The user agent must queue a media element task given the media element to fire an event named
        // canplaythrough at the element.
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("canplaythrough"));

        // If the element is not eligible for autoplay, then the user agent must abort these substeps.
        if !is_eligible_for_autoplay(main_thread, element) {
            return;
        }

        // The user agent may run the following substeps:
        if is_allowed_to_play(element) {
            // Set the paused attribute to false.
            set_paused(main_thread, element, false);

            // If the element's show poster flag is true, set it to false and run the time marches on steps.
            if media_core(&element).has(MEDIA_SHOW_POSTER) {
                set_show_poster(main_thread, element, false);
                (ops().time_marches_on.get(main_thread))(element.cell(), TimeMarchesOnReason::NormalPlayback);

                // AD-HOC: Playing indicates user interaction that should allow loading data ahead.
                stop_suspending_the_download_after_first_frame(main_thread, element);
            }

            // Queue a media element task given the element to fire an event named play at the element.
            queue_firing_an_event(main_thread, element, ak::fly_string_raw!("play"));

            // Notify about playing for the element.
            notify_about_playing(main_thread, element);
        }

        // FIXME: Alternatively, if the element is a video element, the user agent may start observing whether the
        //        element intersects the viewport. When the element starts intersecting the viewport, if the element is
        //        still eligible for autoplay, run the substeps above. Optionally, when the element stops intersecting
        //        the viewport, if the can autoplay flag is still true and the autoplay attribute is still specified,
        //        run the following substeps:
        //            Run the internal pause steps and set the can autoplay flag to true.
        //            Queue a media element task given the element to fire an event named pause at the element.
    }
}

fn upon_has_ended_playback_possibly_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // The ended attribute must return true if, the last time the event loop reached step 1, the media element had
    // ended playback and the direction of playback was forwards, and false otherwise.
    step(main_thread, element, MediaStep::UponHasEndedPlaybackPossiblyChanged);
}

/// https://html.spec.whatwg.org/multipage/media.html#internal-play-steps
pub(crate) fn play_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. If the media element's networkState attribute has the value NETWORK_EMPTY, invoke the media element's
    //    resource selection algorithm.
    if media_core(&element).network_state.get() == NETWORK_EMPTY {
        select_resource(main_thread, element);
    }

    if media_core(&element).has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT) {
        // NB: This is an implementation-defined event. See the NB in
        //     wait_for_an_implementation_defined_event_before_fetching_the_resource().
        crate::html::media_data::continue_fetching_the_resource_after_an_implementation_defined_event(
            main_thread,
            element,
        );
    }

    // 2. If the playback has ended and the direction of playback is forwards, seek to the earliest possible position
    //    of the media resource.
    // AD-HOC: Ignore the loop attribute here, so that playback restarts from the beginning if it was specified after
    //         playback ended.
    //         See https://github.com/whatwg/html/issues/4487
    // NB: A MediaStream has only the present to play.
    if !media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM)
        && has_ended_playback(main_thread, element, IgnoreLoopAttribute::Yes)
        && media_core(&element).direction_of_playback_is_forwards()
    {
        // AD-HOC: Seek to zero instead of the earliest possible position. Seeking clamps to the earliest possible
        //         position already, and it cannot be less than zero.
        seek_element(main_thread, element, 0.0, SeekMode::Accurate);
    }

    // 3. If the media element's paused attribute is true, then:
    if media_core(&element).paused() {
        // 1. Change the value of paused to false.
        set_paused(main_thread, element, false);

        // 2. If the show poster flag is true, set the element's show poster flag to false and run the time marches on
        //    steps.
        if media_core(&element).has(MEDIA_SHOW_POSTER) {
            set_show_poster(main_thread, element, false);
            (ops().time_marches_on.get(main_thread))(element.cell(), TimeMarchesOnReason::NormalPlayback);

            // AD-HOC: Playing indicates user interaction that should allow loading data ahead.
            stop_suspending_the_download_after_first_frame(main_thread, element);
        }

        // 3. Queue a media element task given the media element to fire an event named play at the element.
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("play"));

        // 4. If the media element's readyState attribute has the value HAVE_NOTHING, HAVE_METADATA, or
        //    HAVE_CURRENT_DATA, queue a media element task given the media element to fire an event named waiting at
        //    the element.
        let ready_state = media_core(&element).ready_state.get();
        if ready_state == HAVE_NOTHING || ready_state == HAVE_METADATA || ready_state == HAVE_CURRENT_DATA {
            queue_firing_an_event(main_thread, element, ak::fly_string_raw!("waiting"));
        }
        //    Otherwise, the media element's readyState attribute has the value HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA:
        //    notify about playing for the element.
        else {
            notify_about_playing(main_thread, element);
        }
    }
    // 4. Otherwise, if the media element's readyState attribute has the value HAVE_FUTURE_DATA or HAVE_ENOUGH_DATA,
    //    take pending play promises and queue a media element task given the media element to resolve pending play
    //    promises with the result.
    else if matches!(
        media_core(&element).ready_state.get(),
        HAVE_FUTURE_DATA | HAVE_ENOUGH_DATA
    ) {
        let promises_id = hold_pending_play_promises_for_kept_task(element);
        queue_a_media_element_task(
            main_thread,
            element,
            TaskRetention::KeptUntilRunnable,
            move |main_thread, element| {
                let promises = take_play_promises_held_for_kept_task(element, promises_id);
                resolve_pending_play_promises(main_thread, element, &promises);
            },
        );
    }

    // 5. Set the media element's can autoplay flag to false.
    set_can_autoplay(main_thread, element, false);
}

/// https://html.spec.whatwg.org/multipage/media.html#internal-pause-steps
pub(crate) fn pause_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. Set the media element's can autoplay flag to false.
    set_can_autoplay(main_thread, element, false);

    // 2. If the media element's paused attribute is false, run the following steps:
    if !media_core(&element).paused() {
        // 1. Change the value of paused to true.
        set_paused(main_thread, element, true);

        // 2. Take pending play promises and let promises be the result.
        let promises_id = hold_pending_play_promises_for_kept_task(element);

        // 3. Queue a media element task given the media element and the following steps:
        queue_a_media_element_task(
            main_thread,
            element,
            TaskRetention::KeptUntilRunnable,
            move |main_thread, element| {
                let promises = take_play_promises_held_for_kept_task(element, promises_id);

                // 1. Fire an event named timeupdate at the element.
                dispatch_time_update_event(main_thread, element);

                // 2. Fire an event named pause at the element.
                fire_media_event(main_thread, element, ak::fly_string_raw!("pause"));

                // 3. Reject pending play promises with promises and an "AbortError" DOMException.
                reject_pending_play_promises(
                    main_thread,
                    element,
                    &promises,
                    "AbortError",
                    "Media playback was paused",
                );
            },
        );

        // 4. Set the official playback position to the current playback position.
        let position = current_playback_position(main_thread, element);
        set_official_playback_position(main_thread, element, position);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
pub(crate) fn seek_element_accurately(main_thread: &mut MayRunScript<'_>, element: NodeRef, playback_position: f64) {
    seek_element(main_thread, element, playback_position, SeekMode::Accurate);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
fn seek_element(main_thread: &mut MayRunScript<'_>, element: NodeRef, playback_position: f64, seek_mode: SeekMode) {
    media_core(&element).set(MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED, false);

    // 1. Set the media element's show poster flag to false.
    set_show_poster(main_thread, element, false);

    // AD-HOC: A seek that clears the poster indicates user interaction that should allow loading data ahead.
    stop_suspending_the_download_after_first_frame(main_thread, element);

    // 2. If the media element's readyState is HAVE_NOTHING, return.
    if media_core(&element).ready_state.get() == HAVE_NOTHING {
        return;
    }

    // 3. If the element's seeking IDL attribute is true, then another instance of this algorithm is already running.
    //    Abort that other instance of the algorithm without waiting for the step that it is running to complete.
    // NOTE: PlaybackManager will restart any ongoing seek, and only exit the seeking state once, so we don't need to
    //       check the seeking attribute here.

    // NB: What was played up to here is not part of what is played after the seek.
    add_current_played_range(main_thread, element, current_playback_position);
    media_core(&element).state.ensure().played_range_start.set(None);

    // 4. Set the seeking IDL attribute to true.
    set_seeking(main_thread, element, true);

    request_rendering_update_for_video_frame_callbacks(main_thread, element);

    // 5. If the seek was in response to a DOM method call or setting of an IDL attribute, then continue the script.
    //    The remainder of these steps must be run in parallel. With the exception of the steps marked with ⌛, they
    //    could be aborted at any time by another instance of this algorithm being invoked.
    // NOTE: We implement the async nature of seeking through PlaybackManager, and the steps here are implemented as
    //       options that define how PlaybackManager's seeking behaves.

    // NB: The rest of steps 5 through 9 is handled by PlaybackManager.

    // 6. If the new playback position is later than the end of the media resource, then let it be the end of the media
    //    resource instead.
    // NB: The result of this is the other number where the duration is NaN.
    let playback_position = playback_position.min(media_core(&element).duration.get());

    // 7. If the new playback position is less than the earliest possible position, let it be that position instead.
    let playback_position = playback_position.max(earliest_possible_position(main_thread, element));

    // 10. Queue a media element task given the media element to fire an event named seeking at the element.
    // NB: This happens once the playback manager has decided whether the seek goes ahead, in seek_decided().

    // 11. Set the current playback position to the new playback position.
    let has_playback_manager = match playback_manager(main_thread, element) {
        Some(playback_manager) => {
            let timestamp = Duration::from_seconds_f64(playback_position);
            let manager_seek_mode = match seek_mode {
                SeekMode::Accurate => libmedia_rust::seek_mode::SeekMode::Accurate,
                SeekMode::ApproximateForSpeed => libmedia_rust::seek_mode::SeekMode::ApproximateForSpeed,
            };
            seek_playback_manager(main_thread, &playback_manager, timestamp, manager_seek_mode);
            true
        }
        None => false,
    };

    // AD-HOC: Set the official playback position to the requested position, as the currentTime setter would. Doing it
    //         here also covers fastSeek(), which other browsers reflect in currentTime immediately, and ensures the
    //         ended attribute is updated after the playback manager has left its ended state.
    //         See https://github.com/whatwg/html/issues/11773
    set_official_playback_position(main_thread, element, playback_position);

    // 12. Wait until the user agent has established whether or not the media data for the new playback position is
    //     available, and, if it is, until it has decoded enough data to play back that position.
    // 13. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm. (Steps
    //     in the synchronous section are marked with ⌛.)
    if !has_playback_manager {
        // NB: The final steps are triggered by our playback manager exiting the seeking state its playing/paused
        //     state, where there is one. Otherwise, queue a media element task to ensure that that the seeking
        //     attribute is true while the seeking event fires. Awaiting a stable state seems to require a task to be
        //     queued anyway, and we use media element tasks to cancel ongoing operations when the media element load
        //     algorithm runs.
        //     See: https://github.com/whatwg/html/issues/2882#issuecomment-1108531815
        queue_a_media_element_task(
            main_thread,
            element,
            TaskRetention::KeptUntilRunnable,
            finish_seeking_element,
        );
    }
}

/// The steps of the seek algorithm once the playback manager has decided whether a seek goes ahead, where `seek` says
/// it does.
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
fn seek_decided(main_thread: &mut MayRunScript<'_>, element: NodeRef, seek: bool) {
    // NB: The playback manager runs steps 6 through 9, and reports whether step 8 returned.
    if !seek {
        // 8. ... If there are no ranges given in the seekable attribute, then set the seeking IDL attribute to false
        //    and return.
        set_seeking(main_thread, element, false);
        // NB: The official playback position was set to the requested position, but the playback position didn't
        //     move.
        let position = current_playback_position(main_thread, element);
        set_official_playback_position(main_thread, element, position);
        start_played_range(element, position);
        return;
    }

    // 10. Queue a media element task given the media element to fire an event named seeking at the element.
    queue_firing_an_event(main_thread, element, ak::fly_string_raw!("seeking"));
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
fn finish_seeking_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    (ops().media_session_changed)(element.cell());

    // 14. ⌛ Set the seeking IDL attribute to false.
    set_seeking(main_thread, element, false);

    let position = current_playback_position(main_thread, element);
    start_played_range(element, position);

    // NOTE: We deferred setting the current playback position until the async steps have completed.
    //       This fulfills step 11.
    upon_current_playback_position_possibly_changed(main_thread, element);

    // 15. ⌛ Run the time marches on steps.
    (ops().time_marches_on.get(main_thread))(element.cell(), TimeMarchesOnReason::Other);

    // 16. ⌛ Queue a media element task given the media element to fire an event named timeupdate at the element.
    queue_time_update_event(main_thread, element);

    // 17. ⌛ Queue a media element task given the media element to fire an event named seeked at the element.
    queue_firing_an_event(main_thread, element, ak::fly_string_raw!("seeked"));
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn set_current_time(main_thread: &mut MayRunScript<'_>, element: NodeRef, current_time: f64) {
    // On setting, if the media element's readyState is HAVE_NOTHING, then it must set the media element's default
    // playback start position to the new value; otherwise, it must set the official playback position to the new
    // value and then seek to the new value. The new value must be interpreted as being in seconds.
    // NB: For a MediaStream, any attempt to alter it MUST be ignored.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    let core = media_core(&element);
    if core.has_media_stream_provider() {
        return;
    }
    if core.ready_state.get() == HAVE_NOTHING {
        core.default_playback_start_position.set(current_time);
    } else {
        // AD-HOC: seek_element() sets the official playback position, once the playback manager has begun seeking.
        seek_element(main_thread, element, current_time, SeekMode::Accurate);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#user-interface:dom-media-volume-3
fn volume_or_muted_attribute_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // Whenever either of the values that would be returned by the volume and muted IDL attributes change, the user
    // agent must queue a media element task given the media element to fire an event named volumechange at the media
    // element.
    queue_firing_an_event(main_thread, element, ak::fly_string_raw!("volumechange"));

    // Then, if the media element is not allowed to play, the user agent must run the internal pause steps for the
    // media element.
    apply_audibility(main_thread, element);
}

/// Has the playback of `element` follow its volume, and whether it is muted.
fn apply_audibility(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // AD-HOC: The spec runs the internal pause steps for a paused element too, where all they do is set the can
    //         autoplay flag to false. But pages unmute an element and mute it again before it has loaded, and expect it
    //         to autoplay.
    if !media_core(&element).paused() && !is_allowed_to_play(element) {
        pause_element(main_thread, element);
    }

    if let Some(playback_manager) = playback_manager(main_thread, element) {
        playback_manager.set_volume(media_core(&element).effective_media_volume());
    }
    update_audio_play_state(main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn set_volume(main_thread: &mut MayRunScript<'_>, element: NodeRef, volume: f64) -> MediaException {
    let core = media_core(&element);
    if core.volume.get() == volume {
        return MediaException::None;
    }

    // On setting, if the new value is in the range 0.0 to 1.0 inclusive, the media element's playback volume must be
    // set to the new value. If the new value is outside the range 0.0 to 1.0 inclusive, then, on setting, an
    // "IndexSizeError" DOMException must be thrown instead.
    // NB: Unlike a range check, these comparisons let NaN through, as the C++ ones did; the bindings reject it first.
    #[allow(clippy::manual_range_contains)]
    if volume < 0.0 || volume > 1.0 {
        return MediaException::IndexSizeError;
    }

    core.volume.set(volume);
    volume_or_muted_attribute_changed(main_thread, element);

    MediaException::None
}

/// https://html.spec.whatwg.org/multipage/media.html#set-the-muted-state
/// NB: MEDIA_MUTED says whether the element is muted, by its muted state or, while that is "default", by its muted
///     content attribute.
pub(crate) fn set_muted(main_thread: &mut MayRunScript<'_>, element: NodeRef, muted: bool) {
    // 1. If element's muted state equals value, then return.
    let core = media_core(&element);
    if core.has(MEDIA_MUTED_STATE_IS_SET) && core.has(MEDIA_MUTED) == muted {
        return;
    }

    // 2. Set element's muted state to value.
    let was_muted = core.has(MEDIA_MUTED);
    core.set(MEDIA_MUTED_STATE_IS_SET, true);
    core.set(MEDIA_MUTED, muted);
    (ops().media_session_changed)(element.cell());

    // 3. If element is not allowed to play, then run the internal pause steps for element.
    // 4. Queue a media element task given element to fire an event named volumechange at element.
    volume_or_muted_attribute_changed(main_thread, element);
    if was_muted != muted {
        record_element_state_changed(element, StateFact::Muted, muted);
    }
}

fn muted_attribute_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // https://html.spec.whatwg.org/multipage/media.html#concept-media-muted
    // NB: While the muted state of the element is "default", its muted content attribute says whether it is muted.
    //     Only the muted and volume IDL setters fire volumechange.
    let core = media_core(&element);
    if core.has(MEDIA_MUTED_STATE_IS_SET) {
        return;
    }
    let muted = attribute_in_no_namespace(
        element
            .read(main_thread)
            .as_element()
            .expect("a media element is an element"),
        ak::fly_string_raw!("muted"),
    )
    .is_some();
    if core.has(MEDIA_MUTED) == muted {
        return;
    }
    core.set(MEDIA_MUTED, muted);
    (ops().media_session_changed)(element.cell());
    if muted {
        apply_audibility(main_thread, element);
    } else {
        // AD-HOC: The spec doesn't say what a playing element that is not allowed to play does once the removal of its
        //         muted content attribute unmutes it. We pause it, but only once the script is done, since pages remove
        //         the attribute and then set the muted IDL attribute. The element stays silent until then.
        // FIXME: Pages may expect such an element to keep playing muted. Follow the spec once it settles that:
        //        https://github.com/whatwg/html/pull/12473
        queue_a_media_element_task(main_thread, element, TaskRetention::KeptUntilRunnable, apply_audibility);
    }
    record_element_state_changed(element, StateFact::Muted, muted);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn set_default_playback_rate(main_thread: &mut MainThread<'_>, element: NodeRef, new_value: f64) {
    // NB: For a MediaStream, any attempt to alter it MUST be ignored, which also means that the ratechange event will
    //     not fire. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    let core = media_core(&element);
    if core.has_media_stream_provider() {
        return;
    }

    // When the defaultPlaybackRate or playbackRate attributes change value (either by being set by script or by being
    // changed directly by the user agent, e.g. in response to user control), the user agent must queue a media
    // element task given the media element to fire an event named ratechange at the media element.
    if core.default_playback_rate.get() != new_value {
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("ratechange"));
    }

    // on setting the attribute must be set to the new value.
    media_core(&element).default_playback_rate.set(new_value);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn set_playback_rate(main_thread: &mut MainThread<'_>, element: NodeRef, new_value: f64) -> MediaException {
    // NB: For a MediaStream, any attempt to alter it MUST be ignored, which also means that the ratechange event will
    //     not fire. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    let core = media_core(&element);
    if core.has_media_stream_provider() {
        return MediaException::None;
    }

    // on setting, the user agent must follow these steps:

    // 1. If the given value is not supported by the user agent, then throw a "NotSupportedError" DOMException.
    if !new_value.is_finite() || new_value < 0.0 || new_value > 64.0 {
        return MediaException::NotSupportedError;
    }

    // When the defaultPlaybackRate or playbackRate attributes change value (either by being set by script or by being
    // changed directly by the user agent, e.g. in response to user control), the user agent must queue a media
    // element task given the media element to fire an event named ratechange at the media element.
    if core.playback_rate.get() != new_value {
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("ratechange"));
    }

    // 2. Set playbackRate to the new value, and if the element is potentially playing, change the playback speed.
    media_core(&element).playback_rate.set(new_value);
    (ops().media_session_changed)(element.cell());
    // AD-HOC: Set the playback rate even when not potentially playing. The spec mandates that the media time advances
    //         by playbackRate units of media time per unit time on the clock. There's no reason this shouldn't be set
    //         always.
    // NB: A MediaStream plays at the rate it is produced at.
    if !media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM)
        && let Some(playback_manager) = playback_manager(main_thread, element)
    {
        #[allow(clippy::cast_possible_truncation)]
        playback_manager.set_playback_rate(new_value as f32);
    }

    MediaException::None
}

/// https://html.spec.whatwg.org/multipage/media.html#durationChange
pub(crate) fn set_duration(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    duration: f64,
    playback_position_before_the_change: Option<f64>,
) {
    // When the length of the media resource changes to a known value (e.g. from being unknown to known, or from a
    // previously established length to a new length), the user agent must queue a media element task given the media
    // element to fire an event named durationchange at the media element. (The event is not fired when the duration is
    // reset as part of loading a new media resource.) If the duration is changed such that the current playback
    // position ends up being greater than the time of the end of the media resource, then the user agent must also
    // seek to the time of the end of the media resource.
    if !duration.is_nan() {
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("durationchange"));

        let playback_position = match playback_position_before_the_change {
            Some(position) => position,
            None => current_playback_position(main_thread, element),
        };
        if playback_position > duration {
            seek_element(main_thread, element, duration, SeekMode::Accurate);
        }
    }

    media_core(&element).duration.set(duration);

    (ops().may_have_become_audible)(element.cell());

    upon_has_ended_playback_possibly_changed(main_thread, element);

    set_needs_repaint(main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#reaches-the-end
fn reached_end_of_media_playback(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. If the media element has a loop attribute specified,
    // NB: Setting the loop attribute has no effect since a MediaStream has no defined end and therefore cannot be
    //     looped. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if has_content_attribute(main_thread, element, ak::fly_string_raw!("loop"))
        && !media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM)
    {
        // then seek to the earliest possible position of the media resource and return.

        // AD-HOC: Don't seek back to the start while scrubbing from the media controls. Playing will restart it.
        let core = media_core(&element);
        if core.has(MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED) {
            if core.paused() {
                return;
            }
            core.set(MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED, false);
        }

        // AD-HOC: Use zero here in place of the earliest possible position. Seeking clamps to the earliest possible
        //         position already, and it cannot be less than zero.
        seek_element(main_thread, element, 0.0, SeekMode::Accurate);
        // FIXME: Tell PlaybackManager that we're looping to allow data providers to decode frames ahead when looping
        //        and remove any delay in displaying the first frame again.
        return;
    }

    // 2. As defined above, the ended IDL attribute starts returning true once the event loop returns to step 1.

    // 3. Queue a media element task given the media element and the following steps:
    // AD-HOC: Queue each step in its own task, so that loading a new resource in the timeupdate or pause handlers
    //         removes the remaining tasks instead of firing ended at the new resource.

    // 1. Fire an event named timeupdate at the media element.
    queue_time_update_event(main_thread, element);

    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        |main_thread, element| {
            // 2. If the media element has ended playback, the direction of playback is forwards, and paused is false,
            //    then:
            if has_ended_playback(main_thread, element, IgnoreLoopAttribute::No)
                && media_core(&element).direction_of_playback_is_forwards()
                && !media_core(&element).paused()
            {
                // 1. Set the paused attribute to true.
                set_paused(main_thread, element, true);

                // AD-HOC: Take the pending play promises before firing pause, so that play() calls in the pause handler
                //         are not rejected.
                let promises = take_pending_play_promises(element);

                // 2. Fire an event named pause at the media element.
                fire_media_event(main_thread, element, ak::fly_string_raw!("pause"));

                // 3. Take pending play promises and reject pending play promises with the result and an "AbortError"
                //    DOMException.
                reject_pending_play_promises(
                    main_thread,
                    element,
                    &promises,
                    "AbortError",
                    "Media playback has ended",
                );
            }
        },
    );

    // 3. Fire an event named ended at the media element.
    queue_firing_an_event(main_thread, element, ak::fly_string_raw!("ended"));
}

/// https://html.spec.whatwg.org/multipage/media.html#media-element-load-algorithm
fn load_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> MediaException {
    media_core(&element).set(MEDIA_HAS_FIRED_LOADEDDATA, false);

    // https://w3c.github.io/media-playback-quality/#concepts
    // NB: The total and dropped video frame counts are "reset to 0 when the media element load algorithm is invoked".

    // 1. Set this element's is currently stalled to false.
    set_is_currently_stalled(element, false);

    // 2. Abort any already-running instance of the resource selection algorithm for this element.
    //    NOTE: All deferred subroutines of the resource selection algorithm will be queued under the media element
    //          task source, or run as part of the fetch. Step 3 will remove any subroutine from the queue. Step 7.2
    //          will stop any ongoing fetch operation. Therefore, all resource selection algorithms will be cancelled
    //          before a new one begins.
    // 3. Let pending tasks be a list of all tasks from the media element's media element event task source in one of
    //    the task queues.
    // FIXME: 4. For each task in pending tasks that would resolve pending play promises or reject pending play
    //           promises, immediately resolve or reject those promises in the order the corresponding tasks were
    //           queued.
    // 5. Remove each task in pending tasks from its task queue.
    // NB: The resource selection algorithm in its children mode also resumes from changes to the element's children,
    //     so end it too.
    end_source_selection(element);
    reset_video_frame_counts(element);
    step(main_thread, element, MediaStep::RemovePendingTasks);
    // AD-HOC: The task that performs automatic text track selection after a track element's text track is added is on
    //         the same task source, but nothing in the load algorithm queues it again. Queue it again, so that a track
    //         added in the same task as a load is still selected.
    (ops().text_track_tasks_removed)(element.cell());
    drop(
        media_core(&element)
            .state
            .ensure()
            .play_promises_held_for_kept_tasks
            .take(),
    );

    // 6. If the media element's networkState is set to NETWORK_LOADING or NETWORK_IDLE, queue a media element task
    //    given the media element to fire an event named abort at the media element.
    let network_state = media_core(&element).network_state.get();
    if network_state == NETWORK_LOADING || network_state == NETWORK_IDLE {
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("abort"));
    }

    // 7. If the media element's networkState is not set to NETWORK_EMPTY:
    if network_state != NETWORK_EMPTY {
        // 1. Queue a media element task given the media element to fire an event named emptied at the media element.
        queue_firing_an_event(main_thread, element, ak::fly_string_raw!("emptied"));

        // 2. If a fetching process is in progress for the media element, the user agent should stop it.
        cancel_the_fetching_process(element);

        // 3. If the media element's assigned media provider object is a MediaSource object, then detach it.
        // AD-HOC: We detach the attached MediaSource whether or not it's the assigned media provider object, since a
        //         MediaSource can also be attached through a blob URL. The MSE spec runs its detaching steps "in any
        //         case where the media element is going to transition to NETWORK_EMPTY and queue a task to fire an
        //         event named emptied at the media element", which covers both ways of attaching one.
        //         https://w3c.github.io/media-source/#mediasource-detach
        //         This step is also unusable as written: The srcObject setter sets the new value before invoking this.
        //         So, the assigned media provider object here is already the incoming one, not the one being replaced.
        //         https://github.com/whatwg/html/issues/12757
        detach_attached_media_source(main_thread, element);

        // 4. Forget the media element's media-resource-specific tracks.
        forget_media_resource_specific_tracks(main_thread, element);

        // 5. If readyState is not set to HAVE_NOTHING, then set it to that state.
        if media_core(&element).ready_state.get() != HAVE_NOTHING {
            set_ready_state(main_thread, element, HAVE_NOTHING);
        }

        // 6. If the paused attribute is false:
        if !media_core(&element).paused() {
            // 1. Set the paused attribute to true.
            set_paused(main_thread, element, true);

            // 2. Take pending play promises and reject pending play promises with the result and an "AbortError"
            //    DOMException.
            let promises = take_pending_play_promises(element);
            reject_pending_play_promises(
                main_thread,
                element,
                &promises,
                "AbortError",
                "Media playback was aborted",
            );
        }

        // 7. If seeking is true, set it to false.
        if media_core(&element).has(MEDIA_SEEKING) {
            set_seeking(main_thread, element, false);
        }

        // 8. Set the current playback position to 0.
        // NB: The current playback position is read live from the playback manager, which this algorithm resets.

        if media_core(&element).official_playback_position.get() != 0.0 {
            // Set the official playback position to 0.
            set_official_playback_position(main_thread, element, 0.0);

            // If this changed the official playback position, then queue a media element task given the media element
            // to fire an event named timeupdate at the media element.
            queue_time_update_event(main_thread, element);
        }

        // 9. Set the timeline offset to Not-a-Number (NaN).
        media_core(&element).timeline_offset.set(f64::NAN);

        // 10. Update the duration attribute to Not-a-Number (NaN).
        set_duration(main_thread, element, f64::NAN, None);
    }

    // 8. Set the playbackRate attribute to the value of the defaultPlaybackRate attribute.
    let default_playback_rate = media_core(&element).default_playback_rate.get();
    let exception = set_playback_rate(main_thread, element, default_playback_rate);
    if exception != MediaException::None {
        return exception;
    }

    // 9. Set the error attribute to null and the can autoplay flag to true.
    let core = media_core(&element);
    core.error.clear();
    core.error_code.set(MEDIA_ERROR_NONE);
    (ops().media_session_changed)(element.cell());
    set_can_autoplay(main_thread, element, true);

    // 10. Invoke the media element's resource selection algorithm.
    select_resource(main_thread, element);

    // 11. NOTE: Playback of any previously playing media resource for this element stops.
    MediaException::None
}

/// https://html.spec.whatwg.org/multipage/media.html#forget-the-media-element's-media-resource-specific-tracks
pub(super) fn forget_media_resource_specific_tracks(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // When a media element is to forget the media element's media-resource-specific tracks, the user agent must remove
    // from the media element's list of text tracks all the media-resource-specific text tracks, then empty the media
    // element's audioTracks attribute's AudioTrackList object, then empty the media element's videoTracks attribute's
    // VideoTrackList object. No events (in particular, no removetrack events) are fired as part of this; the error and
    // emptied events, fired by the algorithms that invoke this one, can be used instead.
    if let Some(playback_manager) = playback_manager(main_thread, element) {
        playback_manager.set_on_playback_state_change(None);
        playback_manager.set_on_seek_decided(None);
        playback_manager.set_on_playback_state_settled_change(None);
    }
    release_active_video_sink(main_thread, element);
    media_core(&element).set(MEDIA_DATA_IS_CORS_CROSS_ORIGIN, false);
    media_core(&element).set(MEDIA_HAS_CORS_CROSS_ORIGIN_RESPONSE, false);
    (ops().remove_all_audio_and_video_tracks.get(main_thread))(element.cell());
    update_audio_play_state(main_thread, element);
    if let Some(media_stream_playback) = media_stream_playback(&element) {
        media_stream_playback.stop();
        media_core(&element).state.ensure().media_stream_playback.replace(None);
        media_core(&element).set(MEDIA_PLAYS_MEDIA_STREAM, false);
    }
    media_core(&element).playback_manager.clear();
    update_pending_activity(main_thread, element);
    media_core(&element).last_known_current_playback_position.set(f64::NAN);
    if let Some(state) = media_core(&element).state.get() {
        state.played_ranges.borrow_mut().clear();
        state.played_range_start.set(None);
    }
    start_or_stop_playback_position_update_timer(main_thread, element);
    update_screen_wake_lock(main_thread, element);

    // NB: At this point, we no longer have any selected tracks to derive the video dimensions from.
    if element.class_id() == NodeClassId::HTMLVideoElement {
        html_video_element::set_intrinsic_video_dimensions(main_thread, element, None);
    }
}

pub(super) fn media_stream_playback(element: &NodeRef) -> Option<Rc<dyn MediaStreamPlayback>> {
    media_core(element).state.get()?.media_stream_playback.borrow().clone()
}

/// https://html.spec.whatwg.org/multipage/media.html#pending-text-track-change-notification-flag
pub(crate) fn text_track_mode_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // Whenever a text track that is in a media element's list of text tracks has its text track mode change value, the
    // user agent must run the following steps for the media element:

    // 1. If the media element's pending text track change notification flag is set, return.
    let core = media_core(&element);
    if core.has(MEDIA_PENDING_TEXT_TRACK_CHANGE_NOTIFICATION) {
        return;
    }

    // 2. Set the media element's pending text track change notification flag.
    core.set(MEDIA_PENDING_TEXT_TRACK_CHANGE_NOTIFICATION, true);

    // 3. Queue a media element task given the media element to run these steps:
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        |main_thread, element| {
            // 1. Unset the media element's pending text track change notification flag.
            media_core(&element).set(MEDIA_PENDING_TEXT_TRACK_CHANGE_NOTIFICATION, false);

            // 2. Fire an event named change at the media element's textTracks attribute's TextTrackList object.
            (ops().fire_change_at_text_tracks.get(main_thread))(element.cell());
        },
    );

    // 4. If the media element's show poster flag is not set, run the time marches on steps.
    if !media_core(&element).has(MEDIA_SHOW_POSTER) {
        (ops().time_marches_on.get(main_thread))(element.cell(), TimeMarchesOnReason::Other);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
pub(crate) fn select_resource(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    media_core(&element).set(MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT, false);

    // 1. Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(main_thread, element, NETWORK_NO_SOURCE);

    // 2. Set the element's show poster flag to true.
    set_show_poster(main_thread, element, true);

    // 3. Set the media element's delaying-the-load-event flag to true (this delays the load event).
    set_delaying_the_load_event(main_thread, element, true);

    // 4. Await a stable state, allowing the task that invoked this algorithm to continue. The synchronous section
    //    consists of all the remaining steps of this algorithm until the algorithm says the synchronous section has
    //    ended. (Steps in synchronous sections are marked with ⌛.)
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        select_resource_in_stable_state,
    );
}

/// The steps of the resource selection algorithm of `element` that run in its first synchronous section.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
fn select_resource_in_stable_state(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // FIXME: 5. ⌛ If the media element's blocked-on-parser flag is false, then populate the list of pending text
    //           tracks.

    enum Mode {
        Object,
        Attribute,
        Children(NodeRef),
    }

    // 6. ⌛ If the media element has an assigned media provider object, then let mode be object.
    let mode = if media_core(&element).assigned_media_provider_object_kind.get() != MediaProviderKind::None {
        Mode::Object
    }
    // ⌛ Otherwise, if the media element has no assigned media provider object but has a src attribute, then let mode
    // be attribute.
    else if has_content_attribute(main_thread, element, ak::fly_string_raw!("src")) {
        Mode::Attribute
    }
    // ⌛ Otherwise, if the media element does not have an assigned media provider object and does not have a src
    // attribute, but does have a source element child, then let mode be children and let candidate be the first such
    // source element child in tree order.
    else if let Some(source_element) = first_source_element_child(element) {
        Mode::Children(source_element)
    }
    // ⌛ Otherwise the media element has no assigned media provider object and has neither a src attribute nor a
    // source element child:
    else {
        // 1. ⌛ Set the networkState to NETWORK_EMPTY.
        set_network_state(main_thread, element, NETWORK_EMPTY);

        // 2. ⌛ Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
        set_delaying_the_load_event(main_thread, element, false);

        // 3. End the synchronous section and return.
        return;
    };

    // 7. ⌛ Set the media element's networkState to NETWORK_LOADING.
    set_network_state(main_thread, element, NETWORK_LOADING);

    // 8. ⌛ Queue a media element task given the media element to fire an event named loadstart at the media element.
    queue_firing_an_event(main_thread, element, ak::fly_string_raw!("loadstart"));

    // 9. Run the appropriate steps from the following list:
    match mode {
        // -> If mode is object
        Mode::Object => {
            // 1. ⌛ Set the currentSrc attribute to the empty string.
            set_current_src(element, ak::Utf16String::default());

            // 2. End the synchronous section, continuing the remaining steps in parallel.

            // 3. Run the resource fetch algorithm with the assigned media provider object. If that algorithm returns
            //    without aborting this one, then the load failed.
            queue_a_media_element_task(
                main_thread,
                element,
                TaskRetention::KeptUntilNodeDocumentIsFullyActive,
                |main_thread, element| {
                    let core = media_core(&element);
                    core.state.ensure().failure_steps.set(Some(FailureSteps::MediaProvider));
                    let kind = core.assigned_media_provider_object_kind.get();
                    let Some(object) = core.assigned_media_provider_object.get() else {
                        return;
                    };
                    load_local_resource(main_thread, element, kind, object);
                },
            );

            // 6. Return. The element won't attempt to load another resource until this algorithm is triggered again.
        }
        // -> If mode is attribute
        Mode::Attribute => {
            // 1. ⌛ If the src attribute's value is the empty string, then end the synchronous section, and jump down to
            //    the failed with attribute step below.
            let src = attribute_value(main_thread, element, ak::fly_string_raw!("src"));
            if src.is_empty() {
                failed_with_attribute(
                    main_thread,
                    element,
                    ak::Utf16String::from_ascii(b"The 'src' attribute is empty"),
                );
                return;
            }

            // 2. ⌛ Let urlRecord be the result of encoding-parsing a URL given the src attribute's value, relative to
            //    the media element's node document when the src attribute was last changed.
            let url_record = element.document_object().encoding_parse_url(src.as_units());

            // 3. ⌛ If urlRecord is not failure, then set the currentSrc attribute to the result of applying the URL
            //    serializer to urlRecord.
            if let Some(url_record) = &url_record {
                set_current_src(element, serialized_url(url_record));
            }

            // 4. End the synchronous section, continuing the remaining steps in parallel.

            // 5. If urlRecord was obtained successfully, run the resource fetch algorithm with urlRecord. If that
            //    algorithm returns without aborting this one, then the load failed.
            queue_a_media_element_task(
                main_thread,
                element,
                TaskRetention::KeptUntilNodeDocumentIsFullyActive,
                |main_thread, element| {
                    if let Some(url_record) = url_record {
                        load_url_resource(main_thread, element, url_record, FailureSteps::Attribute);
                    }
                },
            );

            // 8. Return. The element won't attempt to load another resource until this algorithm is triggered again.
        }
        // -> Otherwise (mode is children)
        Mode::Children(candidate) => {
            // 1. ⌛ Let pointer be a position defined by two adjacent nodes in the media element's child list, treating
            //    the start of the list (before the first child in the list, if any) and end of the list (after the
            //    last child in the list, if any) as nodes in their own right. One node is the node before pointer, and
            //    the other node is the node after pointer. Initially, let pointer be the position between the
            //    candidate node and the next node, if there are any, or the end of the list, if it is the last node.
            //
            //    As nodes are inserted and removed into the media element, pointer must be updated as follows:
            //
            //    If a new node is inserted between the two nodes that define pointer
            //        Let pointer be the point between the node before pointer and the new node. In other words,
            //        insertions at pointer go after pointer.
            //    If the node before pointer is removed
            //        Let pointer be the point between the node after pointer and the node before the node after
            //        pointer. In other words, pointer doesn't move relative to the remaining nodes.
            //    If the node after pointer is removed
            //        Let pointer be the point between the node before pointer and the node after the node before
            //        pointer. Just as with the previous case, pointer doesn't move relative to the remaining nodes.
            //    Other changes don't affect pointer.
            // NB: The pointer is kept as the node before it, whose next sibling is the node after it, so that
            //     insertions and removals of the node after pointer need nothing more. Removals of the node before
            //     pointer are reported to source_element_child_removed().
            let core = media_core(&element);
            core.source_selection.advance();
            core.set(MEDIA_HAS_SOURCE_SELECTION, true);
            core.set(MEDIA_SOURCE_SELECTION_IS_WAITING, false);
            // NB: So that no wait of an earlier run of the algorithm is taken for one of this run.
            core.source_selection_wait.advance();
            core.source_candidate.set(Some(candidate.pointer()));
            core.node_before_pointer.set(Some(candidate.pointer()));
            process_candidate(main_thread, element);
        }
    }
}

/// The failed with media provider step of the resource selection algorithm of `element`, with `message` for the
/// MediaError.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
pub(super) fn failed_with_media_provider(main_thread: &mut MainThread<'_>, element: NodeRef, message: ak::Utf16String) {
    // 4. Failed with media provider: Reaching this step indicates that the media resource failed to load. Take pending
    //    play promises and queue a media element task given the media element to run the dedicated media source failure
    //    steps with the result.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| dedicated_media_source_failure_steps(main_thread, element, &message),
    );

    // 5. Wait for the task queued by the previous step to have executed.
    // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
}

/// The failed with attribute step of the resource selection algorithm of `element`, with `message` for the MediaError.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
pub(super) fn failed_with_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, message: ak::Utf16String) {
    // 6. Failed with attribute: Reaching this step indicates that the media resource failed to load or that the given
    //    URL could not be parsed. Take pending play promises and queue a media element task given the media element to
    //    run the dedicated media source failure steps with the result.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| dedicated_media_source_failure_steps(main_thread, element, &message),
    );

    // 7. Wait for the task queued by the previous step to have executed.
    // AD-HOC: All calls to the failure steps immediately return, so we do not actually need to wait here.
}

fn set_current_src(element: NodeRef, current_src: ak::Utf16String) {
    // SAFETY: This runs on the main thread, and nothing borrows the string.
    drop(unsafe { media_core(&element).current_src.replace(current_src) });
}

/// The value of the attribute `name` of `node`, an element, or the empty string where it has none.
fn attribute_value(main_thread: &mut MainThread<'_>, node: NodeRef, name: usize) -> ak::Utf16String {
    let element = node.read(main_thread).as_element().expect("the node is an element");
    attribute(element, name).map_or_else(ak::Utf16String::default, StringField::to_utf16_string)
}

pub(super) fn end_source_selection(element: NodeRef) {
    let core = media_core(&element);
    core.set(MEDIA_HAS_SOURCE_SELECTION, false);
    core.source_candidate.set(None);
    core.node_before_pointer.set(None);
}

/// https://w3c.github.io/media-source/#mediasource-detach
pub(super) fn detach_attached_media_source(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = media_core(&element);
    let Some(media_source) = core.attached_media_source.get() else {
        return;
    };
    (ops().media_source_detach_from_media_element)(media_source);
    core.attached_media_source.clear();
    update_pending_activity(main_thread, element);
}

/// The first child of `element` that is a source element.
fn first_source_element_child(element: NodeRef) -> Option<NodeRef> {
    let mut child = element.first_child();
    while let Some(node) = child {
        if node.class_id().is_a(NodeClassId::HTMLSourceElement) {
            return Some(node);
        }
        child = node.next_sibling();
    }
    None
}

/// The candidate of the resource selection algorithm of `element`, where it has one.
fn source_candidate(element: &NodeRef) -> Option<NodeRef> {
    // SAFETY: The element keeps its candidate alive.
    unsafe { NodeRef::from_member(&media_core(element).source_candidate) }
}

/// The node after the pointer of the resource selection algorithm of `element`, where that is not the end of the list.
fn node_after_pointer(element: NodeRef) -> Option<NodeRef> {
    // SAFETY: The element keeps the node before its pointer alive.
    match unsafe { NodeRef::from_member(&media_core(&element).node_before_pointer) } {
        Some(node_before_pointer) => node_before_pointer.next_sibling(),
        None => element.first_child(),
    }
}

/// Whether `selection` names the run of the resource selection algorithm of `element` in its children mode that goes
/// on, which a later run of the media element load algorithm replaces.
fn is_current_source_selection(element: &NodeRef, selection: Generation) -> bool {
    let core = media_core(element);
    core.has(MEDIA_HAS_SOURCE_SELECTION) && core.source_selection.current() == selection
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
pub(crate) fn can_play_type(r#type: Utf16StringUnits<'_>) -> MediaSupport {
    // The canPlayType(type) method must:
    // - return the empty string if type is a type that the user agent knows it cannot render or is the type
    //   "application/octet-stream"
    // - return "probably" if the user agent is confident that the type represents a media resource that it can render
    //   if used in with this audio or video element
    // - return "maybe" otherwise. Implementers are encouraged to return "maybe" unless the type can be confidently
    //   established as being supported or not
    // Generally, a user agent should never return "probably" for a type that allows the codecs parameter if that
    // parameter is not present.
    if units_equal_ascii(r#type, "application/octet-stream") {
        return MediaSupport::NotSupported;
    }

    let Some(mime_type) = MimeType::parse(&code_points(r#type)) else {
        return MediaSupport::NotSupported;
    };

    let Ok(media_client) = Client::acquire() else {
        return MediaSupport::NotSupported;
    };
    let codecs_parameter = mime_type
        .parameters()
        .find(|(name, _)| *name == "codecs")
        .map(|(_, codecs)| codecs.to_owned());
    media_client
        .query_file_media_support(mime_type.type_(), mime_type.subtype(), codecs_parameter)
        .support
}

/// The process candidate step of the resource selection algorithm of `element`, and the steps that follow it up to the
/// resource fetch algorithm.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
fn process_candidate(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let candidate = source_candidate(&element).expect("the resource selection algorithm processes a candidate");
    let selection = media_core(&element).source_selection.current();

    // 2. ⌛ Process candidate: If candidate does not have a src attribute, or if its src attribute's value is the empty
    //    string, then end the synchronous section, and jump down to the failed with elements step below.
    let src = attribute_value(main_thread, candidate, ak::fly_string_raw!("src"));
    if src.is_empty() {
        failed_with_elements(main_thread, element, selection);
        return;
    }

    // FIXME: 3: ⌛ If candidate has a media attribute whose value does not match the environment,
    //           then end the synchronous section, and jump down to the failed with elements step below.

    // 4. ⌛ Let urlRecord be the result of encoding-parsing a URL given candidate's src attribute's value, relative to
    //    candidate's node document when the src attribute was last changed.
    let url_record = candidate.document_object().encoding_parse_url(src.as_units());

    // 5. ⌛ If urlRecord is failure, then end the synchronous section, and jump down to the failed with elements step
    //    below.
    let Some(url_record) = url_record else {
        failed_with_elements(main_thread, element, selection);
        return;
    };

    // 6. ⌛ If candidate has a type attribute whose value, when parsed as a MIME type (including any codecs described
    //    by the codecs parameter, for types that define that parameter), represents a type that the user agent knows
    //    it cannot render, then end the synchronous section, and jump down to the failed with elements step below.
    // NB: An empty type attribute names no type, so unlike an unparseable one, it doesn't rule the source out.
    let r#type = attribute_value(main_thread, candidate, ak::fly_string_raw!("type"));
    if !r#type.is_empty() && can_play_type(r#type.as_units()) == MediaSupport::NotSupported {
        failed_with_elements(main_thread, element, selection);
        return;
    }

    // 7. ⌛ Set the currentSrc attribute to the result of applying the URL serializer to urlRecord.
    set_current_src(element, serialized_url(&url_record));

    // 8. End the synchronous section, continuing the remaining steps in parallel.

    // 9. Run the resource fetch algorithm with urlRecord. If that algorithm returns without aborting this one, then
    //    the load failed.
    // NB: The fetch can only fail with the elements while readyState is HAVE_NOTHING. After that, every failure takes
    //     the media data processing steps instead.
    load_url_resource(main_thread, element, url_record, FailureSteps::Elements(selection));
}

/// The failed with elements step of the resource selection algorithm of `element`, for the run of the algorithm that
/// `selection` names.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-algorithm
pub(super) fn failed_with_elements(main_thread: &mut MainThread<'_>, element: NodeRef, selection: Generation) {
    // 9. Failed with elements: If candidate is not null, then queue a media element task given the media element to
    //    fire an event named error at candidate.
    // NB: The steps after this one run in that same task (see the FIXME in continue_after_failure()), so it's queued
    //     even when candidate is null, and checks candidate when it runs.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| {
            // A later load replaced this run of the algorithm, and that run decides what loads now.
            if !is_current_source_selection(&element, selection) {
                return;
            }

            if let Some(candidate) = source_candidate(&element) {
                // NB: This runs script, which can change anything about the element.
                fire_an_event(main_thread, candidate, ak::fly_string_raw!("error"), 0);
            }

            // NB: An error listener that invoked the load algorithm (by setting src, e.g.) aborted this selection.
            if !is_current_source_selection(&element, selection) {
                return;
            }

            // NB: An error listener can also adopt the element into a document that isn't fully active, where nothing
            //     can be fetched. So go on from a task that waits until the element is back in a fully active document.
            if !is_fully_active(element.document()) {
                queue_a_media_element_task(
                    main_thread,
                    element,
                    TaskRetention::KeptUntilNodeDocumentIsFullyActive,
                    move |main_thread, element| {
                        if is_current_source_selection(&element, selection) {
                            continue_after_failure(main_thread, element);
                        }
                    },
                );
                return;
            }

            continue_after_failure(main_thread, element);
        },
    );
}

fn continue_after_failure(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 10. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm until
    //     the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked with ⌛.)
    // FIXME: Also run the next steps within this task, instead of waiting for a stable state.
    //        This seems to match the intent in https://github.com/whatwg/html/issues/2882#issuecomment-1108531815.
    //        Update this if the spec is clarified in regard to this step.

    // NB: Detach the attached MediaSource before the next step, for the same reason as the dedicated media source
    //     failure steps do.
    detach_attached_media_source(main_thread, element);

    // 11. ⌛ Forget the media element's media-resource-specific tracks.
    forget_media_resource_specific_tracks(main_thread, element);

    find_next_candidate(main_thread, element);
}

fn find_next_candidate(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 12. ⌛ Find next candidate: Let candidate be null.
    let mut candidate = None;

    while candidate.is_none() {
        // 13. ⌛ Search loop: If the node after pointer is the end of the list, then jump to the waiting step below.
        let Some(node_after_pointer) = node_after_pointer(element) else {
            waiting(main_thread, element);
            return;
        };

        // 14. ⌛ If the node after pointer is a source element, let candidate be that element.
        candidate = Some(node_after_pointer).filter(|node| node.class_id().is_a(NodeClassId::HTMLSourceElement));

        // 15. ⌛ Advance pointer so that the node before pointer is now the node that was after pointer, and the node
        //     after pointer is the node after the node that used to be after pointer, if any.
        media_core(&element)
            .node_before_pointer
            .set(Some(node_after_pointer.pointer()));

        // 16. ⌛ If candidate is null, jump back to the search loop step. Otherwise, jump back to the process candidate
        //     step.
    }

    media_core(&element)
        .source_candidate
        .set(candidate.map(NodeRef::pointer));
    process_candidate(main_thread, element);
}

fn waiting(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 17. ⌛ Waiting: Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(main_thread, element, NETWORK_NO_SOURCE);

    // 18. ⌛ Set the element's show poster flag to true.
    set_show_poster(main_thread, element, true);

    // 19. ⌛ Queue a media element task given the media element to set the element's delaying-the-load-event flag
    //     to false. This stops delaying the load event.
    // NB: Only if this same wait still goes on when the task runs: Once it ends, the fetch it went on to start
    //     delays the load event, and a later wait queues a task of its own.
    let core = media_core(&element);
    core.source_selection_wait.advance();
    let wait = core.source_selection_wait.current();
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::KeptUntilNodeDocumentIsFullyActive,
        move |main_thread, element| {
            let core = media_core(&element);
            if core.has(MEDIA_HAS_SOURCE_SELECTION)
                && core.has(MEDIA_SOURCE_SELECTION_IS_WAITING)
                && core.source_selection_wait.current() == wait
            {
                set_delaying_the_load_event(main_thread, element, false);
            }
        },
    );

    // 20. End the synchronous section, continuing the remaining steps in parallel.

    // 21. Wait until the node after pointer is a node other than the end of the list. (This step might wait forever.)
    wait_for_next_candidate(main_thread, element);
}

fn wait_for_next_candidate(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NOTE: If there isn't another candidate to check, we implement the "waiting" step by returning until the media
    //       element's children have changed.
    if node_after_pointer(element).is_none() {
        media_core(&element).set(MEDIA_SOURCE_SELECTION_IS_WAITING, true);
        return;
    }

    media_core(&element).set(MEDIA_SOURCE_SELECTION_IS_WAITING, false);

    // FIXME: 22. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm
    //            until the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked
    //            with ⌛.)

    // 23. ⌛ Set the element's delaying-the-load-event flag back to true (this delays the load event again, in case
    //     it hasn't been fired yet).
    set_delaying_the_load_event(main_thread, element, true);

    // 24. ⌛ Set the networkState back to NETWORK_LOADING.
    set_network_state(main_thread, element, NETWORK_LOADING);

    // 25. ⌛ Jump back to the find next candidate step above.
    find_next_candidate(main_thread, element);
}

/// Resumes the resource selection algorithm of `element` where it waits, as its children changed.
pub(super) fn process_next_candidate(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // NB: Nothing is queued while the node document isn't fully active. Once it is, the element calls this again.
    if !media_core(&element).has(MEDIA_SOURCE_SELECTION_IS_WAITING)
        || node_after_pointer(element).is_none()
        || !is_fully_active(element.document())
    {
        return;
    }

    // NB: The pointer itself is still kept in place synchronously, by source_element_child_removed(). Each change
    //     queues a task of its own, and once one task has resumed the selection, the rest find it no longer waiting.
    let selection = media_core(&element).source_selection.current();
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        move |main_thread, element| {
            // A later load replaced this selection, and that selection decides what loads now.
            if is_current_source_selection(&element, selection)
                && media_core(&element).has(MEDIA_SOURCE_SELECTION_IS_WAITING)
                && is_fully_active(element.document())
            {
                wait_for_next_candidate(main_thread, element);
            }
        },
    );
}

/// Keeps the pointer of the resource selection algorithm of `element` in place as `child` is removed from it, or moved
/// out of it, or within it, where `old_previous_sibling` was its previous sibling.
fn source_element_child_removed(element: NodeRef, child: NodeRef, old_previous_sibling: Option<NodeRef>) {
    let core = media_core(&element);
    // If the node before pointer is removed: Let pointer be the point between the node after pointer and the node
    // before the node after pointer. In other words, pointer doesn't move relative to the remaining nodes.
    if core.node_before_pointer.get() == Some(child.pointer()) {
        core.node_before_pointer.set(old_previous_sibling.map(NodeRef::pointer));
    }
}

/// Sets the candidate of the resource selection algorithm of `element` to null where it is `child`, which was removed
/// from the element, or moved out of it.
fn source_element_child_left(element: NodeRef, child: NodeRef) {
    // If candidate is removed from the media element, or moved out of it, then set candidate to null.
    let core = media_core(&element);
    if core.source_candidate.get() == Some(child.pointer()) {
        core.source_candidate.set(None);
    }
}

/// Tells the resource selection algorithm of `element` that a child moved into the element.
pub(crate) fn child_moved_in(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if media_core(&element).has(MEDIA_HAS_SOURCE_SELECTION) {
        process_next_candidate(main_thread, element);
    }
}

/// Tells the resource selection algorithm of `element` that `child` moved out of the element, or within it.
pub(crate) fn child_moved_out(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    child: NodeRef,
    old_previous_sibling: Option<NodeRef>,
) {
    if !media_core(&element).has(MEDIA_HAS_SOURCE_SELECTION) {
        return;
    }
    source_element_child_removed(element, child, old_previous_sibling);
    // NB: A child moved within this element is still in it, so it stays the candidate.
    if child.parent() != Some(element) {
        source_element_child_left(element, child);
    }
    process_next_candidate(main_thread, element);
}

// Where the media data that a playback manager plays comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaybackManagerSource {
    // The resource fetch algorithm in its remote mode.
    Remote,
    // An attached MediaSource.
    MediaSource,
    // A MediaStream.
    MediaStream,
}

pub(super) fn listen_to_playback_manager(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    source: PlaybackManagerSource,
) {
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");

    let weak = WeakNode::new(element);
    playback_manager.set_on_playback_state_change(Some(Rc::new(move || {
        // SAFETY: The event loop runs the callback, or play() or seek() of this module, which take the token.
        unsafe { weak.with_live_for_script(playback_manager_state_changed) };
    })));
    let weak = WeakNode::new(element);
    playback_manager.set_on_seek_decided(Some(Rc::new(move |decision| {
        // SAFETY: The event loop runs the callback, or play() or seek() of this module, which take the token.
        unsafe {
            weak.with_live_for_script(|main_thread, element| {
                seek_decided(main_thread, element, decision == SeekDecision::Seek);
            });
        }
    })));
    let weak = WeakNode::new(element);
    playback_manager.set_on_playback_state_settled_change(Some(Rc::new(move || {
        weak.with_live(|main_thread, element| {
            update_pending_activity(main_thread, element);
        });
    })));

    let buffered_ranges_changed: fn(&mut MayRunScript<'_>, NodeRef) = match source {
        PlaybackManagerSource::Remote => remote_buffered_ranges_changed,
        PlaybackManagerSource::MediaSource => media_source_buffered_ranges_changed,
        PlaybackManagerSource::MediaStream => return,
    };
    let weak = WeakNode::new(element);
    playback_manager.set_on_buffered_ranges_change(Some(Rc::new(move || {
        weak.with_live(|main_thread, element| {
            queue_a_media_element_task(
                main_thread,
                element,
                TaskRetention::DroppedWithDocument,
                buffered_ranges_changed,
            );
        });
    })));
    let weak = WeakNode::new(element);
    playback_manager.set_on_seekable_ranges_change(Some(Rc::new(move || {
        // SAFETY: The event loop runs the callback.
        unsafe {
            weak.with_live_for_script(|main_thread, element| {
                media_controls::seekable_ranges_changed(main_thread, element);
            });
        }
    })));
}

pub(super) fn listen_for_playback_manager_errors(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    let weak = WeakNode::new(element);
    playback_manager.set_on_error(Some(Rc::new(move |error| {
        // SAFETY: The event loop runs the callback.
        unsafe {
            weak.with_live_for_script(|main_thread, element| {
                handle_playback_manager_error(main_thread, element, ak::Utf16String::from_utf8(error.description()));
            });
        }
    })));
}

fn playback_manager_state_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // NB: Queue the readyState update as a task so that it will never run before the durationchange and loadedmetadata
    //     events are fired. This ensures that readyState has a deterministic value in those events.
    queue_a_media_element_task(
        main_thread,
        element,
        TaskRetention::DroppedWithDocument,
        |main_thread, element| {
            if media_core(&element).ready_state.get() >= HAVE_METADATA {
                update_ready_state(main_thread, element);
            }
        },
    );

    let state = playback_manager_state(main_thread, element);
    if media_core(&element).has(MEDIA_SEEKING)
        && !matches!(state, PlaybackState::BeginningSeek | PlaybackState::Seeking)
    {
        finish_seeking_element(main_thread, element);
    }

    start_or_stop_playback_position_update_timer(main_thread, element);

    if state == PlaybackState::Ended && media_core(&element).error_code.get() == MEDIA_ERROR_NONE {
        upon_current_playback_position_possibly_changed(main_thread, element);
        reached_end_of_media_playback(main_thread, element);
    }

    upon_has_ended_playback_possibly_changed(main_thread, element);
}

/// Has the playback manager of `element`, if any, report how it decodes and plays the media to its controls, or stops
/// it.
pub(super) fn report_playback_debug_info(main_thread: &mut MainThread<'_>, element: NodeRef, reports: bool) {
    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return;
    };
    if !reports {
        playback_manager.set_debug_info_reporter(None);
        return;
    }
    let weak = WeakNode::new(element);
    playback_manager.set_debug_info_reporter(Some(Rc::new(move || {
        // SAFETY: The event loop runs the callback.
        unsafe { weak.with_live_for_script(media_controls::debug_info_reported) };
    })));
}

/// The group that the sound of the page of `document` plays in.
fn audio_playback_group_of_page(document: NodeRef) -> PlaybackGroupId {
    // SAFETY: The document is live.
    PlaybackGroupId::new(unsafe { web_html_audio_playback_group_of_page(document) })
}

/// Gives `element` a new playback manager, in place of the one it may have had.
pub(super) fn replace_playback_manager(_: &mut MainThread<'_>, element: NodeRef, mode: PlaybackMode) {
    let playback_manager = RemotePlaybackManager::create(audio_playback_group_of_page(element.document()), mode);
    let core = media_core(&element);
    core.playback_manager.clear();
    core.playback_manager.0.set(Some(playback_manager));
    core.playback_manager_generation
        .set(core.playback_manager_generation.get().wrapping_add(1));
}

/// Drops the latest report of the playback manager of `element`, if any.
pub(super) fn clear_latest_playback_debug_info(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if let Some(playback_manager) = playback_manager(main_thread, element) {
        playback_manager.clear_latest_debug_info();
    }
}

// Stops handing any changes but its duration and errors of the playback manager, if any, to the element whose core
// `core` is, as the element is finalized.
fn stop_listening_to_playback_manager(core: &MediaCore) {
    if let Some(playback_manager) = core.playback_manager.get() {
        playback_manager.set_on_playback_state_change(None);
        playback_manager.set_on_seek_decided(None);
        playback_manager.set_on_playback_state_settled_change(None);
        playback_manager.set_on_buffered_ranges_change(None);
        playback_manager.set_on_seekable_ranges_change(None);
    }
}

// Lets go of the playback of the element whose core `core` is, as the element is finalized.
fn release_playback(core: &MediaCore) {
    // NB: The playback manager goes after the playback of a MediaStream, which hands it media, and before the stream of
    //     a remote fetch, which feeds it.
    if let Some(state) = core.state.get() {
        drop(state.media_stream_playback.take());
    }
    core.playback_manager.clear();
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
pub(crate) fn pause(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. If the media element's networkState attribute has the value NETWORK_EMPTY, invoke the media element's
    //    resource selection algorithm.
    if media_core(&element).network_state.get() == NETWORK_EMPTY {
        select_resource(main_thread, element);
    }

    // 2. Run the internal pause steps for the media element.
    pause_element(main_thread, element);
}

fn dispatch_time_update_event(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let core = media_core(&element);
    core.set(MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER, true);
    core.last_time_update_event_time_ns
        .set(MonotonicTime::now().nanoseconds());
    fire_media_event(main_thread, element, ak::fly_string_raw!("timeupdate"));
    core.set(MEDIA_RUNNING_TIME_UPDATE_EVENT_HANDLER, false);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
pub(crate) fn fast_seek(main_thread: &mut MayRunScript<'_>, element: NodeRef, time: f64) {
    // NB: Any calls to the fastSeek() method on a HTMLMediaElement whose provider is a MediaStream must be ignored.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    if media_core(&element).has_media_stream_provider() {
        return;
    }

    // The fastSeek(time) method must seek to the time given by time, with the approximate-for-speed flag set.
    seek_element(main_thread, element, time, SeekMode::ApproximateForSpeed);
}

/// Sets the current time of `element` to `time` as the media controls do, which keeps the loop attribute from seeking
/// back to the start while it stays paused.
pub(super) fn seek_from_media_controls(main_thread: &mut MayRunScript<'_>, element: NodeRef, time: f64) {
    set_current_time(main_thread, element, time);
    media_core(&element).set(MEDIA_PREVENT_NEXT_LOOP_WHILE_PAUSED, true);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_update_ended_attribute(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    update_ended_attribute(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
pub(crate) fn load(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> MediaException {
    // When the load() method on a media element is invoked, the user agent must run the media element load algorithm.
    let exception = load_element(main_thread, element);
    if exception != MediaException::None {
        return exception;
    }

    // INTEROP: This is not specified, but matches Chromium and Firefox. An explicit load() call requests that the
    //          pending resource selection start fetching even if preload=none.
    media_core(&element).set(MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT, true);
    MediaException::None
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn set_src_object(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    kind: MediaProviderKind,
    object: Option<InterfaceObjectRef>,
) -> MediaException {
    // On setting, it must set the element's assigned media provider object to the new value,
    let core = media_core(&element);
    match object {
        Some(object) => core.assigned_media_provider_object.set(object),
        None => core.assigned_media_provider_object.clear(),
    }
    core.assigned_media_provider_object_kind.set(kind);

    // and then invoke the element's media element load algorithm.
    load_element(main_thread, element)
}
