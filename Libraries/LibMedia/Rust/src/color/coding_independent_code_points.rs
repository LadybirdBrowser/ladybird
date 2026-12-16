/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt;

// CICP is defined by H.273:
// https://www.itu.int/rec/T-REC-H.273/en
// See the Section 8.
// Current edition is from 07/21.

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode)]
#[repr(u8)]
pub enum ColorPrimaries {
    // Reserved
    BT709 = 1,
    Unspecified = 2, // Used by codecs to indicate that an alternative value may be used.
    Reserved = 3,
    BT470M = 4,
    BT470BG = 5,
    BT601 = 6,
    SMPTE240 = 7,
    GenericFilm = 8,
    BT2020 = 9,
    XYZ = 10,
    SMPTE431 = 11,
    SMPTE432 = 12,
    EBU3213 = 22,
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode)]
#[repr(u8)]
pub enum TransferCharacteristics {
    // Reserved
    BT709 = 1,
    Unspecified = 2, // Used by codecs to indicate that an alternative value may be used
    Reserved = 3,
    BT470M = 4,
    BT470BG = 5,
    BT601 = 6, // BT.601 or Rec. 601
    SMPTE240 = 7,
    Linear = 8,
    Log100 = 9,
    Log100Sqrt10 = 10,
    IEC61966 = 11,
    BT1361 = 12,
    SRGB = 13,
    BT2020BitDepth10 = 14,
    BT2020BitDepth12 = 15,
    SMPTE2084 = 16, // Also known as PQ
    SMPTE428 = 17,
    HLG = 18,
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode)]
#[repr(u8)]
pub enum MatrixCoefficients {
    Identity = 0,
    BT709 = 1,
    Unspecified = 2, // Used by codecs to indicate that an alternative value may be used.
    Reserved = 3,
    FCC = 4,
    BT470BG = 5,
    BT601 = 6,
    SMPTE240 = 7,
    YCgCo = 8,
    BT2020NonConstantLuminance = 9,
    BT2020ConstantLuminance = 10,
    SMPTE2085 = 11,
    ChromaticityDerivedNonConstantLuminance = 12,
    ChromaticityDerivedConstantLuminance = 13,
    ICtCp = 14,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode)]
#[repr(u8)]
pub enum VideoFullRangeFlag {
    Studio = 0,      // Y range 16..235, UV range 16..240
    Full = 1,        // 0..255
    Unspecified = 2, // Used by codecs to indicate that an alternative value may be used.
    Unknown = 3,
}

pub const fn color_primaries_valid(color_primaries: ColorPrimaries) -> bool {
    match color_primaries {
        ColorPrimaries::Unspecified | ColorPrimaries::Reserved => false,
        ColorPrimaries::BT709
        | ColorPrimaries::BT470M
        | ColorPrimaries::BT470BG
        | ColorPrimaries::BT601
        | ColorPrimaries::SMPTE240
        | ColorPrimaries::GenericFilm
        | ColorPrimaries::BT2020
        | ColorPrimaries::XYZ
        | ColorPrimaries::SMPTE431
        | ColorPrimaries::SMPTE432
        | ColorPrimaries::EBU3213 => true,
    }
}

pub const fn transfer_characteristics_valid(transfer_characteristics: TransferCharacteristics) -> bool {
    match transfer_characteristics {
        TransferCharacteristics::Unspecified | TransferCharacteristics::Reserved => false,
        TransferCharacteristics::BT709
        | TransferCharacteristics::BT470M
        | TransferCharacteristics::BT470BG
        | TransferCharacteristics::BT601
        | TransferCharacteristics::SMPTE240
        | TransferCharacteristics::Linear
        | TransferCharacteristics::Log100
        | TransferCharacteristics::Log100Sqrt10
        | TransferCharacteristics::IEC61966
        | TransferCharacteristics::BT1361
        | TransferCharacteristics::SRGB
        | TransferCharacteristics::BT2020BitDepth10
        | TransferCharacteristics::BT2020BitDepth12
        | TransferCharacteristics::SMPTE2084
        | TransferCharacteristics::SMPTE428
        | TransferCharacteristics::HLG => true,
    }
}

pub const fn matrix_coefficients_valid(matrix_coefficients: MatrixCoefficients) -> bool {
    match matrix_coefficients {
        MatrixCoefficients::Unspecified | MatrixCoefficients::Reserved => false,
        MatrixCoefficients::Identity
        | MatrixCoefficients::BT709
        | MatrixCoefficients::FCC
        | MatrixCoefficients::BT470BG
        | MatrixCoefficients::BT601
        | MatrixCoefficients::SMPTE240
        | MatrixCoefficients::YCgCo
        | MatrixCoefficients::BT2020NonConstantLuminance
        | MatrixCoefficients::BT2020ConstantLuminance
        | MatrixCoefficients::SMPTE2085
        | MatrixCoefficients::ChromaticityDerivedNonConstantLuminance
        | MatrixCoefficients::ChromaticityDerivedConstantLuminance
        | MatrixCoefficients::ICtCp => true,
    }
}

pub const fn video_full_range_flag_valid(video_full_range_flag: VideoFullRangeFlag) -> bool {
    match video_full_range_flag {
        VideoFullRangeFlag::Unspecified | VideoFullRangeFlag::Unknown => false,
        VideoFullRangeFlag::Studio | VideoFullRangeFlag::Full => true,
    }
}

pub const fn color_primaries_from_code_point(code_point: u64) -> ColorPrimaries {
    match code_point {
        1 => ColorPrimaries::BT709,
        2 => ColorPrimaries::Unspecified,
        4 => ColorPrimaries::BT470M,
        5 => ColorPrimaries::BT470BG,
        6 => ColorPrimaries::BT601,
        7 => ColorPrimaries::SMPTE240,
        8 => ColorPrimaries::GenericFilm,
        9 => ColorPrimaries::BT2020,
        10 => ColorPrimaries::XYZ,
        11 => ColorPrimaries::SMPTE431,
        12 => ColorPrimaries::SMPTE432,
        22 => ColorPrimaries::EBU3213,
        _ => ColorPrimaries::Reserved,
    }
}

pub const fn transfer_characteristics_from_code_point(code_point: u64) -> TransferCharacteristics {
    match code_point {
        1 => TransferCharacteristics::BT709,
        2 => TransferCharacteristics::Unspecified,
        4 => TransferCharacteristics::BT470M,
        5 => TransferCharacteristics::BT470BG,
        6 => TransferCharacteristics::BT601,
        7 => TransferCharacteristics::SMPTE240,
        8 => TransferCharacteristics::Linear,
        9 => TransferCharacteristics::Log100,
        10 => TransferCharacteristics::Log100Sqrt10,
        11 => TransferCharacteristics::IEC61966,
        12 => TransferCharacteristics::BT1361,
        13 => TransferCharacteristics::SRGB,
        14 => TransferCharacteristics::BT2020BitDepth10,
        15 => TransferCharacteristics::BT2020BitDepth12,
        16 => TransferCharacteristics::SMPTE2084,
        17 => TransferCharacteristics::SMPTE428,
        18 => TransferCharacteristics::HLG,
        _ => TransferCharacteristics::Reserved,
    }
}

pub const fn matrix_coefficients_from_code_point(code_point: u64) -> MatrixCoefficients {
    match code_point {
        0 => MatrixCoefficients::Identity,
        1 => MatrixCoefficients::BT709,
        2 => MatrixCoefficients::Unspecified,
        4 => MatrixCoefficients::FCC,
        5 => MatrixCoefficients::BT470BG,
        6 => MatrixCoefficients::BT601,
        7 => MatrixCoefficients::SMPTE240,
        8 => MatrixCoefficients::YCgCo,
        9 => MatrixCoefficients::BT2020NonConstantLuminance,
        10 => MatrixCoefficients::BT2020ConstantLuminance,
        11 => MatrixCoefficients::SMPTE2085,
        12 => MatrixCoefficients::ChromaticityDerivedNonConstantLuminance,
        13 => MatrixCoefficients::ChromaticityDerivedConstantLuminance,
        14 => MatrixCoefficients::ICtCp,
        _ => MatrixCoefficients::Reserved,
    }
}

pub const fn video_full_range_flag_from_code_point(code_point: u64) -> VideoFullRangeFlag {
    match code_point {
        0 => VideoFullRangeFlag::Studio,
        1 => VideoFullRangeFlag::Full,
        2 => VideoFullRangeFlag::Unspecified,
        _ => VideoFullRangeFlag::Unknown,
    }
}

// https://en.wikipedia.org/wiki/Coding-independent_code_points
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CodingIndependentCodePoints {
    color_primaries: ColorPrimaries,
    transfer_characteristics: TransferCharacteristics,
    matrix_coefficients: MatrixCoefficients,
    video_full_range_flag: VideoFullRangeFlag,
}

impl Default for CodingIndependentCodePoints {
    fn default() -> Self {
        Self {
            color_primaries: ColorPrimaries::Unspecified,
            transfer_characteristics: TransferCharacteristics::Unspecified,
            matrix_coefficients: MatrixCoefficients::Unspecified,
            video_full_range_flag: VideoFullRangeFlag::Unspecified,
        }
    }
}

impl CodingIndependentCodePoints {
    pub const fn new(
        color_primaries: ColorPrimaries,
        transfer_characteristics: TransferCharacteristics,
        matrix_coefficients: MatrixCoefficients,
        video_full_range_flag: VideoFullRangeFlag,
    ) -> Self {
        Self {
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            video_full_range_flag,
        }
    }

    pub const fn color_primaries(&self) -> ColorPrimaries {
        self.color_primaries
    }

    pub const fn set_color_primaries(&mut self, value: ColorPrimaries) {
        self.color_primaries = value;
    }

    pub const fn transfer_characteristics(&self) -> TransferCharacteristics {
        self.transfer_characteristics
    }

    pub const fn set_transfer_characteristics(&mut self, value: TransferCharacteristics) {
        self.transfer_characteristics = value;
    }

    pub const fn matrix_coefficients(&self) -> MatrixCoefficients {
        self.matrix_coefficients
    }

    pub const fn set_matrix_coefficients(&mut self, value: MatrixCoefficients) {
        self.matrix_coefficients = value;
    }

    pub const fn video_full_range_flag(&self) -> VideoFullRangeFlag {
        self.video_full_range_flag
    }

    pub const fn set_video_full_range_flag(&mut self, value: VideoFullRangeFlag) {
        self.video_full_range_flag = value;
    }

    pub const fn is_valid_or_unspecified(&self) -> bool {
        (color_primaries_valid(self.color_primaries) || matches!(self.color_primaries, ColorPrimaries::Unspecified))
            && (transfer_characteristics_valid(self.transfer_characteristics)
                || matches!(self.transfer_characteristics, TransferCharacteristics::Unspecified))
            && (matrix_coefficients_valid(self.matrix_coefficients)
                || matches!(self.matrix_coefficients, MatrixCoefficients::Unspecified))
            && (video_full_range_flag_valid(self.video_full_range_flag)
                || matches!(self.video_full_range_flag, VideoFullRangeFlag::Unspecified))
    }

    pub const fn adopt_specified_values(&mut self, cicp: CodingIndependentCodePoints) {
        if color_primaries_valid(cicp.color_primaries()) {
            self.set_color_primaries(cicp.color_primaries());
        }
        if transfer_characteristics_valid(cicp.transfer_characteristics()) {
            self.set_transfer_characteristics(cicp.transfer_characteristics());
        }
        if matrix_coefficients_valid(cicp.matrix_coefficients()) {
            self.set_matrix_coefficients(cicp.matrix_coefficients());
        }
        if video_full_range_flag_valid(cicp.video_full_range_flag()) {
            self.set_video_full_range_flag(cicp.video_full_range_flag());
        }
    }
}

pub const fn color_primaries_to_string(color_primaries: ColorPrimaries) -> &'static str {
    match color_primaries {
        ColorPrimaries::BT709 => "BT.709",
        ColorPrimaries::Unspecified => "Unspecified",
        ColorPrimaries::BT470M => "BT.470 M",
        ColorPrimaries::BT470BG => "BT.470 B/G",
        ColorPrimaries::BT601 => "BT.601",
        ColorPrimaries::SMPTE240 => "SMPTE 240M",
        ColorPrimaries::GenericFilm => "Film",
        ColorPrimaries::BT2020 => "BT.2020",
        ColorPrimaries::XYZ => "XYZ",
        ColorPrimaries::SMPTE431 => "DCI-P3",
        ColorPrimaries::SMPTE432 => "Display P3",
        ColorPrimaries::EBU3213 => "EBU 3213",
        ColorPrimaries::Reserved => "Reserved",
    }
}

pub const fn transfer_characteristics_to_string(transfer_characteristics: TransferCharacteristics) -> &'static str {
    match transfer_characteristics {
        TransferCharacteristics::BT709 => "BT.709",
        TransferCharacteristics::Unspecified => "Unspecified",
        TransferCharacteristics::BT470M => "Gamma 2.2",
        TransferCharacteristics::BT470BG => "Gamma 2.8",
        TransferCharacteristics::BT601 => "BT.601",
        TransferCharacteristics::SMPTE240 => "SMPTE 240M",
        TransferCharacteristics::Linear => "Linear",
        TransferCharacteristics::Log100 => "Log 100:1",
        TransferCharacteristics::Log100Sqrt10 => "Log 316:1",
        TransferCharacteristics::IEC61966 => "xvYCC",
        TransferCharacteristics::BT1361 => "BT.1361",
        TransferCharacteristics::SRGB => "sRGB",
        TransferCharacteristics::BT2020BitDepth10 => "BT.2020 (10-bit)",
        TransferCharacteristics::BT2020BitDepth12 => "BT.2020 (12-bit)",
        TransferCharacteristics::SMPTE2084 => "PQ",
        TransferCharacteristics::SMPTE428 => "SMPTE 428",
        TransferCharacteristics::HLG => "HLG",
        TransferCharacteristics::Reserved => "Reserved",
    }
}

pub const fn matrix_coefficients_to_string(matrix_coefficients: MatrixCoefficients) -> &'static str {
    match matrix_coefficients {
        MatrixCoefficients::Identity => "Identity",
        MatrixCoefficients::BT709 => "BT.709",
        MatrixCoefficients::Unspecified => "Unspecified",
        MatrixCoefficients::FCC => "FCC",
        MatrixCoefficients::BT470BG => "BT.470 B/G",
        MatrixCoefficients::BT601 => "BT.601",
        MatrixCoefficients::SMPTE240 => "SMPTE 240M",
        MatrixCoefficients::YCgCo => "YCgCo",
        MatrixCoefficients::BT2020NonConstantLuminance => "BT.2020 (NCL)",
        MatrixCoefficients::BT2020ConstantLuminance => "BT.2020 (CL)",
        MatrixCoefficients::SMPTE2085 => "SMPTE 2085",
        MatrixCoefficients::ChromaticityDerivedNonConstantLuminance => "Chromaticity-derived (NCL)",
        MatrixCoefficients::ChromaticityDerivedConstantLuminance => "Chromaticity-derived (CL)",
        MatrixCoefficients::ICtCp => "ICtCp",
        MatrixCoefficients::Reserved => "Reserved",
    }
}

pub const fn video_full_range_flag_to_string(video_full_range_flag: VideoFullRangeFlag) -> &'static str {
    match video_full_range_flag {
        VideoFullRangeFlag::Studio => "Studio",
        VideoFullRangeFlag::Full => "Full",
        VideoFullRangeFlag::Unspecified => "Unspecified",
        VideoFullRangeFlag::Unknown => "Unknown",
    }
}

impl fmt::Display for ColorPrimaries {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(color_primaries_to_string(*self))
    }
}

impl fmt::Display for TransferCharacteristics {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(transfer_characteristics_to_string(*self))
    }
}

impl fmt::Display for MatrixCoefficients {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(matrix_coefficients_to_string(*self))
    }
}

impl fmt::Display for VideoFullRangeFlag {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(video_full_range_flag_to_string(*self))
    }
}

impl fmt::Display for CodingIndependentCodePoints {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "CICP {{ CP = {}, TC = {}, MC = {}, Range = {} }}",
            self.color_primaries(),
            self.transfer_characteristics(),
            self.matrix_coefficients(),
            self.video_full_range_flag()
        )
    }
}

impl Decode for ColorPrimaries {
    const MIN_ENCODED_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(color_primaries_from_code_point(decoder.decode::<u8>()?.into()))
    }
}

impl Decode for TransferCharacteristics {
    const MIN_ENCODED_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(transfer_characteristics_from_code_point(decoder.decode::<u8>()?.into()))
    }
}

impl Decode for MatrixCoefficients {
    const MIN_ENCODED_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(matrix_coefficients_from_code_point(decoder.decode::<u8>()?.into()))
    }
}

impl Decode for VideoFullRangeFlag {
    const MIN_ENCODED_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(video_full_range_flag_from_code_point(decoder.decode::<u8>()?.into()))
    }
}

impl Encode for CodingIndependentCodePoints {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.color_primaries())?;
        encoder.encode(&self.transfer_characteristics())?;
        encoder.encode(&self.matrix_coefficients())?;
        encoder.encode(&self.video_full_range_flag())?;
        Ok(())
    }
}

impl Decode for CodingIndependentCodePoints {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(CodingIndependentCodePoints::new(
            decoder.decode::<ColorPrimaries>()?,
            decoder.decode::<TransferCharacteristics>()?,
            decoder.decode::<MatrixCoefficients>()?,
            decoder.decode::<VideoFullRangeFlag>()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_points_go_as_their_four_bytes() {
        let cicp = CodingIndependentCodePoints::new(
            ColorPrimaries::BT2020,
            TransferCharacteristics::SMPTE2084,
            MatrixCoefficients::BT2020NonConstantLuminance,
            VideoFullRangeFlag::Studio,
        );
        let mut encoder = Encoder::new();
        encoder.encode(&cicp).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, [9u8, 16, 9, 0]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<CodingIndependentCodePoints>(),
            Ok(cicp)
        );

        let unspecified = [2u8, 2, 2, 2];
        assert_eq!(
            Decoder::new(&unspecified, []).decode::<CodingIndependentCodePoints>(),
            Ok(CodingIndependentCodePoints::default())
        );
    }

    #[test]
    fn reserved_code_points_are_decoded_as_the_reserved_value() {
        let reserved = CodingIndependentCodePoints::new(
            ColorPrimaries::Reserved,
            TransferCharacteristics::Reserved,
            MatrixCoefficients::Reserved,
            VideoFullRangeFlag::Unknown,
        );
        for bytes in [[0u8, 3, 3, 3], [3, 19, 15, 255], [23, 255, 255, 3]] {
            assert_eq!(
                Decoder::new(&bytes, []).decode::<CodingIndependentCodePoints>(),
                Ok(reserved)
            );
        }

        let mut encoder = Encoder::new();
        encoder.encode(&reserved).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, [3u8, 3, 3, 3]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<CodingIndependentCodePoints>(),
            Ok(reserved)
        );

        let partly_reserved = [9u8, 16, 3, 0];
        assert_eq!(
            Decoder::new(&partly_reserved, []).decode::<CodingIndependentCodePoints>(),
            Ok(CodingIndependentCodePoints::new(
                ColorPrimaries::BT2020,
                TransferCharacteristics::SMPTE2084,
                MatrixCoefficients::Reserved,
                VideoFullRangeFlag::Studio,
            ))
        );
        assert_eq!(
            Decoder::new(&[1, 1, 1], []).decode::<CodingIndependentCodePoints>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }

    #[test]
    fn code_points_without_a_definition_become_the_reserved_value() {
        for code_point in [0, 3, 13, 23, 255, 257] {
            assert_eq!(color_primaries_from_code_point(code_point), ColorPrimaries::Reserved);
        }
        for code_point in [0, 3, 19, 255, 257] {
            assert_eq!(
                transfer_characteristics_from_code_point(code_point),
                TransferCharacteristics::Reserved
            );
        }
        for code_point in [3, 15, 255, 257] {
            assert_eq!(
                matrix_coefficients_from_code_point(code_point),
                MatrixCoefficients::Reserved
            );
        }
        for code_point in [3, 255, 256] {
            assert_eq!(
                video_full_range_flag_from_code_point(code_point),
                VideoFullRangeFlag::Unknown
            );
        }

        assert_eq!(color_primaries_from_code_point(13).to_string(), "Reserved");
        assert_eq!(transfer_characteristics_from_code_point(255).to_string(), "Reserved");
        assert_eq!(matrix_coefficients_from_code_point(3).to_string(), "Reserved");
        assert_eq!(video_full_range_flag_from_code_point(3).to_string(), "Unknown");
        assert_eq!(
            CodingIndependentCodePoints::default().to_string(),
            "CICP { CP = Unspecified, TC = Unspecified, MC = Unspecified, Range = Unspecified }"
        );
    }

    #[test]
    fn code_points_with_a_definition_keep_their_value() {
        assert_eq!(color_primaries_from_code_point(1), ColorPrimaries::BT709);
        assert_eq!(color_primaries_from_code_point(2), ColorPrimaries::Unspecified);
        assert_eq!(color_primaries_from_code_point(22), ColorPrimaries::EBU3213);
        assert_eq!(
            transfer_characteristics_from_code_point(18),
            TransferCharacteristics::HLG
        );
        assert_eq!(matrix_coefficients_from_code_point(0), MatrixCoefficients::Identity);
        assert_eq!(matrix_coefficients_from_code_point(14), MatrixCoefficients::ICtCp);
        assert_eq!(video_full_range_flag_from_code_point(0), VideoFullRangeFlag::Studio);
        assert_eq!(
            video_full_range_flag_from_code_point(2),
            VideoFullRangeFlag::Unspecified
        );
    }
}
