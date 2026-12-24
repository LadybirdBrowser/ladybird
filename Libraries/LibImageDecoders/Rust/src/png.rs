/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat};
use crate::exif::{Orientation, read_orientation};
use crate::image_decoder::{AnimationFrame, DecodeError, EncodedImage, ImageDecoder, OpenImage};
use ::png::{
    BlendOp, ColorType, Decoder, DecodingError, DisposeOp, Info, InterlaceInfo, Limits, Reader, Transformations,
};
use ak::math;
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use std::io::Cursor;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn is_truncation(error: &DecodingError) -> bool {
    matches!(error, DecodingError::IoError(error) if error.kind() == std::io::ErrorKind::UnexpectedEof)
}

/// Converts one row of RGBA or gray+alpha samples into unpremultiplied BGRA8.
fn convert_row(color_type: ColorType, source: &[u8], destination: &mut [u8], gamma_16: Option<&[u8]>) {
    if let Some(table) = gamma_16 {
        let color = |sample| table[u16::from_be_bytes(sample) as usize];
        let samples = source.as_chunks::<2>().0;
        let pixels = destination.as_chunks_mut::<4>().0;
        if color_type == ColorType::Rgba {
            for (&[r, g, b, [alpha, _]], pixel) in samples.as_chunks::<4>().0.iter().zip(pixels) {
                *pixel = [color(b), color(g), color(r), alpha];
            }
        } else {
            for (&[gray, [alpha, _]], pixel) in samples.as_chunks::<2>().0.iter().zip(pixels) {
                let gray = color(gray);
                *pixel = [gray, gray, gray, alpha];
            }
        }
        return;
    }

    match color_type {
        ColorType::Rgba => {
            for (source, destination) in source.as_chunks::<4>().0.iter().zip(destination.as_chunks_mut::<4>().0) {
                *destination = [source[2], source[1], source[0], source[3]];
            }
        }
        ColorType::GrayscaleAlpha => {
            for (source, destination) in source.as_chunks::<2>().0.iter().zip(destination.as_chunks_mut::<4>().0) {
                *destination = [source[0], source[0], source[0], source[1]];
            }
        }
        _ => unreachable!("the ALPHA transformation only produces RGBA and gray+alpha output"),
    }
}

/// How many rows the seven passes of an interlaced frame of `width` by `height` pixels have between them.
fn interlaced_row_count(width: usize, height: usize) -> usize {
    // The first column and the first row of each pass, and the step from one of its rows to the next.
    const PASSES: [(usize, usize, usize); 7] = [
        (0, 0, 8),
        (4, 0, 8),
        (0, 4, 8),
        (2, 0, 4),
        (0, 2, 4),
        (1, 0, 2),
        (0, 1, 2),
    ];
    PASSES
        .iter()
        .filter(|(first_column, ..)| width > *first_column)
        .map(|(_, first_row, row_step)| height.saturating_sub(*first_row).div_ceil(*row_step))
        .sum()
}

/// Decodes the next frame, of `width` by `height` pixels, into `destination` as BGRA rows of `stride` bytes. The pixels
/// decoded before an error are kept, and the others are left as they were.
fn decode_frame(
    reader: &mut Reader<Cursor<&[u8]>>,
    (width, height): (usize, usize),
    row_buffer: &mut Vec<u8>,
    destination: &mut [u8],
    stride: usize,
    gamma_16: Option<&[u8]>,
) -> Result<(), DecodingError> {
    let (color_type, depth) = reader.output_color_type();
    let bytes_per_pixel = color_type.samples() * (depth as usize / 8);

    if reader.info().interlaced {
        // Each row of an interlaced pass holds some of the pixels of one row of the frame. It is turned into BGRA, and
        // then spread out over those pixels.
        for _ in 0..interlaced_row_count(width, height) {
            let Some(row) = reader.next_interlaced_row()? else {
                break;
            };
            let InterlaceInfo::Adam7(pass) = *row.interlace() else {
                unreachable!("an interlaced frame only has Adam7 rows");
            };
            row_buffer.resize(row.data().len() / bytes_per_pixel * 4, 0);
            convert_row(color_type, row.data(), row_buffer, gamma_16);
            ::png::expand_interlaced_row(destination, stride, row_buffer, &pass, 32);
        }
    } else {
        for destination in destination.chunks_mut(stride).take(height) {
            let Some(row) = reader.next_row()? else {
                break;
            };
            convert_row(
                color_type,
                &row.data()[..width * bytes_per_pixel],
                &mut destination[..width * 4],
                gamma_16,
            );
        }
    }

    // Reading on past the last row checks the rest of the frame's data. A file that ends there still has the whole
    // frame.
    match reader.next_row() {
        Err(error) if is_truncation(&error) => Ok(()),
        result => result.map(|_| ()),
    }
}

fn gamma_curve(gamma: ::png::ScaledFloat) -> Option<impl Fn(f64) -> u8> {
    let gamma = gamma.into_scaled();
    // https://www.w3.org/TR/png-3/#11gAMA
    // AD-HOC: PNG allows positive gamma values outside this range, but applying them loses almost all color detail.
    // Treat the conventional encoding of 1/2.2 as sRGB so that those images keep their original sample values.
    if !(16..=625_000_000).contains(&gamma) || gamma == 45_455 {
        return None;
    }

    let exponent = 100_000.0 / f64::from(gamma);
    Some(move |sample| {
        let linear = math::pow(sample, exponent);
        let srgb = if linear <= 0.0031308 {
            12.92 * linear
        } else {
            1.055 * math::pow(linear, 1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round() as u8
    })
}

fn apply_gamma(frame: &mut BitmapBuffer, table: &[u8; 256]) {
    for [blue, green, red, _] in frame.rows_mut().flatten() {
        *blue = table[*blue as usize];
        *green = table[*green as usize];
        *red = table[*red as usize];
    }
}

fn image_size(info: &Info<'_>) -> Result<IntSize, DecodeError> {
    match (i32::try_from(info.width), i32::try_from(info.height)) {
        (Ok(width), Ok(height)) => Ok(IntSize { width, height }),
        _ => Err(DecodeError("The PNG is too large")),
    }
}

fn new_frame(info: &Info<'_>) -> Result<BitmapBuffer, DecodeError> {
    BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Unpremultiplied, image_size(info)?)
}

fn decode_still_image(
    reader: &mut Reader<Cursor<&[u8]>>,
    gamma_table: Option<&[u8; 256]>,
    gamma_16: Option<&[u8]>,
) -> Result<BitmapBuffer, DecodeError> {
    let mut frame = new_frame(reader.info())?;
    let stride = frame.pitch();
    let (width, height) = reader.info().size();

    // A truncated image keeps the rows that arrived, and the rest stays transparent.
    let mut row_buffer = Vec::new();
    match decode_frame(
        reader,
        (width as usize, height as usize),
        &mut row_buffer,
        frame.pixels_mut(),
        stride,
        gamma_16,
    ) {
        Err(error) if !is_truncation(&error) => return Err(DecodeError("Failed to decode a PNG")),
        _ => {}
    }

    if let Some(table) = gamma_table {
        apply_gamma(&mut frame, table);
    }
    Ok(frame)
}

struct Rect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

/// An unpremultiplied BGRA image, whose rows are packed.
struct Canvas {
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Option<Self> {
        Some(Self {
            pixels: vec![0; width.checked_mul(height)?.checked_mul(4)?],
            width,
            height,
        })
    }

    /// Calls `callback` with each pixel of `source_rect` in `source` and the canvas pixel it lands on at `location`.
    fn for_each_frame_pixel(
        &mut self,
        location: (usize, usize),
        source: &Canvas,
        source_rect: &Rect,
        mut callback: impl FnMut(&mut [u8; 4], &[u8; 4]),
    ) {
        let width = source_rect.width.min(self.width.saturating_sub(location.0));
        let height = source_rect.height.min(self.height.saturating_sub(location.1));
        for y in 0..height {
            let destination_start = ((location.1 + y) * self.width + location.0) * 4;
            let source_start = ((source_rect.y + y) * source.width + source_rect.x) * 4;
            let destination = &mut self.pixels[destination_start..destination_start + width * 4];
            let source = &source.pixels[source_start..source_start + width * 4];
            for (destination, source) in destination
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<4>().0)
            {
                callback(destination, source);
            }
        }
    }

    /// The source pixels replace the canvas pixels. A pixel with no alpha also loses its color.
    fn copy_pixels(&mut self, location: (usize, usize), source: &Canvas, source_rect: &Rect) {
        self.for_each_frame_pixel(location, source, source_rect, |destination, source| {
            *destination = *source;
            if source[3] == 0 {
                destination[..3].fill(0);
            }
        });
    }

    /// The source pixels go over the canvas pixels with a simple OVER operation. This takes the same steps as Skia takes
    /// when it draws an unpremultiplied bitmap onto an unpremultiplied bitmap: premultiply both, blend, and
    /// unpremultiply.
    fn blend_pixels(&mut self, location: (usize, usize), source: &Canvas) {
        let source_rect = Rect {
            x: 0,
            y: 0,
            width: source.width,
            height: source.height,
        };
        self.for_each_frame_pixel(location, source, &source_rect, |destination, source| {
            let source_alpha = source[3];
            if source_alpha == 255 {
                *destination = *source;
                return;
            }
            if source_alpha == 0 {
                if destination[3] == 0 {
                    destination[..3].fill(0);
                }
                return;
            }
            const K: f32 = 1.0 / 255.0;
            let sa = source_alpha as f32 * K;
            let da = destination[3] as f32 * K;
            let result_alpha = da * (1.0 - sa) + sa;
            let scale = 1.0 / result_alpha;
            for channel in 0..3 {
                let sc = (source[channel] as f32 * K) * sa;
                let dc = (destination[channel] as f32 * K) * da;
                let result = (dc * (1.0 - sa) + sc) * scale;
                destination[channel] = (result * 255.0).clamp(0.0, 255.0).round_ties_even() as u8;
            }
            destination[3] = (result_alpha * 255.0).clamp(0.0, 255.0).round_ties_even() as u8;
        });
    }

    fn clear(&mut self, rect: &Rect) {
        let x_end = (rect.x + rect.width).min(self.width);
        let y_end = (rect.y + rect.height).min(self.height);
        if rect.x >= x_end {
            return;
        }
        for y in rect.y..y_end {
            self.pixels[(y * self.width + rect.x) * 4..(y * self.width + x_end) * 4].fill(0);
        }
    }
}

fn duration_in_milliseconds(delay_num: u16, delay_den: u16) -> u32 {
    if delay_num == 0 {
        return 1;
    }
    let denominator = if delay_den != 0 { delay_den as u32 } else { 100 };
    delay_num as u32 * 1000 / denominator
}

/// Decodes the frames of an animation. Decoding stops at the first error, and the frames before it are kept.
fn decode_animation(
    reader: &mut Reader<Cursor<&[u8]>>,
    frame_count: u32,
    gamma_table: Option<&[u8; 256]>,
    orientation: Orientation,
) -> Vec<AnimationFrame> {
    let mut decoded_frames = Vec::new();
    let (width, height) = reader.info().size();
    let Some(mut canvas) = Canvas::new(width as usize, height as usize) else {
        return decoded_frames;
    };

    // A default image without an fcTL chunk is not part of the animation.
    if reader.info().frame_control.is_none() && reader.next_frame_info().is_err() {
        return decoded_frames;
    }

    let mut frame = Canvas {
        pixels: Vec::new(),
        width: 0,
        height: 0,
    };
    let mut previous_canvas = Canvas {
        pixels: Vec::new(),
        width: 0,
        height: 0,
    };
    let mut row_buffer = Vec::new();

    for frame_index in 0..frame_count {
        // The reader starts out at the first frame's image data, and has to be moved on to each later one.
        if frame_index != 0 && reader.next_frame_info().is_err() {
            return decoded_frames;
        }
        let Some(frame_control) = reader.info().frame_control else {
            return decoded_frames;
        };
        if frame_control.width == 0 || frame_control.height == 0 {
            return decoded_frames;
        }
        let frame_rect = Rect {
            x: frame_control.x_offset as usize,
            y: frame_control.y_offset as usize,
            width: frame_control.width as usize,
            height: frame_control.height as usize,
        };

        frame.width = frame_rect.width;
        frame.height = frame_rect.height;
        frame.pixels.clear();
        frame.pixels.resize(frame_rect.width * frame_rect.height * 4, 0);
        let frame_size = (frame_rect.width, frame_rect.height);
        if decode_frame(
            reader,
            frame_size,
            &mut row_buffer,
            &mut frame.pixels,
            frame_rect.width * 4,
            None,
        )
        .is_err()
        {
            return decoded_frames;
        }

        // Only keep a copy of the canvas when the frame asks for it to be restored.
        if frame_control.dispose_op == DisposeOp::Previous {
            previous_canvas.width = canvas.width;
            previous_canvas.height = canvas.height;
            previous_canvas.pixels.clone_from(&canvas.pixels);
        }

        let location = (frame_rect.x, frame_rect.y);
        match frame_control.blend_op {
            // All color components of the frame, including alpha, overwrite the current contents of the frame's output
            // buffer region.
            BlendOp::Source => {
                let source_rect = Rect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                };
                canvas.copy_pixels(location, &frame, &source_rect);
            }
            // The frame should be composited onto the output buffer based on its alpha, using a simple OVER operation.
            BlendOp::Over => canvas.blend_pixels(location, &frame),
        }

        let Ok(mut buffer) = new_frame(reader.info()) else {
            return decoded_frames;
        };
        for (row, source) in buffer.rows_mut().zip(canvas.pixels.chunks_exact(canvas.width * 4)) {
            row.as_flattened_mut().copy_from_slice(source);
        }
        if let Some(table) = gamma_table {
            apply_gamma(&mut buffer, table);
        }
        let Ok(buffer) = buffer.oriented(orientation) else {
            return decoded_frames;
        };
        decoded_frames.push(AnimationFrame {
            bitmap: buffer.into_bitmap(),
            duration: duration_in_milliseconds(frame_control.delay_num, frame_control.delay_den),
        });

        match frame_control.dispose_op {
            // No disposal is done on this frame before rendering the next; the contents of the output buffer are left
            // as is.
            DisposeOp::None => {}
            // The frame's region of the output buffer is to be cleared to fully transparent black before rendering the
            // next frame.
            DisposeOp::Background => canvas.clear(&frame_rect),
            // The frame's region of the output buffer is to be reverted to the previous contents before rendering the
            // next frame.
            DisposeOp::Previous => canvas.copy_pixels(location, &previous_canvas, &frame_rect),
        }
    }

    decoded_frames
}

fn read_info(data: &[u8]) -> Result<Reader<Cursor<&[u8]>>, DecodingError> {
    read_until_image_data(Decoder::new(Cursor::new(data)))
}

/// Reads up to the image data again, for decoding the frames of an animation.
fn read_animation_info(data: &[u8]) -> Result<Reader<Cursor<&[u8]>>, DecodingError> {
    // The decoder counts a row of output against its memory limit for every frame it starts, and never gives it back,
    // so the default limit cuts a long animation short. The limit also bounds the inflated ICC profile and text, which
    // this reader skips, so all it allocates is bounded by the input, and it can go without one.
    let mut decoder = Decoder::new_with_limits(Cursor::new(data), Limits { bytes: usize::MAX });
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    read_until_image_data(decoder)
}

fn read_until_image_data(mut decoder: Decoder<Cursor<&[u8]>>) -> Result<Reader<Cursor<&[u8]>>, DecodingError> {
    // Palette and low bit depth images are expanded, 16-bit samples are cut to 8 bits, and every image gets an alpha
    // channel. The output is then always 8-bit RGBA or gray+alpha.
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16 | Transformations::ALPHA);
    decoder.read_info()
}

/// The ICC profile of an image, which only applies to one whose kind of color it describes.
fn applicable_icc_profile<'a>(info: &'a Info<'_>) -> Option<&'a [u8]> {
    let profile = info.icc_profile.as_deref()?;
    let color_space = profile.get(16..20)?;
    let applies = match info.color_type {
        ColorType::Grayscale | ColorType::GrayscaleAlpha => color_space == b"GRAY",
        ColorType::Rgb | ColorType::Rgba | ColorType::Indexed => color_space == b"RGB ",
    };
    applies.then_some(profile)
}

/// The curve that takes the samples of an image to sRGB, if its gAMA chunk applies to it.
fn applicable_gamma_curve(info: &Info<'_>) -> Option<impl Fn(f64) -> u8 + use<>> {
    let has_other_color_space =
        info.coding_independent_code_points.is_some() || applicable_icc_profile(info).is_some() || info.srgb.is_some();
    if has_other_color_space {
        return None;
    }
    info.gama_chunk.and_then(gamma_curve)
}

fn gamma_table(info: &Info<'_>) -> Option<[u8; 256]> {
    applicable_gamma_curve(info).map(|convert| std::array::from_fn(|sample| convert(sample as f64 / 255.0)))
}

/// Decodes a still image, or the default image of an animation.
fn decode_default_image(data: &[u8]) -> Result<BitmapBuffer, DecodeError> {
    const FAILURE: DecodeError = DecodeError("Failed to decode a PNG");

    let mut reader = read_info(data).map_err(|_| FAILURE)?;
    let info = reader.info();
    if info.animation_control.is_none()
        && info.bit_depth == ::png::BitDepth::Sixteen
        && let Some(convert) = applicable_gamma_curve(info)
    {
        // The decoder needs its transformations before read_info() tells us if gAMA applies.
        let mut decoder = Decoder::new(Cursor::new(data));
        decoder.set_ignore_iccp_chunk(true);
        decoder.set_ignore_text_chunk(true);
        decoder.set_transformations(Transformations::EXPAND | Transformations::ALPHA);
        let mut reader = decoder.read_info().map_err(|_| FAILURE)?;
        let table: Vec<_> = (0..=u16::MAX)
            .map(|sample| convert(f64::from(sample) / 65_535.0))
            .collect();
        return decode_still_image(&mut reader, None, Some(&table));
    }
    let gamma_table = gamma_table(info);
    decode_still_image(&mut reader, gamma_table.as_ref(), None)
}

struct Png {
    data: EncodedImage,
    size: IntSize,
    orientation: Orientation,
    /// The frames of an animation. A still image is only decoded once its frame is asked for.
    animation_frames: Vec<AnimationFrame>,
}

impl Png {
    fn decode_default_image(&self) -> Result<Bitmap, DecodeError> {
        let frame = match decode_default_image(&self.data) {
            Ok(frame) => frame.oriented(self.orientation)?,
            // INTEROP: The header told the size of the image, so one that is broken after it shows as a transparent one.
            Err(_) => BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Premultiplied, self.size)?,
        };
        Ok(frame.into_bitmap())
    }
}

pub fn sniff(data: &[u8]) -> bool {
    data.starts_with(&PNG_SIGNATURE)
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    let reader = read_info(data).map_err(|_| DecodeError("Failed to read the header of a PNG"))?;
    let info = reader.info();
    let orientation = info
        .exif_metadata
        .as_deref()
        .and_then(read_orientation)
        .unwrap_or_default();
    let mut png = Png {
        data: data.clone(),
        size: orientation.oriented_size(image_size(info)?),
        orientation,
        animation_frames: Vec::new(),
    };

    // Only decoding an animation tells how many of its frames can be shown.
    if let Some(animation) = info.animation_control
        && animation.num_frames > 0
    {
        if let Ok(mut animation_reader) = read_animation_info(data) {
            let gamma_table = gamma_table(info);
            png.animation_frames = decode_animation(
                &mut animation_reader,
                animation.num_frames,
                gamma_table.as_ref(),
                orientation,
            );
        }
        // An animation that is broken before its first frame shows the default image instead.
        if png.animation_frames.is_empty() {
            png.animation_frames.push(AnimationFrame {
                bitmap: png.decode_default_image()?,
                duration: 0,
            });
        }
    }

    let header_tells_still_image = png.animation_frames.is_empty();
    Ok(OpenImage {
        frame_durations: if header_tells_still_image {
            vec![0]
        } else {
            png.animation_frames.iter().map(|frame| frame.duration).collect()
        },
        loop_count: info.animation_control.map_or(0, |animation| animation.num_plays),
        header_tells_still_image,
        color_space: match info.coding_independent_code_points {
            // The pixels of a PNG are RGB in the full range, which other code points contradict.
            Some(cicp) if cicp.matrix_coefficients == 0 && cicp.is_video_full_range_image => {
                ColorSpace::from_cicp(cicp.color_primaries, cicp.transfer_function, 0.0)
            }
            Some(_) => ColorSpace::Srgb,
            None => ColorSpace::from_icc_profile(applicable_icc_profile(info).unwrap_or_default().to_vec()),
        },
        ..OpenImage::new(png.size, png)
    })
}

impl ImageDecoder for Png {
    fn frame(&mut self, index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        match self.animation_frames.get(index) {
            Some(frame) => Ok(frame.bitmap.clone()),
            None => self.decode_default_image(),
        }
    }
}
