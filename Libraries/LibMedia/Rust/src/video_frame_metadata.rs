/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::color::coding_independent_code_points::MatrixCoefficients;
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::{AlphaType, IntSize, Size};
use crate::limits::video_frame_exceeds_limits;
use crate::subsampling::Subsampling;
use crate::video_frame::VideoFrame;
use ak::error::{Error, ErrorOr};
use ak::time::Duration;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoFrameMetadata {
    pub timestamp: Duration,
    pub duration: Duration,
    pub size: IntSize,
    pub bit_depth: u8,
    pub subsampling: Subsampling,
    pub color_metadata: ColorMetadata,
    pub alpha_type: Option<AlphaType>,
    // Set for a frame whose alpha is the luma of a second picture of this depth, sent alongside the frame's pixels.
    pub attached_alpha_bit_depth: Option<u8>,
}

// How a frame's planes lay out within a pool slot's bytes, aligned for cache- and
// SIMD-friendly plane bases. Both the producer writing a decoded frame into a slot and a
// consumer reading the frame from the slot's buffer derive the same layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePlaneLayout {
    pub y_size: usize,
    pub u_offset: usize,
    pub u_size: usize,
    pub v_offset: usize,
    pub v_size: usize,
    // Zero for a frame without alpha.
    pub alpha_offset: usize,
    pub alpha_size: usize,
    pub total_byte_count: usize,
}

fn checked_frame_plane_layout(
    size: IntSize,
    bit_depth: u8,
    subsampling: Subsampling,
    has_alpha: bool,
) -> Option<FramePlaneLayout> {
    const PLANE_ALIGNMENT: usize = 64;

    if size.is_empty() || !(1..=12).contains(&bit_depth) {
        return None;
    }
    if video_frame_exceeds_limits(size.width() as u64, size.height() as u64) {
        return None;
    }
    let component_size = if bit_depth <= 8 { 1 } else { 2 };
    let plane_size = |size: Size<u32>| {
        (size.width() as usize)
            .checked_mul(size.height() as usize)?
            .checked_mul(component_size)
    };
    let y_size = plane_size(size.to_type())?;
    let chroma_size = plane_size(subsampling.subsampled_size(size.to_type()))?;

    let u_offset = y_size.checked_next_multiple_of(PLANE_ALIGNMENT)?;
    let v_offset = u_offset
        .checked_add(chroma_size)?
        .checked_next_multiple_of(PLANE_ALIGNMENT)?;
    let end_of_chroma = v_offset.checked_add(chroma_size)?;
    let (alpha_offset, alpha_size, total_byte_count) = if has_alpha {
        let alpha_offset = end_of_chroma.checked_next_multiple_of(PLANE_ALIGNMENT)?;
        (alpha_offset, y_size, alpha_offset.checked_add(y_size)?)
    } else {
        (0, 0, end_of_chroma)
    };

    Some(FramePlaneLayout {
        y_size,
        u_offset,
        u_size: chroma_size,
        v_offset,
        v_size: chroma_size,
        alpha_offset,
        alpha_size,
        total_byte_count,
    })
}

// NB: Media::frame_plane_layout() of LibMediaCodecs has to give the same layouts.
pub fn frame_plane_layout(
    size: IntSize,
    bit_depth: u8,
    subsampling: Subsampling,
    has_alpha: bool,
) -> ErrorOr<FramePlaneLayout> {
    checked_frame_plane_layout(size, bit_depth, subsampling, has_alpha)
        .ok_or(Error::from_string_literal("Video frame has no plane layout"))
}

impl VideoFrameMetadata {
    pub fn is_valid(&self) -> bool {
        if self.duration.is_negative() {
            return false;
        }
        if self.bit_depth != 8 && self.bit_depth != 10 && self.bit_depth != 12 {
            return false;
        }
        if self.size.width() < 1 || self.size.height() < 1 {
            return false;
        }
        if video_frame_exceeds_limits(self.size.width() as u64, self.size.height() as u64) {
            return false;
        }
        // No frame is made with an identity matrix on subsampled planes.
        if self.color_metadata.cicp.matrix_coefficients() == MatrixCoefficients::Identity
            && self.subsampling != Subsampling::yuv444()
        {
            return false;
        }
        if let Some(attached_alpha_bit_depth) = self.attached_alpha_bit_depth {
            if self.alpha_type.is_none() {
                return false;
            }
            if attached_alpha_bit_depth != 8 && attached_alpha_bit_depth != 10 && attached_alpha_bit_depth != 12 {
                return false;
            }
        }
        true
    }

    pub fn for_frame(frame: &VideoFrame) -> Self {
        Self {
            timestamp: frame.timestamp(),
            duration: frame.duration(),
            size: frame.size().to_type(),
            bit_depth: frame.bit_depth(),
            subsampling: frame.subsampling(),
            color_metadata: *frame.color_metadata(),
            alpha_type: frame.alpha_type(),
            attached_alpha_bit_depth: frame.attached_alpha().map(|attached_alpha| attached_alpha.bit_depth),
        }
    }
}

impl Encode for VideoFrameMetadata {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.timestamp)?;
        encoder.encode(&self.duration)?;
        encoder.encode(&self.size)?;
        encoder.encode(&self.bit_depth)?;
        encoder.encode(&self.subsampling.x())?;
        encoder.encode(&self.subsampling.y())?;
        encoder.encode(&self.color_metadata)?;
        encoder.encode(&self.alpha_type)?;
        encoder.encode(&self.attached_alpha_bit_depth)?;
        Ok(())
    }
}

impl Decode for VideoFrameMetadata {
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let metadata = VideoFrameMetadata {
            timestamp: decoder.decode::<Duration>()?,
            duration: decoder.decode::<Duration>()?,
            size: decoder.decode::<IntSize>()?,
            bit_depth: decoder.decode::<u8>()?,
            subsampling: Subsampling::new(decoder.decode::<bool>()?, decoder.decode::<bool>()?),
            color_metadata: decoder.decode::<ColorMetadata>()?,
            alpha_type: decoder.decode::<Option<AlphaType>>()?,
            attached_alpha_bit_depth: decoder.decode::<Option<u8>>()?,
        };
        if !metadata.is_valid() {
            return Err(DecodeError::InvalidValue(
                "Video frame metadata describes a frame that could not have been decoded",
            ));
        }
        Ok(metadata)
    }
}

#[cfg(test)]
mod tests;
