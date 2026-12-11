/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The demuxers of the MediaServer crate, for the decoder tests that read their media through RustDemuxer.h.
// The crate is empty in its cargo test binary, which links none of the C++ that the service calls into.

#![cfg(not(test))]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

#[cfg(target_os = "linux")]
mod vulkan_decoded_frame;

use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use core::ffi::c_void;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::color::color_metadata::FfiColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackReader};
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmediadecoders_rust::ffi::{FfiCodedFrame, coded_frame_to_ffi};
use std::mem::offset_of;
use std::sync::Arc;

struct TestDemuxer {
    demuxer: Arc<dyn Demuxer>,
    readers: Vec<(Track, Box<dyn DemuxerTrackReader>)>,
}

type WriteError = unsafe extern "C" fn(context: *mut c_void, category: u8, description: *const u8, size: usize);
type ReceiveTrack = unsafe extern "C" fn(context: *mut c_void, track: *const FfiTestTrack);
type ReceiveFrame = unsafe extern "C" fn(context: *mut c_void, frame: *const FfiCodedFrame<'_>);

struct ErrorSink {
    context: *mut c_void,
    write: WriteError,
}

impl ErrorSink {
    fn result<T>(&self, result: DecoderErrorOr<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                let description = error.description().as_bytes();
                // SAFETY: C++ copies the description during the call.
                unsafe {
                    (self.write)(
                        self.context,
                        error.category() as u8,
                        description.as_ptr(),
                        description.len(),
                    );
                }
                None
            }
        }
    }
}

fn track_type_from_ffi(track_type: u8) -> DecoderErrorOr<TrackType> {
    match track_type {
        0 => Ok(TrackType::Video),
        1 => Ok(TrackType::Audio),
        2 => Ok(TrackType::Subtitles),
        3 => Ok(TrackType::Unknown),
        _ => Err(DecoderError::with_description(
            DecoderErrorCategory::Invalid,
            "Invalid track type",
        )),
    }
}

// What the tests of the decoders read of a track, as RustDemuxer.h declares it. Only a video track has color metadata,
// and only an audio track has a sample specification.
#[repr(C)]
struct FfiTestTrack {
    track_type: u8,
    identifier: usize,
    color_metadata: FfiColorMetadata,
    sample_specification: SampleSpecification,
}

const _: () = assert!(size_of::<FfiTestTrack>() == 104);
const _: () = assert!(align_of::<FfiTestTrack>() == 8);
const _: () = assert!(offset_of!(FfiTestTrack, track_type) == 0);
const _: () = assert!(offset_of!(FfiTestTrack, identifier) == 8);
const _: () = assert!(offset_of!(FfiTestTrack, color_metadata) == 16);
const _: () = assert!(offset_of!(FfiTestTrack, sample_specification) == 72);

fn send_track(track: &Track, context: *mut c_void, receive_track: ReceiveTrack) {
    let mut ffi_track = FfiTestTrack {
        track_type: track.r#type() as u8,
        identifier: track.identifier(),
        color_metadata: FfiColorMetadata::default(),
        sample_specification: SampleSpecification::default(),
    };
    match track.r#type() {
        TrackType::Video => {
            ffi_track.color_metadata = FfiColorMetadata::from_color_metadata(&track.video_data().color_metadata);
        }
        TrackType::Audio => ffi_track.sample_specification = track.audio_data().sample_specification,
        TrackType::Subtitles | TrackType::Unknown => {}
    }
    // SAFETY: C++ copies the track during the call.
    unsafe { receive_track(context, &raw const ffi_track) };
}

impl TestDemuxer {
    fn find_track(&self, track_type: u8, identifier: usize) -> DecoderErrorOr<Track> {
        let tracks = self.demuxer.get_tracks_for_type(track_type_from_ffi(track_type)?)?;
        tracks
            .into_iter()
            .find(|track| track.identifier() == identifier)
            .ok_or_else(|| DecoderError::with_description(DecoderErrorCategory::Invalid, "No such track"))
    }

    fn reader_for_track(&mut self, track_type: u8, identifier: usize) -> DecoderErrorOr<&mut dyn DemuxerTrackReader> {
        let track_type = track_type_from_ffi(track_type)?;
        let reader = self
            .readers
            .iter_mut()
            .find(|(track, _)| track.r#type() == track_type && track.identifier() == identifier);
        match reader {
            Some((_, reader)) => Ok(&mut **reader),
            None => Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "The track has no context",
            )),
        }
    }
}

// Returns null after writing the error if the data is of no format that a demuxer reads.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_create(
    data: *const u8,
    size: usize,
    error_context: *mut c_void,
    write_error: WriteError,
) -> *mut TestDemuxer {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    // SAFETY: The caller passes `size` readable bytes, which the stream copies.
    let stream: Arc<dyn MediaStream> =
        IncrementallyPopulatedStream::create_from_data(unsafe { ak::slice_from_raw_parts(data, size) });
    let Some(demuxer) = errors.result(libmedia_rust::demuxer_registry::create_demuxer(&stream)) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(TestDemuxer {
        demuxer,
        readers: Vec::new(),
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_destroy(demuxer: *mut TestDemuxer) {
    // SAFETY: The caller gives up the demuxer that ladybird_media_test_demuxer_create() made.
    drop(unsafe { Box::from_raw(demuxer) });
}

// Hands each track of the type to receive_track().
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_get_tracks_for_type(
    demuxer: &TestDemuxer,
    track_type: u8,
    track_context: *mut c_void,
    receive_track: ReceiveTrack,
    error_context: *mut c_void,
    write_error: WriteError,
) -> bool {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    let tracks = track_type_from_ffi(track_type).and_then(|track_type| demuxer.demuxer.get_tracks_for_type(track_type));
    let Some(tracks) = errors.result(tracks) else {
        return false;
    };
    for track in &tracks {
        send_track(track, track_context, receive_track);
    }
    true
}

// Hands the preferred track of the type, if there is any, to receive_track().
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_get_preferred_track_for_type(
    demuxer: &TestDemuxer,
    track_type: u8,
    track_context: *mut c_void,
    receive_track: ReceiveTrack,
    error_context: *mut c_void,
    write_error: WriteError,
) -> bool {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    let track =
        track_type_from_ffi(track_type).and_then(|track_type| demuxer.demuxer.get_preferred_track_for_type(track_type));
    let Some(track) = errors.result(track) else {
        return false;
    };
    if let Some(track) = track {
        send_track(&track, track_context, receive_track);
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_create_context_for_track(
    demuxer: &mut TestDemuxer,
    track_type: u8,
    identifier: usize,
    error_context: *mut c_void,
    write_error: WriteError,
) -> bool {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    let reader = demuxer.find_track(track_type, identifier).and_then(|track| {
        let reader = demuxer.demuxer.create_context_for_track(&track)?;
        Ok((track, reader))
    });
    let Some((track, reader)) = errors.result(reader) else {
        return false;
    };
    demuxer.readers.retain(|(reader_track, _)| *reader_track != track);
    demuxer.readers.push((track, reader));
    true
}

// Lends the next frame of the track to receive_frame() for the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_get_next_sample_for_track(
    demuxer: &mut TestDemuxer,
    track_type: u8,
    identifier: usize,
    frame_context: *mut c_void,
    receive_frame: ReceiveFrame,
    error_context: *mut c_void,
    write_error: WriteError,
) -> bool {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    let frame = demuxer
        .reader_for_track(track_type, identifier)
        .and_then(|reader| reader.get_next_sample_for_track());
    let Some(frame) = errors.result(frame) else {
        return false;
    };
    let ffi_frame = coded_frame_to_ffi(&frame);
    // SAFETY: The descriptor lends the frame's bytes, which outlive the call.
    unsafe { receive_frame(frame_context, &raw const ffi_frame) };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_demuxer_seek_to_most_recent_keyframe(
    demuxer: &mut TestDemuxer,
    track_type: u8,
    identifier: usize,
    timestamp: DurationRepresentation,
    moved_position: &mut bool,
    error_context: *mut c_void,
    write_error: WriteError,
) -> bool {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    let result = Duration::from_shared_memory_representation(timestamp)
        .ok_or_else(|| DecoderError::with_description(DecoderErrorCategory::Invalid, "Invalid timestamp"))
        .and_then(|timestamp| {
            demuxer
                .reader_for_track(track_type, identifier)?
                .seek_to_most_recent_keyframe(timestamp, DemuxerSeekOptions::None)
        });
    let Some(result) = errors.result(result) else {
        return false;
    };
    *moved_position = result == DemuxerSeekResult::MovedPosition;
    true
}
