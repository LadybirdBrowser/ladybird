/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! `CurrentPixels` tracks which copy contains the latest writes to a surface. If memory shares the texture's storage, CPU
//! access waits for the GPU instead of copying.

use crate::backing_stores::RendererImage;
use crate::color_spaces::pixels::PixelLayout;
use crate::color_spaces::resolve_color_space;
use crate::raster_host::{FfiCanvasState, FfiRasterHost, FfiSurfacePixels, SurfaceBlend, SurfaceSampling};
use crate::surfaces::image_draws::scale_translate_transform;
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::shape_draws::{to_gpu_float_rect, to_gpu_int_rect};
use crate::surfaces::shared_texture::{FrameSignal, SharedTexture, SharedTextures, WorkDoneFile};
use compositor_renderer::device::GpuDevice;
use compositor_renderer::{
    BlendMode, ColorSpace, Draw, Filter, FrameCounters, ParametricCurve, Rect, Renderer, TEXTURE_FORMAT, TargetPart,
    Texture, TransferFunction, Transform, wgpu,
};
use libgfx_rust::{Color, IntRect, IntSize};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt::Write;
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

struct SurfaceMemory<'a> {
    bytes: &'a mut [u8],
    stride: usize,
    kind: CanvasPixels,
    layout: PixelLayout,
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
    renders: u64,
    memory_clears: u64,
    surface_allocation_retries: u64,
    surface_allocations_exhausted: u64,
    surface_inputs_invalid: u64,
    surface_transfers_failed: u64,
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
    /// Presents of canvases that copied the pixels on the GPU, and of those, the ones that copied texels without a
    /// render pass.
    present_copies: u64,
    texture_copies: u64,
}
}

impl Counters {
    fn alternations(&self) -> u64 {
        let readbacks_to_present = self.readbacks[Activity::Presenting as usize];
        self.readbacks.iter().sum::<u64>() - readbacks_to_present
            + self.uploads_of_targets
            + self.temporary_copies
            + self.temporary_copy_uploads
            + self.gpu_waits
    }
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
}

const SPARE_TEXTURE_COUNT: usize = 32;
const SPARE_TEXTURE_BYTES: u64 = 64 << 20;
const SPARE_KEEP_TIME: Duration = Duration::from_secs(5);

const MEMORY_SWEEP_INTERVAL: Duration = Duration::from_secs(1);

/// Keep the allocator's smallest block of slack, in addition to the blocks that it keeps empty.
const IDLE_BLOCK_SLACK: u64 = 4 << 20;

enum IdleTextureOwner {
    Surface(Rc<PaintingSurface>),
}

thread_local! {
    static MAIN_COMPOSITION: RefCell<Weak<GpuComposition>> = const { RefCell::new(Weak::new()) };
}

pub fn set_main_composition(composition: &Rc<GpuComposition>) {
    MAIN_COMPOSITION.with(|main| *main.borrow_mut() = Rc::downgrade(composition));
}

pub fn main_composition() -> Option<Rc<GpuComposition>> {
    MAIN_COMPOSITION.with(|main| main.borrow().upgrade())
}

const TOTALS_LOG_INTERVAL: Duration = Duration::from_secs(10);

impl GpuComposition {
    pub fn new(device: &GpuDevice, shared_textures: Option<SharedTextures>, host: FfiRasterHost) -> Self {
        let renderer = Renderer::new(&device.device, &device.queue);
        let omitted_layer = renderer.create_texture(1, 1);
        let frame_signal = shared_textures
            .as_ref()
            .and_then(|shared_textures| shared_textures.frame_signal(&device.device));
        Self {
            device: device.device.clone(),
            queue: device.queue.clone(),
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
        self.move_textures_into_fewer_blocks();
    }

    /// Reclaims whole allocator blocks while no frame can read the textures that move.
    fn move_textures_into_fewer_blocks(&self) {
        if !self.painted_targets.borrow().is_empty() || self.renderer.borrow().has_pending_work() {
            return;
        }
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
                || !self.move_texture_block(&before)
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

    fn idle_textures(&self) -> HashMap<u64, (IdleTextureOwner, Texture)> {
        let surfaces = self
            .textured_surfaces
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter_map(|surface| {
                let texture = match &*surface.gpu_side().borrow() {
                    GpuSide::Texture(side) if side.shared.is_none() && side.canvas_pixels.is_plain() => {
                        side.texture.clone()
                    }
                    _ => return None,
                };
                Some((IdleTextureOwner::Surface(surface), texture))
            })
            .collect::<Vec<_>>();
        surfaces
            .into_iter()
            .filter_map(|(owner, texture)| Some((texture.allocation_id()?, (owner, texture))))
            .collect()
    }

    /// The replacements stay only when they leave their source block empty.
    fn move_texture_block(&self, before: &wgpu::AllocatorReport) -> bool {
        let start = Instant::now();
        let mut textures = self.idle_textures();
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

    pub(super) fn texture_of(surface: &PaintingSurface) -> Option<Texture> {
        match &*surface.gpu_side().borrow() {
            GpuSide::Texture(side) => Some(side.texture.clone()),
            _ => None,
        }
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

    pub(super) fn is_omitted_layer(&self, texture: &Texture) -> bool {
        self.omitted_layer.ptr_eq(texture)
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

    pub fn flush_painters(&self) {}

    pub(crate) fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub fn copy_surface(self: &Rc<Self>, target: &Rc<PaintingSurface>, source: &Rc<PaintingSurface>) {
        if Rc::ptr_eq(target, source) || target.size().is_empty() || source.size().is_empty() {
            return;
        }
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
        // The draws that wait for canvases can read the textures of surfaces that went.
        let retired = std::mem::take(&mut *self.retired_textures.borrow_mut());
        if !retired.is_empty() {
            self.flush_painters();
        }
        for texture in retired {
            self.spare_texture(texture);
        }
        let mut frame = std::mem::take(&mut *self.frame.borrow_mut());
        let submission = self.renderer.borrow().frame_counters();
        frame.submission = counters_between(&self.submission_at_frame_end.replace(submission), &submission);
        let mut total = self.total.borrow_mut();
        total.add(&frame);
        // SAFETY: The host outlives this.
        let has_stats_log = unsafe { (self.host.has_stats_log)(self.host.host) };
        if has_stats_log {
            let json = format!(
                "{{\"ended_by\":\"{ended_by}\",\"frame\":{},\"total\":{},\"live_textures\":{}}}",
                frame.to_json(),
                total.to_json(),
                self.renderer.borrow().live_textures(),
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
        let mut frame = self.frame.borrow_mut();
        frame.memory_given_back += given_back;
        frame.memory_given_back_bytes += given_back_bytes;
    }

    fn log_totals(&self) {
        ak::warnln!("Compositor: wgpu composition so far: {}", self.total.borrow().to_json());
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
        frame.renders += 1;
        stats
            .render_regions_omitted_under_pressure
            .saturating_add(stats.invalid_render_draws)
            .saturating_add(stats.render_sources_unavailable)
    }

    /// Submits the GPU work that waits, and waits until the GPU is done with all work, before C++ touches memory that
    /// is the texture of a surface.
    fn wait_for_gpu_work(&self) {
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
