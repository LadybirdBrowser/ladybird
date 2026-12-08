/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::coding_independent_code_points::{
    ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::subsampling::Subsampling;

#[test]
fn adopt_specified_values_ignores_reserved_and_unspecified_values() {
    let mut cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::BT709,
        TransferCharacteristics::BT709,
        MatrixCoefficients::BT709,
        VideoFullRangeFlag::Studio,
    );

    cicp.adopt_specified_values(CodingIndependentCodePoints::new(
        ColorPrimaries::Reserved,
        TransferCharacteristics::Reserved,
        MatrixCoefficients::Unspecified,
        VideoFullRangeFlag::Unspecified,
    ));

    assert_eq!(cicp.color_primaries(), ColorPrimaries::BT709);
    assert_eq!(cicp.transfer_characteristics(), TransferCharacteristics::BT709);
    assert_eq!(cicp.matrix_coefficients(), MatrixCoefficients::BT709);
    assert_eq!(cicp.video_full_range_flag(), VideoFullRangeFlag::Studio);
}

#[test]
fn adopt_specified_values_adopts_valid_values() {
    let mut cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::Unspecified,
        TransferCharacteristics::Unspecified,
        MatrixCoefficients::Unspecified,
        VideoFullRangeFlag::Unspecified,
    );

    cicp.adopt_specified_values(CodingIndependentCodePoints::new(
        ColorPrimaries::BT2020,
        TransferCharacteristics::SRGB,
        MatrixCoefficients::BT601,
        VideoFullRangeFlag::Full,
    ));

    assert_eq!(cicp.color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(cicp.transfer_characteristics(), TransferCharacteristics::SRGB);
    assert_eq!(cicp.matrix_coefficients(), MatrixCoefficients::BT601);
    assert_eq!(cicp.video_full_range_flag(), VideoFullRangeFlag::Full);
}

#[test]
fn adopting_content_light_levels_keeps_known_levels_over_unknown_ones() {
    let mut metadata = ColorMetadata {
        content_light_level_information: Some(ContentLightLevelInformation {
            maximum_content_light_level: 1000,
            maximum_frame_average_light_level: 400,
        }),
        ..Default::default()
    };

    let unknown_peak = ColorMetadata {
        content_light_level_information: Some(ContentLightLevelInformation {
            maximum_content_light_level: 0,
            maximum_frame_average_light_level: 300,
        }),
        ..Default::default()
    };
    metadata.adopt_specified_values(&unknown_peak);
    assert_eq!(
        metadata
            .content_light_level_information
            .unwrap()
            .maximum_content_light_level,
        1000
    );
    assert_eq!(
        metadata
            .content_light_level_information
            .unwrap()
            .maximum_frame_average_light_level,
        300
    );

    let unknown_levels = ColorMetadata {
        content_light_level_information: Some(ContentLightLevelInformation::default()),
        ..Default::default()
    };
    metadata.adopt_specified_values(&unknown_levels);
    assert_eq!(
        metadata
            .content_light_level_information
            .unwrap()
            .maximum_content_light_level,
        1000
    );
    assert_eq!(
        metadata
            .content_light_level_information
            .unwrap()
            .maximum_frame_average_light_level,
        300
    );
}

#[test]
fn subsampling_is_formatted_as_a_ratio() {
    assert_eq!(format!("{}", Subsampling::yuv420()), "4:2:0");
    assert_eq!(format!("{}", Subsampling::yuv422()), "4:2:2");
    assert_eq!(format!("{}", Subsampling::yuv444()), "4:4:4");
    assert_eq!(format!("{}", Subsampling::new(false, true)), "4:4:0");
}

#[test]
fn high_dynamic_range_metadata_is_formatted_in_its_units() {
    let volume = MasteringDisplayColorVolume {
        red: Chromaticity { x: 0.708, y: 0.292 },
        green: Chromaticity { x: 0.17, y: 0.797 },
        blue: Chromaticity { x: 0.131, y: 0.046 },
        white_point: Chromaticity { x: 0.3127, y: 0.329 },
        maximum_luminance: 1000.0,
        minimum_luminance: 0.0001,
    };
    assert_eq!(
        format!("{volume}"),
        "R (0.708, 0.292) G (0.17, 0.797) B (0.131, 0.046) WP (0.3127, 0.329), 0.0001-1000 cd/m²"
    );

    assert_eq!(
        format!(
            "{}",
            ContentLightLevelInformation {
                maximum_content_light_level: 1000,
                maximum_frame_average_light_level: 400
            }
        ),
        "MaxCLL 1000 cd/m², MaxFALL 400 cd/m²"
    );
    assert_eq!(
        format!(
            "{}",
            ContentLightLevelInformation {
                maximum_content_light_level: 0,
                maximum_frame_average_light_level: 400
            }
        ),
        "MaxCLL unknown, MaxFALL 400 cd/m²"
    );
}

#[test]
fn code_points_are_formatted_by_their_common_names() {
    assert_eq!(format!("{}", TransferCharacteristics::SMPTE2084), "PQ");
    assert_eq!(format!("{}", TransferCharacteristics::HLG), "HLG");
    assert_eq!(
        format!("{}", MatrixCoefficients::BT2020NonConstantLuminance),
        "BT.2020 (NCL)"
    );
    assert_eq!(format!("{}", ColorPrimaries::BT470BG), "BT.470 B/G");
    assert_eq!(format!("{}", ColorPrimaries::SMPTE432), "Display P3");
}

#[test]
fn floats_are_formatted_with_general_precision_as_ak_does() {
    assert_eq!(format_f32_with_precision(0.0, 4), "0");
    assert_eq!(format_f32_with_precision(-0.0, 4), "0");
    assert_eq!(format_f32_with_precision(0.5, 1), "0.5");
    assert_eq!(format_f32_with_precision(0.04, 1), "0");
    assert_eq!(format_f32_with_precision(1.25, 4), "1.25");
    assert_eq!(format_f32_with_precision(-2.0, 4), "-2");
    assert_eq!(format_f32_with_precision(10000.5, 1), "10000.5");
    assert_eq!(format_f32_with_precision(1.0e7, 1), "10000000");
    assert_eq!(format_f32_with_precision(1.5e-5, 4), "0");
    assert_eq!(format_f32_with_precision(1.2345e-7, 2), "1.23e-7");
    assert_eq!(format_f32_with_precision(1.0e-7, 2), "1e-7");
    assert_eq!(format_f32_with_precision(1.5e30, 4), "1.5e+30");
    assert_eq!(format_f32_with_precision(f32::NAN, 4), "nan");
    assert_eq!(format_f32_with_precision(f32::NEG_INFINITY, 4), "-inf");
}

fn volume() -> MasteringDisplayColorVolume {
    MasteringDisplayColorVolume {
        red: Chromaticity { x: 0.708, y: 0.292 },
        green: Chromaticity { x: 0.17, y: 0.797 },
        blue: Chromaticity { x: 0.131, y: 0.046 },
        white_point: Chromaticity { x: 0.3127, y: 0.329 },
        maximum_luminance: 1000.0,
        minimum_luminance: 0.0001,
    }
}

fn volume_bytes(volume: &MasteringDisplayColorVolume) -> Vec<u8> {
    let mut bytes = Vec::new();
    for chromaticity in [volume.red, volume.green, volume.blue, volume.white_point] {
        bytes.extend_from_slice(&chromaticity.x.to_ne_bytes());
        bytes.extend_from_slice(&chromaticity.y.to_ne_bytes());
    }
    bytes.extend_from_slice(&volume.maximum_luminance.to_ne_bytes());
    bytes.extend_from_slice(&volume.minimum_luminance.to_ne_bytes());
    bytes
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(value).unwrap();
    encoder.finish().0
}

#[test]
fn mastering_display_color_volumes_go_as_their_floats() {
    let expected = volume_bytes(&volume());
    assert_eq!(expected.len(), 40);
    assert_eq!(encode(&volume()), expected);
    assert_eq!(
        Decoder::new(&expected, []).decode::<MasteringDisplayColorVolume>(),
        Ok(volume())
    );
}

#[test]
fn mastering_display_color_volumes_that_are_not_finite_are_refused() {
    for (offset, value) in [(0, f32::NAN), (12, f32::INFINITY), (28, f32::NEG_INFINITY)] {
        let mut bytes = volume_bytes(&volume());
        bytes[offset..][..4].copy_from_slice(&value.to_ne_bytes());
        assert_eq!(
            Decoder::new(&bytes, []).decode::<MasteringDisplayColorVolume>(),
            Err(DecodeError::InvalidValue("IPC: Invalid mastering display chromaticity"))
        );
    }
    for offset in [32, 36] {
        let mut bytes = volume_bytes(&volume());
        bytes[offset..][..4].copy_from_slice(&f32::NAN.to_ne_bytes());
        assert_eq!(
            Decoder::new(&bytes, []).decode::<MasteringDisplayColorVolume>(),
            Err(DecodeError::InvalidValue("IPC: Invalid mastering display luminance"))
        );
    }
    let bytes = volume_bytes(&volume());
    assert_eq!(
        Decoder::new(&bytes[..39], []).decode::<MasteringDisplayColorVolume>(),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn content_light_levels_go_as_two_u16s() {
    let information = ContentLightLevelInformation {
        maximum_content_light_level: 1000,
        maximum_frame_average_light_level: 400,
    };
    let mut expected = Vec::new();
    expected.extend_from_slice(&1000u16.to_ne_bytes());
    expected.extend_from_slice(&400u16.to_ne_bytes());
    assert_eq!(encode(&information), expected);
    assert_eq!(
        Decoder::new(&expected, []).decode::<ContentLightLevelInformation>(),
        Ok(information)
    );
    assert_eq!(
        Decoder::new(&expected[..3], []).decode::<ContentLightLevelInformation>(),
        Err(DecodeError::UnexpectedEnd)
    );
}

fn metadata() -> ColorMetadata {
    ColorMetadata {
        cicp: CodingIndependentCodePoints::new(
            ColorPrimaries::BT2020,
            TransferCharacteristics::SMPTE2084,
            MatrixCoefficients::BT2020NonConstantLuminance,
            VideoFullRangeFlag::Studio,
        ),
        mastering_display_color_volume: Some(volume()),
        content_light_level_information: Some(ContentLightLevelInformation {
            maximum_content_light_level: 1000,
            maximum_frame_average_light_level: 400,
        }),
        maximum_scene_luminance: Some(250.0),
    }
}

fn metadata_bytes(maximum_scene_luminance: f32) -> Vec<u8> {
    let mut bytes = vec![9u8, 16, 9, 0];
    bytes.push(1);
    bytes.extend_from_slice(&volume_bytes(&volume()));
    bytes.push(1);
    bytes.extend_from_slice(&1000u16.to_ne_bytes());
    bytes.extend_from_slice(&400u16.to_ne_bytes());
    bytes.push(1);
    bytes.extend_from_slice(&maximum_scene_luminance.to_ne_bytes());
    bytes
}

#[test]
fn color_metadata_goes_as_its_fields_in_order() {
    let expected = metadata_bytes(250.0);
    assert_eq!(encode(&metadata()), expected);
    assert_eq!(Decoder::new(&expected, []).decode::<ColorMetadata>(), Ok(metadata()));

    let empty = [2u8, 2, 2, 2, 0, 0, 0];
    assert_eq!(encode(&ColorMetadata::default()), empty);
    assert_eq!(
        Decoder::new(&empty, []).decode::<ColorMetadata>(),
        Ok(ColorMetadata::default())
    );
}

#[test]
fn color_metadata_with_an_impossible_scene_luminance_is_refused() {
    for luminance in [f32::NAN, f32::INFINITY] {
        assert_eq!(
            Decoder::new(&metadata_bytes(luminance), []).decode::<ColorMetadata>(),
            Err(DecodeError::InvalidValue("IPC: Maximum scene luminance is not finite"))
        );
    }
    for luminance in [0.0, -1.0] {
        assert_eq!(
            Decoder::new(&metadata_bytes(luminance), []).decode::<ColorMetadata>(),
            Err(DecodeError::InvalidValue(
                "IPC: Maximum scene luminance is not positive"
            ))
        );
    }
}

#[test]
fn color_metadata_with_invalid_parts_is_refused() {
    let mut bytes = metadata_bytes(250.0);
    bytes[0] = 3;
    assert_eq!(
        Decoder::new(&bytes, []).decode::<ColorMetadata>(),
        Err(DecodeError::InvalidValue("IPC: Invalid CICP metadata"))
    );

    let mut bytes = metadata_bytes(250.0);
    bytes[4] = 2;
    assert_eq!(
        Decoder::new(&bytes, []).decode::<ColorMetadata>(),
        Err(DecodeError::InvalidBoolean(2))
    );

    let mut bytes = metadata_bytes(250.0);
    bytes[5..9].copy_from_slice(&f32::NAN.to_ne_bytes());
    assert_eq!(
        Decoder::new(&bytes, []).decode::<ColorMetadata>(),
        Err(DecodeError::InvalidValue("IPC: Invalid mastering display chromaticity"))
    );
}

#[test]
fn metadata_converts_to_its_ffi_form_and_back_unchanged() {
    let metadata = ColorMetadata {
        cicp: CodingIndependentCodePoints::new(
            ColorPrimaries::BT2020,
            TransferCharacteristics::SMPTE2084,
            MatrixCoefficients::BT2020NonConstantLuminance,
            VideoFullRangeFlag::Studio,
        ),
        mastering_display_color_volume: Some(MasteringDisplayColorVolume {
            red: Chromaticity { x: 0.1, y: 0.2 },
            green: Chromaticity { x: 0.3, y: 0.4 },
            blue: Chromaticity { x: 0.5, y: 0.6 },
            white_point: Chromaticity { x: 0.7, y: 0.8 },
            maximum_luminance: 1000.0,
            minimum_luminance: 0.005,
        }),
        content_light_level_information: Some(ContentLightLevelInformation {
            maximum_content_light_level: 800,
            maximum_frame_average_light_level: 200,
        }),
        maximum_scene_luminance: Some(650.0),
    };
    assert_eq!(
        FfiColorMetadata::from_color_metadata(&metadata).to_color_metadata(),
        metadata
    );

    let unspecified = ColorMetadata::default();
    let ffi_metadata = FfiColorMetadata::from_color_metadata(&unspecified);
    assert!(!ffi_metadata.has_mastering_display_color_volume);
    assert!(!ffi_metadata.has_content_light_level_information);
    assert!(!ffi_metadata.has_maximum_scene_luminance);
    assert_eq!(ffi_metadata.to_color_metadata(), unspecified);
}
