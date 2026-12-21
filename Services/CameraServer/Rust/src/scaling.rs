/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::conversion::{UnconvertibleFrame, is_usable_picture_size, plane_dimensions, planes_are_of_size};
use crate::libyuv::{self, holds_rows};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::i420_planes::I420Planes;

// A requested dimension of 0 asks for nothing, and one asked for alone keeps the camera's shape. Neither dimension is
// made larger than the camera's.
pub fn output_size_for(camera: Size<u32>, requested: Size<u32>) -> Size<u32> {
    if camera.is_empty() {
        return camera;
    }
    let (camera_width, camera_height) = (camera.width(), camera.height());
    let (requested_width, requested_height) = (requested.width(), requested.height());
    if !requested.is_empty() {
        return Size::new(requested_width.min(camera_width), requested_height.min(camera_height));
    }
    // The numerator is below the denominator, so the result is below the length.
    let scaled = |length: u32, numerator: u32, denominator: u32| {
        let scaled_length = rounded_quotient(
            u64::from(length).saturating_mul(u64::from(numerator)),
            u64::from(denominator),
        );
        u32::try_from(scaled_length).unwrap_or(length).max(1)
    };
    if requested_width != 0 && requested_width < camera_width {
        return Size::new(requested_width, scaled(camera_height, requested_width, camera_width));
    }
    if requested_height != 0 && requested_height < camera_height {
        return Size::new(scaled(camera_width, requested_height, camera_height), requested_height);
    }
    camera
}

fn rounded_quotient(dividend: u64, divisor: u64) -> u64 {
    dividend
        .saturating_add(divisor / 2)
        .checked_div(divisor)
        .unwrap_or_default()
}

// The plane from where the crop starts, if it holds every row of the crop.
fn cropped_plane(
    plane: &[u8],
    start: Option<usize>,
    bytes_per_row: usize,
    row_bytes: usize,
    rows: usize,
) -> Result<&[u8], UnconvertibleFrame> {
    start
        .and_then(|start| plane.get(start..))
        .filter(|cropped| holds_rows(cropped, bytes_per_row, row_bytes, rows))
        .ok_or(UnconvertibleFrame::MissingPixels)
}

// Scales pictures down, cut from the middle of the source to the shape of the destination.
pub struct PictureScaler {
    source: Size<u32>,
    destination: Size<u32>,
    // The part of the source that is scaled. It starts on even pixels, where a pixel of chroma starts too.
    crop_x: u32,
    crop_y: u32,
    crop: Size<u32>,
}

impl PictureScaler {
    // None for sizes that cannot be scaled, as to a larger picture.
    pub fn new(source: Size<u32>, destination: Size<u32>) -> Option<Self> {
        if !is_usable_picture_size(source) || !is_usable_picture_size(destination) {
            return None;
        }
        if destination.width() > source.width() || destination.height() > source.height() {
            return None;
        }
        let (source_width, source_height) = (u64::from(source.width()), u64::from(source.height()));
        let (width, height) = (u64::from(destination.width()), u64::from(destination.height()));
        let (mut crop_width, mut crop_height) = (source_width, source_height);
        if source_width.saturating_mul(height) > source_height.saturating_mul(width) {
            crop_width = width.max(rounded_quotient(source_height.saturating_mul(width), height));
        } else {
            crop_height = height.max(rounded_quotient(source_width.saturating_mul(height), width));
        }
        let crop = Size::new(
            u32::try_from(crop_width.min(source_width)).ok()?,
            u32::try_from(crop_height.min(source_height)).ok()?,
        );
        let centered_on_even_pixels = |length: u32, part: u32| (length.saturating_sub(part) / 2) & !1;
        Some(Self {
            source,
            destination,
            crop_x: centered_on_even_pixels(source.width(), crop.width()),
            crop_y: centered_on_even_pixels(source.height(), crop.height()),
            crop,
        })
    }

    // Each sample is the mean of what it covers where it covers at least two samples each way, and a blend of its
    // neighbors otherwise.
    pub fn scale(&self, source: &I420Planes<'_>, destination: &mut I420Planes<'_>) -> Result<(), UnconvertibleFrame> {
        if !planes_are_of_size(source, self.source) || !planes_are_of_size(destination, self.destination) {
            return Err(UnconvertibleFrame::PictureOfAnotherSize);
        }
        let index = |length: u32| usize::try_from(length).map_err(|_| UnconvertibleFrame::UnusableSize);
        let (crop_x, crop_y) = (index(self.crop_x)?, index(self.crop_y)?);
        let (crop_width, crop_height) = (index(self.crop.width())?, index(self.crop.height())?);
        let (source_width, source_chroma_width) = (source.width(), source.chroma_width());
        // The crop starts on even pixels, so its chroma starts at half its offsets, and rounds its odd sizes up as the
        // source's does.
        let luma_start = crop_y
            .checked_mul(source_width)
            .and_then(|row_start| row_start.checked_add(crop_x));
        let chroma_start = (crop_y / 2)
            .checked_mul(source_chroma_width)
            .and_then(|row_start| row_start.checked_add(crop_x / 2));
        let (crop_chroma_width, crop_chroma_height) = (crop_width.div_ceil(2), crop_height.div_ceil(2));
        let (source_y, source_u, source_v) = source.planes();
        let cropped_y = cropped_plane(source_y, luma_start, source_width, crop_width, crop_height)?;
        let cropped_u = cropped_plane(
            source_u,
            chroma_start,
            source_chroma_width,
            crop_chroma_width,
            crop_chroma_height,
        )?;
        let cropped_v = cropped_plane(
            source_v,
            chroma_start,
            source_chroma_width,
            crop_chroma_width,
            crop_chroma_height,
        )?;
        let source_dimensions = plane_dimensions(source)?;
        let dimensions = plane_dimensions(destination)?;
        let crop = Size::new(
            i32::try_from(self.crop.width()).map_err(|_| UnconvertibleFrame::UnusableSize)?,
            i32::try_from(self.crop.height()).map_err(|_| UnconvertibleFrame::UnusableSize)?,
        );
        let (y, u, v) = destination.planes_mut();
        // SAFETY: Each source plane holds the rows of the crop, as checked above, and each destination plane is as large
        // as its dimensions say.
        let result = unsafe {
            libyuv::I420Scale(
                cropped_y.as_ptr(),
                source_dimensions.width,
                cropped_u.as_ptr(),
                source_dimensions.chroma_width,
                cropped_v.as_ptr(),
                source_dimensions.chroma_width,
                crop.width(),
                crop.height(),
                y.as_mut_ptr(),
                dimensions.width,
                u.as_mut_ptr(),
                dimensions.chroma_width,
                v.as_mut_ptr(),
                dimensions.chroma_width,
                dimensions.width,
                dimensions.height,
                libyuv::FILTER_BOX,
            )
        };
        if result != 0 {
            return Err(UnconvertibleFrame::LibyuvFailed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversion::MAXIMUM_PICTURE_DIMENSION;
    use crate::test_pictures::Picture;

    fn size_for(camera: (u32, u32), requested: (u32, u32)) -> (u32, u32) {
        let size = output_size_for(Size::new(camera.0, camera.1), Size::new(requested.0, requested.1));
        (size.width(), size.height())
    }

    fn scaled(source: &mut Picture, width: u32, height: u32) -> Picture {
        let mut destination = Picture::new(width, height);
        let scaler = PictureScaler::new(source.size, destination.size).unwrap();
        scaler.scale(&source.planes(), &mut destination.planes()).unwrap();
        destination
    }

    #[test]
    fn a_stream_has_the_size_asked_for_where_the_camera_has_at_least_that() {
        assert_eq!(size_for((640, 480), (640, 360)), (640, 360));
        assert_eq!(size_for((852, 554), (320, 240)), (320, 240));
        assert_eq!(size_for((640, 480), (640, 480)), (640, 480));
    }

    #[test]
    fn pictures_are_never_made_larger() {
        assert_eq!(size_for((640, 480), (1280, 720)), (640, 480));
        // A dimension that fits is kept when the other does not.
        assert_eq!(size_for((640, 480), (320, 720)), (320, 480));
        assert_eq!(size_for((640, 480), (1280, 240)), (640, 240));
        assert_eq!(size_for((640, 480), (1280, 0)), (640, 480));
    }

    #[test]
    fn one_dimension_alone_keeps_the_shape_of_the_camera() {
        assert_eq!(size_for((640, 480), (320, 0)), (320, 240));
        assert_eq!(size_for((640, 480), (0, 120)), (160, 120));
        assert_eq!(size_for((640, 480), (0, 0)), (640, 480));
        // Rounded to the nearest, and never to nothing.
        assert_eq!(size_for((641, 481), (0, 3)), (4, 3));
        assert_eq!(size_for((4096, 1), (2, 0)), (2, 1));
        assert_eq!(size_for((0, 480), (320, 0)), (0, 480));
    }

    #[test]
    fn a_picture_of_one_color_stays_that_color() {
        let mut source = Picture::new(853, 555);
        source.fill(77, 200, 33);
        let destination = scaled(&mut source, 640, 360);
        for row in 0..360 {
            for column in 0..640 {
                assert_eq!(destination.y(row, column), 77);
            }
        }
        for row in 0..180 {
            for column in 0..320 {
                assert_eq!(destination.u(row, column), 200);
                assert_eq!(destination.v(row, column), 33);
            }
        }
    }

    #[test]
    fn a_sample_is_the_mean_of_what_it_covers() {
        // Halved each way, every sample covers four: 0, 40, 80 and 120 make 60.
        let mut source = Picture::new(8, 4);
        for row in 0..4 {
            for column in 0..8 {
                source.set_y(row, column, ((row % 2) * 80 + (column % 2) * 40) as u8);
            }
        }
        let destination = scaled(&mut source, 4, 2);
        for row in 0..2 {
            for column in 0..4 {
                assert_eq!(destination.y(row, column), 60);
            }
        }

        // Where a sample covers less than two, it is a blend of its neighbors: nothing outside what they are.
        let mut three = Picture::new(3, 3);
        for row in 0..3 {
            three.set_y(row, 0, 0);
            three.set_y(row, 1, 90);
            three.set_y(row, 2, 240);
        }
        let two = scaled(&mut three, 2, 2);
        for row in 0..2 {
            assert!(two.y(row, 0) <= 90);
            assert!(two.y(row, 1) >= 90);
            assert!(two.y(row, 0) < two.y(row, 1));
        }
    }

    #[test]
    fn a_picture_of_another_shape_is_cut_from_the_middle() {
        // 8x4 into 4x4: the four columns in the middle, as they are.
        let mut wide = Picture::new(8, 4);
        for row in 0..4 {
            for column in 0..8 {
                wide.set_y(row, column, (10 * column + row) as u8);
            }
        }
        for row in 0..2 {
            for column in 0..4 {
                wide.set_u(row, column, (100 + column) as u8);
            }
        }
        let square = scaled(&mut wide, 4, 4);
        for row in 0..4 {
            for column in 0..4 {
                assert_eq!(square.y(row, column), (10 * (column + 2) + row) as u8);
            }
        }
        for row in 0..2 {
            for column in 0..2 {
                assert_eq!(square.u(row, column), (100 + column + 1) as u8);
            }
        }

        // 4x8 into 4x4: the four rows in the middle.
        let mut tall = Picture::new(4, 8);
        for row in 0..8 {
            for column in 0..4 {
                tall.set_y(row, column, (10 * row + column) as u8);
            }
        }
        let other_square = scaled(&mut tall, 4, 4);
        for row in 0..4 {
            for column in 0..4 {
                assert_eq!(other_square.y(row, column), (10 * (row + 2) + column) as u8);
            }
        }
    }

    #[test]
    fn a_crop_starts_on_even_pixels() {
        // Two columns from the middle of eight would start at the fourth, inside a pixel of chroma, so they start at the
        // third.
        let scaler = PictureScaler::new(Size::new(8, 2), Size::new(2, 2)).unwrap();
        assert_eq!((scaler.crop_x, scaler.crop_y), (2, 0));
        assert_eq!(scaler.crop, Size::new(2, 2));
        let mut source = Picture::new(8, 2);
        source.fill(10, 20, 30);
        let destination = scaled(&mut source, 2, 2);
        assert_eq!(
            (destination.y(1, 1), destination.u(0, 0), destination.v(0, 0)),
            (10, 20, 30)
        );
    }

    #[test]
    fn sizes_that_cannot_be_scaled_are_refused() {
        let scaler = |source: (u32, u32), destination: (u32, u32)| {
            PictureScaler::new(Size::new(source.0, source.1), Size::new(destination.0, destination.1))
        };
        assert!(scaler((4, 4), (8, 4)).is_none());
        assert!(scaler((4, 4), (4, 8)).is_none());
        assert!(scaler((4, 4), (0, 2)).is_none());
        assert!(scaler((0, 4), (2, 2)).is_none());
        assert!(scaler((MAXIMUM_PICTURE_DIMENSION + 1, 4), (2, 2)).is_none());
    }

    #[test]
    fn pictures_of_other_sizes_than_the_scaler_was_made_for_are_refused() {
        let scaler = PictureScaler::new(Size::new(8, 4), Size::new(4, 4)).unwrap();
        let (mut source, mut destination) = (Picture::new(8, 4), Picture::new(4, 4));
        let (mut other_source, mut other_destination) = (Picture::new(8, 2), Picture::new(4, 2));
        assert_eq!(
            scaler.scale(&other_source.planes(), &mut destination.planes()),
            Err(UnconvertibleFrame::PictureOfAnotherSize)
        );
        assert_eq!(
            scaler.scale(&source.planes(), &mut other_destination.planes()),
            Err(UnconvertibleFrame::PictureOfAnotherSize)
        );
    }
}
