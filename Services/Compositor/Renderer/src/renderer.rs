/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::atlas::{Atlas, AtlasBytes, AtlasFormat, PageTexels};
use crate::blend::{self, DestinationReads, Output, Program, RareKey, Route, SourceOverAlpha};
use crate::blur::{
    self, BlurEdge, BlurFormat, BlurInstance, BlurPass, KERNEL_TEXTURE_WIDTH, KernelTable, MAX_KERNEL_TEXTURE_ROWS,
    PooledTexture, Shelves, TexturePool,
};
use crate::clip::{self, Clip, ClipElement, ClipMode, ClipShape, Mechanism, PlannedClip};
use crate::coverage::Coverage;
use crate::draw::{
    AlphaType, BackdropFilter, BackdropTexture, BlendMode, Color, Draw, FilteredTexture, IntRect, MaskPlacement, Paint,
    Rect, RoundedRect, RoundedRectRing, Shadow, TargetPart, Tiling, Transform,
};
use crate::filter::{self, FilterGraph, FilterInstance, FilterPass, FilterTextures, Geometry};
use crate::frame::{self, FrameCounters, PendingFrame};
use crate::gain_map::{ImageGainMap, SampledGainMap};
use crate::geometry::{self, Edges, edges_of, union};
use crate::gpu;
use crate::gradient::{Gradient, Prepared};
use crate::image::{self, ImageInstance, ImageVariant, SourceTexture};
use crate::instance::{self, Fitted, Instance, LocalOrigin, QuadInstance, QuadKind, Target};
use crate::mipmap::{self, ImageBindings, MipGenerator, MipJob, TextureState};
use crate::pipelines::{Key, Layouts, Pipelines};
use crate::shadow::{self, CacheRequest, JobShape, ShadowJob};
use crate::shadow_cache::{NewRegions, PageWrites, PlacementFailure, ShadowCache, ShadowCacheCounters};
use crate::source_color::{self, ColorSpace};
use crate::video::{self, VideoConverter, VideoFrame};
use bytemuck::Zeroable;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

mod canvas;
mod sampling;

/// The renderer does not use an sRGB format, so it blends the stored values as they are.
pub const TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// Premultiplied RGBA in extended sRGB. Alpha stays in [0, 1].
pub const EXTENDED_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn is_color_format(format: wgpu::TextureFormat) -> bool {
    matches!(format, TEXTURE_FORMAT | EXTENDED_TEXTURE_FORMAT)
}
const TARGET_USAGES: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);
const TARGET_TEXTURE_LABEL: &str = "compositor_renderer texture";

/// A small simple image can share a general batch to avoid changing pipelines.
const MIN_SIMPLE_STEP_PIXELS: f32 = 32768.0;

const INSTANCES_PER_BUFFER: usize = 4096;
const QUADS_PER_BUFFER: usize = 8192;
const IMAGES_PER_BUFFER: usize = 4096;

const FIRST_INSTANCE_ENTRIES: usize = 256;

/// A run of source-over quads can include changes of clip or scissor. Only a long run gets its own quad batch.
const LONG_QUAD_RUN: usize = 512;
const LONG_QUAD_RUN_ON_CPU: usize = 64;

/// A small source-over fill or quad can share the LCD pipeline, which blends it as source-over.
const LCD_JOIN_PIXELS: f32 = 16384.0;

/// A large opaque source-over fill replaces the pixels. A smaller fill keeps source-over so it can share the batch.
const MIN_REPLACING_FILL_PIXELS: f32 = 16384.0;

const MAX_CLIP_PAGES: usize = 4;
const MAX_CLIP_MASK_TEXELS: u64 = 16 << 20;

const CLIP_GROUP: u32 = 0;

/// Small targets on devices that need separate clear passes clear with a fill. A larger texture clears in the pass of its draws.
const MAX_FILLED_CLEAR_TEXELS: u64 = 1 << 17;

const MAX_KEPT_READBACK_BYTES: u64 = 32 << 20;

/// Frame data that no frame needed at more than a quarter of its size for this long is dropped.
const FRAME_DATA_KEEP_TIME: Duration = Duration::from_secs(2);
const KEPT_ARRAY_BYTES: u64 = 1 << 20;

/// The binding of the origin of the part of the target in group 0, see clip.wgsl, and its size: a vec4 of floats.
const ORIGIN_BINDING: u32 = 2 + MAX_CLIP_PAGES as u32;
const ORIGIN_SIZE: u64 = 16;
/// The bindings of the page of the cache of shadows in group 0, and of the sampler that filters it, see
/// primitives.wgsl.
const SHADOW_PAGE_BINDING: u32 = ORIGIN_BINDING + 1;
const SHADOW_SAMPLER_BINDING: u32 = ORIGIN_BINDING + 2;

/// The most nonzero origins in one frame. At 256 bytes per slot, 256 slots including (0, 0) take 64 KiB.
const MAX_ORIGINS: usize = 255;

/// At most four views per live texture use 160,000 of the 262,144 D3D12 views at this limit. Draw lists use the rest.
const MAX_LIVE_TEXTURES: u32 = 40_000;

const _: () = {
    let limits = wgpu::Limits::downlevel_webgl2_defaults();
    assert!(CLIP_GROUP < limits.max_bind_groups);
    assert!(3 + 3 + MAX_CLIP_PAGES as u32 <= limits.max_sampled_textures_per_shader_stage);
    assert!(4 <= limits.max_bind_groups);
};

/// A column of 4 bytes never crosses the end of a texture row. The width matches `quad_coverage.wgsl`.
const ALPHA_TEXTURE_WIDTH: u32 = 2048;
const FIRST_ALPHA_TEXTURE_ROWS: u32 = 64;
const MAX_ALPHA_TEXTURE_ROWS: u32 = 4096;
const MAX_ALPHA_TEXTURES: usize = 4;

/// The width is in texels of four 32-bit floats. Keep it in sync with the shaders that read it.
const GRADIENT_TEXTURE_WIDTH: u32 = 1024;
const FIRST_GRADIENT_TEXTURE_ROWS: u32 = 16;
const MAX_GRADIENT_TEXTURE_ROWS: u32 = 512;

const FIRST_KERNEL_TEXTURE_ROWS: u32 = 4;

const FIRST_BUFFER_SIZE: u64 = 4096;

// The texture of gradient data must fit the texture limits of every device.
const _: () = {
    let limits = wgpu::Limits::downlevel_webgl2_defaults();
    // A copy from a buffer into a texture needs rows of a multiple of 256 bytes, see `DataWriter::texel_rows()`.
    let row_alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    assert!((GRADIENT_TEXTURE_WIDTH as usize * size_of::<[f32; 4]>()).is_multiple_of(row_alignment));
    assert!((KERNEL_TEXTURE_WIDTH as usize * size_of::<[f32; 4]>()).is_multiple_of(row_alignment));
    assert!((ALPHA_TEXTURE_WIDTH as usize).is_multiple_of(row_alignment));
    assert!(MAX_KEPT_READBACK_BYTES <= limits.max_buffer_size);
    assert!(GRADIENT_TEXTURE_WIDTH.is_power_of_two());
    assert!(GRADIENT_TEXTURE_WIDTH <= limits.max_texture_dimension_2d);
    assert!(MAX_GRADIENT_TEXTURE_ROWS <= limits.max_texture_dimension_2d);
    // The flags hold a texel index plus 1 above `PAINT_SHIFT` and below the pattern bit, or above `CONVERSION_SHIFT` for images.
    assert!((GRADIENT_TEXTURE_WIDTH as u64 * MAX_GRADIENT_TEXTURE_ROWS as u64) < instance::PATTERN_PAINT as u64);
    assert!((GRADIENT_TEXTURE_WIDTH as u64 * MAX_GRADIENT_TEXTURE_ROWS as u64) < (1 << (32 - image::CONVERSION_SHIFT)));
};

/// A clone is another handle to the same texture. Mask atlas pages and decoded images are sample-only.
#[derive(Clone, Debug)]
pub struct Texture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    state: Arc<TextureState>,
    gain_map: Option<Arc<SampledGainMap>>,
}

/// One live texture, shared by its handles even when they have different color conversions.
#[derive(Debug)]
pub(crate) struct LiveTexture {
    count: Arc<AtomicU32>,
    pub(crate) allocation: Option<(u64, &'static str)>,
}

impl Drop for LiveTexture {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Texture {
    pub fn ptr_eq(&self, other: &Texture) -> bool {
        self.texture == other.texture
    }

    pub fn allocation_id(&self) -> Option<u64> {
        self.state.allocation_info().map(|(id, _)| id)
    }

    pub fn mip_allocation_id(&self) -> Option<u64> {
        self.state.mip_allocation_id()
    }

    pub fn release_mip_levels(&self) {
        self.state.release_mip_levels();
    }

    pub fn width(&self) -> u32 {
        self.texture.width()
    }

    pub fn height(&self) -> u32 {
        self.texture.height()
    }

    pub(crate) fn tiled_length(&self) -> i32 {
        self.state.tiled_length
    }

    pub(crate) fn image_size(&self) -> (u32, u32) {
        let (width, height) = (self.width(), self.height());
        match self.tiled_length().cmp(&0) {
            std::cmp::Ordering::Greater => {
                let length = self.tiled_length() as u32;
                (length, height / length.div_ceil(width))
            }
            std::cmp::Ordering::Less => {
                let length = self.tiled_length().unsigned_abs();
                (width / length.div_ceil(height), length)
            }
            std::cmp::Ordering::Equal => (width, height),
        }
    }

    /// Retains the sampling layout when a copy has been drawn with a different color space.
    pub fn with_sampling_layout_of(self, source: &Texture) -> Self {
        self.with_tiled_length(source.tiled_length())
    }

    fn with_tiled_length(self, tiled_length: i32) -> Self {
        if self.tiled_length() == tiled_length {
            return self;
        }
        let mut state = self.state.with_source(self.state.alpha, self.state.conversion.clone());
        state.tiled_length = tiled_length;
        Self {
            state: Arc::new(state),
            ..self
        }
    }

    pub fn with_gain_map(
        mut self,
        map: Arc<ImageGainMap>,
        uv_scale: [f32; 2],
        uv_origin: [f32; 2],
        uv_crop: [f32; 4],
    ) -> Self {
        self.gain_map = Some(Arc::new(SampledGainMap {
            map,
            uv_scale,
            uv_origin,
            uv_crop,
        }));
        self
    }

    pub fn gain_map_data_texels(&self) -> usize {
        self.gain_map.as_ref().map_or(0, |_| {
            crate::gain_map::GAIN_DATA_TEXELS + self.state.conversion.as_ref().map_or(0, |data| data.len())
        })
    }

    pub fn alpha_type(&self) -> AlphaType {
        self.state.alpha
    }

    /// The bytes of GPU memory that the texels of the texture take: its base level, and the mip levels that image
    /// draws made for it, if any.
    pub fn memory_bytes(&self) -> u64 {
        u64::from(self.width()) * u64::from(self.height()) * self.bytes_per_texel() as u64 + self.state.mip_bytes()
    }

    pub fn wgpu_texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub(crate) fn texels_change(&self) {
        self.state.texels_change();
    }

    fn with_source(self, alpha: AlphaType, conversion: Option<Box<[[f32; 4]]>>) -> Self {
        Self {
            state: Arc::new(self.state.with_source(alpha, conversion)),
            ..self
        }
    }

    pub(crate) fn bytes_per_texel(&self) -> usize {
        self.texture.format().block_copy_size(None).unwrap_or(4) as usize
    }

    pub(crate) fn state(&self) -> &TextureState {
        &self.state
    }

    pub(crate) fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    pub fn with_force_dark(self) -> Self {
        let alpha = self.alpha_type();
        let conversion = source_color::force_dark_conversion(self.state.conversion.as_deref());
        self.with_source(alpha, Some(conversion))
    }

    /// The sampled color needs a conversion. Only image draws read such a texture.
    pub fn is_converted(&self) -> bool {
        self.state.conversion.is_some()
    }

    /// Another handle to the texels with its own color space. The texture must not be a target of the draw.
    pub fn with_color_space(&self, color_space: &ColorSpace) -> Result<Texture, ImageError> {
        let conversion = source_color::conversion_to_srgb(color_space).map_err(|_| ImageError::Invalid)?;
        Ok(self
            .clone()
            .with_source(self.state.alpha, conversion.map(Vec::into_boxed_slice)))
    }

    /// Its draws give color in linear light in the primaries whose map to XYZ D50 is `target_to_xyz_d50`.
    pub fn in_linear_light(&self, target_to_xyz_d50: &[[f32; 3]; 3]) -> Result<Texture, ImageError> {
        let target = target_to_xyz_d50.map(|row| row.map(f64::from));
        let conversion =
            source_color::conversion_to_linear(self.state.conversion.as_deref(), &target).ok_or(ImageError::Invalid)?;
        Ok(self
            .clone()
            .with_source(self.state.alpha, Some(conversion.into_boxed_slice())))
    }

    fn texel_bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.state.texel_bind_group.get()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: u32,
    pub pipeline_changes: u32,
    pub instances: u32,
    /// Quads of path coverage and masks: the fill pipelines draw those with source-over in short runs, see
    /// `LONG_QUAD_RUN`, the quad pipeline the others.
    pub quads: u32,
    pub upload_bytes: u64,
    /// The gradients whose data the draw list uploaded. A gradient that several draws use counts once.
    pub gradients: u32,
    pub alpha_textures: u32,
    pub render_list_splits: u32,
    pub render_region_splits: u32,
    pub render_regions_omitted_under_pressure: u32,
    pub invalid_render_draws: u32,
    pub render_sources_unavailable: u32,
    pub image_instances: u32,
    pub mip_levels_made: u32,
    pub passes: u32,
    pub shadows: u32,
    /// Shadows that the fill pipelines drew from the cache of regions of shadows, and the regions that the list placed
    /// in the cache, which the next flush makes. See shadow_cache.rs.
    pub cached_shadows: u32,
    pub cache_regions_placed: u32,
    /// The most bytes of textures of the pool in use at once during the list.
    pub blur_texture_bytes: u64,
    pub clips: u32,
    pub clip_masks: u32,
    pub clip_mask_bytes: u64,
    /// The breaks of the list before draws that read the destination, the copies of rects of the target at them, and
    /// the bytes of the texture that holds the copies.
    pub destination_breaks: u32,
    pub destination_copies: u32,
    pub destination_copy_bytes: u64,
    pub pipelines_made: u32,
    pub filters: u32,
    pub filter_passes: u32,
    pub filter_texture_bytes: u64,
}

impl RenderStats {
    fn add_segment(&mut self, segment: Self) {
        macro_rules! sum {
            ($($field:ident),* $(,)?) => { $(self.$field += segment.$field;)* };
        }
        sum!(
            draw_calls,
            pipeline_changes,
            instances,
            quads,
            upload_bytes,
            gradients,
            alpha_textures,
            render_list_splits,
            render_region_splits,
            render_regions_omitted_under_pressure,
            invalid_render_draws,
            render_sources_unavailable,
            image_instances,
            mip_levels_made,
            passes,
            shadows,
            cached_shadows,
            cache_regions_placed,
            clips,
            clip_masks,
            clip_mask_bytes,
            destination_breaks,
            destination_copies,
            destination_copy_bytes,
            pipelines_made,
            filters,
            filter_passes,
            filter_texture_bytes,
        );
        self.blur_texture_bytes = self.blur_texture_bytes.max(segment.blur_texture_bytes);
    }
}

/// The report includes renderer-owned atlas pages and excludes caller-owned textures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    pub staging: u64,
    pub readback: u64,
    pub pool_free: u64,
    pub pool_in_use: u64,
    pub data_textures: u64,
    /// The vertex buffers of instances and of the passes of blurs and filters, including the pool of mapped buffers.
    /// Also includes the buffer of the origins of parts of targets.
    pub instance_buffers: u64,
    pub video_planes: u64,
    pub shadow_cache: u64,
    pub shadow_scratch: u64,
    pub atlas_pages: u64,
    pub atlas_copies: u64,
    /// Live wrapped textures, including textures that the caller made.
    pub live_textures: u32,
    pub cpu_arrays: u64,
    pub pipelines: u32,
}

impl MemoryReport {
    /// The bytes of GPU memory. The allocator of wgpu takes blocks of device memory that can hold more than this, see
    /// device.rs.
    pub fn gpu_bytes(&self) -> u64 {
        self.staging
            + self.readback
            + self.pool_free
            + self.pool_in_use
            + self.data_textures
            + self.instance_buffers
            + self.video_planes
            + self.shadow_cache
            + self.shadow_scratch
            + self.atlas_pages
    }

    pub fn cpu_bytes(&self) -> u64 {
        self.cpu_arrays + self.atlas_copies
    }

    fn minus(&self, other: &Self) -> Self {
        Self {
            staging: self.staging.saturating_sub(other.staging),
            readback: self.readback.saturating_sub(other.readback),
            pool_free: self.pool_free.saturating_sub(other.pool_free),
            pool_in_use: self.pool_in_use.saturating_sub(other.pool_in_use),
            data_textures: self.data_textures.saturating_sub(other.data_textures),
            instance_buffers: self.instance_buffers.saturating_sub(other.instance_buffers),
            video_planes: self.video_planes.saturating_sub(other.video_planes),
            shadow_cache: self.shadow_cache.saturating_sub(other.shadow_cache),
            shadow_scratch: self.shadow_scratch.saturating_sub(other.shadow_scratch),
            atlas_pages: self.atlas_pages.saturating_sub(other.atlas_pages),
            atlas_copies: self.atlas_copies.saturating_sub(other.atlas_copies),
            live_textures: self.live_textures.saturating_sub(other.live_textures),
            cpu_arrays: self.cpu_arrays.saturating_sub(other.cpu_arrays),
            pipelines: self.pipelines.saturating_sub(other.pipelines),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    Invalid,
    TooLarge,
    TooManyTextures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadbackError;

/// A read back that `Renderer::start_read_back()` started, whose texels the GPU copies into a buffer while the caller
/// does other work.
pub struct PendingReadBack {
    buffer: wgpu::Buffer,
    copy: TexelCopy,
    row_size: usize,
    padded_row_size: usize,
    submission: wgpu::SubmissionIndex,
    mapped: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Pipeline {
    FillSourceOver,
    FillReplace,
    /// destination * (1 - coverage). The first half of an antialiased fill with BlendMode::Source.
    FillErase,
    /// destination + source * coverage. The second half of an antialiased fill with BlendMode::Source.
    FillAdd,
    TextureSourceOver,
    TextureReplace,
    TextureCopySourceOver,
    TextureCopy,
    /// destination + source * coverage. The second half of a texture draw with BlendMode::Source under a clip.
    TextureAdd,
    MaskedTexture,
    /// Fills with source-over and quads of LCD masks, with dual-source blending, see lcd.wgsl. A fill with source-over
    /// that comes after such a step joins it, see `Batches::push_draw()`.
    FillLcd,
}

impl Pipeline {
    pub(crate) fn samples_texture(self) -> bool {
        matches!(
            self,
            Self::TextureSourceOver
                | Self::TextureReplace
                | Self::TextureCopySourceOver
                | Self::TextureCopy
                | Self::TextureAdd
                | Self::MaskedTexture
        )
    }

    pub(crate) fn blend(self, alpha: SourceOverAlpha) -> Option<wgpu::BlendState> {
        use wgpu::BlendFactor::{One, OneMinusSrcAlpha, Zero};
        let blend = |src_factor, dst_factor| {
            let component = wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            };
            Some(wgpu::BlendState {
                color: component,
                alpha: component,
            })
        };
        match self {
            Self::FillSourceOver | Self::TextureSourceOver | Self::TextureCopySourceOver | Self::MaskedTexture => {
                Some(blend::source_over(alpha))
            }
            Self::FillLcd => Some(blend::lcd(alpha)),
            Self::FillReplace | Self::TextureReplace | Self::TextureCopy => None,
            Self::FillErase => blend(Zero, OneMinusSrcAlpha),
            Self::FillAdd | Self::TextureAdd => blend(One, One),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ImagePipeline {
    SourceOver,
    Replace,
    Erase,
    Add,
}

impl ImagePipeline {
    pub(crate) fn blend(self, alpha: SourceOverAlpha) -> Option<wgpu::BlendState> {
        match self {
            Self::SourceOver => Pipeline::FillSourceOver,
            Self::Replace => Pipeline::FillReplace,
            Self::Erase => Pipeline::FillErase,
            Self::Add => Pipeline::FillAdd,
        }
        .blend(alpha)
    }
}

/// The instances of one step can have different clips. The clipped pipeline is used if any instance needs it.
enum Step<'a> {
    /// The scissor limits draws to a rect of target pixels. Only draws that cannot be cut to their scissor rect need it.
    Scissor(Edges),
    /// A fill pipeline reads `alpha_texture` and `mask` for the quads of whole pixels among its fills.
    Draw {
        pipeline: Pipeline,
        texture: Option<&'a Texture>,
        alpha_texture: Option<u32>,
        mask: Option<&'a Texture>,
        clipped: bool,
        /// True if an instance of the step is a ring or a shadow from the cache of shadows, which take the variant of
        /// the fill pipelines with rings and shadows.
        rings: bool,
        instances: Range<u32>,
    },
    MaskedTextures {
        texture: &'a Texture,
        mask: &'a Texture,
        clipped: bool,
        instances: Range<u32>,
    },
    Images {
        pipeline: ImagePipeline,
        bind_group: wgpu::BindGroup,
        clipped: bool,
        variant: ImageVariant,
        instances: Range<u32>,
    },
    /// An instance of a draw that reads the destination holds the header of the draw in place of its clip.
    Rare {
        pipeline: (Program, Output),
        source: RareSource<'a>,
        clipped: bool,
        instances: Range<u32>,
    },
    CopyDestination(usize),
    Backdrop(usize),
}

#[derive(Clone)]
enum RareSource<'a> {
    Fill,
    Texture(&'a Texture),
    /// Fills with a pattern read the image of the pattern, which takes the place of the mask of quads.
    Pattern(&'a Texture),
    Quads {
        alpha_texture: Option<u32>,
        mask: Option<&'a Texture>,
    },
    Image(wgpu::BindGroup),
    GainImage(wgpu::BindGroup, &'a Texture),
    Filtered(usize),
}

impl<'a> RareSource<'a> {
    /// Quads join if each texture is the same or one of the two quads reads none.
    #[inline(always)]
    fn join(&mut self, other: &RareSource<'a>) -> bool {
        match (self, other) {
            (Self::Fill, Self::Fill) => true,
            (Self::Texture(a), Self::Texture(b)) | (Self::Pattern(a), Self::Pattern(b)) => std::ptr::eq(*a, *b),
            (
                Self::Quads {
                    alpha_texture: a_alpha,
                    mask: a_mask,
                },
                Self::Quads {
                    alpha_texture: b_alpha,
                    mask: b_mask,
                },
            ) => {
                let alpha_joins = a_alpha.is_none() || b_alpha.is_none() || a_alpha == b_alpha;
                let mask_joins = a_mask.is_none()
                    || b_mask.is_none()
                    || a_mask.map(std::ptr::from_ref) == b_mask.map(std::ptr::from_ref);
                if alpha_joins && mask_joins {
                    *a_alpha = a_alpha.or(*b_alpha);
                    *a_mask = a_mask.or(*b_mask);
                }
                alpha_joins && mask_joins
            }
            (Self::Image(a), Self::Image(b)) => a == b,
            (Self::GainImage(base_a, gain_a), Self::GainImage(base_b, gain_b)) => {
                base_a == base_b && gain_a.ptr_eq(gain_b)
            }
            (Self::Filtered(a), Self::Filtered(b)) => a == b,
            _ => false,
        }
    }
}

pub(crate) enum MaskStep {
    Scissor(IntRect),
    Fills {
        instances: Range<u32>,
    },
    Quads {
        pipeline: MaskQuads,
        alpha_texture: Option<u32>,
        instances: Range<u32>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MaskQuads {
    Over,
    /// The product of the shapes of a clip, which replaces what the page holds.
    ClipShapes,
    /// Coverage that multiplies what the page holds: the coverage c of a path that a clip intersects with.
    Multiply,
    /// 1 - c multiplies what the page holds: the coverage c of a path that a clip subtracts.
    MultiplyInverse,
}

impl MaskQuads {
    pub(crate) fn fragment_entry(self) -> &'static str {
        match self {
            Self::ClipShapes => "shapes_fragment",
            _ => "fragment_main",
        }
    }

    /// With source-over factors, some drivers skip the destination read for s = 1 and lose texels. The equivalent s * (1 -
    /// d) + d always reads the page.
    pub(crate) fn blend(self) -> Option<wgpu::BlendState> {
        let add = |src_factor, dst_factor| {
            let component = wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            };
            Some(wgpu::BlendState {
                color: component,
                alpha: component,
            })
        };
        match self {
            Self::Over => add(wgpu::BlendFactor::OneMinusDst, wgpu::BlendFactor::One),
            Self::ClipShapes => None,
            Self::Multiply => add(wgpu::BlendFactor::Zero, wgpu::BlendFactor::Src),
            Self::MultiplyInverse => add(wgpu::BlendFactor::Zero, wgpu::BlendFactor::OneMinusSrc),
        }
    }
}

struct ClipPage {
    texture: PooledTexture,
    steps: Vec<MaskStep>,
}

struct ListClip<'a> {
    /// The elements that the list set, from which a ring plans the clip with its inner rounded rect, see `add_ring()`.
    elements: &'a [ClipElement<'a>],
    planned: PlannedClip<'a>,
    /// The first texel of its data in the data texture, for a clip with a mask or an analytic one.
    header: Option<u32>,
    /// The value of the clip in the instances of the draws under it, see clip.wgsl. 0 for a clip that only the scissor
    /// rect applies.
    value: u32,
    /// For a mask: the pixels that the draws under the clip can touch, and the page of its region once it is placed.
    used: Option<Edges>,
    page: Option<usize>,
    /// Its rounded rects that it intersects with, in the sides of the list, see `widened_under_clip()`. Empty for a
    /// clip that is only a scissor rect.
    sides: Range<u32>,
}

/// Its edges and clamped radii are in local space. The tolerances are expressed in local units per target pixel.
#[derive(Clone, Copy, Debug)]
struct ClipSide {
    transform: Transform,
    edges: [f32; 4],
    radii: ([f32; 4], [f32; 4]),
    near: f32,
    margin: f32,
}

impl ClipSide {
    fn of(element: &ClipElement) -> Option<Self> {
        let ClipShape::RoundedRect { rect, radii, transform } = element.shape else {
            return None;
        };
        if element.mode != ClipMode::Intersect || rect.is_empty_or_invalid() {
            return None;
        }
        let (smallest, largest) = instance::singular_values(&transform)?;
        Some(Self {
            transform,
            edges: rect.edges(),
            radii: instance::clamped_radii(radii, rect).unwrap_or_default(),
            near: (1.0 / 512.0 / largest) as f32,
            margin: (2.0 / smallest) as f32,
        })
    }

    /// Moves out each side of `edges` that lies at or past the same side of this rounded rect, by 2 pixels.
    fn widen(&self, edges: &mut [f32; 4]) {
        let side = self.edges;
        if edges[0] <= side[0] + self.near {
            edges[0] = edges[0].min(side[0] - self.margin);
        }
        if edges[1] <= side[1] + self.near {
            edges[1] = edges[1].min(side[1] - self.margin);
        }
        if edges[2] >= side[2] - self.near {
            edges[2] = edges[2].max(side[2] + self.margin);
        }
        if edges[3] >= side[3] - self.near {
            edges[3] = edges[3].max(side[3] + self.margin);
        }
    }
}

struct DataTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    uploaded: Vec<u8>,
}

impl DataTexture {
    fn new(texture: wgpu::Texture, bind_group: wgpu::BindGroup) -> Self {
        Self {
            texture,
            bind_group,
            uploaded: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundBuffer {
    Instances(usize),
    Quads(usize),
    Images(usize),
}

/// `None` as `wanted` means that the step reads nothing from it.
fn must_bind<T: PartialEq>(bound: Option<Option<T>>, wanted: Option<T>) -> bool {
    match (bound, wanted) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(bound), Some(wanted)) => bound != Some(wanted),
    }
}

struct PaintLayers {
    limit: u64,
    spares_at_start: u64,
    bytes: u64,
    allocations: Vec<(Weak<LiveTexture>, u64)>,
}

/// The renderer needs no device features and fits the downlevel WebGL 2 limits.
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    long_quad_run: usize,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    quad_bind_group_layout: wgpu::BindGroupLayout,
    gradient_bind_group_layout: wgpu::BindGroupLayout,
    bilinear_sampler: wgpu::Sampler,
    pipelines: Pipelines,
    image_bindings: ImageBindings,
    empty_image_bind_group: wgpu::BindGroup,
    mip_generator: MipGenerator,
    frame: PendingFrame,
    frame_data_in_place: bool,
    first_instance_buffers: FirstInstanceBuffers,
    /// Earlier passes retain the buffers and textures they were recorded with until flush.
    replaced: Vec<Replaced>,
    /// The pages of atlases with changes that are not recorded yet, see rule 6 of frame.rs.
    atlas_pages: Vec<Arc<Mutex<PageTexels>>>,
    image_buffers: Vec<wgpu::Buffer>,
    images: Vec<ImageInstance>,
    instance_buffers: Vec<wgpu::Buffer>,
    instances: Vec<Instance>,
    quad_buffers: Vec<wgpu::Buffer>,
    quads: Vec<QuadInstance>,
    alpha_textures: Vec<DataTexture>,
    alpha_bytes: Vec<Vec<u8>>,
    used_alpha_textures: usize,
    /// Binds a texture of one transparent texel where a step of quads reads no alpha or mask texture.
    empty_bind_group: wgpu::BindGroup,
    /// The gradients of a list are keyed by the gradient's address and the origin of the local space of its draws.
    gradient_texture: Option<DataTexture>,
    gradient_texels: Vec<[f32; 4]>,
    gradient_headers: HashMap<(usize, u64), u32>,
    empty_gradient_bind_group: wgpu::BindGroup,
    empty_texture_bind_group: wgpu::BindGroup,
    pool: TexturePool,
    paint_layers: Option<PaintLayers>,
    kernels: KernelTable,
    kernel_texture: Option<DataTexture>,
    blur_instances: Vec<BlurInstance>,
    blur_buffer: Option<wgpu::Buffer>,
    shadow_cache: Option<ShadowCache>,
    /// Group 0 of the pipelines that draw: the data texture, the pages of masks and the copy of the destination.
    clip_bind_group_layout: wgpu::BindGroupLayout,
    /// The data texture of the last list, with a transparent texel as each page and as the copy, for lists without
    /// masks and copies.
    clip_bind_group: wgpu::BindGroup,
    empty_gradient_texture: wgpu::Texture,
    empty_view: wgpu::TextureView,
    filter_instances: Vec<FilterInstance>,
    filter_buffer: Option<wgpu::Buffer>,
    video: Option<VideoConverter>,
    readback_buffer: Option<wgpu::Buffer>,
    readback_used_at: Instant,
    data_needed: DataNeeded,
    origins: TargetOrigins,
    /// Whether the device has dual-source blending, which LCD masks and the blend modes of `Route::Dual` need.
    dual_source: bool,
    next_atlas_id: AtomicU32,
    atlas_bytes: Arc<AtlasBytes>,
    live_textures: Arc<AtomicU32>,
    last_stats: RenderStats,
}

#[derive(Default)]
struct FirstInstanceBuffers {
    entries: [usize; 3],
    blur_bytes: u64,
    filter_bytes: u64,
}

/// The recorded passes read the old resource, so the flush writes the data that fits into it too.
enum Replaced {
    Instances(usize, wgpu::Buffer),
    Blurs(wgpu::Buffer),
    Filters(wgpu::Buffer),
    Gradients(wgpu::Texture),
    Kernels(wgpu::Texture),
    Alphas(usize, wgpu::Texture),
}

/// The work of the cache of shadows that a flush records, see `Renderer::take_shadow_regions()`: the page before it
/// grew, which the flush copies into the new page, and the new regions of the frame with the ranges of the blur
/// instances of their passes: the averages, the blurs along x and y, and the chunk averages.
struct RegionWork {
    old_page: Option<PooledTexture>,
    new: Option<(NewRegions, [std::ops::Range<u32>; 4])>,
}

/// The lengths of the arrays of the frame's data when a draw list began, so that its statistics count its own data.
#[derive(Clone, Copy)]
struct DataMarks {
    instances: usize,
    quads: usize,
    images: usize,
    blurs: usize,
    filters: usize,
    gradient_texels: usize,
    kernel_texels: usize,
    alpha_textures: usize,
    alpha_bytes: usize,
}

impl Renderer {
    /// Makes a renderer that draws with the device and starts its pipeline warm-up where enabled, see pipelines.rs.
    /// A list waits only for the pipelines that it uses.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let texture_bind_group_layout = gpu::bind_group_layout(
            device,
            "compositor_renderer texture",
            &[
                gpu::texture_entry(0, true),
                gpu::sampler_entry(1, wgpu::SamplerBindingType::Filtering),
            ],
        );
        let bilinear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("compositor_renderer bilinear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let gradient_bind_group_layout =
            gpu::bind_group_layout(device, "compositor_renderer gradients", &[gpu::texture_entry(2, false)]);

        let mut clip_entries: Vec<wgpu::BindGroupLayoutEntry> = (0..2 + MAX_CLIP_PAGES as u32)
            .map(|binding| gpu::texture_entry(binding, false))
            .collect();
        // The vertex stages read the boxes of analytic clips from the data texture, see clip_boxes() in clip.wgsl.
        clip_entries[0].visibility = wgpu::ShaderStages::VERTEX_FRAGMENT;
        clip_entries.push(wgpu::BindGroupLayoutEntry {
            binding: ORIGIN_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(ORIGIN_SIZE),
            },
            count: None,
        });
        clip_entries.push(gpu::texture_entry(SHADOW_PAGE_BINDING, true));
        clip_entries.push(gpu::sampler_entry(
            SHADOW_SAMPLER_BINDING,
            wgpu::SamplerBindingType::Filtering,
        ));
        let clip_bind_group_layout = gpu::bind_group_layout(device, "compositor_renderer clip", &clip_entries);
        let origins = TargetOrigins::new(device);
        let clip = &clip_bind_group_layout;

        let quad_bind_group_layout =
            gpu::bind_group_layout(device, "compositor_renderer quads", &[gpu::texture_entry(0, false)]);
        let texture = &texture_bind_group_layout;
        let (gradients, quads) = (&gradient_bind_group_layout, &quad_bind_group_layout);
        // Fills do not read group 1, but a gap in the layout can leave group 2 unbound after a quad pass.
        let fill_layout = gpu::pipeline_layout(device, "compositor_renderer fill", &[clip, texture, quads, quads]);
        let texture_layout = gpu::pipeline_layout(device, "compositor_renderer texture", &[clip, texture]);
        let masked_texture_layout =
            gpu::pipeline_layout(device, "compositor_renderer masked texture", &[clip, texture, texture]);
        let quad_layout = gpu::pipeline_layout(device, "compositor_renderer quads", &[clip, quads, quads]);
        let image_bindings = ImageBindings::new(device);
        let image_layout = gpu::pipeline_layout(device, "compositor_renderer images", &[clip, &image_bindings.layout]);
        let mip_generator = MipGenerator::new(device, &bilinear_sampler);
        let video_planes = video::bind_group_layout(device);
        let layouts = Layouts {
            fill: fill_layout,
            texture: texture_layout,
            masked_texture: masked_texture_layout,
            quads: quad_layout,
            images: image_layout,
            gain_images: gpu::pipeline_layout(
                device,
                "compositor_renderer image gain",
                &[clip, &image_bindings.layout, texture],
            ),
            pattern_fills: gpu::pipeline_layout(
                device,
                "compositor_renderer pattern fills",
                &[clip, texture, &image_bindings.layout, quads],
            ),
            pattern_quads: gpu::pipeline_layout(
                device,
                "compositor_renderer pattern quads",
                &[clip, quads, &image_bindings.layout],
            ),

            blur: gpu::pipeline_layout(device, "compositor_renderer blur", &[texture, gradients]),
            blur_copy: gpu::pipeline_layout(device, "compositor_renderer blur copy", &[texture]),
            filters: gpu::pipeline_layout(device, "compositor_renderer filters", &[texture, texture, gradients]),
            filter_images: gpu::pipeline_layout(
                device,
                "compositor_renderer filter images",
                &[&image_bindings.layout, texture, gradients],
            ),
            mip_levels: gpu::pipeline_layout(device, "compositor_renderer mip levels", &[&mip_generator.layout]),
            video: gpu::pipeline_layout(device, "compositor_renderer video", &[&video_planes]),
            video_planes,
        };
        let radv = frame::is_radv(device);
        let source_over_alpha = if radv {
            SourceOverAlpha::ReadsDestination
        } else {
            SourceOverAlpha::FromSource
        };
        let pipelines = Pipelines::new(device, layouts, source_over_alpha);
        let empty_texture = create_byte_texture(device, "compositor_renderer empty", 1, 1);
        let empty_bind_group = create_quad_bind_group(device, &quad_bind_group_layout, &empty_texture);
        let empty_view = empty_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let empty_image_bind_group = image_bindings.bind_group(device, &empty_texture, &empty_view);
        let empty_texture_bind_group = gpu::texture_bind_group(
            device,
            "compositor_renderer empty",
            &texture_bind_group_layout,
            &empty_view,
            Some(&bilinear_sampler),
        );
        let empty_gradient_texture = create_gradient_texture(device, 1, 1);
        let empty_gradient_bind_group =
            create_gradient_bind_group(device, &gradient_bind_group_layout, &empty_gradient_texture);
        let clip_bind_group = create_clip_bind_group(
            device,
            &clip_bind_group_layout,
            &empty_gradient_texture,
            &[],
            (&empty_view, &empty_view),
            &origins.buffer,
            (&empty_view, &bilinear_sampler),
        );

        let shadow_cache = ShadowCache::new(
            device,
            &texture_bind_group_layout,
            &bilinear_sampler,
            device.limits().max_texture_dimension_2d,
            if radv { PageWrites::Copies } else { PageWrites::Draws },
        );

        let device_type = device.adapter_info().device_type;
        Self {
            device: device.clone(),
            queue: queue.clone(),
            texture_bind_group_layout,
            quad_bind_group_layout,
            gradient_bind_group_layout,
            bilinear_sampler,
            pipelines,
            image_bindings,
            empty_image_bind_group,
            mip_generator,
            frame: PendingFrame::new(device, radv),
            frame_data_in_place: device.features().contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
                && matches!(device_type, wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu),
            first_instance_buffers: FirstInstanceBuffers::default(),
            replaced: Vec::new(),
            atlas_pages: Vec::new(),
            image_buffers: Vec::new(),
            images: Vec::new(),
            instance_buffers: Vec::new(),
            instances: Vec::new(),
            quad_buffers: Vec::new(),
            quads: Vec::new(),
            alpha_textures: Vec::new(),
            alpha_bytes: Vec::new(),
            used_alpha_textures: 0,
            empty_bind_group,
            gradient_texture: None,
            gradient_texels: Vec::new(),
            gradient_headers: HashMap::new(),
            empty_gradient_bind_group,
            empty_texture_bind_group,
            pool: TexturePool::default(),
            paint_layers: None,
            kernels: KernelTable::default(),
            kernel_texture: None,
            blur_instances: Vec::new(),
            blur_buffer: None,
            shadow_cache: Some(shadow_cache),
            clip_bind_group_layout,
            clip_bind_group,
            empty_gradient_texture,
            empty_view,
            long_quad_run: match device_type {
                wgpu::DeviceType::Cpu => LONG_QUAD_RUN_ON_CPU,
                _ => LONG_QUAD_RUN,
            },
            filter_instances: Vec::new(),
            filter_buffer: None,
            video: None,
            readback_buffer: None,
            readback_used_at: Instant::now(),
            data_needed: DataNeeded::new(),
            origins,
            dual_source: device.features().contains(wgpu::Features::DUAL_SOURCE_BLENDING),
            next_atlas_id: AtomicU32::new(0),
            atlas_bytes: Arc::default(),
            live_textures: Arc::default(),
            last_stats: RenderStats::default(),
        }
    }

    pub fn last_render_stats(&self) -> RenderStats {
        self.last_stats
    }

    /// This flushes before changing the vertex upload mode.
    pub fn set_frame_data_in_place(&mut self, enabled: bool) {
        if !self
            .device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            return;
        }
        self.flush();
        if self.frame_data_in_place != enabled {
            self.clear_instance_buffers();
            self.frame.instance_buffers.clear();
            self.first_instance_buffers = FirstInstanceBuffers::default();
            self.frame_data_in_place = enabled;
        }
    }

    pub fn shadow_cache_counters(&self) -> (ShadowCacheCounters, usize) {
        self.shadow_cache
            .as_ref()
            .map_or((ShadowCacheCounters::default(), 0), |cache| {
                (cache.counters, cache.len())
            })
    }

    /// LCD masks require dual-source blending on the opened device.
    pub fn supports_lcd_masks(&self) -> bool {
        self.dual_source
    }

    pub fn max_texture_size(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub(crate) fn next_atlas_id(&self) -> u32 {
        self.next_atlas_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn atlas_bytes(&self) -> &Arc<AtlasBytes> {
        &self.atlas_bytes
    }

    /// Each side must be from 1 to `max_texture_dimension_2d`. This does not check the live texture limit.
    pub fn create_texture(&self, width: u32, height: u32) -> Texture {
        self.create_texture_with_count(width, height, self.count_texture())
    }

    pub fn try_create_color_texture(&self, width: u32, height: u32, format: wgpu::TextureFormat) -> Option<Texture> {
        if !is_color_format(format) {
            return None;
        }
        let max_side = self.max_texture_size();
        if width == 0 || height == 0 || width > max_side || height > max_side {
            return None;
        }
        let mut live = self.try_count_texture()?;
        let (name, id) = gpu::texture_allocation_name(TARGET_TEXTURE_LABEL);
        let (texture, allocated) = gpu::checked_allocation(&self.device, || {
            gpu::texture(&self.device, &name, (width, height), format, TARGET_USAGES)
        });
        if !allocated {
            return None;
        }
        live.allocation = Some((id, TARGET_TEXTURE_LABEL));
        Some(self.wrap_texture_with_count(texture, live))
    }

    /// The root and its possible copy are extra to the layers. Each side can keep its spares and filter input and output.
    pub fn begin_paint_memory(&mut self, spares: u64, root: u64) -> u64 {
        let working = root.min(spares);
        let layer_limit = 3 * spares + 2 * working;
        let filter_limit = 2 * (spares + blur::POOL_FREE_BUDGET) + 2 * working;
        self.paint_layers = Some(PaintLayers {
            limit: layer_limit,
            spares_at_start: spares,
            bytes: spares,
            allocations: Vec::new(),
        });
        self.pool.begin_paint(filter_limit);
        layer_limit + filter_limit + 2 * root + 4
    }

    pub fn end_paint_memory(&mut self) {
        self.paint_layers = None;
        self.pool.end_paint();
    }

    pub fn paint_layer_fits(&self, bytes: u64) -> bool {
        self.paint_layers
            .as_ref()
            .is_none_or(|paint| bytes <= paint.limit - paint.bytes)
    }

    pub fn largest_paint_layer(&self) -> u64 {
        self.paint_layers
            .as_ref()
            .map_or(u64::MAX, |paint| (paint.limit - paint.spares_at_start) / 2)
    }

    pub fn try_create_layer_texture(
        &mut self,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Option<Texture> {
        let bytes = u64::from(width) * u64::from(height) * u64::from(format.block_copy_size(None)?);
        if !self.paint_layer_fits(bytes) {
            return None;
        }
        let texture = self.try_create_color_texture(width, height, format)?;
        if let Some(paint) = &mut self.paint_layers {
            paint.bytes += bytes;
            paint.allocations.push((texture.state().allocation(), bytes));
        }
        Some(texture)
    }

    /// Flushes the queued work and waits for it before forgetting allocations whose last handle was dropped.
    pub fn retire_paint_memory(&mut self) -> bool {
        self.flush();
        if let Err(error) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            ak::warnln!("Compositor: Waiting for paint textures failed: {error}");
            return false;
        }
        if let Some(paint) = &mut self.paint_layers {
            paint
                .allocations
                .retain(|(allocation, _)| allocation.strong_count() != 0);
            paint.bytes = paint.spares_at_start + paint.allocations.iter().map(|(_, bytes)| bytes).sum::<u64>();
        }
        self.pool.retire_paint();
        true
    }

    fn create_texture_with_count(&self, width: u32, height: u32, live: LiveTexture) -> Texture {
        self.make_movable_texture(
            TARGET_TEXTURE_LABEL,
            (width, height),
            TEXTURE_FORMAT,
            TARGET_USAGES,
            live,
        )
    }

    /// Row y starts at `pixels[y * stride]` in BGRA8. Draws use the supplied alpha type and color space. This texture
    /// is sample-only.
    pub fn create_image(
        &mut self,
        width: u32,
        height: u32,
        alpha: AlphaType,
        color_space: &ColorSpace,
        pixels: &[u8],
        stride: usize,
    ) -> Result<Texture, ImageError> {
        check_image_pixels(width, height, pixels.len(), stride)?;
        if width > self.max_texture_size() || height > self.max_texture_size() {
            return Err(ImageError::TooLarge);
        }
        let live = self.try_count_texture().ok_or(ImageError::TooManyTextures)?;
        let conversion = source_color::conversion_to_srgb(color_space).map_err(|_| ImageError::Invalid)?;
        let usage =
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
        let texture = self
            .make_movable_texture(
                "compositor_renderer image",
                (width, height),
                TEXTURE_FORMAT,
                usage,
                live,
            )
            .with_source(alpha, conversion.map(Vec::into_boxed_slice));
        self.upload(
            &texture,
            IntRect::new(0, 0, width as i32, height as i32),
            pixels,
            stride,
        );
        Ok(texture)
    }

    /// Packs the texels of consecutive strips into one texture. The strip rects omit their border texels.
    /// The pattern and filter image draws use the logical coordinates of the image to sample the packed texels.
    pub fn pack_image_strips(&mut self, strips: &[(&Texture, IntRect)], horizontal: bool) -> Option<Texture> {
        let &(first, rect) = strips.first()?;
        let (major, minor) = if horizontal {
            (rect.width as u32, rect.height as u32)
        } else {
            (rect.height as u32, rect.width as u32)
        };
        let other_side = minor.checked_mul(u32::try_from(strips.len()).ok()?)?;
        let size = if horizontal {
            (major, other_side)
        } else {
            (other_side, major)
        };
        let limit = self.max_texture_size();
        if major == 0 || minor == 0 || size.0 > limit || size.1 > limit {
            return None;
        }
        let length = strips.iter().try_fold(0i32, |length, (texture, rect)| {
            let (along, across) = if horizontal {
                (rect.width, rect.height)
            } else {
                (rect.height, rect.width)
            };
            let valid = along > 0
                && along as u32 <= major
                && across as u32 == minor
                && (length as u32).is_multiple_of(major)
                && rect.x >= 0
                && rect.y >= 0
                && rect.x as u32 + rect.width as u32 <= texture.width()
                && rect.y as u32 + rect.height as u32 <= texture.height()
                && texture.texture.format() == TEXTURE_FORMAT
                && texture.texture.usage().contains(wgpu::TextureUsages::COPY_SRC);
            if valid { length.checked_add(along) } else { None }
        })?;
        let usage =
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
        let packed = self
            .make_movable_texture(
                "compositor_renderer image strips",
                size,
                TEXTURE_FORMAT,
                usage,
                self.try_count_texture()?,
            )
            .with_source(first.state.alpha, first.state.conversion.clone())
            .with_tiled_length(if horizontal { length } else { -length });
        self.record_atlas_uploads();
        self.frame.settle(&self.device);
        let encoder = self.frame.encoder(&self.device);
        for (index, (part, rect)) in strips.iter().enumerate() {
            let across = index as u32 * minor;
            let (x, y) = if horizontal { (0, across) } else { (across, 0) };
            let mut source = part.texture.as_image_copy();
            source.origin.x = rect.x as u32;
            source.origin.y = rect.y as u32;
            let mut destination = packed.texture.as_image_copy();
            destination.origin.x = x;
            destination.origin.y = y;
            encoder.copy_texture_to_texture(
                source,
                destination,
                wgpu::Extent3d {
                    width: rect.width as u32,
                    height: rect.height as u32,
                    depth_or_array_layers: 1,
                },
            );
        }
        Some(packed)
    }

    /// The pixels have the size, the alpha type and the color space of the texture.
    pub fn update_image(&mut self, texture: &Texture, pixels: &[u8], stride: usize) -> Result<(), ImageError> {
        let (width, height) = (texture.width(), texture.height());
        check_image_pixels(width, height, pixels.len(), stride)?;
        if texture.texture.format() != TEXTURE_FORMAT {
            return Err(ImageError::Invalid);
        }
        self.upload(texture, IntRect::new(0, 0, width as i32, height as i32), pixels, stride);
        Ok(())
    }

    /// The converted frame is opaque. Tone-mapped frames use sRGB. Other frames keep their source color space.
    pub fn create_video_frame_region(
        &mut self,
        frame: &VideoFrame<'_>,
        origin: [u32; 2],
        size: [u32; 2],
    ) -> Result<Texture, ImageError> {
        let texture = self.allocate_video_frame_region(frame, origin, size)?;
        self.convert_video_frame(&texture, frame, origin)?;
        Ok(texture)
    }

    pub fn allocate_video_frame_region(
        &self,
        frame: &VideoFrame<'_>,
        origin: [u32; 2],
        size: [u32; 2],
    ) -> Result<Texture, ImageError> {
        let live = self.try_count_texture().ok_or(ImageError::TooManyTextures)?;
        let conversion = video::output_conversion(frame, origin, size, self.max_texture_size()).map_err(image_error)?;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let [width, height] = size;
        let texture = gpu::texture(
            &self.device,
            "compositor_renderer video frame",
            (width, height),
            TEXTURE_FORMAT,
            usage,
        );
        Ok(self
            .wrap_texture_with_count(texture, live)
            .with_source(AlphaType::Opaque, conversion.map(Vec::into_boxed_slice)))
    }

    /// The frame must have the size of the texture, and its texels the same color space. Earlier recorded draws read the preceding frame.
    pub fn update_video_frame(&mut self, texture: &Texture, frame: &VideoFrame<'_>) -> Result<(), ImageError> {
        self.update_video_frame_region(texture, frame, [0; 2], [frame.width, frame.height])
    }

    pub fn update_video_frame_region(
        &mut self,
        texture: &Texture,
        frame: &VideoFrame<'_>,
        origin: [u32; 2],
        size: [u32; 2],
    ) -> Result<(), ImageError> {
        let conversion = video::output_conversion(frame, origin, size, self.max_texture_size()).map_err(image_error)?;
        let same = texture.width() == size[0]
            && texture.height() == size[1]
            && texture.texture.format() == TEXTURE_FORMAT
            && texture.texture.usage().contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            && texture.state.alpha == AlphaType::Opaque
            && texture.state.conversion.as_deref() == conversion.as_deref();
        if !same {
            return Err(ImageError::Invalid);
        }
        self.convert_video_frame(texture, frame, origin)
    }

    fn convert_video_frame(
        &mut self,
        texture: &Texture,
        frame: &VideoFrame<'_>,
        origin: [u32; 2],
    ) -> Result<(), ImageError> {
        let video = self
            .video
            .get_or_insert_with(|| VideoConverter::new(&self.device, &self.pipelines.layouts().video_planes));
        let (set, uploads) = video.take_set(&self.device, frame, origin).map_err(image_error)?;
        self.frame.record_clear_of(&self.device, &texture.texture);
        for upload in uploads {
            match upload {
                video::Upload::Plane(plane_texture, plane) => {
                    let copy = TexelCopy {
                        x: 0,
                        y: 0,
                        width: plane_texture.width(),
                        height: plane_texture.height(),
                    };
                    self.write_texels(&plane_texture, copy, plane.data, plane.stride);
                }
                video::Upload::Parameters(buffer, parameters) => {
                    self.write_buffer(&buffer, bytemuck::cast_slice(parameters.as_slice()));
                }
            }
        }
        self.frame.counters.render_passes += 1;
        self.pipelines.make(&self.device, Key::Video);
        if let (Some(video), Some(pipeline)) = (&mut self.video, self.pipelines.get(Key::Video)) {
            video.record_pass(self.frame.encoder(&self.device), pipeline, set, &texture.view);
        }
        texture.state.texels_change();
        Ok(())
    }

    /// Records a copy of the bytes into the start of the buffer, through a staging buffer, at the place of the call.
    fn write_buffer(&mut self, buffer: &wgpu::Buffer, bytes: &[u8]) {
        let frame = &mut self.frame;
        let size = bytes.len();
        let staged = frame
            .staging
            .write(&self.device, &mut frame.counters, size as u64, |mut staging| {
                staging.slice(..size).copy_from_slice(bytes);
            });
        if let Some((staging, offset)) = staged {
            frame.counters.copies += 1;
            frame
                .encoder(&self.device)
                .copy_buffer_to_buffer(&staging, offset, buffer, 0, size as u64);
        }
    }

    /// The memory that the renderer holds, by kind: on the GPU, and the arrays of the frame in CPU memory, with the
    /// number of pipelines that it made. Cheap: it adds the sizes that the renderer keeps. The textures and atlases of
    /// the caller are not in it.
    pub fn memory_report(&self) -> MemoryReport {
        let buffer_bytes = |buffers: &[wgpu::Buffer]| buffers.iter().map(wgpu::Buffer::size).sum::<u64>();
        let replaced = self.replaced.iter().map(|replaced| match replaced {
            Replaced::Instances(_, buffer) | Replaced::Blurs(buffer) | Replaced::Filters(buffer) => (0, buffer.size()),
            Replaced::Gradients(texture) | Replaced::Kernels(texture) | Replaced::Alphas(_, texture) => {
                (mipmap::texture_bytes(texture), 0)
            }
        });
        let (replaced_textures, replaced_buffers) =
            replaced.fold((0, 0), |sums, bytes| (sums.0 + bytes.0, sums.1 + bytes.1));
        let data_textures = [&self.gradient_texture, &self.kernel_texture]
            .into_iter()
            .flatten()
            .chain(&self.alpha_textures)
            .map(|data| mipmap::texture_bytes(&data.texture))
            .sum::<u64>();
        MemoryReport {
            staging: self.frame.staging.bytes(),
            readback: self.readback_buffer.as_ref().map_or(0, wgpu::Buffer::size),
            pool_free: self.pool.free_bytes(),
            pool_in_use: self.pool.in_use_bytes(),
            data_textures: data_textures + replaced_textures,
            instance_buffers: self.origins.buffer.size().saturating_add(if self.frame_data_in_place {
                self.frame.instance_buffers.bytes()
            } else {
                buffer_bytes(&self.instance_buffers)
                    + buffer_bytes(&self.quad_buffers)
                    + buffer_bytes(&self.image_buffers)
                    + [&self.blur_buffer, &self.filter_buffer]
                        .into_iter()
                        .flatten()
                        .map(wgpu::Buffer::size)
                        .sum::<u64>()
                    + replaced_buffers
            }),
            video_planes: self.video.as_ref().map_or(0, VideoConverter::pool_bytes),
            shadow_cache: self.shadow_cache.as_ref().map_or(0, ShadowCache::page_bytes),
            shadow_scratch: self.shadow_cache.as_ref().map_or(0, ShadowCache::scratch_bytes),
            atlas_pages: self.atlas_bytes.textures.load(Ordering::Relaxed),
            atlas_copies: self.atlas_bytes.copies.load(Ordering::Relaxed),
            live_textures: self.live_textures(),
            cpu_arrays: self.array_bytes().1,
            pipelines: self.pipelines.count() as u32,
        }
    }

    /// Gives back the memory that the next frame can make again cheaply: the staging buffers, the buffer of read backs,
    /// the free textures of the pool, the data textures and the buffers of instances, the textures of planes of video
    /// frames, the page and the scratch textures of the cache of shadows with all its regions, and the arrays of the
    /// frame in CPU memory. Submits the pending frame first, so that none of them holds its data. The pipelines stay,
    /// and so do the bind groups that the textures of the caller hold. For a tab that goes to the background, and when
    /// the system is low on memory.
    ///
    /// Returns the memory before, and what it gave back by kind. The GPU frees the memory once it is done with the work
    /// that reads it.
    pub fn trim(&mut self) -> (MemoryReport, MemoryReport) {
        self.release(true)
    }

    /// Gives back what `trim()` gives back, but keeps a small shadow cache page and its regions.
    pub fn release_idle(&mut self) -> (MemoryReport, MemoryReport) {
        if self.has_pending_work() {
            return (self.memory_report(), MemoryReport::default());
        }
        self.release(false)
    }

    pub fn has_pending_work(&self) -> bool {
        !self.frame.is_empty()
            || !self.atlas_pages.is_empty()
            || !self.frame_data_is_empty()
            || !self.replaced.is_empty()
            || self.shadow_cache.as_ref().is_some_and(ShadowCache::has_work)
    }

    fn release(&mut self, with_cache: bool) -> (MemoryReport, MemoryReport) {
        self.flush();
        let before = self.memory_report();
        self.frame.staging.trim();
        self.frame.instance_buffers.clear();
        self.readback_buffer = None;
        self.pool.trim();
        self.gradient_texture = None;
        self.kernel_texture = None;
        self.alpha_textures.clear();
        self.clear_instance_buffers();
        self.first_instance_buffers = FirstInstanceBuffers::default();
        if let Some(video) = &mut self.video {
            video.trim();
        }
        if let Some(cache) = &mut self.shadow_cache {
            if with_cache {
                cache.trim();
            } else {
                cache.release_idle();
            }
        }
        self.update_clip_bind_group();
        self.drop_arrays();
        let after = self.memory_report();
        (before, before.minus(&after))
    }

    fn clear_instance_buffers(&mut self) {
        self.instance_buffers.clear();
        self.quad_buffers.clear();
        self.image_buffers.clear();
        self.blur_buffer = None;
        self.filter_buffer = None;
    }

    fn update_clip_bind_group(&mut self) {
        let data = self
            .gradient_texture
            .as_ref()
            .map_or(&self.empty_gradient_texture, |texture| &texture.texture);
        self.clip_bind_group = create_clip_bind_group(
            &self.device,
            &self.clip_bind_group_layout,
            data,
            &[],
            (&self.empty_view, &self.empty_view),
            &self.origins.buffer,
            (self.shadow_page_view(), &self.bilinear_sampler),
        );
    }

    fn shadow_page_view(&self) -> &wgpu::TextureView {
        self.shadow_cache
            .as_ref()
            .and_then(ShadowCache::page)
            .map_or(&self.empty_view, |page| &page.view)
    }

    fn array_bytes(&self) -> (u64, u64) {
        fn bytes<T>(array: &Vec<T>) -> (u64, u64) {
            let size = size_of::<T>() as u64;
            (array.len() as u64 * size, array.capacity() as u64 * size)
        }
        let alphas = self.alpha_bytes.iter().enumerate().map(|(index, array)| {
            let (used, held) = bytes(array);
            (if index < self.used_alpha_textures { used } else { 0 }, held)
        });
        [
            bytes(&self.instances),
            bytes(&self.quads),
            bytes(&self.images),
            bytes(&self.blur_instances),
            bytes(&self.filter_instances),
            bytes(&self.gradient_texels),
            bytes(&self.kernels.texels),
        ]
        .into_iter()
        .chain(alphas)
        .fold((0, 0), |sums, bytes| (sums.0 + bytes.0, sums.1 + bytes.1))
    }

    fn drop_arrays(&mut self) {
        self.instances = Vec::new();
        self.quads = Vec::new();
        self.images = Vec::new();
        self.blur_instances = Vec::new();
        self.filter_instances = Vec::new();
        self.gradient_texels = Vec::new();
        self.kernels = KernelTable::default();
        self.alpha_bytes = Vec::new();
    }

    /// Runs after the submission of a frame, while the arrays hold its data.
    fn drop_idle_frame_data(&mut self) {
        let now = Instant::now();
        let keeps = move |needed_at: &mut Instant, (needed, held, first): (u64, u64, u64)| {
            if held <= first || needed * 4 > held {
                *needed_at = now;
            }
            now.duration_since(*needed_at) < FRAME_DATA_KEEP_TIME
        };
        let texel = size_of::<[f32; 4]>() as u64;
        let data_bytes = |data: &DataTexture| mipmap::texture_bytes(&data.texture);
        let buffer_bytes = |buffer: &Option<wgpu::Buffer>, first| buffer.as_ref().map_or(first, wgpu::Buffer::size);
        let gradients = (
            self.gradient_texels.len() as u64 * texel,
            self.gradient_texture.as_ref().map_or(0, data_bytes),
            u64::from(GRADIENT_TEXTURE_WIDTH * FIRST_GRADIENT_TEXTURE_ROWS) * texel,
        );
        if !keeps(&mut self.data_needed.gradients, gradients) {
            self.gradient_texture = None;
            self.update_clip_bind_group();
        }
        let used: usize = self.alpha_bytes[..self.used_alpha_textures].iter().map(Vec::len).sum();
        let alphas = (
            used as u64,
            self.alpha_textures.iter().map(data_bytes).sum(),
            u64::from(ALPHA_TEXTURE_WIDTH * FIRST_ALPHA_TEXTURE_ROWS),
        );
        if !keeps(&mut self.data_needed.alphas, alphas) {
            self.alpha_textures.clear();
        }
        let kernels = (
            self.kernels.texels.len() as u64 * texel,
            self.kernel_texture.as_ref().map_or(0, data_bytes),
            u64::from(KERNEL_TEXTURE_WIDTH * FIRST_KERNEL_TEXTURE_ROWS) * texel,
        );
        if !keeps(&mut self.data_needed.kernels, kernels) {
            self.kernel_texture = None;
        }
        let blurs = (
            size_of_val(self.blur_instances.as_slice()) as u64,
            buffer_bytes(&self.blur_buffer, self.first_instance_buffers.blur_bytes),
            FIRST_BUFFER_SIZE,
        );
        if !keeps(&mut self.data_needed.blurs, blurs) {
            self.blur_buffer = None;
            self.first_instance_buffers.blur_bytes = 0;
        }
        let filters = (
            size_of_val(self.filter_instances.as_slice()) as u64,
            buffer_bytes(&self.filter_buffer, self.first_instance_buffers.filter_bytes),
            FIRST_BUFFER_SIZE,
        );
        if !keeps(&mut self.data_needed.filters, filters) {
            self.filter_buffer = None;
            self.first_instance_buffers.filter_bytes = 0;
        }
        let instance_buffers = [
            (
                &self.instance_buffers,
                size_of_val(self.instances.as_slice()),
                size_of::<Instance>(),
            ),
            (
                &self.quad_buffers,
                size_of_val(self.quads.as_slice()),
                size_of::<QuadInstance>(),
            ),
            (
                &self.image_buffers,
                size_of_val(self.images.as_slice()),
                size_of::<ImageInstance>(),
            ),
        ];
        let instances = instance_buffers
            .iter()
            .zip(self.first_instance_buffers.entries)
            .filter(|((buffers, ..), first)| !buffers.is_empty() || *first > 0)
            .fold((0, 0, 0), |sums, ((buffers, used, size), first)| {
                let held = if buffers.is_empty() {
                    (first * size) as u64
                } else {
                    buffers.iter().map(wgpu::Buffer::size).sum()
                };
                (
                    sums.0 + *used as u64,
                    sums.1 + held,
                    sums.2 + (FIRST_INSTANCE_ENTRIES * size) as u64,
                )
            });
        if !keeps(&mut self.data_needed.instances, instances) {
            self.instance_buffers.clear();
            self.quad_buffers.clear();
            self.image_buffers.clear();
            self.first_instance_buffers.entries = [0; 3];
        }
        let (used, held) = self.array_bytes();
        if !keeps(&mut self.data_needed.arrays, (used, held, KEPT_ARRAY_BYTES)) {
            self.drop_arrays();
        }
        // An idle renderer runs no rounds of the pool, so free textures also go by time.
        self.pool.drop_idle(FRAME_DATA_KEEP_TIME);
        if let Some(video) = &mut self.video {
            video.drop_idle(FRAME_DATA_KEEP_TIME);
        }
        if now.duration_since(self.readback_used_at) >= FRAME_DATA_KEEP_TIME {
            self.readback_buffer = None;
        }
    }

    /// Alpha and LCD mask pages are never draw targets. Color atlas pages also support rendering.
    pub(crate) fn create_atlas_texture(&self, format: AtlasFormat, width: u32, height: u32) -> Texture {
        let texture = match format {
            AtlasFormat::Color => self.create_texture(width, height),
            AtlasFormat::Mask | AtlasFormat::LcdMask => {
                let (label, texel_format) = match format {
                    AtlasFormat::LcdMask => ("compositor_renderer LCD mask atlas", wgpu::TextureFormat::Rgba8Unorm),
                    _ => ("compositor_renderer mask atlas", wgpu::TextureFormat::R8Unorm),
                };
                let usage = wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST;
                self.make_movable_texture(label, (width, height), texel_format, usage, self.count_texture())
            }
        };
        self.make_texel_bind_group(&texture);
        texture
    }

    fn make_texel_bind_group(&self, texture: &Texture) {
        let bind_group = create_quad_bind_group(&self.device, &self.quad_bind_group_layout, &texture.texture);
        let _ = texture.state.texel_bind_group.set(bind_group);
    }

    /// A texture with the size, format, usages, alpha type and conversion of `texture`, whose texels `copy_texels()` copies separately.
    pub fn create_texture_like(&self, texture: &Texture) -> Option<Texture> {
        let source = &texture.texture;
        if !source
            .usage()
            .contains(wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST)
            || source.mip_level_count() != 1
        {
            return None;
        }
        let (_, label) = texture.state.allocation_info()?;
        let live = self.try_count_texture()?;
        let size = (source.width(), source.height());
        let new_texture = self
            .make_movable_texture(label, size, source.format(), source.usage(), live)
            .with_source(texture.state.alpha, texture.state.conversion.clone())
            .with_sampling_layout_of(texture);
        if texture.texel_bind_group().is_some() {
            self.make_texel_bind_group(&new_texture);
        }
        Some(new_texture)
    }

    pub fn texture_allocation_id(name: &str) -> Option<u64> {
        name.rsplit_once(" #")?.1.parse().ok()
    }

    pub fn shadow_page_allocation_id(&self) -> Option<u64> {
        self.shadow_cache.as_ref()?.page().map(|page| page.allocation_id)
    }

    pub fn release_shadow_page(&mut self) {
        if let Some(cache) = &mut self.shadow_cache {
            cache.trim();
            self.update_clip_bind_group();
        }
    }

    pub fn move_shadow_page(&mut self) {
        if self.shadow_cache.as_mut().is_some_and(ShadowCache::move_page) {
            self.update_clip_bind_group();
        }
    }

    /// Both textures must have the same size and format and allow the copy. Answers false, and copies nothing, otherwise.
    pub fn copy_texels(&mut self, source: &Texture, destination: &Texture) -> bool {
        let (from, to) = (&source.texture, &destination.texture);
        if from == to
            || from.size() != to.size()
            || from.format() != to.format()
            || !from.usage().contains(wgpu::TextureUsages::COPY_SRC)
            || !to.usage().contains(wgpu::TextureUsages::COPY_DST)
        {
            return false;
        }
        destination.texels_change();
        self.copy_texture(source, destination);
        true
    }

    /// Copies all texels of `source` to the top-left corner of `destination`, which must be at least as large.
    pub(crate) fn copy_texture(&mut self, source: &Texture, destination: &Texture) {
        self.record_atlas_uploads();
        self.frame.settle(&self.device);
        self.frame.encoder(&self.device).copy_texture_to_texture(
            source.texture.as_image_copy(),
            destination.texture.as_image_copy(),
            source.texture.size(),
        );
    }

    /// The texture must have `TEXTURE_FORMAT` or `EXTENDED_TEXTURE_FORMAT` and the renderer's render-target usages.
    pub fn wrap_texture(&self, texture: wgpu::Texture) -> Option<Texture> {
        let usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
        if !sampling::image_sampleable(&texture) || !texture.usage().contains(usage) {
            return None;
        }
        let live = self.try_count_texture()?;
        Some(self.wrap_texture_with_count(texture, live))
    }

    fn make_movable_texture(
        &self,
        label: &'static str,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
        mut live: LiveTexture,
    ) -> Texture {
        let (name, id) = gpu::texture_allocation_name(label);
        let texture = gpu::texture(&self.device, &name, size, format, usage);
        live.allocation = Some((id, label));
        self.wrap_texture_with_count(texture, live)
    }

    fn wrap_texture_with_count(&self, texture: wgpu::Texture, live: LiveTexture) -> Texture {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = gpu::texture_bind_group(
            &self.device,
            "compositor_renderer texture",
            &self.texture_bind_group_layout,
            &view,
            Some(&self.bilinear_sampler),
        );
        Texture {
            texture,
            view,
            bind_group,
            state: Arc::new(TextureState::new(Arc::new(live))),
            gain_map: None,
        }
    }

    pub fn live_textures(&self) -> u32 {
        self.live_textures.load(Ordering::Relaxed)
    }

    fn count_texture(&self) -> LiveTexture {
        self.live_textures.fetch_add(1, Ordering::Relaxed);
        LiveTexture {
            count: self.live_textures.clone(),
            allocation: None,
        }
    }

    fn try_count_texture(&self) -> Option<LiveTexture> {
        self.live_textures
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_LIVE_TEXTURES).then(|| count + 1)
            })
            .ok()?;
        Some(LiveTexture {
            count: self.live_textures.clone(),
            allocation: None,
        })
    }

    /// The pixels are copied into a staging buffer at once. They land in the texture after work recorded before the call.
    pub fn upload(&mut self, texture: &Texture, rect: IntRect, pixels: &[u8], stride: usize) {
        let Some(copy) = TexelCopy::new(texture, rect, pixels.len(), stride) else {
            return;
        };
        texture.state.texels_change();
        self.record_atlas_uploads_into(&texture.texture);
        self.frame.record_clear_of(&self.device, &texture.texture);
        self.write_texels(&texture.texture, copy, pixels, stride);
    }

    pub(crate) fn write_texels(&mut self, texture: &wgpu::Texture, copy: TexelCopy, pixels: &[u8], stride: usize) {
        let bytes_per_texel = texture.format().block_copy_size(None).unwrap_or(4) as usize;
        let row_size = copy.width as usize * bytes_per_texel;
        // A copy from a buffer needs rows padded to 256 bytes.
        let padded_row_size = row_size.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let band_height = (self.frame.staging.max_write() / padded_row_size).max(1) as u32;
        for band_top in (0..copy.height).step_by(band_height as usize) {
            let band = TexelCopy {
                y: copy.y + band_top,
                height: band_height.min(copy.height - band_top),
                ..copy
            };
            let rows = &pixels[band_top as usize * stride..];
            let size = padded_row_size * band.height as usize;
            let frame = &mut self.frame;
            let staged = frame
                .staging
                .write(&self.device, &mut frame.counters, size as u64, |mut staging| {
                    if stride == padded_row_size {
                        let length = size - padded_row_size + row_size;
                        staging.slice(..length).copy_from_slice(&rows[..length]);
                        return;
                    }
                    for row in 0..band.height as usize {
                        let start = row * padded_row_size;
                        staging
                            .slice(start..start + row_size)
                            .copy_from_slice(&rows[row * stride..][..row_size]);
                    }
                });
            let Some((buffer, offset)) = staged else {
                return;
            };
            frame.counters.copies += 1;
            frame.encoder(&self.device).copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(padded_row_size as u32),
                        rows_per_image: None,
                    },
                },
                band.texture_info(texture),
                band.extent(),
            );
        }
    }

    /// Row y of the rect goes to `pixels[y * stride]`. This blocks until the GPU is done.
    /// Extended sRGB texels are returned as raw half floats.
    pub fn read_back(
        &mut self,
        texture: &Texture,
        rect: IntRect,
        pixels: &mut [u8],
        stride: usize,
    ) -> Result<(), ReadbackError> {
        let Some(copy) = TexelCopy::new(texture, rect, pixels.len(), stride) else {
            return Ok(());
        };
        self.read_rows(texture, copy, |row, texels| {
            pixels[row * stride..][..texels.len()].copy_from_slice(texels);
        })
    }

    /// Gives the texels of each row of the rect to `visit`, with the index of the row in the rect. The rows come from
    /// the top down. This blocks until the GPU is done.
    pub fn read_back_rows(
        &mut self,
        texture: &Texture,
        rect: IntRect,
        visit: impl FnMut(usize, &[u8]),
    ) -> Result<(), ReadbackError> {
        let row_size = usize::try_from(rect.width).unwrap_or(0) * texture.bytes_per_texel();
        let Some(copy) = TexelCopy::new(texture, rect, usize::MAX, row_size) else {
            return Ok(());
        };
        self.read_rows(texture, copy, visit)
    }

    fn read_rows(
        &mut self,
        texture: &Texture,
        copy: TexelCopy,
        mut visit: impl FnMut(usize, &[u8]),
    ) -> Result<(), ReadbackError> {
        // A copy to a buffer needs rows padded to 256 bytes. Large rects go through the buffer in bands to fit its size limit.
        let row_size = copy.width as usize * texture.bytes_per_texel();
        let padded_row_size = row_size.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let max_buffer_size = self.device.limits().max_buffer_size;
        let max_rows = (max_buffer_size / padded_row_size as u64).max(1);
        let band_height = copy.height.min(u32::try_from(max_rows).unwrap_or(u32::MAX));
        let size = (padded_row_size * band_height as usize) as u64;
        self.readback_used_at = Instant::now();
        let buffer = match &self.readback_buffer {
            Some(buffer) if buffer.size() >= size => buffer.clone(),
            _ => {
                self.frame.counters.buffers_made += 1;
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("compositor_renderer read back"),
                    size: size.next_power_of_two().min(max_buffer_size).max(size),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                self.readback_buffer = Some(buffer.clone());
                buffer
            }
        };
        let result = (0..copy.height).step_by(band_height as usize).try_for_each(|band_top| {
            let band = TexelCopy {
                y: copy.y + band_top,
                height: band_height.min(copy.height - band_top),
                ..copy
            };
            self.read_band(texture, &band, &buffer, padded_row_size)?;
            let mapped = buffer
                .slice(..padded_row_size as u64 * u64::from(band.height))
                .get_mapped_range()
                .map_err(|_| ReadbackError)?;
            for (row, source) in mapped.chunks(padded_row_size).enumerate() {
                visit(band_top as usize + row, &source[..row_size]);
            }
            drop(mapped);
            buffer.unmap();
            Ok(())
        });
        // A failed buffer can be mapped or have a map pending, so a later copy into it would fail.
        if buffer.size() > MAX_KEPT_READBACK_BYTES || result.is_err() {
            self.readback_buffer = None;
        }
        result
    }

    /// Starts the readback without waiting for the map. A rect that does not fit in one buffer is rejected.
    pub fn start_read_back(&mut self, texture: &Texture, rect: IntRect) -> Option<PendingReadBack> {
        let row_size = usize::try_from(rect.width).ok()? * texture.bytes_per_texel();
        let copy = TexelCopy::new(texture, rect, row_size * usize::try_from(rect.height).ok()?, row_size)?;
        let padded_row_size = row_size.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let size = padded_row_size as u64 * u64::from(copy.height);
        if size > self.device.limits().max_buffer_size {
            return None;
        }
        self.frame.counters.buffers_made += 1;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor_renderer read back"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.record_atlas_uploads();
        self.frame.settle(&self.device);
        self.frame.encoder(&self.device).copy_texture_to_buffer(
            copy.texture_info(&texture.texture),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_size as u32),
                    rows_per_image: None,
                },
            },
            copy.extent(),
        );
        let submission = self.flush()?;
        let (sender, mapped) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            // The receiver goes away where the read back is dropped unfinished.
            let _ = sender.send(result);
        });
        Some(PendingReadBack {
            buffer,
            copy,
            row_size,
            padded_row_size,
            submission,
            mapped,
        })
    }

    /// Row y of the rect goes to `pixels[y * stride]`. The result says whether the call waited for the GPU.
    pub fn finish_read_back(
        &self,
        pending: PendingReadBack,
        pixels: &mut [u8],
        stride: usize,
    ) -> Result<bool, ReadbackError> {
        let height = pending.copy.height as usize;
        assert!(
            stride >= pending.row_size && pixels.len() >= stride * (height - 1) + pending.row_size,
            "pixel memory is too small"
        );
        let mut waited = false;
        let result = match pending.mapped.try_recv() {
            Ok(result) => result,
            Err(_) => {
                waited = true;
                self.device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(pending.submission),
                        timeout: None,
                    })
                    .map_err(|_| ReadbackError)?;
                pending.mapped.try_recv().map_err(|_| ReadbackError)?
            }
        };
        result.map_err(|_| ReadbackError)?;
        let mapped = pending.buffer.slice(..).get_mapped_range().map_err(|_| ReadbackError)?;
        for (row, source) in mapped.chunks(pending.padded_row_size).take(height).enumerate() {
            pixels[row * stride..][..pending.row_size].copy_from_slice(&source[..pending.row_size]);
        }
        Ok(waited)
    }

    fn read_band(
        &mut self,
        texture: &Texture,
        band: &TexelCopy,
        buffer: &wgpu::Buffer,
        padded_row_size: usize,
    ) -> Result<(), ReadbackError> {
        self.record_atlas_uploads();
        self.frame.settle(&self.device);
        self.frame.encoder(&self.device).copy_texture_to_buffer(
            band.texture_info(&texture.texture),
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_size as u32),
                    rows_per_image: None,
                },
            },
            band.extent(),
        );
        let submission = self.flush().ok_or(ReadbackError)?;
        let (sender, receiver) = std::sync::mpsc::channel();
        let size = padded_row_size as u64 * u64::from(band.height);
        buffer.slice(..size).map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .map_err(|_| ReadbackError)?;
        receiver
            .try_recv()
            .map_err(|_| ReadbackError)?
            .map_err(|_| ReadbackError)
    }

    /// The frame data and new shadow regions are ready before the work that reads them. Returns the submission index.
    pub fn flush(&mut self) -> Option<wgpu::SubmissionIndex> {
        self.flush_with([])
    }

    /// Submits the caller's command buffers after the renderer's, even where no work is pending.
    pub fn flush_with(&mut self, last: impl IntoIterator<Item = wgpu::CommandBuffer>) -> Option<wgpu::SubmissionIndex> {
        self.record_atlas_uploads();
        // The early encoder holds copies of frame data and the passes that make new regions of the cache of shadows.
        // The passes read the data of the frame and go after its copies.
        let regions = self.take_shadow_regions();
        let data = self.write_frame_data(regions.is_some());
        let data = self.record_shadow_regions(data, regions);
        let (first, work) = self.frame.finish(&self.device);
        let mut command_buffers: Vec<wgpu::CommandBuffer> = first.into_iter().chain(data).chain(work).collect();
        command_buffers.extend(last);
        if command_buffers.is_empty() {
            self.frame.instance_buffers.return_taken();
            self.end_frame_data(false);
            return None;
        }
        self.frame.staging.unmap_written();
        self.frame.instance_buffers.unmap_taken();
        let submission = self.queue.submit(command_buffers);
        self.frame.staging.map_again();
        self.frame.instance_buffers.map_again();
        self.frame.counters.submissions += 1;
        self.end_frame_data(true);
        if self.shadow_cache.as_mut().is_some_and(ShadowCache::end_frame) {
            self.update_clip_bind_group();
        }
        Some(submission)
    }

    /// The buffer must not depend on work of the renderer that has yet to be submitted.
    pub fn put_first(&mut self, command_buffer: wgpu::CommandBuffer) {
        self.frame.put_first(command_buffer);
    }

    /// A caller that hands the texture to another API must record the transition here so wgpu tracks the state.
    pub fn transition(&mut self, texture: &Texture, state: wgpu::TextureUses) {
        self.frame.record_clear_of(&self.device, &texture.texture);
        self.frame.encoder(&self.device).transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &texture.texture,
                selector: None,
                state,
            }),
        );
    }

    pub(crate) fn queue_atlas_page(&mut self, page: Arc<Mutex<PageTexels>>) {
        self.atlas_pages.push(page);
    }

    pub(crate) fn record_atlas_uploads(&mut self) {
        if !self.atlas_pages.is_empty() {
            let pages = std::mem::take(&mut self.atlas_pages);
            self.record_page_changes(pages);
        }
    }

    fn record_atlas_uploads_into(&mut self, texture: &wgpu::Texture) {
        let is_page = |page: &Arc<Mutex<PageTexels>>| page.lock().is_ok_and(|page| page.texture() == texture);
        if self.atlas_pages.iter().any(is_page) {
            self.record_atlas_uploads();
        }
    }

    pub(crate) fn before_atlas_upload(&mut self, texture: &wgpu::Texture) {
        self.frame.record_clear_of(&self.device, texture);
    }

    /// True only when a clear of the whole texture to transparent black is waiting for the next draw list.
    pub fn is_cleared_to_transparent(&self, texture: &Texture) -> bool {
        self.frame.clear_waiting_for(&texture.texture) == Some(wgpu::Color::TRANSPARENT)
    }

    pub fn frame_counters(&self) -> FrameCounters {
        self.frame.counters
    }

    /// Runs a draw list on the target: records its passes into the pending frame, see frame.rs. Later draw lists may
    /// sample the target. Nothing is drawn into a texture that only holds decoded pixels or mask coverage.
    pub fn render(&mut self, target: &Texture, draws: &[Draw]) {
        let whole = TargetPart {
            x: 0,
            y: 0,
            width: target.width(),
            height: target.height(),
        };
        self.render_part(target, whole, draws);
    }

    /// The draws are in the space of the larger target, and the texture receives only the pixels covered by `part`.
    pub fn render_part(&mut self, target: &Texture, part: TargetPart, draws: &[Draw]) {
        self.last_stats = RenderStats::default();
        let space = part_space(part, (target.width(), target.height()));
        let max_side = i64::from(self.max_texture_size());
        if !target.texture.usage().contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            || !is_color_format(target.texture.format())
            || part.width == 0
            || part.height == 0
            || space[2] - space[0] > max_side
            || space[3] - space[1] > max_side
        {
            self.last_stats.invalid_render_draws = u32::from(!draws.is_empty());
            return;
        }
        target.state.texels_change();
        self.record_atlas_uploads();
        // A frame holds the origins of a few parts. A list into another part goes into a new frame.
        if self.origins.slot(part).is_none() {
            self.frame.counters.origin_flushes = self.frame.counters.origin_flushes.saturating_add(1);
            self.flush();
        }
        let texture_edges = [
            i64::from(part.x),
            i64::from(part.y),
            i64::from(part.x) + i64::from(target.width()),
            i64::from(part.y) + i64::from(target.height()),
        ];
        let mut leading = leading_clear(draws, space, texture_edges);
        // A list into a small texture draws its clear as a fill where a clear must not share a render pass with draws.
        let mut first_clear = None;
        let texels = u64::from(target.width()) * u64::from(target.height());
        if self.frame.clear_alone && texels <= MAX_FILLED_CLEAR_TEXELS {
            let draws_more = leading
                .skipped
                .iter()
                .flatten()
                .max()
                .is_some_and(|last| last + 1 < draws.len());
            if let wgpu::LoadOp::Clear(color) = leading.load
                && (draws_more || leading.outside_fill.is_some())
            {
                (leading.load, first_clear) = (wgpu::LoadOp::Load, Some(color));
            }
            if matches!(leading.load, wgpu::LoadOp::Load) {
                let waiting = self.frame.take_clear_of(&target.texture);
                first_clear = first_clear.or(waiting);
            }
        }
        let mut start = ListStart {
            leading,
            first_clear,
            scissor: None,
            clip: None,
        };
        let mut draws = draws;
        let mut retry = true;
        let mut retry_filter = true;
        let mut segment = draws.len();
        loop {
            if let Some(first) = draws[..segment]
                .iter()
                .position(|draw| sampling::needs_preparation(*draw, target))
            {
                if first == 0 {
                    let bounds = geometry::intersect(clamp_to_space(start.scissor, space), texture_edges);
                    if let Some(bounds) = bounds {
                        self.record_leading(target, part, start);
                        start.continue_after(&[]);
                        self.with_prepared_sources(draws[0], target, |renderer, draw| {
                            renderer.render_scissored_draw(target, part, start, draw, vec![bounds]);
                        });
                    }
                    start.continue_after(&draws[..1]);
                    draws = &draws[1..];
                    if draws.is_empty() {
                        break;
                    }
                    segment = draws.len();
                    retry_filter = true;
                    retry = true;
                    continue;
                }
                segment = first;
            }
            let frame_had_data = !self.frame_data_is_empty();
            let filter_refusals = self.pool.paint_refusals();
            let list = self.plan(target, part, &draws[..segment], start, retry);
            let refusals = self.pool.paint_refusals() - filter_refusals;
            if refusals != 0 && (retry_filter || list.batches.filter_jobs.len() > 1) {
                if !retry_filter {
                    segment = list.consumed / 2;
                }
                self.abandon(list);
                self.pool.trim();
                self.retire_paint_memory();
                self.frame.counters.filter_memory_waits += 1;
                retry_filter = false;
                continue;
            }
            let reason = list.batches.shadow_retry;
            // Earlier lists can leave too little room for this one. Retry once with a fresh batch.
            if retry
                && (matches!(
                    reason,
                    Some(PlacementFailure::Pressure | PlacementFailure::Grow | PlacementFailure::Allocation)
                ) || (list.batches.over_budget() && frame_had_data))
            {
                self.frame.counters.shadow_pressure_retries += u64::from(reason == Some(PlacementFailure::Pressure));
                self.frame.counters.shadow_growth_retries += u64::from(reason == Some(PlacementFailure::Grow));
                self.abandon(list);
                self.flush();
                retry = false;
                continue;
            }
            if list.batches.over_budget() && list.consumed > 1 {
                segment = list.consumed / 2;
                self.abandon(list);
                self.flush();
                self.last_stats.render_list_splits += 1;
                continue;
            }
            let consumed = if list.batches.region_refusals != 0
                || (reason.is_some_and(|reason| reason != PlacementFailure::Allocation) && list.consumed == 0)
            {
                let leaves = &draws[..list.consumed.max(1).min(segment)];
                let region = geometry::intersect(list.batches.scissor, list.batches.part);
                if let ([draw], Some(region)) = (leaves, region)
                    && let Some(parts) = split_render_region(region)
                {
                    self.abandon(list);
                    self.flush();
                    self.render_draw_parts(target, part, start, *draw, parts);
                    1
                } else {
                    self.record_segment(target, part, start, list, refusals)
                }
            } else {
                self.record_segment(target, part, start, list, refusals)
            };
            if consumed == draws.len() {
                break;
            }
            start.continue_after(&draws[..consumed]);
            draws = &draws[consumed..];
            segment = draws.len();
            retry_filter = true;
            if self.flush().is_some() {
                self.frame.counters.shadow_list_breaks += 1;
            }
            retry = false;
        }
    }

    fn record_segment(
        &mut self,
        target: &Texture,
        part: TargetPart,
        start: ListStart<'_>,
        mut list: PlannedList<'_>,
        refusals: u64,
    ) -> usize {
        if list.consumed == 0 && list.batches.shadow_retry.is_some() {
            list.batches.region_refusals += 1;
            list.consumed = 1;
        }
        self.frame.counters.filters_over_memory_limit += refusals;
        let origin_offset = self.origins.slot(part).unwrap_or(0);
        let consumed = list.consumed;
        self.record(target, (part, origin_offset), start.leading.load, list);
        consumed
    }

    fn render_draw_parts(
        &mut self,
        target: &Texture,
        part: TargetPart,
        mut start: ListStart<'_>,
        draw: Draw<'_>,
        parts: [Edges; 2],
    ) {
        self.record_leading(target, part, start);
        start.continue_after(&[]);

        let snapshot;
        let backdrop;
        let draw = if let Draw::BackdropFilter(filter) = draw
            && filter.source.is_none()
        {
            let Some(copy) = self.snapshot_render_target(target) else {
                self.last_stats.render_regions_omitted_under_pressure += 1;
                return;
            };
            snapshot = copy;
            backdrop = BackdropFilter {
                source: Some(BackdropTexture {
                    texture: &snapshot,
                    x: part.x,
                    y: part.y,
                }),
                backdrop: filter
                    .backdrop
                    .or_else(|| geometry::to_int_rect([0, 0, i64::from(part.width), i64::from(part.height)])),
                ..*filter
            };
            Draw::BackdropFilter(&backdrop)
        } else {
            draw
        };
        self.last_stats.render_region_splits += 1;
        self.render_scissored_draw(target, part, start, draw, Vec::from(parts));
    }

    fn record_leading(&mut self, target: &Texture, part: TargetPart, start: ListStart<'_>) {
        let leading = ListStart {
            scissor: None,
            clip: None,
            ..start
        };
        let list = self.plan(target, part, &[], leading, false);
        self.record_segment(target, part, leading, list, 0);
    }

    fn render_scissored_draw(
        &mut self,
        target: &Texture,
        part: TargetPart,
        start: ListStart<'_>,
        draw: Draw<'_>,
        mut pending: Vec<Edges>,
    ) {
        while let Some(region) = pending.pop() {
            let Some(scissor) = geometry::to_int_rect(region) else {
                self.last_stats.invalid_render_draws += 1;
                continue;
            };
            let start = ListStart {
                scissor: Some(scissor),
                ..start
            };
            let draws = [draw];
            let refusals = self.pool.paint_refusals();
            let had_data = !self.frame_data_is_empty();
            let mut list = self.plan(target, part, &draws, start, true);
            if (had_data && list.batches.over_budget())
                || list.batches.shadow_retry.is_some()
                || self.pool.paint_refusals() > refusals
            {
                self.abandon(list);
                self.pool.trim();
                self.retire_paint_memory();
                list = self.plan(target, part, &draws, start, false);
            }
            if (list.batches.region_refusals != 0
                || list
                    .batches
                    .shadow_retry
                    .is_some_and(|reason| reason != PlacementFailure::Allocation))
                && let Some(parts) = split_render_region(region)
            {
                self.abandon(list);
                self.flush();
                if matches!(draw, Draw::BackdropFilter(filter) if filter.source.is_none()) {
                    self.render_draw_parts(target, part, start, draw, parts);
                    continue;
                }
                pending.extend(parts);
                self.last_stats.render_region_splits += 1;
            } else {
                let refusals = self.pool.paint_refusals() - refusals;
                self.record_segment(target, part, start, list, refusals);
            }
        }
    }

    /// Copies the target texels and keeps their sampling description.
    pub fn snapshot_render_target(&mut self, source: &Texture) -> Option<Texture> {
        let copy = self.allocate_sampling_texture(source.width(), source.height(), source.texture.format())?;
        self.copy_texels(source, &copy).then(|| {
            copy.with_source(source.state.alpha, source.state.conversion.clone())
                .with_sampling_layout_of(source)
        })
    }

    fn allocate_sampling_texture(&mut self, width: u32, height: u32, format: wgpu::TextureFormat) -> Option<Texture> {
        self.try_create_color_texture(width, height, format).or_else(|| {
            self.retire_paint_memory();
            self.try_create_color_texture(width, height, format)
        })
    }

    fn plan<'a>(
        &mut self,
        target: &Texture,
        part: TargetPart,
        draws: &[Draw<'a>],
        start: ListStart<'a>,
        retry_shadow_placement: bool,
    ) -> PlannedList<'a> {
        let ListStart {
            leading,
            first_clear,
            scissor,
            clip,
        } = start;
        // The cache of shadows makes its page before the first list that draws a shadow, and a larger one before the
        // first such list of a frame after its page was too small.
        if let Some(cache) = self.shadow_cache.as_mut()
            && draws.iter().any(|draw| matches!(draw, Draw::Shadow(_)))
            && cache.begin_list(retry_shadow_placement)
        {
            self.frame.counters.shadow_page_growths = cache.counters.growths;
            self.update_clip_bind_group();
        }
        let marks = self.data_marks();
        let space = part_space(part, (target.width(), target.height()));
        let (x, y) = (i64::from(part.x), i64::from(part.y));
        let part_edges = [x, y, x + i64::from(target.width()), y + i64::from(target.height())];
        let max_region_side = self.max_texture_size().min(blur::MAX_POOL_SIDE);
        let mut batches = Batches {
            instances: std::mem::take(&mut self.instances),
            quad_count: 0,
            quads_in_long_run: false,
            quads: std::mem::take(&mut self.quads),
            alpha_bytes: std::mem::take(&mut self.alpha_bytes),
            used_alpha_textures: self.used_alpha_textures,
            first_alpha_texture: None,
            alpha_texture_capacity: ALPHA_TEXTURE_WIDTH as usize * self.max_alpha_texture_rows() as usize,
            gradient_texels: std::mem::take(&mut self.gradient_texels),
            gradient_headers: std::mem::take(&mut self.gradient_headers),
            gradient_capacity: GRADIENT_TEXTURE_WIDTH as usize * self.max_gradient_texture_rows() as usize,
            conversion_headers: HashMap::new(),
            images: std::mem::take(&mut self.images),
            mip_jobs: Vec::new(),
            shadow_cache: self.shadow_cache.take(),
            shadow_retry: None,
            cached_shadows: 0,
            analytic_shadows: 0,
            cache_regions_placed: 0,
            kernels: std::mem::take(&mut self.kernels),
            max_region_side,
            zeros_under_shapes: self.frame.clear_alone,
            device: self.device.clone(),
            image_bindings: self.image_bindings.clone(),
            target: target.texture.clone(),
            last_mask_color: (Color::default(), 0, [0.0; 4]),
            steps: Vec::new(),
            space,
            whole: [0, 0, i64::from(part.width), i64::from(part.height)],
            part: part_edges,
            scissor: space,
            scissor_is_empty: false,
            requested_scissor: space,
            emitted_scissor: space,
            draw_target: Target::of_space(space),
            clips: Vec::new(),
            clip_indices: HashMap::new(),
            clip: None,
            clip_sides: Vec::new(),
            clip_has_sides: false,
            state_changed: false,
            data_refusals: 0,
            region_refusals: 0,
            invalid_draws: 0,
            unavailable_sources: 0,
            destination: DestinationReads::default(),
            target_copyable: target.texture.usage().contains(wgpu::TextureUsages::COPY_SRC),
            max_texture_side: self.max_texture_size(),
            target_readable: target.texture.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING),
            filter_jobs: Vec::new(),
            pattern: None,
            dual_source: self.dual_source,
            transparent_from: None,
        };
        if let wgpu::LoadOp::Clear(color) = leading.load
            && color.a == 0.0
        {
            batches.transparent_from = Some(batches.work_so_far());
        }
        // The gradients of a list are known by their addresses, which other lists can use for other gradients.
        batches.gradient_headers.clear();
        if let Some(color) = first_clear {
            batches.add_clear([color.r, color.g, color.b, color.a].map(|value| value as f32));
            if color.a == 0.0 {
                batches.transparent_from = Some(batches.work_so_far());
            }
        }
        if let Some((covered, color)) = leading.outside_fill {
            batches.add_clear_outside(covered, color.premultiplied());
        }
        if scissor.is_some() {
            batches.add(&Draw::SetScissor(scissor));
        }
        if clip.is_some() {
            batches.set_clip(clip);
        }
        let (mut index, mut run_end) = (0, 0);
        while index < draws.len() {
            if index >= run_end {
                let (length, quads) = quad_run(&draws[index..]);
                run_end = index + length;
                batches.quads_in_long_run = quads >= self.long_quad_run;
            }
            if is_mask_over(&draws[index]) {
                let end = draws[index..run_end]
                    .iter()
                    .position(|draw| !is_mask_over(draw))
                    .map_or(run_end, |length| index + length);
                batches.add_masks(&draws[index..end]);
                index = end;
                continue;
            }
            if !leading.skipped.contains(&Some(index)) {
                batches.add(&draws[index]);
                if batches.shadow_retry.is_some() {
                    break;
                }
            }
            index += 1;
        }
        let mut blur_instances = std::mem::take(&mut self.blur_instances);
        let mut resources = RegionResources {
            device: &self.device,
            pool: &mut self.pool,
            texture_layout: &self.texture_bind_group_layout,
            sampler: &self.bilinear_sampler,
        };
        let clip_pages = batches.place_clips(&mut resources);
        let destination_copy = if batches.destination.breaks.is_empty() {
            None
        } else {
            let copy = resources.pool.acquire(
                resources.device,
                resources.texture_layout,
                resources.sampler,
                BlurFormat::for_color_format(target.texture.format()),
                batches.destination.size,
            );
            if copy.is_none() {
                batches.region_refusals += 1;
                batches.steps.retain(|step| {
                    !matches!(
                        step,
                        Step::CopyDestination(_)
                            | Step::Rare {
                                pipeline: (_, Output::ReadsDestination),
                                ..
                            }
                    )
                });
            }
            copy
        };

        let mut filter_textures = FilterTextures::default();
        let mut filter_passes = Vec::new();
        let mut filter_instances = std::mem::take(&mut self.filter_instances);
        batches.place_filters(
            &mut resources,
            &mut filter_textures,
            &mut filter_passes,
            &mut filter_instances,
            &mut blur_instances,
        );
        PlannedList {
            batches,

            clip_pages,
            destination_copy,
            filter_textures,
            filter_passes,
            blur_instances,
            filter_instances,
            marks,
            consumed: index,
        }
    }

    /// Mip jobs are recorded even if the list is abandoned, because the textures already count those levels as generated.
    fn abandon(&mut self, list: PlannedList<'_>) {
        let PlannedList {
            mut batches,

            clip_pages,
            destination_copy,
            filter_textures,
            blur_instances,
            filter_instances,
            ..
        } = list;
        if !batches.mip_jobs.is_empty() {
            mipmap::prepare_pipelines(&self.device, &mut self.pipelines, &batches.mip_jobs);
            self.frame.settle(&self.device);
            let encoder = self.frame.encoder(&self.device);
            self.mip_generator
                .encode(&self.device, encoder, &self.pipelines, &batches.mip_jobs);
        }
        for page in clip_pages {
            self.pool.release(page.texture);
        }
        if let Some(copy) = destination_copy {
            self.pool.release(copy);
        }
        for texture in filter_textures.textures {
            self.pool.release(texture);
        }
        self.pool.end_round();
        self.give_back(&mut batches, blur_instances, filter_instances);
    }

    /// `origin_offset` selects the larger-target origin bound for the list. Preparation passes precede the draws.
    fn record(
        &mut self,
        target: &Texture,
        (part, origin_offset): (TargetPart, u32),
        load: wgpu::LoadOp<wgpu::Color>,
        list: PlannedList<'_>,
    ) {
        let pipelines_made = self.prepare_pipelines(&list);
        let PlannedList {
            mut batches,

            clip_pages,
            destination_copy,
            filter_textures,
            filter_passes,
            blur_instances,
            filter_instances,
            marks,
            ..
        } = list;
        let mut stats = RenderStats {
            instances: (batches.instances.len() - marks.instances) as u32 - batches.quad_count,
            quads: (batches.quads.len() - marks.quads) as u32 + batches.quad_count,
            alpha_textures: batches
                .first_alpha_texture
                .map_or(0, |first| batches.used_alpha_textures - first) as u32,
            gradients: batches.gradient_headers.len() as u32,
            render_regions_omitted_under_pressure: batches.data_refusals + batches.region_refusals,
            invalid_render_draws: batches.invalid_draws,
            render_sources_unavailable: batches.unavailable_sources,
            image_instances: (batches.images.len() - marks.images) as u32,
            shadows: batches.cached_shadows + batches.analytic_shadows,
            cached_shadows: batches.cached_shadows,
            cache_regions_placed: batches.cache_regions_placed,
            clips: batches.clips.len() as u32,
            clip_masks: batches.clips.iter().filter(|clip| clip.page.is_some()).count() as u32,
            clip_mask_bytes: clip_pages.iter().map(|page| page.texture.bytes()).sum(),
            filters: batches.filter_jobs.len() as u32,
            filter_passes: filter_passes.len() as u32,
            filter_texture_bytes: filter_textures.bytes(),
            upload_bytes: list_data_bytes(&batches, &blur_instances, &filter_instances, &marks),
            ..RenderStats::default()
        };
        // The arrays go back to the renderer at once, as the reservation below reads them.
        self.give_back(&mut batches, blur_instances, filter_instances);
        self.reserve_frame_resources();
        stats.pipelines_made = pipelines_made;
        let gradient_bind_group = self
            .gradient_texture
            .as_ref()
            .map_or(&self.empty_gradient_bind_group, |texture| &texture.bind_group);
        let data_texture = self
            .gradient_texture
            .as_ref()
            .map_or(&self.empty_gradient_texture, |texture| &texture.texture);
        let list_clip_group = (!clip_pages.is_empty() || destination_copy.is_some()).then(|| {
            let pages: Vec<&wgpu::TextureView> = clip_pages.iter().map(|page| &page.texture.view).collect();
            create_clip_bind_group(
                &self.device,
                &self.clip_bind_group_layout,
                data_texture,
                &pages,
                (
                    &self.empty_view,
                    destination_copy.as_ref().map_or(&self.empty_view, |copy| &copy.view),
                ),
                &self.origins.buffer,
                (self.shadow_page_view(), &self.bilinear_sampler),
            )
        });

        let layer_passes = batches
            .filter_jobs
            .iter()
            .filter(|job| !job.runs_at_break())
            .map(|job| job.passes.end)
            .max()
            .unwrap_or(0);
        let has_passes_before = !batches.mip_jobs.is_empty() || !clip_pages.is_empty() || layer_passes > 0;
        self.frame.begin_list(&self.device, &target.texture, !has_passes_before);
        let recording = filter::Recording {
            pipelines: &self.pipelines,
            textures: &filter_textures,
            instance_buffer: self.filter_buffer.as_ref(),
            blur_buffer: self.blur_buffer.as_ref(),
            data: gradient_bind_group,
            kernels: self
                .kernel_texture
                .as_ref()
                .map_or(&self.empty_gradient_bind_group, |texture| &texture.bind_group),
            empty: &self.empty_texture_bind_group,
            target: &target.bind_group,
            clear_alone: self.frame.clear_alone,
        };
        if has_passes_before {
            let clear_alone = self.frame.clear_alone;
            let mut encoder = self.frame.take_encoder(&self.device);
            stats.mip_levels_made =
                self.mip_generator
                    .encode(&self.device, &mut encoder, &self.pipelines, &batches.mip_jobs);
            for page in &clip_pages {
                let mut pass = blur::begin_pass(
                    &mut encoder,
                    "compositor_renderer clip masks",
                    &page.texture.view,
                    (true, clear_alone),
                );
                stats.draw_calls += self.encode_mask_steps(&mut pass, &page.steps);
            }
            stats.passes = stats.mip_levels_made + clip_pages.len() as u32;
            stats.draw_calls += recording.record(&mut encoder, &filter_passes[..layer_passes]);
            self.frame.put_encoder(encoder);
        }
        stats.passes += stats.filter_passes;
        self.frame.counters.render_passes += u64::from(stats.passes);
        let bindings = ListBindings {
            format: target.texture.format(),
            clip_group: list_clip_group.as_ref().unwrap_or(&self.clip_bind_group),
            origin_offset,
            part: PartOfTarget::new(part, batches.space, (target.width(), target.height())),
            filter_jobs: &batches.filter_jobs,
            filter_textures: &filter_textures,
        };
        if let (wgpu::LoadOp::Clear(color), true) = (load, batches.steps.is_empty() && !has_passes_before) {
            // A list that only clears its target records no pass, see rule 5 of frame.rs.
            self.frame
                .clear_later(&self.device, &target.texture, &target.view, color);
            stats.passes += 1;
        } else {
            let (mut pass, continued) =
                self.frame
                    .pass_for_list(&self.device, &target.texture, &target.view, load, !has_passes_before);
            // A pass that an earlier list began has the scissor rect of that list.
            let mut scissor = continued.then_some(batches.space);
            let mut start = 0;
            loop {
                let end = batches.steps[start..]
                    .iter()
                    .position(|step| matches!(step, Step::CopyDestination(_) | Step::Backdrop(_)))
                    .map_or(batches.steps.len(), |offset| start + offset);
                let (draw_calls, pipeline_changes) =
                    self.encode_list_steps(&mut pass, &batches.steps[start..end], &mut scissor, &bindings);
                stats.draw_calls += draw_calls;
                stats.pipeline_changes += pipeline_changes;
                stats.passes += 1;
                match (batches.steps.get(end), &destination_copy) {
                    (Some(Step::Backdrop(job)), _) => {
                        drop(pass);
                        let mut encoder = self.frame.take_encoder(&self.device);
                        let passes = &filter_passes[batches.filter_jobs[*job].passes.clone()];
                        stats.draw_calls += recording.record(&mut encoder, passes);
                        self.frame.put_encoder(encoder);
                    }
                    (Some(Step::CopyDestination(index)), Some(copy)) => {
                        drop(pass);
                        let mut encoder = self.frame.take_encoder(&self.device);
                        for destination in &batches.destination.breaks[*index] {
                            let source = destination.source;
                            encoder.copy_texture_to_texture(
                                wgpu::TexelCopyTextureInfo {
                                    texture: &target.texture,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d {
                                        x: (i64::from(source.x) - i64::from(part.x)) as u32,
                                        y: (i64::from(source.y) - i64::from(part.y)) as u32,
                                        z: 0,
                                    },
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::TexelCopyTextureInfo {
                                    texture: &copy.texture,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d {
                                        x: destination.place.0,
                                        y: destination.place.1,
                                        z: 0,
                                    },
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::Extent3d {
                                    width: source.width as u32,
                                    height: source.height as u32,
                                    depth_or_array_layers: 1,
                                },
                            );
                            stats.destination_copies += 1;
                        }
                        self.frame.put_encoder(encoder);
                        stats.destination_breaks += 1;
                    }
                    _ => break,
                }
                pass = self.frame.begin_pass(&self.device, &target.view, wgpu::LoadOp::Load);
                start = end + 1;
            }
            self.frame.keep_open(&target.texture, pass);
        }
        // The textures of the pool can go to the next list: the GPU runs its passes after these.
        for page in clip_pages {
            self.pool.release(page.texture);
        }
        if let Some(copy) = destination_copy {
            stats.destination_copy_bytes = copy.bytes();
            self.pool.release(copy);
        }
        for texture in filter_textures.textures {
            self.pool.release(texture);
        }
        stats.blur_texture_bytes = self.pool.end_round();
        self.last_stats.add_segment(stats);
    }

    fn give_back(
        &mut self,
        batches: &mut Batches<'_>,
        blur_instances: Vec<BlurInstance>,
        filter_instances: Vec<FilterInstance>,
    ) {
        self.instances = std::mem::take(&mut batches.instances);
        self.quads = std::mem::take(&mut batches.quads);
        self.alpha_bytes = std::mem::take(&mut batches.alpha_bytes);
        self.used_alpha_textures = batches.used_alpha_textures;
        self.gradient_texels = std::mem::take(&mut batches.gradient_texels);
        self.gradient_headers = std::mem::take(&mut batches.gradient_headers);
        self.images = std::mem::take(&mut batches.images);
        self.shadow_cache = batches.shadow_cache.take();
        if let Some(cache) = &self.shadow_cache
            && cache.counters.growths != self.frame.counters.shadow_page_growths
        {
            self.frame.counters.shadow_page_growths = cache.counters.growths;
            self.update_clip_bind_group();
        }
        self.kernels = std::mem::take(&mut batches.kernels);
        self.blur_instances = blur_instances;
        self.filter_instances = filter_instances;
    }

    fn frame_data_is_empty(&self) -> bool {
        self.instances.is_empty()
            && self.quads.is_empty()
            && self.images.is_empty()
            && self.blur_instances.is_empty()
            && self.filter_instances.is_empty()
            && self.gradient_texels.is_empty()
            && self.kernels.texels.is_empty()
            && self.used_alpha_textures == 0
            && self.origins.used.is_empty()
    }

    fn data_marks(&self) -> DataMarks {
        DataMarks {
            instances: self.instances.len(),
            quads: self.quads.len(),
            images: self.images.len(),
            blurs: self.blur_instances.len(),
            filters: self.filter_instances.len(),
            gradient_texels: self.gradient_texels.len(),
            kernel_texels: self.kernels.texels.len(),
            alpha_textures: self.used_alpha_textures,
            alpha_bytes: self
                .used_alpha_textures
                .checked_sub(1)
                .map_or(0, |current| self.alpha_bytes[current].len()),
        }
    }

    fn max_alpha_texture_rows(&self) -> u32 {
        self.max_texture_size().min(MAX_ALPHA_TEXTURE_ROWS)
    }

    fn max_gradient_texture_rows(&self) -> u32 {
        self.max_texture_size().min(MAX_GRADIENT_TEXTURE_ROWS)
    }

    /// Passes that have bound replaced resources keep them alive.
    fn reserve_frame_resources(&mut self) {
        let max_gradient_rows = self.max_gradient_texture_rows();
        let max_alpha_rows = self.max_alpha_texture_rows();
        let device = &self.device;
        let frame = &mut self.frame;
        let mut create = |size, label: &str| {
            if self.frame_data_in_place {
                frame.instance_buffers.take(device, &mut frame.counters, size, label)
            } else {
                frame.counters.buffers_made += 1;
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            }
        };
        for (kind, ((buffers, count, per_buffer, size, label), first)) in [
            (
                &mut self.instance_buffers,
                self.instances.len(),
                INSTANCES_PER_BUFFER,
                size_of::<Instance>(),
                "compositor_renderer instances",
            ),
            (
                &mut self.quad_buffers,
                self.quads.len(),
                QUADS_PER_BUFFER,
                size_of::<QuadInstance>(),
                "compositor_renderer quads",
            ),
            (
                &mut self.image_buffers,
                self.images.len(),
                IMAGES_PER_BUFFER,
                size_of::<ImageInstance>(),
                "compositor_renderer images",
            ),
        ]
        .into_iter()
        .zip(self.first_instance_buffers.entries)
        .enumerate()
        {
            let first_entries = count
                .min(per_buffer)
                .next_power_of_two()
                .clamp(FIRST_INSTANCE_ENTRIES, per_buffer)
                .max(first);
            if count > 0
                && let Some(first) = buffers.first_mut()
                && (first.size() as usize) < count.min(per_buffer) * size
            {
                let old = std::mem::replace(first, create((first_entries * size) as u64, label));
                self.replaced.push(Replaced::Instances(kind, old));
            }
            while buffers.len() < count.div_ceil(per_buffer) {
                let entries = if buffers.is_empty() { first_entries } else { per_buffer };
                buffers.push(create((entries * size) as u64, label));
            }
        }
        let blur_bytes = size_of_val(self.blur_instances.as_slice()) as u64;
        if let Some(old) = grow_buffer(
            &mut self.blur_buffer,
            blur_bytes,
            self.first_instance_buffers.blur_bytes,
            |size| create(size, "compositor_renderer blurs"),
        ) {
            self.replaced.push(Replaced::Blurs(old));
        }
        let filter_bytes = size_of_val(self.filter_instances.as_slice()) as u64;
        if let Some(old) = grow_buffer(
            &mut self.filter_buffer,
            filter_bytes,
            self.first_instance_buffers.filter_bytes,
            |size| create(size, "compositor_renderer filters"),
        ) {
            self.replaced.push(Replaced::Filters(old));
        }

        let counters = &mut frame.counters;
        let rows = self.gradient_texels.len().div_ceil(GRADIENT_TEXTURE_WIDTH as usize) as u32;
        if rows > 0
            && self
                .gradient_texture
                .as_ref()
                .is_none_or(|texture| texture.texture.height() < rows)
        {
            let height = rows
                .next_power_of_two()
                .clamp(FIRST_GRADIENT_TEXTURE_ROWS, max_gradient_rows);
            counters.data_textures_made += 1;
            let texture = create_gradient_texture(device, GRADIENT_TEXTURE_WIDTH, height);
            let bind_group = create_gradient_bind_group(device, &self.gradient_bind_group_layout, &texture);
            let shadow_page = self
                .shadow_cache
                .as_ref()
                .and_then(ShadowCache::page)
                .map_or(&self.empty_view, |page| &page.view);
            self.clip_bind_group = create_clip_bind_group(
                device,
                &self.clip_bind_group_layout,
                &texture,
                &[],
                (&self.empty_view, &self.empty_view),
                &self.origins.buffer,
                (shadow_page, &self.bilinear_sampler),
            );
            if let Some(old) = self.gradient_texture.replace(DataTexture::new(texture, bind_group)) {
                self.replaced.push(Replaced::Gradients(old.texture));
            }
        }
        for (index, bytes) in self.alpha_bytes[..self.used_alpha_textures].iter().enumerate() {
            let rows = bytes.len().div_ceil(ALPHA_TEXTURE_WIDTH as usize).max(1) as u32;
            if self
                .alpha_textures
                .get(index)
                .is_some_and(|texture| texture.texture.height() >= rows)
            {
                continue;
            }
            let height = rows.next_power_of_two().clamp(FIRST_ALPHA_TEXTURE_ROWS, max_alpha_rows);
            counters.data_textures_made += 1;
            let texture = create_byte_texture(device, "compositor_renderer alphas", ALPHA_TEXTURE_WIDTH, height);
            let bind_group = create_quad_bind_group(device, &self.quad_bind_group_layout, &texture);
            let alpha_texture = DataTexture::new(texture, bind_group);
            if index < self.alpha_textures.len() {
                let old = std::mem::replace(&mut self.alpha_textures[index], alpha_texture);
                self.replaced.push(Replaced::Alphas(index, old.texture));
            } else {
                self.alpha_textures.push(alpha_texture);
            }
        }
        let rows = self.kernels.texels.len().div_ceil(KERNEL_TEXTURE_WIDTH as usize) as u32;
        if rows > 0
            && self
                .kernel_texture
                .as_ref()
                .is_none_or(|texture| texture.texture.height() < rows)
        {
            let height = rows
                .next_power_of_two()
                .clamp(FIRST_KERNEL_TEXTURE_ROWS, MAX_KERNEL_TEXTURE_ROWS);
            counters.data_textures_made += 1;
            let texture = create_gradient_texture(device, KERNEL_TEXTURE_WIDTH, height);
            let bind_group = create_gradient_bind_group(device, &self.gradient_bind_group_layout, &texture);
            if let Some(old) = self.kernel_texture.replace(DataTexture::new(texture, bind_group)) {
                self.replaced.push(Replaced::Kernels(old.texture));
            }
        }
    }

    /// Copies go into an encoder before the work of the frame.
    fn write_frame_data(&mut self, always: bool) -> Option<wgpu::CommandEncoder> {
        if self.frame_data_is_empty() && self.replaced.is_empty() && !always {
            return None;
        }
        self.reserve_frame_resources();
        let mut writer = DataWriter {
            device: &self.device,
            frame: &mut self.frame,
            encoder: None,
            in_place: self.frame_data_in_place,
        };
        let instance_data: [&[u8]; 3] = [
            bytemuck::cast_slice(&self.instances),
            bytemuck::cast_slice(&self.quads),
            bytemuck::cast_slice(&self.images),
        ];
        for (buffers, data, per_buffer) in [
            (
                &self.instance_buffers,
                instance_data[0],
                INSTANCES_PER_BUFFER * size_of::<Instance>(),
            ),
            (
                &self.quad_buffers,
                instance_data[1],
                QUADS_PER_BUFFER * size_of::<QuadInstance>(),
            ),
            (
                &self.image_buffers,
                instance_data[2],
                IMAGES_PER_BUFFER * size_of::<ImageInstance>(),
            ),
        ] {
            for (buffer, chunk) in buffers.iter().zip(data.chunks(per_buffer)) {
                writer.vertex_buffer(buffer, chunk);
            }
        }
        let blur_instances: &[u8] = bytemuck::cast_slice(&self.blur_instances);
        let filter_instances: &[u8] = bytemuck::cast_slice(&self.filter_instances);
        let gradient_texels: &[u8] = bytemuck::cast_slice(&self.gradient_texels);
        let kernel_texels: &[u8] = bytemuck::cast_slice(&self.kernels.texels);
        let gradient_row = GRADIENT_TEXTURE_WIDTH * size_of::<[f32; 4]>() as u32;
        let kernel_row = KERNEL_TEXTURE_WIDTH * size_of::<[f32; 4]>() as u32;
        if let Some(buffer) = &self.blur_buffer {
            writer.vertex_buffer(buffer, blur_instances);
        }
        if let Some(buffer) = &self.filter_buffer {
            writer.vertex_buffer(buffer, filter_instances);
        }
        if let Some(texture) = &mut self.gradient_texture {
            writer.data_texture(texture, gradient_row, gradient_texels);
        }
        for (texture, bytes) in self
            .alpha_textures
            .iter_mut()
            .zip(&self.alpha_bytes[..self.used_alpha_textures])
        {
            writer.data_texture(texture, ALPHA_TEXTURE_WIDTH, bytes);
        }
        if let Some(texture) = &mut self.kernel_texture {
            writer.data_texture(texture, kernel_row, kernel_texels);
        }
        if !self.origins.used.is_empty() {
            writer.buffer(&self.origins.buffer, &self.origins.bytes());
        }
        for replaced in &self.replaced {
            match replaced {
                // The bytes that fit, which are those of the passes recorded with it.
                Replaced::Instances(kind, buffer) => writer.vertex_buffer(buffer, instance_data[*kind]),
                Replaced::Blurs(buffer) => writer.vertex_buffer(buffer, blur_instances),
                Replaced::Filters(buffer) => writer.vertex_buffer(buffer, filter_instances),
                Replaced::Gradients(texture) => {
                    writer.texel_rows(texture, gradient_row, gradient_texels);
                }
                Replaced::Kernels(texture) => {
                    writer.texel_rows(texture, kernel_row, kernel_texels);
                }
                Replaced::Alphas(index, texture) => {
                    if let Some(bytes) = self.alpha_bytes[..self.used_alpha_textures].get(*index) {
                        writer.texel_rows(texture, ALPHA_TEXTURE_WIDTH, bytes);
                    }
                }
            }
        }
        if always {
            writer.encoder();
        }
        writer.encoder
    }

    /// Empties the arrays of the frame's data after a flush. In-place buffers go back to the pool. The first size
    /// of each kind stays for the next frame.
    fn end_frame_data(&mut self, submitted: bool) {
        if submitted {
            self.drop_idle_frame_data();
        }
        for ((buffers, count, per_buffer, size), first) in [
            (
                &mut self.instance_buffers,
                self.instances.len(),
                INSTANCES_PER_BUFFER,
                size_of::<Instance>(),
            ),
            (
                &mut self.quad_buffers,
                self.quads.len(),
                QUADS_PER_BUFFER,
                size_of::<QuadInstance>(),
            ),
            (
                &mut self.image_buffers,
                self.images.len(),
                IMAGES_PER_BUFFER,
                size_of::<ImageInstance>(),
            ),
        ]
        .into_iter()
        .zip(&mut self.first_instance_buffers.entries)
        {
            if self.frame_data_in_place {
                if let Some(buffer) = buffers.first() {
                    *first = buffer.size() as usize / size;
                }
                buffers.clear();
            } else if submitted {
                buffers.truncate(count.div_ceil(per_buffer).max(1));
            }
        }
        if self.frame_data_in_place {
            if let Some(buffer) = self.blur_buffer.take() {
                self.first_instance_buffers.blur_bytes = buffer.size();
            }
            if let Some(buffer) = self.filter_buffer.take() {
                self.first_instance_buffers.filter_bytes = buffer.size();
            }
        }
        self.instances.clear();
        self.quads.clear();
        self.images.clear();
        self.blur_instances.clear();
        self.filter_instances.clear();
        self.gradient_texels.clear();
        self.kernels.clear();
        self.used_alpha_textures = 0;
        self.replaced.clear();
        self.origins.used.clear();
    }

    fn take_shadow_regions(&mut self) -> Option<RegionWork> {
        let cache = self.shadow_cache.as_mut()?;
        let old_page = cache.take_old_page();
        let new = (!cache.new.is_empty()).then(|| cache.take_new());
        if old_page.is_none() && new.is_none() {
            return None;
        }
        let Some(new) = new else {
            return Some(RegionWork { old_page, new: None });
        };
        let device = &self.device;
        let zeros = new.zeros.iter().chain(&new.staged_zeros);
        let chunks = new.chunks.iter().flat_map(|(steps, _)| steps);
        for step in new.shapes.iter().chain(&new.staged_shapes).chain(zeros).chain(chunks) {
            match step {
                MaskStep::Fills { .. } => self.pipelines.make(device, Key::MaskFill),
                MaskStep::Quads { pipeline, .. } => self.pipelines.make(device, Key::MaskQuads(*pipeline)),
                MaskStep::Scissor(_) => false,
            };
        }
        if !new.prepares.is_empty() || !new.chunks.is_empty() {
            self.pipelines
                .make(device, Key::Blur(BlurPass::Prepare(BlurFormat::Mask)));
        }
        self.pipelines.make(device, Key::Blur(BlurPass::Blur(BlurFormat::Mask)));
        let start = self.blur_instances.len() as u32;
        let prepares = start..start + new.prepares.len() as u32;
        let horizontal = prepares.end..prepares.end + new.horizontal.len() as u32;
        let vertical = horizontal.end..horizontal.end + new.vertical.len() as u32;
        let chunks = vertical.end..vertical.end + new.chunks.len() as u32;
        let instances = new.prepares.iter().chain(&new.horizontal).chain(&new.vertical);
        self.blur_instances.extend(instances.copied());
        self.blur_instances
            .extend(new.chunks.iter().map(|(_, instance)| *instance));
        Some(RegionWork {
            old_page,
            new: Some((new, [prepares, horizontal, vertical, chunks])),
        })
    }

    /// The work of the shadow cache goes after the data upload and before frame draws can sample its new regions.
    fn record_shadow_regions(
        &mut self,
        encoder: Option<wgpu::CommandEncoder>,
        work: Option<RegionWork>,
    ) -> Option<wgpu::CommandBuffer> {
        let mut encoder = encoder?;
        if let Some(work) = work
            && let Some(mut cache) = self.shadow_cache.take()
        {
            self.encode_shadow_regions(&mut encoder, &mut cache, work);
            self.shadow_cache = Some(cache);
        }
        Some(encoder.finish())
    }

    fn encode_shadow_regions(&mut self, encoder: &mut wgpu::CommandEncoder, cache: &mut ShadowCache, work: RegionWork) {
        if let (Some(old_page), Some(page)) = (&work.old_page, cache.page()) {
            encoder.copy_texture_to_texture(
                old_page.texture.as_image_copy(),
                page.texture.as_image_copy(),
                old_page.texture.size(),
            );
        }
        let Some((new, [prepares, horizontal, vertical, chunks])) = work.new else {
            return;
        };
        let copies = cache.page_writes == PageWrites::Copies;
        let (page, [first, second]) = cache.region_textures();
        let Some(blur_buffer) = self.blur_buffer.as_ref() else {
            return;
        };
        let kernels = self
            .kernel_texture
            .as_ref()
            .map_or(&self.empty_gradient_bind_group, |texture| &texture.bind_group);
        // When the device needs a separate clear, shapes need it because they blend into reused scratch. Averages and blurs do not blend.
        let clear_alone = self.frame.clear_alone;
        let mut passes = 0;
        if !new.staged_shapes.is_empty() {
            let mut pass = blur::begin_pass(
                encoder,
                "compositor_renderer shadow shapes",
                &second.view,
                (true, clear_alone),
            );
            self.encode_mask_steps(&mut pass, &new.staged_zeros);
            self.encode_mask_steps(&mut pass, &new.staged_shapes);
            passes += 1;
        }
        {
            let mut pass = blur::begin_pass(
                encoder,
                "compositor_renderer shadow shapes",
                &first.view,
                (true, clear_alone && !new.shapes.is_empty()),
            );
            self.encode_mask_steps(&mut pass, &new.zeros);
            self.encode_mask_steps(&mut pass, &new.shapes);
            if let (false, Some(pipeline)) = (
                prepares.is_empty(),
                self.pipelines.get(Key::Blur(BlurPass::Prepare(BlurFormat::Mask))),
            ) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &second.bind_group, &[]);
                pass.set_vertex_buffer(0, blur_buffer.slice(..));
                pass.draw(0..6, prepares);
            }
            passes += 1;
        }
        if let Some(pipeline) = self.pipelines.get(Key::Blur(BlurPass::Prepare(BlurFormat::Mask))) {
            for ((steps, _), index) in new.chunks.iter().zip(chunks) {
                let mut pass = blur::begin_pass(
                    encoder,
                    "compositor_renderer shadow chunk",
                    &second.view,
                    (true, clear_alone),
                );
                self.encode_mask_steps(&mut pass, steps);
                drop(pass);
                let mut pass =
                    blur::begin_pass(encoder, "compositor_renderer shadow level", &first.view, (false, false));
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &second.bind_group, &[]);
                pass.set_vertex_buffer(0, blur_buffer.slice(..));
                pass.draw(0..6, index..index + 1);
                passes += 2;
            }
        }
        // Along x from the first scratch texture into the second. Then along y into the page, whose other regions stay,
        // or back into the first scratch texture, whose shapes the blur along x has read.
        let last = if copies { first } else { page };
        for (source, target, instances, clear) in [(first, second, horizontal, true), (second, last, vertical, copies)]
        {
            let mut pass = blur::begin_pass(encoder, "compositor_renderer shadow blur", &target.view, (clear, false));
            passes += 1;
            let Some(pipeline) = self.pipelines.get(Key::Blur(BlurPass::Blur(BlurFormat::Mask))) else {
                continue;
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &source.bind_group, &[]);
            pass.set_bind_group(1, kernels, &[]);
            pass.set_vertex_buffer(0, blur_buffer.slice(..));
            pass.draw(0..6, instances);
        }
        for (from, to) in &new.copies {
            let at = |texture, rect: &IntRect| wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x as u32,
                    y: rect.y as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            };
            let size = wgpu::Extent3d {
                width: from.width as u32,
                height: from.height as u32,
                depth_or_array_layers: 1,
            };
            encoder.copy_texture_to_texture(at(&first.texture, from), at(&page.texture, to), size);
        }
        self.frame.counters.render_passes += passes;
        self.frame.counters.shadow_region_passes += passes;
    }

    fn encode_mask_steps(&self, pass: &mut wgpu::RenderPass<'_>, steps: &[MaskStep]) -> u32 {
        let mut draw_calls = 0;
        let mut bound_fills = false;
        let mut bound_quads = None;
        pass.set_bind_group(CLIP_GROUP, &self.clip_bind_group, &[0]);
        for step in steps {
            match step {
                MaskStep::Scissor(rect) => {
                    pass.set_scissor_rect(rect.x as u32, rect.y as u32, rect.width as u32, rect.height as u32);
                }
                MaskStep::Fills { instances } => {
                    if !bound_fills {
                        let Some(pipeline) = self.pipelines.get(Key::MaskFill) else {
                            continue;
                        };
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(1, &self.empty_texture_bind_group, &[]);
                        pass.set_bind_group(2, &self.empty_bind_group, &[]);
                        pass.set_bind_group(3, &self.empty_bind_group, &[]);
                        bound_fills = true;
                        bound_quads = None;
                    }
                    // A step never spans two buffers
                    let buffer = instances.start as usize / INSTANCES_PER_BUFFER;
                    pass.set_vertex_buffer(0, self.instance_buffers[buffer].slice(..));
                    let first = (buffer * INSTANCES_PER_BUFFER) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
                MaskStep::Quads {
                    pipeline,
                    alpha_texture,
                    instances,
                } => {
                    if bound_quads != Some(*pipeline) {
                        let Some(render_pipeline) = self.pipelines.get(Key::MaskQuads(*pipeline)) else {
                            continue;
                        };
                        pass.set_pipeline(render_pipeline);
                        bound_quads = Some(*pipeline);
                        bound_fills = false;
                    }
                    let alpha = alpha_texture
                        .and_then(|index| self.alpha_textures.get(index as usize))
                        .map_or(&self.empty_bind_group, |texture| &texture.bind_group);
                    pass.set_bind_group(1, alpha, &[]);
                    pass.set_bind_group(2, &self.empty_bind_group, &[]);
                    let buffer = instances.start as usize / QUADS_PER_BUFFER;
                    pass.set_vertex_buffer(0, self.quad_buffers[buffer].slice(..));
                    let first = (buffer * QUADS_PER_BUFFER) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
            }
        }
        draw_calls
    }

    /// `scissor` holds the scissor rect that the steps before set, and gets the one that these steps set.
    fn encode_list_steps(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        steps: &[Step<'_>],
        scissor: &mut Option<Edges>,
        bindings: &ListBindings<'_, '_>,
    ) -> (u32, u32) {
        let mut draw_calls = 0;
        let mut pipeline_changes = 0;
        // The shape and texture pipelines, the quad pipeline and the image pipelines have different bind group
        // layouts, so the bind groups are set again after a change between them.
        let mut current_pipeline = None;
        let mut current_group1 = None;
        let mut current_alpha_texture = None;
        let mut current_mask = None;
        let mut current_image_bind_group = None;
        let mut current_buffer = None;
        // A resumed pass uses the viewport of the pass that was opened first, including across draws into another part.
        pass.set_bind_group(CLIP_GROUP, bindings.clip_group, &[bindings.origin_offset]);
        let (width, height) = bindings.part.size;
        match bindings.part.viewport {
            Some((x, y, width, height)) => pass.set_viewport(x, y, width, height, 0.0, 1.0),
            None if scissor.is_some() => pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0),
            None => {}
        }
        if let Some(rect) = *scissor {
            bindings.part.set_scissor_rect(pass, rect);
        }
        for step in steps {
            match step {
                Step::Scissor(rect) => {
                    bindings.part.set_scissor_rect(pass, *rect);
                    *scissor = Some(*rect);
                }
                Step::MaskedTextures {
                    texture,
                    mask,
                    clipped,
                    instances,
                } => {
                    let key = Key::Draw(Pipeline::MaskedTexture, *clipped, false);
                    if current_pipeline != Some(key) {
                        let Some(pipeline) = self.pipelines.get_for_format(key, bindings.format) else {
                            continue;
                        };
                        if !matches!(current_pipeline, Some(Key::Draw(..))) {
                            current_group1 = None;
                        }
                        pass.set_pipeline(pipeline);
                        pipeline_changes += 1;
                        current_pipeline = Some(key);
                    }
                    current_mask = None;
                    let group1 = std::ptr::from_ref(*texture);
                    if current_group1 != Some(group1) {
                        pass.set_bind_group(1, &texture.bind_group, &[]);
                        current_group1 = Some(group1);
                    }
                    pass.set_bind_group(2, &mask.bind_group, &[]);
                    let buffer = instances.start as usize / INSTANCES_PER_BUFFER;
                    if current_buffer != Some(BoundBuffer::Instances(buffer)) {
                        pass.set_vertex_buffer(0, self.instance_buffers[buffer].slice(..));
                        current_buffer = Some(BoundBuffer::Instances(buffer));
                    }
                    let first = (buffer * INSTANCES_PER_BUFFER) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
                Step::Draw {
                    pipeline,
                    texture,
                    alpha_texture,
                    mask,
                    clipped,
                    rings,
                    instances,
                } => {
                    let key = Key::Draw(*pipeline, *clipped, *rings);
                    if current_pipeline != Some(key) {
                        let Some(render_pipeline) = self.pipelines.get_for_format(key, bindings.format) else {
                            continue;
                        };
                        if !matches!(current_pipeline, Some(Key::Draw(..))) {
                            current_group1 = None;
                        }
                        if pipeline.samples_texture() {
                            current_alpha_texture = None;
                            current_mask = None;
                        }
                        pass.set_pipeline(render_pipeline);
                        pipeline_changes += 1;
                        current_pipeline = Some(key);
                    }
                    if !pipeline.samples_texture() {
                        // A step that reads no alpha or mask texture keeps what is bound, if anything is.
                        if must_bind(current_mask, mask.map(std::ptr::from_ref)) {
                            let bind_group = mask
                                .and_then(Texture::texel_bind_group)
                                .unwrap_or(&self.empty_bind_group);
                            pass.set_bind_group(2, bind_group, &[]);
                            current_mask = Some(mask.map(std::ptr::from_ref));
                        }
                        if must_bind(current_alpha_texture, *alpha_texture) {
                            let bind_group = alpha_texture
                                .and_then(|index| self.alpha_textures.get(index as usize))
                                .map_or(&self.empty_bind_group, |texture| &texture.bind_group);
                            pass.set_bind_group(3, bind_group, &[]);
                            current_alpha_texture = Some(*alpha_texture);
                        }
                    }
                    // Texture draws read their texture from group 1. Fills keep any texture there, or the empty one.
                    if let Some(texture) = texture
                        && current_group1 != Some(std::ptr::from_ref(*texture))
                    {
                        pass.set_bind_group(1, &texture.bind_group, &[]);
                        current_group1 = Some(std::ptr::from_ref(*texture));
                    } else if texture.is_none() && current_group1.is_none() {
                        pass.set_bind_group(1, &self.empty_texture_bind_group, &[]);
                        current_group1 = Some(std::ptr::null());
                    }
                    let buffer = instances.start as usize / INSTANCES_PER_BUFFER;
                    if current_buffer != Some(BoundBuffer::Instances(buffer)) {
                        pass.set_vertex_buffer(0, self.instance_buffers[buffer].slice(..));
                        current_buffer = Some(BoundBuffer::Instances(buffer));
                    }
                    let first = (buffer * INSTANCES_PER_BUFFER) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
                Step::Images {
                    pipeline,
                    bind_group,
                    clipped,
                    variant,
                    instances,
                } => {
                    let key = Key::Image(*pipeline, *clipped, *variant);
                    if current_pipeline != Some(key) {
                        let Some(pipeline) = self.pipelines.get_for_format(key, bindings.format) else {
                            continue;
                        };
                        if !matches!(current_pipeline, Some(Key::Image(..))) {
                            current_image_bind_group = None;
                        }
                        pass.set_pipeline(pipeline);
                        pipeline_changes += 1;
                        current_pipeline = Some(key);
                        current_group1 = None;
                        current_alpha_texture = None;
                        current_mask = None;
                    }
                    if current_image_bind_group.as_ref() != Some(bind_group) {
                        pass.set_bind_group(1, bind_group, &[]);
                        current_image_bind_group = Some(bind_group.clone());
                    }
                    let buffer = instances.start as usize / IMAGES_PER_BUFFER;
                    if current_buffer != Some(BoundBuffer::Images(buffer)) {
                        pass.set_vertex_buffer(0, self.image_buffers[buffer].slice(..));
                        current_buffer = Some(BoundBuffer::Images(buffer));
                    }
                    let first = (buffer * IMAGES_PER_BUFFER) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
                Step::Rare {
                    pipeline: (program, output),
                    source,
                    clipped,
                    instances,
                } => {
                    let key = Key::Rare(RareKey {
                        program: *program,
                        output: *output,
                        clipped: *clipped,
                    });
                    let Some(pipeline) = self.pipelines.get_for_format(key, bindings.format) else {
                        continue;
                    };
                    if current_pipeline != Some(key) {
                        pass.set_pipeline(pipeline);
                        pipeline_changes += 1;
                        current_pipeline = Some(key);
                    }
                    // These pipelines have the layouts of the others, so the steps after them bind their groups again.
                    current_group1 = None;
                    current_alpha_texture = None;
                    current_mask = None;
                    current_image_bind_group = None;
                    let pattern_layout = matches!(program, Program::PatternFill | Program::PatternQuads);
                    if pattern_layout {
                        let texture = match source {
                            RareSource::Pattern(texture) => Some(*texture),
                            RareSource::Quads { mask, .. } => *mask,
                            _ => None,
                        };
                        let bind_group = texture.map(|texture| {
                            self.image_bindings.for_texture(
                                &self.device,
                                &texture.texture,
                                &texture.state,
                                0,
                                &mut Vec::new(),
                            )
                        });
                        pass.set_bind_group(2, bind_group.as_ref().unwrap_or(&self.empty_image_bind_group), &[]);
                    }
                    match source {
                        RareSource::Filtered(job) => {
                            let Some(bind_group) = bindings.filtered(*job, *program) else {
                                continue;
                            };
                            pass.set_bind_group(1, bind_group, &[]);
                        }
                        RareSource::Fill | RareSource::Pattern(_) => {
                            pass.set_bind_group(1, &self.empty_texture_bind_group, &[]);
                            if !pattern_layout {
                                pass.set_bind_group(2, &self.empty_bind_group, &[]);
                            }
                            pass.set_bind_group(3, &self.empty_bind_group, &[]);
                        }
                        RareSource::Texture(texture) => pass.set_bind_group(1, &texture.bind_group, &[]),
                        RareSource::Image(bind_group) => pass.set_bind_group(1, bind_group, &[]),
                        RareSource::GainImage(base, gain) => {
                            pass.set_bind_group(1, base, &[]);
                            pass.set_bind_group(2, gain.bind_group(), &[]);
                        }
                        RareSource::Quads { alpha_texture, mask } => {
                            let alpha = alpha_texture
                                .and_then(|index| self.alpha_textures.get(index as usize))
                                .map_or(&self.empty_bind_group, |texture| &texture.bind_group);
                            pass.set_bind_group(1, alpha, &[]);
                            pass.set_bind_group(1, alpha, &[]);
                            if !pattern_layout {
                                let mask = mask
                                    .and_then(Texture::texel_bind_group)
                                    .unwrap_or(&self.empty_bind_group);
                                pass.set_bind_group(2, mask, &[]);
                            }
                        }
                    }
                    let (buffers, per_buffer, bound): (&[wgpu::Buffer], usize, fn(usize) -> BoundBuffer) = match program
                    {
                        Program::Fill | Program::Texture | Program::FilteredTexture | Program::PatternFill => {
                            (&self.instance_buffers, INSTANCES_PER_BUFFER, BoundBuffer::Instances)
                        }
                        Program::Quads | Program::PatternQuads => {
                            (&self.quad_buffers, QUADS_PER_BUFFER, BoundBuffer::Quads)
                        }
                        Program::Image | Program::ConvertedImage | Program::GainImage => {
                            (&self.image_buffers, IMAGES_PER_BUFFER, BoundBuffer::Images)
                        }
                    };
                    let buffer = instances.start as usize / per_buffer;
                    if current_buffer != Some(bound(buffer)) {
                        pass.set_vertex_buffer(0, buffers[buffer].slice(..));
                        current_buffer = Some(bound(buffer));
                    }
                    let first = (buffer * per_buffer) as u32;
                    pass.draw(0..6, instances.start - first..instances.end - first);
                    draw_calls += 1;
                }
                Step::CopyDestination(_) | Step::Backdrop(_) => {}
            }
        }
        (draw_calls, pipeline_changes)
    }

    fn prepare_pipelines(&mut self, list: &PlannedList<'_>) -> u32 {
        let device = &self.device;
        let steps = list.batches.steps.iter().filter_map(|step| match step {
            Step::Draw {
                pipeline,
                clipped,
                rings,
                ..
            } => Some(Key::Draw(*pipeline, *clipped, *rings)),
            Step::MaskedTextures { clipped, .. } => Some(Key::Draw(Pipeline::MaskedTexture, *clipped, false)),
            Step::Images {
                pipeline,
                clipped,
                variant,
                ..
            } => Some(Key::Image(*pipeline, *clipped, *variant)),
            Step::Rare {
                pipeline: (program, output),
                clipped,
                ..
            } => Some(Key::Rare(RareKey {
                program: *program,
                output: *output,
                clipped: *clipped,
            })),
            Step::Scissor(_) | Step::CopyDestination(_) | Step::Backdrop(_) => None,
        });
        let mask_steps = list
            .clip_pages
            .iter()
            .flat_map(|page| &page.steps)
            .filter_map(|step| match step {
                MaskStep::Fills { .. } => Some(Key::MaskFill),
                MaskStep::Quads { pipeline, .. } => Some(Key::MaskQuads(*pipeline)),
                MaskStep::Scissor(_) => None,
            });
        let (mut made, mut last) = (0, None);
        let format = list.batches.target.format();
        for (key, format) in steps
            .map(|key| (key, format))
            .chain(mask_steps.map(|key| (key, TEXTURE_FORMAT)))
        {
            if last != Some((key, format)) {
                made += u32::from(self.pipelines.make_for_format(device, key, format));
                last = Some((key, format));
            }
        }
        made + mipmap::prepare_pipelines(device, &mut self.pipelines, &list.batches.mip_jobs)
            + filter::prepare_pipelines(device, &mut self.pipelines, &list.filter_passes, &list.filter_textures)
    }
}

struct DataNeeded {
    instances: Instant,
    gradients: Instant,
    alphas: Instant,
    kernels: Instant,
    blurs: Instant,
    filters: Instant,
    arrays: Instant,
}

impl DataNeeded {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            instances: now,
            gradients: now,
            alphas: now,
            kernels: now,
            blurs: now,
            filters: now,
            arrays: now,
        }
    }
}

/// Group 0 binds a dynamic offset into the array of larger-target origins. Slot 0 is (0, 0). Fragment shaders add the
/// origin to the local raster position.
struct TargetOrigins {
    buffer: wgpu::Buffer,
    /// The bytes from one slot to the next: the alignment of dynamic offsets of the device.
    stride: u32,
    used: Vec<(i32, i32)>,
}

impl TargetOrigins {
    fn new(device: &wgpu::Device) -> Self {
        let stride = device
            .limits()
            .min_uniform_buffer_offset_alignment
            .max(ORIGIN_SIZE as u32);
        Self {
            // A new buffer holds zeros, so slot 0 is (0, 0).
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compositor_renderer origins"),
                size: u64::from(stride) * (MAX_ORIGINS as u64 + 1),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            stride,
            used: Vec::new(),
        }
    }

    fn slot(&mut self, part: TargetPart) -> Option<u32> {
        let origin = (part.x, part.y);
        if origin == (0, 0) {
            return Some(0);
        }
        let index = match self.used.iter().position(|used| *used == origin) {
            Some(index) => index,
            None if self.used.len() < MAX_ORIGINS => {
                self.used.push(origin);
                self.used.len() - 1
            }
            None => return None,
        };
        Some((index as u32 + 1) * self.stride)
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0; (self.used.len() + 1) * self.stride as usize];
        for (index, (x, y)) in self.used.iter().enumerate() {
            let slot = (index + 1) * self.stride as usize;
            let origin = [*x as f32, *y as f32, 0.0, 0.0];
            bytes[slot..slot + ORIGIN_SIZE as usize].copy_from_slice(bytemuck::cast_slice(&origin));
        }
        bytes
    }
}

/// Viewport and scissor map larger-target pixels to the texels of this part.
#[derive(Clone, Copy)]
struct PartOfTarget {
    origin: (i64, i64),
    size: (u32, u32),
    viewport: Option<(f32, f32, f32, f32)>,
}

impl PartOfTarget {
    fn new(part: TargetPart, space: Edges, size: (u32, u32)) -> Self {
        let origin = (i64::from(part.x), i64::from(part.y));
        let whole = origin == (0, 0) && space == [0, 0, i64::from(size.0), i64::from(size.1)];
        // The draw space holds the part so the viewport offset stays within the bounds that wgpu allows.
        Self {
            origin,
            size,
            viewport: (!whole).then_some((
                (space[0] - origin.0) as f32,
                (space[1] - origin.1) as f32,
                (space[2] - space[0]) as f32,
                (space[3] - space[1]) as f32,
            )),
        }
    }

    /// Sets a scissor rect in pixels of the larger target, cut to the texture. The draws of the list skip a scissor
    /// rect that has no pixel in the texture, see `Batches::update_scissor()`.
    fn set_scissor_rect(&self, pass: &mut wgpu::RenderPass<'_>, rect: Edges) {
        let (width, height) = (i64::from(self.size.0), i64::from(self.size.1));
        let left = (rect[0] - self.origin.0).clamp(0, width);
        let top = (rect[1] - self.origin.1).clamp(0, height);
        let right = (rect[2] - self.origin.0).clamp(left, width);
        let bottom = (rect[3] - self.origin.1).clamp(top, height);
        pass.set_scissor_rect(left as u32, top as u32, (right - left) as u32, (bottom - top) as u32);
    }
}

/// The space of the draws of a list into a texture of the size that holds the part: the smallest rect that holds the
/// larger target and the part, as (left, top, right, bottom).
fn part_space(part: TargetPart, size: (u32, u32)) -> Edges {
    let (x, y) = (i64::from(part.x), i64::from(part.y));
    [
        x.min(0),
        y.min(0),
        (x + i64::from(size.0)).max(i64::from(part.width)),
        (y + i64::from(size.1)).max(i64::from(part.height)),
    ]
}

fn split_render_region(region: Edges) -> Option<[Edges; 2]> {
    let (width, height) = (region[2] - region[0], region[3] - region[1]);
    if width.max(height) <= 1 {
        return None;
    }
    let axis = usize::from(height > width);
    let middle = region[axis] + (region[axis + 2] - region[axis]) / 2;
    let (mut first, mut second) = (region, region);
    first[axis + 2] = middle;
    second[axis] = middle;
    Some([second, first])
}

struct PlannedList<'a> {
    batches: Batches<'a>,
    clip_pages: Vec<ClipPage>,
    destination_copy: Option<PooledTexture>,
    filter_textures: FilterTextures,
    filter_passes: Vec<FilterPass<'a>>,
    blur_instances: Vec<BlurInstance>,
    filter_instances: Vec<FilterInstance>,
    marks: DataMarks,
    consumed: usize,
}

#[derive(Clone, Copy)]
struct ListStart<'a> {
    leading: Leading,
    first_clear: Option<wgpu::Color>,
    scissor: Option<IntRect>,
    clip: Option<&'a Clip<'a>>,
}

impl<'a> ListStart<'a> {
    fn continue_after(&mut self, prefix: &[Draw<'a>]) {
        self.leading = Leading {
            load: wgpu::LoadOp::Load,
            skipped: [None; 2],
            outside_fill: None,
        };
        self.first_clear = None;
        for draw in prefix {
            match *draw {
                Draw::SetScissor(scissor) => self.scissor = scissor,
                Draw::SetClip(clip) => self.clip = clip,
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Leading {
    load: wgpu::LoadOp<wgpu::Color>,
    skipped: [Option<usize>; 2],
    /// Where the pass clears to the color of a fill that covers a part of the texture: the pixels of the fill, and the
    /// color of the clear of the list, which the other pixels of the texture get from fills.
    outside_fill: Option<(Edges, Color)>,
}

/// A leading fill can supply the load clear. Pixels outside that fill are drawn separately.
fn leading_clear(draws: &[Draw], space: Edges, texture_edges: Edges) -> Leading {
    let (index, color) = match draws {
        [Draw::Clear(color), ..] => (0, *color),
        [Draw::SetScissor(rect), Draw::Clear(color), ..] if clamp_to_space(*rect, space) == space => (1, *color),
        _ => {
            return Leading {
                load: wgpu::LoadOp::Load,
                skipped: [None; 2],
                outside_fill: None,
            };
        }
    };
    let load = |color: Color| {
        let [red, green, blue, alpha] = color.premultiplied().map(f64::from);
        wgpu::LoadOp::Clear(wgpu::Color {
            r: red,
            g: green,
            b: blue,
            a: alpha,
        })
    };
    let area = |edges: Edges| (edges[2] - edges[0]) * (edges[3] - edges[1]);
    let mut scissor = space;
    for (fill_index, draw) in draws.iter().enumerate().skip(index + 1) {
        match *draw {
            Draw::SetScissor(rect) => scissor = clamp_to_space(rect, space),
            Draw::SetClip(None) => {}
            Draw::FillRect {
                rect,
                transform,
                paint: Paint::Color(fill_color),
                blend_mode: BlendMode::SourceOver | BlendMode::Source,
                ..
            } if fill_color.alpha == 255 => {
                // A rect on whole pixels covers each pixel inside it fully.
                let covered = clip::whole_pixel_rect(rect, &transform)
                    .and_then(|edges| geometry::intersect(edges, scissor))
                    .and_then(|edges| geometry::intersect(edges, texture_edges));
                if let Some(covered) = covered
                    && 2 * area(covered) >= area(texture_edges)
                {
                    return Leading {
                        load: load(fill_color),
                        skipped: [Some(index), Some(fill_index)],
                        outside_fill: (covered != texture_edges).then_some((covered, color)),
                    };
                }
                break;
            }
            _ => break,
        }
    }
    Leading {
        load: load(color),
        skipped: [Some(index), None],
        outside_fill: None,
    }
}

fn list_data_bytes(
    batches: &Batches<'_>,
    blur_instances: &[BlurInstance],
    filter_instances: &[FilterInstance],
    marks: &DataMarks,
) -> u64 {
    let added = |length: usize, mark: usize, size: usize| ((length - mark) * size) as u64;
    let texel = size_of::<[f32; 4]>();
    let mut bytes = added(batches.instances.len(), marks.instances, size_of::<Instance>())
        + added(batches.quads.len(), marks.quads, size_of::<QuadInstance>())
        + added(batches.images.len(), marks.images, size_of::<ImageInstance>())
        + added(blur_instances.len(), marks.blurs, size_of::<BlurInstance>())
        + added(filter_instances.len(), marks.filters, size_of::<FilterInstance>())
        + added(batches.gradient_texels.len(), marks.gradient_texels, texel)
        + added(batches.kernels.texels.len(), marks.kernel_texels, texel);
    if let Some(first) = batches.first_alpha_texture {
        for index in first..batches.used_alpha_textures {
            let length = batches.alpha_bytes[index].len();
            let before = if index + 1 == marks.alpha_textures {
                marks.alpha_bytes
            } else {
                0
            };
            bytes += (length - before) as u64;
            if index + 1 == batches.used_alpha_textures {
                bytes += (length.next_multiple_of(ALPHA_TEXTURE_WIDTH as usize) - length) as u64;
            }
        }
    }
    bytes
}

fn grow_buffer(
    buffer: &mut Option<wgpu::Buffer>,
    bytes: u64,
    first: u64,
    create: impl FnOnce(u64) -> wgpu::Buffer,
) -> Option<wgpu::Buffer> {
    if bytes == 0 || buffer.as_ref().is_some_and(|buffer| buffer.size() >= bytes) {
        return None;
    }
    buffer.replace(create(bytes.next_power_of_two().max(FIRST_BUFFER_SIZE).max(first)))
}

struct DataWriter<'r> {
    device: &'r wgpu::Device,
    frame: &'r mut PendingFrame,
    encoder: Option<wgpu::CommandEncoder>,
    in_place: bool,
}

impl DataWriter<'_> {
    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder.get_or_insert_with(|| {
            self.frame.counters.early_encoders = self.frame.counters.early_encoders.saturating_add(1);
            self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor_renderer frame data"),
            })
        })
    }

    fn vertex_buffer(&mut self, buffer: &wgpu::Buffer, bytes: &[u8]) {
        if !self.in_place {
            self.buffer(buffer, bytes);
            return;
        }
        let size = bytes.len().min(buffer.size() as usize);
        if size > 0
            && let Ok(mut view) = buffer.get_mapped_range_mut(..size as u64)
        {
            view.slice(..).copy_from_slice(&bytes[..size]);
            self.frame.counters.in_place_bytes = self.frame.counters.in_place_bytes.saturating_add(size as u64);
        }
    }

    fn buffer(&mut self, buffer: &wgpu::Buffer, bytes: &[u8]) {
        let size = bytes.len().min(buffer.size() as usize);
        let part_size = self.frame.staging.max_write();
        for (index, part) in bytes[..size].chunks(part_size).enumerate() {
            let frame = &mut *self.frame;
            let staged = frame
                .staging
                .write(self.device, &mut frame.counters, part.len() as u64, |mut staging| {
                    staging.slice(..part.len()).copy_from_slice(part);
                });
            let Some((staging, offset)) = staged else {
                return;
            };
            frame.counters.copies += 1;
            self.encoder().copy_buffer_to_buffer(
                &staging,
                offset,
                buffer,
                (index * part_size) as u64,
                part.len() as u64,
            );
        }
    }

    /// Uploads changed data. Keep a copy of small uploads with their texture so that a later frame can reuse the rows.
    fn data_texture(&mut self, texture: &mut DataTexture, row_size: u32, bytes: &[u8]) {
        const MAX_CACHED_BYTES: usize = 32 * 1024;
        if bytes.is_empty() || texture.uploaded == bytes {
            return;
        }
        if self.texel_rows(&texture.texture, row_size, bytes) && bytes.len() <= MAX_CACHED_BYTES {
            texture.uploaded.clear();
            texture.uploaded.extend_from_slice(bytes);
        } else {
            texture.uploaded = Vec::new();
        }
    }

    /// The last row is filled up with zeros.
    fn texel_rows(&mut self, texture: &wgpu::Texture, row_size: u32, bytes: &[u8]) -> bool {
        let rows = bytes.len().div_ceil(row_size as usize).min(texture.height() as usize);
        let row_size = row_size as usize;
        let band_rows = (self.frame.staging.max_write() / row_size).max(1);
        for band_top in (0..rows).step_by(band_rows) {
            let band_height = band_rows.min(rows - band_top);
            let size = band_height * row_size;
            let start = (band_top * row_size).min(bytes.len());
            let band = &bytes[start..bytes.len().min(start + size)];
            let frame = &mut *self.frame;
            let staged = frame
                .staging
                .write(self.device, &mut frame.counters, size as u64, |mut staging| {
                    staging.slice(..band.len()).copy_from_slice(band);
                    staging.slice(band.len()..size).fill(0);
                });
            let Some((staging, offset)) = staged else {
                return false;
            };
            frame.counters.copies += 1;
            self.encoder().copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(row_size as u32),
                        rows_per_image: None,
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: band_top as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: texture.width(),
                    height: band_height as u32,
                    depth_or_array_layers: 1,
                },
            );
        }
        true
    }
}

fn image_error(error: video::FrameError) -> ImageError {
    match error {
        video::FrameError::Invalid => ImageError::Invalid,
        video::FrameError::TooLarge => ImageError::TooLarge,
    }
}

/// Checks the size of decoded pixels and of their memory.
fn check_image_pixels(width: u32, height: u32, memory_size: usize, stride: usize) -> Result<(), ImageError> {
    let row_size = width as usize * 4;
    let fits = width > 0
        && height > 0
        && stride >= row_size
        && u32::try_from(stride).is_ok()
        && memory_size >= stride * (height as usize - 1) + row_size;
    if fits { Ok(()) } else { Err(ImageError::Invalid) }
}

fn create_byte_texture(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::Texture {
    create_mask_texture(device, label, wgpu::TextureFormat::R8Unorm, (width, height))
}

fn create_mask_texture(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    size: (u32, u32),
) -> wgpu::Texture {
    let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
    gpu::texture(device, label, size, format, usage)
}

/// A texture of four 32-bit floats per texel that the shaders load texels from.
fn create_gradient_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    let format = wgpu::TextureFormat::Rgba32Float;
    gpu::texture(device, "compositor_renderer gradients", (width, height), format, usage)
}

fn create_gradient_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let resources = [(2, wgpu::BindingResource::TextureView(&view))];
    gpu::bind_group(device, "compositor_renderer gradients", layout, &resources)
}

/// The bind group of the clip: the data texture, the pages of masks, with `empty` where a list has fewer, the copy of
/// the destination, the buffer of the origins of parts of targets, and the page of the cache of shadows with the
/// sampler that filters it.
fn create_clip_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    data: &wgpu::Texture,
    pages: &[&wgpu::TextureView],
    (empty, destination): (&wgpu::TextureView, &wgpu::TextureView),
    origins: &wgpu::Buffer,
    (shadow_page, sampler): (&wgpu::TextureView, &wgpu::Sampler),
) -> wgpu::BindGroup {
    let data = data.create_view(&wgpu::TextureViewDescriptor::default());
    let mut resources = vec![(0, wgpu::BindingResource::TextureView(&data))];
    resources.extend((0..MAX_CLIP_PAGES).map(|index| {
        let page = pages.get(index).copied().unwrap_or(empty);
        (1 + index as u32, wgpu::BindingResource::TextureView(page))
    }));
    let origins = wgpu::BufferBinding {
        buffer: origins,
        offset: 0,
        size: wgpu::BufferSize::new(ORIGIN_SIZE),
    };
    resources.extend([
        (
            1 + MAX_CLIP_PAGES as u32,
            wgpu::BindingResource::TextureView(destination),
        ),
        (ORIGIN_BINDING, wgpu::BindingResource::Buffer(origins)),
        (SHADOW_PAGE_BINDING, wgpu::BindingResource::TextureView(shadow_page)),
        (SHADOW_SAMPLER_BINDING, wgpu::BindingResource::Sampler(sampler)),
    ]);
    gpu::bind_group(device, "compositor_renderer clip", layout, &resources)
}

fn create_quad_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    gpu::texture_bind_group(device, "compositor_renderer quads", layout, &view, None)
}

#[derive(Clone, Copy)]
pub(crate) struct TexelCopy {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl TexelCopy {
    /// Panics if the rect is not inside the texture or the memory is too small. Returns None for an empty rect.
    fn new(texture: &Texture, rect: IntRect, memory_size: usize, stride: usize) -> Option<Self> {
        let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
            u32::try_from(rect.x),
            u32::try_from(rect.y),
            u32::try_from(rect.width),
            u32::try_from(rect.height),
        ) else {
            panic!("rect {rect:?} has a negative value");
        };
        assert!(
            u64::from(x) + u64::from(width) <= u64::from(texture.width())
                && u64::from(y) + u64::from(height) <= u64::from(texture.height()),
            "rect {rect:?} is not inside the texture"
        );
        if width == 0 || height == 0 {
            return None;
        }
        let row_size = width as usize * texture.bytes_per_texel();
        assert!(
            stride >= row_size && u32::try_from(stride).is_ok(),
            "stride {stride} does not fit a row"
        );
        assert!(
            memory_size >= stride * (height as usize - 1) + row_size,
            "pixel memory is too small"
        );
        Some(Self { x, y, width, height })
    }

    fn texture_info<'a>(&self, texture: &'a wgpu::Texture) -> wgpu::TexelCopyTextureInfo<'a> {
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: self.x,
                y: self.y,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        }
    }

    fn extent(&self) -> wgpu::Extent3d {
        wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        }
    }
}

struct Batches<'a> {
    instances: Vec<Instance>,
    quad_count: u32,
    quads_in_long_run: bool,
    quads: Vec<QuadInstance>,
    images: Vec<ImageInstance>,
    mip_jobs: Vec<MipJob>,
    device: wgpu::Device,
    image_bindings: ImageBindings,
    /// The state of the target, which no draw may read.
    target: wgpu::Texture,
    /// The color and the bits of the opacity of the last glyph mask, and its premultiplied color, see `mask_color()`.
    last_mask_color: (Color, u32, [f32; 4]),
    alpha_bytes: Vec<Vec<u8>>,
    used_alpha_textures: usize,
    first_alpha_texture: Option<usize>,
    alpha_texture_capacity: usize,
    gradient_texels: Vec<[f32; 4]>,
    gradient_headers: HashMap<(usize, u64), u32>,
    gradient_capacity: usize,
    /// The first texel of the data of the conversion of each texture whose texels the list converts, in the gradient
    /// data, by the address of the state of the texture.
    conversion_headers: HashMap<usize, u32>,
    shadow_cache: Option<ShadowCache>,
    shadow_retry: Option<PlacementFailure>,
    cached_shadows: u32,
    analytic_shadows: u32,
    cache_regions_placed: u32,
    kernels: KernelTable,
    max_region_side: u32,
    /// True where the shapes of a region need a draw of zeros under them, see `push_mask_zero()`.
    zeros_under_shapes: bool,
    steps: Vec<Step<'a>>,
    /// The pixels of the space of the draws, see `part_space()`, and those of the larger target, (0, 0) to its size.
    space: Edges,
    whole: Edges,
    /// The pixels of the target that its texture holds, see `Renderer::render_part()`: all of them, or a part.
    part: Edges,
    /// The rect that the draws can touch: the scissor rect within the bounds of the clip, as edges in target pixels.
    /// All zeros where it is empty.
    scissor: Edges,
    scissor_is_empty: bool,
    requested_scissor: Edges,
    emitted_scissor: Edges,
    draw_target: Target,
    state_changed: bool,
    clips: Vec<ListClip<'a>>,
    clip_indices: HashMap<usize, usize>,
    clip: Option<usize>,
    clip_sides: Vec<ClipSide>,
    clip_has_sides: bool,
    data_refusals: u32,
    region_refusals: u32,
    invalid_draws: u32,
    unavailable_sources: u32,
    /// The copies of the destination that draws with blend modes read, and whether the target can be copied.
    destination: DestinationReads,
    target_copyable: bool,
    max_texture_side: u32,
    target_readable: bool,
    filter_jobs: Vec<FilterJob<'a>>,
    pattern: Option<&'a Texture>,
    dual_source: bool,
    /// Until the list draws more, a draw that blends with the destination sees transparent pixels.
    transparent_from: Option<[usize; 4]>,
}

impl FilterJob<'_> {
    /// True if the passes of the graph come at a break of the list: for a backdrop filter that reads the target.
    fn runs_at_break(&self) -> bool {
        matches!(self.kind, FilterKind::Backdrop { draw } if draw.source.is_none())
    }
}

struct FilterJob<'a> {
    graph: &'a FilterGraph<'a>,
    geometry: Geometry,
    kind: FilterKind<'a>,
    /// The instance that draws the result: in `instances` for a layer, in `images` for a backdrop.
    instance: u32,
    result: Option<filter::Image<'a>>,
    passes: Range<usize>,
    image_bind_group: Option<wgpu::BindGroup>,
}

enum FilterKind<'a> {
    /// A layer drawn through a graph, or a backdrop filter whose backdrop is a texture: the passes of its graph come
    /// before the list.
    Layer {
        draw: &'a FilteredTexture<'a>,
        /// The texels of the source in filter space.
        source: Edges,
        /// Blends that change the destination under a transparent source cover all pixels that the draw can touch.
        covered: Edges,
    },
    Backdrop {
        draw: &'a BackdropFilter<'a>,
    },
}

/// An instance of a `Step::Rare`, which goes into the buffers of its kind. A reference, so that no draw copies the
/// instance.
enum RareInstance<'i> {
    Shape(&'i Instance),
    Quad(&'i QuadInstance),
    Image(&'i ImageInstance),
}

struct ListBindings<'b, 'a> {
    format: wgpu::TextureFormat,
    clip_group: &'b wgpu::BindGroup,
    origin_offset: u32,
    part: PartOfTarget,
    filter_jobs: &'b [FilterJob<'a>],
    filter_textures: &'b FilterTextures,
}

impl ListBindings<'_, '_> {
    /// The bind group of the result of a filter job for the program: in the layout of `Texture::bind_group` for texture
    /// draws, in that of image draws for the others.
    fn filtered(&self, job: usize, program: Program) -> Option<&wgpu::BindGroup> {
        let job = self.filter_jobs.get(job)?;
        if program == Program::Image {
            return job.image_bind_group.as_ref();
        }
        match job.result.as_ref()?.input {
            filter::Input::Texture(texture) => Some(texture.bind_group()),
            filter::Input::Pooled(index) => self
                .filter_textures
                .textures
                .get(index)
                .map(|texture| &texture.bind_group),
            filter::Input::Bound(index) => self.filter_textures.bind_groups.get(index),
            filter::Input::None | filter::Input::Target => None,
        }
    }
}

struct RegionResources<'r> {
    device: &'r wgpu::Device,
    pool: &'r mut TexturePool,
    texture_layout: &'r wgpu::BindGroupLayout,
    sampler: &'r wgpu::Sampler,
}

impl<'a> Batches<'a> {
    fn over_budget(&self) -> bool {
        self.data_refusals != 0 || self.region_refusals != 0
    }

    /// The counts of the steps and of the instances of each kind so far: where they are the same at a later point, the
    /// list drew nothing in between, as each draw adds an instance, also one that joins the last step.
    fn work_so_far(&self) -> [usize; 4] {
        [
            self.steps.len(),
            self.instances.len(),
            self.quads.len(),
            self.images.len(),
        ]
    }

    fn add_clear(&mut self, premultiplied: [f32; 4]) {
        let [left, top, right, bottom] = self.space.map(|edge| edge as f32);
        let rect = Rect::new(left, top, right - left, bottom - top);
        let target = self.draw_target;
        if let Some(fitted) = instance::fill(rect, None, &Transform::IDENTITY, premultiplied, 0, false, &target) {
            self.push_fill(&fitted, BlendMode::Source, (false, false), || None);
        }
    }

    fn add_clear_outside(&mut self, covered: Edges, premultiplied: [f32; 4]) {
        let [left, top, right, bottom] = self.part;
        let bands = [
            [left, top, right, covered[1]],
            [left, covered[3], right, bottom],
            [left, covered[1], covered[0], covered[3]],
            [covered[2], covered[1], right, covered[3]],
        ];
        for band in bands.into_iter().filter(|band| band[0] < band[2] && band[1] < band[3]) {
            self.requested_scissor = band;
            self.update_scissor();
            self.add_clear(premultiplied);
        }
        self.requested_scissor = self.space;
        self.update_scissor();
    }

    #[inline(always)]
    fn add(&mut self, draw: &Draw<'a>) {
        if self.scissor_is_empty && !matches!(draw, Draw::SetScissor(_) | Draw::SetClip(_)) {
            return;
        }
        let space = self.space;
        match *draw {
            Draw::Clear(color) => {
                let first = self.steps.iter().all(|step| matches!(step, Step::Scissor(_)));
                self.add_clear(color.premultiplied());
                if first && color.premultiplied()[3] == 0.0 && self.scissor == self.space {
                    self.transparent_from = Some(self.work_so_far());
                }
            }
            Draw::SetScissor(rect) => {
                self.requested_scissor = clamp_to_space(rect, space);
                self.update_scissor();
            }
            Draw::SetClip(clip) => self.set_clip(clip),
            Draw::FillRect {
                rect,
                transform,
                paint,
                blend_mode,
                antialias,
            } => {
                // The sides of the clip are in the local space of the caller, so they are compared before rebasing.
                let origin = LocalOrigin::of(rect, &transform);
                let Some((color, paint)) = self.paint(paint, 1.0, origin) else {
                    return;
                };
                let target = self.draw_target;
                let rect = if antialias && self.clip_has_sides {
                    self.widened_under_clip(rect, &transform, None)
                } else {
                    rect
                };
                let whole = clip::whole_pixel_rect(rect, &transform).is_some();
                let antialias = antialias && !whole;
                let (rect, transform) = (origin.rect(rect), origin.transform(&transform));
                if antialias && self.push_fill_parts(((rect, None), &transform), (color, paint), blend_mode) {
                    return;
                }
                if let Some(fitted) = instance::fill(rect, None, &transform, color, paint, antialias, &target) {
                    let blend_mode = if blend_mode == BlendMode::SourceOver
                        && whole
                        && paint == 0
                        && color[3] >= 1.0
                        && !self.is_clipped()
                        && fitted.instance.pixel_area(&target) >= MIN_REPLACING_FILL_PIXELS
                    {
                        BlendMode::Source
                    } else {
                        blend_mode
                    };
                    let bounds = || shadow::pixel_bounds(rect, &transform, space);
                    self.push_fill(&fitted, blend_mode, (antialias, false), bounds);
                }
            }
            Draw::FillRoundedRect {
                rect,
                radii,
                transform,
                paint,
                blend_mode,
            } => {
                let mut radii = instance::clamped_radii(radii, rect);
                let origin = LocalOrigin::of(rect, &transform);
                let Some((color, paint)) = self.paint(paint, 1.0, origin) else {
                    return;
                };
                let target = self.draw_target;
                // A rect around a matching clip shape gives the same pixels, with the edges of the clip alone.
                let mut rect = rect;
                if self.clip_has_sides && self.clip_repeats(rect, radii, &transform) {
                    rect = self.widened_under_clip(rect, &transform, None);
                    radii = None;
                }
                let antialias = radii.is_some() || clip::whole_pixel_rect(rect, &transform).is_none();
                let (rect, transform) = (origin.rect(rect), origin.transform(&transform));
                if antialias && self.push_fill_parts(((rect, radii), &transform), (color, paint), blend_mode) {
                    return;
                }
                if let Some(fitted) = instance::fill(rect, radii, &transform, color, paint, antialias, &target) {
                    let bounds = || shadow::pixel_bounds(rect, &transform, space);
                    self.push_fill(&fitted, blend_mode, (antialias, false), bounds);
                }
            }
            Draw::FillRoundedRectRing(ring) => self.add_ring(ring),
            Draw::DrawTexture {
                texture,
                source,
                destination,
                transform,
                filter,
                opacity,
                blend_mode,
                opaque,
            } => {
                if self.plain_source(texture).is_none() {
                    return;
                }
                let target = self.draw_target;
                let origin = LocalOrigin::of(destination, &transform);
                let (destination, transform) = (origin.rect(destination), origin.transform(&transform));
                let Some(fitted) = instance::texture(source, destination, &transform, filter, opacity, &target) else {
                    return;
                };
                let (instance, needs_scissor) = (&fitted.instance, fitted.needs_scissor);
                let replaces_as_source_over = blend_mode == BlendMode::SourceOver
                    && opaque
                    && filter == crate::draw::Filter::Nearest
                    && opacity >= 1.0
                    && !self.is_clipped();
                let blend_mode = if replaces_as_source_over {
                    BlendMode::Source
                } else {
                    blend_mode
                };
                match (blend_mode, self.is_clipped()) {
                    (BlendMode::SourceOver, false) if instance.copies_texels() => {
                        self.push(Pipeline::TextureCopySourceOver, Some(texture), instance, needs_scissor);
                    }
                    (BlendMode::SourceOver, _) => {
                        self.push(Pipeline::TextureSourceOver, Some(texture), instance, needs_scissor);
                    }
                    (BlendMode::Source, false) if instance.copies_texels() => {
                        self.push(Pipeline::TextureCopy, Some(texture), instance, needs_scissor);
                    }
                    (BlendMode::Source, false) => {
                        self.push(Pipeline::TextureReplace, Some(texture), instance, needs_scissor);
                    }
                    (BlendMode::Source, true) => {
                        // As for fills, see push_fill(): a fill of the same quad scales the destination by 1 - the
                        // coverage of the clip, then the texels times that coverage are added.
                        let erase = instance::fill(destination, None, &transform, [1.0; 4], 0, false, &target);
                        if let Some(erase) = erase {
                            self.push(Pipeline::FillErase, None, &erase.instance, erase.needs_scissor);
                            self.push(Pipeline::TextureAdd, Some(texture), instance, needs_scissor);
                        }
                    }
                    (BlendMode::Clear, _) => {
                        let erase = instance::fill(destination, None, &transform, [1.0; 4], 0, false, &target);
                        if let Some(erase) = erase {
                            self.push(Pipeline::FillErase, None, &erase.instance, erase.needs_scissor);
                        }
                    }
                    (mode, clipped) => {
                        let bounds = || shadow::pixel_bounds(destination, &transform, space);
                        // PlusLighter gives what Plus gives where no clip takes coverage.
                        let route =
                            if mode == BlendMode::PlusLighter && !clipped && self.target.format() == TEXTURE_FORMAT {
                                Some((Output::Plus, None))
                            } else {
                                self.rare_output(mode, bounds)
                            };
                        if let Some((output, header)) = route {
                            let instance = RareInstance::Shape(instance);
                            let source = RareSource::Texture(texture);
                            self.push_rare(Program::Texture, output, source, header, instance, needs_scissor);
                        }
                    }
                }
            }
            Draw::DrawMaskedTexture {
                texture,
                source,
                mask,
                mask_source,
                kind,
                destination,
                transform,
                filter,
                opacity,
            } => {
                if self.plain_source(texture).is_none() || self.plain_source(mask).is_none() {
                    return;
                }
                let target = self.draw_target;
                let origin = LocalOrigin::of(destination, &transform);
                let (destination, transform) = (origin.rect(destination), origin.transform(&transform));
                let Some(fitted) = instance::texture(source, destination, &transform, filter, opacity, &target) else {
                    return;
                };
                if let Some(instance) = fitted.instance.with_mask(source, mask_source, kind) {
                    self.push_masked(texture, mask, &instance, fitted.needs_scissor);
                }
            }
            Draw::FillCoverage {
                coverage,
                paint,
                opacity,
                blend_mode,
            } => self.add_coverage(coverage, paint, opacity, blend_mode),
            Draw::DrawImage {
                texture,
                source,
                destination,
                transform,
                filter,
                constraint,
                antialias,
                clip,
                opacity,
                blend_mode,
            } => {
                let Some(source_texture) = self.image_source(texture) else {
                    return;
                };
                let origin = LocalOrigin::of(destination, &transform);
                let moved_transform = origin.transform(&transform);
                let moved_clip = clip.map(|rounded| origin.rounded(*rounded));
                let common = image::Common {
                    transform: &moved_transform,
                    filter,
                    antialias,
                    clip: moved_clip.as_ref(),
                    target: self.draw_target,
                };
                let moved_destination = origin.rect(destination);
                if let Some(mut fitted) = image::image(source_texture, source, moved_destination, constraint, &common) {
                    if antialias && (self.clip_has_sides || clip.is_some()) {
                        fitted.instance.widen_shape(|edges| {
                            origin.rect(self.widened_under_clip(origin.unmoved(edges), &transform, clip))
                        });
                    }
                    if opacity < 1.0 || opacity.is_nan() {
                        let (instance, levels) = fitted.instance.with_opacity(opacity);
                        if levels == 0 && blend::keeps_destination_under_transparent(blend_mode) {
                            return;
                        }
                        fitted.instance = instance;
                    }
                    let bounds = || shadow::pixel_bounds(destination, &transform, space);
                    // Only source-over draws the parts of a large antialiased image, as for fills. The parts that need
                    // no antialiasing come first, so that they form a step of simple draws.
                    if blend_mode == BlendMode::SourceOver
                        && let Some(parts) = fitted.instance.parts(&moved_transform, &self.draw_target)
                    {
                        for instance in parts.into_iter().rev().flatten() {
                            let part = Fitted {
                                instance,
                                needs_scissor: fitted.needs_scissor,
                            };
                            self.push_image(texture, &part, blend_mode, || None);
                        }
                        return;
                    }
                    self.push_image(texture, &fitted, blend_mode, bounds);
                }
            }
            Draw::DrawImageRepeated {
                texture,
                source,
                tiling,
                area,
                transform,
                filter,
                antialias,
                clip,
                blend_mode,
            } => {
                let Some(source_texture) = self.image_source(texture) else {
                    return;
                };
                let origin = LocalOrigin::of(area, &transform);
                let moved_transform = origin.transform(&transform);
                let moved_clip = clip.map(|rounded| origin.rounded(*rounded));
                let common = image::Common {
                    transform: &moved_transform,
                    filter,
                    antialias,
                    clip: moved_clip.as_ref(),
                    target: self.draw_target,
                };
                let moved_tiling = Tiling {
                    tile: origin.rect(tiling.tile),
                    ..tiling
                };
                if let Some(mut fitted) =
                    image::repeated(source_texture, source, &moved_tiling, origin.rect(area), &common)
                {
                    if antialias && (self.clip_has_sides || clip.is_some()) {
                        fitted.instance.widen_shape(|edges| {
                            origin.rect(self.widened_under_clip(origin.unmoved(edges), &transform, clip))
                        });
                    }
                    let bounds = || shadow::pixel_bounds(area, &transform, space);
                    self.push_image(texture, &fitted, blend_mode, bounds);
                }
            }
            Draw::DrawMask {
                atlas,
                location,
                x,
                y,
                color,
                opacity,
                blend_mode,
            } => {
                let color = self.mask_color(color, opacity);
                let rect = IntRect::new(x, y, location.rect.width, location.rect.height);
                let invisible = color[3] <= 0.0 && blend::keeps_destination_under_transparent(blend_mode);
                // LCD masks only blend with source-over, see lcd.wgsl.
                let kind = match atlas.format() {
                    AtlasFormat::Mask => QuadKind::Mask,
                    AtlasFormat::Color => QuadKind::ColorMask,
                    AtlasFormat::LcdMask if self.dual_source && blend_mode == BlendMode::SourceOver => {
                        QuadKind::LcdMask
                    }
                    AtlasFormat::LcdMask => {
                        self.invalid_draws += 1;
                        return;
                    }
                };
                if invisible {
                    return;
                }
                let Some(texture) = atlas.texture_for(location) else {
                    self.unavailable_sources += 1;
                    return;
                };
                let Some(inside) = self.place_in_scissor(rect) else {
                    return;
                };
                // Pages are at most 4096 texels wide and high, so each position fits 16 bits.
                let source = location.rect.x as u32 | (location.rect.y as u32) << 16;
                let route = if blend_mode == BlendMode::SourceOver {
                    None
                } else {
                    let edges = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height].map(i64::from);
                    let Some(output) = self.rare_output(blend_mode, || Some(edges)) else {
                        return;
                    };
                    Some(output)
                };
                self.push_any_quad(route, (rect, kind, source, inside), color, 0, None, Some(texture));
            }
            Draw::Shadow(shadow) => {
                if matches!(shadow.shape, crate::draw::ShadowShape::Masks { atlas, .. } if atlas.format() != AtlasFormat::Mask)
                {
                    self.invalid_draws += 1;
                    return;
                }
                let axis_aligned = shadow.transform.scales_and_translates();
                if (!axis_aligned && self.add_analytic_shadow(shadow))
                    || self.add_fill_shadow(shadow)
                    || (axis_aligned
                        && (self.shadow_retry.is_none() || self.shadow_retry == Some(PlacementFailure::Allocation))
                        && self.add_analytic_shadow(shadow))
                    || self.shadow_retry.is_some()
                    || shadow::is_invisible(shadow, self.scissor, &mut self.kernels)
                {
                    return;
                }
                self.region_refusals += 1;
            }
            Draw::DrawFiltered(filtered) => self.add_filtered(filtered),
            Draw::BackdropFilter(backdrop) => self.add_backdrop(backdrop),
        }
    }

    #[inline(always)]
    fn add_masks(&mut self, draws: &[Draw<'a>]) {
        if self.scissor_is_empty {
            return;
        }
        for draw in draws {
            let Draw::DrawMask {
                atlas,
                location,
                x,
                y,
                color,
                opacity,
                ..
            } = *draw
            else {
                continue;
            };
            let kind = match atlas.format() {
                AtlasFormat::Mask => QuadKind::Mask,
                AtlasFormat::Color => QuadKind::ColorMask,
                AtlasFormat::LcdMask if self.dual_source => QuadKind::LcdMask,
                AtlasFormat::LcdMask => {
                    self.invalid_draws += 1;
                    continue;
                }
            };
            let color = self.mask_color(color, opacity);
            if color[3] <= 0.0 {
                continue;
            }
            let Some(texture) = atlas.texture_for(location) else {
                self.unavailable_sources += 1;
                continue;
            };
            let rect = IntRect::new(x, y, location.rect.width, location.rect.height);
            let Some(inside) = self.place_in_scissor(rect) else {
                continue;
            };
            let source = location.rect.x as u32 | (location.rect.y as u32) << 16;
            self.push_any_quad(None, (rect, kind, source, inside), color, 0, None, Some(texture));
        }
    }

    fn update_draw_target(&mut self) {
        self.draw_target = Target {
            pixel_to_clip: self.draw_target.pixel_to_clip,
            clip_origin: self.draw_target.clip_origin,
            scissor: (self.scissor != self.emitted_scissor).then_some(self.scissor),
            clip: self.clip.map_or(0, |index| self.clips[index].value),
        };
    }

    /// Plans the rects of a texture drawn through a filter graph over the pixels that the draw can touch, and adds the
    /// draw of the result, whose instance the run of the graph fills in.
    fn add_filtered(&mut self, draw: &'a FilteredTexture<'a>) {
        let texture = draw.texture;
        if self.plain_source(texture).is_none() {
            return;
        }
        let source = draw.source;
        let inside = geometry::intersect(
            [
                source.x,
                source.y,
                source.x.saturating_add(source.width),
                source.y.saturating_add(source.height),
            ]
            .map(i64::from),
            [0, 0, i64::from(texture.width()), i64::from(texture.height())],
        );
        let shift = (
            i64::from(draw.x) - i64::from(source.x),
            i64::from(draw.y) - i64::from(source.y),
        );
        let inside = inside.map(|edges| {
            [
                edges[0] + shift.0,
                edges[1] + shift.1,
                edges[2] + shift.0,
                edges[3] + shift.1,
            ]
        });
        let region = self.scissor;
        let Some(geometry) = filter::geometry(draw.graph, inside, region, &mut self.kernels) else {
            self.invalid_draws += 1;
            return;
        };
        // A blend mode that changes the destination under a transparent source changes every pixel of the region.
        let covered = if blend::keeps_destination_under_transparent(draw.blend_mode) {
            geometry.output()
        } else {
            Some(region)
        };
        let Some(covered) = covered else {
            return;
        };
        let (output, header) = if draw.blend_mode == BlendMode::SourceOver {
            (Output::SourceOver, None)
        } else {
            let Some(route) = self.rare_output(draw.blend_mode, || Some(covered)) else {
                return;
            };
            route
        };
        let job = self.filter_jobs.len();
        self.filter_jobs.push(FilterJob {
            graph: draw.graph,
            geometry,
            kind: FilterKind::Layer {
                draw,
                source: inside.unwrap_or_default(),
                covered,
            },
            instance: self.instances.len() as u32,
            result: None,
            passes: 0..0,
            image_bind_group: None,
        });
        let instance = RareInstance::Shape(&Instance::zeroed());
        self.push_rare(
            Program::FilteredTexture,
            output,
            RareSource::Filtered(job),
            header,
            instance,
            true,
        );
    }

    fn add_backdrop(&mut self, draw: &'a BackdropFilter<'a>) {
        let target = self.space;
        let Some(region) = shadow::pixel_bounds(draw.region.rect, &Transform::IDENTITY, target)
            .and_then(|bounds| geometry::intersect(bounds, self.scissor))
        else {
            return;
        };
        match draw.source {
            Some(source) if self.plain_source(source.texture).is_none() => return,
            None if !self.target_readable => {
                self.invalid_draws += 1;
                return;
            }
            _ => {}
        }
        let Some(geometry) = filter::geometry(draw.graph, Some(target), region, &mut self.kernels) else {
            self.invalid_draws += 1;
            return;
        };
        if geometry.output().is_none() {
            return;
        }
        let job = self.filter_jobs.len();
        self.filter_jobs.push(FilterJob {
            graph: draw.graph,
            geometry,
            kind: FilterKind::Backdrop { draw },
            instance: self.images.len() as u32,
            result: None,
            passes: 0..0,
            image_bind_group: None,
        });
        // A backdrop of a texture is filtered before the list, which then does not break.
        if draw.source.is_none() {
            self.steps.push(Step::Backdrop(job));
        }
        let instance = RareInstance::Image(&ImageInstance::zeroed());
        let source = RareSource::Filtered(job);
        self.push_rare(Program::Image, Output::SourceOver, source, None, instance, true);
    }

    fn image_source(&mut self, texture: &Texture) -> Option<SourceTexture> {
        if !sampling::image_sampleable(texture.wgpu_texture()) || texture.texture == self.target {
            self.unavailable_sources += 1;
            return None;
        }
        Some(SourceTexture {
            width: texture.width(),
            height: texture.height(),
            alpha: texture.state.alpha,
            converted: texture.is_converted(),
        })
    }

    fn plain_source(&mut self, texture: &Texture) -> Option<SourceTexture> {
        let source = self.image_source(texture)?;
        if source.converted {
            self.unavailable_sources += 1;
            return None;
        }
        Some(source)
    }

    fn push_image(
        &mut self,
        texture: &'a Texture,
        fitted: &Fitted<ImageInstance>,
        blend_mode: BlendMode,
        bounds: impl FnOnce() -> Option<Edges>,
    ) {
        let (instance, needs_scissor) = (&fitted.instance, fitted.needs_scissor);
        let bind_group = self.image_bindings.for_texture(
            &self.device,
            &texture.texture,
            &texture.state,
            instance.deepest_mip_level(),
            &mut self.mip_jobs,
        );
        let gain = texture
            .gain_map
            .as_deref()
            .filter(|_| self.target.format() == EXTENDED_TEXTURE_FORMAT);
        let conversion = texture.state.conversion.as_deref();
        if (gain.is_some() || conversion.is_some()) && blend_mode != BlendMode::Clear {
            let mut conversion_header = None;
            if let Some(conversion) = conversion {
                let Some(header) = self.conversion_header(&texture.state, conversion) else {
                    return;
                };
                conversion_header = Some(header);
            }
            let (program, source, header) = if let Some(gain) = gain {
                let Some(header) = self.push_texels(&gain.texels(conversion_header)) else {
                    return;
                };
                (
                    Program::GainImage,
                    RareSource::GainImage(bind_group, &gain.map.texture),
                    header,
                )
            } else {
                (
                    Program::ConvertedImage,
                    RareSource::Image(bind_group),
                    conversion_header.unwrap_or_default(),
                )
            };
            let instance = RareInstance::Image(&instance.converting(header));
            // A converted color can exceed its alpha. Multiply then has a factor above 1 for the destination, which dual-source
            // blending clamps, so it reads the destination.
            let route = match blend_mode {
                BlendMode::SourceOver => Some((Output::SourceOver, None)),
                BlendMode::Multiply => self
                    .read_destination(bounds(), blend_mode)
                    .map(|header| (Output::ReadsDestination, Some(header))),
                _ => self.rare_output(blend_mode, bounds),
            };
            if let Some((output, header)) = route {
                self.push_rare(program, output, source, header, instance, needs_scissor);
            }
            return;
        }
        match (blend_mode, instance.has_partial_coverage() || self.is_clipped()) {
            (BlendMode::SourceOver, _) => {
                self.push_image_instance(ImagePipeline::SourceOver, &bind_group, instance, needs_scissor);
            }
            (BlendMode::Source, false) => {
                self.push_image_instance(ImagePipeline::Replace, &bind_group, instance, needs_scissor);
            }
            (BlendMode::Source, true) => {
                self.push_image_instance(ImagePipeline::Erase, &bind_group, &instance.erasing(), needs_scissor);
                self.push_image_instance(ImagePipeline::Add, &bind_group, instance, needs_scissor);
            }
            (BlendMode::Clear, _) => {
                self.push_image_instance(ImagePipeline::Erase, &bind_group, &instance.erasing(), needs_scissor);
            }
            (mode, _) => {
                if let Some((output, header)) = self.rare_output(mode, bounds) {
                    let source = RareSource::Image(bind_group);
                    let instance = RareInstance::Image(instance);
                    self.push_rare(Program::Image, output, source, header, instance, needs_scissor);
                }
            }
        }
    }

    fn push_image_instance(
        &mut self,
        pipeline: ImagePipeline,
        bind_group: &wgpu::BindGroup,
        instance: &ImageInstance,
        needs_scissor: bool,
    ) {
        self.emit_state(needs_scissor);
        let instance_variant = instance.variant();
        let clip = instance.draw_clip();
        let index = self.images.len() as u32;
        self.images.push(*instance);
        let starts_buffer = (index as usize).is_multiple_of(IMAGES_PER_BUFFER);
        if !starts_buffer
            && let Some(Step::Images {
                pipeline: last_pipeline,
                bind_group: last_bind_group,
                clipped,
                variant,
                instances,
            }) = self.steps.last_mut()
            && *last_pipeline == pipeline
            && last_bind_group == bind_group
            && instances.end == index
            && match (*variant, instance_variant) {
                (ImageVariant::General, ImageVariant::General) => true,
                (ImageVariant::General, _) => instance.pixel_area(&self.draw_target) < MIN_SIMPLE_STEP_PIXELS,
                (_, other) => other != ImageVariant::General,
            }
        {
            *clipped |= clip != 0;
            *variant = (*variant).max(instance_variant);
            instances.end = index + 1;
            return;
        }
        self.steps.push(Step::Images {
            pipeline,
            bind_group: bind_group.clone(),
            clipped: clip != 0,
            variant: instance_variant,
            instances: index..index + 1,
        });
    }

    /// The solid quads need no coverage bytes. Other quads can cross an alpha texture boundary.
    fn add_coverage(&mut self, coverage: &Coverage, paint: Paint<'a>, opacity: f32, blend_mode: BlendMode) {
        let keeps_destination = blend::keeps_destination_under_transparent(blend_mode);
        if clamped_opacity(opacity) <= 0.0 && keeps_destination {
            return;
        }
        let Some(region) = geometry::intersect(self.scissor, self.part) else {
            return;
        };
        if coverage.alpha_bytes_in(region) > self.free_alpha_bytes() {
            self.region_refusals += 1;
            return;
        }
        let Some((color, paint)) = self.paint(paint, opacity, LocalOrigin::ZERO) else {
            return;
        };
        if color[3] <= 0.0 && keeps_destination {
            return;
        }
        let route = if blend_mode == BlendMode::SourceOver {
            (paint & instance::PATTERN_PAINT != 0).then_some((Output::SourceOver, None))
        } else {
            let Some(output) = self.rare_output(blend_mode, || shadow::coverage_bounds(coverage)) else {
                return;
            };
            Some(output)
        };
        self.add_coverage_quads(
            coverage,
            (0, 0),
            region,
            Self::place_in_scissor,
            |batches, quad, alpha_texture| {
                batches.push_any_quad(route, quad, color, paint, alpha_texture, None);
            },
        );
    }

    /// `place` gives whether a rect lies inside the scissor rect, or None to leave it out.
    fn add_coverage_quads(
        &mut self,
        coverage: &Coverage,
        offset: (i64, i64),
        region: Edges,
        place: impl Fn(&Self, IntRect) -> Option<bool>,
        mut push: impl FnMut(&mut Self, (IntRect, QuadKind, u32, bool), Option<u32>),
    ) {
        for quad in coverage.quads() {
            let Some(rect) = coverage.target_rect(&quad) else {
                continue;
            };
            let (Ok(x), Ok(y)) = (
                i32::try_from(i64::from(rect.x) + offset.0),
                i32::try_from(i64::from(rect.y) + offset.1),
            ) else {
                continue;
            };
            let rect = IntRect::new(x, y, rect.width, rect.height);
            let Some(inside) = place(self, rect) else {
                continue;
            };
            let Some(column) = quad.alpha_column else {
                push(self, (rect, QuadKind::Solid, 0, inside), None);
                continue;
            };
            let Some([left, _, right, _]) = geometry::intersect(edges_of(rect), region) else {
                continue;
            };
            let start = (column as usize + (left - i64::from(rect.x)) as usize) * 4;
            let width = (right - left) as i32;
            let Some(bytes) = coverage.alphas().get(start..start + width as usize * 4) else {
                self.invalid_draws += 1;
                continue;
            };
            let rect = IntRect::new(left as i32, rect.y, width, rect.height);
            self.add_alpha_columns(bytes, rect, |batches, part, texture, first_column| {
                push(
                    batches,
                    (part, QuadKind::AlphaColumns, first_column, inside),
                    Some(texture),
                );
            });
        }
    }

    /// Copies whole columns of coverage bytes into the alpha textures, a texture after the other, and gives `push` the
    /// rect of each run of columns in one texture, from the left side of `rect` on, with the texture and the first
    /// column in it.
    fn add_alpha_columns(
        &mut self,
        mut bytes: &[u8],
        rect: IntRect,
        mut push: impl FnMut(&mut Self, IntRect, u32, u32),
    ) {
        let mut x = i64::from(rect.x);
        while !bytes.is_empty() {
            let (Ok(left), Some((texture, first_column, columns))) =
                (i32::try_from(x), self.append_alpha_columns(bytes))
            else {
                self.region_refusals += 1;
                break;
            };
            push(
                self,
                IntRect::new(left, rect.y, columns as i32, rect.height),
                texture,
                first_column,
            );
            x += columns as i64;
            bytes = &bytes[columns * 4..];
        }
    }

    fn push_any_quad(
        &mut self,
        route: Option<(Output, Option<u32>)>,
        (rect, kind, source, inside): (IntRect, QuadKind, u32, bool),
        color: [f32; 4],
        paint: u32,
        alpha_texture: Option<u32>,
        mask: Option<&'a Texture>,
    ) {
        let target = &self.draw_target;
        let lcd = kind == QuadKind::LcdMask;
        match route {
            None if self.quads_in_long_run => {
                if let Some(quad) = QuadInstance::new(rect, kind, source, color, paint, target, inside) {
                    self.push_long_run_quad(&quad, alpha_texture, mask, lcd);
                }
            }
            None => {
                if let Some(instance) = instance::quad(rect, kind, source, color, paint, target, inside) {
                    self.quad_count += 1;
                    let quad_textures = (alpha_texture, mask);
                    let pipeline = if lcd {
                        Pipeline::FillLcd
                    } else {
                        Pipeline::FillSourceOver
                    };
                    self.push_draw(pipeline, None, quad_textures, &instance, false, false);
                }
            }
            Some((output, header)) => {
                if let Some(quad) = QuadInstance::new(rect, kind, source, color, paint, target, inside) {
                    // The image of a pattern takes the place of the mask.
                    let (program, mask) = if paint & instance::PATTERN_PAINT != 0 {
                        (Program::PatternQuads, self.pattern)
                    } else {
                        (Program::Quads, mask)
                    };
                    let source = RareSource::Quads { alpha_texture, mask };
                    self.push_rare(program, output, source, header, RareInstance::Quad(&quad), false);
                }
            }
        }
    }

    fn push_long_run_quad(
        &mut self,
        quad: &QuadInstance,
        alpha_texture: Option<u32>,
        mask: Option<&'a Texture>,
        lcd: bool,
    ) {
        self.emit_state(false);
        let clip = self.clip_value();
        let index = self.quads.len() as u32;
        self.quads.push(*quad);
        let program = LONG_QUAD_RUN_PIPELINE.program;
        let pipeline = (program, if lcd { Output::Lcd } else { Output::SourceOver });
        let source = RareSource::Quads { alpha_texture, mask };
        if !(index as usize).is_multiple_of(QUADS_PER_BUFFER)
            && let Some(Step::Rare {
                pipeline: last_pipeline,
                source: last_source,
                clipped,
                instances,
            }) = self.steps.last_mut()
            && (*last_pipeline == pipeline
                || (!lcd
                    && *last_pipeline == (program, Output::Lcd)
                    && quad.pixel_area(&self.draw_target) <= LCD_JOIN_PIXELS))
            && instances.end == index
            && last_source.join(&source)
        {
            *clipped |= clip != 0;
            instances.end = index + 1;
            return;
        }
        let pipeline = if !lcd && quad.pixel_area(&self.draw_target) <= LCD_JOIN_PIXELS && self.follows_lcd_step() {
            (program, Output::Lcd)
        } else {
            pipeline
        };
        self.steps.push(Step::Rare {
            pipeline,
            source,
            clipped: clip != 0,
            instances: index..index + 1,
        });
    }

    fn rare_output(
        &mut self,
        mode: BlendMode,
        bounds: impl FnOnce() -> Option<Edges>,
    ) -> Option<(Output, Option<u32>)> {
        // Over transparent pixels, a blend mode of the colors gives the source, as source-over does.
        if blend::is_source_over_on_transparent(mode)
            && let Some([steps, instances, quads, images]) = self.transparent_from
            && self.instances.len() == instances
            && self.quads.len() == quads
            && self.images.len() == images
            && self
                .steps
                .get(steps..)
                .is_some_and(|steps| steps.iter().all(|step| matches!(step, Step::Scissor(_))))
        {
            return Some((Output::SourceOver, None));
        }
        if self.target.format() == EXTENDED_TEXTURE_FORMAT && matches!(mode, BlendMode::Plus | BlendMode::Multiply) {
            let header = self.read_destination(bounds(), mode)?;
            return Some((Output::ReadsDestination, Some(header)));
        }
        match blend::route(mode) {
            Route::Fixed(output) => Some((output, None)),
            Route::Dual(output) if self.dual_source => Some((output, None)),
            Route::Common | Route::Dual(_) | Route::ReadsDestination => {
                let header = self.read_destination(bounds(), mode)?;
                Some((Output::ReadsDestination, Some(header)))
            }
        }
    }

    /// Plans the copy of the pixels that a draw that reads the destination can touch, inside the scissor rect, and adds
    /// the header of the draw to the data texture, see blend.wgsl. Returns the first texel of the header, or None if
    /// the draw draws nothing.
    fn read_destination(&mut self, bounds: Option<Edges>, mode: BlendMode) -> Option<u32> {
        // The draw only reads the pixels of the part of the target that the texture holds.
        let region =
            geometry::intersect(bounds?, self.scissor).and_then(|region| geometry::intersect(region, self.part))?;
        if !self.target_copyable {
            self.invalid_draws += 1;
            return None;
        }
        if self.gradient_texels.len() + 2 > self.gradient_capacity {
            self.data_refusals += 1;
            return None;
        }
        // The draw joins the break of the draw before if no other draw came between them.
        let after_last_read = self
            .steps
            .get(self.destination.steps_after_last_read..)
            .unwrap_or_default();
        let joins = after_last_read.iter().all(|step| matches!(step, Step::Scissor(_)));
        let Some((place, starts_break)) = self.destination.place(
            region,
            joins,
            (self.space[2] - self.space[0]) as u32,
            self.max_texture_side,
        ) else {
            self.region_refusals += 1;
            return None;
        };
        if starts_break {
            self.steps
                .push(Step::CopyDestination(self.destination.breaks.len() - 1));
        }
        let header = self.gradient_texels.len() as u32;
        self.gradient_texels.push([
            mode as u32 as f32,
            (i64::from(place.0) - region[0]) as f32,
            (i64::from(place.1) - region[1]) as f32,
            self.clip_value() as f32,
        ]);
        // The region is inside the target, so its edges are whole numbers that floats hold exactly.
        self.gradient_texels.push(region.map(|edge| edge as f32));
        Some(header)
    }

    #[inline]
    fn mask_color(&mut self, color: Color, opacity: f32) -> [f32; 4] {
        let (last_color, last_opacity, premultiplied) = &mut self.last_mask_color;
        if *last_color != color || *last_opacity != opacity.to_bits() {
            *last_color = color;
            *last_opacity = opacity.to_bits();
            *premultiplied = premultiplied_with_opacity(color, opacity);
        }
        *premultiplied
    }

    /// The value of the current clip in the instances, see clip.wgsl: 0 for no clip.
    fn clip_value(&self) -> u32 {
        self.draw_target.clip
    }

    /// The first texel of the destination-reading header goes in the instance's clip field.
    fn push_rare(
        &mut self,
        program: Program,
        output: Output,
        source: RareSource<'a>,
        header: Option<u32>,
        instance: RareInstance<'_>,
        needs_scissor: bool,
    ) {
        self.emit_state(needs_scissor);
        let clip = header.unwrap_or_else(|| self.clip_value());
        let clipped = self.clip_value() != 0;
        let (index, per_buffer) = match instance {
            RareInstance::Shape(instance) => {
                self.instances.push(*instance);
                let index = self.instances.len() - 1;
                self.instances[index].set_draw_clip(clip);
                (index, INSTANCES_PER_BUFFER)
            }
            RareInstance::Quad(quad) => {
                self.quads.push(*quad);
                let index = self.quads.len() - 1;
                self.quads[index].set_draw_clip(clip);
                (index, QUADS_PER_BUFFER)
            }
            RareInstance::Image(image) => {
                self.images.push(*image);
                let index = self.images.len() - 1;
                self.images[index].set_draw_clip(clip);
                (index, IMAGES_PER_BUFFER)
            }
        };
        let index = index as u32;
        let starts_buffer = (index as usize).is_multiple_of(per_buffer);
        let merged = !starts_buffer
            && match self.steps.last_mut() {
                Some(Step::Rare {
                    pipeline,
                    source: last_source,
                    clipped: last_clipped,
                    instances,
                }) if *pipeline == (program, output) && instances.end == index => {
                    let joins = last_source.join(&source);
                    if joins {
                        *last_clipped |= clipped;
                        instances.end = index + 1;
                    }
                    joins
                }
                _ => false,
            };
        if !merged {
            self.steps.push(Step::Rare {
                pipeline: (program, output),
                source,
                clipped,
                instances: index..index + 1,
            });
        }
        if header.is_some() {
            self.destination.steps_after_last_read = self.steps.len();
        }
    }

    /// A gradient or pattern maps coordinates relative to `origin`. Zero means a solid color.
    #[inline(always)]
    fn paint(&mut self, paint: Paint<'a>, opacity: f32, origin: LocalOrigin) -> Option<([f32; 4], u32)> {
        match paint {
            Paint::Color(color) => Some((premultiplied_with_opacity(color, opacity), 0)),
            Paint::Gradient(gradient) => self.gradient_paint(gradient, opacity, origin),
            Paint::Pattern(pattern) => self.pattern_paint(pattern, opacity, origin),
        }
    }

    #[inline(never)]
    fn gradient_paint(&mut self, gradient: &'a Gradient, opacity: f32, origin: LocalOrigin) -> Option<([f32; 4], u32)> {
        match gradient.prepared() {
            Prepared::Nothing => None,
            Prepared::Solid(color) => Some((color.map(|channel| channel * clamped_opacity(opacity)), 0)),
            Prepared::Texels(texels) => {
                let header = self.gradient_header(gradient, texels, origin)?;
                Some(([clamped_opacity(opacity); 4], header + 1))
            }
        }
    }

    fn conversion_header(&mut self, state: &Arc<TextureState>, conversion: &[[f32; 4]]) -> Option<u32> {
        let key = Arc::as_ptr(state).addr();
        if let Some(header) = self.conversion_headers.get(&key) {
            return Some(*header);
        }
        let header = self.push_texels(conversion)?;
        self.conversion_headers.insert(key, header);
        Some(header)
    }

    /// The first texel of the gradient in the gradient data of the list, for draws in the local space at `origin`. A
    /// gradient is added once for each origin. Returns None if its data does not fit.
    fn gradient_header(&mut self, gradient: &'a Gradient, texels: &[[f32; 4]], origin: LocalOrigin) -> Option<u32> {
        let key = (std::ptr::from_ref(gradient).addr(), origin.key());
        if let Some(header) = self.gradient_headers.get(&key) {
            return Some(*header);
        }
        let header = self.push_texels(texels)?;
        if let Some(rows) = gradient.rows_from(origin) {
            let first = header as usize;
            for (texel, row) in self.gradient_texels[first..first + 2].iter_mut().zip(rows) {
                texel[..3].copy_from_slice(&row);
            }
        }
        self.gradient_headers.insert(key, header);
        Some(header)
    }

    fn push_texels(&mut self, texels: &[[f32; 4]]) -> Option<u32> {
        if self.gradient_texels.len() + texels.len() > self.gradient_capacity {
            self.data_refusals += 1;
            return None;
        }
        let first = self.gradient_texels.len() as u32;
        self.gradient_texels.extend_from_slice(texels);
        Some(first)
    }

    fn free_alpha_bytes(&self) -> usize {
        let used_in_current = match self.used_alpha_textures {
            0 => 0,
            used => self.alpha_bytes[used - 1].len(),
        };
        let textures_left = MAX_ALPHA_TEXTURES - self.used_alpha_textures.max(1);
        self.alpha_texture_capacity - used_in_current + textures_left * self.alpha_texture_capacity
    }

    /// Appends as many whole columns of 4 bytes as fit into the current alpha texture, after starting a new one if
    /// it is full. Returns the texture, the first column in it and the number of columns, or None if no bytes are
    /// left or no texture is left.
    fn append_alpha_columns(&mut self, bytes: &[u8]) -> Option<(u32, u32, usize)> {
        let columns = bytes.len() / 4;
        if columns == 0 {
            return None;
        }
        loop {
            if let Some(current) = self.used_alpha_textures.checked_sub(1) {
                let page = &mut self.alpha_bytes[current];
                let free_columns = (self.alpha_texture_capacity - page.len()) / 4;
                if free_columns > 0 {
                    let count = free_columns.min(columns);
                    let first_column = (page.len() / 4) as u32;
                    page.extend_from_slice(&bytes[..count * 4]);
                    self.first_alpha_texture.get_or_insert(current);
                    return Some((current as u32, first_column, count));
                }
            }
            if self.used_alpha_textures == MAX_ALPHA_TEXTURES {
                return None;
            }
            if self.alpha_bytes.len() == self.used_alpha_textures {
                self.alpha_bytes.push(Vec::new());
            }
            self.alpha_bytes[self.used_alpha_textures].clear();
            self.used_alpha_textures += 1;
        }
    }

    /// Where a rect of target pixels lies against the scissor rect: None if it has no pixel inside it, or else whether
    /// it lies wholly inside, so that its quad needs no cut. This decides per quad, from its own rect, which is cheaper
    /// than the cut.
    #[inline]
    fn place_in_scissor(&self, rect: IntRect) -> Option<bool> {
        let [scissor_left, scissor_top, scissor_right, scissor_bottom] = self.scissor;
        let (left, top) = (i64::from(rect.x), i64::from(rect.y));
        let (right, bottom) = (left + i64::from(rect.width), top + i64::from(rect.height));
        if left >= scissor_right || right <= scissor_left || top >= scissor_bottom || bottom <= scissor_top {
            return None;
        }
        Some(left >= scissor_left && top >= scissor_top && right <= scissor_right && bottom <= scissor_bottom)
    }

    #[inline(always)]
    fn push_draw(
        &mut self,
        pipeline: Pipeline,
        texture: Option<&'a Texture>,
        (alpha_texture, mask): (Option<u32>, Option<&'a Texture>),
        instance: &Instance,
        needs_scissor: bool,
        ring: bool,
    ) {
        self.emit_state(needs_scissor);
        let clip = instance.draw_clip();
        let index = self.instances.len() as u32;
        self.instances.push(*instance);
        let starts_buffer = (index as usize).is_multiple_of(INSTANCES_PER_BUFFER);
        if !starts_buffer
            && let Some(Step::Draw {
                pipeline: last_pipeline,
                texture: last_texture,
                alpha_texture: last_alpha_texture,
                mask: last_mask,
                clipped,
                rings,
                instances,
            }) = self.steps.last_mut()
            && (*last_pipeline == pipeline
                || (*last_pipeline == Pipeline::FillLcd
                    && pipeline == Pipeline::FillSourceOver
                    && instance.pixel_area(&self.draw_target) <= LCD_JOIN_PIXELS))
            && instances.end == index
            && last_texture.map(std::ptr::from_ref) == texture.map(std::ptr::from_ref)
            && (alpha_texture.is_none() || last_alpha_texture.is_none() || *last_alpha_texture == alpha_texture)
            && (mask.is_none()
                || last_mask.is_none()
                || last_mask.map(std::ptr::from_ref) == mask.map(std::ptr::from_ref))
        {
            *last_alpha_texture = last_alpha_texture.or(alpha_texture);
            *last_mask = last_mask.or(mask);
            *clipped |= clip != 0;
            *rings |= ring;
            instances.end = index + 1;
            return;
        }
        // A small fill with source-over after a step of LCD masks takes their pipeline, which blends it as source-over,
        // so that the pass changes no pipeline, see lcd.wgsl and LCD_JOIN_PIXELS.
        let pipeline = if pipeline == Pipeline::FillSourceOver
            && instance.pixel_area(&self.draw_target) <= LCD_JOIN_PIXELS
            && self.follows_lcd_step()
        {
            Pipeline::FillLcd
        } else {
            pipeline
        };
        self.steps.push(Step::Draw {
            pipeline,
            texture,
            alpha_texture,
            mask,
            clipped: clip != 0,
            rings: ring,
            instances: index..index + 1,
        });
    }

    #[inline(never)]
    fn follows_lcd_step(&self) -> bool {
        let last = self.steps.iter().rev().find(|step| !matches!(step, Step::Scissor(_)));
        match last {
            Some(Step::Draw { pipeline, .. }) => *pipeline == Pipeline::FillLcd,
            Some(Step::Rare {
                pipeline: (_, output), ..
            }) => *output == Output::Lcd,
            _ => false,
        }
    }

    fn push(&mut self, pipeline: Pipeline, texture: Option<&'a Texture>, instance: &Instance, needs_scissor: bool) {
        self.push_draw(pipeline, texture, (None, None), instance, needs_scissor, false);
    }

    /// `bounds` gives the target pixels that the fill can touch. `ring` tells that the fill is a ring, see
    /// `add_ring()`.
    fn push_fill(
        &mut self,
        fitted: &Fitted<Instance>,
        blend_mode: BlendMode,
        (antialias, ring): (bool, bool),
        bounds: impl FnOnce() -> Option<Edges>,
    ) {
        let (instance, needs_scissor) = (&fitted.instance, fitted.needs_scissor);
        if instance.has_pattern() && blend_mode != BlendMode::Clear {
            self.push_pattern_fill(fitted, blend_mode, bounds);
            return;
        }
        let push = |batches: &mut Self, pipeline, instance: &Instance| {
            batches.push_draw(pipeline, None, (None, None), instance, needs_scissor, ring);
        };
        match (blend_mode, antialias || self.is_clipped()) {
            (BlendMode::SourceOver, _) => push(self, Pipeline::FillSourceOver, instance),
            (BlendMode::Source, false) => push(self, Pipeline::FillReplace, instance),
            (BlendMode::Source, true) => {
                // GPU blending cannot scale the destination by coverage while it adds the source. Partial Source coverage
                // therefore takes two ordered draws.
                push(self, Pipeline::FillErase, &instance.with_white_color());
                push(self, Pipeline::FillAdd, instance);
            }
            (BlendMode::Clear, _) => push(self, Pipeline::FillErase, &instance.with_white_color()),
            (mode, _) => {
                if let Some((output, header)) = self.rare_output(mode, bounds) {
                    let instance = RareInstance::Shape(instance);
                    let source = RareSource::Fill;
                    self.push_rare(Program::Fill, output, source, header, instance, needs_scissor);
                }
            }
        }
    }

    #[inline(never)]
    fn push_fill_parts(
        &mut self,
        ((rect, radii), transform): (shadow::ClampedRoundedRect, &Transform),
        (color, paint): ([f32; 4], u32),
        blend_mode: BlendMode,
    ) -> bool {
        let m = &transform.elements;
        let scales = m[0][1] == 0.0 && m[1][0] == 0.0 && m[3] == [0.0, 0.0, 0.0, 1.0];
        let pixels = (rect.width * m[0][0] * rect.height * m[1][1]).abs();
        if blend_mode != BlendMode::SourceOver
            || paint & instance::PATTERN_PAINT != 0
            || !scales
            || pixels.is_nan()
            || pixels < instance::MIN_PARTS_PIXELS
        {
            return false;
        }
        let (radii_x, radii_y) = radii.unwrap_or_default();
        let Some(holes) = clip::covered_pixels(rect, radii_x, radii_y, transform) else {
            return false;
        };
        if !instance::holes_worth_parts(&holes) {
            return false;
        }
        let target = self.draw_target;
        for part in instance::fill_parts(rect, radii, transform, (color, paint), holes, &target)
            .iter()
            .flatten()
        {
            self.push_fill(part, blend_mode, (true, false), || None);
        }
        true
    }

    /// Adds a ring: the outer rounded rect under the current clip with the inner rounded rect as one more shape that
    /// subtracts. Where that clip would be analytic and the paint is a color, the shader of the fill computes the clip
    /// of the inner rounded rect itself, see primitives.wgsl, so the ring needs no clip of its own and joins the batch
    /// of the fills around it. Otherwise the list plans that clip, which takes a mask, as a caller that sets it would.
    #[inline(never)]
    fn add_ring(&mut self, ring: &RoundedRectRing<'a>) {
        let RoundedRectRing {
            outer,
            inner,
            transform,
            paint,
            blend_mode,
        } = *ring;
        let fill = Draw::FillRoundedRect {
            rect: outer.rect,
            radii: outer.radii,
            transform,
            paint,
            blend_mode,
        };
        if inner.rect.is_empty_or_invalid() || outer.rect.is_empty_or_invalid() {
            self.add(&fill);
            return;
        }
        // A ring's inner rect occupies the paint data field. A paint that needs its data uses a clip that takes the inner rounded rect away.
        let solid = match paint {
            Paint::Color(_) => true,
            Paint::Gradient(gradient) => !matches!(gradient.prepared(), Prepared::Texels(_)),
            Paint::Pattern(_) => false,
        };
        if !solid {
            self.add_under_cutout(&fill, inner, transform);
            return;
        }
        let Some((color, _)) = self.paint(paint, 1.0, LocalOrigin::ZERO) else {
            return;
        };
        // The data of the inner rounded rect, as a clip holds it for a rounded rect, in the local space of the ring.
        let origin = LocalOrigin::of(outer.rect, &transform);
        let (radii_x, radii_y) = instance::clamped_radii(inner.radii, inner.rect).unwrap_or_default();
        let Some(first) = self.push_texels(&[origin.rect(inner.rect).edges(), radii_x, radii_y]) else {
            return;
        };
        let holes = (blend_mode == BlendMode::SourceOver)
            .then(|| clip::covered_pixels(inner.rect, radii_x, radii_y, &transform))
            .flatten();
        let radii = instance::clamped_radii(outer.radii, outer.rect);
        let target = self.draw_target;
        let space = self.space;
        let (rect, transform) = (origin.rect(outer.rect), origin.transform(&transform));
        for fitted in instance::ring(rect, radii, &transform, color, first, holes, &target)
            .iter()
            .flatten()
        {
            let bounds = || shadow::pixel_bounds(rect, &transform, space);
            self.push_fill(fitted, blend_mode, (true, true), bounds);
        }
    }

    /// Coincident shape edges extend beyond the clip fringe so only the clip contributes their coverage.
    #[inline(never)]
    fn widened_under_clip(&self, rect: Rect, transform: &Transform, own: Option<&RoundedRect>) -> Rect {
        let mut edges = rect.edges();
        if let Some(index) = self.clip {
            let sides = &self.clips[index].sides;
            for side in &self.clip_sides[sides.start as usize..sides.end as usize] {
                if side.transform == *transform {
                    side.widen(&mut edges);
                }
            }
        }
        let own = own.and_then(|rounded| {
            ClipSide::of(&ClipElement {
                shape: ClipShape::RoundedRect {
                    rect: rounded.rect,
                    radii: rounded.radii,
                    transform: *transform,
                },
                mode: ClipMode::Intersect,
            })
        });
        if let Some(side) = own {
            side.widen(&mut edges);
        }
        Rect::new(edges[0], edges[1], edges[2] - edges[0], edges[3] - edges[1])
    }

    #[inline(never)]
    fn clip_repeats(&self, rect: Rect, radii: Option<([f32; 4], [f32; 4])>, transform: &Transform) -> bool {
        let Some(index) = self.clip else {
            return false;
        };
        let edges = rect.edges();
        let (radii_x, radii_y) = radii.unwrap_or_default();
        let sides = &self.clips[index].sides;
        self.clip_sides[sides.start as usize..sides.end as usize]
            .iter()
            .any(|side| {
                let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= side.near);
                side.transform == *transform
                    && close(&edges, &side.edges)
                    && close(&radii_x, &side.radii.0)
                    && close(&radii_y, &side.radii.1)
            })
    }

    fn add_under_cutout(&mut self, fill: &Draw<'a>, inner: RoundedRect, transform: Transform) {
        let current = self.clip;
        let elements = current.map_or(&[][..], |index| self.clips[index].elements);
        let cutout = ClipElement {
            shape: ClipShape::RoundedRect {
                rect: inner.rect,
                radii: inner.radii,
                transform,
            },
            mode: ClipMode::Difference,
        };
        let planned = clip::plan(elements.iter().copied().chain([cutout]), self.space);
        self.clip = Some(self.add_clip(&[], planned));
        self.update_scissor();
        self.add(fill);
        self.clip = current;
        self.update_scissor();
    }

    fn push_masked(&mut self, texture: &'a Texture, mask: &'a Texture, instance: &Instance, needs_scissor: bool) {
        self.emit_state(needs_scissor);
        let clip = instance.draw_clip();
        let index = self.instances.len() as u32;
        self.instances.push(*instance);
        let starts_buffer = (index as usize).is_multiple_of(INSTANCES_PER_BUFFER);
        if !starts_buffer
            && let Some(Step::MaskedTextures {
                texture: last_texture,
                mask: last_mask,
                clipped,
                instances,
            }) = self.steps.last_mut()
            && std::ptr::eq(*last_texture, texture)
            && std::ptr::eq(*last_mask, mask)
            && instances.end == index
        {
            *clipped |= clip != 0;
            instances.end = index + 1;
            return;
        }
        self.steps.push(Step::MaskedTextures {
            texture,
            mask,
            clipped: clip != 0,
            instances: index..index + 1,
        });
    }

    fn set_clip(&mut self, clip: Option<&'a Clip<'a>>) {
        self.clip = clip.map(|clip| {
            let key = std::ptr::from_ref(clip).addr();
            if let Some(index) = self.clip_indices.get(&key) {
                return *index;
            }
            let index = self.add_clip(clip.elements, clip::plan(clip.elements.iter().copied(), self.space));
            self.clip_indices.insert(key, index);
            index
        });
        self.clip_has_sides = self.clip.is_some_and(|index| !self.clips[index].sides.is_empty());
        self.update_scissor();
    }

    fn add_clip(&mut self, elements: &'a [ClipElement<'a>], mut planned: PlannedClip<'a>) -> usize {
        let mut header = None;
        let mut value = 0;
        if planned.mechanism != Mechanism::Scissor {
            if let Some(first) = self.push_texels(&planned.texels) {
                header = Some(first);
                value = first + 1;
            } else {
                // The data does not fit, so the clip leaves nothing to draw.
                planned.bounds = None;
            }
        }
        let first = self.clip_sides.len() as u32;
        if planned.mechanism != Mechanism::Scissor {
            self.clip_sides.extend(elements.iter().filter_map(ClipSide::of));
        }
        let sides = first..self.clip_sides.len() as u32;
        self.clips.push(ListClip {
            elements,
            planned,
            header,
            value,
            used: None,
            page: None,
            sides,
        });
        self.clips.len() - 1
    }

    fn update_scissor(&mut self) {
        self.state_changed = true;
        let clip_bounds = match self.clip {
            Some(index) => self.clips[index].planned.bounds,
            None => Some(self.space),
        };
        self.scissor = clip_bounds
            .and_then(|bounds| geometry::intersect(self.requested_scissor, bounds))
            .unwrap_or([0; 4]);
        // Draws under an empty scissor rect are skipped, so the empty rect never reaches the GPU. So are draws under a
        // scissor rect outside the part of the target that the texture holds, see `Renderer::render_part()`.
        self.scissor_is_empty = geometry::intersect(self.scissor, self.part).is_none();
        self.update_draw_target();
    }

    fn is_clipped(&self) -> bool {
        self.clip_value() != 0
    }

    /// Draws cut to their scissor rect can share a batch if the GPU scissor holds them all.
    #[inline]
    fn emit_state(&mut self, needs_scissor: bool) {
        if self.state_changed || needs_scissor {
            self.emit_changed_state(needs_scissor);
        }
    }

    fn emit_changed_state(&mut self, needs_scissor: bool) {
        if self.state_changed {
            self.state_changed = false;
            if let Some(index) = self.clip
                && self.clips[index].planned.mechanism == Mechanism::Mask
            {
                let drawn = self.scissor;
                let used = &mut self.clips[index].used;
                *used = Some(used.map_or(drawn, |used| union(used, drawn)));
            }
        }
        let (scissor, emitted) = (self.scissor, self.emitted_scissor);
        let holds_scissor = emitted[0] <= scissor[0]
            && emitted[1] <= scissor[1]
            && scissor[2] <= emitted[2]
            && scissor[3] <= emitted[3];
        let wanted = match (needs_scissor, holds_scissor) {
            (true, _) => self.scissor,
            (false, true) => return,
            (false, false) => self.space,
        };
        if self.emitted_scissor != wanted {
            self.steps.push(Step::Scissor(wanted));
            self.emitted_scissor = wanted;
            self.update_draw_target();
        }
    }

    /// Clip shapes come first, then path coverage multiplies their result.
    fn place_clips(&mut self, resources: &mut RegionResources<'_>) -> Vec<ClipPage> {
        let mut requests: Vec<(usize, Edges)> = self
            .clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                let region = geometry::intersect(clip.used?, clip.planned.bounds?)?;
                Some((index, geometry::intersect(region, self.part)?))
            })
            .collect();
        requests.sort_by_key(|(_, region)| {
            (
                std::cmp::Reverse(region[3] - region[1]),
                std::cmp::Reverse(region[2] - region[0]),
            )
        });
        let area: u64 = requests
            .iter()
            .map(|(_, region)| ((region[2] - region[0]) * (region[3] - region[1])) as u64)
            .sum();
        let widest = requests
            .iter()
            .map(|(_, region)| region[2] - region[0])
            .max()
            .unwrap_or(1) as u32;
        let width = blur::pool_side((area as f64 * 1.2).sqrt().ceil() as u32)
            .max(blur::pool_side(widest))
            .min(self.max_region_side);
        let mut shelves: Vec<Shelves> = Vec::new();
        let mut places = Vec::new();
        let mut placed_texels = 0;
        let mut alpha_left = self.free_alpha_bytes();
        for (index, region) in requests {
            let (region_width, region_height) = ((region[2] - region[0]) as u32, (region[3] - region[1]) as u32);
            placed_texels += u64::from(region_width) * u64::from(region_height);
            let needed = self.clips[index]
                .planned
                .coverages
                .iter()
                .map(|(coverage, _)| coverage.alpha_bytes_in(region))
                .fold(0, usize::saturating_add);
            let mut placed = None;
            if placed_texels <= MAX_CLIP_MASK_TEXELS && needed <= alpha_left {
                placed = shelves
                    .iter_mut()
                    .enumerate()
                    .find_map(|(page, shelves)| Some((page, shelves.allocate(region_width, region_height)?)));
                if placed.is_none() && shelves.len() < MAX_CLIP_PAGES {
                    shelves.push(Shelves::new(width, self.max_region_side));
                    let page = shelves.len() - 1;
                    placed = shelves[page]
                        .allocate(region_width, region_height)
                        .map(|corner| (page, corner));
                }
            }
            let Some(header) = self.clips[index].header else {
                continue;
            };
            match placed {
                Some((page, (x, y))) => {
                    alpha_left -= needed;
                    let offset = (x as i32 - region[0] as i32, y as i32 - region[1] as i32);
                    let shapes = self.gradient_texels[header as usize][1];
                    self.gradient_texels[header as usize] = clip::mask_header(shapes, page, offset);
                    self.clips[index].page = Some(page);
                    places.push((index, page, region, offset));
                }
                None => {
                    self.gradient_texels[header as usize] = clip::NOTHING_HEADER;
                    self.region_refusals += 1;
                }
            }
        }

        let mut pages = Vec::new();
        for shelf in &shelves {
            let height = blur::pool_side(shelf.used_height()).min(self.max_region_side);
            let Some(texture) = resources.pool.acquire(
                resources.device,
                resources.texture_layout,
                resources.sampler,
                BlurFormat::Mask,
                (width, height),
            ) else {
                for page in pages.drain(..) {
                    let ClipPage { texture, .. } = page;
                    resources.pool.release(texture);
                }
                for (index, ..) in places {
                    if let Some(header) = self.clips[index].header {
                        self.gradient_texels[header as usize] = clip::NOTHING_HEADER;
                        self.clips[index].page = None;
                        self.region_refusals += 1;
                    }
                }
                return pages;
            };
            pages.push(ClipPage {
                texture,
                steps: Vec::new(),
            });
        }
        let place_of = |region: Edges, offset: (i32, i32)| {
            IntRect::new(
                region[0] as i32 + offset.0,
                region[1] as i32 + offset.1,
                (region[2] - region[0]) as i32,
                (region[3] - region[1]) as i32,
            )
        };
        // The shapes write every texel of the region, so no clear is needed. The regions do not overlap, so their quads
        // need no scissor rect and batch.
        for &(index, page, region, offset) in &places {
            let header = self.clips[index].header.unwrap_or(0);
            let shapes = page_quad(
                place_of(region, offset),
                QuadKind::Solid,
                header,
                [1.0; 4],
                pages[page].texture.size(),
            );
            let mut steps = std::mem::take(&mut pages[page].steps);
            self.push_mask_quad(&mut steps, MaskQuads::ClipShapes, shapes, None);
            pages[page].steps = steps;
        }
        let mut uncovered = Vec::new();
        for (index, page, region, offset) in places {
            let coverages = self.clips[index].planned.coverages.clone();
            if coverages.is_empty() {
                continue;
            }
            let page_size = pages[page].texture.size();
            let place = place_of(region, offset);
            let mut steps = std::mem::take(&mut pages[page].steps);
            let refused_before = self.region_refusals;
            steps.push(MaskStep::Scissor(place));
            for (coverage, mode) in coverages {
                let pipeline = match mode {
                    ClipMode::Intersect => MaskQuads::Multiply,
                    ClipMode::Difference => MaskQuads::MultiplyInverse,
                };
                let overlapping = |_: &Self, rect: IntRect| overlaps(rect, place).then_some(false);
                self.add_coverage_quads(
                    coverage,
                    (i64::from(offset.0), i64::from(offset.1)),
                    edges_of(place),
                    overlapping,
                    |batches, (rect, kind, source, _), texture| {
                        let instance = page_quad(rect, kind, source, [1.0; 4], page_size);
                        batches.push_mask_quad(&mut steps, pipeline, instance, texture);
                    },
                );
                // Outside the coverage of a path that the clip intersects with, the clip has no coverage.
                if mode == ClipMode::Intersect {
                    uncovered.clear();
                    clip::uncovered_rects(coverage, region, &mut uncovered);
                    for rect in &uncovered {
                        let rect = IntRect::new(rect.x + offset.0, rect.y + offset.1, rect.width, rect.height);
                        let instance = page_quad(rect, QuadKind::Solid, 0, [0.0; 4], page_size);
                        self.push_mask_quad(&mut steps, pipeline, instance, None);
                    }
                }
            }
            pages[page].steps = steps;
            if self.region_refusals != refused_before
                && let Some(header) = self.clips[index].header
            {
                self.gradient_texels[header as usize] = clip::NOTHING_HEADER;
            }
        }
        pages
    }

    /// The layer filters run first because the backdrop filters can read their results.
    fn place_filters(
        &mut self,
        resources: &mut RegionResources<'_>,
        textures: &mut FilterTextures,
        passes: &mut Vec<FilterPass<'a>>,
        instances: &mut Vec<FilterInstance>,
        blur_instances: &mut Vec<BlurInstance>,
    ) {
        let mut jobs = std::mem::take(&mut self.filter_jobs);
        let whole = self.whole;
        for at_breaks in [false, true] {
            for job in &mut jobs {
                if job.runs_at_break() != at_breaks {
                    continue;
                }
                let start = passes.len();
                let mut runner = filter::Runner {
                    device: resources.device,
                    pool: resources.pool,
                    texture_layout: resources.texture_layout,
                    sampler: resources.sampler,
                    textures,
                    passes,
                    instances,
                    blur_instances,
                    kernels: &mut self.kernels,
                    data: &mut self.gradient_texels,
                    data_capacity: self.gradient_capacity,
                    max_side: self.max_texture_side,
                    color_format: BlurFormat::for_color_format(self.target.format()),
                    image_bindings: &self.image_bindings,
                    mip_jobs: &mut self.mip_jobs,
                };
                let result = match job.kind {
                    FilterKind::Layer { draw, source, covered } => {
                        run_layer(&mut runner, job.graph, &job.geometry, draw, (source, covered))
                    }
                    FilterKind::Backdrop { draw } => {
                        let source = match draw.source {
                            None => filter::placed(filter::Input::Target, self.part, (self.part[0], self.part[1])),
                            Some(source) => {
                                let (x, y) = (i64::from(source.x), i64::from(source.y));
                                let (width, height) = (source.texture.width(), source.texture.height());
                                let rect = [x, y, x + i64::from(width), y + i64::from(height)];
                                filter::placed(filter::Input::Texture(source.texture), rect, (x, y))
                            }
                        };
                        let backdrop = match (draw.backdrop, draw.source) {
                            (Some(rect), _) => {
                                let (x, y) = (i64::from(rect.x), i64::from(rect.y));
                                [x, y, x + i64::from(rect.width), y + i64::from(rect.height)]
                            }
                            (None, Some(_)) => source.rect,
                            (None, None) => whole,
                        };
                        run_backdrop(
                            &mut runner,
                            job.graph,
                            &job.geometry,
                            (backdrop, source),
                            draw.base_color,
                        )
                    }
                };
                job.passes = start..runner.passes.len();
                match result {
                    Ok(result) => job.result = result,
                    Err(filter::DoesNotFit) => {
                        runner.passes.truncate(start);
                        job.passes = start..start;
                        self.region_refusals += 1;
                    }
                }
            }
        }
        for job in &mut jobs {
            let Some(result) = &job.result else {
                continue;
            };
            let to_rect = |edges: [f32; 4]| Rect::new(edges[0], edges[1], edges[2] - edges[0], edges[3] - edges[1]);
            // A blur at a level is read with filtering over the pixels that its texels cover, as the output pass of
            // blurs reads it, and drawn over the pixels of the image only.
            let (texels, destination, filter, drawn) = match result.level {
                Some(level) => {
                    let place = level.place;
                    let texels = Rect::new(0.0, 0.0, place.width as f32, place.height as f32);
                    let filter = if level.scale == (1, 1) {
                        crate::draw::Filter::Nearest
                    } else {
                        crate::draw::Filter::Bilinear
                    };
                    let drawn = result.rect.map(|edge| edge as f32);
                    (
                        texels,
                        to_rect(level.covered().map(|edge| edge as f32)),
                        filter,
                        Some(drawn),
                    )
                }
                None => {
                    let rect = match job.kind {
                        FilterKind::Layer { covered, .. } if result.has_colors() => {
                            geometry::intersect(result.rect, covered).unwrap_or([result.rect[0]; 4])
                        }
                        _ => result.rect,
                    };
                    let texels = rect.map(|edge| edge as f32);
                    let (x, y) = (result.origin.0 as f32, result.origin.1 as f32);
                    (
                        to_rect([texels[0] - x, texels[1] - y, texels[2] - x, texels[3] - y]),
                        to_rect(texels),
                        crate::draw::Filter::Nearest,
                        None,
                    )
                }
            };
            match job.kind {
                FilterKind::Layer { draw, .. } => {
                    let instance = instance::texture(
                        texels,
                        destination,
                        &Transform::IDENTITY,
                        filter,
                        draw.opacity,
                        &Target::of_space(self.space),
                    );
                    let mut instance = match instance {
                        Some(fitted) => fitted.instance,
                        None => Instance::zeroed(),
                    };
                    if let Some(drawn) = drawn {
                        instance = instance.with_quad(drawn);
                    }
                    if result.has_colors() {
                        instance = match self.push_texels(&result.color_texels(job.graph)) {
                            Some(first) => instance.with_colors(first),
                            None => Instance::zeroed(),
                        };
                    }
                    let index = job.instance as usize;
                    instance.set_draw_clip(self.instances[index].draw_clip());
                    self.instances[index] = instance;
                }
                FilterKind::Backdrop { draw } => {
                    let filter::Input::Pooled(index) = result.input else {
                        continue;
                    };
                    let texture = &mut textures.textures[index];
                    let (width, height) = texture.size();
                    let source = SourceTexture {
                        width,
                        height,
                        alpha: AlphaType::Premultiplied,
                        converted: false,
                    };
                    let common = image::Common {
                        transform: &Transform::IDENTITY,
                        filter,
                        antialias: false,
                        clip: Some(&draw.region),
                        target: Target::of_space(self.space),
                    };
                    let instance = image::image(
                        source,
                        texels,
                        destination,
                        crate::draw::SourceConstraint::Strict,
                        &common,
                    );
                    let mut instance = instance.map_or_else(ImageInstance::zeroed, |fitted| fitted.instance);
                    let index = job.instance as usize;
                    instance.set_draw_clip(self.images[index].draw_clip());
                    self.images[index] = instance;
                    let bind_group = texture.image_bind_group.get_or_insert_with(|| {
                        self.image_bindings
                            .bind_group_from_views(resources.device, &texture.view, &texture.view)
                    });
                    job.image_bind_group = Some(bind_group.clone());
                }
            }
        }
        self.filter_jobs = jobs;
    }

    #[inline(never)]
    fn add_analytic_shadow(&mut self, shadow: &'a Shadow<'a>) -> bool {
        let Some(planned) = shadow::plan_analytic(shadow) else {
            return false;
        };
        if self.gradient_texels.len() + planned.data.len() > self.gradient_capacity {
            return false;
        }
        let first = self.gradient_texels.len() as u32;
        self.gradient_texels.extend_from_slice(&planned.data);
        let target = self.draw_target;
        instance::analytic_shadow(
            (planned.quad, &planned.parts),
            planned.clip_shape,
            &planned.transform,
            (planned.color, first),
            &target,
            |fitted| self.push_shadow_fill(&fitted.instance, fitted.needs_scissor, None),
        );
        self.analytic_shadows += 1;
        self.shadow_retry = None;
        true
    }

    #[inline(never)]
    fn add_fill_shadow(&mut self, shadow: &'a Shadow<'a>) -> bool {
        let cache = self.shadow_cache.as_ref();
        let alpha_bytes = self.alpha_texture_capacity * MAX_ALPHA_TEXTURES / 2;
        let Some(planned) = shadow::plan_fill(shadow, self.scissor, &mut self.kernels, cache, alpha_bytes) else {
            return false;
        };
        let texels = if planned.clip.is_some() { 6 } else { 4 };
        if planned.shape.is_some() && self.gradient_texels.len() + texels > self.gradient_capacity {
            self.shadow_retry = Some(PlacementFailure::BatchFull);
            return false;
        }
        let mut data = planned.data;
        let edges =
            |place: IntRect| [place.x, place.y, place.x + place.width, place.y + place.height].map(|edge| edge as f32);
        if let Some(shape) = &planned.shape {
            let Some(place) = self.cache_region(shape) else {
                return false;
            };
            data[0] = edges(place);
        }
        if let Some(request) = &planned.clip {
            let Some(place) = self.cache_region(request) else {
                return false;
            };
            let region = request.job.region;
            data[4] = edges(place);
            data[5] = [
                (i64::from(place.x) - i64::from(region.x)) as f32,
                (i64::from(place.y) - i64::from(region.y)) as f32,
                0.0,
                0.0,
            ];
        }
        let Some(first) = self.push_texels(&data[..texels]) else {
            return true;
        };
        if let Some((coverage, region, inside)) = planned.clip_path {
            self.add_shadow_path(coverage, region, inside, planned.color, first);
        } else {
            let parts = instance::shadow(
                planned.quad,
                (planned.clip_shape, planned.holes),
                (&planned.transform, planned.target_quad),
                planned.color,
                first,
                &self.draw_target,
            );
            for fitted in parts.into_iter().flatten() {
                self.push_shadow_fill(&fitted.instance, fitted.needs_scissor, None);
            }
        }
        self.cached_shadows += u32::from(planned.shape.is_some());
        self.analytic_shadows += u32::from(planned.shape.is_none());
        true
    }

    fn push_shadow_fill(&mut self, instance: &Instance, needs_scissor: bool, alpha: Option<u32>) {
        self.push_draw(
            Pipeline::FillSourceOver,
            None,
            (alpha, None),
            instance,
            needs_scissor,
            true,
        );
    }

    fn add_shadow_path(&mut self, coverage: &Coverage, region: Edges, inside: bool, color: [f32; 4], data: u32) {
        if coverage.alpha_bytes_in(region) > self.free_alpha_bytes() {
            self.region_refusals += 1;
            return;
        }
        let target = Target {
            scissor: Some(region),
            ..self.draw_target
        };
        let push = |batches: &mut Self, rect, kind, source, alpha: Option<u32>| {
            if let Some(instance) = instance::quad(rect, kind, source, color, 0, &target, false) {
                let instance = instance.with_shadow(data, alpha.is_some());
                batches.push_shadow_fill(&instance, false, alpha);
            }
        };
        self.add_coverage_quads(
            coverage,
            (0, 0),
            region,
            |_, rect| geometry::intersect(edges_of(rect), region).is_some().then_some(false),
            |batches, (rect, kind, source, _), alpha| {
                if inside || alpha.is_some() {
                    push(batches, rect, kind, source, alpha);
                }
            },
        );
        if !inside {
            let mut uncovered = Vec::new();
            clip::uncovered_rects(coverage, region, &mut uncovered);
            for rect in uncovered {
                push(self, rect, QuadKind::Solid, 0, None);
            }
        }
    }

    fn cache_region(&mut self, request: &CacheRequest<'a>) -> Option<IntRect> {
        let mut cache = self.shadow_cache.take()?;
        let place = self.place_in_cache(&mut cache, request);
        self.shadow_cache = Some(cache);
        place
    }

    fn place_in_cache(&mut self, cache: &mut ShadowCache, request: &CacheRequest<'a>) -> Option<IntRect> {
        if let Some(place) = cache.find(&request.key) {
            return Some(place);
        }
        if cache.page().is_none() || !cache.reserve_scratch() {
            self.shadow_retry = Some(PlacementFailure::Allocation);
            return None;
        }
        let job = &request.job;
        let kernel = job.kernel?;
        let side = cache.max_region_side();
        let bytes = job.cache_alpha_bytes(side);
        if bytes > self.free_alpha_bytes() {
            if bytes <= self.alpha_texture_capacity * MAX_ALPHA_TEXTURES {
                self.shadow_retry = Some(PlacementFailure::BatchFull);
            }
            return None;
        }
        let chunks = job.chunks(side);
        let staging =
            (job.needs_staging() && chunks.is_none()).then_some((job.region.width as u32, job.region.height as u32));
        let place = match cache.place(request.key, job.level_size(), staging) {
            Ok(place) => place,
            Err(reason) => {
                self.shadow_retry = (reason != PlacementFailure::Refused).then_some(reason);
                return None;
            }
        };
        let page_size = cache.page()?.size();
        let (first, second) = (cache.scratch_size(), cache.scratch_size());
        if let Some(chunks) = chunks {
            let params = blur::prepare_params(BlurEdge::Transparent, false, (job.scale, job.scale));
            for (region, (x, y)) in chunks {
                let target = IntRect::new(0, 0, region.width, region.height);
                let mut steps = vec![MaskStep::Scissor(target)];
                if self.zeros_under_shapes {
                    self.push_mask_zero(&mut steps, target, second);
                }
                let before = steps.len();
                let chunk = ShadowJob { region, ..*job };
                self.draw_job_shape(&mut steps, &chunk, target, 1, second);
                if steps.len() == before {
                    continue;
                }
                let (width, height) = chunk.level_size();
                let level = IntRect::new(place.scratch.x + x, place.scratch.y + y, width as i32, height as i32);
                let prepare = BlurInstance::new(level, first, [0, 0], target, params, [0.0; 4]);
                cache.new.chunks.push((steps, prepare));
            }
        } else {
            let (target, scale) = match place.staging {
                Some(staging) => (staging, 1),
                None => (place.scratch, job.scale),
            };
            let target_size = if place.staging.is_some() { second } else { first };
            if self.zeros_under_shapes {
                let zeros = if place.staging.is_some() {
                    &mut cache.new.staged_zeros
                } else {
                    &mut cache.new.zeros
                };
                let mut taken = std::mem::take(zeros);
                self.push_mask_zero(&mut taken, target, target_size);
                *zeros = taken;
            }
            let steps = if place.staging.is_some() {
                &mut cache.new.staged_shapes
            } else {
                &mut cache.new.shapes
            };
            let mut taken = std::mem::take(steps);
            if job.needs_scissor {
                taken.push(MaskStep::Scissor(target));
            }
            self.draw_job_shape(&mut taken, job, target, scale, target_size);
            if job.needs_scissor {
                taken.push(MaskStep::Scissor(IntRect::new(
                    0,
                    0,
                    target_size.0 as i32,
                    target_size.1 as i32,
                )));
            }
            *steps = taken;
            if let Some(staging) = place.staging {
                let params = blur::prepare_params(BlurEdge::Transparent, false, (job.scale, job.scale));
                let prepare =
                    BlurInstance::new(place.scratch, first, [staging.x, staging.y], staging, params, [0.0; 4]);
                cache.new.prepares.push(prepare);
            }
        }
        let new = &mut cache.new;
        let corner = |rect: IntRect| [rect.x, rect.y];
        let params = blur::blur_params(kernel, false);
        let horizontal = BlurInstance::new(
            place.scratch,
            second,
            corner(place.scratch),
            place.scratch,
            params,
            [0.0; 4],
        );
        new.horizontal.push(horizontal);
        let params = blur::blur_params(kernel, true);
        let (target, target_size) = match cache.page_writes {
            PageWrites::Draws => (place.page, page_size),
            PageWrites::Copies => (place.scratch, first),
        };
        let vertical = BlurInstance::new(
            target,
            target_size,
            corner(place.scratch),
            place.scratch,
            params,
            [0.0; 4],
        );
        new.vertical.push(vertical);
        if cache.page_writes == PageWrites::Copies {
            new.copies.push((place.scratch, place.page));
        }
        self.cache_regions_placed += 1;
        Some(place.page)
    }

    /// Shadow passes run before the atlas changes are uploaded, so they read the copies of the atlas pages in memory.
    fn draw_masks_as_columns(
        &mut self,
        steps: &mut Vec<MaskStep>,
        atlas: &Atlas,
        masks: &[MaskPlacement],
        region: IntRect,
        target: IntRect,
        target_size: (u32, u32),
    ) {
        let (mut texels, mut columns) = (Vec::new(), Vec::new());
        let bounds = edges_of(region);
        for mask in masks {
            texels.clear();
            if !shadow::mask_in_region(mask, bounds) {
                continue;
            }
            if !atlas.read_rows(mask.location, |row| texels.extend_from_slice(row)) {
                self.unavailable_sources += 1;
                continue;
            }
            let (width, height) = (mask.location.rect.width as usize, mask.location.rect.height as usize);
            let (x, y) = (mask.x - region.x + target.x, mask.y - region.y + target.y);
            // Each band of 4 rows becomes columns of 4 bytes, from the top.
            for band in (0..height).step_by(4) {
                let rows = (height - band).min(4);
                columns.clear();
                columns.resize(width * 4, 0);
                for column in 0..width {
                    for row in 0..rows {
                        columns[column * 4 + row] = texels[(band + row) * width + column];
                    }
                }
                let rect = IntRect::new(x, y + band as i32, width as i32, rows as i32);
                self.add_alpha_columns(&columns, rect, |batches, part, texture, first_column| {
                    let quad = page_quad(part, QuadKind::AlphaColumns, first_column, [1.0; 4], target_size);
                    batches.push_mask_quad(steps, MaskQuads::Over, quad, Some(texture));
                });
            }
        }
    }

    /// On radv, blending can read stale values after a clear, even in a separate pass. This draw multiplies by zero before the shapes blend.
    fn push_mask_zero(&mut self, steps: &mut Vec<MaskStep>, rect: IntRect, page_size: (u32, u32)) {
        let quad = page_quad(rect, QuadKind::Solid, 0, [0.0; 4], page_size);
        self.push_mask_quad(steps, MaskQuads::Multiply, quad, None);
    }

    fn draw_job_shape(
        &mut self,
        steps: &mut Vec<MaskStep>,
        job: &ShadowJob<'a>,
        target: IntRect,
        scale: u32,
        page_size: (u32, u32),
    ) {
        let region = job.region;
        let white = [1.0; 4];
        let level_scale = 1.0 / scale as f32;
        let to_page = |rect: Rect, transform: &Transform| {
            let origin = LocalOrigin::of(rect, transform);
            let transform = shadow::then_scale_and_translate(
                &origin.transform(transform),
                level_scale,
                target.x as f32 - region.x as f32 * level_scale,
                target.y as f32 - region.y as f32 * level_scale,
            );
            (origin.rect(rect), transform)
        };
        match job.shape {
            JobShape::RoundedRect { rect, radii, transform } => {
                let page = Target::whole(page_size);
                let (rect, transform) = to_page(rect, &transform);
                if let Some(fitted) = instance::fill(rect, radii, &transform, white, 0, true, &page) {
                    self.push_mask_fill(steps, fitted.instance);
                }
            }
            JobShape::Coverage(coverage) => {
                let offset = (
                    i64::from(target.x) - i64::from(region.x),
                    i64::from(target.y) - i64::from(region.y),
                );
                let overlapping = |_: &Self, rect: IntRect| overlaps(rect, target).then_some(false);
                self.add_coverage_quads(
                    coverage,
                    offset,
                    edges_of(target),
                    overlapping,
                    |batches, (rect, kind, source, _), texture| {
                        let instance = page_quad(rect, kind, source, white, page_size);
                        batches.push_mask_quad(steps, MaskQuads::Over, instance, texture);
                    },
                );
            }
            JobShape::Masks { atlas, masks } => {
                self.draw_masks_as_columns(steps, atlas, masks, region, target, page_size);
            }
        }
    }

    fn push_mask_fill(&mut self, steps: &mut Vec<MaskStep>, instance: Instance) {
        let index = self.instances.len() as u32;
        self.instances.push(instance);
        let starts_buffer = (index as usize).is_multiple_of(INSTANCES_PER_BUFFER);
        if !starts_buffer
            && let Some(MaskStep::Fills { instances }) = steps.last_mut()
            && instances.end == index
        {
            instances.end = index + 1;
            return;
        }
        steps.push(MaskStep::Fills {
            instances: index..index + 1,
        });
    }

    fn push_mask_quad(
        &mut self,
        steps: &mut Vec<MaskStep>,
        pipeline: MaskQuads,
        quad: Option<QuadInstance>,
        alpha_texture: Option<u32>,
    ) {
        let Some(quad) = quad else {
            return;
        };
        let index = self.quads.len() as u32;
        self.quads.push(quad);
        let starts_buffer = (index as usize).is_multiple_of(QUADS_PER_BUFFER);
        if !starts_buffer
            && let Some(MaskStep::Quads {
                pipeline: last_pipeline,
                alpha_texture: last_alpha_texture,
                instances,
            }) = steps.last_mut()
            && *last_pipeline == pipeline
            && instances.end == index
            && (alpha_texture.is_none() || last_alpha_texture.is_none() || *last_alpha_texture == alpha_texture)
        {
            *last_alpha_texture = last_alpha_texture.or(alpha_texture);
            instances.end = index + 1;
            return;
        }
        steps.push(MaskStep::Quads {
            pipeline,
            alpha_texture,
            instances: index..index + 1,
        });
    }
}

/// A filter can defer color operations to the draw where they do not make visible pixels outside the source.
fn run_layer<'a>(
    runner: &mut filter::Runner<'_, 'a>,
    graph: &FilterGraph<'a>,
    geometry: &Geometry,
    draw: &'a FilteredTexture<'a>,
    (source, covered): (Edges, Edges),
) -> Result<Option<filter::Image<'a>>, filter::DoesNotFit> {
    let source = layer_filter_source(draw, source);
    let applies_colors = blend::keeps_destination_under_transparent(draw.blend_mode);
    let result = match runner.run(graph, geometry, source.as_ref(), applies_colors)? {
        Some(result) if result.has_colors() => return Ok(Some(result)),
        Some(result) => result,
        // A transparent result changes the destination under some blend modes.
        None => runner.begin(covered, BlurFormat::Color, [0.0; 4])?,
    };
    runner.filled(result, covered).map(Some)
}

fn layer_filter_source<'a>(draw: &'a FilteredTexture<'a>, source: Edges) -> Option<filter::Image<'a>> {
    let origin = (
        i64::from(draw.x) - i64::from(draw.source.x),
        i64::from(draw.y) - i64::from(draw.source.y),
    );
    (source[0] < source[2]).then(|| filter::placed(filter::Input::Texture(draw.texture), source, origin))
}

/// The first pass that reads the backdrop applies the base color. Past the edges of the backdrop, it repeats its edge texels.
fn run_backdrop<'a>(
    runner: &mut filter::Runner<'_, 'a>,
    graph: &FilterGraph<'a>,
    geometry: &Geometry,
    (backdrop_edges, backdrop): (Edges, filter::Image<'a>),
    base_color: Color,
) -> Result<Option<filter::Image<'a>>, filter::DoesNotFit> {
    let Some(read) = geometry.source_required else {
        return runner.run(graph, geometry, None, false);
    };
    let source = filter::backdrop(backdrop, backdrop_edges, base_color.premultiplied(), read);
    let result = runner.run(graph, geometry, Some(&source), false);
    runner.done_with(&source);
    result
}

fn page_quad(
    rect: IntRect,
    kind: QuadKind,
    source: u32,
    color: [f32; 4],
    page_size: (u32, u32),
) -> Option<QuadInstance> {
    QuadInstance::new(rect, kind, source, color, 0, &Target::whole(page_size), false)
}

fn overlaps(a: IntRect, b: IntRect) -> bool {
    let (a_right, a_bottom) = (
        i64::from(a.x) + i64::from(a.width),
        i64::from(a.y) + i64::from(a.height),
    );
    let (b_right, b_bottom) = (
        i64::from(b.x) + i64::from(b.width),
        i64::from(b.y) + i64::from(b.height),
    );
    i64::from(a.x) < b_right && a_right > i64::from(b.x) && i64::from(a.y) < b_bottom && a_bottom > i64::from(b.y)
}

fn premultiplied_with_opacity(color: Color, opacity: f32) -> [f32; 4] {
    let opacity = clamped_opacity(opacity);
    color.premultiplied().map(|channel| channel * opacity)
}

/// The opacity clamped to 0 to 1, with NaN as 0.
fn clamped_opacity(opacity: f32) -> f32 {
    if opacity.is_nan() { 0.0 } else { opacity.clamp(0.0, 1.0) }
}

pub(crate) const LONG_QUAD_RUN_PIPELINE: RareKey = RareKey {
    program: Program::Quads,
    output: Output::SourceOver,
    clipped: false,
};

fn is_mask_over(draw: &Draw<'_>) -> bool {
    matches!(
        draw,
        Draw::DrawMask {
            blend_mode: BlendMode::SourceOver,
            ..
        }
    )
}

/// The estimate is one quad per glyph mask and one per strip of path coverage. The returned run length is at least one.
fn quad_run(draws: &[Draw<'_>]) -> (usize, usize) {
    let mut quads = 0;
    for (index, draw) in draws.iter().enumerate() {
        match draw {
            Draw::DrawMask {
                blend_mode: BlendMode::SourceOver,
                ..
            } => quads += 1,
            Draw::FillCoverage {
                coverage,
                blend_mode: BlendMode::SourceOver,
                ..
            } => quads += coverage.strips.len().saturating_sub(1),
            Draw::SetClip(_) | Draw::SetScissor(_) => {}
            _ => return (index.max(1), quads),
        }
    }
    (draws.len().max(1), quads)
}

fn clamp_to_space(rect: Option<IntRect>, space: Edges) -> Edges {
    let Some(rect) = rect else {
        return space;
    };
    let clamp = |start: i32, length: i32, low: i64, high: i64| {
        let start = i64::from(start);
        let end = start + i64::from(length.max(0));
        let clamped_start = start.clamp(low, high);
        (clamped_start, end.clamp(clamped_start, high))
    };
    let (left, right) = clamp(rect.x, rect.width, space[0], space[2]);
    let (top, bottom) = clamp(rect.y, rect.height, space[1], space[3]);
    [left, top, right, bottom]
}
