/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the client, for the C++ facade in LibWeb/MediaClient.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::client::Client;
use crate::live_audio_feed::LiveAudioFeed;
use crate::remote_audio_encoder::RemoteAudioEncoder;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use crate::remote_live_picture_source::RemoteLivePictureSource;
use crate::remote_live_source::RemoteLiveSource;
use crate::remote_media_stream::RemoteMediaStream;
use crate::remote_playback_manager::RemotePlaybackManager;
use crate::remote_video_encoder::RemoteVideoEncoder;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use ak::time::MonotonicTime;
use core::ffi::c_void;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi};
use libipc_rust::wire::{Decoder, Utf16String};
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::stream_format_tracker::StreamFormatTracker;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::{ContainerMimeType, container_mime_type_from_mime_type};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::demuxer_registry::is_supported_file_container;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::track::{Kind, Track, VideoData};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use libmediadecoders_rust::ffmpeg::ffmpeg_decoder_shim::FFmpegLibrary;
use std::rc::Rc;
use std::sync::Arc;

// A Media::DecoderError, lent for a call.
#[repr(C)]
pub struct FfiDecoderError<'a> {
    pub category: DecoderErrorCategory,
    pub description: ak::Span<'a, u8>,
}

impl<'a> FfiDecoderError<'a> {
    fn lend(error: &'a DecoderError) -> Self {
        Self {
            category: error.category(),
            description: ak::Span::new(error.description().as_bytes()),
        }
    }
}

// A track of a playback, described for C++, with its strings lent for a call.
#[repr(C)]
pub struct FfiTrack<'a> {
    pub identifier: u64,
    pub r#type: TrackType,
    pub kind: Kind,
    pub label: ak::Span<'a, u16>,
    pub language: ak::Span<'a, u16>,
    // Zero unless the track is a video track.
    pub video_pixel_width: u64,
    pub video_pixel_height: u64,
}

impl<'a> FfiTrack<'a> {
    pub fn lend(track: &'a Track) -> Self {
        let mut video_data = VideoData::default();
        if track.r#type() == TrackType::Video {
            video_data = *track.video_data();
        }
        Self {
            identifier: track.identifier() as u64,
            r#type: track.r#type(),
            kind: track.kind(),
            label: ak::Span::new(&track.label().0),
            language: ak::Span::new(&track.language().0),
            video_pixel_width: video_data.pixel_width,
            video_pixel_height: video_data.pixel_height,
        }
    }
}

fn lend_tracks(tracks: &[Track]) -> Vec<FfiTrack<'_>> {
    tracks.iter().map(FfiTrack::lend).collect()
}

// What C++ hands a callback that it keeps state for: the state, how to call it, and how to destroy it once Rust lets go
// of the callback.
struct CppCallbackContext {
    context: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl CppCallbackContext {
    // A closure that calls this takes the whole context, and so destroys it only when the closure is dropped.
    fn get(&self) -> *mut c_void {
        self.context
    }
}

impl Drop for CppCallbackContext {
    fn drop(&mut self) {
        // SAFETY: C++ handed over the context, which only this destroys.
        unsafe { (self.destroy)(self.context) };
    }
}

fn utf16_string_from(units: ak::Span<'_, u16>) -> Utf16String {
    Utf16String(units.as_slice().to_vec())
}

unsafe fn adopt_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller hands over one strong reference that Rc::into_raw() made.
    unsafe { Rc::from_raw(pointer) }
}

unsafe fn borrow_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller holds a strong reference that Rc::into_raw() made, of which this makes one more.
    unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    }
}

// One reference to the client of this thread, or null with the reason given to write_error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_acquire(
    error_sink: *mut c_void,
    write_error: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
) -> *const Client {
    match Client::acquire() {
        Ok(client) => Rc::into_raw(client),
        Err(error) => {
            // SAFETY: C++ copies the bytes.
            unsafe { write_error(error_sink, ak::Span::new(error.as_bytes())) };
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_release(client: *const Client) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(client) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_generation(client: &Client) -> u64 {
    client.generation()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_did_server_start(client: &Client) -> bool {
    client.did_server_start()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_shutdown(client: *const Client) {
    // SAFETY: The caller holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    client.shutdown();
}

// The synchronous query serves canPlayType(), which must answer on the spot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_query_file_media_support(
    client: *const Client,
    r#type: ak::Span<'_, u8>,
    subtype: ak::Span<'_, u8>,
    has_codecs_parameter: bool,
    codecs_parameter: ak::Span<'_, u8>,
) -> MediaSupport {
    // SAFETY: The caller holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    let codecs_parameter =
        has_codecs_parameter.then(|| String::from_utf8_lossy(codecs_parameter.as_slice()).into_owned());
    client
        .query_file_media_support(
            &String::from_utf8_lossy(r#type.as_slice()),
            &String::from_utf8_lossy(subtype.as_slice()),
            codecs_parameter,
        )
        .support
}

// Hands each frame of the first video track of the media to receive_frame(), which copies it, and returns whether there
// were any.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_demux_video_frames(
    client: *const Client,
    media: ak::Span<'_, u8>,
    frame_sink: *mut c_void,
    receive_frame: unsafe extern "C" fn(*mut c_void, u8, bool, DurationRepresentation, ak::Span<'_, u8>),
) -> bool {
    // SAFETY: The caller holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    let Some(demuxed) = client.demux_video_frames(media.as_slice()) else {
        return false;
    };
    for frame in &demuxed.frames {
        // SAFETY: C++ copies the data during the call.
        unsafe {
            receive_frame(
                frame_sink,
                demuxed.codec_id as u8,
                frame.is_keyframe,
                frame.duration.to_shared_memory_representation(),
                ak::Span::new(&frame.data),
            );
        }
    }
    true
}

fn container_mime_type_of(r#type: ak::Span<'_, u8>, subtype: ak::Span<'_, u8>) -> Option<ContainerMimeType> {
    container_mime_type_from_mime_type(
        std::str::from_utf8(r#type.as_slice()).ok()?,
        std::str::from_utf8(subtype.as_slice()).ok()?,
    )
}

fn codec_id_of(codec_id: u8) -> Option<CodecID> {
    Decoder::new(&[codec_id], []).decode::<CodecID>().ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_is_supported_file_container(
    r#type: ak::Span<'_, u8>,
    subtype: ak::Span<'_, u8>,
) -> bool {
    container_mime_type_of(r#type, subtype).is_some_and(is_supported_file_container)
}

// Null for a codec ID that is not one of CodecID's values. The NAL units of H.264 and H.265 frames are in Annex B
// framing.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_stream_format_tracker_create(codec_id: u8) -> *mut StreamFormatTracker {
    let Some(codec_id) = codec_id_of(codec_id) else {
        return std::ptr::null_mut();
    };
    match StreamFormatTracker::create(&ParsedCodec::new(codec_id), &[]) {
        Ok(tracker) => Box::into_raw(tracker),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_stream_format_tracker_destroy(tracker: *mut StreamFormatTracker) {
    // SAFETY: The caller gives up the tracker that media_client_stream_format_tracker_create() made.
    drop(unsafe { Box::from_raw(tracker) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_stream_format_tracker_apply_frame_data(
    tracker: &mut StreamFormatTracker,
    data: ak::Span<'_, u8>,
) {
    let _ = tracker.apply_frame_data(data.as_slice());
}

// Writes the size and returns true once the headers applied have said it.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_stream_format_tracker_picture_size(
    tracker: &StreamFormatTracker,
    width: &mut i32,
    height: &mut i32,
) -> bool {
    let Some(size) = tracker.picture_size() else {
        return false;
    };
    *width = size.width();
    *height = size.height();
    true
}

// C++ copies the error during the call.
type ReceiveDecoderError = unsafe extern "C" fn(*mut c_void, FfiDecoderError<'_>);

// Decodes with the bundled FFmpeg. Returns null after calling receive_error() when the decoder cannot be created.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_create(
    codec_id: u8,
    sample_specification: &SampleSpecification,
    codec_initialization_data: ak::Span<'_, u8>,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> *mut FFmpegAudioDecoder {
    let codec_id = codec_id_of(codec_id).unwrap();
    match FFmpegAudioDecoder::try_create_with_library(
        FFmpegLibrary::bundled(),
        codec_id,
        sample_specification,
        codec_initialization_data.as_slice(),
    ) {
        Ok(decoder) => Box::into_raw(Box::new(decoder)),
        Err(error) => {
            // SAFETY: C++ passed the sink with the function that receives the error.
            unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_destroy(decoder: *mut FFmpegAudioDecoder) {
    // SAFETY: The caller gives up the decoder that media_client_audio_decoder_create() made.
    drop(unsafe { Box::from_raw(decoder) });
}

// Decodes a key frame presented and decoded at the timestamp. Returns false after calling receive_error() on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_receive_coded_data(
    decoder: &mut FFmpegAudioDecoder,
    timestamp: DurationRepresentation,
    data: ak::Span<'_, u8>,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> bool {
    let timestamp = Duration::from_shared_memory_representation(timestamp).unwrap_or_default();
    let coded_frame = CodedFrame::new(
        decoder.codec_id(),
        timestamp,
        timestamp,
        Duration::zero(),
        FrameFlags::Keyframe,
        Box::from(data.as_slice()),
        None,
    );
    let Err(error) = decoder.receive_coded_data(&coded_frame) else {
        return true;
    };
    // SAFETY: C++ passed the sink with the function that receives the error.
    unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
    false
}

// Returns false after calling receive_error() on failure. The block must be value-initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_write_next_block(
    decoder: &mut FFmpegAudioDecoder,
    block: &mut AudioBlock,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> bool {
    let Err(error) = decoder.write_next_block(block) else {
        return true;
    };
    // SAFETY: C++ passed the sink with the function that receives the error.
    unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
    false
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_forget_client_of_this_thread() {
    Client::forget_client_of_this_thread();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_create(
    audio_group: u64,
    mode: PlaybackMode,
) -> *const RemotePlaybackManager {
    Rc::into_raw(RemotePlaybackManager::create(PlaybackGroupId::new(audio_group), mode))
}

// One more reference to the playback manager, for Rust code that C++ lends the facade's manager to.
pub unsafe fn playback_manager_from_facade(
    playback_manager: *const RemotePlaybackManager,
) -> Rc<RemotePlaybackManager> {
    // SAFETY: The caller lends a manager that a facade holds.
    unsafe { borrow_rc(playback_manager) }
}

// The facade lets go of the playback manager.
pub fn release_playback_manager_of_facade(playback_manager: Rc<RemotePlaybackManager>) {
    playback_manager.set_on_playback_state_change(None);
    playback_manager.set_on_playback_state_settled_change(None);
    playback_manager.set_on_duration_change(None);
    playback_manager.set_on_buffered_ranges_change(None);
    playback_manager.set_on_seek_decided(None);
    playback_manager.set_on_seekable_ranges_change(None);
    playback_manager.set_on_error(None);
    drop(playback_manager);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_destroy(playback_manager: *const RemotePlaybackManager) {
    // SAFETY: The facade gives up its reference.
    release_playback_manager_of_facade(unsafe { adopt_rc(playback_manager) });
}

// Writes the time to the location given, since C++ cannot return its representation from an extern "C" function.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_current_time(
    playback_manager: &RemotePlaybackManager,
    current_time: &mut DurationRepresentation,
) {
    *current_time = playback_manager.current_time().to_shared_memory_representation();
}

// Describes the playback's audio or video tracks to the receiver, which must not keep the descriptions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_describe_tracks(
    playback_manager: &RemotePlaybackManager,
    r#type: TrackType,
    context: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, ak::Span<'_, FfiTrack<'_>>),
) {
    let tracks = match r#type {
        TrackType::Video => playback_manager.video_tracks(),
        TrackType::Audio => playback_manager.audio_tracks(),
        TrackType::Subtitles | TrackType::Unknown => Vec::new(),
    };
    // SAFETY: The caller passes a receiver for its context, and the tracks outlive the call.
    unsafe { receive(context, ak::Span::new(&lend_tracks(&tracks))) };
}

// Describes the playback's preferred audio or video track to the receiver, if it has one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_describe_preferred_track(
    playback_manager: &RemotePlaybackManager,
    r#type: TrackType,
    context: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, &FfiTrack<'_>),
) {
    let track = match r#type {
        TrackType::Video => playback_manager.preferred_video_track(),
        TrackType::Audio => playback_manager.preferred_audio_track(),
        TrackType::Subtitles | TrackType::Unknown => None,
    };
    if let Some(track) = track {
        // SAFETY: The caller passes a receiver for its context, and the track outlives the call.
        unsafe { receive(context, &FfiTrack::lend(&track)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_reserve_video_sink_handle(
    playback_manager: &RemotePlaybackManager,
    track_identifier: u64,
) -> u64 {
    playback_manager.reserve_video_sink_handle(track_identifier).value()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_disable_video_sink_by_handle(
    playback_manager: &RemotePlaybackManager,
    handle: u64,
) {
    playback_manager.disable_video_sink_by_handle(VideoSinkHandle::new(handle));
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_set_video_sink_ticking(
    playback_manager: &RemotePlaybackManager,
    handle: u64,
    ticking: bool,
) {
    playback_manager.set_video_sink_ticking(VideoSinkHandle::new(handle), ticking);
}

// A null context clears the handler.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_set_video_resize_handler(
    playback_manager: &RemotePlaybackManager,
    handle: u64,
    context: *mut c_void,
    invoke: unsafe extern "C" fn(*mut c_void, u32, u32),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let handler = (!context.is_null()).then(|| {
        let context = CppCallbackContext { context, destroy };
        Rc::new(move |size: libmedia_rust::gfx::Size<u32>| {
            // SAFETY: The context lives until the handler is dropped.
            unsafe { invoke(context.get(), size.width(), size.height()) };
        }) as Rc<dyn Fn(libmedia_rust::gfx::Size<u32>)>
    });
    playback_manager.set_video_resize_handler(VideoSinkHandle::new(handle), handler);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_enable_an_audio_track(
    playback_manager: &RemotePlaybackManager,
    track_identifier: u64,
) {
    playback_manager.enable_an_audio_track(track_identifier);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_disable_an_audio_track(
    playback_manager: &RemotePlaybackManager,
    track_identifier: u64,
) {
    playback_manager.disable_an_audio_track(track_identifier);
}

// The context lives until destroy is called, after one of resolved or rejected was, or after neither will be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_add_media_source(
    playback_manager: &RemotePlaybackManager,
    stream: &RemoteMediaStream,
    context: *mut c_void,
    resolved: unsafe extern "C" fn(*mut c_void, ak::Span<'_, FfiTrack<'_>>, ak::Span<'_, FfiTrack<'_>>),
    rejected: unsafe extern "C" fn(*mut c_void, FfiDecoderError<'_>),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let context = Rc::new(CppCallbackContext { context, destroy });
    let promise = playback_manager.add_media_source(stream);
    let resolved_context = Rc::clone(&context);
    promise.when_resolved(move |added_tracks| {
        let audio_tracks = std::mem::take(&mut added_tracks.audio_tracks);
        let video_tracks = std::mem::take(&mut added_tracks.video_tracks);
        // SAFETY: The context lives until it is dropped, and the tracks outlive the call.
        unsafe {
            resolved(
                resolved_context.get(),
                ak::Span::new(&lend_tracks(&audio_tracks)),
                ak::Span::new(&lend_tracks(&video_tracks)),
            );
        }
    });
    promise.when_rejected(move |error| {
        // SAFETY: The context lives until it is dropped, and the error outlives the call.
        unsafe { rejected(context.get(), FfiDecoderError::lend(error)) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_remove_live_source(
    playback_manager: &RemotePlaybackManager,
    source: &RemoteLiveSource,
) {
    playback_manager.remove_live_source(source);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_start(playback_manager: &RemotePlaybackManager) {
    playback_manager.start();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_is_playing(playback_manager: &RemotePlaybackManager) -> bool {
    playback_manager.is_playing()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_state(playback_manager: &RemotePlaybackManager) -> PlaybackState {
    playback_manager.state()
}

// Hands each buffered range to add_range, and answers whether the resource is complete.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_buffered_time_ranges(
    playback_manager: &RemotePlaybackManager,
    ranges_sink: *mut c_void,
    add_range: unsafe extern "C" fn(*mut c_void, DurationRepresentation, DurationRepresentation),
) -> bool {
    let buffered = playback_manager.buffered_time_ranges();
    for range in &buffered.time_ranges {
        // SAFETY: The caller passes the sink that add_range takes.
        unsafe {
            add_range(
                ranges_sink,
                range.start.to_shared_memory_representation(),
                range.end.to_shared_memory_representation(),
            );
        }
    }
    buffered.resource_is_complete
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_set_volume(playback_manager: &RemotePlaybackManager, volume: f64) {
    playback_manager.set_volume(volume);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_set_playback_rate(playback_manager: &RemotePlaybackManager, rate: f32) {
    playback_manager.set_playback_rate(rate);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_set_audio_group(
    playback_manager: &RemotePlaybackManager,
    audio_group: u64,
) {
    playback_manager.set_audio_group(PlaybackGroupId::new(audio_group));
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_media_stream_create() -> *const RemoteMediaStream {
    Rc::into_raw(RemoteMediaStream::create())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_media_stream_destroy(stream: *const RemoteMediaStream) {
    // SAFETY: The facade gives up its reference.
    let stream = unsafe { adopt_rc(stream) };
    stream.set_data_request_callback(None);
    drop(stream);
}

// A null context clears the callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_media_stream_set_data_request_callback(
    stream: &RemoteMediaStream,
    context: *mut c_void,
    invoke: unsafe extern "C" fn(*mut c_void, bool, u64),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let callback = (!context.is_null()).then(|| {
        let context = CppCallbackContext { context, destroy };
        Rc::new(move |offset: Option<u64>| {
            // SAFETY: The context lives until the callback is dropped.
            unsafe { invoke(context.get(), offset.is_some(), offset.unwrap_or(0)) };
        }) as Rc<dyn Fn(Option<u64>)>
    });
    stream.set_data_request_callback(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_media_stream_set_may_idle(stream: &RemoteMediaStream, may_idle: bool) {
    stream.set_may_idle(may_idle);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_media_stream_add_chunk_at(
    stream: &RemoteMediaStream,
    offset: u64,
    bytes: ak::Span<'_, u8>,
) -> bool {
    stream.add_chunk_at(offset, bytes.as_slice()).is_ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_media_stream_set_expected_size(stream: &RemoteMediaStream, size: u64) {
    stream.set_expected_size(size);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_media_stream_close(stream: &RemoteMediaStream) {
    stream.close();
}

// The context lives until destroy is called, after the source lets go of the callbacks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_source_set_callbacks(
    source: &RemoteLiveSource,
    context: *mut c_void,
    keyframe_needed: unsafe extern "C" fn(*mut c_void),
    added: unsafe extern "C" fn(*mut c_void, &FfiTrack<'_>),
    failed: unsafe extern "C" fn(*mut c_void, FfiDecoderError<'_>),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let context = Rc::new(CppCallbackContext { context, destroy });
    let keyframe_context = Rc::clone(&context);
    source.set_on_keyframe_needed(Some(Rc::new(move || {
        // SAFETY: The context lives until it is dropped.
        unsafe { keyframe_needed(keyframe_context.get()) };
    })));
    let added_context = Rc::clone(&context);
    source.added().when_resolved(move |track| {
        // SAFETY: The context lives until it is dropped, and the track outlives the call.
        unsafe { added(added_context.get(), &FfiTrack::lend(track)) };
    });
    source.added().when_rejected(move |error| {
        // SAFETY: The context lives until it is dropped, and the error outlives the call.
        unsafe { failed(context.get(), FfiDecoderError::lend(error)) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_create_for_audio(
    playback_manager: &RemotePlaybackManager,
) -> *const RemoteLiveSource {
    Rc::into_raw(RemoteLiveSource::create(playback_manager))
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_create_for_video(
    playback_manager: &RemotePlaybackManager,
    label: ak::Span<'_, u16>,
) -> *const RemoteLiveSource {
    Rc::into_raw(RemoteLiveSource::create_for_video(
        playback_manager,
        utf16_string_from(label),
    ))
}

// The facade lets go of the source.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_source_destroy(source: *const RemoteLiveSource) {
    // SAFETY: The facade gives up its reference.
    let source = unsafe { adopt_rc(source) };
    source.set_on_keyframe_needed(None);
    drop(source);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_id(source: &RemoteLiveSource) -> u64 {
    source.id()
}

// Drops a frame whose codec ID is not one of CodecID's values.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_push_video_frame(
    source: &RemoteLiveSource,
    codec_id: u8,
    is_keyframe: bool,
    captured_at_in_nanoseconds: i64,
    data: ak::Span<'_, u8>,
) {
    let Some(codec_id) = codec_id_of(codec_id) else {
        return;
    };
    source.push_video_frame(
        codec_id,
        is_keyframe,
        MonotonicTime::from_nanoseconds(captured_at_in_nanoseconds),
        data.as_slice(),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_play_audio_source(
    source: &RemoteLiveSource,
    audio_source: &RemoteLiveAudioSource,
    sample_rate: u32,
    channel_count: u8,
    label: ak::Span<'_, u16>,
) {
    source.play_audio_source(audio_source, sample_rate, channel_count, utf16_string_from(label));
}

// Null if there is no channel for the samples of the source.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_source_create(
    client: *const Client,
    context: *mut c_void,
    on_connection_lost: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(*mut c_void),
) -> *const RemoteLiveAudioSource {
    let callback = CppCallbackContext { context, destroy };
    // SAFETY: C++ holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    let source = RemoteLiveAudioSource::create(
        client,
        Box::new(move || {
            // SAFETY: The callback owns its context.
            unsafe { on_connection_lost(callback.get()) };
        }),
    );
    match source {
        Ok(source) => Rc::into_raw(source),
        Err(error) => {
            ak::warnln!("Unable to create the feed of a live audio source: {error}");
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_source_destroy(source: *const RemoteLiveAudioSource) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(source) });
}

// One reference to the feed, which any thread may use and let go of.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_audio_source_acquire_feed(source: &RemoteLiveAudioSource) -> *const LiveAudioFeed {
    Arc::into_raw(source.feed.clone())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_feed_release(feed: *const LiveAudioFeed) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { Arc::from_raw(feed) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_audio_feed_add_samples(
    feed: &LiveAudioFeed,
    captured_at_in_nanoseconds: i64,
    start_time_ns: i64,
    sample_rate: u32,
    channel_count: u8,
    interleaved_samples: ak::Span<'_, u8>,
) {
    feed.add_samples(
        MonotonicTime::from_nanoseconds(captured_at_in_nanoseconds),
        start_time_ns,
        sample_rate,
        channel_count,
        interleaved_samples.as_slice(),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_play_picture_source(
    source: &RemoteLiveSource,
    picture_source: &RemoteLivePictureSource,
) {
    source.play_picture_source(picture_source);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_picture_source_create(
    client: *const Client,
    context: *mut c_void,
    on_connection_lost: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(*mut c_void),
) -> *const RemoteLivePictureSource {
    let callback = CppCallbackContext { context, destroy };
    // SAFETY: C++ holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    Rc::into_raw(RemoteLivePictureSource::create(
        client,
        Box::new(move || {
            // SAFETY: The callback owns its context.
            unsafe { on_connection_lost(callback.get()) };
        }),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_picture_source_destroy(source: *const RemoteLivePictureSource) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(source) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_picture_source_has_lost_connection(source: &RemoteLivePictureSource) -> bool {
    source.has_lost_connection()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_picture_source_set_feed(
    source: &RemoteLivePictureSource,
    pictures: FfiTransportHandle,
) {
    // SAFETY: C++ hands over the handle and lends its bytes and attachments for the call.
    source.set_feed(unsafe { transport_handle_from_ffi(pictures) }.into());
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_picture_source_add_black_picture(
    source: &RemoteLivePictureSource,
    width: i32,
    height: i32,
) {
    source.add_black_picture(IntSize::new(width, height));
}

// C++ state that a callback uses on whichever thread it is called, and that is destroyed on whichever thread lets go of
// the callback last.
struct CppCallbackContextForAnyThread(CppCallbackContext);

// SAFETY: C++ hands over only contexts that may be used and destroyed on any thread.
unsafe impl Send for CppCallbackContextForAnyThread {}
// SAFETY: As above.
unsafe impl Sync for CppCallbackContextForAnyThread {}

impl CppCallbackContextForAnyThread {
    fn get(&self) -> *mut c_void {
        self.0.get()
    }
}

// Any thread may call on_packet and destroy its context. Null if there is no channel for the packets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_encoder_create(
    source: &RemoteLiveAudioSource,
    codec_id: u8,
    packet_context: *mut c_void,
    on_packet: unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, u8>),
    destroy_packet_context: unsafe extern "C" fn(*mut c_void),
    refusal_context: *mut c_void,
    on_refused: unsafe extern "C" fn(*mut c_void),
    destroy_refusal_context: unsafe extern "C" fn(*mut c_void),
) -> *const RemoteAudioEncoder {
    let packet_context = CppCallbackContextForAnyThread(CppCallbackContext {
        context: packet_context,
        destroy: destroy_packet_context,
    });
    let refusal_context = CppCallbackContext {
        context: refusal_context,
        destroy: destroy_refusal_context,
    };
    let Some(codec_id) = codec_id_of(codec_id) else {
        return std::ptr::null();
    };
    let encoder = RemoteAudioEncoder::create(
        source,
        codec_id,
        Box::new(move |first_sample_index, data| {
            // SAFETY: The callback owns its context and C++ copies the bytes during the call.
            unsafe { on_packet(packet_context.get(), first_sample_index, ak::Span::new(data)) };
        }),
        Box::new(move || {
            // SAFETY: The callback owns its context.
            unsafe { on_refused(refusal_context.get()) };
        }),
    );
    match encoder {
        Ok(encoder) => Rc::into_raw(encoder),
        Err(error) => {
            ak::warnln!("Unable to create the packet channel of an audio encoder: {error}");
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_encoder_destroy(encoder: *const RemoteAudioEncoder) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(encoder) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_video_encoder_create(
    source: &RemoteLivePictureSource,
    codec_id: u8,
    context: *mut c_void,
    on_frame: unsafe extern "C" fn(*mut c_void, bool, i64, ak::Span<'_, u8>),
    destroy: unsafe extern "C" fn(*mut c_void),
) -> *const RemoteVideoEncoder {
    let callback = CppCallbackContext { context, destroy };
    let Some(codec_id) = codec_id_of(codec_id) else {
        return std::ptr::null();
    };
    let encoder = RemoteVideoEncoder::create(
        source,
        codec_id,
        Box::new(move |is_keyframe, captured_at, data| {
            // SAFETY: The callback owns its context and C++ reads the bytes only during the call.
            unsafe {
                on_frame(
                    callback.get(),
                    is_keyframe,
                    captured_at.nanoseconds(),
                    ak::Span::new(data),
                );
            }
        }),
    );
    Rc::into_raw(encoder)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_video_encoder_destroy(encoder: *const RemoteVideoEncoder) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(encoder) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_video_encoder_request_keyframe(encoder: &RemoteVideoEncoder) {
    encoder.request_keyframe();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_end(source: &RemoteLiveSource) {
    source.end();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_set_enabled(source: &RemoteLiveSource, enabled: bool) {
    source.set_enabled(enabled);
}
