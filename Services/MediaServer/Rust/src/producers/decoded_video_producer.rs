/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::create_video_decoder;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, coded_frame_describes_its_codec, parsed_codec_for_coded_frame};
use libmedia_rust::codecs::non_reference_frame_detector::NonReferenceFrameDetector;
use libmedia_rust::codecs::stream_format_tracker::StreamFormatTracker;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, is_stream_control_flow};
use libmedia_rust::decoder_selection::VideoDecoderSelection;
use libmedia_rust::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader};
use libmedia_rust::frame_flags::{FrameFlags, has_flag};
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::media_stream::ReadBlocked;
use libmedia_rust::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler, is_waiting_for_data};
use libmedia_rust::playback_debug_info::{TrackDecodingDebugInfo, VideoFrameDebugInfo, VideoTrackDebugInfo};
use libmedia_rust::producers::video_producer::{VideoProducer, VideoProducerOutput};
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::synchronized_wake_handler::{HandlerSlot, SynchronizedWakeHandler};
use libmedia_rust::track::Track;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use libmedia_rust::video_decoder_registry::{CreatedVideoDecoder, VideoStreamTraits};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

pub type ErrorHandler = Box<dyn FnMut(DecoderError) + Send>;

// Retrieves coded data from a demuxer and decodes it asynchronously into video frames ready for display.
pub struct DecodedVideoProducer {
    thread_data: Arc<ThreadData>,
}

impl DecodedVideoProducer {
    pub const DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT: Duration = Duration::from_milliseconds(5_000);

    pub fn try_create(
        main_thread_event_loop: EventLoopHandle,
        demuxer: &Arc<dyn Demuxer>,
        track: &Track,
        auto_suspend_idle_timeout: Duration,
    ) -> DecoderErrorOr<Arc<DecodedVideoProducer>> {
        let reader = demuxer.create_context_for_track(track)?;
        let thread_data = Arc::new(ThreadData::new(
            main_thread_event_loop,
            demuxer,
            reader.control(),
            track,
            auto_suspend_idle_timeout,
        ));
        thread_data.set_read_unblocked_handler(None);
        let producer = Arc::new(DecodedVideoProducer::new(&thread_data));

        let thread = std::thread::Builder::new().name("Video Decoder".into()).spawn(move || {
            let mut decode_thread = DecodeThreadState::new(reader);
            thread_data.register_decode_thread(&decode_thread);
            thread_data.wait_for_start();
            while !thread_data.should_thread_exit() {
                if thread_data.handle_auto_suspension(&mut decode_thread) {
                    continue;
                }
                thread_data.handle_seek(&mut decode_thread);
                thread_data.push_data_and_decode_some_frames(&mut decode_thread);
            }
            thread_data.release_decoder(&mut decode_thread);
        });
        libmedia_rust::decoder_try_alloc!(thread);

        Ok(producer)
    }

    fn new(thread_state: &Arc<ThreadData>) -> Self {
        Self {
            thread_data: thread_state.clone(),
        }
    }

    pub fn set_error_handler(&self, handler: Option<ErrorHandler>) {
        self.thread_data.set_error_handler(handler);
    }

    // The track's source is also asked for a keyframe.
    pub fn set_keeps_decoding_past_corrupted_frames(&self, keeps: bool) {
        self.thread_data
            .keeps_decoding_past_corrupted_frames
            .store(keeps, Ordering::Relaxed);
    }

    // Called once a blocked read is able to continue, after the producer has stopped reporting Blocked. It runs on the
    // thread that delivered the data, under the demuxer's lock, so it must not block or take other locks.
    pub fn set_read_unblocked_handler(&self, handler: Option<Box<dyn FnMut() + Send>>) {
        self.thread_data.set_read_unblocked_handler(handler);
    }

    // Callable from any thread.
    pub fn set_checkpoint(&self, checkpoint: PipelineCheckpoint) {
        self.thread_data.set_checkpoint(checkpoint);
    }

    // While the producer reports debug info, it reads the parameters of the codec from each coded frame's headers, and
    // describes each frame it decodes and the decoder that decoded it. Starting to report goes back to the last
    // keyframe to read what came before.
    pub fn set_reports_debug_info(&self, reports: bool) {
        self.thread_data.set_reports_debug_info(reports);
    }

    // Callable from any thread.
    pub fn debug_info(&self) -> VideoTrackDebugInfo {
        self.thread_data.debug_info()
    }

    pub fn select_fast_seek_target(&self, timestamp: Duration, mode: SeekMode) -> Duration {
        self.thread_data.select_fast_seek_target(timestamp, mode)
    }
}

impl Drop for DecodedVideoProducer {
    fn drop(&mut self) {
        self.thread_data
            .demuxer_track_control
            .set_read_blocked_change_handler_for_track(None);
        self.thread_data.exit();
    }
}

impl MediaPipelineNode for DecodedVideoProducer {}

impl VideoProducer for DecodedVideoProducer {
    fn start(&self) {
        self.thread_data.start();
    }

    fn suspend(&self) {
        self.thread_data.suspend();
    }

    fn peek(&self) -> VideoProducerOutput {
        self.thread_data.peek()
    }

    fn consume(&self) {
        self.thread_data.consume();
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.thread_data.set_wake_handler(handler);
    }

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        self.thread_data.seek(timestamp, invalidate_held_data);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum RequestedState {
    None,
    Running,
    Exit,
}

enum Recovery {
    Resubmit,
    SkipFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum WaitResult {
    ContinueDecoding,
    ExitDecodeLoop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum SeekReason {
    Normal,
    DecoderResetNeeded,
    DataInvalidated,
}

struct AtomicSeekReason(AtomicU8);

impl AtomicSeekReason {
    const fn new(reason: SeekReason) -> Self {
        Self(AtomicU8::new(reason as u8))
    }

    fn load(&self, order: Ordering) -> SeekReason {
        match self.0.load(order) {
            0 => SeekReason::Normal,
            1 => SeekReason::DecoderResetNeeded,
            2 => SeekReason::DataInvalidated,
            _ => unreachable!(),
        }
    }

    fn store(&self, reason: SeekReason, order: Ordering) {
        self.0.store(reason as u8, order);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum SuspensionRequest {
    None,
    Automatic,
    FromConsumer,
}

struct State {
    frame_storage_was_freed: bool,
    requested_state: RequestedState,

    decode_thread_id: Option<ThreadId>,
    codec_configuration_needed_for_debug_info: bool,
    decoding_debug_info: TrackDecodingDebugInfo,
    last_frame_debug_info: Option<VideoFrameDebugInfo>,

    queue: VecDeque<Arc<VideoFrame>>,
    last_queued_frame: Option<Arc<VideoFrame>>,
    current_halting_status: PipelineStatus,
    decoder_has_decode_in_progress: bool,

    seek_timestamp: Duration,

    downstream_needs_wake: bool,

    last_consumer_activity: MonotonicTime,
    suspension_request: SuspensionRequest,
}

impl State {
    fn decode_thread_is_current_thread(&self) -> bool {
        self.decode_thread_id == Some(std::thread::current().id())
    }
}

// Shared with the decoder's storage-freed callback, which can outlive this ThreadData through frames still
// held downstream. The flag records a wake that arrived while the decode thread was outside the mutex,
// between an unsuccessful attempt to take output and the wait that follows it.
struct WaitState {
    mutex: Mutex<State>,
    condition: Condvar,
    output_should_interrupt_demuxer_reads: AtomicBool,
}

struct FramePassedByDecoder {
    timestamp: Duration,
    earliest_target_reachable_without_moving_demuxer: Duration,
}

struct DecodeThreadState {
    decode_thread_id: ThreadId,
    reader: Box<dyn DemuxerTrackReader>,
    decoder_codec_id: CodecID,
    decoder_was_created_for_alpha_coded_beside_pictures: bool,
    // As described by the latest frame received that carries a codec configuration.
    codec: ParsedCodec,
    decoder_selection: VideoDecoderSelection,
    decoder_that_failed_due_to_missing_features: VideoDecoderSelection,
    frame_awaiting_decoder_replacement: Option<CodedFrame>,
    intent_awaiting_decoder_replacement: DecodeIntent,
    // Created ahead of the drain, when the frame awaiting it is already known to suit another decoder.
    replacement_decoder: Option<CreatedVideoDecoder>,
    // Only the decode thread uses this, and only while reporting.
    format_tracker: Option<Box<StreamFormatTracker>>,
    decoder: Option<Box<dyn VideoDecoder>>,
    // Set while no decoder can be chosen until a frame of a stream without a configuration record carries an SPS.
    awaiting_sequence_parameter_set: bool,
    // The demuxer gives a configuration once, so a keyframe that no decoder took leaves it for the next keyframe.
    configuration_for_next_keyframe: Option<Box<[u8]>>,
    decoder_configuration: Option<Box<[u8]>>,
    non_reference_frame_detector: NonReferenceFrameDetector,
    decoder_needs_keyframe_next_seek: bool,
    decoder_is_draining_before_unavailable_data: bool,
    latest_frame_passed_by_decoder: Option<FramePassedByDecoder>,
    last_corrupted_frame_log_time: Option<MonotonicTime>,
}

impl DecodeThreadState {
    fn new(reader: Box<dyn DemuxerTrackReader>) -> Self {
        Self {
            decode_thread_id: std::thread::current().id(),
            reader,
            decoder_codec_id: CodecID::Unknown,
            decoder_was_created_for_alpha_coded_beside_pictures: false,
            codec: ParsedCodec::new(CodecID::Unknown),
            decoder_selection: VideoDecoderSelection::default(),
            decoder_that_failed_due_to_missing_features: VideoDecoderSelection::default(),
            frame_awaiting_decoder_replacement: None,
            intent_awaiting_decoder_replacement: DecodeIntent::Output,
            replacement_decoder: None,
            format_tracker: None,
            decoder: None,
            awaiting_sequence_parameter_set: false,
            configuration_for_next_keyframe: None,
            decoder_configuration: None,
            non_reference_frame_detector: NonReferenceFrameDetector::default(),
            decoder_needs_keyframe_next_seek: false,
            decoder_is_draining_before_unavailable_data: false,
            latest_frame_passed_by_decoder: None,
            last_corrupted_frame_log_time: None,
        }
    }

    fn is_current_thread(&self) -> bool {
        self.decode_thread_id == std::thread::current().id()
    }

    fn note_frame_passed_by_decoder(
        &mut self,
        timestamp: Duration,
        earliest_target_reachable_without_moving_demuxer: Duration,
    ) {
        assert!(self.is_current_thread());
        if let Some(latest_frame_passed_by_decoder) = &self.latest_frame_passed_by_decoder
            && timestamp < latest_frame_passed_by_decoder.timestamp
        {
            return;
        }
        self.latest_frame_passed_by_decoder = Some(FramePassedByDecoder {
            timestamp,
            earliest_target_reachable_without_moving_demuxer,
        });
    }

    fn decoder_has_passed_a_frame_needed_for(&self, target: Duration) -> bool {
        assert!(self.is_current_thread());
        let Some(latest_frame_passed_by_decoder) = &self.latest_frame_passed_by_decoder else {
            return false;
        };
        target < latest_frame_passed_by_decoder.earliest_target_reachable_without_moving_demuxer
    }
}

struct ThreadData {
    main_thread_event_loop: EventLoopHandle,

    wait_state: Arc<WaitState>,

    demuxer: Arc<dyn Demuxer>,
    demuxer_track_control: Arc<dyn DemuxerTrackControl>,
    track: Track,
    reports_debug_info: AtomicBool,
    keeps_decoding_past_corrupted_frames: AtomicBool,

    error_handler: HandlerSlot<ErrorHandler>,
    // Set by the demuxer under its own lock, which may be taken while ours is held.
    demuxer_read_is_blocked: AtomicBool,
    checkpoint: AtomicU64,

    last_processed_seek_id: AtomicU32,
    seek_id: AtomicU32,
    seek_reason: AtomicSeekReason,

    wake_handler: SynchronizedWakeHandler,

    auto_suspend_idle_timeout: Duration,
}

fn debug_info_of_frame(frame: &VideoFrame) -> VideoFrameDebugInfo {
    VideoFrameDebugInfo {
        metadata: VideoFrameMetadata::for_frame(frame),
        surface_format: frame.surface().map(|surface| surface.describe_format()),
    }
}

impl ThreadData {
    fn peek(&self) -> VideoProducerOutput {
        let mut locker = self.take_lock();
        assert!(!locker.decode_thread_is_current_thread());
        Self::note_consumer_activity_while_locked(&mut locker);
        let output = self.peek_while_locked(&locker);
        locker.downstream_needs_wake = is_waiting_for_data(output.status);
        output
    }

    fn read_is_blocked_while_locked(&self, state: &State) -> bool {
        self.demuxer_read_is_blocked.load(Ordering::SeqCst) && !state.decoder_has_decode_in_progress
    }

    fn peek_while_locked(&self, state: &State) -> VideoProducerOutput {
        // A read stops being reported as blocked before its unblocked handler sets a checkpoint, so the checkpoint is
        // read first.
        let checkpoint = self.checkpoint.load(Ordering::SeqCst);
        if state.suspension_request == SuspensionRequest::FromConsumer {
            return VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Suspended,
                checkpoint,
            };
        }
        let read_is_blocked = self.read_is_blocked_while_locked(state);
        if self.last_processed_seek_id.load(Ordering::SeqCst) != self.seek_id.load(Ordering::SeqCst) {
            let mut status = PipelineStatus::Pending;
            if read_is_blocked {
                status = PipelineStatus::Blocked;
            }
            return VideoProducerOutput {
                frame: None,
                status,
                checkpoint,
            };
        }
        if let Some(head) = state.queue.front() {
            return VideoProducerOutput {
                frame: Some(head.clone()),
                status: PipelineStatus::HaveData,
                checkpoint,
            };
        }
        if state.current_halting_status == PipelineStatus::Pending && read_is_blocked {
            return VideoProducerOutput {
                frame: None,
                status: PipelineStatus::Blocked,
                checkpoint,
            };
        }
        VideoProducerOutput {
            frame: None,
            status: state.current_halting_status,
            checkpoint,
        }
    }

    fn consume(&self) {
        // Hold the frame until after the mutex is unlocked, or our pool slot freed callback may reentrantly lock.
        let frame = {
            let mut locker = self.take_lock();
            assert!(!locker.decode_thread_is_current_thread());
            Self::note_consumer_activity_while_locked(&mut locker);
            let Some(frame) = locker.queue.pop_front() else {
                return;
            };
            self.wake();
            frame
        };
        drop(frame);
    }

    fn enter_halting_state(
        self: &Arc<Self>,
        state: &mut State,
        decode_thread: &mut DecodeThreadState,
        status: PipelineStatus,
        error: Option<DecoderError>,
    ) {
        assert!(
            error
                .as_ref()
                .is_none_or(|error| !is_stream_control_flow(error.category()))
        );

        assert!(status == PipelineStatus::EndOfStream || status == PipelineStatus::Error);
        state.current_halting_status = status;
        if status == PipelineStatus::Error {
            decode_thread.replacement_decoder = None;
        }
        if let Some(error) = error {
            self.invoke_on_main_thread_while_locked(state, move |self_| {
                self_.dispatch_error(error);
            });
        }
        self.dispatch_wake_if_needed_while_locked(state);
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.wake_handler.set(handler);
    }

    fn dispatch_wake_if_needed_while_locked(self: &Arc<Self>, state: &mut State) {
        if !state.downstream_needs_wake {
            return;
        }
        let seek_id = self.seek_id.load(Ordering::SeqCst);
        self.invoke_on_main_thread_while_locked(state, move |self_| {
            if self_.seek_id.load(Ordering::SeqCst) != seek_id {
                return;
            }
            self_.wake_handler.dispatch();
        });
        state.downstream_needs_wake = false;
    }

    fn new(
        main_thread_event_loop: EventLoopHandle,
        demuxer: &Arc<dyn Demuxer>,
        demuxer_track_control: Arc<dyn DemuxerTrackControl>,
        track: &Track,
        auto_suspend_idle_timeout: Duration,
    ) -> Self {
        Self {
            main_thread_event_loop,
            wait_state: Arc::new(WaitState {
                mutex: Mutex::new(State {
                    frame_storage_was_freed: false,
                    requested_state: RequestedState::None,
                    decode_thread_id: None,
                    codec_configuration_needed_for_debug_info: false,
                    decoding_debug_info: TrackDecodingDebugInfo::default(),
                    last_frame_debug_info: None,
                    queue: VecDeque::new(),
                    last_queued_frame: None,
                    current_halting_status: PipelineStatus::Pending,
                    decoder_has_decode_in_progress: false,
                    seek_timestamp: Duration::zero(),
                    downstream_needs_wake: true,
                    last_consumer_activity: MonotonicTime::now(),
                    suspension_request: SuspensionRequest::None,
                }),
                condition: Condvar::new(),
                output_should_interrupt_demuxer_reads: AtomicBool::new(false),
            }),
            demuxer: demuxer.clone(),
            demuxer_track_control,
            track: track.clone(),
            reports_debug_info: AtomicBool::new(false),
            keeps_decoding_past_corrupted_frames: AtomicBool::new(false),
            error_handler: HandlerSlot::new(),
            demuxer_read_is_blocked: AtomicBool::new(false),
            checkpoint: AtomicU64::new(0),
            last_processed_seek_id: AtomicU32::new(0),
            seek_id: AtomicU32::new(0),
            seek_reason: AtomicSeekReason::new(SeekReason::Normal),
            wake_handler: SynchronizedWakeHandler::new(),
            auto_suspend_idle_timeout,
        }
    }

    fn set_read_unblocked_handler(self: &Arc<Self>, mut on_read_unblocked: Option<Box<dyn FnMut() + Send>>) {
        let weak_self = Arc::downgrade(self);
        self.demuxer_track_control
            .set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
                let Some(self_) = weak_self.upgrade() else {
                    return;
                };
                self_
                    .demuxer_read_is_blocked
                    .store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
                if blocked == ReadBlocked::No
                    && let Some(on_read_unblocked) = &mut on_read_unblocked
                {
                    on_read_unblocked();
                }
                self_.dispatch_wake_later();
            })));
    }

    fn set_checkpoint(self: &Arc<Self>, checkpoint: PipelineCheckpoint) {
        self.checkpoint.store(checkpoint, Ordering::SeqCst);
        self.clone().dispatch_wake_later();
    }

    // Takes a reference for the main thread to release, so that the caller cannot be the one that releases the last.
    fn dispatch_wake_later(self: Arc<Self>) {
        let main_thread_event_loop = self.main_thread_event_loop.clone();
        main_thread_event_loop.deferred_invoke(move || {
            let mut locker = self.take_lock();
            self.dispatch_wake_if_needed_while_locked(&mut locker);
        });
    }

    fn replace_decoder_once_drained(
        decode_thread: &mut DecodeThreadState,
        frame: &CodedFrame,
        intent: DecodeIntent,
        replacement: Option<CreatedVideoDecoder>,
    ) {
        decode_thread.frame_awaiting_decoder_replacement = Some(frame.clone());
        decode_thread.intent_awaiting_decoder_replacement = intent;
        decode_thread.replacement_decoder = replacement;
        decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
    }

    fn receive_into_decoder(
        &self,
        decode_thread: &mut DecodeThreadState,
        frame: &CodedFrame,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        if decode_thread.non_reference_frame_detector.frame_is_non_reference(frame) && intent == DecodeIntent::Reference
        {
            return Ok(());
        }

        let receive_result = decode_thread
            .decoder
            .as_mut()
            .unwrap()
            .receive_coded_data(frame, intent);

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            self.record_decoder_fallback(decode_thread, error);
            decode_thread.decoder_that_failed_due_to_missing_features = decode_thread.decoder_selection;
            Self::replace_decoder_once_drained(decode_thread, frame, intent, None);
            return Ok(());
        }

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::EndOfStream
        {
            ak::dbgln!(
                "DecodedVideoProducer: Decoder refused a frame at {} after reaching EOS",
                frame.presentation_timestamp()
            );
            return Ok(());
        }

        receive_result
    }

    fn create_decoder_for_frame(
        decode_thread: &DecodeThreadState,
        frame: &CodedFrame,
        after: VideoDecoderSelection,
    ) -> DecoderErrorOr<CreatedVideoDecoder> {
        let Some(codec_initialization_data) = frame.new_codec_configuration() else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Coded frame starting a decode sequence carries no codec configuration",
            ));
        };
        let traits = VideoStreamTraits {
            has_alpha_coded_beside_pictures: has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures),
        };
        create_video_decoder(&decode_thread.codec, codec_initialization_data, after, &traits)
    }

    fn keep_configuration_for_next_keyframe(decode_thread: &mut DecodeThreadState, frame: &CodedFrame) {
        if let Some(configuration) = frame.new_codec_configuration() {
            decode_thread.configuration_for_next_keyframe = Some(Box::from(configuration));
        }
    }

    fn install_decoder(
        &self,
        decode_thread: &mut DecodeThreadState,
        created_decoder: CreatedVideoDecoder,
        frame: &CodedFrame,
    ) {
        decode_thread.configuration_for_next_keyframe = None;
        decode_thread.decoder_configuration = frame.new_codec_configuration().map(Box::from);
        let decoder = decode_thread.decoder.insert(created_decoder.decoder);
        decode_thread.decoder_selection = created_decoder.selection;
        // Only the decode thread waits for storage, so a release on the decode thread itself never needs a wake:
        // its next attempt to take output comes after this release in program order.
        let wait_state = self.wait_state.clone();
        let decode_thread_id = decode_thread.decode_thread_id;
        decoder.set_storage_freed_callback(Some(Box::new(move || {
            if decode_thread_id == std::thread::current().id() {
                return;
            }
            let mut locker = wait_state.mutex.lock().unwrap();
            locker.frame_storage_was_freed = true;
            wait_state.condition.notify_all();
        })));
        // A decode that finishes while the decode thread reads coded data is handled as soon as the read returns,
        // either to take its output or to report that the read has become blocked when output runs out.
        let wait_state = self.wait_state.clone();
        let demuxer_track_control = self.demuxer_track_control.clone();
        decoder.set_decode_completed_callback(Some(Box::new(move |_| {
            if wait_state.output_should_interrupt_demuxer_reads.load(Ordering::Relaxed) {
                demuxer_track_control.set_blocking_reads_aborted_for_track();
            }
        })));
        decode_thread.decoder_codec_id = frame.codec_id();
        decode_thread.decoder_was_created_for_alpha_coded_beside_pictures =
            has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures);
        self.update_decoder_name_in_debug_info(decode_thread);
    }

    fn update_decoder_name_in_debug_info(&self, decode_thread: &DecodeThreadState) {
        let decoder_name = decode_thread.decoder.as_ref().unwrap().name();
        let mut locker = self.take_lock();
        locker.decoding_debug_info.decoder_name = Some(decoder_name);
    }

    fn record_decoder_fallback(&self, decode_thread: &DecodeThreadState, error: &DecoderError) {
        let mut locker = self.take_lock();
        Self::record_decoder_fallback_while_locked(&mut locker, decode_thread, error);
    }

    fn record_decoder_fallback_while_locked(
        state: &mut State,
        decode_thread: &DecodeThreadState,
        error: &DecoderError,
    ) {
        state
            .decoding_debug_info
            .record_fallback(decode_thread.decoder.as_ref().unwrap().name(), error.clone());
    }

    fn set_reports_debug_info(&self, reports: bool) {
        if self.reports_debug_info.swap(reports, Ordering::SeqCst) == reports || !reports {
            return;
        }

        // A producer that hasn't started, or that has suspended itself, reads its configuration from a keyframe when it
        // next decodes. One that is decoding has already passed the headers that describe what it decodes, so it goes
        // back to read them.
        let mut locker = self.take_lock();
        if locker.requested_state != RequestedState::Running || locker.suspension_request != SuspensionRequest::None {
            return;
        }
        if locker.current_halting_status == PipelineStatus::Error {
            return;
        }
        locker.codec_configuration_needed_for_debug_info = true;
        self.seek_to_resubmit_while_locked(&mut locker);
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        self.wake();
    }

    fn update_codec_in_debug_info(&self, decode_thread: &mut DecodeThreadState, frame: &CodedFrame) {
        assert!(decode_thread.is_current_thread());
        if !self.reports_debug_info.load(Ordering::Relaxed) {
            return;
        }

        let mut changed = false;
        if decode_thread
            .format_tracker
            .as_ref()
            .is_none_or(|format_tracker| format_tracker.codec_id() != frame.codec_id())
        {
            let mut configured_codec = ParsedCodec::new(frame.codec_id());
            if decode_thread.codec.codec_id() == frame.codec_id() {
                configured_codec = decode_thread.codec;
            }
            let Ok(tracker) = StreamFormatTracker::create(&configured_codec, &[]) else {
                return;
            };
            decode_thread.format_tracker = Some(tracker);
            changed = true;
        }
        let format_tracker = decode_thread.format_tracker.as_mut().unwrap();
        // A frame the tracker cannot read says nothing new about the stream.
        if matches!(format_tracker.apply_coded_frame(frame), Ok(true)) {
            changed = true;
        }
        if !changed {
            return;
        }

        let mut locker = self.take_lock();
        locker.decoding_debug_info.codec = Some(*format_tracker.parsed_codec());
    }

    fn debug_info(&self) -> VideoTrackDebugInfo {
        let locker = self.take_lock();
        VideoTrackDebugInfo {
            track: self.track.clone(),
            decoding: locker.decoding_debug_info.clone(),
            last_frame: locker.last_frame_debug_info.clone(),
        }
    }

    fn wait_for_another_seek_or_exit(&self, seek_id: u32) {
        let locker = self.take_lock();
        drop(
            self.wait_state
                .condition
                .wait_while(locker, |locker| {
                    self.seek_id.load(Ordering::SeqCst) == seek_id
                        && !Self::should_break_out_of_loop_while_locked(locker)
                })
                .unwrap(),
        );
    }

    fn check_if_seek_is_needed_or_allow_demuxer_reads(&self, seek_id: u32) -> bool {
        let locker = self.take_lock();
        if self.seek_id.load(Ordering::SeqCst) != seek_id || Self::should_break_out_of_loop_while_locked(&locker) {
            return true;
        }
        self.demuxer_track_control.reset_blocking_reads_aborted_for_track();
        self.wait_state
            .output_should_interrupt_demuxer_reads
            .store(true, Ordering::Relaxed);
        false
    }

    fn note_whether_decoder_has_decode_in_progress(&self, decode_thread: &DecodeThreadState) {
        assert!(decode_thread.is_current_thread());
        let mut locker = self.take_lock();
        locker.decoder_has_decode_in_progress = decode_thread
            .decoder
            .as_ref()
            .is_some_and(|decoder| decoder.has_any_decode_in_progress());
    }

    fn receive_coded_frame(
        &self,
        decode_thread: &mut DecodeThreadState,
        frame: &CodedFrame,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        assert!(decode_thread.frame_awaiting_decoder_replacement.is_none());
        let frame_with_kept_configuration;
        let mut frame = frame;
        if decode_thread.decoder.is_none() && decode_thread.configuration_for_next_keyframe.is_some() {
            if !has_flag(frame.flags(), FrameFlags::Keyframe) {
                Self::keep_configuration_for_next_keyframe(decode_thread, frame);
                return Ok(());
            }
            if frame.new_codec_configuration().is_none()
                && let Some(configuration) = &decode_thread.configuration_for_next_keyframe
            {
                let mut copy = frame.clone();
                copy.set_new_codec_configuration(configuration.clone());
                frame_with_kept_configuration = copy;
                frame = &frame_with_kept_configuration;
            }
        }
        // The frames after one that was skipped for lacking an SPS start the decode sequence in its place.
        let frame_with_configuration;
        if decode_thread.awaiting_sequence_parameter_set && frame.new_codec_configuration().is_none() {
            let mut copy = frame.clone();
            copy.set_new_codec_configuration(Box::default());
            frame_with_configuration = copy;
            frame = &frame_with_configuration;
        }
        if frame.new_codec_configuration().is_some() {
            decode_thread.codec = parsed_codec_for_coded_frame(frame, self.track.parsed_codec());
        }
        self.update_codec_in_debug_info(decode_thread, frame);
        // A stream that gains or loses alpha coded beside its pictures needs another decoder, as one of another codec
        // does.
        let stream_kind_changed = decode_thread.decoder_codec_id != frame.codec_id()
            || decode_thread.decoder_was_created_for_alpha_coded_beside_pictures
                != has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures);
        if decode_thread.decoder.is_none() {
            decode_thread.awaiting_sequence_parameter_set = !coded_frame_describes_its_codec(frame);
            if decode_thread.awaiting_sequence_parameter_set {
                return Ok(());
            }
            // A decoder that could not decode the stream is passed over for the next one. A stream of another kind is
            // offered every decoder again.
            let mut decoder_to_pass_over =
                std::mem::take(&mut decode_thread.decoder_that_failed_due_to_missing_features);
            if stream_kind_changed {
                decoder_to_pass_over = VideoDecoderSelection::default();
            }
            let created_decoder = Self::create_decoder_for_frame(decode_thread, frame, decoder_to_pass_over)
                .inspect_err(|_| Self::keep_configuration_for_next_keyframe(decode_thread, frame))?;
            self.install_decoder(decode_thread, created_decoder, frame);
            return self.receive_into_decoder(decode_thread, frame, intent);
        }

        if stream_kind_changed && frame.new_codec_configuration().is_none() {
            Self::replace_decoder_once_drained(decode_thread, frame, intent, None);
            return Ok(());
        }
        // A new kind of stream or configuration may suit a higher-priority decoder than the one decoding now, so a
        // decoder is created from the top again, and replaces the current one only if it is a different decoder.
        if frame.new_codec_configuration().is_some() {
            let replacement_or_error =
                Self::create_decoder_for_frame(decode_thread, frame, VideoDecoderSelection::default());
            if replacement_or_error.is_err() && !stream_kind_changed {
                return self.receive_into_decoder(decode_thread, frame, intent);
            }
            let replacement = replacement_or_error?;
            if stream_kind_changed || replacement.selection != decode_thread.decoder_selection {
                Self::replace_decoder_once_drained(decode_thread, frame, intent, Some(replacement));
                return Ok(());
            }
        }
        self.receive_into_decoder(decode_thread, frame, intent)
    }

    fn replace_drained_decoder(&self, decode_thread: &mut DecodeThreadState) -> DecoderErrorOr<bool> {
        let Some(frame) = decode_thread.frame_awaiting_decoder_replacement.take() else {
            return Ok(false);
        };
        let intent = decode_thread.intent_awaiting_decoder_replacement;
        let mut replacement = decode_thread.replacement_decoder.take();
        decode_thread.decoder = None;
        if replacement.is_none() {
            if frame.new_codec_configuration().is_none() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsResubmission,
                    "The frame awaiting a new decoder carries no codec configuration",
                ));
            }
            let decoder_to_pass_over = std::mem::take(&mut decode_thread.decoder_that_failed_due_to_missing_features);
            replacement = Some(
                Self::create_decoder_for_frame(decode_thread, &frame, decoder_to_pass_over)
                    .inspect_err(|_| Self::keep_configuration_for_next_keyframe(decode_thread, &frame))?,
            );
        }
        self.install_decoder(decode_thread, replacement.unwrap(), &frame);
        self.receive_into_decoder(decode_thread, &frame, intent)?;
        Ok(true)
    }

    fn release_decoder(&self, decode_thread: &mut DecodeThreadState) {
        assert!(decode_thread.is_current_thread());
        let _locker = self.take_lock();
        decode_thread.decoder = None;
    }

    fn set_error_handler(&self, handler: Option<ErrorHandler>) {
        self.error_handler.set(handler);
    }

    fn start(&self) {
        let mut locker = self.take_lock();
        if locker.requested_state != RequestedState::None {
            return;
        }
        locker.requested_state = RequestedState::Running;
        locker.last_consumer_activity = MonotonicTime::now();
        self.wake();
    }

    fn suspend(self: &Arc<Self>) {
        let mut locker = self.take_lock();
        assert!(!locker.decode_thread_is_current_thread());
        if locker.requested_state == RequestedState::Exit {
            return;
        }
        if locker.requested_state == RequestedState::None {
            locker.requested_state = RequestedState::Running;
            locker.last_consumer_activity = MonotonicTime::now();
        }
        locker.suspension_request = SuspensionRequest::FromConsumer;
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        self.demuxer_read_is_blocked.store(false, Ordering::SeqCst);
        locker.downstream_needs_wake = true;
        self.dispatch_wake_if_needed_while_locked(&mut locker);
        self.wake();
    }

    fn exit(&self) {
        let mut locker = self.take_lock();
        locker.requested_state = RequestedState::Exit;
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        self.wake();
    }

    fn note_consumer_activity_while_locked(state: &mut State) {
        state.last_consumer_activity = MonotonicTime::now();
        if state.suspension_request == SuspensionRequest::Automatic {
            state.suspension_request = SuspensionRequest::None;
        }
    }

    fn wait_for_frame_storage_while_locked<'a>(
        &'a self,
        mut locker: MutexGuard<'a, State>,
    ) -> (MutexGuard<'a, State>, WaitResult) {
        if locker.requested_state != RequestedState::Running || locker.suspension_request != SuspensionRequest::None {
            return (locker, WaitResult::ExitDecodeLoop);
        }

        let idle_at = locker.last_consumer_activity + self.auto_suspend_idle_timeout;
        let now = MonotonicTime::now();
        if now < idle_at {
            let (reacquired_locker, wait_result) = self
                .wait_state
                .condition
                .wait_timeout(locker, (idle_at - now).to_std_duration())
                .unwrap();
            locker = reacquired_locker;
            if !wait_result.timed_out() {
                return (locker, WaitResult::ContinueDecoding);
            }
            if MonotonicTime::now() < idle_at {
                return (locker, WaitResult::ContinueDecoding);
            }
        }

        if locker.suspension_request == SuspensionRequest::None {
            locker.suspension_request = SuspensionRequest::Automatic;
        }
        (locker, WaitResult::ExitDecodeLoop)
    }

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData) {
        let mut locker = self.take_lock();
        assert!(!locker.decode_thread_is_current_thread());
        Self::note_consumer_activity_while_locked(&mut locker);
        locker.suspension_request = SuspensionRequest::None;
        locker.downstream_needs_wake = true;

        if invalidate_held_data == InvalidateHeldData::Yes {
            self.seek_reason.store(SeekReason::DataInvalidated, Ordering::Relaxed);
        }

        self.seek_id.fetch_add(1, Ordering::SeqCst);
        locker.seek_timestamp = timestamp;
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        // The aborted read reports that it stopped blocking only once the decode thread wakes.
        self.demuxer_read_is_blocked.store(false, Ordering::SeqCst);
        self.wake();
    }

    fn select_fast_seek_target(&self, target: Duration, mode: SeekMode) -> Duration {
        self.demuxer
            .select_fast_seek_target_for_track(&self.track, target, mode)
    }

    fn register_decode_thread(&self, decode_thread: &DecodeThreadState) {
        let mut locker = self.take_lock();
        assert!(locker.decode_thread_id.is_none());
        locker.decode_thread_id = Some(decode_thread.decode_thread_id);
    }

    fn wait_for_start(&self) {
        let locker = self.take_lock();
        drop(
            self.wait_state
                .condition
                .wait_while(locker, |locker| locker.requested_state == RequestedState::None)
                .unwrap(),
        );
    }

    fn should_break_out_of_loop_while_locked(state: &State) -> bool {
        state.requested_state == RequestedState::Exit || state.suspension_request == SuspensionRequest::FromConsumer
    }

    fn should_thread_exit(&self) -> bool {
        let locker = self.take_lock();
        locker.requested_state == RequestedState::Exit
    }

    fn invoke_on_main_thread_while_locked(
        self: &Arc<Self>,
        state: &State,
        invokee: impl FnOnce(&Arc<ThreadData>) + Send + 'static,
    ) {
        if state.requested_state == RequestedState::Exit {
            return;
        }
        let self_ = self.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            invokee(&self_);
        });
    }

    fn handle_auto_suspension(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) -> bool {
        assert!(decode_thread.is_current_thread());
        let mut locker = self.take_lock();
        if locker.suspension_request == SuspensionRequest::None {
            return false;
        }
        locker.queue.clear();
        locker.last_queued_frame = None;
        decode_thread.decoder = None;
        decode_thread.frame_awaiting_decoder_replacement = None;
        decode_thread.replacement_decoder = None;
        decode_thread.format_tracker = None;
        locker.decoding_debug_info = TrackDecodingDebugInfo::default();
        locker.decoding_debug_info.is_suspended = true;
        locker.last_frame_debug_info = None;
        // A seek requested before the consumer suspended us is one that no consumer waits for anymore.
        if std::mem::replace(&mut locker.suspension_request, SuspensionRequest::None) == SuspensionRequest::FromConsumer
        {
            self.resolve_seek(self.seek_id.load(Ordering::SeqCst));
        }
        locker.current_halting_status = PipelineStatus::Suspended;
        // The consumer's last peek predates the suspension, so wake it regardless of what it saw.
        locker.downstream_needs_wake = true;
        self.dispatch_wake_if_needed_while_locked(&mut locker);

        loop {
            if locker.requested_state == RequestedState::Exit {
                return true;
            }
            if self.last_processed_seek_id.load(Ordering::SeqCst) != self.seek_id.load(Ordering::SeqCst) {
                break;
            }
            locker = self.wait_state.condition.wait(locker).unwrap();
        }
        locker.current_halting_status = PipelineStatus::Pending;
        locker.decoding_debug_info.is_suspended = false;

        true
    }

    fn queue_frame(self: &Arc<Self>, state: &mut State, frame: &Arc<VideoFrame>) {
        state.queue.push_back(frame.clone());
        state.last_queued_frame = Some(frame.clone());
        if self.reports_debug_info.load(Ordering::Relaxed) {
            state.last_frame_debug_info = Some(debug_info_of_frame(frame));
        }
        self.dispatch_wake_if_needed_while_locked(state);
    }

    fn dispatch_error(&self, error: DecoderError) {
        self.error_handler.call(|handler| handler(error));
    }

    fn is_within_available_range_while_locked(state: &State, timestamp: Duration) -> bool {
        let is_at_end_of_stream = state.current_halting_status == PipelineStatus::EndOfStream;
        let (Some(head), Some(tail)) = (state.queue.front(), state.queue.back()) else {
            return is_at_end_of_stream
                && state
                    .last_queued_frame
                    .as_ref()
                    .is_some_and(|last_queued_frame| timestamp >= last_queued_frame.timestamp());
        };
        if timestamp < head.timestamp() {
            return false;
        }
        is_at_end_of_stream || timestamp < tail.end()
    }

    fn re_emit_last_frame_if_at_end_of_stream_while_locked(self: &Arc<Self>, state: &mut State) {
        if state.current_halting_status != PipelineStatus::EndOfStream || !state.queue.is_empty() {
            return;
        }
        let Some(last_queued_frame) = state.last_queued_frame.clone() else {
            return;
        };
        self.queue_frame(state, &last_queued_frame);
    }

    fn resolve_seek(&self, seek_id: u32) {
        self.last_processed_seek_id.store(seek_id, Ordering::SeqCst);
    }

    // Returns how decoding goes on past the error, or nothing if the error must be reported.
    fn recover_from_error(&self, decode_thread: &mut DecodeThreadState, error: &DecoderError) -> Option<Recovery> {
        if error.category() == DecoderErrorCategory::NeedsResubmission {
            let mut locker = self.take_lock();
            self.seek_to_resubmit_while_locked(&mut locker);
            return Some(Recovery::Resubmit);
        }
        if decode_thread.decoder.is_some() && error.category() == DecoderErrorCategory::NotImplemented {
            let mut locker = self.take_lock();
            Self::record_decoder_fallback_while_locked(&mut locker, decode_thread, error);
            decode_thread.decoder_that_failed_due_to_missing_features = decode_thread.decoder_selection;
            decode_thread.decoder = None;
            self.seek_to_resubmit_while_locked(&mut locker);
            return Some(Recovery::Resubmit);
        }
        if !self.keeps_decoding_past_corrupted_frames.load(Ordering::Relaxed)
            || matches!(
                error.category(),
                DecoderErrorCategory::EndOfStream
                    | DecoderErrorCategory::NeedsMoreInput
                    | DecoderErrorCategory::TryAgain
            )
        {
            return None;
        }
        // A decoder that failed other than on one frame isn't used again, and a new one starts at the next keyframe.
        if decode_thread.decoder.is_some() && error.category() != DecoderErrorCategory::Corrupted {
            self.release_decoder(decode_thread);
            decode_thread.configuration_for_next_keyframe = decode_thread.decoder_configuration.take();
        }

        // Every frame until the next keyframe may fail, so this is logged at most once a second.
        let now = MonotonicTime::now_coarse();
        if decode_thread
            .last_corrupted_frame_log_time
            .is_none_or(|last_log_time| now - last_log_time >= Duration::from_seconds(1))
        {
            decode_thread.last_corrupted_frame_log_time = Some(now);
            ak::dbgln!(
                "DecodedVideoProducer: Skipping frames of track {} that failed to decode: {}",
                self.track.identifier(),
                error.description()
            );
        }
        self.demuxer_track_control.request_keyframe_for_track();
        Some(Recovery::SkipFrame)
    }

    fn seek_to_resubmit_while_locked(&self, state: &mut State) {
        if self.seek_reason.load(Ordering::Relaxed) == SeekReason::Normal {
            self.seek_reason
                .store(SeekReason::DecoderResetNeeded, Ordering::Relaxed);
        }
        let seek_is_pending = self.last_processed_seek_id.load(Ordering::SeqCst) != self.seek_id.load(Ordering::SeqCst);
        self.seek_id.fetch_add(1, Ordering::SeqCst);
        // Interrupt the decode loop without hiding the held frames from peek().
        if !seek_is_pending {
            self.last_processed_seek_id
                .store(self.seek_id.load(Ordering::SeqCst), Ordering::SeqCst);
        }
        state.downstream_needs_wake = true;
    }

    fn resolve_handled_seek_while_locked(&self, _state: &State, seek_id: u32) {
        self.resolve_seek(seek_id);
        if self.seek_id.load(Ordering::SeqCst) == seek_id {
            self.seek_reason.store(SeekReason::Normal, Ordering::Relaxed);
        }
    }

    fn handle_error_while_seeking(
        self: &Arc<Self>,
        decode_thread: &mut DecodeThreadState,
        seek_id: u32,
        error: DecoderError,
    ) {
        let mut locker = self.take_lock();
        decode_thread.decoder_needs_keyframe_next_seek = true;
        self.enter_halting_state(&mut locker, decode_thread, PipelineStatus::Error, Some(error));
        self.resolve_handled_seek_while_locked(&locker, seek_id);
    }

    fn handle_seek(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) {
        assert!(decode_thread.is_current_thread());

        let mut seek_id = self.seek_id.load(Ordering::Relaxed);
        let mut seek_was_externally_requested = seek_id != self.last_processed_seek_id.load(Ordering::Relaxed);
        let mut seek_reason = self.seek_reason.load(Ordering::Relaxed);
        if !seek_was_externally_requested && seek_reason != SeekReason::DecoderResetNeeded {
            return;
        }

        let mut timestamp;
        let mut last_frame: Option<Arc<VideoFrame>> = None;

        let mut has_clamped_target = false;
        let mut codec_configuration_needed_for_debug_info = false;
        loop {
            let mut decoder_has_passed_the_target = false;
            {
                let mut locker = self.take_lock();
                seek_id = self.seek_id.load(Ordering::Relaxed);
                seek_was_externally_requested = seek_id != self.last_processed_seek_id.load(Ordering::SeqCst);
                seek_reason = self.seek_reason.load(Ordering::Relaxed);

                timestamp = locker.seek_timestamp;
                if Self::should_break_out_of_loop_while_locked(&locker) {
                    return;
                }
                self.demuxer_track_control.reset_blocking_reads_aborted_for_track();
                self.wait_state
                    .output_should_interrupt_demuxer_reads
                    .store(false, Ordering::Relaxed);
                // Whatever the decoder is still decoding precedes the seek, so it doesn't keep the seek from blocking.
                locker.decoder_has_decode_in_progress = false;

                if seek_reason == SeekReason::Normal {
                    if Self::is_within_available_range_while_locked(&locker, timestamp) {
                        self.re_emit_last_frame_if_at_end_of_stream_while_locked(&mut locker);
                        self.resolve_handled_seek_while_locked(&locker, seek_id);
                        self.dispatch_wake_if_needed_while_locked(&mut locker);
                        return;
                    }
                } else {
                    decode_thread.decoder_needs_keyframe_next_seek = true;
                }

                if seek_reason == SeekReason::DecoderResetNeeded
                    && !seek_was_externally_requested
                    && !has_clamped_target
                {
                    if let Some(last_queued_frame) = &locker.last_queued_frame {
                        timestamp = last_queued_frame.end();
                    }
                } else {
                    decoder_has_passed_the_target = decode_thread.decoder_has_passed_a_frame_needed_for(timestamp);
                    // If the demuxer keeps its position, the decoder won't output this frame again.
                    if !decode_thread.decoder_needs_keyframe_next_seek
                        && let Some(last_queued_frame) = &locker.last_queued_frame
                        && last_queued_frame.timestamp() <= timestamp
                    {
                        last_frame = Some(last_queued_frame.clone());
                    }

                    locker.queue.clear();
                    locker.last_queued_frame = None;
                }

                locker.current_halting_status = PipelineStatus::Pending;
                // A seek makes the drain pointless, and the demuxer has already given us the frame and its
                // configuration, so start over with a new decoder and have the demuxer provide the configuration again.
                if decode_thread.frame_awaiting_decoder_replacement.is_some() {
                    decode_thread.frame_awaiting_decoder_replacement = None;
                    decode_thread.replacement_decoder = None;
                    decode_thread.decoder = None;
                }
                decode_thread.decoder_is_draining_before_unavailable_data = false;
                if decode_thread.decoder.is_some() {
                    decode_thread.decoder_that_failed_due_to_missing_features = VideoDecoderSelection::default();
                }
                codec_configuration_needed_for_debug_info |=
                    std::mem::replace(&mut locker.codec_configuration_needed_for_debug_info, false);
                // Catching up keeps the held frames, so the latest of them is described instead of one decoded again.
                if codec_configuration_needed_for_debug_info && let Some(last_queued_frame) = &locker.last_queued_frame
                {
                    locker.last_frame_debug_info = Some(debug_info_of_frame(last_queued_frame));
                }
            }
            if codec_configuration_needed_for_debug_info && decode_thread.decoder.is_some() {
                self.update_decoder_name_in_debug_info(decode_thread);
            }

            let mut seek_options = DemuxerSeekOptions::None;
            if decode_thread.decoder.is_none() || codec_configuration_needed_for_debug_info {
                seek_options |= DemuxerSeekOptions::NeedCodecConfiguration | DemuxerSeekOptions::Force;
            }
            // The stream's format is followed again from its configuration, since frames went unread while not
            // reporting.
            if codec_configuration_needed_for_debug_info {
                decode_thread.format_tracker = None;
            }
            if decode_thread.decoder_needs_keyframe_next_seek || decoder_has_passed_the_target {
                seek_options |= DemuxerSeekOptions::Force;
            }
            let demuxer_seek_result_or_error = decode_thread
                .reader
                .seek_to_most_recent_keyframe(timestamp, seek_options);
            if let Err(error) = &demuxer_seek_result_or_error
                && error.category() != DecoderErrorCategory::EndOfStream
            {
                if error.category() == DecoderErrorCategory::PermanentlyUnavailable {
                    self.wait_for_another_seek_or_exit(seek_id);
                    return;
                }
                if error.category() == DecoderErrorCategory::Aborted {
                    continue;
                }
                self.handle_error_while_seeking(decode_thread, seek_id, demuxer_seek_result_or_error.unwrap_err());
                return;
            }

            codec_configuration_needed_for_debug_info = false;
            decode_thread.decoder_needs_keyframe_next_seek = false;

            let demuxer_seek_result = demuxer_seek_result_or_error.unwrap_or(DemuxerSeekResult::MovedPosition);

            if demuxer_seek_result == DemuxerSeekResult::MovedPosition {
                if let Some(decoder) = decode_thread.decoder.as_mut() {
                    decoder.flush();
                }
                decode_thread.latest_frame_passed_by_decoder = None;
                last_frame = None;
            }

            let mut new_seek_id = self.seek_id.load(Ordering::SeqCst);
            let mut decoding_for_output = false;
            let mut greatest_coded_timestamp = Duration::zero();

            while new_seek_id == seek_id {
                if self.check_if_seek_is_needed_or_allow_demuxer_reads(seek_id) {
                    break;
                }

                while decode_thread.decoder.is_some() && new_seek_id == seek_id {
                    let frame_result = decode_thread
                        .decoder
                        .as_mut()
                        .unwrap()
                        .take_next_output(&self.track.video_data().color_metadata, Some(timestamp));
                    let current_frame = match frame_result {
                        Ok(current_frame) => current_frame,
                        Err(error) => {
                            if error.category() == DecoderErrorCategory::EndOfStream {
                                if decode_thread.decoder_is_draining_before_unavailable_data {
                                    self.wait_for_another_seek_or_exit(seek_id);
                                    return;
                                }
                                let error_or_decoder_was_replaced = self.replace_drained_decoder(decode_thread);
                                let decoder_was_replaced = match error_or_decoder_was_replaced {
                                    Ok(decoder_was_replaced) => decoder_was_replaced,
                                    Err(replacement_error) => {
                                        if self.recover_from_error(decode_thread, &replacement_error).is_some() {
                                            new_seek_id = self.seek_id.load(Ordering::SeqCst);
                                            continue;
                                        }
                                        self.handle_error_while_seeking(decode_thread, seek_id, replacement_error);
                                        return;
                                    }
                                };
                                if decoder_was_replaced {
                                    continue;
                                }

                                // If we've reached EOS without producing any output, restart the seek targeting the
                                // last frame we saw to produce just that last frame.
                                if !has_clamped_target
                                    && !decoding_for_output
                                    && greatest_coded_timestamp > Duration::zero()
                                {
                                    let mut locker = self.take_lock();
                                    if self.seek_id.load(Ordering::SeqCst) == seek_id {
                                        has_clamped_target = true;
                                        locker.seek_timestamp = greatest_coded_timestamp;
                                        self.seek_id.fetch_add(1, Ordering::SeqCst);
                                        decode_thread.decoder_needs_keyframe_next_seek = true;
                                        new_seek_id = self.seek_id.load(Ordering::SeqCst);
                                        break;
                                    }
                                }

                                let mut locker = self.take_lock();
                                self.resolve_handled_seek_while_locked(&locker, seek_id);
                                if let Some(last_frame) = last_frame.take() {
                                    self.queue_frame(&mut locker, &last_frame);
                                }
                                return;
                            }

                            if error.category() == DecoderErrorCategory::NeedsMoreInput {
                                break;
                            }

                            if error.category() == DecoderErrorCategory::TryAgain {
                                let mut locker = self.take_lock();
                                if Self::should_break_out_of_loop_while_locked(&locker) {
                                    return;
                                }
                                if self.seek_id.load(Ordering::SeqCst) != seek_id {
                                    new_seek_id = self.seek_id.load(Ordering::SeqCst);
                                    continue;
                                }
                                if !locker.frame_storage_was_freed {
                                    locker = self.wait_state.condition.wait(locker).unwrap();
                                }
                                locker.frame_storage_was_freed = false;
                                continue;
                            }

                            if self.recover_from_error(decode_thread, &error).is_some() {
                                new_seek_id = self.seek_id.load(Ordering::SeqCst);
                                continue;
                            }
                            self.handle_error_while_seeking(decode_thread, seek_id, error);
                            return;
                        }
                    };

                    decode_thread.note_frame_passed_by_decoder(current_frame.timestamp(), current_frame.timestamp());
                    if self.reports_debug_info.load(Ordering::Relaxed) {
                        self.update_decoder_name_in_debug_info(decode_thread);
                    }

                    if current_frame.contains_timestamp(timestamp) {
                        let mut locker = self.take_lock();
                        self.resolve_handled_seek_while_locked(&locker, seek_id);
                        self.queue_frame(&mut locker, &current_frame);
                        return;
                    }

                    if current_frame.timestamp() > timestamp {
                        let mut locker = self.take_lock();
                        self.resolve_handled_seek_while_locked(&locker, seek_id);

                        if let Some(last_frame) = last_frame.take() {
                            self.queue_frame(&mut locker, &last_frame);
                        }

                        self.queue_frame(&mut locker, &current_frame);
                        return;
                    }

                    last_frame = Some(current_frame);

                    new_seek_id = self.seek_id.load(Ordering::SeqCst);
                }
                if new_seek_id != seek_id {
                    break;
                }

                // The newest picture of a live source is the one to show at the live position, even if it was due to
                // end before that. Waiting for the next one would leave nothing to show until it arrives.
                if let Some(newest_frame) =
                    last_frame.take_if(|_| self.demuxer_track_control.reader_is_caught_up_with_live_source())
                {
                    let mut locker = self.take_lock();
                    self.resolve_handled_seek_while_locked(&locker, seek_id);
                    self.queue_frame(&mut locker, &newest_frame);
                    return;
                }

                self.note_whether_decoder_has_decode_in_progress(decode_thread);
                let coded_frame_result = decode_thread.reader.get_next_sample_for_track();
                self.wait_state
                    .output_should_interrupt_demuxer_reads
                    .store(false, Ordering::Relaxed);
                let coded_frame = match coded_frame_result {
                    Ok(coded_frame) => coded_frame,
                    Err(error) => {
                        let category = error.category();
                        if category == DecoderErrorCategory::EndOfStream {
                            if decode_thread.decoder.is_none() {
                                let locker = self.take_lock();
                                self.resolve_handled_seek_while_locked(&locker, seek_id);
                                return;
                            }
                            decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
                        } else if category == DecoderErrorCategory::PermanentlyUnavailable {
                            if decode_thread.decoder.is_none() {
                                self.wait_for_another_seek_or_exit(seek_id);
                                return;
                            }
                            decode_thread.decoder_is_draining_before_unavailable_data = true;
                            decode_thread.decoder_needs_keyframe_next_seek = true;
                            decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
                        } else if category != DecoderErrorCategory::Aborted {
                            self.handle_error_while_seeking(decode_thread, seek_id, error);
                            return;
                        }
                        continue;
                    }
                };

                // Request output for any frames that end after the seek target, indicating that they will need to
                // be displayed (eventually, in reordered codecs).
                let conservative_end_of_coded_frame =
                    VideoFrame::conservative_end_of(coded_frame.presentation_timestamp(), coded_frame.duration());
                if conservative_end_of_coded_frame >= timestamp
                    || self.demuxer_track_control.reader_is_caught_up_with_live_source()
                {
                    decoding_for_output = true;
                }
                // Frames decoded for reference aren't output, so we need to ensure that we re-decode when seeking back
                // into them.
                if !decoding_for_output {
                    decode_thread.note_frame_passed_by_decoder(
                        coded_frame.presentation_timestamp(),
                        conservative_end_of_coded_frame,
                    );
                }
                greatest_coded_timestamp = greatest_coded_timestamp.max(coded_frame.presentation_timestamp());

                let mut intent = DecodeIntent::Reference;
                if decoding_for_output {
                    intent = DecodeIntent::Output;
                }
                let decode_result = self.receive_coded_frame(decode_thread, &coded_frame, intent);
                if let Err(error) = decode_result {
                    if self.recover_from_error(decode_thread, &error).is_some() {
                        new_seek_id = self.seek_id.load(Ordering::SeqCst);
                        continue;
                    }
                    self.handle_error_while_seeking(decode_thread, seek_id, error);
                    return;
                }

                new_seek_id = self.seek_id.load(Ordering::SeqCst);
            }
        }
    }

    fn seek_is_pending(&self, pass_seek_id: u32) -> bool {
        self.seek_id.load(Ordering::Relaxed) != pass_seek_id
            || self.seek_reason.load(Ordering::Relaxed) == SeekReason::DecoderResetNeeded
    }

    fn set_halting_status_and_wait_for_seek(
        self: &Arc<Self>,
        decode_thread: &mut DecodeThreadState,
        pass_seek_id: u32,
        status: PipelineStatus,
        error: Option<DecoderError>,
    ) {
        let mut locker = self.take_lock();
        self.enter_halting_state(&mut locker, decode_thread, status, error);

        drop(
            self.wait_state
                .condition
                .wait_while(locker, |locker| {
                    !self.seek_is_pending(pass_seek_id) && !Self::should_break_out_of_loop_while_locked(locker)
                })
                .unwrap(),
        );
    }

    fn push_data_and_decode_some_frames(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) {
        assert!(decode_thread.is_current_thread());

        // FIXME: Check if the PlaybackManager's current time is ahead of the next keyframe, and seek to it if so.
        //        Demuxers currently can't report the next keyframe in a convenient way, so that will need implementing
        //        before this functionality can exist.

        // A resubmission leaves the held frames visible by marking itself processed, so the seek ID is compared with
        // the one this pass started from to see it.
        let pass_seek_id = self.last_processed_seek_id.load(Ordering::Relaxed);

        // If a prior seek encountered a decoding error, stop here to ensure that the pipeline state stays Error.
        let current_halting_status = self.take_lock().current_halting_status;
        if current_halting_status != PipelineStatus::Pending {
            self.set_halting_status_and_wait_for_seek(decode_thread, pass_seek_id, current_halting_status, None);
            return;
        }

        if self.check_if_seek_is_needed_or_allow_demuxer_reads(pass_seek_id) {
            return;
        }

        while decode_thread.decoder.is_some() {
            if self.seek_is_pending(pass_seek_id) {
                return;
            }

            let frame_result = decode_thread
                .decoder
                .as_mut()
                .unwrap()
                .take_next_output(&self.track.video_data().color_metadata, None);
            let frame = match frame_result {
                Ok(frame) => frame,
                Err(error) => {
                    if error.category() == DecoderErrorCategory::NeedsMoreInput {
                        break;
                    }
                    if error.category() == DecoderErrorCategory::TryAgain {
                        let mut locker = self.take_lock();
                        if self.seek_is_pending(pass_seek_id) {
                            return;
                        }
                        if !locker.frame_storage_was_freed {
                            let wait_result;
                            (locker, wait_result) = self.wait_for_frame_storage_while_locked(locker);
                            if wait_result == WaitResult::ExitDecodeLoop {
                                return;
                            }
                        }
                        locker.frame_storage_was_freed = false;
                        if Self::should_break_out_of_loop_while_locked(&locker) {
                            return;
                        }
                        continue;
                    }
                    match self.recover_from_error(decode_thread, &error) {
                        Some(Recovery::SkipFrame) => continue,
                        Some(Recovery::Resubmit) => return,
                        None => {}
                    }
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        if decode_thread.decoder_is_draining_before_unavailable_data {
                            self.wait_for_another_seek_or_exit(self.last_processed_seek_id.load(Ordering::SeqCst));
                            return;
                        }
                        let replaced_result = self.replace_drained_decoder(decode_thread);
                        let replaced = match replaced_result {
                            Ok(replaced) => replaced,
                            Err(replacement_error) => {
                                match self.recover_from_error(decode_thread, &replacement_error) {
                                    Some(Recovery::SkipFrame) => continue,
                                    Some(Recovery::Resubmit) => return,
                                    None => {}
                                }
                                self.set_halting_status_and_wait_for_seek(
                                    decode_thread,
                                    pass_seek_id,
                                    PipelineStatus::Error,
                                    Some(replacement_error),
                                );
                                return;
                            }
                        };
                        if replaced {
                            continue;
                        }
                        self.set_halting_status_and_wait_for_seek(
                            decode_thread,
                            pass_seek_id,
                            PipelineStatus::EndOfStream,
                            None,
                        );
                        return;
                    }
                    self.set_halting_status_and_wait_for_seek(
                        decode_thread,
                        pass_seek_id,
                        PipelineStatus::Error,
                        Some(error),
                    );
                    return;
                }
            };
            decode_thread.note_frame_passed_by_decoder(frame.timestamp(), frame.timestamp());
            if self.reports_debug_info.load(Ordering::Relaxed) {
                self.update_decoder_name_in_debug_info(decode_thread);
            }

            let mut locker = self.take_lock();
            self.queue_frame(&mut locker, &frame);
        }

        // A seek can resolve while the decoder drains for a replacement, so the frame awaiting the new decoder is still
        // pending. Only draining further gets it decoded.
        if decode_thread.frame_awaiting_decoder_replacement.is_some() {
            return;
        }

        if self.seek_is_pending(pass_seek_id) {
            return;
        }

        self.note_whether_decoder_has_decode_in_progress(decode_thread);
        let sample_result = decode_thread.reader.get_next_sample_for_track();
        self.wait_state
            .output_should_interrupt_demuxer_reads
            .store(false, Ordering::Relaxed);
        let coded_frame = match sample_result {
            Ok(coded_frame) => coded_frame,
            Err(error) => {
                let category = error.category();
                if category == DecoderErrorCategory::EndOfStream {
                    if decode_thread.decoder.is_none() {
                        self.set_halting_status_and_wait_for_seek(
                            decode_thread,
                            pass_seek_id,
                            PipelineStatus::EndOfStream,
                            None,
                        );
                        return;
                    }
                    decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
                } else if category == DecoderErrorCategory::PermanentlyUnavailable {
                    if decode_thread.decoder.is_none() {
                        self.wait_for_another_seek_or_exit(self.last_processed_seek_id.load(Ordering::SeqCst));
                        return;
                    }
                    decode_thread.decoder_is_draining_before_unavailable_data = true;
                    decode_thread.decoder_needs_keyframe_next_seek = true;
                    decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
                } else if category != DecoderErrorCategory::Aborted {
                    self.set_halting_status_and_wait_for_seek(
                        decode_thread,
                        pass_seek_id,
                        PipelineStatus::Error,
                        Some(error),
                    );
                }
                return;
            }
        };

        let decode_result = self.receive_coded_frame(decode_thread, &coded_frame, DecodeIntent::Output);
        if let Err(error) = decode_result {
            if self.recover_from_error(decode_thread, &error).is_some() {
                return;
            }
            self.set_halting_status_and_wait_for_seek(decode_thread, pass_seek_id, PipelineStatus::Error, Some(error));
        }
    }

    fn take_lock(&self) -> MutexGuard<'_, State> {
        self.wait_state.mutex.lock().unwrap()
    }

    fn wake(&self) {
        self.wait_state.condition.notify_all();
    }
}

impl Drop for ThreadData {
    fn drop(&mut self) {
        // Releasing a frame may run the storage-freed callback, which locks the mutex, so release them outside it.
        let (queue, last_queued_frame) = {
            let mut locker = self.take_lock();
            (std::mem::take(&mut locker.queue), locker.last_queued_frame.take())
        };
        drop(queue);
        drop(last_queued_frame);
    }
}

#[cfg(test)]
mod tests;
