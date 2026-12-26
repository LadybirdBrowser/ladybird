/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::decoder_capabilities;
use crate::live_demuxer::LiveDemuxer;
use crate::live_playback_delay::LivePlaybackDelay;
use crate::playback_states::playback_state_handler::{PlaybackStateHandler, Transition};
use crate::playback_states::starting_state_handler::StartingStateHandler;
use crate::processors::audio_mixer::AudioMixer;
use crate::processors::audio_time_stretch_processor::AudioTimeStretchProcessor;
use crate::producers::decoded_audio_producer::{self, DecodedAudioProducer};
use crate::producers::decoded_video_producer::DecodedVideoProducer;
use crate::sinks::audio_output_factory::AudioOutputFactory;
use crate::sinks::audio_playback_sink::AudioPlaybackSink;
use crate::sinks::live_audio_sink::LiveAudioSink;
use crate::sinks::remote_video_sink::{Delegates, RemoteVideoSink};
use crate::video_presentation::video_presentation_server_connection::{PlaybackManagerVideoEdges, RemoteVideoEdge};
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, UnixDateTime};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer::Demuxer;
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::demuxer_scan_state::{CombinedScanState, DemuxerScanState};
use libmedia_rust::gfx::Size;
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_clock::MediaClock;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::media_time::MediaTimeReader;
use libmedia_rust::media_timeline::MediaTimeline;
use libmedia_rust::monotonic_media_clock::MonotonicMediaClock;
use libmedia_rust::pipeline_status::{
    PipelineCheckpoint, PipelineStateChangeHandler, PipelineStatus, select_combined_pipeline_status,
};
use libmedia_rust::playback_debug_info::{AudioOutputDebugInfo, DemuxerDebugInfo, PlaybackDebugInfo};
use libmedia_rust::playback_manager::{buffered_time_ranges_of_sources, seekable_time_range};
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::producers::audio_producer::AudioProducer;
use libmedia_rust::producers::video_producer::VideoProducer;
use libmedia_rust::same_object::same_object;
use libmedia_rust::seek_mode::{SeekDecision, SeekMode};
use libmedia_rust::sinks::audio_output_sink::AudioOutputSink;
use libmedia_rust::sinks::audio_sink::AudioSink;
use libmedia_rust::sinks::video_sink::VideoSink;
use libmedia_rust::sinks::video_sink_ticking::VideoSinkTicking;
use libmedia_rust::time_ranges::{BufferedRanges, Range, TimeRanges};
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_sink_handle::{VideoSinkHandle, allocate_video_sink_handle};
use std::cell::{RefCell, RefMut};
use std::cmp::{max, min};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const PLAYBACK_MANAGER_DEBUG: bool = false;

thread_local! {
    static VIDEO_SINK_REGISTRATIONS: RefCell<HashMap<VideoSinkHandle, WeakPlaybackManager>> = RefCell::new(HashMap::new());
}

fn registered_video_sink_manager(handle: VideoSinkHandle) -> Option<Rc<RefCell<PlaybackManagerInner>>> {
    let manager = VIDEO_SINK_REGISTRATIONS.with_borrow(|registrations| registrations.get(&handle).cloned())?;
    manager.upgrade()
}

fn register_video_sink_handle(handle: VideoSinkHandle, manager: WeakPlaybackManager) {
    VIDEO_SINK_REGISTRATIONS.with_borrow_mut(|registrations| registrations.insert(handle, manager));
}

fn unregister_video_sink_handle(handle: VideoSinkHandle) {
    let registration = VIDEO_SINK_REGISTRATIONS.with_borrow_mut(|registrations| registrations.remove(&handle));
    drop(registration);
}

// Playback that ended because nothing was enabled may resume only while the owner has not observed the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeEndedPlayback {
    No,
    Yes,
}

pub struct AddedTracks {
    pub demuxer: Arc<dyn Demuxer>,
    pub audio_tracks: Vec<Track>,
    pub video_tracks: Vec<Track>,
}

// Settles on the thread that added the source, once its metadata is parsed and its tracks are added.
pub type AddMediaSourcePromise = Box<dyn FnOnce(DecoderErrorOr<AddedTracks>)>;

// While a reporter is set, the playback is described to it at an interval, for people diagnosing it. Its tracks
// only do the work of describing themselves while one is set.
pub type DebugInfoReporter = Box<dyn FnMut(PlaybackDebugInfo)>;

// What a host reads of the playback when it hears of a change, as the playback was when the change was dispatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackStateSnapshot {
    pub state: PlaybackState,
    pub is_playing: bool,
    pub available_data: AvailableData,
    pub playback_state_is_settled: bool,
    pub current_time: Duration,
}

pub type PlaybackStateChangeHandler = Box<dyn FnMut(PlaybackStateSnapshot)>;
pub type VideoResizeHandler = Box<dyn FnMut(Size<u32>)>;

// For a process hosting playback on behalf of an owner in another process; not owner API.
pub type ClockChangedHandler = Box<dyn FnMut(&MediaTimeReader)>;

#[derive(Default)]
pub struct HostHooks {
    pub on_clock_changed: Option<ClockChangedHandler>,
}

pub(crate) type ReadCurrentTimeFromStateHandler<'a> = &'a dyn Fn(&PlaybackManagerCore) -> Duration;

fn current_time_of_handler(handler: &dyn PlaybackStateHandler) -> impl Fn(&PlaybackManagerCore) -> Duration + '_ {
    move |manager| manager.current_time(handler.current_time(manager))
}

pub(crate) struct VideoTrackData {
    pub(crate) track: Track,
    pub(crate) demuxer: Arc<dyn Demuxer>,
    pub(crate) producer: Arc<DecodedVideoProducer>,
    pub(crate) handle: Option<VideoSinkHandle>,
    pub(crate) video_sink: Option<Arc<dyn VideoSink>>,
    pub(crate) sink_status: PipelineStatus,
    sink_checkpoint: PipelineCheckpoint,
    // While ticking, or until the owner decides, the sink's dispatched status is live and remains the sole ending
    // authority; while unticked, it is stale and the track ends at its verified end time.
    pub(crate) ticking: VideoSinkTicking,
    on_resize: Option<VideoResizeHandler>,
}

impl VideoTrackData {
    fn new(track: Track, demuxer: Arc<dyn Demuxer>, producer: Arc<DecodedVideoProducer>) -> Self {
        Self {
            track,
            demuxer,
            producer,
            handle: None,
            video_sink: None,
            sink_status: PipelineStatus::Pending,
            sink_checkpoint: 0,
            ticking: VideoSinkTicking::Undecided,
            on_resize: None,
        }
    }
}

pub(crate) struct AudioTrackData {
    pub(crate) track: Track,
    pub(crate) demuxer: Arc<dyn Demuxer>,
    producer: Arc<DecodedAudioProducer>,
    pub(crate) enabled: bool,
}

impl AudioTrackData {
    fn new(track: Track, demuxer: Arc<dyn Demuxer>, producer: Arc<DecodedAudioProducer>) -> Self {
        Self {
            track,
            demuxer,
            producer,
            enabled: false,
        }
    }
}

struct MediaSourceBeingAdded {
    promise_id: u64,
    promise: AddMediaSourcePromise,
    demuxer: Option<Arc<dyn Demuxer>>,
}

struct SeekTarget {
    timestamp: Duration,
    mode: SeekMode,
}

#[derive(Default)]
struct AudioOutputErrorDuringStart {
    audio_sink_is_starting: bool,
    error: Option<Error>,
}

fn is_same_demuxer(a: &dyn Demuxer, b: &dyn Demuxer) -> bool {
    std::ptr::addr_eq(std::ptr::from_ref(a), std::ptr::from_ref(b))
}

pub(crate) type WeakPlaybackManager = LoopBoundWeak<RefCell<PlaybackManagerInner>>;

pub struct PlaybackManager {
    inner: Rc<RefCell<PlaybackManagerInner>>,
}

pub(crate) struct PlaybackManagerInner {
    pub(crate) core: PlaybackManagerCore,
    pub(crate) handler: Box<dyn PlaybackStateHandler>,
}

pub(crate) struct PlaybackManagerCore {
    weak_link: WeakPlaybackManager,
    pub(crate) event_loop: EventLoopHandle,

    audio_output_factory: Arc<AudioOutputFactory>,
    // Why audio is not played, once its output failed to open.
    audio_disabled_reason: Option<String>,
    debug_info_reporter: Option<DebugInfoReporter>,
    debug_info_timer: Option<Timer>,
    clock: Arc<dyn MediaClock>,
    pub(crate) time_reader: MediaTimeReader,
    live_playback_delay: Arc<LivePlaybackDelay>,
    host_hooks: HostHooks,
    pub(crate) playback_rate: f32,
    volume: f64,

    pub(crate) mode: PlaybackMode,
    started: bool,

    demuxers: Vec<Arc<dyn Demuxer>>,

    media_sources_being_added: Vec<MediaSourceBeingAdded>,
    next_media_source_promise_id: u64,

    video_tracks: Vec<Track>,
    pub(crate) video_track_datas: Vec<VideoTrackData>,

    audio_mixer: Option<Arc<AudioMixer>>,
    audio_time_stretch_processor: Option<Arc<AudioTimeStretchProcessor>>,
    audio_sink: Option<Arc<dyn AudioOutputSink>>,
    audio_tracks: Vec<Track>,
    pub(crate) audio_track_datas: Vec<AudioTrackData>,

    preferred_video_track: Option<Track>,
    preferred_audio_track: Option<Track>,

    timeline: MediaTimeline,
    duration_is_set_by_owner: bool,
    start_time_realtime: Option<UnixDateTime>,

    audio_sink_status: PipelineStatus,
    audio_sink_checkpoint: PipelineCheckpoint,
    latest_checkpoint: Arc<AtomicU64>,
    last_traced_combined_status: PipelineStatus,
    playback_state_is_settled: bool,

    is_in_error_state: bool,

    audio_output_error_during_start: Arc<Mutex<AudioOutputErrorDuringStart>>,

    on_playback_state_change: Option<PlaybackStateChangeHandler>,
    on_playback_state_settled_change: Option<PlaybackStateChangeHandler>,
    on_duration_change: Option<Box<dyn FnMut(Duration)>>,
    on_buffered_ranges_change: Option<Box<dyn FnMut()>>,
    on_error: Option<Box<dyn FnMut(DecoderError)>>,
}

impl PlaybackManager {
    pub const EXPECTED_VIDEO_TRACK_COUNT: usize = 1;
    pub const EXPECTED_AUDIO_TRACK_COUNT: usize = 1;

    pub fn create(
        event_loop: EventLoopHandle,
        audio_output_factory: Arc<AudioOutputFactory>,
        mode: PlaybackMode,
    ) -> PlaybackManager {
        let clock: Arc<dyn MediaClock> = MonotonicMediaClock::try_create().unwrap();
        let time_reader = clock.time_reader();
        let inner = Rc::new_cyclic(|weak_inner| {
            RefCell::new(PlaybackManagerInner {
                core: PlaybackManagerCore {
                    weak_link: WeakPlaybackManager::new(event_loop.clone(), weak_inner.clone()),
                    event_loop,
                    audio_output_factory,
                    audio_disabled_reason: None,
                    debug_info_reporter: None,
                    debug_info_timer: None,
                    clock,
                    time_reader,
                    live_playback_delay: Arc::default(),
                    host_hooks: HostHooks::default(),
                    playback_rate: 1.0,
                    volume: 1.0,
                    mode,
                    started: false,
                    demuxers: Vec::new(),
                    media_sources_being_added: Vec::new(),
                    next_media_source_promise_id: 0,
                    video_tracks: Vec::new(),
                    video_track_datas: Vec::new(),
                    audio_mixer: None,
                    audio_time_stretch_processor: None,
                    audio_sink: None,
                    audio_tracks: Vec::new(),
                    audio_track_datas: Vec::new(),
                    preferred_video_track: None,
                    preferred_audio_track: None,
                    timeline: MediaTimeline::default(),
                    duration_is_set_by_owner: false,
                    start_time_realtime: None,
                    audio_sink_status: PipelineStatus::HaveData,
                    audio_sink_checkpoint: 0,
                    latest_checkpoint: Arc::new(AtomicU64::new(0)),
                    last_traced_combined_status: PipelineStatus::Pending,
                    playback_state_is_settled: true,
                    is_in_error_state: false,
                    audio_output_error_during_start: Arc::default(),
                    on_playback_state_change: None,
                    on_playback_state_settled_change: None,
                    on_duration_change: None,
                    on_buffered_ranges_change: None,
                    on_error: None,
                },
                handler: Box::new(StartingStateHandler::new()),
            })
        });
        {
            let mut inner = inner.borrow_mut();
            let PlaybackManagerInner { core, handler } = &mut *inner;
            handler.on_enter(core);
        }
        PlaybackManager { inner }
    }

    fn inner(&self) -> RefMut<'_, PlaybackManagerInner> {
        self.inner.borrow_mut()
    }

    pub fn duration(&self) -> Duration {
        self.inner.borrow().core.duration()
    }

    pub fn set_duration(&self, duration: Duration) {
        self.inner().core.set_duration(duration);
    }

    pub fn current_time(&self) -> Duration {
        self.inner.borrow().current_time()
    }

    pub fn start_time_realtime(&self) -> Option<UnixDateTime> {
        self.inner.borrow().core.start_time_realtime
    }

    pub fn earliest_possible_position(&self) -> Duration {
        self.inner.borrow().core.earliest_possible_position()
    }

    pub fn video_tracks(&self) -> Vec<Track> {
        self.inner.borrow().core.video_tracks.clone()
    }

    pub fn audio_tracks(&self) -> Vec<Track> {
        self.inner.borrow().core.audio_tracks.clone()
    }

    pub fn preferred_video_track(&self) -> Option<Track> {
        self.inner.borrow().core.preferred_video_track.clone()
    }

    pub fn preferred_audio_track(&self) -> Option<Track> {
        self.inner.borrow().core.preferred_audio_track.clone()
    }

    pub fn reserve_video_sink_handle(&self, track: &Track) -> VideoSinkHandle {
        self.inner().reserve_video_sink_handle(track)
    }

    pub fn disable_video_sink_by_handle(&self, handle: VideoSinkHandle) {
        self.inner().disable_video_sink_by_handle(handle);
    }

    pub fn video_sink_handle_is_registered(handle: VideoSinkHandle) -> bool {
        VIDEO_SINK_REGISTRATIONS.with_borrow(|registrations| registrations.contains_key(&handle))
    }

    pub fn set_video_sink_ticking(handle: VideoSinkHandle, ticking: bool) {
        let Some(manager) = registered_video_sink_manager(handle) else {
            return;
        };
        manager.borrow_mut().set_video_sink_ticking(handle, ticking);
    }

    pub fn set_video_resize_handler(&self, handle: VideoSinkHandle, handler: Option<VideoResizeHandler>) {
        self.inner().core.set_video_resize_handler(handle, handler);
    }

    pub fn enable_an_audio_track(&self, track: &Track, resume_ended_playback: ResumeEndedPlayback) {
        self.inner().enable_an_audio_track(track, resume_ended_playback);
    }

    pub fn disable_an_audio_track(&self, track: &Track) {
        self.inner().disable_an_audio_track(track);
    }

    pub fn track_is_enabled(&self, track: &Track) -> bool {
        self.inner.borrow().core.track_is_enabled(track)
    }

    pub fn start(&self) {
        self.inner().start();
    }

    pub fn play(&self) {
        self.inner().play();
    }

    pub fn pause(&self) {
        self.inner().pause();
    }

    // Give the decision before any state change the seek causes.
    pub fn seek(&self, timestamp: Duration, mode: SeekMode, on_decision: impl FnOnce(SeekDecision)) {
        self.inner().seek(timestamp, mode, on_decision);
    }

    pub fn is_playing(&self) -> bool {
        self.inner.borrow().handler.is_playing()
    }

    pub fn state(&self) -> PlaybackState {
        self.inner.borrow().handler.state()
    }

    pub fn available_data(&self) -> AvailableData {
        self.inner.borrow().handler.available_data()
    }

    pub fn buffered_time_ranges(&self) -> BufferedRanges {
        self.inner.borrow().core.buffered_time_ranges()
    }

    // This is never more than one range, and that range may start and end at the same time.
    pub fn seekable_time_ranges(&self) -> Option<Range> {
        self.inner.borrow().core.seekable_time_ranges()
    }

    // The range a live stream's player says can be sought to, besides the buffered ranges.
    pub fn set_live_seekable_range(&self, range: Option<Range>) {
        self.inner().core.set_live_seekable_range(range);
    }

    // Whether the playback state can only change through further input, such as more data or a seek.
    pub fn playback_state_is_settled(&self) -> bool {
        self.inner.borrow().core.playback_state_is_settled
    }

    // Called after data is added, so that the playback state is known to be unsettled before the addition is reported
    // as done.
    pub fn update_whether_playback_state_is_settled(&self) {
        self.inner().update_whether_playback_state_is_settled();
    }

    pub fn set_volume(&self, volume: f64) {
        self.inner().core.set_volume(volume);
    }

    pub fn set_playback_rate(&self, rate: f32) {
        self.inner().set_playback_rate(rate);
    }

    pub fn set_debug_info_reporter(&self, reporter: Option<DebugInfoReporter>) {
        self.inner().core.set_debug_info_reporter(reporter);
    }

    pub fn set_on_playback_state_change(&self, handler: Option<PlaybackStateChangeHandler>) {
        self.inner().core.on_playback_state_change = handler;
    }

    pub fn set_on_playback_state_settled_change(&self, handler: Option<PlaybackStateChangeHandler>) {
        self.inner().core.on_playback_state_settled_change = handler;
    }

    pub fn set_on_duration_change(&self, handler: Option<Box<dyn FnMut(Duration)>>) {
        self.inner().core.on_duration_change = handler;
    }

    pub fn set_on_buffered_ranges_change(&self, handler: Option<Box<dyn FnMut()>>) {
        self.inner().core.on_buffered_ranges_change = handler;
    }

    pub fn set_on_error(&self, handler: Option<Box<dyn FnMut(DecoderError)>>) {
        self.inner().core.on_error = handler;
    }

    pub fn add_media_source_from_stream(&self, stream: &Arc<dyn MediaStream>, promise: AddMediaSourcePromise) {
        self.inner().core.add_media_source_from_stream(stream, promise);
    }

    pub fn add_media_source_from_demuxer(&self, demuxer: &Arc<dyn Demuxer>, promise: AddMediaSourcePromise) {
        self.inner()
            .core
            .add_media_source_from_demuxer(demuxer, promise, CodecSupportCheck::Checked);
    }

    // A source removed while it is still being added is abandoned, and its promise never settles.
    pub fn remove_media_source(&self, demuxer: &dyn Demuxer) {
        self.inner().remove_media_source(demuxer);
    }

    // A live source supplies one track, which plays on this playback's clock.
    // Only for a playback in the live mode.
    pub fn add_live_source(&self, live_source: &Arc<LiveDemuxer>, promise: AddMediaSourcePromise) {
        self.inner().core.add_live_source(live_source, promise);
    }

    pub fn mode(&self) -> PlaybackMode {
        self.inner.borrow().core.mode
    }

    pub fn set_host_hooks(&self, hooks: HostHooks) {
        self.inner().core.host_hooks = hooks;
    }

    pub fn time_reader(&self) -> MediaTimeReader {
        self.inner.borrow().core.time_reader.clone()
    }

    // Registers a handle allocated by the owner's process for the track's producer.
    pub fn reserve_owner_video_sink_handle(
        &self,
        track: &Track,
        handle: VideoSinkHandle,
        resume_ended_playback: ResumeEndedPlayback,
    ) {
        self.inner()
            .reserve_owner_video_sink_handle(track, handle, resume_ended_playback);
    }
}

// The registry of video sink handles of the playbacks on this thread. The VideoPresentationServerConnection that hosts
// their edges calls it.
pub struct PlaybackManagerVideoEdgeRegistry;

impl PlaybackManagerVideoEdges for PlaybackManagerVideoEdgeRegistry {
    fn has_video_sink_handle(&self, handle: VideoSinkHandle) -> bool {
        PlaybackManager::video_sink_handle_is_registered(handle)
    }

    fn create_video_edge(&self, handle: VideoSinkHandle, delegates: Delegates) -> ErrorOr<RemoteVideoEdge> {
        let Some(manager) = registered_video_sink_manager(handle) else {
            return Err(Error::from_string_literal(
                "No playback manager registered for video sink handle",
            ));
        };

        let pump = RemoteVideoSink::create(delegates)?;
        let time_reader = manager.borrow().core.time_reader.clone();
        Ok(RemoteVideoEdge {
            sink: pump,
            time_reader,
        })
    }

    fn attach_video_edge(&self, handle: VideoSinkHandle, pump: &Arc<RemoteVideoSink>) {
        let Some(manager) = registered_video_sink_manager(handle) else {
            return;
        };
        manager.borrow_mut().attach_video_edge(handle, pump);
    }

    fn release_video_edge(&self, handle: VideoSinkHandle, released_sink: &Arc<RemoteVideoSink>) {
        let Some(manager) = registered_video_sink_manager(handle) else {
            return;
        };
        manager.borrow_mut().release_video_edge(handle, released_sink);
    }
}

impl PlaybackManagerInner {
    fn current_time(&self) -> Duration {
        let time = self.handler.current_time(&self.core);
        min(time, self.core.duration())
    }

    fn snapshot(&self) -> PlaybackStateSnapshot {
        PlaybackStateSnapshot {
            state: self.handler.state(),
            is_playing: self.handler.is_playing(),
            available_data: self.handler.available_data(),
            playback_state_is_settled: self.core.playback_state_is_settled,
            current_time: self.current_time(),
        }
    }

    fn apply_transition(&mut self, transition: Option<Transition>) {
        let Some(transition) = transition else {
            return;
        };
        self.replace_state_handler(transition.next);
        if transition.updates_pipeline_state {
            self.update_pipeline_state();
        }
    }

    fn replace_state_handler(&mut self, new_handler: Box<dyn PlaybackStateHandler>) {
        let previous_state = self.handler.state();
        self.handler.on_exit(&mut self.core);

        let mut new_handler = new_handler;
        std::mem::swap(&mut self.handler, &mut new_handler);

        self.handler.on_enter(&mut self.core);
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackManager({:p}): {} -> {}",
                std::ptr::from_ref(self),
                previous_state,
                self.handler.state()
            );
        }
        self.dispatch_state_change();
        drop(new_handler);
    }

    fn dispatch_state_change(&mut self) {
        if self.core.on_playback_state_change.is_none() {
            return;
        }
        let snapshot = self.snapshot();
        if let Some(on_playback_state_change) = &mut self.core.on_playback_state_change {
            on_playback_state_change(snapshot);
        }
    }

    fn reserve_video_sink_handle(&mut self, track: &Track) -> VideoSinkHandle {
        let handle = allocate_video_sink_handle();
        self.reserve_owner_video_sink_handle(track, handle, ResumeEndedPlayback::No);
        handle
    }

    fn reserve_owner_video_sink_handle(
        &mut self,
        track: &Track,
        handle: VideoSinkHandle,
        resume_ended_playback: ResumeEndedPlayback,
    ) {
        let index = self.core.get_video_data_for_track(track);
        if let Some(existing_handle) = self.core.video_track_datas[index].handle {
            self.disable_video_sink_by_handle(existing_handle);
        }
        let track_data = &mut self.core.video_track_datas[index];
        track_data.handle = Some(handle);
        track_data.sink_status = PipelineStatus::Pending;
        track_data.ticking = VideoSinkTicking::Undecided;
        register_video_sink_handle(handle, self.core.weak());
        self.apply_track_change_to_ended_state(resume_ended_playback);
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn recover_live_track_from_error(&self, track: &Track, error: &DecoderError) {
        self.core
            .recover_live_track_from_error(track, error, &current_time_of_handler(&*self.handler));
    }

    fn on_audio_sink_state_changed(&mut self, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackManager({:p}): Audio sink reports {} at checkpoint {}",
                std::ptr::from_ref(self),
                status,
                checkpoint
            );
        }
        self.core.audio_sink_status = status;
        self.core.audio_sink_checkpoint = checkpoint;
        self.update_pipeline_state();
    }

    fn on_video_sink_state_changed(&mut self, track: &Track, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        let index = self.core.get_video_data_for_track(track);
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackManager({:p}): Video sink for track {} reports {} at checkpoint {}",
                std::ptr::from_ref(self),
                track.identifier(),
                status,
                checkpoint
            );
        }
        let track_data = &mut self.core.video_track_datas[index];
        track_data.sink_status = status;
        track_data.sink_checkpoint = checkpoint;
        self.update_pipeline_state();
    }

    pub(crate) fn update_pipeline_state(&mut self) {
        let status = self
            .core
            .combined_pipeline_status(&current_time_of_handler(&*self.handler));
        if PLAYBACK_MANAGER_DEBUG && status != self.core.last_traced_combined_status {
            self.core.last_traced_combined_status = status;
            let mut breakdown = format!(
                "audio sink {}{}",
                self.core.audio_sink_status,
                if self.core.has_audio_sink() { "" } else { " (none)" }
            );
            for track_data in &self.core.audio_track_datas {
                breakdown.push_str(&format!(
                    ", audio track {} {}",
                    track_data.track.identifier(),
                    if track_data.enabled { "enabled" } else { "disabled" }
                ));
            }
            for track_data in &self.core.video_track_datas {
                breakdown.push_str(&format!(
                    ", video track {} sink {}{}",
                    track_data.track.identifier(),
                    track_data.sink_status,
                    if track_data.ticking == VideoSinkTicking::No {
                        " unticked"
                    } else {
                        ""
                    }
                ));
            }
            ak::dbgln!(
                "PlaybackManager({:p}): Combined status {} in {} ({})",
                std::ptr::from_ref(self),
                status,
                self.handler.state(),
                breakdown
            );
        }
        // The state changes that the handler reports must carry whether the new state is settled.
        let was_settled = self.core.playback_state_is_settled;
        self.core.set_whether_playback_state_is_settled(status);
        let transition = self.handler.on_pipeline_status_changed(&mut self.core, status);
        self.apply_transition(transition);
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
    }

    fn dispatch_playback_state_settled_change_if_changed(&mut self, was_settled: bool) {
        if self.core.playback_state_is_settled != was_settled && self.core.on_playback_state_settled_change.is_some() {
            let snapshot = self.snapshot();
            if let Some(on_playback_state_settled_change) = &mut self.core.on_playback_state_settled_change {
                on_playback_state_settled_change(snapshot);
            }
        }
    }

    fn update_whether_playback_state_is_settled(&mut self) {
        let was_settled = self.core.playback_state_is_settled;
        let status = self
            .core
            .combined_pipeline_status(&current_time_of_handler(&*self.handler));
        self.core.set_whether_playback_state_is_settled(status);
        self.dispatch_playback_state_settled_change_if_changed(was_settled);
    }

    fn set_clock(&mut self, clock: &Arc<dyn MediaClock>) {
        let clock_is_running = self.handler.state() == PlaybackState::Playing;
        self.core
            .set_clock(clock, &current_time_of_handler(&*self.handler), clock_is_running);
    }

    fn handle_audio_output_error(&mut self, error: Error) {
        ak::dbgln!("Audio output initialization failed with error: {}", error);
        self.core.audio_disabled_reason = Some(format!("{error}"));
        self.disable_audio();
    }

    fn disable_audio(&mut self) {
        self.core.audio_mixer = None;
        self.core.audio_time_stretch_processor = None;
        self.core.audio_sink = None;
        if self.core.mode == PlaybackMode::Default {
            let clock: Arc<dyn MediaClock> = MonotonicMediaClock::try_create().unwrap();
            self.set_clock(&clock);
        }
        self.on_audio_sink_state_changed(PipelineStatus::EndOfStream, 0);
    }

    fn attach_video_sink(&mut self, index: usize, video_sink: Arc<dyn VideoSink>) {
        let track_data = &self.core.video_track_datas[index];
        assert!(track_data.video_sink.is_none());
        let track = track_data.track.clone();
        {
            let manager = self.core.weak();
            let track = track.clone();
            video_sink.set_state_change_handler(Some(Box::new(move |status, checkpoint| {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                manager
                    .borrow_mut()
                    .on_video_sink_state_changed(&track, status, checkpoint);
            })));
        }
        {
            let manager = self.core.weak();
            video_sink.set_resize_handler(Some(Box::new(move |size| {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let mut manager = manager.borrow_mut();
                let index = manager.core.get_video_data_for_track(&track);
                if let Some(on_resize) = &mut manager.core.video_track_datas[index].on_resize {
                    on_resize(size);
                }
            })));
        }
        track_data
            .producer
            .set_checkpoint(self.core.latest_checkpoint.load(Ordering::Relaxed));
        let input: Arc<dyn VideoProducer> = track_data.producer.clone();
        video_sink.connect_input(&input).unwrap();
        if track_data.ticking != VideoSinkTicking::Undecided {
            video_sink.set_ticking(track_data.ticking == VideoSinkTicking::Yes);
        }
        self.core.video_track_datas[index].video_sink = Some(video_sink);
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn disable_video_sink_by_handle(&mut self, handle: VideoSinkHandle) {
        let Some(index) = self.core.find_video_data_for_handle(handle) else {
            return;
        };
        unregister_video_sink_handle(handle);
        let track_data = &mut self.core.video_track_datas[index];
        if track_data.video_sink.is_some() {
            PlaybackManagerCore::disconnect_video_sink(track_data);
            track_data.sink_status = PipelineStatus::HaveData;
        }
        track_data.handle = None;
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn set_video_sink_ticking(&mut self, handle: VideoSinkHandle, ticking: bool) {
        let index = self.core.get_video_data_for_handle(handle);
        let track_data = &mut self.core.video_track_datas[index];
        let new_ticking = if ticking {
            VideoSinkTicking::Yes
        } else {
            VideoSinkTicking::No
        };
        if track_data.ticking == new_ticking {
            return;
        }
        track_data.ticking = new_ticking;
        if let Some(video_sink) = &track_data.video_sink {
            video_sink.set_ticking(ticking);
        }
        self.update_pipeline_state();
    }

    fn detach_video_sink(&mut self, handle: VideoSinkHandle) {
        let Some(index) = self.core.find_video_data_for_handle(handle) else {
            return;
        };
        let track_data = &mut self.core.video_track_datas[index];
        if track_data.video_sink.is_some() {
            PlaybackManagerCore::disconnect_video_sink(track_data);
        }
        track_data.sink_status = PipelineStatus::Pending;
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn attach_video_edge(&mut self, handle: VideoSinkHandle, pump: &Arc<RemoteVideoSink>) {
        let index = self.core.get_video_data_for_handle(handle);
        // The replaced sink's last status stands until the new one reports, so replacing does not interrupt buffering.
        if self.core.video_track_datas[index].video_sink.is_some() {
            PlaybackManagerCore::disconnect_video_sink(&mut self.core.video_track_datas[index]);
        }
        self.attach_video_sink(index, pump.clone());
    }

    fn release_video_edge(&mut self, handle: VideoSinkHandle, released_sink: &Arc<RemoteVideoSink>) {
        let Some(index) = self.core.find_video_data_for_handle(handle) else {
            return;
        };
        let is_released_sink = self.core.video_track_datas[index]
            .video_sink
            .as_ref()
            .is_some_and(|video_sink| same_object(video_sink, released_sink));
        if !is_released_sink {
            return;
        }
        self.detach_video_sink(handle);
    }

    fn enable_an_audio_track(&mut self, track: &Track, resume_ended_playback: ResumeEndedPlayback) {
        let index = self.core.get_audio_data_for_track(track);
        assert!(!self.core.audio_track_datas[index].enabled);
        self.core.audio_sink_status = if self.core.has_audio_sink() {
            PipelineStatus::Pending
        } else {
            PipelineStatus::HaveData
        };
        let producer = self.core.audio_track_datas[index].producer.clone();
        producer.set_checkpoint(self.core.latest_checkpoint.load(Ordering::Relaxed));
        if let Some(audio_mixer) = self.core.audio_mixer.clone() {
            let input: Arc<dyn AudioProducer> = producer;
            if let Err(error) = audio_mixer.connect_input(&input) {
                self.core.dispatch_error(DecoderError::format(
                    DecoderErrorCategory::NotImplemented,
                    format_args!("Sample specification conversion failed: {}", error.string_literal()),
                ));
            }
            self.core.reseek_audio_sink_input();
        }
        self.core.audio_track_datas[index].enabled = true;
        self.apply_track_change_to_ended_state(resume_ended_playback);
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn disable_an_audio_track(&mut self, track: &Track) {
        let index = self.core.get_audio_data_for_track(track);
        assert!(self.core.audio_track_datas[index].enabled);
        self.core.audio_sink_status = if self.core.has_audio_sink() {
            PipelineStatus::Pending
        } else {
            PipelineStatus::HaveData
        };
        if let Some(audio_mixer) = &self.core.audio_mixer {
            let input: Arc<dyn AudioProducer> = self.core.audio_track_datas[index].producer.clone();
            if audio_mixer.has_input(&input) {
                audio_mixer.disconnect_input(&input);
            }
            self.core.reseek_audio_sink_input();
        }
        self.core.audio_track_datas[index].enabled = false;
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn apply_track_change_to_ended_state(&mut self, resume_ended_playback: ResumeEndedPlayback) {
        let Some(ended_state_handler) = self.handler.as_ended_state_handler() else {
            return;
        };
        if resume_ended_playback == ResumeEndedPlayback::Yes {
            let transition = ended_state_handler.resume_from_position_before_end(&mut self.core);
            self.apply_transition(Some(transition));
        } else {
            ended_state_handler.move_pipeline_to_end(&mut self.core);
        }
    }

    fn create_audio_sink(&mut self) {
        assert!(self.core.audio_sink.is_none());
        let audio_mixer = AudioMixer::create(self.core.event_loop.clone());
        self.core.audio_mixer = Some(audio_mixer.clone());
        let on_state_changed: PipelineStateChangeHandler = {
            let manager = self.core.weak();
            Box::new(move |status, checkpoint| {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                manager.borrow_mut().on_audio_sink_state_changed(status, checkpoint);
            })
        };
        let audio_mixer: Arc<dyn AudioProducer> = audio_mixer;
        if self.core.mode == PlaybackMode::Live {
            // Live audio plays on the playback's clock instead of driving it, and always at the rate it was captured.
            let sink = LiveAudioSink::try_create(
                self.core.event_loop.clone(),
                self.core.time_reader.clone(),
                Some(on_state_changed),
                self.core.audio_output_factory.clone(),
            )
            .unwrap();
            sink.connect_input(&audio_mixer).unwrap();
            self.core.audio_sink = Some(sink);
        } else {
            let audio_time_stretch_processor = AudioTimeStretchProcessor::create();
            self.core.audio_time_stretch_processor = Some(audio_time_stretch_processor.clone());
            let sink = AudioPlaybackSink::try_create(
                self.core.event_loop.clone(),
                Some(on_state_changed),
                self.core.audio_output_factory.clone(),
            )
            .unwrap();
            audio_time_stretch_processor.connect_input(&audio_mixer).unwrap();
            let audio_time_stretch_processor: Arc<dyn AudioProducer> = audio_time_stretch_processor;
            sink.connect_input(&audio_time_stretch_processor).unwrap();
            let clock: Arc<dyn MediaClock> = sink.clone();
            self.set_clock(&clock);
            self.core.audio_sink = Some(sink);
        }
        let audio_sink = self.core.audio_sink.clone().unwrap();
        audio_sink.set_volume(self.core.volume);
        {
            let manager = self.core.weak();
            let audio_output_error_during_start = self.core.audio_output_error_during_start.clone();
            audio_sink.set_on_audio_output_error(Some(Box::new(move |error| {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                // An output that fails to open as the sink starts reports it from within start(), which the manager
                // handles once start() returns.
                let Ok(mut manager) = manager.try_borrow_mut() else {
                    let mut audio_output_error_during_start = audio_output_error_during_start.lock().unwrap();
                    assert!(audio_output_error_during_start.audio_sink_is_starting);
                    audio_output_error_during_start.error = Some(error);
                    return;
                };
                manager.handle_audio_output_error(error);
            })));
        }
        if self.core.started {
            self.start_audio_sink();
        }
        if self.handler.state() == PlaybackState::Playing
            && let Some(audio_sink) = &self.core.audio_sink
        {
            audio_sink.clock_resumed();
        }
    }

    fn start_audio_sink(&mut self) {
        let audio_sink = self.core.audio_sink.clone().unwrap();
        self.core
            .audio_output_error_during_start
            .lock()
            .unwrap()
            .audio_sink_is_starting = true;
        audio_sink.start();
        let error = {
            let mut audio_output_error_during_start = self.core.audio_output_error_during_start.lock().unwrap();
            audio_output_error_during_start.audio_sink_is_starting = false;
            audio_output_error_during_start.error.take()
        };
        if let Some(error) = error {
            self.handle_audio_output_error(error);
        }
    }

    fn start(&mut self) {
        self.core.started = true;
        if self.core.audio_sink.is_some() {
            self.start_audio_sink();
        }
        let transition = self.handler.start(&mut self.core);
        self.apply_transition(transition);
    }

    fn play(&mut self) {
        let transition = self.handler.play(&mut self.core);
        self.apply_transition(transition);
    }

    fn pause(&mut self) {
        let transition = self.handler.pause();
        self.apply_transition(transition);
    }

    fn seek(&mut self, timestamp: Duration, mode: SeekMode, on_decision: impl FnOnce(SeekDecision)) {
        let target = self
            .core
            .decide_seek_target(timestamp, mode, &current_time_of_handler(&*self.handler));
        let Some(target) = target else {
            if PLAYBACK_MANAGER_DEBUG {
                ak::dbgln!("PlaybackManager({:p}): Seek was skipped", std::ptr::from_ref(self));
            }
            return on_decision(SeekDecision::Skip);
        };
        on_decision(SeekDecision::Seek);
        let timestamp = target.timestamp;
        let mode = target.mode;

        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "PlaybackManager({:p}): Seek to {} ({}) from {}",
                std::ptr::from_ref(self),
                timestamp,
                mode,
                self.handler.state()
            );
        }
        let transition = self.handler.seek(&mut self.core, timestamp, mode);
        self.apply_transition(transition);
        self.core.is_in_error_state = false;

        // Defer the pipeline update so that we don't synchronously resolve seeks.
        let manager = self.core.weak();
        self.core.event_loop.deferred_invoke(move || {
            let Some(manager) = manager.upgrade() else {
                return;
            };
            manager.borrow_mut().update_pipeline_state();
        });
    }

    fn set_playback_rate(&mut self, rate: f32) {
        if self.core.mode == PlaybackMode::Live {
            return;
        }
        let clock_was_stopped_by_the_rate = self.core.playback_rate == 0.0;
        self.core.playback_rate = rate;
        self.core.clock.set_playback_rate(rate);
        if clock_was_stopped_by_the_rate && rate != 0.0 && self.handler.state() == PlaybackState::Playing {
            self.core.notify_video_sinks_of_clock_resumption();
        }
        self.update_pipeline_state();
    }

    fn remove_media_source(&mut self, demuxer: &dyn Demuxer) {
        let source_index = self.core.media_sources_being_added.iter().position(|source| {
            source
                .demuxer
                .as_ref()
                .is_some_and(|source_demuxer| is_same_demuxer(&**source_demuxer, demuxer))
        });
        let was_being_added = source_index.is_some();
        if let Some(source_index) = source_index {
            drop(self.core.media_sources_being_added.remove(source_index));
        }
        if was_being_added {
            return;
        }

        let Some(demuxer_index) = self
            .core
            .demuxers
            .iter()
            .position(|added_demuxer| is_same_demuxer(&**added_demuxer, demuxer))
        else {
            return;
        };

        for index in 0..self.core.audio_track_datas.len() {
            let track_data = &self.core.audio_track_datas[index];
            if is_same_demuxer(&*track_data.demuxer, demuxer) && track_data.enabled {
                let track = track_data.track.clone();
                self.disable_an_audio_track(&track);
            }
        }
        for index in 0..self.core.video_track_datas.len() {
            let track_data = &self.core.video_track_datas[index];
            if is_same_demuxer(&*track_data.demuxer, demuxer)
                && let Some(handle) = track_data.handle
            {
                self.disable_video_sink_by_handle(handle);
            }
        }

        fn remove_track(tracks: &mut Vec<Track>, preferred_track: &mut Option<Track>, track: &Track) {
            if let Some(index) = tracks.iter().position(|existing_track| existing_track == track) {
                tracks.remove(index);
            }
            if preferred_track.as_ref() == Some(track) {
                *preferred_track = None;
            }
        }
        let core = &mut self.core;
        core.audio_track_datas.retain(|track_data| {
            if !is_same_demuxer(&*track_data.demuxer, demuxer) {
                return true;
            }
            track_data.producer.set_error_handler(None);
            track_data.producer.set_read_unblocked_handler(None);
            remove_track(
                &mut core.audio_tracks,
                &mut core.preferred_audio_track,
                &track_data.track,
            );
            false
        });
        core.video_track_datas.retain(|track_data| {
            if !is_same_demuxer(&*track_data.demuxer, demuxer) {
                return true;
            }
            track_data.producer.set_error_handler(None);
            track_data.producer.set_read_unblocked_handler(None);
            remove_track(
                &mut core.video_tracks,
                &mut core.preferred_video_track,
                &track_data.track,
            );
            false
        });

        core.demuxers[demuxer_index].set_scan_state_change_handler(core.event_loop.clone(), None);
        core.demuxers.remove(demuxer_index);

        self.core.update_duration_from_scan_states();
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }

    fn handle_scan_state_change(&mut self, demuxer: &dyn Demuxer, invalidated_ranges: &TimeRanges) {
        self.core.update_duration_from_scan_states();
        self.core.seek_tracks_with_invalidated_data(
            demuxer,
            invalidated_ranges,
            &current_time_of_handler(&*self.handler),
        );
        self.update_pipeline_state();
        self.core.dispatch_buffered_ranges_change();
    }
}

impl Drop for PlaybackManagerInner {
    fn drop(&mut self) {
        for track_data in &self.core.video_track_datas {
            track_data.producer.set_error_handler(None);
            track_data.producer.set_read_unblocked_handler(None);
        }
        for track_data in &self.core.audio_track_datas {
            track_data.producer.set_error_handler(None);
            track_data.producer.set_read_unblocked_handler(None);
        }
        self.core.pause_clock();
        for track_data in &self.core.video_track_datas {
            if let Some(handle) = track_data.handle {
                unregister_video_sink_handle(handle);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodecSupportCheck {
    Checked,
    Skipped,
}

struct PreparedVideoTrack {
    track: Track,
    producer: Arc<DecodedVideoProducer>,
}

struct PreparedAudioTrack {
    track: Track,
    producer: Arc<DecodedAudioProducer>,
}

impl PlaybackManagerCore {
    pub(crate) fn weak(&self) -> WeakPlaybackManager {
        self.weak_link.clone()
    }

    pub(crate) fn duration(&self) -> Duration {
        self.timeline.duration
    }

    pub(crate) fn current_time(&self, handler_time: Duration) -> Duration {
        min(handler_time, self.duration())
    }

    fn earliest_possible_position(&self) -> Duration {
        self.timeline.earliest_possible_position
    }

    pub(crate) fn has_audio_sink(&self) -> bool {
        self.audio_sink.is_some()
    }

    fn get_video_data_for_track(&self, track: &Track) -> usize {
        for (index, track_data) in self.video_track_datas.iter().enumerate() {
            if track_data.track == *track {
                return index;
            }
        }

        unreachable!();
    }

    // Handles are never reused, so a superseded or released handle simply finds no track data.
    fn find_video_data_for_handle(&self, handle: VideoSinkHandle) -> Option<usize> {
        self.video_track_datas
            .iter()
            .position(|track_data| track_data.handle == Some(handle))
    }

    fn get_video_data_for_handle(&self, handle: VideoSinkHandle) -> usize {
        let track_data = self.find_video_data_for_handle(handle);
        assert!(track_data.is_some());
        track_data.unwrap()
    }

    fn get_audio_data_for_track(&self, track: &Track) -> usize {
        for (index, track_data) in self.audio_track_datas.iter().enumerate() {
            if track_data.track == *track {
                return index;
            }
        }

        unreachable!();
    }

    fn prepare_playback_from_demuxer(
        manager: &WeakPlaybackManager,
        demuxer: &Arc<dyn Demuxer>,
        main_thread_event_loop: &EventLoopHandle,
        promise_id: u64,
        codec_support: CodecSupportCheck,
    ) -> DecoderErrorOr<()> {
        // A track that no installed decoder supports is left out, so that the rest can play.
        let codec_is_supported = |track: &Track| {
            codec_support == CodecSupportCheck::Skipped || decoder_capabilities(track.parsed_codec()).is_some()
        };

        // Create the video tracks and their producers.
        let all_video_tracks = demuxer.get_tracks_for_type(TrackType::Video)?;

        let mut supported_video_tracks = Vec::with_capacity(all_video_tracks.len());
        let mut supported_video_track_datas = Vec::with_capacity(all_video_tracks.len());
        for track in &all_video_tracks {
            if !codec_is_supported(track) {
                continue;
            }
            let video_producer_result = DecodedVideoProducer::try_create(
                main_thread_event_loop.clone(),
                demuxer,
                track,
                DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
            );
            let Ok(producer) = video_producer_result else {
                continue;
            };
            supported_video_tracks.push(track.clone());
            supported_video_track_datas.push(PreparedVideoTrack {
                track: track.clone(),
                producer,
            });
        }
        supported_video_tracks.shrink_to_fit();
        supported_video_track_datas.shrink_to_fit();

        // Create all the audio tracks, their producers, and the audio output.
        let all_audio_tracks = demuxer.get_tracks_for_type(TrackType::Audio)?;

        let mut supported_audio_tracks = Vec::with_capacity(all_audio_tracks.len());
        let mut supported_audio_track_datas = Vec::with_capacity(all_audio_tracks.len());
        for track in &all_audio_tracks {
            if !codec_is_supported(track) {
                continue;
            }
            let audio_producer_result = DecodedAudioProducer::try_create(
                main_thread_event_loop.clone(),
                demuxer,
                track,
                decoded_audio_producer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
            );
            let Ok(audio_producer) = audio_producer_result else {
                continue;
            };
            supported_audio_tracks.push(track.clone());
            supported_audio_track_datas.push(PreparedAudioTrack {
                track: track.clone(),
                producer: audio_producer,
            });
        }
        supported_audio_tracks.shrink_to_fit();
        supported_audio_track_datas.shrink_to_fit();

        if supported_video_tracks.is_empty() && supported_audio_tracks.is_empty() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No supported video or audio tracks found",
            ));
        }

        let mut preferred_video_track = demuxer
            .get_preferred_track_for_type(TrackType::Video)
            .unwrap_or_default();
        if preferred_video_track
            .as_ref()
            .is_some_and(|preferred_video_track| !supported_video_tracks.contains(preferred_video_track))
        {
            preferred_video_track = None;
        }
        let mut preferred_audio_track = demuxer
            .get_preferred_track_for_type(TrackType::Audio)
            .unwrap_or_default();
        if preferred_audio_track
            .as_ref()
            .is_some_and(|preferred_audio_track| !supported_audio_tracks.contains(preferred_audio_track))
        {
            preferred_audio_track = None;
        }

        let duration = demuxer.total_duration().unwrap_or(Duration::zero());
        let start_time_realtime = demuxer.start_time_realtime();
        let earliest_possible_position = demuxer.earliest_possible_position();

        let manager = manager.clone();
        let demuxer = demuxer.clone();
        let event_loop = main_thread_event_loop.clone();
        main_thread_event_loop.deferred_invoke(move || {
            let video_tracks = supported_video_tracks;
            let video_track_datas = supported_video_track_datas;
            let audio_tracks = supported_audio_tracks;
            let audio_track_datas = supported_audio_track_datas;

            let Some(strong_manager) = manager.upgrade() else {
                return;
            };
            let mut this = strong_manager.borrow_mut();
            let Some(promise) = this.core.finish_media_source_addition(promise_id) else {
                return;
            };

            for existing_track in &this.core.video_tracks {
                if video_tracks.contains(existing_track) {
                    drop(this);
                    drop(strong_manager);
                    promise(Err(DecoderError::with_description(
                        DecoderErrorCategory::Invalid,
                        "Duplicate video track found",
                    )));
                    return;
                }
            }
            for existing_track in &this.core.audio_tracks {
                if audio_tracks.contains(existing_track) {
                    drop(this);
                    drop(strong_manager);
                    promise(Err(DecoderError::with_description(
                        DecoderErrorCategory::Invalid,
                        "Duplicate audio track found",
                    )));
                    return;
                }
            }

            let first_new_video_index = this.core.video_tracks.len();
            let first_new_audio_index = this.core.audio_tracks.len();

            this.core.video_tracks.extend(video_tracks);
            if this.core.debug_info_reporter.is_some() {
                for track_data in &video_track_datas {
                    track_data.producer.set_reports_debug_info(true);
                }
                for track_data in &audio_track_datas {
                    track_data.producer.set_reports_debug_info(true);
                }
            }
            this.core.video_track_datas.extend(
                video_track_datas
                    .into_iter()
                    .map(|track_data| VideoTrackData::new(track_data.track, demuxer.clone(), track_data.producer)),
            );
            this.core.audio_tracks.extend(audio_tracks);
            this.core.audio_track_datas.extend(
                audio_track_datas
                    .into_iter()
                    .map(|track_data| AudioTrackData::new(track_data.track, demuxer.clone(), track_data.producer)),
            );

            if this.core.preferred_video_track.is_none() {
                this.core.preferred_video_track = preferred_video_track;
            }
            if this.core.preferred_audio_track.is_none() {
                this.core.preferred_audio_track = preferred_audio_track;
            }

            if this.core.start_time_realtime.is_none() {
                this.core.start_time_realtime = start_time_realtime;
            }

            if this.core.demuxers.is_empty() {
                this.core.timeline.earliest_possible_position = earliest_possible_position;
            } else {
                this.core.timeline.earliest_possible_position = min(
                    this.core.timeline.earliest_possible_position,
                    earliest_possible_position,
                );
            }
            this.core.check_for_demuxed_duration_change(duration);

            // A seek before playback starts has already chosen where playback begins.
            if !this.core.started && this.handler.state() == PlaybackState::Starting {
                let earliest_possible_position = this.core.timeline.earliest_possible_position;
                this.core.seek_clock_and_video_sinks(earliest_possible_position);
            }

            this.core.demuxers.push(demuxer.clone());
            {
                let manager = manager.clone();
                let weak_demuxer = Arc::downgrade(&demuxer);
                demuxer.set_scan_state_change_handler(
                    event_loop.clone(),
                    Some(Box::new(move |invalidated_ranges: &TimeRanges| {
                        let Some(manager) = manager.upgrade() else {
                            return;
                        };
                        let Some(demuxer) = weak_demuxer.upgrade() else {
                            return;
                        };
                        manager
                            .borrow_mut()
                            .handle_scan_state_change(&*demuxer, invalidated_ranges);
                    })),
                );
            }
            this.core.update_duration_from_scan_states();

            this.core.set_up_producers();

            if this.core.audio_sink.is_none() && !this.core.audio_tracks.is_empty() {
                this.create_audio_sink();
            }

            let mut added_tracks = AddedTracks {
                demuxer,
                audio_tracks: Vec::new(),
                video_tracks: Vec::new(),
            };
            for track in &this.core.audio_tracks[first_new_audio_index..] {
                added_tracks.audio_tracks.push(track.clone());
            }
            for track in &this.core.video_tracks[first_new_video_index..] {
                added_tracks.video_tracks.push(track.clone());
            }
            drop(this);
            drop(strong_manager);
            promise(Ok(added_tracks));
            // Live media's state can come from its sources alone, with no sink to report it. The tracks that the
            // source's user enables on its addition are counted.
            if let Some(strong_manager) = manager.upgrade() {
                let mut this = strong_manager.borrow_mut();
                if this.core.mode == PlaybackMode::Live {
                    this.update_pipeline_state();
                }
            }
        });

        Ok(())
    }

    fn reject_media_source(
        manager: WeakPlaybackManager,
        promise_id: u64,
        main_thread_event_loop: &EventLoopHandle,
        mut error: DecoderError,
    ) {
        if error.category() == DecoderErrorCategory::EndOfStream {
            error = DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "The media ended before its metadata could be read",
            );
        }
        main_thread_event_loop.deferred_invoke(move || {
            let Some(strong_manager) = manager.upgrade() else {
                return;
            };
            let promise = strong_manager
                .borrow_mut()
                .core
                .finish_media_source_addition(promise_id);
            let Some(promise) = promise else {
                return;
            };
            drop(strong_manager);
            promise(Err(error));
        });
    }

    fn finish_media_source_addition(&mut self, promise_id: u64) -> Option<AddMediaSourcePromise> {
        let index = self
            .media_sources_being_added
            .iter()
            .position(|source| source.promise_id == promise_id)?;
        Some(self.media_sources_being_added.remove(index).promise)
    }

    fn begin_media_source_addition(
        &mut self,
        promise: AddMediaSourcePromise,
        demuxer: Option<Arc<dyn Demuxer>>,
    ) -> u64 {
        let promise_id = self.next_media_source_promise_id;
        self.next_media_source_promise_id = self.next_media_source_promise_id.wrapping_add(1);
        self.media_sources_being_added.push(MediaSourceBeingAdded {
            promise_id,
            promise,
            demuxer,
        });
        promise_id
    }

    fn add_media_source_from_stream(&mut self, stream: &Arc<dyn MediaStream>, promise: AddMediaSourcePromise) {
        let manager = self.weak();
        let main_thread_event_loop = self.event_loop.clone();
        let promise_id = self.begin_media_source_addition(promise, None);

        let stream = stream.clone();
        std::thread::Builder::new()
            .name("InitMediaSource".into())
            .spawn(move || {
                let demuxer_or_error = create_demuxer(&stream);
                let demuxer = match demuxer_or_error {
                    Ok(demuxer) => demuxer,
                    Err(error) => {
                        Self::reject_media_source(manager, promise_id, &main_thread_event_loop, error);
                        return;
                    }
                };

                let maybe_error = Self::prepare_playback_from_demuxer(
                    &manager,
                    &demuxer,
                    &main_thread_event_loop,
                    promise_id,
                    CodecSupportCheck::Checked,
                );
                if let Err(error) = maybe_error {
                    Self::reject_media_source(manager, promise_id, &main_thread_event_loop, error);
                }
            })
            .unwrap();
    }

    fn add_media_source_from_demuxer(
        &mut self,
        demuxer: &Arc<dyn Demuxer>,
        promise: AddMediaSourcePromise,
        codec_support: CodecSupportCheck,
    ) {
        let manager = self.weak();
        let main_thread_event_loop = self.event_loop.clone();
        let promise_id = self.begin_media_source_addition(promise, Some(demuxer.clone()));

        let demuxer = demuxer.clone();
        std::thread::Builder::new()
            .name("InitMediaSource".into())
            .spawn(move || {
                let maybe_error = Self::prepare_playback_from_demuxer(
                    &manager,
                    &demuxer,
                    &main_thread_event_loop,
                    promise_id,
                    codec_support,
                );
                if let Err(error) = maybe_error {
                    Self::reject_media_source(manager, promise_id, &main_thread_event_loop, error);
                }
            })
            .unwrap();
    }

    fn set_up_producers(&mut self) {
        // The checkpoint is taken at once, so that a settled state reported after the data arrived accounts for it, but
        // it is handed to the producers on this thread, where their tracks may be enabled and disabled.
        let create_read_unblocked_handler = || -> Box<dyn FnMut() + Send> {
            let latest_checkpoint = self.latest_checkpoint.clone();
            let manager = self.weak();
            let main_thread_event_loop = self.event_loop.clone();
            Box::new(move || {
                latest_checkpoint.fetch_add(1, Ordering::Relaxed);
                let manager = manager.clone();
                main_thread_event_loop.deferred_invoke(move || {
                    if let Some(manager) = manager.upgrade() {
                        manager.borrow().core.hand_out_latest_checkpoint();
                    }
                });
            })
        };
        let create_error_handler = |track: Track| -> Box<dyn FnMut(DecoderError) + Send> {
            let manager = self.weak();
            Box::new(move |error: DecoderError| {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let mut manager = manager.borrow_mut();
                if manager.core.mode == PlaybackMode::Live {
                    manager.recover_live_track_from_error(&track, &error);
                    return;
                }
                manager.core.dispatch_error(error);
            })
        };

        for video_track_data in &self.video_track_datas {
            video_track_data
                .producer
                .set_keeps_decoding_past_corrupted_frames(self.mode == PlaybackMode::Live);
            video_track_data
                .producer
                .set_error_handler(Some(create_error_handler(video_track_data.track.clone())));
            video_track_data
                .producer
                .set_read_unblocked_handler(Some(create_read_unblocked_handler()));
        }

        for audio_track_data in &self.audio_track_datas {
            audio_track_data
                .producer
                .set_error_handler(Some(create_error_handler(audio_track_data.track.clone())));
            audio_track_data
                .producer
                .set_read_unblocked_handler(Some(create_read_unblocked_handler()));
        }
    }

    // Media that can't be decoded doesn't stop the rest from playing. Live media goes on from its next keyframe:
    // seeking a sink has its track's source asked for one.
    fn recover_live_track_from_error(
        &self,
        track: &Track,
        error: &DecoderError,
        current_time: ReadCurrentTimeFromStateHandler<'_>,
    ) {
        assert!(self.mode == PlaybackMode::Live);
        ak::dbgln!(
            "PlaybackManager: Unable to decode live track {}: {}",
            track.identifier(),
            error.description()
        );
        if track.r#type() == TrackType::Audio {
            if let Some(audio_sink) = &self.audio_sink {
                audio_sink.reseek_input();
            }
            return;
        }
        let time = current_time(self);
        for track_data in &self.video_track_datas {
            // What the producer holds can't be decoded from, so the sink can't resolve the seek with frames it has. It
            // shows the frame it has until the next keyframe replaces it.
            if track_data.track == *track
                && let Some(video_sink) = &track_data.video_sink
            {
                video_sink.seek(time, InvalidateHeldData::Yes);
            }
        }
    }

    fn hand_out_latest_checkpoint(&self) {
        let checkpoint = self.latest_checkpoint.load(Ordering::Relaxed);
        for track_data in &self.video_track_datas {
            if track_data.video_sink.is_some() {
                track_data.producer.set_checkpoint(checkpoint);
            }
        }
        for track_data in &self.audio_track_datas {
            if track_data.enabled {
                track_data.producer.set_checkpoint(checkpoint);
            }
        }
    }

    pub(crate) fn verified_end_time_for_source(&self, demuxer: &dyn Demuxer) -> Option<Duration> {
        let scan_state = self.scan_state_for_enabled_tracks(demuxer);
        if !scan_state.reached_end_of_stream {
            return None;
        }
        // A source that has reached its end with nothing in it has ended from the start.
        let ranges = &scan_state.time_ranges;
        if ranges.is_empty() {
            return Some(Duration::zero());
        }
        Some(min(ranges.highest_end_time(), self.duration()))
    }

    pub(crate) fn combined_pipeline_status(&self, current_time: ReadCurrentTimeFromStateHandler<'_>) -> PipelineStatus {
        let mut status = PipelineStatus::EndOfStream;
        let mut has_enabled_tracks = self.audio_track_datas.iter().any(|track_data| track_data.enabled);

        if self.has_audio_sink() {
            status = select_combined_pipeline_status(status, self.audio_sink_status);
        } else {
            for track_data in &self.audio_track_datas {
                if !track_data.enabled {
                    continue;
                }
                let mut track_status = PipelineStatus::HaveData;
                let verified_end_time = self.verified_end_time_for_source(&*track_data.demuxer);
                if verified_end_time.is_some_and(|verified_end_time| current_time(self) >= verified_end_time) {
                    track_status = PipelineStatus::EndOfStream;
                }
                status = select_combined_pipeline_status(status, track_status);
            }
        }

        for track_data in &self.video_track_datas {
            if track_data.handle.is_none() {
                continue;
            }
            has_enabled_tracks = true;
            let mut track_status = track_data.sink_status;
            if track_data.ticking == VideoSinkTicking::No && track_status != PipelineStatus::Error {
                let verified_end_time = self.verified_end_time_for_source(&*track_data.demuxer);
                if verified_end_time.is_some_and(|verified_end_time| current_time(self) >= verified_end_time) {
                    track_status = PipelineStatus::EndOfStream;
                }
            }
            status = select_combined_pipeline_status(status, track_status);
        }

        // Live media has nothing to wait for: what hasn't arrived plays as silence or as the frame before it. Its clock
        // keeps going with no tracks enabled, until the sources of the tracks that would be played have all ended.
        if self.mode == PlaybackMode::Live && !has_enabled_tracks {
            return if self.all_live_sources_have_ended() {
                PipelineStatus::EndOfStream
            } else {
                PipelineStatus::HaveData
            };
        }
        if self.mode == PlaybackMode::Live && (status == PipelineStatus::Pending || status == PipelineStatus::Blocked) {
            return PipelineStatus::HaveData;
        }
        // A source that is still being added has media to give.
        if self.mode == PlaybackMode::Live
            && status == PipelineStatus::EndOfStream
            && !self.media_sources_being_added.is_empty()
        {
            return PipelineStatus::HaveData;
        }
        status
    }

    // Whether the live sources have given all the media they will, so that playback can't go on past it.
    pub(crate) fn all_live_sources_have_ended(&self) -> bool {
        assert!(self.mode == PlaybackMode::Live);
        // A source that is still being added has media to give.
        if self.demuxers.is_empty() || !self.media_sources_being_added.is_empty() {
            return false;
        }
        self.demuxers
            .iter()
            .all(|demuxer| demuxer.scan_state().reached_end_of_stream)
    }

    fn every_waiting_sink_has_reported_the_latest_checkpoint(&self) -> bool {
        let latest_checkpoint = self.latest_checkpoint.load(Ordering::Relaxed);
        // A sink with data to present cannot be holding a status from before the latest change.
        let sink_is_behind = |status: PipelineStatus, reported_checkpoint: PipelineCheckpoint| {
            if status != PipelineStatus::Pending && status != PipelineStatus::Blocked {
                return false;
            }
            reported_checkpoint < latest_checkpoint
        };

        if self.has_audio_sink() && sink_is_behind(self.audio_sink_status, self.audio_sink_checkpoint) {
            return false;
        }

        for track_data in &self.video_track_datas {
            if track_data.video_sink.is_none() {
                continue;
            }
            if sink_is_behind(track_data.sink_status, track_data.sink_checkpoint) {
                return false;
            }
        }
        true
    }

    fn set_whether_playback_state_is_settled(&mut self, combined_status: PipelineStatus) {
        self.playback_state_is_settled =
            combined_status != PipelineStatus::Pending && self.every_waiting_sink_has_reported_the_latest_checkpoint();
    }

    pub(crate) fn reset_pipeline_state(&mut self) {
        for track_data in &mut self.video_track_datas {
            if track_data.video_sink.is_none() {
                continue;
            }
            track_data.sink_status = PipelineStatus::Pending;
        }
        self.audio_sink_status = if self.has_audio_sink() {
            PipelineStatus::Pending
        } else {
            PipelineStatus::HaveData
        };
    }

    fn update_duration_from_scan_states(&mut self) {
        let duration = self
            .demuxers
            .iter()
            .map(|demuxer| demuxer.scan_state().duration)
            .fold(Duration::zero(), max);
        self.check_for_demuxed_duration_change(duration);
    }

    fn check_for_demuxed_duration_change(&mut self, duration: Duration) {
        if self.duration_is_set_by_owner {
            return;
        }
        let duration = max(duration, self.timeline.earliest_possible_position);
        if self.timeline.duration == duration {
            return;
        }
        self.timeline.duration = duration;
        if let Some(on_duration_change) = &mut self.on_duration_change {
            on_duration_change(self.timeline.duration);
        }
    }

    fn set_duration(&mut self, duration: Duration) {
        self.duration_is_set_by_owner = true;
        if self.timeline.duration == duration {
            return;
        }
        self.timeline.duration = duration;
        self.dispatch_buffered_ranges_change();
    }

    fn dispatch_error(&mut self, error: DecoderError) {
        assert!(error.category() != DecoderErrorCategory::EndOfStream);

        if self.is_in_error_state {
            return;
        }
        self.is_in_error_state = true;
        if let Some(on_error) = &mut self.on_error {
            on_error(error);
        }
    }

    fn dispatch_buffered_ranges_change(&mut self) {
        if let Some(on_buffered_ranges_change) = &mut self.on_buffered_ranges_change {
            on_buffered_ranges_change();
        }
    }

    fn set_clock(
        &mut self,
        clock: &Arc<dyn MediaClock>,
        current_time: ReadCurrentTimeFromStateHandler<'_>,
        clock_is_running: bool,
    ) {
        let time = current_time(self);
        clock.seek(time);
        self.clock = clock.clone();
        self.time_reader = clock.time_reader();
        if let Some(on_clock_changed) = &mut self.host_hooks.on_clock_changed {
            on_clock_changed(&self.time_reader);
        }
        for track_data in &self.video_track_datas {
            let Some(video_sink) = &track_data.video_sink else {
                continue;
            };
            video_sink.set_time_reader(self.time_reader.clone());
        }
        clock.set_playback_rate(self.playback_rate);
        if clock_is_running {
            clock.resume();
        }
    }

    fn set_debug_info_reporter(&mut self, reporter: Option<DebugInfoReporter>) {
        self.debug_info_reporter = reporter;
        let reports = self.debug_info_reporter.is_some();
        for track_data in &self.video_track_datas {
            track_data.producer.set_reports_debug_info(reports);
        }
        for track_data in &self.audio_track_datas {
            track_data.producer.set_reports_debug_info(reports);
        }

        if !reports {
            self.debug_info_timer = None;
            return;
        }
        if self.debug_info_timer.is_some() {
            return;
        }
        let debug_info_interval = Duration::from_milliseconds(500);
        let manager = self.weak();
        let debug_info_timer = Timer::create_repeating(self.event_loop.clone(), debug_info_interval, move || {
            let Some(manager) = manager.upgrade() else {
                return;
            };
            let mut manager = manager.borrow_mut();
            if manager.core.debug_info_reporter.is_some() {
                let debug_info = manager.core.debug_info();
                (manager.core.debug_info_reporter.as_mut().unwrap())(debug_info);
            }
        });
        debug_info_timer.start();
        self.debug_info_timer = Some(debug_info_timer);
        let debug_info = self.debug_info();
        (self.debug_info_reporter.as_mut().unwrap())(debug_info);
    }

    fn debug_info(&self) -> PlaybackDebugInfo {
        let mut info = PlaybackDebugInfo::default();
        let mut demuxers_of_info: Vec<*const ()> = Vec::new();
        let mut info_of_demuxer = |info: &mut PlaybackDebugInfo, demuxer: &Arc<dyn Demuxer>| -> usize {
            let demuxer_pointer = Arc::as_ptr(demuxer).cast::<()>();
            if let Some(index) = demuxers_of_info.iter().position(|pointer| *pointer == demuxer_pointer) {
                return index;
            }
            demuxers_of_info.push(demuxer_pointer);
            info.demuxers.push(DemuxerDebugInfo {
                name: demuxer.name(),
                scan_state: DemuxerScanState::clone(&demuxer.scan_state()),
                video_tracks: Vec::new(),
                audio_tracks: Vec::new(),
            });
            info.demuxers.len().checked_sub(1).unwrap()
        };
        for track_data in &self.video_track_datas {
            let index = info_of_demuxer(&mut info, &track_data.demuxer);
            info.demuxers[index].video_tracks.push(track_data.producer.debug_info());
        }
        for track_data in &self.audio_track_datas {
            let index = info_of_demuxer(&mut info, &track_data.demuxer);
            info.demuxers[index].audio_tracks.push(track_data.producer.debug_info());
        }

        if let Some(audio_sink) = &self.audio_sink {
            info.audio_output = Some(audio_sink.debug_info());
        } else if self.audio_disabled_reason.is_some() && !self.audio_track_datas.is_empty() {
            info.audio_output = Some(AudioOutputDebugInfo {
                stream_name: None,
                stream_sample_specification: None,
                disabled_reason: self.audio_disabled_reason.clone(),
            });
        }
        info
    }

    fn disconnect_video_sink(track_data: &mut VideoTrackData) {
        let video_sink = track_data.video_sink.as_ref().unwrap();
        video_sink.set_state_change_handler(None);
        video_sink.set_resize_handler(None);
        let input: Arc<dyn VideoProducer> = track_data.producer.clone();
        video_sink.disconnect_input(&input);
        track_data.video_sink = None;
    }

    fn add_live_source(&mut self, live_source: &Arc<LiveDemuxer>, promise: AddMediaSourcePromise) {
        // Live playback keeps its monotonic clock, so the source is given the only clock it will have.
        assert!(self.mode == PlaybackMode::Live);
        live_source.set_playback_timing(self.time_reader.clone(), self.live_playback_delay.clone());
        let demuxer: Arc<dyn Demuxer> = live_source.clone();
        self.add_media_source_from_demuxer(&demuxer, promise, CodecSupportCheck::Skipped);
    }

    fn set_video_resize_handler(&mut self, handle: VideoSinkHandle, handler: Option<VideoResizeHandler>) {
        if let Some(index) = self.find_video_data_for_handle(handle) {
            self.video_track_datas[index].on_resize = handler;
        }
    }

    // The sink pulls its input again, and reports what it finds then, even if that is what it reported before.
    fn reseek_audio_sink_input(&self) {
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.reseek_input();
        }
    }

    fn seek_tracks_with_invalidated_data(
        &self,
        demuxer: &dyn Demuxer,
        invalidated_ranges: &TimeRanges,
        current_time: ReadCurrentTimeFromStateHandler<'_>,
    ) {
        let current_timestamp = current_time(self);
        let pipeline_may_hold_invalidated_data = invalidated_ranges.highest_end_time() > current_timestamp;
        if !pipeline_may_hold_invalidated_data {
            return;
        }

        for track_data in &self.video_track_datas {
            if !is_same_demuxer(&*track_data.demuxer, demuxer) {
                continue;
            }
            let Some(video_sink) = &track_data.video_sink else {
                continue;
            };
            video_sink.seek(current_timestamp, InvalidateHeldData::Yes);
        }

        let has_enabled_audio_track = self
            .audio_track_datas
            .iter()
            .any(|track_data| is_same_demuxer(&*track_data.demuxer, demuxer) && track_data.enabled);
        if has_enabled_audio_track && let Some(audio_sink) = &self.audio_sink {
            audio_sink.reseek_input();
        }
    }

    pub(crate) fn seek_clock_and_video_sinks(&self, timestamp: Duration) {
        self.clock.seek(timestamp);
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.clock_seeked(timestamp);
        }

        for track_data in &self.video_track_datas {
            let Some(video_sink) = &track_data.video_sink else {
                continue;
            };
            video_sink.seek(timestamp, InvalidateHeldData::No);
        }
    }

    pub(crate) fn resume_clock_and_notify_video_sinks(&self) {
        self.clock.resume();
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.clock_resumed();
        }
        self.notify_video_sinks_of_clock_resumption();
    }

    // Live media resumes with what is being captured now, not with what was captured before the pause.
    pub(crate) fn catch_up_with_live_media(&mut self, current_time: ReadCurrentTimeFromStateHandler<'_>) {
        assert!(self.mode == PlaybackMode::Live);
        // What the sinks reported is from before, so it doesn't count until they have reported again.
        self.reset_pipeline_state();
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.reseek_input();
        }
        let time = current_time(self);
        for track_data in &self.video_track_datas {
            if let Some(video_sink) = &track_data.video_sink {
                video_sink.seek(time, InvalidateHeldData::Yes);
            }
        }
    }

    pub(crate) fn pause_clock(&self) {
        self.clock.pause();
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.clock_paused();
        }
    }

    fn notify_video_sinks_of_clock_resumption(&self) {
        for track_data in &self.video_track_datas {
            let Some(video_sink) = &track_data.video_sink else {
                continue;
            };
            video_sink.notify_clock_resumed();
        }
    }

    fn track_is_enabled(&self, track: &Track) -> bool {
        if track.r#type() == TrackType::Video {
            let track_data = &self.video_track_datas[self.get_video_data_for_track(track)];
            return track_data.video_sink.is_some();
        }

        assert!(track.r#type() == TrackType::Audio);
        let track_data = &self.audio_track_datas[self.get_audio_data_for_track(track)];
        track_data.enabled
    }

    fn decide_seek_target(
        &self,
        timestamp: Duration,
        mode: SeekMode,
        current_time: ReadCurrentTimeFromStateHandler<'_>,
    ) -> Option<SeekTarget> {
        // https://html.spec.whatwg.org/multipage/media.html#dom-media-seek
        // NB: The timestamp variable stands in for the new playback position.
        //     These are the seek steps that run in parallel.

        // 6. If the new playback position is later than the end of the media resource, then let it be the end of the
        //    media resource instead.
        let mut timestamp = min(timestamp, self.duration());

        // 7. If the new playback position is less than the earliest possible position, let it be that position instead.
        timestamp = max(timestamp, self.earliest_possible_position());

        // 8. If the (possibly now changed) new playback position is not in one of the ranges given in the seekable
        //    attribute, then let it be the position in one of the ranges given in the seekable attribute that is the
        //    nearest to the new playback position. If two positions both satisfy that constraint (i.e. the new playback
        //    position is exactly in the middle between two ranges in the seekable attribute), then use the position
        //    that is closest to the current playback position. If there are no ranges given in the seekable attribute,
        //    then set the seeking IDL attribute to false and return.
        let seekable = self.seekable_time_ranges()?;

        // NB: We only have one range, so no tie-breaker is needed, and we can just clamp to it.
        timestamp = max(timestamp, seekable.start);
        timestamp = min(timestamp, seekable.end);

        // 9. If the approximate-for-speed flag is set, adjust the new playback position to a value that will allow for
        //    playback to resume promptly. If new playback position before this step is before current playback
        //    position, then the adjusted new playback position must also be before the current playback position.
        //    Similarly, if the new playback position before this step is after current playback position, then the
        //    adjusted new playback position must also be after the current playback position.
        let mut mode = mode;
        if mode == SeekMode::ApproximateForSpeed {
            let current_playback_position = current_time(self);
            if timestamp < current_playback_position {
                mode = SeekMode::FastBefore;
            } else if timestamp > current_playback_position {
                mode = SeekMode::FastAfter;
            } else {
                mode = SeekMode::Accurate;
            }
        }

        Some(SeekTarget { timestamp, mode })
    }

    fn enabled_source_scan_states(&self) -> Vec<CombinedScanState> {
        let mut enabled_sources = Vec::with_capacity(2);
        for demuxer in &self.demuxers {
            if self.source_has_enabled_track(&**demuxer) {
                enabled_sources.push(self.scan_state_for_enabled_tracks(&**demuxer));
            }
        }
        enabled_sources
    }

    fn buffered_time_ranges(&self) -> BufferedRanges {
        buffered_time_ranges_of_sources(&self.enabled_source_scan_states(), &self.timeline)
    }

    fn seekable_time_ranges(&self) -> Option<Range> {
        let buffered = DemuxerScanState::buffered_ranges_of_sources(&self.enabled_source_scan_states());
        seekable_time_range(&buffered.time_ranges, &self.timeline)
    }

    fn set_live_seekable_range(&mut self, range: Option<Range>) {
        self.timeline.live_seekable_range = range;
        self.dispatch_buffered_ranges_change();
    }

    fn scan_state_for_enabled_tracks(&self, demuxer: &dyn Demuxer) -> CombinedScanState {
        demuxer.scan_state().combined_scan_state(&|identifier| {
            for data in &self.audio_track_datas {
                if is_same_demuxer(&*data.demuxer, demuxer) && data.track.identifier() as u64 == identifier {
                    return data.enabled;
                }
            }
            for data in &self.video_track_datas {
                if is_same_demuxer(&*data.demuxer, demuxer) && data.track.identifier() as u64 == identifier {
                    return data.handle.is_some();
                }
            }
            false
        })
    }

    fn source_has_enabled_track(&self, demuxer: &dyn Demuxer) -> bool {
        for track_data in &self.video_track_datas {
            if is_same_demuxer(&*track_data.demuxer, demuxer) && track_data.handle.is_some() {
                return true;
            }
        }
        for track_data in &self.audio_track_datas {
            if is_same_demuxer(&*track_data.demuxer, demuxer) && track_data.enabled {
                return true;
            }
        }
        false
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume;
        if let Some(audio_sink) = &self.audio_sink {
            audio_sink.set_volume(volume);
        }
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
