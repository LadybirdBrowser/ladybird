/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::Bitmap;
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use crate::{bmp, png};
use libimagedecoderclient_rust::image::IntSize;
use std::ops::Range;
use std::sync::Arc;

const ICON_TYPE_ICO: u16 = 1;
const ICON_TYPE_CUR: u16 = 2;
const ICONDIR_SIZE: usize = 6;
const ICONDIRENTRY_SIZE: usize = 16;

/// The image of an ICO or CUR file that should be displayed.
struct IcoImage {
    width: u32,
    height: u32,
    /// Where the file has the image.
    range: Range<usize>,
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(offset..)?.first_chunk()?))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(offset..)?.first_chunk()?))
}

// Returns the number of images in the file.
fn decode_icondir(data: &[u8]) -> Option<u16> {
    if read_u16(data, 0)? != 0 {
        return None;
    }
    let icon_type = read_u16(data, 2)?;
    if icon_type != ICON_TYPE_ICO && icon_type != ICON_TYPE_CUR {
        return None;
    }
    read_u16(data, 4)
}

fn decode_directory(data: &[u8]) -> Option<IcoImage> {
    let image_count = decode_icondir(data)?;
    if image_count == 0 {
        return None;
    }

    let mut largest: Option<(IcoImage, u64, u16)> = None;
    for index in 0..usize::from(image_count) {
        let entry = data.get(ICONDIR_SIZE + index * ICONDIRENTRY_SIZE..)?;
        let entry = entry.get(..ICONDIRENTRY_SIZE)?;

        // A width or height of 0 means 256.
        let width = if entry[0] == 0 { 256 } else { u32::from(entry[0]) };
        let height = if entry[1] == 0 { 256 } else { u32::from(entry[1]) };
        // NB: In CUR files, this field holds the vertical hotspot coordinate instead.
        let bits_per_pixel = read_u16(entry, 6)?;
        let image_size = read_u32(entry, 8)? as usize;
        let image_offset = read_u32(entry, 12)? as usize;
        let image_end = image_offset.checked_add(image_size)?;
        if image_end > data.len() {
            return None;
        }

        // Pick the largest image, and among those the one with the most bits per pixel.
        let area = u64::from(width) * u64::from(height);
        let is_better = match &largest {
            None => true,
            Some((_, largest_area, largest_bits_per_pixel)) => {
                area > *largest_area || (area == *largest_area && bits_per_pixel > *largest_bits_per_pixel)
            }
        };
        if is_better {
            let image = IcoImage {
                width,
                height,
                range: image_offset..image_end,
            };
            largest = Some((image, area, bits_per_pixel));
        }
    }
    largest.map(|(image, _, _)| image)
}

struct Ico {
    data: EncodedImage,
    image: IcoImage,
}

pub fn sniff(data: &[u8]) -> bool {
    decode_icondir(data).is_some()
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    let image = decode_directory(data).ok_or(DecodeError("The directory of an ICO is invalid"))?;
    let size = IntSize {
        width: image.width as i32,
        height: image.height as i32,
    };
    let data = data.clone();
    Ok(OpenImage::new(size, Ico { data, image }))
}

impl ImageDecoder for Ico {
    fn frame(&mut self, _index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        let data = &self.data[self.image.range.clone()];
        if png::sniff(data) {
            return png::open(&Arc::new(data.to_vec()))?.frame(0, None);
        }
        bmp::decode_included_in_ico(data, self.image.height)
    }
}
