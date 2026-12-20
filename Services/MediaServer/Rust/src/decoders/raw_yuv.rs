/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::{Error, ErrorOr};
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
    color_primaries_from_code_point, matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
    video_full_range_flag_from_code_point,
};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame_metadata::frame_plane_layout;

// Uncompressed planar YUV video. Each frame's data holds its planes laid out as a frame's buffer holds them (see
// frame_plane_layout()), and the codec configuration describes them. A frame without data is black.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawYUVFormat {
    pub size: IntSize,
    pub bit_depth: u8,
    pub subsampling: Subsampling,
    pub cicp: CodingIndependentCodePoints,
}

impl Default for RawYUVFormat {
    fn default() -> Self {
        Self {
            size: IntSize::default(),
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::default(),
        }
    }
}

const CONFIGURATION_SIZE: usize = 15;

impl RawYUVFormat {
    pub fn of_black_picture(size: IntSize) -> Self {
        Self {
            size,
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT709,
                TransferCharacteristics::BT709,
                MatrixCoefficients::BT709,
                VideoFullRangeFlag::Studio,
            ),
        }
    }

    pub fn to_configuration(&self) -> Box<[u8]> {
        let mut configuration = Vec::with_capacity(CONFIGURATION_SIZE);
        configuration.extend_from_slice(&(self.size.width() as u32).to_le_bytes());
        configuration.extend_from_slice(&(self.size.height() as u32).to_le_bytes());
        configuration.push(self.bit_depth);
        configuration.push(u8::from(self.subsampling.x()));
        configuration.push(u8::from(self.subsampling.y()));
        configuration.push(self.cicp.color_primaries() as u8);
        configuration.push(self.cicp.transfer_characteristics() as u8);
        configuration.push(self.cicp.matrix_coefficients() as u8);
        configuration.push(self.cicp.video_full_range_flag() as u8);
        assert!(configuration.len() == CONFIGURATION_SIZE);
        configuration.into_boxed_slice()
    }

    pub fn from_configuration(configuration: &[u8]) -> ErrorOr<RawYUVFormat> {
        let Ok(configuration) = <&[u8; CONFIGURATION_SIZE]>::try_from(configuration) else {
            return Err(Error::from_string_literal("Raw YUV configuration is the wrong size"));
        };

        let width = u32::from_le_bytes([configuration[0], configuration[1], configuration[2], configuration[3]]);
        let height = u32::from_le_bytes([configuration[4], configuration[5], configuration[6], configuration[7]]);
        let bit_depth = configuration[8];
        let subsampled_x = configuration[9];
        let subsampled_y = configuration[10];
        let color_primaries = configuration[11];
        let transfer_characteristics = configuration[12];
        let matrix_coefficients = configuration[13];
        let video_full_range_flag = configuration[14];

        if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
            return Err(Error::from_string_literal("Raw YUV configuration has an invalid size"));
        }
        if !(8..=16).contains(&bit_depth) || subsampled_x > 1 || subsampled_y > 1 {
            return Err(Error::from_string_literal(
                "Raw YUV configuration has an invalid layout",
            ));
        }

        let format = RawYUVFormat {
            size: IntSize::new(width as i32, height as i32),
            bit_depth,
            subsampling: Subsampling::new(subsampled_x != 0, subsampled_y != 0),
            cicp: CodingIndependentCodePoints::new(
                color_primaries_from_code_point(color_primaries.into()),
                transfer_characteristics_from_code_point(transfer_characteristics.into()),
                matrix_coefficients_from_code_point(matrix_coefficients.into()),
                video_full_range_flag_from_code_point(video_full_range_flag.into()),
            ),
        };
        frame_plane_layout(format.size, format.bit_depth, format.subsampling, false)?;
        Ok(format)
    }

    // Fills planes laid out for this format with black.
    //
    // The frame data must be writable for the size given.
    pub(crate) unsafe fn fill_with_black(&self, frame_data: *mut u8, frame_data_size: usize) {
        let layout = frame_plane_layout(self.size, self.bit_depth, self.subsampling, false).unwrap();
        assert!(frame_data_size >= layout.total_byte_count);

        // Black is the lowest luma, which limited range puts at 16 in 8 bits, and chroma that adds no colour.
        let is_full_range = self.cicp.video_full_range_flag() == VideoFullRangeFlag::Full;
        let mut black_luma: u32 = 0;
        if !is_full_range {
            black_luma = 16u32 << u32::from(self.bit_depth).wrapping_sub(8);
        }
        // With the identity matrix, the planes hold green, blue and red, which are all at their lowest in black.
        let mut neutral_chroma: u32 = 1u32 << u32::from(self.bit_depth).wrapping_sub(1);
        if self.cicp.matrix_coefficients() == MatrixCoefficients::Identity {
            neutral_chroma = black_luma;
        }

        let fill = |offset: usize, byte_count: usize, value: u32| {
            assert!(offset <= frame_data_size && byte_count <= frame_data_size.wrapping_sub(offset));
            // SAFETY: The plane was just checked to lie within the frame data, which the caller says is writable.
            let plane = unsafe { frame_data.add(offset) };
            if self.bit_depth <= 8 {
                // SAFETY: The plane holds this many bytes.
                unsafe { plane.write_bytes(value as u8, byte_count) };
            } else {
                const SAMPLE_SIZE: usize = size_of::<u16>();
                let plane = plane.cast::<u16>();
                for index in 0..byte_count / SAMPLE_SIZE {
                    // SAFETY: The plane holds this many samples of two bytes each.
                    unsafe { plane.add(index).write_unaligned(value as u16) };
                }
            }
        };
        fill(0, layout.y_size, black_luma);
        fill(layout.u_offset, layout.u_size, neutral_chroma);
        fill(layout.v_offset, layout.v_size, neutral_chroma);
    }
}

#[cfg(test)]
pub(crate) mod tests;
