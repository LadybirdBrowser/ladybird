/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, color_primaries_from_code_point, matrix_coefficients_from_code_point,
    transfer_characteristics_from_code_point, video_full_range_flag_from_code_point,
};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt;
use std::mem::offset_of;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Chromaticity {
    pub x: f32,
    pub y: f32,
}

// SMPTE ST 2086 mastering display color volume, with luminances in cd/m².
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MasteringDisplayColorVolume {
    pub red: Chromaticity,
    pub green: Chromaticity,
    pub blue: Chromaticity,
    pub white_point: Chromaticity,
    pub maximum_luminance: f32,
    pub minimum_luminance: f32,
}

// CTA-861.3 content light level information, in cd/m². A value of zero is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct ContentLightLevelInformation {
    pub maximum_content_light_level: u16,
    pub maximum_frame_average_light_level: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColorMetadata {
    pub cicp: CodingIndependentCodePoints,
    pub mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    pub content_light_level_information: Option<ContentLightLevelInformation>,
    // The brightest light in the frame's scene in cd/m².
    pub maximum_scene_luminance: Option<f32>,
}

impl ColorMetadata {
    pub fn adopt_specified_values(&mut self, other: &ColorMetadata) {
        self.cicp.adopt_specified_values(other.cicp);
        if other.mastering_display_color_volume.is_some() {
            self.mastering_display_color_volume = other.mastering_display_color_volume;
        }
        if let Some(information) = &other.content_light_level_information {
            let mut merged_information = self.content_light_level_information.unwrap_or_default();
            if information.maximum_content_light_level != 0 {
                merged_information.maximum_content_light_level = information.maximum_content_light_level;
            }
            if information.maximum_frame_average_light_level != 0 {
                merged_information.maximum_frame_average_light_level = information.maximum_frame_average_light_level;
            }
            self.content_light_level_information = Some(merged_information);
        }
        if other.maximum_scene_luminance.is_some() {
            self.maximum_scene_luminance = other.maximum_scene_luminance;
        }
    }
}

const ZMIJ_MINIMUM_FIXED_DECIMAL_EXPONENT_OF_F32: i32 = -4;
const ZMIJ_MAXIMUM_FIXED_DECIMAL_EXPONENT_OF_F32: i32 = 6;
const LARGEST_EXACT_INTEGER_OF_F32: f32 = 16_777_216.0;

fn decimal_exponent_of_position(position: usize) -> i32 {
    i32::try_from(position).unwrap_or(i32::MAX).wrapping_sub(1)
}

fn trim_fractional_zeroes(text: &str) -> &str {
    text.trim_end_matches('0').trim_end_matches('.')
}

pub fn format_f32_with_precision(value: f32, precision: usize) -> String {
    let mut builder = String::new();
    if value < 0.0 {
        builder.push('-');
    }

    let mut magnitude = value.abs();
    if value == 0.0 {
        magnitude = 0.0;
    }

    if value.is_nan() {
        builder.push_str("nan");
        return builder;
    }
    if value.is_infinite() {
        builder.push_str("inf");
        return builder;
    }

    let scientific = format!("{magnitude:e}");
    let (scientific_mantissa, scientific_exponent) = scientific
        .split_once('e')
        .expect("Rust scientific formatting always contains an exponent");
    let leading_exponent: i32 = scientific_exponent.parse().expect("exponent is an integer");
    let shortest_has_exponent = !(ZMIJ_MINIMUM_FIXED_DECIMAL_EXPONENT_OF_F32
        ..=ZMIJ_MAXIMUM_FIXED_DECIMAL_EXPONENT_OF_F32)
        .contains(&leading_exponent);

    let shortest = format!("{magnitude}");
    let decimal_exponent = if shortest_has_exponent {
        leading_exponent
    } else {
        decimal_exponent_of_position(shortest.find('.').unwrap_or(shortest.len()))
    };

    if !(-6..=20).contains(&decimal_exponent) {
        let mut mantissa = scientific_mantissa;
        if mantissa.contains('.') {
            let length = 2usize.saturating_add(precision.min(mantissa.len().saturating_sub(2)));
            mantissa = trim_fractional_zeroes(&mantissa[..length]);
        }
        builder.push_str(mantissa);
        builder.push('e');
        if leading_exponent < 0 {
            builder.push('-');
        } else {
            builder.push('+');
        }
        builder.push_str(&leading_exponent.unsigned_abs().to_string());
        return builder;
    }

    if !shortest_has_exponent && !shortest.contains('.') && magnitude <= LARGEST_EXACT_INTEGER_OF_F32 {
        builder.push_str(&shortest);
        return builder;
    }

    let fixed = format!("{magnitude:.precision$}");
    if fixed.contains('.') {
        builder.push_str(trim_fractional_zeroes(&fixed));
    } else {
        builder.push_str(&fixed);
    }
    builder
}

impl fmt::Display for Chromaticity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "({}, {})",
            format_f32_with_precision(self.x, 4),
            format_f32_with_precision(self.y, 4)
        )
    }
}

impl fmt::Display for MasteringDisplayColorVolume {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "R {} G {} B {} WP {}, {}-{} cd/m²",
            self.red,
            self.green,
            self.blue,
            self.white_point,
            format_f32_with_precision(self.minimum_luminance, 4),
            format_f32_with_precision(self.maximum_luminance, 1)
        )
    }
}

impl fmt::Display for ContentLightLevelInformation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let append_light_level = |formatter: &mut fmt::Formatter<'_>, name: &str, light_level: u16| -> fmt::Result {
            if light_level == 0 {
                return write!(formatter, "{name} unknown");
            }
            write!(formatter, "{name} {light_level} cd/m²")
        };
        append_light_level(formatter, "MaxCLL", self.maximum_content_light_level)?;
        formatter.write_str(", ")?;
        append_light_level(formatter, "MaxFALL", self.maximum_frame_average_light_level)
    }
}

impl Encode for MasteringDisplayColorVolume {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        for chromaticity in [self.red, self.green, self.blue, self.white_point] {
            encoder.encode(&chromaticity.x)?;
            encoder.encode(&chromaticity.y)?;
        }
        encoder.encode(&self.maximum_luminance)?;
        encoder.encode(&self.minimum_luminance)?;
        Ok(())
    }
}

impl Decode for MasteringDisplayColorVolume {
    const MIN_ENCODED_SIZE: usize = 10 * size_of::<f32>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let mut volume = MasteringDisplayColorVolume::default();
        for chromaticity in [
            &mut volume.red,
            &mut volume.green,
            &mut volume.blue,
            &mut volume.white_point,
        ] {
            chromaticity.x = decoder.decode::<f32>()?;
            chromaticity.y = decoder.decode::<f32>()?;
            if !chromaticity.x.is_finite() || !chromaticity.y.is_finite() {
                return Err(DecodeError::InvalidValue("IPC: Invalid mastering display chromaticity"));
            }
        }
        volume.maximum_luminance = decoder.decode::<f32>()?;
        volume.minimum_luminance = decoder.decode::<f32>()?;
        if !volume.maximum_luminance.is_finite() || !volume.minimum_luminance.is_finite() {
            return Err(DecodeError::InvalidValue("IPC: Invalid mastering display luminance"));
        }
        Ok(volume)
    }
}

impl Encode for ColorMetadata {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.cicp)?;
        encoder.encode(&self.mastering_display_color_volume)?;
        encoder.encode(&self.content_light_level_information)?;
        encoder.encode(&self.maximum_scene_luminance)?;
        Ok(())
    }
}

impl Decode for ColorMetadata {
    const MIN_ENCODED_SIZE: usize = CodingIndependentCodePoints::MIN_ENCODED_SIZE + 3;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let metadata = ColorMetadata {
            cicp: decoder.decode::<CodingIndependentCodePoints>()?,
            mastering_display_color_volume: decoder.decode::<Option<MasteringDisplayColorVolume>>()?,
            content_light_level_information: decoder.decode::<Option<ContentLightLevelInformation>>()?,
            maximum_scene_luminance: decoder.decode::<Option<f32>>()?,
        };
        if let Some(luminance) = metadata.maximum_scene_luminance {
            if !luminance.is_finite() {
                return Err(DecodeError::InvalidValue("IPC: Maximum scene luminance is not finite"));
            }
            if luminance <= 0.0 {
                return Err(DecodeError::InvalidValue(
                    "IPC: Maximum scene luminance is not positive",
                ));
            }
        }
        Ok(metadata)
    }
}

// Color metadata as it crosses to and from C++, where LibMediaCodecs/DecoderFFI.h declares it as
// LadybirdMediaColorMetadata.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FfiColorMetadata {
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub video_full_range_flag: u8,
    pub has_mastering_display_color_volume: bool,
    pub has_content_light_level_information: bool,
    pub has_maximum_scene_luminance: bool,
    // The chromaticities of red, green, blue and the white point, then the maximum and the minimum luminance.
    pub mastering_display_color_volume: [f32; 10],
    pub maximum_content_light_level: u16,
    pub maximum_frame_average_light_level: u16,
    pub maximum_scene_luminance: f32,
}

const _: () = assert!(size_of::<FfiColorMetadata>() == 56);
const _: () = assert!(offset_of!(FfiColorMetadata, mastering_display_color_volume) == 8);
const _: () = assert!(offset_of!(FfiColorMetadata, maximum_content_light_level) == 48);
const _: () = assert!(offset_of!(FfiColorMetadata, maximum_scene_luminance) == 52);

impl FfiColorMetadata {
    pub fn from_color_metadata(metadata: &ColorMetadata) -> Self {
        let mut ffi_metadata = FfiColorMetadata {
            color_primaries: metadata.cicp.color_primaries() as u8,
            transfer_characteristics: metadata.cicp.transfer_characteristics() as u8,
            matrix_coefficients: metadata.cicp.matrix_coefficients() as u8,
            video_full_range_flag: metadata.cicp.video_full_range_flag() as u8,
            ..FfiColorMetadata::default()
        };
        if let Some(volume) = &metadata.mastering_display_color_volume {
            ffi_metadata.has_mastering_display_color_volume = true;
            ffi_metadata.mastering_display_color_volume = [
                volume.red.x,
                volume.red.y,
                volume.green.x,
                volume.green.y,
                volume.blue.x,
                volume.blue.y,
                volume.white_point.x,
                volume.white_point.y,
                volume.maximum_luminance,
                volume.minimum_luminance,
            ];
        }
        if let Some(information) = &metadata.content_light_level_information {
            ffi_metadata.has_content_light_level_information = true;
            ffi_metadata.maximum_content_light_level = information.maximum_content_light_level;
            ffi_metadata.maximum_frame_average_light_level = information.maximum_frame_average_light_level;
        }
        if let Some(luminance) = metadata.maximum_scene_luminance {
            ffi_metadata.has_maximum_scene_luminance = true;
            ffi_metadata.maximum_scene_luminance = luminance;
        }
        ffi_metadata
    }

    pub fn to_color_metadata(&self) -> ColorMetadata {
        let [
            red_x,
            red_y,
            green_x,
            green_y,
            blue_x,
            blue_y,
            white_point_x,
            white_point_y,
            maximum,
            minimum,
        ] = self.mastering_display_color_volume;
        ColorMetadata {
            cicp: CodingIndependentCodePoints::new(
                color_primaries_from_code_point(self.color_primaries.into()),
                transfer_characteristics_from_code_point(self.transfer_characteristics.into()),
                matrix_coefficients_from_code_point(self.matrix_coefficients.into()),
                video_full_range_flag_from_code_point(self.video_full_range_flag.into()),
            ),
            mastering_display_color_volume: self.has_mastering_display_color_volume.then_some(
                MasteringDisplayColorVolume {
                    red: Chromaticity { x: red_x, y: red_y },
                    green: Chromaticity { x: green_x, y: green_y },
                    blue: Chromaticity { x: blue_x, y: blue_y },
                    white_point: Chromaticity {
                        x: white_point_x,
                        y: white_point_y,
                    },
                    maximum_luminance: maximum,
                    minimum_luminance: minimum,
                },
            ),
            content_light_level_information: self.has_content_light_level_information.then_some(
                ContentLightLevelInformation {
                    maximum_content_light_level: self.maximum_content_light_level,
                    maximum_frame_average_light_level: self.maximum_frame_average_light_level,
                },
            ),
            maximum_scene_luminance: self.has_maximum_scene_luminance.then_some(self.maximum_scene_luminance),
        }
    }
}

#[cfg(test)]
mod tests;
