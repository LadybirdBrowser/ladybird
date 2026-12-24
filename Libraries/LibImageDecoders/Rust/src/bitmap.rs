/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::exif::Orientation;
use crate::image_decoder::{DecodeError, IntSize};
use std::ffi::c_void;
use std::ptr::NonNull;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitmapFormat {
    BGRx8888,
    BGRA8888,
    RGBx8888,
    RGBA8888,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaType {
    Premultiplied,
    Unpremultiplied,
}

unsafe extern "C" {
    /// Makes a `Gfx::Bitmap` with zeroed pixels in memory that other processes can map, or gives null. The size must not be
    /// empty.
    fn ladybird_image_bitmap_create(
        format: BitmapFormat,
        alpha_type: AlphaType,
        width: i32,
        height: i32,
        pixels: *mut *mut u8,
        pitch: *mut usize,
    ) -> *mut c_void;
    fn ladybird_image_bitmap_ref(bitmap: *mut c_void);
    fn ladybird_image_bitmap_unref(bitmap: *mut c_void);
}

/// A `Gfx::Bitmap` with a decoded frame, of which this holds a reference.
pub struct Bitmap(NonNull<c_void>);

// SAFETY: The references to a Gfx::Bitmap are counted atomically, and nothing here writes to the pixels of a shared one.
unsafe impl Send for Bitmap {}

impl Bitmap {
    /// Hands the reference over to C++.
    pub fn into_raw(self) -> *mut c_void {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }
}

impl Clone for Bitmap {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference, and the clone releases the one taken here.
        unsafe { ladybird_image_bitmap_ref(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: This holds a reference that nothing else releases.
        unsafe { ladybird_image_bitmap_unref(self.0.as_ptr()) };
    }
}

pub type Pixel = [u8; 4];

/// A bitmap that a frame is being decoded into, which nothing else refers to yet.
pub struct BitmapBuffer {
    bitmap: Bitmap,
    pixels: NonNull<u8>,
    pitch: usize,
    size: IntSize,
    format: BitmapFormat,
    alpha_type: AlphaType,
}

impl BitmapBuffer {
    pub fn new(format: BitmapFormat, alpha_type: AlphaType, size: IntSize) -> Result<Self, DecodeError> {
        if size.width <= 0 || size.height <= 0 {
            return Err(DecodeError("The image is empty"));
        }
        let mut pixels = std::ptr::null_mut();
        let mut pitch = 0;
        // SAFETY: The pointers are valid for writes.
        let bitmap = unsafe {
            ladybird_image_bitmap_create(
                format,
                alpha_type,
                size.width,
                size.height,
                &raw mut pixels,
                &raw mut pitch,
            )
        };
        let (Some(bitmap), Some(pixels)) = (NonNull::new(bitmap), NonNull::new(pixels)) else {
            return Err(DecodeError("Could not allocate a bitmap"));
        };
        Ok(Self {
            bitmap: Bitmap(bitmap),
            pixels,
            pitch,
            size,
            format,
            alpha_type,
        })
    }

    /// The distance between the starts of two rows, which can be more than the pixels of one take up.
    pub fn pitch(&self) -> usize {
        self.pitch
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        // SAFETY: The bitmap has `height` rows of `pitch` initialized bytes, and this is the only reference to it.
        unsafe { ak::slice_from_raw_parts_mut(self.pixels.as_ptr(), self.pitch * self.size.height as usize) }
    }

    pub fn rows_mut(&mut self) -> impl Iterator<Item = &mut [Pixel]> {
        let width = self.size.width as usize;
        let pitch = self.pitch;
        self.pixels_mut()
            .chunks_exact_mut(pitch)
            .map(move |row| &mut row.as_chunks_mut().0[..width])
    }

    /// The bitmap with its pixels turned the way the orientation says.
    pub fn oriented(mut self, orientation: Orientation) -> Result<Self, DecodeError> {
        if orientation == Orientation::Default {
            return Ok(self);
        }
        let mut oriented = Self::new(self.format, self.alpha_type, orientation.oriented_size(self.size))?;
        let destination_pitch = oriented.pitch / size_of::<Pixel>();
        let steps = orientation.steps(self.size, destination_pitch);
        let destination = oriented.pixels_mut().as_chunks_mut::<4>().0;
        for (y, row) in self.rows_mut().enumerate() {
            let mut position = steps.origin.wrapping_add_signed(steps.per_row * y as isize);
            for pixel in row {
                destination[position] = *pixel;
                position = position.wrapping_add_signed(steps.per_column);
            }
        }
        Ok(oriented)
    }

    /// The bitmap at the reduced size, with the average of the pixels that each of its pixels stands for. The bitmap is
    /// opaque or has premultiplied alpha.
    pub fn reduced(mut self, denominator: u8) -> Result<Self, DecodeError> {
        let mut reduced = Self::new(self.format, self.alpha_type, self.size.reduced(denominator))?;
        let rows: Vec<&[Pixel]> = self.rows_mut().map(|row| &*row).collect();
        for (rows, output) in rows.chunks(denominator.into()).zip(reduced.rows_mut()) {
            match denominator {
                2 => write_averages::<2>(rows, output),
                4 => write_averages::<4>(rows, output),
                8 => write_averages::<8>(rows, output),
                _ => return Err(DecodeError("There is no such reduction")),
            }
        }
        drop(rows);
        Ok(reduced)
    }

    pub fn into_bitmap(self) -> Bitmap {
        self.bitmap
    }
}

/// Writes the average of each cell of N by N pixels. The cells at the far edges can be smaller.
fn write_averages<const N: usize>(rows: &[&[Pixel]], output: &mut [Pixel]) {
    let width = rows[0].len();
    let whole_cell_count = if rows.len() == N { width / N } else { 0 };
    let (whole_cells, edge_cells) = output.split_at_mut(whole_cell_count);

    // OPTIMIZATION: The compiler knows the size of the whole cells, and two of the four channels are summed in the halves of
    //               a word at a time, which hold the sum of 64 pixels.
    if let Some(rows) = rows.first_chunk::<N>() {
        const TWO_CHANNELS: u32 = 0x00ff_00ff;
        let pixel_count = (N * N) as u32;
        let half_in_each = pixel_count / 2 * 0x0001_0001;
        let rows = rows.map(|row| &row.as_chunks::<N>().0[..whole_cell_count]);
        for (x, pixel) in whole_cells.iter_mut().enumerate() {
            let mut even_channels = half_in_each;
            let mut odd_channels = half_in_each;
            for row in rows {
                for source in &row[x] {
                    let source = u32::from_le_bytes(*source);
                    even_channels += source & TWO_CHANNELS;
                    odd_channels += (source >> 8) & TWO_CHANNELS;
                }
            }
            let average_of = |sums: u32| (sums >> pixel_count.trailing_zeros()) & TWO_CHANNELS;
            *pixel = (average_of(even_channels) | average_of(odd_channels) << 8).to_le_bytes();
        }
    }
    for (x, pixel) in (whole_cell_count..).zip(edge_cells) {
        let columns = x * N..width.min((x + 1) * N);
        let mut sums = [0; 4];
        for row in rows {
            for source in &row[columns.clone()] {
                for channel in 0..4 {
                    sums[channel] += u32::from(source[channel]);
                }
            }
        }
        let pixel_count = (rows.len() * columns.len()) as u32;
        *pixel = sums.map(|sum| ((sum + pixel_count / 2) / pixel_count) as u8);
    }
}
