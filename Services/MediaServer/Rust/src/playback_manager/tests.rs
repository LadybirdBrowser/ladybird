/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::decoder_registrations::audio_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::decoders::registry::{install_audio_decoders, install_video_decoders};
use crate::tests::streams::{create_demuxer as create_test_demuxer, load_test_file};
use crate::tests::*;
use crate::video_presentation::video_presentation_server_connection::VideoPresentationServerConnection;
use ak::time::MonotonicTime;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::transport::Transport;
use libipc_rust::wire::Utf16String;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::demuxer::{DemuxerTrackReader, ScanStateChangeHandler};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_decoder_registry::{VideoDecoderRegistration, VideoDecoderSet};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_presentation::video_presentation_client_connection::{
    VideoPresentationClientConnection, VideoPresentationClientDispatcherSlot, VideoPresentationClientEffect,
    VideoPresentationSink,
};
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::cell::Cell;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::mpsc;

fn install_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_audio_decoders(vec![audio_decoders()]);
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
    installed_decoders
}

fn create_manager(event_loop: &Arc<ManuallyPumpedEventLoop>, mode: PlaybackMode) -> PlaybackManager {
    PlaybackManager::create(event_loop.handle(), AudioOutputFactory::create_null(), mode)
}

fn add_stream(manager: &PlaybackManager, stream: &Arc<IncrementallyPopulatedStream>, promise: AddMediaSourcePromise) {
    let stream: Arc<dyn MediaStream> = stream.clone();
    manager.add_media_source_from_stream(&stream, promise);
}

fn resolution_flag() -> (Rc<Cell<bool>>, AddMediaSourcePromise) {
    let resolved = Rc::new(Cell::new(false));
    let promise: AddMediaSourcePromise = {
        let resolved = resolved.clone();
        Box::new(move |result| {
            if result.is_ok() {
                resolved.set(true);
            }
        })
    };
    (resolved, promise)
}

fn mono_audio() -> SampleSpecification {
    SampleSpecification::new(48_000, ChannelMap::mono())
}

fn silent_audio(sample_count: usize) -> Vec<u8> {
    vec![0; sample_count * size_of::<f32>()]
}

// The two ends of a video presentation channel over a pair of transports, with the test as the host of both.
struct TestPresentationChannel {
    event_loop: Arc<ManuallyPumpedEventLoop>,
    server: VideoPresentationServerConnection,
    server_dispatch_requests: mpsc::Receiver<()>,
    client: VideoPresentationClientConnection,
    client_dispatcher: VideoPresentationClientDispatcherSlot,
    client_dispatch_requests: mpsc::Receiver<()>,
    ready_sinks: HashMap<VideoSinkHandle, VideoPresentationSink>,
}

impl TestPresentationChannel {
    fn create(event_loop: &Arc<ManuallyPumpedEventLoop>) -> Self {
        let (server_transport, client_handle) = Transport::create_paired().unwrap();
        let client_transport = Transport::from_handle(client_handle).unwrap();
        let (server_dispatch_request_sender, server_dispatch_requests) = mpsc::channel();
        let server = VideoPresentationServerConnection::new(
            server_transport,
            Box::new(PlaybackManagerVideoEdgeRegistry),
            move || {
                let _ = server_dispatch_request_sender.send(());
            },
        );
        let (client_dispatch_request_sender, client_dispatch_requests) = mpsc::channel();
        let next_sender_id = AtomicU64::new(1);
        let (client, client_dispatcher) = VideoPresentationClientConnection::new(
            client_transport,
            event_loop.handle(),
            Box::new(move || next_sender_id.fetch_add(1, Ordering::Relaxed)),
            move || {
                let _ = client_dispatch_request_sender.send(());
            },
        );
        Self {
            event_loop: event_loop.clone(),
            server,
            server_dispatch_requests,
            client,
            client_dispatcher,
            client_dispatch_requests,
            ready_sinks: HashMap::new(),
        }
    }

    fn pump(&mut self) {
        while self.server_dispatch_requests.try_recv().is_ok() {
            self.server.dispatch_arrived();
        }
        while self.client_dispatch_requests.try_recv().is_ok() {
            self.client_dispatcher.dispatch_arrived(self.client.message_handler());
        }
        self.event_loop.pump();
        for effect in self.client.take_effects() {
            if let VideoPresentationClientEffect::SinkReady { handle, sink } = effect {
                self.ready_sinks.insert(handle, sink);
            }
        }
    }

    fn spin_until(&mut self, mut condition: impl FnMut(&mut Self) -> bool, timeout: Duration) -> bool {
        let time_limit = TimeLimit::start_with_limit(timeout);
        while !time_limit.has_passed() {
            if condition(self) {
                return true;
            }
            self.pump();
        }
        condition(self)
    }
}

// Playing out at the download head pauses the output, whose discard reseeks the input and thereby aborts the blocked
// read. That must not pass for the data arriving, or playback resumes into the same block and loops.
#[test]
fn buffering_at_the_download_head_holds_until_data_arrives() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let file_data = read_test_file("bbb_without_stream_info.mp3");

    // At 128 kb/s, about the first second of audio arrives, then nothing more.
    let served_size = 16_000;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..served_size]);
    stream.set_data_request_callback(event_loop.handle(), Some(Box::new(|_| {})));

    let manager = create_manager(&event_loop, PlaybackMode::Default);
    let states = Rc::new(RefCell::new(Vec::new()));
    {
        let states = states.clone();
        manager.set_on_playback_state_change(Some(Box::new(move |snapshot| states.borrow_mut().push(snapshot.state))));
    }

    let (source_added, promise) = resolution_flag();
    add_stream(&manager, &stream, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.audio_tracks().is_empty(), "Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();

    assert!(event_loop.pump_until(
        || states.borrow().contains(&PlaybackState::Playing),
        Duration::from_seconds(2)
    ));
    assert!(event_loop.pump_until(
        || manager.state() == PlaybackState::Buffering,
        Duration::from_seconds(3)
    ));

    let transitions_when_buffering_began = states.borrow().len();
    event_loop.pump_until(|| false, Duration::from_milliseconds(300));
    assert_eq!(states.borrow().len(), transitions_when_buffering_began);
    assert_eq!(manager.state(), PlaybackState::Buffering);

    stream.add_chunk_at(served_size as u64, &file_data[served_size..]);
    stream.close();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Playing, Duration::from_seconds(2)));

    manager.set_on_playback_state_change(None);
    stream.set_data_request_callback(event_loop.handle(), None);
}

fn play_to_end(event_loop: &Arc<ManuallyPumpedEventLoop>) -> Option<PlaybackManager> {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("Ogg/sine_opus_1005ms.ogg"));
    let manager = create_manager(event_loop, PlaybackMode::Default);

    let (source_added, promise) = resolution_flag();
    add_stream(&manager, &stream, promise);
    if !event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)) || manager.audio_tracks().is_empty() {
        return None;
    }
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    if !event_loop.pump_until(|| manager.state() == PlaybackState::Playing, Duration::from_seconds(2)) {
        return None;
    }

    manager.seek(
        manager.duration() - Duration::from_milliseconds(100),
        SeekMode::Accurate,
        |_| {},
    );
    if !event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)) {
        return None;
    }
    Some(manager)
}

// A media element that loops seeks back to the start once playback ends, and expects playback to continue.
#[test]
fn seek_after_playing_to_the_end_continues_playing() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = play_to_end(&event_loop).expect("Expected playback to end");

    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert!(event_loop.pump_until(|| manager.state() != PlaybackState::Seeking, Duration::from_seconds(2)));
    assert_eq!(manager.state(), PlaybackState::Playing);
}

#[test]
fn seek_after_pausing_at_the_end_stays_paused() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = play_to_end(&event_loop).expect("Expected playback to end");

    manager.pause();
    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert!(event_loop.pump_until(|| manager.state() != PlaybackState::Seeking, Duration::from_seconds(2)));
    assert_eq!(manager.state(), PlaybackState::Paused);
}

#[test]
fn debug_info_describes_each_track_under_its_demuxer() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("Ogg/sine_opus_1005ms.ogg"));
    let manager = create_manager(&event_loop, PlaybackMode::Default);

    let (source_added, promise) = resolution_flag();
    add_stream(&manager, &stream, promise);
    assert!(
        event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)) && !manager.audio_tracks().is_empty(),
        "Expected an audio track"
    );
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Playing, Duration::from_seconds(2)));

    // The first report comes as soon as reporting starts, and the next once the tracks have had time to describe
    // themselves.
    let reports = Rc::new(RefCell::new(Vec::new()));
    {
        let reports = reports.clone();
        manager.set_debug_info_reporter(Some(Box::new(move |info| reports.borrow_mut().push(info))));
    }
    assert!(event_loop.pump_until(|| reports.borrow().len() >= 2, Duration::from_seconds(2)));
    manager.set_debug_info_reporter(None);
    let info = reports.borrow().last().cloned();
    let info = info
        .filter(|info| info.demuxers.len() == 1 && info.demuxers[0].audio_tracks.len() == 1)
        .expect("Expected one demuxer with one audio track");

    let demuxer = &info.demuxers[0];
    assert_eq!(demuxer.name, "Ogg Demuxer");
    let audio_track = &demuxer.audio_tracks[0];
    assert_eq!(
        audio_track.decoding.codec.as_ref().map(|codec| codec.codec_id()),
        Some(CodecID::Opus)
    );
    assert!(audio_track.decoding.decoder_name.is_some());
    assert!(audio_track.decoding.fallbacks.is_empty());
    assert!(audio_track.decoded_sample_specification.is_some());

    let audio_output = info.audio_output.as_ref().unwrap();
    assert_eq!(audio_output.stream_name.as_deref(), Some("Null"));
    assert!(audio_output.stream_sample_specification.is_some());
}

// A live source needs nothing but the playback it is added to: no other process, and no connection to one.
#[test]
fn a_live_source_plays_as_it_is_given_audio() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);

    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.audio_tracks().is_empty(), "Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();

    let samples = silent_audio(4_800);
    let feed = {
        let live_source = live_source.clone();
        Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(100), move || {
            live_source.push_audio(&samples, MonotonicTime::now() - Duration::from_milliseconds(100));
        })
    };
    feed.start();
    assert!(event_loop.pump_until(
        || manager.current_time() >= Duration::from_milliseconds(500),
        Duration::from_seconds(5)
    ));
    assert_eq!(manager.state(), PlaybackState::Playing);

    feed.stop();
    live_source.end();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(5)));
}

// A source's tracks keep their identifiers from the media data, so adding the same media again after removing it must
// not find them already present.
#[test]
fn removed_media_source_can_be_added_again() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let file_data = read_test_file("Ogg/sine_opus_1005ms.ogg");
    let manager = create_manager(&event_loop, PlaybackMode::Default);

    let demuxer = Rc::new(RefCell::new(None));
    {
        let demuxer = demuxer.clone();
        add_stream(
            &manager,
            &IncrementallyPopulatedStream::create_from_data(&file_data),
            Box::new(move |result| {
                if let Ok(added_tracks) = result {
                    *demuxer.borrow_mut() = Some(added_tracks.demuxer);
                }
            }),
        );
    }
    assert!(event_loop.pump_until(|| demuxer.borrow().is_some(), Duration::from_seconds(2)));
    let demuxer = demuxer.borrow_mut().take();
    let demuxer = demuxer
        .filter(|_| !manager.audio_tracks().is_empty())
        .expect("Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Playing, Duration::from_seconds(2)));

    manager.remove_media_source(&*demuxer);
    assert!(manager.audio_tracks().is_empty());
    assert!(manager.preferred_audio_track().is_none());
    assert!(manager.buffered_time_ranges().time_ranges.is_empty());

    let added_again = Rc::new(Cell::new(false));
    let rejected = Rc::new(Cell::new(false));
    {
        let added_again = added_again.clone();
        let rejected = rejected.clone();
        add_stream(
            &manager,
            &IncrementallyPopulatedStream::create_from_data(&file_data),
            Box::new(move |result| match result {
                Ok(_) => added_again.set(true),
                Err(_) => rejected.set(true),
            }),
        );
    }
    assert!(event_loop.pump_until(|| added_again.get() || rejected.get(), Duration::from_seconds(2)));
    assert!(added_again.get());
    assert_eq!(manager.audio_tracks().len(), 1);
}

#[test]
fn media_source_removed_while_being_added_is_abandoned() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let file_data = read_test_file("Ogg/sine_opus_1005ms.ogg");
    let demuxer = create_test_demuxer(&IncrementallyPopulatedStream::create_from_data(&file_data));
    let manager = create_manager(&event_loop, PlaybackMode::Default);

    let settled = Rc::new(Cell::new(false));
    {
        let settled = settled.clone();
        manager.add_media_source_from_demuxer(&demuxer, Box::new(move |_| settled.set(true)));
    }
    manager.remove_media_source(&*demuxer);
    event_loop.pump_until(|| false, Duration::from_milliseconds(300));
    assert!(!settled.get());
    assert!(manager.audio_tracks().is_empty());

    let (added_again, promise) = resolution_flag();
    manager.add_media_source_from_demuxer(
        &create_test_demuxer(&IncrementallyPopulatedStream::create_from_data(&file_data)),
        promise,
    );
    assert!(event_loop.pump_until(|| added_again.get(), Duration::from_seconds(2)));
    assert!(!settled.get());
    assert_eq!(manager.audio_tracks().len(), 1);
}

// A demuxer that reports the realtime start time it is given, and otherwise reads through another demuxer.
struct RealtimeStartDemuxer {
    inner: Arc<dyn Demuxer>,
    start_time_realtime: Option<UnixDateTime>,
}

impl Demuxer for RealtimeStartDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        self.inner.create_context_for_track(track)
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        self.inner.get_tracks_for_type(track_type)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        self.inner.get_preferred_track_for_type(track_type)
    }

    fn name(&self) -> String {
        self.inner.name()
    }

    fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        self.inner.select_fast_seek_target_for_track(track, target, mode)
    }

    fn duration_of_track(&self, track: &Track) -> DecoderErrorOr<Duration> {
        self.inner.duration_of_track(track)
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        self.inner.total_duration()
    }

    fn start_time_realtime(&self) -> Option<UnixDateTime> {
        self.start_time_realtime
    }

    fn earliest_possible_position(&self) -> Duration {
        self.inner.earliest_possible_position()
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.inner.scan_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.inner.set_scan_state_change_handler(event_loop, handler);
    }
}

fn add_source_with_realtime_start(
    event_loop: &ManuallyPumpedEventLoop,
    manager: &PlaybackManager,
    path: &str,
    start_time_realtime: Option<UnixDateTime>,
) -> Arc<dyn Demuxer> {
    let demuxer: Arc<dyn Demuxer> = Arc::new(RealtimeStartDemuxer {
        inner: create_test_demuxer(&load_test_file(path)),
        start_time_realtime,
    });
    let (source_added, promise) = resolution_flag();
    manager.add_media_source_from_demuxer(&demuxer, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    demuxer
}

// Reads the audio of its inner demuxer, with an extra preferred audio track whose codec no decoder supports. The extra
// track reads the same data as the first of the others, so that only its codec stops it from playing.
struct UndecodablePreferredAudioDemuxer {
    inner: Arc<dyn Demuxer>,
    decodable_track: Track,
    undecodable_track: Track,
}

impl UndecodablePreferredAudioDemuxer {
    fn create(inner: Arc<dyn Demuxer>) -> Self {
        let decodable_track = inner.get_tracks_for_type(TrackType::Audio).unwrap()[0].clone();
        let mut undecodable_track = Track::new(
            TrackType::Audio,
            decodable_track.identifier() + 1000,
            decodable_track.kind(),
            Utf16String::default(),
            Utf16String::default(),
        );
        undecodable_track.set_audio_data(decodable_track.audio_data().clone());
        undecodable_track.set_parsed_codec(ParsedCodec::new(CodecID::Unknown));
        Self {
            inner,
            decodable_track,
            undecodable_track,
        }
    }
}

impl Demuxer for UndecodablePreferredAudioDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        if *track == self.undecodable_track {
            return self.inner.create_context_for_track(&self.decodable_track);
        }
        self.inner.create_context_for_track(track)
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = self.inner.get_tracks_for_type(track_type)?;
        if track_type == TrackType::Audio {
            tracks.insert(0, self.undecodable_track.clone());
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        if track_type == TrackType::Audio {
            return Ok(Some(self.undecodable_track.clone()));
        }
        self.inner.get_preferred_track_for_type(track_type)
    }

    fn name(&self) -> String {
        self.inner.name()
    }

    fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        self.inner.select_fast_seek_target_for_track(track, target, mode)
    }

    fn duration_of_track(&self, track: &Track) -> DecoderErrorOr<Duration> {
        self.inner.duration_of_track(track)
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        self.inner.total_duration()
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.inner.scan_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.inner.set_scan_state_change_handler(event_loop, handler);
    }
}

fn add_demuxer_and_wait(
    event_loop: &ManuallyPumpedEventLoop,
    manager: &PlaybackManager,
    demuxer: &Arc<dyn Demuxer>,
) -> DecoderErrorOr<AddedTracks> {
    let result = Rc::new(RefCell::new(None));
    {
        let result = result.clone();
        manager.add_media_source_from_demuxer(demuxer, Box::new(move |added| *result.borrow_mut() = Some(added)));
    }
    assert!(event_loop.pump_until(|| result.borrow().is_some(), Duration::from_seconds(2)));
    result.borrow_mut().take().unwrap()
}

#[test]
fn a_track_that_no_decoder_supports_is_left_out_and_not_preferred() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Default);
    let undecodable_demuxer =
        UndecodablePreferredAudioDemuxer::create(create_test_demuxer(&load_test_file("Ogg/sine_opus_1005ms.ogg")));
    let decodable_track = undecodable_demuxer.decodable_track.clone();
    let demuxer: Arc<dyn Demuxer> = Arc::new(undecodable_demuxer);

    let added_tracks = add_demuxer_and_wait(&event_loop, &manager, &demuxer).unwrap();
    assert_eq!(added_tracks.audio_tracks, vec![decodable_track.clone()]);
    assert_eq!(manager.audio_tracks(), vec![decodable_track]);
    assert_eq!(manager.preferred_audio_track(), None);
}

#[test]
fn a_source_with_no_track_that_a_decoder_supports_is_rejected() {
    let _installed_decoders = install_decoders();
    install_audio_decoders(vec![]);
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Default);
    let demuxer = create_test_demuxer(&load_test_file("Ogg/sine_opus_1005ms.ogg"));

    let error = add_demuxer_and_wait(&event_loop, &manager, &demuxer).err().unwrap();
    assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
    assert!(manager.audio_tracks().is_empty());
}

// The realtime start time comes from the first source that reports one. Sources added later do not replace it.
#[test]
fn the_first_realtime_start_time_of_the_added_sources_is_kept() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Default);
    let first_start_time = UnixDateTime::from_seconds_since_epoch(1_000_000);
    let second_start_time = UnixDateTime::from_seconds_since_epoch(2_000_000);

    add_source_with_realtime_start(
        &event_loop,
        &manager,
        "Ogg/sine_opus_1005ms.ogg",
        Some(first_start_time),
    );
    assert_eq!(manager.start_time_realtime(), Some(first_start_time));

    let source_without_start_time = add_source_with_realtime_start(&event_loop, &manager, "vp9_in_webm.webm", None);
    assert_eq!(manager.start_time_realtime(), Some(first_start_time));

    manager.remove_media_source(&*source_without_start_time);
    add_source_with_realtime_start(&event_loop, &manager, "vp9_in_webm.webm", Some(second_start_time));
    assert_eq!(manager.start_time_realtime(), Some(first_start_time));
}

// Live media plays in real time whether or not any of it arrives.
#[test]
fn a_live_playback_keeps_time_without_data() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);

    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.audio_tracks().is_empty(), "Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    // With no media arriving, nothing else wakes the loop to look at the time.
    let poll = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(10), || {});
    poll.start();

    assert!(event_loop.pump_until(
        || manager.current_time() >= Duration::from_milliseconds(300),
        Duration::from_seconds(5)
    ));
    assert_eq!(manager.state(), PlaybackState::Playing);

    // The rate of live media can't be changed.
    manager.set_playback_rate(2.0);
    // Each read of the clock is bracketed by the wall clock, so that a stall between them can't fail a correct clock.
    let wall_clock_before_first_read = MonotonicTime::now();
    let before = manager.current_time();
    let wall_clock_after_first_read = MonotonicTime::now();
    event_loop.pump_until(|| false, Duration::from_milliseconds(200));
    let wall_clock_before_second_read = MonotonicTime::now();
    let elapsed = manager.current_time() - before;
    let wall_clock_after_second_read = MonotonicTime::now();
    assert!(elapsed <= wall_clock_after_second_read - wall_clock_before_first_read + Duration::from_milliseconds(5));
    assert!(elapsed + Duration::from_milliseconds(5) >= wall_clock_before_second_read - wall_clock_after_first_read);

    live_source.end();
}

// Paused live media whose sources have all ended has ended, as playing would go on from after all of it.
#[test]
fn a_paused_live_playback_ends_once_its_sources_have() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.audio_tracks().is_empty(), "Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    manager.pause();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Paused, Duration::from_seconds(2)));

    // What the source gives once paused is never played.
    let samples = silent_audio(48_000);
    live_source.push_audio(&samples, MonotonicTime::now());
    live_source.end();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));
}

// An ended live playback that is played again goes on with a source that is still being added.
#[test]
fn a_live_playback_played_while_a_source_is_being_added_goes_on() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    manager.start();
    manager.play();
    live_source.end();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));

    let next_source = LiveDemuxer::create_for_audio(event_loop.handle(), 2, mono_audio(), Utf16String::default());
    manager.add_live_source(&next_source, Box::new(|_| {}));
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Playing);
    event_loop.pump_until(|| false, Duration::from_milliseconds(200));
    assert_eq!(manager.state(), PlaybackState::Playing);
    next_source.end();
}

// The same goes for one whose enabled track has played out.
#[test]
fn a_live_playback_with_an_enabled_track_played_while_a_source_is_being_added_goes_on() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = Rc::new(create_manager(&event_loop, PlaybackMode::Live));
    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.audio_tracks().is_empty(), "Expected an audio track");
    manager.enable_an_audio_track(&manager.audio_tracks()[0], ResumeEndedPlayback::No);
    manager.start();
    manager.play();
    live_source.end();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));

    let next_source = LiveDemuxer::create_for_audio(event_loop.handle(), 2, mono_audio(), Utf16String::default());
    // The new source's track is enabled once it is added, as an element enables a stream's audio tracks.
    {
        let weak_manager = Rc::downgrade(&manager);
        manager.add_live_source(
            &next_source,
            Box::new(move |result| {
                let (Ok(added_tracks), Some(manager)) = (result, weak_manager.upgrade()) else {
                    return;
                };
                manager.enable_an_audio_track(&added_tracks.audio_tracks[0], ResumeEndedPlayback::No);
            }),
        );
    }
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Playing);
    event_loop.pump_until(|| false, Duration::from_milliseconds(200));
    assert_eq!(manager.state(), PlaybackState::Playing);
    next_source.end();
}

// With no tracks enabled, live media plays on until the sources of the tracks that would be played have all ended.
#[test]
fn a_live_playback_with_no_tracks_enabled_ends_once_its_sources_have() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let live_source = LiveDemuxer::create_for_audio(event_loop.handle(), 1, mono_audio(), Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    manager.start();
    manager.play();
    // With no media arriving, nothing else wakes the loop to look at the state.
    let poll = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(10), || {});
    poll.start();
    assert!(event_loop.pump_until(
        || manager.current_time() >= Duration::from_milliseconds(100),
        Duration::from_seconds(5)
    ));
    assert_eq!(manager.state(), PlaybackState::Playing);

    live_source.end();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));
}

// Playing an ended live playback goes on from what is captured now, which for sources that have all ended is still
// their end, even with no sink to report it.
#[test]
fn playing_a_live_playback_whose_sources_have_ended_ends_it_again() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let live_source = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    live_source.end();
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    manager.start();
    manager.play();
    let poll = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(10), || {});
    poll.start();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));

    manager.play();
    assert!(event_loop.pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2)));
}

// RFC 6386, 9.1: A VP8 keyframe header for 64x36, followed by data that isn't a VP8 frame.
fn undecodable_vp8_keyframe() -> Box<[u8]> {
    let mut frame = [0xffu8; 64];
    let header = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x00, 0x24, 0x00];
    frame[..header.len()].copy_from_slice(&header);
    Box::new(frame)
}

fn count_keyframe_requests(live_source: &LiveDemuxer) -> Arc<AtomicUsize> {
    let keyframe_requests = Arc::new(AtomicUsize::new(0));
    {
        let keyframe_requests = keyframe_requests.clone();
        live_source.set_on_keyframe_needed(Some(Box::new(move || {
            keyframe_requests.fetch_add(1, Ordering::SeqCst);
        })));
    }
    keyframe_requests
}

fn count_errors(manager: &PlaybackManager) -> Rc<Cell<usize>> {
    let errors = Rc::new(Cell::new(0));
    {
        let errors = errors.clone();
        manager.set_on_error(Some(Box::new(move |_| errors.set(errors.get() + 1))));
    }
    errors
}

// A live track whose media can't be decoded doesn't stop the playback, which asks its source for a keyframe to go on
// from instead.
#[test]
fn a_live_track_goes_on_past_media_it_cannot_decode() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let errors = count_errors(&manager);

    let live_source = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    let keyframe_requests = count_keyframe_requests(&live_source);
    let push_undecodable_keyframe = || {
        live_source.push_video_frame(
            CodecID::VP8,
            FrameFlags::Keyframe,
            MonotonicTime::now(),
            undecodable_vp8_keyframe(),
        );
    };
    push_undecodable_keyframe();

    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.video_tracks().is_empty(), "Expected a video track");
    let handle = manager.reserve_video_sink_handle(&manager.video_tracks()[0]);
    PlaybackManager::set_video_sink_ticking(handle, true);
    let mut channel = TestPresentationChannel::create(&event_loop);
    channel.client.create_edge(handle).unwrap();
    assert!(
        channel.spin_until(
            |channel| channel.ready_sinks.contains_key(&handle),
            Duration::from_seconds(2)
        ),
        "The video edge never became ready"
    );
    manager.start();
    manager.play();

    assert!(channel.spin_until(
        |_| keyframe_requests.load(Ordering::SeqCst) > 0,
        Duration::from_seconds(5)
    ));
    push_undecodable_keyframe();
    let requests_after_the_first = keyframe_requests.load(Ordering::SeqCst);
    assert!(channel.spin_until(
        |_| keyframe_requests.load(Ordering::SeqCst) > requests_after_the_first,
        Duration::from_seconds(5)
    ));
    assert_eq!(errors.get(), 0);
    assert_eq!(manager.state(), PlaybackState::Playing);

    channel.server.shutdown();
    live_source.end();
}

// A live track that has shown a frame goes on past media it can't decode as well, showing the frame it has until the
// next keyframe replaces it.
#[test]
fn a_live_track_that_has_shown_a_frame_goes_on_past_media_it_cannot_decode() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let errors = count_errors(&manager);

    let file_demuxer = create_test_demuxer(&load_test_file("vp9_in_webm.webm"));
    let file_track = file_demuxer.get_tracks_for_type(TrackType::Video).unwrap()[0].clone();
    let mut file_reader = file_demuxer.create_context_for_track(&file_track).unwrap();
    let keyframe = file_reader.get_next_sample_for_track().unwrap();
    assert!(keyframe.is_keyframe());
    let keyframe_data: Arc<[u8]> = Arc::from(keyframe.data());

    let live_source = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    let keyframe_requests = count_keyframe_requests(&live_source);
    let push_keyframe = {
        let live_source = live_source.clone();
        move || {
            live_source.push_video_frame(
                CodecID::VP9,
                FrameFlags::Keyframe,
                MonotonicTime::now(),
                Box::from(&*keyframe_data),
            );
        }
    };
    let push_undecodable_keyframe = || {
        live_source.push_video_frame(
            CodecID::VP9,
            FrameFlags::Keyframe,
            MonotonicTime::now(),
            Box::new([0xffu8; 64]),
        );
    };
    // Like a live source, this gives frames as time goes on.
    let feeding = Arc::new(AtomicBool::new(true));
    let feed = {
        let feeding = feeding.clone();
        let push_keyframe = push_keyframe.clone();
        Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(50), move || {
            if feeding.load(Ordering::SeqCst) {
                push_keyframe();
            }
        })
    };
    push_keyframe();
    feed.start();

    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.video_tracks().is_empty(), "Expected a video track");
    let handle = manager.reserve_video_sink_handle(&manager.video_tracks()[0]);
    PlaybackManager::set_video_sink_ticking(handle, true);
    let mut channel = TestPresentationChannel::create(&event_loop);
    channel.client.create_edge(handle).unwrap();
    assert!(
        channel.spin_until(
            |channel| channel.ready_sinks.contains_key(&handle),
            Duration::from_seconds(2)
        ),
        "The video edge never became ready"
    );
    let sink = channel.ready_sinks[&handle].clone();
    assert!(channel.spin_until(|_| sink.is_ticking(), Duration::from_seconds(2)));
    manager.start();
    manager.play();
    let shown_frame = || {
        let _ = sink.update(MonotonicTime::now());
        sink.current_frame()
    };

    assert!(channel.spin_until(|_| shown_frame().is_some(), Duration::from_seconds(5)));
    feeding.store(false, Ordering::SeqCst);
    let requests_before = keyframe_requests.load(Ordering::SeqCst);
    push_undecodable_keyframe();
    assert!(channel.spin_until(
        |_| keyframe_requests.load(Ordering::SeqCst) > requests_before,
        Duration::from_seconds(5)
    ));
    channel.spin_until(|_| false, Duration::from_milliseconds(300));
    let frame_while_waiting = shown_frame().expect("The frame shown was lost while waiting for a keyframe");

    feeding.store(true, Ordering::SeqCst);
    assert!(channel.spin_until(
        |_| shown_frame().is_some_and(|frame| frame.timestamp() > frame_while_waiting.timestamp()),
        Duration::from_seconds(5)
    ));
    assert_eq!(errors.get(), 0);
    assert_eq!(manager.state(), PlaybackState::Playing);

    channel.server.shutdown();
    live_source.end();
}

static DECODERS_CREATED: AtomicUsize = AtomicUsize::new(0);
static FRAMES_RECEIVED: AtomicUsize = AtomicUsize::new(0);
static FAILURES_REPORTED: AtomicUsize = AtomicUsize::new(0);
static FAILURE_BURSTS: AtomicUsize = AtomicUsize::new(0);
static FAILURES_ARE_OUT_OF_MEMORY: AtomicBool = AtomicBool::new(false);

// Decodes keyframes and fails every other frame once, as a decoder does when given frames whose references it lacks.
struct DecoderFailingInterFrames {
    inner: Box<dyn VideoDecoder>,
    failure_is_pending: bool,
    failed_since_keyframe: bool,
}

impl DecoderFailingInterFrames {
    fn registrations() -> &'static [VideoDecoderRegistration] {
        static REGISTRATIONS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
            capabilities: |_| {
                Some(DecoderCapabilities {
                    smooth: true,
                    power_efficient: true,
                })
            },
            create: |codec_id, codec_initialization_data| {
                DECODERS_CREATED.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(DecoderFailingInterFrames {
                    inner: ffmpeg_video_decoders()[0].create(codec_id, codec_initialization_data)?,
                    failure_is_pending: false,
                    failed_since_keyframe: false,
                }))
            },
        }];
        &REGISTRATIONS
    }
}

impl VideoDecoder for DecoderFailingInterFrames {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.inner.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.inner.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.failure_is_pending || self.inner.has_any_decode_in_progress()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        FRAMES_RECEIVED.fetch_add(1, Ordering::SeqCst);
        if !coded_frame.is_keyframe() {
            self.failure_is_pending = true;
            return Ok(());
        }
        self.failed_since_keyframe = false;
        self.inner.receive_coded_data(coded_frame, intent)
    }

    fn signal_end_of_stream(&mut self) {
        self.inner.signal_end_of_stream();
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        if std::mem::take(&mut self.failure_is_pending) {
            FAILURES_REPORTED.fetch_add(1, Ordering::SeqCst);
            if !std::mem::replace(&mut self.failed_since_keyframe, true) {
                FAILURE_BURSTS.fetch_add(1, Ordering::SeqCst);
            }
            let mut category = DecoderErrorCategory::Corrupted;
            if FAILURES_ARE_OUT_OF_MEMORY.load(Ordering::SeqCst) {
                category = DecoderErrorCategory::Memory;
            }
            return Err(DecoderError::with_description(
                category,
                "This decoder fails every frame that isn't a keyframe",
            ));
        }
        self.inner.take_next_output(container_color_metadata, target)
    }

    fn flush(&mut self) {
        self.failure_is_pending = false;
        self.inner.flush();
    }

    fn name(&self) -> String {
        "DecoderFailingInterFrames".to_string()
    }
}

// A live track goes on decoding with the same decoder past frames that fail, showing each keyframe. Each failure asks
// the source for a keyframe, unless an earlier request is still waiting to go out.
#[test]
fn a_live_track_shows_its_keyframes_when_its_other_frames_fail_to_decode() {
    play_a_live_track_whose_inter_frames_fail(false);
}

// A decoder that fails other than on one frame is replaced at the next keyframe, without the frames it can't decode.
#[test]
fn a_live_track_starts_a_new_decoder_at_each_keyframe_when_its_decoder_fails() {
    play_a_live_track_whose_inter_frames_fail(true);
}

fn play_a_live_track_whose_inter_frames_fail(failures_are_out_of_memory: bool) {
    let _installed_decoders = install_decoders();
    FAILURES_ARE_OUT_OF_MEMORY.store(failures_are_out_of_memory, Ordering::SeqCst);
    install_video_decoders(vec![VideoDecoderSet::Registrations(
        DecoderFailingInterFrames::registrations(),
    )]);
    DECODERS_CREATED.store(0, Ordering::SeqCst);
    FRAMES_RECEIVED.store(0, Ordering::SeqCst);
    FAILURES_REPORTED.store(0, Ordering::SeqCst);
    FAILURE_BURSTS.store(0, Ordering::SeqCst);
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Live);
    let errors = count_errors(&manager);

    let file_demuxer = create_test_demuxer(&load_test_file("vp9_in_webm.webm"));
    let file_track = file_demuxer.get_tracks_for_type(TrackType::Video).unwrap()[0].clone();
    let mut file_reader = file_demuxer.create_context_for_track(&file_track).unwrap();
    let keyframe = file_reader.get_next_sample_for_track().unwrap();
    assert!(keyframe.is_keyframe());
    let inter_frame = file_reader.get_next_sample_for_track().unwrap();
    assert!(!inter_frame.is_keyframe());
    let keyframe_data: Arc<[u8]> = Arc::from(keyframe.data());
    let inter_frame_data: Arc<[u8]> = Arc::from(inter_frame.data());

    let live_source = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    let keyframe_requests = count_keyframe_requests(&live_source);
    // Like a live source, this gives frames as time goes on, with a keyframe every half second.
    const FRAMES_PER_KEYFRAME: usize = 15;
    let frames_pushed = Arc::new(AtomicUsize::new(0));
    let push_frame = {
        let live_source = live_source.clone();
        let frames_pushed = frames_pushed.clone();
        move || {
            let frame_index = frames_pushed.fetch_add(1, Ordering::SeqCst);
            if frame_index.is_multiple_of(FRAMES_PER_KEYFRAME) {
                live_source.push_video_frame(
                    CodecID::VP9,
                    FrameFlags::Keyframe,
                    MonotonicTime::now(),
                    Box::from(&*keyframe_data),
                );
                return;
            }
            live_source.push_video_frame(
                CodecID::VP9,
                FrameFlags::None,
                MonotonicTime::now(),
                Box::from(&*inter_frame_data),
            );
        }
    };
    push_frame();
    let feed = Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(33), push_frame);
    feed.start();

    let (source_added, promise) = resolution_flag();
    manager.add_live_source(&live_source, promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    assert!(!manager.video_tracks().is_empty(), "Expected a video track");
    let handle = manager.reserve_video_sink_handle(&manager.video_tracks()[0]);
    PlaybackManager::set_video_sink_ticking(handle, true);
    let mut channel = TestPresentationChannel::create(&event_loop);
    channel.client.create_edge(handle).unwrap();
    assert!(
        channel.spin_until(
            |channel| channel.ready_sinks.contains_key(&handle),
            Duration::from_seconds(2)
        ),
        "The video edge never became ready"
    );
    let sink = channel.ready_sinks[&handle].clone();
    assert!(channel.spin_until(|_| sink.is_ticking(), Duration::from_seconds(2)));
    manager.start();
    manager.play();

    let mut shown_frame_timestamps: Vec<Duration> = Vec::new();
    channel.spin_until(
        |_| {
            let _ = sink.update(MonotonicTime::now());
            if let Some(frame) = sink.current_frame()
                && shown_frame_timestamps.last() != Some(&frame.timestamp())
            {
                shown_frame_timestamps.push(frame.timestamp());
            }
            false
        },
        Duration::from_seconds(2),
    );
    feed.stop();
    // The requests for the failures so far go out once the event loop runs.
    let keyframe_requests_cover_failure_bursts = channel.spin_until(
        |_| keyframe_requests.load(Ordering::SeqCst) >= FAILURE_BURSTS.load(Ordering::SeqCst),
        Duration::from_seconds(1),
    );
    let keyframe_requests = keyframe_requests.load(Ordering::SeqCst);

    let frames_pushed = frames_pushed.load(Ordering::SeqCst);
    let keyframes_pushed = frames_pushed.div_ceil(FRAMES_PER_KEYFRAME);
    if failures_are_out_of_memory {
        assert!(DECODERS_CREATED.load(Ordering::SeqCst) >= 2);
    } else {
        assert_eq!(DECODERS_CREATED.load(Ordering::SeqCst), 1);
    }
    // Each frame is decoded once, so each inter frame fails at most once. Only starting the playback may have the first
    // group of pictures given again.
    let frames_received = FRAMES_RECEIVED.load(Ordering::SeqCst);
    assert!(
        frames_received <= frames_pushed + FRAMES_PER_KEYFRAME,
        "{frames_received} frames were decoded of {frames_pushed} pushed"
    );
    assert!(
        failures_are_out_of_memory || frames_received >= frames_pushed / 2,
        "Only {frames_received} frames were decoded of {frames_pushed} pushed"
    );
    let failures_reported = FAILURES_REPORTED.load(Ordering::SeqCst);
    assert!(
        failures_reported <= frames_pushed - keyframes_pushed,
        "{failures_reported} failures were reported for {frames_pushed} frames"
    );
    assert!(
        shown_frame_timestamps.len() >= 2,
        "Only {} of {} keyframes were shown",
        shown_frame_timestamps.len(),
        keyframes_pushed
    );
    let failure_bursts = FAILURE_BURSTS.load(Ordering::SeqCst);
    assert!(failure_bursts >= 1, "No frame failed");
    assert!(
        keyframe_requests_cover_failure_bursts,
        "{keyframe_requests} keyframe requests were made for {failure_bursts} bursts of failures"
    );
    // Besides the requests for failures, only starting the playback may make the demuxer ask for a keyframe.
    assert!(
        keyframe_requests <= failures_reported + 1,
        "{keyframe_requests} keyframe requests were made for {failures_reported} failures"
    );
    assert_eq!(errors.get(), 0);
    assert_eq!(manager.state(), PlaybackState::Playing);

    channel.server.shutdown();
    live_source.end();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostEvent {
    StateChange(PlaybackStateSnapshot),
    SettledChange(PlaybackStateSnapshot),
    SeekDecided(SeekDecision),
}

fn record_host_events(manager: &PlaybackManager) -> Rc<RefCell<Vec<HostEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = events.clone();
        manager.set_on_playback_state_change(Some(Box::new(move |snapshot| {
            events.borrow_mut().push(HostEvent::StateChange(snapshot));
        })));
    }
    {
        let events = events.clone();
        manager.set_on_playback_state_settled_change(Some(Box::new(move |snapshot| {
            events.borrow_mut().push(HostEvent::SettledChange(snapshot));
        })));
    }
    events
}

fn states_of(events: &[HostEvent]) -> Vec<PlaybackState> {
    events
        .iter()
        .filter_map(|event| match event {
            HostEvent::StateChange(snapshot) => Some(snapshot.state),
            _ => None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeEvent {
    Seek(InvalidateHeldData),
    Ticking(bool),
    ClockResumed,
    TimeReader,
}

// A video edge whose far end is the test, which reports the sink's statuses itself and sees what the edge transmits.
struct ScriptedVideoEdge {
    pump: Arc<RemoteVideoSink>,
    events: Arc<Mutex<Vec<EdgeEvent>>>,
}

impl ScriptedVideoEdge {
    fn attach(handle: VideoSinkHandle) -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let record = |event: EdgeEvent| {
            let events = events.clone();
            move || events.lock().unwrap().push(event)
        };
        let delegates = Delegates {
            send_frame: Box::new(|_| {}),
            send_status: Box::new(|_, _, _| {}),
            notify_clock_resumed: Box::new(record(EdgeEvent::ClockResumed)),
            transmit_seek: {
                let events = events.clone();
                Box::new(move |invalidate_held_data| {
                    events.lock().unwrap().push(EdgeEvent::Seek(invalidate_held_data));
                })
            },
            transmit_time_reader: {
                let record = record(EdgeEvent::TimeReader);
                Box::new(move |_| record())
            },
            transmit_ticking: {
                let events = events.clone();
                Box::new(move |ticking| events.lock().unwrap().push(EdgeEvent::Ticking(ticking)))
            },
        };
        let edge = PlaybackManagerVideoEdgeRegistry
            .create_video_edge(handle, delegates)
            .unwrap();
        PlaybackManagerVideoEdgeRegistry.attach_video_edge(handle, &edge.sink);
        Self {
            pump: edge.sink,
            events,
        }
    }

    fn report(&self, status: PipelineStatus) {
        self.report_at(status, 0);
    }

    fn report_at(&self, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        self.pump.report_remote_status(status, checkpoint);
    }

    fn take_events(&self) -> Vec<EdgeEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    fn seek_count(&self) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, EdgeEvent::Seek(_)))
            .count()
    }
}

const VIDEO_ONLY_FILE: &str = "av1_in_webm.webm";

// A playback of a file with one video track, which the test enables or not. Its producer is never started, so nothing
// is decoded, and only the statuses the test reports through the edge reach the manager.
struct VideoPlayback {
    event_loop: Arc<ManuallyPumpedEventLoop>,
    manager: PlaybackManager,
    added_tracks: AddedTracks,
    track: Track,
}

impl VideoPlayback {
    fn create() -> Self {
        Self::create_with_audio_output_factory(AudioOutputFactory::create_null())
    }

    fn create_with_audio_output_factory(audio_output_factory: Arc<AudioOutputFactory>) -> Self {
        let event_loop = ManuallyPumpedEventLoop::create();
        let manager = PlaybackManager::create(event_loop.handle(), audio_output_factory, PlaybackMode::Default);
        let added_tracks = Rc::new(RefCell::new(None));
        {
            let added_tracks = added_tracks.clone();
            add_stream(
                &manager,
                &load_test_file(VIDEO_ONLY_FILE),
                Box::new(move |result| *added_tracks.borrow_mut() = Some(result.unwrap())),
            );
        }
        assert!(event_loop.pump_until(|| added_tracks.borrow().is_some(), Duration::from_seconds(2)));
        let added_tracks = added_tracks.borrow_mut().take().unwrap();
        assert_eq!(added_tracks.video_tracks.len(), 1);
        assert!(manager.audio_tracks().is_empty());
        let track = added_tracks.video_tracks[0].clone();
        Self {
            event_loop,
            manager,
            added_tracks,
            track,
        }
    }

    fn create_with_edge(ticking: bool) -> (Self, VideoSinkHandle, ScriptedVideoEdge) {
        let playback = Self::create();
        let handle = playback.manager.reserve_video_sink_handle(&playback.track);
        PlaybackManager::set_video_sink_ticking(handle, ticking);
        let edge = ScriptedVideoEdge::attach(handle);
        (playback, handle, edge)
    }

    fn pump(&self) {
        self.event_loop.pump();
    }

    // A seek with no track enabled ends playback once its deferred update runs.
    fn end_with_nothing_enabled(&self) {
        self.manager.start();
        self.manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
        assert_eq!(self.manager.state(), PlaybackState::Seeking);
        assert!(self.event_loop.pump_until(
            || self.manager.state() == PlaybackState::Ended,
            Duration::from_seconds(2)
        ));
    }
}

impl Drop for VideoPlayback {
    fn drop(&mut self) {
        self.manager.set_on_playback_state_change(None);
        self.manager.set_on_playback_state_settled_change(None);
    }
}

// Starting reports no data, and holds until the pipeline has data and the owner has started playback, in either order.
#[test]
fn starting_holds_until_there_is_data_and_playback_has_started() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    assert_eq!(manager.state(), PlaybackState::Starting);
    assert_eq!(manager.available_data(), AvailableData::None);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Starting);
    assert_eq!(manager.available_data(), AvailableData::None);
    manager.start();
    assert_eq!(manager.state(), PlaybackState::Paused);

    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    assert_eq!(manager.state(), PlaybackState::Starting);
    edge.report(PipelineStatus::Pending);
    assert_eq!(manager.state(), PlaybackState::Starting);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);
}

// A seek before playback starts is decided before the state changes, and resolves without waiting for start().
#[test]
fn a_seek_out_of_starting_does_not_wait_for_playback_to_start() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    let events = record_host_events(manager);
    let record_decision = |decision| events.borrow_mut().push(HostEvent::SeekDecided(decision));
    manager.seek(Duration::zero(), SeekMode::Accurate, record_decision);
    let recorded = events.borrow().clone();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0], HostEvent::SeekDecided(SeekDecision::Seek));
    assert_eq!(states_of(&recorded), [PlaybackState::Seeking]);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);
}

// The pipeline update after a seek is deferred, so even a seek that nothing has to resolve does not resolve within
// seek().
#[test]
fn a_seek_never_resolves_before_seek_returns() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    playback.manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert_eq!(playback.manager.state(), PlaybackState::Seeking);
    playback.pump();
    assert_eq!(playback.manager.state(), PlaybackState::Ended);
}

#[test]
fn seek_targets_are_clamped_and_fast_seeks_land_on_the_attached_sinks_targets() {
    let _installed_decoders = install_decoders();
    let (playback, _, _edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    let duration = manager.duration();
    assert!(duration > Duration::zero());

    manager.seek(duration + Duration::from_seconds(10), SeekMode::Accurate, |_| {});
    assert_eq!(manager.current_time(), duration);
    manager.seek(Duration::from_seconds(-10), SeekMode::Accurate, |_| {});
    assert_eq!(manager.current_time(), manager.earliest_possible_position());

    let current_time = manager.current_time();
    manager.seek(current_time, SeekMode::ApproximateForSpeed, |_| {});
    assert_eq!(manager.current_time(), current_time);

    let target = duration.scaled_by(1, 2);
    let expected =
        playback
            .added_tracks
            .demuxer
            .select_fast_seek_target_for_track(&playback.track, target, SeekMode::FastAfter);
    manager.seek(target, SeekMode::ApproximateForSpeed, |_| {});
    assert_eq!(manager.current_time(), expected);
    let expected = playback.added_tracks.demuxer.select_fast_seek_target_for_track(
        &playback.track,
        Duration::zero(),
        SeekMode::FastBefore,
    );
    manager.seek(Duration::zero(), SeekMode::ApproximateForSpeed, |_| {});
    assert_eq!(manager.current_time(), expected);
}

// With an unbounded duration and nothing buffered, nothing is seekable, so the seek is skipped and nothing changes.
#[test]
fn a_seek_with_nothing_seekable_is_skipped() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    manager.set_duration(Duration::max());
    let events = record_host_events(manager);
    let record_decision = |decision| events.borrow_mut().push(HostEvent::SeekDecided(decision));
    manager.seek(Duration::zero(), SeekMode::Accurate, record_decision);
    assert_eq!(*events.borrow(), [HostEvent::SeekDecided(SeekDecision::Skip)]);
    assert_eq!(manager.state(), PlaybackState::Starting);
    playback.pump();
    assert_eq!(manager.state(), PlaybackState::Starting);
}

// Seeking while seeking starts the seek over at the new target with no state change, and a seek to where playback
// already is still reaches the sinks.
#[test]
fn seeks_while_seeking_begin_again_without_a_state_change() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);
    let events = record_host_events(manager);
    let record_decision = |decision| events.borrow_mut().push(HostEvent::SeekDecided(decision));
    let seeks_before = edge.seek_count();

    manager.seek(Duration::from_milliseconds(100), SeekMode::Accurate, record_decision);
    assert_eq!(states_of(&events.borrow()), [PlaybackState::Seeking]);
    assert_eq!(edge.seek_count(), seeks_before + 1);
    manager.seek(Duration::from_milliseconds(200), SeekMode::Accurate, record_decision);
    assert_eq!(states_of(&events.borrow()), [PlaybackState::Seeking]);
    assert_eq!(edge.seek_count(), seeks_before + 2);
    assert_eq!(manager.current_time(), Duration::from_milliseconds(200));
    manager.seek(Duration::from_milliseconds(200), SeekMode::Accurate, record_decision);
    assert_eq!(edge.seek_count(), seeks_before + 3);
    let decisions = events
        .borrow()
        .iter()
        .filter(|event| **event == HostEvent::SeekDecided(SeekDecision::Seek))
        .count();
    assert_eq!(decisions, 3);

    edge.report(PipelineStatus::HaveData);
    assert_eq!(
        states_of(&events.borrow()),
        [PlaybackState::Seeking, PlaybackState::Paused]
    );
}

fn start_playing(edge: &ScriptedVideoEdge, manager: &PlaybackManager) {
    manager.start();
    manager.play();
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Playing);
}

// Only a Blocked pipeline buffers, and buffering lasts until data arrives, not merely until the pipeline stops being
// blocked.
#[test]
fn buffering_is_entered_when_blocked_and_left_once_data_arrives() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    start_playing(&edge, manager);

    edge.report(PipelineStatus::Pending);
    assert_eq!(manager.state(), PlaybackState::Playing);
    edge.report(PipelineStatus::Blocked);
    assert_eq!(manager.state(), PlaybackState::Buffering);
    assert!(manager.is_playing());
    edge.report(PipelineStatus::Pending);
    assert_eq!(manager.state(), PlaybackState::Buffering);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Playing);
}

// Paused playback whose pipeline has suspended is Suspended, and plays again through a seek to where it is, which the
// owner is not told of as a seek.
#[test]
fn suspended_playback_plays_again_through_a_seek_to_its_position() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);
    edge.report(PipelineStatus::Suspended);
    assert_eq!(manager.state(), PlaybackState::Suspended);

    let events = record_host_events(manager);
    let record_decision = |decision| events.borrow_mut().push(HostEvent::SeekDecided(decision));
    let seeks_before = edge.seek_count();
    manager.play();
    let recorded = events.borrow().clone();
    assert_eq!(recorded.len(), 1);
    let HostEvent::StateChange(snapshot) = recorded[0] else {
        panic!("Expected a state change, got {:?}", recorded[0]);
    };
    assert_eq!(snapshot.state, PlaybackState::Seeking);
    assert!(snapshot.is_playing);
    assert_eq!(edge.seek_count(), seeks_before + 1);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Playing);

    // A paused seek that the suspended pipeline resolves leaves playback suspended rather than paused.
    manager.pause();
    manager.seek(Duration::zero(), SeekMode::Accurate, record_decision);
    edge.report(PipelineStatus::Suspended);
    assert_eq!(manager.state(), PlaybackState::Suspended);
}

fn verified_end_time(playback: &VideoPlayback) -> Duration {
    assert!(playback.event_loop.pump_until(
        || playback.added_tracks.demuxer.scan_state().reached_end_of_stream,
        Duration::from_seconds(5)
    ));
    let scan_state = playback.added_tracks.demuxer.scan_state();
    scan_state.combined_scan_state(&|_| true).time_ranges.highest_end_time()
}

// A track whose sink is not ticked ends by the time its source verifiably ends, which a timer waits for while playing.
// The timer stops while the rate is zero.
#[test]
fn an_unticked_track_ends_at_its_verified_end_time() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(false);
    let manager = &playback.manager;
    let end_time = verified_end_time(&playback);
    manager.start();
    manager.seek(end_time - Duration::from_milliseconds(150), SeekMode::Accurate, |_| {});
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);

    manager.set_playback_rate(0.0);
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Playing);
    playback
        .event_loop
        .pump_until(|| false, Duration::from_milliseconds(300));
    assert_eq!(manager.state(), PlaybackState::Playing);

    manager.set_playback_rate(1.0);
    assert!(
        playback
            .event_loop
            .pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2))
    );
    assert_eq!(manager.current_time(), manager.duration());
}

// A duration from the owner that is before the end of the track's last frame ends the track when playback reaches it.
#[test]
fn an_unticked_track_ends_at_a_duration_before_its_verified_end_time() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(false);
    let manager = &playback.manager;
    let end_time = verified_end_time(&playback);
    let duration = end_time - Duration::from_milliseconds(20);
    manager.set_duration(duration);
    manager.start();
    manager.seek(duration - Duration::from_milliseconds(100), SeekMode::Accurate, |_| {});
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);

    manager.play();
    assert_eq!(manager.state(), PlaybackState::Playing);
    assert!(
        playback
            .event_loop
            .pump_until(|| manager.state() == PlaybackState::Ended, Duration::from_seconds(2))
    );
    assert_eq!(manager.current_time(), duration);
}

// A status the sink can no longer change keeps the end of the track to the sink, so no timer ends playback early.
#[test]
fn an_unticked_track_whose_sink_reports_an_error_does_not_end() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(false);
    let manager = &playback.manager;
    let end_time = verified_end_time(&playback);
    manager.start();
    manager.seek(end_time - Duration::from_milliseconds(50), SeekMode::Accurate, |_| {});
    edge.report(PipelineStatus::HaveData);
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Playing);
    edge.report(PipelineStatus::Error);
    playback
        .event_loop
        .pump_until(|| false, Duration::from_milliseconds(200));
    assert_eq!(manager.state(), PlaybackState::Playing);
}

// Video sinks hear of the clock resuming when the rate leaves zero during playback, and only then.
#[test]
fn video_sinks_hear_of_the_clock_resuming_when_the_rate_leaves_zero_while_playing() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    start_playing(&edge, manager);
    edge.take_events();

    manager.set_playback_rate(0.0);
    assert!(!edge.take_events().contains(&EdgeEvent::ClockResumed));
    manager.set_playback_rate(1.0);
    assert_eq!(edge.take_events(), [EdgeEvent::ClockResumed]);
    manager.set_playback_rate(2.0);
    assert!(edge.take_events().is_empty());

    manager.pause();
    manager.set_playback_rate(0.0);
    manager.set_playback_rate(1.0);
    assert!(!edge.take_events().contains(&EdgeEvent::ClockResumed));
}

// Video sinks do not hear of the clock resuming while playback is starting, because the clock is paused until Playing.
#[test]
fn video_sinks_do_not_hear_of_the_clock_resuming_while_playback_is_starting() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Starting);
    edge.take_events();

    manager.set_playback_rate(0.0);
    manager.set_playback_rate(1.0);
    assert!(!edge.take_events().contains(&EdgeEvent::ClockResumed));

    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Playing);
    assert!(edge.take_events().contains(&EdgeEvent::ClockResumed));
}

// The settled flag is computed before the handler runs, so the state change that settles playback carries it, and the
// change of the flag is dispatched after it.
#[test]
fn the_state_change_that_settles_playback_carries_the_settled_flag() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    assert!(!manager.playback_state_is_settled());

    let events = record_host_events(manager);
    edge.report(PipelineStatus::HaveData);
    let recorded = events.borrow().clone();
    assert_eq!(recorded.len(), 2);
    let HostEvent::StateChange(state_change) = recorded[0] else {
        panic!("Expected a state change, got {:?}", recorded[0]);
    };
    assert_eq!(state_change.state, PlaybackState::Paused);
    assert!(state_change.playback_state_is_settled);
    let HostEvent::SettledChange(settled_change) = recorded[1] else {
        panic!("Expected a settled change, got {:?}", recorded[1]);
    };
    assert!(settled_change.playback_state_is_settled);

    manager.update_whether_playback_state_is_settled();
    assert_eq!(events.borrow().len(), 2);
    edge.report(PipelineStatus::Pending);
    assert!(!manager.playback_state_is_settled());
    assert_eq!(events.borrow().len(), 3);
}

// A video track counts as enabled by its reserved handle for the combined status and buffered ranges, but by its
// attached sink for track_is_enabled().
#[test]
fn a_reserved_handle_enables_a_track_before_its_sink_is_attached() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    verified_end_time(&playback);
    assert!(manager.buffered_time_ranges().time_ranges.is_empty());
    let handle = manager.reserve_video_sink_handle(&playback.track);
    assert!(!manager.track_is_enabled(&playback.track));
    assert!(!manager.buffered_time_ranges().time_ranges.is_empty());
    manager.start();
    assert_eq!(manager.state(), PlaybackState::Starting);

    PlaybackManager::set_video_sink_ticking(handle, true);
    let edge = ScriptedVideoEdge::attach(handle);
    assert!(manager.track_is_enabled(&playback.track));
    assert_eq!(edge.take_events(), [EdgeEvent::Ticking(true)]);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);

    // A replaced edge keeps the old sink's status until the new one reports, and releasing the old one changes nothing.
    let replacement = ScriptedVideoEdge::attach(handle);
    assert_eq!(replacement.take_events(), [EdgeEvent::Ticking(true)]);
    PlaybackManagerVideoEdgeRegistry.release_video_edge(handle, &edge.pump);
    assert!(manager.track_is_enabled(&playback.track));
    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert_eq!(edge.seek_count(), 0);
    assert_eq!(replacement.seek_count(), 1);

    PlaybackManagerVideoEdgeRegistry.release_video_edge(handle, &replacement.pump);
    assert!(!manager.track_is_enabled(&playback.track));
}

#[test]
fn disabling_a_handle_of_another_manager_leaves_it_registered() {
    let _installed_decoders = install_decoders();
    let (playback, handle, edge) = VideoPlayback::create_with_edge(false);
    assert_eq!(edge.take_events(), [EdgeEvent::Ticking(false)]);

    let other_playback = VideoPlayback::create();
    other_playback.manager.disable_video_sink_by_handle(handle);
    PlaybackManager::set_video_sink_ticking(handle, true);
    assert_eq!(edge.take_events(), [EdgeEvent::Ticking(true)]);
    assert!(playback.manager.track_is_enabled(&playback.track));
}

#[test]
fn a_track_enabled_again_waits_for_its_new_sink_to_have_data() {
    let _installed_decoders = install_decoders();
    let (playback, handle, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);

    manager.disable_video_sink_by_handle(handle);
    let handle = manager.reserve_video_sink_handle(&playback.track);
    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    playback.pump();
    assert_eq!(manager.state(), PlaybackState::Seeking);

    PlaybackManager::set_video_sink_ticking(handle, true);
    let edge = ScriptedVideoEdge::attach(handle);
    edge.report(PipelineStatus::HaveData);
    assert_eq!(manager.state(), PlaybackState::Paused);
}

// An owner that has not observed the end has a track change resume playback as if it never ended.
#[test]
fn a_track_enabled_in_ended_playback_resumes_it_for_an_owner_that_did_not_see_the_end() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    manager.play();
    playback.end_with_nothing_enabled();
    assert_eq!(manager.current_time(), manager.duration());

    manager.reserve_owner_video_sink_handle(&playback.track, allocate_video_sink_handle(), ResumeEndedPlayback::Yes);
    assert_eq!(manager.state(), PlaybackState::Playing);
}

// An owner that has observed the end has a track change move the pipeline to the end, once, and a later resumption
// seeks back to where playback was.
#[test]
fn a_track_enabled_in_ended_playback_moves_the_pipeline_to_the_end() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    manager.play();
    playback.end_with_nothing_enabled();
    assert_eq!(manager.time_reader().current_time(), Duration::zero());

    let handle = manager.reserve_video_sink_handle(&playback.track);
    assert_eq!(manager.state(), PlaybackState::Ended);
    assert_eq!(manager.time_reader().current_time(), manager.duration());

    manager.disable_video_sink_by_handle(handle);
    manager.reserve_owner_video_sink_handle(&playback.track, allocate_video_sink_handle(), ResumeEndedPlayback::Yes);
    assert_eq!(manager.state(), PlaybackState::Seeking);
    assert!(manager.is_playing());
    assert_eq!(manager.current_time(), Duration::zero());
}

// Ended playback remembers whether it is to play, and a seek out of it plays or not accordingly.
#[test]
fn ended_playback_remembers_whether_to_play_for_its_next_seek() {
    let _installed_decoders = install_decoders();
    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    manager.play();
    playback.end_with_nothing_enabled();
    manager.pause();
    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert_eq!(manager.state(), PlaybackState::Seeking);
    assert!(!manager.is_playing());

    let playback = VideoPlayback::create();
    let manager = &playback.manager;
    playback.end_with_nothing_enabled();
    manager.play();
    assert_eq!(manager.state(), PlaybackState::Ended);
    manager.seek(Duration::zero(), SeekMode::Accurate, |_| {});
    assert_eq!(manager.state(), PlaybackState::Seeking);
    assert!(manager.is_playing());
}

// An audio output that fails to open as the sink starts disables audio from within start(), and playback goes on by
// the audio tracks' verified end times.
#[test]
fn an_audio_output_that_fails_to_open_disables_audio() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let failing_output_factory = AudioOutputFactory::create(Box::new(|_, _, _, completion| {
        completion(Err(Error::from_string_literal("The output could not be opened")));
    }));
    let manager = PlaybackManager::create(event_loop.handle(), failing_output_factory, PlaybackMode::Default);
    let (source_added, promise) = resolution_flag();
    add_stream(&manager, &load_test_file("Ogg/sine_opus_1005ms.ogg"), promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    let track = manager.audio_tracks()[0].clone();
    manager.enable_an_audio_track(&track, ResumeEndedPlayback::No);
    assert_eq!(manager.state(), PlaybackState::Starting);

    manager.start();
    assert_eq!(manager.state(), PlaybackState::Paused);
    let reports = Rc::new(RefCell::new(Vec::new()));
    {
        let reports = reports.clone();
        manager.set_debug_info_reporter(Some(Box::new(move |info| reports.borrow_mut().push(info))));
    }
    manager.set_debug_info_reporter(None);
    let audio_output = reports.borrow()[0].audio_output.clone().unwrap();
    assert!(audio_output.disabled_reason.is_some());

    manager.disable_an_audio_track(&track);
    assert_eq!(manager.state(), PlaybackState::Ended);
}

// A source with audio that is added during playback starts its audio sink at once, and an output that fails to open
// as it starts leaves playback going without audio.
#[test]
fn an_audio_output_that_fails_to_open_during_playback_disables_audio() {
    let _installed_decoders = install_decoders();
    let failing_output_factory = AudioOutputFactory::create(Box::new(|_, _, _, completion| {
        completion(Err(Error::from_string_literal("The output could not be opened")));
    }));
    let playback = VideoPlayback::create_with_audio_output_factory(failing_output_factory);
    let manager = &playback.manager;
    let handle = manager.reserve_video_sink_handle(&playback.track);
    PlaybackManager::set_video_sink_ticking(handle, true);
    let edge = ScriptedVideoEdge::attach(handle);
    start_playing(&edge, manager);

    let (source_added, promise) = resolution_flag();
    add_stream(manager, &load_test_file("Ogg/sine_opus_1005ms.ogg"), promise);
    assert!(
        playback
            .event_loop
            .pump_until(|| source_added.get(), Duration::from_seconds(2))
    );
    assert_eq!(manager.state(), PlaybackState::Playing);
    assert!(manager.inner.borrow().core.audio_disabled_reason.is_some());
    let time_reader = manager.inner.borrow().core.time_reader.clone();
    assert!(time_reader.time_state(MonotonicTime::now()).is_advancing);
}

// A clock that replaces the playback's clock runs only while playback is playing, not from when the owner asks to play.
#[test]
fn a_clock_set_before_playback_is_playing_waits_for_it() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let manager = create_manager(&event_loop, PlaybackMode::Default);
    let (source_added, promise) = resolution_flag();
    add_stream(&manager, &load_test_file("Ogg/sine_opus_1005ms.ogg"), promise);
    assert!(event_loop.pump_until(|| source_added.get(), Duration::from_seconds(2)));
    let track = manager.audio_tracks()[0].clone();
    manager.play();
    manager.enable_an_audio_track(&track, ResumeEndedPlayback::No);
    let clock_is_advancing = || {
        let time_reader = manager.inner.borrow().core.time_reader.clone();
        time_reader.time_state(MonotonicTime::now()).is_advancing
    };

    manager
        .inner
        .borrow_mut()
        .handle_audio_output_error(Error::from_string_literal("The output could not be opened"));
    assert_eq!(manager.state(), PlaybackState::Starting);
    assert!(manager.is_playing());
    assert!(!clock_is_advancing());

    manager.start();
    assert_eq!(manager.state(), PlaybackState::Playing);
    assert!(clock_is_advancing());
}

// A checkpoint taken when a read unblocks leaves playback unsettled while a waiting sink has yet to report past it. A
// sink with data to present is never behind.
#[test]
fn a_waiting_sink_behind_the_latest_checkpoint_unsettles_playback() {
    let _installed_decoders = install_decoders();
    let (playback, _, edge) = VideoPlayback::create_with_edge(true);
    let manager = &playback.manager;
    manager.start();
    edge.report_at(PipelineStatus::Blocked, 0);
    assert!(manager.playback_state_is_settled());

    let events = record_host_events(manager);
    manager
        .inner
        .borrow()
        .core
        .latest_checkpoint
        .fetch_add(1, Ordering::Relaxed);
    manager.update_whether_playback_state_is_settled();
    assert!(!manager.playback_state_is_settled());
    let recorded = events.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert!(matches!(recorded[0], HostEvent::SettledChange(snapshot) if !snapshot.playback_state_is_settled));

    edge.report_at(PipelineStatus::Blocked, 1);
    assert!(manager.playback_state_is_settled());
    manager
        .inner
        .borrow()
        .core
        .latest_checkpoint
        .fetch_add(1, Ordering::Relaxed);
    edge.report_at(PipelineStatus::HaveData, 1);
    assert!(manager.playback_state_is_settled());
    edge.report_at(PipelineStatus::Pending, 2);
    assert!(!manager.playback_state_is_settled());
}
