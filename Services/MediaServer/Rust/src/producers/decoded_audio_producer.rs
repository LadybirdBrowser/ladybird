/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use crate::decoders::ffi::FFmpegAudioConverter;
use crate::decoders::registry::create_audio_decoder;
use ak::error::ErrorOr;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::audio_decoder_registry::CreatedAudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parsed_codec_for_coded_frame};
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, is_stream_control_flow};
use libmedia_rust::decoder_selection::AudioDecoderSelection;
use libmedia_rust::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerTrackControl, DemuxerTrackReader};
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::media_stream::ReadBlocked;
use libmedia_rust::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler, is_waiting_for_data};
use libmedia_rust::playback_debug_info::{AudioTrackDebugInfo, TrackDecodingDebugInfo};
use libmedia_rust::producers::audio_producer::{AudioProducer, AudioProducerOutput};
use libmedia_rust::synchronized_wake_handler::{HandlerSlot, SynchronizedWakeHandler};
use libmedia_rust::track::Track;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, WaitTimeoutResult};
use std::thread::ThreadId;

pub const QUEUE_CAPACITY: usize = 16;

pub type ErrorHandler = Box<dyn FnMut(DecoderError) + Send>;

pub const DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT: Duration = Duration::from_milliseconds(5_000);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum RequestedState {
    None,
    Running,
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum WaitResult {
    ContinueDecoding,
    ExitDecodeLoop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum SeekReason {
    Normal,
    DecoderResetNeeded,
}

struct State {
    requested_state: RequestedState,

    decoding_debug_info: TrackDecodingDebugInfo,
    decoded_sample_specification_for_debug_info: Option<SampleSpecification>,

    queue: VecDeque<AudioBlock>,
    consumed_media_time_end: Duration,
    current_halting_status: PipelineStatus,

    seek_timestamp: Duration,

    downstream_needs_wake: bool,

    last_consumer_activity: MonotonicTime,
    auto_suspend_requested: bool,
}

struct DecodeThreadState {
    demuxer_track_reader: Box<dyn DemuxerTrackReader>,
    decoder_codec_id: CodecID,
    // As described by the latest frame received that carries a codec configuration.
    codec: ParsedCodec,
    decoder_selection: AudioDecoderSelection,
    decoder_that_failed_due_to_missing_features: AudioDecoderSelection,
    frame_awaiting_decoder_replacement: Option<CodedFrame>,
    // Created ahead of the drain, when the frame awaiting it is already known to suit another decoder.
    replacement_decoder: Option<CreatedAudioDecoder>,
    // Lets the guarded copy be updated only when the format changes.
    last_decoded_sample_specification: Option<SampleSpecification>,
    decoder_is_draining_before_unavailable_data: bool,
    decoder: Option<Box<dyn AudioDecoder>>,
    last_output_frame: i64,
    seek_reason: SeekReason,
}

struct ThreadData {
    main_thread_event_loop: EventLoopHandle,

    mutex: Mutex<State>,
    wait_condition: Condvar,

    decode_thread_id: OnceLock<ThreadId>,
    _demuxer: Arc<dyn Demuxer>,
    demuxer_track_control: Arc<dyn DemuxerTrackControl>,
    track: Track,
    reports_debug_info: AtomicBool,
    converter: Mutex<Box<dyn AudioConverter>>,

    queue_max_size: usize,
    error_handler: HandlerSlot<ErrorHandler>,
    // Set by the demuxer under its own lock, which may be taken while ours is held.
    demuxer_read_is_blocked: AtomicBool,
    checkpoint: AtomicU64,

    // Only the decode thread writes this, with the lock held.
    last_processed_seek_id: AtomicU32,
    seek_id: AtomicU32,

    wake_handler: SynchronizedWakeHandler,

    auto_suspend_idle_timeout: Duration,
}

// Retrieves coded data from a demuxer and decodes it asynchronously into audio samples to push to an AudioSink.
pub struct DecodedAudioProducer {
    thread_data: Arc<ThreadData>,
}

impl DecodedAudioProducer {
    pub fn try_create(
        main_thread_event_loop: EventLoopHandle,
        demuxer: &Arc<dyn Demuxer>,
        track: &Track,
        auto_suspend_idle_timeout: Duration,
    ) -> DecoderErrorOr<Arc<DecodedAudioProducer>> {
        let converter = libmedia_rust::decoder_try_alloc!(FFmpegAudioConverter::try_create());
        Self::try_create_with_converter(
            main_thread_event_loop,
            demuxer,
            track,
            Box::new(converter),
            auto_suspend_idle_timeout,
        )
    }

    pub fn try_create_with_converter(
        main_thread_event_loop: EventLoopHandle,
        demuxer: &Arc<dyn Demuxer>,
        track: &Track,
        converter: Box<dyn AudioConverter>,
        auto_suspend_idle_timeout: Duration,
    ) -> DecoderErrorOr<Arc<DecodedAudioProducer>> {
        let demuxer_track_reader = demuxer.create_context_for_track(track)?;
        let thread_data = ThreadData::new(
            main_thread_event_loop,
            demuxer,
            demuxer_track_reader.control(),
            track,
            auto_suspend_idle_timeout,
            converter,
        );
        let producer = Arc::new(DecodedAudioProducer {
            thread_data: thread_data.clone(),
        });

        let mut decode_thread = DecodeThreadState {
            demuxer_track_reader,
            decoder_codec_id: CodecID::Unknown,
            codec: ParsedCodec::new(CodecID::Unknown),
            decoder_selection: AudioDecoderSelection::default(),
            decoder_that_failed_due_to_missing_features: AudioDecoderSelection::default(),
            frame_awaiting_decoder_replacement: None,
            replacement_decoder: None,
            last_decoded_sample_specification: None,
            decoder_is_draining_before_unavailable_data: false,
            decoder: None,
            last_output_frame: i64::MIN,
            seek_reason: SeekReason::Normal,
        };
        let thread = std::thread::Builder::new()
            .name("Audio Decoder".to_string())
            .spawn(move || {
                thread_data.register_decode_thread();
                thread_data.wait_for_start();
                while !thread_data.should_thread_exit() {
                    if thread_data.handle_auto_suspension(&mut decode_thread) {
                        continue;
                    }
                    thread_data.handle_seek(&mut decode_thread);
                    thread_data.push_data_and_decode_a_block(&mut decode_thread);
                }
                thread_data.release_decoder(&mut decode_thread);
            });
        drop(libmedia_rust::decoder_try_alloc!(thread));

        Ok(producer)
    }

    pub fn set_error_handler(&self, handler: Option<ErrorHandler>) {
        self.thread_data.set_error_handler(handler);
    }

    pub fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        self.thread_data.set_output_sample_specification(sample_specification)
    }

    pub fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        self.thread_data.peek(callback);
    }

    pub fn consume(&self) {
        self.thread_data.consume();
    }

    pub fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.thread_data.set_wake_handler(handler);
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

    pub fn start(&self) {
        self.thread_data.start();
    }

    // While the producer reports debug info, it describes the decoder that decodes each block.
    pub fn set_reports_debug_info(&self, reports: bool) {
        self.thread_data.set_reports_debug_info(reports);
    }

    // Callable from any thread.
    pub fn debug_info(&self) -> AudioTrackDebugInfo {
        self.thread_data.debug_info()
    }

    pub fn seek(&self, timestamp: Duration) {
        self.thread_data.seek(timestamp);
    }
}

impl Drop for DecodedAudioProducer {
    fn drop(&mut self) {
        self.thread_data
            .demuxer_track_control
            .set_read_blocked_change_handler_for_track(None);
        self.thread_data.exit();
    }
}

impl MediaPipelineNode for DecodedAudioProducer {}

impl AudioProducer for DecodedAudioProducer {
    fn start(&self) {
        DecodedAudioProducer::start(self);
    }

    fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        DecodedAudioProducer::set_output_sample_specification(self, sample_specification)
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        DecodedAudioProducer::peek(self, callback);
    }

    fn consume(&self) {
        DecodedAudioProducer::consume(self);
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        DecodedAudioProducer::set_wake_handler(self, handler);
    }

    fn seek(&self, timestamp: Duration) {
        DecodedAudioProducer::seek(self, timestamp);
    }
}

impl ThreadData {
    fn new(
        main_thread_event_loop: EventLoopHandle,
        demuxer: &Arc<dyn Demuxer>,
        demuxer_track_control: Arc<dyn DemuxerTrackControl>,
        track: &Track,
        auto_suspend_idle_timeout: Duration,
        converter: Box<dyn AudioConverter>,
    ) -> Arc<ThreadData> {
        let thread_data = Arc::new(ThreadData {
            main_thread_event_loop,
            mutex: Mutex::new(State {
                requested_state: RequestedState::None,
                decoding_debug_info: TrackDecodingDebugInfo::default(),
                decoded_sample_specification_for_debug_info: None,
                queue: VecDeque::new(),
                consumed_media_time_end: Duration::zero(),
                current_halting_status: PipelineStatus::Pending,
                seek_timestamp: Duration::zero(),
                downstream_needs_wake: true,
                last_consumer_activity: MonotonicTime::now(),
                auto_suspend_requested: false,
            }),
            wait_condition: Condvar::new(),
            decode_thread_id: OnceLock::new(),
            _demuxer: demuxer.clone(),
            demuxer_track_control,
            track: track.clone(),
            reports_debug_info: AtomicBool::new(false),
            converter: Mutex::new(converter),
            queue_max_size: 8,
            error_handler: HandlerSlot::new(),
            demuxer_read_is_blocked: AtomicBool::new(false),
            checkpoint: AtomicU64::new(0),
            last_processed_seek_id: AtomicU32::new(0),
            seek_id: AtomicU32::new(0),
            wake_handler: SynchronizedWakeHandler::new(),
            auto_suspend_idle_timeout,
        });
        thread_data.set_read_unblocked_handler(None);
        thread_data
    }

    fn set_read_unblocked_handler(self: &Arc<Self>, mut on_read_unblocked: Option<Box<dyn FnMut() + Send>>) {
        let weak_self = Arc::downgrade(self);
        self.demuxer_track_control
            .set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
                let Some(this) = weak_self.upgrade() else {
                    return;
                };
                this.demuxer_read_is_blocked
                    .store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
                if blocked == ReadBlocked::No
                    && let Some(on_read_unblocked) = &mut on_read_unblocked
                {
                    on_read_unblocked();
                }
                this.dispatch_wake_later();
            })));
    }

    fn set_checkpoint(self: &Arc<Self>, checkpoint: PipelineCheckpoint) {
        self.checkpoint.store(checkpoint, Ordering::SeqCst);
        self.clone().dispatch_wake_later();
    }

    fn dispatch_wake_later(self: Arc<Self>) {
        let main_thread_event_loop = self.main_thread_event_loop.clone();
        main_thread_event_loop.deferred_invoke(move || {
            let mut state = self.take_lock();
            self.dispatch_wake_if_needed_while_locked(&mut state);
        });
    }

    fn set_error_handler(&self, handler: Option<ErrorHandler>) {
        self.error_handler.set(handler);
    }

    fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        self.converter
            .lock()
            .unwrap()
            .set_output_sample_specification(sample_specification)
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.wake_handler.set(handler);
    }

    fn dispatch_wake_if_needed_while_locked(self: &Arc<Self>, state: &mut State) {
        if !state.downstream_needs_wake {
            return;
        }
        let seek_id = self.seek_id.load(Ordering::SeqCst);
        self.invoke_on_main_thread_while_locked(state, move |this| {
            if this.seek_id.load(Ordering::SeqCst) != seek_id {
                return;
            }
            this.wake_handler.dispatch();
        });
        state.downstream_needs_wake = false;
    }

    fn start(&self) {
        let mut state = self.take_lock();
        if state.requested_state != RequestedState::None {
            return;
        }
        state.requested_state = RequestedState::Running;
        state.last_consumer_activity = MonotonicTime::now();
        self.wake();
    }

    fn note_consumer_activity_while_locked(state: &mut State) {
        state.last_consumer_activity = MonotonicTime::now();
        state.auto_suspend_requested = false;
    }

    fn wait_for_queue_space_while_locked<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
    ) -> (MutexGuard<'a, State>, WaitResult) {
        if state.requested_state != RequestedState::Running {
            return (state, WaitResult::ExitDecodeLoop);
        }
        if state.auto_suspend_requested {
            return (state, WaitResult::ExitDecodeLoop);
        }
        if state.queue.len() < self.queue_max_size {
            return (state, WaitResult::ContinueDecoding);
        }

        let idle_at = state.last_consumer_activity + self.auto_suspend_idle_timeout;
        let now = MonotonicTime::now();
        if now < idle_at {
            let wait_result;
            (state, wait_result) = self.wait_for(state, idle_at - now);
            if !wait_result.timed_out() {
                return (state, WaitResult::ContinueDecoding);
            }
            if MonotonicTime::now() < idle_at {
                return (state, WaitResult::ContinueDecoding);
            }
        }

        state.auto_suspend_requested = true;
        (state, WaitResult::ExitDecodeLoop)
    }

    fn replace_decoder_once_drained(
        decode_thread: &mut DecodeThreadState,
        frame: &CodedFrame,
        replacement: Option<CreatedAudioDecoder>,
    ) {
        decode_thread.frame_awaiting_decoder_replacement = Some(frame.clone());
        decode_thread.replacement_decoder = replacement;
        decode_thread.decoder.as_mut().unwrap().signal_end_of_stream();
    }

    fn receive_into_decoder(&self, decode_thread: &mut DecodeThreadState, frame: &CodedFrame) -> DecoderErrorOr<()> {
        let receive_result = decode_thread.decoder.as_mut().unwrap().receive_coded_data(frame);

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            self.record_decoder_fallback(decode_thread, error);
            decode_thread.decoder_that_failed_due_to_missing_features = decode_thread.decoder_selection;
            Self::replace_decoder_once_drained(decode_thread, frame, None);
            return Ok(());
        }

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::EndOfStream
        {
            ak::dbgln!(
                "DecodedAudioProducer: Decoder refused a frame at {} after reaching EOS",
                frame.presentation_timestamp()
            );
            return Ok(());
        }

        receive_result
    }

    fn create_decoder_for_frame(
        &self,
        decode_thread: &DecodeThreadState,
        frame: &CodedFrame,
        after: AudioDecoderSelection,
    ) -> DecoderErrorOr<CreatedAudioDecoder> {
        let Some(codec_initialization_data) = frame.new_codec_configuration() else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Coded frame starting a decode sequence carries no codec configuration",
            ));
        };
        create_audio_decoder(
            &decode_thread.codec,
            &self.track.audio_data().sample_specification,
            codec_initialization_data,
            after,
        )
    }

    fn install_decoder(
        &self,
        decode_thread: &mut DecodeThreadState,
        created_decoder: CreatedAudioDecoder,
        frame: &CodedFrame,
    ) {
        decode_thread.decoder = Some(created_decoder.decoder);
        decode_thread.decoder_selection = created_decoder.selection;
        decode_thread.decoder_codec_id = frame.codec_id();
        // Reporting starts without going back for anything, so the decoder is named even while it isn't reported on.
        self.update_decoder_name_in_debug_info(decode_thread);
    }

    fn update_decoder_name_in_debug_info(&self, decode_thread: &DecodeThreadState) {
        let decoder_name = decode_thread.decoder.as_ref().unwrap().name();
        let mut state = self.take_lock();
        state.decoding_debug_info.decoder_name = Some(decoder_name);
    }

    fn set_reports_debug_info(&self, reports: bool) {
        self.reports_debug_info.store(reports, Ordering::Relaxed);
    }

    fn record_decoder_fallback(&self, decode_thread: &DecodeThreadState, error: &DecoderError) {
        let mut state = self.take_lock();
        Self::record_decoder_fallback_while_locked(&mut state, decode_thread, error);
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

    fn note_decoded_sample_specification(
        &self,
        decode_thread: &mut DecodeThreadState,
        sample_specification: SampleSpecification,
    ) {
        if decode_thread.last_decoded_sample_specification == Some(sample_specification) {
            return;
        }
        decode_thread.last_decoded_sample_specification = Some(sample_specification);
        let mut state = self.take_lock();
        state.decoded_sample_specification_for_debug_info = Some(sample_specification);
    }

    fn debug_info(&self) -> AudioTrackDebugInfo {
        let state = self.take_lock();
        AudioTrackDebugInfo {
            track: self.track.clone(),
            decoding: state.decoding_debug_info.clone(),
            decoded_sample_specification: state.decoded_sample_specification_for_debug_info,
        }
    }

    fn receive_coded_frame(&self, decode_thread: &mut DecodeThreadState, frame: &CodedFrame) -> DecoderErrorOr<()> {
        assert!(decode_thread.frame_awaiting_decoder_replacement.is_none());
        if frame.new_codec_configuration().is_some() {
            decode_thread.codec = parsed_codec_for_coded_frame(frame, self.track.parsed_codec());
            let mut state = self.take_lock();
            state.decoding_debug_info.codec = Some(decode_thread.codec);
        }
        if decode_thread.decoder.is_none() {
            // A decoder that could not decode the stream is passed over for the next one.
            let after = std::mem::take(&mut decode_thread.decoder_that_failed_due_to_missing_features);
            let created_decoder = self.create_decoder_for_frame(decode_thread, frame, after)?;
            self.install_decoder(decode_thread, created_decoder, frame);
            return self.receive_into_decoder(decode_thread, frame);
        }

        let codec_changed = decode_thread.decoder_codec_id != frame.codec_id();
        if codec_changed && frame.new_codec_configuration().is_none() {
            Self::replace_decoder_once_drained(decode_thread, frame, None);
            return Ok(());
        }
        // A new codec or configuration may suit a higher-priority decoder than the one decoding now, so a decoder is
        // created from the top again, and replaces the current one only if it is a different decoder.
        if frame.new_codec_configuration().is_some() {
            let replacement_or_error =
                self.create_decoder_for_frame(decode_thread, frame, AudioDecoderSelection::default());
            if replacement_or_error.is_err() && !codec_changed {
                return self.receive_into_decoder(decode_thread, frame);
            }
            let replacement = replacement_or_error?;
            if codec_changed || replacement.selection != decode_thread.decoder_selection {
                Self::replace_decoder_once_drained(decode_thread, frame, Some(replacement));
                return Ok(());
            }
        }
        self.receive_into_decoder(decode_thread, frame)
    }

    fn replace_drained_decoder(&self, decode_thread: &mut DecodeThreadState) -> DecoderErrorOr<bool> {
        let Some(frame) = decode_thread.frame_awaiting_decoder_replacement.take() else {
            return Ok(false);
        };
        let mut replacement = decode_thread.replacement_decoder.take();
        self.converter.lock().unwrap().flush();
        decode_thread.decoder = None;
        if replacement.is_none() {
            if frame.new_codec_configuration().is_none() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsResubmission,
                    "The frame awaiting a new decoder carries no codec configuration",
                ));
            }
            let after = std::mem::take(&mut decode_thread.decoder_that_failed_due_to_missing_features);
            replacement = Some(self.create_decoder_for_frame(decode_thread, &frame, after)?);
        }
        self.install_decoder(decode_thread, replacement.unwrap(), &frame);
        self.receive_into_decoder(decode_thread, &frame)?;
        Ok(true)
    }

    fn wait_for_another_seek_or_exit(&self, seek_id: u32) {
        let state = self.take_lock();
        drop(
            self.wait_condition
                .wait_while(state, |state| {
                    self.seek_id.load(Ordering::SeqCst) == seek_id && !Self::should_thread_exit_while_locked(state)
                })
                .unwrap(),
        );
    }

    fn check_if_seek_is_needed_or_allow_demuxer_reads(&self, seek_id: u32) -> bool {
        let state = self.take_lock();
        if self.seek_id.load(Ordering::SeqCst) != seek_id || Self::should_thread_exit_while_locked(&state) {
            return true;
        }
        self.demuxer_track_control.reset_blocking_reads_aborted_for_track();
        false
    }

    fn release_decoder(&self, decode_thread: &mut DecodeThreadState) {
        assert!(self.decode_thread_id_is_current_thread());
        let _state = self.take_lock();
        decode_thread.decoder = None;
    }

    fn exit(&self) {
        let mut state = self.take_lock();
        state.requested_state = RequestedState::Exit;
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        self.wake();
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        let mut state = self.take_lock();
        assert!(!self.decode_thread_id_is_current_thread());
        Self::note_consumer_activity_while_locked(&mut state);
        let output = self.peek_while_locked(&state);
        let downstream_needs_wake = is_waiting_for_data(output.status);
        callback(output);
        state.downstream_needs_wake = downstream_needs_wake;
    }

    fn peek_while_locked<'a>(&self, state: &'a State) -> AudioProducerOutput<'a> {
        // A read stops being reported as blocked before its unblocked handler sets a checkpoint, so the checkpoint is
        // read first.
        let checkpoint = self.checkpoint.load(Ordering::SeqCst);
        let read_is_blocked = self.demuxer_read_is_blocked.load(Ordering::SeqCst);
        if self.last_processed_seek_id.load(Ordering::Relaxed) != self.seek_id.load(Ordering::SeqCst) {
            let mut status = PipelineStatus::Pending;
            if read_is_blocked {
                status = PipelineStatus::Blocked;
            }
            return AudioProducerOutput {
                block: None,
                status,
                checkpoint,
            };
        }
        if let Some(head) = state.queue.front() {
            return AudioProducerOutput {
                block: Some(head),
                status: PipelineStatus::HaveData,
                checkpoint,
            };
        }
        if state.current_halting_status == PipelineStatus::Pending && read_is_blocked {
            return AudioProducerOutput {
                block: None,
                status: PipelineStatus::Blocked,
                checkpoint,
            };
        }
        AudioProducerOutput {
            block: None,
            status: state.current_halting_status,
            checkpoint,
        }
    }

    fn consume(&self) {
        let mut state = self.take_lock();
        assert!(!self.decode_thread_id_is_current_thread());
        Self::note_consumer_activity_while_locked(&mut state);
        let Some(head) = state.queue.front() else {
            return;
        };
        let head_media_time_end = head.media_time_end();
        state.consumed_media_time_end = state.consumed_media_time_end.max(head_media_time_end);
        state.queue.pop_front();
        self.wake();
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
        self.dispatch_wake_if_needed_while_locked(state);
        if let Some(error) = error {
            self.invoke_on_main_thread_while_locked(state, move |this| {
                this.dispatch_error(error);
            });
        }
    }

    fn seek(&self, timestamp: Duration) {
        let mut state = self.take_lock();
        assert!(!self.decode_thread_id_is_current_thread());
        Self::note_consumer_activity_while_locked(&mut state);
        self.seek_id.fetch_add(1, Ordering::SeqCst);
        state.seek_timestamp = timestamp;
        state.downstream_needs_wake = true;
        self.demuxer_track_control.set_blocking_reads_aborted_for_track();
        // The aborted read reports that it stopped blocking only once the decode thread wakes.
        self.demuxer_read_is_blocked.store(false, Ordering::SeqCst);
        self.wake();
    }

    fn register_decode_thread(&self) {
        let _state = self.take_lock();
        assert!(self.decode_thread_id.set(std::thread::current().id()).is_ok());
    }

    fn wait_for_start(&self) {
        let state = self.take_lock();
        drop(
            self.wait_condition
                .wait_while(state, |state| state.requested_state == RequestedState::None)
                .unwrap(),
        );
    }

    fn should_thread_exit_while_locked(state: &State) -> bool {
        state.requested_state == RequestedState::Exit
    }

    fn should_thread_exit(&self) -> bool {
        let state = self.take_lock();
        Self::should_thread_exit_while_locked(&state)
    }

    fn handle_auto_suspension(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) -> bool {
        assert!(self.decode_thread_id_is_current_thread());
        let mut state = self.take_lock();
        if !state.auto_suspend_requested {
            return false;
        }

        state.queue = VecDeque::new();
        decode_thread.decoder = None;
        decode_thread.frame_awaiting_decoder_replacement = None;
        decode_thread.replacement_decoder = None;
        state.decoding_debug_info = TrackDecodingDebugInfo::default();
        state.decoding_debug_info.is_suspended = true;
        decode_thread.last_decoded_sample_specification = None;
        state.decoded_sample_specification_for_debug_info = None;
        state.auto_suspend_requested = false;
        state.current_halting_status = PipelineStatus::Suspended;
        // The consumer's last peek predates the suspension, so wake it regardless of what it saw.
        state.downstream_needs_wake = true;
        self.dispatch_wake_if_needed_while_locked(&mut state);

        loop {
            if state.requested_state == RequestedState::Exit {
                return true;
            }
            if self.last_processed_seek_id.load(Ordering::Relaxed) != self.seek_id.load(Ordering::SeqCst) {
                break;
            }
            state = self.wait_condition.wait(state).unwrap();
        }
        state.current_halting_status = PipelineStatus::Pending;
        state.decoding_debug_info.is_suspended = false;

        true
    }

    fn invoke_on_main_thread_while_locked(
        self: &Arc<Self>,
        state: &State,
        invokee: impl FnOnce(&Arc<ThreadData>) + Send + 'static,
    ) {
        if state.requested_state == RequestedState::Exit {
            return;
        }
        let this = self.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            invokee(&this);
        });
    }

    fn queue_block(self: &Arc<Self>, state: &mut State, block: &AudioBlock) {
        // FIXME: Specify trailing samples in the demuxer, and drop them here or in the audio decoder implementation.

        assert!(!block.is_empty());
        if state.queue.capacity() < QUEUE_CAPACITY {
            state.queue.reserve_exact(QUEUE_CAPACITY);
        }
        state.queue.push_back(block.clone());
        assert!(!state.queue.back().unwrap().is_empty());
        self.dispatch_wake_if_needed_while_locked(state);
    }

    fn dispatch_error(&self, error: DecoderError) {
        self.error_handler.call(|handler| handler(error));
    }

    fn flush_decoder(&self, decode_thread: &mut DecodeThreadState) {
        if let Some(decoder) = &mut decode_thread.decoder {
            decoder.flush();
        }
        self.converter.lock().unwrap().flush();
        decode_thread.last_output_frame = i64::MIN;
    }

    fn retrieve_next_block(&self, decode_thread: &mut DecodeThreadState, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        assert!(decode_thread.decoder.is_some());

        loop {
            let retrieve_result = self.converter.lock().unwrap().retrieve_block(block);
            let Err(retrieve_error) = retrieve_result else {
                if block.first_frame_index() < decode_thread.last_output_frame {
                    block.set_first_frame_index(decode_thread.last_output_frame);
                }
                decode_thread.last_output_frame = block.end_frame_index();
                return Ok(());
            };
            if retrieve_error.category() != DecoderErrorCategory::NeedsMoreInput {
                return Err(retrieve_error);
            }

            let write_result = decode_thread.decoder.as_mut().unwrap().write_next_block(block);
            if let Err(write_error) = write_result {
                if write_error.category() != DecoderErrorCategory::EndOfStream {
                    return Err(write_error);
                }
                self.converter.lock().unwrap().signal_end_of_stream();
                continue;
            }

            self.note_decoded_sample_specification(decode_thread, *block.sample_specification());
            if self.reports_debug_info.load(Ordering::Relaxed) {
                self.update_decoder_name_in_debug_info(decode_thread);
            }
            let push_result = self.converter.lock().unwrap().push_block(block);
            if let Err(push_error) = push_result {
                return Err(DecoderError::format(
                    DecoderErrorCategory::NotImplemented,
                    format_args!(
                        "Sample specification conversion failed: {}",
                        push_error.string_literal()
                    ),
                ));
            }
        }
    }

    fn resolve_seek(&self, seek_id: u32) {
        self.last_processed_seek_id.store(seek_id, Ordering::Relaxed);
    }

    fn seek_to_resubmit_if_decoder_lost_its_state(
        &self,
        decode_thread: &mut DecodeThreadState,
        error: &DecoderError,
    ) -> bool {
        if error.category() != DecoderErrorCategory::NeedsResubmission {
            return false;
        }

        let mut state = self.take_lock();
        self.seek_to_resubmit_while_locked(&mut state, decode_thread);
        true
    }

    fn seek_to_resubmit_while_locked(&self, state: &mut State, decode_thread: &mut DecodeThreadState) {
        decode_thread.seek_reason = SeekReason::DecoderResetNeeded;
        let seek_is_pending =
            self.last_processed_seek_id.load(Ordering::Relaxed) != self.seek_id.load(Ordering::SeqCst);
        self.seek_id.fetch_add(1, Ordering::SeqCst);
        // Interrupt the decode loop without hiding the held blocks from peek().
        if !seek_is_pending {
            self.last_processed_seek_id
                .store(self.seek_id.load(Ordering::SeqCst), Ordering::Relaxed);
        }
        state.downstream_needs_wake = true;
    }

    fn resolve_handled_seek_while_locked(&self, decode_thread: &mut DecodeThreadState, seek_id: u32) {
        self.resolve_seek(seek_id);
        if self.seek_id.load(Ordering::SeqCst) == seek_id {
            decode_thread.seek_reason = SeekReason::Normal;
        }
    }

    fn handle_seek_error(self: &Arc<Self>, decode_thread: &mut DecodeThreadState, seek_id: u32, error: DecoderError) {
        let mut state = self.take_lock();
        self.enter_halting_state(&mut state, decode_thread, PipelineStatus::Error, Some(error));
        self.resolve_handled_seek_while_locked(decode_thread, seek_id);
    }

    fn handle_seek(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) {
        assert!(self.decode_thread_id_is_current_thread());

        let mut seek_id = self.seek_id.load(Ordering::SeqCst);
        let mut seek_was_externally_requested = seek_id != self.last_processed_seek_id.load(Ordering::Relaxed);
        let mut seek_reason = decode_thread.seek_reason;
        if !seek_was_externally_requested && seek_reason != SeekReason::DecoderResetNeeded {
            return;
        }

        let mut timestamp;
        let mut last_block = AudioBlock::default();

        loop {
            {
                let mut state = self.take_lock();
                seek_id = self.seek_id.load(Ordering::SeqCst);
                seek_was_externally_requested = seek_id != self.last_processed_seek_id.load(Ordering::Relaxed);
                seek_reason = decode_thread.seek_reason;

                timestamp = state.seek_timestamp;
                if Self::should_thread_exit_while_locked(&state) {
                    return;
                }
                self.demuxer_track_control.reset_blocking_reads_aborted_for_track();

                if seek_reason == SeekReason::DecoderResetNeeded && !seek_was_externally_requested {
                    timestamp = state.consumed_media_time_end;
                    if let Some(tail) = state.queue.back() {
                        timestamp = tail.media_time_end();
                    }
                } else {
                    state.queue.clear();
                    state.consumed_media_time_end = timestamp;
                }

                state.current_halting_status = PipelineStatus::Pending;
                // A seek makes the drain pointless, and the demuxer has already given us the frame and its
                // configuration, so start over with a new decoder and have the demuxer provide the configuration again.
                if decode_thread.frame_awaiting_decoder_replacement.is_some() {
                    decode_thread.frame_awaiting_decoder_replacement = None;
                    decode_thread.replacement_decoder = None;
                    decode_thread.decoder = None;
                }
                decode_thread.decoder_is_draining_before_unavailable_data = false;
            }

            // All of our audio codecs have independently decodable frames, so always moving the demuxer is cheap.
            let mut seek_options = DemuxerSeekOptions::Force;
            if decode_thread.decoder.is_none() {
                seek_options |= DemuxerSeekOptions::NeedCodecConfiguration;
            }
            let demuxer_seek_result_or_error = decode_thread
                .demuxer_track_reader
                .seek_to_most_recent_keyframe(timestamp, seek_options);
            if let Err(error) = demuxer_seek_result_or_error
                && error.category() != DecoderErrorCategory::EndOfStream
            {
                if error.category() == DecoderErrorCategory::PermanentlyUnavailable {
                    self.wait_for_another_seek_or_exit(seek_id);
                    return;
                }
                if error.category() == DecoderErrorCategory::Aborted {
                    continue;
                }
                self.handle_seek_error(decode_thread, seek_id, error);
                return;
            }

            self.flush_decoder(decode_thread);
            last_block.clear();

            let mut new_seek_id = self.seek_id.load(Ordering::SeqCst);

            while new_seek_id == seek_id {
                if self.check_if_seek_is_needed_or_allow_demuxer_reads(seek_id) {
                    break;
                }

                while decode_thread.decoder.is_some() && new_seek_id == seek_id {
                    let mut current_block = AudioBlock::default();
                    let block_result = self.retrieve_next_block(decode_thread, &mut current_block);
                    if let Err(block_error) = block_result {
                        if block_error.category() == DecoderErrorCategory::EndOfStream {
                            if decode_thread.decoder_is_draining_before_unavailable_data {
                                self.wait_for_another_seek_or_exit(seek_id);
                                return;
                            }
                            let error_or_decoder_was_replaced = self.replace_drained_decoder(decode_thread);
                            let decoder_was_replaced = match error_or_decoder_was_replaced {
                                Ok(decoder_was_replaced) => decoder_was_replaced,
                                Err(error) => {
                                    if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &error) {
                                        new_seek_id = self.seek_id.load(Ordering::SeqCst);
                                        continue;
                                    }
                                    self.handle_seek_error(decode_thread, seek_id, error);
                                    return;
                                }
                            };
                            if decoder_was_replaced {
                                continue;
                            }

                            let mut state = self.take_lock();
                            self.resolve_handled_seek_while_locked(decode_thread, seek_id);
                            if !last_block.is_empty() {
                                self.queue_block(&mut state, &last_block);
                            }
                            return;
                        }

                        if block_error.category() == DecoderErrorCategory::NeedsMoreInput {
                            break;
                        }

                        if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &block_error) {
                            new_seek_id = self.seek_id.load(Ordering::SeqCst);
                            continue;
                        }
                        self.handle_seek_error(decode_thread, seek_id, block_error);
                        return;
                    }

                    if current_block.contains_media_time(timestamp) {
                        let mut state = self.take_lock();
                        self.resolve_handled_seek_while_locked(decode_thread, seek_id);
                        self.queue_block(&mut state, &current_block);
                        return;
                    }

                    if current_block.media_time_start() > timestamp {
                        let mut state = self.take_lock();
                        self.resolve_handled_seek_while_locked(decode_thread, seek_id);

                        if !last_block.is_empty() {
                            self.queue_block(&mut state, &last_block);
                        }

                        self.queue_block(&mut state, &current_block);
                        return;
                    }

                    last_block.copy_from(&current_block);

                    new_seek_id = self.seek_id.load(Ordering::SeqCst);
                }
                if new_seek_id != seek_id {
                    break;
                }

                let coded_frame_result = decode_thread.demuxer_track_reader.get_next_sample_for_track();
                let coded_frame = match coded_frame_result {
                    Ok(coded_frame) => coded_frame,
                    Err(error) => {
                        let category = error.category();
                        if category == DecoderErrorCategory::EndOfStream {
                            let Some(decoder) = &mut decode_thread.decoder else {
                                let _state = self.take_lock();
                                self.resolve_handled_seek_while_locked(decode_thread, seek_id);
                                return;
                            };
                            decoder.signal_end_of_stream();
                        } else if category == DecoderErrorCategory::PermanentlyUnavailable {
                            let Some(decoder) = &mut decode_thread.decoder else {
                                self.wait_for_another_seek_or_exit(seek_id);
                                return;
                            };
                            decode_thread.decoder_is_draining_before_unavailable_data = true;
                            decoder.signal_end_of_stream();
                        } else if category != DecoderErrorCategory::Aborted {
                            self.handle_seek_error(decode_thread, seek_id, error);
                            return;
                        }
                        continue;
                    }
                };

                let decode_result = self.receive_coded_frame(decode_thread, &coded_frame);
                if let Err(error) = decode_result {
                    if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &error) {
                        new_seek_id = self.seek_id.load(Ordering::SeqCst);
                        continue;
                    }
                    self.handle_seek_error(decode_thread, seek_id, error);
                    return;
                }

                new_seek_id = self.seek_id.load(Ordering::SeqCst);
            }
        }
    }

    fn set_halting_status_and_wait_for_seek(
        self: &Arc<Self>,
        decode_thread: &mut DecodeThreadState,
        status: PipelineStatus,
        error: Option<DecoderError>,
    ) {
        let mut state = self.take_lock();
        self.enter_halting_state(&mut state, decode_thread, status, error);

        drop(
            self.wait_condition
                .wait_while(state, |state| {
                    self.seek_id.load(Ordering::SeqCst) == self.last_processed_seek_id.load(Ordering::Relaxed)
                        && !Self::should_thread_exit_while_locked(state)
                })
                .unwrap(),
        );
    }

    fn push_data_and_decode_a_block(self: &Arc<Self>, decode_thread: &mut DecodeThreadState) {
        assert!(self.decode_thread_id_is_current_thread());

        // If a prior seek encountered a decoding error, stop here to ensure that the pipeline state stays Error.
        let current_halting_status = self.take_lock().current_halting_status;
        if current_halting_status != PipelineStatus::Pending {
            self.set_halting_status_and_wait_for_seek(decode_thread, current_halting_status, None);
            return;
        }

        if self.check_if_seek_is_needed_or_allow_demuxer_reads(self.last_processed_seek_id.load(Ordering::Relaxed)) {
            return;
        }

        let seek_is_pending =
            || self.seek_id.load(Ordering::Relaxed) != self.last_processed_seek_id.load(Ordering::Relaxed);

        while decode_thread.decoder.is_some() {
            if seek_is_pending() {
                return;
            }

            let mut queue_size = {
                let state = self.take_lock();
                state.queue.len()
            };

            while queue_size >= self.queue_max_size {
                {
                    let mut state = self.take_lock();
                    if seek_is_pending() {
                        return;
                    }

                    queue_size = state.queue.len();
                    if queue_size < self.queue_max_size {
                        continue;
                    }
                    let wait_result;
                    (state, wait_result) = self.wait_for_queue_space_while_locked(state);
                    if wait_result == WaitResult::ExitDecodeLoop {
                        return;
                    }
                    if Self::should_thread_exit_while_locked(&state) {
                        return;
                    }
                    queue_size = state.queue.len();
                }
            }

            let mut block = AudioBlock::default();
            let block_result = self.retrieve_next_block(decode_thread, &mut block);
            if let Err(block_error) = block_result {
                if block_error.category() == DecoderErrorCategory::NeedsMoreInput {
                    break;
                }
                if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &block_error) {
                    return;
                }
                if block_error.category() == DecoderErrorCategory::EndOfStream {
                    if decode_thread.decoder_is_draining_before_unavailable_data {
                        self.wait_for_another_seek_or_exit(self.last_processed_seek_id.load(Ordering::Relaxed));
                        return;
                    }
                    let replaced_result = self.replace_drained_decoder(decode_thread);
                    let decoder_was_replaced = match replaced_result {
                        Ok(decoder_was_replaced) => decoder_was_replaced,
                        Err(error) => {
                            if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &error) {
                                return;
                            }
                            self.set_halting_status_and_wait_for_seek(
                                decode_thread,
                                PipelineStatus::Error,
                                Some(error),
                            );
                            return;
                        }
                    };
                    if decoder_was_replaced {
                        continue;
                    }
                    self.set_halting_status_and_wait_for_seek(decode_thread, PipelineStatus::EndOfStream, None);
                    return;
                }
                self.set_halting_status_and_wait_for_seek(decode_thread, PipelineStatus::Error, Some(block_error));
                return;
            }

            let mut state = self.take_lock();
            self.queue_block(&mut state, &block);
        }

        // A seek can resolve while the decoder drains for a replacement, so the frame awaiting the new decoder is still
        // pending. Only draining further gets it decoded.
        if decode_thread.frame_awaiting_decoder_replacement.is_some() {
            return;
        }

        if seek_is_pending() {
            return;
        }

        let sample_result = decode_thread.demuxer_track_reader.get_next_sample_for_track();
        let coded_frame = match sample_result {
            Ok(coded_frame) => coded_frame,
            Err(error) => {
                let category = error.category();
                if category == DecoderErrorCategory::EndOfStream {
                    let Some(decoder) = &mut decode_thread.decoder else {
                        self.set_halting_status_and_wait_for_seek(decode_thread, PipelineStatus::EndOfStream, None);
                        return;
                    };
                    decoder.signal_end_of_stream();
                } else if category == DecoderErrorCategory::PermanentlyUnavailable {
                    let Some(decoder) = &mut decode_thread.decoder else {
                        self.wait_for_another_seek_or_exit(self.last_processed_seek_id.load(Ordering::Relaxed));
                        return;
                    };
                    decode_thread.decoder_is_draining_before_unavailable_data = true;
                    decoder.signal_end_of_stream();
                } else if category != DecoderErrorCategory::Aborted {
                    self.set_halting_status_and_wait_for_seek(decode_thread, PipelineStatus::Error, Some(error));
                }
                return;
            }
        };

        let decode_result = self.receive_coded_frame(decode_thread, &coded_frame);
        if let Err(error) = decode_result {
            if self.seek_to_resubmit_if_decoder_lost_its_state(decode_thread, &error) {
                return;
            }
            self.set_halting_status_and_wait_for_seek(decode_thread, PipelineStatus::Error, Some(error));
        }
    }

    fn take_lock(&self) -> MutexGuard<'_, State> {
        self.mutex.lock().unwrap()
    }

    fn wake(&self) {
        self.wait_condition.notify_all();
    }

    fn wait_for<'a>(
        &'a self,
        state: MutexGuard<'a, State>,
        timeout: Duration,
    ) -> (MutexGuard<'a, State>, WaitTimeoutResult) {
        self.wait_condition
            .wait_timeout(state, timeout.to_std_duration())
            .unwrap()
    }

    fn decode_thread_id_is_current_thread(&self) -> bool {
        self.decode_thread_id.get() == Some(&std::thread::current().id())
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
