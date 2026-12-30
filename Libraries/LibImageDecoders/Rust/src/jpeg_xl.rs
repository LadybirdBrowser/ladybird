/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat};
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use crate::memory::{self, Reservation};
use jxl::api::states::{Initialized, WithImageInfo};
use jxl::api::{
    JxlColorEncoding, JxlColorProfile, JxlDecoder, JxlDecoderOptions, JxlOutputBuffer, JxlPixelFormat, JxlPrimaries,
    JxlTransferFunction, JxlWhitePoint, ProcessingResult, check_signature,
};
use jxl::headers::extra_channels::ExtraChannel;
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};

fn cicp(profile: &JxlColorProfile) -> Option<(u8, u8)> {
    use JxlPrimaries as Primaries;
    use JxlTransferFunction as Transfer;
    use JxlWhitePoint as White;

    let JxlColorProfile::Simple(encoding) = profile else {
        return None;
    };
    let primaries = match encoding {
        JxlColorEncoding::RgbColorSpace {
            white_point, primaries, ..
        } => match (primaries, white_point) {
            (Primaries::SRGB, White::D65) => 1,
            (Primaries::BT2100, White::D65) => 9,
            (Primaries::P3, White::DCI) => 11,
            (Primaries::P3, White::D65) => 12,
            _ => return None,
        },
        JxlColorEncoding::GrayscaleColorSpace {
            white_point: White::D65,
            ..
        } => 1,
        _ => return None,
    };
    let transfer = match profile.transfer_function()? {
        Transfer::BT709 => 1,
        Transfer::Linear => 8,
        Transfer::SRGB => 13,
        Transfer::PQ => 16,
        Transfer::DCI => 17,
        Transfer::HLG => 18,
        Transfer::Gamma(_) => return None,
    };
    Some((primaries, transfer))
}

/// How many bytes each sample of a frame takes up in the decoder, where each channel of a pixel has one sample.
const BYTES_PER_SAMPLE: u64 = 4;

fn decode_header_with_limit(input: &mut &[u8], sample_limit: Option<usize>) -> Option<JxlDecoder<WithImageInfo>> {
    let mut options = JxlDecoderOptions::default();
    // All decoded frames are full-canvas, coalesced frames.
    options.coalescing = true;
    options.sample_limit = sample_limit;
    let decoder = JxlDecoder::<Initialized>::new(options);
    let ProcessingResult::Complete { result: mut decoder } = decoder.process(input, None).ok()? else {
        return None;
    };
    decoder
        .set_pixel_format(JxlPixelFormat::rgba8(decoder.basic_info().extra_channels.len()))
        .ok()?;
    Some(decoder)
}

fn decode_header(input: &mut &[u8]) -> Option<JxlDecoder<WithImageInfo>> {
    let Some(limit) = memory::limit() else {
        return decode_header_with_limit(input, None);
    };
    // A frame can be larger than its image, and the decoder allocates its memory itself. One with more samples than the
    // image has, and than fit in the memory that the decode may ever hold, is refused.
    let image_sample_count = sample_count(&decode_header_with_limit(&mut &**input, None)?);
    let sample_limit = image_sample_count.max(limit / BYTES_PER_SAMPLE);
    let sample_limit = usize::try_from(sample_limit).unwrap_or(usize::MAX).saturating_add(1);
    decode_header_with_limit(input, Some(sample_limit))
}

fn sample_count(decoder: &JxlDecoder<WithImageInfo>) -> u64 {
    let basic_info = decoder.basic_info();
    // The decoder pads the rows of a frame to 16 samples, as the file has them before the orientation turns the image.
    let (width, height) = match basic_info.size {
        (width, height) if basic_info.orientation.is_transposing() => (height, width),
        size => size,
    };
    (width as u64)
        .next_multiple_of(16)
        .saturating_mul(height as u64)
        .saturating_mul(3 + basic_info.extra_channels.len() as u64)
}

fn duration_in_milliseconds(duration: Option<f64>) -> u32 {
    duration.unwrap_or(0.0).round().clamp(0.0, u32::MAX as f64) as u32
}

/// The peak brightness of the content, or 0 if the image does not tell it.
fn maximum_content_light_level(intensity_target: f32, transfer_characteristics: u8) -> f32 {
    const PQ: u8 = 16;
    const HLG: u8 = 18;
    // An absent intensity target defaults to 255 nits. The full PQ range doesn't describe the content's peak either.
    let is_known = matches!(transfer_characteristics, PQ | HLG)
        && intensity_target != 255.0
        && intensity_target > 0.0
        && intensity_target < 10000.0;
    if is_known { intensity_target } else { 0.0 }
}

const FAILURE: DecodeError = DecodeError("Failed to decode a JPEG XL image");

/// The animation, decoded up to one of its frames.
struct Playback {
    decoder: JxlDecoder<WithImageInfo>,
    /// How many bytes of the file the decoder has read.
    offset: usize,
    decoded_frame_count: usize,
    /// For the memory of the decoder, which it allocates itself.
    _working_memory: Reservation,
}

impl Playback {
    fn new(data: &[u8]) -> Result<Self, DecodeError> {
        let mut input = data;
        let decoder = decode_header(&mut input).ok_or(FAILURE)?;
        // An estimate of the one frame that the decoder of an animation keeps to draw later ones over. The decoder of
        // an image that is not one keeps none.
        let byte_count = match decoder.basic_info().animation {
            Some(_) => sample_count(&decoder).saturating_mul(BYTES_PER_SAMPLE),
            None => 0,
        };
        Ok(Self {
            decoder,
            offset: data.len() - input.len(),
            decoded_frame_count: 0,
            _working_memory: Reservation::new(byte_count)?,
        })
    }

    /// Moves on past the next frame, with its pixels decoded to the bitmap if there is one. Gives how long the frame is
    /// shown, in milliseconds.
    fn decode_next_frame(mut self, data: &[u8], bitmap: Option<&mut BitmapBuffer>) -> Result<(Self, u32), DecodeError> {
        let mut input = &data[self.offset..];
        let Ok(ProcessingResult::Complete { result: frame }) = self.decoder.process(&mut input, None) else {
            return Err(FAILURE);
        };
        let duration = duration_in_milliseconds(frame.frame_header().duration);
        let result = match bitmap {
            Some(bitmap) => {
                let size = bitmap.size();
                let stride = bitmap.pitch();
                let row_bytes = size.width as usize * 4;
                let output_buffer =
                    JxlOutputBuffer::new_with_stride(bitmap.pixels_mut(), size.height as usize, row_bytes, stride);
                frame.process(&mut input, &mut [output_buffer], None)
            }
            None => frame.skip_frame(&mut input),
        };
        let Ok(ProcessingResult::Complete { result }) = result else {
            return Err(FAILURE);
        };
        self.decoder = result;
        self.decoded_frame_count += 1;
        self.offset = data.len() - input.len();
        Ok((self, duration))
    }

    fn has_more_frames(&self) -> bool {
        self.decoder.has_more_frames()
    }
}

/// How long each frame is shown.
fn read_frame_durations(data: &[u8]) -> Result<Vec<u32>, DecodeError> {
    let mut playback = Playback::new(data)?;
    let mut durations = Vec::new();
    loop {
        let duration;
        (playback, duration) = playback.decode_next_frame(data, None)?;
        durations.push(duration);
        if !playback.has_more_frames() {
            return Ok(durations);
        }
    }
}

struct JpegXl {
    data: EncodedImage,
    size: IntSize,
    alpha_type: AlphaType,
    playback: Option<Playback>,
}

pub fn sniff(data: &[u8]) -> bool {
    matches!(check_signature(data), ProcessingResult::Complete { result: Some(_) })
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    const INVALID_HEADER: DecodeError = DecodeError("Failed to read the header of a JPEG XL image");

    let mut input = data.as_slice();
    let decoder = decode_header(&mut input).ok_or(INVALID_HEADER)?;

    let basic_info = decoder.basic_info();
    let (Ok(width), Ok(height)) = (basic_info.size.0.try_into(), basic_info.size.1.try_into()) else {
        return Err(DecodeError("The JPEG XL image is too large"));
    };
    let size = IntSize { width, height };
    let profile = decoder.output_color_profile();
    let color_space = if let Some((color_primaries, transfer_characteristics)) = cicp(profile) {
        let light_level =
            maximum_content_light_level(basic_info.tone_mapping.intensity_target, transfer_characteristics);
        ColorSpace::from_cicp(color_primaries, transfer_characteristics, light_level)
    } else {
        let icc_profile = profile.try_as_icc().map(|profile| profile.into_owned());
        ColorSpace::from_icc_profile(icc_profile.unwrap_or_default())
    };
    let alpha_is_premultiplied = basic_info
        .extra_channels
        .iter()
        .find(|channel| channel.ec_type == ExtraChannel::Alpha)
        .is_some_and(|channel| channel.alpha_associated);
    let alpha_type = if alpha_is_premultiplied {
        AlphaType::Premultiplied
    } else {
        AlphaType::Unpremultiplied
    };

    let loop_count = basic_info.animation.as_ref().map_or(0, |animation| animation.num_loops);
    // The number of frames of an animation is only known once the file is read through.
    let frame_durations = if basic_info.animation.is_some() {
        read_frame_durations(data)?
    } else {
        vec![0]
    };
    let jpeg_xl = JpegXl {
        data: data.clone(),
        size,
        alpha_type,
        playback: None,
    };
    Ok(OpenImage {
        frame_durations,
        loop_count,
        color_space,
        ..OpenImage::new(size, jpeg_xl)
    })
}

impl ImageDecoder for JpegXl {
    fn frame(&mut self, index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        let mut bitmap = BitmapBuffer::new(BitmapFormat::RGBA8888, self.alpha_type, self.size)?;

        // A frame that was decoded before takes starting over. So does any frame after a failure.
        let playback = self.playback.take();
        let mut playback = match playback.filter(|playback| index >= playback.decoded_frame_count) {
            Some(playback) => playback,
            None => Playback::new(&self.data)?,
        };
        while playback.decoded_frame_count < index {
            (playback, _) = playback.decode_next_frame(&self.data, None)?;
            if !playback.has_more_frames() {
                return Err(FAILURE);
            }
        }
        (playback, _) = playback.decode_next_frame(&self.data, Some(&mut bitmap))?;
        self.playback = Some(playback).filter(Playback::has_more_frames);
        Ok(bitmap.into_bitmap())
    }
}
