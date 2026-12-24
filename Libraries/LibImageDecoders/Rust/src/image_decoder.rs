/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::Bitmap;
use crate::{avif, bmp, gif, ico, jpeg, jpeg_xl, png, webp};
use libimagedecoderclient_rust::frame::FrameGainMap;
use libimagedecoderclient_rust::image::{ColorSpace, GainMapMetadata, IntSize};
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

pub struct GainMap {
    pub image: Bitmap,
    pub metadata: GainMapMetadata,
}

impl GainMap {
    /// The gain map for another process to map.
    pub fn share(self) -> Result<FrameGainMap, DecodeError> {
        Ok(FrameGainMap {
            metadata: self.metadata,
            image: self.image.share(ColorSpace::Srgb)?,
        })
    }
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
