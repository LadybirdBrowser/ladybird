/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::raw_yuv_video_decoder::VideoFramePool;
use crate::decoders::registry::video_decoder_capabilities;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::gfx::Size;
use libmedia_rust::media_clock::MediaClock;
use libmedia_rust::monotonic_media_clock::MonotonicMediaClock;
use libmedia_rust::sinks::displaying_video_sink::{DisplayingVideoSink, DisplayingVideoSinkEffect};
use libmedia_rust::video_decoder::{DecodeCompletedCallback, StorageFreedCallback};
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
use libmediadecoders_rust::decoder_registrations::hardware_video_decoders;
#[cfg(target_os = "linux")]
use libmediadecoders_rust::ffmpeg::ffmpeg_decoder_shim::load_system_library;

// Presents one track whose coded frames come from one demuxer and then another, so that the codec of a track's
// frames changes partway through as it does when a new initialization segment selects a different one.
struct SwitchingDemuxer {
    weak_self: Weak<SwitchingDemuxer>,
    first: Arc<dyn Demuxer>,
    first_track: Track,
    second: Arc<dyn Demuxer>,
    second_track: Track,

    first_frame_count: AtomicUsize,
    second_frame_count: AtomicUsize,
    scan_state: Arc<DemuxerScanState>,
}

impl SwitchingDemuxer {
    fn create(
        first: Arc<dyn Demuxer>,
        first_track: &Track,
        second: Arc<dyn Demuxer>,
        second_track: &Track,
    ) -> Arc<SwitchingDemuxer> {
        Arc::new_cyclic(|weak_self| SwitchingDemuxer {
            weak_self: weak_self.clone(),
            first,
            first_track: first_track.clone(),
            second,
            second_track: second_track.clone(),
            first_frame_count: AtomicUsize::new(0),
            second_frame_count: AtomicUsize::new(0),
            scan_state: Arc::new(DemuxerScanState::default()),
        })
    }

    fn first_frame_count(&self) -> usize {
        self.first_frame_count.load(Ordering::SeqCst)
    }

    fn second_frame_count(&self) -> usize {
        self.second_frame_count.load(Ordering::SeqCst)
    }
}

impl Demuxer for SwitchingDemuxer {
    fn create_context_for_track(&self, _: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        let first = self.first.create_context_for_track(&self.first_track)?;
        let second = self.second.create_context_for_track(&self.second_track)?;
        Ok(Box::new(SwitchingDemuxerTrackReader {
            demuxer: self.weak_self.upgrade().unwrap(),
            first,
            second,
            switched: false,
            switch_timestamp: Duration::zero(),
        }))
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        if track_type != TrackType::Video {
            return Ok(Vec::new());
        }
        Ok(vec![self.first_track.clone()])
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        if track_type != TrackType::Video {
            return Ok(None);
        }
        Ok(Some(self.first_track.clone()))
    }

    fn name(&self) -> String {
        "Switching test demuxer".to_string()
    }

    fn select_fast_seek_target_for_track(&self, _: &Track, target: Duration, _: SeekMode) -> Duration {
        target
    }

    fn duration_of_track(&self, _: &Track) -> DecoderErrorOr<Duration> {
        Ok(Duration::zero())
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(Duration::zero())
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.scan_state.clone()
    }

    fn set_scan_state_change_handler(&self, _: EventLoopHandle, _: Option<ScanStateChangeHandler>) {}
}

struct SwitchingDemuxerTrackControl;

impl DemuxerTrackControl for SwitchingDemuxerTrackControl {
    fn set_blocking_reads_aborted_for_track(&self) {}
    fn reset_blocking_reads_aborted_for_track(&self) {}
    fn set_read_blocked_change_handler_for_track(&self, _: Option<ReadBlockedChangeHandler>) {}
}

struct SwitchingDemuxerTrackReader {
    demuxer: Arc<SwitchingDemuxer>,
    first: Box<dyn DemuxerTrackReader>,
    second: Box<dyn DemuxerTrackReader>,

    switched: bool,
    switch_timestamp: Duration,
}

impl DemuxerTrackReader for SwitchingDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        if !self.switched {
            let sample_result = self.first.get_next_sample_for_track();
            match sample_result {
                Ok(sample) => {
                    self.switch_timestamp = sample.presentation_timestamp() + sample.duration();
                    self.demuxer.first_frame_count.fetch_add(1, Ordering::SeqCst);
                    return Ok(sample);
                }
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }
                }
            }
            self.switched = true;
        }

        let sample = self.second.get_next_sample_for_track()?;
        self.demuxer.second_frame_count.fetch_add(1, Ordering::SeqCst);
        // The second demuxer's timestamps restart at zero, so they are shifted to continue after the first's.
        Ok(CodedFrame::new(
            sample.codec_id(),
            self.switch_timestamp + sample.presentation_timestamp(),
            self.switch_timestamp + sample.decode_timestamp(),
            sample.duration(),
            sample.flags(),
            sample.data().into(),
            sample.new_codec_configuration().map(Into::into),
        ))
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        _: Duration,
        _: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        Ok(DemuxerSeekResult::KeptCurrentPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        Arc::new(SwitchingDemuxerTrackControl)
    }
}

// Serves a demuxer's samples again after its first end of stream, like a stream that grew after its end was read.
struct ResumingDemuxer {
    inner: Arc<dyn Demuxer>,
    resumed_sample_count: Arc<AtomicUsize>,
}

impl ResumingDemuxer {
    fn create(inner: Arc<dyn Demuxer>) -> Arc<ResumingDemuxer> {
        Arc::new(ResumingDemuxer {
            inner,
            resumed_sample_count: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn resumed_sample_count(&self) -> usize {
        self.resumed_sample_count.load(Ordering::SeqCst)
    }
}

impl Demuxer for ResumingDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        Ok(Box::new(ResumingDemuxerTrackReader {
            inner: self.inner.create_context_for_track(track)?,
            resumed: false,
            resumed_sample_count: self.resumed_sample_count.clone(),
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

struct ResumingDemuxerTrackReader {
    inner: Box<dyn DemuxerTrackReader>,
    resumed: bool,
    resumed_sample_count: Arc<AtomicUsize>,
}

impl DemuxerTrackReader for ResumingDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let sample = self.inner.get_next_sample_for_track();
        let error = match sample {
            Ok(sample) => {
                if self.resumed {
                    self.resumed_sample_count.fetch_add(1, Ordering::SeqCst);
                }
                return Ok(sample);
            }
            Err(error) => error,
        };
        if self.resumed || error.category() != DecoderErrorCategory::EndOfStream {
            return Err(error);
        }
        self.resumed = true;
        self.inner
            .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)?;
        Err(error)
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

static COUNTED_DECODERS_CREATED: AtomicU32 = AtomicU32::new(0);

static COUNTED_DECODERS_USED: AtomicU32 = AtomicU32::new(0);

static STREAMS_REFUSED: AtomicU32 = AtomicU32::new(0);

fn ffmpeg_video_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    ffmpeg_video_decoders()[0].capabilities(&CodecQuery::new(codec))
}

// Decodes through FFmpeg, counting the decoders created and those that were given any frame.
struct CountingVideoDecoder {
    inner: Box<dyn VideoDecoder>,
    was_used: bool,
}

impl CountingVideoDecoder {
    fn create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        let inner = ffmpeg_video_decoders()[0].create(codec_id, codec_initialization_data)?;
        COUNTED_DECODERS_CREATED.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CountingVideoDecoder { inner, was_used: false }))
    }
}

impl VideoDecoder for CountingVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.inner.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.inner.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.inner.has_any_decode_in_progress()
    }

    fn receive_coded_data(&mut self, frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        if !std::mem::replace(&mut self.was_used, true) {
            COUNTED_DECODERS_USED.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.receive_coded_data(frame, intent)
    }

    fn signal_end_of_stream(&mut self) {
        self.inner.signal_end_of_stream();
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        self.inner.take_next_output(container_color_metadata, target)
    }

    fn flush(&mut self) {
        self.inner.flush();
    }

    fn name(&self) -> String {
        "Counting test decoder".to_string()
    }
}

// Refuses the first frame of every stream, as a hardware decoder refuses a stream it finds it cannot decode only once
// it sees the frame.
struct RefusingVideoDecoder;

impl RefusingVideoDecoder {
    #[allow(clippy::unnecessary_wraps)]
    fn create(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(RefusingVideoDecoder))
    }
}

impl VideoDecoder for RefusingVideoDecoder {
    fn set_storage_freed_callback(&mut self, _: Option<StorageFreedCallback>) {}
    fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}
    fn has_any_decode_in_progress(&self) -> bool {
        false
    }
    fn receive_coded_data(&mut self, _: &CodedFrame, _: DecodeIntent) -> DecoderErrorOr<()> {
        STREAMS_REFUSED.fetch_add(1, Ordering::SeqCst);
        Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The decoder refuses every stream",
        ))
    }
    fn signal_end_of_stream(&mut self) {}
    fn take_next_output(&mut self, _: &ColorMetadata, _: Option<Duration>) -> DecoderErrorOr<Arc<VideoFrame>> {
        Err(DecoderError::with_description(
            DecoderErrorCategory::EndOfStream,
            "The decoder refuses every stream",
        ))
    }
    fn flush(&mut self) {}
    fn name(&self) -> String {
        "Refusing test decoder".to_string()
    }
}

#[derive(Default)]
struct DecodedFrameCounts {
    decoded: usize,
    demuxed: usize,
}

// Decodes VP9, then a second VP9 stream whose first frame carries a configuration of its own.
fn decode_two_vp9_streams_in_sequence() -> DecodedFrameCounts {
    let event_loop = ManuallyPumpedEventLoop::create();
    let DemuxerAndTrack {
        demuxer: first_demuxer,
        track: first_track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let DemuxerAndTrack {
        demuxer: second_demuxer,
        track: second_track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let switching_demuxer = SwitchingDemuxer::create(first_demuxer, &first_track, second_demuxer, &second_track);
    let producer = try_create_producer(&event_loop, switching_demuxer.clone(), &first_track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let mut counts = DecodedFrameCounts::default();
    let mut reached_the_end = false;
    let deadline = MonotonicTime::now_coarse() + Duration::from_seconds(10);
    while MonotonicTime::now_coarse() < deadline {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            counts.decoded += 1;
            producer.consume();
        } else if output.status == PipelineStatus::EndOfStream {
            reached_the_end = true;
            break;
        } else if output.status == PipelineStatus::Error {
            panic!("Decoding the streams failed");
        }
        event_loop.pump();
    }
    assert!(reached_the_end, "Timed out before both streams were decoded");
    counts.demuxed = switching_demuxer.first_frame_count() + switching_demuxer.second_frame_count();
    counts
}

fn has_h264_decoder() -> bool {
    #[cfg(target_os = "linux")]
    load_system_library();
    if video_decoder_capabilities(&ParsedCodec::new(CodecID::H264)).is_some() {
        return true;
    }
    #[cfg(target_os = "linux")]
    skip_unless_decoders_are_required("No decoder for H.264");
    #[cfg(not(target_os = "linux"))]
    eprintln!("No decoder for H.264, skipping");
    false
}

fn peek_frame_within_time_limit(
    producer: &dyn VideoProducer,
    event_loop: &ManuallyPumpedEventLoop,
    time_limit: Duration,
) -> Option<Arc<VideoFrame>> {
    let start_time = MonotonicTime::now_coarse();
    while MonotonicTime::now_coarse() - start_time < time_limit {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            return output.frame;
        }
        if output.status == PipelineStatus::EndOfStream {
            return None;
        }
        event_loop.pump();
    }
    None
}

// A stalled test thread can leave the producer idle long enough to suspend again before it peeks, and a consumer that
// sees a suspension must seek again. These resume from a seek as such a consumer would.
// Returns the output that showed the data, since the producer can suspend again and drop it before another peek.
// seek_count counts the seeks issued, the first included.
fn seek_to_resume_and_pump_until_woken_with_data_counting_seeks(
    event_loop: &ManuallyPumpedEventLoop,
    producer: &dyn VideoProducer,
    timestamp: Duration,
    seek_count: &mut usize,
) -> Option<VideoProducerOutput> {
    let mut output_with_data = None;
    let woken = Arc::new(AtomicBool::new(false));
    let woken_by_handler = woken.clone();
    producer.set_wake_handler(Some(Box::new(move || woken_by_handler.store(true, Ordering::SeqCst))));
    producer.seek(timestamp, InvalidateHeldData::No);
    *seek_count = 1;
    event_loop.pump_until(
        || {
            if !woken.swap(false, Ordering::SeqCst) {
                return false;
            }
            let output = producer.peek();
            if output.status == PipelineStatus::Suspended {
                producer.seek(timestamp, InvalidateHeldData::No);
                *seek_count += 1;
                return false;
            }
            if output.status != PipelineStatus::HaveData {
                return false;
            }
            output_with_data = Some(output);
            true
        },
        TEST_TIME_LIMIT,
    );
    producer.set_wake_handler(None);
    output_with_data
}

fn seek_to_resume_and_pump_until_woken_with_data(
    event_loop: &ManuallyPumpedEventLoop,
    producer: &dyn VideoProducer,
    timestamp: Duration,
) -> Option<VideoProducerOutput> {
    let mut seek_count = 0;
    seek_to_resume_and_pump_until_woken_with_data_counting_seeks(event_loop, producer, timestamp, &mut seek_count)
}

#[test]
fn decoding_resumes_when_a_held_frame_releases_its_storage() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let producer = try_create_producer(&event_loop, demuxer, &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(3);

    // Holding a frame from every slot the pool can allocate leaves the decoder with nowhere to put its next one.
    let mut held_frames = Vec::new();
    let mut previous_frame_time = MonotonicTime::now();
    let mut longest_frame_interval = Duration::zero();
    for index in 0..VideoFramePool::MAX_SLOT_COUNT {
        let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
            panic!("Timed out waiting for frame {index}");
        };
        held_frames.push(frame);

        // The first frame's wait includes creating the decoder.
        let frame_time = MonotonicTime::now();
        if index > 0 {
            longest_frame_interval = longest_frame_interval.max(frame_time - previous_frame_time);
        }
        previous_frame_time = frame_time;
    }

    // No further frame can exist while every slot is held, though one would have arrived well within twice the longest
    // time any frame took while the pool filled.
    let backpressure_deadline =
        MonotonicTime::now() + Duration::from_microseconds(longest_frame_interval.to_microseconds() * 2);
    while MonotonicTime::now() < backpressure_deadline {
        assert_ne!(producer.peek().status, PipelineStatus::HaveData);
        event_loop.pump();
    }

    drop(held_frames.remove(0));

    assert!(
        take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
        "Timed out waiting for decoding to resume after a frame was released"
    );
}

// Once the last frame has been consumed, nothing downstream is guaranteed to still hold it, so a seek past it must
// re-emit that same frame rather than resolve with none, however many times it is asked.
#[test]
fn a_seek_past_the_consumed_last_frame_re_emits_it() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");
    let time_limit = Duration::from_seconds(10);

    let start_time = MonotonicTime::now_coarse();
    let mut last_frame = None;
    loop {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            last_frame = output.frame;
            producer.consume();
        } else if output.status == PipelineStatus::EndOfStream {
            break;
        }
        assert!(
            MonotonicTime::now_coarse() - start_time < time_limit,
            "Timed out decoding to the end of the stream"
        );
        event_loop.pump();
    }
    assert!(last_frame.is_some());
    let last_frame = last_frame.unwrap();

    for attempt in 0..2 {
        producer.seek(
            last_frame.timestamp() + Duration::from_seconds(1 + attempt),
            InvalidateHeldData::No,
        );
        let frame = take_frame_within_time_limit(&*producer, &event_loop, time_limit);
        assert!(frame.is_some_and(|frame| Arc::ptr_eq(&frame, &last_frame)));
        assert_eq!(producer.peek().status, PipelineStatus::EndOfStream);
    }
}

// A decoder keeps frames meant for output across a seek that leaves the demuxer where it was, and a seek past the
// end has none of its own to offer instead, so those must not pass for the last frame.
#[test]
fn a_seek_past_the_end_during_playback_lands_on_the_last_frame() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let mut last_sample_timestamp = Duration::zero();
    {
        let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./vp9_in_webm.webm");
        let mut context = demuxer.create_context_for_track(&track).unwrap();
        while let Ok(sample) = context.get_next_sample_for_track() {
            last_sample_timestamp = sample.presentation_timestamp();
        }
    }

    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");
    let time_limit = Duration::from_seconds(5);
    // Decoding has to be underway for the decoder to hold frames meant for output when the seek arrives.
    for frame_count in 0..3 {
        assert!(
            take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
            "Timed out waiting for frame {frame_count}"
        );
    }

    producer.seek(
        last_sample_timestamp + Duration::from_seconds(10),
        InvalidateHeldData::No,
    );
    let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("Timed out waiting for the seek past the end to resolve");
    };
    assert_eq!(frame.timestamp(), last_sample_timestamp);
}

#[test]
fn a_codec_change_drains_the_previous_decoder() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack {
        demuxer: av1_demuxer,
        track: av1_track,
    } = demuxer_and_video_track_for("./av1_in_webm.webm");
    let DemuxerAndTrack {
        demuxer: vp9_demuxer,
        track: vp9_track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");

    let switching_demuxer = SwitchingDemuxer::create(av1_demuxer, &av1_track, vp9_demuxer, &vp9_track);
    let producer = try_create_producer(&event_loop, switching_demuxer.clone(), &av1_track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(10);
    let start_time = MonotonicTime::now_coarse();
    let mut decoded_frame_count = 0;

    loop {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            decoded_frame_count += 1;
            producer.consume();
        } else if output.status == PipelineStatus::EndOfStream {
            break;
        }

        assert!(
            MonotonicTime::now_coarse() - start_time < time_limit,
            "Decoding timed out."
        );

        event_loop.pump();
    }

    // Both codecs' frames are decoded, so none of the frames the first decoder still held when the codec
    // changed were dropped along with it.
    assert!(switching_demuxer.first_frame_count() > 0);
    assert!(switching_demuxer.second_frame_count() > 0);
    assert_eq!(
        decoded_frame_count,
        switching_demuxer.first_frame_count() + switching_demuxer.second_frame_count()
    );
}

// A seek can resolve on a frame that the previous decoder outputs while it drains for a codec change. The frame that
// changed the codec has to wait for that drain to finish before decoding continues.
#[test]
fn a_seek_that_resolves_while_the_decoder_drains_for_a_codec_change_keeps_decoding() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack {
        demuxer: av1_demuxer,
        track: av1_track,
    } = demuxer_and_video_track_for("./av1_in_webm.webm");
    let DemuxerAndTrack {
        demuxer: vp9_demuxer,
        track: vp9_track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let av1_duration = av1_demuxer.duration_of_track(&av1_track).unwrap();

    let switching_demuxer = SwitchingDemuxer::create(av1_demuxer, &av1_track, vp9_demuxer, &vp9_track);
    let producer = try_create_producer(&event_loop, switching_demuxer.clone(), &av1_track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(av1_duration - Duration::from_milliseconds(1), InvalidateHeldData::No);
    producer.start();

    let time_limit = Duration::from_seconds(10);
    for frame_count in 0..3 {
        assert!(
            take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
            "Timed out waiting for frame {frame_count}"
        );
    }
    assert!(switching_demuxer.second_frame_count() > 0);
}

// A stream can move to a format the decoder in use has no support for, and only the first frame after a seek carries
// a codec configuration, so replacing that decoder means asking the demuxer for one again.
#[test]
fn a_decoder_that_cannot_be_created_is_passed_over_for_the_next_one() {
    let _installed_decoders = install_test_video_decoders();
    // Like a remote decoder that was chosen for its cached capabilities, but whose server cannot be launched.
    static UNCREATABLE_DECODER: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
        capabilities: |_| {
            Some(DecoderCapabilities {
                smooth: true,
                power_efficient: true,
            })
        },
        create: |_, _| {
            Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "This decoder can never be created",
            ))
        },
    }];
    install_video_decoders(vec![
        VideoDecoderSet::Registrations(&UNCREATABLE_DECODER),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);

    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = create_started_producer(&event_loop, "./vp9_in_webm.webm");
    for frame_count in 0..10 {
        assert!(
            take_frame_within_time_limit(&*producer, &event_loop, Duration::from_seconds(5)).is_some(),
            "Timed out waiting for frame {frame_count}"
        );
    }
}

#[test]
fn a_decoder_that_cannot_decode_a_later_format_is_replaced() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = create_started_producer(&event_loop, "./vp9_profile_change.webm");

    let time_limit = Duration::from_seconds(5);
    let mut frame_count = 0;
    while frame_count < 10 {
        assert!(
            take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
            "Timed out waiting for frame {frame_count}"
        );
        frame_count += 1;
    }
}

fn sizes_of_frames_decoded(path: &str, frame_count: usize) -> Vec<Size<u32>> {
    let event_loop = ManuallyPumpedEventLoop::create();
    let producer = create_started_producer(&event_loop, path);
    let mut last_timestamp = None;
    let mut sizes = Vec::new();
    for frame_index in 0..frame_count {
        let frame = take_frame_within_time_limit(&*producer, &event_loop, Duration::from_seconds(5));
        assert!(frame.is_some(), "Timed out waiting for frame {frame_index}");
        let frame = frame.unwrap();
        assert!(last_timestamp.is_none_or(|last_timestamp| last_timestamp < frame.timestamp()));
        last_timestamp = Some(frame.timestamp());
        sizes.push(frame.size());
    }
    sizes
}

// Gives nothing if this process has no hardware decoder for VP9, as on Linux, where only a test of LibMediaCodecs
// can open the GPU.
fn sizes_of_frames_decoded_with_hardware_first(path: &str, frame_count: usize) -> Option<Vec<Size<u32>>> {
    let _installed_decoders = install_test_video_decoders();
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);
    install_video_decoders(vec![VideoDecoderSet::Registrations(hardware_video_decoders())]);
    if video_decoder_capabilities(&ParsedCodec::new(CodecID::VP9)).is_none() {
        eprintln!("No hardware decoder for VP9, skipping");
        return None;
    }
    install_video_decoders(vec![
        VideoDecoderSet::Registrations(hardware_video_decoders()),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);
    Some(sizes_of_frames_decoded(path, frame_count))
}

// The hardware decoders refuse the inter frame that changes size, since it predicts from references of the old one.
#[test]
fn a_hardware_decoder_that_cannot_scale_references_is_replaced() {
    let Some(sizes) = sizes_of_frames_decoded_with_hardware_first("./vp9_inter_frame_resize.webm", 4) else {
        return;
    };
    assert_eq!(sizes[0], Size::new(1280, 720));
    assert_ne!(sizes[1], sizes[0]);
}

#[test]
fn a_hardware_decoder_that_cannot_decode_spatial_svc_is_replaced() {
    let Some(sizes) = sizes_of_frames_decoded_with_hardware_first("./vp9_spatial_svc.webm", 12) else {
        return;
    };
    assert_eq!(sizes, vec![Size::new(640, 360); 12]);
}

#[test]
fn ffmpeg_decodes_each_picture_of_spatial_svc_at_the_size_of_its_top_layer() {
    let _installed_decoders = install_test_video_decoders();
    install_video_decoders(vec![VideoDecoderSet::Registrations(ffmpeg_video_decoders())]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);
    let sizes = sizes_of_frames_decoded("./vp9_spatial_svc.webm", 12);
    assert_eq!(sizes, vec![Size::new(640, 360); 12]);
}

#[test]
fn a_new_configuration_that_creates_the_same_decoder_keeps_the_current_one() {
    let _installed_decoders = install_test_video_decoders();
    static COUNTING_DECODERS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
        capabilities: ffmpeg_video_decoder_capabilities,
        create: CountingVideoDecoder::create,
    }];
    install_video_decoders(vec![VideoDecoderSet::Registrations(&COUNTING_DECODERS)]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);
    let created_before = COUNTED_DECODERS_CREATED.load(Ordering::SeqCst);
    let used_before = COUNTED_DECODERS_USED.load(Ordering::SeqCst);

    let counts = decode_two_vp9_streams_in_sequence();
    assert_eq!(counts.decoded, counts.demuxed);

    // The second stream's configuration creates a decoder to compare with, which is the same one and is discarded.
    assert_eq!(COUNTED_DECODERS_CREATED.load(Ordering::SeqCst) - created_before, 2);
    assert_eq!(COUNTED_DECODERS_USED.load(Ordering::SeqCst) - used_before, 1);
}

#[test]
fn a_decoder_that_refused_the_stream_is_tried_again_for_a_new_configuration() {
    let _installed_decoders = install_test_video_decoders();
    static REFUSING_THEN_COUNTING_DECODERS: [VideoDecoderRegistration; 2] = [
        VideoDecoderRegistration::Functions {
            capabilities: ffmpeg_video_decoder_capabilities,
            create: RefusingVideoDecoder::create,
        },
        VideoDecoderRegistration::Functions {
            capabilities: ffmpeg_video_decoder_capabilities,
            create: CountingVideoDecoder::create,
        },
    ];
    install_video_decoders(vec![VideoDecoderSet::Registrations(&REFUSING_THEN_COUNTING_DECODERS)]);
    let _restore_decoders = ScopeGuard::new(restore_test_video_decoders);
    let refused_before = STREAMS_REFUSED.load(Ordering::SeqCst);
    let used_before = COUNTED_DECODERS_USED.load(Ordering::SeqCst);

    let counts = decode_two_vp9_streams_in_sequence();
    assert_eq!(counts.decoded, counts.demuxed);

    // Each stream is refused once, and the decoder after the refusing one decodes it.
    assert_eq!(STREAMS_REFUSED.load(Ordering::SeqCst) - refused_before, 2);
    assert_eq!(COUNTED_DECODERS_USED.load(Ordering::SeqCst) - used_before, 2);
}

// The last sample of a reordered stream precedes its last frame, so after draining the decoder at the end, the
// demuxer's position is still before a seek back into the frame between them. The decoder already output that frame.
#[test]
fn a_seek_back_into_a_frame_output_after_the_last_sample_lands_on_it() {
    let _installed_decoders = install_test_video_decoders();
    if !has_h264_decoder() {
        return;
    }
    let event_loop = ManuallyPumpedEventLoop::create();

    let mut last_sample_timestamp = Duration::zero();
    {
        let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./avc.mp4");
        let mut context = demuxer.create_context_for_track(&track).unwrap();
        while let Ok(sample) = context.get_next_sample_for_track() {
            last_sample_timestamp = sample.presentation_timestamp();
        }
    }

    let producer = create_started_producer(&event_loop, "./avc.mp4");
    let time_limit = Duration::from_seconds(10);
    let start_time = MonotonicTime::now_coarse();
    let mut last_frame = None;
    loop {
        let output = producer.peek();
        if output.status == PipelineStatus::HaveData {
            last_frame = output.frame;
            producer.consume();
        } else if output.status == PipelineStatus::EndOfStream {
            break;
        }
        assert!(
            MonotonicTime::now_coarse() - start_time < time_limit,
            "Timed out decoding to the end of the stream"
        );
        event_loop.pump();
    }
    assert!(last_frame.is_some());
    assert!(last_frame.unwrap().timestamp() > last_sample_timestamp);

    producer.seek(
        last_sample_timestamp + Duration::from_milliseconds(10),
        InvalidateHeldData::No,
    );
    let Some(frame) = peek_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("The seek did not resolve with a frame");
    };
    assert_eq!(frame.timestamp(), last_sample_timestamp);
}

// A seek decodes the samples before its target only as references, so the decoder outputs none of them, and it skips
// those that nothing references. The demuxer's position is still before a second seek back to one of them.
#[test]
fn a_seek_back_into_a_frame_decoded_only_as_a_reference_lands_on_it() {
    let _installed_decoders = install_test_video_decoders();
    if !has_h264_decoder() {
        return;
    }
    let event_loop = ManuallyPumpedEventLoop::create();

    // The first five samples in decode order are at 0, 160, 80, 40 and 120 ms, and those at 40 and 120 are not
    // referenced.
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./avc.mp4");
    let demuxer = BlockingDemuxer::create(inner_demuxer, 5);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.seek(Duration::from_milliseconds(330), InvalidateHeldData::No);
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the decode thread to block on the demuxer"
    );

    producer.seek(Duration::from_milliseconds(130), InvalidateHeldData::No);
    demuxer.stop_blocking_reads();
    let Some(frame) = peek_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("The seek did not resolve with a frame");
    };
    assert_eq!(frame.timestamp(), Duration::from_milliseconds(120));
}

// A stream can grow after the demuxer reported its end, by which point the decoder was drained on that report.
// Nothing can be decoded from the samples that follow, so they are ignored rather than ending playback in an error.
// The decoder's references were made from the data that a seek invalidates, so it cannot continue from the demuxer's
// position even when the target is ahead of it.
#[test]
fn a_seek_that_invalidates_held_data_moves_the_demuxer() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm", 4);
    assert!(sample_timestamps.len() == 4);

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));
    producer.start();

    let time_limit = Duration::from_seconds(5);
    assert!(
        demuxer.wait_until_a_read_blocks(time_limit),
        "Timed out waiting for the demuxer to block"
    );

    let forced_seek_count_before_invalidation = demuxer.forced_seek_count();
    producer.seek(sample_timestamps[3], InvalidateHeldData::Yes);
    demuxer.stop_blocking_reads();
    let Some(frame) = take_frame_within_time_limit(&*producer, &event_loop, time_limit) else {
        panic!("Timed out waiting for the seek to resolve");
    };
    assert_eq!(frame.timestamp(), sample_timestamps[3]);
    assert_eq!(demuxer.forced_seek_count(), forced_seek_count_before_invalidation + 1);
}

// A suspended producer has released its decoder, so the decoder it creates to resume has to start from a keyframe, even
// when the demuxer could otherwise keep its position for the target.
#[test]
fn resuming_from_suspension_partway_into_a_group_of_pictures_moves_the_demuxer() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    struct Sample {
        timestamp: Duration,
        is_keyframe: bool,
    }
    let mut samples = Vec::new();
    {
        let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./big_buck_bunny_5s.webm");
        let mut context = demuxer.create_context_for_track(&track).unwrap();
        while let Ok(sample) = context.get_next_sample_for_track() {
            samples.push(Sample {
                timestamp: sample.presentation_timestamp(),
                is_keyframe: sample.is_keyframe(),
            });
        }
    }

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./big_buck_bunny_5s.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, usize::MAX);
    let demuxer_for_producer: Arc<dyn Demuxer> = demuxer.clone();
    let producer = DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer_for_producer,
        &track,
        Duration::from_milliseconds(20),
    )
    .unwrap();
    producer.set_error_handler(Some(fail_on_decoding_error()));
    let woken = Arc::new(AtomicBool::new(false));
    let woken_by_handler = woken.clone();
    producer.set_wake_handler(Some(Box::new(move || woken_by_handler.store(true, Ordering::SeqCst))));
    // A wake can still be queued on the shared event loop once this test returns.
    let _stop_handling_wakes = ScopeGuard::new(|| producer.set_wake_handler(None));
    producer.start();

    // Left idle with its frame storage full, the producer suspends and wakes the consumer. Peeking counts as activity,
    // so only peek when woken.
    let time_limit = Duration::from_seconds(5);
    let deadline = MonotonicTime::now_coarse() + time_limit;
    loop {
        while !woken.load(Ordering::SeqCst) {
            assert!(
                MonotonicTime::now_coarse() < deadline,
                "Timed out waiting for the producer to suspend"
            );
            event_loop.pump();
        }
        woken.store(false, Ordering::SeqCst);
        if producer.peek().status == PipelineStatus::Suspended {
            break;
        }
    }

    // Seek into the last sample of the group of pictures that the demuxer is partway into. Aim for the middle of it,
    // since the millisecond timestamps let the frame before it claim its first moment.
    let next_sample_index = demuxer.samples_served();
    assert!(
        next_sample_index < samples.len() && !samples[next_sample_index].is_keyframe,
        "The producer suspended at sample {next_sample_index}, which doesn't continue a group of pictures"
    );
    let mut target_index = next_sample_index;
    while target_index + 1 < samples.len() && !samples[target_index + 1].is_keyframe {
        target_index += 1;
    }
    assert!(target_index + 1 < samples.len());
    let target_sample_start = samples[target_index].timestamp.to_microseconds();
    let target_sample_end = samples[target_index + 1].timestamp.to_microseconds();
    let target = Duration::from_microseconds((target_sample_start + target_sample_end) / 2);

    let forced_seek_count_before_resuming = demuxer.forced_seek_count();
    let mut seek_count = 0;
    let Some(output) =
        seek_to_resume_and_pump_until_woken_with_data_counting_seeks(&event_loop, &*producer, target, &mut seek_count)
    else {
        panic!("Timed out waiting for the seek to resolve");
    };
    producer.consume();
    assert_eq!(output.frame.unwrap().timestamp(), samples[target_index].timestamp);
    // The producer can suspend again before the test peeks, so each seek that resumes it forces one demuxer seek.
    assert_eq!(
        demuxer.forced_seek_count(),
        forced_seek_count_before_resuming + seek_count
    );
}

#[test]
fn samples_that_follow_a_transient_end_of_stream_are_ignored() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();
    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = ResumingDemuxer::create(inner_demuxer);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.set_error_handler(Some(fail_on_decoding_error()));

    // A seek past the end reads the whole stream first, so the decoder is drained on the end of stream and the
    // demuxer has resumed by the time the seek settles on the last frame.
    producer.seek(Duration::from_seconds(60), InvalidateHeldData::No);
    producer.start();

    let time_limit = Duration::from_seconds(10);
    assert!(
        take_frame_within_time_limit(&*producer, &event_loop, time_limit).is_some(),
        "Timed out waiting for the last frame"
    );
    assert!(demuxer.resumed_sample_count() > 0);

    let start_time = MonotonicTime::now_coarse();
    while producer.peek().status != PipelineStatus::EndOfStream {
        assert!(
            MonotonicTime::now_coarse() - start_time < time_limit,
            "Timed out waiting for the end of the stream"
        );
        event_loop.pump();
    }
}

#[test]
fn video_producer_seeks_while_frames_are_held() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("vp9_oob_blocks.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer = try_create_producer(&event_loop, demuxer, &tracks[0]);
    producer.start();

    let pull_next_frame = || -> Option<Arc<VideoFrame>> {
        let time_limit = Duration::from_seconds(10);
        let start_time = MonotonicTime::now_coarse();
        while MonotonicTime::now_coarse() - start_time < time_limit {
            let output = producer.peek();
            if output.frame.is_some() {
                producer.consume();
                return output.frame;
            }
            event_loop.pump();
        }
        None
    };

    // Hold a displaying sink's worth of frames plus a lagging media element reference, so the
    // seek below must decode towards its target while these frame pool slots stay occupied.
    let mut held_frames = Vec::new();
    for _ in 0..3 {
        let Some(frame) = pull_next_frame() else {
            panic!("Timed out pulling the initial frames");
        };
        held_frames.push(frame);
    }

    // Give the producer time to fill its decode-ahead queue behind the held frames.
    let fill_until = MonotonicTime::now_coarse() + Duration::from_milliseconds(250);
    while MonotonicTime::now_coarse() < fill_until {
        event_loop.pump();
    }

    producer.seek(Duration::from_seconds(2), InvalidateHeldData::No);

    assert!(
        pull_next_frame().is_some(),
        "The seek did not resolve; the producer is likely starved of frame pool slots"
    );
}

#[test]
fn video_producer_seeks_past_the_end_resolve_within_queued_data() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("vp9_oob_blocks.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer = try_create_producer(&event_loop, demuxer, &tracks[0]);
    producer.start();

    let pump_until = |condition: &dyn Fn() -> bool| {
        let deadline = MonotonicTime::now_coarse() + Duration::from_seconds(5);
        while MonotonicTime::now_coarse() < deadline {
            if condition() {
                return true;
            }
            event_loop.pump();
        }
        false
    };

    let past_end = Duration::from_seconds(100);
    producer.seek(past_end, InvalidateHeldData::No);
    assert!(pump_until(&|| producer.peek().status == PipelineStatus::HaveData));

    // Give the decode loop time to observe the demuxer's end of stream behind the queued final frame.
    let fill_until = MonotonicTime::now_coarse() + Duration::from_milliseconds(250);
    while MonotonicTime::now_coarse() < fill_until {
        event_loop.pump();
    }

    // Nothing exists beyond the queued final frame for the demuxer to re-emit, so a further seek past
    // the end must resolve with the queued frame instead of discarding it.
    producer.seek(past_end + Duration::from_seconds(1), InvalidateHeldData::No);
    assert!(pump_until(&|| producer.peek().status == PipelineStatus::HaveData));
    let output = producer.peek();
    assert!(output.frame.is_some());
    producer.consume();
    assert!(pump_until(&|| producer.peek().status == PipelineStatus::EndOfStream));

    // With the final frame consumed, nothing downstream is guaranteed to still hold it, so a later seek past the
    // end re-emits that same frame before reporting end of stream again.
    producer.seek(past_end + Duration::from_seconds(2), InvalidateHeldData::No);
    assert!(pump_until(&|| producer.peek().status == PipelineStatus::HaveData));
    let re_emitted = producer.peek();
    assert!(Arc::ptr_eq(
        re_emitted.frame.as_ref().unwrap(),
        output.frame.as_ref().unwrap()
    ));
    producer.consume();
    assert_eq!(producer.peek().status, PipelineStatus::EndOfStream);
}

#[test]
fn video_producer_auto_suspends_and_resumes_only_from_a_seek() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedVideoProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();
    producer.start();

    assert!(event_loop.pump_until(
        || has_data_or_already_suspended(producer.peek().status),
        TEST_TIME_LIMIT
    ));

    // Left idle, the producer suspends. The checking peeks are spaced wider than the idle timeout
    // so they cannot defer it indefinitely.
    assert!(event_loop.pump_until(
        || {
            sleep_past_the_idle_timeout();
            producer.peek().status == PipelineStatus::Suspended
        },
        TEST_TIME_LIMIT
    ));

    // Peeking and consuming must not resume a suspended producer.
    for _ in 0..5 {
        assert_eq!(producer.peek().status, PipelineStatus::Suspended);
        producer.consume();
    }
    sleep_past_the_idle_timeout();
    event_loop.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);

    // A seek resumes decoding and wakes the waiting consumer.
    assert!(seek_to_resume_and_pump_until_woken_with_data(&event_loop, &*producer, Duration::zero()).is_some());
}

#[test]
fn video_producer_suspended_before_starting_reads_nothing_until_a_seek() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, usize::MAX);
    let demuxer_for_producer: Arc<dyn Demuxer> = demuxer.clone();
    let producer = DecodedVideoProducer::try_create(
        event_loop.handle(),
        &demuxer_for_producer,
        &track,
        SHORT_AUTO_SUSPEND_TIMEOUT,
    )
    .unwrap();

    let woken = Arc::new(AtomicBool::new(false));
    let woken_by_handler = woken.clone();
    producer.set_wake_handler(Some(Box::new(move || woken_by_handler.store(true, Ordering::SeqCst))));
    // A wake can still be queued on the shared event loop once this test returns.
    let _stop_handling_wakes = ScopeGuard::new(|| producer.set_wake_handler(None));
    producer.suspend();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
    assert!(event_loop.pump_until(|| woken.load(Ordering::SeqCst), TEST_TIME_LIMIT));

    sleep_past_the_idle_timeout();
    event_loop.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
    assert_eq!(demuxer.samples_served(), 0);

    assert!(seek_to_resume_and_pump_until_woken_with_data(&event_loop, &*producer, Duration::zero()).is_some());
    assert!(demuxer.samples_served() > 0);
}

// A producer suspended at the end of its stream no longer reports that end, which may be stale for a new consumer.
#[test]
fn video_producer_suspended_at_the_end_of_its_stream_waits_for_a_seek() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack { demuxer, track } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let producer = try_create_producer(&event_loop, demuxer, &track);
    producer.start();
    assert!(event_loop.pump_until(
        || {
            let output = producer.peek();
            if output.frame.is_some() {
                producer.consume();
            }
            output.status == PipelineStatus::EndOfStream
        },
        TEST_TIME_LIMIT
    ));

    let woken = Arc::new(AtomicBool::new(false));
    let woken_by_handler = woken.clone();
    producer.set_wake_handler(Some(Box::new(move || woken_by_handler.store(true, Ordering::SeqCst))));
    let _stop_handling_wakes = ScopeGuard::new(|| producer.set_wake_handler(None));
    producer.suspend();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
    assert!(event_loop.pump_until(|| woken.load(Ordering::SeqCst), TEST_TIME_LIMIT));
    sleep_past_the_idle_timeout();
    event_loop.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);

    assert!(seek_to_resume_and_pump_until_woken_with_data(&event_loop, &*producer, Duration::zero()).is_some());
}

#[test]
fn video_producer_suspended_during_a_blocked_read_stops_reading() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let DemuxerAndTrack {
        demuxer: inner_demuxer,
        track,
    } = demuxer_and_video_track_for("./vp9_in_webm.webm");
    let demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    let producer = try_create_producer(&event_loop, demuxer.clone(), &track);
    producer.start();
    assert!(demuxer.wait_until_a_read_blocks(Duration::from_seconds(5)));

    producer.suspend();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
    let samples_served = demuxer.samples_served();
    demuxer.stop_blocking_reads();
    sleep_past_the_idle_timeout();
    event_loop.pump();
    assert_eq!(demuxer.samples_served(), samples_served);
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
}

// A seek requested before the suspension is not one that the consumer is still waiting for.
#[test]
fn video_producer_suspended_with_a_seek_pending_drops_that_seek() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());
    let producer = try_create_producer(&event_loop, demuxer, &tracks[0]);
    producer.start();
    assert!(event_loop.pump_until(|| producer.peek().status == PipelineStatus::HaveData, TEST_TIME_LIMIT));

    producer.seek(Duration::from_seconds(3), InvalidateHeldData::No);
    producer.suspend();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
    sleep_past_the_idle_timeout();
    event_loop.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);

    let Some(output) = seek_to_resume_and_pump_until_woken_with_data(&event_loop, &*producer, Duration::zero()) else {
        panic!("Expected data after seeking");
    };
    assert!(output.frame.unwrap().timestamp() < Duration::from_seconds(1));
}

#[test]
fn video_producer_suspends_while_frames_are_held_and_wakes_the_consumer() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedVideoProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();
    producer.start();

    // Hold every frame pool slot so the decoder parks waiting for a free slot, as it would behind
    // a paused sink holding frames downstream.
    let mut held_frames = Vec::new();
    assert!(event_loop.pump_until(
        || {
            let output = producer.peek();
            if let Some(frame) = output.frame {
                held_frames.push(frame);
                producer.consume();
            }
            held_frames.len() == VideoFramePool::MAX_SLOT_COUNT as usize
        },
        TEST_TIME_LIMIT
    ));

    // The queue is drained, so the last observed status is a waiting one and entering suspension must dispatch a wake.
    assert_eq!(producer.peek().status, PipelineStatus::Pending);
    // Run any wake dispatch still queued from draining the frames above, so the wait below only
    // observes the wake dispatched by entering suspension.
    event_loop.pump();
    let woken = Arc::new(AtomicBool::new(false));
    let woken_by_handler = woken.clone();
    producer.set_wake_handler(Some(Box::new(move || woken_by_handler.store(true, Ordering::SeqCst))));
    // A wake can still be queued on the shared event loop once this test returns.
    let _stop_handling_wakes = ScopeGuard::new(|| producer.set_wake_handler(None));
    assert!(event_loop.pump_until(|| woken.load(Ordering::SeqCst), TEST_TIME_LIMIT));
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);
}

#[test]
fn a_suspended_video_producer_describes_no_decoder_until_it_resumes() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer = try_create_producer(&event_loop, demuxer, &tracks[0]);
    producer.set_reports_debug_info(true);
    producer.start();

    let expect_decoding_described = || {
        let info = producer.debug_info();
        assert!(!info.decoding.is_suspended);
        assert!(info.decoding.decoder_name.is_some());
        assert!(info.decoding.codec.is_some());
        assert!(info.last_frame.is_some());
    };

    assert!(event_loop.pump_until(|| producer.peek().status == PipelineStatus::HaveData, TEST_TIME_LIMIT));
    expect_decoding_described();

    // The producer reports itself suspended at once, but releases its decoder once its decode thread gets to it.
    producer.suspend();
    assert!(event_loop.pump_until(|| producer.debug_info().decoding.is_suspended, TEST_TIME_LIMIT));
    let info = producer.debug_info();
    assert!(info.decoding.is_suspended);
    assert!(info.decoding.decoder_name.is_none());
    assert!(info.decoding.codec.is_none());
    assert!(info.last_frame.is_none());

    assert!(seek_to_resume_and_pump_until_woken_with_data(&event_loop, &*producer, Duration::zero()).is_some());
    expect_decoding_described();
}

// Does with a displaying sink's effects what the sink's owner does: it keeps the last status, and dispatches a deferred
// status from a task of its event loop.
struct DisplayingVideoSinkOwner {
    sink: Arc<DisplayingVideoSink>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
    last_dispatched_status: Arc<Mutex<Option<PipelineStatus>>>,
}

impl DisplayingVideoSinkOwner {
    fn new(sink: &Arc<DisplayingVideoSink>, event_loop: &Arc<ManuallyPumpedEventLoop>) -> Self {
        Self {
            sink: sink.clone(),
            event_loop: event_loop.clone(),
            last_dispatched_status: Arc::default(),
        }
    }

    fn apply(&self, effects: Vec<DisplayingVideoSinkEffect>) {
        for effect in effects {
            match effect {
                DisplayingVideoSinkEffect::Resize(_)
                | DisplayingVideoSinkEffect::PresentNeeded
                | DisplayingVideoSinkEffect::FreshnessChanged => {}
                DisplayingVideoSinkEffect::StateChanged { status, .. } => {
                    *self.last_dispatched_status.lock().unwrap() = Some(status);
                }
                DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id } => {
                    let weak_sink = Arc::downgrade(&self.sink);
                    let last_dispatched_status = self.last_dispatched_status.clone();
                    self.event_loop.handle().deferred_invoke(move || {
                        let Some(sink) = weak_sink.upgrade() else {
                            return;
                        };
                        if let Some((status, _)) = sink.dispatch_deferred_status(seek_id) {
                            *last_dispatched_status.lock().unwrap() = Some(status);
                        }
                    });
                }
            }
        }
    }

    // Applies the effects of the calls made since the last time, as the owner does once each call returns.
    fn apply_effects(&self) {
        self.apply(self.sink.take_effects());
    }

    fn update(&self, now: MonotonicTime) {
        let mut result = self.sink.update(now);
        self.apply(std::mem::take(&mut result.effects));
    }

    fn pump(&self) {
        self.apply_effects();
        self.event_loop.pump();
    }

    fn pump_until(&self, mut condition: impl FnMut() -> bool) -> bool {
        self.event_loop.pump_until(
            || {
                self.apply_effects();
                condition()
            },
            TEST_TIME_LIMIT,
        )
    }

    fn last_dispatched_status(&self) -> Option<PipelineStatus> {
        *self.last_dispatched_status.lock().unwrap()
    }
}

// The producer may suspend before the sink takes a frame, and the sink only resumes it on demand.
fn pump_until_the_sink_displays_a_frame(
    owner: &DisplayingVideoSinkOwner,
    sink: &DisplayingVideoSink,
    producer: &DecodedVideoProducer,
    clock: &dyn MediaClock,
) -> bool {
    owner.pump_until(|| {
        owner.update(MonotonicTime::now());
        if sink.current_frame().is_some() {
            return true;
        }
        if producer.peek().status == PipelineStatus::Suspended {
            sink.seek(clock.time_reader().current_time(), InvalidateHeldData::No);
            owner.apply_effects();
        }
        false
    })
}

#[test]
fn displaying_video_sink_reports_a_suspended_input_while_unticked() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedVideoProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();

    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = DisplayingVideoSinkOwner::new(&sink, &event_loop);
    let input: Arc<dyn VideoProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.set_ticking(true);
    owner.apply_effects();

    assert!(pump_until_the_sink_displays_a_frame(&owner, &sink, &producer, &*clock));

    // With no further ticks, the suspension wake is the sink's only signal, and it must forward the status to its user.
    assert!(owner.pump_until(|| owner.last_dispatched_status() == Some(PipelineStatus::Suspended)));
}

#[test]
fn displaying_video_sink_demand_seeks_a_suspended_input() {
    let _installed_decoders = install_test_video_decoders();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("big_buck_bunny_5s.webm");
    let demuxer = create_demuxer(stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedVideoProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();

    let clock = MonotonicMediaClock::try_create().unwrap();
    let sink = DisplayingVideoSink::try_create(clock.time_reader()).unwrap();
    let owner = DisplayingVideoSinkOwner::new(&sink, &event_loop);
    let input: Arc<dyn VideoProducer> = producer.clone();
    sink.connect_input(&input).unwrap();
    sink.set_ticking(true);
    owner.apply_effects();

    // Display the first frame, then leave the sink unticked until the producer suspends.
    assert!(pump_until_the_sink_displays_a_frame(&owner, &sink, &producer, &*clock));
    assert!(owner.pump_until(|| {
        sleep_past_the_idle_timeout();
        producer.peek().status == PipelineStatus::Suspended
    }));

    // Ticks while the displayed frame still covers the paused clock leave the input suspended.
    owner.update(MonotonicTime::now());
    owner.pump();
    assert_eq!(producer.peek().status, PipelineStatus::Suspended);

    // Seeking past the cached frames seeks the input, resuming decoding at the new position.
    let initial_frame = sink.current_frame().unwrap();
    clock.seek(Duration::from_seconds(1));
    sink.seek(Duration::from_seconds(1), InvalidateHeldData::No);
    owner.apply_effects();
    assert!(owner.pump_until(|| {
        owner.update(MonotonicTime::now());
        sink.current_frame()
            .is_some_and(|current_frame| !Arc::ptr_eq(&current_frame, &initial_frame))
    }));
    assert!(sink.current_frame().unwrap().timestamp() > initial_frame.timestamp());
}
