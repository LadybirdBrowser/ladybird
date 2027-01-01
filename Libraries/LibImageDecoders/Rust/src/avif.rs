/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat};
use crate::exif::Orientation;
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use ak::{Span, SpanMut};
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use std::ffi::c_void;
use std::ptr::NonNull;

#[repr(C)]
#[derive(Default)]
pub struct AvifDescription<'a> {
    /// The size before the orientation turns the image.
    pub stored_size: IntSize,
    pub has_alpha: bool,
    pub frame_count: usize,
    pub loop_count: u32,
    /// How many quarter turns anticlockwise the 'irot' property turns the image by.
    pub rotation: u8,
    pub mirroring: AvifMirroring,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    /// The ICC profile, which stays valid until the decoder is closed or decodes a frame.
    pub icc_profile: Span<'a, u8>,
}

/// What the 'imir' property exchanges, once the image is turned.
#[repr(u8)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum AvifMirroring {
    #[default]
    None,
    TopAndBottom,
    LeftAndRight,
}

// Libraries/LibImageDecoders/AVIFShim.cpp implements these with libavif.
unsafe extern "C" {
    /// Opens an AVIF file, which must stay where it is until the decoder is closed, or gives null.
    fn ladybird_avif_open(data: Span<'_, u8>, description: *mut AvifDescription<'_>) -> *mut c_void;
    fn ladybird_avif_close(decoder: *mut c_void);
    /// In seconds, as the file says.
    fn ladybird_avif_frame_duration(decoder: *mut c_void, index: usize) -> f64;
    /// Decodes a frame to BGRA pixels. Fails for one that does not have the size.
    fn ladybird_avif_decode_frame(
        decoder: *mut c_void,
        index: usize,
        size: IntSize,
        pixels: SpanMut<'_, u8>,
        pitch: usize,
    ) -> bool;
}

/// The orientation that shows an image the way its 'irot' rotation and then its 'imir' mirroring do.
/// https://www.iso.org/standard/83650.html (ISO/IEC 23008-12, 6.5.10 and 6.5.12)
fn orientation_of(description: &AvifDescription) -> Orientation {
    use Orientation::*;
    let orientations = match description.mirroring {
        AvifMirroring::None => [Default, Rotate90CounterClockwise, Rotate180, Rotate90Clockwise],
        AvifMirroring::TopAndBottom => [
            FlipVertically,
            Rotate90ClockwiseThenFlipHorizontally,
            FlipHorizontally,
            FlipHorizontallyThenRotate90Clockwise,
        ],
        AvifMirroring::LeftAndRight => [
            FlipHorizontally,
            FlipHorizontallyThenRotate90Clockwise,
            FlipVertically,
            Rotate90ClockwiseThenFlipHorizontally,
        ],
    };
    orientations[description.rotation as usize % 4]
}

fn color_space_of(description: &AvifDescription) -> ColorSpace {
    const PQ: u8 = 16;
    const HLG: u8 = 18;

    let icc_profile = description.icc_profile.as_slice();
    if icc_profile.is_empty() && matches!(description.transfer_characteristics, PQ | HLG) {
        return ColorSpace::from_cicp(description.color_primaries, description.transfer_characteristics, 0.0);
    }
    ColorSpace::from_icc_profile(icc_profile.to_vec())
}

struct Decoder {
    raw: NonNull<c_void>,
    /// The decoder reads from this until it is closed.
    _data: EncodedImage,
}

// SAFETY: The decoder is not tied to a thread, and this is its only owner.
unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: The decoder is open, and nothing uses it afterwards.
        unsafe { ladybird_avif_close(self.raw.as_ptr()) };
    }
}

impl Decoder {
    fn open(data: &EncodedImage) -> Result<(Self, AvifDescription<'_>), DecodeError> {
        let mut description = AvifDescription::default();
        // SAFETY: The data outlives the decoder, and the description is valid for writes.
        let raw = unsafe { ladybird_avif_open(Span::new(data), &raw mut description) };
        let decoder = Self {
            raw: NonNull::new(raw).ok_or(DecodeError("Failed to read the header of an AVIF"))?,
            _data: data.clone(),
        };
        Ok((decoder, description))
    }
}

struct Avif {
    data: EncodedImage,
    /// None after a failure, which can leave the state of the decoder inconsistent.
    decoder: Option<Decoder>,
    stored_size: IntSize,
    orientation: Orientation,
    format: BitmapFormat,
}

pub fn sniff(data: &[u8]) -> bool {
    // An AVIF file starts with a file type box, whose size comes first.
    data.get(4..8) == Some(b"ftyp")
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    let (decoder, description) = Decoder::open(data)?;
    let raw_decoder = decoder.raw.as_ptr();
    let avif = Avif {
        data: data.clone(),
        decoder: Some(decoder),
        stored_size: description.stored_size,
        orientation: orientation_of(&description),
        format: if description.has_alpha {
            BitmapFormat::BGRA8888
        } else {
            BitmapFormat::BGRx8888
        },
    };
    let mut image = OpenImage {
        loop_count: description.loop_count,
        header_tells_still_image: description.frame_count == 1,
        color_space: color_space_of(&description),
        ..OpenImage::new(avif.orientation.oriented_size(avif.stored_size), avif)
    };
    if description.frame_count != 1 {
        image.frame_durations = (0..description.frame_count)
            .map(|index| {
                // SAFETY: The image has the decoder open.
                let duration_in_seconds = unsafe { ladybird_avif_frame_duration(raw_decoder, index) };
                // This takes a duration that is negative or not a number for none.
                (duration_in_seconds * 1000.0) as u32
            })
            .collect();
    }
    Ok(image)
}

impl ImageDecoder for Avif {
    fn frame(&mut self, index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        let mut bitmap = BitmapBuffer::new(self.format, AlphaType::Unpremultiplied, self.stored_size)?;
        let pitch = bitmap.pitch();
        let pixels = SpanMut::new(bitmap.pixels_mut());
        let decoder = match self.decoder.take() {
            Some(decoder) => decoder,
            None => Decoder::open(&self.data)?.0,
        };
        // SAFETY: The decoder is open.
        if !unsafe { ladybird_avif_decode_frame(decoder.raw.as_ptr(), index, self.stored_size, pixels, pitch) } {
            return Err(DecodeError("Failed to decode a frame of an AVIF"));
        }
        self.decoder = Some(decoder);
        Ok(bitmap.oriented(self.orientation)?.into_bitmap())
    }
}
