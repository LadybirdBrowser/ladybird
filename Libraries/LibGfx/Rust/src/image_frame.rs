/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::{Color, IntSize};
use libipc_rust::cpp_connection::{RawAttachment, encode_for_cpp};
use libipc_rust::wire::{Decode, Decoder, Encode};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

unsafe extern "C" {
    fn ladybird_gfx_decoded_image_frame_retain(
        frame: *const c_void,
        out_snapshot: *mut FfiImageFrameSnapshot,
    ) -> *mut c_void;
    fn ladybird_gfx_decoded_image_frame_release(frame: *mut c_void);
    /// Decodes a `Gfx::DecodedImageFrame` from what it goes as over IPC, taking the attachments over. Gives one allocated with
    /// `new`, with the id unless that is 0, or null.
    fn ladybird_gfx_decoded_image_frame_receive(
        bytes: ak::Span<'_, u8>,
        attachments: ak::Span<'_, RawAttachment>,
        id: u64,
    ) -> *mut c_void;
    /// Lends the receiver the frame as it goes over IPC, and hands it the attachments over.
    fn ladybird_gfx_decoded_image_frame_send(
        frame: *const c_void,
        receiver: *mut c_void,
        receive: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>),
    );
    safe fn ladybird_gfx_decoded_image_frame_allocate_id() -> u64;
    safe fn ladybird_gfx_decoded_image_frame_set_destruction_observer(observer: extern "C" fn(u64, ImageFrameIdentity));
}

/// What the copies of a frame share, as an address that only live frames have.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageFrameIdentity(*const c_void);

// SAFETY: The address is only compared.
unsafe impl Send for ImageFrameIdentity {}

/// An id that no frame has, for an image that is drawn with other frames over time.
pub fn allocate_image_frame_id() -> u64 {
    ladybird_gfx_decoded_image_frame_allocate_id()
}

/// Has the observer hear the id and the identity of every frame of the process as the last of its copies is destroyed, on
/// whichever thread that happens.
pub fn set_image_frame_destruction_observer(observer: extern "C" fn(u64, ImageFrameIdentity)) {
    ladybird_gfx_decoded_image_frame_set_destruction_observer(observer);
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfiImageFrameSnapshot {
    pub id: u64,
    pub identity: *const c_void,
    pub width: i32,
    pub height: i32,
    pub bitmap_format_value: i32,
    pub alpha_type_value: i32,
    pub pixels: *const u8,
    pub pitch: usize,
    /// How many times brighter than SDR white the image gets with its gain map on a display with room for it. 1 for an
    /// image without a gain map.
    pub gain_map_headroom: f32,
}

impl Default for FfiImageFrameSnapshot {
    fn default() -> Self {
        Self {
            id: 0,
            identity: std::ptr::null(),
            width: 0,
            height: 0,
            bitmap_format_value: 0,
            alpha_type_value: 0,
            pixels: std::ptr::null(),
            pitch: 0,
            gain_map_headroom: 1.0,
        }
    }
}

const BYTES_PER_PIXEL: usize = 4;
const BITMAP_FORMAT_VALUE_OF_BGRX8888: i32 = 1;
const BITMAP_FORMAT_VALUE_OF_BGRA8888: i32 = 2;
const BITMAP_FORMAT_VALUE_OF_RGBX8888: i32 = 3;
const BITMAP_FORMAT_VALUE_OF_RGBA8888: i32 = 4;
const ALPHA_TYPE_VALUE_OF_UNPREMULTIPLIED: i32 = 1;

struct ImageFrameEntry {
    snapshot: FfiImageFrameSnapshot,
    raw: NonNull<c_void>,
}

// SAFETY: The entry owns an immutable Gfx::DecodedImageFrame copy. The shared
// memory or IOSurface of its pixels is atomically reference counted, and
// neither the frame nor its color space is mutated while the entry is live.
unsafe impl Send for ImageFrameEntry {}
// SAFETY: See the Send implementation above.
unsafe impl Sync for ImageFrameEntry {}

impl Drop for ImageFrameEntry {
    fn drop(&mut self) {
        // SAFETY: ImageFrameHandle::retain took the copy this releases.
        unsafe { ladybird_gfx_decoded_image_frame_release(self.raw.as_ptr()) };
    }
}

#[derive(Clone)]
pub struct ImageFrameHandle(Arc<ImageFrameEntry>);

impl ImageFrameHandle {
    /// # Safety
    ///
    /// `frame` must point to a live `Gfx::DecodedImageFrame`.
    pub unsafe fn retain(frame: *const c_void) -> Self {
        let mut snapshot = FfiImageFrameSnapshot::default();
        // SAFETY: The caller guarantees the frame is live, and the out-pointer
        // addresses a local. The returned copy is owned by the entry.
        let raw = unsafe { ladybird_gfx_decoded_image_frame_retain(frame, &raw mut snapshot) };
        let raw = NonNull::new(raw).expect("Gfx::DecodedImageFrame copy must not be null");
        Self(Arc::new(ImageFrameEntry { snapshot, raw }))
    }

    /// Takes over a frame that C++ allocated with `new` to hand it over, as when it decodes one for Rust.
    ///
    /// # Safety
    ///
    /// `frame` must point to a live `Gfx::DecodedImageFrame` that C++ allocated with `new`, which nothing uses after
    /// this.
    pub unsafe fn adopt(frame: *mut c_void) -> Self {
        // SAFETY: The caller passes a live frame.
        let handle = unsafe { Self::retain(frame) };
        // SAFETY: The caller hands the frame over, and the handle holds a copy of it.
        unsafe { ladybird_gfx_decoded_image_frame_release(frame) };
        handle
    }

    /// Maps the pixels of a frame that another process sent, whose type goes over IPC as `Gfx::DecodedImageFrame` does. None for
    /// a frame that does not hold what it says.
    pub fn receive(frame: impl Encode) -> Option<Self> {
        Self::receive_with_id(frame, 0)
    }

    /// receive() for a frame with the pixels of one that had the id, or 0 for a new one.
    pub fn receive_with_id(frame: impl Encode, id: u64) -> Option<Self> {
        let (bytes, attachments) = encode_for_cpp(frame).ok()?;
        // SAFETY: C++ copies the bytes and takes every attachment over.
        let frame =
            unsafe { ladybird_gfx_decoded_image_frame_receive(ak::Span::new(&bytes), ak::Span::new(&attachments), id) };
        // SAFETY: C++ hands over the frame that it allocated.
        (!frame.is_null()).then(|| unsafe { Self::adopt(frame) })
    }

    /// The frame as a message carries it, in the type that goes over IPC as `Gfx::DecodedImageFrame` does. The process that
    /// gets it shares the pixels.
    pub fn to_message<T: Decode>(&self) -> T {
        unsafe extern "C" fn receive<T: Decode>(
            frame: *mut c_void,
            bytes: ak::Span<'_, u8>,
            attachments: ak::Span<'_, RawAttachment>,
        ) {
            // SAFETY: This gets the local below, and C++ hands every attachment over.
            let (frame, attachments) = unsafe {
                (
                    &mut *frame.cast::<Option<T>>(),
                    RawAttachment::take_all(attachments.as_slice()),
                )
            };
            *frame = Decoder::new(bytes.as_slice(), attachments).decode().ok();
        }
        let mut frame: Option<T> = None;
        // SAFETY: The handle keeps the frame, and the receiver is called before this returns.
        unsafe { ladybird_gfx_decoded_image_frame_send(self.as_raw(), (&raw mut frame).cast(), receive::<T>) };
        frame.expect("what C++ encodes decodes")
    }

    #[inline]
    pub fn id(&self) -> u64 {
        self.0.snapshot.id
    }

    #[inline]
    pub fn identity(&self) -> ImageFrameIdentity {
        ImageFrameIdentity(self.0.snapshot.identity)
    }

    #[inline]
    pub fn width(&self) -> i32 {
        self.0.snapshot.width
    }

    #[inline]
    pub fn height(&self) -> i32 {
        self.0.snapshot.height
    }

    #[inline]
    pub fn size(&self) -> IntSize {
        IntSize {
            width: self.width(),
            height: self.height(),
        }
    }

    #[inline]
    pub fn bitmap_format_value(&self) -> i32 {
        self.0.snapshot.bitmap_format_value
    }

    #[inline]
    pub fn alpha_type_value(&self) -> i32 {
        self.0.snapshot.alpha_type_value
    }

    #[inline]
    pub fn has_unpremultiplied_rgba8888_pixels(&self) -> bool {
        self.bitmap_format_value() == BITMAP_FORMAT_VALUE_OF_RGBA8888
            && self.alpha_type_value() == ALPHA_TYPE_VALUE_OF_UNPREMULTIPLIED
    }

    /// The bytes between the starts of two rows, which can be more than the rows hold.
    #[inline]
    pub fn pitch(&self) -> usize {
        self.0.snapshot.pitch
    }

    #[inline]
    pub fn minimum_pitch(&self) -> usize {
        usize::try_from(self.width()).expect("a frame has a width") * BYTES_PER_PIXEL
    }

    #[inline]
    pub fn size_in_bytes(&self) -> usize {
        self.pitch() * usize::try_from(self.height()).expect("a frame has a height")
    }

    /// The first of `size_in_bytes()` bytes of pixels, in rows `pitch()` bytes apart, which the handle keeps mapped.
    #[inline]
    pub fn pixels(&self) -> NonNull<u8> {
        NonNull::new(self.0.snapshot.pixels.cast_mut()).expect("a frame has pixels")
    }

    /// The pixel in its own color space, which is the `Gfx::Bitmap::get_pixel()` of the frame.
    pub fn pixel(&self, x: usize, y: usize) -> Color {
        assert!((x + 1) * BYTES_PER_PIXEL <= self.pitch() && y < self.height() as usize);
        // SAFETY: The pixel is among those that the handle keeps mapped. Whoever shares the memory may write it
        // meanwhile.
        let pixel = unsafe {
            let pixels = self.pixels().as_ptr();
            pixels
                .add(y * self.pitch() + x * BYTES_PER_PIXEL)
                .cast::<u32>()
                .read_volatile()
        };
        let [first, green, third, alpha] = pixel.to_le_bytes();
        match self.bitmap_format_value() {
            BITMAP_FORMAT_VALUE_OF_BGRX8888 => Color::from_rgb(third, green, first),
            BITMAP_FORMAT_VALUE_OF_BGRA8888 => Color::from_rgba(third, green, first, alpha),
            BITMAP_FORMAT_VALUE_OF_RGBX8888 => Color::from_rgb(first, green, third),
            BITMAP_FORMAT_VALUE_OF_RGBA8888 => Color::from_rgba(first, green, third, alpha),
            _ => unreachable!("a frame has a valid format"),
        }
    }

    #[inline]
    pub fn gain_map_headroom(&self) -> f32 {
        self.0.snapshot.gain_map_headroom
    }

    #[inline]
    pub fn as_raw(&self) -> *const c_void {
        self.0.raw.as_ptr()
    }

    /// A copy of the frame that C++ allocates with `new` and takes over: the opposite of `adopt`.
    pub fn hand_over_copy(&self) -> *mut c_void {
        let mut snapshot_of_the_copy = self.0.snapshot;
        // SAFETY: The handle keeps the frame live, and the out-pointer addresses a local.
        unsafe { ladybird_gfx_decoded_image_frame_retain(self.as_raw(), &raw mut snapshot_of_the_copy) }
    }
}

impl PartialEq for ImageFrameHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for ImageFrameHandle {}

impl std::fmt::Debug for ImageFrameHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImageFrameHandle")
            .field("id", &self.id())
            .field("width", &self.width())
            .field("height", &self.height())
            .finish()
    }
}
