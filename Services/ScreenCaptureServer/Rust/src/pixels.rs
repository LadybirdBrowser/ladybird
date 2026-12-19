/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What fills the 8-bit 4:2:0 planes of a stream's frames, with libyuv, as sRGB by the BT.601 matrix in limited range.

use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::i420_planes::I420Planes;
use libmedia_rust::picture_feed::i420_planes::tight_i420_layout;
use std::ffi::c_int;

// kFilterBox of <libyuv/scale.h>, which makes a scaled sample the mean of the samples that it covers.
const FILTER_BOX: c_int = 3;

type ConvertPixelsToI420 = unsafe extern "C" fn(
    source: *const u8,
    source_stride: c_int,
    y: *mut u8,
    y_stride: c_int,
    u: *mut u8,
    u_stride: c_int,
    v: *mut u8,
    v_stride: c_int,
    width: c_int,
    height: c_int,
) -> c_int;

// NB: The executable that links this crate links libyuv, but the crate's unit tests link no such library and ask for it
//     here, by the name that its library has on each platform.
#[cfg_attr(all(test, not(windows)), link(name = "yuv"))]
#[cfg_attr(all(test, windows), link(name = "libyuv"))]
unsafe extern "C" {
    // libyuv names a pixel by its bytes from the last to the first, so ARGB is blue first and ABGR is red first.
    fn ARGBToI420(
        source: *const u8,
        source_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    fn ABGRToI420(
        source: *const u8,
        source_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    fn NV12ToI420(
        source_y: *const u8,
        source_y_stride: c_int,
        source_uv: *const u8,
        source_uv_stride: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
    ) -> c_int;
    fn I420Scale(
        source_y: *const u8,
        source_y_stride: c_int,
        source_u: *const u8,
        source_u_stride: c_int,
        source_v: *const u8,
        source_v_stride: c_int,
        source_width: c_int,
        source_height: c_int,
        y: *mut u8,
        y_stride: c_int,
        u: *mut u8,
        u_stride: c_int,
        v: *mut u8,
        v_stride: c_int,
        width: c_int,
        height: c_int,
        filtering: c_int,
    ) -> c_int;
}

// The width and the height of the planes, and the width of the chroma planes, as libyuv takes them.
struct PlaneDimensions {
    width: c_int,
    height: c_int,
    chroma_width: c_int,
}

// None for planes without pixels, or with more of them than libyuv can count.
fn plane_dimensions(planes: &I420Planes<'_>) -> Option<PlaneDimensions> {
    if planes.width() == 0 || planes.height() == 0 {
        return None;
    }
    Some(PlaneDimensions {
        width: c_int::try_from(planes.width()).ok()?,
        height: c_int::try_from(planes.height()).ok()?,
        chroma_width: c_int::try_from(planes.chroma_width()).ok()?,
    })
}

// Whether the bytes hold as many rows, each as wide as said and `pitch` bytes after the one before.
fn holds_rows(bytes: &[u8], pitch: usize, row_width: usize, rows: usize) -> bool {
    pitch >= row_width
        && rows
            .checked_sub(1)
            .and_then(|last_row| last_row.checked_mul(pitch))
            .and_then(|last_row_start| last_row_start.checked_add(row_width))
            .is_some_and(|end| end <= bytes.len())
}

/// Copies an NV12 image into the planes: rows of luma `luma_pitch` bytes apart, and rows of interleaved blue and red
/// chroma `chroma_pitch` bytes apart, each at least as wide and as many as the planes need. Returns false, copying
/// nothing, if the image is smaller than the planes.
pub fn copy_nv12(
    luma: &[u8],
    luma_pitch: usize,
    chroma: &[u8],
    chroma_pitch: usize,
    planes: &mut I420Planes<'_>,
) -> bool {
    let Some(dimensions) = plane_dimensions(planes) else {
        return false;
    };
    let Some(interleaved_width) = planes.chroma_width().checked_mul(2) else {
        return false;
    };
    if !holds_rows(luma, luma_pitch, planes.width(), planes.height())
        || !holds_rows(chroma, chroma_pitch, interleaved_width, planes.chroma_height())
    {
        return false;
    }
    let (Ok(luma_pitch), Ok(chroma_pitch)) = (c_int::try_from(luma_pitch), c_int::try_from(chroma_pitch)) else {
        return false;
    };
    let (y, u, v) = planes.planes_mut();
    // SAFETY: The image holds the rows that the planes need, as checked above, and each plane is as large as the
    // dimensions say.
    let result = unsafe {
        NV12ToI420(
            luma.as_ptr(),
            luma_pitch,
            chroma.as_ptr(),
            chroma_pitch,
            y.as_mut_ptr(),
            dimensions.width,
            u.as_mut_ptr(),
            dimensions.chroma_width,
            v.as_mut_ptr(),
            dimensions.chroma_width,
            dimensions.width,
            dimensions.height,
        )
    };
    result == 0
}

/// The order of the colour channels of a pixel of four bytes, whose fourth byte, alpha or padding, is not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelOrder {
    Bgr,
    Rgb,
}

/// The pixels of an image that are converted: those of the size whose top left pixel is at the column and row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRegion {
    pub x: u32,
    pub y: u32,
    pub size: Size<u32>,
}

impl PixelRegion {
    pub fn whole(size: Size<u32>) -> Self {
        Self { x: 0, y: 0, size }
    }
}

// Converts as many pixels as the planes have, from rows `pitch` bytes apart that start with the first of the bytes,
// which the caller checked to hold them.
fn convert_pixels_of_the_size_of_the_planes(
    pixels: &[u8],
    pitch: c_int,
    order: ChannelOrder,
    planes: &mut I420Planes<'_>,
) -> bool {
    let Some(dimensions) = plane_dimensions(planes) else {
        return false;
    };
    let convert: ConvertPixelsToI420 = match order {
        ChannelOrder::Bgr => ARGBToI420,
        ChannelOrder::Rgb => ABGRToI420,
    };
    let (y, u, v) = planes.planes_mut();
    // SAFETY: The caller checked that the pixels hold a row for each row of the planes, as wide as the planes, and
    // each plane is as large as the dimensions say.
    let result = unsafe {
        convert(
            pixels.as_ptr(),
            pitch,
            y.as_mut_ptr(),
            dimensions.width,
            u.as_mut_ptr(),
            dimensions.chroma_width,
            v.as_mut_ptr(),
            dimensions.chroma_width,
            dimensions.width,
            dimensions.height,
        )
    };
    result == 0
}

fn scale(source: &I420Planes<'_>, planes: &mut I420Planes<'_>) -> bool {
    let (Some(source_dimensions), Some(dimensions)) = (plane_dimensions(source), plane_dimensions(planes)) else {
        return false;
    };
    let (source_y, source_u, source_v) = source.planes();
    let (y, u, v) = planes.planes_mut();
    // SAFETY: Each plane of both frames is as large as its dimensions say.
    let result = unsafe {
        I420Scale(
            source_y.as_ptr(),
            source_dimensions.width,
            source_u.as_ptr(),
            source_dimensions.chroma_width,
            source_v.as_ptr(),
            source_dimensions.chroma_width,
            source_dimensions.width,
            source_dimensions.height,
            y.as_mut_ptr(),
            dimensions.width,
            u.as_mut_ptr(),
            dimensions.chroma_width,
            v.as_mut_ptr(),
            dimensions.chroma_width,
            dimensions.width,
            dimensions.height,
            FILTER_BOX,
        )
    };
    result == 0
}

/// Converts the region of an image of pixels of four bytes in the order, in rows `pitch` bytes apart, and scales it to
/// the size of the planes, where that is another size, by making each sample the mean of those that it covers. The
/// frame is converted at the size of the region into `unscaled_frame` first, which keeps its storage for the next
/// frame. Returns false, converting nothing, if the image does not hold the whole region.
pub fn convert_rgb(
    pixels: &[u8],
    pitch: usize,
    order: ChannelOrder,
    region: PixelRegion,
    planes: &mut I420Planes<'_>,
    unscaled_frame: &mut Vec<u8>,
) -> bool {
    let (Ok(x), Ok(y)) = (usize::try_from(region.x), usize::try_from(region.y)) else {
        return false;
    };
    let (Ok(width), Ok(height)) = (
        usize::try_from(region.size.width()),
        usize::try_from(region.size.height()),
    ) else {
        return false;
    };
    let first_pixel_of_region = (|| {
        let bytes_before_region_in_row = x.checked_mul(4)?;
        let row_width = x.checked_add(width)?.checked_mul(4)?;
        let rows = y.checked_add(height)?;
        if width == 0 || height == 0 || !holds_rows(pixels, pitch, row_width, rows) {
            return None;
        }
        y.checked_mul(pitch)?.checked_add(bytes_before_region_in_row)
    })();
    let Some(region_pixels) = first_pixel_of_region.and_then(|first_pixel| pixels.get(first_pixel..)) else {
        return false;
    };
    let Ok(pitch) = c_int::try_from(pitch) else {
        return false;
    };
    if width == planes.width() && height == planes.height() {
        return convert_pixels_of_the_size_of_the_planes(region_pixels, pitch, order, planes);
    }

    let Some(unscaled_layout) = tight_i420_layout(region.size) else {
        return false;
    };
    unscaled_frame.resize(unscaled_layout.byte_count, 0);
    let Some(mut unscaled_planes) = I420Planes::new(unscaled_frame, region.size) else {
        return false;
    };
    plane_dimensions(planes).is_some()
        && convert_pixels_of_the_size_of_the_planes(region_pixels, pitch, order, &mut unscaled_planes)
        && scale(&unscaled_planes, planes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes_of(bytes: &mut [u8], width: u32, height: u32) -> I420Planes<'_> {
        I420Planes::new(bytes, Size::new(width, height)).unwrap()
    }

    fn i420_bytes(width: u32, height: u32) -> Vec<u8> {
        vec![0xEE; (width * height + 2 * width.div_ceil(2) * height.div_ceil(2)) as usize]
    }

    // The planes of a frame of the size, each of whose samples is within two of the luma and chroma: libyuv rounds
    // otherwise than the matrix does, and rounds down as it scales.
    fn assert_is_solid(bytes: &[u8], (width, height): (u32, u32), (y, u, v): (u8, u8, u8), what: &str) {
        let luma = (width * height) as usize;
        let (u_plane, v_plane) = bytes[luma..].split_at((bytes.len() - luma) / 2);
        for (plane, expected) in [(&bytes[..luma], y), (u_plane, u), (v_plane, v)] {
            assert!(
                plane.iter().all(|sample| sample.abs_diff(expected) <= 2),
                "{what}: {plane:?} is not all {expected}"
            );
        }
    }

    fn convert_bgra(bgra: &[u8], pitch: usize, size: Size<u32>, planes: &mut I420Planes<'_>) -> bool {
        convert_rgb(
            bgra,
            pitch,
            ChannelOrder::Bgr,
            PixelRegion::whole(size),
            planes,
            &mut Vec::new(),
        )
    }

    fn solid_bgra(width: u32, height: u32, pitch: usize, (r, g, b): (u8, u8, u8)) -> Vec<u8> {
        let mut bgra = vec![0u8; pitch * height as usize];
        for row in bgra.chunks_mut(pitch) {
            for pixel in row[..width as usize * 4].as_chunks_mut::<4>().0 {
                *pixel = [b, g, r, 255];
            }
        }
        bgra
    }

    #[test]
    fn colours_convert_by_bt601_in_limited_range() {
        for (rgb, yuv) in [
            // The colours of the synthetic sources.
            ((0, 120, 215), (97, 187, 69)),
            ((215, 120, 0), (132, 61, 178)),
            ((0, 0, 0), (16, 128, 128)),
            ((255, 255, 255), (235, 128, 128)),
            ((255, 0, 0), (82, 90, 240)),
            ((0, 255, 0), (144, 54, 34)),
            ((0, 0, 255), (41, 240, 110)),
        ] {
            let bgra = solid_bgra(4, 2, 16, rgb);
            let mut bytes = i420_bytes(4, 2);
            assert!(convert_bgra(
                &bgra,
                16,
                Size::new(4, 2),
                &mut planes_of(&mut bytes, 4, 2)
            ));
            assert_is_solid(&bytes, (4, 2), yuv, &format!("{rgb:?}"));
        }
    }

    #[test]
    fn nv12_chroma_is_split_into_its_planes_and_padding_is_dropped() {
        // A 4x2 image whose rows are 6 bytes apart, with chroma pairs (10, 20) and (11, 21).
        let luma = [1, 2, 3, 4, 0xFF, 0xFF, 5, 6, 7, 8, 0xFF, 0xFF];
        let chroma = [10, 20, 11, 21, 0xFF, 0xFF];
        let mut bytes = i420_bytes(4, 2);
        assert!(copy_nv12(&luma, 6, &chroma, 6, &mut planes_of(&mut bytes, 4, 2)));
        assert_eq!(bytes, [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 20, 21]);
    }

    #[test]
    fn nv12_of_odd_sizes_keeps_the_last_chroma_sample() {
        // A 3x1 image has two chroma samples in one row.
        let luma = [1, 2, 3, 0];
        let chroma = [10, 20, 11, 21];
        let mut bytes = i420_bytes(3, 1);
        assert!(copy_nv12(&luma, 4, &chroma, 4, &mut planes_of(&mut bytes, 3, 1)));
        assert_eq!(bytes, [1, 2, 3, 10, 11, 20, 21]);
    }

    #[test]
    fn nv12_of_the_size_of_a_frame_is_copied_whole() {
        let (width, height) = (1280usize, 720usize);
        let pitch = width + 64;
        let luma: Vec<u8> = (0..pitch * height).map(|index| (index % 251) as u8).collect();
        let chroma: Vec<u8> = (0..pitch * height / 2).map(|index| (index % 241) as u8).collect();
        let mut bytes = i420_bytes(width as u32, height as u32);
        assert!(copy_nv12(
            &luma,
            pitch,
            &chroma,
            pitch,
            &mut planes_of(&mut bytes, width as u32, height as u32)
        ));
        let (y, chroma_planes) = bytes.split_at(width * height);
        let (u, v) = chroma_planes.split_at(width * height / 4);
        for row in 0..height {
            assert_eq!(y[row * width..][..width], luma[row * pitch..][..width], "row {row}");
        }
        for row in 0..height / 2 {
            let interleaved = &chroma[row * pitch..][..width];
            let blue: Vec<u8> = interleaved.iter().copied().step_by(2).collect();
            let red: Vec<u8> = interleaved.iter().copied().skip(1).step_by(2).collect();
            assert_eq!(u[row * width / 2..][..width / 2], blue, "row {row}");
            assert_eq!(v[row * width / 2..][..width / 2], red, "row {row}");
        }
    }

    #[test]
    fn nv12_smaller_than_the_planes_is_refused() {
        let mut bytes = i420_bytes(4, 2);
        let before = bytes.clone();
        assert!(!copy_nv12(&[0; 7], 4, &[0; 4], 4, &mut planes_of(&mut bytes, 4, 2)));
        assert!(!copy_nv12(&[0; 8], 4, &[0; 3], 4, &mut planes_of(&mut bytes, 4, 2)));
        assert!(!copy_nv12(&[0; 8], 3, &[0; 4], 4, &mut planes_of(&mut bytes, 4, 2)));
        assert_eq!(bytes, before);
    }

    #[test]
    fn a_solid_colour_converts_to_its_luma_and_chroma_at_any_scale() {
        for (source, destination) in [
            ((4, 2), (4, 2)),
            ((1920, 1080), (640, 360)),
            ((3840, 2160), (1920, 1080)),
            ((1366, 768), (1280, 720)),
            ((7, 5), (2, 2)),
            ((5, 3), (5, 3)),
        ] {
            let bgra = solid_bgra(source.0, source.1, source.0 as usize * 4 + 8, (0, 120, 215));
            let mut bytes = i420_bytes(destination.0, destination.1);
            assert!(convert_bgra(
                &bgra,
                source.0 as usize * 4 + 8,
                Size::new(source.0, source.1),
                &mut planes_of(&mut bytes, destination.0, destination.1)
            ));
            assert_is_solid(
                &bytes,
                destination,
                (97, 187, 69),
                &format!("{source:?} to {destination:?}"),
            );
        }
    }

    #[test]
    fn a_scaled_sample_is_the_mean_of_the_pixels_that_it_covers() {
        // Black and white pixels that alternate in both directions are grey at half the size, and at a third of it.
        for (source, destination) in [((8u32, 8u32), (4u32, 4u32)), ((12, 12), (4, 4))] {
            let mut bgra = Vec::new();
            for row in 0..source.1 {
                for column in 0..source.0 {
                    let shade = if (row + column) % 2 == 0 { 0 } else { 255 };
                    bgra.extend_from_slice(&[shade, shade, shade, 255]);
                }
            }
            let mut bytes = i420_bytes(destination.0, destination.1);
            assert!(convert_bgra(
                &bgra,
                source.0 as usize * 4,
                Size::new(source.0, source.1),
                &mut planes_of(&mut bytes, destination.0, destination.1)
            ));
            let luma = &bytes[..(destination.0 * destination.1) as usize];
            assert!(
                luma.iter().all(|&y| (110..=140).contains(&y)),
                "{source:?} to {destination:?}: {luma:?}"
            );
        }
    }

    #[test]
    fn the_storage_of_the_unscaled_frame_is_kept_for_the_next_frame() {
        let bgra = solid_bgra(8, 4, 32, (0, 120, 215));
        let mut unscaled_frame = Vec::new();
        let convert = |unscaled_frame: &mut Vec<u8>| {
            let mut bytes = i420_bytes(4, 2);
            assert!(convert_rgb(
                &bgra,
                32,
                ChannelOrder::Bgr,
                PixelRegion::whole(Size::new(8, 4)),
                &mut planes_of(&mut bytes, 4, 2),
                unscaled_frame,
            ));
            assert_is_solid(&bytes, (4, 2), (97, 187, 69), "scaled");
        };
        convert(&mut unscaled_frame);
        assert_eq!(unscaled_frame.len(), 8 * 4 + 2 * 4 * 2);
        let storage = unscaled_frame.as_ptr();
        convert(&mut unscaled_frame);
        assert_eq!(unscaled_frame.as_ptr(), storage);
    }

    #[test]
    fn too_few_bgra_pixels_are_refused() {
        let bgra = solid_bgra(4, 2, 16, (1, 2, 3));
        let mut bytes = i420_bytes(4, 2);
        let before = bytes.clone();
        assert!(!convert_bgra(
            &bgra[..31],
            16,
            Size::new(4, 2),
            &mut planes_of(&mut bytes, 4, 2)
        ));
        assert!(!convert_bgra(
            &bgra,
            15,
            Size::new(4, 2),
            &mut planes_of(&mut bytes, 4, 2)
        ));
        assert!(!convert_bgra(
            &bgra,
            16,
            Size::new(0, 2),
            &mut planes_of(&mut bytes, 4, 2)
        ));
        assert_eq!(bytes, before);
    }

    #[test]
    fn red_first_pixels_convert_as_blue_first_ones_do() {
        let rgbx: Vec<u8> = [0u8, 120, 215, 0].repeat(8);
        let mut bytes = i420_bytes(4, 2);
        assert!(convert_rgb(
            &rgbx,
            16,
            ChannelOrder::Rgb,
            PixelRegion::whole(Size::new(4, 2)),
            &mut planes_of(&mut bytes, 4, 2),
            &mut Vec::new(),
        ));
        assert_is_solid(&bytes, (4, 2), (97, 187, 69), "red first");
    }

    #[test]
    fn only_the_region_is_converted_and_scaled() {
        // A black image of 8x6 pixels with a blue square of 4x4 at (3, 1), which is scaled to 2x2.
        let mut bgra = solid_bgra(8, 6, 32, (0, 0, 0));
        for row in 1..5 {
            for column in 3..7 {
                bgra[row * 32 + column * 4..][..4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let region = PixelRegion {
            x: 3,
            y: 1,
            size: Size::new(4, 4),
        };
        let mut bytes = i420_bytes(2, 2);
        assert!(convert_rgb(
            &bgra,
            32,
            ChannelOrder::Bgr,
            region,
            &mut planes_of(&mut bytes, 2, 2),
            &mut Vec::new(),
        ));
        assert_is_solid(&bytes, (2, 2), (41, 240, 110), "the square");
    }

    #[test]
    fn a_region_that_the_image_does_not_hold_is_refused() {
        let bgra = solid_bgra(4, 2, 16, (1, 2, 3));
        let mut bytes = i420_bytes(2, 2);
        let before = bytes.clone();
        let region_at = |x, y| PixelRegion {
            x,
            y,
            size: Size::new(2, 2),
        };
        for region in [region_at(3, 0), region_at(0, 1), region_at(u32::MAX, 0)] {
            assert!(!convert_rgb(
                &bgra,
                16,
                ChannelOrder::Bgr,
                region,
                &mut planes_of(&mut bytes, 2, 2),
                &mut Vec::new(),
            ));
        }
        assert_eq!(bytes, before);
        assert!(convert_rgb(
            &bgra,
            16,
            ChannelOrder::Bgr,
            region_at(2, 0),
            &mut planes_of(&mut bytes, 2, 2),
            &mut Vec::new(),
        ));
    }
}
