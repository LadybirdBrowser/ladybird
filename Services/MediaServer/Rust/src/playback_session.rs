/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::ClientConnection;
use crate::ipc_types::media_client::messages;
use crate::live_audio_source::{AudioPlayback, LiveAudioSource};
use crate::live_demuxer::LiveDemuxer;
use crate::media_source_extensions::byte_stream_parser::ByteStreamParser;
use crate::media_source_extensions::isobmff_byte_stream_parser::ISOBMFFByteStreamParser;
use crate::media_source_extensions::source_buffer_processor::{
    Command, InitializationSegmentData, SourceBufferProcessor, commands,
};
use crate::media_source_extensions::webm_byte_stream_parser::WebMByteStreamParser;
use crate::playback_manager::{AddedTracks, HostHooks, PlaybackManager, PlaybackStateSnapshot, ResumeEndedPlayback};
use crate::sinks::audio_output_factory::AudioOutputFactory;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::output_session::OutputSession;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::wire::{EndpointMessage, Misbehavior, Utf16String};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer::Demuxer;
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::{IntSize, Size};
use libmedia_rust::media_source_extensions::MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION;
use libmedia_rust::media_source_extensions::source_buffer_processor::PublishedState;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

const PLAYBACK_MANAGER_DEBUG: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppendOutcome {
    Pending,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackAdditionOutcome {
    Added,
    Failed,
    Abandoned,
}

struct HeldMessage {
    // Messages that report an append are dropped if that append fails.
    append_generation: Option<u64>,
    send: Box<dyn FnOnce()>,
}

struct SourceBuffer {
    processor: Rc<RefCell<SourceBufferProcessor>>,
    // The renderer chooses the ID and can use it again for a new source buffer after it destroys this one. Work
    // that finishes later uses this to check that the source buffer it finds is still the one it started for.
    instance_id: u64,
    // The data of the next append, which arrives in pieces small enough for one message each.
    pending_append_data: Vec<u8>,
    append_outcome: AppendOutcome,
    append_generation: u64,
    has_parser: bool,
    demuxer_in_playback: Option<Arc<dyn Demuxer>>,

    // Until the manager has added the first initialization segment's tracks, the renderer's messages wait, so
    // that it knows the tracks before it processes the segment.
    is_adding_tracks: bool,
    first_initialization_segment_append_generation: u64,
    held_messages: Vec<HeldMessage>,
}

struct MediaStreamSource {
    demuxer: Arc<dyn Demuxer>,
    reported_scan_state: DemuxerScanState,
}

// One media element's playback, hosted for the renderer that owns the element. Everything the renderer's proxy
// mirrors is reported to it through the connection as it changes.
pub struct PlaybackSession {
    // A source stays here until the renderer removes it, even one that could not be added to playback.
    live_sources: RefCell<HashMap<u64, Arc<LiveDemuxer>>>,
    audio_playbacks: RefCell<HashMap<u64, Rc<AudioPlayback>>>,
    next_source_buffer_instance_id: Cell<u64>,
    source_buffers: RefCell<HashMap<u64, SourceBuffer>>,
    media_stream_sources: RefCell<HashMap<u64, MediaStreamSource>>,

    reported_playback_state_is_settled: Cell<bool>,
    applied_seek_request_id: Cell<u64>,
    manager: PlaybackManager,
    audio_output_session: Arc<OutputSession>,
    id: u64,
    event_loop: EventLoopHandle,
    connection: Arc<ClientConnection>,
    weak_self: Weak<PlaybackSession>,
}

fn track_with_identifier(tracks: Vec<Track>, identifier: u64) -> Option<Track> {
    tracks.into_iter().find(|track| track.identifier() as u64 == identifier)
}

fn stop_live_source(live_source: &LiveDemuxer) {
    // The decoding threads may hold on to the source for a while longer.
    live_source.set_on_keyframe_needed(None);
    live_source.end();
}

impl Drop for PlaybackSession {
    fn drop(&mut self) {
        // Ending the sources also lets go of a playback still waiting to learn what one of them holds.
        for live_source in self.live_sources.borrow().values() {
            stop_live_source(live_source);
        }
    }
}

// What a renderer could plausibly have to play at once, with room to spare.
const MAXIMUM_LIVE_SOURCES: usize = 64;

impl PlaybackSession {
    pub fn create(
        connection: Arc<ClientConnection>,
        event_loop: EventLoopHandle,
        id: u64,
        audio_group: PlaybackGroupId,
        mode: PlaybackMode,
        create_audio_output_factory: fn(&Arc<OutputSession>) -> Arc<AudioOutputFactory>,
    ) -> Rc<PlaybackSession> {
        let audio_output_session = OutputSession::create(event_loop.clone(), audio_group);
        let manager = PlaybackManager::create(
            event_loop.clone(),
            create_audio_output_factory(&audio_output_session),
            mode,
        );
        let session = Rc::new_cyclic(|weak_self| PlaybackSession {
            weak_self: weak_self.clone(),
            connection,
            event_loop,
            id,
            audio_output_session,
            manager,
            applied_seek_request_id: Cell::new(0),
            reported_playback_state_is_settled: Cell::new(true),
            media_stream_sources: RefCell::new(HashMap::new()),
            source_buffers: RefCell::new(HashMap::new()),
            next_source_buffer_instance_id: Cell::new(1),
            live_sources: RefCell::new(HashMap::new()),
            audio_playbacks: RefCell::new(HashMap::new()),
        });

        session.manager.set_on_playback_state_change(Some(Box::new({
            let session = session.weak_self.clone();
            move |snapshot| {
                if let Some(session) = session.upgrade() {
                    session.report_playback_state(snapshot);
                }
            }
        })));
        session.manager.set_on_playback_state_settled_change(Some(Box::new({
            let session = session.weak_self.clone();
            move |snapshot| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                // A state change in the same pipeline update may already have reported it.
                if snapshot.playback_state_is_settled != session.reported_playback_state_is_settled.get() {
                    session.report_playback_state(snapshot);
                }
            }
        })));
        session.manager.set_on_duration_change(Some(Box::new({
            let session = session.weak_self.clone();
            move |duration| {
                if let Some(session) = session.upgrade() {
                    session.post(messages::PlaybackSessionDurationChanged {
                        session_id: session.id,
                        duration,
                    });
                }
            }
        })));
        session.manager.set_on_buffered_ranges_change(Some(Box::new({
            let session = session.weak_self.clone();
            move || {
                if let Some(session) = session.upgrade() {
                    session.report_media_stream_scan_states();
                }
            }
        })));
        session.manager.set_on_seek_decided(Some(Box::new({
            let session = session.weak_self.clone();
            move |decision| {
                if let Some(session) = session.upgrade() {
                    session.post(messages::PlaybackSessionSeekDecided {
                        session_id: session.id,
                        seek_request_id: session.applied_seek_request_id.get(),
                        decision,
                    });
                }
            }
        })));
        session.manager.set_on_error(Some(Box::new({
            let session = session.weak_self.clone();
            move |error| {
                if let Some(session) = session.upgrade() {
                    session.post(messages::PlaybackSessionError {
                        session_id: session.id,
                        error,
                    });
                }
            }
        })));
        session.manager.set_host_hooks(HostHooks {
            on_clock_changed: Some(Box::new({
                let session = session.weak_self.clone();
                move |time_reader| {
                    if let Some(session) = session.upgrade() {
                        session.post(messages::PlaybackSessionClockChanged {
                            session_id: session.id,
                            time_reader: time_reader.clone(),
                        });
                    }
                }
            })),
        });

        session.post(messages::PlaybackSessionClockChanged {
            session_id: session.id,
            time_reader: session.manager.time_reader(),
        });
        session
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn manager(&self) -> &PlaybackManager {
        &self.manager
    }

    pub fn set_audio_group(&self, audio_group: PlaybackGroupId) {
        self.audio_output_session.set_group(audio_group);
    }

    fn post<Message: EndpointMessage<Endpoint = crate::ipc_types::media_client::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn add_live_source(&self, source_id: u64, live_source: Arc<LiveDemuxer>) -> Result<(), Misbehavior> {
        {
            let mut live_sources = self.live_sources.borrow_mut();
            if live_sources.contains_key(&source_id) {
                return Err(Misbehavior("Duplicate live source ID"));
            }
            if live_sources.len() >= MAXIMUM_LIVE_SOURCES {
                return Err(Misbehavior("Too many live sources"));
            }
            if self.manager.mode() != PlaybackMode::Live {
                return Err(Misbehavior("Live source for a playback that isn't live"));
            }
            live_sources.insert(source_id, live_source.clone());
        }
        let session = self.weak_self.clone();
        let added_live_source = live_source.clone();
        self.manager.add_live_source(
            &live_source,
            Box::new(move |result: DecoderErrorOr<AddedTracks>| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                match result {
                    Ok(added_tracks) => {
                        let track = if added_tracks.audio_tracks.is_empty() {
                            added_tracks.video_tracks.into_iter().next()
                        } else {
                            added_tracks.audio_tracks.into_iter().next()
                        };
                        session.post(messages::PlaybackSessionLiveSourceAdded {
                            session_id: session.id,
                            source_id,
                            track: track.unwrap(),
                        });
                    }
                    Err(error) => {
                        // The renderer may have removed this source and added another with the same ID since.
                        let current_source = session.live_sources.borrow().get(&source_id).cloned();
                        if current_source.is_some_and(|current_source| Arc::ptr_eq(&current_source, &added_live_source))
                        {
                            stop_live_source(&added_live_source);
                        }
                        session.post(messages::PlaybackSessionLiveSourceFailed {
                            session_id: session.id,
                            source_id,
                            error,
                        });
                    }
                }
            }),
        );
        Ok(())
    }

    pub fn add_live_audio_source(
        &self,
        source_id: u64,
        sample_specification: SampleSpecification,
        label: Utf16String,
    ) -> Result<(), Misbehavior> {
        self.add_live_source(
            source_id,
            LiveDemuxer::create_for_audio(self.event_loop.clone(), source_id, sample_specification, label),
        )
    }

    pub fn add_live_video_source(&self, source_id: u64, label: Utf16String) -> Result<(), Misbehavior> {
        let live_source = LiveDemuxer::create_for_video(self.event_loop.clone(), source_id, label);
        live_source.set_on_keyframe_needed(Some(Box::new({
            let connection = self.connection.clone();
            let session_id = self.id;
            move || {
                let _ = connection.post(messages::PlaybackSessionLiveSourceKeyframeNeeded { session_id, source_id });
            }
        })));
        self.add_live_source(source_id, live_source)
    }

    pub fn add_to_live_audio_source(&self, source_id: u64, captured_at: MonotonicTime, interleaved_samples: &[u8]) {
        let live_source = self.live_sources.borrow().get(&source_id).cloned();
        let Some(live_source) = live_source.filter(|live_source| live_source.track_type() == TrackType::Audio) else {
            return;
        };
        live_source.push_audio(interleaved_samples, captured_at);
    }

    pub fn add_to_live_video_source(
        &self,
        source_id: u64,
        codec_id: CodecID,
        is_keyframe: bool,
        captured_at: MonotonicTime,
        data: Vec<u8>,
    ) {
        let live_source = self.live_sources.borrow().get(&source_id).cloned();
        let Some(live_source) = live_source.filter(|live_source| live_source.track_type() == TrackType::Video) else {
            return;
        };
        let frame_data = data.into_boxed_slice();
        let flags = if is_keyframe {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        live_source.push_video_frame(codec_id, flags, captured_at, frame_data);
    }

    pub(crate) fn play_live_audio_source(
        &self,
        source_id: u64,
        source: Option<&mut LiveAudioSource>,
        format: SampleSpecification,
        label: Utf16String,
    ) -> Result<(), Misbehavior> {
        let demuxer = LiveDemuxer::create_for_audio(self.event_loop.clone(), source_id, format, label);
        let Some(playback) = source.and_then(|source| source.add_playback(demuxer.clone())) else {
            self.post(messages::PlaybackSessionLiveSourceFailed {
                session_id: self.id,
                source_id,
                error: DecoderError::with_description(DecoderErrorCategory::Memory, "Live audio source unavailable"),
            });
            return Ok(());
        };
        self.add_live_source(source_id, demuxer)?;
        self.audio_playbacks.borrow_mut().insert(source_id, playback);
        Ok(())
    }

    pub fn live_video_source(&self, source_id: u64) -> Option<Arc<LiveDemuxer>> {
        let live_source = self.live_sources.borrow().get(&source_id).cloned();
        live_source.filter(|live_source| live_source.track_type() == TrackType::Video)
    }

    pub fn end_live_source(&self, source_id: u64) {
        self.audio_playbacks.borrow_mut().remove(&source_id);
        let live_source = self.live_sources.borrow().get(&source_id).cloned();
        if let Some(live_source) = live_source {
            live_source.end();
        }
    }

    pub fn set_live_source_enabled(&self, source_id: u64, enabled: bool, picture_size: Option<IntSize>) {
        let live_source = self.live_sources.borrow().get(&source_id).cloned();
        if let Some(live_source) = live_source {
            live_source.set_enabled(enabled, picture_size);
        }
    }

    pub fn remove_live_source(&self, seek_request_id: u64, source_id: u64) {
        self.applied_seek_request_id.set(seek_request_id);
        self.audio_playbacks.borrow_mut().remove(&source_id);
        let live_source = self.live_sources.borrow_mut().remove(&source_id);
        if let Some(live_source) = live_source {
            stop_live_source(&live_source);
            self.manager.remove_media_source(&*live_source);
        }
        self.report_playback_state(self.current_playback_state());
    }

    fn current_playback_state(&self) -> PlaybackStateSnapshot {
        PlaybackStateSnapshot {
            state: self.manager.state(),
            is_playing: self.manager.is_playing(),
            available_data: self.manager.available_data(),
            playback_state_is_settled: self.manager.playback_state_is_settled(),
            current_time: self.manager.current_time(),
        }
    }

    fn report_playback_state(&self, snapshot: PlaybackStateSnapshot) {
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackSession({}): Reporting {} playing={} available={} settled={} time={} after seek {}",
                self.id,
                snapshot.state,
                snapshot.is_playing,
                snapshot.available_data as u8,
                snapshot.playback_state_is_settled,
                snapshot.current_time,
                self.applied_seek_request_id.get()
            );
        }
        self.reported_playback_state_is_settled
            .set(snapshot.playback_state_is_settled);
        self.post(messages::PlaybackSessionStateChanged {
            session_id: self.id,
            applied_seek_request_id: self.applied_seek_request_id.get(),
            state: snapshot.state,
            is_playing: snapshot.is_playing,
            available_data: snapshot.available_data,
            playback_state_is_settled: self.reported_playback_state_is_settled.get(),
            current_time: snapshot.current_time,
        });
    }

    // While reporting, the manager's description of the playback is sent to the renderer at an interval.
    pub fn set_reports_debug_info(&self, reports: bool) {
        if !reports {
            self.manager.set_debug_info_reporter(None);
            return;
        }
        let connection = self.connection.clone();
        let session_id = self.id;
        self.manager.set_debug_info_reporter(Some(Box::new(move |info| {
            let _ = connection.post(messages::PlaybackSessionDebugInfoReported { session_id, info });
        })));
    }

    fn report_media_stream_scan_states(&self) {
        let mut media_stream_sources = self.media_stream_sources.borrow_mut();
        for (stream_id, source) in media_stream_sources.iter_mut() {
            let scan_state = source.demuxer.scan_state();
            if *scan_state == source.reported_scan_state {
                continue;
            }
            source.reported_scan_state = (*scan_state).clone();
            self.post(messages::PlaybackSessionMediaStreamScanStateChanged {
                session_id: self.id,
                stream_id: *stream_id,
                scan_state: (*scan_state).clone(),
            });
        }
    }

    pub fn add_media_stream_source(&self, stream_id: u64, stream: &Arc<dyn MediaStream>) {
        let session = self.weak_self.clone();
        self.manager.add_media_source_from_stream(
            stream,
            Box::new(move |result: DecoderErrorOr<AddedTracks>| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                match result {
                    Ok(added_tracks) => {
                        let scan_state = (*added_tracks.demuxer.scan_state()).clone();
                        session.media_stream_sources.borrow_mut().insert(
                            stream_id,
                            MediaStreamSource {
                                demuxer: added_tracks.demuxer,
                                reported_scan_state: scan_state.clone(),
                            },
                        );
                        session.post(messages::PlaybackSessionMediaSourceAdded {
                            session_id: session.id,
                            stream_id,
                            audio_tracks: added_tracks.audio_tracks,
                            video_tracks: added_tracks.video_tracks,
                            preferred_audio_track: session.manager.preferred_audio_track(),
                            preferred_video_track: session.manager.preferred_video_track(),
                            start_time_realtime: session.manager.start_time_realtime(),
                            earliest_possible_position: session.manager.earliest_possible_position(),
                            scan_state,
                        });
                    }
                    Err(error) => {
                        session.post(messages::PlaybackSessionMediaStreamSourceFailed {
                            session_id: session.id,
                            stream_id,
                            error,
                        });
                    }
                }
            }),
        );
    }

    pub fn start(&self, seek_request_id: u64) {
        self.applied_seek_request_id.set(seek_request_id);
        self.manager.start();
        self.report_playback_state(self.current_playback_state());
    }

    pub fn seek(&self, seek_request_id: u64, timestamp: Duration, mode: SeekMode) {
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackSession({}): Applying seek {} to {} ({})",
                self.id,
                seek_request_id,
                timestamp,
                mode
            );
        }
        self.applied_seek_request_id.set(seek_request_id);
        self.manager.seek(timestamp, mode);
        // Seeking again while seeking changes no state, so the renderer learns the chosen timestamp from here.
        self.report_playback_state(self.current_playback_state());
    }

    pub fn set_audio_track_enabled(
        &self,
        seek_request_id: u64,
        track_identifier: u64,
        enabled: bool,
        resume_ended_playback: bool,
    ) {
        self.applied_seek_request_id.set(seek_request_id);
        let track = track_with_identifier(self.manager.audio_tracks(), track_identifier);
        if let Some(track) = &track
            && self.manager.track_is_enabled(track) != enabled
        {
            if enabled {
                let resume_ended_playback = if resume_ended_playback {
                    ResumeEndedPlayback::Yes
                } else {
                    ResumeEndedPlayback::No
                };
                self.manager.enable_an_audio_track(track, resume_ended_playback);
            } else {
                self.manager.disable_an_audio_track(track);
            }
        }
        // Reports emitted before the change carry the previous id, so the renderer relearns the state from here.
        self.report_playback_state(self.current_playback_state());
    }

    pub fn reserve_video_sink(
        &self,
        seek_request_id: u64,
        track_identifier: u64,
        handle: VideoSinkHandle,
        resume_ended_playback: bool,
    ) -> Result<(), Misbehavior> {
        if PlaybackManager::video_sink_handle_is_registered(handle) {
            return Err(Misbehavior("Duplicate video sink handle"));
        }
        self.applied_seek_request_id.set(seek_request_id);
        if let Some(track) = &track_with_identifier(self.manager.video_tracks(), track_identifier) {
            let resume_ended_playback = if resume_ended_playback {
                ResumeEndedPlayback::Yes
            } else {
                ResumeEndedPlayback::No
            };
            self.manager
                .reserve_owner_video_sink_handle(track, handle, resume_ended_playback);
            let connection = self.connection.clone();
            let session_id = self.id;
            self.manager.set_video_resize_handler(
                handle,
                Some(Box::new(move |size: Size<u32>| {
                    let _ = connection.post(messages::PlaybackSessionVideoResized {
                        session_id,
                        handle,
                        width: size.width(),
                        height: size.height(),
                    });
                })),
            );
        }
        self.report_playback_state(self.current_playback_state());
        Ok(())
    }

    pub fn disable_video_sink(&self, seek_request_id: u64, handle: VideoSinkHandle) {
        self.applied_seek_request_id.set(seek_request_id);
        self.manager.disable_video_sink_by_handle(handle);
        self.report_playback_state(self.current_playback_state());
    }

    fn add_source_buffer_demuxer(&self, source_buffer_id: u64, instance_id: u64, demuxer: &Arc<dyn Demuxer>) {
        let session = self.weak_self.clone();
        self.manager.add_media_source_from_demuxer(
            demuxer,
            Box::new(move |result: DecoderErrorOr<AddedTracks>| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                match result {
                    Ok(added_tracks) => {
                        // A source buffer's ranges reach the renderer with each append or removal that it completes.
                        session.post(messages::PlaybackSessionSourceBufferMediaSourceAdded {
                            session_id: session.id,
                            source_buffer_id,
                            audio_tracks: added_tracks.audio_tracks,
                            video_tracks: added_tracks.video_tracks,
                            preferred_audio_track: session.manager.preferred_audio_track(),
                            preferred_video_track: session.manager.preferred_video_track(),
                            start_time_realtime: session.manager.start_time_realtime(),
                            earliest_possible_position: session.manager.earliest_possible_position(),
                        });
                        session.finish_source_buffer_track_addition(
                            source_buffer_id,
                            instance_id,
                            TrackAdditionOutcome::Added,
                        );
                    }
                    Err(error) => {
                        ak::dbgln!(
                            "PlaybackSession({}): Could not add the tracks of source buffer {}: {}",
                            session.id,
                            source_buffer_id,
                            error.description()
                        );
                        session.finish_source_buffer_track_addition(
                            source_buffer_id,
                            instance_id,
                            TrackAdditionOutcome::Failed,
                        );
                    }
                }
            }),
        );
    }

    fn finish_source_buffer_track_addition(
        &self,
        source_buffer_id: u64,
        instance_id: u64,
        outcome: TrackAdditionOutcome,
    ) {
        let held_messages = {
            // The renderer may have destroyed the source buffer while its tracks were being added, and may have created
            // another with the same ID since, which has nothing to do with these tracks.
            let mut source_buffers = self.source_buffers.borrow_mut();
            let Some(source_buffer) = source_buffers
                .get_mut(&source_buffer_id)
                .filter(|source_buffer| source_buffer.instance_id == instance_id)
            else {
                return;
            };
            assert!(source_buffer.is_adding_tracks);
            source_buffer.is_adding_tracks = false;

            let mut held_messages = std::mem::take(&mut source_buffer.held_messages);
            if outcome == TrackAdditionOutcome::Failed {
                source_buffer.demuxer_in_playback = None;
                // The segment's tracks cannot be played, so the append that delivered it fails, and nothing it produced
                // is reported. The renderer's append error algorithm resets the parser.
                let failed_append_generation = source_buffer.first_initialization_segment_append_generation;
                held_messages.retain(|message| message.append_generation != Some(failed_append_generation));
                self.post(messages::SourceBufferAppendFailed {
                    session_id: self.id,
                    source_buffer_id,
                    append_generation: failed_append_generation,
                    state: self.published_state_for_renderer(source_buffer),
                });
            }
            held_messages
        };
        for message in held_messages {
            (message.send)();
        }
    }

    fn send_or_hold(source_buffer: &mut SourceBuffer, append_generation: Option<u64>, send: Box<dyn FnOnce()>) {
        if !source_buffer.is_adding_tracks {
            send();
            return;
        }
        source_buffer.held_messages.push(HeldMessage {
            append_generation,
            send,
        });
    }

    fn handle_first_initialization_segment(&self, source_buffer_id: u64, segment: InitializationSegmentData) {
        let demuxer_to_add = {
            let mut source_buffers = self.source_buffers.borrow_mut();
            let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
                return;
            };
            source_buffer.first_initialization_segment_append_generation = source_buffer.append_generation;

            if !segment.audio_tracks.is_empty() || !segment.video_tracks.is_empty() {
                let demuxer: Arc<dyn Demuxer> = segment.demuxer.clone();
                source_buffer.is_adding_tracks = true;
                source_buffer.demuxer_in_playback = Some(demuxer.clone());
                Some((source_buffer.instance_id, demuxer))
            } else {
                None
            }
        };
        if let Some((instance_id, demuxer)) = demuxer_to_add {
            self.add_source_buffer_demuxer(source_buffer_id, instance_id, &demuxer);
        }

        let mut source_buffers = self.source_buffers.borrow_mut();
        let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
            return;
        };
        let append_generation = source_buffer.append_generation;
        let connection = self.connection.clone();
        let session_id = self.id;
        let InitializationSegmentData {
            audio_tracks,
            video_tracks,
            text_tracks,
            ..
        } = segment;
        Self::send_or_hold(
            source_buffer,
            Some(append_generation),
            Box::new(move || {
                let _ = connection.post(messages::SourceBufferFirstInitializationSegmentReceived {
                    session_id,
                    source_buffer_id,
                    audio_tracks,
                    video_tracks,
                    text_tracks,
                });
            }),
        );
    }

    pub fn create_source_buffer(&self, source_buffer_id: u64) -> Result<(), Misbehavior> {
        if self.source_buffers.borrow().contains_key(&source_buffer_id) {
            return Err(Misbehavior("Duplicate source buffer ID"));
        }
        if self.source_buffers.borrow().len() >= MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION {
            return Err(Misbehavior("Too many source buffers"));
        }

        let mut processor = SourceBufferProcessor::new();
        processor.set_duration_change_callback(Some(Box::new({
            let connection = self.connection.clone();
            let session_id = self.id;
            move |duration| {
                let _ = connection.post(messages::SourceBufferDurationReceived {
                    session_id,
                    source_buffer_id,
                    duration,
                });
            }
        })));
        processor.set_first_initialization_segment_callback(Some(Box::new({
            let session = self.weak_self.clone();
            move |segment| {
                if let Some(session) = session.upgrade() {
                    session.handle_first_initialization_segment(source_buffer_id, segment);
                }
            }
        })));
        processor.set_append_error_callback(Some(Box::new({
            let session = self.weak_self.clone();
            move || {
                let Some(session) = session.upgrade() else {
                    return;
                };
                if let Some(source_buffer) = session.source_buffers.borrow_mut().get_mut(&source_buffer_id) {
                    source_buffer.append_outcome = AppendOutcome::Failed;
                }
            }
        })));
        processor.set_coded_frame_processing_done_callback(Some(Box::new({
            let session = self.weak_self.clone();
            move |group_end_timestamp| {
                let Some(session) = session.upgrade() else {
                    return;
                };
                let mut source_buffers = session.source_buffers.borrow_mut();
                let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
                    return;
                };
                let append_generation = source_buffer.append_generation;
                let connection = session.connection.clone();
                let session_id = session.id;
                Self::send_or_hold(
                    source_buffer,
                    Some(append_generation),
                    Box::new(move || {
                        let _ = connection.post(messages::SourceBufferCodedFramesProcessed {
                            session_id,
                            source_buffer_id,
                            group_end_timestamp,
                        });
                    }),
                );
            }
        })));
        processor.set_append_done_callback(Some(Box::new({
            let session = self.weak_self.clone();
            move || {
                let Some(session) = session.upgrade() else {
                    return;
                };
                if let Some(source_buffer) = session.source_buffers.borrow_mut().get_mut(&source_buffer_id) {
                    source_buffer.append_outcome = AppendOutcome::Completed;
                }
            }
        })));

        let instance_id = self.next_source_buffer_instance_id.get();
        self.next_source_buffer_instance_id.set(instance_id.wrapping_add(1));
        self.source_buffers.borrow_mut().insert(
            source_buffer_id,
            SourceBuffer {
                processor: Rc::new(RefCell::new(processor)),
                instance_id,
                pending_append_data: Vec::new(),
                append_outcome: AppendOutcome::Pending,
                append_generation: 0,
                has_parser: false,
                demuxer_in_playback: None,
                is_adding_tracks: false,
                first_initialization_segment_append_generation: 0,
                held_messages: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn destroy_source_buffer(&self, source_buffer_id: u64) {
        let source_buffer = self.source_buffers.borrow_mut().remove(&source_buffer_id);
        drop(source_buffer);
    }

    pub fn remove_source_buffer_media_source(&self, seek_request_id: u64, source_buffer_id: u64) {
        self.applied_seek_request_id.set(seek_request_id);
        let removed = {
            let mut source_buffers = self.source_buffers.borrow_mut();
            source_buffers.get_mut(&source_buffer_id).and_then(|source_buffer| {
                let demuxer_in_playback = source_buffer.demuxer_in_playback.take()?;
                Some((
                    demuxer_in_playback,
                    source_buffer.is_adding_tracks,
                    source_buffer.instance_id,
                ))
            })
        };
        if let Some((demuxer_in_playback, is_adding_tracks, instance_id)) = removed {
            self.manager.remove_media_source(&*demuxer_in_playback);
            // The manager abandons an addition that is still in progress, so the messages it held are released here.
            if is_adding_tracks {
                self.finish_source_buffer_track_addition(
                    source_buffer_id,
                    instance_id,
                    TrackAdditionOutcome::Abandoned,
                );
            }
        }
        self.report_playback_state(self.current_playback_state());
    }

    pub fn set_source_buffer_content_type(&self, source_buffer_id: u64, subtype: &str) -> Result<(), Misbehavior> {
        let Some(processor) = self.source_buffer_processor(source_buffer_id) else {
            return Ok(());
        };

        let parser: Box<dyn ByteStreamParser> = match subtype {
            "webm" => Box::new(WebMByteStreamParser::new()),
            "mp4" => Box::new(ISOBMFFByteStreamParser::new()),
            _ => return Err(Misbehavior("Unsupported source buffer content type")),
        };
        processor
            .borrow_mut()
            .run(Command::SetParser(commands::SetParser { parser }));
        if let Some(source_buffer) = self.source_buffers.borrow_mut().get_mut(&source_buffer_id) {
            source_buffer.has_parser = true;
        }
        Ok(())
    }

    pub fn add_to_source_buffer_input(&self, source_buffer_id: u64, data: &[u8]) {
        if let Some(source_buffer) = self.source_buffers.borrow_mut().get_mut(&source_buffer_id) {
            source_buffer.pending_append_data.extend_from_slice(data);
        }
    }

    pub fn run_source_buffer_append(&self, source_buffer_id: u64, append_generation: u64) -> Result<(), Misbehavior> {
        let (processor, data) = {
            let mut source_buffers = self.source_buffers.borrow_mut();
            let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
                return Ok(());
            };
            if !source_buffer.has_parser {
                return Err(Misbehavior("Appending to a source buffer that has no content type"));
            }
            let data = std::mem::take(&mut source_buffer.pending_append_data);

            source_buffer.append_outcome = AppendOutcome::Pending;
            source_buffer.append_generation = append_generation;
            (source_buffer.processor.clone(), data)
        };
        processor
            .borrow_mut()
            .run(Command::BufferAppend(commands::BufferAppend { data }));
        // The renderer may stop holding the media element once the append is done, so it must first learn whether the
        // data that the append delivered can still change the playback state.
        self.manager.update_whether_playback_state_is_settled();

        // The callbacks run within the append and may have destroyed this source buffer's entry.
        let mut source_buffers = self.source_buffers.borrow_mut();
        let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
            return Ok(());
        };
        let state = self.published_state_for_renderer(source_buffer);
        let connection = self.connection.clone();
        let session_id = self.id;
        match source_buffer.append_outcome {
            AppendOutcome::Completed => {
                Self::send_or_hold(
                    source_buffer,
                    Some(append_generation),
                    Box::new(move || {
                        let _ = connection.post(messages::SourceBufferAppendCompleted {
                            session_id,
                            source_buffer_id,
                            append_generation,
                            state,
                        });
                    }),
                );
            }
            AppendOutcome::Failed => {
                Self::send_or_hold(
                    source_buffer,
                    Some(append_generation),
                    Box::new(move || {
                        let _ = connection.post(messages::SourceBufferAppendFailed {
                            session_id,
                            source_buffer_id,
                            append_generation,
                            state,
                        });
                    }),
                );
            }
            AppendOutcome::Pending => unreachable!(),
        }
        Ok(())
    }

    pub fn remove_source_buffer_coded_frames(&self, source_buffer_id: u64, start: Duration, end: Duration) {
        let Some(processor) = self.source_buffer_processor(source_buffer_id) else {
            return;
        };
        processor
            .borrow_mut()
            .run(Command::CodedFrameRemoval(commands::CodedFrameRemoval { start, end }));
        let mut source_buffers = self.source_buffers.borrow_mut();
        let Some(source_buffer) = source_buffers.get_mut(&source_buffer_id) else {
            return;
        };
        let state = self.published_state_for_renderer(source_buffer);
        let connection = self.connection.clone();
        let session_id = self.id;
        Self::send_or_hold(
            source_buffer,
            None,
            Box::new(move || {
                let _ = connection.post(messages::SourceBufferRemovalCompleted {
                    session_id,
                    source_buffer_id,
                    state,
                });
            }),
        );
    }

    pub fn run_source_buffer_coded_frame_eviction(&self, source_buffer_id: u64, new_data_size: usize) {
        let Some(processor) = self.source_buffer_processor(source_buffer_id) else {
            return;
        };
        // Eviction runs against our own playback position, so that the renderer never needs to ask for it.
        let current_time = self.manager.current_time();
        processor
            .borrow_mut()
            .run(Command::CodedFrameEviction(commands::CodedFrameEviction {
                new_data_size,
                current_time,
            }));
    }

    pub fn source_buffer_published_state(&self, source_buffer_id: u64) -> Option<PublishedState> {
        let source_buffers = self.source_buffers.borrow();
        let source_buffer = source_buffers.get(&source_buffer_id)?;
        Some(self.published_state_for_renderer(source_buffer))
    }

    // The renderer predicts from the evictable bytes whether an append fits without waiting for eviction, so they are
    // counted against our playback position whenever the state is sent.
    fn published_state_for_renderer(&self, source_buffer: &SourceBuffer) -> PublishedState {
        let processor = source_buffer.processor.borrow();
        let mut state = processor.published_state().clone();
        let current_time = self.manager.current_time();
        state.evictable_bytes = processor.evictable_bytes(current_time) as u64;
        state.evictable_bytes_position = current_time;
        state
    }

    pub fn run_source_buffer_command(&self, source_buffer_id: u64, command: Command) {
        let Some(processor) = self.source_buffer_processor(source_buffer_id) else {
            return;
        };
        processor.borrow_mut().run(command);
    }

    // The processor is run with no borrow of the source buffers held, as its callbacks reach them.
    fn source_buffer_processor(&self, source_buffer_id: u64) -> Option<Rc<RefCell<SourceBufferProcessor>>> {
        self.source_buffers
            .borrow()
            .get(&source_buffer_id)
            .map(|source_buffer| source_buffer.processor.clone())
    }
}
