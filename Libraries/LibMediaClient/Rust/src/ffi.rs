/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the client, for the C++ facade in LibWeb/MediaClient and for the C++ connection that hands the client
// what the server sends.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::client::{Client, MessagesFromServer};
use crate::ipc_types::media_client;
use crate::media_statistics::{
    MediaElementError, MediaElementState, NetworkState, ReadyState, VideoFrameCounts, describe_media_statistics,
};
use crate::remote_live_source::RemoteLiveSource;
use crate::remote_media_stream::RemoteMediaStream;
use crate::remote_playback_manager::RemotePlaybackManager;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::MonotonicTime;
use core::ffi::c_void;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libipc_rust::cpp_connection::RawMessage;
use libipc_rust::wire::{Decoder, Utf16String};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::container_id::{ContainerMimeType, container_mime_type_from_mime_type};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::demuxer_registry::is_supported_file_container;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::media_source_extensions::byte_stream_formats::{
    isobmff_byte_stream_supports_codec, webm_byte_stream_supports_codec,
};
use libmedia_rust::media_support::{MediaSupport, codec_implied_by_file_container};
use libmedia_rust::playback_debug_info::PlaybackDebugInfo;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use std::rc::Rc;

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

// The tracks of a playback, which C++ reads through the functions below.
pub struct TrackList(Vec<Track>);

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

// The client of the connection, which C++ hands each message of the server's that Rust receives.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_handle_message(client: *const Client, message: RawMessage<'_>) {
    // SAFETY: The connection holds its client until the client releases it, and the client stays alive while it
    //         handles the message.
    let client = unsafe { borrow_rc(client) };
    let mut stub = MessagesFromServer { client: &client };
    // SAFETY: The caller hands over a message of the client's connection.
    unsafe { message.hand_to(|bytes, attachments| media_client::dispatch(&mut stub, bytes, attachments)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_connection_died(client: *const Client) {
    // SAFETY: The connection holds its client until the client releases it.
    let client = unsafe { borrow_rc(client) };
    client.die();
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
pub extern "C" fn media_client_shutdown(client: &Client) {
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

// What a file container's MIME type says about the codecs of the file.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileContainerCodecs {
    NotAFileContainer,
    ImpliedByTheContainer,
    NamedByTheCodecsParameter,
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

#[unsafe(no_mangle)]
pub extern "C" fn media_client_file_container_codecs(
    r#type: ak::Span<'_, u8>,
    subtype: ak::Span<'_, u8>,
) -> FileContainerCodecs {
    let Some(container) = container_mime_type_of(r#type, subtype) else {
        return FileContainerCodecs::NotAFileContainer;
    };
    if codec_implied_by_file_container(container).is_some() {
        return FileContainerCodecs::ImpliedByTheContainer;
    }
    FileContainerCodecs::NamedByTheCodecsParameter
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_isobmff_byte_stream_supports_codec(
    codec_string: ak::Span<'_, u8>,
    codec_id: u8,
) -> bool {
    let (Ok(codec_string), Some(codec_id)) = (std::str::from_utf8(codec_string.as_slice()), codec_id_of(codec_id))
    else {
        return false;
    };
    isobmff_byte_stream_supports_codec(codec_string, codec_id)
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_webm_byte_stream_supports_codec(codec_string: ak::Span<'_, u8>, codec_id: u8) -> bool {
    let (Ok(codec_string), Some(codec_id)) = (std::str::from_utf8(codec_string.as_slice()), codec_id_of(codec_id))
    else {
        return false;
    };
    webm_byte_stream_supports_codec(codec_string, codec_id)
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_forget_client_of_this_thread() {
    Client::forget_client_of_this_thread();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_clone(track: &Track) -> *mut Track {
    Box::into_raw(Box::new(track.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_track_destroy(track: *mut Track) {
    // SAFETY: The caller gives up the track that media_client_track_clone() or a list made.
    drop(unsafe { Box::from_raw(track) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_equals(track: &Track, other: &Track) -> bool {
    track == other
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_identifier(track: &Track) -> u64 {
    track.identifier() as u64
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_type(track: &Track) -> TrackType {
    track.r#type()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_kind(track: &Track) -> u8 {
    track.kind() as u8
}

// Lends the code units for as long as the track lives.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_track_label<'a>(track: &'a Track, code_units: *mut ak::Span<'a, u16>) {
    // SAFETY: The caller passes where to write the span.
    unsafe { *code_units = ak::Span::new(&track.label().0) };
}

// Lends the code units for as long as the track lives.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_track_language<'a>(track: &'a Track, code_units: *mut ak::Span<'a, u16>) {
    // SAFETY: The caller passes where to write the span.
    unsafe { *code_units = ak::Span::new(&track.language().0) };
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_video_pixel_width(track: &Track) -> u64 {
    track.video_data().pixel_width
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_video_pixel_height(track: &Track) -> u64 {
    track.video_data().pixel_height
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_list_length(list: &TrackList) -> usize {
    list.0.len()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_track_list_at(list: &TrackList, index: usize) -> &Track {
    &list.0[index]
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_track_list_destroy(list: *mut TrackList) {
    // SAFETY: The caller gives up the list that a playback manager made.
    drop(unsafe { Box::from_raw(list) });
}

fn track_list(tracks: Vec<Track>) -> *mut TrackList {
    Box::into_raw(Box::new(TrackList(tracks)))
}

fn optional_track(track: Option<Track>) -> *mut Track {
    match track {
        Some(track) => Box::into_raw(Box::new(track)),
        None => std::ptr::null_mut(),
    }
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

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_video_tracks(
    playback_manager: &RemotePlaybackManager,
) -> *mut TrackList {
    track_list(playback_manager.video_tracks())
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_audio_tracks(
    playback_manager: &RemotePlaybackManager,
) -> *mut TrackList {
    track_list(playback_manager.audio_tracks())
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_preferred_video_track(
    playback_manager: &RemotePlaybackManager,
) -> *mut Track {
    optional_track(playback_manager.preferred_video_track())
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_preferred_audio_track(
    playback_manager: &RemotePlaybackManager,
) -> *mut Track {
    optional_track(playback_manager.preferred_audio_track())
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_reserve_video_sink_handle(
    playback_manager: &RemotePlaybackManager,
    track: &Track,
) -> u64 {
    playback_manager.reserve_video_sink_handle(track).value()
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
    track: &Track,
) {
    playback_manager.enable_an_audio_track(track);
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_playback_manager_disable_an_audio_track(
    playback_manager: &RemotePlaybackManager,
    track: &Track,
) {
    playback_manager.disable_an_audio_track(track);
}

// The context lives until destroy is called, after one of resolved or rejected was, or after neither will be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_add_media_source(
    playback_manager: &RemotePlaybackManager,
    stream: &RemoteMediaStream,
    context: *mut c_void,
    resolved: unsafe extern "C" fn(*mut c_void, &TrackList, &TrackList),
    rejected: unsafe extern "C" fn(*mut c_void, FfiDecoderError<'_>),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let context = Rc::new(CppCallbackContext { context, destroy });
    let promise = playback_manager.add_media_source(stream);
    let resolved_context = Rc::clone(&context);
    promise.when_resolved(move |added_tracks| {
        let audio_tracks = TrackList(std::mem::take(&mut added_tracks.audio_tracks));
        let video_tracks = TrackList(std::mem::take(&mut added_tracks.video_tracks));
        // SAFETY: The context lives until it is dropped, and the lists outlive the call.
        unsafe { resolved(resolved_context.get(), &audio_tracks, &video_tracks) };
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

// The reporter is handed each report, which it owns. A null context clears it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_manager_set_debug_info_reporter(
    playback_manager: &RemotePlaybackManager,
    context: *mut c_void,
    invoke: unsafe extern "C" fn(*mut c_void, *mut PlaybackDebugInfo),
    destroy: unsafe extern "C" fn(*mut c_void),
) {
    let reporter = (!context.is_null()).then(|| {
        let context = CppCallbackContext { context, destroy };
        Rc::new(move |info: PlaybackDebugInfo| {
            // SAFETY: The context lives until the reporter is dropped, and the callee takes the report over.
            unsafe { invoke(context.get(), Box::into_raw(Box::new(info))) };
        }) as Rc<dyn Fn(PlaybackDebugInfo)>
    });
    playback_manager.set_debug_info_reporter(reporter);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_playback_debug_info_destroy(info: *mut PlaybackDebugInfo) {
    // SAFETY: The caller hands over a report that a reporter was handed.
    drop(unsafe { Box::from_raw(info) });
}

// The state of a media element that its statistics read, lent for a call. The states are the values of the IDL
// constants of HTMLMediaElement.
#[repr(C)]
pub struct FfiMediaElementState<'a> {
    pub ready_state: u8,
    pub network_state: u8,
    pub has_error: bool,
    pub error_code: u16,
    pub error_message: ak::Span<'a, u8>,
    pub playback_rate: f64,
    pub is_video: bool,
    pub presented_video_frame_count: u64,
    pub dropped_video_frame_count: u64,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiMediaStatisticsEntry {
    // The title of a section, whose rows and groups follow it.
    Section,
    // The title of a group of the latest section, whose rows follow it.
    Group,
    // A label and its value, in the latest group, or in the latest section if it has no group yet.
    Row,
}

// Hands C++ the statistics of a media element, an entry at a time, in order. The report is null while there is none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_describe_media_statistics(
    media_element: &FfiMediaElementState<'_>,
    info: *const PlaybackDebugInfo,
    context: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, FfiMediaStatisticsEntry, ak::Span<'_, u8>, ak::Span<'_, u8>),
) {
    let ready_state = match media_element.ready_state {
        0 => ReadyState::HaveNothing,
        1 => ReadyState::HaveMetadata,
        2 => ReadyState::HaveCurrentData,
        3 => ReadyState::HaveFutureData,
        4 => ReadyState::HaveEnoughData,
        _ => unreachable!(),
    };
    let network_state = match media_element.network_state {
        0 => NetworkState::Empty,
        1 => NetworkState::Idle,
        2 => NetworkState::Loading,
        3 => NetworkState::NoSource,
        _ => unreachable!(),
    };
    let element = MediaElementState {
        ready_state,
        network_state,
        error: media_element.has_error.then(|| MediaElementError {
            code: media_element.error_code,
            message: String::from_utf8_lossy(media_element.error_message.as_slice()).into_owned(),
        }),
        playback_rate: media_element.playback_rate,
        video_frame_counts: media_element.is_video.then_some(VideoFrameCounts {
            presented: media_element.presented_video_frame_count,
            dropped: media_element.dropped_video_frame_count,
        }),
    };
    let no_report = PlaybackDebugInfo::default();
    // SAFETY: A report that is not null is one that a reporter was handed, which the caller keeps alive for the call.
    let info = unsafe { info.as_ref() }.unwrap_or(&no_report);

    let hand_over = |entry: FfiMediaStatisticsEntry, first: &str, second: &str| {
        // SAFETY: The caller keeps the context alive for the call, and the strings outlive each call of the receiver.
        unsafe {
            receive(
                context,
                entry,
                ak::Span::new(first.as_bytes()),
                ak::Span::new(second.as_bytes()),
            );
        }
    };
    for section in describe_media_statistics(&element, info) {
        hand_over(FfiMediaStatisticsEntry::Section, &section.title, "");
        for row in &section.rows {
            hand_over(FfiMediaStatisticsEntry::Row, &row.label, &row.value);
        }
        for group in &section.groups {
            hand_over(FfiMediaStatisticsEntry::Group, &group.title, "");
            for row in &group.rows {
                hand_over(FfiMediaStatisticsEntry::Row, &row.label, &row.value);
            }
        }
    }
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
) {
    stream.add_chunk_at(offset, bytes.as_slice());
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
    added: unsafe extern "C" fn(*mut c_void, &Track),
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
        unsafe { added(added_context.get(), track) };
    });
    source.added().when_rejected(move |error| {
        // SAFETY: The context lives until it is dropped, and the error outlives the call.
        unsafe { failed(context.get(), FfiDecoderError::lend(error)) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_create_for_audio(
    playback_manager: &RemotePlaybackManager,
    sample_rate: u32,
    channel_count: u8,
    label: ak::Span<'_, u16>,
) -> *const RemoteLiveSource {
    Rc::into_raw(RemoteLiveSource::create_for_audio(
        playback_manager,
        sample_rate,
        channel_count,
        utf16_string_from(label),
    ))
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

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_push_audio(
    source: &RemoteLiveSource,
    captured_at_in_nanoseconds: i64,
    interleaved_samples: ak::Span<'_, u8>,
) {
    source.push_audio(
        MonotonicTime::from_nanoseconds(captured_at_in_nanoseconds),
        interleaved_samples.as_slice(),
    );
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
pub extern "C" fn media_client_live_source_end(source: &RemoteLiveSource) {
    source.end();
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_source_set_enabled(
    source: &RemoteLiveSource,
    enabled: bool,
    has_picture_size: bool,
    picture_width: i32,
    picture_height: i32,
) {
    let picture_size = has_picture_size.then(|| IntSize::new(picture_width, picture_height));
    source.set_enabled(enabled, picture_size);
}
