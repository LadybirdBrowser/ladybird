/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::video_decoder_server::messages::{
    CreateDecoder, CreateDecoderResponse, SignalEndOfStream, SignalEndOfStreamResponse,
};
use crate::ipc_types::{video_decoder_client, video_decoder_server};
use ak::time::Duration;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::Reply;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{Connection, DispatcherSlot};
use libmedia_rust::codec_id::track_type_from_codec_id;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::thread_safe_weakable::{ThreadSafeWeakRef, ThreadSafeWeakable};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_bitstream_metadata::VideoBitstreamMetadata;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use libmedia_rust::video_decoder_registry::{
    VideoDecoderRegistration, create_video_decoder_in_set, video_decoder_set_capabilities,
};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;

type ClientConnection = Connection<video_decoder_server::Endpoint, video_decoder_client::Endpoint>;
type ClientDispatcherSlot = DispatcherSlot<video_decoder_server::Endpoint, video_decoder_client::Endpoint>;
// Told what the client did, if the connection was closed over a message of the client.
type OnDeath = Box<dyn FnOnce(Option<String>) + Send>;

struct Submission {
    generation: u32,
    ring_offset: u64,
    size: u64,
    presentation_timestamp: Duration,
    decode_timestamp: Duration,
    duration: Duration,
    flags: FrameFlags,
    maximum_scene_luminance: Option<f32>,
    bitstream_metadata: VideoBitstreamMetadata,
    new_codec_configuration: Option<Vec<u8>>,
    intent: DecodeIntent,
    output_target: Option<Duration>,
}

enum Command {
    Submission(Submission),
    EndOfStream(Reply<SignalEndOfStreamResponse>),
    Flush { generation: u32 },
    ReplaceRing { ring: Option<SharedMemoryMapping> },
}

#[derive(Default)]
struct WaitStateData {
    storage_was_freed: bool,
    decode_completed: bool,
    commands: VecDeque<Command>,
    exit_requested: bool,
    newest_requested_generation: u32,
}

// Shared with the decoder's callbacks, which frames held by the client can outlive the session with.
#[derive(Default)]
struct WaitState {
    mutex: Mutex<WaitStateData>,
    condition: Condvar,
}

struct DecoderSession {
    wait_state: Arc<WaitState>,
    // Only the connection's thread uses this.
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl DecoderSession {
    fn create(
        connection: ThreadSafeWeakRef<VideoDecoderServerConnection>,
        connection_event_loop: EventLoopHandle,
        hosted_decoders: &'static [VideoDecoderRegistration],
        message: CreateDecoder,
        reply: Reply<CreateDecoderResponse>,
    ) -> std::io::Result<Arc<DecoderSession>> {
        let wait_state = Arc::new(WaitState::default());
        wait_state.mutex.lock().unwrap().newest_requested_generation = message.generation;
        let mut session_thread = DecoderSessionThread {
            connection,
            connection_event_loop,
            hosted_decoders,
            decoder_id: message.decoder_id,
            codec: message.codec,
            wait_state: wait_state.clone(),
            decoder: None,
            reported_decoder_name: String::new(),
            session_failure: None,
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
            })?;
        Ok(Arc::new(DecoderSession {
            wait_state,
            thread: Mutex::new(Some(thread)),
        }))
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
        let abandoned_commands = {
            let mut wait_state = self.wait_state.mutex.lock().unwrap();
            wait_state.exit_requested = true;
            self.wait_state.condition.notify_all();
            std::mem::take(&mut wait_state.commands)
        };
        drop(abandoned_commands);
    }
}

#[derive(PartialEq)]
enum TakenOutputs {
    Exhausted,
    Abandoned,
}

struct DecoderSessionThread {
    connection: ThreadSafeWeakRef<VideoDecoderServerConnection>,
    connection_event_loop: EventLoopHandle,
    hosted_decoders: &'static [VideoDecoderRegistration],
    decoder_id: u64,
    codec: ParsedCodec,
    wait_state: Arc<WaitState>,

    // Only the decoder thread uses these.
    decoder: Option<Box<dyn VideoDecoder>>,
    reported_decoder_name: String,
    session_failure: Option<DecoderError>,
    any_decode_was_reported_in_progress: bool,
    generation: u32,
    // The latest submission's, which output the decoder finishes later is taken with as well.
    output_target: Option<Duration>,
    ring: Option<SharedMemoryMapping>,
}

impl DecoderSessionThread {
    fn post<Message: EndpointMessage<Endpoint = video_decoder_client::Endpoint>>(&self, message: Message) {
        self.connection.with_target(|connection| connection.post(message));
    }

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
            if decode_completed && self.session_failure.is_none() {
                self.take_outputs();
            }
            match command {
                Some(Command::Submission(mut submission)) => self.decode_submission(&mut submission),
                Some(Command::EndOfStream(reply)) => self.drain_to_end_of_stream(reply),
                Some(Command::Flush { generation }) => self.apply_flush(generation),
                Some(Command::ReplaceRing { ring }) => self.ring = ring,
                None => {}
            }
            self.report_whether_any_decode_is_in_progress();
        }
        self.decoder = None;
    }

    fn create_decoder(&mut self, message: CreateDecoder, reply: Reply<CreateDecoderResponse>) {
        let decoder = match create_video_decoder_in_set(
            self.hosted_decoders,
            &CodecQuery::new(&self.codec),
            &message.codec_initialization_data,
            message.first_hosted_decoder_index,
            message.decoder_search,
        ) {
            Ok(decoder) => decoder,
            Err(error) => {
                self.session_failure = Some(error.clone());
                reply.send(CreateDecoderResponse {
                    result: crate::ipc_types::Media_DecoderCreationResult::Failed(error),
                });
                return;
            }
        };
        let mut created_decoder = decoder.decoder;
        self.reported_decoder_name = created_decoder.name();
        reply.send(CreateDecoderResponse {
            result: crate::ipc_types::Media_DecoderCreationResult::Created(crate::ipc_types::Media_HostedDecoderInfo {
                hosted_decoder_index: decoder.index,
                name: self.reported_decoder_name.as_str().into(),
                restricts_to_base_layer: created_decoder.restricts_to_base_layer(),
            }),
        });
        let wait_state = self.wait_state.clone();
        created_decoder.set_storage_freed_callback(Some(Box::new(move || {
            let mut locked_wait_state = wait_state.mutex.lock().unwrap();
            locked_wait_state.storage_was_freed = true;
            wait_state.condition.notify_all();
        })));
        let wait_state = self.wait_state.clone();
        created_decoder.set_decode_completed_callback(Some(Box::new(move |_| {
            let mut locked_wait_state = wait_state.mutex.lock().unwrap();
            locked_wait_state.decode_completed = true;
            wait_state.condition.notify_all();
        })));
        self.decoder = Some(created_decoder);
    }

    fn is_superseded_by_flush(&self, generation: u32) -> bool {
        let wait_state = self.wait_state.mutex.lock().unwrap();
        generation != wait_state.newest_requested_generation
    }

    fn fail(&mut self, error: DecoderError) {
        self.session_failure = Some(error);
        self.report_session_failure();
    }

    fn report_session_failure(&self) {
        assert!(self.session_failure.is_some());
        self.report_error(self.session_failure.clone().unwrap());
    }

    fn report_error(&self, error: DecoderError) {
        self.post(video_decoder_client::messages::DecoderFailed {
            decoder_id: self.decoder_id,
            generation: self.generation,
            error,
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
        self.post(video_decoder_client::messages::AnyDecodeInProgressChanged {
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
        self.post(video_decoder_client::messages::DecoderRenamed {
            decoder_id: self.decoder_id,
            name: self.reported_decoder_name.as_str().into(),
        });
    }

    fn acknowledge_submission(&mut self) {
        self.report_whether_any_decode_is_in_progress();
        self.post(video_decoder_client::messages::CodedFrameConsumed {
            decoder_id: self.decoder_id,
        });
    }

    fn coded_frame_for_submission(&self, submission: &mut Submission) -> DecoderErrorOr<CodedFrame> {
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

        let size = submission.size as usize;
        let mut data = Vec::new();
        libmedia_rust::decoder_try_alloc!(data.try_reserve_exact(size));
        // SAFETY: The range is within the ring's mapping, as checked above, and the vector is local with room for it.
        unsafe {
            std::ptr::copy_nonoverlapping(
                ring.as_ptr().add(submission.ring_offset as usize),
                data.as_mut_ptr(),
                size,
            );
            data.set_len(size);
        }
        let new_codec_configuration = submission.new_codec_configuration.take().map(Vec::into_boxed_slice);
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

    fn decode_submission(&mut self, submission: &mut Submission) {
        if self.session_failure.is_some() || self.is_superseded_by_flush(submission.generation) {
            self.acknowledge_submission();
            return;
        }

        let coded_frame = match self.coded_frame_for_submission(submission) {
            Ok(coded_frame) => coded_frame,
            Err(error) => {
                self.fail(error);
                self.acknowledge_submission();
                return;
            }
        };

        let receive_result = self.decoder.as_mut().unwrap().receive_analyzed_coded_data(
            &coded_frame,
            &submission.bitstream_metadata,
            submission.intent,
        );
        if let Err(error) = receive_result {
            // Only a frame's own failure leaves the decoder usable.
            if error.category() == DecoderErrorCategory::Corrupted {
                self.report_error(error);
            } else {
                self.fail(error);
            }
        } else {
            self.report_decoder_name_if_changed();
            self.output_target = submission.output_target;
            self.take_outputs();
        }
        self.acknowledge_submission();
    }

    fn drain_to_end_of_stream(&mut self, reply: Reply<SignalEndOfStreamResponse>) {
        if self.is_superseded_by_flush(self.generation) {
            return;
        }
        if self.session_failure.is_none() {
            self.decoder.as_mut().unwrap().signal_end_of_stream();
            self.output_target = None;
            if self.take_outputs() == TakenOutputs::Abandoned {
                return;
            }
        }
        reply.send(SignalEndOfStreamResponse {});
    }

    fn apply_flush(&mut self, generation: u32) {
        self.generation = generation;
        self.output_target = None;
        if self.session_failure.is_some() {
            self.report_session_failure();
            return;
        }
        self.decoder.as_mut().unwrap().flush();
    }

    fn take_outputs(&mut self) -> TakenOutputs {
        loop {
            let error = match self
                .decoder
                .as_mut()
                .unwrap()
                .take_next_output(&ColorMetadata::default(), self.output_target)
            {
                Ok(frame) => {
                    if !self.send_frame(frame) {
                        return TakenOutputs::Abandoned;
                    }
                    continue;
                }
                Err(error) => error,
            };

            let category = error.category();
            if category == DecoderErrorCategory::NeedsMoreInput || category == DecoderErrorCategory::EndOfStream {
                return TakenOutputs::Exhausted;
            }
            if category != DecoderErrorCategory::TryAgain {
                if category == DecoderErrorCategory::Corrupted {
                    self.report_error(error);
                    continue;
                }
                self.fail(error);
                return TakenOutputs::Exhausted;
            }

            // Every slot is held by the client, so wait for it to release one. A flush or exit means the frames
            // waiting for one are not wanted anymore.
            let mut wait_state = self.wait_state.mutex.lock().unwrap();
            // The client's consumers may hold the slots indefinitely, so the client is told not to wait for an answer.
            if !wait_state.storage_was_freed
                && !wait_state.exit_requested
                && wait_state.newest_requested_generation == self.generation
            {
                self.post(video_decoder_client::messages::DecoderWaitingForStorage {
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
                return TakenOutputs::Abandoned;
            }
        }
    }

    // Returns whether the client was sent the frame, rather than the decoder failing.
    fn send_frame(&mut self, frame: Arc<VideoFrame>) -> bool {
        let metadata = VideoFrameMetadata::for_frame(&frame);
        let pixels = frame
            .storage()
            .pixels()
            .duplicate()
            .expect("A decoded frame's pixels can be sent");

        let mut frame_was_sent = false;
        let mut should_close_connection = false;
        let mut should_stall = false;
        self.connection.with_target(|connection| {
            frame_was_sent = connection.send_frame_held_until_released(frame, |frame_id| {
                video_decoder_client::messages::FrameDecoded {
                    decoder_id: self.decoder_id,
                    generation: self.generation,
                    frame_id,
                    metadata,
                    pixels,
                }
            });
            should_close_connection = connection.should_close_after_decoding_frame();
            should_stall = connection.should_stall_after_decoding_frame();
        });
        if !frame_was_sent {
            self.fail(DecoderError::with_description(
                DecoderErrorCategory::IO,
                "A decoded frame could not be sent",
            ));
        }
        if should_close_connection {
            self.close_connection();
        }
        if should_stall {
            let mut wait_state = self.wait_state.mutex.lock().unwrap();
            while !wait_state.exit_requested {
                wait_state = self.wait_state.condition.wait(wait_state).unwrap();
            }
        }
        frame_was_sent
    }

    fn close_connection(&self) {
        let weak_connection = self.connection.clone();
        self.connection_event_loop.deferred_invoke(move || {
            // Shutting down revokes the weak reference, so it happens outside the reference's lock.
            let connection = weak_connection
                .with_target(|target| target.weak_self.upgrade())
                .flatten();
            if let Some(connection) = connection {
                connection.shutdown();
            }
        });
    }
}

struct HeldFrames {
    frames: HashMap<u64, Arc<VideoFrame>>,
    next_held_frame_id: u64,
}

// The decoding end of the connection between a VideoDecoderServer and its client, hosting the decoders it is given in
// priority order.
pub struct VideoDecoderServerConnection {
    weak_self: Weak<VideoDecoderServerConnection>,
    connection: Arc<ClientConnection>,
    dispatcher: ClientDispatcherSlot,
    died: AtomicBool,
    weakable: Mutex<Option<ThreadSafeWeakable<VideoDecoderServerConnection>>>,
    on_death: Mutex<Option<OnDeath>>,

    event_loop: EventLoopHandle,
    hosted_decoders: &'static [VideoDecoderRegistration],
    // Only the connection's thread uses this.
    sessions: Mutex<HashMap<u64, Arc<DecoderSession>>>,

    held_frames: Mutex<HeldFrames>,

    frames_until_close: AtomicU32,
    frames_until_stall: AtomicU32,
}

impl VideoDecoderServerConnection {
    pub fn construct(
        transport: Transport,
        event_loop: EventLoopHandle,
        hosted_decoders: &'static [VideoDecoderRegistration],
    ) -> Arc<VideoDecoderServerConnection> {
        let connection = Arc::new_cyclic(|weak_self: &Weak<VideoDecoderServerConnection>| {
            let dispatching_connection = weak_self.clone();
            let dispatching_event_loop = event_loop.clone();
            let (connection, dispatcher) = ClientDispatcherSlot::connect(transport, move || {
                let dispatching_connection = dispatching_connection.clone();
                dispatching_event_loop.deferred_invoke(move || {
                    if let Some(connection) = dispatching_connection.upgrade() {
                        connection.dispatch();
                    }
                });
            });
            VideoDecoderServerConnection {
                weak_self: weak_self.clone(),
                connection,
                dispatcher,
                died: AtomicBool::new(false),
                weakable: Mutex::new(None),
                on_death: Mutex::new(None),
                event_loop,
                hosted_decoders,
                sessions: Mutex::new(HashMap::new()),
                held_frames: Mutex::new(HeldFrames {
                    frames: HashMap::new(),
                    next_held_frame_id: 1,
                }),
                frames_until_close: AtomicU32::new(0),
                frames_until_stall: AtomicU32::new(0),
            }
        });
        *connection.weakable.lock().unwrap() = Some(ThreadSafeWeakable::new(connection.clone()));
        connection
    }

    pub fn set_on_death(&self, on_death: Option<OnDeath>) {
        *self.on_death.lock().unwrap() = on_death;
    }

    fn make_weak_ref(&self) -> ThreadSafeWeakRef<VideoDecoderServerConnection> {
        self.weakable
            .lock()
            .unwrap()
            .as_ref()
            .map(ThreadSafeWeakable::make_weak_ref)
            .unwrap_or_default()
    }

    fn revoke_weak_refs(&self) {
        let weakable = self.weakable.lock().unwrap().take();
        drop(weakable);
    }

    fn post<Message: EndpointMessage<Endpoint = video_decoder_client::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn dispatch(self: &Arc<Self>) {
        let mut handler = self.clone();
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    pub fn shutdown(self: &Arc<Self>) {
        self.dispatcher.close();
        self.die();
    }

    fn die(self: &Arc<Self>) {
        if self.died.swap(true, Ordering::Relaxed) {
            return;
        }
        self.revoke_weak_refs();
        // A process that exits here does not wait for its decoders, which may be stuck on their device for good.
        let on_death = self.on_death.lock().unwrap().take();
        if let Some(on_death) = on_death {
            on_death(self.connection.peer_misbehavior());
        }
        // The client may still be showing frames in the slots held for it, so nothing may decode into them anymore.
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap());
        for session in sessions.values() {
            session.exit_and_join();
        }
        drop(sessions);

        let held_frames = {
            let mut held_frames = self.held_frames.lock().unwrap();
            std::mem::take(&mut held_frames.frames)
        };
        drop(held_frames);
    }

    // For tests of the client's recovery: the connection closes once its decoders have decoded this many frames, or
    // never if the count is zero.
    pub fn close_after_decoded_frame_count(&self, frame_count: u32) {
        self.frames_until_close.store(frame_count, Ordering::Relaxed);
    }

    // Callable from the decoder threads.
    fn hold_frame_until_released(&self, frame: Arc<VideoFrame>) -> u64 {
        let mut held_frames = self.held_frames.lock().unwrap();
        let frame_id = held_frames.next_held_frame_id;
        held_frames.next_held_frame_id = held_frames.next_held_frame_id.wrapping_add(1);
        held_frames.frames.insert(frame_id, frame);
        frame_id
    }

    // Callable from the decoder threads. Returns whether the client was sent the frame, which is held until the client
    // releases it if so.
    fn send_frame_held_until_released(
        &self,
        frame: Arc<VideoFrame>,
        message_for_frame_id: impl FnOnce(u64) -> video_decoder_client::messages::FrameDecoded,
    ) -> bool {
        // The frame is held before the client hears of it, so that its release cannot arrive first.
        let frame_id = self.hold_frame_until_released(frame);
        if self.connection.post(message_for_frame_id(frame_id)).is_ok() {
            return true;
        }
        let frame = self.held_frames.lock().unwrap().frames.remove(&frame_id);
        drop(frame);
        false
    }

    // Likewise, a decoder stops making progress once it has decoded this many frames, until the connection closes.
    pub fn stall_after_decoded_frame_count(&self, frame_count: u32) {
        self.frames_until_stall.store(frame_count, Ordering::Relaxed);
    }

    fn should_close_after_decoding_frame(&self) -> bool {
        count_down_decoded_frame(&self.frames_until_close)
    }

    fn should_stall_after_decoding_frame(&self) -> bool {
        count_down_decoded_frame(&self.frames_until_stall)
    }
}

fn count_down_decoded_frame(frames_remaining: &AtomicU32) -> bool {
    let mut frames = frames_remaining.load(Ordering::Relaxed);
    loop {
        if frames == 0 {
            return false;
        }
        match frames_remaining.compare_exchange(frames, frames.wrapping_sub(1), Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(current_frames) => frames = current_frames,
        }
    }
    frames == 1
}

impl video_decoder_server::Handler for Arc<VideoDecoderServerConnection> {
    fn decoder_capabilities(
        &mut self,
        message: video_decoder_server::messages::DecoderCapabilities,
    ) -> Result<video_decoder_server::messages::DecoderCapabilitiesResponse, Misbehavior> {
        if track_type_from_codec_id(message.codec.codec_id()) != TrackType::Video {
            return Ok(video_decoder_server::messages::DecoderCapabilitiesResponse { capabilities: None });
        }
        Ok(video_decoder_server::messages::DecoderCapabilitiesResponse {
            capabilities: video_decoder_set_capabilities(self.hosted_decoders, &CodecQuery::new(&message.codec)),
        })
    }

    fn create_decoder(
        &mut self,
        message: CreateDecoder,
        reply: Reply<CreateDecoderResponse>,
    ) -> Result<(), Misbehavior> {
        if self.sessions.lock().unwrap().contains_key(&message.decoder_id) {
            return Err(Misbehavior("create_decoder: decoder ID already exists"));
        }
        let decoder_id = message.decoder_id;
        let session = DecoderSession::create(
            self.make_weak_ref(),
            self.event_loop.clone(),
            self.hosted_decoders,
            message,
            reply,
        );
        if let Ok(session) = session {
            self.sessions.lock().unwrap().insert(decoder_id, session);
        }
        Ok(())
    }

    fn destroy_decoder(&mut self, message: video_decoder_server::messages::DestroyDecoder) -> Result<(), Misbehavior> {
        let session = self.sessions.lock().unwrap().remove(&message.decoder_id);
        if let Some(session) = session {
            session.exit_and_detach();
        }
        Ok(())
    }

    fn replace_coded_data_ring(
        &mut self,
        message: video_decoder_server::messages::ReplaceCodedDataRing,
    ) -> Result<(), Misbehavior> {
        let mut ring = None;
        if message.ring.shared_memory.is_some() {
            let Ok(mapping) = message.ring.map_read_only() else {
                return Err(Misbehavior("replace_coded_data_ring: the ring could not be mapped"));
            };
            ring = Some(mapping);
        }
        if let Some(session) = self.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::ReplaceRing { ring });
        }
        Ok(())
    }

    fn submit_coded_frame(
        &mut self,
        message: video_decoder_server::messages::SubmitCodedFrame,
    ) -> Result<(), Misbehavior> {
        let sessions = self.sessions.lock().unwrap();
        let Some(session) = sessions.get(&message.decoder_id) else {
            return Ok(());
        };
        session.enqueue(Command::Submission(Submission {
            generation: message.generation,
            ring_offset: message.ring_offset,
            size: message.size,
            presentation_timestamp: message.presentation_timestamp,
            decode_timestamp: message.decode_timestamp,
            duration: message.duration,
            flags: message.flags,
            maximum_scene_luminance: message.maximum_scene_luminance,
            bitstream_metadata: message.bitstream_metadata,
            new_codec_configuration: message.new_codec_configuration,
            intent: message.intent,
            output_target: message.output_target,
        }));
        Ok(())
    }

    fn signal_end_of_stream(
        &mut self,
        message: SignalEndOfStream,
        reply: Reply<SignalEndOfStreamResponse>,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::EndOfStream(reply));
        }
        Ok(())
    }

    fn flush(&mut self, message: video_decoder_server::messages::Flush) -> Result<(), Misbehavior> {
        if let Some(session) = self.sessions.lock().unwrap().get(&message.decoder_id) {
            session.enqueue(Command::Flush {
                generation: message.generation,
            });
        }
        Ok(())
    }

    fn release_frame(&mut self, message: video_decoder_server::messages::ReleaseFrame) -> Result<(), Misbehavior> {
        // The frame is dropped outside the lock, since freeing its slot wakes the decoder thread that may be taking it.
        let frame = {
            let mut held_frames = self.held_frames.lock().unwrap();
            held_frames.frames.remove(&message.frame_id)
        };
        drop(frame);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}

impl Drop for VideoDecoderServerConnection {
    fn drop(&mut self) {
        self.revoke_weak_refs();
    }
}

#[cfg(test)]
mod tests;
