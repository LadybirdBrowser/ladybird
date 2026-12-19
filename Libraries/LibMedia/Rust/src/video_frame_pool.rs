/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::{AlphaType, IntSize};
use crate::subsampling::Subsampling;
use crate::video_frame::{AttachedAlpha, VideoFrame, VideoFramePixels};
use crate::video_frame_metadata::{VideoFrameMetadata, frame_plane_layout};
use crate::video_surface::VideoSurface;
use ak::error::{Error, ErrorOr};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping};
use std::mem::ManuallyDrop;
use std::sync::Arc;

pub type VideoFrameReleaseCallback = Box<dyn FnOnce() + Send>;

// Holds a frame's pixels until the last frame sharing them is dropped, then runs the release callback once, on
// whichever thread dropped it.
pub struct VideoFrameStorage {
    pixels: ManuallyDrop<VideoFramePixels>,
    // Set for pixels whose handle belongs to what the release callback lets go of.
    pixels_are_borrowed: bool,
    // The pixels of a buffer that another process sent, which are mapped to check that the buffer holds them.
    pixel_mapping: Option<SharedMemoryMapping>,
    sender_id: u64,
    on_release: Option<VideoFrameReleaseCallback>,
}

// SAFETY: The mapping is only read, and the release callback is only reached when the storage is dropped.
unsafe impl Sync for VideoFrameStorage {}

impl VideoFrameStorage {
    pub fn new(pixels: VideoFramePixels, sender_id: u64, on_release: Option<VideoFrameReleaseCallback>) -> Self {
        Self {
            pixels: ManuallyDrop::new(pixels),
            pixels_are_borrowed: false,
            pixel_mapping: None,
            sender_id,
            on_release,
        }
    }

    // For a buffer whose handle the storage must not close. Whatever the release callback lets go of owns the handle,
    // which must stay open until the release callback has run.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn new_borrowing_buffer(
        pixels: ManuallyDrop<VideoFramePixels>,
        sender_id: u64,
        on_release: VideoFrameReleaseCallback,
    ) -> Self {
        assert!(matches!(*pixels, VideoFramePixels::SharedMemory(_)));
        Self {
            pixels,
            pixels_are_borrowed: true,
            pixel_mapping: None,
            sender_id,
            on_release: Some(on_release),
        }
    }

    pub fn pixels(&self) -> &VideoFramePixels {
        &self.pixels
    }

    // Tells the frames one peer sent apart from every other peer's in this process, and is 0 for frames decoded here.
    pub fn sender_id(&self) -> u64 {
        self.sender_id
    }

    // Invalid when a surface holds the pixels instead.
    pub fn pixel_buffer(&self) -> Option<&AnonymousBuffer> {
        match self.pixels() {
            VideoFramePixels::SharedMemory(buffer) => Some(buffer),
            VideoFramePixels::Surface(_) => None,
        }
    }

    // Null when a buffer holds the pixels instead.
    pub fn surface(&self) -> Option<&Arc<VideoSurface>> {
        match self.pixels() {
            VideoFramePixels::SharedMemory(_) => None,
            VideoFramePixels::Surface(surface) => Some(surface),
        }
    }

    // The pixels of a frame that was received from another process, which may change at any time. Absent when a
    // surface holds the pixels, and for a frame that was made in this process.
    pub fn pixel_mapping(&self) -> Option<&SharedMemoryMapping> {
        self.pixel_mapping.as_ref()
    }

    // Maps the pixels of a buffer. Mapping fails for a buffer whose memory is smaller than the size it claims. The
    // storage is made whether or not mapping fails, so that dropping it releases the pixels.
    fn create_received(
        pixels: VideoFramePixels,
        sender_id: u64,
        on_release: Option<VideoFrameReleaseCallback>,
    ) -> (Arc<Self>, ErrorOr<()>) {
        let mut storage = Self::new(pixels, sender_id, on_release);
        let mut mapped = Ok(());
        if let Some(buffer) = storage.pixel_buffer() {
            match buffer.map_read_only() {
                Ok(mapping) => storage.pixel_mapping = Some(mapping),
                Err(_) => mapped = Err(Error::from_string_literal("Invalid video frame buffer")),
            }
        }
        (Arc::new(storage), mapped)
    }
}

impl std::fmt::Debug for VideoFrameStorage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VideoFrameStorage")
            .field("sender_id", &self.sender_id)
            .finish_non_exhaustive()
    }
}

impl Drop for VideoFrameStorage {
    fn drop(&mut self) {
        if let Some(on_release) = self.on_release.take() {
            on_release();
        }
        if !self.pixels_are_borrowed {
            // SAFETY: The pixels are not used again, as this is being dropped.
            unsafe { ManuallyDrop::drop(&mut self.pixels) };
        }
    }
}

// Checks that the planes laid out within a frame's buffer fit its capacity.
fn validate_planes_in_buffer(
    storage: &VideoFrameStorage,
    size: IntSize,
    bit_depth: u8,
    subsampling: Subsampling,
    alpha_type: Option<AlphaType>,
) -> ErrorOr<()> {
    let buffer_size = storage.pixel_mapping().map_or(0, SharedMemoryMapping::len);
    if buffer_size == 0 {
        return Err(Error::from_string_literal("Invalid video frame buffer"));
    }

    let layout = frame_plane_layout(size, bit_depth, subsampling, alpha_type.is_some())?;
    if layout.total_byte_count > buffer_size {
        return Err(Error::from_string_literal("Video frame format does not fit its buffer"));
    }
    Ok(())
}

// Refuses storage whose first plane could not hold the luma of a picture of the size and depth given.
pub fn validate_attached_video_frame_alpha(storage: &VideoFrameStorage, size: IntSize, bit_depth: u8) -> ErrorOr<()> {
    if let Some(surface) = storage.surface() {
        let surface_size = surface.size();
        if size.width() > surface_size.width() || size.height() > surface_size.height() {
            return Err(Error::from_string_literal("Video frame alpha does not fit its surface"));
        }
        return Ok(());
    }
    let Some(buffer) = storage.pixel_buffer().filter(|buffer| buffer.shared_memory.is_some()) else {
        return Err(Error::from_string_literal("Invalid video frame alpha buffer"));
    };
    // A buffer that another process sent is only as large as the memory that was mapped of it.
    let buffer_size = match storage.pixel_mapping() {
        Some(mapping) => mapping.len() as u64,
        None => buffer.size(),
    };
    // The luma plane comes first in a buffer, whatever the chroma planes after it are.
    let luma_size = frame_plane_layout(size, bit_depth, Subsampling::yuv420(), false)?.y_size;
    if luma_size as u64 > buffer_size {
        return Err(Error::from_string_literal("Video frame alpha does not fit its buffer"));
    }
    Ok(())
}

// Refuses a frame the pixels could not hold, releasing them. The release callback covers the attached alpha too.
pub fn create_received_video_frame(
    metadata: &VideoFrameMetadata,
    pixels: VideoFramePixels,
    attached_alpha_pixels: Option<VideoFramePixels>,
    sender_id: u64,
    on_release: Option<VideoFrameReleaseCallback>,
) -> ErrorOr<Arc<VideoFrame>> {
    let (storage, mapped) = VideoFrameStorage::create_received(pixels, sender_id, on_release);

    if !metadata.is_valid() {
        return Err(Error::from_string_literal(
            "Video frame metadata describes a frame that could not have been decoded",
        ));
    }
    if metadata.attached_alpha_bit_depth.is_some() != attached_alpha_pixels.is_some() {
        return Err(Error::from_string_literal(
            "Video frame metadata and its pixels disagree on attached alpha",
        ));
    }

    let mut alpha_type_in_storage = None;
    if attached_alpha_pixels.is_none() {
        alpha_type_in_storage = metadata.alpha_type;
    }

    if let Some(surface) = storage.surface() {
        let surface_size = surface.size();
        if metadata.subsampling != surface.subsampling()
            || metadata.size.width() > surface_size.width()
            || metadata.size.height() > surface_size.height()
        {
            return Err(Error::from_string_literal(
                "Video frame metadata does not match its surface",
            ));
        }
        if alpha_type_in_storage.is_some() != surface.has_alpha() {
            return Err(Error::from_string_literal(
                "Video frame metadata and its surface disagree on alpha",
            ));
        }
    } else {
        mapped?;
        validate_planes_in_buffer(
            &storage,
            metadata.size,
            metadata.bit_depth,
            metadata.subsampling,
            alpha_type_in_storage,
        )?;
    }

    let frame = VideoFrame::new(
        metadata.timestamp,
        metadata.duration,
        metadata.size.to_type(),
        metadata.bit_depth,
        metadata.subsampling,
        metadata.color_metadata,
        storage,
        alpha_type_in_storage,
    );
    let Some(attached_alpha_pixels) = attached_alpha_pixels else {
        return Ok(Arc::new(frame));
    };
    // The sender releases the attached alpha along with the frame's own pixels, so those are held for as long.
    let color_storage = frame.storage().clone();
    let (alpha_storage, alpha_mapped) = VideoFrameStorage::create_received(
        attached_alpha_pixels,
        sender_id,
        Some(Box::new(move || drop(color_storage))),
    );
    alpha_mapped?;
    frame.with_attached_alpha(
        AttachedAlpha {
            storage: alpha_storage,
            bit_depth: metadata.attached_alpha_bit_depth.unwrap(),
        },
        metadata.alpha_type.unwrap(),
    )
}

#[cfg(test)]
mod tests;
