/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What describes a decoded image. `Gfx` has the same types in C++.

use ak::math;
use libipc_rust::wire::{Decode, Encode};

/// `Gfx::IntSize`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct IntSize {
    pub width: i32,
    pub height: i32,
}

impl IntSize {
    /// The size of a frame decoded at 1/denominator of this size, rounded up as libjpeg rounds it.
    pub fn reduced(self, denominator: u8) -> Self {
        let denominator = i32::from(denominator);
        Self {
            width: self.width.saturating_add(denominator - 1) / denominator,
            height: self.height.saturating_add(denominator - 1) / denominator,
        }
    }

    /// How many bytes a bitmap of the size takes up, or None for a size that no bitmap has, see
    /// Gfx::Bitmap::size_would_overflow().
    pub fn byte_count_of_bitmap(self) -> Option<u64> {
        const MAX_SIDE: i32 = u16::MAX as i32;
        let has_side = |side: i32| (1..=MAX_SIDE).contains(&side);
        let byte_count = i64::from(self.width) * i64::from(self.height) * 4;
        (has_side(self.width) && has_side(self.height) && byte_count <= i64::from(i32::MAX))
            .then_some(byte_count as u64)
    }

    /// The denominator of the reduction that decodes an image of this size to a frame of the size, if one does.
    pub fn reduction_denominator_giving(self, frame_size: Self) -> Option<u8> {
        [1, 2, 4, 8]
            .into_iter()
            .find(|&denominator| self.reduced(denominator) == frame_size)
    }

    /// Of the reductions 1/8, 1/4 and 1/2 of this size, the denominator of the smallest that still covers the ideal
    /// size, or 1 if none does.
    pub fn reduction_denominator_covering(self, ideal_size: Option<Self>) -> u8 {
        let Some(ideal_size) = ideal_size.filter(|size| size.width > 0 && size.height > 0) else {
            return 1;
        };
        [8, 4, 2]
            .into_iter()
            .find(|&denominator| {
                let reduced = self.reduced(denominator);
                reduced.width >= ideal_size.width && reduced.height >= ideal_size.height
            })
            .unwrap_or(1)
    }
}

/// `Gfx::BitmapFormat`. The last byte of a pixel in the formats with an x has no meaning.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitmapFormat {
    BGRx8888 = 1,
    BGRA8888 = 2,
    RGBx8888 = 3,
    RGBA8888 = 4,
}

/// `Gfx::AlphaType`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaType {
    Premultiplied = 0,
    Unpremultiplied = 1,
}

/// `Gfx::ColorSpace`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum ColorSpace {
    Srgb,
    /// The parts of a coding-independent code point that set the color space of RGB pixels.
    Cicp {
        color_primaries: u8,
        transfer_characteristics: u8,
        maximum_content_light_level: f32,
    },
    IccProfile(Vec<u8>),
}

impl ColorSpace {
    /// The color space that a coding-independent code point names, or sRGB for one that images cannot be shown in.
    pub fn from_cicp(color_primaries: u8, transfer_characteristics: u8, maximum_content_light_level: f32) -> Self {
        let has_known_primaries = matches!(color_primaries, 1 | 2 | 4..=12 | 22);
        // The logarithmic curves (9 and 10) and BT.1361 (12) are not supported.
        let has_supported_transfer = matches!(transfer_characteristics, 1 | 2 | 4..=8 | 11 | 13..=18);
        if !has_known_primaries || !has_supported_transfer {
            return Self::Srgb;
        }
        Self::Cicp {
            color_primaries,
            transfer_characteristics,
            maximum_content_light_level,
        }
    }

    /// The color space that an ICC profile describes, or sRGB for one without any bytes.
    pub fn from_icc_profile(profile: Vec<u8>) -> Self {
        if profile.is_empty() {
            Self::Srgb
        } else {
            Self::IccProfile(profile)
        }
    }
}

/// `Gfx::GainMapMetadata`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode)]
pub struct GainMapMetadata {
    // The gain bounds and headrooms are base-2 logarithms.
    pub gain_map_min: [f32; 3],
    pub gain_map_max: [f32; 3],
    pub gamma: [f32; 3],
    pub base_offset: [f32; 3],
    pub alternate_offset: [f32; 3],
    pub base_hdr_headroom: f32,
    pub alternate_hdr_headroom: f32,
    pub use_base_color_space: bool,
}

impl GainMapMetadata {
    pub fn is_valid(&self) -> bool {
        let is_valid_log2 = |value: f32| math::exp2(value).is_finite() && math::exp2(value) > 0.0;
        self.base_hdr_headroom >= 0.0
            && self.alternate_hdr_headroom >= 0.0
            && is_valid_log2(self.base_hdr_headroom)
            && is_valid_log2(self.alternate_hdr_headroom)
            && math::exp2(self.base_hdr_headroom) != math::exp2(self.alternate_hdr_headroom)
            && (0..3).all(|channel| {
                is_valid_log2(self.gain_map_min[channel])
                    && is_valid_log2(self.gain_map_max[channel])
                    && self.gain_map_min[channel] <= self.gain_map_max[channel]
                    && self.gamma[channel].is_finite()
                    && self.gamma[channel] > 0.0
                    && self.gamma[channel].recip().is_finite()
                    && self.base_offset[channel].is_finite()
                    && self.alternate_offset[channel].is_finite()
            })
    }
}
