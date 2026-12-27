/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, TransferCharacteristics, VideoFullRangeFlag,
};

fn valid_metadata() -> VideoFrameMetadata {
    VideoFrameMetadata {
        timestamp: Duration::from_milliseconds(1500),
        duration: Duration::from_milliseconds(40),
        size: IntSize::new(1920, 1080),
        bit_depth: 10,
        subsampling: Subsampling::yuv422(),
        color_metadata: ColorMetadata {
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT2020,
                TransferCharacteristics::SMPTE2084,
                MatrixCoefficients::BT2020NonConstantLuminance,
                VideoFullRangeFlag::Studio,
            ),
            mastering_display_color_volume: None,
            content_light_level_information: None,
            maximum_scene_luminance: Some(400.0),
        },
        alpha_type: Some(AlphaType::Unpremultiplied),
        attached_alpha_bit_depth: Some(8),
    }
}

// The bytes that IPC::encode(Encoder&, Media::VideoFrameMetadata const&) writes for valid_metadata().
fn valid_metadata_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    // timestamp: floored seconds, then nanoseconds.
    bytes.extend_from_slice(&1i64.to_ne_bytes());
    bytes.extend_from_slice(&500_000_000u32.to_ne_bytes());
    // duration
    bytes.extend_from_slice(&0i64.to_ne_bytes());
    bytes.extend_from_slice(&40_000_000u32.to_ne_bytes());
    // size
    bytes.extend_from_slice(&1920i32.to_ne_bytes());
    bytes.extend_from_slice(&1080i32.to_ne_bytes());
    // bit_depth, subsampling.x(), subsampling.y()
    bytes.extend_from_slice(&[10, 1, 0]);
    // cicp: primaries, transfer characteristics, matrix coefficients, range.
    bytes.extend_from_slice(&[9, 16, 9, 0]);
    // No mastering display color volume, no content light level information.
    bytes.extend_from_slice(&[0, 0]);
    // maximum_scene_luminance
    bytes.push(1);
    bytes.extend_from_slice(&400.0f32.to_ne_bytes());
    // alpha_type
    bytes.extend_from_slice(&[1, 1]);
    // attached_alpha_bit_depth
    bytes.extend_from_slice(&[1, 8]);
    bytes
}

fn encode(metadata: &VideoFrameMetadata) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(metadata).unwrap();
    encoder.finish().0
}

#[test]
fn metadata_goes_as_its_ipc_encoding() {
    let metadata = valid_metadata();
    assert!(metadata.is_valid());
    let bytes = encode(&metadata);
    assert_eq!(bytes, valid_metadata_bytes());

    let mut decoder = Decoder::new(&bytes, []);
    assert_eq!(decoder.decode::<VideoFrameMetadata>().unwrap(), metadata);
    assert!(decoder.is_at_end());
}

#[test]
fn metadata_without_optional_values_goes_as_its_ipc_encoding() {
    let metadata = VideoFrameMetadata {
        timestamp: Duration::from_milliseconds(-1500),
        duration: Duration::zero(),
        size: IntSize::new(2, 2),
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        color_metadata: ColorMetadata::default(),
        alpha_type: None,
        attached_alpha_bit_depth: None,
    };
    let mut expected = Vec::new();
    expected.extend_from_slice(&(-2i64).to_ne_bytes());
    expected.extend_from_slice(&500_000_000u32.to_ne_bytes());
    expected.extend_from_slice(&0i64.to_ne_bytes());
    expected.extend_from_slice(&0u32.to_ne_bytes());
    expected.extend_from_slice(&2i32.to_ne_bytes());
    expected.extend_from_slice(&2i32.to_ne_bytes());
    expected.extend_from_slice(&[8, 1, 1]);
    expected.extend_from_slice(&[2, 2, 2, 2]);
    expected.extend_from_slice(&[0, 0, 0, 0, 0]);
    let bytes = encode(&metadata);
    assert_eq!(bytes, expected);
    assert_eq!(
        Decoder::new(&bytes, []).decode::<VideoFrameMetadata>().unwrap(),
        metadata
    );
}

#[test]
fn metadata_of_a_frame_that_could_not_have_been_decoded_is_refused() {
    let refused = |change: &dyn Fn(&mut VideoFrameMetadata)| {
        let mut metadata = valid_metadata();
        change(&mut metadata);
        assert!(!metadata.is_valid());
        assert_eq!(
            Decoder::new(&encode(&metadata), []).decode::<VideoFrameMetadata>(),
            Err(DecodeError::InvalidValue(
                "Video frame metadata describes a frame that could not have been decoded"
            ))
        );
    };

    refused(&|metadata| metadata.duration = Duration::from_nanoseconds(-1));
    for bit_depth in [0, 7, 9, 11, 13, 16] {
        refused(&|metadata| metadata.bit_depth = bit_depth);
    }
    refused(&|metadata| metadata.size = IntSize::new(0, 1080));
    refused(&|metadata| metadata.size = IntSize::new(1920, -1));
    refused(&|metadata| metadata.size = IntSize::new(32768, 2));
    refused(&|metadata| metadata.size = IntSize::new(32767, 32767));
    refused(&|metadata| {
        metadata
            .color_metadata
            .cicp
            .set_matrix_coefficients(MatrixCoefficients::Identity);
    });
    refused(&|metadata| metadata.alpha_type = None);
    for attached_alpha_bit_depth in [0, 9, 16] {
        refused(&|metadata| metadata.attached_alpha_bit_depth = Some(attached_alpha_bit_depth));
    }

    // An identity matrix is what a picture without chroma subsampling holds RGB with.
    let mut metadata = valid_metadata();
    metadata.subsampling = Subsampling::yuv444();
    metadata
        .color_metadata
        .cicp
        .set_matrix_coefficients(MatrixCoefficients::Identity);
    assert!(metadata.is_valid());
}

#[test]
fn metadata_with_reserved_color_code_points_is_accepted() {
    let mut metadata = valid_metadata();
    metadata.color_metadata.cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::Reserved,
        TransferCharacteristics::Reserved,
        MatrixCoefficients::Reserved,
        VideoFullRangeFlag::Unknown,
    );
    assert!(metadata.is_valid());
    assert_eq!(
        Decoder::new(&encode(&metadata), []).decode::<VideoFrameMetadata>(),
        Ok(metadata)
    );

    // Matrix coefficients that are undefined.
    let mut bytes = valid_metadata_bytes();
    bytes[12 + 12 + 8 + 3 + 2] = 200;
    let mut expected = valid_metadata();
    expected
        .color_metadata
        .cicp
        .set_matrix_coefficients(MatrixCoefficients::Reserved);
    assert_eq!(Decoder::new(&bytes, []).decode::<VideoFrameMetadata>(), Ok(expected));
}

#[test]
fn bytes_that_name_no_value_are_refused() {
    let alpha_type_offset = valid_metadata_bytes().len() - 3;
    let mut bytes = valid_metadata_bytes();
    bytes[alpha_type_offset] = 2;
    assert!(Decoder::new(&bytes, []).decode::<VideoFrameMetadata>().is_err());

    let bytes = valid_metadata_bytes();
    for length in 0..bytes.len() {
        assert!(
            Decoder::new(&bytes[..length], [])
                .decode::<VideoFrameMetadata>()
                .is_err()
        );
    }
}

#[test]
fn planes_lay_out_at_aligned_offsets() {
    let layout = frame_plane_layout(IntSize::new(2, 2), 8, Subsampling::yuv420(), false).unwrap();
    assert_eq!(
        layout,
        FramePlaneLayout {
            y_size: 4,
            u_offset: 64,
            u_size: 1,
            v_offset: 128,
            v_size: 1,
            alpha_offset: 0,
            alpha_size: 0,
            total_byte_count: 129,
        }
    );
    let layout = frame_plane_layout(IntSize::new(100, 50), 10, Subsampling::yuv422(), true).unwrap();
    assert_eq!(
        layout,
        FramePlaneLayout {
            y_size: 10_000,
            u_offset: 10_048,
            u_size: 5_000,
            v_offset: 15_104,
            v_size: 5_000,
            alpha_offset: 20_160,
            alpha_size: 10_000,
            total_byte_count: 30_160,
        }
    );
    let layout = frame_plane_layout(IntSize::new(5, 3), 8, Subsampling::yuv420(), true).unwrap();
    assert_eq!(
        layout,
        FramePlaneLayout {
            y_size: 15,
            u_offset: 64,
            u_size: 6,
            v_offset: 128,
            v_size: 6,
            alpha_offset: 192,
            alpha_size: 15,
            total_byte_count: 207,
        }
    );
    assert!(frame_plane_layout(IntSize::new(-2, 2), 8, Subsampling::yuv420(), false).is_err());
    assert!(frame_plane_layout(IntSize::new(2, 2), 0, Subsampling::yuv420(), false).is_err());
    assert!(frame_plane_layout(IntSize::new(16384, 32767), 8, Subsampling::yuv420(), false).is_ok());
    assert!(frame_plane_layout(IntSize::new(23171, 23171), 8, Subsampling::yuv420(), false).is_err());
    assert!(frame_plane_layout(IntSize::new(0, 2), 8, Subsampling::yuv420(), false).is_err());
    assert!(frame_plane_layout(IntSize::new(2, 2), 13, Subsampling::yuv420(), false).is_err());
    assert!(frame_plane_layout(IntSize::new(32768, 2), 8, Subsampling::yuv420(), false).is_err());
}
