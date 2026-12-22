/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::MAX_CODED_BYTES_PER_MESSAGE;
use crate::callback_slot::CallbackSlot;
use crate::client::Client;
use crate::event_loop::current_event_loop;
use crate::ipc_types::media_server;
use crate::remote_playback_manager::RemotePlaybackManager;
use ak::time::Duration;
use libcore_rust::event_loop_handle::ThreadBound;
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::media_source_extensions::source_buffer_processor::{AppendMode, AppendState, PublishedState};
use libmedia_rust::track::Track;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub type DurationReceivedCallback = Rc<dyn Fn(f64)>;
pub type FirstInitializationSegmentReceivedCallback = Rc<dyn Fn(Vec<Track>, Vec<Track>, Vec<Track>)>;
pub type CodedFramesProcessedCallback = Rc<dyn Fn(Duration)>;
pub type AppendOutcomeCallback = Rc<dyn Fn(u64)>;
pub type RemovalCompletedCallback = Rc<dyn Fn()>;

// The renderer's face of a SourceBuffer's processor in the media server. Mutations go to the server in order; the
// state the SourceBuffer reads synchronously is a mirror that the server refreshes with each append or removal it
// completes, and that setters update at once, so a read never lags the updating attribute.
pub struct RemoteSourceBuffer {
    playback_manager: Weak<RemotePlaybackManager>,
    client: Option<Rc<Client>>,
    session_id: u64,
    id: u64,

    published_state: RefCell<PublishedState>,
    // Whether the end of the stream has been reached is decided here, so it takes effect on the ranges at once.
    reached_end_of_stream: Cell<bool>,
    pending_append: RefCell<Option<Vec<u8>>>,
    append_generation_awaiting_outcome: Cell<Option<u64>>,

    on_duration_received: CallbackSlot<DurationReceivedCallback>,
    on_first_initialization_segment_received: CallbackSlot<FirstInitializationSegmentReceivedCallback>,
    on_coded_frames_processed: CallbackSlot<CodedFramesProcessedCallback>,
    on_append_completed: CallbackSlot<AppendOutcomeCallback>,
    on_append_failed: CallbackSlot<AppendOutcomeCallback>,
    on_removal_completed: CallbackSlot<RemovalCompletedCallback>,
}

impl RemoteSourceBuffer {
    pub fn create(playback_manager: &Rc<RemotePlaybackManager>) -> Rc<Self> {
        let client = playback_manager.client();
        let id = client.as_ref().map_or(0, |client| client.allocate_id());
        let source_buffer = Rc::new(Self::new(
            playback_manager,
            client.clone(),
            playback_manager.session_id(),
            id,
        ));
        playback_manager.register_source_buffer(&source_buffer);
        if source_buffer.can_send()
            && let Some(client) = client
        {
            client.post(media_server::messages::CreateSourceBuffer {
                session_id: source_buffer.session_id,
                source_buffer_id: id,
            });
        }
        source_buffer
    }

    fn new(playback_manager: &Rc<RemotePlaybackManager>, client: Option<Rc<Client>>, session_id: u64, id: u64) -> Self {
        Self {
            playback_manager: Rc::downgrade(playback_manager),
            client,
            session_id,
            id,
            published_state: RefCell::new(PublishedState::default()),
            reached_end_of_stream: Cell::new(false),
            pending_append: RefCell::new(None),
            append_generation_awaiting_outcome: Cell::new(None),
            on_duration_received: CallbackSlot::new(),
            on_first_initialization_segment_received: CallbackSlot::new(),
            on_coded_frames_processed: CallbackSlot::new(),
            on_append_completed: CallbackSlot::new(),
            on_append_failed: CallbackSlot::new(),
            on_removal_completed: CallbackSlot::new(),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    // The playback manager this source buffer was created for, until it is destroyed.
    pub fn playback_manager(&self) -> Option<Rc<RemotePlaybackManager>> {
        self.playback_manager.upgrade()
    }

    pub fn published_state(&self) -> PublishedState {
        self.published_state.borrow().clone()
    }

    pub fn with_published_state<R>(&self, read: impl FnOnce(&PublishedState) -> R) -> R {
        read(&self.published_state.borrow())
    }

    fn can_send(&self) -> bool {
        self.client.as_ref().is_some_and(|client| client.is_open())
    }

    fn send<M: libipc_rust::wire::EndpointMessage<Endpoint = media_server::Endpoint>>(&self, message: M) {
        if let Some(client) = &self.client {
            client.post(message);
        }
    }

    pub fn scan_state(&self) -> DemuxerScanState {
        let published_state = self.published_state.borrow();
        DemuxerScanState {
            track_buffered_ranges: published_state.track_buffered_ranges.clone(),
            buffered_ranges_policy: published_state.buffered_ranges_policy,
            reached_end_of_stream: self.reached_end_of_stream.get(),
            duration: published_state.highest_end_time,
            ..DemuxerScanState::default()
        }
    }

    // Eviction can free at least this many bytes, since the published count only grows as playback moves forward.
    pub fn evictable_bytes_lower_bound(&self) -> u64 {
        let Some(playback_manager) = self.playback_manager() else {
            return 0;
        };
        if !playback_manager.knows_where_latest_seek_landed() {
            return 0;
        }
        let published_state = self.published_state.borrow();
        // A count made past the current position, such as one from before a backward seek, may be more than eviction
        // can free from here.
        if published_state.evictable_bytes_position > playback_manager.current_time() {
            return 0;
        }
        published_state.evictable_bytes
    }

    pub fn buffered_bytes_upper_bound_after_append(&self, new_data_size: usize) -> u64 {
        let evictable_bytes = self.evictable_bytes_lower_bound();
        self.published_state
            .borrow()
            .buffered_bytes
            .saturating_sub(evictable_bytes)
            .saturating_add(new_data_size as u64)
    }

    fn set_published_state(&self, state: PublishedState) {
        *self.published_state.borrow_mut() = state;
        self.notify_playback_manager_of_state_change();
    }

    fn notify_playback_manager_of_state_change(&self) {
        if let Some(playback_manager) = self.playback_manager() {
            playback_manager.source_buffer_state_changed();
        }
    }

    pub fn set_on_duration_received(&self, callback: Option<DurationReceivedCallback>) {
        self.on_duration_received.set(callback);
    }

    pub fn set_on_first_initialization_segment_received(
        &self,
        callback: Option<FirstInitializationSegmentReceivedCallback>,
    ) {
        self.on_first_initialization_segment_received.set(callback);
    }

    pub fn set_on_coded_frames_processed(&self, callback: Option<CodedFramesProcessedCallback>) {
        self.on_coded_frames_processed.set(callback);
    }

    pub fn set_on_append_completed(&self, callback: Option<AppendOutcomeCallback>) {
        self.on_append_completed.set(callback);
    }

    pub fn set_on_append_failed(&self, callback: Option<AppendOutcomeCallback>) {
        self.on_append_failed.set(callback);
    }

    pub fn set_on_removal_completed(&self, callback: Option<RemovalCompletedCallback>) {
        self.on_removal_completed.set(callback);
    }

    pub fn set_content_type_subtype(&self, subtype: &str) {
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferContentType {
                session_id: self.session_id,
                source_buffer_id: self.id,
                subtype: subtype.into(),
            });
        }
    }

    // An append is held here until the buffer append algorithm's task sends it, so that an abort before that task
    // runs drops it without the server ever seeing it.
    pub fn enqueue_append(&self, data: Vec<u8>) {
        *self.pending_append.borrow_mut() = Some(data);
    }

    pub fn abandon_append(&self) {
        self.append_generation_awaiting_outcome.set(None);
        *self.pending_append.borrow_mut() = None;
    }

    pub fn send_pending_append(self: &Rc<Self>, append_generation: u64) {
        let Some(data) = self.pending_append.borrow_mut().take() else {
            return;
        };
        self.append_generation_awaiting_outcome.set(Some(append_generation));
        let Some(client) = self.client.as_ref().filter(|client| client.is_open()) else {
            self.defer_append_failure(append_generation);
            return;
        };
        for piece in data.chunks(MAX_CODED_BYTES_PER_MESSAGE) {
            self.send(media_server::messages::AddToSourceBufferInput {
                session_id: self.session_id,
                source_buffer_id: self.id,
                data: piece.to_vec(),
            });
        }
        let buffer = ThreadBound::new(Rc::downgrade(self));
        let request = media_server::messages::RunSourceBufferAppend {
            session_id: self.session_id,
            source_buffer_id: self.id,
        };
        if client
            .connection
            .call(request, move |result| {
                let Some(buffer) = buffer.into_inner().upgrade() else {
                    return;
                };
                if buffer.append_generation_awaiting_outcome.get() != Some(append_generation) {
                    // An append that was aborted can still have added frames.
                    if let Ok(mut response) = result {
                        response.state.append_state = buffer.published_state.borrow().append_state;
                        buffer.set_published_state(response.state);
                    }
                    return;
                }
                match result {
                    Ok(response) if response.succeeded => buffer.append_completed(append_generation, response.state),
                    Ok(response) => {
                        buffer.set_published_state(response.state);
                        buffer.fail_append(append_generation);
                    }
                    Err(_) => buffer.fail_append(append_generation),
                }
            })
            .is_err()
        {
            self.defer_append_failure(append_generation);
        }
    }

    fn defer_append_failure(self: &Rc<Self>, generation: u64) {
        let buffer = self.clone();
        current_event_loop().deferred_invoke_local(move || buffer.fail_append(generation));
    }

    pub fn reset_parser_state(&self) {
        self.append_generation_awaiting_outcome.set(None);
        self.published_state.borrow_mut().append_state = AppendState::WaitingForSegment;
        if self.can_send() {
            self.send(media_server::messages::ResetSourceBufferParser {
                session_id: self.session_id,
                source_buffer_id: self.id,
            });
        }
    }

    pub fn remove_coded_frames(self: &Rc<Self>, start: Duration, end: Duration) {
        let request = media_server::messages::RemoveSourceBufferCodedFrames {
            session_id: self.session_id,
            source_buffer_id: self.id,
            start,
            end,
        };
        let buffer = ThreadBound::new(Rc::downgrade(self));
        if let Some(client) = &self.client
            && client
                .connection
                .call(request, move |result| {
                    if let Some(buffer) = buffer.into_inner().upgrade() {
                        if let Ok(response) = result {
                            buffer.set_published_state(response.state);
                        }
                        buffer.removal_completed();
                    }
                })
                .is_ok()
        {
            return;
        }
        let buffer = self.clone();
        current_event_loop().deferred_invoke_local(move || buffer.removal_completed());
    }

    pub fn run_coded_frame_eviction_known_to_make_room(&self, new_data_size: usize) {
        self.published_state.borrow_mut().buffer_full = false;
        if self.can_send() {
            self.send(media_server::messages::RunSourceBufferCodedFrameEviction {
                session_id: self.session_id,
                source_buffer_id: self.id,
                new_data_size: new_data_size as u64,
            });
        }
    }

    pub fn run_coded_frame_eviction_synchronously(&self, new_data_size: usize) {
        if !self.can_send() {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let response = client.send_sync_but_allow_failure(
            media_server::messages::RunSourceBufferCodedFrameEvictionSynchronously {
                session_id: self.session_id,
                source_buffer_id: self.id,
                new_data_size: new_data_size as u64,
            },
        );
        let Some(response) = response else {
            return;
        };
        let Some(state) = response.state else {
            return;
        };
        self.set_published_state(state);
    }

    pub fn set_mode(&self, mode: AppendMode) {
        self.published_state.borrow_mut().mode = mode;
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferMode {
                session_id: self.session_id,
                source_buffer_id: self.id,
                mode,
            });
        }
    }

    pub fn set_timestamp_offset(&self, timestamp_offset: Duration) {
        self.published_state.borrow_mut().timestamp_offset = timestamp_offset;
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferTimestampOffset {
                session_id: self.session_id,
                source_buffer_id: self.id,
                timestamp_offset,
            });
        }
    }

    pub fn set_append_window(&self, start: Duration, end: Duration) {
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferAppendWindow {
                session_id: self.session_id,
                source_buffer_id: self.id,
                start,
                end,
            });
        }
    }

    pub fn set_generate_timestamps_flag(&self, flag: bool) {
        self.published_state.borrow_mut().generate_timestamps_flag = flag;
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferGenerateTimestampsFlag {
                session_id: self.session_id,
                source_buffer_id: self.id,
                flag,
            });
        }
    }

    pub fn set_pending_initialization_segment_for_change_type_flag(&self, flag: bool) {
        if self.can_send() {
            self.send(
                media_server::messages::SetSourceBufferPendingInitializationSegmentForChangeTypeFlag {
                    session_id: self.session_id,
                    source_buffer_id: self.id,
                    flag,
                },
            );
        }
    }

    pub fn set_reached_end_of_stream(&self, reached: bool) {
        self.reached_end_of_stream.set(reached);
        self.notify_playback_manager_of_state_change();
        if self.can_send() {
            self.send(media_server::messages::SetSourceBufferReachedEndOfStream {
                session_id: self.session_id,
                source_buffer_id: self.id,
                reached,
            });
        }
    }

    pub(crate) fn duration_received(&self, duration: f64) {
        if let Some(on_duration_received) = self.on_duration_received.get() {
            on_duration_received(duration);
        }
    }

    pub(crate) fn first_initialization_segment_received(
        &self,
        audio_tracks: Vec<Track>,
        video_tracks: Vec<Track>,
        text_tracks: Vec<Track>,
    ) {
        if let Some(on_first_initialization_segment_received) = self.on_first_initialization_segment_received.get() {
            on_first_initialization_segment_received(audio_tracks, video_tracks, text_tracks);
        }
    }

    pub(crate) fn coded_frames_processed(&self, group_end_timestamp: Duration) {
        if let Some(on_coded_frames_processed) = self.on_coded_frames_processed.get() {
            on_coded_frames_processed(group_end_timestamp);
        }
    }

    pub(crate) fn append_completed(&self, append_generation: u64, state: PublishedState) {
        self.append_generation_awaiting_outcome.set(None);
        self.set_published_state(state);
        if let Some(on_append_completed) = self.on_append_completed.get() {
            on_append_completed(append_generation);
        }
    }

    fn fail_append(&self, generation: u64) {
        if self.append_generation_awaiting_outcome.get() != Some(generation) {
            return;
        }
        self.append_generation_awaiting_outcome.set(None);
        if let Some(on_append_failed) = self.on_append_failed.get() {
            on_append_failed(generation);
        }
    }

    pub(crate) fn connection_lost(&self) {
        *self.pending_append.borrow_mut() = None;
        if let Some(generation) = self.append_generation_awaiting_outcome.get() {
            self.fail_append(generation);
        }
    }

    fn removal_completed(&self) {
        if let Some(on_removal_completed) = self.on_removal_completed.get() {
            on_removal_completed();
        }
    }
}

impl Drop for RemoteSourceBuffer {
    fn drop(&mut self) {
        if let Some(playback_manager) = self.playback_manager.upgrade() {
            playback_manager.unregister_source_buffer(self.id);
        }
        if self.can_send() {
            self.send(media_server::messages::DestroySourceBuffer {
                session_id: self.session_id,
                source_buffer_id: self.id,
            });
        }
    }
}

#[cfg(test)]
mod tests;
