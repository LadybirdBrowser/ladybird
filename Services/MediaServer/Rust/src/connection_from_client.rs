/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_encoder::AudioEncoder;
use crate::decode_audio_stream::decode_entire_audio_stream;
use crate::decoders::raw_yuv::RawYUVFormat;
use crate::decoders::registry::decoder_capabilities;
use crate::ipc_types::media_client::messages as client_messages;
use crate::ipc_types::media_server::{self, messages};
use crate::ipc_types::{media_client, media_server as media_server_endpoint};
use crate::live_audio_source::LiveAudioSource;
use crate::live_picture_source::LivePictureSource;
use crate::media_source_extensions::source_buffer_processor::{Command, commands};
use crate::media_support::{file_media_support, trim_whitespace};
use crate::playback_manager::{PlaybackManager, PlaybackManagerVideoEdgeRegistry};
use crate::playback_session::PlaybackSession;
use crate::query_workers::query_workers;
use crate::sinks::audio_output_factory::AudioOutputFactory;
use crate::thread_pool;
use crate::video_encoder::VideoEncoder;
use crate::video_presentation::video_presentation_server_connection::VideoPresentationServerConnection;
use ak::error::ErrorOr;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libaudio_rust::output_session::OutputSession;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping, WritableSharedMemoryMapping};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot, TransportHandle};
use libmedia_rust::codec_id::{ALL_CODEC_IDS, CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::parse_codec_parameters_string;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::limits::{
    MAX_DECODED_AUDIO_BYTE_COUNT, MAX_DEMUXED_VIDEO_FRAME_COUNT, MAXIMUM_MEDIA_DATA_BYTES, video_frame_exceeds_limits,
};
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::media_support::{MediaSupportInfo, MimeTypeView};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_frame_metadata::{VideoFrameMetadata, frame_plane_layout};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub type ClientConnection = Connection<media_server_endpoint::Endpoint, media_client::Endpoint>;
type ClientDispatcherSlot = DispatcherSlot<media_server_endpoint::Endpoint, media_client::Endpoint>;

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

// A renderer's connection, which the controller brokers. The server serves its renderers, so it exits when the last
// one goes away.
pub struct ConnectionFromClient {
    next_video_presentation_channel_id: Cell<u64>,
    video_presentation_connection: RefCell<Option<VideoPresentationChannel>>,
    media_streams: RefCell<HashMap<u64, Arc<IncrementallyPopulatedStream>>>,
    playback_sessions: RefCell<HashMap<u64, Rc<PlaybackSession>>>,
    audio_encoders: RefCell<HashMap<u64, Rc<AudioEncoder>>>,
    audio_sources: RefCell<HashMap<u64, LiveAudioSource>>,
    picture_sources: RefCell<HashMap<u64, Rc<LivePictureSource>>>,
    video_encoders: RefCell<HashMap<u64, Rc<VideoEncoder>>>,

    thread_pool_work_limit: thread_pool::WorkLimit,

    dispatcher: ClientDispatcherSlot,
    connection: Arc<ClientConnection>,
    event_loop: EventLoopHandle,
    process_hooks: ProcessHooks,
    client_id: i32,
    weak_self: LoopBoundWeak<ConnectionFromClient>,
}

pub(crate) struct RendererConnection {
    pub(crate) handle: TransportHandle,
    pub(crate) client_id: i32,
}

struct DecodedAudioSamples {
    sample_rate: u32,
    channel_count: u32,
    frame_count: u64,
    planar_samples: AnonymousBuffer,
}

// The data of the frames is in their order in the buffer.
struct DemuxedVideoFrames {
    codec_id: CodecID,
    frame_sizes: Vec<u64>,
    frame_durations: Vec<Duration>,
    frame_keyframe_flags: Vec<bool>,
    frame_data: AnonymousBuffer,
}

const MAXIMUM_AUDIO_SOURCES_PER_CLIENT: usize = 256;
const MAXIMUM_AUDIO_ENCODERS_PER_CLIENT: usize = 64;
const MAXIMUM_LIVE_VIDEO_FRAME_BYTES: usize = 32 * 1024 * 1024;

// The audio decodes and video frame demuxes that a client may have queued or running at once.
const MAXIMUM_THREAD_POOL_WORK_PER_CLIENT: usize = 64;

const MAXIMUM_PLAYBACK_SESSIONS_PER_CLIENT: usize = 1024;
const MAXIMUM_MEDIA_STREAMS_PER_CLIENT: usize = 1024;
const MAXIMUM_PICTURE_SOURCES_PER_CLIENT: usize = 256;
const MAXIMUM_VIDEO_ENCODERS_PER_CLIENT: usize = 64;

impl ConnectionFromClient {
    // The messages of the connection are dispatched on the event loop, whose thread this must be.
    pub fn create(
        transport: Transport,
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
                thread_pool_work_limit: thread_pool::WorkLimit::new(MAXIMUM_THREAD_POOL_WORK_PER_CLIENT),
                playback_sessions: RefCell::new(HashMap::new()),
                audio_encoders: RefCell::default(),
                audio_sources: RefCell::new(HashMap::new()),
                picture_sources: RefCell::new(HashMap::new()),
                video_encoders: RefCell::new(HashMap::new()),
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

    pub fn is_open(&self) -> bool {
        self.connection.is_open()
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = Rc::clone(self);
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn refuse_audio_encoder(&self, encoder_id: u64) {
        let _ = self
            .connection
            .post(client_messages::AudioEncoderRefused { encoder_id });
    }

    pub(crate) fn audio_encoder_failed(&self, encoder_id: u64) {
        self.audio_encoders.borrow_mut().remove(&encoder_id);
        self.refuse_audio_encoder(encoder_id);
    }

    fn die(&self) {
        self.video_encoders.borrow_mut().clear();
        self.audio_encoders.borrow_mut().clear();
        self.audio_sources.borrow_mut().clear();
        self.picture_sources.borrow_mut().clear();
        let connection = CONNECTIONS.with_borrow_mut(|connections| connections.remove(&self.client_id));
        // A renderer can be connected while the previous one is going away, and the server must stay up for it.
        let a_renderer_remains = CONNECTIONS.with_borrow(|connections| !connections.is_empty());
        if !a_renderer_remains {
            (self.process_hooks.terminate_immediately)(0);
        }
        drop(connection);
    }

    pub(crate) fn create_renderer_connection(
        event_loop: &EventLoopHandle,
        process_hooks: ProcessHooks,
    ) -> ErrorOr<RendererConnection> {
        let (local_transport, remote_handle) = Transport::create_paired()?;
        let handle = TransportHandle(remote_handle);

        // The static connection map owns this connection until its peer disconnects.
        let client = ConnectionFromClient::create(local_transport, event_loop.clone(), process_hooks);

        Ok(RendererConnection {
            handle,
            client_id: client.client_id,
        })
    }

    pub(crate) fn install_video_presentation_channel(&self, handle: TransportHandle) {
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
        combined_capabilities.intersect_with(codec_capabilities);
    }
    combined_capabilities
}

fn decode_audio_data_to_shared_buffer(
    data: &SharedMemoryMapping,
    output_sample_rate: u32,
) -> DecoderErrorOr<DecodedAudioSamples> {
    let bytes = copy_out_of_shared_memory(
        data,
        "The audio data is too large to decode",
        "Unable to allocate storage for the audio data",
    )?;
    if bytes.is_empty() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "The audio data is empty",
        ));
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

fn copy_out_of_shared_memory(
    data: &SharedMemoryMapping,
    too_large_description: &'static str,
    allocation_failure_description: &'static str,
) -> DecoderErrorOr<Vec<u8>> {
    if data.len() as u64 > MAXIMUM_MEDIA_DATA_BYTES {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            too_large_description,
        ));
    }
    data.try_to_vec()
        .map_err(|_| DecoderError::with_description(DecoderErrorCategory::Memory, allocation_failure_description))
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

// The coded frames of the first video track of the media, as many as a renderer is given at once.
fn demux_video_frames_to_shared_buffer(media: &SharedMemoryMapping) -> DecoderErrorOr<DemuxedVideoFrames> {
    let bytes = copy_out_of_shared_memory(
        media,
        "The media is too large to demux",
        "Unable to allocate storage for the media",
    )?;
    if bytes.is_empty() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "The media is empty",
        ));
    }
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_owned_data(bytes);
    let demuxer = create_demuxer(&stream)?;
    let Some(track) = demuxer.get_tracks_for_type(TrackType::Video)?.into_iter().next() else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Invalid,
            "The media has no video track",
        ));
    };
    let mut reader = demuxer.create_context_for_track(&track)?;

    let mut frames = Vec::new();
    while frames.len() < MAX_DEMUXED_VIDEO_FRAME_COUNT {
        match reader.get_next_sample_for_track() {
            Ok(frame) => {
                libmedia_rust::decoder_try_alloc!(frames.try_reserve(1));
                frames.push(frame);
            }
            Err(error) if error.category() == DecoderErrorCategory::EndOfStream => break,
            Err(error) => return Err(error),
        }
    }
    let Some(first_frame) = frames.first() else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "The video track has no frames",
        ));
    };
    let codec_id = first_frame.codec_id();

    let byte_count = frames
        .iter()
        .try_fold(0u64, |byte_count, frame| {
            byte_count.checked_add(frame.data().len() as u64)
        })
        .filter(|byte_count| *byte_count <= MAXIMUM_MEDIA_DATA_BYTES)
        .and_then(|byte_count| usize::try_from(byte_count).ok());
    let Some(byte_count) = byte_count else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "The video frames are too large to share",
        ));
    };
    let (frame_data, frame_data_mapping) =
        create_and_map_shared_buffer(byte_count, "Unable to allocate shared frame storage")?;

    let mut offset = 0usize;
    for frame in &frames {
        if frame_data_mapping.copy_from(offset, frame.data()).is_err() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Memory,
                "Unable to share the video frames",
            ));
        }
        offset = offset.saturating_add(frame.data().len());
    }
    Ok(DemuxedVideoFrames {
        codec_id,
        frame_sizes: try_collect(frames.iter().map(|frame| frame.data().len() as u64))?,
        frame_durations: try_collect(frames.iter().map(|frame| frame.duration()))?,
        frame_keyframe_flags: try_collect(frames.iter().map(|frame| frame.is_keyframe()))?,
        frame_data,
    })
}

fn try_collect<T>(values: impl ExactSizeIterator<Item = T>) -> DecoderErrorOr<Vec<T>> {
    let mut collected = Vec::new();
    libmedia_rust::decoder_try_alloc!(collected.try_reserve_exact(values.len()));
    collected.extend(values);
    Ok(collected)
}

fn live_audio_format(sample_rate: u32, channel_count: u8) -> Result<SampleSpecification, Misbehavior> {
    if audio_sample_rate_is_outside_limits(u64::from(sample_rate)) {
        return Err(Misbehavior("Invalid live audio sample rate"));
    }
    let channels = match channel_count {
        1 => ChannelMap::mono(),
        2 => ChannelMap::stereo(),
        _ => return Err(Misbehavior("Invalid live audio channel count")),
    };
    Ok(SampleSpecification::new(sample_rate, channels))
}

fn live_picture_buffer(metadata: &VideoFrameMetadata, pixels: AnonymousBuffer) -> Result<AnonymousBuffer, Misbehavior> {
    // Metadata that no frame could have fails to decode. A live picture has no alpha.
    if metadata.alpha_type.is_some() {
        return Err(Misbehavior("Live video picture with alpha"));
    }
    let Ok(layout) = frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, false) else {
        return Err(Misbehavior("Live video picture without a plane layout"));
    };
    let Some((buffer_size, shared_memory)) = pixels.shared_memory else {
        return Err(Misbehavior("Live video picture without a buffer"));
    };
    if buffer_size < layout.total_byte_count as u64 {
        return Err(Misbehavior("Live video picture larger than its buffer"));
    }

    // Map only the planes, even if the renderer lent a larger buffer.
    Ok(AnonymousBuffer {
        shared_memory: Some((layout.total_byte_count as u64, shared_memory)),
    })
}

fn map_live_picture(
    metadata: &VideoFrameMetadata,
    buffer: AnonymousBuffer,
) -> Result<(RawYUVFormat, SharedMemoryMapping), Misbehavior> {
    // Mapping also checks the size and seals the buffer against shrinking, so the renderer can't make the copy fault.
    let mapping = buffer
        .map_read_only()
        .map_err(|_| Misbehavior("Invalid live video picture buffer"))?;
    let format = RawYUVFormat {
        size: metadata.size,
        bit_depth: metadata.bit_depth,
        subsampling: metadata.subsampling,
        cicp: metadata.color_metadata.cicp,
    };
    Ok((format, mapping))
}

impl media_server::Handler for Rc<ConnectionFromClient> {
    fn request_file_media_support(&mut self, message: messages::RequestFileMediaSupport) -> Result<(), Misbehavior> {
        let connection = self.connection.clone();
        let main_thread_event_loop = self.event_loop.clone();
        let request_id = message.request_id;
        let r#type = message.r#type.into_string().unwrap_or_default();
        let subtype = message.subtype.into_string().unwrap_or_default();
        let codecs_parameter = message
            .codecs_parameter
            .map(|codecs_parameter| codecs_parameter.into_string().unwrap_or_default());
        let is_wanted = Box::new({
            let connection = connection.clone();
            move || connection.is_open()
        });
        let submitted = query_workers().submit(
            is_wanted,
            Box::new(move || {
                let info = file_media_support_for(r#type, subtype, codecs_parameter);
                main_thread_event_loop.deferred_invoke(move || {
                    if connection.is_open() {
                        let _ = connection.post(client_messages::FileMediaSupportReported { request_id, info });
                    }
                });
            }),
        );
        if submitted.is_err() {
            let _ = self.connection.post(client_messages::FileMediaSupportReported {
                request_id,
                info: MediaSupportInfo::default(),
            });
        }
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
        let is_wanted = Box::new({
            let connection = connection.clone();
            move || connection.is_open()
        });
        let submitted = query_workers().submit(
            is_wanted,
            Box::new(move || {
                let capabilities = decoder_capabilities_for_codecs(&codecs_parameter);
                main_thread_event_loop.deferred_invoke(move || {
                    if connection.is_open() {
                        let _ = connection.post(client_messages::DecoderCapabilitiesReported {
                            request_id,
                            capabilities,
                        });
                    }
                });
            }),
        );
        if submitted.is_err() {
            let _ = self.connection.post(client_messages::DecoderCapabilitiesReported {
                request_id,
                capabilities: None,
            });
        }
        Ok(())
    }

    fn decode_audio_data(&mut self, message: messages::DecodeAudioData) -> Result<(), Misbehavior> {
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

    fn demux_video_frames(&mut self, message: messages::DemuxVideoFrames) -> Result<(), Misbehavior> {
        let media = message
            .media
            .shared_memory
            .is_some()
            .then(|| message.media.map_read_only().ok())
            .flatten();
        let Some(media) = media else {
            return Err(Misbehavior("Invalid video frame demux request"));
        };

        let connection = self.connection.clone();
        let main_thread_event_loop = self.event_loop.clone();
        let request_id = message.request_id;
        let post_reply = move |connection: &ClientConnection, frames: Option<DemuxedVideoFrames>| {
            let reply = match frames {
                Some(frames) => client_messages::VideoFramesDemuxed {
                    request_id,
                    codec_id: frames.codec_id,
                    frame_sizes: frames.frame_sizes,
                    frame_durations: frames.frame_durations,
                    frame_keyframe_flags: frames.frame_keyframe_flags,
                    frame_data: frames.frame_data,
                },
                None => client_messages::VideoFramesDemuxed {
                    request_id,
                    codec_id: CodecID::Unknown,
                    frame_sizes: Vec::new(),
                    frame_durations: Vec::new(),
                    frame_keyframe_flags: Vec::new(),
                    frame_data: AnonymousBuffer::empty(),
                },
            };
            let _ = connection.post(reply);
        };
        let submitted = self.thread_pool_work_limit.submit(Box::new(move || {
            let frames = demux_video_frames_to_shared_buffer(&media).ok();
            drop(media);
            main_thread_event_loop.deferred_invoke(move || {
                if connection.is_open() {
                    post_reply(&connection, frames);
                }
            });
        }));
        if !submitted {
            post_reply(&self.connection, None);
        }
        Ok(())
    }

    fn create_media_stream(&mut self, message: messages::CreateMediaStream) -> Result<(), Misbehavior> {
        let stream_id = message.stream_id;
        if self.media_streams.borrow().contains_key(&stream_id) {
            return Err(Misbehavior("Duplicate media stream ID"));
        }
        // A source added for the stream fails instead.
        if self.media_streams.borrow().len() >= MAXIMUM_MEDIA_STREAMS_PER_CLIENT {
            return Ok(());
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
        if message.data.is_empty() {
            return Err(Misbehavior("Empty media stream chunk"));
        }
        if message.offset.checked_add(message.data.len() as u64).is_none() {
            return Err(Misbehavior("Media stream chunk ends past the largest byte offset"));
        }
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
        if self.playback_sessions.borrow().contains_key(&message.session_id) {
            return Err(Misbehavior("Duplicate playback session ID"));
        }
        if self.playback_sessions.borrow().len() >= MAXIMUM_PLAYBACK_SESSIONS_PER_CLIENT {
            let _ = self.connection.post(client_messages::PlaybackSessionRefused {
                session_id: message.session_id,
                error: DecoderError::with_description(DecoderErrorCategory::Memory, "Too many playback sessions"),
            });
            return Ok(());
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
        let Some(session) = self.find_playback_session(message.session_id) else {
            return Ok(());
        };
        let Some(stream) = self.find_media_stream(message.stream_id) else {
            let _ = self
                .connection
                .post(client_messages::PlaybackSessionMediaStreamSourceFailed {
                    session_id: message.session_id,
                    stream_id: message.stream_id,
                    error: DecoderError::with_description(DecoderErrorCategory::Memory, "Too many media streams"),
                });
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
            message.track_identifier,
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
            message.track_identifier,
            message.handle,
            message.resume_ended_playback,
        )?;
        if let Some(channel) = self.video_presentation_connection.borrow_mut().as_mut() {
            channel.connection.retry_pending_video_edge(message.handle);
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

    fn add_live_video_source(&mut self, message: messages::AddLiveVideoSource) -> Result<(), Misbehavior> {
        if let Some(session) = self.find_playback_session(message.session_id) {
            session.add_live_video_source(message.source_id, message.label)?;
        }
        Ok(())
    }

    fn add_to_live_video_source(&mut self, message: messages::AddToLiveVideoSource) -> Result<(), Misbehavior> {
        // Raw video comes as pictures in shared memory instead.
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

    fn play_live_picture_source(&mut self, message: messages::PlayLivePictureSource) -> Result<(), Misbehavior> {
        let playback = self
            .find_playback_session(message.session_id)
            .and_then(|session| session.live_video_source(message.source_id));
        if let Some(playback) = playback
            && let Some(source) = self.picture_sources.borrow().get(&message.picture_source_id)
        {
            source.add_playback(&playback);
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

    fn create_live_audio_source(&mut self, message: messages::CreateLiveAudioSource) -> Result<(), Misbehavior> {
        let mut sources = self.audio_sources.borrow_mut();
        if sources.contains_key(&message.audio_source_id) {
            return Err(Misbehavior("Duplicate live audio source ID"));
        }
        if sources.len() >= MAXIMUM_AUDIO_SOURCES_PER_CLIENT {
            // Each subscription to an unavailable source receives its own refusal.
            return Ok(());
        }
        sources.insert(message.audio_source_id, LiveAudioSource::default());
        Ok(())
    }

    fn destroy_live_audio_source(&mut self, message: messages::DestroyLiveAudioSource) -> Result<(), Misbehavior> {
        self.audio_sources.borrow_mut().remove(&message.audio_source_id);
        Ok(())
    }

    fn add_samples_to_live_audio_source(
        &mut self,
        message: messages::AddSamplesToLiveAudioSource,
    ) -> Result<(), Misbehavior> {
        let frame_size = usize::from(message.channel_count).wrapping_mul(size_of::<f32>());
        let size = message.interleaved_samples.len();
        if audio_sample_rate_is_outside_limits(u64::from(message.sample_rate))
            || !(1..=32).contains(&message.channel_count)
            || size == 0
            || !size.is_multiple_of(frame_size)
            || size > frame_size.wrapping_mul(message.sample_rate as usize)
            || message.start_time_ns < 0
        {
            return Err(Misbehavior("Invalid live audio block"));
        }
        if let Some(source) = self.audio_sources.borrow_mut().get_mut(&message.audio_source_id) {
            source.add_samples(
                message.captured_at,
                Duration::from_nanoseconds(message.start_time_ns),
                message.sample_rate,
                message.channel_count,
                &message.interleaved_samples,
            );
        }
        let _ = self.connection.post(client_messages::LiveAudioSamplesTaken {
            audio_source_id: message.audio_source_id,
        });
        Ok(())
    }

    fn play_live_audio_source(&mut self, message: messages::PlayLiveAudioSource) -> Result<(), Misbehavior> {
        let format = live_audio_format(message.sample_rate, message.channel_count)?;
        if let Some(session) = self.find_playback_session(message.session_id) {
            let mut sources = self.audio_sources.borrow_mut();
            session.play_live_audio_source(
                message.source_id,
                sources.get_mut(&message.audio_source_id),
                format,
                message.label,
            )?;
        }
        Ok(())
    }

    fn create_live_picture_source(&mut self, message: messages::CreateLivePictureSource) -> Result<(), Misbehavior> {
        let mut sources = self.picture_sources.borrow_mut();
        if sources.contains_key(&message.picture_source_id) {
            return Err(Misbehavior("Duplicate live picture source ID"));
        }
        if sources.len() >= MAXIMUM_PICTURE_SOURCES_PER_CLIENT {
            return Err(Misbehavior("Too many live picture sources"));
        }
        sources.insert(
            message.picture_source_id,
            LivePictureSource::new(self.event_loop.clone()),
        );
        Ok(())
    }

    fn destroy_live_picture_source(&mut self, message: messages::DestroyLivePictureSource) -> Result<(), Misbehavior> {
        self.picture_sources.borrow_mut().remove(&message.picture_source_id);
        Ok(())
    }

    fn add_picture_to_live_picture_source(
        &mut self,
        message: messages::AddPictureToLivePictureSource,
    ) -> Result<(), Misbehavior> {
        let buffer = live_picture_buffer(&message.metadata, message.pixels)?;
        if let Some(source) = self.picture_sources.borrow().get(&message.picture_source_id) {
            let (format, mapping) = map_live_picture(&message.metadata, buffer)?;
            source.add_picture(format, message.captured_at, &mapping);
        }
        // The renderer may reuse its buffer as soon as it gets the answer.
        let _ = self.connection.post(client_messages::LiveVideoPictureTaken {
            picture_id: message.picture_id,
        });
        Ok(())
    }

    fn create_audio_encoder(&mut self, message: messages::CreateAudioEncoder) -> Result<(), Misbehavior> {
        let mut encoders = self.audio_encoders.borrow_mut();
        if encoders.contains_key(&message.encoder_id) {
            return Err(Misbehavior("Duplicate audio encoder ID"));
        }
        if message.codec_id != CodecID::Opus {
            return Err(Misbehavior("Unsupported audio encoder codec"));
        }
        if encoders.len() < MAXIMUM_AUDIO_ENCODERS_PER_CLIENT
            && let Some(source) = self.audio_sources.borrow_mut().get_mut(&message.audio_source_id)
            && let Some(encoder) =
                AudioEncoder::try_create(message.encoder_id, self.connection.clone(), self.weak_self.clone())
        {
            source.add_encoder(&encoder);
            encoders.insert(message.encoder_id, encoder);
        } else {
            self.refuse_audio_encoder(message.encoder_id);
        }
        Ok(())
    }

    fn destroy_audio_encoder(&mut self, message: messages::DestroyAudioEncoder) -> Result<(), Misbehavior> {
        self.audio_encoders.borrow_mut().remove(&message.encoder_id);
        Ok(())
    }

    fn audio_frame_taken(&mut self, message: messages::AudioFrameTaken) -> Result<(), Misbehavior> {
        if let Some(encoder) = self.audio_encoders.borrow().get(&message.encoder_id) {
            encoder.frame_taken();
        }
        Ok(())
    }

    fn create_video_encoder(&mut self, message: messages::CreateVideoEncoder) -> Result<(), Misbehavior> {
        let mut encoders = self.video_encoders.borrow_mut();
        if encoders.contains_key(&message.encoder_id) {
            return Err(Misbehavior("Duplicate video encoder ID"));
        }
        if encoders.len() >= MAXIMUM_VIDEO_ENCODERS_PER_CLIENT {
            return Err(Misbehavior("Too many video encoders"));
        }
        if message.codec_id != CodecID::VP8 {
            return Err(Misbehavior("Unsupported video encoder codec"));
        }
        let sources = self.picture_sources.borrow();
        let source = sources.get(&message.picture_source_id);
        let encoder = VideoEncoder::new(
            message.encoder_id,
            message.codec_id,
            source,
            self.connection.clone(),
            self.event_loop.clone(),
        );
        encoders.insert(message.encoder_id, encoder);
        Ok(())
    }

    fn destroy_video_encoder(&mut self, message: messages::DestroyVideoEncoder) -> Result<(), Misbehavior> {
        self.video_encoders.borrow_mut().remove(&message.encoder_id);
        Ok(())
    }

    fn request_video_encoder_keyframe(
        &mut self,
        message: messages::RequestVideoEncoderKeyframe,
    ) -> Result<(), Misbehavior> {
        if let Some(encoder) = self.video_encoders.borrow().get(&message.encoder_id) {
            encoder.request_keyframe();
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
