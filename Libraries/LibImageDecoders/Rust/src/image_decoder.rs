/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::Bitmap;
use crate::gain_map::GainMapMetadata;
use crate::{avif, bmp, gif, ico, jpeg, jpeg_xl, png, webp};
use libipc_rust::wire::{Decode, Encode};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

/// The bytes of an image file.
pub type EncodedImage = Arc<Vec<u8>>;

#[derive(Clone, Copy, Debug)]
pub struct DecodeError(pub &'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

const DECODER_PANICKED: DecodeError = DecodeError("The image decoder panicked");

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct IntSize {
    pub width: i32,
    pub height: i32,
}

impl IntSize {
    /// The size of a frame decoded at 1/denominator of this size, rounded up as Gfx::reduced_size() does.
    pub fn reduced(self, denominator: u8) -> Self {
        let denominator = i32::from(denominator);
        Self {
            width: self.width.saturating_add(denominator - 1) / denominator,
            height: self.height.saturating_add(denominator - 1) / denominator,
        }
    }

    /// Of the reductions 1/8, 1/4 and 1/2 of this size, the denominator of the smallest that still covers the ideal
    /// size, or 1 if none does.
    pub fn reduction_denominator_covering(self, ideal_size: Option<Self>) -> u8 {
        let Some(ideal_size) = ideal_size.filter(|size| size.width > 0 && size.height > 0) else {
            return 1;
        };
        [8, 4, 2]
            .into_iter()
            .find(|&denominator| {
                let reduced = self.reduced(denominator);
                reduced.width >= ideal_size.width && reduced.height >= ideal_size.height
            })
            .unwrap_or(1)
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum ColorSpace {
    Srgb,
    /// The parts of a coding-independent code point that set the color space of RGB pixels.
    Cicp {
        color_primaries: u8,
        transfer_characteristics: u8,
        maximum_content_light_level: f32,
    },
    IccProfile(Vec<u8>),
}

impl ColorSpace {
    /// The color space that a coding-independent code point names, or sRGB for one that images cannot be shown in.
    pub fn from_cicp(color_primaries: u8, transfer_characteristics: u8, maximum_content_light_level: f32) -> Self {
        let has_known_primaries = matches!(color_primaries, 1 | 2 | 4..=12 | 22);
        // The logarithmic curves (9 and 10) and BT.1361 (12) are not supported.
        let has_supported_transfer = matches!(transfer_characteristics, 1 | 2 | 4..=8 | 11 | 13..=18);
        if !has_known_primaries || !has_supported_transfer {
            return Self::Srgb;
        }
        Self::Cicp {
            color_primaries,
            transfer_characteristics,
            maximum_content_light_level,
        }
    }

    /// The color space that an ICC profile describes, or sRGB for one without any bytes.
    pub fn from_icc_profile(profile: Vec<u8>) -> Self {
        if profile.is_empty() {
            Self::Srgb
        } else {
            Self::IccProfile(profile)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GainMap {
    pub image: Bitmap,
    pub metadata: GainMapMetadata,
}

/// A frame of an animation that is decoded as a whole.
pub struct AnimationFrame {
    pub bitmap: Bitmap,
    /// In milliseconds.
    pub duration: u32,
}

/// The decoder of an open image file.
pub trait ImageDecoder: Send {
    /// Decodes a frame that the image has at 1/reduction_denominator of its size. The denominator is 1 unless the image can
    /// be decoded at reduced sizes.
    fn frame(&mut self, index: usize, reduction_denominator: u8) -> Result<Bitmap, DecodeError>;

    /// The gain map for the frame that `frame()` gives for the denominator. One that cannot be decoded is left out.
    fn gain_map(&mut self, _reduction_denominator: u8) -> Option<GainMap> {
        None
    }
}

type Sniff = fn(&[u8]) -> bool;
type Open = fn(&EncodedImage) -> Result<OpenImage, DecodeError>;

const FORMATS: [(Sniff, Open); 8] = [
    (avif::sniff, avif::open),
    (bmp::sniff, bmp::open),
    (gif::sniff, gif::open),
    (ico::sniff, ico::open),
    (jpeg::sniff, jpeg::open),
    (jpeg_xl::sniff, jpeg_xl::open),
    (png::sniff, png::open),
    (webp::sniff, webp::open),
];

/// The panic hook reports a panic that this contains.
pub(crate) fn catch_panic_or<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// An open image file. A panic of its decoder fails the call that ran into it, and those that come after.
pub struct OpenImage {
    /// None after a panic, which can leave the state of the decoder inconsistent.
    pub(crate) decoder: Option<Box<dyn ImageDecoder>>,
    /// The size of the frames, unless they are decoded at a reduced size.
    pub size: IntSize,
    /// How long each frame is shown, in milliseconds.
    pub frame_durations: Vec<u32>,
    /// How many times an animation plays, or 0 for one that repeats forever.
    pub loop_count: u32,
    /// Whether the header alone tells that this is a still image, whose frame has the size above unless it is decoded at a
    /// reduced size.
    pub header_tells_still_image: bool,
    /// Whether `frame()` decodes this image at a reduced size when the ideal size lets it.
    pub can_decode_at_reduced_sizes: bool,
    pub color_space: ColorSpace,
}

impl OpenImage {
    /// An image with one frame in sRGB. The format sets what else its header tells.
    pub(crate) fn new(size: IntSize, decoder: impl ImageDecoder + 'static) -> Self {
        Self {
            decoder: Some(Box::new(decoder)),
            size,
            frame_durations: vec![0],
            loop_count: 0,
            header_tells_still_image: false,
            can_decode_at_reduced_sizes: false,
            color_space: ColorSpace::Srgb,
        }
    }

    pub fn open(data: &EncodedImage) -> Result<Self, DecodeError> {
        catch_panic_or(Err(DECODER_PANICKED), || {
            let (_, open) = FORMATS
                .iter()
                .find(|(sniff, _)| sniff(data))
                .ok_or(DecodeError("There is no decoder for the format of the image"))?;
            open(data)
        })
    }

    fn with_decoder<R>(&mut self, decode: impl FnOnce(&mut dyn ImageDecoder) -> R) -> Option<R> {
        let mut decoder = self.decoder.take()?;
        let (decoder, result) = catch_panic_or(None, move || {
            let result = decode(&mut *decoder);
            Some((decoder, result))
        })?;
        self.decoder = Some(decoder);
        Some(result)
    }

    fn reduction_denominator(&self, ideal_size: Option<IntSize>) -> u8 {
        if self.can_decode_at_reduced_sizes {
            self.size.reduction_denominator_covering(ideal_size)
        } else {
            1
        }
    }

    /// The ideal size is how large the frame is needed, in the coordinates of the size of the image. An image that can be
    /// decoded at reduced sizes is decoded at the smallest one that covers it.
    pub fn frame(&mut self, index: usize, ideal_size: Option<IntSize>) -> Result<Bitmap, DecodeError> {
        if index >= self.frame_durations.len() {
            return Err(DecodeError("The image has no such frame"));
        }
        let reduction_denominator = self.reduction_denominator(ideal_size);
        self.with_decoder(|decoder| decoder.frame(index, reduction_denominator))
            .unwrap_or(Err(DECODER_PANICKED))
    }

    /// The gain map for the frame that `frame()` gives for the ideal size.
    pub fn gain_map(&mut self, ideal_size: Option<IntSize>) -> Option<GainMap> {
        let reduction_denominator = self.reduction_denominator(ideal_size);
        self.with_decoder(|decoder| decoder.gain_map(reduction_denominator))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::catch_panic_or;

    #[test]
    fn panic_is_contained() {
        assert!(!catch_panic_or(false, || panic!("expected test panic")));
    }
}
