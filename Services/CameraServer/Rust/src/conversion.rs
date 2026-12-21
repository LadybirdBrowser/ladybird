/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::libyuv::{self, holds_rows};
use crate::scaling::{PictureScaler, output_size_for};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::i420_planes::{I420Planes, tight_i420_layout};
use std::ffi::c_int;

// As Camera::MAXIMUM_PICTURE_DIMENSION of Libraries/LibCamera/StreamRequest.h.
pub const MAXIMUM_PICTURE_DIMENSION: u32 = 4096;

// As CameraServer::PixelFormat of Services/CameraServer/CameraBackend.h.
#[allow(clippy::upper_case_acronyms)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    I420 = 0,
    NV12 = 1,
    YUY2 = 2,
    BGRA = 3,
}

// A frame as a backend lends it, until the callback that has it returns.
#[derive(Clone, Copy)]
pub struct RawFrame<'a> {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
    pub bytes_per_row: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnconvertibleFrame {
    UnusableSize,
    PictureOfAnotherSize,
    RowsTooLong,
    MissingPixels,
    LibyuvFailed,
}

pub fn is_usable_picture_size(size: Size<u32>) -> bool {
    let usable = 1..=MAXIMUM_PICTURE_DIMENSION;
    usable.contains(&size.width()) && usable.contains(&size.height())
}

pub(crate) fn planes_are_of_size(planes: &I420Planes<'_>, size: Size<u32>) -> bool {
    usize::try_from(size.width()) == Ok(planes.width()) && usize::try_from(size.height()) == Ok(planes.height())
}

// The width, the height and the chroma width of planes, as libyuv takes them.
pub(crate) struct PlaneDimensions {
    pub(crate) width: c_int,
    pub(crate) height: c_int,
    pub(crate) chroma_width: c_int,
}

pub(crate) fn plane_dimensions(planes: &I420Planes<'_>) -> Result<PlaneDimensions, UnconvertibleFrame> {
    let dimension = |length: usize| c_int::try_from(length).map_err(|_| UnconvertibleFrame::UnusableSize);
    Ok(PlaneDimensions {
        width: dimension(planes.width())?,
        height: dimension(planes.height())?,
        chroma_width: dimension(planes.chroma_width())?,
    })
}

// Detects what the CPU can do while the process can still read the files that tell, before it is sandboxed.
pub fn prepare_frame_conversion() {
    // SAFETY: The function takes no pointers.
    unsafe { libyuv::InitCpuFlags() };
}

// Writes the frame's picture into planes of its size. Reads nothing past the frame's bytes, if they hold less than its
// size and rows say.
pub fn convert_to_i420(frame: &RawFrame<'_>, picture: &mut I420Planes<'_>) -> Result<(), UnconvertibleFrame> {
    if !is_usable_picture_size(Size::new(frame.width, frame.height)) {
        return Err(UnconvertibleFrame::UnusableSize);
    }
    if !planes_are_of_size(picture, Size::new(frame.width, frame.height)) {
        return Err(UnconvertibleFrame::PictureOfAnotherSize);
    }
    let dimensions = plane_dimensions(picture)?;
    let bytes_per_row = frame.bytes_per_row;
    // The rows of I420 chroma are half as long, rounded up, so those have to fit libyuv's ints as well.
    let stride = c_int::try_from(bytes_per_row)
        .ok()
        .filter(|stride| *stride <= c_int::MAX / 2)
        .ok_or(UnconvertibleFrame::RowsTooLong)?;
    let (width, height) = (picture.width(), picture.height());
    let (chroma_width, chroma_height) = (picture.chroma_width(), picture.chroma_height());
    let data = frame.data;
    let after_luma = bytes_per_row
        .checked_mul(height)
        .and_then(|luma_bytes| data.get(luma_bytes..))
        .unwrap_or_default();
    let missing_pixels = Err(UnconvertibleFrame::MissingPixels);
    let (y, u, v) = picture.planes_mut();

    let result = match frame.format {
        PixelFormat::I420 => {
            let chroma_bytes_per_row = bytes_per_row.div_ceil(2);
            let Some(chroma_rows) = chroma_height.checked_mul(2) else {
                return missing_pixels;
            };
            if !holds_rows(data, bytes_per_row, width, height)
                || !holds_rows(after_luma, chroma_bytes_per_row, chroma_width, chroma_rows)
            {
                return missing_pixels;
            }
            let Some(red) = chroma_bytes_per_row
                .checked_mul(chroma_height)
                .and_then(|blue_bytes| after_luma.get(blue_bytes..))
            else {
                return missing_pixels;
            };
            let chroma_stride = c_int::try_from(chroma_bytes_per_row).map_err(|_| UnconvertibleFrame::RowsTooLong)?;
            // SAFETY: Each plane of the frame holds its rows, as checked above, and each plane of the picture is as
            // large as its dimensions say.
            unsafe {
                libyuv::I420Copy(
                    data.as_ptr(),
                    stride,
                    after_luma.as_ptr(),
                    chroma_stride,
                    red.as_ptr(),
                    chroma_stride,
                    y.as_mut_ptr(),
                    dimensions.width,
                    u.as_mut_ptr(),
                    dimensions.chroma_width,
                    v.as_mut_ptr(),
                    dimensions.chroma_width,
                    dimensions.width,
                    dimensions.height,
                )
            }
        }
        PixelFormat::NV12 => {
            let Some(interleaved_chroma_bytes) = chroma_width.checked_mul(2) else {
                return missing_pixels;
            };
            if !holds_rows(data, bytes_per_row, width, height)
                || !holds_rows(after_luma, bytes_per_row, interleaved_chroma_bytes, chroma_height)
            {
                return missing_pixels;
            }
            // SAFETY: Both planes of the frame hold their rows, as checked above, and each plane of the picture is as
            // large as its dimensions say.
            unsafe {
                libyuv::NV12ToI420(
                    data.as_ptr(),
                    stride,
                    after_luma.as_ptr(),
                    stride,
                    y.as_mut_ptr(),
                    dimensions.width,
                    u.as_mut_ptr(),
                    dimensions.chroma_width,
                    v.as_mut_ptr(),
                    dimensions.chroma_width,
                    dimensions.width,
                    dimensions.height,
                )
            }
        }
        PixelFormat::BGRA => {
            let Some(row_bytes) = width.checked_mul(4) else {
                return missing_pixels;
            };
            if !holds_rows(data, bytes_per_row, row_bytes, height) {
                return missing_pixels;
            }
            // SAFETY: The frame holds its rows, as checked above, and each plane of the picture is as large as its
            // dimensions say.
            unsafe {
                libyuv::ARGBToI420(
                    data.as_ptr(),
                    stride,
                    y.as_mut_ptr(),
                    dimensions.width,
                    u.as_mut_ptr(),
                    dimensions.chroma_width,
                    v.as_mut_ptr(),
                    dimensions.chroma_width,
                    dimensions.width,
                    dimensions.height,
                )
            }
        }
        PixelFormat::YUY2 => {
            // Every two pixels are four bytes, and a picture of odd width has its last pixel in a pair of its own.
            let Some(row_bytes) = chroma_width.checked_mul(4) else {
                return missing_pixels;
            };
            if !holds_rows(data, bytes_per_row, row_bytes, height) {
                return missing_pixels;
            }
            // SAFETY: The frame holds its rows, as checked above, and each plane of the picture is as large as its
            // dimensions say.
            unsafe {
                libyuv::YUY2ToI420(
                    data.as_ptr(),
                    stride,
                    y.as_mut_ptr(),
                    dimensions.width,
                    u.as_mut_ptr(),
                    dimensions.chroma_width,
                    v.as_mut_ptr(),
                    dimensions.chroma_width,
                    dimensions.width,
                    dimensions.height,
                )
            }
        }
    };
    if result != 0 {
        return Err(UnconvertibleFrame::LibyuvFailed);
    }
    Ok(())
}

// Makes a stream's pictures of a camera's frames: straight into the picture where the two are of one size, and otherwise
// through one picture of the camera's size that is cut and scaled down.
pub struct FrameConverter {
    camera_size: Size<u32>,
    picture_size: Size<u32>,
    scaling: Option<Scaling>,
}

struct Scaling {
    scaler: PictureScaler,
    camera_picture: Vec<u8>,
}

impl FrameConverter {
    // None for a camera size that no stream can have, or without the memory for a picture of the camera's size.
    pub fn new(camera_size: Size<u32>, requested_size: Size<u32>) -> Option<Self> {
        if !is_usable_picture_size(camera_size) {
            return None;
        }
        let picture_size = output_size_for(camera_size, requested_size);
        let scaling = if picture_size == camera_size {
            None
        } else {
            let byte_count = tight_i420_layout(camera_size)?.byte_count;
            let mut camera_picture = Vec::new();
            camera_picture.try_reserve_exact(byte_count).ok()?;
            camera_picture.resize(byte_count, 0);
            Some(Scaling {
                scaler: PictureScaler::new(camera_size, picture_size)?,
                camera_picture,
            })
        };
        Some(Self {
            camera_size,
            picture_size,
            scaling,
        })
    }

    pub fn picture_size(&self) -> Size<u32> {
        self.picture_size
    }

    pub fn convert(&mut self, frame: &RawFrame<'_>, picture: &mut I420Planes<'_>) -> Result<(), UnconvertibleFrame> {
        if Size::new(frame.width, frame.height) != self.camera_size {
            return Err(UnconvertibleFrame::PictureOfAnotherSize);
        }
        let Some(Scaling { scaler, camera_picture }) = &mut self.scaling else {
            return convert_to_i420(frame, picture);
        };
        let mut camera_planes =
            I420Planes::new(camera_picture, self.camera_size).ok_or(UnconvertibleFrame::PictureOfAnotherSize)?;
        convert_to_i420(frame, &mut camera_planes)?;
        scaler.scale(&camera_planes, picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pictures::Picture;

    // Distinct values tell each sample by its plane and place.
    const WIDTH: u32 = 4;
    const HEIGHT: u32 = 4;

    fn luma_at(row: usize, column: usize) -> u8 {
        (10 * row + column) as u8
    }

    fn blue_at(row: usize, column: usize) -> u8 {
        (100 + 10 * row + column) as u8
    }

    fn red_at(row: usize, column: usize) -> u8 {
        (200 + 10 * row + column) as u8
    }

    fn expect_the_picture(picture: &Picture) {
        for row in 0..picture.height() {
            for column in 0..picture.width() {
                assert_eq!(picture.y(row, column), luma_at(row, column), "luma at {row}, {column}");
            }
        }
        for row in 0..picture.chroma_height() {
            for column in 0..picture.chroma_width() {
                assert_eq!(picture.u(row, column), blue_at(row, column), "blue at {row}, {column}");
                assert_eq!(picture.v(row, column), red_at(row, column), "red at {row}, {column}");
            }
        }
    }

    fn make_nv12(width: u32, height: u32, bytes_per_row: usize) -> Vec<u8> {
        let (width, height) = (width as usize, height as usize);
        let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
        let mut frame = vec![0; bytes_per_row * (height + chroma_height)];
        for row in 0..height {
            for column in 0..width {
                frame[row * bytes_per_row + column] = luma_at(row, column);
            }
        }
        for row in 0..chroma_height {
            for column in 0..chroma_width {
                frame[(height + row) * bytes_per_row + 2 * column] = blue_at(row, column);
                frame[(height + row) * bytes_per_row + 2 * column + 1] = red_at(row, column);
            }
        }
        frame
    }

    fn frame(format: PixelFormat, width: u32, height: u32, data: &[u8], bytes_per_row: usize) -> RawFrame<'_> {
        RawFrame {
            format,
            width,
            height,
            data,
            bytes_per_row,
        }
    }

    fn convert(frame: RawFrame<'_>, picture: &mut Picture) -> Result<(), UnconvertibleFrame> {
        convert_to_i420(&frame, &mut picture.planes())
    }

    #[test]
    fn bgra_converts_red_pixels_to_i420_with_padded_rows() {
        let pixels = [
            0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 255, 255,
        ];
        let mut picture = Picture::new(2, 2);
        convert(frame(PixelFormat::BGRA, 2, 2, &pixels, 12), &mut picture).unwrap();
        assert_eq!(picture.y(0, 0), picture.y(1, 1));
        assert!(picture.u(0, 0) < 128);
        assert!(picture.v(0, 0) > 220);
    }

    #[test]
    fn nv12_has_its_chroma_pulled_apart() {
        let pixels = make_nv12(WIDTH, HEIGHT, WIDTH as usize);
        let mut picture = Picture::new(WIDTH, HEIGHT);
        convert(
            frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, WIDTH as usize),
            &mut picture,
        )
        .unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn rows_longer_than_the_picture_is_wide_lose_their_padding() {
        let pixels = make_nv12(WIDTH, HEIGHT, 7);
        let mut picture = Picture::new(WIDTH, HEIGHT);
        convert(frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, 7), &mut picture).unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn a_picture_of_odd_size_has_chroma_for_its_last_row_and_column() {
        let pixels = make_nv12(3, 3, 4);
        let mut picture = Picture::new(3, 3);
        convert(frame(PixelFormat::NV12, 3, 3, &pixels, 4), &mut picture).unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn i420_is_copied_plane_by_plane() {
        // Rows of six bytes for a picture four wide, so the chroma has rows of three for a plane two wide.
        let (width, height, bytes_per_row) = (WIDTH as usize, HEIGHT as usize, 6);
        let chroma_bytes_per_row = bytes_per_row / 2;
        let mut pixels = vec![0; bytes_per_row * height + 2 * chroma_bytes_per_row * (height / 2)];
        for row in 0..height {
            for column in 0..width {
                pixels[row * bytes_per_row + column] = luma_at(row, column);
            }
        }
        let u_offset = bytes_per_row * height;
        let v_offset = u_offset + chroma_bytes_per_row * (height / 2);
        for row in 0..height / 2 {
            for column in 0..width / 2 {
                pixels[u_offset + row * chroma_bytes_per_row + column] = blue_at(row, column);
                pixels[v_offset + row * chroma_bytes_per_row + column] = red_at(row, column);
            }
        }
        let mut picture = Picture::new(WIDTH, HEIGHT);
        convert(
            frame(PixelFormat::I420, WIDTH, HEIGHT, &pixels, bytes_per_row),
            &mut picture,
        )
        .unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn yuy2_has_the_chroma_of_each_two_rows_made_one() {
        let (width, height) = (WIDTH as usize, HEIGHT as usize);
        let bytes_per_row = width * 2 + 2;
        let mut pixels = vec![0u8; bytes_per_row * height];
        for row in 0..height {
            for column in 0..width {
                pixels[row * bytes_per_row + 2 * column] = luma_at(row, column);
            }
            for column in 0..width / 2 {
                // Every row has chroma, and each two rows share theirs in the picture: one a little under and one as
                // much over average out to what is expected.
                let offset: i16 = if row % 2 == 0 { -2 } else { 2 };
                pixels[row * bytes_per_row + 4 * column + 1] = (i16::from(blue_at(row / 2, column)) + offset) as u8;
                pixels[row * bytes_per_row + 4 * column + 3] = (i16::from(red_at(row / 2, column)) + offset) as u8;
            }
        }
        let mut picture = Picture::new(WIDTH, HEIGHT);
        convert(
            frame(PixelFormat::YUY2, WIDTH, HEIGHT, &pixels, bytes_per_row),
            &mut picture,
        )
        .unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn a_frame_smaller_than_its_picture_is_refused() {
        let mut picture = Picture::new(WIDTH, HEIGHT);
        for format in [PixelFormat::I420, PixelFormat::NV12, PixelFormat::YUY2] {
            let (whole, bytes_per_row) = if format == PixelFormat::YUY2 {
                (vec![0; (WIDTH * 2 * HEIGHT) as usize], (WIDTH * 2) as usize)
            } else {
                (make_nv12(WIDTH, HEIGHT, WIDTH as usize), WIDTH as usize)
            };
            assert_eq!(
                convert(frame(format, WIDTH, HEIGHT, &whole, bytes_per_row), &mut picture),
                Ok(())
            );

            // Short by a byte, short by its chroma, and with nothing in it at all.
            for size in [whole.len() - 1, (WIDTH * HEIGHT) as usize, 0] {
                if format == PixelFormat::YUY2 && size == (WIDTH * HEIGHT) as usize {
                    continue;
                }
                assert_eq!(
                    convert(
                        frame(format, WIDTH, HEIGHT, &whole[..size], bytes_per_row),
                        &mut picture
                    ),
                    Err(UnconvertibleFrame::MissingPixels),
                    "{format:?} of {size} bytes"
                );
            }
            assert_eq!(
                convert(frame(format, WIDTH, HEIGHT, &whole, WIDTH as usize - 1), &mut picture),
                Err(UnconvertibleFrame::MissingPixels)
            );
        }
    }

    #[test]
    fn a_picture_of_another_size_or_no_size_is_refused() {
        let pixels = make_nv12(WIDTH, HEIGHT, WIDTH as usize);
        let mut smaller = Picture::new(WIDTH, HEIGHT - 1);
        assert_eq!(
            convert(
                frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, WIDTH as usize),
                &mut smaller
            ),
            Err(UnconvertibleFrame::PictureOfAnotherSize)
        );

        let mut picture = Picture::new(WIDTH, HEIGHT);
        for (width, height) in [(0, HEIGHT), (WIDTH, 0), (MAXIMUM_PICTURE_DIMENSION + 1, 1)] {
            assert_eq!(
                convert(
                    frame(PixelFormat::NV12, width, height, &pixels, WIDTH as usize),
                    &mut picture
                ),
                Err(UnconvertibleFrame::UnusableSize)
            );
        }
    }

    #[test]
    fn rows_too_long_for_libyuv_are_refused() {
        let pixels = make_nv12(WIDTH, HEIGHT, WIDTH as usize);
        let mut picture = Picture::new(WIDTH, HEIGHT);
        for bytes_per_row in [c_int::MAX as usize / 2 + 1, usize::MAX] {
            assert_eq!(
                convert(
                    frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, bytes_per_row),
                    &mut picture
                ),
                Err(UnconvertibleFrame::RowsTooLong)
            );
        }
    }

    #[test]
    fn a_camera_of_the_size_asked_for_converts_straight_into_the_picture() {
        let mut converter = FrameConverter::new(Size::new(WIDTH, HEIGHT), Size::new(0, 0)).unwrap();
        assert_eq!(converter.picture_size(), Size::new(WIDTH, HEIGHT));
        assert!(converter.scaling.is_none());
        let pixels = make_nv12(WIDTH, HEIGHT, 7);
        let mut picture = Picture::new(WIDTH, HEIGHT);
        converter
            .convert(
                &frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, 7),
                &mut picture.planes(),
            )
            .unwrap();
        expect_the_picture(&picture);
    }

    #[test]
    fn a_converter_takes_frames_of_its_camera_size_alone() {
        assert!(FrameConverter::new(Size::new(0, 4), Size::new(0, 0)).is_none());
        assert!(FrameConverter::new(Size::new(MAXIMUM_PICTURE_DIMENSION + 1, 4), Size::new(2, 2)).is_none());

        let mut converter = FrameConverter::new(Size::new(WIDTH, HEIGHT), Size::new(2, 2)).unwrap();
        let pixels = make_nv12(WIDTH, HEIGHT - 2, WIDTH as usize);
        let mut picture = Picture::new(2, 2);
        assert_eq!(
            converter.convert(
                &frame(PixelFormat::NV12, WIDTH, HEIGHT - 2, &pixels, WIDTH as usize),
                &mut picture.planes()
            ),
            Err(UnconvertibleFrame::PictureOfAnotherSize)
        );
        let mut picture_of_another_size = Picture::new(3, 2);
        let pixels = make_nv12(WIDTH, HEIGHT, WIDTH as usize);
        assert_eq!(
            converter.convert(
                &frame(PixelFormat::NV12, WIDTH, HEIGHT, &pixels, WIDTH as usize),
                &mut picture_of_another_size.planes()
            ),
            Err(UnconvertibleFrame::PictureOfAnotherSize)
        );
    }
}
