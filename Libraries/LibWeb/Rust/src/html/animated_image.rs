/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The decoded image data of an animated raster image. The compositor moves through its frames by itself, from the encoded
//! data of the image, so the main thread only keeps when the animation started, and the first frame for script.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data

use core::ffi::c_void;
use core::ptr::NonNull;

use libgfx_rust::image_frame::ImageFrameHandle;

use crate::painting::drawn_image::EncodedImageHandle;

pub struct AnimatedImage {
    image: EncodedImageHandle,
    // FIXME: This should account for if the file specifies a default frame other than the first frame e.g. the
    //        "static image" in APNG or the "primary image item" in AVIF.
    first_frame: ImageFrameHandle,
}

impl AnimatedImage {
    /// # Safety
    ///
    /// C++ must hand over the frame, and the `Web::Compositor::EncodedImage` of the id and size of encoded data, whose first
    /// frame it is.
    pub unsafe fn adopt(
        image: NonNull<c_void>,
        id: u64,
        encoded_data_size: usize,
        first_frame: NonNull<c_void>,
    ) -> Self {
        // SAFETY: Guaranteed by the caller.
        let first_frame = unsafe { ImageFrameHandle::adopt(first_frame.as_ptr()) };
        let natural_size = (first_frame.width(), first_frame.height());
        Self {
            // SAFETY: Guaranteed by the caller.
            image: unsafe { EncodedImageHandle::adopt(image, id, natural_size, encoded_data_size) },
            first_frame,
        }
    }

    pub(crate) fn image(&self) -> &EncodedImageHandle {
        &self.image
    }

    /// The `Web::Compositor::EncodedImage`, which this keeps alive.
    pub fn image_as_raw(&self) -> *const c_void {
        self.image.as_raw()
    }

    pub fn first_frame(&self) -> &ImageFrameHandle {
        &self.first_frame
    }

    pub fn external_memory_size(&self) -> usize {
        self.first_frame.size_in_bytes() + self.image.encoded_data_size()
    }

    /// Has the image start over from its first frame, or stay on the frame it shows.
    pub fn set_is_animating(&self, is_animating: bool) {
        self.image.set_is_animating(is_animating);
    }
}
