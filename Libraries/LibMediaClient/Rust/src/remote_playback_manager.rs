/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::callback_slot::CallbackSlot;
use crate::client::{Client, media_server_gone_error};
use crate::event_loop::current_event_loop;
use crate::ipc_types::{media_client, media_server};
use crate::promise::Promise;
use crate::remote_live_source::RemoteLiveSource;
use crate::remote_media_stream::RemoteMediaStream;
use crate::remote_source_buffer::RemoteSourceBuffer;
use ak::time::{Duration, UnixDateTime};
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libipc_rust::CallError;
use libmedia_rust::decoder_error::DecoderError;
use libmedia_rust::demuxer_scan_state::{CombinedScanState, DemuxerScanState};
use libmedia_rust::gfx::Size;
use libmedia_rust::media_source_extensions::MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION;
use libmedia_rust::media_time::MediaTimeReader;
use libmedia_rust::media_timeline::MediaTimeline;
use libmedia_rust::playback_debug_info::PlaybackDebugInfo;
use libmedia_rust::playback_manager::{buffered_time_ranges_of_sources, seekable_time_range};
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::{SeekDecision, SeekMode};
use libmedia_rust::time_ranges::{BufferedRanges, Range};
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_sink_handle::{VideoSinkHandle, allocate_video_sink_handle};
use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

mod server_replacement;

use server_replacement::{ServerReplacement, SessionSettings};

const PLAYBACK_MANAGER_DEBUG: bool = false;

#[derive(Clone)]
pub struct AddedTracks {
    pub audio_tracks: Vec<Track>,
    pub video_tracks: Vec<Track>,
}

pub type AddMediaSourcePromise = Promise<AddedTracks, DecoderError>;

pub type PlaybackManagerCallback = Rc<dyn Fn()>;
pub type DurationChangeCallback = Rc<dyn Fn(Duration)>;
pub type SeekDecidedCallback = Rc<dyn Fn(SeekDecision)>;
pub type ErrorCallback = Rc<dyn Fn(DecoderError)>;
pub type VideoResizeHandler = Rc<dyn Fn(Size<u32>)>;

struct VideoSink {
    track_identifier: u64,
    ticking: Option<bool>,
    on_resize: Option<VideoResizeHandler>,
}

struct MediaStreamSource {
    audio_tracks: Vec<Track>,
    video_tracks: Vec<Track>,
    scan_state: DemuxerScanState,
    // Unset while another server than the one that reported the tracks opens the media again.
    is_open: bool,
}

struct LiveSource {
    source: Rc<RemoteLiveSource>,
    audio_tracks: Vec<Track>,
    video_tracks: Vec<Track>,
}

struct SourceBufferSource {
    source_buffer: Weak<RemoteSourceBuffer>,
    audio_tracks: Vec<Track>,
    video_tracks: Vec<Track>,
    // Tracks that the server reports after the removal was requested are ignored.
    is_removed: bool,
}

// The renderer's face of a playback session in the media server. It mirrors what the server reports and reads the
// playback clock through shared memory, so nothing a script observes waits on the server.
pub struct RemotePlaybackManager {
    client: RefCell<Option<Rc<Client>>>,
    debug_info_reporter: CallbackSlot<PlaybackManagerCallback>,
    latest_debug_info: RefCell<Option<PlaybackDebugInfo>>,
    session_id: u64,
    settings: SessionSettings,
    server_replacement: ServerReplacement,

    time_reader: RefCell<Option<MediaTimeReader>>,
    timeline: Cell<MediaTimeline>,
    duration_is_set_by_owner: Cell<bool>,
    start_time_realtime: Cell<Option<UnixDateTime>>,
    is_in_error_state: Cell<bool>,
    audio_tracks: RefCell<Vec<Track>>,
    video_tracks: RefCell<Vec<Track>>,
    preferred_audio_track: RefCell<Option<Track>>,
    preferred_video_track: RefCell<Option<Track>>,

    state: Cell<PlaybackState>,
    is_playing: Cell<bool>,
    available_data: Cell<AvailableData>,

    // A seek reports its target as the current time until the server has chosen where it lands. State reported
    // before the server applied the latest seek request is stale, and is ignored.
    latest_seek_request_id: Cell<u64>,
    // Track changes also advance the seek request ID, so they don't supersede the decision for the latest seek.
    request_id_of_latest_seek: Cell<u64>,
    // Set from a seek until the server reports its state after applying the seek, unless the seek is skipped.
    seek_is_beginning: Cell<bool>,
    mode: Cell<PlaybackMode>,
    // Set once an ended live playback is played, which the server goes on with from what is being captured, until the
    // server reports that it has.
    live_playback_is_resuming: Cell<bool>,
    latest_reported_seek_request_id: Cell<u64>,
    server_playback_state_is_settled: Cell<bool>,
    seek_timestamp: Cell<Duration>,

    enabled_audio_tracks: RefCell<HashSet<u64>>,
    video_sinks: RefCell<HashMap<VideoSinkHandle, VideoSink>>,
    streams: RefCell<Vec<Weak<RemoteMediaStream>>>,
    media_stream_sources: RefCell<HashMap<u64, MediaStreamSource>>,
    source_buffers: RefCell<HashMap<u64, SourceBufferSource>>,
    pending_media_stream_sources: RefCell<HashMap<u64, Rc<AddMediaSourcePromise>>>,
    live_sources: RefCell<HashMap<u64, LiveSource>>,

    on_playback_state_change: CallbackSlot<PlaybackManagerCallback>,
    on_playback_state_settled_change: CallbackSlot<PlaybackManagerCallback>,
    on_duration_change: CallbackSlot<DurationChangeCallback>,
    on_buffered_ranges_change: CallbackSlot<PlaybackManagerCallback>,
    // Called for each seek, before any state change the seek causes.
    on_seek_decided: CallbackSlot<SeekDecidedCallback>,
    // Called whenever an input of the seekable ranges changes: the duration, the buffered ranges, or the live seekable
    // range.
    on_seekable_ranges_change: CallbackSlot<PlaybackManagerCallback>,
    on_error: CallbackSlot<ErrorCallback>,
}

fn call(callback: &CallbackSlot<PlaybackManagerCallback>) {
    if let Some(callback) = callback.get() {
        callback();
    }
}

impl RemotePlaybackManager {
    // The audio plays as part of the group.
    pub fn create(audio_group: PlaybackGroupId, mode: PlaybackMode) -> Rc<Self> {
        let client = match Client::acquire() {
            Ok(client) => client,
            Err(error) => {
                ak::dbgln!("MediaClient: Could not reach the media server for playback: {error}");
                return Self::create_without_media_server();
            }
        };
        let playback_manager = Rc::new(Self::new(Some(Rc::clone(&client)), client.allocate_id(), audio_group));
        playback_manager.mode.set(mode);
        playback_manager.create_session(&client);
        if mode == PlaybackMode::Live {
            playback_manager.set_duration(Duration::max());
        }
        playback_manager
    }

    pub fn create_without_media_server() -> Rc<Self> {
        let playback_manager = Rc::new(Self::new(None, 0, PlaybackGroupId::default()));
        // The owner installs its error handler after creation, so the failure reaches it from the event loop.
        let weak_playback_manager = Rc::downgrade(&playback_manager);
        current_event_loop().deferred_invoke_local(move || {
            if let Some(playback_manager) = weak_playback_manager.upgrade() {
                playback_manager.handle_connection_lost(media_server_gone_error());
            }
        });
        playback_manager
    }

    fn new(client: Option<Rc<Client>>, session_id: u64, audio_group: PlaybackGroupId) -> Self {
        Self {
            client: RefCell::new(client),
            debug_info_reporter: CallbackSlot::new(),
            latest_debug_info: RefCell::new(None),
            session_id,
            settings: SessionSettings::new(audio_group),
            server_replacement: ServerReplacement::new(),
            time_reader: RefCell::new(None),
            timeline: Cell::new(MediaTimeline::default()),
            duration_is_set_by_owner: Cell::new(false),
            start_time_realtime: Cell::new(None),
            is_in_error_state: Cell::new(false),
            audio_tracks: RefCell::new(Vec::new()),
            video_tracks: RefCell::new(Vec::new()),
            preferred_audio_track: RefCell::new(None),
            preferred_video_track: RefCell::new(None),
            state: Cell::new(PlaybackState::Starting),
            is_playing: Cell::new(false),
            available_data: Cell::new(AvailableData::None),
            latest_seek_request_id: Cell::new(0),
            request_id_of_latest_seek: Cell::new(0),
            seek_is_beginning: Cell::new(false),
            mode: Cell::new(PlaybackMode::Default),
            live_playback_is_resuming: Cell::new(false),
            latest_reported_seek_request_id: Cell::new(0),
            server_playback_state_is_settled: Cell::new(true),
            seek_timestamp: Cell::new(Duration::zero()),
            enabled_audio_tracks: RefCell::new(HashSet::new()),
            video_sinks: RefCell::new(HashMap::new()),
            streams: RefCell::new(Vec::new()),
            media_stream_sources: RefCell::new(HashMap::new()),
            source_buffers: RefCell::new(HashMap::new()),
            pending_media_stream_sources: RefCell::new(HashMap::new()),
            live_sources: RefCell::new(HashMap::new()),
            on_playback_state_change: CallbackSlot::new(),
            on_playback_state_settled_change: CallbackSlot::new(),
            on_duration_change: CallbackSlot::new(),
            on_buffered_ranges_change: CallbackSlot::new(),
            on_seek_decided: CallbackSlot::new(),
            on_seekable_ranges_change: CallbackSlot::new(),
            on_error: CallbackSlot::new(),
        }
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn client(&self) -> Option<Rc<Client>> {
        self.client.borrow().clone()
    }

    pub fn duration(&self) -> Duration {
        self.timeline.get().duration
    }

    pub fn start_time_realtime(&self) -> Option<UnixDateTime> {
        self.start_time_realtime.get()
    }

    pub fn earliest_possible_position(&self) -> Duration {
        self.timeline.get().earliest_possible_position
    }

    pub fn video_tracks(&self) -> Vec<Track> {
        self.video_tracks.borrow().clone()
    }

    pub fn audio_tracks(&self) -> Vec<Track> {
        self.audio_tracks.borrow().clone()
    }

    pub fn preferred_video_track(&self) -> Option<Track> {
        self.preferred_video_track.borrow().clone()
    }

    pub fn preferred_audio_track(&self) -> Option<Track> {
        self.preferred_audio_track.borrow().clone()
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing.get()
    }

    pub fn available_data(&self) -> AvailableData {
        self.available_data.get()
    }

    // Whether the playback state can only change through further input, such as more data or a seek.
    // Until the server reports where a seek landed, current_time() returns the requested timestamp, which a fast
    // seek may move earlier.
    pub fn knows_where_latest_seek_landed(&self) -> bool {
        !self.seek_is_beginning.get()
    }

    pub fn set_on_playback_state_change(&self, callback: Option<PlaybackManagerCallback>) {
        self.on_playback_state_change.set(callback);
    }

    pub fn set_on_playback_state_settled_change(&self, callback: Option<PlaybackManagerCallback>) {
        self.on_playback_state_settled_change.set(callback);
    }

    pub fn set_on_duration_change(&self, callback: Option<DurationChangeCallback>) {
        self.on_duration_change.set(callback);
    }

    pub fn set_on_buffered_ranges_change(&self, callback: Option<PlaybackManagerCallback>) {
        self.on_buffered_ranges_change.set(callback);
    }

    pub fn set_on_seek_decided(&self, callback: Option<SeekDecidedCallback>) {
        self.on_seek_decided.set(callback);
    }

    pub fn set_on_seekable_ranges_change(&self, callback: Option<PlaybackManagerCallback>) {
        self.on_seekable_ranges_change.set(callback);
    }

    pub fn set_on_error(&self, callback: Option<ErrorCallback>) {
        self.on_error.set(callback);
    }

    // What is not sent while another server opens the media again is sent once it has.
    fn can_send(&self) -> bool {
        !self.server_replacement.is_reopening_media()
            && self.client.borrow().as_ref().is_some_and(|client| client.is_open())
    }

    fn send<M: libipc_rust::wire::EndpointMessage<Endpoint = media_server::Endpoint>>(&self, message: M) {
        let client = self.client();
        if let Some(client) = client {
            client.post(message);
        }
    }

    pub fn set_duration(&self, duration: Duration) {
        self.duration_is_set_by_owner.set(true);
        self.timeline.set(MediaTimeline {
            duration,
            ..self.timeline.get()
        });
        if self.can_send() {
            self.send(media_server::messages::SetDuration {
                session_id: self.session_id,
                duration,
            });
        }
        self.dispatch_seekable_ranges_change();
    }

    pub fn current_time(&self) -> Duration {
        let timeline = self.timeline.get();
        let time = match self.state() {
            PlaybackState::Ended => {
                // Media without an end stays where it ended.
                if timeline.duration != Duration::max() {
                    return timeline.duration;
                }
                match self.time_reader.borrow().as_ref() {
                    Some(time_reader) => time_reader.current_time(),
                    None => Duration::zero(),
                }
            }
            PlaybackState::BeginningSeek | PlaybackState::Seeking => self.seek_timestamp.get(),
            _ => match self.time_reader.borrow().as_ref() {
                Some(time_reader) => time_reader.current_time(),
                None => self.seek_timestamp.get(),
            },
        };
        std::cmp::min(time, timeline.duration)
    }

    pub fn reserve_video_sink_handle(&self, track_identifier: u64) -> VideoSinkHandle {
        let handle = allocate_video_sink_handle();
        self.video_sinks.borrow_mut().insert(
            handle,
            VideoSink {
                track_identifier,
                ticking: None,
                on_resize: None,
            },
        );
        let resume_ended_playback = self.state() != PlaybackState::Ended;
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::ReserveVideoSink {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                track_identifier,
                handle,
                resume_ended_playback,
            });
        }
        self.dispatch_buffered_ranges_change();
        handle
    }

    pub fn disable_video_sink_by_handle(&self, handle: VideoSinkHandle) {
        let removed_sink = self.video_sinks.borrow_mut().remove(&handle);
        drop(removed_sink);
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::DisableVideoSink {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                handle,
            });
        }
        self.dispatch_buffered_ranges_change();
    }

    pub fn set_video_sink_ticking(&self, handle: VideoSinkHandle, ticking: bool) {
        if let Some(sink) = self.video_sinks.borrow_mut().get_mut(&handle) {
            sink.ticking = Some(ticking);
        }
        if self.can_send() {
            self.send(media_server::messages::SetVideoSinkTicking {
                session_id: self.session_id,
                handle,
                ticking,
            });
        }
    }

    pub fn set_video_resize_handler(&self, handle: VideoSinkHandle, handler: Option<VideoResizeHandler>) {
        let previous_handler = match self.video_sinks.borrow_mut().get_mut(&handle) {
            Some(sink) => std::mem::replace(&mut sink.on_resize, handler),
            None => handler,
        };
        drop(previous_handler);
    }

    pub fn enable_an_audio_track(&self, track_identifier: u64) {
        // Once the end has been observed here, the element is paused at the duration, so the server must not resume.
        let resume_ended_playback = self.state() != PlaybackState::Ended;
        self.enabled_audio_tracks.borrow_mut().insert(track_identifier);
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::SetAudioTrackEnabled {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                track_identifier,
                enabled: true,
                resume_ended_playback,
            });
        }
        self.dispatch_buffered_ranges_change();
    }

    pub fn disable_an_audio_track(&self, track_identifier: u64) {
        self.enabled_audio_tracks.borrow_mut().remove(&track_identifier);
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::SetAudioTrackEnabled {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                track_identifier,
                enabled: false,
                resume_ended_playback: false,
            });
        }
        self.dispatch_buffered_ranges_change();
    }

    pub fn add_media_source(&self, stream: &Rc<RemoteMediaStream>) -> Rc<AddMediaSourcePromise> {
        let promise = AddMediaSourcePromise::construct();
        let client = self.client().filter(|_| self.can_send());
        let Some(client) = client else {
            promise.reject(media_server_gone_error());
            return promise;
        };
        // NB: The server may have been replaced since the stream was created, when nothing played from it yet.
        if stream.has_lost_its_server_to(&client) {
            stream.open_on(&client);
        }
        self.streams.borrow_mut().push(Rc::downgrade(stream));
        self.pending_media_stream_sources
            .borrow_mut()
            .insert(stream.id(), Rc::clone(&promise));
        self.send(media_server::messages::AddMediaStreamSource {
            session_id: self.session_id,
            stream_id: stream.id(),
        });
        promise
    }

    pub(crate) fn add_live_source(&self, source: Rc<RemoteLiveSource>) {
        let id = source.id();
        self.live_sources.borrow_mut().insert(
            id,
            LiveSource {
                source,
                audio_tracks: Vec::new(),
                video_tracks: Vec::new(),
            },
        );
    }

    pub fn remove_live_source(&self, source: &RemoteLiveSource) {
        let live_source = self.live_sources.borrow_mut().remove(&source.id());
        let Some(live_source) = live_source else {
            return;
        };
        live_source.source.removed();
        self.remove_tracks_from_playback(&live_source.audio_tracks, &live_source.video_tracks);
        // The server also abandons a source that is still being added.
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::RemoveLiveSource {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                source_id: source.id(),
            });
        }
        self.dispatch_buffered_ranges_change();
    }

    pub(crate) fn live_source_added(&self, source_id: u64, track: Track) {
        let source = {
            let mut live_sources = self.live_sources.borrow_mut();
            let Some(live_source) = live_sources.get_mut(&source_id) else {
                return;
            };
            if track.r#type() == TrackType::Audio {
                self.audio_tracks.borrow_mut().push(track.clone());
                live_source.audio_tracks.push(track.clone());
            } else {
                self.video_tracks.borrow_mut().push(track.clone());
                live_source.video_tracks.push(track.clone());
            }
            Rc::clone(&live_source.source)
        };
        source.track_added(track);
    }

    pub(crate) fn live_source_failed(&self, source_id: u64, error: DecoderError) {
        let source = self
            .live_sources
            .borrow()
            .get(&source_id)
            .map(|live_source| Rc::clone(&live_source.source));
        if let Some(source) = source {
            source.failed(error);
        }
    }

    pub(crate) fn live_source_keyframe_needed(&self, source_id: u64) {
        let source = self
            .live_sources
            .borrow()
            .get(&source_id)
            .map(|live_source| Rc::clone(&live_source.source));
        if let Some(source) = source {
            source.keyframe_needed();
        }
    }

    pub fn start(&self) {
        self.settings.is_started.set(true);
        // The state the server settles in before starting does not account for the start.
        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::StartPlayback {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
            });
        }
    }

    pub fn play(&self) {
        self.settings.is_asked_to_play.set(true);
        if !self.can_send() {
            return;
        }
        self.send(media_server::messages::Play {
            session_id: self.session_id,
        });
        if self.mode.get() == PlaybackMode::Live && self.state.get() == PlaybackState::Ended {
            let previous_state = self.state();
            self.live_playback_is_resuming.set(true);
            if self.state() != previous_state {
                self.dispatch_state_change();
            }
        }
    }

    pub fn pause(&self) {
        self.settings.is_asked_to_play.set(false);
        if self.can_send() {
            self.send(media_server::messages::Pause {
                session_id: self.session_id,
            });
        }
    }

    pub fn seek(self: &Rc<Self>, timestamp: Duration, mode: SeekMode) {
        self.server_replacement.seek_was_requested();
        self.seek_timestamp.set(timestamp);
        self.advance_seek_request_id();
        let seek_request_id = self.latest_seek_request_id.get();
        self.request_id_of_latest_seek.set(seek_request_id);
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "RemotePlaybackManager({}): Requesting seek {} to {:?} ({}) in {}",
                self.session_id,
                seek_request_id,
                timestamp,
                mode,
                self.state()
            );
        }
        if !self.server_replacement.is_reopening_media() {
            let manager = Rc::downgrade(self);
            self.send_seek(timestamp, mode, move |decision| {
                if let Some(manager) = manager.upgrade() {
                    manager.seek_decided(seek_request_id, decision);
                }
            });
        }
        let previous_state = self.state();
        self.seek_is_beginning.set(true);
        if self.state() != previous_state {
            self.dispatch_state_change();
        }
    }

    fn send_seek(&self, timestamp: Duration, mode: SeekMode, decide: impl FnOnce(SeekDecision) + 'static) {
        let Some(client) = self.client() else {
            current_event_loop().deferred_invoke_local(move || decide(SeekDecision::Skip));
            return;
        };
        let request = media_server::messages::Seek {
            session_id: self.session_id,
            seek_request_id: self.latest_seek_request_id.get(),
            timestamp,
            mode,
        };
        if let Err(unsent) = client.connection.call_local(request, move |result| match result {
            Ok(response) => decide(response.decision),
            Err(CallError::Abandoned) => decide(SeekDecision::Skip),
            // NB: The loss of the connection decides what becomes of the seek.
            Err(CallError::Disconnected) => {}
        }) {
            current_event_loop().deferred_invoke_local(move || unsent.fail());
        }
    }

    pub fn state(&self) -> PlaybackState {
        // The server only reports a seek's state once it has decided that the seek goes ahead.
        if self.seek_is_beginning.get() && self.state.get() != PlaybackState::Seeking {
            return PlaybackState::BeginningSeek;
        }
        if self.live_playback_is_resuming.get() {
            return PlaybackState::Playing;
        }
        self.state.get()
    }

    pub fn set_volume(&self, volume: f64) {
        self.settings.volume.set(volume);
        if self.can_send() {
            self.send(media_server::messages::SetVolume {
                session_id: self.session_id,
                volume,
            });
        }
    }

    pub fn set_playback_rate(&self, rate: f32) {
        self.settings.playback_rate.set(rate);
        if self.can_send() {
            self.send(media_server::messages::SetPlaybackRate {
                session_id: self.session_id,
                rate,
            });
        }
    }

    // While a reporter is set, the server describes the playback at an interval, and the reporter hears of each.
    pub fn set_debug_info_reporter(&self, reporter: Option<PlaybackManagerCallback>) {
        let was_reporting = self.debug_info_reporter.is_set();
        let previous_reporter = self.debug_info_reporter.replace(reporter);
        drop(previous_reporter);
        let reports = self.debug_info_reporter.is_set();
        if !reports {
            self.clear_latest_debug_info();
        }
        if reports != was_reporting && self.can_send() {
            self.send(media_server::messages::SetPlaybackSessionReportsDebugInfo {
                session_id: self.session_id,
                reports,
            });
        }
    }

    pub(crate) fn debug_info_reported(&self, info: PlaybackDebugInfo) {
        if let Some(reporter) = self.debug_info_reporter.get() {
            *self.latest_debug_info.borrow_mut() = Some(info);
            reporter();
        }
    }

    pub fn latest_debug_info(&self) -> Ref<'_, Option<PlaybackDebugInfo>> {
        self.latest_debug_info.borrow()
    }

    pub fn clear_latest_debug_info(&self) {
        self.latest_debug_info.take();
    }

    pub fn set_audio_group(&self, audio_group: PlaybackGroupId) {
        self.settings.audio_group.set(audio_group);
        if self.can_send() {
            self.send(media_server::messages::SetAudioGroup {
                session_id: self.session_id,
                audio_group,
            });
        }
    }

    pub fn playback_state_is_settled(&self) -> bool {
        if self.server_replacement.is_reopening_media() {
            return false;
        }
        if !self.can_send() {
            return true;
        }
        // The server reports its state once it has applied each request.
        if self.latest_reported_seek_request_id.get() != self.latest_seek_request_id.get() {
            return false;
        }
        self.server_playback_state_is_settled.get()
    }

    fn advance_seek_request_id(&self) {
        let was_settled = self.playback_state_is_settled();
        self.latest_seek_request_id
            .set(self.latest_seek_request_id.get().wrapping_add(1));
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
    }

    fn dispatch_playback_state_settled_change_if_changed(&self, was_settled: bool) {
        if self.playback_state_is_settled() != was_settled {
            call(&self.on_playback_state_settled_change);
        }
    }

    fn dispatch_state_change(&self) {
        call(&self.on_playback_state_change);
    }

    fn dispatch_buffered_ranges_change(&self) {
        call(&self.on_buffered_ranges_change);
        self.dispatch_seekable_ranges_change();
    }

    fn dispatch_seekable_ranges_change(&self) {
        call(&self.on_seekable_ranges_change);
    }

    fn source_has_enabled_track(&self, audio_tracks: &[Track], video_tracks: &[Track]) -> bool {
        let enabled_audio_tracks = self.enabled_audio_tracks.borrow();
        for track in audio_tracks {
            if enabled_audio_tracks.contains(&(track.identifier() as u64)) {
                return true;
            }
        }
        for sink in self.video_sinks.borrow().values() {
            if video_tracks
                .iter()
                .any(|track| track.identifier() as u64 == sink.track_identifier)
            {
                return true;
            }
        }
        false
    }

    // The ranges are calculated here from the state of each source, so that enabling or disabling tracks and reaching
    // the end of a source buffer's stream are reflected at once.
    fn enabled_source_scan_states(&self) -> Vec<CombinedScanState> {
        let mut enabled_sources = Vec::new();
        for source in self.media_stream_sources.borrow().values() {
            if self.source_has_enabled_track(&source.audio_tracks, &source.video_tracks) {
                enabled_sources.push(self.scan_state_for_enabled_tracks(
                    &source.scan_state,
                    &source.audio_tracks,
                    &source.video_tracks,
                ));
            }
        }
        for source in self.source_buffers.borrow().values() {
            if self.source_has_enabled_track(&source.audio_tracks, &source.video_tracks) {
                let source_buffer = source.source_buffer.upgrade().unwrap();
                enabled_sources.push(self.scan_state_for_enabled_tracks(
                    &source_buffer.scan_state(),
                    &source.audio_tracks,
                    &source.video_tracks,
                ));
            }
        }
        enabled_sources
    }

    pub fn buffered_time_ranges(&self) -> BufferedRanges {
        buffered_time_ranges_of_sources(&self.enabled_source_scan_states(), &self.timeline.get())
    }

    // This is never more than one range, and that range may start and end at the same time.
    pub fn seekable_time_ranges(&self) -> Option<Range> {
        let buffered = DemuxerScanState::buffered_ranges_of_sources(&self.enabled_source_scan_states());
        seekable_time_range(&buffered.time_ranges, &self.timeline.get())
    }

    // The range a live stream's player says can be sought to, besides the buffered ranges.
    pub fn set_live_seekable_range(&self, range: Option<Range>) {
        self.timeline.set(MediaTimeline {
            live_seekable_range: range,
            ..self.timeline.get()
        });
        if self.can_send() {
            self.send(media_server::messages::SetLiveSeekableRange {
                session_id: self.session_id,
                range,
            });
        }
        self.dispatch_seekable_ranges_change();
    }

    fn scan_state_for_enabled_tracks(
        &self,
        state: &DemuxerScanState,
        audio_tracks: &[Track],
        video_tracks: &[Track],
    ) -> CombinedScanState {
        let enabled_audio_tracks = self.enabled_audio_tracks.borrow();
        let video_sinks = self.video_sinks.borrow();
        state.combined_scan_state(&|identifier| {
            for track in audio_tracks {
                if track.identifier() as u64 == identifier {
                    return enabled_audio_tracks.contains(&identifier);
                }
            }
            for track in video_tracks {
                if track.identifier() as u64 == identifier {
                    return video_sinks.values().any(|sink| sink.track_identifier == identifier);
                }
            }
            false
        })
    }

    // Source buffers count until dropped, as MediaServer counts them until they are destroyed.
    pub fn can_create_source_buffer(&self) -> bool {
        self.source_buffers.borrow().len() < MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION
    }

    pub(crate) fn register_source_buffer(&self, source_buffer: &Rc<RemoteSourceBuffer>) {
        self.source_buffers.borrow_mut().insert(
            source_buffer.id(),
            SourceBufferSource {
                source_buffer: Rc::downgrade(source_buffer),
                audio_tracks: Vec::new(),
                video_tracks: Vec::new(),
                is_removed: false,
            },
        );
    }

    pub(crate) fn unregister_source_buffer(&self, source_buffer_id: u64) {
        let removed_source = self.source_buffers.borrow_mut().remove(&source_buffer_id);
        drop(removed_source);
    }

    pub(crate) fn source_buffer_state_changed(&self) {
        self.dispatch_buffered_ranges_change();
    }

    fn find_source_buffer(&self, source_buffer_id: u64) -> Option<Rc<RemoteSourceBuffer>> {
        self.source_buffers
            .borrow()
            .get(&source_buffer_id)
            .and_then(|source| source.source_buffer.upgrade())
    }

    pub(crate) fn connection_lost(self: &Rc<Self>) {
        if self.continue_with_another_server() {
            return;
        }
        self.handle_connection_lost(media_server_gone_error());
    }

    pub(crate) fn session_refused(&self, error: DecoderError) {
        if let Some(client) = self.client() {
            client.unregister_playback_manager(self.session_id);
        }
        self.handle_connection_lost(error);
    }

    fn handle_connection_lost(&self, error: DecoderError) {
        if self.seek_is_beginning.get() {
            self.seek_decided(self.request_id_of_latest_seek.get(), SeekDecision::Skip);
        }
        let was_settled = self.playback_state_is_settled();
        let lost_client = self.client.borrow_mut().take();
        drop(lost_client);
        self.server_replacement.was_given_up();
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
        let source_buffers: Vec<Rc<RemoteSourceBuffer>> = self
            .source_buffers
            .borrow()
            .values()
            .filter_map(|source| source.source_buffer.upgrade())
            .collect();
        for source_buffer in source_buffers {
            source_buffer.connection_lost();
        }
        // The pending media sources can't be added anymore, and the sources already added can't play anymore.
        let live_sources: Vec<Rc<RemoteLiveSource>> = self
            .live_sources
            .borrow()
            .values()
            .map(|live_source| Rc::clone(&live_source.source))
            .collect();
        for live_source in live_sources {
            live_source.connection_lost();
        }
        let pending_media_stream_sources = std::mem::take(&mut *self.pending_media_stream_sources.borrow_mut());
        for promise in pending_media_stream_sources.values() {
            promise.reject(error.clone());
        }
        self.dispatch_error(error);
    }

    fn dispatch_error(&self, error: DecoderError) {
        if self.is_in_error_state.get() {
            return;
        }
        self.is_in_error_state.set(true);
        if let Some(on_error) = self.on_error.get() {
            on_error(error);
        }
    }

    pub(crate) fn clock_changed(&self, time_reader: MediaTimeReader) {
        let previous_time_reader = self.time_reader.borrow_mut().replace(time_reader);
        drop(previous_time_reader);
    }

    fn add_tracks_of_media_source(
        &self,
        audio_tracks: &[Track],
        video_tracks: &[Track],
        preferred_audio_track: Option<Track>,
        preferred_video_track: Option<Track>,
        start_time_realtime: Option<UnixDateTime>,
        earliest_possible_position: Duration,
    ) {
        self.audio_tracks.borrow_mut().extend_from_slice(audio_tracks);
        self.video_tracks.borrow_mut().extend_from_slice(video_tracks);
        // The server may name a preferred track that was removed here after it sent the tracks.
        if self.preferred_audio_track.borrow().is_none()
            && preferred_audio_track
                .as_ref()
                .is_some_and(|track| self.audio_tracks.borrow().contains(track))
        {
            *self.preferred_audio_track.borrow_mut() = preferred_audio_track;
        }
        if self.preferred_video_track.borrow().is_none()
            && preferred_video_track
                .as_ref()
                .is_some_and(|track| self.video_tracks.borrow().contains(track))
        {
            *self.preferred_video_track.borrow_mut() = preferred_video_track;
        }
        self.start_time_realtime.set(start_time_realtime);
        self.timeline.set(MediaTimeline {
            earliest_possible_position,
            ..self.timeline.get()
        });
    }

    pub(crate) fn media_source_added(
        self: &Rc<Self>,
        message: media_client::messages::PlaybackSessionMediaSourceAdded,
    ) {
        let media_client::messages::PlaybackSessionMediaSourceAdded {
            stream_id,
            audio_tracks,
            video_tracks,
            preferred_audio_track,
            preferred_video_track,
            start_time_realtime,
            earliest_possible_position,
            scan_state,
            ..
        } = message;
        if self.media_stream_sources.borrow().contains_key(&stream_id) {
            self.media_source_reopened(stream_id, &audio_tracks, &video_tracks, scan_state);
            return;
        }
        self.add_tracks_of_media_source(
            &audio_tracks,
            &video_tracks,
            preferred_audio_track,
            preferred_video_track,
            start_time_realtime,
            earliest_possible_position,
        );

        self.media_stream_sources.borrow_mut().insert(
            stream_id,
            MediaStreamSource {
                audio_tracks: audio_tracks.clone(),
                video_tracks: video_tracks.clone(),
                scan_state,
                is_open: true,
            },
        );
        let promise = self.pending_media_stream_sources.borrow_mut().remove(&stream_id);
        if let Some(promise) = promise {
            promise.resolve(AddedTracks {
                audio_tracks,
                video_tracks,
            });
        }
    }

    pub(crate) fn source_buffer_media_source_added(
        &self,
        message: media_client::messages::PlaybackSessionSourceBufferMediaSourceAdded,
    ) {
        let media_client::messages::PlaybackSessionSourceBufferMediaSourceAdded {
            source_buffer_id,
            audio_tracks,
            video_tracks,
            preferred_audio_track,
            preferred_video_track,
            start_time_realtime,
            earliest_possible_position,
            ..
        } = message;
        let is_present_and_not_removed = self
            .source_buffers
            .borrow()
            .get(&source_buffer_id)
            .is_some_and(|source| !source.is_removed);
        if !is_present_and_not_removed {
            return;
        }
        self.add_tracks_of_media_source(
            &audio_tracks,
            &video_tracks,
            preferred_audio_track,
            preferred_video_track,
            start_time_realtime,
            earliest_possible_position,
        );
        if let Some(source) = self.source_buffers.borrow_mut().get_mut(&source_buffer_id) {
            source.audio_tracks = audio_tracks;
            source.video_tracks = video_tracks;
        }
        self.dispatch_buffered_ranges_change();
    }

    fn remove_tracks_from_playback(&self, audio_tracks: &[Track], video_tracks: &[Track]) {
        let remove_track =
            |tracks: &RefCell<Vec<Track>>, preferred_track: &RefCell<Option<Track>>, removed_track: &Track| {
                let mut tracks = tracks.borrow_mut();
                if let Some(index) = tracks.iter().position(|track| track == removed_track) {
                    tracks.remove(index);
                }
                let mut preferred_track = preferred_track.borrow_mut();
                if preferred_track.as_ref() == Some(removed_track) {
                    *preferred_track = None;
                }
            };
        for track in audio_tracks {
            remove_track(&self.audio_tracks, &self.preferred_audio_track, track);
            self.enabled_audio_tracks
                .borrow_mut()
                .remove(&(track.identifier() as u64));
        }
        for track in video_tracks {
            remove_track(&self.video_tracks, &self.preferred_video_track, track);
            let removed_sinks: Vec<VideoSink> = {
                let mut video_sinks = self.video_sinks.borrow_mut();
                let handles: Vec<VideoSinkHandle> = video_sinks
                    .iter()
                    .filter(|(_, sink)| sink.track_identifier == track.identifier() as u64)
                    .map(|(handle, _)| *handle)
                    .collect();
                handles.iter().filter_map(|handle| video_sinks.remove(handle)).collect()
            };
            drop(removed_sinks);
        }
    }

    pub fn remove_source_buffer(&self, source_buffer: &RemoteSourceBuffer) {
        let tracks = {
            let mut source_buffers = self.source_buffers.borrow_mut();
            let Some(source) = source_buffers.get_mut(&source_buffer.id()) else {
                return;
            };
            if source.is_removed {
                return;
            }
            source.is_removed = true;
            (
                std::mem::take(&mut source.audio_tracks),
                std::mem::take(&mut source.video_tracks),
            )
        };

        self.remove_tracks_from_playback(&tracks.0, &tracks.1);

        self.advance_seek_request_id();
        if self.can_send() {
            self.send(media_server::messages::RemoveSourceBufferMediaSource {
                session_id: self.session_id,
                seek_request_id: self.latest_seek_request_id.get(),
                source_buffer_id: source_buffer.id(),
            });
        }
        self.dispatch_buffered_ranges_change();
    }

    pub(crate) fn media_stream_source_failed(&self, stream_id: u64, error: DecoderError) {
        if self.media_stream_sources.borrow().contains_key(&stream_id) {
            self.session_refused(error);
            return;
        }
        let promise = self.pending_media_stream_sources.borrow_mut().remove(&stream_id);
        if let Some(promise) = promise {
            promise.reject(error);
        }
    }

    pub(crate) fn duration_changed(&self, duration: Duration) {
        // A demuxed duration reported before the server saw the owner's must not replace it.
        if self.duration_is_set_by_owner.get() || self.duration_is_known_to_be_longer_than(duration) {
            return;
        }
        self.timeline.set(MediaTimeline {
            duration,
            ..self.timeline.get()
        });
        if let Some(on_duration_change) = self.on_duration_change.get() {
            on_duration_change(duration);
        }
        self.dispatch_seekable_ranges_change();
    }

    fn seek_decided(&self, seek_request_id: u64, decision: SeekDecision) {
        if seek_request_id != self.request_id_of_latest_seek.get() {
            return;
        }
        // The server never left the state it was in for a skipped seek.
        if decision == SeekDecision::Skip {
            self.seek_is_beginning.set(false);
        }
        if let Some(on_seek_decided) = self.on_seek_decided.get() {
            on_seek_decided(decision);
        }
    }

    pub(crate) fn state_changed(
        &self,
        applied_seek_request_id: u64,
        state: PlaybackState,
        is_playing: bool,
        available_data: AvailableData,
        server_playback_state_is_settled: bool,
        current_time: Duration,
    ) {
        if applied_seek_request_id != self.latest_seek_request_id.get() {
            if PLAYBACK_MANAGER_DEBUG {
                ak::dbgln!(
                    "RemotePlaybackManager({}): Dropping {} reported after seek {}, latest is {}",
                    self.session_id,
                    state,
                    applied_seek_request_id,
                    self.latest_seek_request_id.get()
                );
            }
            return;
        }
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "RemotePlaybackManager({}): Server reports {} playing={} available={} settled={} time={:?} (mirror was {})",
                self.session_id,
                state,
                is_playing,
                available_data as u8,
                server_playback_state_is_settled,
                current_time,
                self.state()
            );
        }
        let (state, is_playing, available_data) = if self.server_replacement.stays_ended_until_next_seek() {
            (PlaybackState::Ended, false, self.available_data.get())
        } else {
            (state, is_playing, available_data)
        };
        if state == PlaybackState::Seeking {
            self.seek_timestamp.set(current_time);
        }
        let was_settled = self.playback_state_is_settled();
        self.latest_reported_seek_request_id.set(applied_seek_request_id);
        self.server_playback_state_is_settled
            .set(server_playback_state_is_settled);
        self.is_playing.set(is_playing);
        self.available_data.set(available_data);
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
        let previous_state = self.state();
        self.seek_is_beginning.set(false);
        // An end reported before the server was asked to play no longer holds.
        if state != PlaybackState::Ended {
            self.live_playback_is_resuming.set(false);
        }
        self.state.set(state);
        if self.state() != previous_state {
            self.dispatch_state_change();
        }
    }

    pub(crate) fn media_stream_scan_state_changed(self: &Rc<Self>, stream_id: u64, scan_state: DemuxerScanState) {
        {
            let mut media_stream_sources = self.media_stream_sources.borrow_mut();
            let Some(source) = media_stream_sources.get_mut(&stream_id) else {
                return;
            };
            source.scan_state = scan_state;
        }
        self.media_were_scanned();
        self.dispatch_buffered_ranges_change();
    }

    pub(crate) fn error(&self, error: DecoderError) {
        self.dispatch_error(error);
    }

    pub(crate) fn video_resized(&self, handle: VideoSinkHandle, size: Size<u32>) {
        let on_resize = self
            .video_sinks
            .borrow()
            .get(&handle)
            .and_then(|sink| sink.on_resize.clone());
        if let Some(on_resize) = on_resize {
            on_resize(size);
        }
    }

    pub(crate) fn source_buffer_duration_received(&self, source_buffer_id: u64, duration: f64) {
        if let Some(source_buffer) = self.find_source_buffer(source_buffer_id) {
            source_buffer.duration_received(duration);
        }
    }

    pub(crate) fn source_buffer_first_initialization_segment_received(
        &self,
        source_buffer_id: u64,
        audio_tracks: &[Track],
        video_tracks: &[Track],
        text_tracks: &[Track],
    ) {
        if let Some(source_buffer) = self.find_source_buffer(source_buffer_id) {
            source_buffer.first_initialization_segment_received(
                audio_tracks.to_vec(),
                video_tracks.to_vec(),
                text_tracks.to_vec(),
            );
        }
    }

    pub(crate) fn source_buffer_coded_frames_processed(&self, source_buffer_id: u64, group_end_timestamp: Duration) {
        if let Some(source_buffer) = self.find_source_buffer(source_buffer_id) {
            source_buffer.coded_frames_processed(group_end_timestamp);
        }
    }
}

impl Drop for RemotePlaybackManager {
    fn drop(&mut self) {
        // A source may outlive its playback, and would otherwise keep the media server connection open.
        for live_source in self.live_sources.get_mut().values() {
            live_source.source.connection_lost();
        }
        let Some(client) = self.client.get_mut().take() else {
            return;
        };
        client.unregister_playback_manager(self.session_id);
        if client.is_open() {
            client.post(media_server::messages::DestroyPlaybackSession {
                session_id: self.session_id,
            });
        }
    }
}

#[cfg(test)]
mod tests;
