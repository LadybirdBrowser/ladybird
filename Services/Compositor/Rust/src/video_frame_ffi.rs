/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use ak::error::ErrorOr;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
#[cfg(any(target_os = "macos", windows))]
use core::ffi::c_void;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libmedia_rust::color::color_metadata::{ColorMetadata, FfiColorMetadata};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame::{VideoFrame, VideoFramePixels};
use libmedia_rust::video_frame_metadata::{VideoFrameMetadata, frame_plane_layout};
use libmedia_rust::video_frame_pool::{VideoFrameStorage, create_received_video_frame};
use std::mem::offset_of;
use std::sync::Arc;

// A frame as C++ sees it, which is declared the same in Compositor/RustVideoFrame.h. A frame is handed to C++ as the
// pointer that Arc::into_raw() gives, which carries one reference.

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VideoFrameDmaBufPlaneView {
    object_index: u32,
    offset: u32,
    pitch: u32,
}

#[cfg(target_os = "linux")]
const MAXIMUM_DMA_BUF_PLANE_COUNT: usize = libmedia_rust::video_surface::LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT;

// Where the pixels of a frame are, or those of its attached alpha. Everything is borrowed from the frame.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoFramePixelsView {
    // The buffer's file descriptor, or its HANDLE on Windows. It is -1 for pixels in a surface.
    shared_memory: isize,
    shared_memory_size: u64,
    // The buffer as this process has it mapped, which is null unless another process sent the frame.
    mapping: *const u8,
    mapping_size: usize,

    // The rest is zero for pixels in a buffer.
    surface_id: u64,
    surface_width: i32,
    surface_height: i32,
    // An IOSurfaceRef.
    #[cfg(target_os = "macos")]
    io_surface: *mut c_void,
    #[cfg(target_os = "linux")]
    drm_format: u32,
    #[cfg(target_os = "linux")]
    dma_buf_object_count: u32,
    #[cfg(target_os = "linux")]
    dma_buf_plane_count: u32,
    #[cfg(target_os = "linux")]
    drm_modifier: u64,
    // File descriptors.
    #[cfg(target_os = "linux")]
    dma_buf_objects: [i32; MAXIMUM_DMA_BUF_PLANE_COUNT],
    #[cfg(target_os = "linux")]
    dma_buf_planes: [VideoFrameDmaBufPlaneView; MAXIMUM_DMA_BUF_PLANE_COUNT],
    // The NT handle that a Direct3D 12 texture is shared through.
    #[cfg(windows)]
    shared_texture: *mut c_void,
    #[cfg(windows)]
    shared_texture_bit_depth: u8,
}

#[repr(C)]
pub struct VideoFrameView {
    id: u64,
    // Tells the frames one peer sent apart from every other peer's in this process, and is 0 for frames decoded here.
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
    pixels: VideoFramePixelsView,
    // Unset unless the frame has attached alpha.
    attached_alpha_pixels: VideoFramePixelsView,
}

const _: () = assert!(offset_of!(VideoFramePixelsView, shared_memory) == 0);
const _: () = assert!(offset_of!(VideoFramePixelsView, shared_memory_size) == 8);
const _: () = assert!(offset_of!(VideoFramePixelsView, mapping) == 16);
const _: () = assert!(offset_of!(VideoFramePixelsView, mapping_size) == 24);
const _: () = assert!(offset_of!(VideoFramePixelsView, surface_id) == 32);
const _: () = assert!(offset_of!(VideoFramePixelsView, surface_width) == 40);
const _: () = assert!(offset_of!(VideoFramePixelsView, surface_height) == 44);
#[cfg(target_os = "macos")]
const _: () = assert!(size_of::<VideoFramePixelsView>() == 56);
#[cfg(target_os = "linux")]
const _: () = assert!(size_of::<VideoFramePixelsView>() == 136);
#[cfg(windows)]
const _: () = assert!(size_of::<VideoFramePixelsView>() == 64);
const _: () = assert!(offset_of!(VideoFrameView, timestamp) == 16);
const _: () = assert!(offset_of!(VideoFrameView, width) == 48);
const _: () = assert!(offset_of!(VideoFrameView, color_metadata) == 56);
const _: () = assert!(offset_of!(VideoFrameView, bit_depth) == 112);
const _: () = assert!(offset_of!(VideoFrameView, attached_alpha_bit_depth) == 118);
const _: () = assert!(offset_of!(VideoFrameView, pixels) == 120);
const _: () = assert!(size_of::<VideoFrameView>() == 120 + 2 * size_of::<VideoFramePixelsView>());

fn no_pixels_view() -> VideoFramePixelsView {
    VideoFramePixelsView {
        shared_memory: -1,
        shared_memory_size: 0,
        mapping: std::ptr::null(),
        mapping_size: 0,
        surface_id: 0,
        surface_width: 0,
        surface_height: 0,
        #[cfg(target_os = "macos")]
        io_surface: std::ptr::null_mut(),
        #[cfg(target_os = "linux")]
        drm_format: 0,
        #[cfg(target_os = "linux")]
        dma_buf_object_count: 0,
        #[cfg(target_os = "linux")]
        dma_buf_plane_count: 0,
        #[cfg(target_os = "linux")]
        drm_modifier: 0,
        #[cfg(target_os = "linux")]
        dma_buf_objects: [-1; MAXIMUM_DMA_BUF_PLANE_COUNT],
        #[cfg(target_os = "linux")]
        dma_buf_planes: [VideoFrameDmaBufPlaneView::default(); MAXIMUM_DMA_BUF_PLANE_COUNT],
        #[cfg(windows)]
        shared_texture: std::ptr::null_mut(),
        #[cfg(windows)]
        shared_texture_bit_depth: 0,
    }
}

fn pixels_view(storage: &VideoFrameStorage) -> VideoFramePixelsView {
    let mut view = no_pixels_view();

    if let Some((size, file)) = storage.pixel_buffer().and_then(|buffer| buffer.shared_memory.as_ref()) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            view.shared_memory = file.as_raw_fd() as isize;
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            view.shared_memory = file.as_raw_handle() as isize;
        }
        view.shared_memory_size = *size;
    }
    if let Some(mapping) = storage.pixel_mapping() {
        view.mapping = mapping.as_ptr();
        view.mapping_size = mapping.len();
    }

    if let Some(surface) = storage.surface() {
        view.surface_id = surface.id();
        view.surface_width = surface.size().width();
        view.surface_height = surface.size().height();
        #[cfg(target_os = "macos")]
        {
            view.io_surface = surface.io_surface().core_foundation_pointer();
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let dma_buf = surface.dma_buf();
            view.drm_format = dma_buf.drm_format;
            view.drm_modifier = dma_buf.modifier;
            view.dma_buf_object_count = dma_buf.objects.len().min(MAXIMUM_DMA_BUF_PLANE_COUNT) as u32;
            view.dma_buf_plane_count = dma_buf.planes.len().min(MAXIMUM_DMA_BUF_PLANE_COUNT) as u32;
            for (object_view, object) in view.dma_buf_objects.iter_mut().zip(&dma_buf.objects) {
                *object_view = object.0.as_raw_fd();
            }
            for (plane_view, plane) in view.dma_buf_planes.iter_mut().zip(&dma_buf.planes) {
                *plane_view = VideoFrameDmaBufPlaneView {
                    object_index: plane.object_index,
                    offset: plane.offset,
                    pitch: plane.pitch,
                };
            }
        }
        #[cfg(windows)]
        {
            view.shared_texture = surface.shared_texture_handle().0.as_raw() as *mut c_void;
            view.shared_texture_bit_depth = surface.bit_depth();
        }
    }
    view
}

fn video_frame_view(frame: &VideoFrame) -> VideoFrameView {
    let attached_alpha = frame.attached_alpha();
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
        has_attached_alpha: attached_alpha.is_some(),
        attached_alpha_bit_depth: attached_alpha.map_or(0, |attached_alpha| attached_alpha.bit_depth),
        pixels: pixels_view(frame.storage()),
        attached_alpha_pixels: attached_alpha
            .map_or_else(no_pixels_view, |attached_alpha| pixels_view(&attached_alpha.storage)),
    }
}

fn create_in_new_buffer(
    size: IntSize,
    bit_depth: u8,
    subsampling: Subsampling,
    sender_id: u64,
) -> ErrorOr<Arc<VideoFrame>> {
    let layout = frame_plane_layout(size, bit_depth, subsampling, false)?;
    let buffer = AnonymousBuffer::create(layout.total_byte_count)?;
    let metadata = VideoFrameMetadata {
        timestamp: Duration::zero(),
        duration: Duration::zero(),
        size,
        bit_depth,
        subsampling,
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    };
    create_received_video_frame(&metadata, VideoFramePixels::SharedMemory(buffer), None, sender_id, None)
}

// Makes a frame in a new buffer of zeroed samples, which is mapped as the buffer of a frame from another process is.
// Answers the frame with one reference, or null if there can be no such frame.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_media_rust_video_frame_create_in_new_buffer(
    width: i32,
    height: i32,
    bit_depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
    sender_id: u64,
) -> *const VideoFrame {
    abort_on_panic(|| {
        let subsampling = Subsampling::new(subsampling_x, subsampling_y);
        match create_in_new_buffer(IntSize::new(width, height), bit_depth, subsampling, sender_id) {
            Ok(frame) => Arc::into_raw(frame),
            Err(_) => std::ptr::null(),
        }
    })
}

// The frame must be a pointer that Arc::into_raw() gave, to a frame that is still alive.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_media_rust_video_frame_retain(frame: *const VideoFrame) {
    abort_on_panic(|| {
        // SAFETY: The caller holds a reference to the frame, which was made by an Arc.
        unsafe { Arc::increment_strong_count(frame) };
    });
}

// The frame must be a pointer that Arc::into_raw() gave, and the caller gives up one reference to it.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_media_rust_video_frame_release(frame: *const VideoFrame) {
    abort_on_panic(|| {
        // SAFETY: The caller owns the reference that it gives up, to a frame that was made by an Arc.
        unsafe { Arc::decrement_strong_count(frame) };
    });
}

// The frame must be alive, and the view writable. What the view borrows lives until the frame's last reference goes.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_media_rust_video_frame_view(frame: *const VideoFrame, view: *mut VideoFrameView) {
    abort_on_panic(|| {
        // SAFETY: The caller holds a reference to the frame, and passes a view to write to.
        unsafe { view.write(video_frame_view(&*frame)) };
    });
}

#[cfg(test)]
mod tests;
