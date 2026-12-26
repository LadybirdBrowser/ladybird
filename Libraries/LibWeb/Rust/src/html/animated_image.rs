/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The decoded image data of an animated raster image. The compositor moves through its frames by itself, from the encoded
//! data of the image, so the main thread only keeps when the animation started, and the first frame for script.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data

use core::cell::OnceCell;
use core::ffi::c_void;

use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::image_frame::ImageFrameHandle;

use super::bitmap_image::{UnpremultipliedFrame, decode_frame, is_opaque};
use crate::painting::drawn_image::EncodedImageHandle;

pub struct AnimatedImage {
    unpremultiplied: UnpremultipliedFrame,
    opaque: OnceCell<bool>,
    image: EncodedImageHandle,
    // FIXME: This should account for if the file specifies a default frame other than the first frame e.g. the
    //        "static image" in APNG or the "primary image item" in AVIF.
    first_frame: ImageFrameHandle,
}

impl AnimatedImage {
    pub fn new(
        first_frame: ImageFrameHandle,
        frame_durations_in_milliseconds: &[u32],
        loop_count: u32,
        encoded_data: AnonymousBuffer,
    ) -> Self {
        Self {
            unpremultiplied: UnpremultipliedFrame::default(),
            opaque: OnceCell::new(),
            image: EncodedImageHandle::new_animated(
                &first_frame,
                frame_durations_in_milliseconds,
                loop_count,
                encoded_data,
            ),
            first_frame,
        }
    }

    pub(crate) fn image(&self) -> &EncodedImageHandle {
        &self.image
    }

    /// The image for C++ to hand back while this lives.
    pub fn image_as_raw(&self) -> *const c_void {
        self.image.as_raw()
    }

    pub fn frame_count_and_loop_count(&self) -> (usize, u32) {
        self.image.frame_count_and_loop_count()
    }

    pub fn first_frame(&self) -> &ImageFrameHandle {
        &self.first_frame
    }

    pub fn unpremultiplied_first_frame(&self) -> *const c_void {
        let frame = &self.first_frame;
        self.unpremultiplied
            .get()
            .or_else(|| {
                if *self.opaque.get_or_init(|| is_opaque(frame)) {
                    return None;
                }
                let size = (frame.width(), frame.height());
                self.unpremultiplied
                    .decode(|| decode_frame(self.image.encoded_data(), size, false, 0))
                    .map(|decoded| self.unpremultiplied.store(decoded))
            })
            .unwrap_or_else(|| frame.as_raw())
    }

    pub fn external_memory_size(&self) -> usize {
        self.first_frame.size_in_bytes() + self.image.encoded_data_size() + self.unpremultiplied.size_in_bytes()
    }

    /// Has the image start over from its first frame, or stay on the frame it shows.
    pub fn set_is_animating(&self, is_animating: bool) {
        self.image.set_is_animating(is_animating);
    }
}
