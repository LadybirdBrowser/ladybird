/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::{bytes_from_raw, catch_panic_or};
use crate::tiff::Tiff;

/// How to turn the stored pixels of an image to show it. The values are those of the TIFF tag.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    #[default]
    Default = 1,
    FlipHorizontally = 2,
    Rotate180 = 3,
    FlipVertically = 4,
    Rotate90ClockwiseThenFlipHorizontally = 5,
    Rotate90Clockwise = 6,
    FlipHorizontallyThenRotate90Clockwise = 7,
    Rotate90CounterClockwise = 8,
}

/// The orientation that EXIF metadata gives its image, or none if it does not say.
pub fn read_orientation(exif: &[u8]) -> Option<Orientation> {
    const ORIENTATION: u16 = 0x0112;
    const EXIF_DIRECTORY: u16 = 0x8769;
    const UNSIGNED_SHORT: u16 = 3;

    let tiff = Tiff::new(exif)?;
    let main_directory = tiff.main_directory()?;
    // Some files have the orientation in the EXIF directory, although it belongs in the main one.
    let entry = tiff.find_entry(main_directory, ORIENTATION).or_else(|| {
        let exif_directory = tiff.read_u32(tiff.find_entry(main_directory, EXIF_DIRECTORY)? + 8)?;
        tiff.find_entry(exif_directory as usize, ORIENTATION)
    })?;
    if tiff.read_u16(entry + 2)? != UNSIGNED_SHORT || tiff.read_u32(entry + 4)? != 1 {
        return None;
    }
    Some(match tiff.read_u16(entry + 8)? {
        1 => Orientation::Default,
        2 => Orientation::FlipHorizontally,
        3 => Orientation::Rotate180,
        4 => Orientation::FlipVertically,
        5 => Orientation::Rotate90ClockwiseThenFlipHorizontally,
        6 => Orientation::Rotate90Clockwise,
        7 => Orientation::FlipHorizontallyThenRotate90Clockwise,
        8 => Orientation::Rotate90CounterClockwise,
        _ => return None,
    })
}

/// The orientation that EXIF metadata gives its image, which is the default one if it does not say.
///
/// # Safety
/// `exif` must be valid for `exif_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exif_rust_read_orientation(exif: *const u8, exif_len: usize) -> Orientation {
    catch_panic_or(Orientation::Default, || {
        // SAFETY: The caller guarantees that the pointer is valid.
        unsafe { bytes_from_raw(exif, exif_len) }
            .and_then(read_orientation)
            .unwrap_or_default()
    })
}
