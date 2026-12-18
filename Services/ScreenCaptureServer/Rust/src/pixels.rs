/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What fills the 8-bit 4:2:0 planes of a stream's frames, with libyuv, as sRGB by the BT.601 matrix in limited range.

use libmedia_rust::picture_feed::i420_planes::I420Planes;
use std::ffi::c_int;

// NB: The executable that links this crate links libyuv, but the crate's unit tests link no such library and ask for it
//     here, by the name that its library has on each platform.
#[cfg_attr(all(test, not(windows)), link(name = "yuv"))]
#[cfg_attr(all(test, windows), link(name = "libyuv"))]
unsafe extern "C" {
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

#[cfg(test)]
mod tests {
    use super::*;
    use libmedia_rust::gfx::Size;

    fn planes_of(bytes: &mut [u8], width: u32, height: u32) -> I420Planes<'_> {
        I420Planes::new(bytes, Size::new(width, height)).unwrap()
    }

    fn i420_bytes(width: u32, height: u32) -> Vec<u8> {
        vec![0xEE; (width * height + 2 * width.div_ceil(2) * height.div_ceil(2)) as usize]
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
}
