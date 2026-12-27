/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoder_registrations::raw_video_decoders;
use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::registry::install_video_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::live_demuxer::LiveDemuxer;
use crate::tests::streams::load_test_file;
use crate::tests::withholding_video_decoder::{WithheldOutputs, WithholdingVideoDecoder};
use crate::tests::*;
use ak::ScopeGuard;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libipc_rust::wire::Utf16String;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::demuxer::ScanStateChangeHandler;
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::media_stream::{MediaStream, ReadBlockedChangeHandler};
use libmedia_rust::media_time::MediaTimeProgression;
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder_registry::{VideoDecoderRegistration, VideoDecoderSet};
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
#[cfg(cpp_media_libraries)]
use libmediadecoders_rust::decoder_registrations::ffmpeg_video_decoders;
#[cfg(cpp_media_libraries)]
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::sync::Weak;
use std::sync::atomic::AtomicUsize;
use std::thread::JoinHandle;

struct TestRandom {
    state: u32,
}

impl TestRandom {
    fn new() -> Self {
        Self {
            state: (MonotonicTime::now().nanoseconds() as u32) | 1,
        }
    }

    fn get_random_uniform(&mut self, bound: u32) -> u32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        self.state % bound
    }
}

fn restore_test_video_decoders() {
    install_video_decoders(vec![
        VideoDecoderSet::Registrations(WithholdingVideoDecoder::registrations()),
        #[cfg(cpp_media_libraries)]
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);
}

// The installed decoders belong to the process, so each test holds this for as long as it runs.
fn install_test_video_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    #[cfg(cpp_media_libraries)]
    load_bundled_ffmpeg().unwrap();
    restore_test_video_decoders();
    installed_decoders
}

struct BlockingDemuxerState {
    samples_served: usize,
    blocks_reads: bool,
    reads_are_aborted: bool,
    blocked_samples_are_permanently_unavailable: bool,
    read_is_blocked: bool,
    read_blocked_change_handler: Option<ReadBlockedChangeHandler>,
}

// Serves a number of a demuxer's samples and then blocks every read until it is aborted, like a stream that has run
// out of data to read.
struct BlockingDemuxer {
    weak_self: Weak<BlockingDemuxer>,
    inner: Arc<dyn Demuxer>,
    samples_before_blocking: usize,

    mutex: Mutex<BlockingDemuxerState>,
    state_changed: Condvar,
    seek_count: AtomicUsize,
    forced_seek_count: AtomicUsize,
    seek_is_expected: AtomicBool,
    reads_before_the_expected_seek: AtomicUsize,
}

impl BlockingDemuxer {
    fn create(inner: Arc<dyn Demuxer>, samples_before_blocking: usize) -> Arc<BlockingDemuxer> {
        Arc::new_cyclic(|weak_self| BlockingDemuxer {
            weak_self: weak_self.clone(),
            inner,
            samples_before_blocking,
            mutex: Mutex::new(BlockingDemuxerState {
                samples_served: 0,
                blocks_reads: true,
                reads_are_aborted: false,
                blocked_samples_are_permanently_unavailable: false,
                read_is_blocked: false,
                read_blocked_change_handler: None,
            }),
            state_changed: Condvar::new(),
            seek_count: AtomicUsize::new(0),
            forced_seek_count: AtomicUsize::new(0),
            seek_is_expected: AtomicBool::new(false),
            reads_before_the_expected_seek: AtomicUsize::new(0),
        })
    }

    fn wait_until_a_read_blocks(&self, time_limit: Duration) -> bool {
        let locker = self.mutex.lock().unwrap();
        !self
            .state_changed
            .wait_timeout_while(locker, time_limit.to_std_duration(), |locker| !locker.read_is_blocked)
            .unwrap()
            .1
            .timed_out()
    }

    fn stop_blocking_reads(&self) {
        let mut locker = self.mutex.lock().unwrap();
        locker.blocks_reads = false;
        self.state_changed.notify_all();
    }

    fn make_blocked_samples_permanently_unavailable(&self) {
        let mut locker = self.mutex.lock().unwrap();
        locker.blocked_samples_are_permanently_unavailable = true;
        self.state_changed.notify_all();
    }

    #[cfg(cpp_media_libraries)]
    fn samples_served(&self) -> usize {
        let locker = self.mutex.lock().unwrap();
        locker.samples_served
    }

    fn seek_count(&self) -> usize {
        self.seek_count.load(Ordering::SeqCst)
    }

    fn forced_seek_count(&self) -> usize {
        self.forced_seek_count.load(Ordering::SeqCst)
    }

    fn expect_seek(&self) {
        self.seek_is_expected.store(true, Ordering::SeqCst);
    }

    fn reads_before_the_expected_seek(&self) -> usize {
        self.reads_before_the_expected_seek.load(Ordering::SeqCst)
    }
}

impl Demuxer for BlockingDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        let inner = self.inner.create_context_for_track(track)?;
        let demuxer = self.weak_self.upgrade().unwrap();
        let control = Arc::new(BlockingDemuxerTrackControl {
            demuxer: demuxer.clone(),
            inner: inner.control(),
        });
        Ok(Box::new(BlockingDemuxerTrackReader {
            demuxer,
            inner,
            control,
        }))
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

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.inner.scan_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.inner.set_scan_state_change_handler(event_loop, handler);
    }
}

struct BlockingDemuxerTrackControl {
    demuxer: Arc<BlockingDemuxer>,
    inner: Arc<dyn DemuxerTrackControl>,
}

impl DemuxerTrackControl for BlockingDemuxerTrackControl {
    fn set_blocking_reads_aborted_for_track(&self) {
        {
            let mut locker = self.demuxer.mutex.lock().unwrap();
            locker.reads_are_aborted = true;
            self.demuxer.state_changed.notify_all();
        }
        self.inner.set_blocking_reads_aborted_for_track();
    }

    fn reset_blocking_reads_aborted_for_track(&self) {
        {
            let mut locker = self.demuxer.mutex.lock().unwrap();
            locker.reads_are_aborted = false;
        }
        self.inner.reset_blocking_reads_aborted_for_track();
    }

    fn set_read_blocked_change_handler_for_track(&self, handler: Option<ReadBlockedChangeHandler>) {
        let mut locker = self.demuxer.mutex.lock().unwrap();
        locker.read_blocked_change_handler = handler;
    }
}

struct BlockingDemuxerTrackReader {
    demuxer: Arc<BlockingDemuxer>,
    inner: Box<dyn DemuxerTrackReader>,
    control: Arc<BlockingDemuxerTrackControl>,
}

impl DemuxerTrackReader for BlockingDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        {
            let mut locker = self.demuxer.mutex.lock().unwrap();
            if locker.samples_served >= self.demuxer.samples_before_blocking {
                let read_must_wait = |state: &BlockingDemuxerState| {
                    state.blocks_reads && !state.reads_are_aborted && !state.blocked_samples_are_permanently_unavailable
                };
                // Like the real demuxers, a read that was aborted before it started never reports that it blocked.
                if read_must_wait(&locker) {
                    locker.read_is_blocked = true;
                    self.demuxer.state_changed.notify_all();
                    if let Some(read_blocked_change_handler) = &mut locker.read_blocked_change_handler {
                        read_blocked_change_handler(ReadBlocked::Yes);
                    }
                    while read_must_wait(&locker) {
                        locker = self.demuxer.state_changed.wait(locker).unwrap();
                    }
                    locker.read_is_blocked = false;
                    if let Some(read_blocked_change_handler) = &mut locker.read_blocked_change_handler {
                        read_blocked_change_handler(ReadBlocked::No);
                    }
                }
                if locker.reads_are_aborted {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::Aborted,
                        "Blocking read was aborted",
                    ));
                }
                if locker.blocked_samples_are_permanently_unavailable {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::PermanentlyUnavailable,
                        "The data will never arrive",
                    ));
                }
            }
            locker.samples_served += 1;
        }
        if self.demuxer.seek_is_expected.load(Ordering::SeqCst) {
            self.demuxer
                .reads_before_the_expected_seek
                .fetch_add(1, Ordering::SeqCst);
        }
        self.inner.get_next_sample_for_track()
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        self.demuxer.seek_is_expected.store(false, Ordering::SeqCst);
        if libmedia_rust::demuxer::has_flag(options, DemuxerSeekOptions::Force) {
            self.demuxer.forced_seek_count.fetch_add(1, Ordering::SeqCst);
        }
        self.demuxer.seek_count.fetch_add(1, Ordering::SeqCst);
        self.inner.seek_to_most_recent_keyframe(timestamp, options)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

struct DemuxerAndTrack {
    demuxer: Arc<dyn Demuxer>,
    track: Track,
}

fn create_demuxer(stream: Arc<dyn MediaStream>) -> Arc<dyn Demuxer> {
    libmedia_rust::demuxer_registry::create_demuxer(&stream).unwrap()
}

fn demuxer_and_video_track_for(path: &str) -> DemuxerAndTrack {
    let demuxer = create_demuxer(load_test_file(path));
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());
    DemuxerAndTrack {
        demuxer,
        track: tracks[0].clone(),
    }
}

fn fail_on_decoding_error() -> ErrorHandler {
    Box::new(|error| {
        panic!("An error occurred while decoding: {}", error.description());
    })
}

fn create_started_producer(event_loop: &Arc<ManuallyPumpedEventLoop>, path: &str) -> Arc<DecodedVideoProducer> {
    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for(path);
    let producer = DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &track,
        DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();
    producer
}

fn try_create_producer(
    event_loop: &Arc<ManuallyPumpedEventLoop>,
    demuxer: Arc<dyn Demuxer>,
    track: &Track,
) -> Arc<DecodedVideoProducer> {
    DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer,
        track,
        DecodedVideoProducer::DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap()
}

fn presentation_timestamps_of_first_samples(path: &str, sample_count: usize) -> Vec<Duration> {
    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for(path);
    let mut context = demuxer.create_context_for_track(&track).unwrap();
    let mut timestamps = Vec::new();
    for _ in 0..sample_count {
        let Ok(sample) = context.get_next_sample_for_track() else {
            break;
        };
        timestamps.push(sample.presentation_timestamp());
    }
    timestamps
}

// Releases withheld outputs from another thread up to a millisecond after they arrive, the way a media engine finishes
// frames on threads of its own.
struct AsynchronousOutputReleaser {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AsynchronousOutputReleaser {
    fn new(withheld_outputs: &Arc<WithheldOutputs>) -> Self {
        let withheld_outputs = withheld_outputs.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let thread = std::thread::Builder::new()
            .name("Release".into())
            .spawn(move || {
                let mut random = TestRandom::new();
                while !stop_for_thread.load(Ordering::SeqCst) {
                    // Spin, since not every platform can sleep for less than a millisecond.
                    let release_time =
                        MonotonicTime::now() + Duration::from_microseconds(i64::from(random.get_random_uniform(1000)));
                    while MonotonicTime::now() < release_time && !stop_for_thread.load(Ordering::SeqCst) {
                        std::hint::spin_loop();
                    }
                    withheld_outputs.release_next();
                }
            })
            .unwrap();
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for AsynchronousOutputReleaser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.thread.take().unwrap().join();
    }
}

fn take_frame_within_time_limit(
    producer: &dyn VideoProducer,
    event_loop: &ManuallyPumpedEventLoop,
    time_limit: Duration,
) -> Option<Arc<VideoFrame>> {
    let start_time = MonotonicTime::now_coarse();
    while MonotonicTime::now_coarse() - start_time < time_limit {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            producer.consume();
            return output.frame;
        }
        event_loop.pump();
    }
    None
}

fn withhold_outputs_of_new_decoders() -> (Arc<WithheldOutputs>, ScopeGuard<impl FnMut()>) {
    let withheld_outputs = WithheldOutputs::create();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(Some(withheld_outputs.clone()));
    let stop_withholding = ScopeGuard::new(|| WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None));
    (withheld_outputs, stop_withholding)
}

// A decoder that finishes its output on threads of its own can do so while the decode thread waits for the demuxer,
// as it does at the end of the data appended so far. That output has to reach the queue without another coded frame.
#[test]
fn output_that_arrives_while_the_demuxer_blocks_is_delivered() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 3);
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.len());
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );
    assert_eq!(withheld_outputs.withheld_count(), sample_timestamps.len());
    assert_ne!(producer.peek().status, PipelineStatus::HaveData);

    assert!(withheld_outputs.release_next());
    let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("The output that arrived while the demuxer blocked was not delivered");
    };
    assert_eq!(frame.timestamp(), sample_timestamps[0]);

    demuxer.stop_blocking_reads();
}

// Output that is still being decoded can arrive without another coded frame, so the producer is only blocked once the
// decoder has nothing left in progress.
#[test]
fn a_blocked_read_reports_blocked_only_once_no_decode_is_in_progress() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 3);
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.len());
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );
    event_loop.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Pending);

    for _ in 0..sample_timestamps.len() {
        assert_eq!(producer.peek().status, PipelineStatus::Pending);
        assert!(withheld_outputs.release_next());
        assert!(
            take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
            "A withheld output was not delivered"
        );
    }

    let deadline = MonotonicTime::now_coarse() + time_limit;
    while producer.peek().status != PipelineStatus::Blocked && MonotonicTime::now_coarse() < deadline {
        event_loop.pump();
    }
    assert_eq!(producer.peek().status, PipelineStatus::Blocked);

    demuxer.stop_blocking_reads();
}

// The frame a seek resolves on can arrive the same way, and must resolve the seek without decoding from its keyframe
// again.
#[test]
fn a_seek_resolves_on_output_that_arrives_while_the_demuxer_blocks() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 3);
    let target_sample_timestamp = *sample_timestamps.last().unwrap();
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.len());
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(
        target_sample_timestamp + Duration::from_milliseconds(1),
        InvalidateHeldData::No,
    );
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );
    assert_eq!(producer.peek().status, PipelineStatus::Pending);

    // The samples before the block cover the target, so releasing their outputs is all the seek needs.
    let deadline = MonotonicTime::now_coarse() + time_limit;
    let mut frame = None;
    while frame.is_none() && MonotonicTime::now_coarse() < deadline {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            frame = output.frame;
            break;
        }
        if !withheld_outputs.release_next() {
            event_loop.pump();
        }
    }
    let Some(frame) = frame else {
        panic!("The seek did not resolve on the output that arrived while the demuxer blocked");
    };
    assert_eq!(frame.timestamp(), target_sample_timestamp);
    assert_eq!(demuxer.seek_count(), 1);

    demuxer.stop_blocking_reads();
}

#[test]
fn a_seek_resolves_on_held_output_when_data_becomes_permanently_unavailable() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 3);
    let target_sample_timestamp = *sample_timestamps.last().unwrap();
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.len());
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(
        target_sample_timestamp + Duration::from_milliseconds(1),
        InvalidateHeldData::No,
    );
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );

    // The decoder holds the target's output, so the seek resolves on it once the decoder is drained.
    demuxer.make_blocked_samples_permanently_unavailable();
    assert!(
        withheld_outputs.wait_until_the_caller_waits_for_output(time_limit),
        "Timed out waiting for the decode thread to drain the decoder"
    );
    while withheld_outputs.release_next() {}

    let deadline = MonotonicTime::now_coarse() + time_limit;
    let mut frame = None;
    while frame.is_none() && MonotonicTime::now_coarse() < deadline {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            frame = output.frame;
            continue;
        }
        event_loop.pump();
        assert!(
            output.status == PipelineStatus::Pending,
            "Unexpected status {}",
            output.status
        );
    }
    let Some(frame) = frame else {
        panic!("The seek did not resolve on the output held by the decoder");
    };
    assert_eq!(frame.timestamp(), target_sample_timestamp);
}

// Output finishing while a seek is requested wakes the decode thread between taking output and reading the next
// sample. It must not read, and so submit, another sample of the old position before it seeks.
#[test]
fn no_further_sample_is_read_once_a_seek_is_requested() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, usize::MAX);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    // Once as many outputs are withheld as the decoder decodes at once, the decode thread waits in it for one.
    let time_limit = Duration::from_seconds(5);
    assert!(
        withheld_outputs.wait_until_the_caller_waits_for_output(time_limit),
        "Timed out waiting for the decode thread to wait for output"
    );
    assert_eq!(
        withheld_outputs.withheld_count(),
        WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS
    );

    demuxer.expect_seek();
    producer.seek(Duration::from_milliseconds(500), InvalidateHeldData::No);
    assert!(withheld_outputs.release_next());

    let deadline = MonotonicTime::now_coarse() + time_limit;
    while demuxer.seek_count() == 0 && MonotonicTime::now_coarse() < deadline {
        event_loop.pump();
    }
    assert_eq!(demuxer.seek_count(), 1);
    assert_eq!(demuxer.reads_before_the_expected_seek(), 0);
}

// Output can finish after a seek is requested but before the decode thread handles it. If that output covers the
// target, the seek resolves on it without moving the demuxer.
#[test]
fn a_seek_resolves_on_output_queued_before_the_decode_thread_handles_it() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 1);
    assert!(sample_timestamps.len() == 1);
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, usize::MAX);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        withheld_outputs.wait_until_the_caller_waits_for_output(time_limit),
        "Timed out waiting for the decode thread to wait for output"
    );

    // Nothing is queued yet, so the seek can't resolve when it is requested.
    producer.seek(sample_timestamps[0], InvalidateHeldData::No);
    assert_eq!(producer.peek().status, PipelineStatus::Pending);

    // The decode thread is waiting in the decoder, so it queues this output before it handles the seek.
    assert!(withheld_outputs.release_next());

    let deadline = MonotonicTime::now_coarse() + time_limit;
    let mut frame = None;
    while frame.is_none() && demuxer.seek_count() == 0 && MonotonicTime::now_coarse() < deadline {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            frame = output.frame;
        } else {
            event_loop.pump();
        }
    }
    assert_eq!(demuxer.seek_count(), 0);
    let Some(frame) = frame else {
        panic!("The seek did not resolve on the queued output");
    };
    assert_eq!(frame.timestamp(), sample_timestamps[0]);
}

// A decoder finishing output on its own threads wakes the decode thread at arbitrary points of its loops. Seeking back
// and forth through such a decoder must land on the frame covering each target every time, and never report the end
// of the stream or stop answering.
#[test]
fn seeks_land_on_the_right_frame_while_output_arrives_asynchronously() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", usize::MAX);
    assert!(sample_timestamps.len() > 10);
    let expected_frame_timestamp_for = |target: Duration| {
        let mut expected = sample_timestamps[0];
        for &timestamp in &sample_timestamps {
            if timestamp <= target {
                expected = timestamp;
            }
        }
        expected
    };

    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);

    let time_limit = Duration::from_seconds(5);
    let first_timestamp = sample_timestamps[0];
    let last_timestamp = *sample_timestamps.last().unwrap();
    let mut random = TestRandom::new();
    for seek_index in 0..100 {
        let target = first_timestamp
            + Duration::from_milliseconds(i64::from(
                random.get_random_uniform((last_timestamp - first_timestamp).to_milliseconds() as u32),
            ));
        producer.seek(target, InvalidateHeldData::No);

        // Like a sink, consume the frames that end before the target and show the first that does not.
        let deadline = MonotonicTime::now_coarse() + time_limit;
        let mut frame = None;
        while MonotonicTime::now_coarse() < deadline {
            let output = producer.peek();
            if output.status == PipelineStatus::HaveData {
                if output.frame.as_ref().unwrap().end() > target {
                    frame = output.frame;
                    break;
                }
                producer.consume();
                continue;
            }
            assert!(
                output.status != PipelineStatus::Error,
                "Seek {seek_index} to {}ms ended in an error",
                target.to_milliseconds()
            );
            event_loop.pump();
        }
        let Some(frame) = frame else {
            panic!("Seek {seek_index} to {}ms did not resolve", target.to_milliseconds());
        };
        assert!(
            frame.timestamp() == expected_frame_timestamp_for(target),
            "Seek {seek_index} to {}ms resolved on the frame at {}ms instead of {}ms",
            target.to_milliseconds(),
            frame.timestamp().to_milliseconds(),
            expected_frame_timestamp_for(target).to_milliseconds()
        );
    }
}

// Seeking back to an earlier time within the frame of the last sample the demuxer read lets the demuxer keep its
// position, so the decoder will not output that frame again. The seek must still land on it.
#[test]
fn a_seek_back_within_the_last_decoded_frame_lands_on_it() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    // A decoder that delays its output would hold back the last frame read before the demuxer blocks.
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 4);
    assert!(sample_timestamps.len() == 4);
    let last_read_sample_timestamp = sample_timestamps[2];
    let frame_interval_in_milliseconds = (sample_timestamps[3] - last_read_sample_timestamp).to_milliseconds();

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(
        last_read_sample_timestamp + Duration::from_milliseconds(frame_interval_in_milliseconds * 3 / 4),
        InvalidateHeldData::No,
    );
    producer.start();
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);

    let time_limit = Duration::from_seconds(5);
    let peek_frame = || -> Option<Arc<VideoFrame>> {
        let deadline = MonotonicTime::now_coarse() + time_limit;
        while MonotonicTime::now_coarse() < deadline {
            let output = producer.peek();
            if output.status == PipelineStatus::HaveData {
                return output.frame;
            }
            event_loop.pump();
        }
        None
    };

    let Some(frame) = peek_frame() else {
        panic!("The first seek did not resolve");
    };
    assert_eq!(frame.timestamp(), last_read_sample_timestamp);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );

    producer.seek(
        last_read_sample_timestamp + Duration::from_milliseconds(frame_interval_in_milliseconds / 4),
        InvalidateHeldData::No,
    );
    demuxer.stop_blocking_reads();
    let Some(frame) = peek_frame() else {
        panic!("The second seek did not resolve");
    };
    assert_eq!(frame.timestamp(), last_read_sample_timestamp);
}

// The frames a decoder produced before it lost its state are still good, so they stay available while decoding
// restarts from a keyframe, and decoding continues right after them.
#[test]
fn frames_held_when_the_decoder_loses_its_state_stay_available() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 6);
    assert!(sample_timestamps.len() == 6);
    let samples_before_the_loss = 3;
    withheld_outputs.lose_state_instead_of_handing_out_output(samples_before_the_loss);

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, samples_before_the_loss);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);

    // The output that loses the state can't arrive until the demuxer has more to read.
    let time_limit = Duration::from_seconds(5);
    let mut first_held_frame = None;
    let mut start_time = MonotonicTime::now_coarse();
    while MonotonicTime::now_coarse() - start_time < time_limit {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            first_held_frame = output.frame;
            break;
        }
        event_loop.pump();
    }
    let Some(first_held_frame) = first_held_frame else {
        panic!("Timed out waiting for the first frame");
    };
    demuxer.stop_blocking_reads();
    start_time = MonotonicTime::now_coarse();
    while !withheld_outputs.state_was_lost() {
        assert!(
            MonotonicTime::now_coarse() - start_time < time_limit,
            "Timed out waiting for the decoder to lose its state"
        );
        event_loop.pump();
    }

    for (frame_index, &sample_timestamp) in sample_timestamps.iter().enumerate() {
        let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
            panic!("Timed out waiting for frame {frame_index}");
        };
        if frame_index == 0 {
            assert!(Arc::ptr_eq(&frame, &first_held_frame));
        }
        assert_eq!(frame.timestamp(), sample_timestamp);
    }
}

// When the decoder loses its state during a seek past the end, the seek is retried. Once the retry reaches the end
// without any output, the seek still has to clamp to the last frame.
#[test]
fn a_seek_past_the_end_lands_on_the_last_frame_when_the_decoder_loses_its_state() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();
    withheld_outputs.lose_state_at_end_of_stream();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", usize::MAX);
    assert!(!sample_timestamps.is_empty());
    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let producer = try_create_producer(&event_loop, demuxer, &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(
        *sample_timestamps.last().unwrap() + Duration::from_seconds(10),
        InvalidateHeldData::No,
    );
    producer.start();
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);

    let time_limit = Duration::from_seconds(5);
    let deadline = MonotonicTime::now_coarse() + time_limit;
    let mut output = producer.peek();
    while output.status != PipelineStatus::HaveData && output.status != PipelineStatus::EndOfStream {
        assert!(
            MonotonicTime::now_coarse() < deadline,
            "Timed out waiting for the seek past the end to resolve"
        );
        event_loop.pump();
        output = producer.peek();
    }
    assert!(withheld_outputs.state_was_lost());
    assert_eq!(output.status, PipelineStatus::HaveData);
    if let Some(frame) = &output.frame {
        assert_eq!(frame.timestamp(), *sample_timestamps.last().unwrap());
    }
}

// Leaves the producer holding the first frame while it restarts decoding after the decoder loses its state. The
// restart waits in the decoder until an output is released, which a seek can't interrupt.
fn hold_the_first_frame_through_a_restart(withheld_outputs: &WithheldOutputs, time_limit: Duration) -> bool {
    withheld_outputs.lose_state_instead_of_handing_out_output(1);
    if !withheld_outputs.wait_until_the_caller_waits_for_output(time_limit) {
        return false;
    }
    assert!(withheld_outputs.release_next());
    if !withheld_outputs
        .wait_until_withheld_count_reaches(WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS, time_limit)
    {
        return false;
    }
    if !withheld_outputs.wait_until_the_caller_waits_for_output(time_limit) {
        return false;
    }

    // The restart's keyframe seek flushes the decoder, which then fills back up.
    assert!(withheld_outputs.release_next());
    if !withheld_outputs
        .wait_until_withheld_count_reaches(WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS, time_limit)
    {
        return false;
    }
    if !withheld_outputs.wait_until_the_caller_waits_for_output(time_limit) {
        return false;
    }
    withheld_outputs.state_was_lost()
}

#[test]
fn a_seek_during_a_restart_lands_on_its_own_target() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 11);
    assert!(sample_timestamps.len() == 11);
    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");

    let time_limit = Duration::from_seconds(5);
    assert!(
        hold_the_first_frame_through_a_restart(&withheld_outputs, time_limit),
        "Timed out waiting for a restart to wait in the decoder"
    );
    let output = producer.peek();
    assert_eq!(output.status, PipelineStatus::HaveData);
    if let Some(frame) = &output.frame {
        assert_eq!(frame.timestamp(), sample_timestamps[0]);
    }

    producer.seek(sample_timestamps[10], InvalidateHeldData::No);
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);
    let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("Timed out waiting for the seek to resolve");
    };
    assert_eq!(frame.timestamp(), sample_timestamps[10]);
}

#[test]
fn a_seek_back_to_a_held_frame_during_a_restart_continues_from_it() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 11);
    assert!(sample_timestamps.len() == 11);
    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");

    let time_limit = Duration::from_seconds(5);
    assert!(
        hold_the_first_frame_through_a_restart(&withheld_outputs, time_limit),
        "Timed out waiting for a restart to wait in the decoder"
    );

    producer.seek(sample_timestamps[10], InvalidateHeldData::No);
    producer.seek(sample_timestamps[0], InvalidateHeldData::No);
    let _releaser = AsynchronousOutputReleaser::new(&withheld_outputs);
    let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("Timed out waiting for the held frame");
    };
    assert_eq!(frame.timestamp(), sample_timestamps[0]);

    for (frame_index, &sample_timestamp) in sample_timestamps.iter().enumerate().take(4).skip(1) {
        let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
            panic!("Timed out waiting for frame {frame_index}");
        };
        assert_eq!(frame.timestamp(), sample_timestamp);
    }
}

// Frames the decoder still holds when the data runs out for good are drained out, without ending the stream.
#[test]
fn frames_held_by_the_decoder_are_delivered_when_data_becomes_permanently_unavailable() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let (withheld_outputs, _stop_withholding) = withhold_outputs_of_new_decoders();

    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 3);
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.len());
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );
    assert_eq!(withheld_outputs.withheld_count(), sample_timestamps.len());

    demuxer.make_blocked_samples_permanently_unavailable();
    assert!(
        withheld_outputs.wait_until_the_caller_waits_for_output(time_limit),
        "Timed out waiting for the decode thread to drain the decoder"
    );
    while withheld_outputs.release_next() {}

    for &timestamp in &sample_timestamps {
        let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
            panic!("Timed out waiting for a frame drained from the decoder");
        };
        assert_eq!(frame.timestamp(), timestamp);
    }

    let deadline = MonotonicTime::now() + Duration::from_milliseconds(200);
    while MonotonicTime::now() < deadline {
        let status = producer.peek().status;
        event_loop.pump();
        assert!(status == PipelineStatus::Pending, "Unexpected status {status}");
    }

    // The drained decoder has to start over, so the next seek moves the demuxer.
    let seek_count = demuxer.seek_count();
    let forced_seek_count = demuxer.forced_seek_count();
    producer.seek(
        *sample_timestamps.last().unwrap() + Duration::from_seconds(10),
        InvalidateHeldData::No,
    );
    let seek_deadline = MonotonicTime::now() + time_limit;
    while demuxer.seek_count() == seek_count && MonotonicTime::now() < seek_deadline {
        event_loop.pump();
    }
    assert!(demuxer.seek_count() > seek_count);
    assert!(demuxer.forced_seek_count() > forced_seek_count);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandlerCall {
    Error,
    Wake,
}

// A consumer woken by the error status must not get to act on it before the owner hears of the error.
static CORRUPTING_DECODER: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
    capabilities: |_| {
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    },
    create: |_, _| {
        Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "This decoder refuses every stream",
        ))
    },
}];

#[test]
fn a_decoding_error_is_dispatched_before_the_wake_that_reports_it() {
    let _installed_decoders = install_test_video_decoders();
    install_video_decoders(vec![VideoDecoderSet::Registrations(&CORRUPTING_DECODER)]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);

    let event_loop = ManuallyPumpedEventLoop::create();
    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let producer = try_create_producer(&event_loop, demuxer, &track);
    let handler_calls = Arc::new(Mutex::new(Vec::new()));
    producer.set_error_handler(Some(Box::new({
        let handler_calls = handler_calls.clone();
        move |_| handler_calls.lock().unwrap().push(HandlerCall::Error)
    })));
    producer.set_wake_handler(Some(Box::new({
        let handler_calls = handler_calls.clone();
        move || handler_calls.lock().unwrap().push(HandlerCall::Wake)
    })));
    assert_eq!(producer.peek().status, PipelineStatus::Pending);
    producer.start();

    assert!(event_loop.pump_until(|| handler_calls.lock().unwrap().len() >= 2, Duration::from_seconds(5)));
    assert_eq!(
        handler_calls.lock().unwrap()[..2],
        [HandlerCall::Error, HandlerCall::Wake]
    );
    assert_eq!(producer.peek().status, PipelineStatus::Error);
}

static REFUSED_DECODER_CREATIONS: AtomicUsize = AtomicUsize::new(0);

static COUNTING_REFUSING_DECODER: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
    capabilities: |_| {
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    },
    create: |_, _| {
        REFUSED_DECODER_CREATIONS.fetch_add(1, Ordering::SeqCst);
        Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "This decoder can't be created",
        ))
    },
}];

#[test]
fn a_live_track_whose_keyframe_no_decoder_takes_asks_for_each_next_one_without_failing() {
    let _installed_decoders = install_test_video_decoders();
    install_video_decoders(vec![VideoDecoderSet::Registrations(&COUNTING_REFUSING_DECODER)]);
    REFUSED_DECODER_CREATIONS.store(0, Ordering::SeqCst);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);

    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let live_demuxer = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    live_demuxer.set_playback_timing(clock.reader(), Arc::default());
    let keyframe_requests = Arc::new(AtomicUsize::new(0));
    live_demuxer.set_on_keyframe_needed(Some(Box::new({
        let keyframe_requests = keyframe_requests.clone();
        move || {
            keyframe_requests.fetch_add(1, Ordering::SeqCst);
        }
    })));
    // RFC 6386, 9.1: A VP8 keyframe header for 320x240.
    let keyframe: [u8; 10] = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    live_demuxer.push_video_frame(CodecID::VP8, FrameFlags::Keyframe, clock.anchor, Box::new(keyframe));

    let track = live_demuxer.track();
    let demuxer: Arc<dyn Demuxer> = live_demuxer.clone();
    let producer = try_create_producer(&event_loop, demuxer, &track);
    producer.set_keeps_decoding_past_corrupted_frames(true);
    let error_count = Arc::new(AtomicUsize::new(0));
    producer.set_error_handler(Some(Box::new({
        let error_count = error_count.clone();
        move |_| {
            error_count.fetch_add(1, Ordering::SeqCst);
        }
    })));
    producer.start();
    let time_limit = Duration::from_seconds(5);
    assert!(event_loop.pump_until(|| keyframe_requests.load(Ordering::SeqCst) >= 1, time_limit));

    assert_eq!(REFUSED_DECODER_CREATIONS.load(Ordering::SeqCst), 1);

    // The demuxer doesn't give this keyframe the configuration again, since it hasn't changed.
    let requests_before = keyframe_requests.load(Ordering::SeqCst);
    live_demuxer.push_video_frame(CodecID::VP8, FrameFlags::Keyframe, clock.anchor, Box::new(keyframe));
    assert!(event_loop.pump_until(
        || keyframe_requests.load(Ordering::SeqCst) > requests_before,
        time_limit
    ));
    assert_eq!(REFUSED_DECODER_CREATIONS.load(Ordering::SeqCst), 2);
    assert_eq!(error_count.load(Ordering::SeqCst), 0);
    live_demuxer.end();
}

#[test]
fn a_live_seek_shows_the_newest_picture_even_if_it_is_late() {
    let _installed_decoders = install_test_video_decoders();
    install_video_decoders(vec![VideoDecoderSet::Registrations(raw_video_decoders())]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);

    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let live_demuxer = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    live_demuxer.set_playback_timing(clock.reader(), Arc::default());
    let format = RawYUVFormat {
        size: IntSize::new(16, 16),
        ..RawYUVFormat::default()
    };
    let pixels = VideoFramePixels::SharedMemory(AnonymousBuffer::create(1024).unwrap());
    live_demuxer.push_raw_video_picture(format, clock.anchor, Arc::new(VideoFrameStorage::new(pixels, 0, None)));

    let track = live_demuxer.track();
    let demuxer: Arc<dyn Demuxer> = live_demuxer.clone();
    let producer = try_create_producer(&event_loop, demuxer, &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    // The picture ends long before the target, and no other follows it.
    let target = Duration::from_seconds(60);
    producer.seek(target, InvalidateHeldData::No);
    producer.start();

    let frame = take_frame_within_time_limit(&*producer, &event_loop, Duration::from_seconds(5))
        .expect("the newest picture should be shown");
    assert!(frame.end() < target);
    live_demuxer.end();
}

#[cfg(cpp_media_libraries)]
mod with_cpp_media_libraries;
