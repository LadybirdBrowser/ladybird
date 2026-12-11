/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! `CurrentPixels` tracks which copy contains the latest writes to a surface. If memory shares the texture's storage, CPU
//! access waits for the GPU instead of copying.

use crate::backing_stores::RendererImage;
use crate::color_spaces::pixels::{PixelLayout, RowConverter, rows_fit, same_color_space};
use crate::color_spaces::resolve_color_space;
use crate::raster_host::{
    FfiCanvasState, FfiColorSpace, FfiGlyphRun, FfiGlyphRunFont, FfiImageFramePixels, FfiRasterHost, FfiSurfacePixels,
    FfiVideoFramePlanes, GlyphRunDrawing, PaintingResources, RasterHost, SurfaceBlend, SurfaceSampling, lend,
    parts_on_axis,
};
use crate::surfaces::canvas_player::{CanvasCounters, CanvasDrawList, render_canvas_draw_list};
use crate::surfaces::canvas_state::Edges;
use crate::surfaces::glyph_masks::{GLYPH_RECORD_SIZE, GlyphCache, GlyphCounters, PlacedMask, RunFallback, RunToPlace};
use crate::surfaces::gpu_painter::{
    self, DecodedImage, GpuPainter, PainterCounters, RecordedDrawList, target_texture_is_current,
};
use crate::surfaces::gradient_draws::{GradientCache, GradientCounters};
use crate::surfaces::image_draws::scale_translate_transform;
use crate::surfaces::image_textures::{
    GainMapOutcome, IMAGE_TEXTURE_BUDGET_BYTES, ImageCounters, ImageFallback, ImageKey, ImagePart, ImageSlot,
    ImageTextures, SampledImage, halve_mip,
};
use crate::surfaces::native_clips::NativeClip;
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange, TargetState};
use crate::surfaces::path_coverage::{CoverageCounters, PathCoverages};
use crate::surfaces::shape_draws::{to_gpu_float_rect, to_gpu_int_rect};
use crate::surfaces::shared_texture::{FrameSignal, SharedTexture, SharedTextures, WorkDoneFile};
use crate::surfaces::tile_rasters::TileRasters;
use crate::surfaces::video_textures::{VideoCounters, VideoFallback, VideoKey, VideoTextures, VideoUse};
use compositor_renderer::device::GpuDevice;
use compositor_renderer::{
    AlphaType, BlendMode, Clip, ClipElement, ColorSpace, Draw, EXTENDED_TEXTURE_FORMAT, Filter, FrameCounters,
    ParametricCurve, PendingReadBack, Rect, Renderer, TEXTURE_FORMAT, TargetPart, Texture, TransferFunction, Transform,
    wgpu,
};
use libcompositing_rust::display_list::paint_data::build_paint_data;
use libcompositing_rust::display_list::paint_source::PaintSource;
use libgfx_rust::font::FontFacts;
use libgfx_rust::path::Path;
use libgfx_rust::{AffineTransform, Color, FloatPoint, IntPoint, IntRect, IntSize};
use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::{Display, Write};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurrentPixels {
    InMemory,
    InTexture,
    InBoth,
}

/// The texture holds the bytes that memory holds. The canvas's color space applies when the texture is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CanvasPixels {
    /// An opaque canvas starts in opaque black. Script reads and writes preserve the stored bytes, including alpha.
    pub opaque: bool,
    /// The rows of the map from linear light to XYZ D50 of a color space other than sRGB whose transfer function is
    /// that of sRGB, as display-p3, or linear. The draws into the canvas convert to it, and its readers from it.
    pub to_xyz_d50: Option<[[f32; 3]; 3]>,
    /// The transfer function of that color space is linear, as of srgb-linear: the canvas holds linear light.
    pub linear: bool,
}

impl CanvasPixels {
    pub fn is_plain(&self) -> bool {
        !self.opaque && self.to_xyz_d50.is_none()
    }

    fn of(pixels: &FfiSurfacePixels) -> Option<Self> {
        let (to_xyz_d50, linear) = match resolve_color_space(&pixels.color_space, false)? {
            ColorSpace::Srgb => (None, false),
            ColorSpace::Rgb {
                to_xyz_d50,
                transfer: TransferFunction::Parametric(curve),
            } if has_srgb_curve(&curve) => (Some(to_xyz_d50), false),
            ColorSpace::Rgb {
                to_xyz_d50,
                transfer: TransferFunction::Parametric(curve),
            } if has_linear_curve(&curve) => (Some(to_xyz_d50), true),
            _ => return None,
        };
        Some(Self {
            opaque: pixels.opaque,
            to_xyz_d50,
            linear,
        })
    }

    pub fn color_space(&self) -> ColorSpace {
        let Some(to_xyz_d50) = self.to_xyz_d50 else {
            return ColorSpace::Srgb;
        };
        ColorSpace::Rgb {
            to_xyz_d50,
            transfer: TransferFunction::Parametric(if self.linear {
                LINEAR_CURVE
            } else {
                ParametricCurve::SRGB
            }),
        }
    }

    pub fn same_color_space(&self, other: &Self) -> bool {
        self.to_xyz_d50 == other.to_xyz_d50 && self.linear == other.linear
    }
}

pub(super) struct PixelDestination<'a> {
    pub bytes: &'a mut [u8],
    pub stride: usize,
    pub layout: PixelLayout,
    pub color_space: &'a ColorSpace,
}

impl PixelDestination<'_> {
    fn layout_for_canvas(&self, source: CanvasPixels, source_color: &ColorSpace) -> PixelLayout {
        PixelLayout {
            unpremultiplied: self.layout.unpremultiplied
                || (source.opaque && same_color_space(source_color, self.color_space)),
            ..self.layout
        }
    }
}

struct SurfaceMemory<'a> {
    bytes: &'a mut [u8],
    stride: usize,
    kind: CanvasPixels,
    layout: PixelLayout,
}

impl SurfaceMemory<'_> {
    fn is_plain(&self) -> bool {
        self.kind.is_plain() && !self.layout.rgba && !self.layout.unpremultiplied
    }
}

/// The color space the renderer uses to draw the source into a target with sRGB encoding and the given map to XYZ D50.
/// The new map is the sRGB map times the inverse target map times the source map. A missing target means sRGB.
pub fn color_space_into(source: ColorSpace, target: Option<[[f32; 3]; 3]>) -> Option<ColorSpace> {
    let srgb = compositor_renderer::srgb_to_xyz_d50();
    let widen = |matrix: [[f32; 3]; 3]| matrix.map(|row| row.map(f64::from));
    let (source, transfer) = match source {
        ColorSpace::Srgb => (srgb, TransferFunction::Parametric(ParametricCurve::SRGB)),
        ColorSpace::Rgb { to_xyz_d50, transfer } => (widen(to_xyz_d50), transfer),
    };
    let map = match target {
        Some(target) => multiply3(&multiply3(&srgb, &invert3(&widen(target))?), &source),
        None => source,
    };
    if transfer == TransferFunction::Parametric(ParametricCurve::SRGB)
        && map
            .iter()
            .flatten()
            .zip(srgb.iter().flatten())
            .all(|(value, srgb)| (value - srgb).abs() < 1e-6)
    {
        return Some(ColorSpace::Srgb);
    }
    Some(ColorSpace::Rgb {
        to_xyz_d50: map.map(|row| row.map(|value| value as f32)),
        transfer,
    })
}

fn multiply3(left: &[[f64; 3]; 3], right: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|row| std::array::from_fn(|column| (0..3).map(|k| left[row][k] * right[k][column]).sum()))
}

pub(crate) fn invert3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let cofactor = |row: usize, column: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((column + 1) % 3, (column + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let determinant: f64 = (0..3).map(|column| m[0][column] * cofactor(0, column)).sum();
    if determinant.abs() < 1e-12 || !determinant.is_finite() {
        return None;
    }
    Some(std::array::from_fn(|row| {
        std::array::from_fn(|column| cofactor(column, row) / determinant)
    }))
}

const LINEAR_CURVE: ParametricCurve = ParametricCurve {
    g: 1.0,
    a: 1.0,
    b: 0.0,
    c: 0.0,
    d: 0.0,
    e: 0.0,
    f: 0.0,
};

fn curve_parameters(ParametricCurve { g, a, b, c, d, e, f }: ParametricCurve) -> [f32; 7] {
    [g, a, b, c, d, e, f]
}

pub fn has_linear_curve(curve: &ParametricCurve) -> bool {
    curve_parameters(*curve)
        .iter()
        .zip(curve_parameters(LINEAR_CURVE))
        .all(|(value, expected)| (value - expected).abs() <= 1e-4)
}

pub fn has_srgb_curve(curve: &ParametricCurve) -> bool {
    curve_parameters(*curve)
        .iter()
        .zip(curve_parameters(ParametricCurve::SRGB))
        .all(|(value, expected)| (value - expected).abs() <= 1e-3 * expected.abs().max(1.0))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TextureFor {
    Plain,
    StagedPart,
    Canvas(CanvasPixels),
    Existing,
}

#[derive(Default)]
pub enum GpuSide {
    #[default]
    None,
    /// The surface cannot have a texture.
    Unusable(Fallback),
    /// Boxed, so that a surface without a texture stays small.
    Texture(Box<SurfaceTexture>),
}

pub struct SurfaceTexture {
    composition: Rc<GpuComposition>,
    texture: Texture,
    current: CurrentPixels,
    /// Where `InTexture` or `InMemory` holds, the rect outside which the other side holds the current pixels too.
    stale: IntRect,
    shared: Option<SharedTexture>,
    /// The next sweep when C++ or a readback last touched the memory. None where the memory was given back since.
    memory_touched_before_sweep: Option<u64>,
    /// For a surface whose memory is its texture: whether GPU work used the texture since C++ last waited for the GPU.
    gpu_used_memory: bool,
    canvas_pixels: CanvasPixels,
    /// A read back of the rect where memory is stale that runs on the GPU, see `start_canvas_read_back()`.
    pending_read_back: Option<(PendingReadBack, IntRect)>,
}

impl SurfaceTexture {
    pub fn texture(&self) -> &Texture {
        &self.texture
    }
}

impl Drop for SurfaceTexture {
    /// The texture of a plain surface that goes becomes a spare at the end of the frame, see
    /// `GpuComposition::retired_textures`.
    fn drop(&mut self) {
        if self.shared.is_none()
            && self.canvas_pixels.is_plain()
            && self.pending_read_back.is_none()
            && let Ok(mut retired) = self.composition.retired_textures.try_borrow_mut()
        {
            retired.push(self.texture.clone());
            self.composition.retired_since_idle_check.set(true);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    PixelFormat,
    TooLarge,
    TextureCreationFailed,
    Transform,
    TransferFailed,
}

pub(crate) enum StagedPaint {
    Painted,
    AllocationFailed,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Activity {
    Other,
    PagePaint,
    OverlayPaint,
    /// A flush, or the submission of a frame.
    Presenting,
}

impl Activity {
    const ALL: [Self; 4] = [Self::Other, Self::PagePaint, Self::OverlayPaint, Self::Presenting];

    fn readbacks_name(self) -> &'static str {
        match self {
            Self::Other => "readbacks_other",
            Self::PagePaint => "readbacks_in_page_paints",
            Self::OverlayPaint => "readbacks_in_overlay_paints",
            Self::Presenting => "readbacks_to_present",
        }
    }
}

/// A value of the counters of the stats log: it adds up, and writes itself into a JSON object as `,"key":value`.
pub trait Counter: Copy {
    fn zero() -> Self;
    fn add(&mut self, other: &Self);
    fn write_json(&self, key: &str, json: &mut String);
}

impl Counter for u64 {
    fn zero() -> Self {
        0
    }

    fn add(&mut self, other: &Self) {
        *self += other;
    }

    fn write_json(&self, key: &str, json: &mut String) {
        let _ = write!(json, ",\"{key}\":{self}");
    }
}

/// In microseconds, under the key with `_us` after it.
impl Counter for Duration {
    fn zero() -> Self {
        Duration::ZERO
    }

    fn add(&mut self, other: &Self) {
        *self += *other;
    }

    fn write_json(&self, key: &str, json: &mut String) {
        let _ = write!(json, ",\"{key}_us\":{}", self.as_micros());
    }
}

impl<T: Counter + std::fmt::Debug, const N: usize> Counter for [T; N] {
    fn zero() -> Self {
        [T::zero(); N]
    }

    fn add(&mut self, other: &Self) {
        self.iter_mut().zip(other).for_each(|(value, other)| value.add(other));
    }

    fn write_json(&self, key: &str, json: &mut String) {
        let _ = write!(json, ",\"{key}\":{self:?}");
    }
}

impl Counter for FrameCounters {
    fn zero() -> Self {
        Self::default()
    }

    fn add(&mut self, other: &Self) {
        self.submissions += other.submissions;
        self.render_passes += other.render_passes;
        self.origin_flushes = self.origin_flushes.saturating_add(other.origin_flushes);
        self.shadow_pressure_retries += other.shadow_pressure_retries;
        self.shadow_growth_retries += other.shadow_growth_retries;
        self.shadow_list_breaks += other.shadow_list_breaks;
        self.filter_memory_waits += other.filter_memory_waits;
        self.filters_over_memory_limit += other.filters_over_memory_limit;
        self.shadow_page_growths += other.shadow_page_growths;
        self.copies += other.copies;
        self.early_encoders = self.early_encoders.saturating_add(other.early_encoders);
        self.staging_bytes += other.staging_bytes;
        self.in_place_bytes = self.in_place_bytes.saturating_add(other.in_place_bytes);
        self.buffers_made += other.buffers_made;
        self.data_textures_made += other.data_textures_made;
    }

    fn write_json(&self, _: &str, json: &mut String) {
        self.submissions.write_json("submissions", json);
        self.render_passes.write_json("render_passes", json);
        self.origin_flushes.write_json("origin_flushes", json);
        self.shadow_pressure_retries.write_json("shadow_pressure_retries", json);
        self.shadow_growth_retries.write_json("shadow_growth_retries", json);
        self.shadow_list_breaks.write_json("shadow_list_breaks", json);
        self.filter_memory_waits.write_json("filter_memory_waits", json);
        self.filters_over_memory_limit
            .write_json("filters_over_memory_limit", json);
        self.shadow_page_growths.write_json("shadow_page_growths", json);
        self.copies.write_json("staging_copies", json);
        self.early_encoders.write_json("early_encoders", json);
        self.staging_bytes.write_json("staging_bytes", json);
        self.in_place_bytes.write_json("in_place_bytes", json);
        self.buffers_made.write_json("buffers_made", json);
        self.data_textures_made.write_json("data_textures_made", json);
    }
}

pub fn write_counts(json: &mut String, key: &str, names: impl IntoIterator<Item = impl Display>, counts: &[u64]) {
    let _ = write!(json, ",\"{key}\":{{");
    for (index, (name, count)) in names.into_iter().zip(counts).enumerate() {
        let _ = write!(json, "{}\"{name}\":{count}", if index == 0 { "" } else { "," });
    }
    json.push('}');
}

macro_rules! counters {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $field_vis:vis $field:ident: $type:ty $(=> $writer:expr)?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$field_meta])* $field_vis $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    $($field: $crate::surfaces::gpu_composition::Counter::zero(),)*
                }
            }
        }

        impl $crate::surfaces::gpu_composition::Counter for $name {
            fn zero() -> Self {
                Self::default()
            }

            fn add(&mut self, other: &Self) {
                $($crate::surfaces::gpu_composition::Counter::add(&mut self.$field, &other.$field);)*
            }

            fn write_json(&self, key: &str, json: &mut String) {
                json.push_str(&format!(",\"{key}\":{}", self.to_json()));
            }
        }

        impl $name {
            pub fn to_json(self) -> String {
                let mut json = String::new();
                $($crate::surfaces::gpu_composition::counters!(@field self, json, $field $(, $writer)?);)*
                format!("{{{}}}", json.strip_prefix(',').unwrap_or(&json))
            }
        }
    };
    (@field $self:ident, $json:ident, $field:ident) => {
        $crate::surfaces::gpu_composition::Counter::write_json(&$self.$field, stringify!($field), &mut $json)
    };
    (@field $self:ident, $json:ident, $field:ident, $writer:expr) => {{
        let write: fn(&Self, &mut String) = $writer;
        write(&$self, &mut $json)
    }};
}
pub(crate) use counters;

counters! {
#[derive(Clone, Copy)]
struct Counters {
    gpu_draws: u64,
    gpu_clears: u64,
    /// Recording and submitting the GPU draws and clears.
    render: Duration,
    paint_targets_omitted_under_pressure: u64,
    paint_targets_split: u64,
    paint_targets_staged_for_format: u64,
    clip_masks_omitted_under_pressure: u64,
    filter_image_inputs_omitted: u64,
    paint_targets_omitted_unmapped: u64,
    /// Of the outermost paints through a painter of the GPU, without the transfers and the GPU draws.
    painter_paint: Duration,
    painter: PainterCounters,
    glyphs: GlyphCounters,
    images: ImageCounters,
    videos: VideoCounters,
    path_coverages: CoverageCounters,
    gradients: GradientCounters,
    clips: u64,
    clip_masks: u64,
    clip_mask_bytes: u64,
    renders: u64,
    render_passes_of_lists: u64,
    gradients_uploaded: u64,
    shadows: u64,
    renders_with_shadows: u64,
    blur_page_bytes: u64,
    render_list_splits: u64,
    render_region_splits: u64,
    render_regions_omitted_under_pressure: u64,
    invalid_render_draws: u64,
    render_sources_unavailable: u64,
    memory_clears: u64,
    surface_allocation_retries: u64,
    surface_allocations_exhausted: u64,
    surface_inputs_invalid: u64,
    surface_transfers_failed: u64,
    surface_part_draws: u64,
    canvas_lists_omitted_no_target: u64,
    uploads: u64,
    uploads_of_targets: u64,
    upload_bytes: u64,
    upload: Duration,
    readbacks: [u64; Activity::ALL.len()] => |counters, json| {
        counters.readbacks.iter().sum::<u64>().write_json("readbacks", json);
        counters.alternations().write_json("alternations", json);
        for activity in Activity::ALL {
            counters.readbacks[activity as usize].write_json(activity.readbacks_name(), json);
        }
    },
    readback_bytes: u64,
    readback: Duration,
    /// Readbacks into a temporary copy in memory, which `readbacks` does not count.
    temporary_copies: u64,
    /// Uploads of a temporary copy that C++ wrote, which `uploads` does not count.
    temporary_copy_uploads: u64,
    /// Waits for the GPU before C++ touches the memory of a surface whose memory is its texture, with their time. Each
    /// is an alternation.
    gpu_waits: u64,
    gpu_wait: Duration,
    frames_from_texture: u64,
    hand_offs: u64,
    take_backs: u64,
    hand_off: Duration,
    /// What the renderer recorded and submitted, see frame.rs of the renderer.
    submission: FrameCounters,
    frames_signaled: u64,
    memory_given_back: u64,
    memory_given_back_bytes: u64,
    moved_textures: u64,
    moved_texture_bytes: u64,
    texture_moving: Duration,
    canvas: CanvasCounters,
    /// Presents of canvases that copied the pixels on the GPU, and of those, the ones that copied texels without a
    /// render pass.
    present_copies: u64,
    texture_copies: u64,
    image_sources_missing: u64,
    image_invalid_formats: u64,
    image_color_spaces_defaulted: u64,
    filter_image_uploads_omitted_under_pressure: u64,
    video_allocation_retries: u64,
    video_allocations_exhausted: u64,
    invalid_video_frames: u64,
    video_surface_frames_unavailable: u64,
    text_sources_missing: u64,
    small_glyph_masks_unavailable: u64,
    surface_sources_missing: u64,
    surface_sources_omitted_under_pressure: u64,
    surface_memory_sources_drawn: u64,
    invalid_color_glyph_transforms: u64,
    staged_rasterizations: u64,
    staged_targets_invalid: u64,
    readbacks_of_staged_pixels: u64,
    staged_parts_omitted_under_pressure: u64,
}
}

impl Counters {
    /// The time of the GPU draws and of the transfers.
    fn gpu_work(&self) -> Duration {
        self.render + self.upload + self.readback + self.hand_off + self.gpu_wait
    }

    fn alternations(&self) -> u64 {
        let readbacks_to_present = self.readbacks[Activity::Presenting as usize];
        self.readbacks.iter().sum::<u64>() - readbacks_to_present
            + self.uploads_of_targets
            + self.temporary_copies
            + self.temporary_copy_uploads
            + self.gpu_waits
    }
}

/// A list can hold only as many path bytes, clip masks, data texels and shadow regions as fit in the renderer.
#[derive(Clone, Copy, Debug, Default)]
pub struct ListBudget {
    pub coverage_bytes: usize,
    pub mask_texels: u64,
    pub clip_data_texels: usize,
    pub gradient_texels: usize,
    pub shadow_texels: u64,
}

impl ListBudget {
    pub fn add_clip(&mut self, clip: &NativeClip) {
        self.coverage_bytes += clip.coverage_bytes();
        self.mask_texels += clip.mask_texels();
        self.clip_data_texels += clip.data_texels();
    }

    pub fn add(&mut self, other: &Self) {
        self.coverage_bytes += other.coverage_bytes;
        self.mask_texels += other.mask_texels;
        self.clip_data_texels += other.clip_data_texels;
        self.gradient_texels += other.gradient_texels;
        self.shadow_texels += other.shadow_texels;
    }

    pub fn fits(&self, budget: &Self) -> bool {
        self.coverage_bytes <= budget.coverage_bytes
            && self.mask_texels <= budget.mask_texels
            && self.clip_data_texels <= budget.clip_data_texels
            && self.gradient_texels <= budget.gradient_texels
            && self.shadow_texels <= budget.shadow_texels
    }
}

pub struct GlyphOutlines {
    pub path: Path,
    pub key: Vec<u8>,
    pub facts: FontFacts,
    pub without_outlines: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct SurfaceDraw {
    pub scissor: IntRect,
    pub source: Rect,
    pub destination: Rect,
    pub transform: Transform,
    pub filter: Filter,
    /// Whether the draw replaces every pixel of the target, so that the target's pixels before it do not matter.
    pub replaces_every_pixel: bool,
}

struct LentVideoFrame {
    size: IntSize,
    in_memory: bool,
}

/// The renderer that composites surfaces through wgpu, with the counters of what it did. Each surface that it drew holds
/// a reference to it.
pub struct GpuComposition {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: RefCell<Renderer>,
    /// Set where stores are shown from textures that the presentation shares, until one cannot be made.
    shared_textures: Option<SharedTextures>,
    shares_textures: Cell<bool>,
    /// Signals the submission of each frame shown from a texture, where the device can, see rule 9.
    frame_signal: Option<FrameSignal>,
    host: FfiRasterHost,
    activity: Cell<Activity>,
    /// How deep the paints nest, so that only the outermost one is timed.
    paint_depth: Cell<u32>,
    /// Since the last flush or submission of a frame.
    frame: RefCell<Counters>,
    total: RefCell<Counters>,
    totals_logged_at: Cell<Instant>,
    submission_at_frame_end: Cell<FrameCounters>,
    /// The targets of the painters of the GPU that are open, outermost first.
    pub(super) painted_targets: RefCell<Vec<Rc<PaintingSurface>>>,
    /// Textures that nothing uses now, of native layers, copies and surfaces that went, with when they were spared.
    spare_textures: RefCell<Vec<(Texture, Instant)>>,
    omitted_layer: Texture,
    /// Textures of plain surfaces that went in this frame. Lists that are not rendered yet can still read them, so they
    /// become spares at the end of the frame. So the blocks of device memory that they take stay for the textures that
    /// come next, as those of the surfaces of each size in a resize, which would else take a new block each time.
    retired_textures: RefCell<Vec<Texture>>,
    /// Surfaces with a texture whose memory C++ or a read back touched, see rule 11.
    memory_holders: RefCell<Vec<Weak<PaintingSurface>>>,
    /// Surfaces that got a texture of their own, see `move_textures_into_fewer_blocks()`.
    textured_surfaces: RefCell<Vec<Weak<PaintingSurface>>>,
    /// The number of the next sweep of rule 11, and when the last one ran.
    next_memory_sweep: Cell<u64>,
    memory_swept_at: Cell<Instant>,
    /// The renderer's submission count at the last idle check.
    submissions_at_idle_check: Cell<u64>,
    retired_since_idle_check: Cell<bool>,
    idle_release_scheduled: Cell<bool>,
    glyphs: RefCell<GlyphCache>,
    images: RefCell<ImageTextures>,
    videos: RefCell<VideoTextures>,
    tile_rasters: RefCell<TileRasters>,
    coverages: RefCell<PathCoverages>,
    gradients: RefCell<GradientCache>,
    list_budget: ListBudget,
    /// The submissions, the staging bytes and the render passes of the renderer when the draws of canvases last saw a
    /// submission, see `submit_piled_up_work()`.
    work_since_submission: Cell<(u64, u64, u64)>,
    /// The native draws of 2D canvases that wait for their render, see `render_canvas_draw_lists()`.
    canvas_draw_lists: RefCell<Vec<Weak<RefCell<CanvasDrawList>>>>,
}

const SPARE_TEXTURE_COUNT: usize = 32;
const SPARE_TEXTURE_BYTES: u64 = 64 << 20;
const SPARE_KEEP_TIME: Duration = Duration::from_secs(5);

/// The sides and the origins of the textures of native layers are multiples of this, see `layer_part()`.
const LAYER_TEXTURE_STEP: u32 = 64;

#[derive(Clone, Copy)]
pub(super) struct LayerPart {
    pub part: TargetPart,
    pub(super) format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
}

impl LayerPart {
    pub fn with_format(self, format: wgpu::TextureFormat) -> Self {
        Self { format, ..self }
    }

    pub fn memory_bytes(self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * u64::from(self.format.block_copy_size(None).unwrap_or(4))
    }
}

const CANVAS_TEXTURE_BUDGET_BYTES: u64 = 512 << 20;

const MEMORY_SWEEP_INTERVAL: Duration = Duration::from_secs(1);

/// Keep the allocator's smallest block of slack, in addition to the blocks that it keeps empty.
const IDLE_BLOCK_SLACK: u64 = 4 << 20;

enum IdleTextureOwner {
    Surface(Rc<PaintingSurface>),
    Image(ImageSlot),
    GlyphPage(usize, usize),
}

/// The bit of the key for frames that 2D canvases draw, which no context ID has.
const CANVAS_IMAGES_KEY: u64 = 1 << 63;
/// With `CANVAS_IMAGES_KEY`, the bit for the frames that canvases in another color space draw, converted to it.
const CANVAS_IMAGES_CONVERTED_KEY: u64 = 1 << 62;
const CANVAS_IMAGES_REDUCED_SAMPLER_KEY: u64 = 1 << 61;
const VIDEO_EXPORT_KEY: u64 = 1 << 60;
const CANVAS_VIDEO_KEEP_TIME: Duration = Duration::from_secs(2);

fn canvas_image_key(client: u64, converted: bool) -> u64 {
    CANVAS_IMAGES_KEY | client | if converted { CANVAS_IMAGES_CONVERTED_KEY } else { 0 }
}

const PILED_UP_STAGING_BYTES: u64 = 64 << 20;
const PILED_UP_RENDER_PASSES: u64 = 256;

thread_local! {
    static MAIN_COMPOSITION: RefCell<Weak<GpuComposition>> = const { RefCell::new(Weak::new()) };
}

pub fn set_main_composition(composition: &Rc<GpuComposition>) {
    MAIN_COMPOSITION.with(|main| *main.borrow_mut() = Rc::downgrade(composition));
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_read_surface_pixels(
    surface: &PaintingSurface,
    rect: IntRect,
    pixels: ak::SpanMut<'_, u8>,
    stride: usize,
    layout: PixelLayout,
    color_space: FfiColorSpace,
) -> bool {
    let (Some(composition), Some(color_space)) = (main_composition(), resolve_color_space(&color_space, true)) else {
        return false;
    };
    let destination = PixelDestination {
        bytes: pixels.into_slice(),
        stride,
        layout,
        color_space: &color_space,
    };
    composition
        .read_surface_pixels(surface, rect, destination, false)
        .is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_native_pixel_operations_enabled() -> bool {
    main_composition().is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_initialize_opaque_canvas(surface: &PaintingSurface) -> bool {
    main_composition().is_some_and(|composition| {
        composition.write_canvas_memory(surface, rect_of_size(surface.size()), |bytes, stride| {
            let row_size = surface.size().width as usize * 4;
            for row in bytes.chunks_mut(stride) {
                row[..row_size].as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
            }
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_write_webgl_surface_pixels(
    surface: &PaintingSurface,
    pixels: ak::Span<'_, u8>,
    stride: usize,
    unpremultiplied: bool,
) -> bool {
    main_composition().is_some_and(|composition| {
        composition.write_webgl_surface_pixels(surface, pixels.as_slice(), stride, unpremultiplied)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_read_held_video_bitmap(
    client: u64,
    sink: u64,
    generation: u64,
    size: IntSize,
    pixels: ak::SpanMut<'_, u8>,
    stride: usize,
) -> bool {
    main_composition().is_some_and(|composition| {
        composition.read_held_video_bitmap(client, sink, generation, size, pixels.into_slice(), stride)
    })
}

pub fn main_composition() -> Option<Rc<GpuComposition>> {
    MAIN_COMPOSITION.with(|main| main.borrow().upgrade())
}

const TOTALS_LOG_INTERVAL: Duration = Duration::from_secs(10);

enum PaintTarget {
    Texture,
    Parts,
    Omitted,
}

impl GpuComposition {
    pub fn new(device: &GpuDevice, shared_textures: Option<SharedTextures>, host: FfiRasterHost) -> Self {
        let renderer = Renderer::new(&device.device, &device.queue);
        let omitted_layer = renderer.create_texture(1, 1);
        // The renderer holds 4 textures of 2048 coverage bytes per row, with at most 4096 rows, 16 Mi texels of masks
        // of clips, 512 Ki texels of the data of clips and gradients, and 16 Mi texels of regions of shadows. A list
        // takes at most half of each.
        let max_side = device.device.limits().max_texture_dimension_2d.min(4096);
        let list_budget = ListBudget {
            coverage_bytes: 4 * 2048 * max_side as usize / 2,
            mask_texels: 8 << 20,
            clip_data_texels: 1 << 16,
            gradient_texels: 3 << 16,
            shadow_texels: compositor_renderer::MAX_SHADOW_REGION_TEXELS,
        };
        let frame_signal = shared_textures
            .as_ref()
            .and_then(|shared_textures| shared_textures.frame_signal(&device.device));
        Self {
            device: device.device.clone(),
            queue: device.queue.clone(),
            glyphs: RefCell::new(GlyphCache::new(&renderer)),
            images: RefCell::default(),
            videos: RefCell::default(),
            tile_rasters: RefCell::default(),
            coverages: RefCell::default(),
            gradients: RefCell::default(),
            list_budget,
            renderer: RefCell::new(renderer),
            shares_textures: Cell::new(shared_textures.is_some()),
            shared_textures,
            frame_signal,
            host,
            activity: Cell::new(Activity::Other),
            paint_depth: Cell::new(0),
            frame: RefCell::default(),
            total: RefCell::default(),
            totals_logged_at: Cell::new(Instant::now()),
            submission_at_frame_end: Cell::default(),
            painted_targets: RefCell::default(),
            spare_textures: RefCell::default(),
            omitted_layer,
            retired_textures: RefCell::default(),
            memory_holders: RefCell::default(),
            textured_surfaces: RefCell::default(),
            next_memory_sweep: Cell::new(0),
            memory_swept_at: Cell::new(Instant::now()),
            submissions_at_idle_check: Cell::new(0),
            retired_since_idle_check: Cell::new(false),
            idle_release_scheduled: Cell::new(false),
            work_since_submission: Cell::new((0, 0, 0)),
            canvas_draw_lists: RefCell::default(),
        }
    }

    pub fn needs_idle_release(&self) -> bool {
        let Ok(renderer) = self.renderer.try_borrow() else {
            return false;
        };
        let submissions = renderer.frame_counters().submissions;
        let submitted = self.submissions_at_idle_check.replace(submissions) != submissions;
        let retired = self.retired_since_idle_check.replace(false);
        let schedules =
            submitted || (retired && !self.idle_release_scheduled.get() && !self.retired_textures.borrow().is_empty());
        if schedules {
            self.idle_release_scheduled.set(true);
        }
        schedules
    }

    /// Idle reclamation runs only when no commands are pending.
    pub fn release_idle(&self) {
        self.idle_release_scheduled.set(false);
        if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
            renderer.release_idle();
        }
        // The end of a frame drops the spares that no paint took for SPARE_KEEP_TIME, so without frames they stay.
        if let Ok(mut spares) = self.spare_textures.try_borrow_mut() {
            spares.clear();
        }
        if let Ok(mut retired) = self.retired_textures.try_borrow_mut() {
            retired.clear();
        }
        if let Ok(mut images) = self.images.try_borrow_mut() {
            images.release_idle();
        }
        self.move_textures_into_fewer_blocks();
    }

    /// Reclaims whole allocator blocks while no frame can read the textures that move.
    fn move_textures_into_fewer_blocks(&self) {
        if !self.painted_targets.borrow().is_empty() || self.renderer.borrow().has_pending_work() {
            return;
        }
        let canvases = self.canvas_draw_lists.borrow();
        let mut canvas_surfaces = Vec::new();
        for list in canvases.iter().filter_map(Weak::upgrade) {
            let Ok(list) = list.try_borrow() else { return };
            if !list.is_empty() {
                return;
            }
            canvas_surfaces.push(Rc::as_ptr(list.surface()));
        }
        drop(canvases);

        // A dropped spare may be held by the last submission.
        let _ = self.device.poll(wgpu::PollType::Poll);
        loop {
            let Some(before) = self.device.generate_allocator_report() else {
                return;
            };
            let empty: u64 = before
                .blocks
                .iter()
                .filter(|block| block.allocations.is_empty())
                .map(|block| block.size)
                .sum();
            if before
                .total_reserved_bytes
                .saturating_sub(before.total_allocated_bytes + empty)
                <= IDLE_BLOCK_SLACK
                || !self.move_texture_block(&before, &canvas_surfaces)
            {
                return;
            }
            if self
                .device
                .generate_allocator_report()
                .is_none_or(|after| after.total_reserved_bytes >= before.total_reserved_bytes)
            {
                return;
            }
        }
    }

    fn idle_textures(&self, canvas_surfaces: &[*const PaintingSurface]) -> HashMap<u64, (IdleTextureOwner, Texture)> {
        let surfaces = self
            .textured_surfaces
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|surface| !canvas_surfaces.contains(&Rc::as_ptr(surface)))
            .filter_map(|surface| {
                let texture = match &*surface.gpu_side().borrow() {
                    GpuSide::Texture(side)
                        if side.shared.is_none()
                            && side.canvas_pixels.is_plain()
                            && side.pending_read_back.is_none() =>
                    {
                        side.texture.clone()
                    }
                    _ => return None,
                };
                Some((IdleTextureOwner::Surface(surface), texture))
            })
            .collect::<Vec<_>>();
        let glyphs = self.glyphs.borrow();
        surfaces
            .into_iter()
            .chain(
                self.images
                    .borrow()
                    .textures()
                    .into_iter()
                    .map(|(slot, texture)| (IdleTextureOwner::Image(slot), texture)),
            )
            .chain(
                glyphs
                    .page_textures()
                    .map(|((atlas, page), texture)| (IdleTextureOwner::GlyphPage(atlas, page), texture.clone())),
            )
            .filter_map(|(owner, texture)| Some((texture.allocation_id()?, (owner, texture))))
            .collect()
    }

    /// The replacements stay only when they leave their source block empty.
    fn move_texture_block(&self, before: &wgpu::AllocatorReport, canvas_surfaces: &[*const PaintingSurface]) -> bool {
        let start = Instant::now();
        let mut textures = self.idle_textures(canvas_surfaces);
        let mip_owners: HashMap<_, _> = textures
            .values()
            .filter_map(|(_, texture)| Some((texture.mip_allocation_id()?, texture.clone())))
            .collect();
        let mut renderer = self.renderer.borrow_mut();
        let shadow_page = renderer.shadow_page_allocation_id();
        let mut candidates = Vec::new();
        for block in &before.blocks {
            let allocations = &before.allocations[block.allocations.clone()];
            if allocations.is_empty() {
                continue;
            }
            let ids: Option<Vec<_>> = allocations
                .iter()
                .map(|allocation| {
                    let id = Renderer::texture_allocation_id(&allocation.name)?;
                    (Some(id) == shadow_page || textures.contains_key(&id) || mip_owners.contains_key(&id))
                        .then_some((id, allocation.size))
                })
                .collect();
            if let Some(mut ids) = ids {
                let drops_shadow = ids.iter().any(|(id, _)| Some(*id) == shadow_page);
                let drops_mips = ids.iter().any(|(id, _)| {
                    mip_owners.contains_key(id)
                        || textures
                            .get(id)
                            .is_some_and(|(_, texture)| texture.mip_allocation_id().is_some())
                });
                let used: u64 = ids.iter().map(|(_, size)| *size).sum();
                ids.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
                candidates.push((drops_shadow, drops_mips, std::cmp::Reverse(block.size), used, ids));
            }
        }
        // Try blocks that keep the cached shadows and mip levels first. Then favor more bytes back and fewer bytes to copy.
        candidates.sort_by_key(|(drops_shadow, drops_mips, size, used, _)| (*drops_shadow, *drops_mips, *size, *used));
        for (drops_shadow, _, std::cmp::Reverse(block_size), _, ids) in candidates {
            let anchor = ids[0].0;
            let replacements: Option<Vec<_>> = ids
                .iter()
                .filter(|(id, _)| textures.contains_key(id))
                .map(|(id, _)| Some((*id, renderer.create_texture_like(&textures.get(id)?.1)?)))
                .collect();
            let Some(replacements) = replacements else {
                let _ = self.device.poll(wgpu::PollType::Poll);
                continue;
            };
            let saves_block = self.device.generate_allocator_report().is_some_and(|after| {
                let grows_by = after.total_reserved_bytes.saturating_sub(before.total_reserved_bytes);
                grows_by < block_size
                    && after.blocks.iter().any(|block| {
                        let allocations = &after.allocations[block.allocations.clone()];
                        allocations.len() == ids.len()
                            && allocations
                                .iter()
                                .any(|allocation| Renderer::texture_allocation_id(&allocation.name) == Some(anchor))
                    })
            });
            if !saves_block {
                drop(replacements);
                let _ = self.device.poll(wgpu::PollType::Poll);
                continue;
            }
            let mut moved_bytes = 0;
            let moved = replacements.len() as u64;
            for (id, replacement) in replacements {
                let (owner, old) = textures.remove(&id).expect("a replacement has an owner");
                moved_bytes += replacement.memory_bytes();
                match owner {
                    IdleTextureOwner::Surface(surface) => {
                        let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() else {
                            unreachable!("the idle surface still holds its texture");
                        };
                        assert!(renderer.copy_texels(&old, &replacement));
                        side.texture = replacement;
                    }
                    IdleTextureOwner::Image(slot) => {
                        assert!(renderer.copy_texels(&old, &replacement));
                        self.images.borrow_mut().replace_texture(slot, replacement);
                    }
                    IdleTextureOwner::GlyphPage(atlas, page) => {
                        self.glyphs
                            .borrow_mut()
                            .replace_page(&mut renderer, (atlas, page), replacement);
                    }
                }
            }
            if drops_shadow {
                renderer.release_shadow_page();
            }
            for (id, _) in &ids {
                if let Some(texture) = mip_owners.get(id) {
                    texture.release_mip_levels();
                }
            }
            drop(renderer);
            drop(mip_owners);
            drop(textures);
            if moved > 0 {
                self.wait_for_gpu_work();
                let mut renderer = self.renderer.borrow_mut();
                renderer.release_idle();
                self.submissions_at_idle_check
                    .set(renderer.frame_counters().submissions);
            }
            let _ = self.device.poll(wgpu::PollType::Poll);
            let mut frame = self.frame.borrow_mut();
            frame.moved_textures += moved;
            frame.moved_texture_bytes += moved_bytes;
            frame.texture_moving += start.elapsed();
            return true;
        }
        false
    }

    pub fn clear(self: &Rc<Self>, surface: &Rc<PaintingSurface>, color: Color) {
        self.flush_painters();
        let clip = surface
            .target_state()
            .device_clip
            .intersected(rect_of_size(surface.size()));
        if clip.is_empty() {
            return;
        }
        let whole = clip == rect_of_size(surface.size());
        let current = current_pixels(surface);
        if matches!(current, Some(CurrentPixels::InTexture | CurrentPixels::InBoth))
            || (whole && self.ensure_texture(surface).is_ok())
        {
            self.clear_texture(surface, color, clip);
            texture_alone_is_current(surface);
            return;
        }
        before_memory_access(surface, true);
        let Some((pixels, stride, kind)) = self.memory_pixels_of_any_kind(surface, true) else {
            self.count_surface_failure(Fallback::PixelFormat);
            return;
        };
        let [alpha, red, green, blue] = color.0.to_be_bytes();
        let alpha = if kind.opaque { 255 } else { alpha };
        let premultiply = |channel: u8| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8;
        let pixel = [premultiply(blue), premultiply(green), premultiply(red), alpha];
        for y in clip.y..clip.bottom() {
            let start = y as usize * stride + clip.x as usize * 4;
            for bytes in pixels[start..start + clip.width as usize * 4].as_chunks_mut::<4>().0 {
                *bytes = pixel;
            }
        }
        self.frame.borrow_mut().memory_clears += 1;
    }

    pub fn draw_surface(
        self: &Rc<Self>,
        target: &Rc<PaintingSurface>,
        source: &Rc<PaintingSurface>,
        source_rect: IntRect,
        target_rect: IntRect,
        blend: SurfaceBlend,
        sampling: SurfaceSampling,
    ) -> bool {
        self.flush_painters();
        let state = target.target_state().into();
        match self.draw_surface_on_gpu(target, source, source_rect, target_rect, blend, sampling, &state) {
            Ok(()) => true,
            Err(reason) => {
                self.count_surface_failure(reason);
                false
            }
        }
    }

    /// Paints through a painter of the GPU, in parts where the target is larger than one texture holds.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        self: &Rc<Self>,
        context_id: u64,
        surface: &Rc<PaintingSurface>,
        resources: PaintingResources,
        allows_lcd_text: bool,
        tile_origin: Option<[i32; 2]>,
        source: &PaintSource<'_>,
        raster: &RasterHost,
    ) {
        let size = surface.size();
        if size.width <= 0 || size.height <= 0 {
            return;
        }
        let activity = match resources {
            PaintingResources::Page => Activity::PagePaint,
            PaintingResources::Overlays => Activity::OverlayPaint,
        };
        let previous_activity = self.activity.replace(activity);
        let depth = self.paint_depth.get();
        if depth == 0 {
            self.evict_glyph_masks_if_over_budget();
        }
        self.paint_depth.set(depth + 1);
        let work_before = self.frame.borrow().gpu_work();
        let start = Instant::now();
        match self.target_for_paint(surface) {
            PaintTarget::Texture => {
                self.paint_on_gpu(context_id, surface, resources, allows_lcd_text, tile_origin, source);
            }
            PaintTarget::Omitted => {}
            PaintTarget::Parts => self.paint_target_in_parts(
                context_id,
                surface,
                resources,
                allows_lcd_text,
                tile_origin,
                source,
                raster,
            ),
        }
        let elapsed = start.elapsed();
        self.paint_depth.set(depth);
        self.activity.set(previous_activity);
        let mut frame = self.frame.borrow_mut();
        if depth == 0 {
            let time = elapsed.saturating_sub(frame.gpu_work().saturating_sub(work_before));
            frame.painter_paint += time;
        }
    }

    fn paint_target_needs_parts(&self, surface: &PaintingSurface) -> bool {
        let size = surface.size();
        i64::from(size.width.max(size.height)) > i64::from(self.max_texture_side())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_target_in_parts(
        self: &Rc<Self>,
        context_id: u64,
        target: &Rc<PaintingSurface>,
        resources: PaintingResources,
        allows_lcd_text: bool,
        tile_origin: Option<[i32; 2]>,
        source: &PaintSource<'_>,
        raster: &RasterHost,
    ) {
        let size = target.size();
        let state = target.target_state();
        let touched = state.device_clip.intersected(rect_of_size(size));
        if touched.is_empty() {
            return;
        }
        let staging_size = IntSize {
            width: touched.width,
            height: touched.height,
        };
        let staging = || {
            raster
                .create_surface(staging_size, None, false, PixelRange::Standard)
                .filter(|surface| self.memory_pixels(surface, false).is_some())
        };
        let staged = staging().or_else(|| if self.retire_paint_memory() { staging() } else { None });
        let Some(staging) = staged else {
            self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
            return;
        };
        // The parts overlap, and each starts from the target as it was, so the painted parts wait in staging.
        if !self.copy_page_target_pixels(&staging, target, touched, IntPoint::default()) {
            self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
            return;
        }
        let side = self.max_texture_side() as i32;
        let overlap = side / 8;
        let rows = parts_on_axis(size.height, side);
        if self.paint_target_needs_parts(target) {
            self.frame.borrow_mut().paint_targets_split += 1;
        } else {
            self.frame.borrow_mut().paint_targets_staged_for_format += 1;
        }
        for (x, width, grown_x, grown_width) in parts_on_axis(size.width, side) {
            for &(y, height, grown_y, grown_height) in &rows {
                let interior = IntRect::new(x, y, width, height).intersected(touched);
                if interior.is_empty() {
                    continue;
                }
                let grown = IntRect::new(grown_x, grown_y, grown_width, grown_height);
                let mut pending = vec![(interior, grown, 0)];
                while let Some((interior, part, retries)) = pending.pop() {
                    let part_size = IntSize {
                        width: part.width,
                        height: part.height,
                    };
                    let paint_part = raster
                        .create_surface(part_size, Some(target), state.draws_lcd_text, PixelRange::Standard)
                        .filter(|surface| self.ensure_texture(surface).is_ok());
                    if let Some(paint_part) = paint_part {
                        if !self.copy_page_target_pixels(&paint_part, target, part, IntPoint::default()) {
                            self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
                            return;
                        }
                        let origin = tile_origin.unwrap_or_default();
                        let tile_origin = Some([origin[0].saturating_add(part.x), origin[1].saturating_add(part.y)]);
                        paint_part.with_target_state(state.in_part(part), || {
                            self.paint_on_gpu(context_id, &paint_part, resources, allows_lcd_text, tile_origin, source);
                        });
                        self.copy_pixels(
                            &staging,
                            &paint_part,
                            interior.translated(-part.x, -part.y),
                            IntPoint {
                                x: interior.x - touched.x,
                                y: interior.y - touched.y,
                            },
                        );
                        continue;
                    }
                    if retries == 2 || interior.width.max(interior.height) <= 1 {
                        self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
                        continue;
                    }
                    let (first, second) = gpu_painter::split_bounds(Edges::of(interior));
                    for part in [second, first] {
                        let part = part.to_int_rect();
                        pending.push((part, part.inflated(overlap, overlap).intersected(grown), retries + 1));
                    }
                }
            }
        }
        if !self.copy_page_target_pixels(
            target,
            &staging,
            rect_of_size(staging_size),
            IntPoint {
                x: touched.x,
                y: touched.y,
            },
        ) {
            self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
        }
    }

    pub(crate) fn paint_staged(
        self: &Rc<Self>,
        target: &Rc<PaintingSurface>,
        origin: FloatPoint,
        source: &PaintSource<'_>,
        split_on_pressure: bool,
    ) -> StagedPaint {
        if !origin.x.is_finite() || !origin.y.is_finite() {
            self.count_invalid_staged_target();
            return StagedPaint::Rejected;
        }
        let wanted = if split_on_pressure {
            TextureFor::StagedPart
        } else {
            TextureFor::Plain
        };
        match self.ensure_texture_for(target, wanted) {
            Ok(_) => {}
            Err(Fallback::TextureCreationFailed) => return StagedPaint::AllocationFailed,
            Err(_) => {
                self.count_invalid_staged_target();
                return StagedPaint::Rejected;
            }
        }
        let clip = rect_of_size(target.size());
        self.clear_texture(target, Color::TRANSPARENT, clip);
        texture_alone_is_current(target);
        let state = TargetState::new(target.size(), false).translated(-origin.x, -origin.y);
        let depth = self.paint_depth.get();
        if depth == 0 {
            self.evict_glyph_masks_if_over_budget();
        }
        self.paint_depth.set(depth + 1);
        let work_before = self.frame.borrow().gpu_work();
        let start = Instant::now();
        target.with_target_state(state, || {
            self.paint_on_gpu(
                crate::raster_host::STAGED_RASTERIZATION_CONTEXT_ID,
                target,
                PaintingResources::Page,
                false,
                None,
                source,
            );
        });
        self.paint_depth.set(depth);
        let mut frame = self.frame.borrow_mut();
        frame.staged_rasterizations += 1;
        if depth == 0 {
            let time = start
                .elapsed()
                .saturating_sub(frame.gpu_work().saturating_sub(work_before));
            frame.painter_paint += time;
        }
        StagedPaint::Painted
    }

    pub(crate) fn write_staged_pixels(
        &self,
        target: &PaintingSurface,
        source: &PaintingSurface,
        source_rect: IntRect,
        at: IntPoint,
    ) -> bool {
        let Some(texture) = Self::texture_of(source) else {
            self.count_surface_failure(Fallback::TransferFailed);
            return false;
        };
        let Some((bytes, stride)) = self.memory_pixels(target, true) else {
            self.count_invalid_staged_target();
            return false;
        };
        let first = at.y as usize * stride + at.x as usize * 4;
        if self.read_back_pixels(&texture, source_rect, &mut bytes[first..], stride) {
            self.frame.borrow_mut().readbacks_of_staged_pixels += 1;
            true
        } else {
            self.count_surface_failure(Fallback::TransferFailed);
            false
        }
    }

    pub(crate) fn count_invalid_staged_target(&self) {
        self.frame.borrow_mut().staged_targets_invalid += 1;
    }

    pub(crate) fn count_omitted_staged_part(&self) {
        self.frame.borrow_mut().staged_parts_omitted_under_pressure += 1;
    }

    fn target_for_paint(self: &Rc<Self>, surface: &Rc<PaintingSurface>) -> PaintTarget {
        let mut texture = self.ensure_texture(surface);
        if matches!(texture, Err(Fallback::TextureCreationFailed)) && self.retire_paint_memory() {
            *surface.gpu_side().borrow_mut() = GpuSide::None;
            texture = self.ensure_texture(surface);
        }
        match texture {
            Ok(()) => PaintTarget::Texture,
            Err(Fallback::TextureCreationFailed) => {
                self.frame.borrow_mut().paint_targets_omitted_under_pressure += 1;
                PaintTarget::Omitted
            }
            Err(_) if self.page_target_pixels(surface, false).is_some() => PaintTarget::Parts,
            Err(_) => {
                self.frame.borrow_mut().paint_targets_omitted_unmapped += 1;
                PaintTarget::Omitted
            }
        }
    }

    /// Paints through a painter of the GPU.
    fn paint_on_gpu(
        self: &Rc<Self>,
        context_id: u64,
        target: &Rc<PaintingSurface>,
        resources: PaintingResources,
        allows_lcd_text: bool,
        tile_origin: Option<[i32; 2]>,
        source: &PaintSource<'_>,
    ) {
        // The draws that wait for canvases run first, as this painting can read the canvases.
        self.flush_painters();
        self.make_texture_current(target, true, false);
        target_texture_is_current(target);
        let owns_memory = self.painted_targets.borrow().is_empty();
        let memory_limit = if owns_memory {
            let bytes = Self::texture_of(target).map_or(0, |texture| texture.memory_bytes());
            self.renderer
                .borrow_mut()
                .begin_paint_memory(SPARE_TEXTURE_BYTES, bytes)
        } else {
            0
        };
        let target_state = target.target_state();
        let mut painter = GpuPainter::begin(
            self,
            target,
            target_state.into(),
            context_id,
            resources,
            gpu_painter::PagePaintOptions {
                allows_lcd_text,
                tile_origin,
                gain_map_headroom: source.gain_map_headroom().unwrap_or(1.0),
            },
        );
        let data = build_paint_data(source, painter.canvas_at_start());
        painter.paint(&data);
        let mut counters = painter.finish();
        if owns_memory {
            self.renderer.borrow_mut().end_paint_memory();
            counters.paint_texture_limit = memory_limit;
        }
        self.frame.borrow_mut().painter.add(&counters);
    }

    pub(super) fn create_tile_surface(
        self: &Rc<Self>,
        size: IntSize,
        like: &Rc<PaintingSurface>,
        format: wgpu::TextureFormat,
    ) -> Option<Rc<PaintingSurface>> {
        // SAFETY: The host outlives this, `like` is live, and the host hands over a new surface or null.
        let surface = unsafe {
            PaintingSurface::adopted_from_ffi((self.host.create_surface)(
                self.host.host,
                size,
                Rc::as_ptr(like),
                false,
                PixelRange::Standard,
            ))
        }?;
        if format == EXTENDED_TEXTURE_FORMAT {
            let texture = self
                .try_surface_allocation(|| self.take_color_texture(size.width as u32, size.height as u32, format))
                .ok()?;
            *surface.gpu_side().borrow_mut() = GpuSide::Texture(Box::new(SurfaceTexture {
                composition: self.clone(),
                texture,
                current: CurrentPixels::InTexture,
                stale: rect_of_size(size),
                shared: None,
                memory_touched_before_sweep: None,
                gpu_used_memory: false,
                canvas_pixels: CanvasPixels::default(),
                pending_read_back: None,
            }));
            return Some(surface);
        }
        self.ensure_texture(&surface).ok()?;
        // The painter clears the whole texture first.
        self.make_texture_current(&surface, true, true);
        target_texture_is_current(&surface);
        Some(surface)
    }

    pub(super) fn tile_rasters(&self) -> &RefCell<TileRasters> {
        &self.tile_rasters
    }

    pub(super) fn texture_of(surface: &PaintingSurface) -> Option<Texture> {
        match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => Some(side.texture.clone()),
            _ => None,
        }
    }

    pub(super) fn take_layer_texture(&self, size: IntSize) -> Option<Texture> {
        self.take_texture(size.width.max(1) as u32, size.height.max(1) as u32)
    }

    pub(super) fn take_canvas_layer_texture(&self, size: IntSize) -> Option<Texture> {
        self.try_surface_allocation(|| self.take_layer_texture(size)).ok()
    }

    pub(super) fn count_omitted_filter_image(&self) {
        self.frame.borrow_mut().filter_image_inputs_omitted += 1;
    }

    pub(super) fn count_omitted_clip_mask(&self) {
        self.frame.borrow_mut().clip_masks_omitted_under_pressure += 1;
    }

    pub(super) fn rasterize_analytic_clip(&self, clip: &NativeClip) -> Option<compositor_renderer::Coverage> {
        self.try_rasterize_analytic_clip(clip).or_else(|| {
            self.retire_paint_memory();
            self.try_rasterize_analytic_clip(clip)
        })
    }

    fn try_rasterize_analytic_clip(&self, clip: &NativeClip) -> Option<compositor_renderer::Coverage> {
        let bounds = clip.bounds;
        let width = bounds.width as u32;
        let height = bounds.height as u32;
        let stride = width as usize * 4;
        let bytes = stride.checked_mul(height as usize)?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(bytes).ok()?;
        pixels.resize(bytes, 0);
        let mask = self.take_texture(width, height)?;
        let Some(factor) = self.take_texture(width, height) else {
            self.spare_texture(mask);
            return None;
        };

        let budget = self.list_budget.clip_data_texels;
        let mut elements = Vec::new();
        let texture_rect = compositor_renderer::IntRect::new(0, 0, bounds.width, bounds.height);
        let part = TargetPart {
            x: bounds.x,
            y: bounds.y,
            width,
            height,
        };
        let whole = TargetPart {
            x: 0,
            y: 0,
            width,
            height,
        };
        let white = compositor_renderer::Color::from_argb(0xffffffff);
        let transparent = compositor_renderer::Color::from_argb(0);
        self.render_part(&mask, whole, &[Draw::Clear(white)]);
        let composite = |elements: &[compositor_renderer::ClipElement<'_>]| {
            let clip = compositor_renderer::Clip { elements };
            self.render_part(
                &factor,
                part,
                &[Draw::Clear(transparent), Draw::SetClip(Some(&clip)), Draw::Clear(white)],
            );
            let rect = compositor_renderer::Rect::new(0.0, 0.0, width as f32, height as f32);
            self.render_part(
                &mask,
                whole,
                &[Draw::DrawTexture {
                    texture: &factor,
                    source: rect,
                    destination: rect,
                    transform: compositor_renderer::Transform::IDENTITY,
                    filter: compositor_renderer::Filter::Nearest,
                    opacity: 1.0,
                    blend_mode: compositor_renderer::BlendMode::DestinationIn,
                    opaque: false,
                }],
            );
        };
        let mut texels = 3;
        for element in &clip.elements {
            let cost = element.data_texels();
            if cost == 0 {
                continue;
            }
            if texels + cost > budget && !elements.is_empty() {
                composite(&elements);
                elements.clear();
                texels = 3;
            }
            texels += cost;
            elements.push(element.as_element());
        }
        if !elements.is_empty() {
            composite(&elements);
        }
        let start = Instant::now();
        let read = self
            .renderer
            .borrow_mut()
            .read_back(&mask, texture_rect, &mut pixels, stride);
        self.spare_texture(factor);
        self.spare_texture(mask);
        let mut frame = self.frame.borrow_mut();
        frame.readback += start.elapsed();
        frame.readback_bytes += bytes as u64;
        drop(frame);
        read.ok()?;
        for index in 0..bytes / 4 {
            pixels[index] = pixels[index * 4 + 3];
        }
        Some(compositor_renderer::Coverage::from_alpha(
            to_gpu_int_rect(bounds),
            &pixels,
        ))
    }

    /// Decides where a texture holds the pixels of `bounds` in a target of `size`, see `Renderer::render_part()`.
    /// Its origin and sides are multiples of `LAYER_TEXTURE_STEP` where it fits, so that a frame has few origins.
    /// Bounds that reach past the target get a part that holds them whole. None where a texture cannot hold them.
    pub(super) fn layer_part(&self, bounds: IntRect, size: IntSize) -> Option<LayerPart> {
        let (whole_width, whole_height) = (size.width.max(1) as u32, size.height.max(1) as u32);
        if !bounds.is_empty() && !rect_of_size(size).contains_rect(bounds) {
            return self.layer_part_past_target(bounds, whole_width, whole_height);
        }
        let axis = |start: i32, length: i32, whole: u32| {
            let start = start.clamp(0, whole as i32 - 1) as u32;
            let end = (i64::from(start) + i64::from(length)).clamp(i64::from(start) + 1, i64::from(whole)) as u32;
            (start - start % LAYER_TEXTURE_STEP, end)
        };
        let (aligned_x, end_x) = axis(bounds.x, bounds.width, whole_width);
        let (aligned_y, end_y) = axis(bounds.y, bounds.height, whole_height);
        let side = |aligned: u32, end: u32, whole: u32| (end - aligned).next_multiple_of(LAYER_TEXTURE_STEP).min(whole);
        let (width, height) = (
            side(aligned_x, end_x, whole_width),
            side(aligned_y, end_y, whole_height),
        );
        let max_side = self.max_texture_side();
        if width > max_side || height > max_side {
            return None;
        }
        let x = aligned_x.min(whole_width - width);
        let y = aligned_y.min(whole_height - height);
        Some(LayerPart {
            format: TEXTURE_FORMAT,
            part: TargetPart {
                x: x as i32,
                y: y as i32,
                width: whole_width,
                height: whole_height,
            },
            width,
            height,
            max_width: whole_width - x,
            max_height: whole_height - y,
        })
    }

    /// A part for bounds that reach past the target, which starts at a multiple of `LAYER_TEXTURE_STEP` before them.
    fn layer_part_past_target(&self, bounds: IntRect, whole_width: u32, whole_height: u32) -> Option<LayerPart> {
        let max_side = self.max_texture_side();
        let step = i64::from(LAYER_TEXTURE_STEP);
        let axis = |start: i32, length: i32| {
            let aligned = i64::from(start).div_euclid(step) * step;
            let side = ((i64::from(start) + i64::from(length) - aligned).max(1) as u64).next_multiple_of(step as u64);
            (side <= u64::from(max_side)).then_some((aligned as i32, side as u32))
        };
        let (x, width) = axis(bounds.x, bounds.width)?;
        let (y, height) = axis(bounds.y, bounds.height)?;
        Some(LayerPart {
            format: TEXTURE_FORMAT,
            part: TargetPart {
                x,
                y,
                width: whole_width,
                height: whole_height,
            },
            width,
            height,
            max_width: max_side,
            max_height: max_side,
        })
    }

    /// Takes a spare within the sides of the part and at most twice the requested area. The pixels can be anything.
    pub(super) fn take_layer_part_texture(&self, part: LayerPart) -> Option<Texture> {
        let LayerPart {
            format,
            width,
            height,
            max_width,
            max_height,
            ..
        } = part;
        let texels = |width: u32, height: u32| u64::from(width) * u64::from(height);
        let mut spares = self.spare_textures.borrow_mut();
        let fitting = spares
            .iter()
            .enumerate()
            .filter(|(_, (texture, _))| {
                let (spare_width, spare_height) = (texture.width(), texture.height());
                texture.wgpu_texture().format() == format
                    && spare_width >= width
                    && spare_height >= height
                    && spare_width <= max_width
                    && spare_height <= max_height
                    && texels(spare_width, spare_height) <= 2 * texels(width, height)
            })
            .min_by_key(|(_, (texture, _))| texels(texture.width(), texture.height()))
            .map(|(index, _)| index);
        match fitting {
            Some(index) => Some(spares.swap_remove(index).0),
            None => {
                drop(spares);
                self.renderer
                    .borrow_mut()
                    .try_create_layer_texture(width, height, format)
            }
        }
    }

    pub(super) fn largest_paint_layer(&self) -> u64 {
        self.renderer.borrow().largest_paint_layer()
    }

    pub(super) fn retire_paint_memory(&self) -> bool {
        self.spare_textures.borrow_mut().clear();
        let start = Instant::now();
        let retired = self.renderer.borrow_mut().retire_paint_memory();
        let mut frame = self.frame.borrow_mut();
        frame.gpu_waits += 1;
        frame.gpu_wait += start.elapsed();
        retired
    }

    pub(super) fn omitted_layer(&self) -> Texture {
        self.omitted_layer.clone()
    }

    pub(super) fn is_omitted_layer(&self, texture: &Texture) -> bool {
        self.omitted_layer.ptr_eq(texture)
    }

    pub(super) fn snapshot_render_target(&self, texture: &Texture) -> Option<Texture> {
        let copy = self.renderer.borrow_mut().snapshot_render_target(texture)?;
        self.frame.borrow_mut().texture_copies += 1;
        Some(copy)
    }

    pub(super) fn copy_paint_target(&self, texture: &Texture) -> Option<Texture> {
        let renderer = self.renderer.borrow();
        let copy = renderer.create_texture_like(texture).or_else(|| {
            renderer.try_create_color_texture(texture.width(), texture.height(), texture.wgpu_texture().format())
        })?;
        drop(renderer);
        self.copy_paint_texels(texture, &copy);
        Some(copy)
    }

    pub(super) fn copy_paint_texels(&self, source: &Texture, target: &Texture) {
        if self.renderer.borrow_mut().copy_texels(source, target) {
            self.frame.borrow_mut().texture_copies += 1;
            return;
        }
        let whole = compositor_renderer::Rect::new(0.0, 0.0, source.width() as f32, source.height() as f32);
        self.render(
            target,
            &[Draw::DrawTexture {
                texture: source,
                source: whole,
                destination: whole,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                opacity: 1.0,
                blend_mode: BlendMode::Source,
                opaque: false,
            }],
        );
    }

    fn take_texture(&self, width: u32, height: u32) -> Option<Texture> {
        self.take_color_texture(width, height, TEXTURE_FORMAT)
    }

    fn take_color_texture(&self, width: u32, height: u32, format: wgpu::TextureFormat) -> Option<Texture> {
        let mut spares = self.spare_textures.borrow_mut();
        if let Some(index) = spares.iter().position(|(texture, _)| {
            texture.wgpu_texture().format() == format && texture.width() == width && texture.height() == height
        }) {
            return Some(spares.swap_remove(index).0);
        }
        drop(spares);
        self.renderer.borrow().try_create_color_texture(width, height, format)
    }

    pub(super) const fn spare_texture_limits() -> (usize, u64) {
        (SPARE_TEXTURE_COUNT, SPARE_TEXTURE_BYTES)
    }

    pub(super) fn spare_texture(&self, texture: Texture) {
        if self.is_omitted_layer(&texture) {
            return;
        }
        let mut spares = self.spare_textures.borrow_mut();
        spares.push((texture, Instant::now()));
        if spares.len() > SPARE_TEXTURE_COUNT || spare_texture_bytes(&spares) > SPARE_TEXTURE_BYTES {
            spares.sort_by_key(|(_, spared_at)| std::cmp::Reverse(*spared_at));
            let mut bytes = 0;
            let mut count = 0;
            spares.retain(|(texture, _)| {
                bytes += texture.memory_bytes();
                count += 1;
                count <= SPARE_TEXTURE_COUNT && bytes <= SPARE_TEXTURE_BYTES
            });
        }
    }

    pub(super) fn host(&self) -> &FfiRasterHost {
        &self.host
    }

    pub fn flush_painters(&self) {
        self.render_canvas_draw_lists(None);
    }

    pub(super) fn render_list(&self, list: &mut RecordedDrawList) {
        if list.is_empty() {
            return;
        }
        let glyphs = self.glyphs.borrow();
        let elements: Vec<Vec<ClipElement<'_>>> = list
            .clips
            .iter()
            .map(|clip| clip.elements.iter().map(|element| element.as_element()).collect())
            .collect();
        let clips: Vec<Clip<'_>> = elements.iter().map(|elements| Clip { elements }).collect();
        let shadows = list.renderer_shadows(glyphs.atlas());
        let graphs = list.renderer_filter_graphs();
        let filters = list.renderer_filters(&graphs);
        let patterns = list.renderer_patterns();
        self.render_part(
            &list.target,
            list.part,
            &list.draws(&glyphs, &clips, &shadows, &filters, &patterns),
        );
        drop(patterns);
        drop(filters);
        drop(graphs);
        drop(shadows);
        drop(clips);
        drop(elements);
        drop(glyphs);
        for texture in list.did_render() {
            self.spare_texture(texture);
        }
    }

    fn evict_glyph_masks_if_over_budget(&self) {
        let evicts_unused = self.glyphs.borrow().needs_unused_eviction();
        if !evicts_unused && !self.glyphs.borrow().needs_eviction() {
            return;
        }
        // Canvas draws can wait across frames and read masks from earlier runs.
        self.flush_painters();
        let mut glyphs = self.glyphs.borrow_mut();
        if evicts_unused {
            glyphs.evict_unused();
        }
        if glyphs.needs_eviction() {
            glyphs.evict(&self.renderer.borrow());
        }
    }

    pub(super) fn place_glyph_run(
        &self,
        request: &FfiGlyphRun,
        run: &RunToPlace<'_>,
        placed: &mut Vec<PlacedMask>,
    ) -> Result<bool, RunFallback> {
        // The lists of a page paint read the atlases after all its draws are made. Masks can be dropped only outside a page paint.
        if self.paint_depth.get() == 0 {
            self.evict_glyph_masks_if_over_budget();
        }
        self.glyphs
            .borrow_mut()
            .place(&mut self.renderer.borrow_mut(), &self.host, request, run, placed, false)
    }

    pub(super) fn place_page_glyph_run(
        &self,
        request: &FfiGlyphRun,
        run: &RunToPlace<'_>,
        placed: &mut Vec<PlacedMask>,
    ) -> Result<bool, RunFallback> {
        let placed =
            self.glyphs
                .borrow_mut()
                .place(&mut self.renderer.borrow_mut(), &self.host, request, run, placed, true);
        match placed {
            Err(RunFallback::Drawing(GlyphRunDrawing::UnknownFont)) => {
                self.count_missing_font();
                Ok(false)
            }
            placed => placed,
        }
    }

    pub(super) fn count_unavailable_small_glyph_masks(&self) {
        self.frame.borrow_mut().small_glyph_masks_unavailable += 1;
    }

    pub(super) fn count_missing_font(&self) {
        self.frame.borrow_mut().text_sources_missing += 1;
    }

    pub(super) fn count_invalid_color_glyph_transform(&self) {
        self.frame.borrow_mut().invalid_color_glyph_transforms += 1;
    }

    pub(super) fn coverages(&self) -> &RefCell<PathCoverages> {
        &self.coverages
    }

    pub(super) fn gradients(&self) -> &RefCell<GradientCache> {
        &self.gradients
    }

    pub(super) fn is_cleared_to_transparent(&self, texture: &Texture) -> bool {
        self.renderer.borrow().is_cleared_to_transparent(texture)
    }

    pub(super) fn supports_lcd_masks(&self) -> bool {
        self.renderer.borrow().supports_lcd_masks()
    }

    pub(super) fn list_budget(&self) -> ListBudget {
        self.list_budget
    }

    pub(crate) fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub(super) fn glyphs(&self) -> Ref<'_, GlyphCache> {
        self.glyphs.borrow()
    }

    pub fn keep_only_glyphs_of_fonts(&self, context_id: u64, page_font_ids: Option<&[u64]>) {
        // The masks that are freed can be given out again, so the draws that read them run first.
        self.flush_painters();
        self.glyphs.borrow_mut().keep_only_fonts(context_id, page_font_ids);
    }

    pub(super) fn invalid_image_format(&self) -> Texture {
        self.frame.borrow_mut().image_invalid_formats += 1;
        self.omitted_layer()
    }

    pub(super) fn omit_filter_image_under_pressure(&self) -> Texture {
        self.frame.borrow_mut().filter_image_uploads_omitted_under_pressure += 1;
        self.omitted_layer()
    }

    pub(super) fn missing_image_source(&self) -> Texture {
        self.frame.borrow_mut().image_sources_missing += 1;
        self.omitted_layer()
    }

    pub(super) fn image_frame_texture(
        &self,
        context_id: u64,
        frame_id: u64,
        retire_page: Option<&mut dyn FnMut()>,
    ) -> Result<Texture, ImageFallback> {
        self.image_rendition_texture(ImageKey::base(context_id, frame_id), retire_page)
    }

    pub(super) fn image_rendition_texture(
        &self,
        key: ImageKey,
        mut retire_page: Option<&mut dyn FnMut()>,
    ) -> Result<Texture, ImageFallback> {
        let mut retire_memory = || {
            if let Some(retire) = &mut retire_page {
                retire();
            } else {
                self.retire_paint_memory();
            }
        };
        let held = self.images.borrow().held_pixels_id(key);
        let mut texture = None;
        // SAFETY: The host outlives this, and calls the receiver only before it returns.
        let pixels_id = unsafe {
            lend(
                |pixels| {
                    texture = Some(self.draw_lent_image(key, pixels, None, false, &mut retire_memory));
                },
                |receiver, receive| {
                    (self.host.lend_image_frame_pixels)(
                        self.host.host,
                        key.context_id,
                        key.frame_id,
                        held,
                        key.gain_map,
                        receiver,
                        receive,
                    )
                },
            )
        };
        if pixels_id == 0 && (held == 0 || key.gain_map) {
            return Err(ImageFallback::Missing);
        }
        texture.unwrap_or_else(|| self.images.borrow_mut().draw_held(key))
    }

    fn draw_lent_image(
        &self,
        key: ImageKey,
        pixels: &FfiImageFramePixels,
        target: Option<[[f32; 3]; 3]>,
        reduced_sampler: bool,
        retire_memory: &mut dyn FnMut(),
    ) -> Result<Texture, ImageFallback> {
        let color_space = if key.gain_map {
            Some(ColorSpace::Srgb)
        } else {
            resolve_color_space(&pixels.color_space, true)
        };
        let color_space = match target {
            Some(target) => Some(
                color_space_into(color_space.ok_or(ImageFallback::ColorSpace)?, Some(target))
                    .ok_or(ImageFallback::ColorSpace)?,
            ),
            None => Some(color_space.unwrap_or_else(|| {
                self.frame.borrow_mut().image_color_spaces_defaulted += 1;
                ColorSpace::Srgb
            })),
        };
        let flush_painters = || self.flush_painters();
        let mut images = self.images.borrow_mut();
        images.draw_lent(
            &self.renderer,
            &self.device,
            key,
            pixels,
            color_space,
            reduced_sampler,
            retire_memory,
            &flush_painters,
        )
    }

    fn draw_lent_video(
        &self,
        key: u64,
        sink: u64,
        frame: &FfiVideoFramePlanes,
        usage: VideoUse,
    ) -> Result<Texture, VideoFallback> {
        let flush_painters = || self.flush_painters();
        let mut videos = self.videos.borrow_mut();
        let key = VideoKey { context_id: key, sink };
        videos.draw_lent(&self.renderer, &self.device, key, frame, usage, &flush_painters)
    }

    pub(super) fn image_frame_parts(&self, context_id: u64, frame_id: u64) -> Vec<ImagePart> {
        self.image_rendition_parts(ImageKey::base(context_id, frame_id))
    }

    pub(super) fn image_gain_map(&self, key: ImageKey) -> Option<crate::raster_host::FfiImageGainMap> {
        self.images.borrow().gain_map(key)
    }

    pub(super) fn count_image_gain(&self, outcome: GainMapOutcome) {
        self.images.borrow_mut().count_gain_map(outcome);
    }

    pub(super) fn count_image_gain_base(&self, key: ImageKey, outcome: GainMapOutcome) {
        let mut images = self.images.borrow_mut();
        if images.gain_map(key).is_some() {
            images.count_gain_map(outcome);
        }
    }

    pub(super) fn image_rendition_parts(&self, key: ImageKey) -> Vec<ImagePart> {
        self.images.borrow().parts(key)
    }

    pub fn keep_only_image_frames(&self, context_id: u64, page_image_frame_ids: Option<&[u64]>) {
        self.images.borrow_mut().keep_only(context_id, page_image_frame_ids);
    }

    pub(super) fn page_video_image(&self, context_id: u64, sink: u64) -> Result<Option<DecodedImage>, VideoFallback> {
        let held = self.videos.borrow().held_frame_id(context_id, sink);
        let (mut result, lent) = self.lend_page_video(context_id, sink, held, VideoUse::Page);
        if lent.is_some() && matches!(result, Err(VideoFallback::TextureCreationFailed)) {
            self.frame.borrow_mut().video_allocation_retries += 1;
            self.flush_painters();
            if self.retire_paint_memory() {
                let (retry, source) = self.lend_page_video(context_id, sink, 0, VideoUse::Page);
                result = retry;
                if let Some(source) = source
                    && source.in_memory
                {
                    let side = source.size.width.max(source.size.height).max(1) as u32;
                    let levels = u32::BITS - (side - 1).leading_zeros();
                    for level in 1..=levels {
                        if !matches!(result, Err(VideoFallback::TextureCreationFailed)) || !self.retire_paint_memory() {
                            break;
                        }
                        result = self
                            .lend_page_video(context_id, sink, 0, VideoUse::PageReduced(level))
                            .0;
                    }
                }
            }
        }
        match result {
            Err(VideoFallback::Surface) => {
                self.frame.borrow_mut().video_surface_frames_unavailable += 1;
                Ok(None)
            }
            Err(VideoFallback::TextureCreationFailed) => {
                self.frame.borrow_mut().video_allocations_exhausted += 1;
                Ok(None)
            }
            Err(VideoFallback::Format) => {
                self.frame.borrow_mut().invalid_video_frames += 1;
                Ok(None)
            }
            Err(VideoFallback::TooLarge) => {
                let parts = self.videos.borrow().parts(context_id, sink);
                if parts.is_empty() {
                    self.frame.borrow_mut().invalid_video_frames += 1;
                    return Ok(None);
                }
                Ok(Some(DecodedImage::Parts(parts)))
            }
            result => result.map(|texture| texture.map(DecodedImage::Texture)),
        }
    }

    fn lend_page_video(
        &self,
        context_id: u64,
        sink: u64,
        held: u64,
        usage: VideoUse,
    ) -> (Result<Option<Texture>, VideoFallback>, Option<LentVideoFrame>) {
        let mut texture = None;
        let mut source = None;
        // SAFETY: The host outlives this, and calls the receiver only before it returns.
        let frame_id = unsafe {
            let frame_id = lend(
                |frame: &FfiVideoFramePlanes| {
                    source = Some(LentVideoFrame {
                        size: frame.size,
                        in_memory: frame.in_memory,
                    });
                    texture = Some(self.draw_lent_video(context_id, sink, frame, usage));
                },
                |receiver, receive| {
                    (self.host.lend_video_frame_planes)(self.host.host, context_id, sink, held, receiver, receive)
                },
            );
            if matches!(texture, Some(Err(VideoFallback::Surface))) {
                (self.host.request_video_frames_in_memory)(self.host.host);
            }
            frame_id
        };
        if frame_id == 0 {
            return (Ok(None), None);
        }
        let texture = texture
            .or_else(|| self.videos.borrow_mut().draw_held(context_id, sink))
            .transpose();
        (texture, source)
    }

    pub(super) fn canvas_video_texture(
        &self,
        client: u64,
        sink: u64,
        generation: u64,
    ) -> Result<Option<(SampledImage, ColorSpace)>, VideoFallback> {
        let key = CANVAS_IMAGES_KEY | client;
        let texture = self.held_video_texture(client, sink, generation, key, VideoUse::Canvas)?;
        Ok(texture.map(|texture| {
            let (color_space, texels_per_pixel) = self.videos.borrow().sampling_of(&texture).map_or(
                (ColorSpace::Srgb, [1.0; 2]),
                |(color_space, size)| {
                    (
                        color_space,
                        [
                            texture.width() as f32 / size.width as f32,
                            texture.height() as f32 / size.height as f32,
                        ],
                    )
                },
            );
            (
                SampledImage {
                    texture,
                    texels_per_pixel,
                },
                color_space,
            )
        }))
    }

    fn held_video_texture(
        &self,
        client: u64,
        sink: u64,
        generation: u64,
        key: u64,
        usage: VideoUse,
    ) -> Result<Option<Texture>, VideoFallback> {
        let held = self.videos.borrow().held_frame_id(key, sink);
        let mut texture = None;
        // SAFETY: The host outlives this, and calls the receiver only before it returns.
        let frame_id = unsafe {
            lend(
                |frame| texture = Some(self.draw_lent_video(key, sink, frame, usage)),
                |receiver, receive| {
                    let lend_planes = self.host.lend_held_video_frame_planes;
                    lend_planes(self.host.host, client, sink, generation, held, receiver, receive)
                },
            )
        };
        if frame_id == 0 {
            return Ok(None);
        }
        texture
            .or_else(|| self.videos.borrow_mut().draw_held(key, sink))
            .transpose()
    }

    fn read_held_video_bitmap(
        &self,
        client: u64,
        sink: u64,
        generation: u64,
        size: IntSize,
        pixels: &mut [u8],
        stride: usize,
    ) -> bool {
        let rect = rect_of_size(size);
        let row_size = rect.width.max(0) as usize * 4;
        if rect.is_empty() || !rows_fit(pixels.len(), stride, row_size, rect.height as usize) {
            return false;
        }
        let key = CANVAS_IMAGES_KEY | VIDEO_EXPORT_KEY | client;
        let layout = PixelLayout {
            rgba: false,
            unpremultiplied: false,
            opaque: false,
        };
        match self.held_video_texture(client, sink, generation, key, VideoUse::Page) {
            Ok(Some(texture)) if [texture.width(), texture.height()] == [rect.width as u32, rect.height as u32] => {
                let color = self
                    .videos
                    .borrow()
                    .sampling_of(&texture)
                    .map_or(ColorSpace::Srgb, |(color, _)| color);
                let destination = PixelDestination {
                    bytes: pixels,
                    stride,
                    layout,
                    color_space: &ColorSpace::Srgb,
                };
                self.read_texture_pixels(&texture, rect, layout, &color, destination)
            }
            Err(VideoFallback::TooLarge) => {
                let parts = self.videos.borrow().parts(key, sink);
                let color = self.videos.borrow().color_space_of_entry(key, sink).unwrap_or_default();
                if parts.is_empty() {
                    self.frame.borrow_mut().canvas.video_target_too_large += 1;
                    return false;
                }
                parts.into_iter().all(|part| {
                    if !rect.contains_rect(part.rect) {
                        return false;
                    }
                    let source = IntRect {
                        x: part.inset[0] as i32,
                        y: part.inset[1] as i32,
                        ..part.rect
                    };
                    let start = part.rect.y as usize * stride + part.rect.x as usize * 4;
                    let destination = PixelDestination {
                        bytes: &mut pixels[start..],
                        stride,
                        layout,
                        color_space: &ColorSpace::Srgb,
                    };
                    self.read_texture_pixels(&part.texture, source, layout, &color, destination)
                })
            }
            result => {
                let counters = &mut self.frame.borrow_mut().canvas;
                match result {
                    Ok(None) => counters.video_missing_frame += 1,
                    Err(VideoFallback::Surface) => counters.video_unavailable_planes += 1,
                    Err(VideoFallback::TextureCreationFailed) => counters.video_allocation_failed += 1,
                    _ => counters.video_invalid_data += 1,
                }
                false
            }
        }
    }

    pub fn keep_only_video_sinks(&self, context_id: u64, page_sinks: Option<&[u64]>) {
        self.videos.borrow_mut().keep_only(context_id, page_sinks);
    }

    pub fn forget_context(&self, context_id: u64) {
        self.tile_rasters.borrow_mut().forget_context(context_id);
    }

    pub(super) fn canvas_surface(&self, context_id: u64, canvas_id: u64) -> Option<Rc<PaintingSurface>> {
        // SAFETY: The host outlives this.
        let surface = unsafe { (self.host.canvas_surface)(self.host.host, context_id, canvas_id) };
        // SAFETY: The host lends a live surface, or null.
        (!surface.is_null()).then(|| unsafe { PaintingSurface::retained_from_ffi(surface) })
    }

    pub(super) fn glyph_run_font(&self, run: &FfiGlyphRun) -> Option<libgfx_rust::font::FontHandle> {
        // SAFETY: The host outlives this, and reads the run during the call.
        let font = unsafe { (self.host.glyph_run_gfx_font)(self.host.host, run) };
        // SAFETY: The host lends a live font, of which the handle takes a reference of its own.
        (!font.is_null()).then(|| unsafe { libgfx_rust::font::FontHandle::intern(font) })
    }

    pub(super) fn glyph_run_drawing(&self, run: &FfiGlyphRun) -> GlyphRunDrawing {
        let mut answer = FfiGlyphRunFont::default();
        // SAFETY: The host outlives this, reads the run during the call, and writes the answer.
        unsafe { (self.host.glyph_run_font)(self.host.host, run, &raw mut answer) };
        answer.drawing
    }

    pub(super) fn has_color_glyphs(&self, run: &FfiGlyphRun) -> bool {
        self.glyph_run_drawing(&run.with_matrix(1.0, 1.0, 0.5, 0.0)) == GlyphRunDrawing::ColorGlyphs
    }

    /// The outlines of the glyphs of a run, which LibGfx gives as for SVG text on a path, each under the transform that
    /// `place` makes of its position and of the ascent of the font, and the key of their coverage, which starts with
    /// `kind`. None where the host does not hold the font.
    pub(super) fn glyph_outlines(
        &self,
        run: &FfiGlyphRun,
        glyphs: &[u8],
        kind: u8,
        place: impl Fn(f32, f32, f32) -> AffineTransform,
    ) -> Option<GlyphOutlines> {
        let font = self.glyph_run_font(run)?;
        let facts = *font.facts();
        let mapped: Vec<(u16, AffineTransform)> = glyphs
            .as_chunks::<GLYPH_RECORD_SIZE>()
            .0
            .iter()
            .map(|record| {
                let (words, _) = record.as_chunks::<4>();
                // The host takes 16 bits of a glyph ID.
                let glyph_id = u32::from_ne_bytes(words[2]) as u16;
                let (x, y) = (f32::from_ne_bytes(words[0]), f32::from_ne_bytes(words[1]));
                (glyph_id, place(x, y, facts.ascent))
            })
            .collect();
        let mut without_outlines = Vec::new();
        let path = Path::from_mapped_glyphs(&font, &mapped, |index| {
            if matches!(kind, b'g' | b'h') {
                let start = index * GLYPH_RECORD_SIZE;
                without_outlines.extend_from_slice(&glyphs[start..start + GLYPH_RECORD_SIZE]);
            }
        });
        let mut key = vec![kind];
        key.extend_from_slice(&run.font_id.to_le_bytes());
        for value in mapped.iter().flat_map(|(_, transform)| transform.values) {
            key.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        for (glyph_id, _) in &mapped {
            key.extend_from_slice(&glyph_id.to_le_bytes());
        }
        Some(GlyphOutlines {
            path,
            key,
            facts,
            without_outlines,
        })
    }

    pub(super) fn count_missing_surface_source(&self) {
        self.frame.borrow_mut().surface_sources_missing += 1;
    }

    pub(super) fn current_surface_image(self: &Rc<Self>, surface: &Rc<PaintingSurface>) -> Option<DecodedImage> {
        self.render_canvas_draw_lists(Some(surface));
        match self.ensure_surface_texture(surface) {
            Ok(pixels) => {
                self.make_texture_current(surface, false, false);
                let texture = Self::texture_of(surface).expect("the surface has a texture");
                if let Ok(texture) = Self::surface_texture_in_color_space(texture, pixels, CanvasPixels::default()) {
                    return Some(DecodedImage::Texture(texture));
                }
            }
            Err(Fallback::TextureCreationFailed) => {
                self.frame.borrow_mut().surface_sources_omitted_under_pressure += 1;
                return None;
            }
            Err(_) => {}
        }

        self.flush_painters();
        before_memory_access(surface, false);
        let Some(memory) = self.surface_memory(surface, false) else {
            self.count_missing_surface_source();
            return None;
        };
        let key = ImageKey::base(0, 0);
        let pixels = FfiImageFramePixels {
            id: 1,
            data: memory.bytes.as_ptr(),
            stride: memory.stride,
            size: surface.size(),
            format: memory.layout.format(),
            color_space: FfiColorSpace::default(),
            gain_map: Default::default(),
        };
        let mut images = ImageTextures::default();
        let mut retire = || {
            self.retire_paint_memory();
        };
        match images.draw_lent(
            &self.renderer,
            &self.device,
            key,
            &pixels,
            Some(memory.kind.color_space()),
            false,
            &mut retire,
            &|| self.flush_painters(),
        ) {
            Ok(texture) => {
                self.frame.borrow_mut().surface_memory_sources_drawn += 1;
                Some(DecodedImage::Parts(vec![ImagePart {
                    texture,
                    rect: rect_of_size(pixels.size),
                    inset: [0; 2],
                    scale: [1.0; 2],
                }]))
            }
            Err(ImageFallback::TooLarge) => {
                let parts = images.parts(key);
                if parts.is_empty() {
                    self.count_missing_surface_source();
                    return None;
                }
                self.frame.borrow_mut().surface_memory_sources_drawn += 1;
                Some(DecodedImage::Parts(parts))
            }
            Err(ImageFallback::OmittedUnderPressure | ImageFallback::TextureCreationFailed) => {
                self.frame.borrow_mut().surface_sources_omitted_under_pressure += 1;
                None
            }
            Err(_) => {
                self.count_missing_surface_source();
                None
            }
        }
    }

    pub fn copy_surface(self: &Rc<Self>, target: &Rc<PaintingSurface>, source: &Rc<PaintingSurface>) {
        if Rc::ptr_eq(target, source) || target.size().is_empty() || source.size().is_empty() {
            return;
        }
        self.render_canvas_draw_lists(Some(source));
        self.flush_painters();
        match self.copy_surface_pixels(target, source) {
            Ok(()) => self.frame.borrow_mut().present_copies += 1,
            Err(reason) => self.count_surface_failure(reason),
        }
    }

    fn copy_surface_pixels(
        self: &Rc<Self>,
        target: &Rc<PaintingSurface>,
        source: &Rc<PaintingSurface>,
    ) -> Result<(), Fallback> {
        for surface in [source, target] {
            if !matches!(&*surface.gpu_side().borrow(), GpuSide::Texture(_))
                && self.surface_memory_with_access(surface, false, true).is_none()
            {
                return Err(Fallback::PixelFormat);
            }
        }
        let source_rect = rect_of_size(source.size());
        let target_rect = rect_of_size(target.size());
        let side = self.device.limits().max_texture_dimension_2d as i32;
        if source_rect == target_rect && source_rect.width <= side && source_rect.height <= side {
            let from = self.ensure_surface_texture(source)?;
            let to = self.ensure_surface_texture(target)?;
            if from.same_color_space(&to) {
                self.make_texture_current(source, false, false);
                let from = Self::texture_of(source).expect("the source has a texture");
                let to = Self::texture_of(target).expect("the target has a texture");
                if !from.ptr_eq(&to) {
                    self.make_texture_current(target, true, true);
                    self.copy_paint_texels(&from, &to);
                    texture_alone_is_current(target);
                }
                return Ok(());
            }
        }
        let state = FfiCanvasState {
            is_scale_translate: true,
            scale_x: 1.0,
            scale_y: 1.0,
            clip_is_rect: true,
            device_clip: target_rect,
            ..Default::default()
        };
        self.draw_surface_on_gpu(
            target,
            source,
            source_rect,
            target_rect,
            SurfaceBlend::Source,
            SurfaceSampling::Nearest,
            &state,
        )
    }

    /// Keeps native canvas draws until something reads the pixels of the canvas.
    pub(super) fn add_canvas_draw_list(&self, list: &Rc<RefCell<CanvasDrawList>>) {
        let mut lists = self.canvas_draw_lists.borrow_mut();
        lists.retain(|list| list.strong_count() > 0);
        lists.push(Rc::downgrade(list));
    }

    pub(super) fn render_canvas_draw_lists(&self, surface: Option<&PaintingSurface>) {
        let lists: Vec<Rc<RefCell<CanvasDrawList>>> = self
            .canvas_draw_lists
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for list in lists {
            let waits = list.try_borrow().is_ok_and(|list_now| {
                !list_now.is_empty() && surface.is_none_or(|surface| Rc::as_ptr(list_now.surface()) == surface)
            });
            if waits {
                render_canvas_draw_list(&list, self);
            }
        }
    }

    /// Gives the surface of a 2D canvas a texture for its pixels, where it has none as it went back to memory. Its
    /// pixels go into the texture before the next draw into it.
    pub(super) fn ensure_canvas_texture(self: &Rc<Self>, surface: &PaintingSurface, pixels: CanvasPixels) {
        let _ = self.ensure_texture_for(surface, TextureFor::Canvas(pixels));
    }

    pub fn canvas_pixels_of(&self, surface: &PaintingSurface) -> Option<CanvasPixels> {
        self.memory_pixels_of_any_kind(surface, false)
            .map(|(_, _, pixels)| pixels)
    }

    pub fn canvas_texture_for(
        self: &Rc<Self>,
        surface: &PaintingSurface,
        pixels: CanvasPixels,
    ) -> Result<Texture, Fallback> {
        self.ensure_texture_for(surface, TextureFor::Canvas(pixels))?;
        self.canvas_texture(surface)
    }

    /// The texture of the surface of a 2D canvas that a native draw of another canvas reads, with the current pixels,
    /// and how its pixels differ from those of other surfaces.
    pub(super) fn current_canvas_texture_of(
        self: &Rc<Self>,
        surface: &Rc<PaintingSurface>,
    ) -> Result<(Texture, CanvasPixels), Fallback> {
        self.render_canvas_draw_lists(Some(surface));
        let pixels = match self.ensure_texture_for(surface, TextureFor::Existing) {
            Err(Fallback::PixelFormat) => {
                let pixels = self.canvas_pixels_of(surface).ok_or(Fallback::PixelFormat)?;
                self.ensure_texture_for(surface, TextureFor::Canvas(pixels))?
            }
            result => result?,
        };
        self.make_texture_current(surface, false, false);
        match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => Ok((side.texture.clone(), pixels)),
            _ => unreachable!("the surface has a texture"),
        }
    }

    pub(super) fn sample_canvas_image(
        &self,
        surface: &PaintingSurface,
        tries_full_size: bool,
    ) -> Result<(SampledImage, CanvasPixels), Fallback> {
        self.render_canvas_draw_lists(Some(surface));
        let needs_texture = matches!(&*surface.gpu_side().borrow(), GpuSide::Texture(side)
            if side.current == CurrentPixels::InTexture || side.gpu_used_memory);
        if !needs_texture {
            before_memory_access(surface, false);
        }
        let size = surface.size();
        let source_size = (size.width as u32, size.height as u32);
        let staging;
        let memory = if needs_texture {
            None
        } else {
            self.surface_memory_with_access(surface, false, true)
        };
        let (pixels, stride, kind): (&[u8], _, _) = match memory {
            Some(memory) if !memory.layout.rgba && !memory.layout.unpremultiplied => {
                (memory.bytes, memory.stride, memory.kind)
            }
            Some(memory) => {
                let (mut bytes, stride) = Self::canvas_source_buffer(size)?;
                let target = PixelLayout {
                    rgba: false,
                    unpremultiplied: false,
                    ..memory.layout
                };
                let converter = RowConverter::new(memory.layout, &ColorSpace::Srgb, target, &ColorSpace::Srgb)
                    .expect("a layout conversion keeps the color space");
                for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
                    let start = y * memory.stride;
                    converter.convert(&memory.bytes[start..start + stride], row);
                }
                staging = bytes;
                (staging.as_slice(), stride, memory.kind)
            }
            None => {
                let (data, stride, kind) = self.staged_canvas_source(surface)?;
                staging = data;
                (staging.as_slice(), stride, kind)
            }
        };
        let max_side = self.max_texture_side();
        let alpha = AlphaType::Premultiplied;
        let upload = |width, height, data: &[u8], stride| {
            self.try_surface_allocation(|| {
                self.renderer
                    .borrow_mut()
                    .create_image(width, height, alpha, &ColorSpace::Srgb, data, stride)
                    .ok()
            })
        };
        if tries_full_size
            && source_size.0.max(source_size.1) <= max_side
            && let Ok(texture) = upload(source_size.0, source_size.1, pixels, stride)
        {
            return Ok((texture.into(), kind));
        }
        let (mut data, mut extent) =
            halve_mip(pixels, source_size, stride).map_err(|_| Fallback::TextureCreationFailed)?;
        loop {
            let (width, height) = extent;
            if width.max(height) <= max_side
                && let Ok(texture) = upload(width, height, &data, width as usize * 4)
            {
                return Ok((
                    SampledImage {
                        texture,
                        texels_per_pixel: [width as f32 / size.width as f32, height as f32 / size.height as f32],
                    },
                    kind,
                ));
            }
            if extent == (1, 1) {
                return Err(Fallback::TextureCreationFailed);
            }
            (data, extent) =
                halve_mip(&data, extent, width as usize * 4).map_err(|_| Fallback::TextureCreationFailed)?;
        }
    }

    fn canvas_source_buffer(size: IntSize) -> Result<(Vec<u8>, usize), Fallback> {
        let stride = usize::try_from(size.width)
            .ok()
            .and_then(|width| width.checked_mul(4))
            .ok_or(Fallback::PixelFormat)?;
        let len = usize::try_from(size.height)
            .ok()
            .and_then(|height| stride.checked_mul(height))
            .filter(|&bytes| bytes != 0)
            .ok_or(Fallback::PixelFormat)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Fallback::TextureCreationFailed)?;
        bytes.resize(len, 0);
        Ok((bytes, stride))
    }

    fn staged_canvas_source(&self, surface: &PaintingSurface) -> Result<(Vec<u8>, usize, CanvasPixels), Fallback> {
        let size = surface.size();
        let kind = match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => side.canvas_pixels,
            _ => return Err(Fallback::TransferFailed),
        };
        let (mut bytes, stride) = Self::canvas_source_buffer(size)?;
        let destination = PixelDestination {
            bytes: &mut bytes,
            stride,
            layout: PixelLayout {
                rgba: false,
                unpremultiplied: kind.opaque,
                opaque: false,
            },
            color_space: &kind.color_space(),
        };
        self.read_surface_pixels(surface, rect_of_size(size), destination, false)
            .ok_or(Fallback::TransferFailed)?;
        Ok((bytes, stride, kind))
    }

    pub(super) fn keep_canvas_textures_within_budget(&self, playing: &PaintingSurface) -> u64 {
        let lists: Vec<Rc<RefCell<CanvasDrawList>>> = self
            .canvas_draw_lists
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        let texture_bytes = |surface: &PaintingSurface| match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => side.texture.memory_bytes(),
            _ => 0,
        };
        let mut total: u64 = lists.iter().map(|list| texture_bytes(list.borrow().surface())).sum();
        if total <= CANVAS_TEXTURE_BUDGET_BYTES {
            return 0;
        }
        let mut by_play: Vec<(u64, Rc<RefCell<CanvasDrawList>>)> = lists
            .into_iter()
            .map(|list| {
                let last_play = list.borrow().last_play();
                (last_play, list)
            })
            .collect();
        by_play.sort_by_key(|(last_play, _)| *last_play);
        let mut evicted = 0;
        for (_, list) in by_play {
            if total <= CANVAS_TEXTURE_BUDGET_BYTES {
                break;
            }
            let surface = list.borrow().surface().clone();
            let bytes = texture_bytes(&surface);
            if bytes == 0 || std::ptr::eq(Rc::as_ptr(&surface), playing) {
                continue;
            }
            render_canvas_draw_list(&list, self);
            let mut gpu_side = surface.gpu_side().borrow_mut();
            if let GpuSide::Texture(side) = &mut *gpu_side {
                make_memory_current(&surface, side);
            }
            *gpu_side = GpuSide::None;
            total -= bytes;
            evicted += 1;
        }
        evicted
    }

    pub(super) fn texture_for_canvas_draws(&self, surface: &PaintingSurface) -> Option<Texture> {
        self.make_texture_current(surface, true, false);
        let target = match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => Some(side.texture.clone()),
            _ => None,
        };
        if target.is_none() {
            self.frame.borrow_mut().canvas_lists_omitted_no_target += 1;
        }
        target
    }

    pub fn canvas_texture(self: &Rc<Self>, surface: &PaintingSurface) -> Result<Texture, Fallback> {
        self.ensure_texture_for(surface, TextureFor::Existing)?;
        self.make_texture_current(surface, true, false);
        match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => Ok(side.texture.clone()),
            _ => unreachable!("the surface has a texture"),
        }
    }

    /// Whether memory holds every current pixel of the surface of a 2D canvas, so that C++ or a draw into memory can read
    /// it without a read back: no native draw of the canvas waits, and its texture holds no pixel that memory lacks.
    pub(super) fn canvas_memory_is_current(&self, surface: &PaintingSurface) -> bool {
        let draws_wait = self
            .canvas_draw_lists
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .any(|list| {
                list.try_borrow().map_or(true, |list| {
                    !list.is_empty() && std::ptr::eq(Rc::as_ptr(list.surface()), surface)
                })
            });
        if draws_wait {
            return false;
        }
        match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => side.current != CurrentPixels::InTexture || side.stale.is_empty(),
            _ => true,
        }
    }

    /// After native draws of a 2D canvas changed `written` of the texture of its surface, which held the current
    /// pixels: memory is stale there too.
    pub(super) fn canvas_texture_written(surface: &PaintingSurface, written: IntRect) {
        let whole = rect_of_size(surface.size());
        let written = written.intersected(whole);
        let mut gpu_side = surface.gpu_side().borrow_mut();
        let GpuSide::Texture(side) = &mut *gpu_side else {
            return;
        };
        if !written.is_empty() {
            side.pending_read_back = None;
        }
        match side.current {
            CurrentPixels::InBoth if written.is_empty() => {}
            CurrentPixels::InBoth => {
                side.current = CurrentPixels::InTexture;
                side.stale = written;
            }
            CurrentPixels::InTexture => side.stale = side.stale.united(written),
            CurrentPixels::InMemory => {
                unreachable!("native draws go into a texture that holds the current pixels")
            }
        }
    }

    /// The caller overwrites `written` or starts with current pixels in memory.
    pub(super) fn write_canvas_memory(
        &self,
        surface: &PaintingSurface,
        written: IntRect,
        write: impl FnOnce(&mut [u8], usize),
    ) -> bool {
        if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            self.finish_canvas_read_back(surface, side);
        }
        let Some(memory) = self.surface_memory_with_access(surface, true, true) else {
            return false;
        };
        if memory.layout.rgba || memory.layout.unpremultiplied {
            return false;
        }
        let (pixels, stride) = (memory.bytes, memory.stride);
        write(pixels, stride);
        let mut gpu_side = surface.gpu_side().borrow_mut();
        if let GpuSide::Texture(side) = &mut *gpu_side {
            note_memory_touch(surface, side);
            match side.current {
                CurrentPixels::InTexture if !written.contains_rect(side.stale) => {
                    let texture = side.texture.clone();
                    drop(gpu_side);
                    let offset = written.y as usize * stride + written.x as usize * 4;
                    self.upload_pixels(&texture, written, &pixels[offset..], stride);
                    let mut frame = self.frame.borrow_mut();
                    frame.uploads += 1;
                    frame.uploads_of_targets += 1;
                }
                current => {
                    side.current = CurrentPixels::InMemory;
                    side.stale = if current == CurrentPixels::InMemory {
                        side.stale.united(written)
                    } else {
                        written
                    };
                }
            }
        }
        true
    }

    /// Starts to read back the pixels that only the texture holds, so the next read of memory need not wait for the GPU.
    pub(super) fn start_canvas_read_back(&self, surface: &PaintingSurface) {
        let rect = match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side)
                if side.current == CurrentPixels::InTexture
                    && side.shared.is_none()
                    && !side.stale.is_empty()
                    && side
                        .pending_read_back
                        .as_ref()
                        .is_none_or(|(_, rect)| *rect != side.stale) =>
            {
                side.stale.intersected(rect_of_size(surface.size()))
            }
            _ => return,
        };
        self.flush_painters();
        let mut gpu_side = surface.gpu_side().borrow_mut();
        let GpuSide::Texture(side) = &mut *gpu_side else {
            return;
        };
        let pending = self
            .renderer
            .borrow_mut()
            .start_read_back(&side.texture, to_gpu_int_rect(rect));
        side.pending_read_back = pending.map(|pending| (pending, rect));
        let mut frame = self.frame.borrow_mut();
        frame.canvas.count_read_back_started(byte_count(IntSize {
            width: rect.width,
            height: rect.height,
        }));
    }

    /// The readback is used only where it holds every pixel that memory lacks.
    fn finish_canvas_read_back(&self, surface: &PaintingSurface, side: &mut SurfaceTexture) -> bool {
        let Some((pending, rect)) = side.pending_read_back.take() else {
            return false;
        };
        if side.current != CurrentPixels::InTexture || side.stale != rect {
            return false;
        }
        let Some(memory) = self.surface_memory_with_access(surface, true, true) else {
            return false;
        };
        let (pixels, stride) = (memory.bytes, memory.stride);
        let start = Instant::now();
        let first = rect.y as usize * stride + rect.x as usize * 4;
        let finished = self
            .renderer
            .borrow()
            .finish_read_back(pending, &mut pixels[first..], stride);
        let mut frame = self.frame.borrow_mut();
        frame.readback += start.elapsed();
        let Ok(waited) = finished else {
            return false;
        };
        frame.canvas.count_read_back_finished(waited);
        drop(frame);
        side.current = CurrentPixels::InBoth;
        note_memory_touch(surface, side);
        true
    }

    /// `lend_pixels` takes the identity of the pixels in the cache and returns the current one. Zero means no frame.
    pub(super) fn canvas_image_texture(
        &self,
        client: u64,
        frame_id: u64,
        target_to_xyz_d50: Option<[[f32; 3]; 3]>,
        reduced_sampler: bool,
        lend_pixels: impl FnOnce(u64, *mut c_void, unsafe extern "C" fn(*mut c_void, *const FfiImageFramePixels)) -> u64,
    ) -> Result<Texture, ImageFallback> {
        // The frames of the canvases of a client share the cache with those of pages, under a key that no context has,
        // and those of canvases in another color space under another.
        let key = canvas_image_key(client, target_to_xyz_d50.is_some())
            | if reduced_sampler {
                CANVAS_IMAGES_REDUCED_SAMPLER_KEY
            } else {
                0
            };
        let key = ImageKey::base(key, frame_id);
        let held = self.images.borrow().held_pixels_id(key);
        let mut texture = None;
        let on_lent = |pixels: &FfiImageFramePixels| {
            let retire = &mut || {
                self.retire_paint_memory();
            };
            texture = Some(self.draw_lent_image(key, pixels, target_to_xyz_d50, reduced_sampler, retire));
        };
        // SAFETY: `lend_pixels` hands the receiver to the host, which calls it only before it returns.
        let pixels_id = unsafe { lend(on_lent, |receiver, receive| lend_pixels(held, receiver, receive)) };
        if pixels_id == 0 {
            return Err(ImageFallback::Missing);
        }
        let texture = texture.unwrap_or_else(|| self.images.borrow_mut().draw_held(key));
        if texture.is_ok() || matches!(texture, Err(ImageFallback::TooLarge)) {
            self.count_image_gain_base(key, GainMapOutcome::CanvasDraw);
        }
        texture
    }

    pub(super) fn canvas_image_parts(&self, client: u64, frame_id: u64, converted: bool) -> Vec<ImagePart> {
        self.images
            .borrow()
            .parts(ImageKey::base(canvas_image_key(client, converted), frame_id))
    }

    pub(super) fn packed_canvas_image(
        &self,
        client: u64,
        frame_id: u64,
        converted: bool,
        reduced_sampler: bool,
    ) -> Option<SampledImage> {
        let key = ImageKey {
            gain_map: false,
            context_id: canvas_image_key(client, converted)
                | if reduced_sampler {
                    CANVAS_IMAGES_REDUCED_SAMPLER_KEY
                } else {
                    0
                },
            frame_id,
        };
        self.images
            .borrow_mut()
            .packed(key, &self.renderer, &self.device, &|| self.flush_painters(), &|| {
                self.retire_paint_memory();
            })
    }

    pub(super) fn retire_image_memory(&self) {
        self.flush_painters();
        self.images.borrow_mut().release_cached();
        self.retire_paint_memory();
    }

    pub fn forget_canvas_images(&self, client: u64) {
        let mut images = self.images.borrow_mut();
        for layout in [0, CANVAS_IMAGES_REDUCED_SAMPLER_KEY] {
            images.keep_only(canvas_image_key(client, false) | layout, None);
            images.keep_only(canvas_image_key(client, true) | layout, None);
        }
        let mut videos = self.videos.borrow_mut();
        videos.keep_only(CANVAS_IMAGES_KEY | client, None);
        videos.keep_only(CANVAS_IMAGES_KEY | VIDEO_EXPORT_KEY | client, None);
    }

    fn log_stats_event(&self, name: &str, json: &str) {
        // SAFETY: The host outlives this.
        if unsafe { (self.host.has_stats_log)(self.host.host) } {
            // SAFETY: The host outlives this, and reads the name and the data during the call.
            unsafe {
                (self.host.log_stats_event)(
                    self.host.host,
                    ak::Span::new(name.as_bytes()),
                    ak::Span::new(json.as_bytes()),
                );
            }
        }
    }

    pub(super) fn gpu_work_time(&self) -> Duration {
        self.frame.borrow().gpu_work()
    }

    pub fn count_canvas(&self, counters: &CanvasCounters) {
        self.frame.borrow_mut().canvas.add(counters);
    }

    pub(super) fn submit_piled_up_work(&self) {
        let counters = self.renderer.borrow().frame_counters();
        let (submissions, staging_bytes, render_passes) = self.work_since_submission.get();
        if counters.submissions != submissions {
            self.work_since_submission
                .set((counters.submissions, counters.staging_bytes, counters.render_passes));
            return;
        }
        if counters.staging_bytes - staging_bytes > PILED_UP_STAGING_BYTES
            || counters.render_passes - render_passes > PILED_UP_RENDER_PASSES
        {
            self.renderer.borrow_mut().flush();
            let counters = self.renderer.borrow().frame_counters();
            self.work_since_submission
                .set((counters.submissions, counters.staging_bytes, counters.render_passes));
        }
    }

    /// Writes pixels in memory into a rect of the texture. Row y of the rect starts at `pixels[y * stride]`.
    pub(super) fn upload_pixels(&self, texture: &Texture, rect: IntRect, pixels: &[u8], stride: usize) {
        if rect.is_empty() {
            return;
        }
        let start = Instant::now();
        self.renderer
            .borrow_mut()
            .upload(texture, to_gpu_int_rect(rect), pixels, stride);
        let mut frame = self.frame.borrow_mut();
        frame.upload_bytes += byte_count(IntSize {
            width: rect.width,
            height: rect.height,
        });
        frame.upload += start.elapsed();
    }

    /// Reads a rect of the texture into memory, after the GPU work so far. Row y of the rect goes to
    /// `pixels[y * stride]`.
    pub(super) fn read_back_pixels(&self, texture: &Texture, rect: IntRect, pixels: &mut [u8], stride: usize) -> bool {
        self.read_back_rows(texture, rect, |y, row| {
            pixels[y * stride..][..row.len()].copy_from_slice(row);
        })
    }

    /// Gives each row of the rect to `visit` with its index in the rect, after the GPU work so far.
    fn read_back_rows(&self, texture: &Texture, rect: IntRect, visit: impl FnMut(usize, &[u8])) -> bool {
        if rect.is_empty() {
            return true;
        }
        let start = Instant::now();
        let read = self
            .renderer
            .borrow_mut()
            .read_back_rows(texture, to_gpu_int_rect(rect), visit);
        if read.is_err() {
            ak::warnln!("Compositor: Reading pixels back from a texture failed");
        }
        let mut frame = self.frame.borrow_mut();
        frame.readback_bytes += byte_count(IntSize {
            width: rect.width,
            height: rect.height,
        });
        frame.readback += start.elapsed();
        read.is_ok()
    }

    pub(super) fn read_surface_pixels(
        &self,
        surface: &PaintingSurface,
        rect: IntRect,
        destination: PixelDestination<'_>,
        prefer_memory: bool,
    ) -> Option<IntSize> {
        let rect = rect.intersected(rect_of_size(surface.size()));
        if rect.is_empty() {
            return None;
        }
        let row_size = rect.width as usize * 4;
        let height = rect.height as usize;
        if !rows_fit(destination.bytes.len(), destination.stride, row_size, height) {
            return None;
        }
        self.render_canvas_draw_lists(Some(surface));
        self.flush_painters();
        if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            if prefer_memory {
                self.finish_canvas_read_back(surface, side);
            }
            if side.current == CurrentPixels::InTexture || side.shared.is_some() && side.gpu_used_memory {
                let was_handed_off = side.shared.as_ref().is_some_and(SharedTexture::is_handed_off);
                self.take_back(side);
                let read = self.read_surface_texture(side, rect, destination);
                if was_handed_off {
                    self.hand_off(side, false);
                }
                return read.then_some(IntSize {
                    width: rect.width,
                    height: rect.height,
                });
            }
            note_memory_touch(surface, side);
        }
        let memory = self.surface_memory_with_access(surface, false, true)?;
        let source_color = memory.kind.color_space();
        let layout = PixelLayout {
            rgba: memory.layout.rgba,
            unpremultiplied: memory.layout.unpremultiplied || memory.kind.opaque,
            opaque: false,
        };
        let target_layout = destination.layout_for_canvas(memory.kind, &source_color);
        let converter = RowConverter::new(layout, &source_color, target_layout, destination.color_space)?;
        for y in 0..height {
            let start = (rect.y as usize + y) * memory.stride + rect.x as usize * 4;
            let end = y * destination.stride;
            converter.convert(
                &memory.bytes[start..start + row_size],
                &mut destination.bytes[end..end + row_size],
            );
        }
        Some(IntSize {
            width: rect.width,
            height: rect.height,
        })
    }

    fn read_surface_texture(
        &self,
        side: &SurfaceTexture,
        rect: IntRect,
        mut destination: PixelDestination<'_>,
    ) -> bool {
        let rgba = match side.texture.wgpu_texture().format() {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => false,
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => true,
            _ => return false,
        };
        let source_color = side.canvas_pixels.color_space();
        destination.layout = destination.layout_for_canvas(side.canvas_pixels, &source_color);
        let layout = PixelLayout {
            rgba,
            unpremultiplied: side.canvas_pixels.opaque,
            opaque: false,
        };
        self.read_texture_pixels(&side.texture, rect, layout, &source_color, destination)
    }

    fn read_texture_pixels(
        &self,
        texture: &Texture,
        rect: IntRect,
        layout: PixelLayout,
        source_color: &ColorSpace,
        destination: PixelDestination<'_>,
    ) -> bool {
        let Some(converter) = RowConverter::new(layout, source_color, destination.layout, destination.color_space)
        else {
            return false;
        };
        if converter.copies_bytes() {
            return self.read_back_pixels(texture, rect, destination.bytes, destination.stride);
        }
        let row_size = rect.width as usize * 4;
        self.read_back_rows(texture, rect, |y, row| {
            let start = y * destination.stride;
            converter.convert(row, &mut destination.bytes[start..start + row_size]);
        })
    }

    fn write_webgl_surface_pixels(
        &self,
        surface: &PaintingSurface,
        source: &[u8],
        stride: usize,
        unpremultiplied: bool,
    ) -> bool {
        let size = surface.size();
        let row_size = size.width.max(0) as usize * 4;
        if size.is_empty() || !rows_fit(source.len(), stride, row_size, size.height as usize) {
            return false;
        }
        self.render_canvas_draw_lists(Some(surface));
        self.flush_painters();
        let Some(memory) = self.surface_memory_with_access(surface, true, true) else {
            return false;
        };
        let source_layout = PixelLayout {
            rgba: true,
            unpremultiplied,
            opaque: false,
        };
        let layout = PixelLayout {
            rgba: memory.layout.rgba,
            unpremultiplied: memory.layout.unpremultiplied,
            opaque: memory.kind.opaque,
        };
        let color = memory.kind.color_space();
        let Some(converter) = RowConverter::new(source_layout, &ColorSpace::Srgb, layout, &color) else {
            return false;
        };
        let height = size.height as usize;
        for y in 0..height {
            let from = (height - y - 1) * stride;
            let to = y * memory.stride;
            converter.convert(&source[from..from + row_size], &mut memory.bytes[to..to + row_size]);
        }
        if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            side.pending_read_back = None;
            side.current = CurrentPixels::InMemory;
            side.stale = rect_of_size(size);
            note_memory_touch(surface, side);
        }
        true
    }

    /// Copies the pixels byte for byte, including to a target that no texture can hold.
    pub fn copy_pixels(&self, target: &PaintingSurface, source: &PaintingSurface, source_rect: IntRect, at: IntPoint) {
        self.copy_surface_memory(target, source, source_rect, at, false);
    }

    fn copy_page_target_pixels(
        &self,
        target: &PaintingSurface,
        source: &PaintingSurface,
        source_rect: IntRect,
        at: IntPoint,
    ) -> bool {
        self.copy_surface_memory(target, source, source_rect, at, true)
    }

    fn copy_surface_memory(
        &self,
        target: &PaintingSurface,
        source: &PaintingSurface,
        source_rect: IntRect,
        at: IntPoint,
        converts: bool,
    ) -> bool {
        let (dx, dy) = (at.x - source_rect.x, at.y - source_rect.y);
        let target_rect = source_rect
            .intersected(rect_of_size(source.size()))
            .translated(dx, dy)
            .intersected(rect_of_size(target.size()));
        if target_rect.is_empty() {
            return true;
        }
        before_memory_access(source, false);
        before_memory_access(target, true);
        let pixels = |surface, write| {
            if converts {
                self.page_target_pixels(surface, write)
            } else {
                self.surface_memory(surface, write).filter(|memory| memory.is_plain())
            }
        };
        let (Some(from), Some(to)) = (pixels(source, false), pixels(target, true)) else {
            return false;
        };
        let (from_x, from_y) = (target_rect.x - dx, target_rect.y - dy);
        let row_bytes = target_rect.width as usize * 4;
        let converter = RowConverter::new(from.layout, &ColorSpace::Srgb, to.layout, &ColorSpace::Srgb)
            .expect("a layout conversion keeps the color space");
        for row in 0..target_rect.height as usize {
            let from_start = (from_y as usize + row) * from.stride + from_x as usize * 4;
            let to_start = (target_rect.y as usize + row) * to.stride + target_rect.x as usize * 4;
            let source = &from.bytes[from_start..from_start + row_bytes];
            let destination = &mut to.bytes[to_start..to_start + row_bytes];
            converter.convert(source, destination);
        }
        true
    }

    /// Answers whether whoever shows the surface must wait. A completion file goes to the caller.
    pub fn make_pixels_current_to_present(
        self: &Rc<Self>,
        surface: &PaintingSurface,
        hands_off: bool,
    ) -> (bool, Option<WorkDoneFile>) {
        if !is_shown_from_texture(surface) {
            let previous_activity = self.activity.replace(Activity::Presenting);
            before_memory_access(surface, false);
            self.activity.set(previous_activity);
            self.renderer.borrow_mut().flush();
            return (false, None);
        }
        self.flush_painters();
        if current_pixels(surface) == Some(CurrentPixels::InMemory) {
            if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
                self.take_back(side);
            }
            self.make_texture_current(surface, true, false);
        }
        texture_alone_is_current(surface);
        let mut work_done = None;
        if hands_off && let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            work_done = self.hand_off(side, true);
            self.frame.borrow_mut().frames_from_texture += 1;
        }
        self.renderer.borrow_mut().flush();
        (true, work_done)
    }

    pub fn submit_waiting_work(&self) {
        self.flush_painters();
        self.renderer.borrow_mut().flush();
    }

    /// Fails, and stops the sharing of textures, where the image cannot be wrapped.
    pub fn show_from_texture(self: &Rc<Self>, surface: &PaintingSurface, image: RendererImage) -> bool {
        let Some(shared_textures) = self.shared_textures.as_ref().filter(|_| self.shares_textures.get()) else {
            return false;
        };
        let wrapped = shared_textures.wrap(&self.device, &self.renderer.borrow(), image, surface.size());
        match wrapped {
            Ok((texture, shared)) => {
                *surface.gpu_side().borrow_mut() = GpuSide::Texture(Box::new(SurfaceTexture {
                    composition: self.clone(),
                    texture,
                    current: CurrentPixels::InTexture,
                    stale: rect_of_size(surface.size()),
                    shared: Some(shared),
                    memory_touched_before_sweep: None,
                    gpu_used_memory: false,
                    canvas_pixels: CanvasPixels::default(),
                    pending_read_back: None,
                }));
                true
            }
            Err(error) => {
                ak::warnln!(
                    "Compositor: Unable to wrap a store as a texture, so stores are shared bitmaps from now on: {error}"
                );
                self.stop_sharing_textures();
                false
            }
        }
    }

    pub fn shares_textures(&self) -> bool {
        self.shares_textures.get()
    }

    pub fn makes_shared_gpu_images(&self) -> bool {
        self.shares_textures()
            && self
                .shared_textures
                .as_ref()
                .is_some_and(SharedTextures::makes_gpu_images)
    }

    pub fn stop_sharing_textures(&self) {
        self.shares_textures.set(false);
    }

    /// Takes a texture that the presentation shares back before GPU work on it, first in the next submission.
    fn take_back(&self, side: &mut SurfaceTexture) {
        let (Some(shared_textures), Some(shared)) = (&self.shared_textures, &mut side.shared) else {
            return;
        };
        side.gpu_used_memory |= shared.memory_is_texture();
        if shared.is_handed_off() {
            let start = Instant::now();
            if let Some(acquire) = shared_textures.take_back(&self.device, shared) {
                self.renderer.borrow_mut().put_first(acquire);
            }
            let mut frame = self.frame.borrow_mut();
            frame.take_backs += 1;
            frame.hand_off += start.elapsed();
        }
    }

    /// Hands a texture that the presentation shares to it at the end of a submission of the GPU work that waits.
    fn hand_off(&self, side: &mut SurfaceTexture, signals: bool) -> Option<WorkDoneFile> {
        let (Some(shared_textures), Some(shared)) = (&self.shared_textures, &mut side.shared) else {
            return None;
        };
        if shared.is_handed_off() {
            return None;
        }
        let start = Instant::now();
        let release = shared_textures.hand_off(&self.device, &mut self.renderer.borrow_mut(), &side.texture, shared);
        let submit = || {
            self.renderer.borrow_mut().flush_with(release);
        };
        let work_done = match self.frame_signal.as_ref().filter(|_| signals) {
            Some(frame_signal) => frame_signal.submit_with_signal(&self.queue, submit),
            None => {
                submit();
                None
            }
        };
        let mut frame = self.frame.borrow_mut();
        frame.hand_offs += 1;
        frame.hand_off += start.elapsed();
        frame.frames_signaled += u64::from(work_done.is_some());
        work_done
    }

    /// A flush inside a paint contributes to the outer frame's counters.
    pub fn end_frame(&self, ended_by: &str) {
        if self.paint_depth.get() > 0 {
            return;
        }
        // The masks that the glyph cache drops at the end of the frame can be given out again, so the draws that read
        // them run first.
        if self.glyphs.borrow().drops_masks_at_frame_end() {
            self.flush_painters();
        }
        self.glyphs.borrow_mut().end_frame();
        // The draws that wait for canvases can read the textures of surfaces that went.
        let retired = std::mem::take(&mut *self.retired_textures.borrow_mut());
        if !retired.is_empty() {
            self.flush_painters();
        }
        for texture in retired {
            self.spare_texture(texture);
        }
        let mut frame = std::mem::take(&mut *self.frame.borrow_mut());
        let glyphs = self.glyphs.borrow_mut().take_counters();
        frame.glyphs.add(&glyphs);
        let images = self.images.borrow_mut().end_frame();
        frame.images.add(&images);
        let videos = self.videos.borrow_mut().end_frame();
        frame.videos.add(&videos);
        let coverages = self.coverages.borrow_mut().take_counters();
        frame.path_coverages.add(&coverages);
        let gradients = self.gradients.borrow_mut().take_counters();
        frame.gradients.add(&gradients);
        let submission = self.renderer.borrow().frame_counters();
        frame.submission = counters_between(&self.submission_at_frame_end.replace(submission), &submission);
        let mut total = self.total.borrow_mut();
        total.add(&frame);
        // SAFETY: The host outlives this.
        let has_stats_log = unsafe { (self.host.has_stats_log)(self.host.host) };
        if has_stats_log {
            let json = format!(
                "{{\"ended_by\":\"{ended_by}\",\"frame\":{},\"total\":{},\"glyph_atlas\":{},\"image_textures\":{},\
                 \"live_textures\":{},\
                 \"path_coverage_cache\":{},\"gradient_cache\":{}}}",
                frame.to_json(),
                total.to_json(),
                self.glyph_atlas_json(),
                self.image_textures_json(),
                self.renderer.borrow().live_textures(),
                self.coverage_cache_json(),
                self.gradient_cache_json(),
            );
            self.log_stats_event("gpu_composition", &json);
        }
        drop(total);
        if has_stats_log && self.totals_logged_at.get().elapsed() >= TOTALS_LOG_INTERVAL {
            self.totals_logged_at.set(Instant::now());
            self.log_totals();
        }
        self.sweep();
    }

    /// Memory goes back when the texture is current and nothing touched the pixels in memory since the preceding sweep.
    fn sweep(&self) {
        let now = Instant::now();
        if now.duration_since(self.memory_swept_at.get()) < MEMORY_SWEEP_INTERVAL {
            return;
        }
        self.memory_swept_at.set(now);
        let sweep = self.next_memory_sweep.get();
        self.next_memory_sweep.set(sweep + 1);
        let (mut given_back, mut given_back_bytes) = (0, 0);
        let mut holders = std::mem::take(&mut *self.memory_holders.borrow_mut());
        holders.retain(|holder| {
            let Some(surface) = holder.upgrade() else {
                return false;
            };
            let mut gpu_side = surface.gpu_side().borrow_mut();
            let GpuSide::Texture(side) = &mut *gpu_side else {
                return false;
            };
            let Some(touched_before_sweep) = side.memory_touched_before_sweep else {
                return false;
            };
            if touched_before_sweep >= sweep || side.current == CurrentPixels::InMemory {
                return true;
            }
            side.memory_touched_before_sweep = None;
            drop(gpu_side);
            // SAFETY: The host outlives the composition, and the surface is live.
            if unsafe { (self.host.discard_surface_pixels)(Rc::as_ptr(&surface)) } {
                if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
                    side.current = CurrentPixels::InTexture;
                    side.stale = rect_of_size(surface.size());
                }
                given_back += 1;
                given_back_bytes += byte_count(surface.size());
            }
            false
        });
        self.memory_holders.borrow_mut().extend(holders);
        self.textured_surfaces
            .borrow_mut()
            .retain(|surface| surface.strong_count() > 0);
        self.spare_textures
            .borrow_mut()
            .retain(|(_, spared_at)| now.duration_since(*spared_at) < SPARE_KEEP_TIME);
        self.videos
            .borrow_mut()
            .drop_unused(|key| key & CANVAS_IMAGES_KEY != 0, CANVAS_VIDEO_KEEP_TIME);
        self.images.borrow_mut().drop_unused(now);
        let mut frame = self.frame.borrow_mut();
        frame.memory_given_back += given_back;
        frame.memory_given_back_bytes += given_back_bytes;
    }

    fn glyph_atlas_json(&self) -> String {
        let (pages, page_bytes, mask_bytes, masks, run_fonts, strikes, next_strike) = self.glyphs.borrow().usage();
        format!(
            "{{\"pages\":{pages},\"page_bytes\":{page_bytes},\"mask_bytes\":{mask_bytes},\"masks\":{masks},\
             \"run_fonts\":{run_fonts},\"strikes\":{strikes},\"next_strike\":{next_strike}}}"
        )
    }

    fn coverage_cache_json(&self) -> String {
        let (entries, bytes) = self.coverages.borrow().usage();
        format!("{{\"entries\":{entries},\"bytes\":{bytes}}}")
    }

    fn gradient_cache_json(&self) -> String {
        let (entries, bytes) = self.gradients.borrow().usage();
        format!("{{\"entries\":{entries},\"bytes\":{bytes}}}")
    }

    fn image_textures_json(&self) -> String {
        let (textures, bytes) = self.images.borrow().usage();
        let (videos, video_bytes) = self.videos.borrow().usage();
        let (tiles, tile_bytes) = self.tile_rasters.borrow().usage();
        format!(
            "{{\"textures\":{textures},\"bytes\":{bytes},\"budget\":{IMAGE_TEXTURE_BUDGET_BYTES},\"videos\":{videos},\
             \"video_bytes\":{video_bytes},\"tile_rasters\":{tiles},\"tile_raster_bytes\":{tile_bytes}}}"
        )
    }

    fn log_totals(&self) {
        ak::warnln!("Compositor: wgpu composition so far: {}", self.total.borrow().to_json());
        ak::warnln!("Compositor: wgpu glyph atlas: {}", self.glyph_atlas_json());
        ak::warnln!("Compositor: wgpu image textures: {}", self.image_textures_json());
        ak::warnln!("Compositor: wgpu path coverage cache: {}", self.coverage_cache_json());
        ak::warnln!("Compositor: wgpu gradient cache: {}", self.gradient_cache_json());
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_surface_on_gpu(
        self: &Rc<Self>,
        target: &Rc<PaintingSurface>,
        source: &Rc<PaintingSurface>,
        source_rect: IntRect,
        target_rect: IntRect,
        blend: SurfaceBlend,
        sampling: SurfaceSampling,
        state: &FfiCanvasState,
    ) -> Result<(), Fallback> {
        let state = FfiCanvasState {
            device_clip: state.device_clip.intersected(rect_of_size(target.size())),
            ..*state
        };
        let Some(draw) = plan_surface_draw(&state, source.size(), source_rect, target_rect, target.size(), sampling)?
        else {
            return Ok(());
        };
        let blend_mode = match blend {
            SurfaceBlend::Source => BlendMode::Source,
            SurfaceBlend::SourceOver => BlendMode::SourceOver,
        };
        let max_side = self.device.limits().max_texture_dimension_2d as i32;
        if [source.size(), target.size()]
            .iter()
            .any(|size| size.width > max_side || size.height > max_side)
        {
            return self.draw_surface_in_parts(target, source, &draw, blend_mode);
        }
        let source_pixels = self.ensure_surface_texture(source)?;
        let target_pixels = self.ensure_surface_texture(target)?;
        self.make_texture_current(source, false, false);

        let source_texture = Self::texture_of(source).expect("the source has a texture");
        let target_texture = Self::texture_of(target).expect("the target has a texture");
        let source_texture = if source_texture.ptr_eq(&target_texture) {
            self.try_surface_allocation(|| self.copy_paint_target(&source_texture))?
        } else {
            source_texture
        };
        let source_texture = Self::surface_texture_in_color_space(source_texture, source_pixels, target_pixels)?;
        let replaces_every_pixel = draw.replaces_every_pixel && blend_mode == BlendMode::Source;
        self.make_texture_current(target, true, replaces_every_pixel);
        self.draw_texture_into_surface(&target_texture, &source_texture, &draw, blend_mode, None);
        texture_alone_is_current(target);
        self.frame.borrow_mut().gpu_draws += 1;
        Ok(())
    }

    fn draw_surface_in_parts(
        self: &Rc<Self>,
        target: &Rc<PaintingSurface>,
        source: &Rc<PaintingSurface>,
        draw: &SurfaceDraw,
        blend: BlendMode,
    ) -> Result<(), Fallback> {
        let draw = SurfaceDraw {
            scissor: surface_rect_bounds(draw.destination, &draw.transform, draw.scissor),
            ..*draw
        };
        if draw.scissor.is_empty() {
            return Ok(());
        }
        let max_side = self.device.limits().max_texture_dimension_2d as i32;
        let oversized = |size: IntSize| size.width > max_side || size.height > max_side;
        let tiled_source = oversized(source.size());
        let tiled_target = oversized(target.size());
        let side = max_side.min(2048);
        let source_size = source.size();
        let same = Rc::ptr_eq(source, target);

        let source_pixels = if tiled_source {
            before_memory_access(source, false);
            let (_, _, pixels) = self
                .memory_pixels_of_any_kind(source, false)
                .ok_or(Fallback::PixelFormat)?;
            pixels
        } else {
            let pixels = self.ensure_surface_texture(source)?;
            self.make_texture_current(source, false, false);
            pixels
        };
        let target_pixels = if tiled_target {
            let (_, _, pixels) = self
                .memory_pixels_of_any_kind(target, false)
                .ok_or(Fallback::PixelFormat)?;
            pixels
        } else {
            self.ensure_surface_texture(target)?
        };
        let source_texture = if tiled_source {
            self.try_surface_allocation(|| {
                self.take_texture(source_size.width.min(side) as u32, source_size.height.min(side) as u32)
            })?
        } else {
            Self::texture_of(source).expect("the source has a texture")
        };
        let source_texture = Self::surface_texture_in_color_space(source_texture, source_pixels, target_pixels)?;
        let target_texture = if tiled_target {
            self.try_surface_allocation(|| {
                self.take_texture(
                    draw.scissor.width.min(side) as u32,
                    draw.scissor.height.min(side) as u32,
                )
            })?
        } else {
            self.make_texture_current(target, true, false);
            Self::texture_of(target).expect("the target has a texture")
        };

        let source_memory = if tiled_source {
            let (bytes, stride, _) = self
                .memory_pixels_of_any_kind(source, false)
                .ok_or(Fallback::PixelFormat)?;
            let bytes = if same {
                let mut copy = Vec::new();
                copy.try_reserve_exact(bytes.len())
                    .map_err(|_| Fallback::TextureCreationFailed)?;
                copy.extend_from_slice(bytes);
                std::borrow::Cow::Owned(copy)
            } else {
                std::borrow::Cow::Borrowed(&*bytes)
            };
            Some((bytes, stride))
        } else {
            None
        };

        let mut target_memory = if tiled_target {
            before_memory_access(target, true);
            Some(
                self.memory_pixels_of_any_kind(target, true)
                    .ok_or(Fallback::PixelFormat)?,
            )
        } else {
            None
        };
        let target_parts = surface_parts(draw.scissor, if tiled_target { side } else { max_side });
        for part in target_parts {
            let mut draw = draw;
            if let Some((bytes, stride, _)) = &target_memory {
                let local = IntRect::new(0, 0, part.width, part.height);
                self.upload_pixels(
                    &target_texture,
                    local,
                    &bytes[surface_pixel_offset(part, *stride)..],
                    *stride,
                );
                draw.transform.elements[0][3] -= part.x as f32;
                draw.transform.elements[1][3] -= part.y as f32;
                draw.scissor = local;
            }
            if let Some((bytes, stride)) = &source_memory {
                self.draw_surface_source_parts(
                    &target_texture,
                    &source_texture,
                    &draw,
                    blend,
                    source_size,
                    bytes,
                    *stride,
                    side,
                );
            } else {
                self.draw_texture_into_surface(&target_texture, &source_texture, &draw, blend, None);
            }
            if let Some((bytes, stride, _)) = &mut target_memory
                && !self.read_back_pixels(
                    &target_texture,
                    draw.scissor,
                    &mut bytes[surface_pixel_offset(part, *stride)..],
                    *stride,
                )
            {
                return Err(Fallback::TransferFailed);
            }
        }
        if !tiled_target {
            texture_alone_is_current(target);
        }
        self.frame.borrow_mut().surface_part_draws += 1;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_surface_source_parts(
        &self,
        target: &Texture,
        texture: &Texture,
        draw: &SurfaceDraw,
        blend: BlendMode,
        source_size: IntSize,
        bytes: &[u8],
        stride: usize,
        side: i32,
    ) {
        let bounds = IntRect::new(
            draw.source.x as i32,
            draw.source.y as i32,
            draw.source.width as i32,
            draw.source.height as i32,
        );
        let halo = i32::from(draw.filter == Filter::Bilinear);
        let scale_x = draw.destination.width / draw.source.width;
        let scale_y = draw.destination.height / draw.source.height;
        let place_x = |x: i32| draw.destination.x + (x as f32 - draw.source.x) * scale_x;
        let place_y = |y: i32| draw.destination.y + (y as f32 - draw.source.y) * scale_y;
        for core in surface_parts(bounds, side - 2 * halo) {
            let destination = Rect::new(
                place_x(core.x),
                place_y(core.y),
                place_x(core.right()) - place_x(core.x),
                place_y(core.bottom()) - place_y(core.y),
            );
            if surface_rect_bounds(destination, &draw.transform, draw.scissor).is_empty() {
                continue;
            }
            let input = IntRect::new(
                core.x - halo,
                core.y - halo,
                core.width + 2 * halo,
                core.height + 2 * halo,
            )
            .intersected(rect_of_size(source_size));
            let sample = IntRect::new(0, 0, input.width, input.height);
            self.upload_pixels(texture, sample, &bytes[surface_pixel_offset(input, stride)..], stride);
            let part = SurfaceDraw {
                source: to_gpu_float_rect(core.translated(-input.x, -input.y)),
                destination,
                ..*draw
            };
            self.draw_texture_into_surface(target, texture, &part, blend, Some(to_gpu_float_rect(sample)));
        }
    }

    fn draw_texture_into_surface(
        &self,
        target: &Texture,
        source: &Texture,
        draw: &SurfaceDraw,
        blend_mode: BlendMode,
        subset: Option<Rect>,
    ) {
        let m = &draw.transform.elements;
        let samples_texel_centers = draw.source.width == draw.destination.width
            && draw.source.height == draw.destination.height
            && m[0][0].abs() == 1.0
            && m[1][1].abs() == 1.0
            && (draw.destination.x * m[0][0] + m[0][3]).fract() == 0.0
            && (draw.destination.y * m[1][1] + m[1][3]).fract() == 0.0;
        // Image draws take the previous texel at a nearest-sampling tie.
        let nearest_tie = draw.filter == Filter::Nearest && !samples_texel_centers;
        let transfer = if subset.is_some() || source.is_converted() || nearest_tie {
            Draw::DrawImage {
                texture: source,
                source: draw.source,
                destination: draw.destination,
                transform: draw.transform,
                filter: draw.filter,
                constraint: subset.map_or(
                    compositor_renderer::SourceConstraint::Strict,
                    compositor_renderer::SourceConstraint::Subset,
                ),
                antialias: false,
                clip: None,
                opacity: 1.0,
                blend_mode,
            }
        } else {
            Draw::DrawTexture {
                texture: source,
                source: draw.source,
                destination: draw.destination,
                transform: draw.transform,
                filter: draw.filter,
                opacity: 1.0,
                blend_mode,
                opaque: false,
            }
        };
        self.render(
            target,
            &[Draw::SetScissor(Some(to_gpu_int_rect(draw.scissor))), transfer],
        );
    }

    fn surface_texture_in_color_space(
        texture: Texture,
        source: CanvasPixels,
        target: CanvasPixels,
    ) -> Result<Texture, Fallback> {
        if source.same_color_space(&target) {
            return Ok(texture);
        }
        let invalid = |_| Fallback::PixelFormat;
        if let (Some(target), true) = (target.to_xyz_d50, target.linear) {
            return texture
                .with_color_space(&source.color_space())
                .map_err(invalid)?
                .in_linear_light(&target)
                .map_err(invalid);
        }
        let color_space = color_space_into(source.color_space(), target.to_xyz_d50).ok_or(Fallback::PixelFormat)?;
        texture.with_color_space(&color_space).map_err(invalid)
    }

    fn ensure_surface_texture(self: &Rc<Self>, surface: &PaintingSurface) -> Result<CanvasPixels, Fallback> {
        if matches!(&*surface.gpu_side().borrow(), GpuSide::Texture(_)) {
            return self.ensure_texture_for(surface, TextureFor::Existing);
        }
        let (_, _, pixels) = self
            .memory_pixels_of_any_kind(surface, false)
            .ok_or(Fallback::PixelFormat)?;
        self.ensure_texture_for(surface, TextureFor::Canvas(pixels))
    }

    fn clear_texture(&self, surface: &PaintingSurface, color: Color, clip: IntRect) {
        let mut gpu_side = surface.gpu_side().borrow_mut();
        let GpuSide::Texture(side) = &mut *gpu_side else {
            unreachable!("only a surface with a texture is cleared on the GPU");
        };
        self.take_back(side);
        self.render(
            &side.texture,
            &[
                Draw::SetScissor(Some(to_gpu_int_rect(clip))),
                Draw::Clear(compositor_renderer::Color::from_argb(color.0)),
            ],
        );
        self.frame.borrow_mut().gpu_clears += 1;
    }

    /// Fails for a surface that cannot have a texture, and remembers why. Only the native canvas player can allocate other canvas formats.
    fn ensure_texture(self: &Rc<Self>, surface: &PaintingSurface) -> Result<(), Fallback> {
        self.ensure_texture_for(surface, TextureFor::Plain).map(|_| ())
    }

    fn ensure_texture_for(
        self: &Rc<Self>,
        surface: &PaintingSurface,
        wanted: TextureFor,
    ) -> Result<CanvasPixels, Fallback> {
        match &mut *surface.gpu_side().borrow_mut() {
            GpuSide::Texture(side) => {
                let usable = match wanted {
                    TextureFor::Plain | TextureFor::StagedPart => side.canvas_pixels.is_plain(),
                    TextureFor::Canvas(pixels) => side.canvas_pixels == pixels,
                    TextureFor::Existing => true,
                };
                if !usable {
                    return Err(Fallback::PixelFormat);
                }
                self.take_back(side);
                return Ok(side.canvas_pixels);
            }
            GpuSide::Unusable(reason) => return Err(*reason),
            GpuSide::None => {}
        }
        let (side, result) = match self.create_texture(surface, wanted) {
            Ok((texture, canvas_pixels)) => (
                GpuSide::Texture(Box::new(SurfaceTexture {
                    composition: self.clone(),
                    texture,
                    current: CurrentPixels::InMemory,
                    stale: rect_of_size(surface.size()),
                    shared: None,
                    memory_touched_before_sweep: None,
                    gpu_used_memory: false,
                    canvas_pixels,
                    pending_read_back: None,
                })),
                Ok(canvas_pixels),
            ),
            Err(Fallback::PixelFormat)
                if matches!(wanted, TextureFor::Plain | TextureFor::Existing)
                    && self.memory_pixels_of_any_kind(surface, false).is_some() =>
            {
                return Err(Fallback::PixelFormat);
            }
            Err(Fallback::TextureCreationFailed) => (GpuSide::None, Err(Fallback::TextureCreationFailed)),
            Err(reason) => (GpuSide::Unusable(reason), Err(reason)),
        };
        *surface.gpu_side().borrow_mut() = side;
        if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            note_memory_touch(surface, side);
            // SAFETY: Every surface is the value of an Rc, see painting_surface.rs, and this one is live.
            let surface = unsafe { PaintingSurface::retained_from_ffi(surface) };
            self.textured_surfaces.borrow_mut().push(Rc::downgrade(&surface));
        }
        result
    }

    fn create_texture(
        &self,
        surface: &PaintingSurface,
        wanted: TextureFor,
    ) -> Result<(Texture, CanvasPixels), Fallback> {
        let IntSize { width, height } = surface.size();
        let max = self.max_texture_side();
        let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
            return Err(Fallback::TooLarge);
        };
        if width == 0 || height == 0 || width > max || height > max {
            return Err(Fallback::TooLarge);
        }
        let canvas_pixels = match (self.memory_pixels_of_any_kind(surface, false), wanted) {
            (Some((_, _, pixels)), TextureFor::Plain | TextureFor::StagedPart | TextureFor::Existing)
                if pixels.is_plain() =>
            {
                pixels
            }
            (Some((_, _, pixels)), TextureFor::Canvas(wanted)) if pixels == wanted => pixels,
            _ => return Err(Fallback::PixelFormat),
        };
        self.flush_painters();
        let allocate = || self.take_texture(width, height);
        let texture = if wanted == TextureFor::StagedPart {
            self.allocate_surface_texture(allocate)
                .ok_or(Fallback::TextureCreationFailed)?
        } else {
            self.try_surface_allocation(allocate)?
        };
        Ok((texture, canvas_pixels))
    }

    fn allocate_surface_texture(&self, allocate: impl FnOnce() -> Option<Texture>) -> Option<Texture> {
        let (texture, allocated) = compositor_renderer::checked_allocation(&self.device, allocate);
        texture.filter(|_| allocated)
    }

    fn try_surface_allocation(&self, allocate: impl Fn() -> Option<Texture>) -> Result<Texture, Fallback> {
        if let Some(texture) = self.allocate_surface_texture(&allocate) {
            return Ok(texture);
        }
        self.frame.borrow_mut().surface_allocation_retries += 1;
        self.retired_textures.borrow_mut().clear();
        self.retire_paint_memory();
        self.allocate_surface_texture(allocate)
            .ok_or(Fallback::TextureCreationFailed)
    }

    /// Rule 1: uploads the pixels where the texture is stale, unless the draw replaces every one.
    fn make_texture_current(&self, surface: &PaintingSurface, is_target: bool, replaces_every_pixel: bool) {
        if current_pixels(surface) != Some(CurrentPixels::InMemory) {
            return;
        }
        if !replaces_every_pixel && !memory_is_texture(surface) {
            // The upload lands before the next render, so the draws that wait, which can read the texture, run first.
            self.flush_painters();
            let (texture, stale) = match &*surface.gpu_side().borrow() {
                GpuSide::Texture(side) => (side.texture.clone(), side.stale),
                _ => unreachable!("the surface has a texture"),
            };
            self.upload(surface, &texture, is_target, stale);
        }
        if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
            side.current = CurrentPixels::InBoth;
        }
    }

    fn upload(&self, surface: &PaintingSurface, texture: &Texture, is_target: bool, rect: IntRect) {
        let rect = rect.intersected(rect_of_size(surface.size()));
        if rect.is_empty() {
            return;
        }
        let start = Instant::now();
        let Some((pixels, stride, _)) = self.memory_pixels_of_any_kind(surface, false) else {
            unreachable!("a surface with a texture has pixels in memory");
        };
        let first = rect.y as usize * stride + rect.x as usize * 4;
        self.renderer
            .borrow_mut()
            .upload(texture, to_gpu_int_rect(rect), &pixels[first..], stride);
        let mut frame = self.frame.borrow_mut();
        if is_shown_from_texture(surface) {
            frame.temporary_copy_uploads += 1;
        } else {
            frame.uploads += 1;
            frame.uploads_of_targets += u64::from(is_target);
        }
        frame.upload_bytes += byte_count(IntSize {
            width: rect.width,
            height: rect.height,
        });
        frame.upload += start.elapsed();
    }

    /// Reads `rect` of the texture of the surface back into its pixels in memory, which for a surface shown from its
    /// texture makes a temporary copy.
    fn read_back(&self, surface: &PaintingSurface, texture: &Texture, into_temporary_copy: bool, rect: IntRect) {
        let rect = rect.intersected(rect_of_size(surface.size()));
        if rect.is_empty() {
            return;
        }
        let start = Instant::now();
        let Some((pixels, stride, _)) = self.memory_pixels_of_any_kind(surface, true) else {
            unreachable!("a surface with a texture has pixels in memory");
        };
        let first = rect.y as usize * stride + rect.x as usize * 4;
        let read = self
            .renderer
            .borrow_mut()
            .read_back(texture, to_gpu_int_rect(rect), &mut pixels[first..], stride);
        if read.is_err() {
            ak::warnln!("Compositor: Reading the pixels of a surface back from its texture failed");
        }
        let mut frame = self.frame.borrow_mut();
        if into_temporary_copy {
            frame.temporary_copies += 1;
        } else {
            frame.readbacks[self.activity.get() as usize] += 1;
        }
        frame.readback_bytes += byte_count(IntSize {
            width: rect.width,
            height: rect.height,
        });
        frame.readback += start.elapsed();
    }

    /// With `will_write`, the host is told first that the pixels can change.
    #[allow(clippy::mut_from_ref)]
    pub(super) fn memory_pixels<'a>(
        &self,
        surface: &'a PaintingSurface,
        will_write: bool,
    ) -> Option<(&'a mut [u8], usize)> {
        self.memory_pixels_of_any_kind(surface, will_write)
            .filter(|(_, _, kind)| kind.is_plain())
            .map(|(pixels, stride, _)| (pixels, stride))
    }

    /// As `memory_pixels()`, for the pixels of any surface that can have a texture, with how they differ from those
    /// of other surfaces. The transfers between memory and a texture copy them as they are.
    #[allow(clippy::mut_from_ref)]
    pub(super) fn memory_pixels_of_any_kind<'a>(
        &self,
        surface: &'a PaintingSurface,
        will_write: bool,
    ) -> Option<(&'a mut [u8], usize, CanvasPixels)> {
        self.surface_memory(surface, will_write)
            .filter(|memory| !memory.layout.rgba && !memory.layout.unpremultiplied)
            .map(|memory| (memory.bytes, memory.stride, memory.kind))
    }

    fn page_target_pixels<'a>(&self, surface: &'a PaintingSurface, will_write: bool) -> Option<SurfaceMemory<'a>> {
        self.surface_memory(surface, will_write)
            .filter(|memory| memory.kind.to_xyz_d50.is_none())
    }

    #[allow(clippy::mut_from_ref)]
    fn surface_memory<'a>(&self, surface: &'a PaintingSurface, will_write: bool) -> Option<SurfaceMemory<'a>> {
        if surface.desc.pixels.data.is_null()
            && let Some(memory) = self.surface_memory_with_access(surface, will_write, true)
        {
            return Some(memory);
        }
        self.surface_memory_with_access(surface, will_write, false)
    }

    #[allow(clippy::mut_from_ref)]
    fn surface_memory_with_access<'a>(
        &self,
        surface: &'a PaintingSurface,
        will_write: bool,
        bitmap_only: bool,
    ) -> Option<SurfaceMemory<'a>> {
        let direct = surface.direct_pixels();
        let pixels = if direct {
            surface.desc.pixels
        } else {
            self.lend_surface_pixels(
                surface,
                will_write,
                FfiSurfacePixels {
                    bitmap_only,
                    ..surface.desc.pixels
                },
            )?
        };
        let kind = CanvasPixels::of(&pixels)?;
        let IntSize { width, height } = surface.size();
        if width <= 0 || height <= 0 {
            return None;
        }
        let row_bytes = (width as usize).checked_mul(4)?;
        if pixels.data.is_null() || pixels.stride < row_bytes {
            return None;
        }
        let stride = pixels.stride;
        let length = stride.checked_mul(height as usize - 1)?.checked_add(row_bytes)?;
        if length > isize::MAX as usize || direct && length > surface.desc.byte_length {
            return None;
        }
        Some(SurfaceMemory {
            // SAFETY: The surface keeps the pixels live for the copy.
            bytes: unsafe { ak::slice_from_raw_parts_mut(pixels.data, length) },
            stride,
            kind,
            layout: PixelLayout {
                opaque: pixels.opaque,
                rgba: pixels.rgba,
                unpremultiplied: pixels.unpremultiplied,
            },
        })
    }

    fn lend_surface_pixels(
        &self,
        surface: &PaintingSurface,
        will_write: bool,
        mut pixels: FfiSurfacePixels,
    ) -> Option<FfiSurfacePixels> {
        // SAFETY: The surface is live. A copy request holds its writable buffer for this call.
        if !unsafe { (self.host.surface_pixels)(surface, will_write, &raw mut pixels) } {
            return None;
        }
        Some(pixels)
    }

    pub(super) fn render(&self, target: &Texture, draws: &[Draw<'_>]) {
        let whole = TargetPart {
            x: 0,
            y: 0,
            width: target.width(),
            height: target.height(),
        };
        self.render_part(target, whole, draws);
    }

    pub(super) fn render_part(&self, target: &Texture, part: TargetPart, draws: &[Draw<'_>]) {
        self.render_part_status(target, part, draws);
    }

    pub(super) fn render_part_status(&self, target: &Texture, part: TargetPart, draws: &[Draw<'_>]) -> u32 {
        let start = Instant::now();
        let mut renderer = self.renderer.borrow_mut();
        renderer.render_part(target, part, draws);
        let stats = renderer.last_render_stats();
        drop(renderer);
        let mut frame = self.frame.borrow_mut();
        frame.render += start.elapsed();
        frame.images.mip_levels_made += u64::from(stats.mip_levels_made);
        frame.clips += u64::from(stats.clips);
        frame.clip_masks += u64::from(stats.clip_masks);
        frame.clip_mask_bytes += stats.clip_mask_bytes;
        frame.renders += 1;
        frame.render_passes_of_lists += u64::from(stats.passes) + 1;
        frame.gradients_uploaded += u64::from(stats.gradients);
        frame.shadows += u64::from(stats.shadows);
        frame.renders_with_shadows += u64::from(stats.shadows > 0);
        frame.blur_page_bytes += stats.blur_texture_bytes;
        frame.render_list_splits += u64::from(stats.render_list_splits);
        frame.render_region_splits += u64::from(stats.render_region_splits);
        frame.render_regions_omitted_under_pressure += u64::from(stats.render_regions_omitted_under_pressure);
        frame.invalid_render_draws += u64::from(stats.invalid_render_draws);
        frame.render_sources_unavailable += u64::from(stats.render_sources_unavailable);
        stats
            .render_regions_omitted_under_pressure
            .saturating_add(stats.invalid_render_draws)
            .saturating_add(stats.render_sources_unavailable)
    }

    /// Submits the GPU work that waits, and waits until the GPU is done with all work, before C++ touches memory that
    /// is the texture of a surface.
    pub fn wait_for_gpu_work(&self) {
        let start = Instant::now();
        self.renderer.borrow_mut().flush();
        if let Err(error) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            ak::warnln!("Compositor: Waiting for the GPU failed: {error}");
        }
        let mut frame = self.frame.borrow_mut();
        frame.gpu_waits += 1;
        frame.gpu_wait += start.elapsed();
    }

    fn count_surface_failure(&self, reason: Fallback) {
        let mut frame = self.frame.borrow_mut();
        match reason {
            Fallback::TextureCreationFailed => frame.surface_allocations_exhausted += 1,
            Fallback::TransferFailed => frame.surface_transfers_failed += 1,
            Fallback::PixelFormat | Fallback::TooLarge | Fallback::Transform => frame.surface_inputs_invalid += 1,
        }
    }
}

pub fn before_memory_access(surface: &PaintingSurface, will_write: bool) {
    let composition = match &*surface.gpu_side().borrow() {
        GpuSide::Texture(side) => side.composition.clone(),
        _ => return,
    };
    composition.render_canvas_draw_lists(Some(surface));
    let pending = matches!(&*surface.gpu_side().borrow(),
        GpuSide::Texture(side) if side.current == CurrentPixels::InTexture || side.gpu_used_memory);
    if pending {
        composition.flush_painters();
    }
    if let GpuSide::Texture(side) = &mut *surface.gpu_side().borrow_mut() {
        make_memory_current(surface, side);
        if will_write {
            side.current = CurrentPixels::InMemory;
            side.stale = rect_of_size(surface.size());
        }
        note_memory_touch(surface, side);
    }
}

/// A CPU access or readback keeps the memory until a sweep after the next one.
fn note_memory_touch(surface: &PaintingSurface, side: &mut SurfaceTexture) {
    if side.shared.is_some() {
        return;
    }
    let next_sweep = side.composition.next_memory_sweep.get();
    if side.memory_touched_before_sweep.replace(next_sweep).is_none() {
        // SAFETY: Every surface is the value of an Rc, see painting_surface.rs, and this one is live.
        let surface = unsafe { PaintingSurface::retained_from_ffi(surface) };
        side.composition
            .memory_holders
            .borrow_mut()
            .push(Rc::downgrade(&surface));
    }
}

fn make_memory_current(surface: &PaintingSurface, side: &mut SurfaceTexture) {
    if side.shared.as_ref().is_some_and(SharedTexture::memory_is_texture) {
        if std::mem::take(&mut side.gpu_used_memory) {
            side.composition.wait_for_gpu_work();
        }
        if side.current == CurrentPixels::InTexture {
            side.current = CurrentPixels::InBoth;
        }
        return;
    }
    if side.current != CurrentPixels::InTexture {
        return;
    }
    let composition = side.composition.clone();
    if composition.finish_canvas_read_back(surface, side) {
        return;
    }
    // A texture that the presentation shows stays with it.
    let was_handed_off = side.shared.as_ref().is_some_and(SharedTexture::is_handed_off);
    composition.take_back(side);
    let rect = if side.shared.is_some() {
        rect_of_size(surface.size())
    } else {
        side.stale
    };
    composition.read_back(surface, &side.texture, side.shared.is_some(), rect);
    if was_handed_off {
        composition.hand_off(side, false);
    }
    side.current = CurrentPixels::InBoth;
    note_memory_touch(surface, side);
}

/// When only the texture holds the current pixels, the memory of a temporary copy goes back to the system.
pub fn texture_alone_is_current(surface: &PaintingSurface) {
    let mut gpu_side = surface.gpu_side().borrow_mut();
    let GpuSide::Texture(side) = &mut *gpu_side else {
        return;
    };
    let had_temporary_copy = side.shared.as_ref().is_some_and(|shared| !shared.memory_is_texture())
        && side.current != CurrentPixels::InTexture;
    side.current = CurrentPixels::InTexture;
    side.stale = rect_of_size(surface.size());
    side.pending_read_back = None;
    let composition = side.composition.clone();
    drop(gpu_side);
    if had_temporary_copy {
        // SAFETY: The host outlives the composition, and the surface is live.
        unsafe { (composition.host.discard_surface_pixels)(surface) };
    }
}

fn memory_is_texture(surface: &PaintingSurface) -> bool {
    let gpu_side = surface.gpu_side().borrow();
    let GpuSide::Texture(side) = &*gpu_side else {
        return false;
    };
    side.shared.as_ref().is_some_and(SharedTexture::memory_is_texture)
}

fn is_shown_from_texture(surface: &PaintingSurface) -> bool {
    matches!(&*surface.gpu_side().borrow(), GpuSide::Texture(side) if side.shared.is_some())
}

fn current_pixels(surface: &PaintingSurface) -> Option<CurrentPixels> {
    match &*surface.gpu_side().borrow() {
        GpuSide::Texture(side) => Some(side.current),
        _ => None,
    }
}

pub fn plan_surface_draw(
    state: &FfiCanvasState,
    source_size: IntSize,
    source_rect: IntRect,
    target_rect: IntRect,
    target_size: IntSize,
    sampling: SurfaceSampling,
) -> Result<Option<SurfaceDraw>, Fallback> {
    for rect in [source_rect, target_rect] {
        if rect.x.checked_add(rect.width).is_none() || rect.y.checked_add(rect.height).is_none() {
            return Err(Fallback::Transform);
        }
    }
    let Some((clipped_source, clipped_target)) = clip_surface_source(source_size, source_rect, target_rect) else {
        return Ok(None);
    };
    let clip = state.device_clip;
    if clip.is_empty() {
        return Ok(None);
    }
    if !state.is_scale_translate
        || ![state.scale_x, state.scale_y, state.translate_x, state.translate_y]
            .iter()
            .all(|v| v.is_finite())
    {
        return Err(Fallback::Transform);
    }
    if state.scale_x == 0.0 || state.scale_y == 0.0 {
        return Ok(None);
    }
    if clipped_source != source_rect {
        let filled = mapped_surface_rect(state, clipped_target, clip);
        if filled.is_empty() {
            return Ok(None);
        }
        return Ok(match sampling {
            SurfaceSampling::Nearest => Some(SurfaceDraw {
                scissor: filled,
                source: to_gpu_float_rect(clipped_source),
                destination: clipped_target,
                transform: scale_translate_transform(state),
                filter: Filter::Nearest,
                replaces_every_pixel: false,
            }),
            SurfaceSampling::Linear => draw_filtered(state, filled, source_rect, target_rect, source_size),
        });
    }
    Ok(match sampling {
        SurfaceSampling::Nearest => draw_nearest(state, clip, source_rect, target_rect, target_size),
        SurfaceSampling::Linear => draw_filtered(state, clip, source_rect, target_rect, source_size),
    })
}

pub(super) fn clip_surface_source(source_size: IntSize, source: IntRect, target: IntRect) -> Option<(IntRect, Rect)> {
    let right = source.x.saturating_add(source.width).min(source_size.width);
    let bottom = source.y.saturating_add(source.height).min(source_size.height);
    let (left, top) = (source.x.max(0), source.y.max(0));
    if left >= right || top >= bottom || target.is_empty() {
        return None;
    }
    let clipped = IntRect::new(left, top, right - left, bottom - top);
    if clipped == source {
        return Some((source, to_gpu_float_rect(target)));
    }
    let sx = f64::from(target.width) / f64::from(source.width);
    let sy = f64::from(target.height) / f64::from(source.height);
    Some((
        clipped,
        Rect::new(
            (f64::from(target.x) + f64::from(clipped.x - source.x) * sx) as f32,
            (f64::from(target.y) + f64::from(clipped.y - source.y) * sy) as f32,
            (f64::from(clipped.width) * sx) as f32,
            (f64::from(clipped.height) * sy) as f32,
        ),
    ))
}

fn mapped_surface_rect(state: &FfiCanvasState, rect: Rect, clip: IntRect) -> IntRect {
    let edge = |value: f32, scale: f32, offset: f32| (f64::from(value * scale + offset) + 0.5).floor() as i32;
    let (left, right) = (
        edge(rect.x, state.scale_x, state.translate_x),
        edge(rect.x + rect.width, state.scale_x, state.translate_x),
    );
    let (top, bottom) = (
        edge(rect.y, state.scale_y, state.translate_y),
        edge(rect.y + rect.height, state.scale_y, state.translate_y),
    );
    let (x, y) = (left.min(right).max(clip.x), top.min(bottom).max(clip.y));
    let (right, bottom) = (left.max(right).min(clip.right()), top.max(bottom).min(clip.bottom()));
    if right <= x || bottom <= y {
        return IntRect::default();
    }
    IntRect::new(x, y, right - x, bottom - y)
}

/// A draw without filtering takes the nearest texel of the source rect for each pixel whose center is inside the target rect.
fn draw_nearest(
    state: &FfiCanvasState,
    clip: IntRect,
    source_rect: IntRect,
    target_rect: IntRect,
    target_size: IntSize,
) -> Option<SurfaceDraw> {
    if source_rect.is_empty() || target_rect.is_empty() {
        return None;
    }
    let copies = state.scale_x == 1.0
        && state.scale_y == 1.0
        && state.translate_x.fract() == 0.0
        && state.translate_y.fract() == 0.0
        && source_rect.width == target_rect.width
        && source_rect.height == target_rect.height;
    let drawn = if copies {
        let drawn = mapped_surface_rect(state, to_gpu_float_rect(target_rect), clip);
        if drawn.is_empty() {
            return None;
        }
        drawn
    } else {
        IntRect::default()
    };
    Some(SurfaceDraw {
        scissor: clip,
        source: to_gpu_float_rect(source_rect),
        destination: to_gpu_float_rect(target_rect),
        transform: scale_translate_transform(state),
        filter: Filter::Nearest,
        replaces_every_pixel: copies && drawn == rect_of_size(target_size),
    })
}

/// A filtered draw samples the whole surface and fills pixels whose centers are inside the target rect.
fn draw_filtered(
    state: &FfiCanvasState,
    clip: IntRect,
    source_rect: IntRect,
    target_rect: IntRect,
    source_size: IntSize,
) -> Option<SurfaceDraw> {
    if source_rect.is_empty() || target_rect.is_empty() {
        return None;
    }
    let filled = mapped_surface_rect(state, to_gpu_float_rect(target_rect), clip);
    if filled.is_empty() {
        return None;
    }
    let scale_x = target_rect.width as f32 / source_rect.width as f32;
    let scale_y = target_rect.height as f32 / source_rect.height as f32;
    Some(SurfaceDraw {
        scissor: filled,
        source: Rect::new(0.0, 0.0, source_size.width as f32, source_size.height as f32),
        destination: Rect::new(
            target_rect.x as f32 - source_rect.x as f32 * scale_x,
            target_rect.y as f32 - source_rect.y as f32 * scale_y,
            source_size.width as f32 * scale_x,
            source_size.height as f32 * scale_y,
        ),
        transform: scale_translate_transform(state),
        filter: Filter::Bilinear,
        replaces_every_pixel: false,
    })
}

fn surface_rect_bounds(rect: Rect, transform: &Transform, clip: IntRect) -> IntRect {
    let m = &transform.elements;
    let x = |p| p * m[0][0] + m[0][3];
    let y = |p| p * m[1][1] + m[1][3];
    let (left, right) = (x(rect.x), x(rect.x + rect.width));
    let (top, bottom) = (y(rect.y), y(rect.y + rect.height));
    let (x, y) = (
        clip.x.max(left.min(right).floor() as i32),
        clip.y.max(top.min(bottom).floor() as i32),
    );
    let (right, bottom) = (
        clip.right().min(left.max(right).ceil() as i32),
        clip.bottom().min(top.max(bottom).ceil() as i32),
    );
    if right <= x || bottom <= y {
        return IntRect::default();
    }
    IntRect::new(x, y, right - x, bottom - y)
}

fn surface_parts(rect: IntRect, side: i32) -> impl Iterator<Item = IntRect> {
    let side = side as usize;
    (rect.y..rect.bottom()).step_by(side).flat_map(move |y| {
        (rect.x..rect.right()).step_by(side).map(move |x| {
            IntRect::new(
                x,
                y,
                (rect.right() - x).min(side as i32),
                (rect.bottom() - y).min(side as i32),
            )
        })
    })
}

fn surface_pixel_offset(rect: IntRect, stride: usize) -> usize {
    rect.y as usize * stride + rect.x as usize * 4
}

fn counters_between(earlier: &FrameCounters, later: &FrameCounters) -> FrameCounters {
    FrameCounters {
        submissions: later.submissions - earlier.submissions,
        render_passes: later.render_passes - earlier.render_passes,
        origin_flushes: later.origin_flushes - earlier.origin_flushes,
        shadow_pressure_retries: later.shadow_pressure_retries - earlier.shadow_pressure_retries,
        shadow_growth_retries: later.shadow_growth_retries - earlier.shadow_growth_retries,
        shadow_list_breaks: later.shadow_list_breaks - earlier.shadow_list_breaks,
        filter_memory_waits: later.filter_memory_waits - earlier.filter_memory_waits,
        filters_over_memory_limit: later.filters_over_memory_limit - earlier.filters_over_memory_limit,
        shadow_page_growths: later.shadow_page_growths - earlier.shadow_page_growths,
        copies: later.copies - earlier.copies,
        early_encoders: later.early_encoders - earlier.early_encoders,
        staging_bytes: later.staging_bytes - earlier.staging_bytes,
        in_place_bytes: later.in_place_bytes - earlier.in_place_bytes,
        buffers_made: later.buffers_made - earlier.buffers_made,
        data_textures_made: later.data_textures_made - earlier.data_textures_made,
        shadow_region_passes: later.shadow_region_passes - earlier.shadow_region_passes,
    }
}

pub fn rect_of_size(size: IntSize) -> IntRect {
    IntRect::new(0, 0, size.width, size.height)
}

fn spare_texture_bytes(spares: &[(Texture, Instant)]) -> u64 {
    spares.iter().map(|(texture, _)| texture.memory_bytes()).sum()
}

fn byte_count(size: IntSize) -> u64 {
    size.width as u64 * size.height as u64 * 4
}
