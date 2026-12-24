/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::image_decoder::{DecodeError, GainMap, OpenImage, catch_panic_or};
use ak::Span;
use libimagedecoderclient_rust::frame::DecodedImageFrame;
use libimagedecoderclient_rust::image::IntSize;
use libipc_rust::cpp_connection::{RawAttachment, encode_for_cpp};
use std::ffi::c_void;
use std::sync::Arc;

#[repr(C)]
pub struct ImageDescription {
    pub size: IntSize,
    pub frame_count: usize,
    pub loop_count: u32,
}

/// Opens an image file and describes it, or returns null.
///
/// # Safety
/// - `description` must be valid for writes.
/// - An image that is returned must be closed with `image_rust_close`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_open(data: Span<'_, u8>, description: *mut ImageDescription) -> *mut OpenImage {
    let Ok(image) = OpenImage::open(&Arc::new(data.as_slice().to_vec())) else {
        return std::ptr::null_mut();
    };
    let image_description = ImageDescription {
        size: image.size,
        frame_count: image.frame_durations.len(),
        loop_count: image.loop_count,
    };
    // SAFETY: The caller guarantees that the pointer is valid.
    unsafe { description.write(image_description) };
    Box::into_raw(Box::new(image))
}

/// # Safety
/// `image` must be an open image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_frame_duration(image: *const OpenImage, index: usize) -> u32 {
    // SAFETY: The caller guarantees that the pointer is valid.
    let image = unsafe { &*image };
    image.frame_durations.get(index).copied().unwrap_or(0)
}

/// Decodes a frame, along with the gain map that a still image can have, and calls `take` with it in the form that a
/// `Gfx::DecodedImageFrame` goes over IPC in, whose raw attachments are handed over. Does not call it for a frame that cannot
/// be decoded.
///
/// # Safety
/// `image` must be an open image, and `take` must take the context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_frame(
    image: *mut OpenImage,
    index: usize,
    context: *mut c_void,
    take: unsafe extern "C" fn(context: *mut c_void, bytes: Span<'_, u8>, attachments: Span<'_, RawAttachment>),
) {
    // SAFETY: The caller guarantees that the pointer is valid.
    let image = unsafe { &mut *image };
    let Ok(frame) = decode_frame(image, index) else {
        return;
    };
    let Ok((bytes, attachments)) = encode_for_cpp(frame) else {
        return;
    };
    // SAFETY: The caller guarantees that the callback takes the context, and it takes the attachments over.
    unsafe { take(context, Span::new(&bytes), Span::new(&attachments)) };
}

fn decode_frame(image: &mut OpenImage, index: usize) -> Result<DecodedImageFrame, DecodeError> {
    let pixels = image.frame(index, None)?.share(image.color_space.clone())?;
    let gain_map = image.gain_map(None).map(GainMap::share).transpose()?;
    Ok(DecodedImageFrame { pixels, gain_map })
}

/// # Safety
/// `image` must be an open image, which nothing uses afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn image_rust_close(image: *mut OpenImage) {
    // SAFETY: The caller hands over an image that `image_rust_open` returned.
    let image = unsafe { Box::from_raw(image) };
    catch_panic_or((), || drop(image));
}
