/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::compositor::registered_resources::{change_encoded_image, unregister_encoded_image};
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::ImageFrameResourceId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::SetImageAnimationStartTime;
use libcompositing_rust::ipc_types::{Compositing_EncodedImageResource, Compositing_ImageAnimation};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::{ImageFrameHandle, allocate_image_frame_id};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) struct EncodedImage {
    id: u64,
    natural_size: (i32, i32),
    can_decode_at_reduced_sizes: bool,
    /// The compositors hold the same memory.
    encoded_data: AnonymousBuffer,
    /// The pixels that the image has in this process, if any, which a compositor starts out with.
    pixels: Mutex<Option<ImageFrameHandle>>,
    /// Only for an animated image.
    animation: Mutex<Option<Compositing_ImageAnimation>>,
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for EncodedImage {
    fn drop(&mut self) {
        unregister_encoded_image(self.id);
    }
}

/// An image with the data it is decoded from. A compositor whose display lists draw it by its id has it decoded itself, so
/// the pixels of a still image come and go, and an animated image advances, without this process.
#[derive(Clone)]
pub(crate) struct EncodedImageHandle(Arc<EncodedImage>);

impl EncodedImageHandle {
    /// A new still image without pixels. The encoded data must hold bytes.
    pub(crate) fn new(
        natural_size: (i32, i32),
        can_decode_at_reduced_sizes: bool,
        encoded_data: AnonymousBuffer,
    ) -> Self {
        Self::create(natural_size, can_decode_at_reduced_sizes, encoded_data, None, None)
    }

    /// A new animated image, which stays on its first frame until it is told to move. The encoded data must hold bytes.
    pub(crate) fn new_animated(
        first_frame: &ImageFrameHandle,
        frame_durations_in_milliseconds: &[u32],
        loop_count: u32,
        encoded_data: AnonymousBuffer,
    ) -> Self {
        let natural_size = (first_frame.width(), first_frame.height());
        let animation = Compositing_ImageAnimation {
            frame_durations_in_milliseconds: frame_durations_in_milliseconds.to_vec(),
            loop_count,
            start_time: None,
        };
        Self::create(
            natural_size,
            false,
            encoded_data,
            Some(first_frame.clone()),
            Some(animation),
        )
    }

    fn create(
        natural_size: (i32, i32),
        can_decode_at_reduced_sizes: bool,
        encoded_data: AnonymousBuffer,
        pixels: Option<ImageFrameHandle>,
        animation: Option<Compositing_ImageAnimation>,
    ) -> Self {
        assert!(encoded_data.size() != 0, "a decoded image has encoded data");
        Self(Arc::new(EncodedImage {
            id: allocate_image_frame_id(),
            natural_size,
            can_decode_at_reduced_sizes,
            encoded_data,
            pixels: Mutex::new(pixels),
            animation: Mutex::new(animation),
        }))
    }

    /// # Safety
    ///
    /// `image` must be what `as_raw()` answered for an image that is still live.
    pub(crate) unsafe fn retain(image: *const EncodedImage) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            Arc::increment_strong_count(image);
            Self(Arc::from_raw(image))
        }
    }

    /// The image for C++ to hand back while this keeps it.
    pub(crate) fn as_raw(&self) -> *const c_void {
        Arc::as_ptr(&self.0).cast()
    }

    /// The id by which display lists name the image.
    pub(crate) fn id(&self) -> u64 {
        self.0.id
    }

    pub(crate) fn resource_id(&self) -> ImageFrameResourceId {
        ImageFrameResourceId(self.id())
    }

    pub(crate) fn encoded_data(&self) -> AnonymousBuffer {
        self.0.encoded_data.share()
    }

    pub(crate) fn encoded_data_size(&self) -> usize {
        self.0.encoded_data.size() as usize
    }

    pub(crate) fn to_message(&self) -> Compositing_EncodedImageResource {
        Compositing_EncodedImageResource {
            id: self.resource_id(),
            natural_size: IntSize {
                width: self.0.natural_size.0,
                height: self.0.natural_size.1,
            },
            can_decode_at_reduced_sizes: self.0.can_decode_at_reduced_sizes,
            encoded_data: self.encoded_data(),
            pixels: lock(&self.0.pixels).as_ref().map(ImageFrameHandle::to_message),
            animation: lock(&self.0.animation).clone(),
        }
    }

    /// Has the animated image start over from its first frame, or stay on the frame it shows.
    pub(crate) fn set_is_animating(&self, is_animating: bool) {
        let start_time = is_animating.then(MonotonicTime::now);
        let change = || {
            let mut animation = lock(&self.0.animation);
            animation.as_mut().expect("the image is animated").start_time = start_time;
        };
        change_encoded_image(self.id(), change, || SetImageAnimationStartTime {
            image_id: self.resource_id(),
            start_time,
        });
    }

    /// Has a compositor that is yet to hear of the image start out with `frame`, if any.
    pub(crate) fn set_pixels(&self, frame: Option<&ImageFrameHandle>) {
        let old_frame = std::mem::replace(&mut *lock(&self.0.pixels), frame.cloned());
        // NB: A compositor may be registering the image, and the frame is unregistered as it is dropped.
        drop(old_frame);
    }

    pub(crate) fn is_animated(&self) -> bool {
        lock(&self.0.animation).is_some()
    }

    pub(crate) fn frame_count_and_loop_count(&self) -> (usize, u32) {
        lock(&self.0.animation).as_ref().map_or((0, 0), |animation| {
            (animation.frame_durations_in_milliseconds.len(), animation.loop_count)
        })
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
}
