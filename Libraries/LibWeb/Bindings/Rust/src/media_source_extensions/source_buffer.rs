/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SourceBuffer, https://w3c.github.io/media-source/#sourcebuffer
//!
//! The coded frame processing runs in the media server, which a SourceBuffer talks to through the RemoteSourceBuffer
//! that its engine owns. The engine reports what the media server did to the SourceBuffer.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use ak::time::Duration;
use libjs_rust::api::{Gc, Realm, Throw, Trace, Value, Vm};
use libmedia_rust::media_source_extensions::source_buffer_processor as processor;
use libmedia_rust::track::Track;
use libmediaclient_rust::ffi::FfiTrack;
use libmediaclient_rust::remote_source_buffer::RemoteSourceBuffer;
use libweb_rust::dom::bindings::{
    HAVE_NOTHING, OnMainThreadByContract, media_ready_state, media_source_metadata_available,
};
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::conversions::BufferSource;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::clipboard::clipboard::string_to_code_points;
use crate::html::audio_track::AudioTrack;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::text_track::TextTrackKind;
use crate::html::text_track_list::TextTrackList;
use crate::html::time_ranges::{TimeRange, TimeRanges};
use crate::html::track_event::VideoTrackOrAudioTrackOrTextTrack;
use crate::html::video_track::VideoTrack;
use crate::html::video_track_list::VideoTrackList;
use crate::media_source_extensions::managed_source_buffer::ManagedSourceBuffer;
use crate::media_source_extensions::media_source::{
    AnyMediaSource, EndOfStreamError, ReadyState, TrackListKind, create_text_track, media_element_track_list,
    playback_manager_of, type_is_supported, web_media_source_media_element_add_track,
    web_media_source_media_element_has_error, web_media_source_media_element_update_ready_state,
    web_media_source_queue_media_element_track_event,
};
use crate::webidl::quota_exceeded_error;

/// The parts of the state that the media server publishes for a SourceBuffer which it reads.
#[derive(Clone, Copy)]
struct PublishedState {
    mode: AppendMode,
    generate_timestamps_flag: bool,
    parsing_media_segment: bool,
    buffer_full: bool,
    highest_presentation_timestamp: f64,
    highest_end_time: f64,
}

unsafe extern "C" {
    fn web_html_media_element_create_media_track(
        media_element: *mut c_void,
        kind: TrackListKind,
        track: &FfiTrack<'_>,
    ) -> *mut c_void;
}

// https://w3c.github.io/media-source/#dom-appendmode
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppendMode {
    Segments,
    Sequence,
}

/// The tracks of a first initialization segment.
struct InitializationSegmentTracks {
    audio_tracks: Vec<Track>,
    video_tracks: Vec<Track>,
    text_tracks: Vec<Track>,
}

impl InitializationSegmentTracks {
    fn tracks(&self, kind: TrackListKind) -> &[Track] {
        match kind {
            TrackListKind::Audio => &self.audio_tracks,
            TrackListKind::Video => &self.video_tracks,
            TrackListKind::Text => &self.text_tracks,
        }
    }
}

/// The part of a SourceBuffer that talks to the media server: the RemoteSourceBuffer that runs the coded frame
/// processing.
struct SourceBufferEngine {
    // None once the SourceBuffer is removed from its parent media source.
    remote_source_buffer: RefCell<Option<Rc<RemoteSourceBuffer>>>,
    published_state_after_destruction: RefCell<processor::PublishedState>,
}

fn clear_callbacks(remote_source_buffer: &RemoteSourceBuffer) {
    remote_source_buffer.set_on_duration_received(None);
    remote_source_buffer.set_on_first_initialization_segment_received(None);
    remote_source_buffer.set_on_append_failed(None);
    remote_source_buffer.set_on_coded_frames_processed(None);
    remote_source_buffer.set_on_append_completed(None);
    remote_source_buffer.set_on_removal_completed(None);
}

/// The SourceBuffer of a cell that the engine's callbacks refer to.
///
/// # Safety
///
/// The cell must be live, which it is for as long as the callbacks are set.
unsafe fn source_buffer_cell<'a>(source_buffer: *mut c_void) -> &'a InterfaceCell {
    // SAFETY: The caller passes the live cell of a SourceBuffer.
    unsafe { &*source_buffer.cast::<InterfaceCell>() }
}

impl SourceBufferEngine {
    // NB: The callbacks name the SourceBuffer by its cell, which stays live for as long as they are set: the
    //     SourceBuffer clears them when it destroys its resources, or when it is finalized.
    fn create(media_element: *mut c_void, source_buffer: *mut c_void) -> Self {
        let remote_source_buffer = RemoteSourceBuffer::create(&playback_manager_of(media_element));

        remote_source_buffer.set_on_duration_received(Some(Rc::new(move |new_duration| {
            // SAFETY: The callbacks are set only while the SourceBuffer is live.
            source_buffer_duration_received(unsafe { source_buffer_cell(source_buffer) }, new_duration);
        })));
        remote_source_buffer.set_on_first_initialization_segment_received(Some(Rc::new(
            move |audio_tracks, video_tracks, text_tracks| {
                let tracks = InitializationSegmentTracks {
                    audio_tracks,
                    video_tracks,
                    text_tracks,
                };
                // SAFETY: The callbacks are set only while the SourceBuffer is live.
                source_buffer_first_initialization_segment_received(
                    unsafe { source_buffer_cell(source_buffer) },
                    &tracks,
                );
            },
        )));
        remote_source_buffer.set_on_append_failed(Some(Rc::new(move |append_generation| {
            // SAFETY: The callbacks are set only while the SourceBuffer is live.
            source_buffer_append_failed(unsafe { source_buffer_cell(source_buffer) }, append_generation);
        })));
        remote_source_buffer.set_on_coded_frames_processed(Some(Rc::new(move |group_end_timestamp: Duration| {
            source_buffer_coded_frames_processed(
                // SAFETY: The callbacks are set only while the SourceBuffer is live.
                unsafe { source_buffer_cell(source_buffer) },
                group_end_timestamp.to_seconds_f64(),
            );
        })));
        remote_source_buffer.set_on_append_completed(Some(Rc::new(move |append_generation| {
            // SAFETY: The callbacks are set only while the SourceBuffer is live.
            source_buffer_append_completed(unsafe { source_buffer_cell(source_buffer) }, append_generation);
        })));
        remote_source_buffer.set_on_removal_completed(Some(Rc::new(move || {
            // SAFETY: The callbacks are set only while the SourceBuffer is live.
            source_buffer_removal_completed(unsafe { source_buffer_cell(source_buffer) });
        })));

        Self {
            remote_source_buffer: RefCell::new(Some(remote_source_buffer)),
            published_state_after_destruction: RefCell::new(processor::PublishedState::default()),
        }
    }

    fn remote_source_buffer(&self) -> Rc<RemoteSourceBuffer> {
        Rc::clone(
            self.remote_source_buffer
                .borrow()
                .as_ref()
                .expect("a SourceBuffer has its RemoteSourceBuffer until its resources are destroyed"),
        )
    }

    fn with_published_state<R>(&self, read: impl FnOnce(&processor::PublishedState) -> R) -> R {
        match self.remote_source_buffer.borrow().as_ref() {
            Some(remote_source_buffer) => remote_source_buffer.with_published_state(read),
            None => read(&self.published_state_after_destruction.borrow()),
        }
    }

    fn clear_callbacks(&self) {
        if let Some(remote_source_buffer) = self.remote_source_buffer.borrow().as_ref() {
            clear_callbacks(remote_source_buffer);
        }
    }

    fn destroy_resources(&self) {
        let remote_source_buffer = self.remote_source_buffer();
        if let Some(playback_manager) = remote_source_buffer.playback_manager() {
            playback_manager.remove_source_buffer(&remote_source_buffer);
        }
        clear_callbacks(&remote_source_buffer);
        *self.published_state_after_destruction.borrow_mut() = remote_source_buffer.published_state();
        let destroyed_source_buffer = self.remote_source_buffer.borrow_mut().take();
        drop(destroyed_source_buffer);
    }

    fn published_state(&self) -> PublishedState {
        self.with_published_state(|state| PublishedState {
            mode: match state.mode {
                processor::AppendMode::Segments => AppendMode::Segments,
                processor::AppendMode::Sequence => AppendMode::Sequence,
            },
            generate_timestamps_flag: state.generate_timestamps_flag,
            parsing_media_segment: state.append_state == processor::AppendState::ParsingMediaSegment,
            buffer_full: state.buffer_full,
            highest_presentation_timestamp: state.highest_presentation_timestamp.to_seconds_f64(),
            highest_end_time: state.highest_end_time.to_seconds_f64(),
        })
    }

    fn timestamp_offset(&self, timestamp_offset_assigned_by_script: f64) -> f64 {
        // NB: The media server keeps the offset in nanoseconds, so reading it back would round the value that was
        //     assigned. Scripts compare the two to decide whether to assign it again, so hand back the assigned value
        //     until coded frame processing moves the offset elsewhere.
        let published_timestamp_offset = self.with_published_state(|state| state.timestamp_offset);
        if published_timestamp_offset == Duration::from_seconds_f64(timestamp_offset_assigned_by_script) {
            return timestamp_offset_assigned_by_script;
        }
        published_timestamp_offset.to_seconds_f64()
    }

    fn set_timestamp_offset(&self, timestamp_offset: f64) {
        self.remote_source_buffer()
            .set_timestamp_offset(Duration::from_seconds_f64(timestamp_offset));
    }

    fn set_append_window(&self, start: f64, end: f64) {
        let mut end_duration = Duration::max();
        if !end.is_infinite() {
            end_duration = Duration::from_seconds_f64(end);
        }
        self.remote_source_buffer()
            .set_append_window(Duration::from_seconds_f64(start), end_duration);
    }

    fn set_mode(&self, mode: AppendMode) {
        let mode = match mode {
            AppendMode::Segments => processor::AppendMode::Segments,
            AppendMode::Sequence => processor::AppendMode::Sequence,
        };
        self.remote_source_buffer().set_mode(mode);
    }

    fn set_content_type(&self, r#type: &Utf16String) {
        let mime_type = MimeType::parse(&string_to_code_points(r#type)).expect("a SourceBuffer's type is a MIME type");
        self.remote_source_buffer()
            .set_content_type_subtype(mime_type.subtype());
    }

    fn set_generate_timestamps_flag(&self, flag: bool) {
        self.remote_source_buffer().set_generate_timestamps_flag(flag);
    }

    fn set_pending_initialization_segment_for_change_type_flag(&self, flag: bool) {
        self.remote_source_buffer()
            .set_pending_initialization_segment_for_change_type_flag(flag);
    }

    fn set_reached_end_of_stream(&self, reached_end_of_stream: bool) {
        self.remote_source_buffer()
            .set_reached_end_of_stream(reached_end_of_stream);
    }

    fn buffered(&self, vm: &Vm) -> Ref<TimeRanges> {
        // NB: The steps that compute the buffered ranges are implemented by DemuxerScanState::buffered_ranges(), which
        //     the media server also uses to limit playback. The track buffer ranges are published after each command,
        //     so this read never observes a partial append, and the end of the stream is tracked here, so readyState
        //     changes take effect at once.
        let ranges = self.remote_source_buffer().scan_state().buffered_ranges();
        let time_ranges = ranges
            .iter()
            .map(|range| TimeRange {
                start: range.start.to_seconds_f64(),
                end: range.end.to_seconds_f64(),
            })
            .collect();
        TimeRanges::create(vm, time_ranges)
    }

    // https://w3c.github.io/media-source/#sourcebuffer-prepare-append
    fn run_coded_frame_eviction(&self, new_data_size: usize) {
        // AD-HOC: Decide whether to run the eviction synchronously. The estimate here errs on the side of synchronous
        //         eviction, so that the [[buffer full flag]], which we opt to set proactively during an eviction that
        //         cannot free enough space, will be updated before we decide whether to throw the QuotaExceededError.
        //         An eviction that is estimated to make room will clear the flag, so it can run asynchronously even
        //         while the flag is set.
        let remote_source_buffer = self.remote_source_buffer();
        let state = remote_source_buffer.published_state();
        let must_wait_for_eviction = || {
            // NB: Before the first initialization segment, there are no track buffers to fill or evict from.
            if state.capacity_bytes == 0 {
                return false;
            }
            remote_source_buffer.buffered_bytes_upper_bound_after_append(new_data_size) > state.capacity_bytes
        };
        if must_wait_for_eviction() {
            ak::dbgln!(
                "SourceBuffer: Waiting for coded frame eviction (buffer full: {}, buffered: {}, evictable: {}, new: {}, capacity: {})",
                state.buffer_full,
                state.buffered_bytes,
                remote_source_buffer.evictable_bytes_lower_bound(),
                new_data_size,
                state.capacity_bytes
            );
            remote_source_buffer.run_coded_frame_eviction_synchronously(new_data_size);
        } else {
            remote_source_buffer.run_coded_frame_eviction_known_to_make_room(new_data_size);
        }
    }

    fn enqueue_append(&self, bytes: &[u8]) {
        self.remote_source_buffer().enqueue_append(bytes.to_vec());
    }

    fn abandon_append(&self) {
        self.remote_source_buffer().abandon_append();
    }

    fn send_pending_append(&self, append_generation: u64) {
        self.remote_source_buffer().send_pending_append(append_generation);
    }

    fn reset_parser_state(&self) {
        self.remote_source_buffer().reset_parser_state();
    }

    fn remove_coded_frames(&self, start: f64, end: f64) {
        self.remote_source_buffer()
            .remove_coded_frames(Duration::from_seconds_f64(start), Duration::from_seconds_f64(end));
    }
}

impl Drop for SourceBufferEngine {
    fn drop(&mut self) {
        self.clear_callbacks();
    }
}

/// An object of SourceBuffer or of ManagedSourceBuffer, which inherits from it.
#[derive(Clone, Copy, Trace)]
pub(crate) enum AnySourceBuffer {
    SourceBuffer(Ref<SourceBuffer>),
    ManagedSourceBuffer(Ref<ManagedSourceBuffer>),
}

impl Deref for AnySourceBuffer {
    type Target = SourceBuffer;

    fn deref(&self) -> &SourceBuffer {
        match self {
            Self::SourceBuffer(source_buffer) => source_buffer,
            Self::ManagedSourceBuffer(source_buffer) => {
                let source_buffer: &ManagedSourceBuffer = source_buffer;
                source_buffer.parent()
            }
        }
    }
}

// https://w3c.github.io/media-source/#dom-sourcebuffer
#[derive(Trace)]
pub(crate) struct SourceBuffer {
    event_target: CppEventTarget,
    this: Cell<Option<Ref<SourceBuffer>>>,
    media_source: AnyMediaSource,
    #[gc(untraced = "the engine holds no cells")]
    engine: OnceCell<SourceBufferEngine>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-updating
    updating: Cell<bool>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    timestamp_offset_assigned_by_script: Cell<f64>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart
    append_window_start: Cell<f64>,
    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend
    append_window_end: Cell<f64>,

    // NB: The generation of the current buffer-append run, captured by the run's task when it is queued and bumped by
    //     abort_buffer_append_algorithm(). A task whose captured generation no longer matches does nothing.
    append_generation: Cell<u64>,

    // https://w3c.github.io/media-source/#sourcebuffer-range-removal
    range_removal_running: Cell<bool>,

    // https://w3c.github.io/media-source/#dfn-first-initialization-segment-received-flag
    first_initialization_segment_received: Cell<bool>,

    // https://w3c.github.io/media-source/#dfn-audio-track-added-flag
    audio_track_added: Cell<bool>,

    // https://w3c.github.io/media-source/#dfn-video-track-added-flag
    video_track_added: Cell<bool>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-audiotracks
    audio_tracks: Ref<AudioTrackList>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-videotracks
    video_tracks: Ref<VideoTrackList>,

    // https://w3c.github.io/media-source/#dom-sourcebuffer-texttracks
    text_tracks: Ref<TextTrackList>,
}

impl Wrappable for SourceBuffer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.media_source.realm())
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(source_buffer: Ref<Self>) {
        source_buffer.finalize_engine();
    }
}

impl GetTheParent for SourceBuffer {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// The TextTrackKind of a Media::Track::Kind, numbered as KIND_STRINGS in html/media_track.rs numbers them.
fn media_track_kind_to_text_track_kind(kind: u8) -> TextTrackKind {
    match kind {
        2 => TextTrackKind::Captions,
        3 => TextTrackKind::Descriptions,
        6 => TextTrackKind::Metadata,
        8 => TextTrackKind::Subtitles,
        _ => TextTrackKind::Metadata,
    }
}

fn source_buffer_removed_error() -> Exception {
    dom_exception("InvalidStateError", "SourceBuffer has been removed")
}

fn source_buffer_updating_error() -> Exception {
    dom_exception("InvalidStateError", "SourceBuffer is updating")
}

impl SourceBuffer {
    /// A new SourceBuffer of the media source, which is attached to a media element.
    pub(crate) fn create(vm: &Vm, media_source: AnyMediaSource) -> Ref<Self> {
        let source_buffer = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            this: Cell::new(None),
            media_source,
            engine: OnceCell::new(),
            updating: Cell::new(false),
            timestamp_offset_assigned_by_script: Cell::new(0.0),
            append_window_start: Cell::new(0.0),
            append_window_end: Cell::new(f64::INFINITY),
            append_generation: Cell::new(0),
            range_removal_running: Cell::new(false),
            first_initialization_segment_received: Cell::new(false),
            audio_track_added: Cell::new(false),
            video_track_added: Cell::new(false),
            audio_tracks: AudioTrackList::create(vm, None),
            video_tracks: VideoTrackList::create(vm, None),
            text_tracks: TextTrackList::create(vm, None),
        });
        source_buffer.event_target.set_owner(source_buffer);
        source_buffer.this.set(Some(source_buffer));
        // The SourceBuffer clears the engine's callbacks, which refer to it, before it dies.
        let engine = SourceBufferEngine::create(media_source.media_element(), cell_into_abi(source_buffer));
        let _ = source_buffer.engine.set(engine);
        source_buffer
    }

    fn this(&self) -> Ref<SourceBuffer> {
        self.this.get().expect("a SourceBuffer knows itself once created")
    }

    /// Clears the engine's callbacks, which name the SourceBuffer, before LibGC sweeps any cell that dies with it.
    /// LibGC may destroy the SourceBuffer, and the engine with it, only later in an incremental sweep.
    pub(crate) fn finalize_engine(&self) {
        if let Some(engine) = self.engine.get() {
            // Clearing the callbacks neither runs script nor allocates a cell.
            engine.clear_callbacks();
        }
    }

    fn engine(&self) -> &SourceBufferEngine {
        self.engine.get().expect("a SourceBuffer has its engine once created")
    }

    fn published_state(&self) -> PublishedState {
        self.engine().published_state()
    }

    pub(crate) fn media_source(&self) -> AnyMediaSource {
        self.media_source
    }

    pub(crate) fn audio_tracks_list(&self) -> Ref<AudioTrackList> {
        self.audio_tracks
    }

    pub(crate) fn video_tracks_list(&self) -> Ref<VideoTrackList> {
        self.video_tracks
    }

    pub(crate) fn text_tracks_list(&self) -> Ref<TextTrackList> {
        self.text_tracks
    }

    pub(crate) fn updating_value(&self) -> bool {
        self.updating.get()
    }

    pub(crate) fn highest_presentation_timestamp(&self) -> f64 {
        self.published_state().highest_presentation_timestamp
    }

    pub(crate) fn highest_end_time(&self) -> f64 {
        self.published_state().highest_end_time
    }

    pub(crate) fn is_associated_with_an_enabled_or_selected_track(&self) -> bool {
        self.audio_tracks.has_enabled_track() || self.video_tracks.selected_index_value() != -1
    }

    /// Whether this object has been removed from the sourceBuffers attribute of the parent media source.
    fn is_removed(&self) -> bool {
        !self.media_source.source_buffers_list().contains(&self.this())
    }

    pub(crate) fn set_content_type(&self, r#type: &Utf16String) {
        self.engine().set_content_type(r#type);
    }

    pub(crate) fn set_reached_end_of_stream(&self, reached_end_of_stream: bool) {
        self.engine().set_reached_end_of_stream(reached_end_of_stream);
    }

    /// Queues a task to fire an event named the name at this SourceBuffer object.
    fn queue_event(&self, vm: &Vm, name: &'static str) {
        self.media_source
            .queue_a_task_to_fire_an_event(vm, &self.event_target, name);
    }

    fn set_updating(&self, updating: bool) {
        self.updating.set(updating);

        // NB: The operation's events may still begin playback, so they keep this, its MediaSource and the media element
        //     alive.
        self.event_target
            .set_has_pending_activity(self.media_source.realm(), updating);
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-mode
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<AppendMode> {
        Ok(self.published_state().mode)
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-mode
    pub(crate) fn set_mode(&self, cx: &BrandedCallContext<'_>, mode: AppendMode) -> WebIdlResult<()> {
        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source
        //    then throw an InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 3. If the [[generate timestamps flag]] equals true and the new value equals "segments",
        //    then throw a TypeError exception and abort these steps.
        if self.published_state().generate_timestamps_flag && mode == AppendMode::Segments {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"Cannot set mode to 'segments' when generate timestamps flag is true",
            )));
        }

        // 4. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
        if self.media_source.ready_state_value() == ReadyState::Ended {
            // 1. Set the readyState attribute of the parent media source to "open"
            // 2. Queue a task to fire an event named sourceopen at the parent media source.
            self.media_source
                .set_ready_state_to_open_and_fire_sourceopen_event(cx.vm());
        }

        // 5. If the [[append state]] equals PARSING_MEDIA_SEGMENT, then throw an InvalidStateError exception
        //    and abort these steps.
        if self.published_state().parsing_media_segment {
            return Err(dom_exception(
                "InvalidStateError",
                "Cannot change mode while parsing a media segment",
            ));
        }

        // 6. If the new value equals "sequence", then set the [[group start timestamp]] to the [[group end timestamp]].
        // 7. Update the attribute to the new value.
        self.engine().set_mode(mode);

        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-updating
    pub(crate) fn updating(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.updating.get())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-buffered
    pub(crate) fn buffered(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source then throw an
        //    InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // NB: The engine implements the remaining steps.
        Ok(self.engine().buffered(cx.vm()))
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    pub(crate) fn timestamp_offset(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self
            .engine()
            .timestamp_offset(self.timestamp_offset_assigned_by_script.get()))
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    pub(crate) fn set_timestamp_offset(&self, cx: &BrandedCallContext<'_>, timestamp_offset: f64) -> WebIdlResult<()> {
        // 1. Let new timestamp offset equal the new value being assigned to this attribute.

        // 2. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw
        //    an InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 3. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 4. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
        if self.media_source.ready_state_value() == ReadyState::Ended {
            // 1. Set the readyState attribute of the parent media source to "open"
            // 2. Queue a task to fire an event named sourceopen at the parent media source.
            self.media_source
                .set_ready_state_to_open_and_fire_sourceopen_event(cx.vm());
        }

        // 5. If the [[append state]] equals PARSING_MEDIA_SEGMENT, then throw an InvalidStateError exception and abort
        //    these steps.
        if self.published_state().parsing_media_segment {
            return Err(dom_exception(
                "InvalidStateError",
                "Cannot set timestampOffset while parsing a media segment",
            ));
        }

        // 6. If the mode attribute equals "sequence", then set the [[group start timestamp]] to new timestamp offset.
        // 7. Update the attribute to new timestamp offset.
        self.timestamp_offset_assigned_by_script.set(timestamp_offset);
        self.engine().set_timestamp_offset(timestamp_offset);

        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-audiotracks
    pub(crate) fn audio_tracks(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioTrackList>> {
        Ok(self.audio_tracks)
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-videotracks
    pub(crate) fn video_tracks(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoTrackList>> {
        Ok(self.video_tracks)
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-texttracks
    pub(crate) fn text_tracks(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TextTrackList>> {
        Ok(self.text_tracks)
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart
    pub(crate) fn append_window_start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.append_window_start.get())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart
    pub(crate) fn set_append_window_start(
        &self,
        _: &BrandedCallContext<'_>,
        append_window_start: f64,
    ) -> WebIdlResult<()> {
        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw an
        //    InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 3. If the new value is less than 0 or greater than or equal to appendWindowEnd then throw a TypeError exception
        //    and abort these steps.
        if append_window_start < 0.0 || append_window_start >= self.append_window_end.get() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"appendWindowStart must be at least 0 and less than appendWindowEnd",
            )));
        }

        // 4. Update the attribute to the new value.
        self.append_window_start.set(append_window_start);
        self.send_append_window();
        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend
    pub(crate) fn append_window_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.append_window_end.get())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend
    pub(crate) fn set_append_window_end(&self, _: &BrandedCallContext<'_>, append_window_end: f64) -> WebIdlResult<()> {
        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source, then throw an
        //    InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 3. If the new value equals NaN, then throw a TypeError and abort these steps.
        if append_window_end.is_nan() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"appendWindowEnd must not be NaN",
            )));
        }

        // 4. If the new value is less than or equal to appendWindowStart then throw a TypeError exception and abort these
        //    steps.
        if append_window_end <= self.append_window_start.get() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"appendWindowEnd must be greater than appendWindowStart",
            )));
        }

        // 5. Update the attribute to the new value.
        self.append_window_end.set(append_window_end);
        self.send_append_window();
        Ok(())
    }

    fn send_append_window(&self) {
        self.engine()
            .set_append_window(self.append_window_start.get(), self.append_window_end.get());
    }

    // https://w3c.github.io/media-source/#sourcebuffer-prepare-append
    fn prepare_append(&self, cx: &BrandedCallContext<'_>, new_data_size: usize) -> WebIdlResult<()> {
        // 1. If the SourceBuffer has been removed from the sourceBuffers attribute of the parent media source then throw an
        //    InvalidStateError exception and abort these steps.
        // NB: This covers appending to a SourceBuffer whose parent media source has been detached from its media element —
        //     since detaching removes all SourceBuffer objects from the sourceBuffers attribute.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // FIXME: Support MediaSourceExtensions in workers.
        let media_element = self.media_source.media_element_ptr();
        if media_element.is_null() {
            return Err(dom_exception("InvalidStateError", "Unsupported in workers"));
        }

        // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(dom_exception("InvalidStateError", "SourceBuffer is already updating"));
        }

        // 3. Let recent element error be determined as follows:
        // If the MediaSource was constructed in a Window
        //     Let recent element error be true if the HTMLMediaElement's error attribute is not null.
        //     If that attribute is null, then let recent element error be false.
        // Otherwise
        // FIXME: Let recent element error be the value resulting from the steps for the Window case,
        //        but run on the Window HTMLMediaElement on any change to its error attribute and
        //        communicated by using [[port to worker]] implicit messages.
        //        If such a message has not yet been received, then let recent element error be false.
        // SAFETY: The media element is live.
        let recent_element_error = unsafe { web_media_source_media_element_has_error(media_element) };

        // 4. If recent element error is true, then throw an InvalidStateError exception and abort these steps.
        if recent_element_error {
            return Err(dom_exception("InvalidStateError", "Element has a recent error"));
        }

        // 5. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
        if self.media_source.ready_state_value() == ReadyState::Ended {
            // 1. Set the readyState attribute of the parent media source to "open"
            // 2. Queue a task to fire an event named sourceopen at the parent media source.
            self.media_source
                .set_ready_state_to_open_and_fire_sourceopen_event(cx.vm());
        }

        // 6. Run the coded frame eviction algorithm.
        self.engine().run_coded_frame_eviction(new_data_size);

        // 7. If the [[buffer full flag]] equals true, then throw a QuotaExceededError exception and abort these steps.
        if self.published_state().buffer_full {
            let message = Utf16String::from_ascii(b"Buffer is full");
            return Err(Throw::new(Value::from_object(quota_exceeded_error::create(cx.realm(), message))).into());
        }

        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendbuffer
    pub(crate) fn append_buffer(&self, cx: &BrandedCallContext<'_>, data: BufferSource) -> WebIdlResult<()> {
        // 1. Run the prepare append algorithm.
        self.prepare_append(cx, data.extent().byte_length)?;
        let vm = cx.vm();

        // 2. Add data to the end of the [[input buffer]].
        // NB: The engine copies the bytes once into the append it queues, because the array buffer may be detached
        //     before the buffer append algorithm runs; the copy reaches the [[input buffer]] as part of that algorithm.
        // SAFETY: Queuing the append neither runs script nor allocates a cell.
        unsafe { data.with_bytes(|bytes| self.engine().enqueue_append(bytes)) };

        // 3. Set the updating attribute to true.
        self.set_updating(true);

        // 4. Queue a task to fire an event named updatestart at this SourceBuffer object.
        self.queue_event(vm, "updatestart");

        // 5. Asynchronously run the buffer append algorithm.
        // NB: The queued task captures the current append generation, so a bump by abort_buffer_append_algorithm()
        //     before the task runs makes the task do nothing; see run_buffer_append_algorithm().
        self.media_source.queue_a_media_source_task(
            vm,
            (self.this(), self.append_generation.get()),
            |_, (source_buffer, append_generation)| {
                source_buffer.run_buffer_append_algorithm(append_generation);
            },
        );

        Ok(())
    }

    // https://w3c.github.io/media-source/#sourcebuffer-buffer-append
    fn abort_buffer_append_algorithm(&self) {
        // NB: The abandoned append fires neither update nor updateend: one still held here never reaches the media
        //     server, and the outcome of one it already ran is ignored, since abort() and the append error algorithm fire
        //     their own events instead.
        self.append_generation.set(self.append_generation.get() + 1);
        self.engine().abandon_append();
    }

    // https://w3c.github.io/media-source/#dom-mediasource-removesourcebuffer
    pub(crate) fn abort_if_updating(&self, vm: &Vm) {
        // From the removeSourceBuffer() steps:
        // 2. If the sourceBuffer.updating attribute equals true, then run the following steps:
        if !self.updating.get() {
            return;
        }

        // 2.1. Abort the buffer append algorithm if it is running.
        self.abort_buffer_append_algorithm();

        // 2.2. Set the sourceBuffer.updating attribute to false.
        self.set_updating(false);

        // 2.3. Queue a task to fire an event named abort at sourceBuffer.
        self.queue_event(vm, "abort");

        // 2.4. Queue a task to fire an event named updateend at sourceBuffer.
        self.queue_event(vm, "updateend");
    }

    pub(crate) fn destroy_resources(&self) {
        self.engine().destroy_resources();
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-abort
    pub(crate) fn abort(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source
        //    then throw an InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 2. If the readyState attribute of the parent media source is not in the "open" state
        //    then throw an InvalidStateError exception and abort these steps.
        if self.media_source.ready_state_value() != ReadyState::Open {
            return Err(dom_exception("InvalidStateError", "MediaSource is not open"));
        }

        // 3. If the range removal algorithm is running, then throw an InvalidStateError exception and abort these steps.
        if self.range_removal_running.get() {
            return Err(dom_exception("InvalidStateError", "SourceBuffer is removing a range"));
        }

        // 4. If the updating attribute equals true, then run the following steps:
        if self.updating.get() {
            // 4.1. Abort the buffer append algorithm if it is running.
            self.abort_buffer_append_algorithm();

            // 4.2. Set the updating attribute to false.
            self.set_updating(false);

            // 4.3. Queue a task to fire an event named abort at this SourceBuffer object.
            self.queue_event(vm, "abort");

            // 4.4. Queue a task to fire an event named updateend at this SourceBuffer object.
            self.queue_event(vm, "updateend");
        }

        // 5. Run the reset parser state algorithm.
        self.engine().reset_parser_state();

        // 6. Set appendWindowStart to the presentation start time.
        self.append_window_start.set(0.0);

        // 7. Set appendWindowEnd to positive Infinity.
        self.append_window_end.set(f64::INFINITY);
        self.send_append_window();

        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-changetype
    pub(crate) fn change_type(&self, cx: &BrandedCallContext<'_>, r#type: Utf16String) -> WebIdlResult<()> {
        // 1. If type is an empty string then throw a TypeError exception and abort these steps.
        if r#type.is_empty() {
            return Err(Exception::TypeError(Utf16String::from_ascii(b"Type cannot be empty")));
        }

        // 2. If this object has been removed from the sourceBuffers attribute of the parent media source,
        //    then throw an InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 3. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 4. If type contains a MIME type that is not supported or contains a MIME type that is not supported
        //    with the types specified (currently or previously) of SourceBuffer objects in the sourceBuffers
        //    attribute of the parent media source, then throw a NotSupportedError exception and abort these steps.
        if !type_is_supported(&r#type) {
            return Err(dom_exception("NotSupportedError", "Type is not supported"));
        }

        // 5. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
        if self.media_source.ready_state_value() == ReadyState::Ended {
            // 5.1. Set the readyState attribute of the parent media source to "open"
            // 5.2. Queue a task to fire an event named sourceopen at the parent media source.
            self.media_source
                .set_ready_state_to_open_and_fire_sourceopen_event(cx.vm());
        }

        // 6. Run the reset parser state algorithm.
        self.engine().reset_parser_state();

        // AD-HOC: Recreate the byte stream parser for the new type.
        self.set_content_type(&r#type);

        // 7. Update the [[generate timestamps flag]] on this SourceBuffer object to the value in the
        //    "Generate Timestamps Flag" column of the byte stream format registry entry that is associated with type.
        // FIXME: Look up the generate timestamps flag from the registry
        // For now, assume false for most formats
        self.engine().set_generate_timestamps_flag(false);

        // 8. If the [[generate timestamps flag]] equals true:
        //       Set the mode attribute on this SourceBuffer object to "sequence", including running the
        //       associated steps for that attribute being set.
        //    Otherwise:
        //       Keep the previous value of the mode attribute on this SourceBuffer object, without running
        //       any associated steps for that attribute being set.
        if self.published_state().generate_timestamps_flag {
            self.set_mode(cx, AppendMode::Sequence)?;
        }

        // 9. Set the [[pending initialization segment for changeType flag]] on this SourceBuffer object to true.
        self.engine()
            .set_pending_initialization_segment_for_change_type_flag(true);

        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-remove
    pub(crate) fn remove(&self, cx: &BrandedCallContext<'_>, start: f64, end: f64) -> WebIdlResult<()> {
        // 1. If this object has been removed from the sourceBuffers attribute of the parent media source then throw an
        //    InvalidStateError exception and abort these steps.
        if self.is_removed() {
            return Err(source_buffer_removed_error());
        }

        // 2. If the updating attribute equals true, then throw an InvalidStateError exception and abort these steps.
        if self.updating.get() {
            return Err(source_buffer_updating_error());
        }

        // 3. If duration equals NaN, then throw a TypeError exception and abort these steps.
        let duration = self.media_source.duration_value();
        if duration.is_nan() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"MediaSource duration is NaN",
            )));
        }

        // 4. If start is negative or greater than duration, then throw a TypeError exception and abort these steps.
        if start < 0.0 || start > duration {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"Removal range start is outside of the duration",
            )));
        }

        // 5. If end is less than or equal to start or end equals NaN, then throw a TypeError exception and abort
        //    these steps.
        if end <= start || end.is_nan() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"Removal range end does not follow its start",
            )));
        }

        // 6. If the readyState attribute of the parent media source is in the "ended" state then run the following steps:
        if self.media_source.ready_state_value() == ReadyState::Ended {
            // 1. Set the readyState attribute of the parent media source to "open"
            // 2. Queue a task to fire an event named sourceopen at the parent media source.
            self.media_source
                .set_ready_state_to_open_and_fire_sourceopen_event(cx.vm());
        }

        // 7. Run the range removal algorithm with start and end as the start and end of the removal range.
        self.run_range_removal(cx.vm(), start, end);

        Ok(())
    }

    // https://w3c.github.io/media-source/#sourcebuffer-buffer-append
    fn run_buffer_append_algorithm(&self, append_generation: u64) {
        // NB: An append abandoned before this task ran must stop here, or a later append would be sent in its place,
        //     ahead of the events that precede it.
        if append_generation != self.append_generation.get() {
            return;
        }

        // 1. Run the segment parser loop algorithm.
        // 2. If the segment parser loop algorithm in the previous step was aborted, then abort this algorithm.
        // NB: The media server runs the loop and reports its outcome, which runs finish_buffer_append() for the remaining
        //     steps only when it wasn't aborted.
        self.engine().send_pending_append(append_generation);
    }

    // https://w3c.github.io/media-source/#sourcebuffer-range-removal
    fn run_range_removal(&self, vm: &Vm, start: f64, end: f64) {
        // 1. Let start equal the starting presentation timestamp for the removal range, in seconds measured from
        //    presentation start time.
        // 2. Let end equal the end presentation timestamp for the removal range, in seconds measured from presentation
        //    start time.

        self.range_removal_running.set(true);

        // 3. Set the updating attribute to true.
        self.set_updating(true);

        // 4. Queue a task to fire an event named updatestart at this SourceBuffer object.
        self.queue_event(vm, "updatestart");

        // 5. Return control to the caller and run the rest of the steps asynchronously.
        self.media_source
            .queue_a_media_source_task(vm, (self.this(), start, end), |_, (source_buffer, start, end)| {
                // NB: Removing this SourceBuffer from the parent media source runs the removeSourceBuffer() steps, which
                //     abort this algorithm and fire the abort and updateend events in place of the ones below.
                if source_buffer.is_removed() {
                    source_buffer.range_removal_running.set(false);
                    return;
                }

                // 6. Run the coded frame removal algorithm with start and end as the start and end of the removal range.
                // NB: The media server reports its completion, which runs finish_range_removal() for the remaining steps.
                source_buffer.engine().remove_coded_frames(start, end);
            });
    }

    // https://w3c.github.io/media-source/#sourcebuffer-range-removal
    fn finish_range_removal(&self, vm: &Vm) {
        if !self.range_removal_running.get() {
            return;
        }

        // NB: Step 3.5 of the coded frame removal algorithm is completed here, once frames have been removed from
        //     every track buffer.
        // SAFETY: The media element is live.
        unsafe { web_media_source_media_element_update_ready_state(self.media_source.media_element()) };

        self.range_removal_running.set(false);

        // 7. Set the updating attribute to false.
        self.set_updating(false);

        // 8. Queue a task to fire an event named update at this SourceBuffer object.
        self.queue_event(vm, "update");

        // 9. Queue a task to fire an event named updateend at this SourceBuffer object.
        self.queue_event(vm, "updateend");
    }

    // https://w3c.github.io/media-source/#sourcebuffer-append-error
    fn run_append_error_algorithm(&self, vm: &Vm) {
        // 1. Run the reset parser state algorithm.
        self.engine().reset_parser_state();

        // 2. Set the updating attribute to false.
        self.set_updating(false);

        // 3. Queue a task to fire an event named error at this SourceBuffer object.
        self.queue_event(vm, "error");

        // 4. Queue a task to fire an event named updateend at this SourceBuffer object.
        self.queue_event(vm, "updateend");

        // 5. Run the end of stream algorithm with the error parameter set to "decode".
        self.media_source
            .run_end_of_stream_algorithm(vm, Some(EndOfStreamError::Decode));
    }

    // https://w3c.github.io/media-source/#sourcebuffer-init-segment-received
    fn on_first_initialization_segment_processed(&self, vm: &Vm, tracks: &InitializationSegmentTracks) {
        let media_source = self.media_source;
        let track_count = |kind| tracks.tracks(kind).len();
        let track_kind = |kind, index: usize| tracks.tracks(kind)[index].kind() as u8;

        // 4. Let active track flag equal false.
        let mut active_track_flag = false;

        // 5. If the [[first initialization segment received flag]] is false, then run the following steps:
        {
            // FIXME: 1. If the initialization segment contains tracks with codecs the user agent does not support,
            //           then run the append error algorithm and abort these steps.

            // 2. For each audio track in the initialization segment, run following steps:
            for index in 0..track_count(TrackListKind::Audio) {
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
                let audio_kinds = [track_kind(TrackListKind::Audio, index)];

                // 6. For each value in audio kinds, run the following steps:
                for current_audio_kind in audio_kinds {
                    // 1. Let current audio kind equal the value from audio kinds for this iteration of the loop.

                    // 2. Let audio track default enabled flag be false.
                    let mut audio_track_default_enabled_flag = false;

                    // 3. If this SourceBuffer object's [[audio track added flag]] internal slot is false, then run the
                    //    following steps:
                    if !self.audio_track_added.get() {
                        // 1. Set audio track default enabled flag to true.
                        audio_track_default_enabled_flag = true;

                        // 2. Set active track flag to true.
                        active_track_flag = true;
                    }

                    // 4. Set this SourceBuffer object's [[audio track added flag]] internal slot to true.
                    self.audio_track_added.set(true);

                    // 5. Create the AudioTrack on the Window HTMLMediaElement, running the following steps in Window:
                    //    If the parent media source was constructed in a Window:
                    // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                    //        was constructed in a DedicatedWorkerGlobalScope.
                    //        1. Let new audio track be a new AudioTrack object.
                    // SAFETY: The media element is live, and C++ returns the live cell of a new AudioTrack.
                    let new_audio_track = unsafe {
                        cell_from_abi::<AudioTrack>(web_html_media_element_create_media_track(
                            media_source.media_element(),
                            TrackListKind::Audio,
                            &FfiTrack::lend(&tracks.tracks(TrackListKind::Audio)[index]),
                        ))
                    };

                    //        2. Generate a unique ID and assign it to the id property on new audio track.
                    new_audio_track.base().set_id(media_source.next_track_id());

                    //        3. Assign audio language, audio label and current audio kind to the language, label and kind
                    //           properties on new audio track respectively.
                    // NB: The MediaTrackBase constructor assigns the language and label.
                    new_audio_track.base().set_kind(current_audio_kind);

                    //        4. If audio track default enabled flag is true, then set the enabled property on new audio
                    //           track to true.
                    if audio_track_default_enabled_flag {
                        new_audio_track.set_enabled_value(vm, true);
                    }

                    //        5. Add new audio track to the audioTracks attribute on this SourceBuffer object.
                    self.audio_tracks.add_track(vm, new_audio_track);
                    new_audio_track.base().set_source_buffer(Some(self.this()));
                    // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named
                    //       addtrack using TrackEvent with the track attribute initialized to new audio track, at the
                    //       AudioTrackList object referenced by the audioTracks attribute on this SourceBuffer object.
                    media_source.queue_addtrack_event(
                        vm,
                        self.audio_tracks.event_target(),
                        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(new_audio_track),
                    );

                    //        6. Let media element be the media element that this SourceBuffer object's parent media source
                    //           is attached to.
                    let media_element = media_source.media_element();

                    //        7. Add new audio track to the audioTracks attribute on media element.
                    // NOTE: This should trigger AudioTrackList [HTML] logic to queue a task to fire an event named
                    //       addtrack using TrackEvent with the track attribute initialized to new audio track, at the
                    //       AudioTrackList object referenced by the audioTracks attribute on media element.
                    // SAFETY: The media element and the track are live.
                    unsafe {
                        web_media_source_media_element_add_track(
                            media_element,
                            TrackListKind::Audio,
                            cell_into_abi(new_audio_track),
                        );
                        web_media_source_queue_media_element_track_event(
                            media_element,
                            TrackListKind::Audio,
                            true,
                            cell_into_abi(new_audio_track),
                        );
                    }
                }

                // 7. Create a new track buffer to store coded frames for this track.
                // 8. Add the track description for this track to the track buffer.
                // NB: Track buffers live in the media server, which feeds them to the playback session's decoders.
            }

            // 3. For each video track in the initialization segment, run following steps:
            for index in 0..track_count(TrackListKind::Video) {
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
                let video_kinds = [track_kind(TrackListKind::Video, index)];

                // 6. For each value in video kinds, run the following steps:
                for current_video_kind in video_kinds {
                    // 1. Let current video kind equal the value from video kinds for this iteration of the loop.

                    // 2. Let video track default selected flag be false.
                    let mut video_track_default_selected_flag = false;

                    // 3. If this SourceBuffer object's [[video track added flag]] internal slot is false, then run the
                    //    following steps:
                    if !self.video_track_added.get() {
                        // 1. Set video track default selected flag to true.
                        video_track_default_selected_flag = true;

                        // 2. Set active track flag to true.
                        active_track_flag = true;
                    }

                    // 4. Set this SourceBuffer object's [[video track added flag]] internal slot to true.
                    self.video_track_added.set(true);

                    // 5. Create the VideoTrack on the Window HTMLMediaElement, running the following steps in Window:
                    //    If the parent media source was constructed in a Window:
                    // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                    //        was constructed in a DedicatedWorkerGlobalScope.
                    //        1. Let new video track be a new VideoTrack object.
                    // SAFETY: The media element is live, and C++ returns the live cell of a new VideoTrack.
                    let new_video_track = unsafe {
                        cell_from_abi::<VideoTrack>(web_html_media_element_create_media_track(
                            media_source.media_element(),
                            TrackListKind::Video,
                            &FfiTrack::lend(&tracks.tracks(TrackListKind::Video)[index]),
                        ))
                    };

                    //        2. Generate a unique ID and assign it to the id property on new video track.
                    new_video_track.base().set_id(media_source.next_track_id());

                    //        3. Assign video language, video label and current video kind to the language, label and kind
                    //           properties on new video track respectively.
                    // NB: The MediaTrackBase constructor assigns the language and label.
                    new_video_track.base().set_kind(current_video_kind);

                    //        4. If video track default selected flag is true, then set the selected property on new video
                    //           track to true.
                    if video_track_default_selected_flag {
                        new_video_track.set_selected_value(vm, true);
                    }

                    //        5. Add new video track to the videoTracks attribute on this SourceBuffer object.
                    self.video_tracks.add_track(vm, new_video_track);
                    new_video_track.base().set_source_buffer(Some(self.this()));
                    // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named addtrack
                    //       using TrackEvent with the track attribute initialized to new video track, at the VideoTrackList
                    //       object referenced by the videoTracks attribute on this SourceBuffer object.
                    media_source.queue_addtrack_event(
                        vm,
                        self.video_tracks.event_target(),
                        VideoTrackOrAudioTrackOrTextTrack::VideoTrack(new_video_track),
                    );

                    //        6. Let media element be the media element that this SourceBuffer object's parent media source
                    //           is attached to.
                    let media_element = media_source.media_element();

                    //        7. Add new video track to the videoTracks attribute on media element.
                    // NOTE: This should trigger VideoTrackList [HTML] logic to queue a task to fire an event named addtrack
                    //       using TrackEvent with the track attribute initialized to new video track, at the VideoTrackList
                    //       object referenced by the videoTracks attribute on media element.
                    // SAFETY: The media element and the track are live.
                    unsafe {
                        web_media_source_media_element_add_track(
                            media_element,
                            TrackListKind::Video,
                            cell_into_abi(new_video_track),
                        );
                        web_media_source_queue_media_element_track_event(
                            media_element,
                            TrackListKind::Video,
                            true,
                            cell_into_abi(new_video_track),
                        );
                    }
                }

                // 7. Create a new track buffer to store coded frames for this track.
                // 8. Add the track description for this track to the track buffer.
                // NB: Track buffers live in the media server, which feeds them to the playback session's decoders.
            }

            // 4. For each text track in the initialization segment, run following steps:
            for index in 0..track_count(TrackListKind::Text) {
                // 1. Let text byte stream track ID be the Track ID for the current track being processed.
                // NB: Used by the processor when creating the track buffer.

                // 2. Let text language be a BCP 47 language tag for the language specified in the initialization
                //    segment for this track or an empty string if no language info is present.
                let mut text_language = Utf16String::from_utf16(&tracks.text_tracks[index].language().0);
                // 3. If text language equals the 'und' BCP 47 value, then assign an empty string to text language.
                if text_language == Utf16String::from_ascii(b"und") {
                    text_language = Utf16String::from_ascii(b"");
                }

                // 4. Let text label be a label specified in the initialization segment for this track or an empty
                //    string if no label info is present.
                let text_label = Utf16String::from_utf16(&tracks.text_tracks[index].label().0);

                // 5. Let text kinds be a sequence of kind strings specified in the initialization segment for this
                //    track or a sequence with a single empty string element in it if no kind information is provided.
                let text_kinds = [track_kind(TrackListKind::Text, index)];

                // 6. For each value in text kinds, run the following steps:
                for current_text_kind in text_kinds {
                    // 1. Let current text kind equal the value from text kinds for this iteration of the loop.

                    // FIXME: 2. Let text track mode be the mode value determined for this track from the initialization
                    //           segment.

                    // FIXME: 3. If text track mode equals "showing" or "hidden", then set active track flag to true.

                    // 4. Create the TextTrack on the Window HTMLMediaElement, running the following steps in Window:
                    //    If the parent media source was constructed in a Window:
                    // FIXME: Post an internal `create track` message to [[port to main]] instead if the parent media source
                    //        was constructed in a DedicatedWorkerGlobalScope.
                    //        1. Let new text track be a new TextTrack object.
                    //        2. Generate a unique ID and assign it to the id property on new text track.
                    //        3. Assign text language, text label and current text kind to the language, label and kind
                    //           properties on new text track respectively.
                    let new_text_track = create_text_track(
                        vm,
                        media_source.next_track_id(),
                        media_track_kind_to_text_track_kind(current_text_kind),
                        text_label.clone(),
                        text_language.clone(),
                    );

                    //        4. Set the mode property on new text track to text track mode, and populate the remaining
                    //           properties on new text track with the appropriate information determined from the
                    //           initialization segment for this track.
                    // FIXME: Determine the text track mode and the remaining properties from the initialization segment.

                    //        5. Add new text track to the textTracks attribute on this SourceBuffer object.
                    self.text_tracks.add_track(vm, new_text_track);
                    // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named addtrack
                    //       using TrackEvent with the track attribute initialized to new text track, at the TextTrackList
                    //       object referenced by the textTracks attribute on this SourceBuffer object.
                    media_source.queue_addtrack_event(
                        vm,
                        self.text_tracks.event_target(),
                        VideoTrackOrAudioTrackOrTextTrack::TextTrack(new_text_track),
                    );

                    //        6. Let media element be the media element that this SourceBuffer object's parent media source
                    //           is attached to.
                    let media_element = media_source.media_element();

                    //        7. Add new text track to the textTracks attribute on media element.
                    // SAFETY: The media element returns the live cell of its list of text tracks.
                    let media_element_text_tracks = unsafe {
                        InterfaceCell::from_raw(media_element_track_list(media_element, TrackListKind::Text))
                    }
                    .object::<TextTrackList>();
                    media_element_text_tracks.add_track(vm, new_text_track);
                    // NOTE: This should trigger TextTrackList [HTML] logic to queue a task to fire an event named addtrack
                    //       using TrackEvent with the track attribute initialized to new text track, at the TextTrackList
                    //       object referenced by the textTracks attribute on media element.
                    // SAFETY: The media element and the track are live.
                    unsafe {
                        web_media_source_queue_media_element_track_event(
                            media_element,
                            TrackListKind::Text,
                            true,
                            cell_into_abi(new_text_track),
                        );
                    }
                }

                // 7. Create a new track buffer to store coded frames for this track.
                // 8. Add the track description for this track to the track buffer.
                // NB: Track buffers live in the media server. Text tracks are not decoded.
            }

            // 5. If active track flag equals true, then run the following steps:
            if active_track_flag {
                // 1. Add this SourceBuffer to activeSourceBuffers.
                // NB: activeSourceBuffers must keep the order of sourceBuffers, see
                //     https://w3c.github.io/media-source/#dom-mediasource-activesourcebuffers
                media_source.active_source_buffers_list().insert_in_order_of(
                    vm,
                    self.this(),
                    &media_source.source_buffers_list(),
                );

                // 2. Queue a task to fire an event named addsourcebuffer at activeSourceBuffers.
                media_source.queue_a_task_to_fire_an_event(
                    vm,
                    media_source.active_source_buffers_list().event_target(),
                    "addsourcebuffer",
                );
            }

            // 6. Set [[first initialization segment received flag]] to true.
            self.first_initialization_segment_received.set(true);
        }

        // 6. Set [[pending initialization segment for changeType flag]] to false.
        // AD-HOC: This is handled within SourceBufferProcessor, same as the above inner step 6.

        // FIXME: Mirror the following steps to the Window when workers are supported.
        let media_element = media_source.media_element();

        // 7. If the active track flag equals true, then run the following steps:
        // AD-HOC: The spec lists step 8 after this one, but it is meant to be its only substep.
        //         See https://github.com/w3c/media-source/issues/380
        if active_track_flag {
            // 8. Use the parent media source's mirror if necessary algorithm to run the following step in Window:
            //        If the HTMLMediaElement's readyState attribute is greater than HAVE_CURRENT_DATA, then set
            //        the HTMLMediaElement's readyState attribute to HAVE_METADATA.
            // NB: This step is handled by the unified readyState update method on HTMLMediaElement, based on conditions
            //     that Media Source Extensions requires.
            // SAFETY: The media element is live.
            unsafe { web_media_source_media_element_update_ready_state(media_element) };
        }

        // 9. If each object in sourceBuffers of the parent media source has [[first initialization segment received
        //    flag]] equal to true, then use the parent media source's mirror if necessary algorithm to run the
        //    following step in Window:
        let all_source_buffers_received_first_initialization_segment = media_source
            .source_buffers_list()
            .buffers()
            .iter()
            .all(|source_buffer| source_buffer.first_initialization_segment_received.get());
        if all_source_buffers_received_first_initialization_segment {
            // If the HTMLMediaElement's readyState attribute is HAVE_NOTHING, then set the HTMLMediaElement's readyState
            // attribute to HAVE_METADATA.
            // NB: The media data processing steps for when "enough of the media data has been fetched to determine the
            //     duration of the media resource, its dimensions, and other metadata" set the readyState, and also apply
            //     to a media source.
            // SAFETY: The media element is live, and a SourceBuffer is used on the main thread.
            let (cx, media_element) = unsafe { (OnMainThreadByContract::new(), &*media_element.cast::<NodeCell>()) };
            if media_ready_state(cx, media_element) == u16::from(HAVE_NOTHING) {
                media_source_metadata_available(cx, media_element);
            }
        }
    }

    // https://w3c.github.io/media-source/#sourcebuffer-buffer-append
    fn finish_buffer_append(&self, vm: &Vm) {
        // 3. Set the updating attribute to false.
        self.set_updating(false);

        // 4. Queue a task to fire an event named update at this SourceBuffer object.
        self.queue_event(vm, "update");

        // 5. Queue a task to fire an event named updateend at this SourceBuffer object.
        self.queue_event(vm, "updateend");
    }

    // https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing
    fn update_ready_state_and_duration_after_coded_frame_processing(&self, group_end_timestamp: f64) {
        let media_element = self.media_source.media_element();

        // AD-HOC: Steps 2-4 (readyState transitions based on new coded frames) are covered by the unified
        //         readyState update method on HTMLMediaElement.
        // SAFETY: The media element is live.
        unsafe { web_media_source_media_element_update_ready_state(media_element) };

        // 5. If the media segment contains data beyond the current duration, then run the duration change algorithm with
        //    new duration set to the maximum of the current duration and the group end timestamp.
        if group_end_timestamp > self.media_source.duration_value() {
            self.media_source.assign_duration_change(group_end_timestamp);
        }
    }
}

// NB: The engine calls these only while the callbacks of its RemoteSourceBuffer are set, which the SourceBuffer
//     clears before it dies.

fn source_buffer_duration_received(source_buffer: &InterfaceCell, new_duration: f64) {
    let source_buffer = source_buffer.implementation::<SourceBuffer>();
    // https://w3c.github.io/media-source/#sourcebuffer-init-segment-received
    // 1. Update the duration attribute if it currently equals NaN:
    if source_buffer.media_source.duration_value().is_nan() {
        source_buffer.media_source.assign_duration_change(new_duration);
    }
}

fn source_buffer_first_initialization_segment_received(
    source_buffer: &InterfaceCell,
    tracks: &InitializationSegmentTracks,
) {
    let vm = source_buffer.vm();
    source_buffer
        .implementation::<SourceBuffer>()
        .on_first_initialization_segment_processed(vm, tracks);
}

// NB: An append that abort_buffer_append_algorithm() abandoned after the media server ran it still reports back; its
//     outcome is ignored, since abort() and the append error algorithm fire their own events.
fn source_buffer_append_failed(source_buffer: &InterfaceCell, append_generation: u64) {
    let vm = source_buffer.vm();
    let source_buffer = source_buffer.implementation::<SourceBuffer>();
    if append_generation != source_buffer.append_generation.get() {
        return;
    }
    source_buffer.run_append_error_algorithm(vm);
}

fn source_buffer_coded_frames_processed(source_buffer: &InterfaceCell, group_end_timestamp: f64) {
    source_buffer
        .implementation::<SourceBuffer>()
        .update_ready_state_and_duration_after_coded_frame_processing(group_end_timestamp);
}

fn source_buffer_append_completed(source_buffer: &InterfaceCell, append_generation: u64) {
    let vm = source_buffer.vm();
    let source_buffer = source_buffer.implementation::<SourceBuffer>();
    if append_generation != source_buffer.append_generation.get() {
        return;
    }
    source_buffer.finish_buffer_append(vm);
}

fn source_buffer_removal_completed(source_buffer: &InterfaceCell) {
    let vm = source_buffer.vm();
    source_buffer.implementation::<SourceBuffer>().finish_range_removal(vm);
}
