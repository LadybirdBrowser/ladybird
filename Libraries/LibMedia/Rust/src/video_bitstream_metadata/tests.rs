/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libipc_rust::wire::{DecodeError, Decoder, Encoder};

fn metadata_with_light_levels_and_a_scene_peak() -> VideoBitstreamMetadata {
    VideoBitstreamMetadata {
        high_dynamic_range_metadata: ColorMetadata {
            content_light_level_information: Some(ContentLightLevelInformation {
                maximum_content_light_level: 1000,
                maximum_frame_average_light_level: 400,
            }),
            maximum_scene_luminance: Some(100.0),
            ..ColorMetadata::default()
        },
        declared_alpha_type: Some(AlphaType::Premultiplied),
        alpha_type_of_configuration: AlphaType::Unpremultiplied,
    }
}

// Each optional field goes as a bool and its value, the values little-endian, and the alpha types as their
// underlying bytes.
#[rustfmt::skip]
const ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK: [u8; 14] = [
    0,
    1, 0xe8, 0x03, 0x90, 0x01,
    1, 0x00, 0x00, 0xc8, 0x42,
    1, 0,
    1,
];

#[test]
fn bitstream_metadata_goes_as_its_optional_fields_and_alpha_types() {
    let mut encoder = Encoder::new();
    encoder.encode(&metadata_with_light_levels_and_a_scene_peak()).unwrap();
    let (bytes, _) = encoder.finish();
    assert_eq!(bytes, ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK);
    assert_eq!(
        Decoder::new(&bytes, []).decode::<VideoBitstreamMetadata>(),
        Ok(metadata_with_light_levels_and_a_scene_peak())
    );
}

#[test]
fn bitstream_metadata_with_an_alpha_type_out_of_range_is_refused() {
    let mut declared = ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK;
    declared[12] = 2;
    assert!(Decoder::new(&declared, []).decode::<VideoBitstreamMetadata>().is_err());

    let mut of_the_configuration = ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK;
    of_the_configuration[13] = 2;
    assert!(
        Decoder::new(&of_the_configuration, [])
            .decode::<VideoBitstreamMetadata>()
            .is_err()
    );
}

#[test]
fn bitstream_metadata_with_a_scene_peak_that_is_not_a_positive_luminance_is_refused() {
    let mut zero_peak = ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK;
    zero_peak[7..11].copy_from_slice(&0.0f32.to_le_bytes());
    assert_eq!(
        Decoder::new(&zero_peak, []).decode::<VideoBitstreamMetadata>(),
        Err(DecodeError::InvalidValue(
            "IPC: Maximum scene luminance is not positive"
        ))
    );

    let mut infinite_peak = ENCODED_METADATA_WITH_LIGHT_LEVELS_AND_A_SCENE_PEAK;
    infinite_peak[7..11].copy_from_slice(&f32::INFINITY.to_le_bytes());
    assert_eq!(
        Decoder::new(&infinite_peak, []).decode::<VideoBitstreamMetadata>(),
        Err(DecodeError::InvalidValue("IPC: Maximum scene luminance is not finite"))
    );
}

#[test]
fn bitstream_metadata_crosses_to_cpp_with_presence_flags() {
    let ffi_metadata = FfiBitstreamMetadata::from_bitstream_metadata(&metadata_with_light_levels_and_a_scene_peak());
    assert!(!ffi_metadata.has_mastering_display_color_volume);
    assert!(ffi_metadata.has_content_light_level_information);
    assert_eq!(ffi_metadata.maximum_content_light_level, 1000);
    assert_eq!(ffi_metadata.maximum_frame_average_light_level, 400);
    assert!(ffi_metadata.has_maximum_scene_luminance);
    assert_eq!(ffi_metadata.maximum_scene_luminance, 100.0);
    assert!(ffi_metadata.has_declared_alpha_type);
    assert_eq!(ffi_metadata.declared_alpha_type, AlphaType::Premultiplied as u8);
    assert_eq!(
        ffi_metadata.alpha_type_of_configuration,
        AlphaType::Unpremultiplied as u8
    );
}
