/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection::{CancellableWait, ServerConnection, ServerDispatcherSlot, request_transport};
use crate::event_loop::current_event_loop;
use crate::ipc_types::{media_client, media_server};
use crate::promise::Promise;
use crate::remote_audio_encoder::RemoteAudioEncoder;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use crate::remote_live_picture_source::RemoteLivePictureSource;
use crate::remote_media_stream::RemoteMediaStream;
use crate::remote_playback_manager::RemotePlaybackManager;
use crate::remote_video_encoder::RemoteVideoEncoder;
use ak::error::Error;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libipc_rust::RequestError;
use libipc_rust::wire::{EndpointMessage, Misbehavior, SyncMessage};
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::Size;
use libmedia_rust::limits::{MAX_DECODED_AUDIO_BYTE_COUNT, MAX_DEMUXED_VIDEO_FRAME_COUNT, MAXIMUM_MEDIA_DATA_BYTES};
use libmedia_rust::media_support::MediaSupportInfo;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::track_type::TrackType;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

// What a request fails with once the connection to the media server is lost.
pub fn media_server_gone_error() -> DecoderError {
    DecoderError::with_description(DecoderErrorCategory::Unknown, "The media server is gone")
}

const IDLE_EXIT_DELAY_MS: i64 = 30_000;
const DEMUX_VIDEO_FRAMES_TIMEOUT: Duration = Duration::from_seconds(10);

// A connection serves the thread that made it, so each agent has one of its own. The client of a thread is not
// destroyed as the thread exits, when what its connection needs may be gone.
thread_local! {
    static CLIENT: ManuallyDrop<RefCell<Option<Rc<Client>>>> = const { ManuallyDrop::new(RefCell::new(None)) };
}
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub type FileMediaSupportPromise = Promise<MediaSupportInfo, Error>;
pub type DecoderCapabilitiesPromise = Promise<Option<DecoderCapabilities>, Error>;

// Linear PCM decoded by the server, one channel after another in shared memory.
pub struct DecodedAudioData {
    pub sample_rate: u32,
    pub channel_count: u32,
    pub frame_count: u64,
    pub planar_samples: AnonymousBuffer,
}

impl DecodedAudioData {
    // The server may still write to the samples, so they are copied out rather than lent.
    pub fn copy_channel_to(&self, index: u32, destination: &mut [u8]) -> Result<(), Error> {
        let mapping = self
            .planar_samples
            .map_read_only()
            .map_err(|_| Error::from_string_literal("Unable to map the decoded audio"))?;
        let channel_byte_count = self
            .frame_count
            .checked_mul(size_of::<f32>() as u64)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or(Error::from_string_literal("The decoded audio is too large"))?;
        let offset = usize::try_from(index)
            .ok()
            .and_then(|index| index.checked_mul(channel_byte_count))
            .ok_or(Error::from_string_literal("The decoded audio is too large"))?;
        let length = destination.len().min(channel_byte_count);
        mapping
            .copy_to(offset, &mut destination[..length])
            .map_err(|_| Error::from_string_literal("The decoded audio is smaller than it says"))
    }
}

pub type DecodeAudioDataCallback = Box<dyn FnOnce(DecoderErrorOr<DecodedAudioData>)>;

// Keeps the memory of a picture that was sent to the server from changing, until it is dropped.
pub type HeldPicture = Box<dyn Any>;

pub struct DemuxedVideoFrame {
    pub is_keyframe: bool,
    pub duration: Duration,
    pub data: Vec<u8>,
}

pub struct DemuxedVideoFrames {
    pub codec_id: CodecID,
    pub frames: Vec<DemuxedVideoFrame>,
}

// A reply whose contents are inconsistent or over the limits yields no frames.
fn demuxed_video_frames_from_reply(reply: media_client::messages::VideoFramesDemuxed) -> Option<DemuxedVideoFrames> {
    let frame_count = reply.frame_sizes.len();
    if frame_count == 0
        || frame_count > MAX_DEMUXED_VIDEO_FRAME_COUNT
        || reply.frame_durations.len() != frame_count
        || reply.frame_keyframe_flags.len() != frame_count
        || track_type_from_codec_id(reply.codec_id) != TrackType::Video
    {
        return None;
    }
    let byte_count = reply
        .frame_sizes
        .iter()
        .try_fold(0u64, |byte_count, size| byte_count.checked_add(*size))?;
    if byte_count > reply.frame_data.size() || byte_count > MAXIMUM_MEDIA_DATA_BYTES {
        return None;
    }
    let byte_count = usize::try_from(byte_count).ok()?;
    let mapping = reply.frame_data.map_read_only().ok()?;
    let mut data = Vec::new();
    data.try_reserve_exact(byte_count).ok()?;
    data.resize(byte_count, 0);
    mapping.copy_to(0, &mut data).ok()?;

    let mut frames = Vec::new();
    frames.try_reserve_exact(frame_count).ok()?;
    let mut remaining_data = data.as_slice();
    for (index, size) in reply.frame_sizes.iter().enumerate() {
        let (frame_data, rest) = remaining_data.split_at(usize::try_from(*size).ok()?);
        remaining_data = rest;
        frames.push(DemuxedVideoFrame {
            is_keyframe: reply.frame_keyframe_flags[index],
            duration: reply.frame_durations[index],
            data: frame_data.to_vec(),
        });
    }
    Some(DemuxedVideoFrames {
        codec_id: reply.codec_id,
        frames,
    })
}

pub struct Client {
    connection: Arc<ServerConnection>,
    dispatcher: ServerDispatcherSlot,
    has_died: Cell<bool>,
    creation_event_loop: EventLoopHandle,
    generation: u64,
    next_id: Cell<u64>,

    pending_audio_data_decodes: RefCell<HashMap<u64, DecodeAudioDataCallback>>,
    pending_file_media_support_requests: RefCell<HashMap<u64, Rc<FileMediaSupportPromise>>>,
    pending_decoder_capabilities_requests: RefCell<HashMap<u64, Rc<DecoderCapabilitiesPromise>>>,
    media_streams: RefCell<HashMap<u64, Weak<RemoteMediaStream>>>,
    playback_managers: RefCell<HashMap<u64, Weak<RemotePlaybackManager>>>,
    live_audio_sources: RefCell<HashMap<u64, Weak<RemoteLiveAudioSource>>>,
    live_picture_sources: RefCell<HashMap<u64, Weak<RemoteLivePictureSource>>>,
    audio_encoders: RefCell<HashMap<u64, Weak<RemoteAudioEncoder>>>,
    video_encoders: RefCell<HashMap<u64, Weak<RemoteVideoEncoder>>>,
    // Pictures that the server reads from shared memory, until it says that it has taken them.
    held_pictures: RefCell<HashMap<u64, HeldPicture>>,
    idle_timer: RefCell<Option<Timer>>,
}

trait ReplyToRequest: EndpointMessage<Endpoint = media_client::Endpoint> + libipc_rust::wire::Decode + 'static {
    fn request_id(&self) -> u64;
}

impl ReplyToRequest for media_client::messages::FileMediaSupportReported {
    fn request_id(&self) -> u64 {
        self.request_id
    }
}

impl ReplyToRequest for media_client::messages::DecoderCapabilitiesReported {
    fn request_id(&self) -> u64 {
        self.request_id
    }
}

impl ReplyToRequest for media_client::messages::VideoFramesDemuxed {
    fn request_id(&self) -> u64 {
        self.request_id
    }
}

impl Client {
    // The process's connection to its MediaServer, established on first use and dropped once it has had no
    // sessions for a while. Each connection is a fresh server process, so a holder of state tied to one keeps
    // its generation to notice a replacement.
    pub fn acquire() -> Result<Rc<Client>, String> {
        if let Some(client) = CLIENT.with(|client| client.borrow().clone()) {
            return Ok(client);
        }

        let transport = request_transport()?;
        let client = Client::new(transport);
        CLIENT.with(|current_client| *current_client.borrow_mut() = Some(Rc::clone(&client)));
        client.update_idle_timer();
        Ok(client)
    }

    // The transport factory of this thread is gone, and with it the client.
    pub fn forget_client_of_this_thread() {
        let client = CLIENT.with(|client| client.borrow_mut().take());
        drop(client);
    }

    fn new(transport: libipc_rust::transport::Transport) -> Rc<Self> {
        let creation_event_loop = current_event_loop();
        Rc::new_cyclic(|client: &Weak<Client>| {
            let client = LoopBoundWeak::new(creation_event_loop.clone(), client.clone());
            let (connection, dispatcher) =
                ServerDispatcherSlot::connect(transport, move || client.post(|client| client.dispatch()));
            Self {
                connection,
                dispatcher,
                has_died: Cell::new(false),
                creation_event_loop,
                generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
                next_id: Cell::new(1),
                pending_audio_data_decodes: RefCell::new(HashMap::new()),
                pending_file_media_support_requests: RefCell::new(HashMap::new()),
                pending_decoder_capabilities_requests: RefCell::new(HashMap::new()),
                media_streams: RefCell::new(HashMap::new()),
                playback_managers: RefCell::new(HashMap::new()),
                live_audio_sources: RefCell::default(),
                live_picture_sources: RefCell::default(),
                audio_encoders: RefCell::default(),
                video_encoders: RefCell::new(HashMap::new()),
                held_pictures: RefCell::new(HashMap::new()),
                idle_timer: RefCell::new(None),
            }
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_open(&self) -> bool {
        self.connection.is_open()
    }

    // Closes the connection and dies at once, as when the server goes away.
    pub fn shutdown(self: &Rc<Self>) {
        self.verify_event_loop();
        if self.has_died.replace(true) {
            return;
        }
        self.dispatcher.close();
        self.die();
    }

    fn shutdown_from_event_loop(self: &Rc<Self>) {
        let client = Rc::downgrade(self);
        self.creation_event_loop.deferred_invoke_local(move || {
            if let Some(client) = client.upgrade() {
                client.shutdown();
            }
        });
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = MessagesFromServer {
            client: Rc::clone(self),
        };
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    pub(crate) fn post<M: EndpointMessage<Endpoint = media_server::Endpoint>>(&self, message: M) {
        let _ = self.try_post(message);
    }

    pub(crate) fn try_post<M: EndpointMessage<Endpoint = media_server::Endpoint>>(
        &self,
        message: M,
    ) -> Result<(), libipc_rust::PostError> {
        self.connection.post(message)
    }

    // A server found gone during a wait ends the connection before the wait returns. A request that could not be sent
    // to it, as it was gone already, ends the connection from the event loop.
    fn did_fail_to_hear_from_server(self: &Rc<Self>, error: &RequestError, was_open: bool) {
        match error {
            RequestError::Encode(_) | RequestError::TimedOut | RequestError::Cancelled => {}
            RequestError::Transport(_) if self.is_open() => {}
            RequestError::Disconnected | RequestError::Decode(_) if was_open => self.shutdown(),
            RequestError::Transport(_) | RequestError::Disconnected | RequestError::Decode(_) => {
                self.shutdown_from_event_loop();
            }
        }
    }

    pub(crate) fn send_sync_but_allow_failure<M: SyncMessage<Endpoint = media_server::Endpoint>>(
        self: &Rc<Self>,
        request: M,
    ) -> Option<M::Response> {
        let was_open = self.is_open();
        match self.connection.request_cancellable(request, CancellableWait::begin) {
            Ok(response) => Some(response),
            Err(error) => {
                self.did_fail_to_hear_from_server(&error, was_open);
                None
            }
        }
    }

    fn die(self: &Rc<Self>) {
        self.verify_event_loop();
        // NB: Forgetting this client below, or running its on_death callback, can drop the last reference to it.
        let _keep_client_alive_until_death_is_handled = Rc::clone(self);
        let forgotten_client = CLIENT.with(|client| {
            let mut client = client.borrow_mut();
            if client.as_ref().is_some_and(|client| Rc::ptr_eq(client, self)) {
                return client.take();
            }
            None
        });
        drop(forgotten_client);

        let _media_streams = std::mem::take(&mut *self.media_streams.borrow_mut());
        let video_encoders = std::mem::take(&mut *self.video_encoders.borrow_mut());
        for encoder in video_encoders.values().filter_map(Weak::upgrade) {
            encoder.connection_lost();
        }
        self.audio_encoders.borrow_mut().clear();
        let audio_sources = std::mem::take(&mut *self.live_audio_sources.borrow_mut());
        for source in audio_sources.values().filter_map(Weak::upgrade) {
            source.connection_lost();
        }
        let picture_sources = self.live_picture_sources.take();
        for source in picture_sources.values().filter_map(Weak::upgrade) {
            source.connection_lost();
        }
        let playback_managers = std::mem::take(&mut *self.playback_managers.borrow_mut());
        for playback_manager in playback_managers.values() {
            if let Some(playback_manager) = playback_manager.upgrade() {
                playback_manager.connection_lost();
            }
        }
        let pending_audio_data_decodes = std::mem::take(&mut *self.pending_audio_data_decodes.borrow_mut());
        for (_, callback) in pending_audio_data_decodes {
            callback(Err(media_server_gone_error()));
        }
        let pending_file_media_support_requests =
            std::mem::take(&mut *self.pending_file_media_support_requests.borrow_mut());
        for promise in pending_file_media_support_requests.values() {
            promise.reject(Error::from_string_literal("The media server is gone"));
        }
        let pending_decoder_capabilities_requests =
            std::mem::take(&mut *self.pending_decoder_capabilities_requests.borrow_mut());
        for promise in pending_decoder_capabilities_requests.values() {
            promise.reject(Error::from_string_literal("The media server is gone"));
        }
        let held_pictures = std::mem::take(&mut *self.held_pictures.borrow_mut());
        drop(held_pictures);
    }

    pub fn allocate_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id.wrapping_add(1));
        id
    }

    fn wait_for_reply_to<Reply: ReplyToRequest>(
        self: &Rc<Self>,
        request_id: u64,
        timeout: Option<Duration>,
        handle_other_reply: fn(&Rc<Client>, Reply),
    ) -> Option<Reply> {
        let deadline = timeout.map(|timeout| MonotonicTime::now() + timeout);
        loop {
            let reply = self.connection.wait_for_message::<Reply>(deadline);
            match reply {
                Err(error) => {
                    self.did_fail_to_hear_from_server(&error, true);
                    return None;
                }
                Ok(reply) if reply.request_id() == request_id => return Some(reply),
                Ok(reply) => {
                    let client = Rc::clone(self);
                    self.creation_event_loop.deferred_invoke_local(move || {
                        handle_other_reply(&client, reply);
                    });
                }
            }
        }
    }

    // The synchronous queries serve APIs that must answer on the spot; everything else asks through a promise.
    pub fn query_file_media_support(
        self: &Rc<Self>,
        r#type: &str,
        subtype: &str,
        codecs_parameter: Option<String>,
    ) -> MediaSupportInfo {
        if !self.is_open() {
            return MediaSupportInfo::default();
        }
        let request_id = self.allocate_id();
        self.post(media_server::messages::RequestFileMediaSupport {
            request_id,
            r#type: r#type.into(),
            subtype: subtype.into(),
            codecs_parameter: codecs_parameter.map(Into::into),
        });
        let reply = self.wait_for_reply_to::<media_client::messages::FileMediaSupportReported>(
            request_id,
            None,
            |client, other_reply| client.file_media_support_reported(other_reply.request_id, other_reply.info),
        );
        match reply {
            None => MediaSupportInfo::default(),
            Some(reply) => reply.info,
        }
    }

    pub fn query_decoder_capabilities(self: &Rc<Self>, codecs_parameter: &str) -> Option<DecoderCapabilities> {
        if !self.is_open() {
            return None;
        }
        let request_id = self.allocate_id();
        self.post(media_server::messages::RequestDecoderCapabilities {
            request_id,
            codecs_parameter: codecs_parameter.into(),
        });
        let reply = self.wait_for_reply_to::<media_client::messages::DecoderCapabilitiesReported>(
            request_id,
            None,
            |client, other_reply| {
                client.decoder_capabilities_reported(other_reply.request_id, other_reply.capabilities);
            },
        );
        reply?.capabilities
    }

    // The coded frames that start the first video track of a whole media file, as the server demuxes them. None if the
    // media has no video track that can be read.
    pub fn demux_video_frames(self: &Rc<Self>, media: &[u8]) -> Option<DemuxedVideoFrames> {
        if !self.is_open() {
            return None;
        }
        let shared_media = AnonymousBuffer::create(media.len()).ok()?;
        shared_media.map_read_write().ok()?.copy_from(0, media).ok()?;

        let request_id = self.allocate_id();
        self.post(media_server::messages::DemuxVideoFrames {
            request_id,
            media: shared_media,
        });
        // Another reply is left over from a demux that stopped waiting for it, and belongs to no request.
        let reply = self.wait_for_reply_to::<media_client::messages::VideoFramesDemuxed>(
            request_id,
            Some(DEMUX_VIDEO_FRAMES_TIMEOUT),
            |_, _| {},
        )?;
        demuxed_video_frames_from_reply(reply)
    }

    pub fn request_file_media_support(
        &self,
        r#type: &str,
        subtype: &str,
        codecs_parameter: Option<&str>,
    ) -> Rc<FileMediaSupportPromise> {
        if !self.is_open() {
            return FileMediaSupportPromise::rejected(Error::from_string_literal("The media server is gone"));
        }
        let promise = FileMediaSupportPromise::construct();
        let request_id = self.allocate_id();
        self.pending_file_media_support_requests
            .borrow_mut()
            .insert(request_id, Rc::clone(&promise));
        self.update_idle_timer();
        self.post(media_server::messages::RequestFileMediaSupport {
            request_id,
            r#type: r#type.into(),
            subtype: subtype.into(),
            codecs_parameter: codecs_parameter.map(Into::into),
        });
        promise
    }

    fn file_media_support_reported(&self, request_id: u64, info: MediaSupportInfo) {
        let promise = self
            .pending_file_media_support_requests
            .borrow_mut()
            .remove(&request_id);
        let Some(promise) = promise else {
            return;
        };
        self.update_idle_timer();
        promise.resolve(info);
    }

    pub fn request_decoder_capabilities(&self, codecs_parameter: &str) -> Rc<DecoderCapabilitiesPromise> {
        if !self.is_open() {
            return DecoderCapabilitiesPromise::rejected(Error::from_string_literal("The media server is gone"));
        }
        let promise = DecoderCapabilitiesPromise::construct();
        let request_id = self.allocate_id();
        self.pending_decoder_capabilities_requests
            .borrow_mut()
            .insert(request_id, Rc::clone(&promise));
        self.update_idle_timer();
        self.post(media_server::messages::RequestDecoderCapabilities {
            request_id,
            codecs_parameter: codecs_parameter.into(),
        });
        promise
    }

    fn decoder_capabilities_reported(&self, request_id: u64, capabilities: Option<DecoderCapabilities>) {
        let promise = self
            .pending_decoder_capabilities_requests
            .borrow_mut()
            .remove(&request_id);
        let Some(promise) = promise else {
            return;
        };
        self.update_idle_timer();
        promise.resolve(capabilities);
    }

    // The callback runs on this event loop once the server answers, or at once with an error if it cannot be asked.
    pub fn decode_audio_data(&self, data: &[u8], output_sample_rate: u32, callback: DecodeAudioDataCallback) {
        let shared_data_or_error = AnonymousBuffer::create(data.len());
        let shared_data = match shared_data_or_error {
            Ok(shared_data) if self.is_open() => shared_data,
            _ => {
                callback(Err(DecoderError::with_description(
                    DecoderErrorCategory::Memory,
                    "Unable to hand the audio data to the media server",
                )));
                return;
            }
        };
        let copied = shared_data
            .map_read_write()
            .ok()
            .is_some_and(|mapping| mapping.copy_from(0, data).is_ok());
        if !copied {
            callback(Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Unable to hand the audio data to the media server",
            )));
            return;
        }

        let request_id = self.allocate_id();
        self.pending_audio_data_decodes
            .borrow_mut()
            .insert(request_id, callback);
        self.update_idle_timer();
        self.post(media_server::messages::DecodeAudioData {
            request_id,
            data: shared_data,
            output_sample_rate,
        });
    }

    fn audio_data_decoded(
        &self,
        request_id: u64,
        sample_rate: u32,
        channel_count: u32,
        frame_count: u64,
        planar_samples: AnonymousBuffer,
    ) {
        let callback = self.pending_audio_data_decodes.borrow_mut().remove(&request_id);
        let Some(callback) = callback else {
            return;
        };
        self.update_idle_timer();
        let byte_count = frame_count
            .checked_mul(u64::from(channel_count))
            .and_then(|count| count.checked_mul(size_of::<f32>() as u64));
        let is_malformed = match byte_count {
            None => true,
            Some(byte_count) => {
                channel_count == 0
                    || channel_count as usize > ChannelMap::capacity()
                    || frame_count == 0
                    || byte_count > MAX_DECODED_AUDIO_BYTE_COUNT as u64
                    || planar_samples.size() < byte_count
                    || audio_sample_rate_is_outside_limits(u64::from(sample_rate))
            }
        };
        if is_malformed {
            callback(Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "The media server returned malformed audio",
            )));
            return;
        }
        callback(Ok(DecodedAudioData {
            sample_rate,
            channel_count,
            frame_count,
            planar_samples,
        }));
    }

    fn audio_data_decode_failed(&self, request_id: u64, error: DecoderError) {
        let callback = self.pending_audio_data_decodes.borrow_mut().remove(&request_id);
        let Some(callback) = callback else {
            return;
        };
        self.update_idle_timer();
        callback(Err(error));
    }

    // Holds the picture until the server says that it has taken it. A picture that the server can't be told of is let go
    // of at once.
    pub(crate) fn post_held_picture<M: EndpointMessage<Endpoint = media_server::Endpoint>>(
        &self,
        picture: HeldPicture,
        message_for: impl FnOnce(u64) -> M,
    ) {
        let picture_id = self.allocate_id();
        self.held_pictures.borrow_mut().insert(picture_id, picture);
        if self.connection.post(message_for(picture_id)).is_err() {
            self.live_video_picture_taken(picture_id);
        }
    }

    fn live_video_picture_taken(&self, picture_id: u64) {
        let picture = self.held_pictures.borrow_mut().remove(&picture_id);
        drop(picture);
    }

    pub(crate) fn register_media_stream(&self, stream: &Rc<RemoteMediaStream>) {
        self.media_streams
            .borrow_mut()
            .insert(stream.id(), Rc::downgrade(stream));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_media_stream(&self, stream_id: u64) {
        self.media_streams.borrow_mut().remove(&stream_id);
        self.update_idle_timer();
    }

    pub(crate) fn register_playback_manager(&self, playback_manager: &Rc<RemotePlaybackManager>) {
        self.playback_managers
            .borrow_mut()
            .insert(playback_manager.session_id(), Rc::downgrade(playback_manager));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_playback_manager(&self, session_id: u64) {
        self.playback_managers.borrow_mut().remove(&session_id);
        self.update_idle_timer();
    }

    pub(crate) fn register_live_audio_source(&self, source: &Rc<RemoteLiveAudioSource>) {
        self.live_audio_sources
            .borrow_mut()
            .insert(source.id, Rc::downgrade(source));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_live_audio_source(&self, id: u64) {
        self.live_audio_sources.borrow_mut().remove(&id);
        self.update_idle_timer();
    }

    pub(crate) fn register_live_picture_source(&self, source: &Rc<RemoteLivePictureSource>) {
        self.live_picture_sources
            .borrow_mut()
            .insert(source.id, Rc::downgrade(source));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_live_picture_source(&self, id: u64) {
        self.live_picture_sources.borrow_mut().remove(&id);
        self.update_idle_timer();
    }

    pub(crate) fn register_audio_encoder(&self, encoder: &Rc<RemoteAudioEncoder>) {
        self.audio_encoders
            .borrow_mut()
            .insert(encoder.id, Rc::downgrade(encoder));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_audio_encoder(&self, id: u64) {
        self.audio_encoders.borrow_mut().remove(&id);
        self.update_idle_timer();
    }

    pub(crate) fn register_video_encoder(&self, encoder: &Rc<RemoteVideoEncoder>) {
        self.video_encoders
            .borrow_mut()
            .insert(encoder.id(), Rc::downgrade(encoder));
        self.update_idle_timer();
    }

    pub(crate) fn unregister_video_encoder(&self, encoder_id: u64) {
        self.video_encoders.borrow_mut().remove(&encoder_id);
        self.update_idle_timer();
    }

    fn update_idle_timer(&self) {
        let is_idle = || {
            if !self.media_streams.borrow().is_empty()
                || !self.playback_managers.borrow().is_empty()
                || !self.live_audio_sources.borrow().is_empty()
                || !self.live_picture_sources.borrow().is_empty()
                || !self.audio_encoders.borrow().is_empty()
                || !self.video_encoders.borrow().is_empty()
            {
                return false;
            }
            if !self.pending_audio_data_decodes.borrow().is_empty() {
                return false;
            }
            self.pending_file_media_support_requests.borrow().is_empty()
                && self.pending_decoder_capabilities_requests.borrow().is_empty()
        };
        let is_idle = is_idle();
        if !is_idle {
            if let Some(idle_timer) = self.idle_timer.borrow().as_ref() {
                idle_timer.stop();
            }
            return;
        }
        let mut idle_timer = self.idle_timer.borrow_mut();
        let idle_timer = idle_timer.get_or_insert_with(|| {
            let generation = self.generation;
            Timer::create_single_shot(
                self.creation_event_loop.clone(),
                Duration::from_milliseconds(IDLE_EXIT_DELAY_MS),
                move || {
                    // Clearing the client reference closes the connection and causes the server to exit.
                    let forgotten_client = CLIENT.with(|client| {
                        let mut client = client.borrow_mut();
                        if client.as_ref().is_some_and(|client| client.generation == generation) {
                            return client.take();
                        }
                        None
                    });
                    drop(forgotten_client);
                },
            )
        });
        idle_timer.restart();
    }

    fn find_playback_manager(&self, session_id: u64) -> Option<Rc<RemotePlaybackManager>> {
        self.playback_managers.borrow().get(&session_id).and_then(Weak::upgrade)
    }

    fn find_media_stream(&self, stream_id: u64) -> Option<Rc<RemoteMediaStream>> {
        self.media_streams.borrow().get(&stream_id).and_then(Weak::upgrade)
    }

    fn verify_event_loop(&self) {
        assert!(self.creation_event_loop.is_current());
    }

    #[cfg(test)]
    pub(crate) fn current_client_of_this_thread() -> Option<Rc<Client>> {
        CLIENT.with(|client| client.borrow().clone())
    }

    #[cfg(test)]
    pub(crate) fn flush_for_testing(&self) {
        self.connection.flush();
    }

    // The connection closes as if the server went away, but the client does not hear of it.
    #[cfg(test)]
    pub(crate) fn close_connection_unnoticed_for_testing(&self) {
        self.dispatcher.close();
    }
}

// What the server sends the client.
struct MessagesFromServer {
    client: Rc<Client>,
}

impl media_client::Handler for MessagesFromServer {
    fn file_media_support_reported(
        &mut self,
        message: media_client::messages::FileMediaSupportReported,
    ) -> Result<(), Misbehavior> {
        self.client
            .file_media_support_reported(message.request_id, message.info);
        Ok(())
    }

    fn decoder_capabilities_reported(
        &mut self,
        message: media_client::messages::DecoderCapabilitiesReported,
    ) -> Result<(), Misbehavior> {
        self.client
            .decoder_capabilities_reported(message.request_id, message.capabilities);
        Ok(())
    }

    fn audio_data_decoded(&mut self, message: media_client::messages::AudioDataDecoded) -> Result<(), Misbehavior> {
        self.client.audio_data_decoded(
            message.request_id,
            message.sample_rate,
            message.channel_count,
            message.frame_count,
            message.planar_samples,
        );
        Ok(())
    }

    fn audio_data_decode_failed(
        &mut self,
        message: media_client::messages::AudioDataDecodeFailed,
    ) -> Result<(), Misbehavior> {
        self.client.audio_data_decode_failed(message.request_id, message.error);
        Ok(())
    }

    // The client waits for each of these in turn, so one that reaches the event loop belongs to no request.
    fn video_frames_demuxed(
        &mut self,
        _message: media_client::messages::VideoFramesDemuxed,
    ) -> Result<(), Misbehavior> {
        Ok(())
    }

    fn media_stream_data_requested(
        &mut self,
        message: media_client::messages::MediaStreamDataRequested,
    ) -> Result<(), Misbehavior> {
        if let Some(stream) = self.client.find_media_stream(message.stream_id) {
            stream.data_requested(message.offset);
        }
        Ok(())
    }

    fn playback_session_clock_changed(
        &mut self,
        message: media_client::messages::PlaybackSessionClockChanged,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.clock_changed(message.time_reader);
        }
        Ok(())
    }

    fn playback_session_media_source_added(
        &mut self,
        message: media_client::messages::PlaybackSessionMediaSourceAdded,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.media_source_added(message);
        }
        Ok(())
    }

    fn playback_session_source_buffer_media_source_added(
        &mut self,
        message: media_client::messages::PlaybackSessionSourceBufferMediaSourceAdded,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_media_source_added(message);
        }
        Ok(())
    }

    fn playback_session_media_stream_source_failed(
        &mut self,
        message: media_client::messages::PlaybackSessionMediaStreamSourceFailed,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.media_stream_source_failed(message.stream_id, message.error);
        }
        Ok(())
    }

    fn playback_session_duration_changed(
        &mut self,
        message: media_client::messages::PlaybackSessionDurationChanged,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.duration_changed(message.duration);
        }
        Ok(())
    }

    fn playback_session_debug_info_reported(
        &mut self,
        message: media_client::messages::PlaybackSessionDebugInfoReported,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.debug_info_reported(message.info);
        }
        Ok(())
    }

    fn playback_session_seek_decided(
        &mut self,
        message: media_client::messages::PlaybackSessionSeekDecided,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.seek_decided(message.seek_request_id, message.decision);
        }
        Ok(())
    }

    fn playback_session_state_changed(
        &mut self,
        message: media_client::messages::PlaybackSessionStateChanged,
    ) -> Result<(), Misbehavior> {
        if message.state as u8 > PlaybackState::Ended as u8
            || message.available_data as u8 > AvailableData::Future as u8
        {
            ak::dbgln!("MediaClient: Ignoring invalid playback state");
            return Ok(());
        }
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.state_changed(
                message.applied_seek_request_id,
                message.state,
                message.is_playing,
                message.available_data,
                message.playback_state_is_settled,
                message.current_time,
            );
        }
        Ok(())
    }

    fn playback_session_media_stream_scan_state_changed(
        &mut self,
        message: media_client::messages::PlaybackSessionMediaStreamScanStateChanged,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.media_stream_scan_state_changed(message.stream_id, message.scan_state);
        }
        Ok(())
    }

    fn playback_session_error(
        &mut self,
        message: media_client::messages::PlaybackSessionError,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.error(message.error);
        }
        Ok(())
    }

    fn playback_session_refused(
        &mut self,
        message: media_client::messages::PlaybackSessionRefused,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.session_refused(message.error);
        }
        Ok(())
    }

    fn playback_session_video_resized(
        &mut self,
        message: media_client::messages::PlaybackSessionVideoResized,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.video_resized(message.handle, Size::new(message.width, message.height));
        }
        Ok(())
    }

    fn playback_session_live_source_added(
        &mut self,
        message: media_client::messages::PlaybackSessionLiveSourceAdded,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.live_source_added(message.source_id, message.track);
        }
        Ok(())
    }

    fn playback_session_live_source_failed(
        &mut self,
        message: media_client::messages::PlaybackSessionLiveSourceFailed,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.live_source_failed(message.source_id, message.error);
        }
        Ok(())
    }

    fn playback_session_live_source_keyframe_needed(
        &mut self,
        message: media_client::messages::PlaybackSessionLiveSourceKeyframeNeeded,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.live_source_keyframe_needed(message.source_id);
        }
        Ok(())
    }

    fn live_audio_samples_taken(
        &mut self,
        message: media_client::messages::LiveAudioSamplesTaken,
    ) -> Result<(), Misbehavior> {
        if let Some(source) = self
            .client
            .live_audio_sources
            .borrow()
            .get(&message.audio_source_id)
            .and_then(Weak::upgrade)
        {
            source.samples_taken();
        }
        Ok(())
    }

    fn live_video_picture_taken(
        &mut self,
        message: media_client::messages::LiveVideoPictureTaken,
    ) -> Result<(), Misbehavior> {
        self.client.live_video_picture_taken(message.picture_id);
        Ok(())
    }

    fn audio_encoder_refused(
        &mut self,
        message: media_client::messages::AudioEncoderRefused,
    ) -> Result<(), Misbehavior> {
        let encoder = self.client.audio_encoders.borrow_mut().remove(&message.encoder_id);
        if let Some(encoder) = encoder.and_then(|encoder| encoder.upgrade()) {
            encoder.refused();
        }
        Ok(())
    }

    fn audio_frame_encoded(&mut self, message: media_client::messages::AudioFrameEncoded) -> Result<(), Misbehavior> {
        let encoder = self
            .client
            .audio_encoders
            .borrow()
            .get(&message.encoder_id)
            .and_then(Weak::upgrade);
        if let Some(encoder) = encoder {
            self.client.post(media_server::messages::AudioFrameTaken {
                encoder_id: message.encoder_id,
            });
            // A stalled page can leave packets waiting even after the encoder has sent them.
            if MonotonicTime::now() - message.encoded_at <= Duration::from_milliseconds(100) {
                encoder.frame_encoded(message.first_sample_index, &message.data);
            }
        }
        Ok(())
    }

    fn video_encoder_frame_encoded(
        &mut self,
        message: media_client::messages::VideoEncoderFrameEncoded,
    ) -> Result<(), Misbehavior> {
        let encoder = self
            .client
            .video_encoders
            .borrow()
            .get(&message.encoder_id)
            .and_then(Weak::upgrade);
        if let Some(encoder) = encoder {
            encoder.frame_encoded(message.is_keyframe, message.captured_at, &message.data);
        }
        Ok(())
    }

    fn source_buffer_duration_received(
        &mut self,
        message: media_client::messages::SourceBufferDurationReceived,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_duration_received(message.source_buffer_id, message.duration);
        }
        Ok(())
    }

    fn source_buffer_first_initialization_segment_received(
        &mut self,
        message: media_client::messages::SourceBufferFirstInitializationSegmentReceived,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_first_initialization_segment_received(
                message.source_buffer_id,
                &message.audio_tracks,
                &message.video_tracks,
                &message.text_tracks,
            );
        }
        Ok(())
    }

    fn source_buffer_coded_frames_processed(
        &mut self,
        message: media_client::messages::SourceBufferCodedFramesProcessed,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager
                .source_buffer_coded_frames_processed(message.source_buffer_id, message.group_end_timestamp);
        }
        Ok(())
    }

    fn source_buffer_append_completed(
        &mut self,
        message: media_client::messages::SourceBufferAppendCompleted,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_append_completed(
                message.source_buffer_id,
                message.append_generation,
                message.state,
            );
        }
        Ok(())
    }

    fn source_buffer_append_failed(
        &mut self,
        message: media_client::messages::SourceBufferAppendFailed,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_append_failed(
                message.source_buffer_id,
                message.append_generation,
                message.state,
            );
        }
        Ok(())
    }

    fn source_buffer_removal_completed(
        &mut self,
        message: media_client::messages::SourceBufferRemovalCompleted,
    ) -> Result<(), Misbehavior> {
        if let Some(playback_manager) = self.client.find_playback_manager(message.session_id) {
            playback_manager.source_buffer_removal_completed(message.source_buffer_id, message.state);
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.client.shutdown_from_event_loop();
    }
}

#[cfg(test)]
mod tests;
