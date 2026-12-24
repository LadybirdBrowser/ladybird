/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::Bitmap;
use crate::gain_map::GainMapMetadata;
use crate::image_decoder::{ColorSpace, IntSize, OpenImage};
use ak::Span;
use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;

pub(crate) fn catch_panic_or<F: FnOnce() -> R, R>(fallback: R, f: F) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => {
            if let Some(message) = payload.downcast_ref::<&str>() {
                ak::warnln!("Rust panic at image decoder FFI boundary: {message}");
            } else if let Some(message) = payload.downcast_ref::<String>() {
                ak::warnln!("Rust panic at image decoder FFI boundary: {message}");
            } else {
                ak::warnln!("Rust panic at image decoder FFI boundary");
            }
            fallback
        }
    }
}

/// # Safety
/// `bytes` must be null or valid for `len` bytes.
pub(crate) unsafe fn bytes_from_raw<'a>(bytes: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if bytes.is_null() {
        ak::warnln!("bytes_from_raw: null pointer with non-zero length {len}");
        return None;
    }

    // SAFETY: The caller guarantees that `bytes` is valid for `len` bytes.
    Some(unsafe { ak::slice_from_raw_parts(bytes, len) })
}

#[repr(C)]
#[derive(Default)]
pub struct ImageDescription<'a> {
    pub size: IntSize,
    pub frame_count: usize,
    pub loop_count: u32,
    pub header_tells_still_image: bool,
    pub can_decode_at_reduced_sizes: bool,
    pub has_cicp: bool,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub maximum_content_light_level: f32,
    /// The ICC profile, which stays valid until the image is closed.
    pub icc_profile: Span<'a, u8>,
}

/// Opens an image file and describes it, or returns null. Null for a file of a format that no decoder here takes leaves
/// `is_known_format` false.
///
/// # Safety
/// - `is_known_format` and `description` must be valid for writes.
/// - An image that is returned must be closed with `image_rust_close`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_open(
    data: Span<'_, u8>,
    is_known_format: *mut bool,
    description: *mut ImageDescription<'_>,
) -> *mut OpenImage {
    let image = OpenImage::open(&Arc::new(data.as_slice().to_vec()));
    // SAFETY: The caller guarantees that the pointer is valid.
    unsafe { is_known_format.write(image.is_some()) };
    let Some(Ok(image)) = image else {
        return std::ptr::null_mut();
    };
    let opened = Box::into_raw(Box::new(image));
    // SAFETY: The image was just made.
    let image = unsafe { &*opened };
    let mut image_description = ImageDescription {
        size: image.size,
        frame_count: image.frame_durations.len(),
        loop_count: image.loop_count,
        header_tells_still_image: image.header_tells_still_image,
        can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
        ..Default::default()
    };
    match &image.color_space {
        ColorSpace::Srgb => {}
        &ColorSpace::Cicp {
            color_primaries,
            transfer_characteristics,
            maximum_content_light_level,
        } => {
            image_description.has_cicp = true;
            image_description.color_primaries = color_primaries;
            image_description.transfer_characteristics = transfer_characteristics;
            image_description.maximum_content_light_level = maximum_content_light_level;
        }
        ColorSpace::IccProfile(profile) => image_description.icc_profile = Span::new(profile),
    }
    // SAFETY: The caller guarantees that the pointer is valid.
    unsafe { description.write(image_description) };
    opened
}

/// # Safety
/// `image` must be an open image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_frame_duration(image: *const OpenImage, index: usize) -> u32 {
    // SAFETY: The caller guarantees that the pointer is valid.
    let image = unsafe { &*image };
    image.frame_durations.get(index).copied().unwrap_or(0)
}

/// Decodes a frame into a `Gfx::Bitmap` that the caller has to release, or returns null.
///
/// # Safety
/// - `image` must be an open image.
/// - `ideal_size` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_frame(
    image: *mut OpenImage,
    index: usize,
    ideal_size: *const IntSize,
) -> *mut c_void {
    // SAFETY: The caller guarantees that the pointers are valid.
    let (image, ideal_size) = unsafe { (&mut *image, ideal_size.as_ref().copied()) };
    image
        .frame(index, ideal_size)
        .map_or(std::ptr::null_mut(), Bitmap::into_raw)
}

/// Decodes the gain map for the frame of the ideal size into a `Gfx::Bitmap` that the caller has to release, or returns
/// null if there is none.
///
/// # Safety
/// - `image` must be an open image.
/// - `ideal_size` must be null or valid.
/// - `metadata` must be valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_gain_map(
    image: *mut OpenImage,
    ideal_size: *const IntSize,
    metadata: *mut GainMapMetadata,
) -> *mut c_void {
    // SAFETY: The caller guarantees that the pointers are valid.
    let (image, ideal_size, metadata) = unsafe { (&mut *image, ideal_size.as_ref().copied(), &mut *metadata) };
    let Some(gain_map) = image.gain_map(ideal_size) else {
        return std::ptr::null_mut();
    };
    *metadata = gain_map.metadata;
    gain_map.image.into_raw()
}

/// # Safety
/// `image` must be an open image, which nothing uses afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_close(image: *mut OpenImage) {
    // SAFETY: The caller hands over an image that `image_rust_open` returned.
    let image = unsafe { Box::from_raw(image) };
    catch_panic_or((), || drop(image));
}

#[cfg(test)]
mod tests {
    use super::catch_panic_or;

    #[test]
    fn panic_at_ffi_boundary_is_contained() {
        assert!(!catch_panic_or(false, || panic!("expected test panic")));
    }
}
