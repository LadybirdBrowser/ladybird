/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::raster_host::ImageFramePixelFormat;
use crate::surfaces::gpu_composition::{has_srgb_curve, invert3};
use compositor_renderer::{ColorSpace, ParametricCurve, TransferFunction, srgb_to_xyz_d50};
use libcompositing_rust::webgl::texture_upload::ExportFormat;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PixelAlpha {
    Opaque,
    Premultiplied,
    Straight,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    pub rgba: bool,
    pub unpremultiplied: bool,
    pub opaque: bool,
}

impl PixelLayout {
    pub(crate) fn of_format(format: ImageFramePixelFormat) -> Option<Self> {
        use ImageFramePixelFormat as Format;
        let (rgba, alpha) = match format {
            Format::Bgra8888Premultiplied => (false, PixelAlpha::Premultiplied),
            Format::Bgra8888Unpremultiplied => (false, PixelAlpha::Straight),
            Format::Bgrx8888 => (false, PixelAlpha::Opaque),
            Format::Rgba8888Premultiplied => (true, PixelAlpha::Premultiplied),
            Format::Rgba8888Unpremultiplied => (true, PixelAlpha::Straight),
            Format::Rgbx8888 => (true, PixelAlpha::Opaque),
            Format::Other => return None,
        };
        Some(Self {
            rgba,
            unpremultiplied: alpha != PixelAlpha::Premultiplied,
            opaque: alpha == PixelAlpha::Opaque,
        })
    }

    pub(crate) fn format(self) -> ImageFramePixelFormat {
        use ImageFramePixelFormat as Format;
        match (self.rgba, self.alpha()) {
            (false, PixelAlpha::Premultiplied) => Format::Bgra8888Premultiplied,
            (false, PixelAlpha::Straight) => Format::Bgra8888Unpremultiplied,
            (false, PixelAlpha::Opaque) => Format::Bgrx8888,
            (true, PixelAlpha::Premultiplied) => Format::Rgba8888Premultiplied,
            (true, PixelAlpha::Straight) => Format::Rgba8888Unpremultiplied,
            (true, PixelAlpha::Opaque) => Format::Rgbx8888,
        }
    }

    fn alpha(self) -> PixelAlpha {
        if self.opaque {
            PixelAlpha::Opaque
        } else if self.unpremultiplied {
            PixelAlpha::Straight
        } else {
            PixelAlpha::Premultiplied
        }
    }
}

/// Tells if `rows` rows of `row_size` bytes, each `stride` bytes after the one before, are inside `length` bytes.
pub(crate) fn rows_fit(length: usize, stride: usize, row_size: usize, rows: usize) -> bool {
    rows == 0
        || stride >= row_size
            && stride
                .checked_mul(rows - 1)
                .and_then(|offset| offset.checked_add(row_size))
                .is_some_and(|needed| needed <= length)
}

pub(crate) fn same_color_space(source: &ColorSpace, target: &ColorSpace) -> bool {
    if source == target {
        return true;
    }
    match (source, target) {
        (
            ColorSpace::Rgb {
                to_xyz_d50: source,
                transfer: TransferFunction::Parametric(from),
            },
            ColorSpace::Rgb {
                to_xyz_d50: target,
                transfer: TransferFunction::Parametric(to),
            },
        ) => source == target && has_srgb_curve(from) && has_srgb_curve(to),
        _ => false,
    }
}

/// The entry for an alpha and a channel is the channel divided by the alpha, with the reciprocal alpha in f32.
fn unpremultiply_table() -> &'static [[u8; 256]; 256] {
    static TABLE: std::sync::OnceLock<[[u8; 256]; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [[0u8; 256]; 256];
        let scale = 1.0f32 / 255.0;
        for (alpha, row) in table.iter_mut().enumerate().skip(1) {
            let inverse_alpha = 1.0 / (alpha as f32 * scale);
            for (channel, value) in row.iter_mut().enumerate() {
                *value = ((channel as f32 * scale * inverse_alpha).min(1.0) * 255.0).round_ties_even() as u8;
            }
        }
        table
    })
}

pub(crate) struct RowConverter<'a> {
    source: PixelLayout,
    target: PixelLayout,
    color: Option<ColorTransform<'a>>,
    unpremultiply: &'static [[u8; 256]; 256],
}

impl<'a> RowConverter<'a> {
    pub(crate) fn new(
        source: PixelLayout,
        source_color: &'a ColorSpace,
        target: PixelLayout,
        target_color: &ColorSpace,
    ) -> Option<Self> {
        let color = if same_color_space(source_color, target_color) {
            None
        } else {
            Some(ColorTransform::new(source_color, target_color)?)
        };
        Some(Self {
            source,
            target,
            color,
            unpremultiply: unpremultiply_table(),
        })
    }

    pub(crate) fn copies_bytes(&self) -> bool {
        self.source == self.target && self.color.is_none() && !self.source.opaque
    }

    pub(crate) fn convert(&self, source: &[u8], target: &mut [u8]) {
        if self.copies_bytes() {
            target.copy_from_slice(source);
            return;
        }
        for (from, to) in source.as_chunks::<4>().0.iter().zip(target.as_chunks_mut::<4>().0) {
            *to = self.byte_pixel(*from);
        }
    }

    fn byte_pixel(&self, source: [u8; 4]) -> [u8; 4] {
        if self.color.is_some() {
            return self
                .float_pixel(source, true)
                .map(|value| (value * 255.0).round_ties_even() as u8);
        }
        let source_alpha = self.source.alpha();
        let target_alpha = self.target.alpha();
        let [first, green, third, stored_alpha] = source;
        let alpha = if source_alpha == PixelAlpha::Opaque {
            255
        } else {
            stored_alpha
        };
        let rgb = [first, green, third];
        let mut rgb = if source_alpha == PixelAlpha::Premultiplied && target_alpha != PixelAlpha::Premultiplied {
            let quotients = &self.unpremultiply[usize::from(alpha)];
            rgb.map(|channel| quotients[usize::from(channel)])
        } else if source_alpha == PixelAlpha::Straight && target_alpha == PixelAlpha::Premultiplied {
            rgb.map(|channel| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8)
        } else {
            rgb
        };
        if self.source.rgba != self.target.rgba {
            rgb.swap(0, 2);
        }
        [
            rgb[0],
            rgb[1],
            rgb[2],
            if target_alpha == PixelAlpha::Opaque { 255 } else { alpha },
        ]
    }

    fn float_pixel(&self, source: [u8; 4], clamp_to_gamut: bool) -> [f64; 4] {
        self.convert_float(source.map(|byte| f64::from(byte) / 255.0), clamp_to_gamut)
    }

    fn convert_float(&self, [first, green, third, stored_alpha]: [f64; 4], clamp_to_gamut: bool) -> [f64; 4] {
        let source_alpha = self.source.alpha();
        let target_alpha = self.target.alpha();
        let alpha = if source_alpha == PixelAlpha::Opaque {
            1.0
        } else {
            stored_alpha
        };
        let rgb = if self.source.rgba {
            [first, green, third]
        } else {
            [third, green, first]
        };
        let mut rgb = if source_alpha == PixelAlpha::Premultiplied
            && (self.color.is_some() || target_alpha != PixelAlpha::Premultiplied)
        {
            rgb.map(|channel| if alpha > 0.0 { (channel / alpha).min(1.0) } else { 0.0 })
        } else {
            rgb
        };
        if let Some(color) = &self.color {
            rgb = color.map(rgb, clamp_to_gamut);
        }
        if target_alpha == PixelAlpha::Premultiplied
            && (source_alpha != PixelAlpha::Premultiplied || self.color.is_some())
        {
            rgb = rgb.map(|channel| channel * alpha);
        }
        if !self.target.rgba {
            rgb.swap(0, 2);
        }
        [
            rgb[0],
            rgb[1],
            rgb[2],
            if target_alpha == PixelAlpha::Opaque { 1.0 } else { alpha },
        ]
    }
}

struct ColorTransform<'a> {
    matrix: [[f64; 3]; 3],
    source_transfer: &'a TransferFunction,
    target_curve: ParametricCurve,
    hlg_weights: [f64; 3],
}

impl<'a> ColorTransform<'a> {
    fn new(source: &'a ColorSpace, target: &ColorSpace) -> Option<Self> {
        let (source, source_transfer) = color_parts(source);
        let (target, target_transfer) = color_parts(target);
        let TransferFunction::Parametric(target_curve) = *target_transfer else {
            return None;
        };
        if target_curve.a <= 0.0 || target_curve.g <= 0.0 || (target_curve.d > 0.0 && target_curve.c <= 0.0) {
            return None;
        }
        let hlg_weights = if matches!(source_transfer, TransferFunction::Hlg { .. }) {
            let to_rec2020 = invert3(&super::cicp::primaries_to_xyz_d50(9)?)?;
            let weights = [0.2627, 0.6780, 0.0593];
            let xyz_weights =
                [0, 1, 2].map(|column| (0..3).map(|row| weights[row] * to_rec2020[row][column]).sum::<f64>());
            [0, 1, 2].map(|column| (0..3).map(|row| xyz_weights[row] * source[row][column]).sum())
        } else {
            [0.0; 3]
        };
        let inverse = invert3(&target)?;
        let matrix = std::array::from_fn(|row| {
            std::array::from_fn(|column| (0..3).map(|k| inverse[row][k] * source[k][column]).sum())
        });
        Some(Self {
            matrix,
            source_transfer,
            target_curve,
            hlg_weights,
        })
    }

    fn map(&self, rgb: [f64; 3], clamp_to_gamut: bool) -> [f64; 3] {
        let linear = match self.source_transfer {
            TransferFunction::Parametric(curve) => rgb.map(|channel| decode(channel, *curve)),
            TransferFunction::Table(tables) => std::array::from_fn(|i| {
                let table = &tables[i];
                let last = table.len() - 1;
                let index = rgb[i].clamp(0.0, 1.0) * last as f64;
                let left = index as usize;
                f64::from(table[left]) * (1.0 - index.fract()) + f64::from(table[(left + 1).min(last)]) * index.fract()
            }),
            TransferFunction::Pq { white } => rgb.map(|channel| {
                let signal = ak::math::pow(channel, 32.0 / 2523.0);
                10000.0 / f64::from(*white)
                    * ak::math::pow(
                        ((signal - 3424.0 / 4096.0).max(0.0)) / (2413.0 / 128.0 - 2392.0 / 128.0 * signal),
                        16384.0 / 2610.0,
                    )
            }),
            TransferFunction::Hlg {
                white,
                peak,
                system_gamma,
            } => {
                let a = 0.17883277f64;
                let b = 1.0 - 4.0 * a;
                let c = 0.5 - a * ak::math::log(4.0 * a);
                let scene = rgb.map(|value| {
                    if value <= 0.5 {
                        value * value / 3.0
                    } else {
                        (ak::math::exp((value - c) / a) + b) / 12.0
                    }
                });
                let luminance = self
                    .hlg_weights
                    .iter()
                    .zip(scene)
                    .map(|(weight, channel)| weight * channel)
                    .sum::<f64>();
                let scale = ak::math::pow(luminance.max(0.0), f64::from(*system_gamma) - 1.0) * f64::from(*peak)
                    / f64::from(*white);
                scene.map(|value| value * scale)
            }
        };
        self.matrix.map(|row| {
            let value = row
                .into_iter()
                .zip(linear)
                .map(|(coefficient, channel)| coefficient * channel)
                .sum::<f64>();
            if clamp_to_gamut {
                encode(value.clamp(0.0, 1.0), self.target_curve).clamp(0.0, 1.0)
            } else {
                encode(value.abs(), self.target_curve).copysign(value)
            }
        })
    }
}

fn color_parts(color: &ColorSpace) -> ([[f64; 3]; 3], &TransferFunction) {
    static SRGB: TransferFunction = TransferFunction::Parametric(ParametricCurve::SRGB);
    match color {
        ColorSpace::Srgb => (srgb_to_xyz_d50(), &SRGB),
        ColorSpace::Rgb { to_xyz_d50, transfer } => (to_xyz_d50.map(|row| row.map(f64::from)), transfer),
    }
}

fn parameters(curve: ParametricCurve) -> [f64; 7] {
    [curve.g, curve.a, curve.b, curve.c, curve.d, curve.e, curve.f].map(f64::from)
}

fn decode(value: f64, curve: ParametricCurve) -> f64 {
    let [g, a, b, c, d, e, f] = parameters(curve);
    if value < d {
        c * value + f
    } else {
        ak::math::pow(a * value + b, g) + e
    }
}

fn encode(value: f64, curve: ParametricCurve) -> f64 {
    let [g, a, b, c, d, e, f] = parameters(curve);
    if d > 0.0 && value < c * d + f {
        (value - f) / c
    } else {
        (ak::math::pow((value - e).max(0.0), 1.0 / g) - b) / a
    }
}

fn export_byte_count(format: ExportFormat) -> usize {
    match format {
        ExportFormat::Luminance8 | ExportFormat::Alpha8 | ExportFormat::Red8 => 1,
        ExportFormat::LuminanceAlpha88
        | ExportFormat::RG88
        | ExportFormat::RGB565
        | ExportFormat::RGBA5551
        | ExportFormat::RGBA4444
        | ExportFormat::Luminance16F
        | ExportFormat::Alpha16F
        | ExportFormat::Red16F => 2,
        ExportFormat::RGB888 => 3,
        ExportFormat::RGBA8888
        | ExportFormat::Luminance32F
        | ExportFormat::Alpha32F
        | ExportFormat::Red32F
        | ExportFormat::LuminanceAlpha16F
        | ExportFormat::RG16F => 4,
        ExportFormat::RGB16F => 6,
        ExportFormat::LuminanceAlpha32F | ExportFormat::RG32F | ExportFormat::RGBA16F => 8,
        ExportFormat::RGB32F => 12,
        ExportFormat::RGBA32F => 16,
    }
}

fn float_channels(format: ExportFormat) -> Option<&'static [usize]> {
    Some(match format {
        ExportFormat::Luminance32F | ExportFormat::Red32F | ExportFormat::Luminance16F | ExportFormat::Red16F => &[0],
        ExportFormat::Alpha32F | ExportFormat::Alpha16F => &[3],
        ExportFormat::LuminanceAlpha32F | ExportFormat::LuminanceAlpha16F => &[0, 3],
        ExportFormat::RG32F | ExportFormat::RG16F => &[0, 1],
        ExportFormat::RGB32F | ExportFormat::RGB16F => &[0, 1, 2],
        ExportFormat::RGBA32F | ExportFormat::RGBA16F => &[0, 1, 2, 3],
        _ => return None,
    })
}

fn pack_bytes(format: ExportFormat, [r, g, b, a]: [u8; 4], bytes: &mut [u8]) {
    match format {
        ExportFormat::Luminance8 | ExportFormat::Red8 => bytes[0] = r,
        ExportFormat::Alpha8 => bytes[0] = a,
        ExportFormat::LuminanceAlpha88 => bytes.copy_from_slice(&[r, a]),
        ExportFormat::RG88 => bytes.copy_from_slice(&[r, g]),
        ExportFormat::RGBA5551 => {
            let pack = u16::from(r >> 3) << 11 | u16::from(g >> 3) << 6 | u16::from(b >> 3) << 1 | u16::from(a >> 7);
            bytes.copy_from_slice(&pack.to_ne_bytes());
        }
        ExportFormat::RGB888 => bytes.copy_from_slice(&[r, g, b]),
        ExportFormat::RGBA8888 => bytes.copy_from_slice(&[r, g, b, a]),
        _ => unreachable!("this format quantizes the converted channels directly"),
    }
}

fn pack_quantized([r, g, b, a]: [f64; 4], format: ExportFormat) -> u16 {
    let quantize = |value: f64, highest: u16| (value * f64::from(highest)).round_ties_even() as u16;
    if format == ExportFormat::RGB565 {
        quantize(r, 31) << 11 | quantize(g, 63) << 5 | quantize(b, 31)
    } else {
        quantize(r, 15) << 12 | quantize(g, 15) << 8 | quantize(b, 15) << 4 | quantize(a, 15)
    }
}

#[repr(C)]
pub struct FfiPixelRows<'a> {
    pub bytes: ak::Span<'a, u8>,
    pub stride: usize,
    pub size: libgfx_rust::IntSize,
    pub layout: PixelLayout,
    pub color_space: crate::raster_host::FfiColorSpace,
}

#[repr(C)]
pub struct FfiPixelExport {
    pub crop: libgfx_rust::IntRect,
    pub size: libgfx_rust::IntSize,
    pub format: ExportFormat,
    pub flip_y: bool,
    pub premultiply: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_export_bitmap_pixels(
    source: &FfiPixelRows<'_>,
    request: &FfiPixelExport,
    output: ak::SpanMut<'_, u8>,
) -> bool {
    export_bitmap_pixels(source, request, output.into_slice()).is_some()
}

fn export_bitmap_pixels(source: &FfiPixelRows<'_>, request: &FfiPixelExport, output: &mut [u8]) -> Option<()> {
    let (width, height) = (
        usize::try_from(request.size.width).ok()?,
        usize::try_from(request.size.height).ok()?,
    );
    if width == 0 || height == 0 {
        return output.is_empty().then_some(());
    }
    let source_bytes = source.bytes.as_slice();
    let bounds = libgfx_rust::IntRect::new(0, 0, source.size.width, source.size.height);
    let crop = request.crop.intersected(bounds);
    let bytes_per_pixel = export_byte_count(request.format);
    let pitch = width.checked_mul(bytes_per_pixel)?;
    if crop.is_empty()
        || crop != request.crop
        || output.len() != pitch.checked_mul(height)?
        || !rows_fit(
            source_bytes.len(),
            source.stride,
            (bounds.width as usize).checked_mul(4)?,
            bounds.height as usize,
        )
    {
        return None;
    }
    let color_space = crate::color_spaces::resolve_color_space(&source.color_space, true)?;
    let target_layout = PixelLayout {
        rgba: true,
        unpremultiplied: !request.premultiply && request.format != ExportFormat::RGB565,
        opaque: false,
    };
    let converter = RowConverter::new(source.layout, &color_space, target_layout, &ColorSpace::Srgb)?;
    // A sample on a texel boundary belongs to the lower index.
    let nearest = |index: usize, from: i32, to: usize| {
        let twice_center = (index as u64 * 2 + 1) * from as u64;
        ((twice_center - 1) / (to as u64 * 2)) as usize
    };
    let copies_rows = matches!(request.format, ExportFormat::RGBA8888) && width == crop.width as usize;
    let columns: Vec<usize> = if copies_rows {
        Vec::new()
    } else {
        (0..width).map(|x| nearest(x, crop.width, width) * 4).collect()
    };
    let float_channels = float_channels(request.format);
    for (row, output) in output.chunks_exact_mut(pitch).enumerate() {
        let sample_row = if request.flip_y { height - row - 1 } else { row };
        let y = crop.y as usize + nearest(sample_row, crop.height, height);
        let x = crop.x as usize * 4;
        let offset = y * source.stride + x;
        let row = &source_bytes[offset..offset + crop.width as usize * 4];
        if copies_rows {
            converter.convert(row, output);
            continue;
        }
        for (&start, pixel) in columns.iter().zip(output.chunks_exact_mut(bytes_per_pixel)) {
            let source = row[start..start + 4].try_into().ok()?;
            if let Some(channels) = float_channels {
                let float = converter.float_pixel(source, false);
                let bytes_per_channel = bytes_per_pixel / channels.len();
                for (&channel, bytes) in channels.iter().zip(pixel.chunks_exact_mut(bytes_per_channel)) {
                    let value = float[channel] as f32;
                    if bytes_per_channel == 2 {
                        bytes.copy_from_slice(&half::f16::from_f32(value).to_bits().to_ne_bytes());
                    } else {
                        bytes.copy_from_slice(&value.to_ne_bytes());
                    }
                }
            } else if matches!(request.format, ExportFormat::RGB565 | ExportFormat::RGBA4444) {
                pixel.copy_from_slice(
                    &pack_quantized(converter.float_pixel(source, true), request.format).to_ne_bytes(),
                );
            } else {
                pack_bytes(request.format, converter.byte_pixel(source), pixel);
            }
        }
    }
    Some(())
}
