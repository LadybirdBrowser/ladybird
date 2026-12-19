/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::codecs::codec_string::consume_two_digit_decimal;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
    color_primaries_from_code_point, matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use ak::GenericLexer;

// The chroma subsampling field of a codecs parameter or a configuration record, which also says where 4:2:0 chroma
// is sited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ChromaSubsampling {
    Vertical420 = 0,
    Colocated420 = 1,
    Subsampled422 = 2,
    NotSubsampled444 = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorParameters {
    pub subsampling: Subsampling,
    pub cicp: CodingIndependentCodePoints,
}

impl Default for ColorParameters {
    fn default() -> Self {
        Self {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT709,
                TransferCharacteristics::BT709,
                MatrixCoefficients::BT709,
                VideoFullRangeFlag::Studio,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Parameters {
    pub profile: u8,
    // The bitstream has no level, so only a configuration record or a codecs parameter gives one.
    pub level: Option<u8>,
    pub bit_depth: u8,
    pub color_parameters: ColorParameters,
}

// What a frame's own header says about its format, which is authoritative over the configuration record and
// may change from one frame to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub profile: u8,
    pub bit_depth: u8,
    pub size: IntSize,
    pub color_parameters: ColorParameters,
}

impl Default for FrameHeader {
    fn default() -> Self {
        Self {
            profile: 0,
            bit_depth: 8,
            size: IntSize::default(),
            color_parameters: ColorParameters::default(),
        }
    }
}

impl FrameHeader {
    pub fn parameters(&self) -> Parameters {
        Parameters {
            profile: self.profile,
            level: None,
            bit_depth: self.bit_depth,
            color_parameters: self.color_parameters,
        }
    }
}

fn is_valid_level(level: u8) -> bool {
    [0, 10, 11, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62].contains(&level)
}

fn profile_and_color_config_is_valid(profile: u8, bit_depth: u8, subsampling: Subsampling) -> bool {
    let is_422_or_444 = [Subsampling::yuv422(), Subsampling::yuv444()].contains(&subsampling);

    match profile {
        0 => bit_depth == 8 && subsampling == Subsampling::yuv420(),
        1 => bit_depth == 8 && is_422_or_444,
        2 => [10, 12].contains(&bit_depth) && subsampling == Subsampling::yuv420(),
        3 => [10, 12].contains(&bit_depth) && is_422_or_444,
        _ => false,
    }
}

pub fn subsampling_of(chroma_subsampling: ChromaSubsampling) -> Subsampling {
    match chroma_subsampling {
        ChromaSubsampling::Vertical420 | ChromaSubsampling::Colocated420 => Subsampling::yuv420(),
        ChromaSubsampling::Subsampled422 => Subsampling::yuv422(),
        ChromaSubsampling::NotSubsampled444 => Subsampling::yuv444(),
    }
}

// 4:4:0 has no value in the field.
pub fn chroma_subsampling_of(subsampling: Subsampling) -> Option<ChromaSubsampling> {
    // 4:2:0 is given as colocated with luma, which is how a codecs parameter defaults it.
    if subsampling == Subsampling::yuv420() {
        return Some(ChromaSubsampling::Colocated420);
    }
    if subsampling == Subsampling::yuv422() {
        return Some(ChromaSubsampling::Subsampled422);
    }
    if subsampling == Subsampling::yuv444() {
        return Some(ChromaSubsampling::NotSubsampled444);
    }
    None
}

// The record of the VP codec ISO media file format, which VP8 also uses, without its box's version and flags.
pub fn configuration_record(parameters: &Parameters) -> [u8; 8] {
    let cicp = &parameters.color_parameters.cicp;
    let chroma_subsampling =
        chroma_subsampling_of(parameters.color_parameters.subsampling).unwrap_or(ChromaSubsampling::Colocated420);
    let full_range: u8 = if cicp.video_full_range_flag() == VideoFullRangeFlag::Full {
        1
    } else {
        0
    };
    [
        parameters.profile,
        parameters.level.unwrap_or(0),
        (parameters.bit_depth << 4) | ((chroma_subsampling as u8) << 1) | full_range,
        cicp.color_primaries() as u8,
        cicp.transfer_characteristics() as u8,
        cicp.matrix_coefficients() as u8,
        0,
        0, // codecInitializationDataSize
    ]
}

fn subsampling_from_encoded_value(value: u8) -> Option<Subsampling> {
    if value > ChromaSubsampling::NotSubsampled444 as u8 {
        return None;
    }
    let chroma_subsampling = match value {
        0 => ChromaSubsampling::Vertical420,
        1 => ChromaSubsampling::Colocated420,
        2 => ChromaSubsampling::Subsampled422,
        3 => ChromaSubsampling::NotSubsampled444,
        _ => unreachable!(),
    };
    Some(subsampling_of(chroma_subsampling))
}

// https://www.webmproject.org/vp9/mp4/
pub fn parse_codec_parameters(lexer: &mut GenericLexer<'_, u8>) -> Option<Parameters> {
    if !lexer.consume_specific(b'.') {
        return None;
    }
    let profile = consume_two_digit_decimal(lexer);
    if !lexer.consume_specific(b'.') {
        return None;
    }
    let level = consume_two_digit_decimal(lexer);
    if !lexer.consume_specific(b'.') {
        return None;
    }
    let bit_depth = consume_two_digit_decimal(lexer);
    let (Some(profile), Some(level), Some(bit_depth)) = (profile, level, bit_depth) else {
        return None;
    };
    if !is_valid_level(level) || ![8, 10, 12].contains(&bit_depth) {
        return None;
    }

    let mut color_parameters = ColorParameters::default();
    if !lexer.is_eof() {
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_chroma_subsampling = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_color_primaries = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_transfer_characteristics = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_matrix_coefficients = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let video_full_range = consume_two_digit_decimal(lexer);
        let (
            Some(parsed_chroma_subsampling),
            Some(parsed_color_primaries),
            Some(parsed_transfer_characteristics),
            Some(parsed_matrix_coefficients),
            Some(video_full_range),
        ) = (
            parsed_chroma_subsampling,
            parsed_color_primaries,
            parsed_transfer_characteristics,
            parsed_matrix_coefficients,
            video_full_range,
        )
        else {
            return None;
        };
        if !lexer.is_eof() {
            return None;
        }

        let subsampling = subsampling_from_encoded_value(parsed_chroma_subsampling)?;
        if video_full_range > 1 {
            return None;
        }

        let parsed_cicp = CodingIndependentCodePoints::new(
            color_primaries_from_code_point(parsed_color_primaries.into()),
            transfer_characteristics_from_code_point(parsed_transfer_characteristics.into()),
            matrix_coefficients_from_code_point(parsed_matrix_coefficients.into()),
            if video_full_range == 1 {
                VideoFullRangeFlag::Full
            } else {
                VideoFullRangeFlag::Studio
            },
        );
        if !parsed_cicp.is_valid_or_unspecified() {
            return None;
        }

        color_parameters.subsampling = subsampling;
        color_parameters.cicp = parsed_cicp;

        // If matrixCoefficients is 0 (RGB), then chroma subsampling MUST be 3 (4:4:4).
        if color_parameters.cicp.matrix_coefficients() == MatrixCoefficients::Identity
            && subsampling != Subsampling::yuv444()
        {
            return None;
        }
    }

    if !profile_and_color_config_is_valid(profile, bit_depth, color_parameters.subsampling) {
        return None;
    }

    Some(Parameters {
        profile,
        level: Some(level),
        bit_depth,
        color_parameters,
    })
}

// https://www.webmproject.org/vp9/mp4/
pub fn parse_configuration_record(record: &[u8]) -> Option<Parameters> {
    let mut reader = BitReader::new(record);
    let profile = reader.read_bits::<u8>(8);
    let level = reader.read_bits::<u8>(8);
    let bit_depth = reader.read_bits::<u8>(4);
    let subsampling = subsampling_from_encoded_value(reader.read_bits::<u8>(3));
    let video_full_range = if reader.read_bit() {
        VideoFullRangeFlag::Full
    } else {
        VideoFullRangeFlag::Studio
    };
    let color_primaries = reader.read_bits::<u8>(8);
    let transfer_characteristics = reader.read_bits::<u8>(8);
    let matrix_coefficients = reader.read_bits::<u8>(8);
    let codec_initialization_data_size = reader.read_bits::<u16>(16);
    if reader.has_overrun() {
        return None;
    }

    // codecInitializationDataSize MUST be 0 for VP8 and VP9.
    if codec_initialization_data_size != 0 {
        return None;
    }

    if !is_valid_level(level) {
        return None;
    }

    if ![8, 10, 12].contains(&bit_depth) {
        return None;
    }

    let subsampling = subsampling?;

    if !profile_and_color_config_is_valid(profile, bit_depth, subsampling) {
        return None;
    }

    let cicp = CodingIndependentCodePoints::new(
        color_primaries_from_code_point(color_primaries.into()),
        transfer_characteristics_from_code_point(transfer_characteristics.into()),
        matrix_coefficients_from_code_point(matrix_coefficients.into()),
        video_full_range,
    );
    if !cicp.is_valid_or_unspecified() {
        return None;
    }
    if cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling != Subsampling::yuv444() {
        return None;
    }

    // Unlike a codec string, a record describes the file we were given, so an unknown level is not rejected.
    Some(Parameters {
        profile,
        level: Some(level),
        bit_depth,
        color_parameters: ColorParameters { subsampling, cicp },
    })
}

// A coded frame may pack several VP9 frames, sized by a trailing index whose marker is repeated at both of its ends.
fn split_superframe(coded_frame: &[u8]) -> Vec<&[u8]> {
    const SUPERFRAME_MARKER_MASK: u8 = 0xe0;
    const SUPERFRAME_MARKER: u8 = 0xc0;

    let mut frames = Vec::new();
    let Some(&marker) = coded_frame.last() else {
        return frames;
    };

    let has_superframe_index = (marker & SUPERFRAME_MARKER_MASK) == SUPERFRAME_MARKER;
    if !has_superframe_index {
        frames.push(coded_frame);
        return frames;
    }

    let frame_count = usize::from(marker & 0x7).wrapping_add(1);
    let bytes_per_frame_size = usize::from((marker >> 3) & 0x3).wrapping_add(1);
    let index_size = 2usize.wrapping_add(frame_count.wrapping_mul(bytes_per_frame_size));
    let index_is_complete =
        coded_frame.len() >= index_size && coded_frame[coded_frame.len().wrapping_sub(index_size)] == marker;
    if !index_is_complete {
        frames.push(coded_frame);
        return frames;
    }

    let sizes = &coded_frame[coded_frame.len().wrapping_sub(index_size).wrapping_add(1)..];
    let frames_size = coded_frame.len().wrapping_sub(index_size);
    let mut offset: usize = 0;
    for frame in 0..frame_count {
        let mut frame_size: usize = 0;
        for byte in 0..bytes_per_frame_size {
            frame_size |=
                usize::from(sizes[frame.wrapping_mul(bytes_per_frame_size).wrapping_add(byte)]) << byte.wrapping_mul(8);
        }
        if offset.wrapping_add(frame_size) > frames_size {
            break;
        }
        frames.push(&coded_frame[offset..offset.wrapping_add(frame_size)]);
        offset = offset.wrapping_add(frame_size);
    }
    frames
}

pub fn frame_count(coded_frame: &[u8]) -> usize {
    split_superframe(coded_frame).len()
}

fn parse_color_config(reader: &mut BitReader<'_>, profile: u8, bit_depth: &mut u8) -> Option<ColorParameters> {
    *bit_depth = 8;
    let profile_has_high_bit_depth = profile >= 2;
    if profile_has_high_bit_depth {
        let is_twelve_bit = reader.read_bit();
        *bit_depth = if is_twelve_bit { 12 } else { 10 };
    }

    // VP9's color space cannot express primaries or transfer characteristics, so only the matrix is taken from the
    // bitstream and the container supplies the rest.
    let matrix_coefficients = match reader.read_bits::<u8>(3) {
        1 => MatrixCoefficients::BT470BG,
        2 => MatrixCoefficients::BT709,
        3 => MatrixCoefficients::BT601,
        4 => MatrixCoefficients::SMPTE240,
        5 => MatrixCoefficients::BT2020NonConstantLuminance,
        7 => MatrixCoefficients::Identity,
        _ => MatrixCoefficients::Unspecified,
    };
    let mut cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::Unspecified,
        TransferCharacteristics::Unspecified,
        matrix_coefficients,
        VideoFullRangeFlag::Unspecified,
    );

    let is_rgb = matrix_coefficients == MatrixCoefficients::Identity;
    let profile_codes_subsampling = profile == 1 || profile == 3;

    let mut color_parameters = ColorParameters::default();
    if is_rgb {
        cicp.set_video_full_range_flag(VideoFullRangeFlag::Full);
        color_parameters.subsampling = Subsampling::new(false, false);
        if profile_codes_subsampling {
            reader.skip_bits(1); // reserved_zero
        }
    } else {
        let is_full_range = reader.read_bit();
        cicp.set_video_full_range_flag(if is_full_range {
            VideoFullRangeFlag::Full
        } else {
            VideoFullRangeFlag::Studio
        });
        if profile_codes_subsampling {
            let subsampling_x = reader.read_bit();
            let subsampling_y = reader.read_bit();
            reader.skip_bits(1); // reserved_zero
            color_parameters.subsampling = Subsampling::new(subsampling_x, subsampling_y);
        } else {
            color_parameters.subsampling = Subsampling::yuv420();
        }
    }

    color_parameters.cicp = cicp;
    if reader.has_overrun() {
        return None;
    }
    Some(color_parameters)
}

const REFERENCE_SLOT_COUNT: usize = 8;
const REFERENCES_PER_INTER_FRAME: usize = 3;

enum FrameType {
    ShowsExistingFrame,
    Keyframe { show_frame: bool },
    IntraOnly,
    Inter { show_frame: bool },
}

struct FrameStart {
    profile: u8,
    frame_type: FrameType,
}

// https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf
// VP9 Bitstream Specification, section 6.2, uncompressed_header(), up to reset_frame_context.
fn read_frame_start(reader: &mut BitReader<'_>) -> Option<FrameStart> {
    const FRAME_MARKER: u8 = 2;

    let frame_marker = reader.read_bits::<u8>(2);
    if frame_marker != FRAME_MARKER {
        return None;
    }

    let profile_low_bit = reader.read_bits::<u8>(1);
    let profile_high_bit = reader.read_bits::<u8>(1);
    let profile: u8 = (profile_high_bit << 1) | profile_low_bit;
    if profile == 3 {
        let reserved_zero = reader.read_bit();
        if reserved_zero {
            return None;
        }
    }

    let shows_existing_frame = reader.read_bit();
    if shows_existing_frame {
        return Some(FrameStart {
            profile,
            frame_type: FrameType::ShowsExistingFrame,
        });
    }

    let is_keyframe = !reader.read_bit();
    let show_frame = reader.read_bit();
    let error_resilient_mode = reader.read_bit();
    if is_keyframe {
        return Some(FrameStart {
            profile,
            frame_type: FrameType::Keyframe { show_frame },
        });
    }

    let is_intra_only = !show_frame && reader.read_bit();
    if !error_resilient_mode {
        reader.skip_bits(2); // reset_frame_context
    }
    let frame_type = if is_intra_only {
        FrameType::IntraOnly
    } else {
        FrameType::Inter { show_frame }
    };
    Some(FrameStart { profile, frame_type })
}

fn read_frame_size(reader: &mut BitReader<'_>) -> IntSize {
    let width = (reader.read_bits::<u32>(16) as i32).wrapping_add(1);
    let height = (reader.read_bits::<u32>(16) as i32).wrapping_add(1);
    IntSize::new(width, height)
}

// VP9 Bitstream Specification, section 6.2, uncompressed_header(), from the sync code to the frame size of key and
// intra-only frames.
fn read_format(reader: &mut BitReader<'_>, profile: u8, is_intra_only: bool) -> Option<(FrameHeader, u8)> {
    const FRAME_SYNC_CODE: [u8; 3] = [0x49, 0x83, 0x42];

    for expected in FRAME_SYNC_CODE {
        if reader.read_bits::<u8>(8) != expected {
            return None;
        }
    }

    let mut header = FrameHeader {
        profile,
        ..FrameHeader::default()
    };
    let mut refresh_frame_flags = 0xff;
    if is_intra_only && profile == 0 {
        header.color_parameters = ColorParameters {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::Unspecified,
                TransferCharacteristics::Unspecified,
                MatrixCoefficients::BT470BG,
                VideoFullRangeFlag::Studio,
            ),
        };
    } else {
        header.color_parameters = parse_color_config(reader, profile, &mut header.bit_depth)?;
    }
    if is_intra_only {
        refresh_frame_flags = reader.read_bits::<u8>(8);
    }
    header.size = read_frame_size(reader);
    Some((header, refresh_frame_flags))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameSize {
    Explicit(IntSize),
    OfReferenceSlot(usize),
}

pub struct InterFrameReferences {
    refresh_frame_flags: u8,
    reference_slots: [usize; REFERENCES_PER_INTER_FRAME],
    size: FrameSize,
}

// VP9 Bitstream Specification, section 6.2, uncompressed_header() of an inter frame, from refresh_frame_flags to
// frame_size_with_refs().
fn read_inter_frame_references(reader: &mut BitReader<'_>) -> InterFrameReferences {
    let refresh_frame_flags = reader.read_bits::<u8>(8);
    let mut reference_slots = [0; REFERENCES_PER_INTER_FRAME];
    for slot in &mut reference_slots {
        *slot = usize::from(reader.read_bits::<u8>(3)); // ref_frame_idx
        reader.skip_bits(1); // ref_frame_sign_bias
    }
    let mut size = None;
    for slot in reference_slots {
        let found_ref = reader.read_bit();
        if found_ref {
            size = Some(FrameSize::OfReferenceSlot(slot));
            break;
        }
    }
    let size = size.unwrap_or_else(|| FrameSize::Explicit(read_frame_size(reader)));
    InterFrameReferences {
        refresh_frame_flags,
        reference_slots,
        size,
    }
}

pub enum SingleFrameHeader {
    ShowsExistingFrame,
    Keyframe {
        header: FrameHeader,
        show_frame: bool,
    },
    IntraOnly {
        header: FrameHeader,
        refresh_frame_flags: u8,
    },
    Inter {
        references: Option<InterFrameReferences>,
        show_frame: bool,
    },
}

impl SingleFrameHeader {
    pub fn format(&self) -> Option<FrameHeader> {
        match self {
            Self::Keyframe { header, .. } | Self::IntraOnly { header, .. } => Some(*header),
            Self::ShowsExistingFrame | Self::Inter { .. } => None,
        }
    }

    fn is_output(&self) -> bool {
        match self {
            Self::ShowsExistingFrame => true,
            Self::Keyframe { show_frame, .. } | Self::Inter { show_frame, .. } => *show_frame,
            Self::IntraOnly { .. } => false,
        }
    }
}

fn parse_single_frame_header(frame: &[u8], reads_inter_frame_references: bool) -> Option<SingleFrameHeader> {
    let mut reader = BitReader::new(frame);
    let start = read_frame_start(&mut reader)?;
    let header = match start.frame_type {
        FrameType::ShowsExistingFrame => SingleFrameHeader::ShowsExistingFrame,
        FrameType::Keyframe { show_frame } => SingleFrameHeader::Keyframe {
            header: read_format(&mut reader, start.profile, false)?.0,
            show_frame,
        },
        FrameType::IntraOnly => {
            let (header, refresh_frame_flags) = read_format(&mut reader, start.profile, true)?;
            SingleFrameHeader::IntraOnly {
                header,
                refresh_frame_flags,
            }
        }
        FrameType::Inter { show_frame } => SingleFrameHeader::Inter {
            references: reads_inter_frame_references.then(|| read_inter_frame_references(&mut reader)),
            show_frame,
        },
    };
    if reader.has_overrun() {
        return None;
    }
    Some(header)
}

pub fn frame_headers(
    coded_frame: &[u8],
    reads_inter_frame_references: bool,
) -> impl Iterator<Item = SingleFrameHeader> {
    split_superframe(coded_frame)
        .into_iter()
        .filter_map(move |frame| parse_single_frame_header(frame, reads_inter_frame_references))
}

// Reads the format of the last frame in a coded frame that describes one. A coded frame may pack several VP9
// frames behind a superframe index, and only key and intra-only frames carry a full description.
pub fn parse_frame_header(coded_frame: &[u8]) -> Option<FrameHeader> {
    frame_headers(coded_frame, false)
        .filter_map(|header| header.format())
        .last()
}

pub fn shown_frame_count(coded_frame: &[u8]) -> u8 {
    frame_headers(coded_frame, false)
        .filter(SingleFrameHeader::is_output)
        .count() as u8
}

pub fn starts_with_keyframe(coded_frame: &[u8]) -> bool {
    let frames = split_superframe(coded_frame);
    let Some(first_frame) = frames.first() else {
        return false;
    };
    matches!(
        parse_single_frame_header(first_frame, false),
        Some(SingleFrameHeader::Keyframe { .. })
    )
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReferenceFrameSizes {
    slots: [Option<IntSize>; REFERENCE_SLOT_COUNT],
}

impl ReferenceFrameSizes {
    // Returns whether the frame predicts from a reference of another size.
    pub fn apply_frame(&mut self, frame: &SingleFrameHeader) -> bool {
        let mut scales_a_reference = false;
        let (size, refresh_frame_flags) = match frame {
            // Showing an existing frame decodes nothing and refreshes no reference slots.
            SingleFrameHeader::ShowsExistingFrame => return false,
            SingleFrameHeader::Keyframe { header, .. } => (Some(header.size), 0xff),
            SingleFrameHeader::IntraOnly {
                header,
                refresh_frame_flags,
            } => (Some(header.size), *refresh_frame_flags),
            SingleFrameHeader::Inter { references, .. } => {
                let references = references
                    .as_ref()
                    .expect("Inter frames are read with their references");
                let size = match references.size {
                    FrameSize::Explicit(size) => Some(size),
                    FrameSize::OfReferenceSlot(slot) => self.slots[slot],
                };
                scales_a_reference = references
                    .reference_slots
                    .iter()
                    .any(|&slot| self.slots[slot].is_some_and(|slot_size| Some(slot_size) != size));
                (size, references.refresh_frame_flags)
            }
        };
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if refresh_frame_flags & (1 << index) != 0 {
                *slot = size;
            }
        }
        scales_a_reference
    }
}

#[cfg(test)]
pub(crate) mod tests;
