/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::unnecessary_wraps)]

use super::*;
use crate::decoder_registrations::{raw_video_decoders, remote_video_decoders};
use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::raw_yuv::tests::format_of_size;
use crate::decoders::raw_yuv_video_decoder::tests::{planes_of, planes_of_frame};
use crate::decoders::raw_yuv_video_decoder::{RawYUVVideoDecoder, VideoFramePool};
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::decoders::registry::{create_video_decoder, install_video_decoders};
use crate::ipc_types::video_decoder_server::messages::{
    CreateDecoder, CreateDecoderResponse, SignalEndOfStream, SignalEndOfStreamResponse, SubmitCodedFrameResponse,
};
use crate::tests::withholding_video_decoder::{WithheldOutputs, WithholdingVideoDecoder};
use crate::tests::{HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS, ScenePeakChecker, TimeLimit};
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libipc_rust::Reply;
use libipc_rust::{Arrival, DispatchStatus};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_selection::VideoDecoderSelection;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_decoder_registry::{
    CreatedVideoDecoder, VideoDecoderRegistration, VideoDecoderSet, VideoStreamTraits, create_video_decoder_in_set,
};
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::sync::{Barrier, MutexGuard, Once, mpsc};
use std::thread::JoinHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameDigest {
    timestamp: Duration,
    pixel_hash: u64,
}

static REFUSING_DECODER_IS_HOSTED: AtomicBool = AtomicBool::new(false);
static REFUSED_STREAM_COUNT: AtomicU32 = AtomicU32::new(0);

// Refuses the first frame of every stream, as a hardware decoder refuses a stream it finds it cannot decode only
// once it sees the frame.
struct RefusingVideoDecoder;

impl RefusingVideoDecoder {
    fn create(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        if !REFUSING_DECODER_IS_HOSTED.load(Ordering::SeqCst) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No test is refusing streams",
            ));
        }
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
        REFUSED_STREAM_COUNT.fetch_add(1, Ordering::SeqCst);
        Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The decoder refuses every stream",
        ))
    }
    fn signal_end_of_stream(&mut self) {}
    fn take_next_output(&mut self, _: &ColorMetadata, _: Option<Duration>) -> DecoderErrorOr<Arc<VideoFrame>> {
        Err(DecoderError::with_description(
            DecoderErrorCategory::NeedsMoreInput,
            "The decoder refuses every stream",
        ))
    }
    fn flush(&mut self) {}
    fn name(&self) -> String {
        "Refusing test decoder".to_string()
    }
}

static ECHOING_DECODER_IS_HOSTED: AtomicBool = AtomicBool::new(false);
static OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER: Mutex<Vec<Option<Duration>>> = Mutex::new(Vec::new());

struct EchoedFrame {
    timestamp: Duration,
    duration: Duration,
    maximum_scene_luminance: Option<f32>,
}

// Hands out a blank frame for every coded frame, described by what came with the coded frame and not in its data,
// and records what it is asked for.
struct EchoingVideoDecoder {
    frame_pool: VideoFramePool,
    frames: VecDeque<EchoedFrame>,
    reached_end_of_stream: bool,
}

impl EchoingVideoDecoder {
    fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        if !ECHOING_DECODER_IS_HOSTED.load(Ordering::SeqCst) {
            return None;
        }
        RawYUVVideoDecoder::capabilities(codec)
    }

    fn create(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        Ok(Box::new(EchoingVideoDecoder {
            frame_pool: VideoFramePool::create().unwrap(),
            frames: VecDeque::new(),
            reached_end_of_stream: false,
        }))
    }
}

impl VideoDecoder for EchoingVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.frame_pool.set_slot_freed_callback(callback);
    }
    fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}
    fn has_any_decode_in_progress(&self) -> bool {
        !self.frames.is_empty()
    }
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, _: DecodeIntent) -> DecoderErrorOr<()> {
        self.frames.push_back(EchoedFrame {
            timestamp: coded_frame.presentation_timestamp(),
            duration: coded_frame.duration(),
            maximum_scene_luminance: coded_frame.maximum_scene_luminance(),
        });
        Ok(())
    }
    fn signal_end_of_stream(&mut self) {
        self.reached_end_of_stream = true;
    }
    fn take_next_output(&mut self, _: &ColorMetadata, target: Option<Duration>) -> DecoderErrorOr<Arc<VideoFrame>> {
        OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER.lock().unwrap().push(target);
        let Some(frame) = self.frames.front() else {
            if self.reached_end_of_stream {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "Every frame has been taken",
                ));
            }
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "No frame is waiting",
            ));
        };
        let Some(buffer) = self.frame_pool.try_acquire(16 * 16 * 3 / 2) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::TryAgain,
                "Every video frame slot is held elsewhere",
            ));
        };
        let color_metadata = ColorMetadata {
            maximum_scene_luminance: frame.maximum_scene_luminance,
            ..ColorMetadata::default()
        };
        let frame = Arc::new(VideoFrame::new(
            frame.timestamp,
            frame.duration,
            Size::new(16, 16),
            8,
            Subsampling::yuv420(),
            color_metadata,
            buffer.into_storage(),
            None,
        ));
        self.frames.pop_front();
        Ok(frame)
    }
    fn flush(&mut self) {
        self.frames.clear();
        self.reached_end_of_stream = false;
    }
    fn name(&self) -> String {
        "Echoing test decoder".to_string()
    }
}

const RAW_HOSTED_DECODER_INDEX: u32 = 3;

fn hosted_decoders() -> &'static [VideoDecoderRegistration] {
    // The withholding decoder answers only while a test is withholding outputs, the refusing decoder only while a
    // test has it refuse streams, and the echoing decoder only while a test has it hosted.
    static DECODERS: OnceLock<[VideoDecoderRegistration; 4]> = OnceLock::new();
    DECODERS.get_or_init(|| {
        [
            WithholdingVideoDecoder::registrations()[0],
            VideoDecoderRegistration::Functions {
                capabilities: RawYUVVideoDecoder::capabilities,
                create: RefusingVideoDecoder::create,
            },
            VideoDecoderRegistration::Functions {
                capabilities: EchoingVideoDecoder::capabilities,
                create: EchoingVideoDecoder::create,
            },
            VideoDecoderRegistration::Functions {
                capabilities: RawYUVVideoDecoder::capabilities,
                create: RawYUVVideoDecoder::create,
            },
        ]
    })
}

type ClientConnection = Connection<video_decoder_server::Endpoint, video_decoder_client::Endpoint>;

struct Submission {
    generation: u32,
    ring_offset: u64,
    size: u64,
    presentation_timestamp: Duration,
    decode_timestamp: Duration,
    duration: Duration,
    flags: FrameFlags,
    maximum_scene_luminance: Option<f32>,
    new_codec_configuration: Option<Vec<u8>>,
    intent: DecodeIntent,
    output_target: Option<Duration>,
}

enum Command {
    Submission(Submission, Reply<SubmitCodedFrameResponse>),
    EndOfStream(Reply<SignalEndOfStreamResponse>),
    Flush { generation: u32 },
    ReplaceRing { ring: AnonymousBuffer },
}

#[derive(Default)]
struct WaitStateData {
    commands: VecDeque<Command>,
    exit_requested: bool,
    newest_requested_generation: u32,
    storage_was_freed: bool,
    decode_completed: bool,
}

// Shared with the decoder's callbacks, which frames held by the client can outlive the session with.
#[derive(Default)]
struct WaitState {
    mutex: Mutex<WaitStateData>,
    condition: Condvar,
}

// What the test server knows of a decoder it hosts, as VideoDecoderServerConnection::DecoderSession.
struct DecoderSession {
    wait_state: Arc<WaitState>,
    // Only the connection's thread uses this.
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl DecoderSession {
    fn create(
        server: &Arc<TestServer>,
        message: CreateDecoder,
        reply: Reply<CreateDecoderResponse>,
    ) -> Arc<DecoderSession> {
        let wait_state = Arc::new(WaitState::default());
        wait_state.mutex.lock().unwrap().newest_requested_generation = message.generation;
        let mut session_thread = DecoderSessionThread {
            server: server.clone(),
            decoder_id: message.decoder_id,
            codec: message.codec,
            wait_state: wait_state.clone(),
            decoder: None,
            reported_decoder_name: String::new(),
            failure: None,
            any_decode_was_reported_in_progress: false,
            generation: message.generation,
            output_target: None,
            ring: None,
        };
        let thread = std::thread::Builder::new()
            .name("Video Decoder".to_string())
            .spawn(move || {
                session_thread.create_decoder(message, reply);
                session_thread.run();
            })
            .unwrap();
        Arc::new(DecoderSession {
            wait_state,
            thread: Mutex::new(Some(thread)),
        })
    }

    fn enqueue(&self, command: Command) {
        let mut wait_state = self.wait_state.mutex.lock().unwrap();
        if let Command::Flush { generation } = &command {
            wait_state.newest_requested_generation = *generation;
        }
        wait_state.commands.push_back(command);
        self.wait_state.condition.notify_all();
    }

    fn exit_and_detach(&self) {
        self.request_exit();
        drop(self.thread.lock().unwrap().take());
    }

    // Once this returns, the decoder will not write to any slot again.
    fn exit_and_join(&self) {
        self.request_exit();
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }

    fn request_exit(&self) {
        let mut wait_state = self.wait_state.mutex.lock().unwrap();
        wait_state.exit_requested = true;
        self.wait_state.condition.notify_all();
    }
}

struct DecoderSessionThread {
    server: Arc<TestServer>,
    decoder_id: u64,
    codec: ParsedCodec,
    wait_state: Arc<WaitState>,

    decoder: Option<Box<dyn VideoDecoder>>,
    reported_decoder_name: String,
    failure: Option<DecoderError>,
    any_decode_was_reported_in_progress: bool,
    generation: u32,
    // The latest submission's, which output the decoder finishes later is taken with as well.
    output_target: Option<Duration>,
    ring: Option<SharedMemoryMapping>,
}

impl DecoderSessionThread {
    fn run(&mut self) {
        loop {
            let mut command = None;
            let decode_completed;
            {
                let mut wait_state = self.wait_state.mutex.lock().unwrap();
                while wait_state.commands.is_empty() && !wait_state.decode_completed && !wait_state.exit_requested {
                    wait_state = self.wait_state.condition.wait(wait_state).unwrap();
                }
                if wait_state.exit_requested {
                    break;
                }
                decode_completed = std::mem::replace(&mut wait_state.decode_completed, false);
                if !wait_state.commands.is_empty() {
                    command = wait_state.commands.pop_front();
                }
            }
            // Output the decoder finished on its own goes out before the next command, which it does not depend on.
            if decode_completed && self.failure.is_none() {
                self.take_outputs();
            }
            match command {
                Some(Command::Submission(submission, reply)) => {
                    self.decode_submission(&submission);
                    self.report_whether_any_decode_is_in_progress();
                    reply.send(SubmitCodedFrameResponse);
                }
                Some(Command::EndOfStream(reply)) => self.drain_to_end_of_stream(reply),
                Some(Command::Flush { generation }) => self.apply_flush(generation),
                Some(Command::ReplaceRing { ring }) => self.ring = ring.map_read_only().ok(),
                None => {}
            }
            self.report_whether_any_decode_is_in_progress();
        }
        self.decoder = None;
    }

    fn create_decoder(&mut self, message: CreateDecoder, reply: Reply<CreateDecoderResponse>) {
        let decoder = match create_video_decoder_in_set(
            self.server.hosted_decoders,
            &CodecQuery::new(&self.codec),
            &message.codec_initialization_data,
            message.first_hosted_decoder_index,
            message.decoder_search,
        ) {
            Ok(decoder) => decoder,
            Err(error) => {
                self.failure = Some(error.clone());
                reply.send(CreateDecoderResponse {
                    result: crate::ipc_types::Media_DecoderCreationResult::Failed(error),
                });
                return;
            }
        };
        let mut index = decoder.index;
        let mut decoder = decoder.decoder;
        self.reported_decoder_name = decoder.name();
        if MISREPORT_THE_NEXT_CREATED_DECODER_INDEX.swap(false, Ordering::SeqCst) {
            index = MAXIMUM_DECODER_COUNT_IN_SET;
        }
        reply.send(CreateDecoderResponse {
            result: crate::ipc_types::Media_DecoderCreationResult::Created(crate::ipc_types::Media_HostedDecoderInfo {
                hosted_decoder_index: index,
                name: self.reported_decoder_name.as_str().into(),
                restricts_to_base_layer: false,
            }),
        });
        let wait_state = self.wait_state.clone();
        decoder.set_storage_freed_callback(Some(Box::new(move || {
            let mut locked_wait_state = wait_state.mutex.lock().unwrap();
            locked_wait_state.storage_was_freed = true;
            wait_state.condition.notify_all();
        })));
        let wait_state = self.wait_state.clone();
        decoder.set_decode_completed_callback(Some(Box::new(move |_| {
            let mut locked_wait_state = wait_state.mutex.lock().unwrap();
            locked_wait_state.decode_completed = true;
            wait_state.condition.notify_all();
        })));
        self.decoder = Some(decoder);
    }

    fn is_superseded_by_flush(&self, generation: u32) -> bool {
        let wait_state = self.wait_state.mutex.lock().unwrap();
        generation != wait_state.newest_requested_generation
    }

    fn fail(&mut self, error: DecoderError) {
        self.failure = Some(error);
        self.report_failure();
    }

    fn report_failure(&self) {
        self.server.post(video_decoder_client::messages::DecoderFailed {
            decoder_id: self.decoder_id,
            generation: self.generation,
            error: self.failure.clone().unwrap(),
        });
    }

    fn report_whether_any_decode_is_in_progress(&mut self) {
        let any_decode_is_in_progress = self
            .decoder
            .as_ref()
            .is_some_and(|decoder| decoder.has_any_decode_in_progress());
        if any_decode_is_in_progress == self.any_decode_was_reported_in_progress {
            return;
        }
        self.any_decode_was_reported_in_progress = any_decode_is_in_progress;
        self.server
            .post(video_decoder_client::messages::AnyDecodeInProgressChanged {
                decoder_id: self.decoder_id,
                any_decode_is_in_progress,
            });
    }

    fn report_decoder_name_if_changed(&mut self) {
        let name = self.decoder.as_ref().unwrap().name();
        if name == self.reported_decoder_name {
            return;
        }
        self.reported_decoder_name = name;
        self.server.post(video_decoder_client::messages::DecoderRenamed {
            decoder_id: self.decoder_id,
            name: self.reported_decoder_name.as_str().into(),
        });
    }

    fn coded_frame_for_submission(&self, submission: &Submission) -> DecoderErrorOr<CodedFrame> {
        let end = submission.ring_offset.checked_add(submission.size);
        let ring = self
            .ring
            .as_ref()
            .filter(|ring| end.is_some_and(|end| end <= ring.len() as u64));
        let Some(ring) = ring else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "A coded frame lies outside its ring",
            ));
        };

        if let Some(luminance) = submission.maximum_scene_luminance
            && (!luminance.is_finite() || luminance <= 0.0)
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "A coded frame's scene peak is not a positive luminance",
            ));
        }

        let mut data = vec![0u8; submission.size as usize];
        ring.copy_to(submission.ring_offset as usize, &mut data).unwrap();
        let new_codec_configuration = submission
            .new_codec_configuration
            .as_ref()
            .map(|configuration| configuration.clone().into_boxed_slice());
        let mut coded_frame = CodedFrame::new(
            self.codec.codec_id(),
            submission.presentation_timestamp,
            submission.decode_timestamp,
            submission.duration,
            submission.flags,
            data.into_boxed_slice(),
            new_codec_configuration,
        );
        coded_frame.set_maximum_scene_luminance(submission.maximum_scene_luminance);
        Ok(coded_frame)
    }

    fn decode_submission(&mut self, submission: &Submission) {
        if self.failure.is_some() || self.is_superseded_by_flush(submission.generation) {
            return;
        }

        let coded_frame = match self.coded_frame_for_submission(submission) {
            Ok(coded_frame) => coded_frame,
            Err(error) => {
                self.fail(error);
                return;
            }
        };

        let receive_result = self
            .decoder
            .as_mut()
            .unwrap()
            .receive_coded_data(&coded_frame, submission.intent);
        if let Err(error) = receive_result {
            self.fail(error);
        } else {
            self.report_decoder_name_if_changed();
            self.output_target = submission.output_target;
            self.take_outputs();
        }
    }

    fn drain_to_end_of_stream(&mut self, reply: Reply<SignalEndOfStreamResponse>) {
        if self.is_superseded_by_flush(self.generation) {
            return;
        }
        if self.failure.is_none() {
            self.decoder.as_mut().unwrap().signal_end_of_stream();
            self.output_target = None;
            if !self.take_outputs() {
                return;
            }
        }
        reply.send(SignalEndOfStreamResponse {});
    }

    fn apply_flush(&mut self, generation: u32) {
        self.generation = generation;
        self.output_target = None;
        if self.failure.is_some() {
            self.report_failure();
            return;
        }
        self.decoder.as_mut().unwrap().flush();
    }

    // Returns whether the decoder was drained or needs more input, rather than being abandoned or failing.
    fn take_outputs(&mut self) -> bool {
        loop {
            let error = match self
                .decoder
                .as_mut()
                .unwrap()
                .take_next_output(&ColorMetadata::default(), self.output_target)
            {
                Ok(frame) => {
                    self.send_frame(frame);
                    continue;
                }
                Err(error) => error,
            };

            let category = error.category();
            if category == DecoderErrorCategory::NeedsMoreInput || category == DecoderErrorCategory::EndOfStream {
                return true;
            }
            if category != DecoderErrorCategory::TryAgain {
                self.fail(error);
                return false;
            }

            // Every slot is held by the client, so wait for it to release one. A flush or exit means the frames
            // waiting for one are not wanted anymore.
            let mut wait_state = self.wait_state.mutex.lock().unwrap();
            // The client's consumers may hold the slots indefinitely, so the client is told not to wait for an answer.
            if !wait_state.storage_was_freed
                && !wait_state.exit_requested
                && wait_state.newest_requested_generation == self.generation
            {
                self.server
                    .post(video_decoder_client::messages::DecoderWaitingForStorage {
                        decoder_id: self.decoder_id,
                        generation: self.generation,
                    });
            }
            while !wait_state.storage_was_freed
                && !wait_state.exit_requested
                && wait_state.newest_requested_generation == self.generation
            {
                wait_state = self.wait_state.condition.wait(wait_state).unwrap();
            }
            wait_state.storage_was_freed = false;
            if wait_state.exit_requested || wait_state.newest_requested_generation != self.generation {
                return false;
            }
        }
    }

    // Tests tell the decoder that they created last to misbehave. One that an earlier test dropped can still be decoding.
    fn was_created_last(&self) -> bool {
        self.decoder_id + 1 == NEXT_DECODER_ID.load(Ordering::Relaxed)
    }

    fn send_frame(&mut self, frame: Arc<VideoFrame>) {
        let may_misbehave = self.was_created_last();
        if may_misbehave {
            let failures = std::mem::take(&mut *FAILURES_INSTEAD_OF_THE_NEXT_FRAME.lock().unwrap());
            if !failures.is_empty() {
                for category in failures {
                    self.server.post(video_decoder_client::messages::DecoderFailed {
                        decoder_id: self.decoder_id,
                        generation: self.generation,
                        error: DecoderError::with_description(category, "A failure sent in place of a frame"),
                    });
                }
                return;
            }
        }
        if may_misbehave && FAIL_INSTEAD_OF_SENDING_THE_NEXT_FRAME_AS_ABORTED.swap(false, Ordering::SeqCst) {
            self.fail(DecoderError::with_description(
                DecoderErrorCategory::Aborted,
                "A failure that only a media stream reports",
            ));
            return;
        }
        let metadata = VideoFrameMetadata::for_frame(&frame);
        let mut pixels = frame.storage().pixels().duplicate().unwrap();
        if may_misbehave && SEND_THE_NEXT_FRAME_WITHOUT_ITS_PIXELS.swap(false, Ordering::SeqCst) {
            pixels = VideoFramePixels::SharedMemory(AnonymousBuffer::create(1).unwrap());
        }

        // The frame is held before the client hears of it, so that its release cannot arrive first.
        let frame_id = self.server.hold_frame_until_released(frame);
        self.server.post(video_decoder_client::messages::FrameDecoded {
            decoder_id: self.decoder_id,
            generation: self.generation,
            frame_id,
            metadata,
            pixels,
        });
        let should_close_connection = self.server.should_close_after_decoding_frame();
        let should_stall = self.server.should_stall_after_decoding_frame();
        if should_close_connection {
            self.server.send_event(ServerEvent::Close);
        }
        if should_stall {
            let mut wait_state = self.wait_state.mutex.lock().unwrap();
            while !wait_state.exit_requested {
                wait_state = self.wait_state.condition.wait(wait_state).unwrap();
            }
        }
    }
}

type ServerFunction = Box<dyn FnOnce(&Arc<TestServer>) + Send>;

enum ServerEvent {
    Arrival(Arrival),
    Close,
    Run(ServerFunction),
}

#[derive(Default)]
struct HeldFrames {
    frames: HashMap<u64, Arc<VideoFrame>>,
    next_held_frame_id: u64,
}

// The server side of the protocol, as VideoDecoderServerConnection speaks it, hosting decoders of this crate.
struct TestServer {
    connection: Arc<ClientConnection>,
    events: Mutex<mpsc::Sender<ServerEvent>>,
    hosted_decoders: &'static [VideoDecoderRegistration],
    // Only the server's thread uses this.
    sessions: Mutex<HashMap<u64, Arc<DecoderSession>>>,

    held_frames: Mutex<HeldFrames>,

    frames_until_close: AtomicU32,
    frames_until_stall: AtomicU32,
}

fn count_down_decoded_frame(frames_remaining: &AtomicU32) -> bool {
    let mut frames = frames_remaining.load(Ordering::Relaxed);
    loop {
        if frames == 0 {
            return false;
        }
        match frames_remaining.compare_exchange(frames, frames - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(current_frames) => frames = current_frames,
        }
    }
    frames == 1
}

impl TestServer {
    fn post<Message: libipc_rust::EndpointMessage<Endpoint = video_decoder_client::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn send_event(&self, event: ServerEvent) {
        let _ = self.events.lock().unwrap().send(event);
    }

    fn hold_frame_until_released(&self, frame: Arc<VideoFrame>) -> u64 {
        let mut held_frames = self.held_frames.lock().unwrap();
        held_frames.next_held_frame_id += 1;
        let frame_id = held_frames.next_held_frame_id;
        held_frames.frames.insert(frame_id, frame);
        frame_id
    }

    fn should_close_after_decoding_frame(&self) -> bool {
        count_down_decoded_frame(&self.frames_until_close)
    }

    fn should_stall_after_decoding_frame(&self) -> bool {
        count_down_decoded_frame(&self.frames_until_stall)
    }

    fn die(self: &Arc<Self>) {
        {
            let mut running_server = RUNNING_SERVER.lock().unwrap();
            if running_server
                .server
                .as_ref()
                .is_some_and(|server| Arc::ptr_eq(server, self))
            {
                running_server.server = None;
            }
        }
        // The client may still be showing frames in the slots held for it, so nothing may decode into them anymore.
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap());
        for session in sessions.values() {
            session.exit_and_join();
        }
        drop(sessions);

        let held_frames = std::mem::take(&mut self.held_frames.lock().unwrap().frames);
        drop(held_frames);
    }
}

struct ServerHandler {
    server: Arc<TestServer>,
}

impl video_decoder_server::Handler for ServerHandler {
    fn create_decoder(
        &mut self,
        message: CreateDecoder,
        reply: Reply<CreateDecoderResponse>,
    ) -> Result<(), Misbehavior> {
        let mut sessions = self.server.sessions.lock().unwrap();
        if sessions.contains_key(&message.decoder_id) {
            return Err(Misbehavior("create_decoder: decoder ID already exists"));
        }
        SERVER_LOG
            .lock()
            .unwrap()
            .create_requests
            .push((message.first_hosted_decoder_index, message.decoder_search));
        let decoder_id = message.decoder_id;
        let session = DecoderSession::create(&self.server, message, reply);
        sessions.insert(decoder_id, session);
        Ok(())
    }

    fn destroy_decoder(&mut self, message: video_decoder_server::messages::DestroyDecoder) -> Result<(), Misbehavior> {
        let session = self.server.sessions.lock().unwrap().remove(&message.decoder_id);
        if let Some(session) = session {
            session.exit_and_detach();
        }
        Ok(())
    }

    fn replace_coded_data_ring(
        &mut self,
        message: video_decoder_server::messages::ReplaceCodedDataRing,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.server.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::ReplaceRing { ring: message.ring });
        }
        Ok(())
    }

    fn submit_coded_frame(
        &mut self,
        message: video_decoder_server::messages::SubmitCodedFrame,
        reply: Reply<SubmitCodedFrameResponse>,
    ) -> Result<(), Misbehavior> {
        let sessions = self.server.sessions.lock().unwrap();
        let Some(session) = sessions.get(&message.decoder_id) else {
            return Ok(());
        };
        let submission = Submission {
            generation: message.generation,
            ring_offset: message.ring_offset,
            size: message.size,
            presentation_timestamp: message.presentation_timestamp,
            decode_timestamp: message.decode_timestamp,
            duration: message.duration,
            flags: message.flags,
            maximum_scene_luminance: message.maximum_scene_luminance,
            new_codec_configuration: message.new_codec_configuration,
            intent: message.intent,
            output_target: message.output_target,
        };
        session.enqueue(Command::Submission(submission, reply));
        Ok(())
    }

    fn signal_end_of_stream(
        &mut self,
        message: SignalEndOfStream,
        reply: Reply<SignalEndOfStreamResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.server.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::EndOfStream(reply));
        }
        Ok(())
    }

    fn flush(&mut self, message: video_decoder_server::messages::Flush) -> Result<(), Misbehavior> {
        if let Some(session) = self.server.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::Flush {
                generation: message.generation,
            });
        }
        Ok(())
    }

    fn release_frame(&mut self, message: video_decoder_server::messages::ReleaseFrame) -> Result<(), Misbehavior> {
        SERVER_LOG.lock().unwrap().released_frame_ids.push(message.frame_id);
        // The frame is dropped outside the lock, since freeing its slot wakes the decoder thread that may be taking it.
        let frame = {
            let mut held_frames = self.server.held_frames.lock().unwrap();
            held_frames.frames.remove(&message.frame_id)
        };
        drop(frame);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.server.die();
    }
}

#[derive(Default)]
struct ServerLog {
    create_requests: Vec<(u32, DecoderSearch)>,
    released_frame_ids: Vec<u64>,
}

static SERVER_LOG: Mutex<ServerLog> = Mutex::new(ServerLog {
    create_requests: Vec::new(),
    released_frame_ids: Vec::new(),
});

static MISREPORT_THE_NEXT_CREATED_DECODER_INDEX: AtomicBool = AtomicBool::new(false);
static SEND_THE_NEXT_FRAME_WITHOUT_ITS_PIXELS: AtomicBool = AtomicBool::new(false);
static FAIL_INSTEAD_OF_SENDING_THE_NEXT_FRAME_AS_ABORTED: AtomicBool = AtomicBool::new(false);
static FAILURES_INSTEAD_OF_THE_NEXT_FRAME: Mutex<Vec<DecoderErrorCategory>> = Mutex::new(Vec::new());

static SERVER_LAUNCH_COUNT: AtomicU32 = AtomicU32::new(0);
// The broker refuses to launch a server once this runs out, as the Browser does after losing servers too often.
static REMAINING_SERVER_LAUNCHES: AtomicU32 = AtomicU32::new(u32::MAX);
static UNRESPONSIVE_SERVER_REPORT_COUNT: AtomicU32 = AtomicU32::new(0);

// The server that is running, if any.
struct RunningServer {
    server: Option<Arc<TestServer>>,
    close_every_server_after_frames: u32,
    stall_every_server_after_frames: u32,
}

static RUNNING_SERVER: Mutex<RunningServer> = Mutex::new(RunningServer {
    server: None,
    close_every_server_after_frames: 0,
    stall_every_server_after_frames: 0,
});

fn serve(transport: Transport) {
    let (event_sender, events) = mpsc::channel();
    let arrival_sender = Mutex::new(event_sender.clone());
    let (connection, mut dispatcher) = ClientConnection::new(transport, move |arrival| {
        let _ = arrival_sender.lock().unwrap().send(ServerEvent::Arrival(arrival));
    });
    let server = Arc::new(TestServer {
        connection,
        events: Mutex::new(event_sender),
        hosted_decoders: hosted_decoders(),
        sessions: Mutex::new(HashMap::new()),
        held_frames: Mutex::new(HeldFrames::default()),
        frames_until_close: AtomicU32::new(0),
        frames_until_stall: AtomicU32::new(0),
    });
    {
        let mut running_server = RUNNING_SERVER.lock().unwrap();
        if running_server.close_every_server_after_frames > 0 {
            server
                .frames_until_close
                .store(running_server.close_every_server_after_frames, Ordering::Relaxed);
        }
        if running_server.stall_every_server_after_frames > 0 {
            server
                .frames_until_stall
                .store(running_server.stall_every_server_after_frames, Ordering::Relaxed);
        }
        running_server.server = Some(server.clone());
    }

    let mut handler = ServerHandler { server: server.clone() };
    for event in events {
        match event {
            ServerEvent::Arrival(arrival) => {
                if dispatcher.dispatch(arrival, &mut handler) == DispatchStatus::Closed {
                    break;
                }
            }
            ServerEvent::Close => {
                server.connection.close();
                server.die();
                break;
            }
            ServerEvent::Run(function) => function(&server),
        }
    }
}

// Hosts a server on a thread of its own, as the VideoDecoderServer process would.
fn launch_in_process_server() -> ErrorOr<Transport> {
    let (local_transport, remote_handle) = Transport::create_paired()?;
    SERVER_LAUNCH_COUNT.fetch_add(1, Ordering::SeqCst);

    std::thread::Builder::new()
        .name("Video Decoder Server".to_string())
        .spawn(move || serve(local_transport))?;
    Ok(Transport::from_handle(remote_handle)?)
}

// Applies to the running server, and to every one launched after it while the count is set.
fn close_servers_after_decoded_frames(frame_count: u32) {
    let mut running_server = RUNNING_SERVER.lock().unwrap();
    running_server.close_every_server_after_frames = frame_count;
    if let Some(server) = &running_server.server {
        server.frames_until_close.store(frame_count, Ordering::Relaxed);
    }
}

// Likewise, for servers whose decoders stop making progress.
fn stall_servers_after_decoded_frames(frame_count: u32) {
    let mut running_server = RUNNING_SERVER.lock().unwrap();
    running_server.stall_every_server_after_frames = frame_count;
    if let Some(server) = &running_server.server {
        server.frames_until_stall.store(frame_count, Ordering::Relaxed);
    }
}

fn running_server() -> Option<Arc<TestServer>> {
    RUNNING_SERVER.lock().unwrap().server.clone()
}

fn close_the_running_server() {
    if let Some(server) = running_server() {
        server.send_event(ServerEvent::Close);
    }
}

fn use_remote_decoders() {
    install_video_decoders(vec![
        VideoDecoderSet::Delegated(remote_video_decoders()),
        VideoDecoderSet::Registrations(raw_video_decoders()),
    ]);
}

fn use_local_decoders() {
    install_video_decoders(vec![VideoDecoderSet::Registrations(raw_video_decoders())]);
}

fn digest_frame(frame: &VideoFrame) -> FrameDigest {
    let planes = planes_of_frame(frame);
    let mut hasher = DefaultHasher::new();
    planes.y.hash(&mut hasher);
    planes.u.hash(&mut hasher);
    planes.v.hash(&mut hasher);
    FrameDigest {
        timestamp: frame.timestamp(),
        pixel_hash: hasher.finish(),
    }
}

const TEST_FRAME_DURATION: Duration = Duration::from_milliseconds(33);

fn raw_frame(format: &RawYUVFormat, index: usize, carries_configuration: bool) -> CodedFrame {
    let timestamp = Duration::from_milliseconds(index as i64 * 33);
    let mut configuration = None;
    if carries_configuration {
        configuration = Some(format.to_configuration());
    }
    CodedFrame::new(
        CodecID::RawYUV,
        timestamp,
        timestamp,
        TEST_FRAME_DURATION,
        FrameFlags::Keyframe,
        planes_of(format, (16 + index * 3 % 200) as u8, (64 + index % 128) as u8),
        configuration,
    )
}

// Every frame stands alone and differs from the others, and together they do not fit the smallest ring.
fn test_stream() -> Vec<CodedFrame> {
    let format = format_of_size(320, 180);
    let stream: Vec<CodedFrame> = (0..60).map(|index| raw_frame(&format, index, index == 0)).collect();
    assert!(stream.iter().map(|frame| frame.data().len()).sum::<usize>() > MINIMUM_RING_SIZE);
    stream
}

fn test_codec() -> ParsedCodec {
    ParsedCodec::new(CodecID::RawYUV)
}

// Frames submitted again after a decoder loses its state can repeat ones that were already delivered, which the
// sinks ignore, since they show nothing new.
fn append_unless_repeated(digests: &mut Vec<FrameDigest>, digest: FrameDigest) {
    if digests.last().is_some_and(|last| digest.timestamp <= last.timestamp) {
        return;
    }
    digests.push(digest);
}

// Decodes a stream as DecodedVideoProducer does: with the first decoder that can, submitting again from the keyframe
// of the frame last delivered when the decoder loses its state, and passing on to the next decoder when one refuses
// the stream.
fn decode_every_frame_while(stream: &[CodedFrame], after_each_frame: impl FnMut()) -> Vec<FrameDigest> {
    decode_every_frame_of_codec_while(&test_codec(), stream, after_each_frame)
}

fn decode_every_frame_of_codec_while(
    codec: &ParsedCodec,
    stream: &[CodedFrame],
    mut after_each_frame: impl FnMut(),
) -> Vec<FrameDigest> {
    let configuration = stream[0].new_codec_configuration().unwrap();
    let mut created: Option<CreatedVideoDecoder> = None;
    let mut decoder_to_pass_over = VideoDecoderSelection::default();
    let mut next_frame_index = 0;
    let mut signaled_end_of_stream = false;
    let mut digests = Vec::new();

    let mut time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        assert!(!time_limit.has_passed(), "Timed out waiting for a frame");
        if created.is_none() {
            created = Some(
                create_video_decoder(
                    codec,
                    configuration,
                    std::mem::take(&mut decoder_to_pass_over),
                    &VideoStreamTraits::default(),
                )
                .unwrap(),
            );
        }
        let decoder = &mut created.as_mut().unwrap().decoder;

        let mut error = match decoder.take_next_output(&ColorMetadata::default(), None) {
            Ok(frame) => {
                append_unless_repeated(&mut digests, digest_frame(&frame));
                drop(frame);
                after_each_frame();
                time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
                continue;
            }
            Err(error) => error,
        };
        if error.category() == DecoderErrorCategory::EndOfStream {
            break;
        }
        if error.category() == DecoderErrorCategory::TryAgain {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }
        if error.category() == DecoderErrorCategory::NeedsMoreInput {
            if next_frame_index < stream.len() {
                match decoder.receive_coded_data(&stream[next_frame_index], DecodeIntent::Output) {
                    Ok(()) => {
                        next_frame_index += 1;
                        continue;
                    }
                    Err(receive_error) => error = receive_error,
                }
            } else {
                if !signaled_end_of_stream {
                    decoder.signal_end_of_stream();
                    signaled_end_of_stream = true;
                }
                continue;
            }
        }

        match error.category() {
            DecoderErrorCategory::NeedsResubmission => decoder.flush(),
            DecoderErrorCategory::NotImplemented => {
                decoder_to_pass_over = created.take().unwrap().selection;
            }
            _ => panic!("An error occurred while decoding: {}", error.description()),
        }
        next_frame_index = digests.len().saturating_sub(1);
        while !stream[next_frame_index].is_keyframe() {
            next_frame_index -= 1;
        }
        signaled_end_of_stream = false;
    }
    digests
}

fn decode_every_frame(stream: &[CodedFrame]) -> Vec<FrameDigest> {
    decode_every_frame_while(stream, || {})
}

fn decode_every_frame_locally(stream: &[CodedFrame]) -> Vec<FrameDigest> {
    use_local_decoders();
    let digests = decode_every_frame(stream);
    use_remote_decoders();
    digests
}

// The Browser is asked for transports from the MediaServer's main thread, which never asks for one itself. The tests
// ask from this thread, so the requester gets a thread of its own, as the Browser's answers would arrive on.
fn install_transport_requester_on_its_own_thread() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let (installed_sender, installed) = mpsc::channel();
        std::thread::Builder::new()
            .name("Transport Requester".to_string())
            .spawn(move || {
                let event_loop = ManuallyPumpedEventLoop::create();
                RemoteVideoDecoder::set_server_broker(
                    event_loop.handle(),
                    Some(Box::new(|callback| {
                        if REMAINING_SERVER_LAUNCHES.load(Ordering::SeqCst) == 0 {
                            callback(Err(Error::from_string_literal("The broker launches no more servers")));
                            return;
                        }
                        REMAINING_SERVER_LAUNCHES.fetch_sub(1, Ordering::SeqCst);
                        #[cfg(cpp_media_libraries)]
                        if THE_SERVERS_LAUNCHED_ARE_REAL.load(Ordering::SeqCst) {
                            callback(real_server::launch_in_process_real_server());
                            return;
                        }
                        callback(launch_in_process_server());
                    })),
                    Some(Box::new(|| {
                        // Only the stuck server stalls, and its replacement is only requested after this report.
                        let mut running_server = RUNNING_SERVER.lock().unwrap();
                        running_server.stall_every_server_after_frames = 0;
                        UNRESPONSIVE_SERVER_REPORT_COUNT.fetch_add(1, Ordering::SeqCst);
                    })),
                    // The answer comes from the test, which expects this.
                    Some(Box::new(|callback| {
                        CAPABILITIES_REQUESTS.lock().unwrap().push_back(callback);
                    })),
                );
                installed_sender.send(()).unwrap();
                loop {
                    event_loop.pump_waiting_for_tasks(Duration::from_seconds(3600));
                }
            })
            .unwrap();
        installed.recv().unwrap();
    });
}

#[test]
#[should_panic(expected = "The server broker is set only once")]
fn the_server_broker_cannot_be_replaced() {
    let _guard = set_up();
    let event_loop = ManuallyPumpedEventLoop::create();
    RemoteVideoDecoder::set_server_broker(event_loop.handle(), None, None, None);
}

// Whether the broker launches the real server, which the tests of real_server decode through, or the server of this file.
static THE_SERVERS_LAUNCHED_ARE_REAL: AtomicBool = AtomicBool::new(false);

// Leaves the server that the decoders are connected to, if it is of the other kind, so that the next one launched is
// of the kind asked for.
fn launch_servers_of_kind(are_real: bool) {
    if THE_SERVERS_LAUNCHED_ARE_REAL.swap(are_real, Ordering::SeqCst) == are_real {
        return;
    }
    run_on_connection_thread(|| {
        if let Some(connection) = VideoDecoderClientConnection::current_on_connection_thread() {
            connection.shutdown();
        }
    });
    assert!(VideoDecoderClientConnection::current().is_none());
}

// The server, its broker and the installed decoders belong to the process, so these tests run one at a time.
fn set_up() -> MutexGuard<'static, ()> {
    let guard = lock_installed_decoders_for_test();
    install_transport_requester_on_its_own_thread();
    launch_servers_of_kind(false);
    use_remote_decoders();

    close_servers_after_decoded_frames(0);
    stall_servers_after_decoded_frames(0);
    REMAINING_SERVER_LAUNCHES.store(u32::MAX, Ordering::SeqCst);
    REFUSING_DECODER_IS_HOSTED.store(false, Ordering::SeqCst);
    ECHOING_DECODER_IS_HOSTED.store(false, Ordering::SeqCst);
    MISREPORT_THE_NEXT_CREATED_DECODER_INDEX.store(false, Ordering::SeqCst);
    SEND_THE_NEXT_FRAME_WITHOUT_ITS_PIXELS.store(false, Ordering::SeqCst);
    FAIL_INSTEAD_OF_SENDING_THE_NEXT_FRAME_AS_ABORTED.store(false, Ordering::SeqCst);
    FAILURES_INSTEAD_OF_THE_NEXT_FRAME.lock().unwrap().clear();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None);
    RemoteVideoDecoder::set_time_without_progress_until_server_is_stuck(Duration::from_seconds(10));
    guard
}

fn create_remote_decoder(stream: &[CodedFrame]) -> VideoDecoderInSet {
    RemoteVideoDecoder::try_create(
        &test_codec(),
        stream[0].new_codec_configuration().unwrap(),
        0,
        DecoderSearch::FromIndexOnward,
    )
    .unwrap()
}

fn take_next_output(decoder: &mut dyn VideoDecoder) -> DecoderErrorOr<Arc<VideoFrame>> {
    decoder.take_next_output(&ColorMetadata::default(), None)
}

fn category_of(result: &DecoderErrorOr<Arc<VideoFrame>>) -> Option<DecoderErrorCategory> {
    result.as_ref().err().map(DecoderError::category)
}

// Takes the next frame, submitting the stream's frames as the decoder asks for them.
fn take_frame(decoder: &mut dyn VideoDecoder, stream: &[CodedFrame], next_frame_index: &mut usize) -> FrameDigest {
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        assert!(!time_limit.has_passed(), "Timed out waiting for a frame");
        let error = match take_next_output(decoder) {
            Ok(frame) => return digest_frame(&frame),
            Err(error) => error,
        };
        assert_eq!(
            error.category(),
            DecoderErrorCategory::NeedsMoreInput,
            "{}",
            error.description()
        );
        if *next_frame_index < stream.len() {
            decoder
                .receive_coded_data(&stream[*next_frame_index], DecodeIntent::Output)
                .unwrap();
            *next_frame_index += 1;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

// Takes output until the decoder answers with the category, which it does once it has heard of what the test did to
// its server.
fn take_output_until_answered(decoder: &mut dyn VideoDecoder, category: DecoderErrorCategory) {
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        assert!(!time_limit.has_passed(), "Timed out waiting for the decoder's answer");
        let result = take_next_output(decoder);
        if category_of(&result) == Some(category) {
            return;
        }
        if result.is_ok() {
            continue;
        }
        assert_eq!(category_of(&result), Some(DecoderErrorCategory::NeedsMoreInput));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn frames_decoded_by_the_server_match_local_decoding() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);
    assert!(expected.len() > 10);
    assert_eq!(expected.len(), stream.len());

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    let actual = decode_every_frame(&stream);
    assert_eq!(actual, expected);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before <= 1);
}

#[test]
fn a_lost_server_is_relaunched_and_decoding_resumes_where_it_left_off() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    close_servers_after_decoded_frames(7);
    let actual = decode_every_frame_while(&stream, || {
        // Only the first server is lost.
        if SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before {
            close_servers_after_decoded_frames(0);
        }
    });
    close_servers_after_decoded_frames(0);
    assert_eq!(actual, expected);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before);
}

#[test]
fn a_stuck_server_is_reported_and_replaced() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);

    RemoteVideoDecoder::set_time_without_progress_until_server_is_stuck(Duration::from_milliseconds(500));
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    let reports_before = UNRESPONSIVE_SERVER_REPORT_COUNT.load(Ordering::SeqCst);
    stall_servers_after_decoded_frames(7);
    let actual = decode_every_frame(&stream);
    RemoteVideoDecoder::set_time_without_progress_until_server_is_stuck(Duration::from_seconds(10));

    assert_eq!(actual, expected);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before);
    assert_eq!(
        UNRESPONSIVE_SERVER_REPORT_COUNT.load(Ordering::SeqCst) - reports_before,
        1
    );
}

#[test]
fn a_decoder_whose_server_is_no_longer_launched_falls_back_to_the_next_decoder() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);

    // A server that is running already is lost like the ones launched here.
    const ALLOWED_LAUNCHES: u32 = 2;
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    REMAINING_SERVER_LAUNCHES.store(ALLOWED_LAUNCHES, Ordering::SeqCst);
    close_servers_after_decoded_frames(3);
    let actual = decode_every_frame(&stream);
    close_servers_after_decoded_frames(0);
    REMAINING_SERVER_LAUNCHES.store(u32::MAX, Ordering::SeqCst);
    assert_eq!(actual, expected);

    // Every server that the broker launched was lost, and once it refused, decoding fell back to this process.
    assert_eq!(
        SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before,
        ALLOWED_LAUNCHES
    );
}

#[test]
fn a_stream_one_server_decoder_refuses_falls_back_to_the_next_server_decoder() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);

    // Without a local decoder to fall back to, only the server's next decoder can decode the stream.
    install_video_decoders(vec![VideoDecoderSet::Delegated(remote_video_decoders())]);
    REFUSING_DECODER_IS_HOSTED.store(true, Ordering::SeqCst);
    let refused_before = REFUSED_STREAM_COUNT.load(Ordering::SeqCst);
    let actual = decode_every_frame(&stream);
    REFUSING_DECODER_IS_HOSTED.store(false, Ordering::SeqCst);
    use_remote_decoders();

    assert!(REFUSED_STREAM_COUNT.load(Ordering::SeqCst) > refused_before);
    assert_eq!(actual, expected);
}

#[test]
fn a_seek_discards_the_frames_in_flight() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream);
    assert!(expected.len() > 20);

    let mut decoder = create_remote_decoder(&stream).decoder;
    let mut next_frame_index = 0;
    for expected_digest in &expected[..3] {
        assert_eq!(
            take_frame(&mut *decoder, &stream, &mut next_frame_index),
            *expected_digest
        );
    }
    while next_frame_index < 5 {
        decoder
            .receive_coded_data(&stream[next_frame_index], DecodeIntent::Output)
            .unwrap();
        next_frame_index += 1;
    }

    // Seeking backward leaves the frames already submitted for later timestamps in flight.
    let target = &expected[1];
    decoder.flush();
    next_frame_index = 1;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), *target);
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[2]);
}

// A decoder whose server withholds as many outputs as it can, and so has stopped answering: the last submissions in
// flight stay unanswered until the test releases an output.
struct StalledDecoding {
    withheld_outputs: Arc<WithheldOutputs>,
    decoder: Box<dyn VideoDecoder>,
}

fn submit_until_the_server_stops_answering(
    stream: &[CodedFrame],
    unanswered_submission_count: usize,
) -> StalledDecoding {
    let withheld_outputs = WithheldOutputs::create();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(Some(withheld_outputs.clone()));
    let mut decoder = create_remote_decoder(stream).decoder;
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None);
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    for coded_frame in &stream[1..WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS + unanswered_submission_count] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
    }
    assert!(withheld_outputs.wait_until_withheld_count_reaches(
        WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS,
        Duration::from_seconds(5)
    ));
    StalledDecoding {
        withheld_outputs,
        decoder,
    }
}

// The server answers the submissions a flush supersedes only once its decoder lets it, so the frames submitted after
// the flush must not wait behind them.
#[test]
fn superseded_submissions_are_not_waited_for_after_a_flush() {
    let _guard = set_up();
    let stream = test_stream();
    let mut stalled = submit_until_the_server_stops_answering(&stream, RemoteVideoDecoder::MAXIMUM_FRAMES_IN_FLIGHT);
    stalled.decoder.flush();

    let (answer_sender, answers) = mpsc::channel();
    std::thread::scope(|scope| {
        // Takes output on a thread of its own, so that a wait inside the call can be observed and ended from the test.
        let decoder = &mut stalled.decoder;
        scope.spawn(move || {
            let result = take_next_output(&mut **decoder);
            let _ = answer_sender.send(category_of(&result).unwrap_or(DecoderErrorCategory::Unknown));
        });

        let answer = answers.recv_timeout(std::time::Duration::from_secs(2));
        // Letting the server's decoder finish answers the superseded submissions and ends the taker either way.
        while stalled.withheld_outputs.release_next() {}
        match answer {
            Ok(answer) => assert_eq!(answer, DecoderErrorCategory::NeedsMoreInput),
            Err(_) => panic!("The frames submitted before the flush were waited for"),
        }
    });
}

// A frame the server's decoder finishes after the server answered its submission has to reach the client, and wake
// it, without the client submitting anything else.
#[test]
fn output_the_server_decoder_finishes_later_wakes_the_client() {
    let _guard = set_up();
    let stream = test_stream();
    let withheld_outputs = WithheldOutputs::create();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(Some(withheld_outputs.clone()));
    let mut decoder = create_remote_decoder(&stream).decoder;
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None);

    let (wake_sender, wakes) = mpsc::channel();
    let wake_sender = Mutex::new(wake_sender);
    decoder.set_decode_completed_callback(Some(Box::new(move |completion| {
        if completion != DecodeCompletion::ProducedOutput {
            return;
        }
        let _ = wake_sender.lock().unwrap().send(());
    })));

    const SUBMITTED_FRAME_COUNT: usize = 3;
    for coded_frame in &stream[..SUBMITTED_FRAME_COUNT] {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
    }

    let result = take_next_output(&mut *decoder);
    assert_eq!(category_of(&result), Some(DecoderErrorCategory::NeedsMoreInput));
    assert!(withheld_outputs.wait_until_withheld_count_reaches(SUBMITTED_FRAME_COUNT, Duration::from_seconds(5)));
    assert!(wakes.try_recv().is_err());

    assert!(withheld_outputs.release_next());
    assert!(
        wakes.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
        "The client was not woken for the frame the server's decoder finished"
    );

    let frame = take_next_output(&mut *decoder);
    match frame {
        Ok(frame) => assert_eq!(frame.timestamp(), stream[0].presentation_timestamp()),
        Err(error) => panic!(
            "The frame the server's decoder finished was not delivered: {}",
            error.description()
        ),
    }
}

// The server reports its decoder idle once it has sent the frame that the decoder finished, but that frame is still
// output for the client's caller to take, so the client must keep reporting a decode in progress until the frame is
// taken.
#[test]
fn a_frame_waiting_to_be_taken_counts_as_a_decode_in_progress() {
    let _guard = set_up();
    let stream = test_stream();
    let withheld_outputs = WithheldOutputs::create();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(Some(withheld_outputs.clone()));
    let mut decoder = create_remote_decoder(&stream).decoder;
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(None);

    let (output_sender, outputs) = mpsc::channel();
    let output_sender = Mutex::new(output_sender);
    decoder.set_decode_completed_callback(Some(Box::new(move |completion| {
        if completion != DecodeCompletion::ProducedOutput {
            return;
        }
        let _ = output_sender.lock().unwrap().send(());
    })));

    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    assert!(withheld_outputs.wait_until_withheld_count_reaches(1, Duration::from_seconds(5)));
    assert!(decoder.has_any_decode_in_progress());

    assert!(withheld_outputs.release_next());
    assert!(
        outputs.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
        "The frame the server's decoder finished did not reach the client"
    );

    // Give the server's report that its decoder is idle time to arrive.
    let settle_time_limit = TimeLimit::start_with_limit(Duration::from_milliseconds(300));
    while decoder.has_any_decode_in_progress() && !settle_time_limit.has_passed() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(decoder.has_any_decode_in_progress());

    let frame = take_next_output(&mut *decoder);
    assert!(frame.is_ok());
    assert!(!decoder.has_any_decode_in_progress());
}

struct DecoderOfAServerOutOfSlots {
    decoder: Box<dyn VideoDecoder>,
    held_frames: Vec<Arc<VideoFrame>>,
    storage_freed_count: Arc<AtomicUsize>,
}

fn hold_frames_until_the_server_runs_out_of_slots(stream: &[CodedFrame]) -> DecoderOfAServerOutOfSlots {
    let mut decoder = create_remote_decoder(stream).decoder;
    let storage_freed_count = Arc::new(AtomicUsize::new(0));
    let counted_storage_freed_count = storage_freed_count.clone();
    decoder.set_storage_freed_callback(Some(Box::new(move || {
        counted_storage_freed_count.fetch_add(1, Ordering::SeqCst);
    })));
    decoder.set_decode_completed_callback(Some(Box::new(|_| {})));

    let mut held_frames = Vec::new();
    let mut server_ran_out_of_slots = false;
    for coded_frame in &stream[..32] {
        if server_ran_out_of_slots {
            break;
        }
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
        loop {
            let error = match take_next_output(&mut *decoder) {
                Ok(frame) => {
                    held_frames.push(frame);
                    continue;
                }
                Err(error) => error,
            };
            if error.category() == DecoderErrorCategory::TryAgain {
                server_ran_out_of_slots = true;
                break;
            }
            if error.category() == DecoderErrorCategory::NeedsMoreInput {
                break;
            }
            panic!("Unexpected decoder error: {}", error.description());
        }
    }
    assert!(server_ran_out_of_slots);
    assert_eq!(held_frames.len(), VideoFramePool::MAX_SLOT_COUNT as usize);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 0);
    DecoderOfAServerOutOfSlots {
        decoder,
        held_frames,
        storage_freed_count,
    }
}

// Once the client holds every slot the server can decode into, the server waits for one to be released, and the
// client answers TryAgain until a release of its own lets the server decode again.
#[test]
fn a_server_out_of_slots_is_waited_for_until_a_frame_is_released() {
    let _guard = set_up();
    let stream = test_stream();
    let DecoderOfAServerOutOfSlots {
        mut decoder,
        mut held_frames,
        storage_freed_count,
    } = hold_frames_until_the_server_runs_out_of_slots(&stream);

    // Nothing has changed for the server, so the answer is the same without waiting.
    let result = take_next_output(&mut *decoder);
    assert_eq!(category_of(&result), Some(DecoderErrorCategory::TryAgain));

    let last_held_timestamp = held_frames.last().unwrap().timestamp();
    held_frames.remove(0);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);

    let frame = take_next_output(&mut *decoder);
    match &frame {
        Ok(frame) => assert!(frame.timestamp() > last_held_timestamp),
        Err(error) => panic!(
            "The frame decoded into the released slot was not delivered: {}",
            error.description()
        ),
    }
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_frame_released_after_its_decoder_is_gone_still_reports_the_storage_freed() {
    let _guard = set_up();
    let stream = test_stream();
    let DecoderOfAServerOutOfSlots {
        decoder,
        mut held_frames,
        storage_freed_count,
    } = hold_frames_until_the_server_runs_out_of_slots(&stream);

    drop(decoder);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 0);
    held_frames.remove(0);
    assert_eq!(storage_freed_count.load(Ordering::SeqCst), 1);
}

#[test]
fn scene_peaks_from_the_container_reach_the_server_with_their_frames() {
    let _guard = set_up();
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS);
    let format = format_of_size(16, 16);
    let coded_frames: Vec<CodedFrame> = HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS
        .iter()
        .enumerate()
        .map(|(index, scene_peak)| {
            let timestamp = Duration::from_milliseconds(scene_peak.milliseconds);
            let mut configuration = None;
            if index == 0 {
                configuration = Some(format.to_configuration());
            }
            let mut coded_frame = CodedFrame::new(
                CodecID::RawYUV,
                timestamp,
                timestamp,
                TEST_FRAME_DURATION,
                FrameFlags::Keyframe,
                Box::default(),
                configuration,
            );
            coded_frame.set_maximum_scene_luminance(scene_peak.luminance.map(|luminance| luminance as f32));
            coded_frame
        })
        .collect();

    ECHOING_DECODER_IS_HOSTED.store(true, Ordering::SeqCst);
    let mut decoder = create_remote_decoder(&coded_frames).decoder;
    ECHOING_DECODER_IS_HOSTED.store(false, Ordering::SeqCst);
    assert_eq!(decoder.name(), "Echoing test decoder");

    let (wake_sender, wakes) = mpsc::channel();
    let wake_sender = Mutex::new(wake_sender);
    decoder.set_decode_completed_callback(Some(Box::new(move |_| {
        let _ = wake_sender.lock().unwrap().send(());
    })));

    for coded_frame in &coded_frames {
        decoder.receive_coded_data(coded_frame, DecodeIntent::Output).unwrap();
    }
    decoder.signal_end_of_stream();

    let mut frame_count = 0;
    let mut reached_end_of_stream = false;
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    while !time_limit.has_passed() {
        let error = match take_next_output(&mut *decoder) {
            Ok(frame) => {
                scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
                frame_count += 1;
                continue;
            }
            Err(error) => error,
        };
        if error.category() == DecoderErrorCategory::EndOfStream {
            reached_end_of_stream = true;
            break;
        }
        assert!(
            error.category() == DecoderErrorCategory::NeedsMoreInput,
            "Unexpected decoder error: {}",
            error.description()
        );
        let _ = wakes.recv_timeout(std::time::Duration::from_millis(100));
    }
    assert!(reached_end_of_stream);
    assert_eq!(frame_count, HEVC_HDR10_PLUS_IN_SEI_SCENE_PEAKS.len());
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn a_remote_decoder_is_named_after_the_server_decoder_it_decodes_with() {
    let _guard = set_up();
    let stream = test_stream();
    let created = create_remote_decoder(&stream);
    let local_decoder =
        RawYUVVideoDecoder::create(CodecID::RawYUV, stream[0].new_codec_configuration().unwrap()).unwrap();
    assert_eq!(created.decoder.name(), local_decoder.name());
    assert_eq!(created.index, RAW_HOSTED_DECODER_INDEX);
}

#[test]
fn a_lost_server_is_reported_once_and_its_decoder_is_created_again_at_the_same_index() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..2]);

    let created = create_remote_decoder(&stream);
    assert_eq!(created.index, RAW_HOSTED_DECODER_INDEX);
    assert_eq!(
        SERVER_LOG.lock().unwrap().create_requests.last(),
        Some(&(0, DecoderSearch::FromIndexOnward))
    );
    let mut decoder = created.decoder;
    let (completion_sender, completions) = mpsc::channel();
    let completion_sender = Mutex::new(completion_sender);
    decoder.set_decode_completed_callback(Some(Box::new(move |completion| {
        let _ = completion_sender.lock().unwrap().send(completion);
    })));

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    close_the_running_server();
    // The loss is reported as produced output, so that the caller takes the output and receives the error.
    assert_eq!(
        completions.recv_timeout(std::time::Duration::from_secs(5)),
        Ok(DecodeCompletion::ProducedOutput)
    );
    assert_eq!(
        category_of(&take_next_output(&mut *decoder)),
        Some(DecoderErrorCategory::NeedsResubmission)
    );
    assert_eq!(
        category_of(&take_next_output(&mut *decoder)),
        Some(DecoderErrorCategory::NeedsMoreInput)
    );
    assert!(!decoder.has_any_decode_in_progress());
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst), launches_before);

    let mut next_frame_index = 0;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
    assert_eq!(
        SERVER_LOG.lock().unwrap().create_requests.last(),
        Some(&(RAW_HOSTED_DECODER_INDEX, DecoderSearch::FromIndexOnward))
    );
}

// Takes the next frame without waiting for the server to answer, submitting a frame whenever there is none to take.
fn take_frame_to_hold(
    decoder: &mut dyn VideoDecoder,
    stream: &[CodedFrame],
    next_frame_index: &mut usize,
) -> Arc<VideoFrame> {
    loop {
        if let Ok(frame) = take_next_output(decoder) {
            return frame;
        }
        decoder
            .receive_coded_data(&stream[*next_frame_index], DecodeIntent::Output)
            .unwrap();
        *next_frame_index += 1;
    }
}

#[test]
fn a_frame_of_a_lost_server_is_not_released_to_its_replacement() {
    let _guard = set_up();
    let stream = test_stream();
    let mut decoder = create_remote_decoder(&stream).decoder;
    let mut next_frame_index = 0;
    let frame_of_the_lost_server = take_frame_to_hold(&mut *decoder, &stream, &mut next_frame_index);

    close_the_running_server();
    take_output_until_answered(&mut *decoder, DecoderErrorCategory::NeedsResubmission);
    decoder.flush();
    let frame_of_the_replacement = take_frame_to_hold(&mut *decoder, &stream, &mut next_frame_index);

    // The releases reach the server in the order they are made in, so one for the lost server's frame would be the
    // first that its replacement hears of.
    let released_frame_count_before = SERVER_LOG.lock().unwrap().released_frame_ids.len();
    drop(frame_of_the_lost_server);
    drop(frame_of_the_replacement);
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    while SERVER_LOG.lock().unwrap().released_frame_ids.len() == released_frame_count_before {
        assert!(!time_limit.has_passed(), "The frame was not released");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(
        SERVER_LOG.lock().unwrap().released_frame_ids.len(),
        released_frame_count_before + 1
    );
}

#[test]
fn a_loss_found_while_submitting_is_reported_before_anything_is_submitted_again() {
    let _guard = set_up();
    let stream = test_stream();
    let mut decoder = create_remote_decoder(&stream).decoder;
    let (completion_sender, completions) = mpsc::channel();
    let completion_sender = Mutex::new(completion_sender);
    decoder.set_decode_completed_callback(Some(Box::new(move |completion| {
        let _ = completion_sender.lock().unwrap().send(completion);
    })));

    close_the_running_server();
    assert_eq!(
        completions.recv_timeout(std::time::Duration::from_secs(5)),
        Ok(DecodeCompletion::ProducedOutput)
    );
    let result = decoder.receive_coded_data(&stream[0], DecodeIntent::Output);
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::NeedsResubmission)
    );
    assert!(decoder.receive_coded_data(&stream[0], DecodeIntent::Output).is_ok());
}

#[test]
fn requests_for_a_transport_are_answered_by_one_server() {
    let _guard = set_up();
    let stream = test_stream();
    // The decoder hears of the loss of a server that is running, after which no connection is open.
    let mut decoder = create_remote_decoder(&stream).decoder;
    close_the_running_server();
    take_output_until_answered(&mut *decoder, DecoderErrorCategory::NeedsResubmission);
    drop(decoder);

    const REQUESTING_THREAD_COUNT: usize = 6;
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    let barrier = Barrier::new(REQUESTING_THREAD_COUNT);
    std::thread::scope(|scope| {
        for _ in 0..REQUESTING_THREAD_COUNT {
            scope.spawn(|| {
                barrier.wait();
                let decoder = create_remote_decoder(&stream);
                assert_eq!(decoder.index, RAW_HOSTED_DECODER_INDEX);
            });
        }
    });
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
}

static CAPABILITIES_REQUESTS: Mutex<VecDeque<CapabilitiesCallback>> = Mutex::new(VecDeque::new());

fn wait_for_capabilities_request() -> CapabilitiesCallback {
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    loop {
        if let Some(request) = CAPABILITIES_REQUESTS.lock().unwrap().pop_front() {
            return request;
        }
        assert!(
            !time_limit.has_passed(),
            "Timed out waiting for a request for the capabilities"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn capabilities_of_raw_decoder() -> Vec<u8> {
    VideoDecoderCapabilitiesTable::create(RawYUVVideoDecoder::capabilities)
        .to_bytes()
        .unwrap()
}

#[test]
fn capabilities_are_those_the_browser_last_gave() {
    let _guard = set_up();
    let raw = test_codec();

    RemoteVideoDecoder::set_capabilities(Some(&capabilities_of_raw_decoder()));
    assert!(RemoteVideoDecoder::capabilities(&raw).is_some());
    assert_eq!(
        RemoteVideoDecoder::capabilities(&raw),
        RawYUVVideoDecoder::capabilities(&raw)
    );
    assert!(RemoteVideoDecoder::capabilities(&ParsedCodec::new(CodecID::VP8)).is_none());

    let table_of_no_decoders = VideoDecoderCapabilitiesTable::create(|_| None);
    RemoteVideoDecoder::set_capabilities(Some(&table_of_no_decoders.to_bytes().unwrap()));
    assert!(RemoteVideoDecoder::capabilities(&raw).is_none());
    assert!(CAPABILITIES_REQUESTS.lock().unwrap().is_empty());
}

#[test]
fn a_question_waits_for_capabilities_that_are_not_known() {
    let _guard = set_up();
    let raw = test_codec();
    RemoteVideoDecoder::set_capabilities(None);
    let expected = RawYUVVideoDecoder::capabilities(&raw);
    assert!(expected.is_some());

    // An answer that says nothing, or cannot be read, is not remembered, so the next question asks again.
    for (answer, expected) in [
        (None, None),
        (Some(vec![1]), None),
        (Some(capabilities_of_raw_decoder()), expected),
    ] {
        std::thread::scope(|scope| {
            let question = scope.spawn(|| RemoteVideoDecoder::capabilities(&raw));
            let request = wait_for_capabilities_request();
            assert!(!question.is_finished());
            request(answer);
            assert_eq!(question.join().unwrap(), expected);
        });
    }

    // Nobody is there to ask.
    std::thread::scope(|scope| {
        let question = scope.spawn(|| RemoteVideoDecoder::capabilities(&raw));
        drop(wait_for_capabilities_request());
        assert_eq!(question.join().unwrap(), None);
    });
}

#[test]
fn a_question_waits_for_its_own_answer() {
    let _guard = set_up();
    let raw = test_codec();
    let table = capabilities_of_raw_decoder();
    let expected = RawYUVVideoDecoder::capabilities(&raw);

    // Capabilities that are forgotten again, and an update from before the question that says that none are known.
    let updates_during_the_wait: [&[Option<&[u8]>]; 2] = [&[Some(&table), None], &[None]];
    for updates in updates_during_the_wait {
        RemoteVideoDecoder::set_capabilities(None);
        std::thread::scope(|scope| {
            let question = scope.spawn(|| RemoteVideoDecoder::capabilities(&raw));
            let request = wait_for_capabilities_request();
            for update in updates {
                RemoteVideoDecoder::set_capabilities(*update);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert!(!question.is_finished());
            request(Some(table.clone()));
            assert_eq!(question.join().unwrap(), expected);
        });
    }
}

#[test]
fn the_event_loop_lets_a_codec_through_while_the_capabilities_are_not_known() {
    let _guard = set_up();
    let is_supported_on_the_event_loop = |codec_id: CodecID| {
        let (sender, answers) = mpsc::channel();
        let broker = server_broker().unwrap();
        broker.transport_requester_event_loop.deferred_invoke(move || {
            let codec = ParsedCodec::new(codec_id);
            sender.send(RemoteVideoDecoder::capabilities(&codec).is_some()).unwrap();
        });
        answers.recv_timeout(std::time::Duration::from_secs(5)).unwrap()
    };

    RemoteVideoDecoder::set_capabilities(None);
    assert!(is_supported_on_the_event_loop(CodecID::VP8));
    // The server decodes no audio, which is known without the table.
    assert!(!is_supported_on_the_event_loop(CodecID::Vorbis));
    RemoteVideoDecoder::set_capabilities(Some(&capabilities_of_raw_decoder()));
    assert!(!is_supported_on_the_event_loop(CodecID::VP8));
}

#[test]
fn a_frame_for_a_decoder_that_is_not_known_is_released_at_once() {
    let _guard = set_up();
    let stream = test_stream();
    // Keeps a server running.
    let _decoder = create_remote_decoder(&stream).decoder;

    let (frame_id_sender, frame_ids) = mpsc::channel();
    running_server()
        .unwrap()
        .send_event(ServerEvent::Run(Box::new(move |server| {
            let layout = libmedia_rust::video_frame_metadata::frame_plane_layout(
                libmedia_rust::gfx::IntSize::new(16, 16),
                8,
                Subsampling::yuv420(),
                false,
            )
            .unwrap();
            let pixels = VideoFramePixels::SharedMemory(AnonymousBuffer::create(layout.total_byte_count).unwrap());
            let frame = Arc::new(VideoFrame::new(
                Duration::zero(),
                TEST_FRAME_DURATION,
                Size::new(16, 16),
                8,
                Subsampling::yuv420(),
                ColorMetadata::default(),
                Arc::new(VideoFrameStorage::new(pixels.duplicate().unwrap(), 0, None)),
                None,
            ));
            let metadata = VideoFrameMetadata::for_frame(&frame);
            let frame_id = server.hold_frame_until_released(frame);
            server.post(video_decoder_client::messages::FrameDecoded {
                decoder_id: u64::MAX,
                generation: 0,
                frame_id,
                metadata,
                pixels,
            });
            frame_id_sender.send(frame_id).unwrap();
        })));
    let frame_id = frame_ids.recv_timeout(std::time::Duration::from_secs(5)).unwrap();

    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    while !SERVER_LOG.lock().unwrap().released_frame_ids.contains(&frame_id) {
        assert!(!time_limit.has_passed(), "The frame was not released");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(running_server().is_some());
}

#[test]
fn a_server_that_creates_a_decoder_it_was_not_asked_for_is_replaced() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..1]);

    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    MISREPORT_THE_NEXT_CREATED_DECODER_INDEX.store(true, Ordering::SeqCst);
    let created = create_remote_decoder(&stream);
    assert!(!MISREPORT_THE_NEXT_CREATED_DECODER_INDEX.load(Ordering::SeqCst));
    assert_eq!(created.index, RAW_HOSTED_DECODER_INDEX);
    assert!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) > launches_before);

    let mut decoder = created.decoder;
    let mut next_frame_index = 0;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
}

#[test]
fn a_server_that_sends_a_frame_its_pixels_cannot_hold_is_treated_as_lost() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..1]);

    let mut decoder = create_remote_decoder(&stream).decoder;
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    SEND_THE_NEXT_FRAME_WITHOUT_ITS_PIXELS.store(true, Ordering::SeqCst);
    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    take_output_until_answered(&mut *decoder, DecoderErrorCategory::NeedsResubmission);
    decoder.flush();

    let mut next_frame_index = 0;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
}

#[test]
fn a_server_that_fails_with_a_media_stream_category_is_treated_as_lost() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..1]);

    let mut decoder = create_remote_decoder(&stream).decoder;
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    FAIL_INSTEAD_OF_SENDING_THE_NEXT_FRAME_AS_ABORTED.store(true, Ordering::SeqCst);
    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    take_output_until_answered(&mut *decoder, DecoderErrorCategory::NeedsResubmission);
    decoder.flush();

    let mut next_frame_index = 0;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
}

// Takes outputs until the decoder answers with the category or reports the given number of failures, returning the
// categories of the failures.
fn take_failures(
    decoder: &mut dyn VideoDecoder,
    until: DecoderErrorCategory,
    failure_count: usize,
) -> Vec<DecoderErrorCategory> {
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    let mut failures = Vec::new();
    while failures.len() < failure_count {
        assert!(!time_limit.has_passed(), "Timed out waiting for the decoder's answer");
        let Err(error) = take_next_output(decoder) else {
            continue;
        };
        if error.category() == until {
            break;
        }
        if error.category() == DecoderErrorCategory::NeedsMoreInput {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }
        failures.push(error.category());
    }
    failures
}

#[test]
fn a_server_that_fails_with_a_category_that_is_not_a_failure_is_treated_as_lost() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..1]);

    for category in [
        DecoderErrorCategory::NeedsMoreInput,
        DecoderErrorCategory::TryAgain,
        DecoderErrorCategory::EndOfStream,
        DecoderErrorCategory::NeedsResubmission,
    ] {
        let mut decoder = create_remote_decoder(&stream).decoder;
        let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
        *FAILURES_INSTEAD_OF_THE_NEXT_FRAME.lock().unwrap() = vec![category];
        decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
        let failures = take_failures(&mut *decoder, DecoderErrorCategory::NeedsResubmission, 1);
        assert!(failures.is_empty(), "{category:?}");
        decoder.flush();

        let mut next_frame_index = 0;
        assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
        assert_eq!(
            SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before,
            1,
            "{category:?}"
        );
    }
}

#[test]
fn a_server_that_reports_more_failures_than_frames_submitted_is_treated_as_lost() {
    let _guard = set_up();
    let stream = test_stream();
    let expected = decode_every_frame_locally(&stream[..2]);

    // A frame and the session may each fail once.
    let mut decoder = create_remote_decoder(&stream).decoder;
    let launches_before = SERVER_LAUNCH_COUNT.load(Ordering::SeqCst);
    *FAILURES_INSTEAD_OF_THE_NEXT_FRAME.lock().unwrap() = vec![DecoderErrorCategory::Corrupted; 2];
    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    let failures = take_failures(&mut *decoder, DecoderErrorCategory::NeedsResubmission, 2);
    assert_eq!(failures, [DecoderErrorCategory::Corrupted; 2]);
    // No frame after this one is submitted, since the server could still be decoding it when it is told to fail below,
    // and would then fail for that frame, which the flush discards.
    let mut next_frame_index = 1;
    assert_eq!(
        take_frame(&mut *decoder, &stream[..2], &mut next_frame_index),
        expected[1]
    );
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst), launches_before);

    decoder.flush();
    *FAILURES_INSTEAD_OF_THE_NEXT_FRAME.lock().unwrap() = vec![DecoderErrorCategory::Corrupted; 3];
    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    let failures = take_failures(&mut *decoder, DecoderErrorCategory::NeedsResubmission, 3);
    assert!(failures.len() < 3);
    decoder.flush();

    let mut next_frame_index = 0;
    assert_eq!(take_frame(&mut *decoder, &stream, &mut next_frame_index), expected[0]);
    assert_eq!(SERVER_LAUNCH_COUNT.load(Ordering::SeqCst) - launches_before, 1);
}

#[test]
fn the_output_target_reaches_the_server_with_the_next_submission() {
    let _guard = set_up();
    let stream = test_stream();
    ECHOING_DECODER_IS_HOSTED.store(true, Ordering::SeqCst);
    let mut decoder = create_remote_decoder(&stream).decoder;
    ECHOING_DECODER_IS_HOSTED.store(false, Ordering::SeqCst);
    OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER.lock().unwrap().clear();

    let target = Some(Duration::from_milliseconds(100));
    let take_frame_with_target = |decoder: &mut dyn VideoDecoder, target: Option<Duration>| {
        let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
        loop {
            assert!(!time_limit.has_passed(), "Timed out waiting for a frame");
            let result = decoder.take_next_output(&ColorMetadata::default(), target);
            if result.is_ok() {
                return;
            }
            assert_eq!(category_of(&result), Some(DecoderErrorCategory::NeedsMoreInput));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };

    let result = decoder.take_next_output(&ColorMetadata::default(), target);
    assert_eq!(category_of(&result), Some(DecoderErrorCategory::NeedsMoreInput));
    decoder.receive_coded_data(&stream[0], DecodeIntent::Output).unwrap();
    take_frame_with_target(&mut *decoder, target);
    // The server takes output once more after the frame, and answers the submission only then.
    let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(5));
    while decoder.has_any_decode_in_progress() {
        assert!(!time_limit.has_passed(), "Timed out waiting for the server to answer");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    {
        let targets = OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER.lock().unwrap();
        assert!(!targets.is_empty());
        assert!(targets.iter().all(|seen_target| *seen_target == target));
    }

    // A flush forgets the target, since the seek that the flush serves sets a separate target.
    decoder.flush();
    OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER.lock().unwrap().clear();
    decoder.receive_coded_data(&stream[1], DecodeIntent::Output).unwrap();
    take_frame_with_target(&mut *decoder, None);
    let targets = OUTPUT_TARGETS_SEEN_BY_THE_ECHOING_DECODER.lock().unwrap();
    assert!(!targets.is_empty());
    assert!(targets.iter().all(Option::is_none));
}

#[test]
fn a_coded_frame_that_does_not_fit_the_ring_is_submitted_in_a_larger_one() {
    let _guard = set_up();
    let small = format_of_size(320, 180);
    let large = format_of_size(2560, 1440);
    let mut stream = Vec::new();
    for index in 0..4 {
        stream.push(raw_frame(&small, index, index == 0));
    }
    stream.push(raw_frame(&large, 4, true));
    assert!(stream[4].data().len() > MINIMUM_RING_SIZE);
    stream.push(raw_frame(&large, 5, false));
    stream.push(raw_frame(&small, 6, true));
    stream.push(raw_frame(&small, 7, false));
    let expected = decode_every_frame_locally(&stream);
    assert_eq!(expected.len(), stream.len());

    let mut decoder = create_remote_decoder(&stream).decoder;
    let mut next_frame_index = 0;
    for expected_digest in &expected {
        assert_eq!(
            take_frame(&mut *decoder, &stream, &mut next_frame_index),
            *expected_digest
        );
    }
}

// A decoder that is replaced on a new server is created with the last configuration that was submitted, so a frame
// that fails to be submitted leaves that configuration as it was.
#[test]
fn a_coded_frame_that_is_not_submitted_does_not_change_the_configuration_for_a_new_server() {
    let mut decoder = RemoteVideoDecoder::new(
        test_codec(),
        b"first".to_vec(),
        0,
        DecoderSearch::FromIndexOnward,
        Arc::new(SharedState::new()),
    );
    decoder.bitstream_analysis = Some(VideoBitstreamAnalysis::new(CodecID::RawYUV, &[], false).unwrap());
    let frame_with_configuration = |data: Box<[u8]>, configuration: &[u8]| {
        CodedFrame::new(
            CodecID::RawYUV,
            Duration::zero(),
            Duration::zero(),
            TEST_FRAME_DURATION,
            FrameFlags::Keyframe,
            data,
            Some(configuration.into()),
        )
    };

    // The data is never read, so its pages are never touched.
    let oversized_data = vec![0u8; MAXIMUM_RING_SIZE + 1].into_boxed_slice();
    let error = decoder
        .receive_coded_data(
            &frame_with_configuration(oversized_data, b"second"),
            DecodeIntent::Output,
        )
        .unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::Memory);
    assert_eq!(decoder.codec_configuration, b"first");

    decoder
        .receive_coded_data(
            &frame_with_configuration(Box::new([0u8; 16]), b"third"),
            DecodeIntent::Output,
        )
        .unwrap();
    assert_eq!(decoder.codec_configuration, b"third");
}

struct RingWriter {
    decoder: RemoteVideoDecoder,
    next_byte: u8,
}

impl RingWriter {
    fn new() -> Self {
        Self {
            decoder: RemoteVideoDecoder::new(
                test_codec(),
                Vec::new(),
                0,
                DecoderSearch::FromIndexOnward,
                Arc::new(SharedState::new()),
            ),
            next_byte: 0,
        }
    }

    // Writes a coded frame as a submission does, and leaves it in flight.
    fn submit(&mut self, size: usize) -> u64 {
        self.next_byte = self.next_byte.wrapping_add(1);
        let data = vec![self.next_byte; size];
        let offset = self.decoder.write_to_ring(&data).unwrap();

        let mut written = vec![0u8; size];
        self.decoder
            .ring
            .as_ref()
            .unwrap()
            .copy_to(offset as usize, &mut written)
            .unwrap();
        assert!(written == data);

        let mut state = self.decoder.state.mutex.lock().unwrap();
        state.submissions_in_flight.push_back(SubmissionInFlight {
            ring_serial: self.decoder.ring_serial,
            offset,
            size: size as u64,
            generation: 0,
        });
        offset
    }

    fn consume_oldest_submission(&mut self) {
        let mut state = self.decoder.state.mutex.lock().unwrap();
        state.submissions_in_flight.pop_front().unwrap();
    }
}

#[test]
fn coded_frames_are_written_where_no_frame_in_flight_lies() {
    const MEBIBYTE: usize = 1024 * 1024;

    let mut writer = RingWriter::new();
    assert_eq!(writer.decoder.ring_size(), 0);
    for megabytes in 0..4 {
        assert_eq!(writer.submit(MEBIBYTE), (megabytes * MEBIBYTE) as u64);
    }
    assert_eq!(writer.decoder.ring_size(), MINIMUM_RING_SIZE);
    assert_eq!(writer.decoder.ring_serial, 1);

    // The ring is full of frames in flight, so the next frame starts a ring of twice the size.
    assert_eq!(writer.submit(MEBIBYTE), 0);
    assert_eq!(writer.decoder.ring_size(), 2 * MINIMUM_RING_SIZE);
    assert_eq!(writer.decoder.ring_serial, 2);
    // The frames in flight in the old ring take no room in the new one.
    for megabytes in 1..8 {
        assert_eq!(writer.submit(MEBIBYTE), (megabytes * MEBIBYTE) as u64);
    }

    // Once the frame at the start of the ring is consumed, the next one wraps around to take its place.
    for _ in 0..5 {
        writer.consume_oldest_submission();
    }
    assert_eq!(writer.submit(MEBIBYTE), 0);
    assert_eq!(writer.decoder.ring_serial, 2);
    // The frame after it in the ring is still in flight, and so is the one at the start now.
    assert_eq!(writer.submit(MEBIBYTE), 0);
    assert_eq!(writer.decoder.ring_size(), 4 * MINIMUM_RING_SIZE);
    assert_eq!(writer.decoder.ring_serial, 3);

    // A frame that is consumed out of the middle leaves room that only the frame written after it can take.
    let mut writer = RingWriter::new();
    for megabytes in 0..3 {
        assert_eq!(writer.submit(MEBIBYTE), (megabytes * MEBIBYTE) as u64);
    }
    writer.consume_oldest_submission();
    assert_eq!(writer.submit(MEBIBYTE), (3 * MEBIBYTE) as u64);
    assert_eq!(writer.submit(MEBIBYTE), 0);
    assert_eq!(writer.submit(MEBIBYTE), 0);
    assert_eq!(writer.decoder.ring_serial, 2);

    // A ring is made to hold four frames of the size of the frame that it is made for.
    let mut writer = RingWriter::new();
    assert_eq!(writer.submit(3 * MEBIBYTE), 0);
    assert_eq!(writer.decoder.ring_size(), 4 * MINIMUM_RING_SIZE);
    assert_eq!(writer.submit(0), (3 * MEBIBYTE) as u64);
}

#[test]
fn a_replaced_ring_grows_no_larger_than_the_maximum() {
    assert_eq!(size_of_ring_to_replace(0, 0), MINIMUM_RING_SIZE);
    assert_eq!(size_of_ring_to_replace(MINIMUM_RING_SIZE, 0), 2 * MINIMUM_RING_SIZE);
    assert_eq!(size_of_ring_to_replace(MAXIMUM_RING_SIZE / 2, 0), MAXIMUM_RING_SIZE);
    assert_eq!(size_of_ring_to_replace(MAXIMUM_RING_SIZE, 0), MAXIMUM_RING_SIZE);
    assert_eq!(size_of_ring_to_replace(0, MAXIMUM_RING_SIZE), MAXIMUM_RING_SIZE);
}

#[test]
fn tasks_posted_to_a_connection_event_loop_run_in_the_order_posted() {
    let (event_loop, task_receiver) = ConnectionEventLoop::new();
    let tasks_run = Arc::new(Mutex::new(Vec::new()));

    let thread = std::thread::spawn(move || ConnectionEventLoop::exec(task_receiver));
    for task in 0..100 {
        let tasks_run = tasks_run.clone();
        event_loop.deferred_invoke(move || tasks_run.lock().unwrap().push(task));
    }
    drop(event_loop);
    thread.join().unwrap();

    assert_eq!(*tasks_run.lock().unwrap(), (0..100).collect::<Vec<_>>());
}

#[test]
fn a_task_posted_to_a_connection_event_loop_whose_thread_is_gone_is_neither_run_nor_dropped() {
    let (event_loop, task_receiver) = ConnectionEventLoop::new();
    drop(task_receiver);

    let task_was_run = Arc::new(AtomicBool::new(false));
    let held_by_the_task = Arc::new(());
    let run = task_was_run.clone();
    let held = held_by_the_task.clone();
    event_loop.deferred_invoke(move || {
        let _held = held;
        run.store(true, Ordering::SeqCst);
    });

    assert!(!task_was_run.load(Ordering::SeqCst));
    assert_eq!(Arc::strong_count(&held_by_the_task), 2);
}

#[cfg(cpp_media_libraries)]
mod real_server;
