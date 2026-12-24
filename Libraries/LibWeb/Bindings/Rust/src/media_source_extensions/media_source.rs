/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaSource, https://w3c.github.io/media-source/#mediasource
//!
//! The media element stays in C++, so a MediaSource reaches the element it is attached to through the
//! web_media_source_* hooks.

use core::cell::Cell;
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use ak::character_types::is_ascii_space;
use ak::time::Duration;
use libjs_rust::api::{Gc, GcRefCell, Realm, Throw, ThrowCompletionOr, Trace, Value, Vm};
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::parse_codec_parameters_string;
use libmedia_rust::media_source_extensions::byte_stream_formats::{
    isobmff_byte_stream_supports_codec, webm_byte_stream_supports_codec,
};
use libmedia_rust::time_ranges::Range;
use libmedia_rust::track_type::TrackType;
use libmediaclient_rust::client::Client;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;
use libweb_rust::dom::bindings::{MediaNumber, MediaObject, OnMainThreadByContract, media_number, media_object};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::media_element_playback_manager;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::conversions::ToJs;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_if_abi, cell_into_abi};
use crate::bindings::promise::{pending_steps, run_pending_steps};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::clipboard::clipboard::string_to_code_points;
use crate::dom::event::Event;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::text_track::{TextTrack, TextTrackMode};
use crate::html::text_track_list::TextTrackList;
use crate::html::track_event::{VideoTrackOrAudioTrackOrTextTrack, create_track_event};
use crate::html::video_track_list::VideoTrackList;
use crate::media_source_extensions::managed_media_source::ManagedMediaSource;
use crate::media_source_extensions::source_buffer::{AnySourceBuffer, SourceBuffer};
use crate::media_source_extensions::source_buffer_list::SourceBufferList;
use crate::webidl::quota_exceeded_error;

/// The kinds of the lists of tracks of a media element, as MediaSourceExtensions/MediaSource.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrackListKind {
    Audio,
    Video,
    Text,
}

/// The media data processing steps of the resource fetch algorithm that the end of stream algorithm runs, as
/// HTMLMediaElement::MediaSourceFailureSteps numbers them.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaSourceFailureSteps {
    MediaDataCannotBeFetched,
    ConnectionInterrupted,
    UnsupportedFormat,
    MediaDataIsCorrupted,
}

unsafe extern "C" {
    fn web_media_source_media_element_duration_changed(
        media_element: *mut c_void,
        new_duration: f64,
        playback_position_before_the_change: f64,
    );
    fn web_media_source_queue_a_media_source_task(
        media_element: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    pub(crate) fn web_media_source_media_element_has_error(media_element: *mut c_void) -> bool;
    pub(crate) fn web_media_source_media_element_update_ready_state(media_element: *mut c_void);
    pub(crate) fn web_media_source_media_element_metadata_available(media_element: *mut c_void);
    fn web_media_source_media_element_ready_state_is_have_nothing(media_element: *mut c_void) -> bool;
    fn web_media_source_queue_media_element_failure_steps(
        media_element: *mut c_void,
        failure_steps: MediaSourceFailureSteps,
    );
    pub(crate) fn web_media_source_media_element_add_track(
        media_element: *mut c_void,
        kind: TrackListKind,
        track: *mut c_void,
    );
    fn web_media_source_media_element_remove_track(media_element: *mut c_void, kind: TrackListKind, track: *mut c_void);
    pub(crate) fn web_media_source_queue_media_element_track_event(
        media_element: *mut c_void,
        kind: TrackListKind,
        added: bool,
        track: *mut c_void,
    );
    fn web_html_media_element_queue_track_list_change_event(media_element: *mut c_void, list: *mut c_void);
}

// https://w3c.github.io/media-source/#dom-readystate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadyState {
    Closed,
    Open,
    Ended,
}

// https://w3c.github.io/media-source/#dom-endofstreamerror
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndOfStreamError {
    Network,
    Decode,
}

/// An object of MediaSource or of ManagedMediaSource, which inherits from it.
#[derive(Clone, Copy, Trace)]
pub(crate) enum AnyMediaSource {
    MediaSource(Ref<MediaSource>),
    ManagedMediaSource(Ref<ManagedMediaSource>),
}

impl Deref for AnyMediaSource {
    type Target = MediaSource;

    fn deref(&self) -> &MediaSource {
        match self {
            Self::MediaSource(media_source) => media_source,
            Self::ManagedMediaSource(media_source) => {
                let media_source: &ManagedMediaSource = media_source;
                media_source.parent()
            }
        }
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl ToJs for AnyMediaSource {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        match self {
            Self::MediaSource(media_source) => media_source.to_js(cx),
            Self::ManagedMediaSource(media_source) => media_source.to_js(cx),
        }
    }
}

impl AnyMediaSource {
    /// The cell of the object, as LibWeb's C++ code holds it.
    pub(crate) fn cell_into_abi(self) -> *mut c_void {
        match self {
            Self::MediaSource(media_source) => cell_into_abi(media_source),
            Self::ManagedMediaSource(media_source) => cell_into_abi(media_source),
        }
    }

    pub(crate) fn is_same_object(&self, other: &AnyMediaSource) -> bool {
        self.cell_into_abi() == other.cell_into_abi()
    }

    /// The object whose cell C++ holds, a MediaSource or a ManagedMediaSource.
    ///
    /// # Safety
    ///
    /// `cell` must be the live cell of a MediaSource or of a ManagedMediaSource.
    pub(crate) unsafe fn from_abi(cell: *mut c_void) -> Self {
        // SAFETY: The caller passes the live cell of a MediaSource or of a ManagedMediaSource.
        if let Some(media_source) = unsafe { cell_if_abi::<MediaSource>(cell) } {
            return Self::MediaSource(media_source);
        }
        // SAFETY: As above.
        Self::ManagedMediaSource(
            unsafe { cell_if_abi::<ManagedMediaSource>(cell) }.expect("C++ passes the cell of a MediaSource"),
        )
    }
}

/// The MediaSource that is attached to the media element, if any.
pub(crate) fn attached_media_source(media_element: *mut c_void) -> Option<AnyMediaSource> {
    // SAFETY: The media element is live, and the bindings run on the main thread.
    let media_source = unsafe {
        media_object(
            OnMainThreadByContract::new(),
            &*media_element.cast::<NodeCell>(),
            MediaObject::AttachedMediaSource,
        )
    };
    // SAFETY: The object is the live cell of a MediaSource.
    media_source.map(|media_source| unsafe { AnyMediaSource::from_abi(media_source.as_ptr()) })
}

pub(crate) fn codecs_parameter_of(mime_type: &MimeType) -> Option<&str> {
    mime_type
        .parameters()
        .find(|(name, _)| *name == "codecs")
        .map(|(_, value)| value)
}

// https://w3c.github.io/media-source/#dom-mediasource-istypesupported
pub(crate) fn mime_type_is_supported_in_a_byte_stream(mime_type: &MimeType) -> bool {
    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    if mime_type.type_() != "video" && mime_type.type_() != "audio" {
        return false;
    }

    let supports_codec: fn(&str, CodecID) -> bool = match mime_type.subtype() {
        "webm" => webm_byte_stream_supports_codec,
        "mp4" => isobmff_byte_stream_supports_codec,
        // NB: A subtype that no byte stream format handles is the media subtype half of the step above.
        _ => return false,
    };

    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    let Some(codecs) = codecs_parameter_of(mime_type) else {
        return false;
    };

    let mut codec_strings: Vec<&str> = Vec::new();
    if !codecs.is_empty() {
        codec_strings = codecs.split(',').collect();
    }
    if codec_strings.is_empty() {
        return false;
    }

    for codec_string in codec_strings {
        let codec_string = codec_string.trim_matches(|character: char| is_ascii_space(character));
        let Some(codec) = parse_codec_parameters_string(codec_string) else {
            return false;
        };

        // AD-HOC: An underspecified codec string names a family rather than a specific codec, so we cannot confirm
        //         support in this case.
        if !codec.is_fully_specified() {
            return false;
        }

        if mime_type.type_() == "audio" && track_type_from_codec_id(codec.codec_id()) != TrackType::Audio {
            return false;
        }

        if !supports_codec(codec_string, codec.codec_id()) {
            return false;
        }
    }

    // NB: Steps 4 and 5 also ask whether the codecs can be decoded, which the caller answers.
    true
}

/// Whether the user agent supports the type, https://w3c.github.io/media-source/#dom-mediasource-istypesupported
pub(crate) fn type_is_supported(r#type: &Utf16String) -> bool {
    // 1. If type is an empty string, then return false.
    if r#type.is_empty() {
        return false;
    }

    // 2. If type does not contain a valid MIME type string, then return false.
    let Some(mime_type) = MimeType::parse(&string_to_code_points(r#type)) else {
        return false;
    };

    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    if !mime_type_is_supported_in_a_byte_stream(&mime_type) {
        return false;
    }

    let Ok(media_client) = Client::acquire() else {
        return false;
    };
    if media_client
        .query_decoder_capabilities(codecs_parameter_of(&mime_type).unwrap_or_default())
        .is_none()
    {
        return false;
    }

    // 6. Return true.
    true
}

/// The playback manager of the media element, which has one while a media source is attached to it.
pub(crate) fn playback_manager_of(media_element: *mut c_void) -> Rc<RemotePlaybackManager> {
    // SAFETY: The media element is live, and the bindings run on the main thread.
    unsafe { media_element_playback_manager(OnMainThreadByContract::new(), &*media_element.cast::<NodeCell>()) }
        .expect("the media element has a playback manager while a media source is attached to it")
}

fn set_live_seekable_range_of_media_element(media_element: *mut c_void, range: Option<(f64, f64)>) {
    let range = range.map(|(start, end)| Range {
        start: Duration::from_seconds_f64(start),
        end: Duration::from_seconds_f64(end),
    });
    playback_manager_of(media_element).set_live_seekable_range(range);
}

/// The list of tracks of the kind of the media element.
pub(crate) fn media_element_track_list(media_element: *mut c_void, kind: TrackListKind) -> *mut c_void {
    let list = match kind {
        TrackListKind::Audio => MediaObject::AudioTracks,
        TrackListKind::Video => MediaObject::VideoTracks,
        TrackListKind::Text => MediaObject::TextTracks,
    };
    // SAFETY: The media element is live, and the bindings run on the main thread.
    unsafe { media_object(OnMainThreadByContract::new(), &*media_element.cast::<NodeCell>(), list) }
        .expect("a media element has its lists of tracks once it is created")
        .as_ptr()
}

// https://w3c.github.io/media-source/#dom-mediasource
#[derive(Trace)]
pub(crate) struct MediaSource {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// The object that this is, as a MediaSource or a ManagedMediaSource.
    this: Cell<Option<AnyMediaSource>>,

    // https://w3c.github.io/media-source/#dom-mediasource-readystate
    #[gc(untraced = "an enum holds no cells")]
    ready_state: Cell<ReadyState>,
    // https://w3c.github.io/media-source/#dfn-has-ever-been-attached
    has_ever_been_attached: Cell<bool>,
    media_element_assigned_to: GcRefCell<Option<CppCell>>,

    // https://w3c.github.io/media-source/#dom-mediasource-sourcebuffers
    source_buffers: Ref<SourceBufferList>,
    // https://w3c.github.io/media-source/#dom-mediasource-activesourcebuffers
    active_source_buffers: Ref<SourceBufferList>,

    // https://w3c.github.io/media-source/#dom-mediasource-duration
    duration: Cell<f64>,

    // https://w3c.github.io/media-source/#dfn-live-seekable-range
    // NB: The one range [[live seekable range]] holds, if any. The media element's playback manager gets a copy of it
    //     whenever this MediaSource opens, since it computes the seekable ranges.
    live_seekable_range: Cell<Option<(f64, f64)>>,

    next_track_id: Cell<u64>,
}

impl Wrappable for MediaSource {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for MediaSource {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl MediaSource {
    /// What a new MediaSource or ManagedMediaSource in the realm is as a MediaSource. The caller sets the owner of the
    /// event target and the object with set_this().
    pub(crate) fn new(vm: &Vm, realm: Gc<Realm>) -> Self {
        Self {
            event_target: CppEventTarget::new(),
            realm,
            this: Cell::new(None),
            ready_state: Cell::new(ReadyState::Closed),
            has_ever_been_attached: Cell::new(false),
            media_element_assigned_to: GcRefCell::new(None),
            source_buffers: SourceBufferList::create(vm, realm),
            active_source_buffers: SourceBufferList::create(vm, realm),
            duration: Cell::new(f64::NAN),
            live_seekable_range: Cell::new(None),
            next_track_id: Cell::new(1),
        }
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn set_this(&self, this: AnyMediaSource) {
        self.this.set(Some(this));
    }

    fn this(&self) -> AnyMediaSource {
        self.this.get().expect("a MediaSource knows itself once created")
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    // https://w3c.github.io/media-source/#dom-mediasource-constructor
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        let media_source = allocate(cx.vm(), |_| Self::new(cx.vm(), cx.realm()));
        media_source.event_target.set_owner(media_source);
        media_source.set_this(AnyMediaSource::MediaSource(media_source));
        Ok(media_source)
    }

    /// The media element this is assigned to, as a pointer that is null if there is none.
    pub(crate) fn media_element_ptr(&self) -> *mut c_void {
        self.media_element_assigned_to
            .borrow()
            .as_ref()
            .map_or(core::ptr::null_mut(), CppCell::as_ptr)
    }

    fn can_create_source_buffer(&self) -> bool {
        let media_element = self.media_element_ptr();
        if media_element.is_null() {
            return true;
        }
        // SAFETY: The media element is live, and the bindings run on the main thread.
        unsafe { media_element_playback_manager(OnMainThreadByContract::new(), &*media_element.cast::<NodeCell>()) }
            .is_none_or(|playback_manager| playback_manager.can_create_source_buffer())
    }

    /// The media element this is assigned to, which an attached MediaSource has.
    pub(crate) fn media_element(&self) -> *mut c_void {
        let media_element = self.media_element_ptr();
        assert!(
            !media_element.is_null(),
            "the MediaSource is attached to a media element"
        );
        media_element
    }

    pub(crate) fn queue_a_media_source_task<C: Trace + Clone + 'static>(
        &self,
        vm: &Vm,
        captures: C,
        steps: fn(&Vm, C),
    ) {
        // FIXME: The MSE spec does not say what task source to use for its tasks. Should this use the media element's
        //        task source? We may not have access to it if we're in a worker.
        let cell = pending_steps(vm, captures, steps);
        // SAFETY: The media element, if any, and the cell are live.
        unsafe {
            web_media_source_queue_a_media_source_task(self.media_element_ptr(), cell, run_pending_steps);
        }
    }

    /// Queues a task to fire an event named the name at the target, an object of this MediaSource.
    pub(crate) fn queue_a_task_to_fire_an_event(&self, vm: &Vm, target: &CppEventTarget, name: &'static str) {
        self.queue_a_media_source_task(vm, (target.clone(), self.realm, name), |_, (target, realm, name)| {
            target.dispatch_event(Event::create(realm, name, false, false, false));
        });
    }

    /// Queues a task to fire a TrackEvent named the name at the list of a SourceBuffer of this MediaSource.
    fn queue_a_task_to_fire_a_track_event(
        &self,
        vm: &Vm,
        list: &CppEventTarget,
        name: &'static str,
        track: VideoTrackOrAudioTrackOrTextTrack,
    ) {
        self.queue_a_media_source_task(
            vm,
            (list.clone(), self.realm, name, track),
            |vm, (list, realm, name, track)| {
                list.dispatch_event(create_track_event(vm, realm, name, track));
            },
        );
    }

    pub(crate) fn queue_addtrack_event(
        &self,
        vm: &Vm,
        list: &CppEventTarget,
        track: VideoTrackOrAudioTrackOrTextTrack,
    ) {
        self.queue_a_task_to_fire_a_track_event(vm, list, "addtrack", track);
    }

    pub(crate) fn ready_state_value(&self) -> ReadyState {
        self.ready_state.get()
    }

    pub(crate) fn source_buffers_list(&self) -> Ref<SourceBufferList> {
        self.source_buffers
    }

    pub(crate) fn active_source_buffers_list(&self) -> Ref<SourceBufferList> {
        self.active_source_buffers
    }

    pub(crate) fn next_track_id(&self) -> Utf16String {
        let id = self.next_track_id.get();
        self.next_track_id.set(id + 1);
        Utf16String::from_utf8(&id.to_string())
    }

    pub(crate) fn set_ready_state_to_open_and_fire_sourceopen_event(&self, vm: &Vm) {
        self.ready_state.set(ReadyState::Open);

        // NB: [[live seekable range]] outlives an attachment, so a MediaSource attached again hands it to its new media
        //     element's playback manager.
        let media_element = self.media_element_ptr();
        if let Some((start, end)) = self.live_seekable_range.get()
            && !media_element.is_null()
        {
            set_live_seekable_range_of_media_element(media_element, Some((start, end)));
        }

        // AD-HOC: Notify all demuxers that we have new data coming in and cannot consider the end of the buffer to be
        //         the end of the stream.
        for source_buffer in self.source_buffers.buffers().iter() {
            source_buffer.set_reached_end_of_stream(false);
        }

        self.queue_a_task_to_fire_an_event(vm, &self.event_target, "sourceopen");
    }

    // https://w3c.github.io/media-source/#mediasource-detach
    fn detach_from_media_element(&self, vm: &Vm) {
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
        self.ready_state.set(ReadyState::Closed);

        // FIXME: 4. If this is a ManagedMediaSource and its streaming attribute is true, then run the following steps:
        //           1. Set streaming attribute to false.
        //           2. Queue a task to fire an event named endstreaming at the ManagedMediaSource.

        // 5. Update duration to NaN.
        self.duration.set(f64::NAN);

        // AD-HOC: Abort the buffer-append algorithm of every SourceBuffer removed below. The spec steps (copied in below)
        //         don't say to do that, but other engines implement them by running the removeSourceBuffer() steps on every
        //         SourceBuffer — and those steps abort the buffer-append algorithm when the updating attribute is true.
        //         Without this, a buffer-append task queued before detaching would still run afterwards — against a media
        //         element that the media element load algorithm has reset.
        //         https://github.com/w3c/media-source/issues/378
        for source_buffer in self.source_buffers.buffers().iter() {
            source_buffer.abort_if_updating(vm);
        }

        // 6. Remove all the SourceBuffer objects from activeSourceBuffers.
        self.active_source_buffers.remove_all_buffers(vm);

        // 7. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers.
        self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "removesourcebuffer");

        // 8. Remove all the SourceBuffer objects from sourceBuffers.
        self.source_buffers.remove_all_buffers(vm);

        // 9. Queue a task to fire an event named removesourcebuffer at sourceBuffers.
        self.queue_a_task_to_fire_an_event(vm, self.source_buffers.event_target(), "removesourcebuffer");

        // 10. Queue a task to fire an event named sourceclose at the MediaSource.
        self.queue_a_task_to_fire_an_event(vm, &self.event_target, "sourceclose");

        // AD-HOC: Sever the media element assignment that was established when this MediaSource was attached.
        *self.media_element_assigned_to.borrow_mut(vm) = None;
    }

    // https://w3c.github.io/media-source/#active-source-buffer-changes
    pub(crate) fn selected_video_track_changed(
        &self,
        vm: &Vm,
        previously_selected_track_source_buffer: Option<Ref<SourceBuffer>>,
        newly_selected_track_source_buffer: Option<Ref<SourceBuffer>>,
    ) {
        // If the selected video track changes, then run the following steps:
        // 1. If the SourceBuffer associated with the previously selected video track is not associated with any other
        //    enabled tracks, run the following steps:
        if let Some(previously_selected_track_source_buffer) = previously_selected_track_source_buffer
            && self
                .active_source_buffers
                .contains(&previously_selected_track_source_buffer)
            && !previously_selected_track_source_buffer.is_associated_with_an_enabled_or_selected_track()
        {
            // 1. Remove the SourceBuffer from activeSourceBuffers.
            self.active_source_buffers
                .remove(vm, &previously_selected_track_source_buffer);

            // 2. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers
            self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "removesourcebuffer");
        }

        // 2. If the SourceBuffer associated with the newly selected video track is not already in activeSourceBuffers,
        //    run the following steps:
        if let Some(newly_selected_track_source_buffer) = newly_selected_track_source_buffer
            && !self.active_source_buffers.contains(&newly_selected_track_source_buffer)
        {
            // 1. Add the SourceBuffer to activeSourceBuffers.
            self.active_source_buffers
                .insert_in_order_of(vm, newly_selected_track_source_buffer, &self.source_buffers);

            // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers
            self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "addsourcebuffer");
        }
    }

    // https://w3c.github.io/media-source/#active-source-buffer-changes
    pub(crate) fn audio_track_enabled_changed(&self, vm: &Vm, source_buffer: Ref<SourceBuffer>, enabled: bool) {
        // If an audio track becomes disabled and the SourceBuffer associated with this track is not associated with any
        // other enabled or selected track, then run the following steps:
        if !enabled
            && self.active_source_buffers.contains(&source_buffer)
            && !source_buffer.is_associated_with_an_enabled_or_selected_track()
        {
            // 1. Remove the SourceBuffer associated with the audio track from activeSourceBuffers
            self.active_source_buffers.remove(vm, &source_buffer);

            // 2. Queue a task to fire an event named removesourcebuffer at activeSourceBuffers
            self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "removesourcebuffer");
        }

        // If an audio track becomes enabled and the SourceBuffer associated with this track is not already in
        // activeSourceBuffers, then run the following steps:
        if enabled && !self.active_source_buffers.contains(&source_buffer) {
            // 1. Add the SourceBuffer associated with the audio track to activeSourceBuffers
            self.active_source_buffers
                .insert_in_order_of(vm, source_buffer, &self.source_buffers);

            // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers
            self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "addsourcebuffer");
        }
    }

    // https://w3c.github.io/media-source/#dom-mediasource-sourcebuffers
    pub(crate) fn source_buffers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SourceBufferList>> {
        Ok(self.source_buffers)
    }

    // https://w3c.github.io/media-source/#dom-mediasource-activesourcebuffers
    pub(crate) fn active_source_buffers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SourceBufferList>> {
        Ok(self.active_source_buffers)
    }

    // https://w3c.github.io/media-source/#dom-mediasource-readystate
    pub(crate) fn ready_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ReadyState> {
        Ok(self.ready_state.get())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-canconstructindedicatedworker
    pub(crate) fn can_construct_in_dedicated_worker(_: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(false)
    }

    // https://w3c.github.io/media-source/#addsourcebuffer-method
    pub(crate) fn add_source_buffer(
        &self,
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
    ) -> WebIdlResult<Ref<SourceBuffer>> {
        let vm = cx.vm();

        // 1. If type is an empty string then throw a TypeError exception and abort these steps.
        if r#type.is_empty() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"SourceBuffer type must not be empty",
            )));
        }

        // 2. If type contains a MIME type that is not supported or contains a MIME type that is not
        //    supported with the types specified for the other SourceBuffer objects in sourceBuffers,
        //    then throw a NotSupportedError exception and abort these steps.
        if !type_is_supported(&r#type) {
            return Err(dom_exception("NotSupportedError", "Unsupported MIME type"));
        }

        // 3. If the user agent can't handle any more SourceBuffer objects or if creating a SourceBuffer based on type
        //    would result in an unsupported SourceBuffer configuration, then throw a QuotaExceededError exception and
        //    abort these steps.
        // FIXME: Check whether type would result in an unsupported SourceBuffer configuration.
        if !self.can_create_source_buffer() {
            let message = Utf16String::from_ascii(b"Too many SourceBuffers");
            return Err(Throw::new(Value::from_object(quota_exceeded_error::create(cx.realm(), message))).into());
        }

        // 4. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception and abort these steps.
        if self.ready_state.get() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 5. Let buffer be a new instance of a ManagedSourceBuffer if this is a ManagedMediaSource, or
        //    a SourceBuffer otherwise, with their respective associated resources.
        let buffer = SourceBuffer::create(vm, self.this());
        buffer.set_content_type(&r#type);

        // FIXME: 6. Set buffer's [[generate timestamps flag]] to the value in the "Generate Timestamps Flag"
        //           column of the Media Source Extensions™ Byte Stream Format Registry entry that is
        //           associated with type.
        // FIXME: 7. If buffer's [[generate timestamps flag]] is true, set buffer's mode to "sequence".
        //           Otherwise, set buffer's mode to "segments".
        // 8. Append buffer to this's sourceBuffers.
        self.source_buffers.append(vm, buffer);

        // 9. Queue a task to fire an event named addsourcebuffer at this's sourceBuffers.
        self.queue_a_task_to_fire_an_event(vm, self.source_buffers.event_target(), "addsourcebuffer");

        // 10. Return buffer.
        Ok(buffer)
    }

    /// Queues the events of removing the track from the list of a SourceBuffer, a task to fire removetrack and, if the
    /// track was active, one to fire change.
    fn queue_track_removal_events_at_source_buffer_list(
        &self,
        vm: &Vm,
        list: &CppEventTarget,
        track: VideoTrackOrAudioTrackOrTextTrack,
        track_was_active: bool,
    ) {
        self.queue_a_task_to_fire_a_track_event(vm, list, "removetrack", track);
        if track_was_active {
            self.queue_a_task_to_fire_an_event(vm, list, "change");
        }
    }

    /// Queues the events of removing the track from the list of the media element, as above, in media element tasks.
    fn queue_track_removal_events_at_media_element_list(
        media_element: *mut c_void,
        kind: TrackListKind,
        track: *mut c_void,
        track_was_active: bool,
    ) {
        // SAFETY: The media element and the track are live.
        unsafe { web_media_source_queue_media_element_track_event(media_element, kind, false, track) };
        if !track_was_active {
            return;
        }
        let list = media_element_track_list(media_element, kind);
        // SAFETY: The cell is the live cell of a list of the kind.
        let list_event_target = match kind {
            TrackListKind::Audio => unsafe { InterfaceCell::from_raw(list) }
                .implementation::<AudioTrackList>()
                .event_target()
                .as_ptr(),
            TrackListKind::Video => unsafe { InterfaceCell::from_raw(list) }
                .implementation::<VideoTrackList>()
                .event_target()
                .as_ptr(),
            TrackListKind::Text => unsafe { InterfaceCell::from_raw(list) }
                .implementation::<TextTrackList>()
                .event_target()
                .as_ptr(),
        };
        // SAFETY: The media element and the list are live.
        unsafe { web_html_media_element_queue_track_list_change_event(media_element, list_event_target) };
    }

    // https://w3c.github.io/media-source/#dom-mediasource-removesourcebuffer
    pub(crate) fn remove_source_buffer(
        &self,
        cx: &BrandedCallContext<'_>,
        source_buffer: AnySourceBuffer,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. If sourceBuffer specifies an object that is not in sourceBuffers then throw a NotFoundError exception and
        //    abort these steps.
        let Some(source_buffer) = self.source_buffers.find(&source_buffer) else {
            return Err(dom_exception(
                "NotFoundError",
                "SourceBuffer is not in this MediaSource",
            ));
        };

        // 2. If the sourceBuffer.updating attribute equals true, then run the following steps:
        // NB: abort_if_updating() runs these steps.
        source_buffer.abort_if_updating(vm);

        // 3. Run the appropriate steps from the following list:
        //    If the MediaSource was constructed in a Window:
        // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
        //        DedicatedWorkerGlobalScope.
        //        1. Let SourceBuffer audioTracks list equal the AudioTrackList object returned by
        //           sourceBuffer.audioTracks.
        let source_buffer_audio_tracks = source_buffer.audio_tracks_list();

        //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
        let media_element = self.media_element();

        //        3. Let HTMLMediaElement audioTracks list equal the AudioTrackList object returned by the audioTracks
        //           attribute on media element.
        // NB: The media element's list is used through the media element below.

        //        4. For each audio track in the SourceBuffer audioTracks list, run the following steps:
        loop {
            let Some(audio_track) = source_buffer_audio_tracks.audio_tracks().first().copied() else {
                break;
            };
            let audio_track_was_enabled = audio_track.enabled_value();

            // 1. Set the sourceBuffer attribute on audio track to null.
            audio_track.base().set_source_buffer(None);

            // 2. Remove audio track from the SourceBuffer audioTracks list.
            source_buffer_audio_tracks.remove_track(vm, audio_track);
            // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to audio track, at the SourceBuffer audioTracks
            //       list. If the enabled attribute on audio track was true at the beginning of this removal step, then
            //       this should also trigger AudioTrackList [HTML] logic to queue a task to fire an event named change at
            //       the SourceBuffer audioTracks list.
            self.queue_track_removal_events_at_source_buffer_list(
                vm,
                source_buffer_audio_tracks.event_target(),
                VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
                audio_track_was_enabled,
            );

            // 3. Remove audio track from the HTMLMediaElement audioTracks list.
            // SAFETY: The media element and the track are live.
            unsafe {
                web_media_source_media_element_remove_track(
                    media_element,
                    TrackListKind::Audio,
                    cell_into_abi(audio_track),
                );
            }
            // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to audio track, at the HTMLMediaElement
            //       audioTracks list. If the enabled attribute on audio track was true at the beginning of this removal
            //       step, then this should also trigger AudioTrackList [HTML] logic to queue a task to fire an event
            //       named change at the HTMLMediaElement audioTracks list.
            Self::queue_track_removal_events_at_media_element_list(
                media_element,
                TrackListKind::Audio,
                cell_into_abi(audio_track),
                audio_track_was_enabled,
            );
        }

        // 4. Run the appropriate steps from the following list:
        //    If the MediaSource was constructed in a Window:
        // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
        //        DedicatedWorkerGlobalScope.
        //        1. Let SourceBuffer videoTracks list equal the VideoTrackList object returned by
        //           sourceBuffer.videoTracks.
        let source_buffer_video_tracks = source_buffer.video_tracks_list();

        //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
        // NB: The media element from step 3.2 is reused.
        //        3. Let HTMLMediaElement videoTracks list equal the VideoTrackList object returned by the videoTracks
        //           attribute on media element.
        // NB: The media element's list is used through the media element below.

        //        4. For each video track in the SourceBuffer videoTracks list, run the following steps:
        loop {
            let Some(video_track) = source_buffer_video_tracks.video_tracks().first().copied() else {
                break;
            };
            let video_track_was_selected = video_track.selected_value();

            // 1. Set the sourceBuffer attribute on video track to null.
            video_track.base().set_source_buffer(None);

            // 2. Remove video track from the SourceBuffer videoTracks list.
            source_buffer_video_tracks.remove_track(vm, video_track);
            // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to video track, at the SourceBuffer videoTracks
            //       list. If the selected attribute on video track was true at the beginning of this removal step, then
            //       this should also trigger VideoTrackList [HTML] logic to queue a task to fire an event named change at
            //       the SourceBuffer videoTracks list.
            self.queue_track_removal_events_at_source_buffer_list(
                vm,
                source_buffer_video_tracks.event_target(),
                VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
                video_track_was_selected,
            );

            // 3. Remove video track from the HTMLMediaElement videoTracks list.
            // SAFETY: The media element and the track are live.
            unsafe {
                web_media_source_media_element_remove_track(
                    media_element,
                    TrackListKind::Video,
                    cell_into_abi(video_track),
                );
            }
            // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to video track, at the HTMLMediaElement
            //       videoTracks list. If the selected attribute on video track was true at the beginning of this removal
            //       step, then this should also trigger VideoTrackList [HTML] logic to queue a task to fire an event
            //       named change at the HTMLMediaElement videoTracks list.
            Self::queue_track_removal_events_at_media_element_list(
                media_element,
                TrackListKind::Video,
                cell_into_abi(video_track),
                video_track_was_selected,
            );
        }

        // 5. Run the appropriate steps from the following list:
        //    If the MediaSource was constructed in a Window:
        // FIXME: Post the internal `remove track` message instead if the MediaSource was constructed in a
        //        DedicatedWorkerGlobalScope.
        //        1. Let SourceBuffer textTracks list equal the TextTrackList object returned by sourceBuffer.textTracks.
        let source_buffer_text_tracks = source_buffer.text_tracks_list();

        //        2. Let media element be the media element that sourceBuffer's parent media source is attached to.
        // NB: The media element from step 3.2 is reused.
        //        3. Let HTMLMediaElement textTracks list equal the TextTrackList object returned by the textTracks
        //           attribute on media element.
        // SAFETY: The media element returns the live cell of its list of text tracks.
        let media_element_text_tracks =
            unsafe { InterfaceCell::from_raw(media_element_track_list(media_element, TrackListKind::Text)) }
                .object::<TextTrackList>();

        //        4. For each text track in the SourceBuffer textTracks list, run the following steps:
        while let Some(text_track) = source_buffer_text_tracks.first_track() {
            let text_track_mode = text_track.mode_value();
            let text_track_was_showing_or_hidden =
                text_track_mode == TextTrackMode::Showing || text_track_mode == TextTrackMode::Hidden;

            // FIXME: 1. Set the sourceBuffer attribute on text track to null.

            // 2. Remove text track from the SourceBuffer textTracks list.
            source_buffer_text_tracks.remove_track(vm, text_track);
            // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to text track, at the SourceBuffer textTracks
            //       list. If the mode attribute on text track was "showing" or "hidden" at the beginning of this removal
            //       step, then this should also trigger TextTrackList [HTML] logic to queue a task to fire an event named
            //       change at the SourceBuffer textTracks list.
            self.queue_track_removal_events_at_source_buffer_list(
                vm,
                source_buffer_text_tracks.event_target(),
                VideoTrackOrAudioTrackOrTextTrack::TextTrack(text_track),
                text_track_was_showing_or_hidden,
            );

            // 3. Remove text track from the HTMLMediaElement textTracks list.
            media_element_text_tracks.remove_track(vm, text_track);
            media_element_text_tracks.text_track_cue_or_text_track_removed(vm);
            // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named removetrack
            //       using TrackEvent with the track attribute initialized to text track, at the HTMLMediaElement
            //       textTracks list. If the mode attribute on text track was "showing" or "hidden" at the beginning of
            //       this removal step, then this should also trigger TextTrackList [HTML] logic to queue a task to fire
            //       an event named change at the HTMLMediaElement textTracks list.
            Self::queue_track_removal_events_at_media_element_list(
                media_element,
                TrackListKind::Text,
                cell_into_abi(text_track),
                text_track_was_showing_or_hidden,
            );
        }

        // 6. If sourceBuffer is in activeSourceBuffers, then remove sourceBuffer from activeSourceBuffers and queue a task
        //    to fire an event named removesourcebuffer at the SourceBufferList returned by activeSourceBuffers.
        if self.active_source_buffers.contains(&source_buffer) {
            self.active_source_buffers.remove(vm, &source_buffer);
            self.queue_a_task_to_fire_an_event(vm, self.active_source_buffers.event_target(), "removesourcebuffer");
        }

        // 7. Remove sourceBuffer from sourceBuffers and queue a task to fire an event named removesourcebuffer at the
        //    SourceBufferList returned by sourceBuffers.
        self.source_buffers.remove(vm, &source_buffer);
        self.queue_a_task_to_fire_an_event(vm, self.source_buffers.event_target(), "removesourcebuffer");

        // 8. Destroy all resources for sourceBuffer.
        source_buffer.destroy_resources();

        Ok(())
    }

    /// Whether the updating attribute equals true on any SourceBuffer in sourceBuffers.
    fn any_source_buffer_is_updating(&self) -> bool {
        self.source_buffers
            .buffers()
            .iter()
            .any(|source_buffer| source_buffer.updating_value())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-endofstream
    pub(crate) fn end_of_stream(
        &self,
        cx: &BrandedCallContext<'_>,
        error: Option<EndOfStreamError>,
    ) -> WebIdlResult<()> {
        // 1. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception
        //    and abort these steps.
        if self.ready_state.get() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 2. If the updating attribute equals true on any SourceBuffer in sourceBuffers, then throw an
        //    InvalidStateError exception and abort these steps.
        if self.any_source_buffer_is_updating() {
            return Err(dom_exception("InvalidStateError", "A SourceBuffer is still updating"));
        }

        // 3. Run the end of stream algorithm with the error parameter set to error.
        self.run_end_of_stream_algorithm(cx.vm(), error);

        Ok(())
    }

    // https://w3c.github.io/media-source/#end-of-stream-algorithm
    pub(crate) fn run_end_of_stream_algorithm(&self, vm: &Vm, error: Option<EndOfStreamError>) {
        // 1. Change the readyState attribute value to "ended".
        self.ready_state.set(ReadyState::Ended);

        // 2. Queue a task to fire an event named sourceended at the MediaSource.
        self.queue_a_task_to_fire_an_event(vm, &self.event_target, "sourceended");

        // AD-HOC: Notify all demuxers that end of stream was reached, so that they can return the requisite error and
        //         allow decoders to flush all their frames.
        for source_buffer in self.source_buffers.buffers().iter() {
            source_buffer.set_reached_end_of_stream(true);
        }

        // AD-HOC: The media element runs the steps for an error in a media element task, since the append error
        //         algorithm runs this algorithm from within a callback of the media client.
        match error {
            // 3. If error is not set:
            None => {
                // 1. Run the duration change algorithm with new duration set to the largest track buffer ranges
                //    end time across all the track buffers across all SourceBuffer objects in sourceBuffers.
                let highest_end_time = self
                    .source_buffers
                    .buffers()
                    .iter()
                    .map(|source_buffer| source_buffer.highest_end_time())
                    .fold(0.0, f64::max);
                self.assign_duration_change(highest_end_time);

                // 2. Notify the media element that it now has all of the media data.
                // FIXME: Signal to the HTMLMediaElement that all data has been provided.
            }
            // 4. If error is set to "network":
            //    Use the mirror if necessary algorithm to run the following steps in Window:
            // NB: Only a MediaSource constructed in a Window can be attached, so the steps run here.
            Some(EndOfStreamError::Network) => {
                // If the HTMLMediaElement's readyState attribute equals HAVE_NOTHING
                if self.media_element_ready_state_is_have_nothing() {
                    // Run the "If the media data cannot be fetched at all, due to network errors, causing the user
                    // agent to give up trying to fetch the resource" steps of the resource fetch algorithm's media
                    // data processing steps list.
                    self.queue_media_element_failure_steps(MediaSourceFailureSteps::MediaDataCannotBeFetched);
                }
                // If the HTMLMediaElement's readyState attribute is greater than HAVE_NOTHING
                else {
                    // Run the "If the connection is interrupted after some media data has been received, causing the
                    // user agent to give up trying to fetch the resource" steps of the resource fetch algorithm's
                    // media data processing steps list.
                    self.queue_media_element_failure_steps(MediaSourceFailureSteps::ConnectionInterrupted);
                }
            }
            // 5. If error is set to "decode":
            //    Use the mirror if necessary algorithm to run the following steps in Window:
            // NB: Only a MediaSource constructed in a Window can be attached, so the steps run here.
            Some(EndOfStreamError::Decode) => {
                // If the HTMLMediaElement's readyState attribute equals HAVE_NOTHING
                if self.media_element_ready_state_is_have_nothing() {
                    // Run the "If the media data can be fetched but is found by inspection to be in an unsupported
                    // format, or can otherwise not be rendered at all" steps of the resource fetch algorithm's media
                    // data processing steps list.
                    self.queue_media_element_failure_steps(MediaSourceFailureSteps::UnsupportedFormat);
                }
                // If the HTMLMediaElement's readyState attribute is greater than HAVE_NOTHING
                else {
                    // Run the "If the media data is corrupted" steps of the resource fetch algorithm's media data
                    // processing steps list.
                    self.queue_media_element_failure_steps(MediaSourceFailureSteps::MediaDataIsCorrupted);
                }
            }
        }
    }

    fn media_element_ready_state_is_have_nothing(&self) -> bool {
        // SAFETY: The media element is live.
        unsafe { web_media_source_media_element_ready_state_is_have_nothing(self.media_element()) }
    }

    fn queue_media_element_failure_steps(&self, failure_steps: MediaSourceFailureSteps) {
        // SAFETY: The media element is live.
        unsafe { web_media_source_queue_media_element_failure_steps(self.media_element(), failure_steps) }
    }

    pub(crate) fn duration_value(&self) -> f64 {
        // 1. If the readyState attribute is "closed" then return NaN and abort these steps.
        if self.ready_state.get() == ReadyState::Closed {
            return f64::NAN;
        }

        // 2. Return the current value of the attribute.
        self.duration.get()
    }

    // https://w3c.github.io/media-source/#dom-mediasource-duration
    pub(crate) fn duration(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.duration_value())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-duration
    pub(crate) fn set_duration(&self, _: &BrandedCallContext<'_>, new_duration: f64) -> WebIdlResult<()> {
        // 1. If the value being set is negative or NaN then throw a TypeError exception and abort these steps.
        if new_duration < 0.0 || new_duration.is_nan() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"duration must not be negative or NaN",
            )));
        }

        // 2. If the readyState attribute is not in the "open" state then throw an InvalidStateError exception
        //    and abort these steps.
        if self.ready_state.get() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 3. If the updating attribute equals true on any SourceBuffer in sourceBuffers, then throw an
        //    InvalidStateError exception and abort these steps.
        if self.any_source_buffer_is_updating() {
            return Err(dom_exception("InvalidStateError", "A SourceBuffer is still updating"));
        }

        // 4. Run the duration change algorithm with new duration set to the value being assigned to this attribute.
        self.run_duration_change_algorithm(new_duration)
    }

    // https://w3c.github.io/media-source/#duration-change-algorithm
    fn run_duration_change_algorithm(&self, mut new_duration: f64) -> WebIdlResult<()> {
        // 1. If the current value of duration is equal to new duration, then return.
        if self.duration.get() == new_duration {
            return Ok(());
        }

        // NB: Calculate the highest presentation timestamp and the highest end time for step 3 in one loop.
        let mut highest_presentation_timestamp: f64 = 0.0;
        let mut highest_end_time: f64 = 0.0;
        for source_buffer in self.source_buffers.buffers().iter() {
            highest_presentation_timestamp =
                highest_presentation_timestamp.max(source_buffer.highest_presentation_timestamp());
            highest_end_time = highest_end_time.max(source_buffer.highest_end_time());
        }

        // 2. If new duration is less than the highest presentation timestamp of any buffered coded frames for all
        //    SourceBuffer objects in sourceBuffers, then throw an InvalidStateError exception and abort these steps.
        // NOTE: Duration reductions that would truncate currently buffered media are disallowed. When truncation is
        //       necessary, use remove() to reduce the buffered range before updating duration.
        if new_duration < highest_presentation_timestamp {
            return Err(dom_exception(
                "InvalidStateError",
                "Duration would truncate buffered coded frames",
            ));
        }

        // 3. Let highest end time be the largest track buffer ranges end time across all the track buffers across all
        //    SourceBuffer objects in sourceBuffers.
        // 4. If new duration is less than highest end time, then
        // NOTE: This condition can occur because the coded frame removal algorithm preserves coded frames that start
        //       before the start of the removal range.
        //     1. Update new duration to equal highest end time.
        new_duration = new_duration.max(highest_end_time);

        self.assign_duration_change(new_duration);
        Ok(())
    }

    // https://w3c.github.io/media-source/#duration-change-algorithm
    pub(crate) fn assign_duration_change(&self, new_duration: f64) {
        // 5. Update duration to new duration.
        self.duration.set(new_duration);

        // 6. Use the mirror if necessary algorithm to run the following steps in Window to update the
        //    media element's duration:
        // FIXME: Mirror to the Window when workers are supported.
        //    1. Update the media element's duration to new duration.
        // NB: Sample before the manager clamps a pending seek to the new duration.
        let media_element = self.media_element();
        // SAFETY: The media element is live, and a MediaSource is used on the main thread.
        let playback_position = unsafe {
            media_number(
                OnMainThreadByContract::new(),
                &*media_element.cast::<NodeCell>(),
                MediaNumber::CurrentPlaybackPosition,
            )
        };
        let mut duration = Duration::max();
        if !new_duration.is_infinite() {
            duration = Duration::from_seconds_f64(new_duration);
        }
        playback_manager_of(media_element).set_duration(duration);

        //    2. Run the HTMLMediaElement duration change algorithm.
        // SAFETY: The media element is live.
        unsafe { web_media_source_media_element_duration_changed(media_element, new_duration, playback_position) };
    }

    // https://w3c.github.io/media-source/#dom-mediasource-setliveseekablerange
    pub(crate) fn set_live_seekable_range(&self, _: &BrandedCallContext<'_>, start: f64, end: f64) -> WebIdlResult<()> {
        // 1. If the readyState attribute is not "open" then throw an InvalidStateError exception and abort these steps.
        if self.ready_state.get() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 2. If start is negative or greater than end, then throw a TypeError exception and abort these steps.
        if start < 0.0 || start > end {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"start must not be negative or greater than end",
            )));
        }

        // 3. Set [[live seekable range]] to be a new normalized TimeRanges object containing a single range whose start
        //    position is start and end position is end.
        self.live_seekable_range.set(Some((start, end)));
        set_live_seekable_range_of_media_element(self.media_element(), Some((start, end)));
        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-clearliveseekablerange
    pub(crate) fn clear_live_seekable_range(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. If the readyState attribute is not "open" then throw an InvalidStateError exception and abort these steps.
        if self.ready_state.get() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 2. If [[live seekable range]] contains a range, then set [[live seekable range]] to be a new empty TimeRanges
        //    object.
        self.live_seekable_range.set(None);
        set_live_seekable_range_of_media_element(self.media_element(), None);
        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-istypesupported
    pub(crate) fn is_type_supported(_: &BrandedCallContext<'_>, r#type: Utf16String) -> WebIdlResult<bool> {
        Ok(type_is_supported(&r#type))
    }
}

/// The MediaSource of the cell, a MediaSource or a ManagedMediaSource.
fn media_source_of(media_source: &InterfaceCell) -> &MediaSource {
    if let Some(media_source) = media_source.implementation_if::<MediaSource>() {
        return media_source;
    }
    media_source.implementation::<ManagedMediaSource>().parent()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_source_ready_state_is_closed(media_source: &InterfaceCell) -> bool {
    media_source_of(media_source).ready_state.get() == ReadyState::Closed
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_source_set_has_ever_been_attached(media_source: &InterfaceCell) {
    media_source_of(media_source).has_ever_been_attached.set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_source_set_assigned_to_media_element(
    media_source: &InterfaceCell,
    media_element: &crate::bindings::cpp_cell::LentCppCell<crate::bindings::cpp_cell::cpp_class::Cell>,
) {
    let vm = media_source.vm();
    *media_source_of(media_source).media_element_assigned_to.borrow_mut(vm) = Some(CppCell::from_lent(media_element));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_source_set_ready_state_to_open_and_fire_sourceopen_event(
    media_source: &InterfaceCell,
) {
    let vm = media_source.vm();
    media_source_of(media_source).set_ready_state_to_open_and_fire_sourceopen_event(vm);
}

// https://w3c.github.io/media-source/#mediasource-detach
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_source_detach_from_media_element(media_source: &InterfaceCell) {
    let vm = media_source.vm();
    media_source_of(media_source).detach_from_media_element(vm);
}

/// Creates a TextTrack for a SourceBuffer with the identifier, the kind, the label and the language.
pub(crate) fn create_text_track(
    vm: &Vm,
    id: Utf16String,
    kind: crate::html::text_track::TextTrackKind,
    label: Utf16String,
    language: Utf16String,
) -> Ref<TextTrack> {
    let text_track = TextTrack::create(vm, None);
    text_track.set_id(id);
    text_track.set_language(language);
    text_track.set_label(label);
    text_track.set_kind(kind);
    text_track
}
