/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decode_audio_stream::decode_entire_audio_stream;
use crate::decoders::registry::decoder_capabilities;
use crate::ipc_types::media_client::messages as client_messages;
use crate::ipc_types::media_server::{self, messages};
use crate::ipc_types::{media_client, media_server as media_server_endpoint};
use crate::media_source_extensions::source_buffer_processor::{Command, commands};
use crate::media_support::{file_media_support, trim_whitespace};
use crate::playback_manager::{PlaybackManager, PlaybackManagerVideoEdgeRegistry};
use crate::playback_session::PlaybackSession;
use crate::sinks::audio_output_factory::AudioOutputFactory;
use crate::thread_pool;
use crate::video_presentation::video_presentation_server_connection::VideoPresentationServerConnection;
use ak::error::{Error, ErrorOr};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::output_session::OutputSession;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping, WritableSharedMemoryMapping};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::{Transport, TransportCallback};
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{Connection, DispatcherSlot, TransportHandle};
use libmedia_rust::codec_id::{ALL_CODEC_IDS, CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::parse_codec_parameters_string;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::limits::{MAX_DECODED_AUDIO_BYTE_COUNT, video_frame_exceeds_limits};
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::media_support::{MediaSupportInfo, MimeTypeView};
use libmedia_rust::track_type::TrackType;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub type ClientConnection = Connection<media_server_endpoint::Endpoint, media_client::Endpoint>;
type ClientDispatcherSlot = DispatcherSlot<media_server_endpoint::Endpoint, media_client::Endpoint>;

// The Browser holds the controller connection and brokers the one renderer connection. The server serves that
// one renderer, so it exits when either connection goes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Controller,
    Renderer,
}

struct VideoPresentationChannel {
    channel_id: u64,
    connection: VideoPresentationServerConnection,
}

thread_local! {
    static CONNECTIONS: RefCell<HashMap<i32, Rc<ConnectionFromClient>>> = RefCell::new(HashMap::new());
    static NEXT_CLIENT_ID: Cell<i32> = const { Cell::new(1) };
}

fn allocate_client_id() -> i32 {
    NEXT_CLIENT_ID.with(|next_client_id| {
        let client_id = next_client_id.get();
        assert!(client_id != i32::MAX);
        next_client_id.set(client_id.wrapping_add(1));
        client_id
    })
}

pub(crate) fn find_connection(client_id: i32) -> Option<Rc<ConnectionFromClient>> {
    CONNECTIONS.with_borrow(|connections| connections.get(&client_id).cloned())
}

// Unit tests supply different hooks.
#[derive(Clone, Copy)]
pub struct ProcessHooks {
    pub terminate_immediately: fn(status: i32),
    pub create_audio_output_factory: fn(audio_output_session: &Arc<OutputSession>) -> Arc<AudioOutputFactory>,
}

pub struct ConnectionFromClient {
    weak_self: LoopBoundWeak<ConnectionFromClient>,
    client_id: i32,
    process_hooks: ProcessHooks,
    event_loop: EventLoopHandle,
    connection: Arc<ClientConnection>,
    dispatcher: ClientDispatcherSlot,

    role: Role,

    transport_requests: RefCell<HashMap<u64, TransportRequest>>,
    next_transport_request_id: Cell<u64>,

    thread_pool_work_limit: thread_pool::WorkLimit,

    playback_sessions: RefCell<HashMap<u64, Rc<PlaybackSession>>>,
    media_streams: RefCell<HashMap<u64, Arc<IncrementallyPopulatedStream>>>,
    video_presentation_connection: RefCell<Option<VideoPresentationChannel>>,
    next_video_presentation_channel_id: Cell<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestedServer {
    AudioServer,
    VideoDecoderServer,
}

struct TransportRequest {
    server: RequestedServer,
    callback: TransportCallback,
}

struct RendererConnection {
    handle: TransportHandle,
    client_id: i32,
}

struct DecodedAudioSamples {
    sample_rate: u32,
    channel_count: u32,
    frame_count: u64,
    planar_samples: AnonymousBuffer,
}

// The largest ArrayBuffer that the renderer's JavaScript engine creates, which decodeAudioData() sends whole.
const MAXIMUM_AUDIO_DATA_BYTES: u64 = 1 << 32;
const MAXIMUM_LIVE_AUDIO_SAMPLE_RATE: u32 = 384_000;
const MAXIMUM_LIVE_AUDIO_BYTES_PER_MESSAGE: usize = 1024 * 1024;
const MAXIMUM_LIVE_VIDEO_FRAME_BYTES: usize = 32 * 1024 * 1024;

// The audio decodes and video frame demuxes that a client may have queued or running at once.
const MAXIMUM_THREAD_POOL_WORK_PER_CLIENT: usize = 64;

impl ConnectionFromClient {
    // The messages of the connection are dispatched on the event loop, whose thread this must be.
    pub fn create(
        transport: Transport,
        role: Role,
        event_loop: EventLoopHandle,
        process_hooks: ProcessHooks,
    ) -> Rc<ConnectionFromClient> {
        let client_id = allocate_client_id();
        let connection = Rc::new_cyclic(|weak_self: &Weak<ConnectionFromClient>| {
            let weak_self = LoopBoundWeak::new(event_loop.clone(), weak_self.clone());
            let (connection, dispatcher) = ClientDispatcherSlot::connect(transport, {
                let weak_self = weak_self.clone();
                move || weak_self.post(|connection| connection.dispatch())
            });
            ConnectionFromClient {
                weak_self,
                client_id,
                process_hooks,
                event_loop,
                connection,
                dispatcher,
                role,
                transport_requests: RefCell::new(HashMap::new()),
                next_transport_request_id: Cell::new(1),
                thread_pool_work_limit: thread_pool::WorkLimit::new(MAXIMUM_THREAD_POOL_WORK_PER_CLIENT),
                playback_sessions: RefCell::new(HashMap::new()),
                media_streams: RefCell::new(HashMap::new()),
                video_presentation_connection: RefCell::new(None),
                next_video_presentation_channel_id: Cell::new(0),
            }
        });
        CONNECTIONS.with_borrow_mut(|connections| connections.insert(client_id, connection.clone()));
        connection
    }

    pub fn client_id(&self) -> i32 {
        self.client_id
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn is_open(&self) -> bool {
        self.connection.is_open()
    }

    fn post<Message: EndpointMessage<Endpoint = media_client::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = Rc::clone(self);
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn die(&self) {
        let connection = CONNECTIONS.with_borrow_mut(|connections| connections.remove(&self.client_id));
        // A renderer can be connected while the previous one is going away, and the server must stay up for it.
        let a_renderer_remains = CONNECTIONS
            .with_borrow(|connections| connections.values().any(|connection| connection.role == Role::Renderer));
        if self.role == Role::Controller || !a_renderer_remains {
            (self.process_hooks.terminate_immediately)(0);
        }
        drop(connection);
    }

    // Controller only: asks the Browser for this server's connection to the AudioServer. The callback runs on this
    // thread when the answer arrives.
    pub fn request_audio_server_transport(&self, callback: TransportCallback) {
        assert!(self.role == Role::Controller);
        let request_id = self.add_transport_request(RequestedServer::AudioServer, callback);
        self.post(client_messages::RequestAudioServerConnection { request_id });
    }

    // Controller only: asks the Browser for this server's connection to its VideoDecoderServer. The Browser answers
    // once it has one, and the callback runs on this thread when the answer arrives.
    pub fn request_video_decoder_server_transport(&self, callback: TransportCallback) {
        assert!(self.role == Role::Controller);
        let request_id = self.add_transport_request(RequestedServer::VideoDecoderServer, callback);
        self.post(client_messages::RequestVideoDecoderServerConnection { request_id });
    }

    fn add_transport_request(&self, server: RequestedServer, callback: TransportCallback) -> u64 {
        let request_id = self.next_transport_request_id.get();
        self.next_transport_request_id.set(request_id.wrapping_add(1));
        self.transport_requests
            .borrow_mut()
            .insert(request_id, TransportRequest { server, callback });
        request_id
    }

    // Takes the request only if it was made for the given server.
    fn take_transport_request(&self, request_id: u64, server: RequestedServer) -> Option<TransportCallback> {
        let mut transport_requests = self.transport_requests.borrow_mut();
        if transport_requests.get(&request_id)?.server != server {
            return None;
        }
        transport_requests.remove(&request_id).map(|request| request.callback)
    }

    pub fn report_unresponsive_video_decoder_server(&self) {
        assert!(self.role == Role::Controller);
        self.post(client_messages::VideoDecoderServerUnresponsive);
    }

    fn create_renderer_connection(
        event_loop: &EventLoopHandle,
        process_hooks: ProcessHooks,
    ) -> ErrorOr<RendererConnection> {
        let (local_transport, remote_handle) = Transport::create_paired()?;
        let handle = TransportHandle(remote_handle);

        // The static connection map owns this connection until its peer disconnects.
        let client = ConnectionFromClient::create(local_transport, Role::Renderer, event_loop.clone(), process_hooks);

        Ok(RendererConnection {
            handle,
            client_id: client.client_id,
        })
    }

    fn verify_renderer_role(&self) -> Result<(), Misbehavior> {
        if self.role == Role::Renderer {
            return Ok(());
        }
        Err(Misbehavior("Only the renderer may use media sessions"))
    }

    fn install_video_presentation_channel(&self, handle: TransportHandle) {
        let transport = match Transport::from_handle(handle.0) {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("MediaServer: Could not take up a video presentation channel: {}", error);
                return;
            }
        };

        let channel_id = self.next_video_presentation_channel_id.get();
        self.next_video_presentation_channel_id.set(channel_id.wrapping_add(1));
        let weak_self = self.weak_self.clone();
        let connection =
            VideoPresentationServerConnection::new(transport, Box::new(PlaybackManagerVideoEdgeRegistry), move || {
                weak_self.post(move |connection| connection.dispatch_video_presentation_channel(channel_id));
            });
        // A replaced connection releases its edges; the presentation client that held them is gone or will ask again.
        let replaced_channel = self
            .video_presentation_connection
            .borrow_mut()
            .replace(VideoPresentationChannel { channel_id, connection });
        drop(replaced_channel);
    }

    fn dispatch_video_presentation_channel(&self, channel_id: u64) {
        let mut channel = self.video_presentation_connection.borrow_mut();
        // The messages of a replaced channel's connection are not dispatched to the channel that replaced it.
        let Some(channel) = channel.as_mut().filter(|channel| channel.channel_id == channel_id) else {
            return;
        };
        channel.connection.dispatch_arrived();
    }

    fn find_playback_session(&self, session_id: u64) -> Option<Rc<PlaybackSession>> {
        self.playback_sessions.borrow().get(&session_id).cloned()
    }

    fn find_media_stream(&self, stream_id: u64) -> Option<Arc<IncrementallyPopulatedStream>> {
        self.media_streams.borrow().get(&stream_id).cloned()
    }
}

impl Drop for ConnectionFromClient {
    fn drop(&mut self) {
        for stream in self.media_streams.borrow().values() {
            stream.set_data_request_callback(self.event_loop.clone(), None);
            stream.make_missing_data_permanently_unavailable();
        }
    }
}

fn file_media_support_for(r#type: String, subtype: String, codecs_parameter: Option<String>) -> MediaSupportInfo {
    let mut parameters = HashMap::new();
    if let Some(codecs_parameter) = codecs_parameter {
        parameters.insert("codecs".to_owned(), codecs_parameter);
    }
    file_media_support(&MimeTypeView {
        r#type: &r#type,
        subtype: &subtype,
        parameters: &parameters,
    })
}

// The type is decodable only if every codec it lists is, and it plays as well as its weakest codec does.
fn decoder_capabilities_for_codecs(codecs_parameter: &str) -> Option<DecoderCapabilities> {
    let mut combined_capabilities: Option<DecoderCapabilities> = None;
    for codec_string in codecs_parameter.split(',') {
        let codec = parse_codec_parameters_string(trim_whitespace(codec_string))?;
        let codec_capabilities = decoder_capabilities(&codec)?;
        let Some(combined_capabilities) = &mut combined_capabilities else {
            combined_capabilities = Some(codec_capabilities);
            continue;
        };
        combined_capabilities.smooth &= codec_capabilities.smooth;
        combined_capabilities.power_efficient &= codec_capabilities.power_efficient;
    }
    combined_capabilities
}

fn decode_audio_data_to_shared_buffer(
    data: &SharedMemoryMapping,
    output_sample_rate: u32,
) -> DecoderErrorOr<DecodedAudioSamples> {
    if data.len() as u64 > MAXIMUM_AUDIO_DATA_BYTES {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "The audio data is too large to decode",
        ));
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(data.len()).is_err() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Unable to allocate storage for the audio data",
        ));
    }
    // SAFETY: The vector has room for the readable bytes of the mapping, which it does not overlap.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), bytes.as_mut_ptr(), data.len());
        bytes.set_len(data.len());
    }
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_owned_data(bytes);
    let decoded = decode_entire_audio_stream(&stream, Some(output_sample_rate), MAX_DECODED_AUDIO_BYTE_COUNT)?;
    if decoded.channels.is_empty() || decoded.channels[0].is_empty() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "The stream decoded to no audio",
        ));
    }

    let frame_count = decoded.channels[0].len();
    let byte_count = frame_count
        .checked_mul(decoded.channels.len())
        .and_then(|byte_count| byte_count.checked_mul(size_of::<f32>()));
    let Some(byte_count) = byte_count else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Decoded audio is too large to share",
        ));
    };
    let (planar_samples, planar_samples_mapping) =
        create_and_map_shared_buffer(byte_count, "Unable to allocate shared sample storage")?;
    assert!(planar_samples_mapping.len() >= byte_count);

    let sample_rate = decoded.sample_specification.sample_rate();
    let channel_count = decoded.channels.len() as u32;
    let mut destination = planar_samples_mapping.as_mut_ptr().cast::<f32>();
    for channel in decoded.channels {
        assert!(channel.len() == frame_count);
        // SAFETY: The mapping holds frame_count samples for each channel in turn, and cannot overlap the local channel.
        unsafe {
            std::ptr::copy_nonoverlapping(channel.as_ptr(), destination, frame_count);
            destination = destination.add(frame_count);
        }
    }
    Ok(DecodedAudioSamples {
        sample_rate,
        channel_count,
        frame_count: frame_count as u64,
        planar_samples,
    })
}

fn create_and_map_shared_buffer(
    byte_count: usize,
    allocation_failure_description: &'static str,
) -> DecoderErrorOr<(AnonymousBuffer, WritableSharedMemoryMapping)> {
    let buffer = AnonymousBuffer::create(byte_count);
    let mapping = buffer.as_ref().ok().and_then(|buffer| buffer.map_read_write().ok());
    let (Ok(buffer), Some(mapping)) = (buffer, mapping) else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            allocation_failure_description,
        ));
    };
    Ok((buffer, mapping))
}

impl media_server::Handler for Rc<ConnectionFromClient> {
    fn connect_new_client(
        &mut self,
        _: messages::ConnectNewClient,
    ) -> Result<messages::ConnectNewClientResponse, Misbehavior> {
        if self.role != Role::Controller {
            return Err(Misbehavior("Only the controller may connect a new media client"));
        }

        let connection = match ConnectionFromClient::create_renderer_connection(&self.event_loop, self.process_hooks) {
            Ok(connection) => connection,
            Err(error) => {
                ak::dbgln!("Failed to connect a media client: {}", error);
                return Ok(messages::ConnectNewClientResponse {
                    handle: None,
                    client_id: -1,
                });
            }
        };
        Ok(messages::ConnectNewClientResponse {
            handle: Some(connection.handle),
            client_id: connection.client_id,
        })
    }

    fn audio_server_connection_ready(
        &mut self,
        message: messages::AudioServerConnectionReady,
    ) -> Result<(), Misbehavior> {
        if self.role != Role::Controller {
            return Err(Misbehavior("Only the controller may connect an audio server"));
        }
        let callback = self.take_transport_request(message.request_id, RequestedServer::AudioServer);
        let Some(callback) = callback else {
            return Err(Misbehavior("An audio server connection answered no request"));
        };
        let Some(handle) = message.handle else {
            callback(Err(Error::from_string_literal(
                "The Browser did not connect an audio server",
            )));
            return Ok(());
        };
        callback(Transport::from_handle(handle.0).map_err(Error::from));
        Ok(())
    }

    fn video_decoder_server_connection_ready(
        &mut self,
        message: messages::VideoDecoderServerConnectionReady,
    ) -> Result<(), Misbehavior> {
        if self.role != Role::Controller {
            return Err(Misbehavior("Only the controller may connect a video decoder server"));
        }
        let callback = self.take_transport_request(message.request_id, RequestedServer::VideoDecoderServer);
        let Some(callback) = callback else {
            return Err(Misbehavior("A video decoder server connection answered no request"));
        };
        let Some(handle) = message.handle else {
            callback(Err(Error::from_string_literal(
                "The Browser did not connect a video decoder server",
            )));
            return Ok(());
        };
        callback(Transport::from_handle(handle.0).map_err(Error::from));
        Ok(())
    }

    fn connect_video_presentation_channel(
        &mut self,
        message: messages::ConnectVideoPresentationChannel,
    ) -> Result<(), Misbehavior> {
        if self.role != Role::Controller {
            return Err(Misbehavior(
                "Only the controller may connect a video presentation channel",
            ));
        }

        let renderer = find_connection(message.client_id).filter(|renderer| renderer.role == Role::Renderer);
        let Some(renderer) = renderer else {
            ak::dbgln!(
                "MediaServer: No renderer connection {} to take a video presentation channel",
                message.client_id
            );
            return Ok(());
        };
        renderer.install_video_presentation_channel(message.handle);
        Ok(())
    }

    fn request_file_media_support(&mut self, message: messages::RequestFileMediaSupport) -> Result<(), Misbehavior> {
        let connection = self.connection.clone();
        let main_thread_event_loop = self.event_loop.clone();
        let request_id = message.request_id;
        let r#type = message.r#type.into_string().unwrap_or_default();
        let subtype = message.subtype.into_string().unwrap_or_default();
        let codecs_parameter = message
            .codecs_parameter
            .map(|codecs_parameter| codecs_parameter.into_string().unwrap_or_default());
        std::thread::Builder::new()
            .name("MediaSupport".to_owned())
            .spawn(move || {
                let info = file_media_support_for(r#type, subtype, codecs_parameter);
                main_thread_event_loop.deferred_invoke(move || {
                    if connection.is_open() {
                        let _ = connection.post(client_messages::FileMediaSupportReported { request_id, info });
                    }
                });
            })
            .unwrap();
        Ok(())
    }

    fn request_decoder_capabilities(
        &mut self,
        message: messages::RequestDecoderCapabilities,
    ) -> Result<(), Misbehavior> {
        let connection = self.connection.clone();
        let main_thread_event_loop = self.event_loop.clone();
        let request_id = message.request_id;
        let codecs_parameter = message.codecs_parameter.into_string().unwrap_or_default();
        std::thread::Builder::new()
            .name("Capabilities".to_owned())
            .spawn(move || {
                let capabilities = decoder_capabilities_for_codecs(&codecs_parameter);
                main_thread_event_loop.deferred_invoke(move || {
                    if connection.is_open() {
                        let _ = connection.post(client_messages::DecoderCapabilitiesReported {
                            request_id,
                            capabilities,
                        });
                    }
                });
            })
            .unwrap();
        Ok(())
    }

    fn decode_audio_data(&mut self, message: messages::DecodeAudioData) -> Result<(), Misbehavior> {
        self.verify_renderer_role()?;
        let data = message
            .data
            .shared_memory
            .is_some()
            .then(|| message.data.map_read_only().ok())
            .flatten();
        let Some(data) = data.filter(|_| message.output_sample_rate != 0) else {
            return Err(Misbehavior("Invalid audio data decode request"));
        };

        let connection = self.connection.clone();
        let main_thread_event_loop = self.event_loop.clone();
        let request_id = message.request_id;
        let output_sample_rate = message.output_sample_rate;
        let submitted = self.thread_pool_work_limit.submit(Box::new(move || {
            let result = decode_audio_data_to_shared_buffer(&data, output_sample_rate);
            drop(data);
            main_thread_event_loop.deferred_invoke(move || {
                if !connection.is_open() {
                    return;
                }
                let decoded = match result {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        let _ = connection.post(client_messages::AudioDataDecodeFailed { request_id, error });
                        return;
                    }
                };
                let _ = connection.post(client_messages::AudioDataDecoded {
                    request_id,
                    sample_rate: decoded.sample_rate,
                    channel_count: decoded.channel_count,
                    frame_count: decoded.frame_count,
                    planar_samples: decoded.planar_samples,
                });
            });
        }));
        if !submitted {
            let _ = self.connection.post(client_messages::AudioDataDecodeFailed {
                request_id,
                error: DecoderError::with_description(DecoderErrorCategory::Unknown, "Unable to start decoding"),
            });
        }
        Ok(())
    }

    fn create_media_stream(&mut self, message: messages::CreateMediaStream) -> Result<(), Misbehavior> {
        self.verify_renderer_role()?;
        let stream_id = message.stream_id;
        if self.media_streams.borrow().contains_key(&stream_id) {
            return Err(Misbehavior("Duplicate media stream ID"));
        }
        let stream = IncrementallyPopulatedStream::create_empty();
        let connection = self.connection.clone();
        stream.set_data_request_callback(
            self.event_loop.clone(),
            Some(Box::new(move |offset| {
                let _ = connection.post(client_messages::MediaStreamDataRequested { stream_id, offset });
            })),
        );
        self.media_streams.borrow_mut().insert(stream_id, stream);
        Ok(())
    }

    fn destroy_media_stream(&mut self, message: messages::DestroyMediaStream) -> Result<(), Misbehavior> {
        let stream = self.media_streams.borrow_mut().remove(&message.stream_id);
        let Some(stream) = stream else {
            return Ok(());
        };
        stream.set_data_request_callback(self.event_loop.clone(), None);
        stream.make_missing_data_permanently_unavailable();
        Ok(())
    }

    fn add_media_stream_chunk(&mut self, message: messages::AddMediaStreamChunk) -> Result<(), Misbehavior> {
        if let Some(stream) = self.find_media_stream(message.stream_id) {
            stream.add_chunk_at(message.offset, &message.data);
        }
        Ok(())
    }

    fn set_media_stream_expected_size(
        &mut self,
        message: messages::SetMediaStreamExpectedSize,
    ) -> Result<(), Misbehavior> {
        if let Some(stream) = self.find_media_stream(message.stream_id) {
            stream.set_expected_size(message.size);
        }
        Ok(())
    }

    fn close_media_stream(&mut self, message: messages::CloseMediaStream) -> Result<(), Misbehavior> {
        if let Some(stream) = self.find_media_stream(message.stream_id) {
            stream.close();
        }
        Ok(())
    }

    fn set_media_stream_may_idle(&mut self, message: messages::SetMediaStreamMayIdle) -> Result<(), Misbehavior> {
        if let Some(stream) = self.find_media_stream(message.stream_id) {
            stream.set_may_idle(message.may_idle);
        }
        Ok(())
    }

    fn create_playback_session(&mut self, message: messages::CreatePlaybackSession) -> Result<(), Misbehavior> {
        self.verify_renderer_role()?;
        if self.playback_sessions.borrow().contains_key(&message.session_id) {
            return Err(Misbehavior("Duplicate playback session ID"));
        }
        let session = PlaybackSession::create(
            self.connection.clone(),
            self.event_loop.clone(),
            message.session_id,
            message.audio_group,
            message.mode,
            self.process_hooks.create_audio_output_factory,
        );
        self.playback_sessions.borrow_mut().insert(message.session_id, session);
        Ok(())
    }

    fn destroy_playback_session(&mut self, message: messages::DestroyPlaybackSession) -> Result<(), Misbehavior> {
        let session = self.playback_sessions.borrow_mut().remove(&message.session_id);
        drop(session);
        Ok(())
    }

    fn add_media_stream_source(&mut self, message: messages::AddMediaStreamSource) -> Result<(), Misbehavior> {
        let session = self.find_playback_session(message.session_id);
        let stream = self.find_media_stream(message.stream_id);
        let (Some(session), Some(stream)) = (session, stream) else {
            return Ok(());
        };
        let stream: Arc<dyn MediaStream> = stream;
        session.add_media_stream_source(message.stream_id, &stream);
        Ok(())
    }

    fn start_playback(&mut self, message: messages::StartPlayback) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.start(message.seek_request_id);
        }
        Ok(())
    }

    fn play(&mut self, message: messages::Play) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().play();
        }
        Ok(())
    }

    fn pause(&mut self, message: messages::Pause) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().pause();
        }
        Ok(())
    }

    fn seek(&mut self, message: messages::Seek) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.seek(message.seek_request_id, message.timestamp, message.mode);
        }
        Ok(())
    }

    fn set_volume(&mut self, message: messages::SetVolume) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().set_volume(message.volume);
        }
        Ok(())
    }

    fn set_playback_session_reports_debug_info(
        &mut self,
        message: messages::SetPlaybackSessionReportsDebugInfo,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.set_reports_debug_info(message.reports);
        }
        Ok(())
    }

    fn set_playback_rate(&mut self, message: messages::SetPlaybackRate) -> Result<(), Misbehavior> {
        if !message.rate.is_finite() || message.rate < 0.0 {
            return Err(Misbehavior("Invalid playback rate"));
        }
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().set_playback_rate(message.rate);
        }
        Ok(())
    }

    fn set_audio_group(&mut self, message: messages::SetAudioGroup) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.set_audio_group(message.audio_group);
        }
        Ok(())
    }

    fn set_duration(&mut self, message: messages::SetDuration) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().set_duration(message.duration);
        }
        Ok(())
    }

    fn set_live_seekable_range(&mut self, message: messages::SetLiveSeekableRange) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.manager().set_live_seekable_range(message.range);
        }
        Ok(())
    }

    fn set_audio_track_enabled(&mut self, message: messages::SetAudioTrackEnabled) -> Result<(), Misbehavior> {
        let Some(session) = self.find_playback_session(message.session_id) else {
            return Ok(());
        };
        session.set_audio_track_enabled(
            message.seek_request_id,
            &message.track,
            message.enabled,
            message.resume_ended_playback,
        );
        Ok(())
    }

    fn reserve_video_sink(&mut self, message: messages::ReserveVideoSink) -> Result<(), Misbehavior> {
        let Some(session) = self.find_playback_session(message.session_id) else {
            return Ok(());
        };
        session.reserve_video_sink(
            message.seek_request_id,
            &message.track,
            message.handle,
            message.resume_ended_playback,
        );
        if let Some(channel) = self.video_presentation_connection.borrow_mut().as_mut() {
            channel.connection.retry_pending_video_edges();
        }
        Ok(())
    }

    fn disable_video_sink(&mut self, message: messages::DisableVideoSink) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.disable_video_sink(message.seek_request_id, message.handle);
        }
        Ok(())
    }

    fn set_video_sink_ticking(&mut self, message: messages::SetVideoSinkTicking) -> Result<(), Misbehavior> {
        if self.find_playback_session(message.session_id).is_some() {
            PlaybackManager::set_video_sink_ticking(message.handle, message.ticking);
        }
        Ok(())
    }

    fn add_live_audio_source(&mut self, message: messages::AddLiveAudioSource) -> Result<(), Misbehavior> {
        if message.sample_rate == 0
            || message.sample_rate > MAXIMUM_LIVE_AUDIO_SAMPLE_RATE
            || message.channel_count == 0
            || message.channel_count > 2
        {
            return Err(Misbehavior("Invalid live audio format"));
        }
        let Some(session) = self.find_playback_session(message.session_id) else {
            return Ok(());
        };
        let channel_map = if message.channel_count == 1 {
            ChannelMap::mono()
        } else {
            ChannelMap::stereo()
        };
        session.add_live_audio_source(
            message.source_id,
            SampleSpecification::new(message.sample_rate, channel_map),
            message.label,
        )
    }

    fn add_live_video_source(&mut self, message: messages::AddLiveVideoSource) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.add_live_video_source(message.source_id, message.label)?;
        }
        Ok(())
    }

    fn add_to_live_audio_source(&mut self, message: messages::AddToLiveAudioSource) -> Result<(), Misbehavior> {
        if message.interleaved_samples.len() > MAXIMUM_LIVE_AUDIO_BYTES_PER_MESSAGE {
            return Err(Misbehavior("Oversized live audio"));
        }
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.add_to_live_audio_source(message.source_id, message.captured_at, &message.interleaved_samples);
        }
        Ok(())
    }

    fn add_to_live_video_source(&mut self, message: messages::AddToLiveVideoSource) -> Result<(), Misbehavior> {
        // Raw video is only made in the media server, for a disabled track.
        if !ALL_CODEC_IDS.contains(&message.codec_id)
            || track_type_from_codec_id(message.codec_id) != TrackType::Video
            || message.codec_id == CodecID::RawYUV
        {
            return Err(Misbehavior("Invalid live video codec"));
        }
        if message.data.is_empty() || message.data.len() > MAXIMUM_LIVE_VIDEO_FRAME_BYTES {
            return Err(Misbehavior("Invalid live video frame size"));
        }
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.add_to_live_video_source(
                message.source_id,
                message.codec_id,
                message.is_keyframe,
                message.captured_at,
                message.data,
            );
        }
        Ok(())
    }

    fn end_live_source(&mut self, message: messages::EndLiveSource) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.end_live_source(message.source_id);
        }
        Ok(())
    }

    fn set_live_source_enabled(&mut self, message: messages::SetLiveSourceEnabled) -> Result<(), Misbehavior> {
        if let Some(size) = message.picture_size
            && (size.is_empty() || video_frame_exceeds_limits(size.width() as u64, size.height() as u64))
        {
            return Err(Misbehavior("Invalid live source picture size"));
        }
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.set_live_source_enabled(message.source_id, message.enabled, message.picture_size);
        }
        Ok(())
    }

    fn remove_live_source(&mut self, message: messages::RemoveLiveSource) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.remove_live_source(message.seek_request_id, message.source_id);
        }
        Ok(())
    }

    fn create_source_buffer(&mut self, message: messages::CreateSourceBuffer) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.create_source_buffer(message.source_buffer_id)?;
        }
        Ok(())
    }

    fn destroy_source_buffer(&mut self, message: messages::DestroySourceBuffer) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.destroy_source_buffer(message.source_buffer_id);
        }
        Ok(())
    }

    fn remove_source_buffer_media_source(
        &mut self,
        message: messages::RemoveSourceBufferMediaSource,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.remove_source_buffer_media_source(message.seek_request_id, message.source_buffer_id);
        }
        Ok(())
    }

    fn set_source_buffer_content_type(
        &mut self,
        message: messages::SetSourceBufferContentType,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.set_source_buffer_content_type(message.source_buffer_id, message.subtype.as_str().unwrap_or(""))?;
        }
        Ok(())
    }

    fn add_to_source_buffer_input(&mut self, message: messages::AddToSourceBufferInput) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.add_to_source_buffer_input(message.source_buffer_id, &message.data);
        }
        Ok(())
    }

    fn run_source_buffer_append(&mut self, message: messages::RunSourceBufferAppend) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_append(message.source_buffer_id, message.append_generation)?;
        }
        Ok(())
    }

    fn reset_source_buffer_parser(&mut self, message: messages::ResetSourceBufferParser) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::ResetParserState(commands::ResetParserState),
            );
        }
        Ok(())
    }

    fn remove_source_buffer_coded_frames(
        &mut self,
        message: messages::RemoveSourceBufferCodedFrames,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.remove_source_buffer_coded_frames(message.source_buffer_id, message.start, message.end);
        }
        Ok(())
    }

    fn run_source_buffer_coded_frame_eviction(
        &mut self,
        message: messages::RunSourceBufferCodedFrameEviction,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_coded_frame_eviction(message.source_buffer_id, message.new_data_size as usize);
        }
        Ok(())
    }

    fn run_source_buffer_coded_frame_eviction_synchronously(
        &mut self,
        message: messages::RunSourceBufferCodedFrameEvictionSynchronously,
    ) -> Result<messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse, Misbehavior> {
        let Some(session) = self.find_playback_session(message.session_id) else {
            return Ok(messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse { state: None });
        };
        session.run_source_buffer_coded_frame_eviction(message.source_buffer_id, message.new_data_size as usize);
        Ok(messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse {
            state: session.source_buffer_published_state(message.source_buffer_id),
        })
    }

    fn set_source_buffer_mode(&mut self, message: messages::SetSourceBufferMode) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetMode(commands::SetMode { mode: message.mode }),
            );
        }
        Ok(())
    }

    fn set_source_buffer_timestamp_offset(
        &mut self,
        message: messages::SetSourceBufferTimestampOffset,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetTimestampOffset(commands::SetTimestampOffset {
                    timestamp_offset: message.timestamp_offset,
                }),
            );
        }
        Ok(())
    }

    fn set_source_buffer_append_window(
        &mut self,
        message: messages::SetSourceBufferAppendWindow,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetAppendWindow(commands::SetAppendWindow {
                    start: message.start,
                    end: message.end,
                }),
            );
        }
        Ok(())
    }

    fn set_source_buffer_generate_timestamps_flag(
        &mut self,
        message: messages::SetSourceBufferGenerateTimestampsFlag,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetGenerateTimestampsFlag(commands::SetGenerateTimestampsFlag { flag: message.flag }),
            );
        }
        Ok(())
    }

    fn set_source_buffer_pending_initialization_segment_for_change_type_flag(
        &mut self,
        message: messages::SetSourceBufferPendingInitializationSegmentForChangeTypeFlag,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetPendingInitializationSegmentForChangeTypeFlag(
                    commands::SetPendingInitializationSegmentForChangeTypeFlag { flag: message.flag },
                ),
            );
        }
        Ok(())
    }

    fn set_source_buffer_reached_end_of_stream(
        &mut self,
        message: messages::SetSourceBufferReachedEndOfStream,
    ) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.run_source_buffer_command(
                message.source_buffer_id,
                Command::SetReachedEndOfStream(commands::SetReachedEndOfStream {
                    reached: message.reached,
                }),
            );
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
