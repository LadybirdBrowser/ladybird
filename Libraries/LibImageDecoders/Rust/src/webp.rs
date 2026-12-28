/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat, Pixel};
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use crate::memory::Reservation;
use ak::{Span, SpanMut};
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use std::ffi::c_void;
use std::ptr::NonNull;

#[repr(C)]
#[derive(Default)]
pub struct WebPDescription<'a> {
    pub size: IntSize,
    pub has_alpha: bool,
    pub has_animation: bool,
    pub frame_count: u32,
    pub loop_count: u32,
    /// The ICC profile, which is a part of the file.
    pub icc_profile: Span<'a, u8>,
}

// Libraries/LibImageDecoders/WebPShim.cpp implements these with libwebp.
unsafe extern "C" {
    fn ladybird_webp_describe<'a>(data: Span<'a, u8>, description: *mut WebPDescription<'a>) -> bool;
    /// Writes how long each frame of an animation is shown, and answers how many frames there are.
    fn ladybird_webp_read_frame_durations(data: Span<'_, u8>, durations_in_milliseconds: SpanMut<'_, u32>) -> usize;
    /// Decodes a still image to BGRA pixels, scaled to the size.
    fn ladybird_webp_decode(data: Span<'_, u8>, size: IntSize, pixels: SpanMut<'_, u8>, pitch: usize) -> bool;
    /// Opens an animation whose frames have the size, or gives null. The file must stay where it is until the decoder is
    /// closed.
    fn ladybird_webp_open_animation(data: Span<'_, u8>, size: IntSize) -> *mut c_void;
    fn ladybird_webp_close_animation(decoder: *mut c_void);
    /// Gives the BGRA pixels of the next frame, whose rows have no padding, or null. They stay valid until the next call.
    fn ladybird_webp_decode_next_frame(decoder: *mut c_void) -> *const Pixel;
}

struct Animation {
    decoder: NonNull<c_void>,
    /// The decoder reads from this until it is closed.
    _data: EncodedImage,
    pixel_count: usize,
    decoded_frame_count: usize,
    /// For the two canvases that the decoder keeps, which it allocates itself.
    _working_memory: Reservation,
}

// SAFETY: The decoder is not tied to a thread, and this is its only owner.
unsafe impl Send for Animation {}

impl Animation {
    fn open(data: &EncodedImage, size: IntSize) -> Result<Self, DecodeError> {
        let working_memory = Reservation::new(2 * size.byte_count_of_bitmap().unwrap_or(0))?;
        // SAFETY: The data outlives the decoder.
        let decoder = unsafe { ladybird_webp_open_animation(Span::new(data), size) };
        Ok(Self {
            decoder: NonNull::new(decoder).ok_or(DecodeError("Failed to open an animated WebP"))?,
            _data: data.clone(),
            pixel_count: size.width as usize * size.height as usize,
            decoded_frame_count: 0,
            _working_memory: working_memory,
        })
    }

    fn decode_next_frame(&mut self) -> Result<&[Pixel], DecodeError> {
        // SAFETY: The decoder is open.
        let pixels = unsafe { ladybird_webp_decode_next_frame(self.decoder.as_ptr()) };
        if pixels.is_null() {
            return Err(DecodeError("Failed to decode a frame of a WebP"));
        }
        self.decoded_frame_count += 1;
        // SAFETY: The frames have the size that the animation was opened with, and the pixels stay valid until the next
        // one is decoded, which takes a mutable reference to this.
        Ok(unsafe { ak::slice_from_raw_parts(pixels, self.pixel_count) })
    }
}

impl Drop for Animation {
    fn drop(&mut self) {
        // SAFETY: The decoder is open, and nothing uses it afterwards.
        unsafe { ladybird_webp_close_animation(self.decoder.as_ptr()) };
    }
}

struct WebP {
    data: EncodedImage,
    size: IntSize,
    format: BitmapFormat,
    is_animated: bool,
    animation: Option<Animation>,
}

impl WebP {
    fn decode_still_image(&self, size: IntSize) -> Result<Bitmap, DecodeError> {
        let mut bitmap = BitmapBuffer::new(self.format, AlphaType::Unpremultiplied, size)?;
        let pitch = bitmap.pitch();
        let pixels = SpanMut::new(bitmap.pixels_mut());
        // SAFETY: The function only reads and writes what the spans lend.
        if !unsafe { ladybird_webp_decode(Span::new(&self.data), size, pixels, pitch) } {
            return Err(DecodeError("Failed to decode a WebP"));
        }
        Ok(bitmap.into_bitmap())
    }

    fn decode_animation_frame(&mut self, index: usize) -> Result<Bitmap, DecodeError> {
        let mut bitmap = BitmapBuffer::new(self.format, AlphaType::Unpremultiplied, self.size)?;
        // A frame that was decoded before takes starting over. So does any frame after a failure.
        let animation = self.animation.take();
        let mut animation = match animation.filter(|animation| index >= animation.decoded_frame_count) {
            Some(animation) => animation,
            None => Animation::open(&self.data, self.size)?,
        };
        while animation.decoded_frame_count < index {
            animation.decode_next_frame()?;
        }
        let pixels = animation.decode_next_frame()?;
        for (row, source) in bitmap.rows_mut().zip(pixels.chunks_exact(self.size.width as usize)) {
            row.copy_from_slice(source);
        }
        self.animation = Some(animation);
        Ok(bitmap.into_bitmap())
    }
}

pub fn sniff(data: &[u8]) -> bool {
    data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    const INVALID_HEADER: DecodeError = DecodeError("Failed to read the header of a WebP");

    let mut description = WebPDescription::default();
    // SAFETY: The description is valid for writes.
    if !unsafe { ladybird_webp_describe(Span::new(data), &raw mut description) } {
        return Err(INVALID_HEADER);
    }
    let is_animated = description.has_animation;
    let mut image = OpenImage {
        loop_count: description.loop_count,
        header_tells_still_image: !is_animated,
        can_decode_at_reduced_sizes: !is_animated,
        color_space: ColorSpace::from_icc_profile(description.icc_profile.as_slice().to_vec()),
        ..OpenImage::new(
            description.size,
            WebP {
                data: data.clone(),
                size: description.size,
                format: if description.has_alpha {
                    BitmapFormat::BGRA8888
                } else {
                    BitmapFormat::BGRx8888
                },
                is_animated,
                animation: None,
            },
        )
    };
    if is_animated {
        image.frame_durations = vec![0; description.frame_count as usize];
        let durations = SpanMut::new(&mut image.frame_durations);
        // SAFETY: The function only reads and writes what the spans lend.
        let frame_count = unsafe { ladybird_webp_read_frame_durations(Span::new(data), durations) };
        if frame_count == 0 || frame_count != image.frame_durations.len() {
            return Err(INVALID_HEADER);
        }
    }
    Ok(image)
}

impl ImageDecoder for WebP {
    fn frame(&mut self, index: usize, reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        if self.is_animated {
            self.decode_animation_frame(index)
        } else {
            self.decode_still_image(self.size.reduced(reduction_denominator))
        }
    }
}
