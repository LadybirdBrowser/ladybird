/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::exif::Orientation;
use crate::image_decoder::DecodeError;
use crate::memory::Reservation;
use crate::pixel_memory::{BYTES_PER_PIXEL, PixelMemory};
use libimagedecoderclient_rust::frame::FramePixels;
pub use libimagedecoderclient_rust::image::{AlphaType, BitmapFormat};
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use std::ops::Range;
use std::sync::{Arc, Mutex};

pub type Pixel = [u8; BYTES_PER_PIXEL];

/// A bitmap that a frame is being decoded into, which nothing else refers to yet.
pub struct BitmapBuffer {
    memory: PixelMemory,
    size: IntSize,
    format: BitmapFormat,
    alpha_type: AlphaType,
    written_rows: Option<Range<usize>>,
    _reservation: Reservation,
}

impl BitmapBuffer {
    /// The bitmap holds zeros at first.
    pub fn new(format: BitmapFormat, alpha_type: AlphaType, size: IntSize) -> Result<Self, DecodeError> {
        let Some(byte_count) = size.byte_count_of_bitmap() else {
            return Err(DecodeError("The image is empty or too large"));
        };
        let reservation = Reservation::new(byte_count)?;
        let memory = PixelMemory::new(size, format).map_err(|_| DecodeError("Could not allocate a bitmap"))?;
        Ok(Self {
            memory,
            size,
            format,
            alpha_type,
            written_rows: None,
            _reservation: reservation,
        })
    }

    /// The distance between the starts of two rows, which can be more than the pixels of one take up.
    pub fn pitch(&self) -> usize {
        self.memory.pitch()
    }

    pub fn size(&self) -> IntSize {
        self.size
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        self.memory.pixels_mut()
    }

    pub fn set_written_rows(&mut self, rows: Range<usize>) {
        self.written_rows = Some(rows);
    }

    fn written_rows(&self) -> Range<usize> {
        self.written_rows.clone().unwrap_or(0..self.size.height as usize)
    }

    fn has_unwritten_rows(&self) -> bool {
        self.written_rows().len() < self.size.height as usize
    }

    fn rows(&self) -> impl Iterator<Item = &[Pixel]> {
        let width = self.size.width as usize;
        self.memory
            .pixels()
            .chunks_exact(self.pitch())
            .map(move |row| &row.as_chunks().0[..width])
    }

    pub fn rows_mut(&mut self) -> impl Iterator<Item = &mut [Pixel]> {
        let width = self.size.width as usize;
        let pitch = self.pitch();
        self.pixels_mut()
            .chunks_exact_mut(pitch)
            .map(move |row| &mut row.as_chunks_mut().0[..width])
    }

    /// The bitmap with its pixels turned the way the orientation says.
    pub fn oriented(self, orientation: Orientation) -> Result<Self, DecodeError> {
        if orientation == Orientation::Default {
            return Ok(self);
        }
        let mut oriented = Self::new(self.format, self.alpha_type, orientation.oriented_size(self.size))?;
        let destination_pitch = oriented.pitch() / size_of::<Pixel>();
        let steps = orientation.steps(self.size, destination_pitch);
        let written_rows = self.written_rows();
        let height = self.size.height as usize;
        match orientation {
            _ if written_rows.is_empty() => oriented.set_written_rows(0..0),
            Orientation::FlipHorizontally => oriented.set_written_rows(written_rows.clone()),
            Orientation::Rotate180 | Orientation::FlipVertically => {
                oriented.set_written_rows(height - written_rows.end..height - written_rows.start);
            }
            _ => {}
        }
        let destination = oriented.pixels_mut().as_chunks_mut::<BYTES_PER_PIXEL>().0;
        for (y, row) in self
            .rows()
            .enumerate()
            .skip(written_rows.start)
            .take(written_rows.len())
        {
            let mut position = steps.origin.wrapping_add_signed(steps.per_row * y as isize);
            for pixel in row {
                destination[position] = *pixel;
                position = position.wrapping_add_signed(steps.per_column);
            }
        }
        Ok(oriented)
    }

    /// The bitmap at 1/denominator of its size, with the average of the pixels that each of its pixels stands for. The
    /// bitmap is opaque or has premultiplied alpha, and the denominator is 2, 4 or 8.
    pub fn reduced(&self, denominator: u8) -> Result<Self, DecodeError> {
        let mut reduced = Self::new(self.format, AlphaType::Premultiplied, self.size.reduced(denominator))?;
        let rows: Vec<&[Pixel]> = self.rows().collect();
        let written_rows = self.written_rows();
        let written_rows = written_rows.start / usize::from(denominator)..written_rows.end.div_ceil(denominator.into());
        if self.has_unwritten_rows() {
            reduced.set_written_rows(written_rows.clone());
        }
        let cells = rows.chunks(denominator.into()).zip(reduced.rows_mut());
        for (rows, output) in cells.skip(written_rows.start).take(written_rows.len()) {
            match denominator {
                2 => write_averages::<2>(rows, output),
                4 => write_averages::<4>(rows, output),
                8 => write_averages::<8>(rows, output),
                _ => return Err(DecodeError("There is no such reduction")),
            }
        }
        Ok(reduced)
    }

    fn premultiply(&mut self) {
        let has_alpha = matches!(self.format, BitmapFormat::BGRA8888 | BitmapFormat::RGBA8888);
        if self.alpha_type == AlphaType::Unpremultiplied && has_alpha {
            let written_rows = self.written_rows();
            self.rows_mut()
                .skip(written_rows.start)
                .take(written_rows.len())
                .for_each(premultiply);
        }
        self.alpha_type = AlphaType::Premultiplied;
    }

    pub fn into_bitmap(self) -> Bitmap {
        Bitmap(Arc::new(Mutex::new(self)))
    }
}

/// A decoded frame. Clones share the bitmap, as one that a decoder keeps does with those that it gives.
#[derive(Clone)]
pub struct Bitmap(Arc<Mutex<BitmapBuffer>>);

impl Bitmap {
    pub fn size(&self) -> IntSize {
        self.0.lock().unwrap().size
    }

    #[cfg(test)]
    pub fn pixel(&self, x: usize, y: usize) -> Pixel {
        self.0.lock().unwrap().rows().nth(y).unwrap()[x]
    }

    /// The bitmap with premultiplied alpha. The clones of it have it as well.
    pub fn into_premultiplied(self) -> Self {
        self.0.lock().unwrap().premultiply();
        self
    }

    pub fn into_unpremultiplied(self) -> Self {
        let mut bitmap = self.0.lock().unwrap();
        let is_opaque = |bitmap: &BitmapBuffer| {
            !bitmap.has_unwritten_rows() && bitmap.rows().flatten().all(|pixel| pixel[3] == 255)
        };
        if !matches!(bitmap.format, BitmapFormat::BGRA8888 | BitmapFormat::RGBA8888) || is_opaque(&bitmap) {
            bitmap.alpha_type = AlphaType::Premultiplied;
        } else if bitmap.alpha_type == AlphaType::Premultiplied {
            let written_rows = bitmap.written_rows();
            let rows = bitmap.rows_mut().skip(written_rows.start).take(written_rows.len());
            for pixel in rows.flatten() {
                let alpha = u16::from(pixel[3]);
                if alpha != 0 && alpha != 255 {
                    for component in &mut pixel[..3] {
                        *component = ((u16::from(*component) * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
            }
            bitmap.alpha_type = AlphaType::Unpremultiplied;
        }
        drop(bitmap);
        self
    }

    /// As `BitmapBuffer::reduced()`, or the bitmap itself for a denominator of 1.
    pub fn reduced(&self, denominator: u8) -> Result<Self, DecodeError> {
        if denominator == 1 {
            return Ok(self.clone());
        }
        Ok(self.0.lock().unwrap().reduced(denominator)?.into_bitmap())
    }

    /// The pixels for another process to map.
    pub fn share(&self, color_space: ColorSpace) -> FramePixels {
        let mut buffer = self.0.lock().unwrap();
        FramePixels {
            memory: buffer.memory.share(),
            size: buffer.size,
            format: buffer.format as u32,
            alpha_type: buffer.alpha_type as u32,
            color_space,
        }
    }
}

/// Multiplies the color of the pixels by their alpha. The arithmetic is the same as Skia's.
fn premultiply(row: &mut [Pixel]) {
    for pixel in row {
        let alpha = u16::from(pixel[3]);
        if alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_that_no_bitmap_has_is_refused() {
        let is_refused = |width, height| {
            BitmapBuffer::new(
                BitmapFormat::BGRA8888,
                AlphaType::Premultiplied,
                IntSize { width, height },
            )
            .is_err()
        };
        assert!(!is_refused(1, 1));
        assert!(!is_refused(65535, 1));
        for (width, height) in [
            (0, 1),
            (1, 0),
            (-1, 1),
            (1, i32::MIN),
            (65536, 1),
            (32768, 16384),
            (65535, 65535),
        ] {
            assert!(is_refused(width, height), "{width}x{height}");
        }
    }

    #[test]
    fn only_opaque_pixels_can_share_both_alpha_formats() {
        for alpha in [0, 128, 255] {
            let size = IntSize { width: 1, height: 2 };
            let mut buffer = BitmapBuffer::new(BitmapFormat::RGBA8888, AlphaType::Unpremultiplied, size).unwrap();
            buffer.rows_mut().next().unwrap()[0] = [1, 2, 3, 255];
            buffer.rows_mut().last().unwrap()[0] = [200, 100, 50, alpha];
            let bitmap = buffer.into_bitmap().into_unpremultiplied();
            let bitmap = bitmap.0.lock().unwrap();
            assert_eq!(bitmap.alpha_type == AlphaType::Premultiplied, alpha == 255);
            assert_eq!(bitmap.rows().last().unwrap()[0], [200, 100, 50, alpha]);
        }
    }

    #[test]
    fn rows_that_were_not_written_to_stay_transparent() {
        let size = IntSize { width: 2, height: 8 };
        let bitmap_with_rows = |alpha_type, rows: Range<usize>| {
            let mut buffer = BitmapBuffer::new(BitmapFormat::BGRA8888, alpha_type, size).unwrap();
            for row in buffer.rows_mut().skip(rows.start).take(rows.len()) {
                row.fill([200, 100, 50, 128]);
            }
            buffer.set_written_rows(rows);
            buffer.into_bitmap()
        };

        let premultiplied = bitmap_with_rows(AlphaType::Unpremultiplied, 3..5).into_premultiplied();
        let unpremultiplied = bitmap_with_rows(AlphaType::Premultiplied, 3..5).into_unpremultiplied();
        for y in 0..8 {
            let has_pixels = (3..5).contains(&y);
            assert_eq!(
                premultiplied.pixel(1, y),
                if has_pixels { [100, 50, 25, 128] } else { [0; 4] }
            );
            assert_eq!(
                unpremultiplied.pixel(1, y),
                if has_pixels { [255, 199, 100, 128] } else { [0; 4] }
            );
        }

        let reduced = premultiplied.reduced(2).unwrap();
        assert_eq!(reduced.0.lock().unwrap().written_rows(), 1..3);
        let rows: Vec<_> = (0..4).map(|y| reduced.pixel(0, y)).collect();
        assert_eq!(rows, [[0; 4], [50, 25, 13, 64], [50, 25, 13, 64], [0; 4]]);

        let mut buffer = BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Premultiplied, size).unwrap();
        buffer.rows_mut().next().unwrap().fill([1, 2, 3, 255]);
        buffer.set_written_rows(0..1);
        let bitmap = buffer.into_bitmap().into_unpremultiplied();
        assert!(bitmap.0.lock().unwrap().alpha_type == AlphaType::Unpremultiplied);
    }

    #[test]
    fn pixels_that_clones_share_are_premultiplied_once() {
        let size = IntSize { width: 3, height: 1 };
        let mut buffer = BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Unpremultiplied, size).unwrap();
        let row = buffer.rows_mut().next().unwrap();
        row.copy_from_slice(&[[200, 100, 50, 128], [200, 100, 50, 255], [200, 100, 50, 0]]);

        let kept = buffer.into_bitmap();
        for _ in 0..2 {
            let given = kept.clone().into_premultiplied();
            let given = given.0.lock().unwrap();
            assert_eq!(
                given.rows().next().unwrap(),
                [[100, 50, 25, 128], [200, 100, 50, 255], [0, 0, 0, 0]]
            );
        }
    }
}
