/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::num::NonZeroU64;
use std::ptr::NonNull;
use std::sync::Arc;

unsafe extern "C" {
    fn web_still_image_create(natural_width: i32, natural_height: i32) -> NonNull<c_void>;
    fn web_still_image_retain(image: *const c_void, out_facts: &mut FfiStillImageFacts);
    fn web_still_image_release(image: *const c_void);
    fn web_still_image_set_pixels(image: *const c_void, frame: *const c_void);
}

/// Mirrors `Web::Compositor::FfiStillImageFacts`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FfiStillImageFacts {
    id: u64,
    natural_width: i32,
    natural_height: i32,
}

struct StillImageEntry {
    raw: NonNull<c_void>,
    facts: FfiStillImageFacts,
}

// SAFETY: The entry owns a reference to a Web::Compositor::StillImage, which is atomically reference counted and guards
// what changes of it with a lock.
unsafe impl Send for StillImageEntry {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for StillImageEntry {}

impl Drop for StillImageEntry {
    fn drop(&mut self) {
        // SAFETY: The entry owns the reference that this releases.
        unsafe { web_still_image_release(self.raw.as_ptr()) };
    }
}

/// A `Web::Compositor::StillImage`: a still image that display lists draw with the pixels it has at the time, if any,
/// which the compositor is told of apart from the lists.
#[derive(Clone)]
pub(crate) struct StillImageHandle(Arc<StillImageEntry>);

impl StillImageHandle {
    /// A new image without pixels.
    pub(crate) fn new(natural_size: (i32, i32)) -> Self {
        // SAFETY: C++ hands over a reference, which goes once the handle has taken its own.
        unsafe {
            let raw = web_still_image_create(natural_size.0, natural_size.1);
            let handle = Self::retain(raw);
            web_still_image_release(raw.as_ptr());
            handle
        }
    }

    /// # Safety
    ///
    /// `image` must point to a live `Web::Compositor::StillImage`.
    pub(crate) unsafe fn retain(image: NonNull<c_void>) -> Self {
        let mut facts = FfiStillImageFacts::default();
        // SAFETY: Guaranteed by the caller.
        unsafe { web_still_image_retain(image.as_ptr(), &mut facts) };
        Self(Arc::new(StillImageEntry { raw: image, facts }))
    }

    /// The id by which display lists name the image, and a recording reports how large it draws it.
    pub(crate) fn id(&self) -> NonZeroU64 {
        NonZeroU64::new(self.0.facts.id).expect("a still image has an id")
    }

    pub(crate) fn as_raw(&self) -> *const c_void {
        self.0.raw.as_ptr()
    }

    /// Has the compositor draw the image with `frame`, or without pixels.
    pub(crate) fn set_pixels(&self, frame: Option<&ImageFrameHandle>) {
        // SAFETY: The handle keeps the image live, and the frame, if any, is live for the call.
        unsafe {
            web_still_image_set_pixels(self.as_raw(), frame.map_or(std::ptr::null(), ImageFrameHandle::as_raw));
        }
    }
}

impl PartialEq for StillImageHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for StillImageHandle {}

impl std::fmt::Debug for StillImageHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("StillImageHandle").field(&self.id()).finish()
    }
}

/// An image that display lists draw, under the id their commands name it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DrawnImage {
    /// The pixels of a frame, which are the image's own.
    Frame(ImageFrameHandle),
    Still(StillImageHandle),
}

/// Mirrors `Web::Compositor::FfiDrawnImage`. One of the pointers is null.
#[repr(C)]
pub(crate) struct FfiDrawnImage {
    frame: *const c_void,
    still_image: *const c_void,
}

impl DrawnImage {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Frame(frame) => frame.id(),
            Self::Still(image) => image.id().get(),
        }
    }

    /// The size of the image in its own pixels, which commands name parts of it in.
    pub(crate) fn natural_size(&self) -> (i32, i32) {
        match self {
            Self::Frame(frame) => (frame.width(), frame.height()),
            Self::Still(image) => (image.0.facts.natural_width, image.0.facts.natural_height),
        }
    }

    /// The image as C++ reads it, for as long as this lives.
    pub(crate) fn to_ffi(&self) -> FfiDrawnImage {
        match self {
            Self::Frame(frame) => FfiDrawnImage {
                frame: frame.as_raw(),
                still_image: std::ptr::null(),
            },
            Self::Still(image) => FfiDrawnImage {
                frame: std::ptr::null(),
                still_image: image.as_raw(),
            },
        }
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::FfiStillImageFacts;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    #[unsafe(no_mangle)]
    extern "C" fn web_still_image_create(_: i32, _: i32) -> NonNull<c_void> {
        NonNull::dangling()
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_still_image_retain(_: *const c_void, _: &mut FfiStillImageFacts) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_still_image_release(_: *const c_void) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_still_image_set_pixels(_: *const c_void, _: *const c_void) {}
}
