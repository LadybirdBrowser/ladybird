/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use crate::color::color_metadata::{ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::gfx::AlphaType;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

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

#[cfg(test)]
mod tests;
