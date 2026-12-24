/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The size that the frames of a stream are scaled to, which every backend follows.

use crate::backend::StreamConfiguration;
use libmedia_rust::gfx::Size;

/// The largest size that has the aspect ratio of the source and fits within the maximum width and height of the
/// configuration, but no larger than the source. Its dimensions are even, as 4:2:0 subsampling wants, unless one is a
/// single pixel. A backend scales the whole source to this size, cropping nothing.
pub fn scaled_frame_size(source: Size<u32>, configuration: &StreamConfiguration) -> Size<u32> {
    let width = u128::from(source.width().max(1));
    let height = u128::from(source.height().max(1));

    // The scale is the numerator over the denominator, which is at most one. The products cannot overflow, as each
    // factor fits in 32 bits.
    let (mut numerator, mut denominator) = (1u128, 1u128);
    if let Some(max_width) = configuration.max_width.map(u128::from)
        && max_width < width
    {
        (numerator, denominator) = (max_width, width);
    }
    if let Some(max_height) = configuration.max_height.map(u128::from)
        && max_height.wrapping_mul(denominator) < height.wrapping_mul(numerator)
    {
        (numerator, denominator) = (max_height, height);
    }

    let scale = |dimension: u128| {
        let scaled = dimension
            .wrapping_mul(numerator)
            .checked_div(denominator)
            .unwrap_or(dimension);
        let scaled = u32::try_from(scaled).unwrap_or(u32::MAX).max(1);
        if scaled >= 2 { scaled & !1 } else { scaled }
    };
    Size::new(scale(width), scale(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configuration(max_width: Option<u32>, max_height: Option<u32>) -> StreamConfiguration {
        StreamConfiguration {
            max_width,
            max_height,
            max_frame_rate: None,
            show_cursor: false,
        }
    }

    fn scaled(width: u32, height: u32, max_width: Option<u32>, max_height: Option<u32>) -> (u32, u32) {
        let size = scaled_frame_size(Size::new(width, height), &configuration(max_width, max_height));
        (size.width(), size.height())
    }

    #[test]
    fn a_source_within_the_maximum_keeps_its_size() {
        assert_eq!(scaled(1280, 720, None, None), (1280, 720));
        assert_eq!(scaled(1280, 720, Some(1280), Some(720)), (1280, 720));
    }

    #[test]
    fn a_source_is_never_scaled_up() {
        assert_eq!(scaled(800, 600, Some(4000), Some(3000)), (800, 600));
        assert_eq!(scaled(800, 600, Some(4000), None), (800, 600));
    }

    #[test]
    fn the_tighter_maximum_decides_the_scale_and_the_aspect_ratio_is_kept() {
        assert_eq!(scaled(1280, 720, Some(640), None), (640, 360));
        assert_eq!(scaled(1280, 720, None, Some(360)), (640, 360));
        assert_eq!(scaled(1280, 720, Some(640), Some(100)), (176, 100));
        assert_eq!(scaled(1280, 720, Some(100), Some(640)), (100, 56));
    }

    #[test]
    fn dimensions_are_even_unless_a_single_pixel() {
        assert_eq!(scaled(801, 601, None, None), (800, 600));
        assert_eq!(scaled(1280, 720, Some(333), None), (332, 186));
        assert_eq!(scaled(4000, 2, Some(100), None), (100, 1));
        assert_eq!(scaled(1, 1, None, None), (1, 1));
    }

    #[test]
    fn the_largest_dimensions_do_not_overflow() {
        assert_eq!(scaled(u32::MAX, u32::MAX, None, Some(2)), (2, 2));
        assert_eq!(scaled(32766, 2, Some(u32::MAX), Some(u32::MAX)), (32766, 2));
    }
}
