/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat};
use crate::image_decoder::{AnimationFrame, DecodeError, EncodedImage, ImageDecoder, OpenImage};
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

fn decode_header(input: &mut &[u8], options: JxlDecoderOptions) -> Option<JxlDecoder<WithImageInfo>> {
    let decoder = JxlDecoder::<Initialized>::new(options);
    match decoder.process(input, None).ok()? {
        ProcessingResult::Complete { result } => Some(result),
        ProcessingResult::NeedsMoreInput { .. } => None,
    }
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

fn decode_frames(
    mut decoder: JxlDecoder<WithImageInfo>,
    mut input: &[u8],
    size: IntSize,
    alpha_type: AlphaType,
) -> Result<Vec<AnimationFrame>, DecodeError> {
    const FAILURE: DecodeError = DecodeError("Failed to decode a JPEG XL image");

    let mut frames = Vec::new();
    loop {
        let Ok(ProcessingResult::Complete {
            result: decoder_with_frame_info,
        }) = decoder.process(&mut input, None)
        else {
            return Err(FAILURE);
        };
        let duration = duration_in_milliseconds(decoder_with_frame_info.frame_header().duration);

        let mut bitmap = BitmapBuffer::new(BitmapFormat::RGBA8888, alpha_type, size)?;
        let stride = bitmap.pitch();
        let row_bytes = size.width as usize * 4;
        let output_buffer =
            JxlOutputBuffer::new_with_stride(bitmap.pixels_mut(), size.height as usize, row_bytes, stride);
        let Ok(ProcessingResult::Complete { result }) =
            decoder_with_frame_info.process(&mut input, &mut [output_buffer], None)
        else {
            return Err(FAILURE);
        };
        frames.push(AnimationFrame {
            bitmap: bitmap.into_bitmap(),
            duration,
        });

        decoder = result;
        if !decoder.has_more_frames() {
            return Ok(frames);
        }
    }
}

struct JpegXl {
    frames: Vec<AnimationFrame>,
}

pub fn sniff(data: &[u8]) -> bool {
    matches!(check_signature(data), ProcessingResult::Complete { result: Some(_) })
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    const INVALID_HEADER: DecodeError = DecodeError("Failed to read the header of a JPEG XL image");

    let mut input = data.as_slice();
    let mut options = JxlDecoderOptions::default();
    // All decoded frames are full-canvas, coalesced frames.
    options.coalescing = true;
    let mut decoder = decode_header(&mut input, options).ok_or(INVALID_HEADER)?;
    decoder
        .set_pixel_format(JxlPixelFormat::rgba8(decoder.basic_info().extra_channels.len()))
        .map_err(|_| INVALID_HEADER)?;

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
    // The number of frames is only known once all of them are decoded.
    let frames = decode_frames(decoder, input, size, alpha_type)?;
    Ok(OpenImage {
        frame_durations: frames.iter().map(|frame| frame.duration).collect(),
        loop_count,
        color_space,
        ..OpenImage::new(size, JpegXl { frames })
    })
}

impl ImageDecoder for JpegXl {
    fn frame(&mut self, index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        Ok(self.frames[index].bitmap.clone())
    }
}
