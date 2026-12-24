/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::anonymous_buffer::{AnonymousBuffer, RawSharedMemoryHandle, into_raw_shared_memory_handle};
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

unsafe extern "C" {
    /// A new still image for the caller to destroy, which takes over the memory of the encoded data. Writes the id by which
    /// display lists name it.
    fn web_encoded_image_create(
        natural_width: i32,
        natural_height: i32,
        can_decode_at_reduced_sizes: bool,
        encoded_data: RawSharedMemoryHandle,
        encoded_data_size: u64,
        id: &mut u64,
    ) -> NonNull<c_void>;
    /// As above, for an animated image. Its first frame, a Gfx::DecodedImageFrame, has the size of the image.
    fn web_encoded_image_create_animated(
        first_frame: *const c_void,
        frame_durations_in_milliseconds: ak::Span<'_, u32>,
        loop_count: u32,
        encoded_data: RawSharedMemoryHandle,
        encoded_data_size: u64,
        id: &mut u64,
    ) -> NonNull<c_void>;
    fn web_encoded_image_destroy(image: *mut c_void);
    /// The memory of the encoded data, which the image keeps.
    fn web_encoded_image_encoded_data(image: *const c_void) -> RawSharedMemoryHandle;
    fn web_encoded_image_set_pixels(image: *mut c_void, frame: *const c_void);
    /// Has the animated image start over from now, or stop.
    fn web_encoded_image_set_is_animating(image: *mut c_void, is_animating: bool);
}

struct EncodedImage {
    raw: NonNull<c_void>,
    id: u64,
    natural_size: (i32, i32),
    encoded_data_size: usize,
}

// SAFETY: This owns a Web::Compositor::EncodedImage, which guards what changes of it with a lock.
unsafe impl Send for EncodedImage {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for EncodedImage {}

impl Drop for EncodedImage {
    fn drop(&mut self) {
        // SAFETY: This owns the image.
        unsafe { web_encoded_image_destroy(self.raw.as_ptr()) };
    }
}

/// A `Web::Compositor::EncodedImage`: an image with the data it is decoded from, which the compositor has decoded while its
/// display lists draw it.
#[derive(Clone)]
pub(crate) struct EncodedImageHandle(Arc<EncodedImage>);

impl EncodedImageHandle {
    /// A new still image without pixels. The encoded data must hold bytes.
    pub(crate) fn new(
        natural_size: (i32, i32),
        can_decode_at_reduced_sizes: bool,
        encoded_data: AnonymousBuffer,
    ) -> Self {
        Self::create(natural_size, encoded_data, |encoded_data, encoded_data_size, id| {
            // SAFETY: C++ takes the encoded data over.
            unsafe {
                web_encoded_image_create(
                    natural_size.0,
                    natural_size.1,
                    can_decode_at_reduced_sizes,
                    encoded_data,
                    encoded_data_size,
                    id,
                )
            }
        })
    }

    /// A new animated image, which stays on its first frame until it is told to move. The encoded data must hold bytes.
    pub(crate) fn new_animated(
        first_frame: &ImageFrameHandle,
        frame_durations_in_milliseconds: &[u32],
        loop_count: u32,
        encoded_data: AnonymousBuffer,
    ) -> Self {
        let natural_size = (first_frame.width(), first_frame.height());
        Self::create(natural_size, encoded_data, |encoded_data, encoded_data_size, id| {
            // SAFETY: C++ copies the frame and the durations, and takes the encoded data over.
            unsafe {
                web_encoded_image_create_animated(
                    first_frame.as_raw(),
                    ak::Span::new(frame_durations_in_milliseconds),
                    loop_count,
                    encoded_data,
                    encoded_data_size,
                    id,
                )
            }
        })
    }

    fn create(
        natural_size: (i32, i32),
        encoded_data: AnonymousBuffer,
        create: impl FnOnce(RawSharedMemoryHandle, u64, &mut u64) -> NonNull<c_void>,
    ) -> Self {
        let (encoded_data_size, encoded_data) = encoded_data.shared_memory.expect("a decoded image has encoded data");
        let mut id = 0;
        let raw = create(into_raw_shared_memory_handle(encoded_data), encoded_data_size, &mut id);
        Self(Arc::new(EncodedImage {
            raw,
            id,
            natural_size,
            encoded_data_size: encoded_data_size as usize,
        }))
    }

    /// The id by which display lists name the image.
    pub(crate) fn id(&self) -> u64 {
        self.0.id
    }

    pub(crate) fn as_raw(&self) -> *const c_void {
        self.0.raw.as_ptr()
    }

    pub(crate) fn encoded_data(&self) -> AnonymousBuffer {
        // SAFETY: The handle keeps the image live, and the image its encoded data.
        unsafe {
            let encoded_data = web_encoded_image_encoded_data(self.as_raw());
            AnonymousBuffer::share_lent(encoded_data, self.encoded_data_size() as u64)
        }
    }

    pub(crate) fn encoded_data_size(&self) -> usize {
        self.0.encoded_data_size
    }

    /// Has the animated image start over from its first frame, or stay on the frame it shows.
    pub(crate) fn set_is_animating(&self, is_animating: bool) {
        // SAFETY: The handle keeps the image live.
        unsafe { web_encoded_image_set_is_animating(self.0.raw.as_ptr(), is_animating) };
    }

    /// Has a compositor that is yet to hear of the image start out with `frame`, if any.
    pub(crate) fn set_pixels(&self, frame: Option<&ImageFrameHandle>) {
        // SAFETY: The handle keeps the image live, and the frame, if any, is live for the call.
        unsafe {
            web_encoded_image_set_pixels(
                self.0.raw.as_ptr(),
                frame.map_or(std::ptr::null(), ImageFrameHandle::as_raw),
            );
        }
    }
}

impl PartialEq for EncodedImageHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for EncodedImageHandle {}

impl std::fmt::Debug for EncodedImageHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("EncodedImageHandle").field(&self.id()).finish()
    }
}

/// An image that display lists draw, under the id their commands name it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DrawnImage {
    /// The pixels of a frame, which are the image's own.
    Frame(ImageFrameHandle),
    Encoded(EncodedImageHandle),
}

/// Mirrors `Web::Compositor::FfiDrawnImage`. One of the pointers is null.
#[repr(C)]
pub(crate) struct FfiDrawnImage {
    frame: *const c_void,
    encoded_image: *const c_void,
}

impl DrawnImage {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Frame(frame) => frame.id(),
            Self::Encoded(image) => image.id(),
        }
    }

    /// The size of the image in its own pixels, which commands name parts of it in.
    pub(crate) fn natural_size(&self) -> (i32, i32) {
        match self {
            Self::Frame(frame) => (frame.width(), frame.height()),
            Self::Encoded(image) => image.0.natural_size,
        }
    }

    /// The image as C++ reads it, for as long as this lives.
    pub(crate) fn to_ffi(&self) -> FfiDrawnImage {
        match self {
            Self::Frame(frame) => FfiDrawnImage {
                frame: frame.as_raw(),
                encoded_image: std::ptr::null(),
            },
            Self::Encoded(image) => FfiDrawnImage {
                frame: std::ptr::null(),
                encoded_image: image.as_raw(),
            },
        }
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_create(
        _: i32,
        _: i32,
        _: bool,
        _: super::RawSharedMemoryHandle,
        _: u64,
        _: &mut u64,
    ) -> NonNull<c_void> {
        NonNull::dangling()
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_create_animated(
        _: *const c_void,
        _: ak::Span<'_, u32>,
        _: u32,
        _: super::RawSharedMemoryHandle,
        _: u64,
        _: &mut u64,
    ) -> NonNull<c_void> {
        NonNull::dangling()
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_destroy(_: *mut c_void) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_encoded_data(_: *const c_void) -> super::RawSharedMemoryHandle {
        unreachable!("no test decodes an image")
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_set_pixels(_: *mut c_void, _: *const c_void) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_encoded_image_set_is_animating(_: *mut c_void, _: bool) {}
}
