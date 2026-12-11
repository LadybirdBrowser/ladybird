/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pass converts video planes into a texture that draws read as an opaque image. The uploads into the pooled
//! textures and the pass go into the pending frame in order.

use crate::frame;
use crate::geometry;
use crate::gpu;
use crate::source_color::{self, ColorSpace, ParametricCurve, TransferFunction};
use ak::math::exp2;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct VideoFrame<'a> {
    pub width: u32,
    pub height: u32,
    /// The bits of each sample, from 8 to 16. A sample of more than 8 bits takes two bytes in native byte order.
    pub bit_depth: u32,
    /// A chroma plane is (luma size + 1) / 2 samples along a subsampled axis.
    pub subsampling_x: bool,
    pub subsampling_y: bool,
    pub chroma_siting: ChromaSiting,
    pub planes: VideoPlanes<'a>,
    pub matrix: YuvMatrix,
    /// At 8 bits, limited range is 16 to 235 for luma and 16 to 240 for chroma. More bits scale these limits by 2^(bit depth - 8).
    pub full_range: bool,
    /// The color space of the R'G'B' values. Draws convert it to sRGB, unless the frame has a tone map.
    pub color_space: &'a ColorSpace,
    pub tone_map: Option<ToneMap>,
}

impl VideoFrame<'_> {
    pub fn has_valid_planes(&self) -> bool {
        plane_layout(self).is_ok()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum VideoPlanes<'a> {
    /// A plane of Y, of U and of V. Samples of more than 8 bits are in the low bits of their two bytes.
    Planar { y: Plane<'a>, u: Plane<'a>, v: Plane<'a> },
    /// Samples of more than 8 bits are in the high bits of their two bytes.
    Biplanar { y: Plane<'a>, uv: Plane<'a> },
    /// Each byte of a sample is a channel: `R8Unorm` for Y and `Rg8Unorm` for U and V with samples of 8 bits, else `Rg8Unorm` and
    /// `Rgba8Unorm`. Each texture has the size of its plane and `TEXTURE_BINDING`.
    BiplanarTextures {
        y: &'a wgpu::Texture,
        uv: &'a wgpu::Texture,
    },
}

/// The samples of a plane: row r starts at `data[r * stride]`.
#[derive(Clone, Copy, Debug)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromaPosition {
    /// On the first of the two luma samples.
    CoSited,
    /// Halfway between the two luma samples.
    Centered,
}

/// Where the chroma samples of a frame lie, along x and along y. An axis without subsampling has its chroma samples on
/// the luma samples, whatever its position says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChromaSiting {
    pub x: ChromaPosition,
    pub y: ChromaPosition,
}

impl ChromaSiting {
    /// Chroma420SampleLocType 0 of ITU-T H.273, section 8.7: co-sited along x and centered along y.
    pub const VIDEO: Self = Self {
        x: ChromaPosition::CoSited,
        y: ChromaPosition::Centered,
    };
}

impl Default for ChromaSiting {
    fn default() -> Self {
        Self::VIDEO
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum YuvMatrix {
    Coefficients {
        kr: f32,
        kb: f32,
    },
    /// MatrixCoefficients 0 holds G, B and R. Full range takes the top 8 bits. Limited range clamps and scales with rounding.
    Identity,
}

/// The light of the brightest channel of a pixel in the BT.2020 primaries sets one gain for all channels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToneMap {
    /// log2 of the luminance of the peak of the content over that of its reference white, the light that the transfer
    /// function of the frame maps to 1. At 0 or less, the light passes as it is.
    pub headroom: f32,
    /// The curve from encoded values to linear light, which encodes the mapped light. The result counts as sRGB.
    pub encoding: ParametricCurve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameError {
    Invalid,
    TooLarge,
}

const MAX_FREE_SETS: usize = 2;

/// The texels of the parameters of a pass, see video.wgsl.
const PARAMETER_TEXELS: usize = 20;
/// The first texel of the data of the conversion of the color space to linear BT.2020, for a tone map.
const CONVERSION_TEXEL: usize = 8;
const SAMPLE_TEXEL: usize = 14;
const LUMA_TEXEL: usize = 15;
const RED_TEXEL: usize = 16;
const GREEN_TEXEL: usize = 17;
const BLUE_TEXEL: usize = 18;
const CHROMA_SIZE_TEXEL: usize = 19;

type Parameters = [[f32; 4]; PARAMETER_TEXELS];

// The flags of a pass, as in video.wgsl.
const BIPLANAR: u32 = 1;
const IDENTITY: u32 = 1 << 1;
const FULL_RANGE: u32 = 1 << 2;
const TONE_MAP: u32 = 1 << 3;
const ROLL_OFF: u32 = 1 << 4;
const WIDE: u32 = 1 << 5;

const _: () = {
    let limits = wgpu::Limits::downlevel_webgl2_defaults();
    assert!(3 <= limits.max_sampled_textures_per_shader_stage);
    assert!(1 <= limits.max_samplers_per_shader_stage);
    assert!(1 <= limits.max_uniform_buffers_per_shader_stage);
    assert!(1 <= limits.max_bind_groups);
    assert!((PARAMETER_TEXELS * 16) as u64 <= limits.max_uniform_buffer_binding_size);
    assert!(CONVERSION_TEXEL + source_color::CONVERSION_TEXELS <= SAMPLE_TEXEL);
    assert!(CHROMA_SIZE_TEXEL < PARAMETER_TEXELS);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlaneLayout {
    biplanar: bool,
    wide: bool,
    luma: (u32, u32),
    chroma: (u32, u32),
}

impl PlaneLayout {
    fn sample_bytes(self) -> usize {
        if self.wide { 2 } else { 1 }
    }
}

pub(crate) enum Upload<'f> {
    Plane(wgpu::Texture, Plane<'f>),
    Parameters(wgpu::Buffer, Box<Parameters>),
}

pub(crate) struct PlaneSet {
    layout: PlaneLayout,
    planes: Vec<wgpu::Texture>,
    parameters: wgpu::Buffer,
    written: Option<Box<Parameters>>,
    bind_group: wgpu::BindGroup,
    /// The set binds textures of the caller for one pass. Only its buffer of the parameters goes back to the pool.
    of_caller: bool,
}

impl PlaneSet {
    fn bytes(&self) -> u64 {
        self.planes
            .iter()
            .map(|texture| {
                let texel = texture.format().block_copy_size(None).unwrap_or(1);
                u64::from(texture.width()) * u64::from(texture.height()) * u64::from(texel)
            })
            .sum::<u64>()
            + self.parameters.size()
    }
}

pub(crate) struct VideoConverter {
    bind_group_layout: wgpu::BindGroupLayout,
    /// Nearest, with clamped edges: the gathers read the samples at the edge of a plane past it.
    sampler: wgpu::Sampler,
    free: Vec<PlaneSet>,
    free_parameters: Vec<(PlaneLayout, wgpu::Buffer, Box<Parameters>)>,
    used_at: Instant,
}

pub(crate) fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    gpu::bind_group_layout(
        device,
        "compositor_renderer video planes",
        &[
            gpu::texture_entry(0, false),
            gpu::texture_entry(1, false),
            gpu::texture_entry(2, false),
            gpu::sampler_entry(3, wgpu::SamplerBindingType::NonFiltering),
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new((PARAMETER_TEXELS * 16) as u64),
                },
                count: None,
            },
        ],
    )
}

impl VideoConverter {
    /// `bind_group_layout` is that of `bind_group_layout()`.
    pub(crate) fn new(device: &wgpu::Device, bind_group_layout: &wgpu::BindGroupLayout) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("compositor_renderer video planes"),
            ..Default::default()
        });
        Self {
            bind_group_layout: bind_group_layout.clone(),
            sampler,
            free: Vec::new(),
            free_parameters: Vec::new(),
            used_at: Instant::now(),
        }
    }

    /// The caller checks the frame with `output_conversion()` first.
    pub(crate) fn take_set<'f>(
        &mut self,
        device: &wgpu::Device,
        frame: &VideoFrame<'f>,
        origin: [u32; 2],
    ) -> Result<(PlaneSet, Vec<Upload<'f>>), FrameError> {
        let layout = plane_layout(frame)?;
        let parameters = parameters(frame, layout, origin)?;
        self.used_at = Instant::now();
        let mut set = match frame.planes {
            VideoPlanes::BiplanarTextures { y, uv } => self.create_set_of_caller(device, layout, [y, uv]),
            _ => match self.free.iter().position(|set| set.layout == layout) {
                Some(index) => self.free.remove(index),
                None => self.create_set(device, layout),
            },
        };
        let planes = match &frame.planes {
            VideoPlanes::Planar { y, u, v } => [Some(*y), Some(*u), Some(*v)],
            VideoPlanes::Biplanar { y, uv } => [Some(*y), Some(*uv), None],
            VideoPlanes::BiplanarTextures { .. } => [None, None, None],
        };
        let mut uploads: Vec<Upload<'f>> = set
            .planes
            .iter()
            .zip(planes.into_iter().flatten())
            .map(|(texture, plane)| Upload::Plane(texture.clone(), plane))
            .collect();
        if set.written.as_deref() != Some(&parameters) {
            let parameters = Box::new(parameters);
            uploads.push(Upload::Parameters(set.parameters.clone(), parameters.clone()));
            set.written = Some(parameters);
        }
        Ok((set, uploads))
    }

    /// Records conversion into `target` after the uploads into the planes.
    pub(crate) fn record_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        set: PlaneSet,
        target: &wgpu::TextureView,
    ) {
        {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
            let mut pass = frame::begin_render_pass(encoder, "compositor_renderer video", target, clear, false);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &set.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        // wgpu keeps the textures of the caller until the GPU is done with the pass, and lets go of them after.
        if set.of_caller {
            if let Some(written) = set.written {
                self.free_parameters.push((set.layout, set.parameters, written));
                if self.free_parameters.len() > MAX_FREE_SETS {
                    self.free_parameters.remove(0);
                }
            }
            return;
        }
        // The uploads and the pass of the next frame that takes these textures come after this pass in the frame.
        self.free.push(set);
        if self.free.len() > MAX_FREE_SETS {
            self.free.remove(0);
        }
    }

    fn create_set(&self, device: &wgpu::Device, layout: PlaneLayout) -> PlaneSet {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let create = |label, size, format| gpu::texture(device, label, size, format, usage);
        let (single, double) = plane_formats(layout.wide);
        let mut planes = vec![create("compositor_renderer video luma", layout.luma, single)];
        if layout.biplanar {
            planes.push(create("compositor_renderer video chroma", layout.chroma, double));
        } else {
            planes.push(create("compositor_renderer video chroma", layout.chroma, single));
            planes.push(create("compositor_renderer video chroma", layout.chroma, single));
        }
        let parameters = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor_renderer video parameters"),
            size: (PARAMETER_TEXELS * 16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.bind_group(device, &planes, &parameters);
        PlaneSet {
            layout,
            planes,
            parameters,
            written: None,
            bind_group,
            of_caller: false,
        }
    }

    fn create_set_of_caller(
        &mut self,
        device: &wgpu::Device,
        layout: PlaneLayout,
        planes: [&wgpu::Texture; 2],
    ) -> PlaneSet {
        let (buffer, written) = match self.free_parameters.iter().position(|(free, ..)| *free == layout) {
            Some(index) => {
                let (_, buffer, written) = self.free_parameters.remove(index);
                (buffer, Some(written))
            }
            None => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("compositor_renderer video parameters"),
                    size: (PARAMETER_TEXELS * 16) as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                (buffer, None)
            }
        };
        let bind_group = self.bind_group(device, &planes.map(Clone::clone), &buffer);
        PlaneSet {
            layout,
            planes: Vec::new(),
            parameters: buffer,
            written,
            bind_group,
            of_caller: true,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        planes: &[wgpu::Texture],
        parameters: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        let views: Vec<wgpu::TextureView> = planes
            .iter()
            .map(|texture| texture.create_view(&wgpu::TextureViewDescriptor::default()))
            .collect();
        // A frame of two planes reads its second plane at the binding of the third as well.
        let view = |binding: usize| wgpu::BindingResource::TextureView(&views[binding.min(views.len() - 1)]);
        let resources = [
            (0, view(0)),
            (1, view(1)),
            (2, view(2)),
            (3, wgpu::BindingResource::Sampler(&self.sampler)),
            (4, parameters.as_entire_binding()),
        ];
        gpu::bind_group(
            device,
            "compositor_renderer video planes",
            &self.bind_group_layout,
            &resources,
        )
    }

    pub(crate) fn pool_bytes(&self) -> u64 {
        self.free.iter().map(PlaneSet::bytes).sum::<u64>()
            + self
                .free_parameters
                .iter()
                .map(|(_, buffer, _)| buffer.size())
                .sum::<u64>()
    }

    pub(crate) fn trim(&mut self) {
        self.free.clear();
        self.free_parameters.clear();
    }

    pub(crate) fn drop_idle(&mut self, keep: Duration) {
        if self.used_at.elapsed() >= keep {
            self.trim();
        }
    }
}

/// The data of the conversion of the texels that the pass writes to sRGB, which draws apply: that of the color space of
/// the frame, or None for a frame in sRGB or with a tone map, whose pass writes sRGB.
pub(crate) fn output_conversion(
    frame: &VideoFrame<'_>,
    [x, y]: [u32; 2],
    [width, height]: [u32; 2],
    max_side: u32,
) -> Result<Option<Vec<[f32; 4]>>, FrameError> {
    plane_layout(frame)?;
    if width.max(height) > max_side
        || (!matches!(frame.planes, VideoPlanes::BiplanarTextures { .. }) && frame.width.max(frame.height) > max_side)
    {
        return Err(FrameError::TooLarge);
    }
    if width == 0
        || height == 0
        || x.checked_add(width).is_none_or(|right| right > frame.width)
        || y.checked_add(height).is_none_or(|bottom| bottom > frame.height)
    {
        return Err(FrameError::Invalid);
    }
    if frame.tone_map.is_some() {
        return Ok(None);
    }
    source_color::conversion_to_srgb(frame.color_space).map_err(|_| FrameError::Invalid)
}

fn plane_layout(frame: &VideoFrame<'_>) -> Result<PlaneLayout, FrameError> {
    if frame.width == 0 || frame.height == 0 || !(8..=16).contains(&frame.bit_depth) {
        return Err(FrameError::Invalid);
    }
    let subsampled = |size: u32, subsampled: bool| (size + u32::from(subsampled)) >> u32::from(subsampled);
    let layout = PlaneLayout {
        biplanar: !matches!(frame.planes, VideoPlanes::Planar { .. }),
        wide: frame.bit_depth > 8,
        luma: (frame.width, frame.height),
        chroma: (
            subsampled(frame.width, frame.subsampling_x),
            subsampled(frame.height, frame.subsampling_y),
        ),
    };
    let sample = layout.sample_bytes();
    let fits = |plane: &Plane<'_>, (width, height): (u32, u32), samples_per_texel: usize| {
        let row = width as usize * samples_per_texel * sample;
        plane.stride >= row
            && u32::try_from(plane.stride).is_ok()
            && plane
                .stride
                .checked_mul(height as usize - 1)
                .and_then(|rows| rows.checked_add(row))
                .is_some_and(|needed| plane.data.len() >= needed)
    };
    let all_fit = match &frame.planes {
        VideoPlanes::Planar { y, u, v } => {
            fits(y, layout.luma, 1) && fits(u, layout.chroma, 1) && fits(v, layout.chroma, 1)
        }
        VideoPlanes::Biplanar { y, uv } => fits(y, layout.luma, 1) && fits(uv, layout.chroma, 2),
        VideoPlanes::BiplanarTextures { y, uv } => {
            let (single, double) = plane_formats(layout.wide);
            let holds = |texture: &wgpu::Texture, format, (width, height)| {
                texture.format() == format
                    && (texture.width(), texture.height()) == (width, height)
                    && texture.dimension() == wgpu::TextureDimension::D2
                    && texture.sample_count() == 1
                    && texture.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
            };
            holds(y, single, layout.luma) && holds(uv, double, layout.chroma)
        }
    };
    if !all_fit {
        return Err(FrameError::Invalid);
    }
    Ok(layout)
}

/// The formats of the textures of a plane of one sample per texel and of a plane of U and V: the bytes of a sample are
/// the channels of a texel.
fn plane_formats(wide: bool) -> (wgpu::TextureFormat, wgpu::TextureFormat) {
    if wide {
        (wgpu::TextureFormat::Rg8Unorm, wgpu::TextureFormat::Rgba8Unorm)
    } else {
        (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
    }
}

/// The texels of the parameters of the pass, see video.wgsl.
fn parameters(frame: &VideoFrame<'_>, layout: PlaneLayout, origin: [u32; 2]) -> Result<Parameters, FrameError> {
    let mut flags = 0;
    if layout.biplanar {
        flags |= BIPLANAR;
    }
    if layout.wide {
        flags |= WIDE;
    }
    let (kr, kb) = match frame.matrix {
        YuvMatrix::Coefficients { kr, kb } => (kr, kb),
        YuvMatrix::Identity => {
            flags |= IDENTITY;
            (0.0, 0.0)
        }
    };
    if !(kr.is_finite() && kb.is_finite() && kr + kb < 1.0) {
        return Err(FrameError::Invalid);
    }
    if frame.full_range {
        flags |= FULL_RANGE;
    }
    let mut texels = [[0.0; 4]; PARAMETER_TEXELS];
    if let Some(tone_map) = frame.tone_map {
        flags |= TONE_MAP;
        let ColorSpace::Rgb { to_xyz_d50, transfer } = frame.color_space else {
            return Err(FrameError::Invalid);
        };
        // A tone map has room for only the six fixed conversion texels.
        if matches!(transfer, TransferFunction::Table(_)) {
            return Err(FrameError::Invalid);
        }
        let to_rec2020 = source_color::conversion_texels(to_xyz_d50, transfer, &source_color::rec2020_to_xyz_d50())
            .ok_or(FrameError::Invalid)?;
        texels[CONVERSION_TEXEL..CONVERSION_TEXEL + to_rec2020.len()].copy_from_slice(&to_rec2020);
        if let Some(curve) = roll_off(tone_map.headroom) {
            flags |= ROLL_OFF;
            texels[2] = curve;
        }
        let rec2020_to_srgb = geometry::invert(&source_color::srgb_to_xyz_d50())
            .map(|inverse| geometry::multiply(&inverse, &source_color::rec2020_to_xyz_d50()))
            .ok_or(FrameError::Invalid)?;
        for (row, values) in rec2020_to_srgb.iter().enumerate() {
            texels[3 + row] = [values[0] as f32, values[1] as f32, values[2] as f32, 0.0];
        }
        let encoding = tone_map.encoding.inverse().ok_or(FrameError::Invalid)?;
        texels[6] = [encoding.g, encoding.a, encoding.b, encoding.c];
        texels[7] = [encoding.d, encoding.e, encoding.f, 0.0];
    }
    texels[0] = [flags as f32, frame.bit_depth as f32, origin[0] as f32, origin[1] as f32];
    // Along a subsampled axis, chroma sample i lies at luma sample 2i, or halfway to the next, and texel centers are at i + 0.5.
    let placement = |subsampled: bool, position: ChromaPosition| match (subsampled, position) {
        (false, _) => (1.0, 0.0),
        (true, ChromaPosition::Centered) => (0.5, 0.0),
        (true, ChromaPosition::CoSited) => (0.5, 0.25),
    };
    let (scale_x, bias_x) = placement(frame.subsampling_x, frame.chroma_siting.x);
    let (scale_y, bias_y) = placement(frame.subsampling_y, frame.chroma_siting.y);
    texels[1] = [scale_x, scale_y, bias_x, bias_y];
    texels[CHROMA_SIZE_TEXEL] = [1.0 / layout.chroma.0 as f32, 1.0 / layout.chroma.1 as f32, 0.0, 0.0];
    // A normalized channel holds byte / 255. Samples of two bytes are in native byte order, and those of a plane of U
    // and V in the high bits of their two bytes.
    let shift = if layout.biplanar && layout.wide {
        16 - frame.bit_depth
    } else {
        0
    };
    let divisor = f64::from(1u32 << shift);
    let (low, high) = if !layout.wide {
        (255.0, 0.0)
    } else if cfg!(target_endian = "little") {
        (255.0 / divisor, 255.0 * 256.0 / divisor)
    } else {
        (255.0 * 256.0 / divisor, 255.0 / divisor)
    };
    texels[SAMPLE_TEXEL] = [low as f32, high as f32, 0.0, 0.0];
    // Limited-range luma below black counts as black (ITU-T H.273, equations 23 to 31).
    let scale = f64::from(1u32 << (frame.bit_depth - 8));
    let maximum = f64::from((1u32 << frame.bit_depth) - 1);
    let (luma_scale, luma_offset, chroma_span) = if frame.full_range {
        (1.0 / maximum, 0.0, maximum)
    } else {
        (1.0 / (219.0 * scale), -16.0 / 219.0, 224.0 * scale)
    };
    texels[LUMA_TEXEL] = [luma_scale as f32, luma_offset as f32, 0.0, 0.0];
    let (kr, kb) = (f64::from(kr), f64::from(kb));
    let middle = 128.0 * scale;
    let to_red = 2.0 * (1.0 - kr) / chroma_span;
    let to_blue = 2.0 * (1.0 - kb) / chroma_span;
    let green_of_red = -kr * to_red / (1.0 - kr - kb);
    let green_of_blue = -kb * to_blue / (1.0 - kr - kb);
    let row = |cb: f64, cr: f64| [cb as f32, cr as f32, (-(cb + cr) * middle) as f32, 0.0];
    texels[RED_TEXEL] = row(0.0, to_red);
    texels[GREEN_TEXEL] = row(green_of_blue, green_of_red);
    texels[BLUE_TEXEL] = row(to_blue, 0.0);
    Ok(texels)
}

/// The headroom of the content, and the slope at its peak of the curve that maps its light into SDR, times the peak.
const PEAK_SLOPES: [(f64, f64); 9] = [
    (0.0, 0.135),
    (1.0, 0.186),
    (2.0, 0.242),
    (2.3, 0.262),
    (3.0, 0.216),
    (4.0, 0.176),
    (5.0, 0.128),
    (6.0, 0.032),
    (7.0, 0.0),
];

/// The endpoint tangents determine the control point of the quadratic Bézier curve from (1, gain) to (peak, 1).
fn roll_off(headroom: f32) -> Option<[f32; 4]> {
    let headroom = f64::from(headroom);
    if headroom.is_nan() || headroom <= 0.0 {
        return None;
    }
    let gain = (1.0 - headroom / 4.6).max(0.5);
    let peak = exp2(headroom.min(16.0));
    let slope_times_peak = PEAK_SLOPES
        .windows(2)
        .find(|pair| headroom <= pair[1].0)
        .map_or(0.0, |pair| {
            let ((h0, s0), (h1, s1)) = (pair[0], pair[1]);
            s0 + (s1 - s0) * (headroom - h0) / (h1 - h0)
        });
    let slope = slope_times_peak / peak;
    // The tangents meet where gain * x = 1 + slope * (x - peak).
    let mut control_x = (1.0 - slope * peak) / (gain - slope);
    if !(control_x > 1.0 && control_x < peak) {
        control_x = (1.0 + peak) / 2.0;
    }
    let control_y = (gain * control_x).min(1.0);
    Some([gain, peak, control_x, control_y].map(|value| value as f32))
}
