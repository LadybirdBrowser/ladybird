/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat, Pixel};
use crate::exif::{Orientation, read_orientation};
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use crate::memory::{Buffer, WrittenRows};
use ::png::{
    BlendOp, ColorType, Decoder, DecodingError, DisposeOp, FrameControl, Info, InterlaceInfo, Limits, Reader,
    Transformations,
};
use ak::math;
use libimagedecoderclient_rust::image::{ColorSpace, IntSize};
use std::io::Cursor;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The bytes of the file, for a reader that outlives the call that makes it.
struct FileBytes(EncodedImage);

impl AsRef<[u8]> for FileBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

type PngReader = Reader<Cursor<FileBytes>>;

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
/// decoded before an error are kept, and the others are left as they were. Counts the rows from the first one on that
/// it wrote to, also when it fails.
fn decode_frame(
    reader: &mut PngReader,
    (width, height): (usize, usize),
    row_buffer: &mut Vec<u8>,
    destination: &mut [u8],
    stride: usize,
    gamma_16: Option<&[u8]>,
    written_row_count: &mut usize,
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
            // The rows of a pass are spread out over the frame.
            *written_row_count = height;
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
            *written_row_count += 1;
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

fn apply_gamma_to_row(row: &mut [Pixel], table: &[u8; 256]) {
    for [blue, green, red, _] in row {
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

/// Gives no image for data that is damaged.
fn decode_still_image(
    reader: &mut PngReader,
    gamma_table: Option<&[u8; 256]>,
    gamma_16: Option<&[u8]>,
) -> Result<Option<BitmapBuffer>, DecodeError> {
    let mut frame = new_frame(reader.info())?;
    let stride = frame.pitch();
    let (width, height) = reader.info().size();

    // A truncated image keeps the rows that arrived, and the rest stays transparent.
    let mut row_buffer = Vec::new();
    let mut written_row_count = 0;
    match decode_frame(
        reader,
        (width as usize, height as usize),
        &mut row_buffer,
        frame.pixels_mut(),
        stride,
        gamma_16,
        &mut written_row_count,
    ) {
        Err(error) if !is_truncation(&error) => return Ok(None),
        _ => {}
    }

    if let Some(table) = gamma_table {
        for row in frame.rows_mut().take(written_row_count) {
            apply_gamma_to_row(row, table);
        }
    }
    frame.set_written_rows(0..written_row_count);
    Ok(Some(frame))
}

struct Rect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

/// An unpremultiplied BGRA image, whose rows are packed.
struct Canvas {
    pixels: Buffer<u8>,
    width: usize,
    height: usize,
}

impl Canvas {
    fn new(size: IntSize) -> Result<Self, DecodeError> {
        Ok(Self {
            pixels: Buffer::for_pixels_of(size)?,
            width: size.width as usize,
            height: size.height as usize,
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

    fn copy_pixels(&mut self, location: (usize, usize), source: &Canvas, source_rect: &Rect) {
        self.for_each_frame_pixel(location, source, source_rect, |destination, source| {
            *destination = *source;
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

/// The animation, drawn up to one of its frames.
struct Playback {
    reader: PngReader,
    canvas: Canvas,
    /// What the canvas held before the last frame, if that frame is to be undone.
    previous_canvas: Option<Canvas>,
    /// The pixels of the last frame.
    frame: Option<Canvas>,
    row_buffer: Vec<u8>,
    /// The rows of the canvas that frames have drawn on.
    drawn_rows: WrittenRows,
    drawn_frame_count: usize,
    last_frame: Option<(Rect, DisposeOp)>,
}

impl Playback {
    fn new(data: &EncodedImage) -> Result<Self, DecodeError> {
        let reader = read_animation_info(data).map_err(|_| DecodeError("Failed to read the header of a PNG"))?;
        let canvas = Canvas::new(image_size(reader.info())?)?;
        Ok(Self {
            reader,
            canvas,
            previous_canvas: None,
            frame: None,
            row_buffer: Vec::new(),
            drawn_rows: WrittenRows::default(),
            drawn_frame_count: 0,
            last_frame: None,
        })
    }

    /// Moves the reader on to the image data of the next frame, and gives the rectangle that the frame covers.
    fn read_next_frame_info(reader: &mut PngReader, is_first_frame: bool) -> Result<(Rect, FrameControl), DecodeError> {
        const FAILURE: DecodeError = DecodeError("The PNG has no such frame");

        // The reader starts out at the image data of the default image, which is the first frame if an fcTL chunk comes
        // before it. A default image without one is not part of the animation.
        if !is_first_frame || reader.info().frame_control.is_none() {
            reader.next_frame_info().map_err(|_| FAILURE)?;
        }
        let frame_control = reader.info().frame_control.ok_or(FAILURE)?;
        if frame_control.width == 0 || frame_control.height == 0 {
            return Err(FAILURE);
        }
        let frame_rect = Rect {
            x: frame_control.x_offset as usize,
            y: frame_control.y_offset as usize,
            width: frame_control.width as usize,
            height: frame_control.height as usize,
        };
        Ok((frame_rect, frame_control))
    }

    fn dispose_of_last_frame(&mut self) {
        let Some((frame_rect, dispose_op)) = self.last_frame.take() else {
            return;
        };
        match dispose_op {
            // No disposal is done on this frame before rendering the next; the contents of the output buffer are left
            // as is.
            DisposeOp::None => {}
            // The frame's region of the output buffer is to be cleared to fully transparent black before rendering the
            // next frame.
            DisposeOp::Background => self.canvas.clear(&frame_rect),
            // The frame's region of the output buffer is to be reverted to the previous contents before rendering the
            // next frame.
            DisposeOp::Previous => {
                if let Some(previous_canvas) = &self.previous_canvas {
                    self.canvas
                        .copy_pixels((frame_rect.x, frame_rect.y), previous_canvas, &frame_rect);
                }
            }
        }
    }

    fn draw_next_frame(&mut self) -> Result<(), DecodeError> {
        const FAILURE: DecodeError = DecodeError("Failed to decode a frame of a PNG");

        self.dispose_of_last_frame();
        let (frame_rect, frame_control) = Self::read_next_frame_info(&mut self.reader, self.drawn_frame_count == 0)?;

        let frame_size = IntSize {
            width: frame_rect.width as i32,
            height: frame_rect.height as i32,
        };
        let frame = match &mut self.frame {
            Some(frame) if (frame.width, frame.height) == (frame_rect.width, frame_rect.height) => frame,
            frame => {
                *frame = None;
                frame.insert(Canvas::new(frame_size)?)
            }
        };
        decode_frame(
            &mut self.reader,
            (frame_rect.width, frame_rect.height),
            &mut self.row_buffer,
            &mut frame.pixels,
            frame_rect.width * 4,
            None,
            &mut 0,
        )
        .map_err(|_| FAILURE)?;

        // Only keep a copy of the canvas when the frame asks for it to be restored.
        if frame_control.dispose_op == DisposeOp::Previous {
            let previous_canvas = match &mut self.previous_canvas {
                Some(previous_canvas) => previous_canvas,
                empty => empty.insert(Canvas::new(image_size(self.reader.info())?)?),
            };
            let drawn = self.drawn_rows.items(self.canvas.width * 4);
            previous_canvas.pixels[drawn.clone()].copy_from_slice(&self.canvas.pixels[drawn]);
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
                self.canvas.copy_pixels(location, frame, &source_rect);
            }
            // The frame should be composited onto the output buffer based on its alpha, using a simple OVER operation.
            BlendOp::Over => self.canvas.blend_pixels(location, frame),
        }

        let last_row = (frame_rect.y + frame_rect.height).min(self.canvas.height);
        self.drawn_rows.add(frame_rect.y..last_row);
        self.drawn_frame_count += 1;
        self.last_frame = Some((frame_rect, frame_control.dispose_op));
        Ok(())
    }

    /// Copies what the canvas shows to a bitmap of its size that nothing was written to.
    fn copy_to(&self, buffer: &mut BitmapBuffer, gamma_table: Option<&[u8; 256]>) {
        let drawn_rows = self.drawn_rows.range();
        let rows = buffer
            .rows_mut()
            .zip(self.canvas.pixels.chunks_exact(self.canvas.width * 4));
        for (row, source) in rows.skip(drawn_rows.start).take(drawn_rows.len()) {
            row.as_flattened_mut().copy_from_slice(source);
            if let Some(table) = gamma_table {
                apply_gamma_to_row(row, table);
            }
        }
        buffer.set_written_rows(drawn_rows);
    }
}

/// How long each frame of an animation is shown, for the frames that the file has. Reading stops at the first one that
/// is cut off or damaged, as showing a frame takes drawing those before it.
fn read_frame_durations(data: &EncodedImage, frame_count: u32) -> Vec<u32> {
    let mut durations = Vec::new();
    let Ok(mut reader) = read_animation_info(data) else {
        return durations;
    };
    while durations.len() < frame_count as usize {
        let Ok((frame_rect, frame_control)) = Playback::read_next_frame_info(&mut reader, durations.is_empty()) else {
            break;
        };
        let row_count = if reader.info().interlaced {
            interlaced_row_count(frame_rect.width, frame_rect.height)
        } else {
            frame_rect.height
        };
        let has_rows = (0..row_count).all(|_| matches!(reader.next_row(), Ok(Some(_))));
        // Reading on past the last row checks the rest of the frame's data. A file that ends there still has the whole
        // frame.
        let has_whole_frame = has_rows && reader.next_row().map_or_else(|error| is_truncation(&error), |_| true);
        if !has_whole_frame {
            break;
        }
        durations.push(duration_in_milliseconds(
            frame_control.delay_num,
            frame_control.delay_den,
        ));
    }
    durations
}

fn cursor(data: &EncodedImage) -> Cursor<FileBytes> {
    Cursor::new(FileBytes(data.clone()))
}

fn read_info(data: &EncodedImage) -> Result<PngReader, DecodingError> {
    read_until_image_data(Decoder::new(cursor(data)))
}

/// Reads up to the image data again, for decoding the frames of an animation.
fn read_animation_info(data: &EncodedImage) -> Result<PngReader, DecodingError> {
    // The decoder counts a row of output against its memory limit for every frame it starts, and never gives it back,
    // so the default limit cuts a long animation short. The limit also bounds the inflated ICC profile and text, which
    // this reader skips, so all it allocates is bounded by the input, and it can go without one.
    let mut decoder = Decoder::new_with_limits(cursor(data), Limits { bytes: usize::MAX });
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    read_until_image_data(decoder)
}

fn read_until_image_data(mut decoder: Decoder<Cursor<FileBytes>>) -> Result<PngReader, DecodingError> {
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

/// Decodes a still image, or the default image of an animation. Gives no image for data that is damaged, and fails if
/// there is no memory for the image.
fn decode_default_image(data: &EncodedImage) -> Result<Option<BitmapBuffer>, DecodeError> {
    let Ok(mut reader) = read_info(data) else {
        return Ok(None);
    };
    let info = reader.info();
    if info.animation_control.is_none()
        && info.bit_depth == ::png::BitDepth::Sixteen
        && let Some(convert) = applicable_gamma_curve(info)
    {
        // The decoder needs its transformations before read_info() tells us if gAMA applies.
        let mut decoder = Decoder::new(cursor(data));
        decoder.set_ignore_iccp_chunk(true);
        decoder.set_ignore_text_chunk(true);
        decoder.set_transformations(Transformations::EXPAND | Transformations::ALPHA);
        let Ok(mut reader) = decoder.read_info() else {
            return Ok(None);
        };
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
    gamma_table: Option<[u8; 256]>,
    /// How many frames the animation has. An image that has none shows its default image, which is only decoded once
    /// its frame is asked for.
    animation_frame_count: usize,
    playback: Option<Playback>,
}

impl Png {
    fn decode_default_image(&self) -> Result<Bitmap, DecodeError> {
        let frame = match decode_default_image(&self.data)? {
            Some(frame) => frame.oriented(self.orientation)?,
            // INTEROP: The header told the size of the image, so one that is broken after it shows as a transparent one.
            None => {
                let mut frame = BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Premultiplied, self.size)?;
                frame.set_written_rows(0..0);
                frame
            }
        };
        Ok(frame.into_bitmap())
    }

    fn decode_animation_frame(&mut self, index: usize) -> Result<Bitmap, DecodeError> {
        let stored_size = self.orientation.oriented_size(self.size);
        let mut buffer = BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Unpremultiplied, stored_size)?;

        // A frame that comes before the last one drawn takes starting over. So does any frame after a failure.
        let playback = self.playback.take();
        let mut playback = match playback.filter(|playback| index + 1 >= playback.drawn_frame_count) {
            Some(playback) => playback,
            None => Playback::new(&self.data)?,
        };
        while playback.drawn_frame_count <= index {
            playback.draw_next_frame()?;
        }
        playback.copy_to(&mut buffer, self.gamma_table.as_ref());
        self.playback = Some(playback);
        Ok(buffer.oriented(self.orientation)?.into_bitmap())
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
    // Only decoding an animation tells how many of its frames can be shown. One of a size that no bitmap has shows none,
    // and its rows are not read.
    let has_bitmap = image_size(info)?.byte_count_of_bitmap().is_some();
    let frame_durations = match info.animation_control {
        Some(animation) if animation.num_frames > 0 && has_bitmap => read_frame_durations(data, animation.num_frames),
        _ => Vec::new(),
    };
    let png = Png {
        data: data.clone(),
        size: orientation.oriented_size(image_size(info)?),
        orientation,
        gamma_table: gamma_table(info),
        animation_frame_count: frame_durations.len(),
        playback: None,
    };

    let header_tells_still_image = info.animation_control.is_none_or(|animation| animation.num_frames == 0);
    Ok(OpenImage {
        // An animation that is broken before its first frame shows the default image instead.
        frame_durations: if frame_durations.is_empty() {
            vec![0]
        } else {
            frame_durations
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
        if self.animation_frame_count == 0 {
            return self.decode_default_image();
        }
        self.decode_animation_frame(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Budget;
    use std::sync::Arc;

    const RED: Pixel = [0, 0, 255, 255];
    const GREEN: Pixel = [0, 255, 0, 255];
    const BLUE: Pixel = [255, 0, 0, 255];
    const WHITE: Pixel = [255, 255, 255, 255];
    const TRANSPARENT: Pixel = [0, 0, 0, 0];

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut crc = u32::MAX;
        for &byte in kind.iter().chain(data) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&(!crc).to_be_bytes());
        chunk
    }

    /// The image data of a frame whose pixels all have the color, which is not compressed.
    fn image_data(width: u32, height: u32, color: Pixel) -> Vec<u8> {
        let [blue, green, red, alpha] = color;
        let mut rows = Vec::new();
        for _ in 0..height {
            rows.push(0);
            for _ in 0..width {
                rows.extend_from_slice(&[red, green, blue, alpha]);
            }
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in &rows {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        let len = u16::try_from(rows.len()).unwrap();
        let mut data = vec![0x78, 0x01, 0x01];
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&(!len).to_le_bytes());
        data.extend_from_slice(&rows);
        data.extend_from_slice(&(b << 16 | a).to_be_bytes());
        data
    }

    struct Frame {
        rect: (u32, u32, u32, u32),
        color: Pixel,
        dispose_op: DisposeOp,
        blend_op: BlendOp,
        /// Whether the image data ends before its last row, within chunks that are whole.
        lacks_rows: bool,
    }

    impl Frame {
        fn new(rect: (u32, u32, u32, u32), color: Pixel, dispose_op: DisposeOp) -> Self {
            Self {
                rect,
                color,
                dispose_op,
                blend_op: BlendOp::Source,
                lacks_rows: false,
            }
        }
    }

    /// An animation whose default image is not one of its frames. Each frame is shown for a tenth of a second.
    fn animated_png((width, height): (u32, u32), declared_frame_count: u32, frames: &[Frame]) -> Vec<u8> {
        let mut png = PNG_SIGNATURE.to_vec();
        let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        png.extend(chunk(b"IHDR", &header));
        png.extend(chunk(b"acTL", &[declared_frame_count.to_be_bytes(), [0; 4]].concat()));
        png.extend(chunk(b"IDAT", &image_data(1, 1, TRANSPARENT)));
        let mut sequence_number = 0u32;
        for frame in frames {
            let (x, y, width, height) = frame.rect;
            let mut control = Vec::new();
            for field in [sequence_number, width, height, x, y] {
                control.extend_from_slice(&field.to_be_bytes());
            }
            control.extend_from_slice(&[0, 1, 0, 10, frame.dispose_op as u8, frame.blend_op as u8]);
            png.extend(chunk(b"fcTL", &control));
            let mut data = (sequence_number + 1).to_be_bytes().to_vec();
            let image_data = image_data(width, height, frame.color);
            let kept_byte_count = if frame.lacks_rows {
                image_data.len() / 2
            } else {
                image_data.len()
            };
            data.extend(&image_data[..kept_byte_count]);
            png.extend(chunk(b"fdAT", &data));
            sequence_number += 2;
        }
        png.extend(chunk(b"IEND", &[]));
        png
    }

    fn pixels_of(image: &mut OpenImage, index: usize) -> Vec<Vec<Pixel>> {
        let bitmap = image.frame(index, None).unwrap();
        let size = bitmap.size();
        (0..size.height as usize)
            .map(|y| (0..size.width as usize).map(|x| bitmap.pixel(x, y)).collect())
            .collect()
    }

    #[test]
    fn frames_of_an_animation_are_drawn_when_they_are_asked_for() {
        let frames = [
            Frame::new((0, 0, 3, 2), RED, DisposeOp::None),
            Frame::new((1, 0, 2, 1), GREEN, DisposeOp::Previous),
            Frame::new((0, 1, 1, 1), BLUE, DisposeOp::Background),
            Frame::new((2, 1, 1, 1), WHITE, DisposeOp::None),
        ];
        let mut image = open(&Arc::new(animated_png((3, 2), 4, &frames))).unwrap();
        assert_eq!(image.frame_durations, [100; 4]);
        assert!(!image.header_tells_still_image);

        let expected = [
            [[RED, RED, RED], [RED, RED, RED]],
            [[RED, GREEN, GREEN], [RED, RED, RED]],
            [[RED, RED, RED], [BLUE, RED, RED]],
            [[RED, RED, RED], [TRANSPARENT, RED, WHITE]],
        ];
        for index in [0, 1, 2, 3, 3, 1, 0, 2, 3] {
            assert_eq!(pixels_of(&mut image, index), expected[index], "frame {index}");
        }
    }

    #[test]
    fn a_frame_is_blended_over_the_canvas() {
        let half_blue = [255, 0, 0, 128];
        let over = |color| Frame {
            blend_op: BlendOp::Over,
            ..Frame::new((0, 0, 1, 1), color, DisposeOp::None)
        };
        let frames = [Frame::new((0, 0, 2, 1), RED, DisposeOp::None), over(half_blue)];
        let mut image = open(&Arc::new(animated_png((2, 1), 2, &frames))).unwrap();
        assert_eq!(pixels_of(&mut image, 1), [[[128, 0, 127, 255], RED]]);
    }

    #[test]
    fn the_memory_of_an_animation_does_not_grow_with_its_frames() {
        const CANVAS_BYTE_COUNT: u64 = 64 * 64 * 4;
        let mut frames = vec![Frame::new((0, 0, 64, 64), RED, DisposeOp::None)];
        frames.extend((1..200).map(|index| Frame::new((index % 64, 0, 1, 1), GREEN, DisposeOp::Previous)));
        let data = Arc::new(animated_png((64, 64), 200, &frames));

        let budget = Budget::new(4 * CANVAS_BYTE_COUNT);
        budget.charge_during(|| {
            let mut image = open(&data).unwrap();
            assert_eq!(image.frame_durations.len(), 200);
            assert_eq!(budget.used(), 0);
            for index in 0..200 {
                let frame = image.frame(index, None).unwrap();
                assert_eq!(frame.pixel(index % 64, 0), if index == 0 { RED } else { GREEN });
                assert_eq!(frame.pixel(63, 63), RED);
            }
            assert_eq!(budget.used(), 2 * CANVAS_BYTE_COUNT + 4);
            drop(image);
            assert_eq!(budget.used(), 0);
        });
    }

    #[test]
    fn an_animation_that_needs_more_memory_than_there_is_fails() {
        let frames = [Frame::new((0, 0, 1, 1), RED, DisposeOp::None)];

        let data = Arc::new(animated_png((64, 64), 1, &frames));
        let budget = Budget::new(64 * 64 * 4);
        budget.charge_during(|| {
            let mut image = open(&data).unwrap();
            assert!(image.frame(0, None).is_err());
        });
        assert_eq!(budget.used(), 0);
        assert!(open(&data).unwrap().frame(0, None).is_ok());

        let mut image = open(&Arc::new(animated_png((60000, 60000), 1, &frames))).unwrap();
        assert!(image.frame(0, None).is_err());
        let mut image = open(&Arc::new(animated_png((4_000_000, 1), 1, &frames))).unwrap();
        assert_eq!(image.frame_durations, [0]);
        assert!(image.frame(0, None).is_err());
    }

    #[test]
    fn a_canvas_holds_only_the_rows_that_frames_draw_on() {
        let frames = [Frame::new((1, 2, 1, 1), RED, DisposeOp::None)];
        let mut image = open(&Arc::new(animated_png((3, 4), 1, &frames))).unwrap();
        let mut expected = [[TRANSPARENT; 3]; 4];
        expected[2][1] = RED;
        assert_eq!(pixels_of(&mut image, 0), expected);
    }

    #[test]
    fn only_the_frames_that_the_file_has_are_counted() {
        let frames = [RED, GREEN, BLUE].map(|color| Frame::new((0, 0, 2, 2), color, DisposeOp::None));
        let frame_count_of = |data: &[u8]| {
            let image = open(&Arc::new(data.to_vec())).unwrap();
            (image.frame_durations.len(), image.header_tells_still_image)
        };
        let whole = animated_png((2, 2), 3, &frames);
        assert_eq!(frame_count_of(&whole), (3, false));

        assert_eq!(frame_count_of(&animated_png((2, 2), 1000, &frames)), (3, false));

        const IEND_SIZE: usize = 12;
        const CRC_SIZE: usize = 4;
        let without_end = &whole[..whole.len() - IEND_SIZE];
        assert_eq!(frame_count_of(without_end), (3, false));
        assert_eq!(
            frame_count_of(&without_end[..without_end.len() - CRC_SIZE - 6]),
            (2, false)
        );

        let damaged = || Frame {
            lacks_rows: true,
            ..Frame::new((0, 0, 2, 2), GREEN, DisposeOp::None)
        };
        let mut frames = [RED, GREEN, BLUE].map(|color| Frame::new((0, 0, 2, 2), color, DisposeOp::None));
        frames[1] = damaged();
        let mut image = open(&Arc::new(animated_png((2, 2), 3, &frames))).unwrap();
        assert_eq!(image.frame_durations, [100]);
        assert_eq!(pixels_of(&mut image, 0), [[RED; 2]; 2]);
        frames[0] = damaged();
        assert_eq!(frame_count_of(&animated_png((2, 2), 3, &frames)), (1, false));

        let mut image = open(&Arc::new(animated_png((2, 2), 3, &[]))).unwrap();
        assert_eq!(image.frame_durations, [0]);
        assert_eq!(pixels_of(&mut image, 0), [[TRANSPARENT; 2]; 2]);
    }
}
