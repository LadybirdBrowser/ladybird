/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat, Pixel};
use crate::exif::{Orientation, read_orientation};
use crate::gain_map::find_gain_map;
use crate::image_decoder::{DecodeError, EncodedImage, GainMap, ImageDecoder, OpenImage};
use crate::memory::{Buffer, Reservation};
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use zune_jpeg::errors::DecodeErrors;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace as PixelLayout;
use zune_jpeg::zune_core::options::{DecoderOptions, JpegScale};
use zune_jpeg::{JpegDecoder, PlaneInfo};

const DCT_SIZE: usize = 8;

/// How many scans a progressive image may have. Each takes time in proportion to the size of the image.
const MAX_SCAN_COUNT: usize = 1000;

/// What to do with a file that was cut off short or is damaged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Damage {
    ShowWhatArrived,
    Refuse,
}

enum Arrived {
    AllRows,
    SomeRows,
}

struct Header {
    /// The size before the EXIF orientation turns the image.
    stored_size: IntSize,
    stored_layout: PixelLayout,
    can_decode_at_reduced_sizes: bool,
    /// Whether the decoder keeps the coefficients of the whole image while it decodes, as for a progressive image.
    buffers_all_coefficients: bool,
    is_progressive: bool,
    /// How many coefficients the image has, in the blocks of all of its components.
    coefficient_count: u64,
    orientation: Orientation,
    icc_profile: Vec<u8>,
}

fn decoder_for(data: &[u8], output_layout: PixelLayout, damage: Damage) -> JpegDecoder<ZCursor<&[u8]>> {
    let options = DecoderOptions::default()
        .set_max_width(u16::MAX.into())
        .set_max_height(u16::MAX.into())
        .set_strict_mode(damage == Damage::Refuse)
        .jpeg_set_max_scans(MAX_SCAN_COUNT)
        .jpeg_set_out_colorspace(output_layout);
    JpegDecoder::new_with_options(ZCursor::new(data), options)
}

fn read_header(data: &[u8]) -> Result<Header, DecodeError> {
    let mut decoder = decoder_for(data, PixelLayout::BGRA, Damage::ShowWhatArrived);
    decoder
        .decode_headers()
        .map_err(|_| DecodeError("Failed to read the header of a JPEG"))?;
    let (Some((width, height)), Some(stored_layout)) = (decoder.dimensions(), decoder.input_colorspace()) else {
        return Err(DecodeError("The header of a JPEG lacks its size or color space"));
    };

    // NB: An encoder may fill the blocks past the edge of an image that ends partway through an MCU with whatever it
    //     likes, and a reduced decode folds those into the pixels along the edge. So only an image made of whole MCUs is
    //     decoded at a reduced size. A lossless image has no scaled dimensions.
    let can_decode_at_reduced_sizes = decoder.scaled_dimensions(JpegScale::Eighth).is_some()
        && decoder.raw_output().layout().is_some_and(|planes| {
            let largest_factor = |factor: fn(&PlaneInfo) -> usize| planes.iter().map(factor).max().unwrap_or(1);
            let mcu_width = DCT_SIZE * largest_factor(|plane| plane.horizontal_sampling_factor);
            let mcu_height = DCT_SIZE * largest_factor(|plane| plane.vertical_sampling_factor);
            width.is_multiple_of(mcu_width) && height.is_multiple_of(mcu_height)
        });

    let coefficient_count = match decoder.raw_output().layout() {
        Some(planes) => {
            let largest_factor = |factor: fn(&PlaneInfo) -> usize| planes.iter().map(factor).max().unwrap_or(1);
            let mcu_columns = width.div_ceil(DCT_SIZE * largest_factor(|plane| plane.horizontal_sampling_factor));
            let mcu_rows = height.div_ceil(DCT_SIZE * largest_factor(|plane| plane.vertical_sampling_factor));
            let block_count = |plane: &PlaneInfo| {
                (mcu_columns * plane.horizontal_sampling_factor) as u64
                    * (mcu_rows * plane.vertical_sampling_factor) as u64
            };
            planes.iter().map(block_count).sum::<u64>() * (DCT_SIZE * DCT_SIZE) as u64
        }
        None => width as u64 * height as u64 * stored_layout.num_components() as u64,
    };

    Ok(Header {
        stored_size: IntSize {
            width: width as i32,
            height: height as i32,
        },
        stored_layout,
        can_decode_at_reduced_sizes,
        buffers_all_coefficients: decoder.buffers_all_coefficients().unwrap_or(false),
        is_progressive: decoder.decoded_scans().is_some(),
        coefficient_count,
        // EXIF data that cannot be read leaves the image as it is.
        orientation: decoder
            .exif()
            .and_then(|exif| read_orientation(exif))
            .unwrap_or_default(),
        icc_profile: decoder.icc_profile().unwrap_or_default(),
    })
}

fn is_cmyk(layout: PixelLayout) -> bool {
    matches!(layout, PixelLayout::CMYK | PixelLayout::YCCK)
}

/// Converts CMYK, YCCK or RGB pixels, which the JPEG decoder does not convert to BGRx itself.
fn convert_row(layout: PixelLayout, source: &[u8], destination: &mut [Pixel]) {
    let bgrx = |r: i32, g: i32, b: i32| [b as u8, g as u8, r as u8, 255];
    match layout {
        // The files hold inverted CMYK, where 255 is no ink.
        PixelLayout::CMYK => {
            for (&cmyk, pixel) in source.as_chunks::<4>().0.iter().zip(destination) {
                let [c, m, y, k] = cmyk.map(i32::from);
                *pixel = bgrx(c * k / 255, m * k / 255, y * k / 255);
            }
        }
        PixelLayout::YCCK => {
            for (&ycck, pixel) in source.as_chunks::<4>().0.iter().zip(destination) {
                let [y, cb, cr, k] = ycck.map(f32::from);
                let ink = |value: f32| 255 - (value as i32).clamp(0, 255);
                let c = ink(y + 1.402 * (cr - 128.0));
                let m = ink(y - 0.3441 * (cb - 128.0) - 0.7141 * (cr - 128.0));
                let y = ink(y + 1.772 * (cb - 128.0));
                let k = k as i32;
                *pixel = bgrx(c * k / 255, m * k / 255, y * k / 255);
            }
        }
        _ => {
            for (&[r, g, b], pixel) in source.as_chunks().0.iter().zip(destination) {
                *pixel = [b, g, r, 255];
            }
        }
    }
}

fn decode(
    data: &[u8],
    header: &Header,
    reduction_denominator: u8,
    damage: Damage,
) -> Result<BitmapBuffer, DecodeError> {
    let layout = match header.stored_layout {
        layout @ (PixelLayout::RGB | PixelLayout::CMYK | PixelLayout::YCCK) => layout,
        // Gray pixels are the same in RGBA and BGRA, and the decoder only converts them to the first.
        PixelLayout::Luma => PixelLayout::RGBA,
        _ => PixelLayout::BGRA,
    };
    let scale = match reduction_denominator {
        2 => Some(JpegScale::Half),
        4 => Some(JpegScale::Quarter),
        8 => Some(JpegScale::Eighth),
        _ => None,
    };
    let mut decoder = decoder_for(data, layout, damage);
    let mut decode_into = |pixels: &mut [u8]| -> Result<Arrived, DecodeErrors> {
        decoder.decode_headers()?;
        // In this mode, a file that ends in the middle of its only scan fails, but only after the rows that did arrive.
        // An image with several scans shows those that arrived.
        decoder.set_incremental_mode(decoder.buffers_all_coefficients() == Some(false));
        let result = match scale {
            Some(scale) => decoder.decode_scaled_into(scale, pixels),
            None => decoder.decode_into(pixels),
        };
        match result {
            Err(error) if error.is_recoverable_eof() && damage == Damage::ShowWhatArrived => Ok(Arrived::SomeRows),
            result => result.map(|()| Arrived::AllRows),
        }
    };

    // An estimate of the memory that the decoder allocates itself.
    let size = header.stored_size.reduced(reduction_denominator);
    let component_count = header.stored_layout.num_components() as u64;
    let mut working_byte_count = 0;
    if scale.is_some() {
        working_byte_count += size.width as u64 * size.height as u64 * component_count * 2;
    }
    if header.buffers_all_coefficients {
        let sample_count = header.coefficient_count;
        // A progressive image has coefficients of two bytes and a mask of eight bytes for each block of 64. Another
        // image has coefficients of four bytes.
        working_byte_count += if header.is_progressive {
            sample_count * 2 + sample_count / 8
        } else {
            sample_count * 4
        };
    }
    let working_memory = Reservation::new(working_byte_count)?;

    let mut bitmap = BitmapBuffer::new(BitmapFormat::BGRx8888, AlphaType::Premultiplied, size)?;
    let row_size = size.width as usize * layout.num_components();
    let arrived = if matches!(layout, PixelLayout::BGRA | PixelLayout::RGBA) {
        let pitch = bitmap.pitch();
        let pixels = bitmap.pixels_mut();
        let arrived = decode_into(pixels);
        // The decoder packs the rows. The last one moves to its place first, so that none is overwritten before it moves.
        if pitch != row_size {
            for y in (1..size.height as usize).rev() {
                pixels.copy_within(y * row_size..(y + 1) * row_size, y * pitch);
            }
        }
        arrived
    } else {
        let mut pixels = Buffer::<u8>::new(row_size * size.height as usize)?;
        let arrived = decode_into(&mut pixels);
        for (source, destination) in pixels.chunks_exact(row_size).zip(bitmap.rows_mut()) {
            convert_row(layout, source, destination);
        }
        arrived
    };
    match arrived {
        // A reduced decode gives no rows at all of a file that was cut off short.
        Ok(Arrived::SomeRows) if scale.is_some() => {
            drop((bitmap, decoder, working_memory));
            decode(data, header, 1, damage)?.reduced(reduction_denominator)
        }
        Ok(_) => Ok(bitmap),
        Err(_) => Err(DecodeError("Failed to decode a JPEG")),
    }
}

struct Jpeg {
    data: EncodedImage,
    header: Header,
}

pub fn sniff(data: &[u8]) -> bool {
    data.starts_with(b"\xff\xd8\xff")
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    let mut header = read_header(data)?;
    Ok(OpenImage {
        header_tells_still_image: true,
        can_decode_at_reduced_sizes: header.can_decode_at_reduced_sizes,
        color_space: ColorSpace::from_icc_profile(std::mem::take(&mut header.icc_profile)),
        ..OpenImage::new(
            header.orientation.oriented_size(header.stored_size),
            Jpeg {
                data: data.clone(),
                header,
            },
        )
    })
}

impl ImageDecoder for Jpeg {
    fn frame(&mut self, _index: usize, reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        let bitmap = decode(&self.data, &self.header, reduction_denominator, Damage::ShowWhatArrived)?;
        Ok(bitmap.oriented(self.header.orientation)?.into_bitmap())
    }

    fn gain_map(&mut self, primary_reduction_denominator: u8) -> Option<GainMap> {
        if is_cmyk(self.header.stored_layout) {
            return None;
        }
        let gain_map = find_gain_map(&self.data)?;
        let header = read_header(gain_map.jpeg)
            .ok()
            .filter(|header| !is_cmyk(header.stored_layout))?;

        // NB: A gain map is drawn stretched over its primary image, so it is decoded at the smallest reduction that still
        //     has a pixel for each pixel of the primary image's frame.
        let reduction_denominator = if primary_reduction_denominator > 1 && header.can_decode_at_reduced_sizes {
            let frame_size = self.header.stored_size.reduced(primary_reduction_denominator);
            header.stored_size.reduction_denominator_covering(Some(frame_size))
        } else {
            1
        };
        let image = decode(gain_map.jpeg, &header, reduction_denominator, Damage::Refuse)
            .and_then(|image| image.oriented(self.header.orientation))
            .ok()?;
        Some(GainMap {
            image: image.into_bitmap(),
            metadata: gain_map.metadata,
        })
    }
}
