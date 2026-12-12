/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A frame that the Rust Vulkan decoder decodes, for the test of the Compositor that draws it.

use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use core::ffi::c_void;
use libmedia_rust::color::color_metadata::FfiColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::DecodeIntent;
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_surface::LinuxDmaBufHandle;
use libmediadecoders_rust::ffmpeg::ffmpeg_vulkan_video_decoder::FFmpegVulkanVideoDecoder;
use std::mem::offset_of;
use std::os::fd::AsRawFd;
use std::sync::Arc;

type WriteError = unsafe extern "C" fn(context: *mut c_void, category: u8, description: *const u8, size: usize);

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

// LadybirdMediaVideoFrameView and what it holds, as Compositor/RustVideoFrame.h declares them on Linux.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DmaBufPlaneView {
    object_index: u32,
    offset: u32,
    pitch: u32,
}

#[repr(C)]
struct PixelsView {
    shared_memory: isize,
    shared_memory_size: u64,
    mapping: *const u8,
    mapping_size: usize,
    surface_id: u64,
    surface_width: i32,
    surface_height: i32,
    drm_format: u32,
    dma_buf_object_count: u32,
    dma_buf_plane_count: u32,
    drm_modifier: u64,
    dma_buf_objects: [i32; LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT],
    dma_buf_planes: [DmaBufPlaneView; LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT],
}

#[repr(C)]
pub(crate) struct VideoFrameView {
    id: u64,
    sender_id: u64,
    timestamp: DurationRepresentation,
    duration: DurationRepresentation,
    width: u32,
    height: u32,
    color_metadata: FfiColorMetadata,
    bit_depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
    has_alpha_type: bool,
    alpha_type: u8,
    has_attached_alpha: bool,
    attached_alpha_bit_depth: u8,
    pixels: PixelsView,
    attached_alpha_pixels: PixelsView,
}

const _: () = assert!(size_of::<PixelsView>() == 136);
const _: () = assert!(offset_of!(PixelsView, surface_id) == 32);
const _: () = assert!(offset_of!(VideoFrameView, bit_depth) == 112);
const _: () = assert!(offset_of!(VideoFrameView, pixels) == 120);
const _: () = assert!(size_of::<VideoFrameView>() == 120 + 2 * size_of::<PixelsView>());

fn no_pixels_view() -> PixelsView {
    PixelsView {
        shared_memory: -1,
        shared_memory_size: 0,
        mapping: std::ptr::null(),
        mapping_size: 0,
        surface_id: 0,
        surface_width: 0,
        surface_height: 0,
        drm_format: 0,
        dma_buf_object_count: 0,
        dma_buf_plane_count: 0,
        drm_modifier: 0,
        dma_buf_objects: [-1; LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT],
        dma_buf_planes: [DmaBufPlaneView::default(); LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT],
    }
}

// Only a frame in a surface has pixels in the view.
fn video_frame_view(frame: &VideoFrame) -> VideoFrameView {
    let mut pixels = no_pixels_view();
    if let Some(surface) = frame.surface() {
        let dma_buf = surface.dma_buf();
        pixels.surface_id = surface.id();
        pixels.surface_width = surface.size().width();
        pixels.surface_height = surface.size().height();
        pixels.drm_format = dma_buf.drm_format;
        pixels.drm_modifier = dma_buf.modifier;
        pixels.dma_buf_object_count = dma_buf.objects.len() as u32;
        pixels.dma_buf_plane_count = dma_buf.planes.len() as u32;
        for (object_view, object) in pixels.dma_buf_objects.iter_mut().zip(&dma_buf.objects) {
            *object_view = object.0.as_raw_fd();
        }
        for (plane_view, plane) in pixels.dma_buf_planes.iter_mut().zip(&dma_buf.planes) {
            *plane_view = DmaBufPlaneView {
                object_index: plane.object_index,
                offset: plane.offset,
                pitch: plane.pitch,
            };
        }
    }
    VideoFrameView {
        id: frame.id(),
        sender_id: frame.storage().sender_id(),
        timestamp: frame.timestamp().to_shared_memory_representation(),
        duration: frame.duration().to_shared_memory_representation(),
        width: frame.width(),
        height: frame.height(),
        color_metadata: FfiColorMetadata::from_color_metadata(frame.color_metadata()),
        bit_depth: frame.bit_depth(),
        subsampling_x: frame.subsampling().x(),
        subsampling_y: frame.subsampling().y(),
        has_alpha_type: frame.alpha_type().is_some(),
        alpha_type: frame.alpha_type().map_or(0, |alpha_type| alpha_type as u8),
        has_attached_alpha: false,
        attached_alpha_bit_depth: 0,
        pixels,
        attached_alpha_pixels: no_pixels_view(),
    }
}

fn decode_first_frame(data: &[u8]) -> DecoderErrorOr<Arc<VideoFrame>> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(data);
    let demuxer = libmedia_rust::demuxer_registry::create_demuxer(&stream)?;
    let track = demuxer
        .get_preferred_track_for_type(TrackType::Video)?
        .ok_or_else(|| DecoderError::with_description(DecoderErrorCategory::Invalid, "No video track"))?;
    let mut reader = demuxer.create_context_for_track(&track)?;

    let first_sample = reader.get_next_sample_for_track()?;
    let mut decoder = FFmpegVulkanVideoDecoder::try_create(
        first_sample.codec_id(),
        first_sample.new_codec_configuration().unwrap_or_default(),
    )?;
    decoder.receive_coded_data(&first_sample, DecodeIntent::Output)?;
    let color_metadata = track.video_data().color_metadata;
    loop {
        match decoder.take_next_output(&color_metadata, None) {
            Err(error) if error.category() == DecoderErrorCategory::NeedsMoreInput => {}
            result => return result,
        }
        match reader.get_next_sample_for_track() {
            Ok(sample) => decoder.receive_coded_data(&sample, DecodeIntent::Output)?,
            Err(_) => decoder.signal_end_of_stream(),
        }
    }
}

// Decodes the first frame of the preferred video track with the Vulkan decoder, and writes the view of it. Returns the
// frame with one reference, which ladybird_media_test_video_frame_release() gives back, or null after writing the
// error.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_decode_first_video_frame_with_vulkan(
    data: *const u8,
    size: usize,
    view: *mut VideoFrameView,
    error_context: *mut c_void,
    write_error: WriteError,
) -> *const VideoFrame {
    let errors = ErrorSink {
        context: error_context,
        write: write_error,
    };
    // SAFETY: The caller passes `size` readable bytes, which the stream copies.
    let data = unsafe { ak::slice_from_raw_parts(data, size) };
    let Some(frame) = errors.result(decode_first_frame(data)) else {
        return std::ptr::null();
    };
    // SAFETY: The caller passes a view to write to.
    unsafe { view.write(video_frame_view(&frame)) };
    Arc::into_raw(frame)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_media_test_video_frame_release(frame: *const VideoFrame) {
    // SAFETY: The caller gives back the reference that the decode function handed over.
    drop(unsafe { Arc::from_raw(frame) });
}
