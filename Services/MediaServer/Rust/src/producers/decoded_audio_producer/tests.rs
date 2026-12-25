/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::decoder_registrations::audio_decoders;
use crate::decoders::registry::install_audio_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::tests::streams::*;
use crate::tests::*;
use ak::ScopeGuard;
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistration;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::demuxer::{DemuxerSeekResult, ScanStateChangeHandler};
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::track_type::TrackType;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use state_losing_audio_decoder::{AudioDecoderStateLoss, StateLosingAudioDecoder};
use std::sync::atomic::AtomicUsize;

mod state_losing_audio_decoder;
mod vorbis_decode;

// The installed decoders belong to the process, so each test holds the lock that is returned for as long as it runs.
fn install_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders_lock = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_audio_decoders(vec![StateLosingAudioDecoder::registrations(), audio_decoders()]);
    installed_decoders_lock
}

struct PeekedOutput {
    block: Option<Box<AudioBlock>>,
    status: PipelineStatus,
}

fn peek(producer: &dyn AudioProducer) -> PeekedOutput {
    let mut peeked = None;
    producer.peek(&mut |output| {
        peeked = Some(PeekedOutput {
            block: output.block.map(|block| Box::new(block.clone())),
            status: output.status,
        });
    });
    peeked.unwrap()
}

#[test]
fn xiph_lacing() {
    let _installed_decoders = install_decoders();
    // FIXME: 530 samples are marked to be discarded by the DiscardPadding element.
    decode_audio("test-webm-xiph-lacing.mka", 48_000, 2, 578_038 + 530, None, None);
}

#[test]
fn blocks_are_converted_to_the_output_specification() {
    let _installed_decoders = install_decoders();
    decode_audio(
        "test-webm-xiph-lacing.mka",
        96_000,
        2,
        (578_038 + 530) * 2,
        None,
        Some(SampleSpecification::new(96_000, ChannelMap::stereo())),
    );
}

#[test]
fn converted_blocks_split_to_fit_the_block_capacity() {
    let _installed_decoders = install_decoders();
    // At 4x the sample rate, each decoded block's conversion exceeds a single block's frame capacity.
    decode_audio(
        "test-webm-xiph-lacing.mka",
        192_000,
        2,
        (578_038 + 530) * 4,
        None,
        Some(SampleSpecification::new(192_000, ChannelMap::stereo())),
    );
}

fn create_started_audio_producer(event_loop: &Arc<ManuallyPumpedEventLoop>, path: &str) -> Arc<DecodedAudioProducer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(&stream).unwrap();
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());
    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    producer.set_error_handler(Some(Box::new(|error| {
        panic!("An error occurred while decoding: {}", error.description());
    })));
    producer.start();
    producer
}

#[derive(Clone, Copy)]
struct BlockFrameRange {
    first_frame_index: i64,
    end_frame_index: i64,
}

fn take_blocks_to_the_end_of_stream(
    producer: &dyn AudioProducer,
    event_loop: &ManuallyPumpedEventLoop,
    time_limit: Duration,
) -> Option<Vec<BlockFrameRange>> {
    let mut ranges = Vec::new();
    let deadline = MonotonicTime::now() + time_limit;
    loop {
        let output = peek(producer);
        if output.status == PipelineStatus::HaveData {
            let block = output.block.unwrap();
            ranges.push(BlockFrameRange {
                first_frame_index: block.first_frame_index(),
                end_frame_index: block.end_frame_index(),
            });
            producer.consume();
            continue;
        }
        if output.status == PipelineStatus::EndOfStream {
            return Some(ranges);
        }
        if MonotonicTime::now() >= deadline {
            return None;
        }
        event_loop.pump();
    }
}

// Ends a track's samples after a number of them, with the given error.
struct TruncatingDemuxer {
    inner: Arc<dyn Demuxer>,
    sample_count: usize,
    category: DecoderErrorCategory,
    samples_served: Arc<AtomicUsize>,
}

struct TruncatingDemuxerTrackReader {
    inner: Box<dyn DemuxerTrackReader>,
    sample_count: usize,
    category: DecoderErrorCategory,
    samples_served: Arc<AtomicUsize>,
}

impl TruncatingDemuxer {
    fn create(inner: Arc<dyn Demuxer>, sample_count: usize, category: DecoderErrorCategory) -> Arc<dyn Demuxer> {
        Arc::new(TruncatingDemuxer {
            inner,
            sample_count,
            category,
            samples_served: Arc::new(AtomicUsize::new(0)),
        })
    }
}

impl Demuxer for TruncatingDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        Ok(Box::new(TruncatingDemuxerTrackReader {
            inner: self.inner.create_context_for_track(track)?,
            sample_count: self.sample_count,
            category: self.category,
            samples_served: self.samples_served.clone(),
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

impl DemuxerTrackReader for TruncatingDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        if self.samples_served.load(Ordering::SeqCst) >= self.sample_count {
            return Err(DecoderError::with_description(self.category, "The samples end here"));
        }
        self.samples_served.fetch_add(1, Ordering::SeqCst);
        self.inner.get_next_sample_for_track()
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        self.inner.seek_to_most_recent_keyframe(timestamp, options)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.inner.control()
    }
}

fn create_started_truncated_audio_producer(
    event_loop: &Arc<ManuallyPumpedEventLoop>,
    path: &str,
    sample_count: usize,
    category: DecoderErrorCategory,
    seek_target: Option<Duration>,
) -> Arc<DecodedAudioProducer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let inner_demuxer = create_demuxer(&stream).unwrap();
    let tracks = inner_demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());
    let demuxer = TruncatingDemuxer::create(inner_demuxer, sample_count, category);
    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    // Resampling holds back the end of the decoded audio until the converter is drained.
    producer
        .set_output_sample_specification(SampleSpecification::new(96_000, ChannelMap::stereo()))
        .unwrap();
    producer.set_error_handler(Some(Box::new(|error| {
        panic!("An error occurred while decoding: {}", error.description());
    })));
    if let Some(seek_target) = seek_target {
        producer.seek(seek_target);
    }
    producer.start();
    producer
}

// The blocks a decoder produced before it lost its state are still good, so they stay available while decoding
// restarts, and decoding continues after them.
#[test]
fn blocks_held_when_the_decoder_loses_its_state_stay_available() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let time_limit = Duration::from_seconds(5);
    let uninterrupted_ranges = take_blocks_to_the_end_of_stream(
        &*create_started_audio_producer(&event_loop, "test-webm-xiph-lacing.mka"),
        &event_loop,
        time_limit,
    );
    let Some(uninterrupted_ranges) = uninterrupted_ranges else {
        panic!("Timed out decoding to the end of the stream without losing the decoder state");
    };

    const BLOCKS_BEFORE_THE_LOSS: usize = 3;
    assert!(uninterrupted_ranges.len() > BLOCKS_BEFORE_THE_LOSS);
    let state_loss = AudioDecoderStateLoss::new(BLOCKS_BEFORE_THE_LOSS);
    StateLosingAudioDecoder::set_state_loss_for_new_decoders(Some(state_loss.clone()));
    let _stop_losing_state = ScopeGuard::new(|| StateLosingAudioDecoder::set_state_loss_for_new_decoders(None));
    let producer = create_started_audio_producer(&event_loop, "test-webm-xiph-lacing.mka");
    let _release_held_decoding = ScopeGuard::new(|| state_loss.resume_decoding());

    assert!(
        state_loss.wait_until_decoding_is_held_after_the_loss(time_limit),
        "Timed out waiting for decoding to restart after the decoder lost its state"
    );
    let output = peek(&*producer);
    assert_eq!(output.status, PipelineStatus::HaveData);
    state_loss.resume_decoding();

    let ranges = take_blocks_to_the_end_of_stream(&*producer, &event_loop, time_limit);
    let Some(ranges) = ranges else {
        panic!("Timed out decoding to the end of the stream after losing the decoder state");
    };
    assert!(ranges.len() > BLOCKS_BEFORE_THE_LOSS);
    for block_index in 0..BLOCKS_BEFORE_THE_LOSS {
        assert_eq!(
            ranges[block_index].first_frame_index,
            uninterrupted_ranges[block_index].first_frame_index
        );
        assert_eq!(
            ranges[block_index].end_frame_index,
            uninterrupted_ranges[block_index].end_frame_index
        );
    }
    // Decoding restarts on a coded frame boundary, so the first block after the held ones may overlap them.
    assert!(ranges[BLOCKS_BEFORE_THE_LOSS].first_frame_index <= ranges[BLOCKS_BEFORE_THE_LOSS - 1].end_frame_index);
    assert!(ranges[BLOCKS_BEFORE_THE_LOSS].end_frame_index > ranges[BLOCKS_BEFORE_THE_LOSS - 1].end_frame_index);
    assert_eq!(
        ranges.last().unwrap().end_frame_index,
        uninterrupted_ranges.last().unwrap().end_frame_index
    );
}

#[test]
fn a_seek_during_a_restart_lands_on_its_own_target() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let state_loss = AudioDecoderStateLoss::new(3);
    StateLosingAudioDecoder::set_state_loss_for_new_decoders(Some(state_loss.clone()));
    let _stop_losing_state = ScopeGuard::new(|| StateLosingAudioDecoder::set_state_loss_for_new_decoders(None));
    let producer = create_started_audio_producer(&event_loop, "test-webm-xiph-lacing.mka");
    let _release_held_decoding = ScopeGuard::new(|| state_loss.resume_decoding());

    let time_limit = Duration::from_seconds(5);
    assert!(
        state_loss.wait_until_decoding_is_held_after_the_loss(time_limit),
        "Timed out waiting for decoding to restart after the decoder lost its state"
    );
    let target = Duration::from_seconds(5);
    producer.seek(target);
    state_loss.resume_decoding();

    let deadline = MonotonicTime::now() + time_limit;
    let mut output = peek(&*producer);
    while output.status != PipelineStatus::HaveData {
        assert!(
            MonotonicTime::now() < deadline,
            "Timed out waiting for the seek to resolve"
        );
        event_loop.pump();
        output = peek(&*producer);
    }
    assert!(output.block.unwrap().contains_media_time(target));
}

// When the data runs out for good, the blocks the decoder still holds come out as they would at the end of the
// stream, but the stream does not end.
#[test]
fn blocks_held_by_the_decoder_are_delivered_when_data_becomes_permanently_unavailable() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let time_limit = Duration::from_seconds(5);
    const SAMPLE_COUNT: usize = 20;

    let ended_ranges = take_blocks_to_the_end_of_stream(
        &*create_started_truncated_audio_producer(
            &event_loop,
            "test-webm-xiph-lacing.mka",
            SAMPLE_COUNT,
            DecoderErrorCategory::EndOfStream,
            None,
        ),
        &event_loop,
        time_limit,
    );
    let Some(ended_ranges) = ended_ranges else {
        panic!("Timed out decoding to the end of the truncated stream");
    };

    let producer = create_started_truncated_audio_producer(
        &event_loop,
        "test-webm-xiph-lacing.mka",
        SAMPLE_COUNT,
        DecoderErrorCategory::PermanentlyUnavailable,
        None,
    );
    let mut ranges: Vec<BlockFrameRange> = Vec::new();
    let quiet_period = Duration::from_milliseconds(300);
    let deadline = MonotonicTime::now() + time_limit;
    let mut quiet_until = deadline;
    while MonotonicTime::now() < quiet_until && MonotonicTime::now() < deadline {
        let output = peek(&*producer);
        if output.status == PipelineStatus::HaveData {
            let block = output.block.unwrap();
            ranges.push(BlockFrameRange {
                first_frame_index: block.first_frame_index(),
                end_frame_index: block.end_frame_index(),
            });
            producer.consume();
            if ranges.len() >= ended_ranges.len() {
                quiet_until = MonotonicTime::now() + quiet_period;
            }
            continue;
        }
        event_loop.pump();
        assert!(
            output.status == PipelineStatus::Pending,
            "Unexpected status {}",
            output.status
        );
    }

    assert_eq!(ranges.len(), ended_ranges.len());
    if !ranges.is_empty() && !ended_ranges.is_empty() {
        assert_eq!(
            ranges.last().unwrap().end_frame_index,
            ended_ranges.last().unwrap().end_frame_index
        );
    }
}

// The end of the audio before the data runs out only comes out of the converter when it is drained, so a seek to it
// resolves once the decoder drains.
#[test]
fn a_seek_resolves_on_held_blocks_when_data_becomes_permanently_unavailable() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let time_limit = Duration::from_seconds(5);
    // Few enough samples that the target lies within the seek pre-roll, so that both producers decode from the first
    // sample.
    const SAMPLE_COUNT: usize = 4;

    let ended_ranges = take_blocks_to_the_end_of_stream(
        &*create_started_truncated_audio_producer(
            &event_loop,
            "test-webm-xiph-lacing.mka",
            SAMPLE_COUNT,
            DecoderErrorCategory::EndOfStream,
            None,
        ),
        &event_loop,
        time_limit,
    );
    let Some(ended_ranges) = ended_ranges.filter(|ended_ranges| !ended_ranges.is_empty()) else {
        panic!("Timed out decoding to the end of the truncated stream");
    };
    let target = Duration::from_time_units(ended_ranges.last().unwrap().end_frame_index - 1, 1, 96_000);

    let producer = create_started_truncated_audio_producer(
        &event_loop,
        "test-webm-xiph-lacing.mka",
        SAMPLE_COUNT,
        DecoderErrorCategory::PermanentlyUnavailable,
        Some(target),
    );
    let deadline = MonotonicTime::now() + time_limit;
    let mut output = peek(&*producer);
    while output.status != PipelineStatus::HaveData {
        assert!(
            MonotonicTime::now() < deadline,
            "Timed out waiting for the seek to resolve"
        );
        event_loop.pump();
        assert!(
            output.status == PipelineStatus::Pending,
            "Unexpected status {}",
            output.status
        );
        output = peek(&*producer);
    }
    assert!(output.block.unwrap().contains_media_time(target));
}

#[test]
fn audio_producer_underspecified_5_1_channel_map() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_5_1_underspecified.wav");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();

    producer.start();

    let time_limit = Duration::from_seconds(1);
    let start_time = MonotonicTime::now();

    loop {
        let output = peek(&*producer);
        if output.status == PipelineStatus::HaveData {
            let block = output.block.unwrap();
            assert!(!block.is_empty());
            assert_eq!(block.channel_count(), 6);
            assert_eq!(*block.sample_specification().channel_map(), ChannelMap::surround_5_1());
            producer.consume();
            return;
        }
        if MonotonicTime::now() - start_time >= time_limit {
            break;
        }
        event_loop.pump();
    }

    panic!("Decoding timed out.");
}

#[test]
fn audio_producer_auto_suspends_and_resumes_only_from_a_seek() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedAudioProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();
    producer.start();

    assert!(event_loop.pump_until(
        || { has_data_or_already_suspended(peek(&*producer).status) },
        TEST_TIME_LIMIT
    ));

    assert!(event_loop.pump_until(
        || {
            sleep_past_the_idle_timeout();
            peek(&*producer).status == PipelineStatus::Suspended
        },
        TEST_TIME_LIMIT
    ));

    // A seek resumes decoding and wakes the waiting consumer.
    assert!(seek_to_resume_and_pump_until_woken_with_audio_data(
        &event_loop,
        &*producer,
        Duration::zero()
    ));
}

#[test]
fn a_suspended_audio_producer_describes_no_decoder_until_it_resumes() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    // The audio producer only suspends itself, so its timeout is long enough that a stalled test thread is not what
    // suspends it while it is being described.
    const IDLE_TIMEOUT: Duration = Duration::from_milliseconds(500);
    let producer = DecodedAudioProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], IDLE_TIMEOUT).unwrap();
    producer.set_reports_debug_info(true);
    producer.start();

    let expect_decoding_described = || {
        let info = producer.debug_info();
        assert!(!info.decoding.is_suspended);
        assert!(info.decoding.decoder_name.is_some());
        assert!(info.decoding.codec.is_some());
        assert!(info.decoded_sample_specification.is_some());
    };

    assert!(event_loop.pump_until(
        || { peek(&*producer).status == PipelineStatus::HaveData },
        TEST_TIME_LIMIT
    ));
    expect_decoding_described();

    assert!(event_loop.pump_until(
        || {
            std::thread::sleep(std::time::Duration::from_millis(
                (IDLE_TIMEOUT.to_milliseconds() * 2) as u64,
            ));
            peek(&*producer).status == PipelineStatus::Suspended
        },
        TEST_TIME_LIMIT
    ));
    let info = producer.debug_info();
    assert!(info.decoding.is_suspended);
    assert!(info.decoding.decoder_name.is_none());
    assert!(info.decoding.codec.is_none());
    assert!(info.decoded_sample_specification.is_none());

    assert!(seek_to_resume_and_pump_until_woken_with_audio_data(
        &event_loop,
        &*producer,
        Duration::zero()
    ));
    expect_decoding_described();
}

#[test]
fn reporting_started_while_nothing_is_consumed_names_the_audio_decoder() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    producer.start();
    assert!(event_loop.pump_until(
        || { peek(&*producer).status == PipelineStatus::HaveData },
        TEST_TIME_LIMIT
    ));

    producer.set_reports_debug_info(true);
    let info = producer.debug_info();
    assert!(info.decoding.decoder_name.is_some());
    assert!(info.decoding.codec.is_some());
    assert!(info.decoded_sample_specification.is_some());
}

#[derive(Default)]
struct ConverterCallOverlapState {
    decode_thread_has_held_a_push: bool,
    decode_thread_is_pushing: bool,
    setter_was_entered: bool,
    setter_overlapped_a_push: bool,
}

#[derive(Default)]
struct ConverterCallOverlap {
    mutex: Mutex<ConverterCallOverlapState>,
    condition: Condvar,
}

// Holds the decode thread inside its first push until the output specification is set, or until a timeout passes.
struct PushHoldingAudioConverter {
    inner: Box<dyn AudioConverter>,
    overlap: Arc<ConverterCallOverlap>,
}

impl PushHoldingAudioConverter {
    fn new(overlap: Arc<ConverterCallOverlap>) -> Self {
        Self {
            inner: Box::new(FFmpegAudioConverter::try_create().unwrap()),
            overlap,
        }
    }
}

impl AudioConverter for PushHoldingAudioConverter {
    fn set_output_sample_specification(&mut self, specification: SampleSpecification) -> ErrorOr<()> {
        {
            let mut overlap = self.overlap.mutex.lock().unwrap();
            if overlap.decode_thread_is_pushing {
                overlap.setter_overlapped_a_push = true;
            }
            overlap.setter_was_entered = true;
            self.overlap.condition.notify_all();
        }
        self.inner.set_output_sample_specification(specification)
    }

    fn push_block(&mut self, block: &AudioBlock) -> ErrorOr<()> {
        {
            let mut overlap = self.overlap.mutex.lock().unwrap();
            if !overlap.decode_thread_has_held_a_push {
                overlap.decode_thread_has_held_a_push = true;
                overlap.decode_thread_is_pushing = true;
                self.overlap.condition.notify_all();
                let deadline = MonotonicTime::now() + Duration::from_milliseconds(500);
                while !overlap.setter_was_entered && MonotonicTime::now() < deadline {
                    overlap = self
                        .overlap
                        .condition
                        .wait_timeout(overlap, (deadline - MonotonicTime::now()).to_std_duration())
                        .unwrap()
                        .0;
                }
                overlap.decode_thread_is_pushing = false;
            }
        }
        self.inner.push_block(block)
    }

    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()> {
        self.inner.retrieve_block(into)
    }

    fn signal_end_of_stream(&mut self) {
        self.inner.signal_end_of_stream();
    }

    fn flush(&mut self) {
        self.inner.flush();
    }
}

#[test]
fn setting_the_output_specification_waits_for_the_decode_thread_to_finish_converting() {
    let _installed_decoders = install_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let overlap = Arc::new(ConverterCallOverlap::default());
    let converter = Box::new(PushHoldingAudioConverter::new(overlap.clone()));
    let producer = DecodedAudioProducer::try_create_with_converter(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        converter,
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    producer.start();

    {
        let mut locked_overlap = overlap.mutex.lock().unwrap();
        let deadline = MonotonicTime::now() + Duration::from_seconds(5);
        while !locked_overlap.decode_thread_is_pushing && MonotonicTime::now() < deadline {
            locked_overlap = overlap
                .condition
                .wait_timeout(locked_overlap, (deadline - MonotonicTime::now()).to_std_duration())
                .unwrap()
                .0;
        }
        assert!(
            locked_overlap.decode_thread_is_pushing,
            "Timed out waiting for the decode thread to push a block"
        );
    }

    producer
        .set_output_sample_specification(SampleSpecification::new(96_000, ChannelMap::stereo()))
        .unwrap();
    let locked_overlap = overlap.mutex.lock().unwrap();
    assert!(!locked_overlap.setter_overlapped_a_push);
    assert!(locked_overlap.setter_was_entered);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandlerCall {
    Error,
    Wake,
}

// A consumer woken by the error status must not get to act on it before the owner hears of the error.
#[test]
fn a_decoding_error_is_dispatched_before_the_wake_that_reports_it() {
    let _installed_decoders = lock_installed_decoders_for_test();
    // NB: The producer converts what it decodes with FFmpeg, even if no FFmpeg decoder is installed.
    load_bundled_ffmpeg().unwrap();
    static CORRUPTING_DECODER: [AudioDecoderRegistration; 1] = [AudioDecoderRegistration::Functions {
        capabilities: |_| {
            Some(DecoderCapabilities {
                smooth: true,
                power_efficient: true,
            })
        },
        create: |_, _, _| {
            Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "This decoder refuses every stream",
            ))
        },
    }];
    install_audio_decoders(vec![&CORRUPTING_DECODER]);

    let event_loop = ManuallyPumpedEventLoop::create();
    let stream: Arc<dyn MediaStream> =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("test-webm-xiph-lacing.mka"));
    let demuxer = create_demuxer(&stream).unwrap();
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();
    let handler_calls = Arc::new(Mutex::new(Vec::new()));
    producer.set_error_handler(Some(Box::new({
        let handler_calls = handler_calls.clone();
        move |_| handler_calls.lock().unwrap().push(HandlerCall::Error)
    })));
    producer.set_wake_handler(Some(Box::new({
        let handler_calls = handler_calls.clone();
        move || handler_calls.lock().unwrap().push(HandlerCall::Wake)
    })));
    producer.start();

    assert!(event_loop.pump_until(|| handler_calls.lock().unwrap().len() >= 2, Duration::from_seconds(5)));
    assert_eq!(
        handler_calls.lock().unwrap()[..2],
        [HandlerCall::Error, HandlerCall::Wake]
    );
    assert_eq!(peek(&*producer).status, PipelineStatus::Error);
}
