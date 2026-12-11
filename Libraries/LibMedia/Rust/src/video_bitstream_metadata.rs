/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use crate::color::color_metadata::{ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::gfx::AlphaType;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::mem::offset_of;

// What a video frame's bitstream says alongside its picture, as the frames before it in decoding order leave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoBitstreamMetadata {
    // Its coding-independent code points are left unspecified.
    pub high_dynamic_range_metadata: ColorMetadata,
    // What the frame's coded data said of how alpha relates to colour, if anything.
    pub declared_alpha_type: Option<AlphaType>,
    // What holds for the frame if no frame that comes out before it has said anything.
    pub alpha_type_of_configuration: AlphaType,
}

impl Default for VideoBitstreamMetadata {
    fn default() -> Self {
        Self {
            high_dynamic_range_metadata: ColorMetadata::default(),
            declared_alpha_type: None,
            alpha_type_of_configuration: AlphaType::Unpremultiplied,
        }
    }
}

impl VideoBitstreamMetadata {
    // What the tracker says of the frame it was last given.
    pub fn of_latest_frame(tracker: &VideoBitstreamMetadataTracker) -> Self {
        let metadata = tracker.metadata();
        Self {
            high_dynamic_range_metadata: ColorMetadata {
                mastering_display_color_volume: metadata.mastering_display_color_volume,
                content_light_level_information: metadata.content_light_level_information,
                maximum_scene_luminance: metadata.maximum_scene_luminance,
                ..ColorMetadata::default()
            },
            declared_alpha_type: tracker.alpha_type_declared_by_frame(),
            alpha_type_of_configuration: tracker.alpha_type_of_configuration(),
        }
    }
}

impl Encode for VideoBitstreamMetadata {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.high_dynamic_range_metadata.mastering_display_color_volume)?;
        encoder.encode(&self.high_dynamic_range_metadata.content_light_level_information)?;
        encoder.encode(&self.high_dynamic_range_metadata.maximum_scene_luminance)?;
        encoder.encode(&self.declared_alpha_type)?;
        encoder.encode(&self.alpha_type_of_configuration)
    }
}

impl Decode for VideoBitstreamMetadata {
    const MIN_ENCODED_SIZE: usize = 5;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let high_dynamic_range_metadata = ColorMetadata {
            mastering_display_color_volume: decoder.decode::<Option<MasteringDisplayColorVolume>>()?,
            content_light_level_information: decoder.decode::<Option<ContentLightLevelInformation>>()?,
            maximum_scene_luminance: decoder.decode::<Option<f32>>()?,
            ..ColorMetadata::default()
        };
        if let Some(luminance) = high_dynamic_range_metadata.maximum_scene_luminance {
            if !luminance.is_finite() {
                return Err(DecodeError::InvalidValue("IPC: Maximum scene luminance is not finite"));
            }
            if luminance <= 0.0 {
                return Err(DecodeError::InvalidValue(
                    "IPC: Maximum scene luminance is not positive",
                ));
            }
        }
        Ok(Self {
            high_dynamic_range_metadata,
            declared_alpha_type: decoder.decode::<Option<AlphaType>>()?,
            alpha_type_of_configuration: decoder.decode::<AlphaType>()?,
        })
    }
}

// Bitstream metadata as it crosses to C++, where LibMediaCodecs/DecoderFFI.h declares it as
// LadybirdMediaBitstreamMetadata.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FfiBitstreamMetadata {
    pub has_mastering_display_color_volume: bool,
    pub has_content_light_level_information: bool,
    pub has_maximum_scene_luminance: bool,
    pub has_declared_alpha_type: bool,
    pub declared_alpha_type: u8,
    pub alpha_type_of_configuration: u8,
    // The chromaticities of red, green, blue and the white point, then the maximum and the minimum luminance.
    pub mastering_display_color_volume: [f32; 10],
    pub maximum_content_light_level: u16,
    pub maximum_frame_average_light_level: u16,
    pub maximum_scene_luminance: f32,
}

const _: () = assert!(size_of::<FfiBitstreamMetadata>() == 56);
const _: () = assert!(offset_of!(FfiBitstreamMetadata, declared_alpha_type) == 4);
const _: () = assert!(offset_of!(FfiBitstreamMetadata, alpha_type_of_configuration) == 5);
const _: () = assert!(offset_of!(FfiBitstreamMetadata, mastering_display_color_volume) == 8);
const _: () = assert!(offset_of!(FfiBitstreamMetadata, maximum_content_light_level) == 48);
const _: () = assert!(offset_of!(FfiBitstreamMetadata, maximum_scene_luminance) == 52);

impl FfiBitstreamMetadata {
    pub fn from_bitstream_metadata(metadata: &VideoBitstreamMetadata) -> Self {
        let high_dynamic_range_metadata = &metadata.high_dynamic_range_metadata;
        let mut ffi_metadata = FfiBitstreamMetadata {
            alpha_type_of_configuration: metadata.alpha_type_of_configuration as u8,
            declared_alpha_type: AlphaType::Premultiplied as u8,
            ..FfiBitstreamMetadata::default()
        };
        if let Some(volume) = &high_dynamic_range_metadata.mastering_display_color_volume {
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
        if let Some(information) = &high_dynamic_range_metadata.content_light_level_information {
            ffi_metadata.has_content_light_level_information = true;
            ffi_metadata.maximum_content_light_level = information.maximum_content_light_level;
            ffi_metadata.maximum_frame_average_light_level = information.maximum_frame_average_light_level;
        }
        if let Some(luminance) = high_dynamic_range_metadata.maximum_scene_luminance {
            ffi_metadata.has_maximum_scene_luminance = true;
            ffi_metadata.maximum_scene_luminance = luminance;
        }
        if let Some(alpha_type) = metadata.declared_alpha_type {
            ffi_metadata.has_declared_alpha_type = true;
            ffi_metadata.declared_alpha_type = alpha_type as u8;
        }
        ffi_metadata
    }
}

#[cfg(test)]
mod tests;
