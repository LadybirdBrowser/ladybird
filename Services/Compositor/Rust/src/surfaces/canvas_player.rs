/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Canvases that scripts read often keep a copy in memory.

use crate::color_spaces::pixels::{PixelLayout, RowConverter};
use crate::color_spaces::{canvas_color_space, resolve_color_space};
use crate::raster_host::{
    Canvas2DPainting, FfiCanvasState, FfiGlyphRun, FfiImageFramePixels, GlyphMaskFormat, GlyphRunDrawing,
    ImageFramePixelFormat, PaintingResources, lend,
};
use crate::surfaces::canvas_memory_draws::{
    MemoryBlend, MemoryDraw, MemorySource, color_of_clear, premultiplied_color,
};
use crate::surfaces::filter_graphs::{self, FilterSpace, OwnedGraph};
use crate::surfaces::glyph_masks::{
    GLYPH_RECORD_SIZE, MOST_GLYPHS_OF_A_RUN, PlacedMask, RunFallback, RunMatrix, RunToPlace,
};
use crate::surfaces::gpu_composition::{
    CanvasPixels, Fallback as SurfaceFallback, GpuComposition, ListBudget, PixelDestination, color_space_into,
    counters, has_srgb_curve, rect_of_size, write_counts,
};
use crate::surfaces::gpu_painter::{LayerSpace, LeafFallback, synthetic_bold_growth};
use crate::surfaces::gradient_draws::{self, Fill};
use crate::surfaces::image_textures::{ImageFallback, SampledImage};
use crate::surfaces::native_clips::{NativeClip, NativeElement, NativeShape, rounded_rect_shape};
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::path_coverage::{PathFill, Sampling, fill_rule_of, path_elements};
use crate::surfaces::shadow_draws::{self, ShadowDraw, ShadowDrawClip, ShadowDrawShape};
use crate::surfaces::shape_draws::{self, OverlapSampling, RING_DATA_TEXELS, ShapeContext, ShapeDraw, Shapes};
use crate::surfaces::video_textures::VideoFallback;
use compositor_renderer::{
    BlendMode, Clip, ClipElement, ClipMode, Color as GpuColor, ColorSpace, CornerRadii, CornerRadius, CoverageOp, Draw,
    Filter, FilterGraph, FilterInput, FilterNode, FilteredTexture, IntRect as GpuIntRect, MaskPlacement, Paint, Rect,
    RoundedRect, RoundedRectRing, SourceConstraint, Texture, TransferFunction, Transform,
};
use libcompositing_rust::display_list::builder::read_command;
use libcompositing_rust::display_list::canvas_2d::for_each_canvas_2d_command;
use libcompositing_rust::display_list::canvas_2d_recorder::MAX_PENDING_COMMANDS;
use libcompositing_rust::display_list::commands::*;
use libcompositing_rust::display_list::nested_records::span_bytes;
use libcompositing_rust::display_list::path_shape::{Shape, ShapeOfPath, payload_with_path_of_shape};
use libgfx_rust::filter::Filter as GfxFilter;
use libgfx_rust::path::{Path, PathVerb, StrokeStyle};
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CompositingAndBlendingOperator, FloatMatrix4x4, FloatPoint, FloatRect, IntRect,
    IntSize, JoinStyle,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const READ_BACKS_PER_FRAME: u32 = 3;

thread_local! {
    static PLAYS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many pixels around the bounds of a shape or an image its draw can touch, for antialiasing and filtering.
const BOUNDS_MARGIN: f32 = 2.0;

/// The font smoothing of the text of a 2D canvas, `FontSmoothing::Antialiased`: its font has no hinting, which leaves
/// the outlines of its glyphs as they are.
const CANVAS_FONT_SMOOTHING: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeKind {
    ClearRect,
    ClearCanvas,
    FillRect,
    FillRoundRect,
    FillEllipse,
    FillPath,
    StrokeLine,
    StrokeRect,
    StrokeCircle,
    StrokePath,
    DrawImage,
    DrawCanvas,
    DrawCanvasItself,
    FillGradient,
    StrokeGradient,
    FillPattern,
    StrokePattern,
    Text,
    PutImageData,
    WithShadow,
    StrokeLines,
    DrawVideo,
    MemoryClearRect,
    MemoryClearCanvas,
    MemoryFillRect,
    MemoryDrawImage,
    MemoryDrawCanvas,
    MemoryFillPath,
    MemoryStrokePath,
}

impl NativeKind {
    const ALL: [Self; 29] = [
        Self::ClearRect,
        Self::ClearCanvas,
        Self::FillRect,
        Self::FillRoundRect,
        Self::FillEllipse,
        Self::FillPath,
        Self::StrokeLine,
        Self::StrokeRect,
        Self::StrokeCircle,
        Self::StrokePath,
        Self::DrawImage,
        Self::DrawCanvas,
        Self::DrawCanvasItself,
        Self::FillGradient,
        Self::StrokeGradient,
        Self::FillPattern,
        Self::StrokePattern,
        Self::Text,
        Self::PutImageData,
        Self::WithShadow,
        Self::StrokeLines,
        Self::DrawVideo,
        Self::MemoryClearRect,
        Self::MemoryClearCanvas,
        Self::MemoryFillRect,
        Self::MemoryDrawImage,
        Self::MemoryDrawCanvas,
        Self::MemoryFillPath,
        Self::MemoryStrokePath,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::ClearRect => "clear_rect",
            Self::ClearCanvas => "clear_canvas",
            Self::FillRect => "fill_rect",
            Self::FillRoundRect => "fill_round_rect",
            Self::FillEllipse => "fill_ellipse",
            Self::FillPath => "fill_path",
            Self::StrokeLine => "stroke_line",
            Self::StrokeRect => "stroke_rect",
            Self::StrokeCircle => "stroke_circle",
            Self::StrokePath => "stroke_path",
            Self::DrawImage => "draw_image",
            Self::DrawCanvas => "draw_canvas",
            Self::DrawCanvasItself => "draw_canvas_itself",
            Self::FillGradient => "fill_gradient",
            Self::StrokeGradient => "stroke_gradient",
            Self::FillPattern => "fill_pattern",
            Self::StrokePattern => "stroke_pattern",
            Self::Text => "text",
            Self::PutImageData => "put_image_data",
            Self::WithShadow => "with_shadow",
            Self::StrokeLines => "stroke_lines",
            Self::DrawVideo => "draw_video",
            Self::MemoryClearRect => "memory_clear_rect",
            Self::MemoryClearCanvas => "memory_clear_canvas",
            Self::MemoryFillRect => "memory_fill_rect",
            Self::MemoryDrawImage => "memory_draw_image",
            Self::MemoryDrawCanvas => "memory_draw_canvas",
            Self::MemoryFillPath => "memory_fill_path",
            Self::MemoryStrokePath => "memory_stroke_path",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Shadow,
    Filter,
    Video,
    SourceCanvas,
    PathRefused,
    Geometry,
}

impl Reason {
    fn of_leaf_fallback(fallback: LeafFallback) -> Self {
        match fallback {
            LeafFallback::PathRefused => Self::PathRefused,
            _ => Self::Geometry,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasChoice {
    Native,
    NativeReadFrequently,
    NativeOpaque,
    NativeColorSpace,
}

impl CanvasChoice {
    const ALL: [Self; 4] = [
        Self::Native,
        Self::NativeReadFrequently,
        Self::NativeOpaque,
        Self::NativeColorSpace,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::NativeReadFrequently => "native_read_frequently",
            Self::NativeOpaque => "native_opaque",
            Self::NativeColorSpace => "native_color_space",
        }
    }
}

counters! {
#[derive(Clone, Copy, Debug)]
pub struct CanvasCounters {
    native: [u64; NativeKind::ALL.len()] => |counters, json| {
        write_counts(json, "native", NativeKind::ALL.map(NativeKind::name), &counters.native);
    },
    invalid_canvas_surface_data: u64,
    canvas_surface_allocation_failed: u64,
    canvas_surface_missing: u64,
    canvas_surface_too_large: u64,
    canvases: [u64; CanvasChoice::ALL.len()] => |counters, json| {
        write_counts(json, "canvases", CanvasChoice::ALL.map(CanvasChoice::name), &counters.canvases);
    },
    image_invalid_data: u64,
    image_allocation_failed: u64,
    image_coarse_draws: u64,
    text_invalid_data: u64,
    text_missing_font: u64,
    text_bitmap_unavailable: u64,
    put_image_data_invalid_data: u64,
    put_image_data_allocation_failed: u64,
    put_image_data_missing_frame: u64,
    invalid_stroke_data: u64,
    invalid_canvas_paint_data: u64,
    invalid_geometry_data: u64,
    filter_invalid_data: u64,
    filter_allocation_failed: u64,
    shadow_invalid_data: u64,
    shadow_allocation_failed: u64,
    clip_layer_allocation_failed: u64,
    path_coverage_allocation_failed: u64,
    shadow_parts: u64,
    filter_unavailable: u64,
    shadow_unavailable: u64,
    pub(super) video_invalid_data: u64,
    pub(super) video_allocation_failed: u64,
    pub(super) video_missing_frame: u64,
    pub(super) video_unavailable_planes: u64,
    pub(super) video_target_too_large: u64,
    video_coarse_draws: u64,
    source_canvas_coarse_draws: u64,
    source_canvas_allocation_failed: u64,
    source_canvas_transfer_failed: u64,
    source_canvas_invalid_data: u64,
    source_canvas_missing: u64,
    renders: u64,
    texture_evictions: u64,
    through_layers: u64,
    rect_reads: u64,
    rect_read_bytes: u64,
    /// Read backs that canvases that scripts read often started after their draws, and their bytes; of those, the
    /// ones whose pixels went into memory, and of those, the ones that waited for the GPU.
    read_backs_started: u64,
    read_back_started_bytes: u64,
    read_backs_finished: u64,
    read_back_waits: u64,
    memory_regimes: u64,
    /// Time in the native player, without the GPU work and the transfers.
    playing: Duration,
}
}

impl CanvasCounters {
    pub fn count_canvas(&mut self, choice: CanvasChoice) {
        self.canvases[choice as usize] += 1;
    }

    pub fn count_unusable_canvas(&mut self, reason: Option<SurfaceFallback>) {
        match reason {
            Some(SurfaceFallback::TextureCreationFailed) => self.canvas_surface_allocation_failed += 1,
            Some(SurfaceFallback::TooLarge) => self.canvas_surface_too_large += 1,
            None => self.canvas_surface_missing += 1,
            _ => self.invalid_canvas_surface_data += 1,
        }
    }

    pub fn count_read_back_started(&mut self, bytes: u64) {
        self.read_backs_started += 1;
        self.read_back_started_bytes += bytes;
    }

    pub fn count_read_back_finished(&mut self, waited: bool) {
        self.read_backs_finished += 1;
        self.read_back_waits += u64::from(waited);
    }
}

#[derive(Clone)]
struct DrawState {
    matrix: AffineTransform,
    /// The pixels that draws can touch: within the clips of rects of whole pixels, and the bounds of the other clips.
    scissor: IntRect,
    /// The clips beyond the scissor rect, for the renderer. Empty while planning.
    clip: Option<Rc<NativeClip>>,
    has_shapes: bool,
}

impl DrawState {
    fn new(size: IntSize) -> Self {
        Self {
            matrix: AffineTransform::identity(),
            scissor: rect_of_size(size),
            clip: None,
            has_shapes: false,
        }
    }
}

struct CanvasDraw<'a> {
    command_type: DisplayListCommandType,
    payload: &'a [u8],
    /// The pixels that a draw can read or change.
    bounds: IntRect,
}

#[derive(Clone, Copy)]
struct BitmapTextPaint {
    matrix: AffineTransform,
    color: Color,
    alpha: f32,
    blend_mode: BlendMode,
}

/// A native draw that waits for the render of its list.
enum Leaf {
    Shape(ShapeDraw),
    Ring(RoundedRectRing<'static>),
    Image {
        texture: Texture,
        source: Rect,
        destination: Rect,
        transform: Transform,
        filter: Filter,
        constraint: SourceConstraint,
        opacity: f32,
        blend_mode: BlendMode,
        /// Whether the texture is a layer of the player, which goes back to the spares of the composition after the
        /// render.
        is_layer: bool,
    },
    /// Sets every pixel of the canvas, whatever the clip.
    Clear(GpuColor),
    Shadow(ShadowDraw),
    Masks {
        masks: Vec<PlacedMask>,
        color: GpuColor,
        blend_mode: BlendMode,
    },
    /// A layer that holds a draw, through a filter graph, see `CanvasPlayer::draw_through_layer()`. The layer goes back
    /// to the spares of the composition after the render, with `spares_layer`.
    Filtered {
        layer: Texture,
        /// The texels of the layer that hold the pixels of the canvas in `region`, which can reach past its edges.
        texels: IntRect,
        region: IntRect,
        graph: LayerGraph,
        blend_mode: BlendMode,
        spares_layer: bool,
    },
}

struct CanvasFilter {
    graph: OwnedGraph,
    space: Option<CanvasFilterSpace>,
}

#[derive(Clone, Copy)]
struct CanvasFilterSpace {
    raster: AffineTransform,
    to_canvas: AffineTransform,
    from_canvas: AffineTransform,
}

enum LayerGraph {
    Filter(OwnedGraph),
    Shadow(FilterNode<'static>),
    /// The layer as it is, which composites with an operator that changes the pixels outside the shape.
    Layer,
}

impl LayerGraph {
    fn graph(&self) -> FilterGraph<'_> {
        match self {
            Self::Filter(graph) => graph.graph(),
            Self::Shadow(node) => FilterGraph { nodes: vec![*node] },
            Self::Layer => FilterGraph { nodes: Vec::new() },
        }
    }
}

struct PendingDraw {
    leaf: Leaf,
    scissor: IntRect,
    clip: Option<Rc<NativeClip>>,
}

impl PendingDraw {
    fn is_layer(&self) -> bool {
        matches!(self.leaf, Leaf::Image { is_layer: true, .. })
    }

    fn needs_parts(&self, composition: &GpuComposition) -> bool {
        let shape_bytes = match &self.leaf {
            Leaf::Shape(shape) => shape.coverage_bytes(),
            _ => 0,
        };
        let clip_bytes = self.clip.as_ref().map_or(0, |clip| clip.coverage_bytes());
        let budget = composition.list_budget();
        shape_bytes.saturating_add(clip_bytes) > budget.coverage_bytes
            || self
                .clip
                .as_ref()
                .is_some_and(|clip| !clip_mask_fits(clip, composition) || clip.data_texels() > budget.clip_data_texels)
    }

    fn coverage_bytes_in(&self, part: IntRect) -> (usize, usize) {
        let leaf = match &self.leaf {
            Leaf::Shape(ShapeDraw::FillCoverage { coverage, .. }) => Some(coverage.as_ref()),
            _ => None,
        };
        let clips = self
            .clip
            .iter()
            .flat_map(|clip| &clip.elements)
            .filter_map(|element| match &element.shape {
                NativeShape::Coverage(coverage) => Some(coverage.as_ref()),
                _ => None,
            });
        let bytes = |coverage: &compositor_renderer::Coverage| {
            let clip = coverage.clip();
            coverage
                .quads()
                .filter(|quad| {
                    quad.alpha_column.is_some()
                        && !part
                            .intersected(IntRect::new(
                                clip.x.saturating_add(i32::from(quad.x)),
                                clip.y.saturating_add(i32::from(quad.y)),
                                i32::from(quad.width),
                                i32::from(quad.height),
                            ))
                            .is_empty()
                })
                .map(|quad| usize::from(quad.width) * 4)
                .sum::<usize>()
        };
        (leaf.map_or(0, bytes), clips.map(bytes).fold(0, usize::saturating_add))
    }
}

pub struct CanvasPlayer {
    surface: Rc<PaintingSurface>,
    client: u64,
    canvas_id: u64,
    size: IntSize,
    pixels: CanvasPixels,
    /// A canvas that scripts read often reads back the pixels changed by each native batch. Changes in memory are uploaded before presentation.
    mirrors: bool,
    /// Simple draws go into memory where it holds every current pixel and no GPU draws are queued.
    draws_in_memory: bool,
    /// Reads since the last present that followed draws, and whether the canvas drew since its last read.
    reads_after_draws: u32,
    drew_since_read: bool,
    state: DrawState,
    saved: Vec<DrawState>,
    list: Rc<RefCell<CanvasDrawList>>,
    /// A copy of the texture, for a draw of the canvas onto itself.
    copy_of_itself: Option<Texture>,
    /// Image textures in another color space than that of the canvas, with their copies converted to it, which patterns
    /// draw, the most recently used last, see `pattern_copy_of()`.
    pattern_copies: RefCell<Vec<(Texture, Texture)>>,
    counters: CanvasCounters,
}

impl CanvasPlayer {
    pub fn new(
        composition: &GpuComposition,
        surface: Rc<PaintingSurface>,
        client: u64,
        canvas_id: u64,
        pixels: CanvasPixels,
        mirrors: bool,
    ) -> Self {
        let size = surface.size();
        let list = Rc::new(RefCell::new(CanvasDrawList {
            surface: surface.clone(),
            draws: Vec::new(),
            bounds: IntRect::default(),
            budget: ListBudget::default(),
            budget_clip: None,
            renders: 0,
            last_play: 0,
            layer_target: None,
        }));
        composition.add_canvas_draw_list(&list);
        Self {
            surface,
            client,
            canvas_id,
            size,
            pixels,
            mirrors,
            draws_in_memory: false,
            reads_after_draws: 0,
            drew_since_read: false,
            state: DrawState::new(size),
            saved: Vec::new(),
            list,
            copy_of_itself: None,
            pattern_copies: RefCell::new(Vec::new()),
            counters: CanvasCounters::default(),
        }
    }

    pub fn play(&mut self, composition: &Rc<GpuComposition>, painting: &Canvas2DPainting<'_>, tape: &[u8]) {
        let start = Instant::now();
        let work_before = composition.gpu_work_time();
        self.list.borrow_mut().last_play = PLAYS.with(|plays| {
            plays.set(plays.get() + 1);
            plays.get()
        });
        self.counters.texture_evictions += composition.keep_canvas_textures_within_budget(&self.surface);
        composition.ensure_canvas_texture(&self.surface, self.pixels);
        let mut command_count = 0;
        for_each_canvas_2d_command(tape, |command_type, payload| {
            command_count += 1;
            if self.apply_state(composition, command_type, payload) {
                return;
            }
            self.drew_since_read |= self.mirrors;
            let command = CanvasDraw {
                command_type,
                payload,
                bounds: bounds_of_draw(command_type, payload, &self.state, self.size, painting),
            };
            if let Err(reason) = self.play_native(composition, painting, &command) {
                match reason {
                    Reason::Geometry => self.counters.invalid_geometry_data += 1,
                    Reason::PathRefused => self.counters.path_coverage_allocation_failed += 1,
                    Reason::Filter => self.counters.filter_unavailable += 1,
                    Reason::Shadow => self.counters.shadow_unavailable += 1,
                    Reason::SourceCanvas | Reason::Video => {}
                }
            }
        });
        // The draws that wait render when something needs the pixels: a present, a read, another canvas that draws this
        // one, the next paint of a page, or a full list. So the batches of a frame share their render.
        if self.mirrors {
            self.render_pending(composition);
        }
        // A batch of the most commands that WebContent sends at once is followed by more draws, which would make the
        // read back stale before anything reads it.
        if self.mirrors && command_count < MAX_PENDING_COMMANDS {
            composition.start_canvas_read_back(&self.surface);
        }
        self.counters.renders += std::mem::take(&mut self.list.borrow_mut().renders);
        let work = composition.gpu_work_time().saturating_sub(work_before);
        self.counters.playing += start.elapsed().saturating_sub(work);
        composition.count_canvas(&std::mem::take(&mut self.counters));
        composition.submit_piled_up_work();
    }

    pub fn presented(&mut self) {
        if self.draws_in_memory && self.reads_after_draws < READ_BACKS_PER_FRAME {
            self.draws_in_memory = false;
        }
        self.reads_after_draws = 0;
    }

    fn apply_state(
        &mut self,
        composition: &Rc<GpuComposition>,
        command_type: DisplayListCommandType,
        payload: &[u8],
    ) -> bool {
        match command_type {
            DisplayListCommandType::Canvas2DSetTransform => {
                self.state.matrix = read_command::<Canvas2DSetTransform>(payload).transform;
            }
            DisplayListCommandType::Canvas2DSave => self.saved.push(self.state.clone()),
            DisplayListCommandType::Canvas2DRestore => {
                if let Some(restored) = self.saved.pop() {
                    self.state = restored;
                }
            }
            DisplayListCommandType::Canvas2DReset => {
                self.saved.clear();
                self.state = DrawState::new(self.size);
            }
            DisplayListCommandType::Canvas2DClipPath => {
                let clip = read_command::<Canvas2DClipPath>(payload);
                clip_to(&mut self.state, &clip, payload, composition);
            }
            _ => return false,
        }
        true
    }

    fn play_native(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Result<(), Reason> {
        // A clear of the canvas and putImageData() ignore the clip.
        if !matches!(
            command.command_type,
            DisplayListCommandType::Canvas2DClearCanvas
                | DisplayListCommandType::Canvas2DPutImageFrame
                | DisplayListCommandType::Canvas2DPutPixels
        ) && self.state.scissor.is_empty()
        {
            return Ok(());
        }
        if let Some(kind) = self.draw_in_memory(composition, painting, command) {
            self.counters.native[kind as usize] += 1;
            return Ok(());
        }
        let kind = match compositing_of(command.command_type, command.payload) {
            Some(compositing) if compositing.has_filter => {
                match self.text_in_filtered_color(composition, painting, command, &compositing)? {
                    Some(kind) => kind,
                    None => self.draw_through_layer(composition, painting, command, &compositing)?,
                }
            }
            Some(compositing)
                if compositing.has_shadow && shadow_fallback(command.command_type, command.payload).is_some() =>
            {
                self.draw_through_layer(composition, painting, command, &compositing)?
            }
            Some(compositing) if changes_pixels_outside_shape(compositing.compositing_and_blending_operator) => {
                self.draw_through_layer(composition, painting, command, &compositing)?
            }
            // A shadow that the direct draws do not make, as that of glyphs in color, goes through a layer.
            Some(compositing) if compositing.has_shadow => {
                match self.native_leaves(composition, painting, command, None) {
                    Err(Reason::Shadow) => self.draw_through_layer(composition, painting, command, &compositing)?,
                    other => other?,
                }
            }
            _ => self.native_leaves(composition, painting, command, None)?,
        };
        self.counters.native[kind as usize] += 1;
        Ok(())
    }

    /// A filter that only changes colors and leaves transparent pixels so can apply to the color of a single run.
    fn text_in_filtered_color(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        compositing: &Canvas2DCompositing,
    ) -> Result<Option<NativeKind>, Reason> {
        if command.command_type != DisplayListCommandType::Canvas2DDrawGlyphRuns
            || compositing.has_shadow
            || changes_pixels_outside_shape(compositing.compositing_and_blending_operator)
        {
            return Ok(None);
        }
        let mut draw = read_command::<Canvas2DDrawGlyphRuns>(command.payload);
        // The runs of a text of several fonts go into one layer, which the filter then composites.
        let mut runs = text_runs(&draw, command.payload).filter(|(_, glyphs)| !glyphs.is_empty());
        let has_one_outline_font = runs.next().is_some_and(|(run, _)| {
            runs.next().is_none() && !composition.has_color_glyphs(&self.glyph_request(run.font_id.0))
        });
        if draw.paint.kind != Canvas2DPaintKind::Color || !has_one_outline_font {
            return Ok(None);
        }
        let Ok(filter) = self.filter_graph(composition, painting, command.payload, compositing, 1.0) else {
            return Ok(None);
        };
        let color = color_with_alpha(draw.paint.color, compositing.global_alpha);
        let Some(filtered) = filtered_color(&filter.graph.graph(), color) else {
            return Ok(None);
        };
        draw.paint.color = filtered;
        draw.compositing.global_alpha = 1.0;
        draw.compositing.has_filter = false;
        let mut payload = command.payload.to_vec();
        // SAFETY: The copy holds at least one command, as `read_command()` checked, and the command is `Copy`.
        unsafe { std::ptr::write_unaligned(payload.as_mut_ptr().cast::<Canvas2DDrawGlyphRuns>(), draw) };
        let inner = CanvasDraw {
            payload: &payload,
            ..*command
        };
        self.native_leaves(composition, painting, &inner, None).map(Some)
    }

    /// Effects can cover pixels outside the shape, where its operator changes those pixels inside the clip.
    fn draw_through_layer(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        compositing: &Canvas2DCompositing,
    ) -> Result<NativeKind, Reason> {
        if compositing.has_shadow && shadow_node(compositing, !compositing.has_filter).is_err() {
            self.counters.shadow_invalid_data += 1;
            let mut without = *compositing;
            without.has_shadow = false;
            if without.has_filter || changes_pixels_outside_shape(without.compositing_and_blending_operator) {
                return self.draw_through_layer(composition, painting, command, &without);
            }
            return self.native_leaves_without_shadow(composition, painting, command);
        }
        let filter = if compositing.has_filter {
            let Ok(filter) = self.filter_graph(composition, painting, command.payload, compositing, 1.0) else {
                return self.draw_filter_parts(composition, painting, command, compositing);
            };
            Some(filter)
        } else {
            None
        };
        let first = self.draw_effect_layer(composition, painting, command, compositing, filter);
        if !compositing.has_filter && first == Err(Reason::Shadow) {
            return self.draw_shadow_parts(composition, painting, command, compositing);
        }
        if compositing.has_filter && matches!(first, Err(Reason::Filter | Reason::Geometry)) {
            if !compositing.has_shadow {
                for level in 1..=6 {
                    let scale = 1.0 / (1 << level) as f32;
                    let Ok(filter) = self.filter_graph(composition, painting, command.payload, compositing, scale)
                    else {
                        break;
                    };
                    let result = self.draw_effect_layer(composition, painting, command, compositing, Some(filter));
                    if !matches!(result, Err(Reason::Filter | Reason::Geometry)) {
                        return result;
                    }
                }
            }
            return self.draw_filter_parts(composition, painting, command, compositing);
        }
        first
    }

    fn draw_filter_parts(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        compositing: &Canvas2DCompositing,
    ) -> Result<NativeKind, Reason> {
        let output = self.state.scissor.intersected(rect_of_size(self.size));
        let shadow = compositing
            .has_shadow
            .then(|| shadow_node(compositing, false))
            .transpose()?
            .map(|(node, _)| node);
        let blend_mode = native_blend_mode(compositing.compositing_and_blending_operator);
        let step = (composition.max_texture_side() as i32 / 4).min(1024);
        let mut ready = Vec::new();
        for y in (output.y..output.bottom()).step_by(step as usize) {
            for x in (output.x..output.right()).step_by(step as usize) {
                let part = IntRect::new(x, y, step.min(output.right() - x), step.min(output.bottom() - y));
                let sources = shadow
                    .map(|node| (rect_of_edges(shadow_source_edges(part, node)), LayerGraph::Shadow(node)))
                    .into_iter()
                    .chain(std::iter::once((part, LayerGraph::Layer)));
                for (region, graph) in sources {
                    if region.is_empty() {
                        continue;
                    }
                    let graph_in = |player: &Self, resolution| {
                        player.filter_graph(composition, painting, command.payload, compositing, resolution)
                    };
                    match self.filtered_canvas_part(composition, painting, command, region, graph_in) {
                        Ok(Some(layer)) => ready.push((layer, region, part, graph)),
                        Ok(None) => self.counters.filter_allocation_failed += 1,
                        Err(Reason::Filter) => self.counters.filter_invalid_data += 1,
                        Err(reason) => {
                            spare_effect_parts(composition, ready);
                            return Err(reason);
                        }
                    }
                }
            }
        }
        for (layer, region, scissor, graph) in ready {
            self.push(
                composition,
                PendingDraw {
                    leaf: Leaf::Filtered {
                        layer,
                        region,
                        texels: IntRect::new(0, 0, region.width, region.height),
                        graph,
                        blend_mode,
                        spares_layer: true,
                    },
                    scissor,
                    clip: self.state.clip.clone(),
                },
                scissor,
            );
        }
        self.counters.through_layers += 1;
        Ok(if shadow.is_some() {
            NativeKind::WithShadow
        } else {
            draw_kind_of(command.command_type)
        })
    }

    fn filtered_canvas_part(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        output: IntRect,
        graph_in: impl Fn(&Self, f32) -> Result<CanvasFilter, Reason>,
    ) -> Result<Option<Texture>, Reason> {
        let mut translated = false;
        for level in 0..=16 {
            let resolution = 1.0 / (1 << level) as f32;
            let Ok(filter) = graph_in(self, resolution) else {
                continue;
            };
            translated = true;
            let result = filter.space.map_or(output, |space| {
                device_rect(
                    map_rect(space.from_canvas, rect_edges(output).map(|edge| edge as f32)),
                    2.0,
                )
            });
            if !canvas_layer_fits(composition, result) {
                continue;
            }
            let matrix = filter.space.map_or(self.state.matrix, |space| space.raster);
            let saved = std::mem::replace(&mut self.state.matrix, matrix);
            let content = self.unclipped_bounds(command, painting);
            let needed = filter
                .graph
                .skia_source_rect(rect_edges(result))
                .and_then(|needed| intersection_of_edges(needed, rect_edges(content)))
                .map_or(IntRect::default(), rect_of_edges);
            let source = if canvas_layer_fits(composition, needed) {
                self.draw_into_layer(composition, painting, command, needed, result, [0.0; 2])
            } else {
                Ok(None)
            };
            self.state.matrix = saved;
            let (source, source_rect, _) = match source {
                Ok(Some(source)) => source,
                Ok(None) => continue,
                Err(reason) => return Err(reason),
            };
            let Ok(filtered) = self.filter_layer_texture(composition, source, source_rect, result, &filter.graph)
            else {
                continue;
            };
            let Some(space) = filter.space else {
                return Ok(Some(filtered));
            };
            if let Ok(placed) = self.place_filtered_part(composition, filtered, result, space.to_canvas, output) {
                return Ok(Some(placed));
            }
        }
        if translated { Ok(None) } else { Err(Reason::Filter) }
    }

    fn place_filtered_part(
        &self,
        composition: &GpuComposition,
        filtered: Texture,
        result: IntRect,
        to_canvas: AffineTransform,
        output: IntRect,
    ) -> Result<Texture, Reason> {
        let canvas = composition.take_canvas_layer_texture(IntSize {
            width: output.width,
            height: output.height,
        });
        if let Some(canvas) = &canvas {
            let to_part = AffineTransform::new(1.0, 0.0, 0.0, 1.0, -(output.x as f32), -(output.y as f32));
            composition.render(
                canvas,
                &[
                    Draw::Clear(GpuColor::default()),
                    Draw::DrawTexture {
                        texture: &filtered,
                        source: Rect::new(0.0, 0.0, result.width as f32, result.height as f32),
                        destination: shape_draws::to_gpu_float_rect(result),
                        transform: transform_of(multiply(to_part, to_canvas)),
                        filter: Filter::Bilinear,
                        opacity: 1.0,
                        blend_mode: BlendMode::SourceOver,
                        opaque: false,
                    },
                ],
            );
        }
        composition.spare_texture(filtered);
        canvas.ok_or(Reason::Filter)
    }

    fn draw_effect_layer(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        compositing: &Canvas2DCompositing,
        filter: Option<CanvasFilter>,
    ) -> Result<NativeKind, Reason> {
        let blend_mode = native_blend_mode(compositing.compositing_and_blending_operator);
        let (shadow, fraction) = if compositing.has_shadow {
            let (node, fraction) = shadow_node(compositing, filter.is_none())?;
            (Some(node), fraction)
        } else {
            (None, [0.0, 0.0])
        };
        let moves_by_fraction = fraction != [0.0, 0.0];
        if filter.is_none() && shadow.is_none() {
            return self.draw_through_clip_layer(composition, painting, command, blend_mode, None);
        }
        let reason = if filter.is_some() {
            Reason::Filter
        } else {
            Reason::Shadow
        };
        let output = self.state.scissor.intersected(rect_of_size(self.size));
        if output.is_empty() {
            return Ok(if shadow.is_some() {
                NativeKind::WithShadow
            } else {
                draw_kind_of(command.command_type)
            });
        }
        let edges = rect_edges;
        let shadow_source = shadow.map(|node| shadow_source_edges(output, node));
        let filtered_region = match (filter.is_some(), shadow_source) {
            (true, Some(source)) => union_of_edges(edges(output), source),
            (true, None) => edges(output),
            (false, Some(source)) => source,
            (false, None) => {
                unreachable!("a draw through a layer of its own has a filter or a shadow")
            }
        };
        let filter_space = filter.as_ref().and_then(|filter| filter.space);
        let mut canvas_region = rect_of_edges(filtered_region);
        let max_side = composition.max_texture_side() as i32;
        let fits = |rect: IntRect| rect.width <= max_side && rect.height <= max_side;
        if let Some(filter) = filter.as_ref()
            && shadow.is_some()
            && !fits(canvas_region)
            && !filter.graph.draws_without_source()
        {
            let (x, y) = filter.graph.largest_reach();
            let reach = |a: f32, b: f32| (f64::from(a).abs() * x as f64 + f64::from(b).abs() * y as f64).ceil() as i64;
            let (x, y) = if let Some(space) = filter_space {
                let m = space.to_canvas;
                (reach(m.a(), m.c()) + 2, reach(m.b(), m.d()) + 2)
            } else {
                (x, y)
            };
            let [left, top, right, bottom] = edges(self.unclipped_bounds(command, painting));
            let content = [left - x, top - y, right + x, bottom + y];
            canvas_region = intersection_of_edges(filtered_region, content)
                .map_or_else(|| IntRect::new(output.x, output.y, 1, 1), rect_of_edges);
        }
        let (matrix, filtered_region) = match filter_space {
            Some(space) => {
                let matrix = space.raster;
                let to_space = space.from_canvas;
                let rect = [
                    canvas_region.x,
                    canvas_region.y,
                    canvas_region.right(),
                    canvas_region.bottom(),
                ]
                .map(|edge| edge as f32);
                (matrix, device_rect(map_rect(to_space, rect), 2.0))
            }
            None => (self.state.matrix, canvas_region),
        };
        let draw_region = match &filter {
            Some(filter) => filter.graph.skia_source_rect(edges(filtered_region)),
            None => Some(edges(filtered_region)),
        };
        let saved_matrix = std::mem::replace(&mut self.state.matrix, matrix);
        let content = self.unclipped_bounds(command, painting);
        self.state.matrix = saved_matrix;
        let content = if moves_by_fraction {
            IntRect::new(
                content.x,
                content.y,
                content.width.saturating_add(1),
                content.height.saturating_add(1),
            )
        } else {
            content
        };
        let region = draw_region
            .and_then(|draw_region| intersection_of_edges(draw_region, edges(content)))
            .map_or(IntRect::default(), rect_of_edges);
        if !canvas_layer_fits(composition, region)
            || (filter.is_some()
                && (shadow.is_some() || filter_space.is_some())
                && !canvas_layer_fits(composition, filtered_region))
            || (filter_space.is_some() && shadow.is_some() && !canvas_layer_fits(composition, canvas_region))
        {
            return Err(reason);
        }
        let saved_matrix = std::mem::replace(&mut self.state.matrix, matrix);
        let source = self.draw_into_layer(composition, painting, command, region, filtered_region, fraction);
        self.state.matrix = saved_matrix;
        let (layer, region, kind) = source?.ok_or(reason)?;
        let whole_layer = IntRect::new(0, 0, region.width, region.height);
        let (scissor, clip) = (self.state.scissor, self.state.clip.clone());
        let composite =
            |layer: Texture, texels: IntRect, region: IntRect, graph: LayerGraph, spares_layer: bool| PendingDraw {
                leaf: Leaf::Filtered {
                    layer,
                    texels,
                    region,
                    graph,
                    blend_mode,
                    spares_layer,
                },
                scissor,
                clip: clip.clone(),
            };
        if let (None, Some(node)) = (&filter, shadow)
            && changes_pixels_outside_shape(compositing.compositing_and_blending_operator)
        {
            let draw = composite(layer, whole_layer, region, LayerGraph::Shadow(node), true);
            return self
                .draw_through_clip_layer(composition, painting, command, blend_mode, Some(draw))
                .map(|_| NativeKind::WithShadow);
        }
        self.counters.through_layers += 1;
        if let Some(CanvasFilter {
            graph,
            space: Some(space),
        }) = filter
        {
            let filtered = self.filter_layer_texture(composition, layer, region, filtered_region, &graph)?;
            let texels = Rect::new(0.0, 0.0, filtered_region.width as f32, filtered_region.height as f32);
            let destination = shape_draws::to_gpu_float_rect(filtered_region);
            let transform = transform_of(space.to_canvas);
            if let Some(node) = shadow {
                let canvas_layer =
                    self.place_filtered_part(composition, filtered, filtered_region, space.to_canvas, canvas_region)?;
                let texels = IntRect::new(0, 0, canvas_region.width, canvas_region.height);
                let draw = composite(
                    canvas_layer.clone(),
                    texels,
                    canvas_region,
                    LayerGraph::Shadow(node),
                    false,
                );
                self.push(composition, draw, output);
                let draw = composite(canvas_layer, texels, canvas_region, LayerGraph::Layer, true);
                self.push(composition, draw, output);
                return Ok(NativeKind::WithShadow);
            }
            self.push(
                composition,
                PendingDraw {
                    leaf: Leaf::Image {
                        texture: filtered,
                        source: texels,
                        destination,
                        transform,
                        filter: Filter::Bilinear,
                        constraint: SourceConstraint::Strict,
                        opacity: 1.0,
                        blend_mode,
                        is_layer: true,
                    },
                    scissor,
                    clip,
                },
                output,
            );
            return Ok(kind);
        }
        match (filter.map(|filter| filter.graph), shadow) {
            (Some(graph), None) => {
                let draw = composite(layer, whole_layer, region, LayerGraph::Filter(graph), true);
                self.push(composition, draw, output);
                Ok(kind)
            }
            (None, Some(node)) => {
                let draw = composite(layer, whole_layer, region, LayerGraph::Shadow(node), true);
                self.push(composition, draw, output);
                self.native_leaves_without_shadow(composition, painting, command)?;
                Ok(NativeKind::WithShadow)
            }
            (Some(graph), Some(node)) => {
                let filtered = self.filter_layer_texture(composition, layer, region, filtered_region, &graph)?;
                let texels = IntRect::new(0, 0, filtered_region.width, filtered_region.height);
                let draw = composite(
                    filtered.clone(),
                    texels,
                    filtered_region,
                    LayerGraph::Shadow(node),
                    false,
                );
                self.push(composition, draw, output);
                let draw = composite(filtered, texels, filtered_region, LayerGraph::Layer, true);
                self.push(composition, draw, output);
                Ok(NativeKind::WithShadow)
            }
            (None, None) => {
                unreachable!("a draw through a layer of its own has a filter or a shadow")
            }
        }
    }

    fn draw_shadow_parts(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        compositing: &Canvas2DCompositing,
    ) -> Result<NativeKind, Reason> {
        let (shadow, fraction) = shadow_node(compositing, true)?;
        let output = self.state.scissor.intersected(rect_of_size(self.size));
        let content = self.unclipped_bounds(command, painting);
        let mut source_edges = rect_edges(content);
        if fraction != [0.0, 0.0] {
            source_edges[2] += 1;
            source_edges[3] += 1;
        }
        let mut remaining = vec![output];
        let mut ready = Vec::new();
        let blend_mode = native_blend_mode(compositing.compositing_and_blending_operator);
        let needs_transparent = changes_pixels_outside_shape(compositing.compositing_and_blending_operator);
        let filter = OwnedGraph::of_node(shadow);
        let mut shadow_parts = 0;
        while let Some(part) = remaining.pop() {
            let main = content.intersected(part);
            let shadow_source = match intersection_of_edges(shadow_source_edges(part, shadow), source_edges) {
                Some(edges) => Some(rect_of_edges(edges)),
                None if needs_transparent => Some(IntRect::default()),
                None => None,
            };
            let source = shadow_source.unwrap_or_default();
            let split = split_rect(part);
            if canvas_layer_fits(composition, main) && (canvas_layer_fits(composition, source) || split.is_none()) {
                let staged = if let Some(source) = shadow_source {
                    if split.is_none() {
                        self.filtered_canvas_part(composition, painting, command, part, |player, resolution| {
                            Ok(scaled_shadow_filter(shadow, fraction, player.state.matrix, resolution))
                        })
                    } else {
                        self.draw_into_layer(composition, painting, command, source, part, fraction)
                            .map(|source| {
                                let (texture, region, _) = source?;
                                self.filter_layer_texture(composition, texture, region, part, &filter)
                                    .ok()
                            })
                    }
                } else {
                    Ok(None)
                };
                match staged {
                    Ok(shadow_layer) if shadow_source.is_none() || shadow_layer.is_some() => {
                        match self.draw_into_layer(composition, painting, command, main, part, [0.0; 2]) {
                            Ok(Some((layer, region, _))) => {
                                if let Some(texture) = shadow_layer {
                                    ready.push((texture, part, part, LayerGraph::Layer));
                                    shadow_parts += 1;
                                }
                                ready.push((layer, region, part, LayerGraph::Layer));
                                continue;
                            }
                            result => {
                                if let Some(layer) = shadow_layer {
                                    composition.spare_texture(layer);
                                }
                                if let Err(reason) = result {
                                    spare_effect_parts(composition, ready);
                                    return Err(reason);
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(reason) => {
                        spare_effect_parts(composition, ready);
                        return Err(reason);
                    }
                }
            }
            if let Some((first, second)) = split {
                remaining.extend([second, first]);
            } else {
                self.counters.shadow_allocation_failed += 1;
            }
        }
        self.counters.shadow_parts += shadow_parts;
        for (layer, region, part, graph) in ready {
            let draw = PendingDraw {
                leaf: Leaf::Filtered {
                    layer,
                    texels: IntRect::new(0, 0, region.width, region.height),
                    region,
                    graph,
                    blend_mode,
                    spares_layer: true,
                },
                scissor: part,
                clip: self.state.clip.clone(),
            };
            self.push(composition, draw, part);
        }
        self.counters.through_layers += 1;
        Ok(NativeKind::WithShadow)
    }

    fn layer_part(&self, region: IntRect) -> compositor_renderer::TargetPart {
        compositor_renderer::TargetPart {
            x: region.x,
            y: region.y,
            width: self.size.width as u32,
            height: self.size.height as u32,
        }
    }

    fn filter_layer_texture(
        &self,
        composition: &GpuComposition,
        source: Texture,
        source_rect: IntRect,
        result_rect: IntRect,
        graph: &OwnedGraph,
    ) -> Result<Texture, Reason> {
        let Some(filtered) = composition.take_canvas_layer_texture(IntSize {
            width: result_rect.width,
            height: result_rect.height,
        }) else {
            composition.spare_texture(source);
            return Err(Reason::Filter);
        };
        let limit = composition.max_texture_side() as i32;
        let whole = rect_of_size(self.size).united(result_rect);
        let (part, origin, scissor) = if whole.width <= limit && whole.height <= limit {
            (
                self.layer_part(result_rect),
                [0, 0],
                shape_draws::to_gpu_int_rect(result_rect),
            )
        } else {
            (
                compositor_renderer::TargetPart {
                    x: 0,
                    y: 0,
                    width: filtered.width(),
                    height: filtered.height(),
                },
                [result_rect.x, result_rect.y],
                GpuIntRect::new(0, 0, result_rect.width, result_rect.height),
            )
        };
        let graph = if origin == [0, 0] {
            graph.graph()
        } else {
            graph.graph_in_part(origin[0], origin[1])
        };
        let layer = FilteredTexture {
            texture: &source,
            source: GpuIntRect::new(0, 0, source_rect.width, source_rect.height),
            x: source_rect.x.saturating_sub(origin[0]),
            y: source_rect.y.saturating_sub(origin[1]),
            graph: &graph,
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
        };
        let drops = composition.render_part_status(
            &filtered,
            part,
            &[
                Draw::SetScissor(Some(scissor)),
                Draw::Clear(GpuColor::default()),
                Draw::DrawFiltered(&layer),
            ],
        );
        composition.spare_texture(source);
        if drops == 0 {
            Ok(filtered)
        } else {
            composition.spare_texture(filtered);
            Err(Reason::Filter)
        }
    }

    fn draw_into_layer(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        region: IntRect,
        output: IntRect,
        shift: [f32; 2],
    ) -> Result<Option<(Texture, IntRect, NativeKind)>, Reason> {
        let alone = payload_with_compositing(command.command_type, command.payload, |alone| {
            alone.has_filter = false;
            alone.has_shadow = false;
            alone.compositing_and_blending_operator = CompositingAndBlendingOperator::SourceOver;
        })
        .ok_or(Reason::Geometry)?;
        self.render_pending(composition);
        let empty = region.is_empty();
        let region = if empty {
            IntRect::new(output.x, output.y, 1, 1)
        } else {
            region
        };
        let size = IntSize {
            width: region.width,
            height: region.height,
        };
        let Some(layer) = composition.take_canvas_layer_texture(size) else {
            return Ok(None);
        };
        composition.render(&layer, &[Draw::SetScissor(None), Draw::Clear(GpuColor::default())]);
        // An unavailable source leaves the destination intact, including for operators that read transparent pixels.
        if empty
            && !matches!(
                command.command_type,
                DisplayListCommandType::Canvas2DDrawCanvas | DisplayListCommandType::Canvas2DDrawVideoFrame
            )
        {
            return Ok(Some((layer, region, draw_kind_of(command.command_type))));
        }
        let layer_state = DrawState {
            matrix: multiply(
                AffineTransform::new(
                    1.0,
                    0.0,
                    0.0,
                    1.0,
                    shift[0] - region.x as f32,
                    shift[1] - region.y as f32,
                ),
                self.state.matrix,
            ),
            scissor: if empty { IntRect::default() } else { rect_of_size(size) },
            clip: None,
            has_shapes: false,
        };
        let saved_state = std::mem::replace(&mut self.state, layer_state);
        let saved_size = std::mem::replace(&mut self.size, size);
        self.list.borrow_mut().layer_target = Some(layer.clone());
        let bounds = bounds_of_draw(command.command_type, &alone, &self.state, self.size, painting);
        let inner = CanvasDraw {
            payload: &alone,
            bounds,
            ..*command
        };
        let drawn = self.native_leaves(composition, painting, &inner, None);
        match drawn {
            Ok(_) => self.render_pending(composition),
            Err(_) => self.drop_pending(composition),
        }
        self.list.borrow_mut().layer_target = None;
        self.state = saved_state;
        self.size = saved_size;
        match drawn {
            Ok(kind) => Ok(Some((layer, region, kind))),
            Err(reason) => {
                composition.spare_texture(layer);
                Err(reason)
            }
        }
    }

    /// Drops the draws that wait, as for a draw into a layer that failed: nothing of the draw goes anywhere.
    fn drop_pending(&mut self, composition: &Rc<GpuComposition>) {
        let dropped = std::mem::take(&mut self.list.borrow_mut().draws);
        for draw in dropped {
            if let Leaf::Image {
                texture,
                is_layer: true,
                ..
            } = draw.leaf
            {
                composition.spare_texture(texture);
            }
        }
        let mut list = self.list.borrow_mut();
        list.bounds = IntRect::default();
        list.budget = ListBudget::default();
        list.budget_clip = None;
    }

    fn draw_through_clip_layer(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        blend_mode: BlendMode,
        shadow: Option<PendingDraw>,
    ) -> Result<NativeKind, Reason> {
        let region = command
            .bounds
            .intersected(self.state.scissor)
            .intersected(rect_of_size(self.size));
        let alone = payload_with_compositing(command.command_type, command.payload, |alone| {
            alone.has_filter = false;
            alone.has_shadow = false;
            alone.compositing_and_blending_operator = CompositingAndBlendingOperator::SourceOver;
        })
        .ok_or(Reason::Geometry)?;
        let inner_bounds = bounds_of_draw(command.command_type, &alone, &self.state, self.size, painting);
        let inner = CanvasDraw {
            payload: &alone,
            bounds: inner_bounds,
            ..*command
        };
        if region.is_empty() {
            return Ok(draw_kind_of(command.command_type));
        }
        self.render_pending(composition);
        let whole = rect_of_size(self.size);
        let layer = canvas_layer_fits(composition, whole)
            .then(|| composition.take_canvas_layer_texture(self.size))
            .flatten();
        let Some(layer) = layer else {
            let mut remaining = vec![region];
            let mut ready = Vec::new();
            let mut kind = draw_kind_of(command.command_type);
            while let Some(part) = remaining.pop() {
                let content = part.intersected(inner_bounds);
                if canvas_layer_fits(composition, content) {
                    match self.draw_into_layer(composition, painting, command, content, part, [0.0; 2]) {
                        Ok(Some((layer, origin, drawn))) => {
                            ready.push((layer, origin, part, LayerGraph::Layer));
                            kind = drawn;
                            continue;
                        }
                        Ok(None) => {}
                        Err(reason) => {
                            spare_effect_parts(composition, ready);
                            return Err(reason);
                        }
                    }
                }
                if let Some((first, second)) = split_rect(part) {
                    remaining.extend([second, first]);
                } else {
                    self.counters.clip_layer_allocation_failed += 1;
                }
            }
            if let Some(shadow) = shadow {
                self.push(composition, shadow, region);
            }
            for (layer, origin, scissor, graph) in ready {
                self.push(
                    composition,
                    PendingDraw {
                        leaf: Leaf::Filtered {
                            layer,
                            texels: IntRect::new(0, 0, origin.width, origin.height),
                            region: origin,
                            graph,
                            blend_mode,
                            spares_layer: true,
                        },
                        scissor,
                        clip: self.state.clip.clone(),
                    },
                    scissor,
                );
            }
            self.counters.through_layers += 1;
            return Ok(kind);
        };
        composition.render(
            &layer,
            &[
                Draw::SetScissor(Some(shape_draws::to_gpu_int_rect(region))),
                Draw::Clear(GpuColor::default()),
            ],
        );
        self.list.borrow_mut().layer_target = Some(layer.clone());
        let clip = self.state.clip.clone();
        // The coverage of the clip applies when a layer of shapes composites.
        if matches!(
            command.command_type,
            DisplayListCommandType::Canvas2DFillPath | DisplayListCommandType::Canvas2DStrokePath
        ) {
            self.state.clip = None;
        }
        let drawn = self.native_leaves(composition, painting, &inner, Some(blend_mode));
        self.state.clip = clip;
        match drawn {
            Ok(_) => self.render_pending(composition),
            Err(_) => self.drop_pending(composition),
        }
        self.list.borrow_mut().layer_target = None;
        let kind = match drawn {
            Ok(kind) => kind,
            Err(reason) => {
                composition.spare_texture(layer);
                return Err(reason);
            }
        };
        if let Some(shadow) = shadow {
            self.push(composition, shadow, region);
        }
        let draw = PendingDraw {
            leaf: Leaf::Filtered {
                layer,
                texels: region,
                region,
                graph: LayerGraph::Layer,
                blend_mode,
                spares_layer: true,
            },
            scissor: self.state.scissor,
            clip: self.state.clip.clone(),
        };
        self.push(composition, draw, region);
        self.counters.through_layers += 1;
        Ok(kind)
    }

    fn unclipped_bounds(&self, command: &CanvasDraw<'_>, painting: &Canvas2DPainting<'_>) -> IntRect {
        // The bounds of the draw moved by a margin into a large canvas without clip, and moved back.
        const MARGIN: i32 = 1 << 20;
        let alone = payload_with_compositing(command.command_type, command.payload, |alone| {
            alone.has_filter = false;
            alone.has_shadow = false;
            alone.compositing_and_blending_operator = CompositingAndBlendingOperator::SourceOver;
        });
        let payload = alone.as_deref().unwrap_or(command.payload);
        let size = IntSize {
            width: self.size.width.saturating_add(2 * MARGIN),
            height: self.size.height.saturating_add(2 * MARGIN),
        };
        let moved = DrawState {
            matrix: multiply(
                AffineTransform::new(1.0, 0.0, 0.0, 1.0, MARGIN as f32, MARGIN as f32),
                self.state.matrix,
            ),
            scissor: rect_of_size(size),
            clip: None,
            has_shapes: false,
        };
        let bounds = bounds_of_draw(command.command_type, payload, &moved, size, painting);
        let reads_self = command.command_type == DisplayListCommandType::Canvas2DDrawCanvas
            && read_command::<Canvas2DDrawCanvas>(payload).source_canvas_id.0 == self.canvas_id;
        if reads_self
            || bounds.x <= 0
            || bounds.y <= 0
            || bounds.right() >= size.width
            || bounds.bottom() >= size.height
        {
            // The draw reaches too far to say.
            return IntRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2);
        }
        IntRect::new(bounds.x - MARGIN, bounds.y - MARGIN, bounds.width, bounds.height)
    }

    fn native_leaves_without_shadow(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Result<NativeKind, Reason> {
        let without_shadow = payload_with_compositing(command.command_type, command.payload, |without| {
            without.has_shadow = false;
        })
        .ok_or(Reason::Geometry)?;
        let inner = CanvasDraw {
            payload: &without_shadow,
            ..*command
        };
        self.native_leaves(composition, painting, &inner, None)
    }

    fn filter_graph(
        &self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        payload: &[u8],
        compositing: &Canvas2DCompositing,
        resolution: f32,
    ) -> Result<CanvasFilter, Reason> {
        let filter = GfxFilter::deserialize(span_bytes(payload, compositing.filter)).ok_or(Reason::Filter)?;
        let image = |frame_id: u64| self.sampled_image_texture(composition, painting, frame_id, false).ok();
        let graph = |mut space: FilterSpace| {
            space.scale_x *= resolution;
            space.scale_y *= resolution;
            space.translate_x *= resolution;
            space.translate_y *= resolution;
            filter_graphs::graph_of_sampled(&filter, space, None, &image)
                .map(|graph| graph.limit_blurs_to(compositor_renderer::MAX_FILTER_SIGMA * resolution))
        };
        let matrix = self.state.matrix;
        let (graph, layer) = if compositing.filter_in_bitmap_space {
            (graph(FilterSpace::PIXELS), None)
        } else if is_scale_translate(matrix) && matrix.a() > 0.0 && matrix.d() > 0.0 {
            (
                graph(FilterSpace {
                    scale_x: matrix.a(),
                    scale_y: matrix.d(),
                    translate_x: matrix.e(),
                    translate_y: matrix.f(),
                    ..FilterSpace::PIXELS
                }),
                None,
            )
        } else if let Some(graph) = graph(FilterSpace::PIXELS).filter(OwnedGraph::is_pointwise) {
            (Some(graph), None)
        } else if let Some(space) = LayerSpace::of(&matrix_4x4(matrix)) {
            (graph(space.filter_space()), Some(space))
        } else {
            (graph(FilterSpace::PIXELS), None)
        };
        let graph = graph.ok_or(Reason::Filter)?;
        let scale = AffineTransform::identity().scaled(resolution, resolution);
        let unscale = AffineTransform::identity().scaled(1.0 / resolution, 1.0 / resolution);
        let space = match layer {
            Some(layer) => {
                let scales = layer.filter_space();
                let raster = scale.scaled(scales.scale_x, scales.scale_y);
                Some(CanvasFilterSpace {
                    raster,
                    to_canvas: multiply(
                        AffineTransform {
                            values: layer.to_parent,
                        },
                        unscale,
                    ),
                    from_canvas: multiply(scale, AffineTransform { values: layer.to_space }),
                })
            }
            None if resolution != 1.0 => Some(CanvasFilterSpace {
                raster: multiply(scale, matrix),
                to_canvas: unscale,
                from_canvas: scale,
            }),
            None => None,
        };
        Ok(CanvasFilter { graph, space })
    }

    fn native_leaves(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        layer_operator: Option<BlendMode>,
    ) -> Result<NativeKind, Reason> {
        let payload = command.payload;
        match command.command_type {
            DisplayListCommandType::Canvas2DClearRect => {
                let clear = read_command::<Canvas2DClearRect>(payload);
                let rect = clear.rect;
                let rect = sorted_rect(rect.x, rect.y, rect.right(), rect.bottom());
                let mut shapes = Shapes::default();
                self.with_shape_context(composition, self.state.matrix, |context| {
                    shape_draws::fill_rect(
                        context,
                        rect,
                        &Fill::Color(clear.color),
                        BlendMode::Source,
                        false,
                        &mut shapes,
                    )
                })
                .map_err(Reason::of_leaf_fallback)?;
                self.push_shapes(composition, shapes, command.bounds);
                Ok(NativeKind::ClearRect)
            }
            DisplayListCommandType::Canvas2DClearCanvas => {
                let clear = read_command::<Canvas2DClearCanvas>(payload);
                let whole = rect_of_size(self.size);
                self.push(
                    composition,
                    PendingDraw {
                        leaf: Leaf::Clear(GpuColor::from_argb(clear.color.0)),
                        scissor: whole,
                        clip: None,
                    },
                    whole,
                );
                Ok(NativeKind::ClearCanvas)
            }
            DisplayListCommandType::Canvas2DDrawGlyphRuns => self.glyph_runs(composition, painting, command),
            DisplayListCommandType::Canvas2DPutImageFrame => Ok(self.put_image_data(composition, painting, command)),
            DisplayListCommandType::Canvas2DPutPixels => Ok(self.put_inline_image_data(composition, payload)),
            DisplayListCommandType::Canvas2DFillPath => self.fill_path(composition, painting, command),
            DisplayListCommandType::Canvas2DStrokePath => {
                self.stroke_path(composition, painting, command, layer_operator.is_none())
            }
            DisplayListCommandType::Canvas2DDrawImageFrame => {
                let draw = read_command::<Canvas2DDrawImageFrame>(payload);
                let blend_mode = native_blend_mode(draw.compositing.compositing_and_blending_operator);
                let texture = match self.image_texture(composition, painting, draw.frame_id.0, false) {
                    Ok(texture) => texture,
                    Err(ImageFallback::TooLarge) => {
                        self.push_image_parts(composition, &draw, command.bounds, layer_operator)?;
                        return Ok(NativeKind::DrawImage);
                    }
                    Err(reason) => {
                        self.count_image_failure(reason);
                        return Ok(NativeKind::DrawImage);
                    }
                };
                self.push_image(
                    composition,
                    texture,
                    draw.src_rect,
                    draw.dst_rect,
                    draw.scaling_mode,
                    draw.compositing.global_alpha,
                    blend_mode,
                    command.bounds,
                    layer_operator,
                )?;
                Ok(NativeKind::DrawImage)
            }
            DisplayListCommandType::Canvas2DDrawVideoFrame => {
                let draw = read_command::<Canvas2DDrawVideoFrame>(payload);
                let blend_mode = native_blend_mode(draw.compositing.compositing_and_blending_operator);
                let (image, color_space) =
                    match composition.canvas_video_texture(self.client, draw.video_sink_handle, draw.generation) {
                        Ok(Some(texture)) => texture,
                        Ok(None) => {
                            self.counters.video_missing_frame += 1;
                            return Err(Reason::Video);
                        }
                        Err(VideoFallback::TextureCreationFailed) => {
                            self.counters.video_allocation_failed += 1;
                            return Err(Reason::Video);
                        }
                        Err(VideoFallback::Format | VideoFallback::ColorSpace) => {
                            self.counters.video_invalid_data += 1;
                            return Err(Reason::Video);
                        }
                        Err(VideoFallback::Surface) => {
                            self.counters.video_unavailable_planes += 1;
                            return Err(Reason::Video);
                        }
                        Err(VideoFallback::TooLarge) => {
                            self.counters.video_target_too_large += 1;
                            return Err(Reason::Video);
                        }
                    };
                let texture = image.texture;
                let [x, y] = image.texels_per_pixel;
                self.counters.video_coarse_draws += u64::from([x, y] != [1.0; 2]);
                // The page that sent the rect is not trusted to keep it inside the picture.
                let picture = [texture.width() as f32 / x, texture.height() as f32 / y];
                let Some((src_rect, dst_rect)) = clip_to_picture(draw.src_rect, draw.dst_rect, picture) else {
                    return Ok(NativeKind::DrawVideo);
                };
                // A canvas in another color space draws the frame converted to it, through another handle to the
                // texels of the frame.
                let texture = match self.pixels.to_xyz_d50 {
                    None => Some(texture),
                    Some(target) if self.pixels.linear => texture.in_linear_light(&target).ok(),
                    Some(target) => color_space_into(color_space, Some(target))
                        .and_then(|color_space| texture.with_color_space(&color_space).ok()),
                };
                let Some(texture) = texture else {
                    self.counters.video_invalid_data += 1;
                    return Err(Reason::Video);
                };
                self.push_image(
                    composition,
                    texture,
                    FloatRect::new(src_rect.x * x, src_rect.y * y, src_rect.width * x, src_rect.height * y),
                    dst_rect,
                    draw.scaling_mode,
                    draw.compositing.global_alpha,
                    blend_mode,
                    command.bounds,
                    layer_operator,
                )?;
                // The sink's texture takes the next frame, so this draw renders before the texture can be reused.
                self.render_pending(composition);
                Ok(NativeKind::DrawVideo)
            }
            DisplayListCommandType::Canvas2DDrawCanvas => {
                let draw = read_command::<Canvas2DDrawCanvas>(payload);
                let blend_mode = native_blend_mode(draw.compositing.compositing_and_blending_operator);
                let source = if draw.source_canvas_id.0 == self.canvas_id {
                    self.surface.clone()
                } else if let Some(source) = painting.canvas_surface(draw.source_canvas_id.0) {
                    source
                } else {
                    self.counters.source_canvas_missing += 1;
                    return Err(Reason::SourceCanvas);
                };
                let (source_image, kind) = if Rc::ptr_eq(&source, &self.surface) {
                    // A texture cannot be both source and target of a draw.
                    self.render_pending(composition);
                    let image = self
                        .copy_of_itself(composition)
                        .map(|texture| (texture.into(), self.pixels))
                        .or_else(|_| composition.sample_canvas_image(&source, false));
                    (image, NativeKind::DrawCanvasItself)
                } else {
                    let image = match composition.current_canvas_texture_of(&source) {
                        Ok((texture, pixels)) => Ok((texture.into(), pixels)),
                        Err(SurfaceFallback::TooLarge | SurfaceFallback::TextureCreationFailed) => {
                            composition.sample_canvas_image(&source, false)
                        }
                        Err(SurfaceFallback::PixelFormat) => composition.sample_canvas_image(&source, true),
                        Err(reason) => Err(reason),
                    };
                    (image, NativeKind::DrawCanvas)
                };
                let (image, pixels) = match source_image {
                    Ok(image) => image,
                    Err(SurfaceFallback::TextureCreationFailed) => {
                        self.counters.source_canvas_allocation_failed += 1;
                        return Err(Reason::SourceCanvas);
                    }
                    Err(SurfaceFallback::TransferFailed) => {
                        self.counters.source_canvas_transfer_failed += 1;
                        return Err(Reason::SourceCanvas);
                    }
                    Err(_) => {
                        self.counters.source_canvas_invalid_data += 1;
                        return Err(Reason::SourceCanvas);
                    }
                };
                let Ok(texture) = self.texture_in_own_pixels(image.texture, pixels) else {
                    self.counters.source_canvas_invalid_data += 1;
                    return Err(Reason::SourceCanvas);
                };
                let [x, y] = image.texels_per_pixel;
                self.counters.source_canvas_coarse_draws += u64::from([x, y] != [1.0; 2]);
                // A draw from a canvas without alpha copies its bytes where the draw has no global alpha.
                let blend_mode = if pixels.opaque
                    && layer_operator != Some(BlendMode::Source)
                    && blend_mode == BlendMode::SourceOver
                    && draw.compositing.global_alpha >= 1.0
                {
                    BlendMode::Source
                } else {
                    blend_mode
                };
                self.push_image(
                    composition,
                    texture,
                    FloatRect::new(
                        draw.src_rect.x * x,
                        draw.src_rect.y * y,
                        draw.src_rect.width * x,
                        draw.src_rect.height * y,
                    ),
                    draw.dst_rect,
                    draw.scaling_mode,
                    draw.compositing.global_alpha,
                    blend_mode,
                    command.bounds,
                    layer_operator,
                )?;
                // The other canvas can draw again before this list would render, so the draw renders now, with the
                // pixels that the other canvas has at this point of the stream.
                if kind == NativeKind::DrawCanvas {
                    self.render_pending(composition);
                }
                Ok(kind)
            }
            _ => Err(Reason::Geometry),
        }
    }

    /// `putImageData()` writes premultiplied pixels without the matrix, clip or blend mode.
    fn put_image_data(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> NativeKind {
        let put = read_command::<Canvas2DPutImageFrame>(command.payload);
        let canvas = self.pixels;
        let size = self.size;
        let mut lent = None;
        let mut allocation_failed = false;
        let on_lent = |pixels: &FfiImageFramePixels| {
            let Some(source) = PixelLayout::of_format(pixels.format) else {
                return;
            };
            if pixels.size.width <= 0
                || pixels.size.height <= 0
                || pixels.data.is_null()
                || pixels.stride < pixels.size.width as usize * 4
            {
                return;
            }
            let Some(color_space) = resolve_color_space(&pixels.color_space, true) else {
                return;
            };
            let row_size = pixels.size.width as usize * 4;
            let rows = |y| {
                // SAFETY: The frame holds `stride` bytes for each of its rows.
                unsafe { ak::slice_from_raw_parts(pixels.data.add(y * pixels.stride), row_size) }
            };
            let image_rect = IntRect::new(put.position.x, put.position.y, pixels.size.width, pixels.size.height);
            match convert_put_image_data(canvas, size, image_rect, source, &color_space, rows) {
                Ok(converted) => lent = converted,
                Err(_) => allocation_failed = true,
            }
        };
        // SAFETY: The player calls the receiver only during the call.
        let identity = unsafe {
            lend(on_lent, |receiver, receive| {
                painting.lend_image_frame_pixels(put.frame_id.0, 0, receiver, receive)
            })
        };
        let Some((pixels, rect)) = lent else {
            self.counters.put_image_data_allocation_failed += u64::from(allocation_failed);
            self.counters.put_image_data_invalid_data += u64::from(identity != 0 && !allocation_failed);
            self.counters.put_image_data_missing_frame += u64::from(identity == 0);
            return NativeKind::PutImageData;
        };
        self.write_image_data(composition, rect, &pixels)
    }

    fn put_inline_image_data(&mut self, composition: &Rc<GpuComposition>, payload: &[u8]) -> NativeKind {
        let put = read_command::<Canvas2DPutPixels>(payload);
        let bytes = span_bytes(payload, put.pixels);
        let stride = put.size.width as usize * 4;
        let rows = |y| &bytes[y * stride..(y + 1) * stride];
        let image_rect = IntRect::new(put.position.x, put.position.y, put.size.width, put.size.height);
        let layout = PixelLayout {
            rgba: true,
            unpremultiplied: true,
            opaque: false,
        };
        let color = canvas_color_space(put.color_space.into());
        match convert_put_image_data(self.pixels, self.size, image_rect, layout, &color, rows) {
            Ok(Some((pixels, rect))) => self.write_image_data(composition, rect, &pixels),
            Ok(None) => {
                self.counters.put_image_data_invalid_data += 1;
                NativeKind::PutImageData
            }
            Err(_) => {
                self.counters.put_image_data_allocation_failed += 1;
                NativeKind::PutImageData
            }
        }
    }

    fn write_image_data(&mut self, composition: &Rc<GpuComposition>, rect: IntRect, pixels: &[u8]) -> NativeKind {
        if rect.is_empty() {
            return NativeKind::PutImageData;
        }
        self.render_pending(composition);
        let row_size = rect.width as usize * 4;
        if self.mirrors
            && composition.write_canvas_memory(&self.surface, rect, |memory, stride| {
                for (row, source) in pixels.chunks_exact(row_size).enumerate() {
                    let start = (rect.y as usize + row) * stride + rect.x as usize * 4;
                    memory[start..start + row_size].copy_from_slice(source);
                }
            })
        {
            return NativeKind::PutImageData;
        }
        let Ok(texture) = composition.canvas_texture(&self.surface) else {
            self.counters.put_image_data_allocation_failed += 1;
            return NativeKind::PutImageData;
        };
        composition.upload_pixels(&texture, rect, pixels, row_size);
        GpuComposition::canvas_texture_written(&self.surface, rect);
        NativeKind::PutImageData
    }

    pub fn read_back(
        &mut self,
        composition: &GpuComposition,
        rect: IntRect,
        unpremultiplied: bool,
        color_space: &ColorSpace,
        pixels: &mut [u8],
    ) -> Option<IntSize> {
        if self.mirrors && std::mem::take(&mut self.drew_since_read) {
            self.reads_after_draws += 1;
            if !self.draws_in_memory && self.reads_after_draws >= READ_BACKS_PER_FRAME {
                self.draws_in_memory = true;
                self.counters.memory_regimes += 1;
            }
        }
        let rect = rect.intersected(rect_of_size(self.size));
        let stride = rect.width.max(0) as usize * 4;
        let size = composition.read_surface_pixels(
            &self.surface,
            rect,
            PixelDestination {
                bytes: pixels,
                stride,
                layout: PixelLayout {
                    rgba: unpremultiplied,
                    unpremultiplied,
                    opaque: false,
                },
                color_space,
            },
            self.mirrors,
        )?;
        self.counters.rect_reads += 1;
        self.counters.rect_read_bytes += (stride * size.height as usize) as u64;
        self.counters.renders += std::mem::take(&mut self.list.borrow_mut().renders);
        composition.count_canvas(&std::mem::take(&mut self.counters));
        Some(size)
    }

    /// Draws a draw of a canvas that draws in memory into memory, see `draws_in_memory`, where it is one that memory
    /// takes, memory holds every current pixel and no native draw waits. The texture gets the pixels that changed when
    /// a GPU draw or the present needs them. None where the draw goes to the GPU.
    fn draw_in_memory(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Option<NativeKind> {
        if !self.draws_in_memory
            || !self.list.borrow().draws.is_empty()
            || !composition.canvas_memory_is_current(&self.surface)
        {
            return None;
        }
        let (draw, kind) = self.memory_draw_of(composition, painting, command)?;
        let touched = draw.touched();
        if touched.is_empty() {
            return Some(kind);
        }
        composition
            .write_canvas_memory(&self.surface, touched, |pixels, stride| draw.draw(pixels, stride))
            .then_some(kind)
    }

    /// An image draw into memory needs one source texel per whole target pixel.
    fn memory_draw_of(
        &self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Option<(MemoryDraw, NativeKind)> {
        let whole = rect_of_size(self.size);
        let payload = command.payload;
        if command.command_type == DisplayListCommandType::Canvas2DClearCanvas {
            let clear = read_command::<Canvas2DClearCanvas>(payload);
            let draw = MemoryDraw {
                rect: whole,
                source: MemorySource::Color(color_of_clear(clear.color)),
                blend: MemoryBlend::Copy,
                cleared: IntRect::default(),
            };
            return Some((draw, NativeKind::MemoryClearCanvas));
        }
        if self.state.has_shapes {
            return None;
        }
        let clip = self.state.scissor.intersected(whole);
        let matrix = self.state.matrix;
        let cleared_by = |blend: MemoryBlend| {
            if blend == MemoryBlend::Copy {
                clip
            } else {
                IntRect::default()
            }
        };
        match command.command_type {
            DisplayListCommandType::Canvas2DClearRect => {
                if !is_scale_translate(matrix) {
                    return None;
                }
                let clear = read_command::<Canvas2DClearRect>(payload);
                let rect = sorted_rect(clear.rect.x, clear.rect.y, clear.rect.right(), clear.rect.bottom());
                let mapped = map_rect(matrix, [rect.x, rect.y, rect.right(), rect.bottom()]).map(round_half_up);
                let pixels = IntRect::new(
                    mapped[0],
                    mapped[1],
                    mapped[2].saturating_sub(mapped[0]),
                    mapped[3].saturating_sub(mapped[1]),
                );
                let draw = MemoryDraw {
                    rect: pixels.intersected(clip),
                    source: MemorySource::Color(premultiplied_color(clear.color, 1.0)),
                    blend: MemoryBlend::Copy,
                    cleared: IntRect::default(),
                };
                Some((draw, NativeKind::MemoryClearRect))
            }
            DisplayListCommandType::Canvas2DFillPath => {
                let fill = read_command::<Canvas2DFillPath>(payload);
                if fill.paint.kind != Canvas2DPaintKind::Color {
                    return None;
                }
                let blend = memory_blend(&fill.compositing)?;
                let color = premultiplied_color(fill.paint.color, fill.compositing.global_alpha);
                let rect = ShapeOfPath::read(fill.shape, payload).and_then(|shape| match shape.shape {
                    Shape::Rect { x0, y0, x1, y1 } => whole_pixels_of(
                        shape.transform.map_or(matrix, |transform| multiply(matrix, transform)),
                        sorted_rect(x0, y0, x1, y1),
                    ),
                    _ => None,
                });
                let Some(rect) = rect else {
                    if blend != MemoryBlend::SourceOver {
                        return None;
                    }
                    let mut storage = Vec::new();
                    let payload = payload_with_path_of_shape(command.command_type, payload, &mut storage);
                    let bytes = span_bytes(payload, read_command::<Canvas2DFillPath>(payload).path_data);
                    let path = Path::from_serialized_bytes(bytes);
                    let mut key = vec![b'f'];
                    key.extend_from_slice(bytes);
                    let coverage = match shape_draws::path_bounds(&path) {
                        Some(local) => self
                            .with_shape_context(composition, matrix, |context| {
                                shape_draws::path_coverage_sampled_where_edges_coincide(
                                    context,
                                    &key,
                                    fill_rule_of(fill.winding_rule),
                                    local,
                                    &path,
                                )
                            })
                            .ok()?,
                        None => None,
                    };
                    return Some((memory_coverage_draw(coverage, color, clip), NativeKind::MemoryFillPath));
                };
                let draw = MemoryDraw {
                    rect: rect.intersected(clip),
                    source: MemorySource::Color(color),
                    blend,
                    cleared: cleared_by(blend),
                };
                Some((draw, NativeKind::MemoryFillRect))
            }
            DisplayListCommandType::Canvas2DStrokePath => {
                let stroke = read_command::<Canvas2DStrokePath>(payload);
                if stroke.paint.kind != Canvas2DPaintKind::Color
                    || memory_blend(&stroke.compositing)? != MemoryBlend::SourceOver
                    || stroke.thickness.is_nan()
                    || stroke.thickness <= 0.0
                {
                    return None;
                }
                let dash_array = dashes_of(&stroke, payload)?;
                let mut storage = Vec::new();
                let payload = payload_with_path_of_shape(command.command_type, payload, &mut storage);
                let bytes = span_bytes(payload, read_command::<Canvas2DStrokePath>(payload).path_data);
                let mut shapes = self
                    .stroke_outline(
                        composition,
                        &stroke,
                        bytes,
                        dash_array,
                        Fill::Color(stroke.paint.color),
                        BlendMode::SourceOver,
                    )
                    .ok()?;
                // The outline as one coverage alone: other strokes are shapes of the GPU.
                let coverage = match (shapes.draws.len(), shapes.draws.pop()) {
                    (0, _) => None,
                    (1, Some(ShapeDraw::FillCoverage { coverage, .. })) => Some(coverage),
                    _ => return None,
                };
                let color = premultiplied_color(stroke.paint.color, stroke.compositing.global_alpha);
                Some((
                    memory_coverage_draw(coverage, color, clip),
                    NativeKind::MemoryStrokePath,
                ))
            }
            DisplayListCommandType::Canvas2DDrawImageFrame => {
                let image = read_command::<Canvas2DDrawImageFrame>(payload);
                let blend = memory_blend(&image.compositing)?;
                let (rect, source) = texel_for_pixel(matrix, image.src_rect, image.dst_rect)?;
                let visible = rect.intersected(clip);
                let part = IntRect::new(
                    source.x + visible.x - rect.x,
                    source.y + visible.y - rect.y,
                    visible.width,
                    visible.height,
                );
                let bytes = if visible.is_empty() {
                    Vec::new()
                } else {
                    self.frame_pixels(painting, image.frame_id.0, part)?
                };
                let draw = MemoryDraw {
                    rect: visible,
                    source: MemorySource::Pixels {
                        bytes,
                        opacity: (image.compositing.global_alpha * 255.0) as u8,
                    },
                    blend,
                    cleared: cleared_by(blend),
                };
                Some((draw, NativeKind::MemoryDrawImage))
            }
            DisplayListCommandType::Canvas2DDrawCanvas => {
                let draw = read_command::<Canvas2DDrawCanvas>(payload);
                let blend = memory_blend(&draw.compositing)?;
                let (rect, source) = texel_for_pixel(matrix, draw.src_rect, draw.dst_rect)?;
                let visible = rect.intersected(clip);
                let part = IntRect::new(
                    source.x + visible.x - rect.x,
                    source.y + visible.y - rect.y,
                    visible.width,
                    visible.height,
                );
                // The source is this canvas, whose memory is current, or another one whose memory is current too, in
                // the same color space.
                let source_surface = if draw.source_canvas_id.0 == self.canvas_id {
                    self.surface.clone()
                } else {
                    let surface = painting.canvas_surface(draw.source_canvas_id.0)?;
                    if Rc::ptr_eq(&surface, &self.surface) || !composition.canvas_memory_is_current(&surface) {
                        return None;
                    }
                    surface
                };
                if !rect_of_size(source_surface.size()).contains_rect(source) {
                    return None;
                }
                let (pixels, stride, source_pixels) = composition.memory_pixels_of_any_kind(&source_surface, false)?;
                if !source_pixels.same_color_space(&self.pixels) {
                    return None;
                }
                let bytes = copy_rows(pixels, stride, part);
                // An opaque canvas drawn with source-over and unit alpha copies its bytes as they are. Pixels outside the source are unchanged.
                let copies_bytes =
                    source_pixels.opaque && blend == MemoryBlend::SourceOver && draw.compositing.global_alpha >= 1.0;
                let draw = MemoryDraw {
                    rect: visible,
                    source: MemorySource::Pixels {
                        bytes,
                        opacity: (draw.compositing.global_alpha * 255.0) as u8,
                    },
                    blend: if copies_bytes { MemoryBlend::Copy } else { blend },
                    cleared: cleared_by(blend),
                };
                Some((draw, NativeKind::MemoryDrawCanvas))
            }
            _ => None,
        }
    }

    /// A draw into memory borrows only premultiplied or opaque BGRA in the canvas color space.
    fn frame_pixels(&self, painting: &Canvas2DPainting<'_>, frame_id: u64, part: IntRect) -> Option<Vec<u8>> {
        let canvas = self.pixels;
        let mut lent = None;
        let on_lent = |pixels: &FfiImageFramePixels| {
            let (swaps, opaque) = match pixels.format {
                ImageFramePixelFormat::Bgra8888Premultiplied => (false, false),
                ImageFramePixelFormat::Rgba8888Premultiplied => (true, false),
                ImageFramePixelFormat::Bgrx8888 => (false, true),
                ImageFramePixelFormat::Rgbx8888 => (true, true),
                _ => return,
            };
            let size = IntRect::new(0, 0, pixels.size.width, pixels.size.height);
            if canvas.linear
                || !resolve_color_space(&pixels.color_space, true)
                    .is_some_and(|space| is_in_color_space(&space, canvas.to_xyz_d50))
                || !size.contains_rect(part)
                || pixels.stride < pixels.size.width as usize * 4
            {
                return;
            }
            let row_size = part.width as usize * 4;
            let mut bytes = vec![0u8; row_size * part.height as usize];
            for (y, row) in bytes.chunks_exact_mut(row_size).enumerate() {
                let start = (part.y as usize + y) * pixels.stride + part.x as usize * 4;
                // SAFETY: The frame holds `stride` bytes for each of its rows, and the part lies inside it.
                let source = unsafe { ak::slice_from_raw_parts(pixels.data.add(start), row_size) };
                for (into, from) in row.as_chunks_mut::<4>().0.iter_mut().zip(source.as_chunks::<4>().0) {
                    let mut pixel = if swaps {
                        [from[2], from[1], from[0], from[3]]
                    } else {
                        *from
                    };
                    if opaque {
                        pixel[3] = 255;
                    }
                    *into = pixel;
                }
            }
            lent = Some(bytes);
        };
        // SAFETY: The player calls the receiver only during the call.
        let identity = unsafe {
            lend(on_lent, |receiver, receive| {
                painting.lend_image_frame_pixels(frame_id, 0, receiver, receive)
            })
        };
        if identity == 0 {
            return None;
        }
        lent
    }

    /// Glyph masks use positive scales and translation. Other transforms and missing masks use outlines.
    fn glyph_runs(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Result<NativeKind, Reason> {
        let draw = read_command::<Canvas2DDrawGlyphRuns>(command.payload);
        let blend_mode = native_blend_mode(draw.compositing.compositing_and_blending_operator);
        if !(draw.horizontal_scale.is_finite()
            && draw.horizontal_scale > 0.0
            && draw.translation.x.is_finite()
            && draw.translation.y.is_finite())
        {
            self.counters.text_invalid_data += 1;
            return Ok(NativeKind::Text);
        }
        let matrix = self.state.matrix;
        if !takes_masks(&draw, &self.state) {
            return self.glyph_outlines(composition, painting, command, &draw, blend_mode);
        }
        let color = color_with_alpha(draw.paint.color, draw.compositing.global_alpha);
        let fill = if draw.paint.kind == Canvas2DPaintKind::Color {
            None
        } else {
            let Some(fill) = self.fill_of_paint(
                composition,
                painting,
                &draw.paint,
                draw.compositing.global_alpha,
                command.payload,
            )?
            else {
                return Ok(NativeKind::Text);
            };
            Some(fill)
        };
        if fill.is_none() && color.alpha() == 0 && blend_mode == BlendMode::SourceOver {
            return Ok(NativeKind::Text);
        }
        let mask_color = self.glyph_mask_color(if fill.is_none() {
            color
        } else {
            text_paint_color(&draw.paint, command.payload)
        });
        let device_clip = self.glyph_device_clip(&draw);
        // Condensed text takes the masks of a strike scaled along x. The positions of the glyphs, which are scaled too,
        // then come from the translation divided by that scale.
        let horizontal_scale = draw.horizontal_scale;
        let state = FfiCanvasState {
            is_scale_translate: true,
            scale_x: matrix.a() * horizontal_scale,
            scale_y: matrix.d(),
            translate_x: matrix.e(),
            translate_y: matrix.f(),
            clip_is_rect: !self.state.has_shapes,
            device_clip,
            draws_lcd_text: false,
        };
        let mut masks = Vec::new();
        let mut retried = false;
        'place: loop {
            let evictions = composition.glyphs().evictions();
            for (run, run_glyphs) in text_runs(&draw, command.payload) {
                if run_glyphs.len() / GLYPH_RECORD_SIZE > MOST_GLYPHS_OF_A_RUN {
                    return self.glyph_outlines(composition, painting, command, &draw, blend_mode);
                }
                if run_glyphs.is_empty() {
                    continue;
                }
                let request = self
                    .glyph_request(run.font_id.0)
                    .with_matrix(state.scale_x, state.scale_y, 0.0, 0.0);
                let to_place = RunToPlace {
                    glyphs: run_glyphs,
                    scale: 1.0,
                    translation: FloatPoint {
                        x: draw.translation.x / horizontal_scale,
                        y: draw.translation.y,
                    },
                    color: mask_color,
                    state: &state,
                    matrix: None,
                    alpha_of_color: false,
                    snaps_baseline: false,
                };
                let placed = composition.place_glyph_run(&request, &to_place, &mut masks);
                if composition.glyphs().evictions() != evictions {
                    if retried {
                        return self.glyph_outlines(composition, painting, command, &draw, blend_mode);
                    }
                    masks.clear();
                    retried = true;
                    continue 'place;
                }
                if placed.is_err() {
                    return self.glyph_outlines(composition, painting, command, &draw, blend_mode);
                }
            }
            break;
        }
        if let Some(fill) = &fill {
            if self.paint_glyph_masks(composition, fill, &masks, blend_mode)? {
                return Ok(NativeKind::Text);
            }
            return self.glyph_outlines(composition, painting, command, &draw, blend_mode);
        }
        self.push_glyph_masks(composition, &draw.compositing, masks, color, blend_mode, command.bounds)
    }

    fn glyph_device_clip(&self, draw: &Canvas2DDrawGlyphRuns) -> IntRect {
        // A glyph outside the clip can cast a shadow inside it.
        let mut device_clip = self.state.scissor;
        if draw.compositing.has_shadow {
            let shadow = draw.compositing.shadow;
            let reach = (1.5 * shadow.blur).ceil().clamp(0.0, 4096.0) as i32 + 1;
            let moved = IntRect::new(
                device_clip.x.saturating_sub(shadow.offset_x as i32),
                device_clip.y.saturating_sub(shadow.offset_y as i32),
                device_clip.width,
                device_clip.height,
            );
            device_clip = device_clip.united(moved.inflated(reach, reach));
        }
        device_clip
    }

    fn push_glyph_masks(
        &mut self,
        composition: &Rc<GpuComposition>,
        compositing: &Canvas2DCompositing,
        masks: Vec<PlacedMask>,
        color: Color,
        blend_mode: BlendMode,
        bounds: IntRect,
    ) -> Result<NativeKind, Reason> {
        let shadow = self.shadow_of_glyphs(compositing, color, &masks)?;
        let kind = self
            .push_shadow(composition, shadow, bounds)
            .unwrap_or(NativeKind::Text);
        if !masks.is_empty() {
            let draw = PendingDraw {
                leaf: Leaf::Masks {
                    masks,
                    color: GpuColor::from_argb(color.0),
                    blend_mode,
                },
                scissor: self.state.scissor,
                clip: self.state.clip.clone(),
            };
            self.push(composition, draw, bounds);
        }
        Ok(kind)
    }

    /// Paints the coverage of the glyphs in a layer. The fill and the masks are in canvas pixels.
    fn paint_glyph_masks(
        &mut self,
        composition: &Rc<GpuComposition>,
        fill: &Fill,
        masks: &[PlacedMask],
        blend_mode: BlendMode,
    ) -> Result<bool, Reason> {
        if masks.iter().any(|mask| mask.format != GlyphMaskFormat::Coverage) {
            return Ok(false);
        }
        let bounds = masks.iter().fold(IntRect::default(), |bounds, mask| {
            bounds.united(IntRect::new(
                mask.x,
                mask.y,
                mask.location.rect.width,
                mask.location.rect.height,
            ))
        });
        let region = bounds.intersected(self.state.scissor);
        if region.is_empty() {
            return Ok(true);
        }
        let paint = fill
            .paint(
                &mut composition.gradients().borrow_mut(),
                [0, 0],
                Some(&matrix_4x4(self.state.matrix)),
            )
            .map_err(Reason::of_leaf_fallback)?;
        let shape = ShapeDraw::FillRect {
            rect: shape_draws::to_gpu_float_rect(region),
            transform: Transform::IDENTITY,
            paint,
            blend_mode: BlendMode::SourceIn,
            antialias: false,
        };
        self.render_pending(composition);
        let Some(layer) = composition.take_layer_texture(IntSize {
            width: region.width,
            height: region.height,
        }) else {
            return Ok(false);
        };
        let part = compositor_renderer::TargetPart {
            x: region.x,
            y: region.y,
            width: self.size.width as u32,
            height: self.size.height as u32,
        };
        let pattern = shape.pattern();
        let glyphs = composition.glyphs();
        let mut draws = vec![
            Draw::SetScissor(Some(shape_draws::to_gpu_int_rect(region))),
            Draw::Clear(GpuColor::default()),
        ];
        draws.extend(masks.iter().map(|mask| Draw::DrawMask {
            atlas: glyphs.atlas(),
            location: mask.location,
            x: mask.x,
            y: mask.y,
            color: GpuColor::from_argb(0xffff_ffff),
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
        }));
        draws.push(shape.as_draw(pattern.as_ref()));
        composition.render_part(&layer, part, &draws);
        drop(draws);
        drop(glyphs);
        self.push(
            composition,
            PendingDraw {
                leaf: Leaf::Image {
                    texture: layer,
                    source: Rect::new(0.0, 0.0, region.width as f32, region.height as f32),
                    destination: shape_draws::to_gpu_float_rect(region),
                    transform: Transform::IDENTITY,
                    filter: Filter::Nearest,
                    constraint: SourceConstraint::Strict,
                    opacity: fill.opacity(),
                    blend_mode,
                    is_layer: true,
                },
                scissor: self.state.scissor,
                clip: self.state.clip.clone(),
            },
            region,
        );
        self.counters.through_layers += 1;
        Ok(true)
    }

    fn glyph_request(&self, font_id: u64) -> FfiGlyphRun {
        FfiGlyphRun::new(
            self.client,
            PaintingResources::Page,
            font_id,
            1.0,
            CANVAS_FONT_SMOOTHING,
            true,
        )
    }

    fn glyph_mask_color(&self, color: Color) -> Color {
        match self.pixels.to_xyz_d50 {
            Some(to_xyz_d50) => color_in_srgb(color, to_xyz_d50, self.pixels.linear),
            None => color,
        }
    }

    fn glyph_outlines(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        draw: &Canvas2DDrawGlyphRuns,
        blend_mode: BlendMode,
    ) -> Result<NativeKind, Reason> {
        let glyphs = span_bytes(command.payload, draw.glyphs);
        if glyphs.as_chunks::<GLYPH_RECORD_SIZE>().0.iter().any(|glyph| {
            glyph.as_chunks::<4>().0[..2]
                .iter()
                .any(|position| !f32::from_ne_bytes(*position).is_finite())
        }) {
            self.counters.text_invalid_data += 1;
            return Ok(NativeKind::Text);
        }
        let Some(fill) = self.fill_of_paint(
            composition,
            painting,
            &draw.paint,
            draw.compositing.global_alpha,
            command.payload,
        )?
        else {
            return Ok(NativeKind::Text);
        };
        let matrix = self.state.matrix;
        let paint_color = text_paint_color(&draw.paint, command.payload);
        let table = (composition.host().canvas_text_coverage)(self.glyph_mask_color(paint_color));
        let mut bitmap_runs = Vec::new();
        let mut shapes = Shapes::default();
        let mut shadows = Vec::new();
        let lone_run = span_bytes(command.payload, draw.runs).len() == size_of::<Canvas2DGlyphRun>();
        let horizontal_scale = draw.horizontal_scale;
        let paint_alpha = f32::from(draw.paint.color.alpha()) / 255.0 * draw.compositing.global_alpha.clamp(0.0, 1.0);
        for (run, glyphs) in text_runs(draw, command.payload) {
            if glyphs.is_empty() {
                continue;
            }
            let request = self.glyph_request(run.font_id.0);
            if composition.has_color_glyphs(&request) {
                if draw.compositing.has_shadow {
                    return Err(Reason::Shadow);
                }
                bitmap_runs.push((std::mem::take(&mut shapes), request, glyphs));
                continue;
            }
            let mask_request = request.with_matrix(
                matrix.a() * horizontal_scale,
                matrix.d(),
                matrix.c(),
                matrix.b() * horizontal_scale,
            );
            let drawing = composition.glyph_run_drawing(&mask_request);
            if drawing == GlyphRunDrawing::Nothing {
                continue;
            }
            let table = (drawing == GlyphRunDrawing::Masks).then_some(&table.values);
            for run_glyphs in glyphs.chunks(1024 * GLYPH_RECORD_SIZE) {
                let Some(mut outlines) = composition.glyph_outlines(&request, run_glyphs, b'G', |x, y, ascent| {
                    AffineTransform::new(
                        horizontal_scale,
                        0.0,
                        0.0,
                        1.0,
                        draw.translation.x + x * horizontal_scale,
                        draw.translation.y + y + ascent,
                    )
                }) else {
                    self.counters.text_missing_font += 1;
                    break;
                };
                if lone_run
                    && outlines.facts.has_synthetic_bold
                    && drawing == GlyphRunDrawing::Masks
                    && draw.paint.kind == Canvas2DPaintKind::Color
                    && !takes_masks(draw, &self.state)
                    && glyphs.len() / GLYPH_RECORD_SIZE <= MOST_GLYPHS_OF_A_RUN
                    && let Some(masks) = self.transformed_synthetic_masks(composition, mask_request, draw, glyphs)
                {
                    let color = color_with_alpha(draw.paint.color, draw.compositing.global_alpha);
                    return self.push_glyph_masks(
                        composition,
                        &draw.compositing,
                        masks,
                        color,
                        blend_mode,
                        command.bounds,
                    );
                }
                let bold = outlines.facts.has_synthetic_bold.then(|| {
                    let thickness = synthetic_bold_growth(outlines.facts.pixel_size);
                    outlines.key.push(b'B');
                    outlines.key.extend_from_slice(&thickness.to_bits().to_le_bytes());
                    outlines.path.stroke_to_fill(&StrokeStyle {
                        thickness,
                        join_style: JoinStyle::Miter,
                        miter_limit: 4.0,
                        ..Default::default()
                    })
                });
                let Some(mut bounds) = shape_draws::path_bounds(&outlines.path) else {
                    continue;
                };
                if let Some([left, top, right, bottom]) = bold.as_ref().and_then(shape_draws::path_bounds) {
                    bounds = [
                        bounds[0].min(left),
                        bounds[1].min(top),
                        bounds[2].max(right),
                        bounds[3].max(bottom),
                    ];
                }
                let coverage_of = |context: &mut ShapeContext<'_>, margin| {
                    let coverage =
                        outline_text_coverage(context, &outlines.path, &outlines.key, bold.as_ref(), bounds, margin)?;
                    Ok(coverage.map(|coverage| text_coverage(coverage, table)))
                };
                if let Some(shadow) =
                    self.shadow_of_coverage(composition, &draw.compositing, paint_alpha, coverage_of)?
                {
                    shadows.push(shadow);
                }
                let Some(coverage) = self
                    .with_shape_context(composition, matrix, |context| coverage_of(context, 0))
                    .map_err(Reason::of_leaf_fallback)?
                else {
                    continue;
                };
                let paint = fill
                    .paint(
                        &mut composition.gradients().borrow_mut(),
                        [0, 0],
                        Some(&matrix_4x4(matrix)),
                    )
                    .map_err(Reason::of_leaf_fallback)?;
                shapes.draws.push(ShapeDraw::FillCoverage {
                    coverage,
                    paint,
                    opacity: fill.opacity(),
                    blend_mode,
                });
            }
        }
        let mut kind = NativeKind::Text;
        for shadow in shadows {
            kind = self
                .push_shadow(composition, Some(shadow), command.bounds)
                .unwrap_or(kind);
        }
        let origin = matrix.map_point(draw.translation);
        let bitmap_matrix = AffineTransform::new(
            matrix.a() * horizontal_scale,
            matrix.b() * horizontal_scale,
            matrix.c(),
            matrix.d(),
            origin.x,
            origin.y,
        );
        let alpha = if draw.paint.kind == Canvas2DPaintKind::Color {
            paint_alpha
        } else {
            draw.compositing.global_alpha.clamp(0.0, 1.0)
        };
        let bitmap_paint = BitmapTextPaint {
            matrix: bitmap_matrix,
            color: paint_color,
            alpha,
            blend_mode,
        };
        for (shapes, request, glyphs) in bitmap_runs {
            self.push_shapes(composition, shapes, command.bounds);
            self.draw_bitmap_text(composition, request, glyphs, bitmap_paint);
        }
        self.push_shapes(composition, shapes, command.bounds);
        Ok(kind)
    }

    fn transformed_synthetic_masks(
        &self,
        composition: &GpuComposition,
        request: FfiGlyphRun,
        draw: &Canvas2DDrawGlyphRuns,
        glyphs: &[u8],
    ) -> Option<Vec<PlacedMask>> {
        let matrix = self.state.matrix;
        let scale = draw.horizontal_scale;
        let map = RunMatrix {
            a: matrix.a() * scale,
            b: matrix.b() * scale,
            c: matrix.c(),
            d: matrix.d(),
            e: matrix.e(),
            f: matrix.f(),
        };
        let state = FfiCanvasState {
            is_scale_translate: false,
            scale_x: map.a,
            scale_y: map.d,
            translate_x: map.e,
            translate_y: map.f,
            clip_is_rect: !self.state.has_shapes,
            device_clip: self.glyph_device_clip(draw),
            draws_lcd_text: false,
        };
        let run = RunToPlace {
            glyphs,
            scale: 1.0,
            translation: FloatPoint {
                x: draw.translation.x / scale,
                y: draw.translation.y,
            },
            color: self.glyph_mask_color(color_with_alpha(draw.paint.color, draw.compositing.global_alpha)),
            state: &state,
            matrix: Some(map),
            alpha_of_color: false,
            snaps_baseline: false,
        };
        let mut masks = Vec::new();
        composition.place_glyph_run(&request, &run, &mut masks).ok()?;
        Some(masks)
    }

    fn draw_bitmap_text(
        &mut self,
        composition: &Rc<GpuComposition>,
        request: FfiGlyphRun,
        glyphs: &[u8],
        paint: BitmapTextPaint,
    ) {
        let matrix = paint.matrix;
        let (scale_x, scale_y) = (matrix.x_scale(), matrix.y_scale());
        if paint.alpha <= 0.0 || matrix.determinant() == 0.0 || !(scale_x.is_finite() && scale_y.is_finite()) {
            return;
        }
        let scale = [scale_x, scale_y];
        for batch in glyphs.chunks(256 * GLYPH_RECORD_SIZE) {
            if self.draw_bitmap_text_batch(composition, request, batch, paint, scale) {
                continue;
            }
            for record in batch.as_chunks::<GLYPH_RECORD_SIZE>().0 {
                let (words, _) = record.as_chunks::<4>();
                let x = f32::from_ne_bytes(words[0]);
                let y = f32::from_ne_bytes(words[1]);
                // A glyph far from the run origin can still lie inside the canvas.
                let paint = BitmapTextPaint {
                    matrix: matrix.translated(x, y),
                    ..paint
                };
                let mut glyph = *record;
                glyph[..8].fill(0);
                if !self.draw_bitmap_text_batch(composition, request, &glyph, paint, scale) {
                    self.counters.text_bitmap_unavailable += 1;
                }
            }
        }
    }

    fn draw_bitmap_text_batch(
        &mut self,
        composition: &Rc<GpuComposition>,
        request: FfiGlyphRun,
        glyphs: &[u8],
        paint: BitmapTextPaint,
        mut scale: [f32; 2],
    ) -> bool {
        let mut masks = Vec::new();
        let mut retries = 0;
        // The quad scales a smaller strike to the requested size.
        loop {
            let [x, y] = scale;
            if x == 0.0 || y == 0.0 {
                return false;
            }
            let request = request.with_matrix(x, y, 0.0, 0.0);
            let state = FfiCanvasState {
                is_scale_translate: true,
                scale_x: x,
                scale_y: y,
                translate_x: 0.0,
                translate_y: 0.0,
                clip_is_rect: true,
                device_clip: IntRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2),
                draws_lcd_text: false,
            };
            let run = RunToPlace {
                glyphs,
                scale: 1.0,
                translation: FloatPoint::default(),
                color: paint.color,
                state: &state,
                matrix: None,
                alpha_of_color: false,
                snaps_baseline: false,
            };
            match composition.place_glyph_run(&request, &run, &mut masks) {
                Ok(_) => break,
                Err(RunFallback::Drawing(GlyphRunDrawing::Paths)) => {}
                Err(RunFallback::Mask) if retries < 3 => retries += 1,
                Err(_) => return false,
            }
            scale = scale.map(|value| value * 0.5);
        }
        let [x, y] = scale;
        let m = paint.matrix;
        let matrix = AffineTransform::new(m.a() / x, m.b() / x, m.c() / y, m.d() / y, m.e(), m.f());
        let transform = transform_of(matrix);
        let glyphs = composition.glyphs();
        let mut draws = Vec::with_capacity(masks.len());
        for mask in masks {
            let rect = mask.location.rect;
            let local = IntRect::new(mask.x, mask.y, rect.width, rect.height);
            let bounds = device_rect(
                map_rect(
                    matrix,
                    [
                        local.x as f32,
                        local.y as f32,
                        local.right() as f32,
                        local.bottom() as f32,
                    ],
                ),
                1.0,
            )
            .intersected(self.state.scissor);
            if bounds.is_empty() {
                continue;
            }
            let Some(texture) = glyphs
                .atlas_of(mask.format)
                .texture(mask.location.page as usize)
                .cloned()
            else {
                return false;
            };
            let Ok(texture) = self.texture_in_own_pixels(texture, CanvasPixels::default()) else {
                return false;
            };
            draws.push((
                PendingDraw {
                    leaf: Leaf::Image {
                        texture,
                        source: Rect::new(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32),
                        destination: shape_draws::to_gpu_float_rect(local),
                        transform,
                        filter: Filter::Bilinear,
                        constraint: SourceConstraint::Strict,
                        opacity: paint.alpha,
                        blend_mode: paint.blend_mode,
                        is_layer: false,
                    },
                    scissor: self.state.scissor,
                    clip: self.state.clip.clone(),
                },
                bounds,
            ));
        }
        drop(glyphs);
        for (draw, bounds) in draws {
            self.push(composition, draw, bounds);
        }
        true
    }

    /// The fill of the paint of a draw with the global alpha, or None where the draw paints nothing, as for a pattern
    /// whose image is missing.
    fn fill_of_paint(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        paint: &Canvas2DPaint,
        global_alpha: f32,
        payload: &[u8],
    ) -> Result<Option<Fill>, Reason> {
        let pattern = match paint.kind {
            Canvas2DPaintKind::Color => {
                return Ok(Some(Fill::Color(color_with_alpha(paint.color, global_alpha))));
            }
            Canvas2DPaintKind::Pattern if paint.pattern_has_image => {
                let frame_id = paint.pattern_image_id.0;
                let in_canvas_pixels = |mut image: SampledImage| {
                    if image.texture.is_converted() {
                        image.texture = self
                            .pattern_copy_of(composition, image.texture)
                            .ok_or(ImageFallback::TextureCreationFailed)?;
                    }
                    Ok(image)
                };
                let image = self
                    .sampled_image_texture(composition, painting, frame_id, false)
                    .and_then(in_canvas_pixels)
                    .or_else(|reason| match reason {
                        ImageFallback::TextureCreationFailed => self
                            .sampled_image_texture(composition, painting, frame_id, true)
                            .and_then(in_canvas_pixels),
                        other => Err(other),
                    });
                match image {
                    Ok(image) => {
                        self.counters.image_coarse_draws += u64::from(image.texels_per_pixel != [1.0; 2]);
                        Some(image)
                    }
                    Err(reason) => {
                        self.count_image_failure(reason);
                        return Ok(None);
                    }
                }
            }
            _ => None,
        };
        let mut gradients = composition.gradients().borrow_mut();
        match gradient_draws::canvas_fill(&mut gradients, paint, payload, global_alpha, pattern.as_ref()) {
            Ok(fill) => Ok(Some(fill)),
            Err(LeafFallback::InvalidCommand) => {
                self.counters.invalid_canvas_paint_data += 1;
                Ok(None)
            }
            Err(reason) => Err(Reason::of_leaf_fallback(reason)),
        }
    }

    /// The texture of an image frame that the canvas draws, which converts the pixels of the frame to the color space of
    /// the canvas: through the cache of image textures, see `GpuComposition::canvas_image_texture()`, and for a canvas
    /// in linear light, through another handle to the texels in sRGB that leaves the converted color linear.
    fn image_texture(
        &self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        frame_id: u64,
        reduced_sampler: bool,
    ) -> Result<Texture, ImageFallback> {
        let lend = |held, receiver, receive| {
            // SAFETY: The cache hands over the receiver that `receive` takes.
            unsafe { painting.lend_image_frame_pixels(frame_id, held, receiver, receive) }
        };
        let target = self.pixels.to_xyz_d50;
        let texture = composition.canvas_image_texture(
            self.client,
            frame_id,
            target.filter(|_| !self.pixels.linear),
            reduced_sampler,
            lend,
        )?;
        match target.filter(|_| self.pixels.linear) {
            Some(target) => texture.in_linear_light(&target).map_err(|_| ImageFallback::ColorSpace),
            None => Ok(texture),
        }
    }

    fn sampled_image_texture(
        &self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        frame_id: u64,
        force_reduced: bool,
    ) -> Result<SampledImage, ImageFallback> {
        let target = self.pixels.to_xyz_d50;
        let packed = |reduced_sampler| {
            composition.packed_canvas_image(
                self.client,
                frame_id,
                target.is_some() && !self.pixels.linear,
                reduced_sampler,
            )
        };
        let mut image = None;
        if !force_reduced {
            match self.image_texture(composition, painting, frame_id, false) {
                Ok(texture) => return Ok(texture.into()),
                Err(ImageFallback::TooLarge) => image = packed(false),
                Err(reason) => return Err(reason),
            }
        }
        let mut image = if let Some(image) = image {
            image
        } else {
            match self.image_texture(composition, painting, frame_id, true) {
                Ok(texture) => return Ok(texture.into()),
                Err(ImageFallback::TooLarge) => packed(true).ok_or(ImageFallback::TooLarge)?,
                Err(reason) => return Err(reason),
            }
        };
        if let Some(target) = target.filter(|_| self.pixels.linear) {
            image.texture = image
                .texture
                .in_linear_light(&target)
                .map_err(|_| ImageFallback::ColorSpace)?;
        }
        Ok(image)
    }

    fn count_image_failure(&mut self, reason: ImageFallback) {
        match reason {
            ImageFallback::Missing | ImageFallback::Format | ImageFallback::ColorSpace => {
                self.counters.image_invalid_data += 1;
            }
            _ => self.counters.image_allocation_failed += 1,
        }
    }

    /// The pattern samples a copy converted from the image texture's color space to that of the canvas.
    fn pattern_copy_of(&self, composition: &Rc<GpuComposition>, texture: Texture) -> Option<Texture> {
        let mut copies = self.pattern_copies.borrow_mut();
        if let Some(index) = copies
            .iter()
            .position(|(image, _)| image.wgpu_texture() == texture.wgpu_texture())
        {
            let entry = copies.remove(index);
            let copy = entry.1.clone();
            copies.push(entry);
            return Some(copy);
        }
        let (width, height) = (texture.width(), texture.height());
        let size = IntSize {
            width: width as i32,
            height: height as i32,
        };
        let copy = composition.take_layer_texture(size).or_else(|| {
            copies.clear();
            composition.retire_image_memory();
            composition.take_layer_texture(size)
        })?;
        let whole = Rect::new(0.0, 0.0, width as f32, height as f32);
        composition.render(
            &copy,
            &[Draw::DrawImage {
                texture: &texture,
                source: whole,
                destination: whole,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                constraint: SourceConstraint::Strict,
                antialias: false,
                clip: None,
                opacity: 1.0,
                blend_mode: BlendMode::Source,
            }],
        );
        // A draw that waits keeps the copy that it fills with.
        if copies.len() >= MOST_PATTERN_COPIES {
            copies.remove(0);
        }
        let copy = copy.with_sampling_layout_of(&texture);
        copies.push((texture, copy.clone()));
        Some(copy)
    }

    fn fill_path(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
    ) -> Result<NativeKind, Reason> {
        let fill_command = read_command::<Canvas2DFillPath>(command.payload);
        let blend_mode = native_blend_mode(fill_command.compositing.compositing_and_blending_operator);
        let paint_kind = match fill_command.paint.kind {
            Canvas2DPaintKind::Color => None,
            Canvas2DPaintKind::Pattern => Some(NativeKind::FillPattern),
            _ => Some(NativeKind::FillGradient),
        };
        let Some(fill) = self.fill_of_paint(
            composition,
            painting,
            &fill_command.paint,
            fill_command.compositing.global_alpha,
            command.payload,
        )?
        else {
            return Ok(paint_kind.unwrap_or(NativeKind::FillPath));
        };
        // A shape draw has no opacity, so a paint other than a color with an opacity fills the coverage of the path.
        let as_shape = matches!(fill, Fill::Color(_)) || fill.opacity() >= 1.0;
        let shape = ShapeOfPath::read(fill_command.shape, command.payload).filter(|_| as_shape);
        let mut shapes = Shapes::default();
        let kind = match shape {
            Some(shape) => {
                let matrix = shape
                    .transform
                    .map_or(self.state.matrix, |transform| multiply(self.state.matrix, transform));
                let shape_fill = |extra: AffineTransform| {
                    let local_to_command = shape.transform.map_or(extra, |transform| multiply(transform, extra));
                    fill.in_local_space(local_to_command)
                };
                match shape.shape {
                    Shape::Rect { x0, y0, x1, y1 } => {
                        let rect = sorted_rect(x0, y0, x1, y1);
                        let Some(fill) = shape_fill(AffineTransform::identity()) else {
                            return Ok(NativeKind::FillPath);
                        };
                        self.with_shape_context(composition, matrix, |context| {
                            shape_draws::fill_rect(context, rect, &fill, blend_mode, true, &mut shapes)
                        })
                        .map_err(Reason::of_leaf_fallback)?;
                        NativeKind::FillRect
                    }
                    Shape::RoundRect { x0, y0, x1, y1, radii } => {
                        let (rect, radii) = sorted_rounded_rect(x0, y0, x1, y1, radii);
                        let Some(fill) = shape_fill(AffineTransform::identity()) else {
                            return Ok(NativeKind::FillPath);
                        };
                        self.with_shape_context(composition, matrix, |context| {
                            shape_draws::fill_shape(context, rect, radii, &fill, blend_mode, &mut shapes)
                        })
                        .map_err(Reason::of_leaf_fallback)?;
                        NativeKind::FillRoundRect
                    }
                    Shape::Ellipse {
                        center,
                        radii,
                        rotation,
                        ..
                    } => {
                        if radii.width.is_nan() || radii.height.is_nan() || radii.width <= 0.0 || radii.height <= 0.0 {
                            return Ok(NativeKind::FillEllipse);
                        }
                        let turn = rotation_about(center, rotation);
                        let matrix = multiply(matrix, turn);
                        let Some(fill) = shape_fill(turn) else {
                            return Ok(NativeKind::FillPath);
                        };
                        let rect = Rect::new(
                            center.x - radii.width,
                            center.y - radii.height,
                            radii.width * 2.0,
                            radii.height * 2.0,
                        );
                        let corners = elliptical_corners(radii.width, radii.height);
                        self.with_shape_context(composition, matrix, |context| {
                            shape_draws::fill_shape(context, rect, corners, &fill, blend_mode, &mut shapes)
                        })
                        .map_err(Reason::of_leaf_fallback)?;
                        NativeKind::FillEllipse
                    }
                    Shape::Line { .. } => return Ok(NativeKind::FillPath),
                }
            }
            None => {
                let mut storage = Vec::new();
                let payload = payload_with_path_of_shape(command.command_type, command.payload, &mut storage);
                let bytes = span_bytes(payload, read_command::<Canvas2DFillPath>(payload).path_data);
                let path = Path::from_serialized_bytes(bytes);
                let Some(local) = shape_draws::path_bounds(&path) else {
                    return Ok(paint_kind.unwrap_or(NativeKind::FillPath));
                };
                let mut key = vec![b'f'];
                key.extend_from_slice(bytes);
                let fill_rule = fill_rule_of(fill_command.winding_rule);
                let coverage = self
                    .with_shape_context(composition, self.state.matrix, |context| {
                        shape_draws::path_coverage_sampled_where_edges_coincide(context, &key, fill_rule, local, &path)
                    })
                    .map_err(Reason::of_leaf_fallback)?;
                if let Some(coverage) = coverage {
                    let matrix = matrix_4x4(self.state.matrix);
                    let paint = fill
                        .paint(&mut composition.gradients().borrow_mut(), [0, 0], Some(&matrix))
                        .map_err(Reason::of_leaf_fallback)?;
                    shapes.draws.push(ShapeDraw::FillCoverage {
                        coverage,
                        paint,
                        opacity: fill.opacity(),
                        blend_mode,
                    });
                }
                NativeKind::FillPath
            }
        };
        let shadow = self.shadow_of_path(composition, command)?;
        let shadow_kind = self.push_shadow(composition, shadow, command.bounds);
        self.push_shapes(composition, shapes, command.bounds);
        Ok(shadow_kind.or(paint_kind).unwrap_or(kind))
    }

    fn stroke_path(
        &mut self,
        composition: &Rc<GpuComposition>,
        painting: &Canvas2DPainting<'_>,
        command: &CanvasDraw<'_>,
        use_fast_paths: bool,
    ) -> Result<NativeKind, Reason> {
        let stroke = read_command::<Canvas2DStrokePath>(command.payload);
        let blend_mode = native_blend_mode(stroke.compositing.compositing_and_blending_operator);
        let thickness = stroke.thickness;
        if !thickness.is_finite() {
            self.counters.invalid_stroke_data += 1;
            return Ok(NativeKind::StrokePath);
        }
        let paint_kind = match stroke.paint.kind {
            Canvas2DPaintKind::Color => None,
            Canvas2DPaintKind::Pattern => Some(NativeKind::StrokePattern),
            _ => Some(NativeKind::StrokeGradient),
        };
        if thickness <= 0.0 {
            return Ok(paint_kind.unwrap_or(NativeKind::StrokePath));
        }
        let Some(fill) = self.fill_of_paint(
            composition,
            painting,
            &stroke.paint,
            stroke.compositing.global_alpha,
            command.payload,
        )?
        else {
            return Ok(paint_kind.unwrap_or(NativeKind::StrokePath));
        };
        let Some(dash_array) = dashes_of(&stroke, command.payload) else {
            self.counters.invalid_stroke_data += 1;
            return Ok(NativeKind::StrokePath);
        };
        let has_dashes = !dash_array.is_empty();
        // The width of a stroke is in the coordinates of the draw. A transformed shape is stroked as a path in those coordinates.
        let shape = ShapeOfPath::read(stroke.shape, command.payload).filter(|shape| shape.transform.is_none());
        if use_fast_paths
            && !has_dashes
            && !stroke.compositing.has_shadow
            && let Some(shape) = shape
        {
            let matrix = self.state.matrix;
            if let Some(kind) = self.stroke_shape(composition, &shape, matrix, &stroke, &fill, blend_mode, command)? {
                return Ok(paint_kind.unwrap_or(kind));
            }
        }
        let bytes = span_bytes(command.payload, stroke.path_data);
        let path = Path::from_serialized_bytes(bytes);
        if use_fast_paths
            && !has_dashes
            && blend_mode == BlendMode::SourceOver
            && !stroke.compositing.has_shadow
            && matches!(stroke.cap_style, CapStyle::Butt | CapStyle::Square)
            && let Fill::Color(color) = fill
            && let Some(lines) = separate_lines_of(&path)
            && !shape_draws::has_coinciding_edges(&path)
            && self.stroke_lines_in_layer(composition, &lines, &stroke, color, command)?
        {
            return Ok(NativeKind::StrokeLines);
        }
        let shapes = self.stroke_outline(composition, &stroke, bytes, dash_array, fill, blend_mode)?;
        let shadow = self.shadow_of_path(composition, command)?;
        let shadow_kind = self.push_shadow(composition, shadow, command.bounds);
        self.push_shapes(composition, shapes, command.bounds);
        Ok(shadow_kind.or(paint_kind).unwrap_or(NativeKind::StrokePath))
    }

    /// A subpath without length is left out of the stroke so the stroker cannot add caps.
    fn stroke_outline(
        &self,
        composition: &Rc<GpuComposition>,
        stroke: &Canvas2DStrokePath,
        bytes: &[u8],
        dash_array: Vec<f32>,
        fill: Fill,
        blend_mode: BlendMode,
    ) -> Result<Shapes, Reason> {
        let path = Path::from_serialized_bytes(bytes);
        let pruned;
        let (path, bytes) = if stroke.cap_style != CapStyle::Butt && has_subpath_without_length(&path) {
            pruned = pruned_for_stroking(&path);
            (Path::from_serialized_bytes(&pruned), &pruned[..])
        } else {
            (path, bytes)
        };
        let mut key = vec![b'S'];
        key.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        key.extend_from_slice(bytes);
        let mut shapes = Shapes::default();
        self.with_shape_context(composition, self.state.matrix, |context| {
            shape_draws::stroke(
                context,
                shape_draws::Stroke {
                    path,
                    style: StrokeStyle {
                        thickness: stroke.thickness,
                        cap_style: stroke.cap_style,
                        join_style: stroke.join_style,
                        miter_limit: stroke.miter_limit,
                        dash_array,
                        dash_offset: stroke.dash_offset,
                    },
                    fill,
                    key: &key,
                    blend_mode,
                    // Samples of each pixel cost much more on large paths, so they are taken only where they show.
                    sampling: OverlapSampling::WhereEdgesCoincide,
                    margin: 0,
                },
                &mut shapes,
            )
        })
        .map_err(Reason::of_leaf_fallback)?;
        Ok(shapes)
    }

    /// The stroke of a line, a rect or a circle without dashes, where it is a rect or a ring. None for any other.
    #[allow(clippy::too_many_arguments)]
    fn stroke_shape(
        &mut self,
        composition: &Rc<GpuComposition>,
        shape: &ShapeOfPath,
        matrix: AffineTransform,
        stroke: &Canvas2DStrokePath,
        fill: &Fill,
        blend_mode: BlendMode,
        command: &CanvasDraw<'_>,
    ) -> Result<Option<NativeKind>, Reason> {
        let half = stroke.thickness / 2.0;
        let color = match fill {
            Fill::Color(color) => Some(*color),
            _ => None,
        };
        match shape.shape {
            Shape::Line { from, to } => {
                let reach = match stroke.cap_style {
                    CapStyle::Butt => 0.0,
                    CapStyle::Square => half,
                    _ => return Ok(None),
                };
                let (dx, dy) = (to.x - from.x, to.y - from.y);
                let length = ak::math::hypot(dx, dy);
                if length == 0.0 {
                    return Ok(Some(NativeKind::StrokeLine));
                }
                if !length.is_finite() {
                    return Ok(None);
                }
                let (cos, sin) = (dx / length, dy / length);
                let along = AffineTransform::new(cos, sin, -sin, cos, from.x, from.y);
                let rect = FloatRect::new(-reach, -half, length + 2.0 * reach, stroke.thickness);
                if fill.opacity() < 1.0 && color.is_none() {
                    return Ok(None);
                }
                let Some(fill) = fill.in_local_space(along) else {
                    return Ok(None);
                };
                let mut shapes = Shapes::default();
                self.with_shape_context(composition, multiply(matrix, along), |context| {
                    shape_draws::fill_rect(context, rect, &fill, blend_mode, true, &mut shapes)
                })
                .map_err(Reason::of_leaf_fallback)?;
                self.push_shapes(composition, shapes, command.bounds);
                Ok(Some(NativeKind::StrokeLine))
            }
            Shape::Rect { .. } | Shape::Ellipse { .. } => {
                let ring = shape_draws::ring_of_stroke(
                    shape,
                    stroke.thickness,
                    stroke.cap_style,
                    stroke.join_style,
                    stroke.miter_limit,
                );
                let (Some(color), Some((outer, outer_radii, inner, inner_radii))) = (color, ring) else {
                    return Ok(None);
                };
                self.push_ring(
                    composition,
                    matrix,
                    outer,
                    outer_radii,
                    inner,
                    inner_radii,
                    color,
                    blend_mode,
                    command,
                )?;
                Ok(Some(match shape.shape {
                    Shape::Rect { .. } => NativeKind::StrokeRect,
                    _ => NativeKind::StrokeCircle,
                }))
            }
            Shape::RoundRect { .. } => Ok(None),
        }
    }

    /// Each line is a turned rect that draws opaque into the layer. The layer blends once at overlapping pixels.
    fn stroke_lines_in_layer(
        &mut self,
        composition: &Rc<GpuComposition>,
        lines: &[(FloatPoint, FloatPoint)],
        stroke: &Canvas2DStrokePath,
        color: Color,
        command: &CanvasDraw<'_>,
    ) -> Result<bool, Reason> {
        let region = command
            .bounds
            .intersected(self.state.scissor)
            .intersected(rect_of_size(self.size));
        if region.is_empty() || color.alpha() == 0 {
            return Ok(true);
        }
        let half = stroke.thickness / 2.0;
        let reach = if stroke.cap_style == CapStyle::Square {
            half
        } else {
            0.0
        };
        let opaque = Fill::Color(Color((color.0 & 0x00ff_ffff) | 0xff00_0000));
        let mut shapes = Shapes::default();
        for &(from, to) in lines {
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            let length = ak::math::hypot(dx, dy);
            let (cos, sin) = (dx / length, dy / length);
            let along = AffineTransform::new(cos, sin, -sin, cos, from.x, from.y);
            let rect = FloatRect::new(-reach, -half, length + 2.0 * reach, stroke.thickness);
            self.with_shape_context(composition, multiply(self.state.matrix, along), |context| {
                shape_draws::fill_rect(context, rect, &opaque, BlendMode::SourceOver, true, &mut shapes)
            })
            .map_err(Reason::of_leaf_fallback)?;
        }
        let layers_waiting = self.list.borrow().draws.iter().filter(|draw| draw.is_layer()).count();
        if layers_waiting >= MOST_WAITING_LAYERS {
            self.render_pending(composition);
        }
        let Some(part) = composition.layer_part(region, self.size) else {
            return Ok(false);
        };
        let Some(layer) = composition.take_layer_part_texture(part) else {
            return Ok(false);
        };
        let scissor = shape_draws::to_gpu_int_rect(region);
        let mut draws = vec![Draw::SetScissor(Some(scissor)), Draw::Clear(GpuColor::default())];
        draws.extend(shapes.draws.iter().map(|draw| draw.as_draw(None)));
        composition.render_part(&layer, part.part, &draws);
        let rect = Rect::new(
            region.x as f32,
            region.y as f32,
            region.width as f32,
            region.height as f32,
        );
        let draw = PendingDraw {
            leaf: Leaf::Image {
                texture: layer,
                source: Rect::new(
                    rect.x - part.part.x as f32,
                    rect.y - part.part.y as f32,
                    rect.width,
                    rect.height,
                ),
                destination: rect,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                constraint: SourceConstraint::Strict,
                opacity: f32::from(color.alpha()) / 255.0,
                blend_mode: BlendMode::SourceOver,
                is_layer: true,
            },
            scissor: self.state.scissor,
            clip: self.state.clip.clone(),
        };
        self.push(composition, draw, region);
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_ring(
        &mut self,
        composition: &Rc<GpuComposition>,
        matrix: AffineTransform,
        outer: Rect,
        outer_radii: CornerRadii,
        inner: Rect,
        inner_radii: CornerRadii,
        color: Color,
        blend_mode: BlendMode,
        command: &CanvasDraw<'_>,
    ) -> Result<(), Reason> {
        if inner.width.is_nan() || inner.height.is_nan() || inner.width <= 0.0 || inner.height <= 0.0 {
            let mut shapes = Shapes::default();
            self.with_shape_context(composition, matrix, |context| {
                shape_draws::fill_shape(
                    context,
                    outer,
                    outer_radii,
                    &Fill::Color(color),
                    blend_mode,
                    &mut shapes,
                )
            })
            .map_err(Reason::of_leaf_fallback)?;
            self.push_shapes(composition, shapes, command.bounds);
            return Ok(());
        }
        let ring = RoundedRectRing {
            outer: RoundedRect {
                rect: outer,
                radii: outer_radii,
            },
            inner: RoundedRect {
                rect: inner,
                radii: inner_radii,
            },
            transform: transform_of(matrix),
            paint: Paint::Color(GpuColor::from_argb(color.0)),
            blend_mode,
        };
        let draw = PendingDraw {
            leaf: Leaf::Ring(ring),
            scissor: self.state.scissor,
            clip: self.state.clip.clone(),
        };
        self.push(composition, draw, command.bounds);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_image(
        &mut self,
        composition: &Rc<GpuComposition>,
        texture: Texture,
        source: FloatRect,
        destination: FloatRect,
        scaling_mode: libgfx_rust::ScalingMode,
        global_alpha: f32,
        blend_mode: BlendMode,
        bounds: IntRect,
        layer_operator: Option<BlendMode>,
    ) -> Result<(), Reason> {
        // The global alpha of an image is in 8 bits.
        let opacity = f32::from((global_alpha * 255.0) as u8) / 255.0;
        if layer_operator.is_some_and(|mode| mode != BlendMode::Source)
            && self.push_image_as_pattern(
                composition,
                &texture,
                source,
                destination,
                scaling_mode,
                opacity,
                bounds,
            )?
        {
            return Ok(());
        }
        let draw = PendingDraw {
            leaf: Leaf::Image {
                texture,
                source: Rect::new(source.x, source.y, source.width, source.height),
                destination: Rect::new(destination.x, destination.y, destination.width, destination.height),
                transform: transform_of(self.state.matrix),
                filter: crate::surfaces::image_draws::filter_of(scaling_mode),
                constraint: SourceConstraint::Strict,
                opacity,
                blend_mode,
                is_layer: false,
            },
            scissor: self.state.scissor,
            clip: self
                .state
                .clip
                .clone()
                .filter(|_| layer_operator != Some(BlendMode::Source)),
        };
        self.push(composition, draw, bounds);
        Ok(())
    }

    fn push_image_parts(
        &mut self,
        composition: &Rc<GpuComposition>,
        draw: &Canvas2DDrawImageFrame,
        bounds: IntRect,
        layer_operator: Option<BlendMode>,
    ) -> Result<(), Reason> {
        let target = self.pixels.to_xyz_d50;
        let mut parts =
            composition.canvas_image_parts(self.client, draw.frame_id.0, target.is_some() && !self.pixels.linear);
        if parts.is_empty() {
            self.count_image_failure(ImageFallback::TooLarge);
            return Ok(());
        }
        if let Some(target) = target.filter(|_| self.pixels.linear) {
            for part in &mut parts {
                let Ok(texture) = part.texture.in_linear_light(&target) else {
                    self.count_image_failure(ImageFallback::ColorSpace);
                    return Ok(());
                };
                part.texture = texture;
            }
        }
        let [sx, sy] = parts[0].scale;
        self.counters.image_coarse_draws += u64::from([sx, sy] != [1.0; 2]);
        let source = FloatRect::new(
            draw.src_rect.x * sx,
            draw.src_rect.y * sy,
            draw.src_rect.width * sx,
            draw.src_rect.height * sy,
        );
        let blend_mode = native_blend_mode(draw.compositing.compositing_and_blending_operator);
        if let Some(part) = parts.iter().find(|part| {
            let rect = part.rect;
            source.x >= rect.x as f32
                && source.y >= rect.y as f32
                && source.right() <= rect.right() as f32
                && source.bottom() <= rect.bottom() as f32
        }) {
            let local = FloatRect::new(
                source.x - part.rect.x as f32 + part.inset[0] as f32,
                source.y - part.rect.y as f32 + part.inset[1] as f32,
                source.width,
                source.height,
            );
            return self.push_image(
                composition,
                part.texture.clone(),
                local,
                draw.dst_rect,
                draw.scaling_mode,
                draw.compositing.global_alpha,
                blend_mode,
                bounds,
                layer_operator,
            );
        }
        let filter = crate::surfaces::image_draws::filter_of(draw.scaling_mode);
        let destination = draw.dst_rect;
        let place_x = |x: f32| destination.x + (x - source.x) / source.width * destination.width;
        let place_y = |y: f32| destination.y + (y - source.y) / source.height * destination.height;
        let transform = transform_of(self.state.matrix);
        let opacity = f32::from((draw.compositing.global_alpha * 255.0) as u8) / 255.0;
        let clip = self
            .state
            .clip
            .clone()
            .filter(|_| layer_operator != Some(BlendMode::Source));
        for part in parts {
            let rect = part.rect;
            let left = source.x.max(rect.x as f32);
            let top = source.y.max(rect.y as f32);
            let right = source.right().min(rect.right() as f32);
            let bottom = source.bottom().min(rect.bottom() as f32);
            if left >= right || top >= bottom {
                continue;
            }
            let origin_x = rect.x as f32 - part.inset[0] as f32;
            let origin_y = rect.y as f32 - part.inset[1] as f32;
            let (x, y) = (place_x(left), place_y(top));
            let draw = PendingDraw {
                leaf: Leaf::Image {
                    texture: part.texture,
                    source: Rect::new(left - origin_x, top - origin_y, right - left, bottom - top),
                    destination: Rect::new(x, y, place_x(right) - x, place_y(bottom) - y),
                    transform,
                    filter,
                    constraint: SourceConstraint::Subset(Rect::new(
                        source.x - origin_x,
                        source.y - origin_y,
                        source.width,
                        source.height,
                    )),
                    opacity,
                    blend_mode,
                    is_layer: false,
                },
                scissor: self.state.scissor,
                clip: clip.clone(),
            };
            self.push(composition, draw, bounds);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn push_image_as_pattern(
        &mut self,
        composition: &Rc<GpuComposition>,
        texture: &Texture,
        source: FloatRect,
        destination: FloatRect,
        scaling_mode: libgfx_rust::ScalingMode,
        opacity: f32,
        bounds: IntRect,
    ) -> Result<bool, Reason> {
        let blend_mode = BlendMode::SourceOver;
        let matrix = self.state.matrix;
        let [left, top, right, bottom] = map_rect(
            matrix,
            [destination.x, destination.y, destination.right(), destination.bottom()],
        );
        let whole_pixels = is_scale_translate(matrix)
            && [left, top, right, bottom]
                .iter()
                .all(|edge| edge.is_finite() && *edge == edge.floor());
        let texel_for_pixel = whole_pixels && right - left == source.width.abs() && bottom - top == source.height.abs();
        let smooth = !matches!(
            scaling_mode,
            libgfx_rust::ScalingMode::None | libgfx_rust::ScalingMode::NearestNeighbor
        );
        // A rect of whole pixels has the same pixels with antialiasing and without, so its coverage can carry the opacity of the image.
        if (!smooth && !texel_for_pixel) || (opacity < 1.0 && !whole_pixels) || texture.is_converted() {
            return Ok(false);
        }
        let destination = sorted_rect(destination.x, destination.y, destination.right(), destination.bottom());
        let Some(fill) = gradient_draws::image_fill(texture, source, destination, opacity) else {
            return Ok(false);
        };
        let mut shapes = Shapes::default();
        if opacity >= 1.0 {
            self.with_shape_context(composition, matrix, |context| {
                shape_draws::fill_rect(context, destination, &fill, blend_mode, false, &mut shapes)
            })
            .map_err(Reason::of_leaf_fallback)?;
        } else {
            let mut path = Path::new();
            path.move_to(FloatPoint {
                x: destination.x,
                y: destination.y,
            });
            path.line_to(FloatPoint {
                x: destination.right(),
                y: destination.y,
            });
            path.line_to(FloatPoint {
                x: destination.right(),
                y: destination.bottom(),
            });
            path.line_to(FloatPoint {
                x: destination.x,
                y: destination.bottom(),
            });
            path.close();
            let Some(local) = shape_draws::path_bounds(&path) else {
                return Ok(false);
            };
            let mut key = vec![b'f'];
            key.extend_from_slice(&path.serialize_to_bytes());
            let coverage = self
                .with_shape_context(composition, matrix, |context| {
                    shape_draws::path_coverage_sampled_where_edges_coincide(
                        context,
                        &key,
                        compositor_renderer::FillRule::NonZero,
                        local,
                        &path,
                    )
                })
                .map_err(Reason::of_leaf_fallback)?;
            if let Some(coverage) = coverage {
                let paint = fill
                    .paint(
                        &mut composition.gradients().borrow_mut(),
                        [0, 0],
                        Some(&matrix_4x4(matrix)),
                    )
                    .map_err(Reason::of_leaf_fallback)?;
                shapes.draws.push(ShapeDraw::FillCoverage {
                    coverage,
                    paint,
                    opacity,
                    blend_mode,
                });
            }
        }
        if shapes.draws.len() != 1 {
            return Ok(false);
        }
        let draw = PendingDraw {
            leaf: Leaf::Shape(shapes.draws.remove(0)),
            scissor: self.state.scissor,
            clip: None,
        };
        self.push(composition, draw, bounds);
        Ok(true)
    }

    /// The view converts the source pixels into this canvas's color space. An opaque canvas keeps its stored alpha bytes.
    fn texture_in_own_pixels(&self, texture: Texture, pixels: CanvasPixels) -> Result<Texture, Reason> {
        if pixels.same_color_space(&self.pixels) {
            return Ok(texture);
        }
        if let (Some(target), true) = (self.pixels.to_xyz_d50, self.pixels.linear) {
            // Into linear light, through the texels converted to sRGB.
            let in_srgb = match color_space_into(pixels.color_space(), None).ok_or(Reason::SourceCanvas)? {
                ColorSpace::Srgb => texture,
                color_space => texture
                    .with_color_space(&color_space)
                    .map_err(|_| Reason::SourceCanvas)?,
            };
            return in_srgb.in_linear_light(&target).map_err(|_| Reason::SourceCanvas);
        }
        let color_space = color_space_into(pixels.color_space(), self.pixels.to_xyz_d50).ok_or(Reason::SourceCanvas)?;
        texture.with_color_space(&color_space).map_err(|_| Reason::SourceCanvas)
    }

    fn copy_of_itself(&mut self, composition: &Rc<GpuComposition>) -> Result<Texture, Reason> {
        let texture = composition
            .canvas_texture(&self.surface)
            .map_err(|_| Reason::SourceCanvas)?;
        let copy = match &self.copy_of_itself {
            Some(copy) => copy.clone(),
            None => {
                let copy = composition
                    .take_layer_texture(self.surface.size())
                    .ok_or(Reason::SourceCanvas)?;
                self.copy_of_itself = Some(copy.clone());
                copy
            }
        };
        let size = self.surface.size();
        let whole = Rect::new(0.0, 0.0, size.width as f32, size.height as f32);
        composition.render(
            &copy,
            &[Draw::DrawTexture {
                texture: &texture,
                source: whole,
                destination: whole,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                opacity: 1.0,
                blend_mode: BlendMode::Source,
                opaque: false,
            }],
        );
        Ok(copy)
    }

    fn with_shape_context<T>(
        &self,
        composition: &GpuComposition,
        matrix: AffineTransform,
        make: impl FnOnce(&mut ShapeContext<'_>) -> T,
    ) -> T {
        let mut coverages = composition.coverages().borrow_mut();
        let mut gradients = composition.gradients().borrow_mut();
        let mut context = ShapeContext {
            matrix: matrix_4x4(matrix),
            scissor: self.state.scissor,
            target: rect_of_size(self.size),
            coverages: &mut coverages,
            path_parts: true,
            gradients: &mut gradients,
            dither_origin: [0, 0],
            pattern: None,
        };
        make(&mut context)
    }

    fn push_shapes(&mut self, composition: &Rc<GpuComposition>, shapes: Shapes, bounds: IntRect) {
        for draw in shapes.draws {
            let draw = PendingDraw {
                leaf: Leaf::Shape(draw),
                scissor: self.state.scissor,
                clip: self.state.clip.clone(),
            };
            self.push(composition, draw, bounds);
        }
    }

    /// The shadow offset is in canvas pixels. Blur sigma is half the canvas `shadowBlur` value.
    fn shadow_of_path(
        &self,
        composition: &Rc<GpuComposition>,
        command: &CanvasDraw<'_>,
    ) -> Result<Option<ShadowDraw>, Reason> {
        let (compositing, paint) = match command.command_type {
            DisplayListCommandType::Canvas2DFillPath => {
                let fill = read_command::<Canvas2DFillPath>(command.payload);
                (fill.compositing, fill.paint)
            }
            _ => {
                let stroke = read_command::<Canvas2DStrokePath>(command.payload);
                (stroke.compositing, stroke.paint)
            }
        };
        if !compositing.has_shadow {
            return Ok(None);
        }
        if let Some(reason) = shadow_fallback(command.command_type, command.payload) {
            return Err(reason);
        }
        let paint_alpha = match paint.kind {
            Canvas2DPaintKind::Color => f32::from(paint.color.alpha()) / 255.0,
            _ => 1.0,
        } * compositing.global_alpha.clamp(0.0, 1.0);
        let mut storage = Vec::new();
        let payload = payload_with_path_of_shape(command.command_type, command.payload, &mut storage);
        if command.command_type == DisplayListCommandType::Canvas2DFillPath {
            let fill = read_command::<Canvas2DFillPath>(payload);
            let bytes = span_bytes(payload, fill.path_data);
            let path = Path::from_serialized_bytes(bytes);
            let Some(local) = shape_draws::path_bounds(&path) else {
                return Ok(None);
            };
            let mut key = vec![b'f'];
            key.extend_from_slice(bytes);
            return self.shadow_of_coverage(composition, &compositing, paint_alpha, |context, margin| {
                shape_draws::path_coverage(context, &key, fill_rule_of(fill.winding_rule), local, margin, || {
                    Some(path_elements(
                        path.verbs().iter().copied(),
                        path.points(),
                        path.conic_weights(),
                    ))
                })
            });
        }
        let stroke = read_command::<Canvas2DStrokePath>(payload);
        let bytes = span_bytes(payload, stroke.path_data);
        let pruned;
        let path = Path::from_serialized_bytes(bytes);
        let bytes = if stroke.cap_style != CapStyle::Butt && has_subpath_without_length(&path) {
            pruned = pruned_for_stroking(&path);
            &pruned[..]
        } else {
            bytes
        };
        let dash_array: Vec<f32> = span_bytes(payload, stroke.dash_array)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes))
            .collect();
        let mut key = vec![b'S'];
        key.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        key.extend_from_slice(bytes);
        self.shadow_of_coverage(composition, &compositing, paint_alpha, |context, margin| {
            let mut shapes = Shapes::default();
            shape_draws::stroke(
                context,
                shape_draws::Stroke {
                    path: Path::from_serialized_bytes(bytes),
                    style: StrokeStyle {
                        thickness: stroke.thickness,
                        cap_style: stroke.cap_style,
                        join_style: stroke.join_style,
                        miter_limit: stroke.miter_limit,
                        dash_array,
                        dash_offset: stroke.dash_offset,
                    },
                    fill: Fill::Color(Color(0xff00_0000)),
                    key: &key,
                    blend_mode: BlendMode::SourceOver,
                    sampling: OverlapSampling::WhereEdgesCoincide,
                    margin,
                },
                &mut shapes,
            )?;
            Ok(match shapes.draws.pop() {
                Some(ShapeDraw::FillCoverage { coverage, .. }) => Some(coverage),
                _ => None,
            })
        })
    }

    /// The shadow of a fill or a stroke in one alpha, whose coverage `coverage_of` makes in a context under the matrix
    /// moved by the offset of the shadow in pixels, with a margin for the blur: that coverage blurred with a sigma of
    /// half the blur, in the color of the shadow times the alpha of the paint, see `shadow_of_path()`.
    fn shadow_of_coverage(
        &self,
        composition: &Rc<GpuComposition>,
        compositing: &Canvas2DCompositing,
        paint_alpha: f32,
        coverage_of: impl FnOnce(
            &mut ShapeContext<'_>,
            i32,
        ) -> Result<Option<Rc<compositor_renderer::Coverage>>, LeafFallback>,
    ) -> Result<Option<ShadowDraw>, Reason> {
        if !compositing.has_shadow {
            return Ok(None);
        }
        let shadow = compositing.shadow;
        let color = shadow_color(shadow.color, paint_alpha);
        if color.alpha == 0 {
            return Ok(None);
        }
        let sigma = shadow.blur / 2.0;
        if sigma > shadow_draws::LARGEST_SIGMA {
            return Err(Reason::Shadow);
        }
        let margin = (3.0 * sigma).ceil().clamp(0.0, 4096.0) as i32 + 1;
        let moved = multiply(
            AffineTransform::new(1.0, 0.0, 0.0, 1.0, shadow.offset_x, shadow.offset_y),
            self.state.matrix,
        );
        let coverage = self
            .with_shape_context(composition, moved, |context| coverage_of(context, margin))
            .map_err(|_| Reason::Shadow)?;
        let Some(coverage) = coverage else {
            return Ok(None);
        };
        let draw = ShadowDraw {
            shape: ShadowDrawShape::Coverage(coverage),
            transform: Transform::IDENTITY,
            sigma,
            color,
            clip: ShadowDrawClip::None,
            cache_cost: None,
            device_sigma: sigma,
        };
        shadow_draws::renderer_draws(&draw, self.state.scissor).map_err(|_| Reason::Shadow)?;
        Ok(Some(draw))
    }

    /// The masks of the glyphs move by the shadow offset, which is in whole pixels.
    fn shadow_of_glyphs(
        &self,
        compositing: &Canvas2DCompositing,
        color: Color,
        masks: &[PlacedMask],
    ) -> Result<Option<ShadowDraw>, Reason> {
        if !compositing.has_shadow || masks.is_empty() {
            return Ok(None);
        }
        let shadow = compositing.shadow;
        let shadow_color = shadow_color(shadow.color, f32::from(color.alpha()) / 255.0);
        if shadow_color.alpha == 0 {
            return Ok(None);
        }
        // A shadow blurs coverage, which masks in color do not hold.
        if masks.iter().any(|mask| mask.format != GlyphMaskFormat::Coverage) {
            return Err(Reason::Shadow);
        }
        let (dx, dy) = (shadow.offset_x as i32, shadow.offset_y as i32);
        let placements = masks
            .iter()
            .map(|mask| MaskPlacement {
                location: mask.location,
                x: mask.x + dx,
                y: mask.y + dy,
            })
            .collect();
        let sigma = shadow.blur / 2.0;
        let draw = ShadowDraw {
            shape: ShadowDrawShape::Masks(placements),
            transform: Transform::IDENTITY,
            sigma,
            color: shadow_color,
            clip: ShadowDrawClip::None,
            cache_cost: None,
            device_sigma: sigma,
        };
        shadow_draws::renderer_draws(&draw, self.state.scissor).map_err(|_| Reason::Shadow)?;
        Ok(Some(draw))
    }

    fn push_shadow(
        &mut self,
        composition: &Rc<GpuComposition>,
        shadow: Option<ShadowDraw>,
        bounds: IntRect,
    ) -> Option<NativeKind> {
        let draw = PendingDraw {
            leaf: Leaf::Shadow(shadow?),
            scissor: self.state.scissor,
            clip: self.state.clip.clone(),
        };
        self.push(composition, draw, bounds);
        Some(NativeKind::WithShadow)
    }

    fn push(&mut self, composition: &Rc<GpuComposition>, draw: PendingDraw, bounds: IntRect) {
        if !draw.needs_parts(composition) {
            self.list.borrow_mut().push(composition, draw, bounds);
            return;
        }
        self.render_pending(composition);
        let (surface, target) = {
            let mut list = self.list.borrow_mut();
            list.renders += 1;
            (list.surface.clone(), list.layer_target.clone())
        };
        render_draws(
            composition,
            &surface,
            target.as_ref(),
            std::slice::from_ref(&draw),
            bounds,
        );
    }

    fn render_pending(&mut self, composition: &GpuComposition) {
        render_canvas_draw_list(&self.list, composition);
    }
}

pub struct CanvasDrawList {
    surface: Rc<PaintingSurface>,
    draws: Vec<PendingDraw>,
    bounds: IntRect,
    budget: ListBudget,
    budget_clip: Option<Rc<NativeClip>>,
    renders: u64,
    /// The number of the play of a canvas in which the player last played, by which the canvases that played least
    /// recently go back to memory first.
    last_play: u64,
    /// Where the draws render while the player draws into a layer, see `CanvasPlayer::draw_through_layer()`, in place
    /// of the texture of the canvas.
    layer_target: Option<Texture>,
}

const MOST_WAITING_DRAWS: usize = 4096;

const MOST_PATTERN_COPIES: usize = 4;

/// The most layers that a list of a canvas holds before it renders, see `CanvasPlayer::stroke_lines_in_layer()`.
const MOST_WAITING_LAYERS: usize = 4;

impl CanvasDrawList {
    pub fn surface(&self) -> &Rc<PaintingSurface> {
        &self.surface
    }

    pub fn is_empty(&self) -> bool {
        self.draws.is_empty()
    }

    pub fn last_play(&self) -> u64 {
        self.last_play
    }

    fn push(&mut self, composition: &GpuComposition, draw: PendingDraw, bounds: IntRect) {
        let cost_of = |counted_clip: &Option<Rc<NativeClip>>| {
            let mut cost = ListBudget::default();
            match &draw.leaf {
                Leaf::Shape(shape) => {
                    cost.coverage_bytes = shape.coverage_bytes();
                    cost.gradient_texels = shape.gradient_texels();
                }
                Leaf::Ring(_) => cost.clip_data_texels = RING_DATA_TEXELS,
                Leaf::Shadow(shadow) => {
                    cost.coverage_bytes = shadow.coverage_bytes();
                    cost.shadow_texels = shadow.region_texels(draw.scissor);
                }
                Leaf::Image { .. } | Leaf::Clear(_) | Leaf::Masks { .. } => {}
                Leaf::Filtered { region, .. } => {
                    cost.shadow_texels = u64::from(region.width.max(0) as u32) * u64::from(region.height.max(0) as u32);
                }
            }
            if let Some(clip) = &draw.clip
                && !counted_clip.as_ref().is_some_and(|counted| Rc::ptr_eq(counted, clip))
            {
                cost.add_clip(clip);
            }
            cost
        };
        let mut cost = cost_of(&self.budget_clip);
        let mut total = self.budget;
        total.add(&cost);
        let fits =
            self.draws.is_empty() || (total.fits(&composition.list_budget()) && self.draws.len() < MOST_WAITING_DRAWS);
        if !fits {
            let waiting = std::mem::take(&mut self.draws);
            let bounds_so_far = std::mem::take(&mut self.bounds);
            render_draws(
                composition,
                &self.surface,
                self.layer_target.as_ref(),
                &waiting,
                bounds_so_far,
            );
            self.renders += 1;
            self.budget = ListBudget::default();
            self.budget_clip = None;
            cost = cost_of(&None);
        }
        if draw.clip.is_some() {
            self.budget_clip = draw.clip.clone();
        }
        self.budget.add(&cost);
        self.bounds = self.bounds.united(bounds.intersected(draw.scissor));
        self.draws.push(draw);
    }
}

pub fn render_canvas_draw_list(list: &RefCell<CanvasDrawList>, composition: &GpuComposition) {
    // The draws leave the list first: the render can make the composition render the lists that wait.
    let Ok(mut list_now) = list.try_borrow_mut() else {
        return;
    };
    if list_now.draws.is_empty() {
        return;
    }
    let draws = std::mem::take(&mut list_now.draws);
    let bounds = std::mem::take(&mut list_now.bounds);
    list_now.budget = ListBudget::default();
    list_now.budget_clip = None;
    list_now.renders += 1;
    let surface = list_now.surface.clone();
    let layer_target = list_now.layer_target.clone();
    drop(list_now);
    render_draws(composition, &surface, layer_target.as_ref(), &draws, bounds);
}

fn render_draws(
    composition: &GpuComposition,
    surface: &PaintingSurface,
    layer: Option<&Texture>,
    pending: &[PendingDraw],
    bounds: IntRect,
) {
    let texture = match layer {
        Some(layer) => layer.clone(),
        None => match composition.texture_for_canvas_draws(surface) {
            Some(texture) => texture,
            None => return,
        },
    };
    let mut clips: Vec<Rc<NativeClip>> = Vec::new();
    for draw in pending {
        if let Some(clip) = &draw.clip
            && !clips.iter().any(|known| Rc::ptr_eq(known, clip))
        {
            clips.push(clip.clone());
        }
    }
    let elements: Vec<Vec<ClipElement<'_>>> = clips
        .iter()
        .map(|clip| clip.elements.iter().map(NativeElement::as_element).collect())
        .collect();
    let renderer_clips: Vec<Clip<'_>> = elements.iter().map(|elements| Clip { elements }).collect();
    let patterns: Vec<_> = pending
        .iter()
        .map(|draw| match &draw.leaf {
            Leaf::Shape(shape) => shape.pattern(),
            _ => None,
        })
        .collect();
    let glyphs = composition.glyphs();
    let shadows: Vec<_> = pending
        .iter()
        .map(|draw| match &draw.leaf {
            Leaf::Shadow(shadow) => Some(shadow.as_shadow(glyphs.atlas())),
            _ => None,
        })
        .collect();
    let graphs: Vec<_> = pending
        .iter()
        .map(|draw| match &draw.leaf {
            Leaf::Filtered { graph, .. } => Some(graph.graph()),
            _ => None,
        })
        .collect();
    let filtered: Vec<_> = pending
        .iter()
        .zip(&graphs)
        .map(|(draw, graph)| match (&draw.leaf, graph) {
            (
                Leaf::Filtered {
                    layer,
                    texels,
                    region,
                    blend_mode,
                    ..
                },
                Some(graph),
            ) => Some(FilteredTexture {
                texture: layer,
                source: shape_draws::to_gpu_int_rect(*texels),
                x: region.x,
                y: region.y,
                graph,
                opacity: 1.0,
                blend_mode: *blend_mode,
            }),
            _ => None,
        })
        .collect();
    let mut draws = Vec::with_capacity(pending.len() * 2);
    let mut scissor = None;
    let mut clip_index = None;
    for (((draw, pattern), shadow), filtered) in pending.iter().zip(&patterns).zip(&shadows).zip(&filtered) {
        let draw_scissor = shape_draws::to_gpu_int_rect(draw.scissor);
        if scissor != Some(draw_scissor) {
            draws.push(Draw::SetScissor(Some(draw_scissor)));
            scissor = Some(draw_scissor);
        }
        let index = draw
            .clip
            .as_ref()
            .and_then(|clip| clips.iter().position(|known| Rc::ptr_eq(known, clip)));
        if clip_index != Some(index) {
            draws.push(Draw::SetClip(index.map(|index| &renderer_clips[index])));
            clip_index = Some(index);
        }
        if let (Leaf::Shadow(leaf), Some(shadow)) = (&draw.leaf, shadow) {
            leaf.push_draws(shadow, glyphs.atlas(), &mut draws);
            continue;
        }
        if let Some(filtered) = filtered {
            draws.push(Draw::DrawFiltered(filtered));
            continue;
        }
        if let Leaf::Masks {
            masks,
            color,
            blend_mode,
        } = &draw.leaf
        {
            draws.extend(masks.iter().map(|mask| Draw::DrawMask {
                atlas: glyphs.atlas_of(mask.format),
                location: mask.location,
                x: mask.x,
                y: mask.y,
                color: *color,
                opacity: 1.0,
                blend_mode: *blend_mode,
            }));
            continue;
        }
        draws.push(leaf_draw(&draw.leaf, pattern.as_ref()));
    }
    if let [draw] = pending
        && draw.needs_parts(composition)
    {
        let scissor = bounds.intersected(draw.scissor);
        let step = (composition.max_texture_side() as i32).min(2048);
        let budget = composition.list_budget();
        let mut parts = Vec::new();
        for y in (scissor.y..scissor.bottom()).step_by(step as usize) {
            for x in (scissor.x..scissor.right()).step_by(step as usize) {
                parts.push(IntRect::new(
                    x,
                    y,
                    step.min(scissor.right() - x),
                    step.min(scissor.bottom() - y),
                ));
                while let Some(part) = parts.pop() {
                    let (shape_bytes, clip_bytes) = draw.coverage_bytes_in(part);
                    let scissor = Draw::SetScissor(Some(shape_draws::to_gpu_int_rect(part)));
                    if let Some(clip) = draw.clip.as_deref() {
                        let analytic_over_budget = clip.data_texels() > budget.clip_data_texels;
                        if analytic_over_budget
                            || (clip_bytes != 0 && shape_bytes.saturating_add(clip_bytes) > budget.coverage_bytes)
                        {
                            let mut bounded = NativeClip {
                                elements: clip.elements.clone(),
                                bounds: part,
                            };
                            if bounded.reduce_to_mask(composition, analytic_over_budget)
                                && shape_bytes.saturating_add(bounded.coverage_bytes()) <= budget.coverage_bytes
                            {
                                let elements: Vec<_> = bounded.elements.iter().map(NativeElement::as_element).collect();
                                let clip = Clip { elements: &elements };
                                let mut part_draws = vec![scissor, Draw::SetClip(Some(&clip))];
                                part_draws.extend_from_slice(&draws[2..]);
                                composition.render(&texture, &part_draws);
                                continue;
                            }
                            if let Some((first, second)) = split_rect(part) {
                                parts.extend([second, first]);
                            } else {
                                composition.count_omitted_clip_mask();
                            }
                            continue;
                        }
                    }
                    if shape_bytes > budget.coverage_bytes
                        && let Some((first, second)) = split_rect(part)
                    {
                        parts.extend([second, first]);
                        continue;
                    }
                    draws[0] = scissor;
                    composition.render(&texture, &draws);
                }
            }
        }
    } else {
        composition.render(&texture, &draws);
    }
    drop(draws);
    drop(filtered);
    drop(graphs);
    drop(glyphs);
    for draw in pending {
        match &draw.leaf {
            Leaf::Image {
                texture,
                is_layer: true,
                ..
            }
            | Leaf::Filtered {
                layer: texture,
                spares_layer: true,
                ..
            } => composition.spare_texture(texture.clone()),
            _ => {}
        }
    }
    if layer.is_none() {
        GpuComposition::canvas_texture_written(surface, bounds);
    }
}

/// The part of the source rect inside a picture of the given size, and the part of the destination rect that it draws
/// to, which is clipped in the same proportion. None where no part is inside.
fn clip_to_picture(source: FloatRect, destination: FloatRect, picture: [f32; 2]) -> Option<(FloatRect, FloatRect)> {
    if ![source.x, source.y, source.width, source.height]
        .into_iter()
        .all(f32::is_finite)
    {
        return None;
    }
    let (left, top) = (source.x.max(0.0), source.y.max(0.0));
    let right = (source.x + source.width).min(picture[0]);
    let bottom = (source.y + source.height).min(picture[1]);
    if left >= right || top >= bottom {
        return None;
    }
    let (scale_x, scale_y) = (destination.width / source.width, destination.height / source.height);
    Some((
        FloatRect::new(left, top, right - left, bottom - top),
        FloatRect::new(
            destination.x + (left - source.x) * scale_x,
            destination.y + (top - source.y) * scale_y,
            (right - left) * scale_x,
            (bottom - top) * scale_y,
        ),
    ))
}

fn leaf_draw<'a>(leaf: &'a Leaf, pattern: Option<&'a compositor_renderer::Pattern<'a>>) -> Draw<'a> {
    match leaf {
        Leaf::Shape(shape) => shape.as_draw(pattern),
        Leaf::Ring(ring) => Draw::FillRoundedRectRing(ring),
        Leaf::Image {
            texture,
            source,
            destination,
            transform,
            filter,
            constraint,
            opacity,
            blend_mode,
            ..
        } => Draw::DrawImage {
            texture,
            source: *source,
            destination: *destination,
            transform: *transform,
            filter: *filter,
            constraint: *constraint,
            antialias: false,
            clip: None,
            opacity: *opacity,
            blend_mode: *blend_mode,
        },
        Leaf::Clear(color) => Draw::Clear(*color),
        Leaf::Masks { .. } | Leaf::Shadow(_) | Leaf::Filtered { .. } => {
            unreachable!("masks, shadows and filtered layers are drawn apart")
        }
    }
}

fn clip_to(state: &mut DrawState, clip: &Canvas2DClipPath, payload: &[u8], composition: &Rc<GpuComposition>) {
    let shape = ShapeOfPath::read(clip.shape, payload);
    let matrix = shape
        .and_then(|shape| shape.transform)
        .map_or(state.matrix, |transform| multiply(state.matrix, transform));
    let element: NativeShape = match shape.map(|shape| shape.shape) {
        Some(Shape::Rect { x0, y0, x1, y1 }) => {
            let rect = sorted_rect(x0, y0, x1, y1);
            let local = [rect.x, rect.y, rect.right(), rect.bottom()];
            if is_scale_translate(matrix) {
                let mapped = map_rect(matrix, local);
                let whole = mapped.iter().all(|edge| edge.is_finite() && *edge == edge.floor());
                if whole {
                    let pixels = IntRect::new(
                        mapped[0] as i32,
                        mapped[1] as i32,
                        (mapped[2] - mapped[0]) as i32,
                        (mapped[3] - mapped[1]) as i32,
                    );
                    state.scissor = state.scissor.intersected(pixels);
                    return;
                }
            }
            rounded_rect_shape(
                &matrix_4x4(matrix),
                Rect::new(rect.x, rect.y, rect.width, rect.height),
                CornerRadii::default(),
            )
        }
        Some(Shape::RoundRect { x0, y0, x1, y1, radii }) => {
            let (rect, radii) = sorted_rounded_rect(x0, y0, x1, y1, radii);
            rounded_rect_shape(&matrix_4x4(matrix), rect, radii)
        }
        Some(Shape::Ellipse {
            center,
            radii,
            rotation,
            ..
        }) => {
            if radii.width.is_nan() || radii.height.is_nan() || radii.width <= 0.0 || radii.height <= 0.0 {
                state.scissor = IntRect::default();
                return;
            }
            let matrix = multiply(matrix, rotation_about(center, rotation));
            let rect = Rect::new(
                center.x - radii.width,
                center.y - radii.height,
                radii.width * 2.0,
                radii.height * 2.0,
            );
            rounded_rect_shape(&matrix_4x4(matrix), rect, elliptical_corners(radii.width, radii.height))
        }
        Some(Shape::Line { .. }) => {
            state.scissor = IntRect::default();
            return;
        }
        None => {
            let bytes = span_bytes(payload, clip.path_data);
            let path = Path::from_serialized_bytes(bytes);
            let Some(local) = shape_draws::path_bounds(&path) else {
                state.scissor = IntRect::default();
                return;
            };
            let bounds = device_rect(map_rect(matrix, local), 1.0).intersected(state.scissor);
            state.has_shapes = true;
            if bounds.is_empty() {
                state.scissor = IntRect::default();
                return;
            }
            state.scissor = bounds;
            let mut key = vec![b'c', clip.winding_rule as u8];
            key.extend_from_slice(bytes);
            let fill = PathFill {
                key: &key,
                transform: compositor_renderer::AffineTransform {
                    a: matrix.a(),
                    b: matrix.b(),
                    c: matrix.c(),
                    d: matrix.d(),
                    e: matrix.e(),
                    f: matrix.f(),
                },
                fill_rule: fill_rule_of(clip.winding_rule),
                region: shape_draws::to_gpu_int_rect(bounds),
            };
            let coverage = composition.coverages().borrow_mut().made_coverage(&fill, |fills| {
                fills.fill_in_parts(
                    || path_elements(path.verbs().iter().copied(), path.points(), path.conic_weights()),
                    fill.fill_rule,
                    Sampling::Area,
                )
            });
            match coverage {
                Ok(coverage) => push_clip_element(state, NativeShape::Coverage(coverage)),
                Err(_) => {
                    composition.count_omitted_clip_mask();
                    state.scissor = IntRect::default();
                }
            }
            return;
        }
    };
    let NativeShape::RoundedRect { rect, transform, .. } = &element else {
        unreachable!("the shapes above are rounded rects");
    };
    let local = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
    let mapped = map_rect(affine_of_transform(transform), local);
    state.scissor = state.scissor.intersected(device_rect(mapped, 1.0));
    state.has_shapes = true;
    if !state.scissor.is_empty() {
        push_clip_element(state, element);
    }
}

fn push_clip_element(state: &mut DrawState, shape: NativeShape) {
    let element = NativeElement {
        shape,
        mode: ClipMode::Intersect,
    };
    let mut clip = match &state.clip {
        Some(clip) => clip.with(element),
        None => NativeClip {
            elements: vec![element],
            bounds: state.scissor,
        },
    };
    clip.bounds = state.scissor;
    state.clip = Some(Rc::new(clip));
}

fn clip_mask_fits(clip: &NativeClip, composition: &GpuComposition) -> bool {
    let longest_side = i64::from(composition.max_texture_side().min(4096));
    let (width, height) = (i64::from(clip.bounds.width), i64::from(clip.bounds.height));
    !clip.needs_mask() || (width <= longest_side && height <= longest_side && width * height <= 8 << 20)
}

/// The color that a filter graph of color nodes alone makes of a color, where the graph leaves transparent pixels so.
/// None for any other graph.
fn filtered_color(graph: &FilterGraph<'_>, color: Color) -> Option<Color> {
    let mut value = [color.red(), color.green(), color.blue(), color.alpha()].map(|channel| f32::from(channel) / 255.0);
    for (index, node) in graph.nodes.iter().enumerate() {
        let follows = |input: FilterInput| match input {
            FilterInput::Source => index == 0,
            FilterInput::Node(previous) => previous + 1 == index,
        };
        match *node {
            FilterNode::ColorMatrix { input, matrix } if follows(input) && matrix[19] <= 0.0 => {
                let [r, g, b, a] = value;
                value = std::array::from_fn(|row| {
                    let m = &matrix[row * 5..row * 5 + 5];
                    (m[0] * r + m[1] * g + m[2] * b + m[3] * a + m[4]).clamp(0.0, 1.0)
                });
            }
            FilterNode::ColorTable {
                input,
                red,
                green,
                blue,
                alpha,
            } if follows(input) && alpha.is_none_or(|table| table[0] == 0) => {
                let tables = [red, green, blue, alpha];
                for (channel, table) in value.iter_mut().zip(tables) {
                    if let Some(table) = table {
                        let level = (*channel * 255.0 + 0.5).floor().clamp(0.0, 255.0) as usize;
                        *channel = f32::from(table[level]) / 255.0;
                    }
                }
            }
            _ => return None,
        }
    }
    let [r, g, b, a] = value.map(|channel| (channel * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8);
    Some(Color::from_rgba(r, g, b, a))
}

/// The shadow filter uses the offset in canvas pixels and a sigma of half the blur.
/// With `splits_offset`, the draw moves by the fraction before rasterizing into the layer.
/// Otherwise the shadow filter shifts the sampled pixels of the filtered draw.
fn shadow_node(
    compositing: &Canvas2DCompositing,
    splits_offset: bool,
) -> Result<(FilterNode<'static>, [f32; 2]), Reason> {
    let shadow = compositing.shadow;
    let sigma = shadow.blur / 2.0;
    if !(shadow.offset_x.is_finite() && shadow.offset_y.is_finite() && sigma.is_finite() && sigma >= 0.0) {
        return Err(Reason::Shadow);
    }
    let sigma = sigma.min(compositor_renderer::MAX_FILTER_SIGMA);
    let (dx, dy, fraction) = if splits_offset {
        let (dx, dy) = (shadow.offset_x.floor(), shadow.offset_y.floor());
        (dx, dy, [shadow.offset_x - dx, shadow.offset_y - dy])
    } else {
        (shadow.offset_x, shadow.offset_y, [0.0, 0.0])
    };
    let node = FilterNode::DropShadowOnly {
        input: FilterInput::Source,
        dx,
        dy,
        sigma_x: sigma,
        sigma_y: sigma,
        color: GpuColor::from_argb(shadow.color.0),
    };
    Ok((node, fraction))
}

fn scaled_shadow_filter(
    node: FilterNode<'static>,
    fraction: [f32; 2],
    matrix: AffineTransform,
    resolution: f32,
) -> CanvasFilter {
    let FilterNode::DropShadowOnly {
        input,
        dx,
        dy,
        sigma_x,
        sigma_y,
        color,
    } = node
    else {
        unreachable!("a shadow is a drop shadow alone");
    };
    let graph = OwnedGraph::of_node(FilterNode::DropShadowOnly {
        input,
        dx: dx * resolution,
        dy: dy * resolution,
        sigma_x: sigma_x * resolution,
        sigma_y: sigma_y * resolution,
        color,
    });
    let from_canvas = AffineTransform::identity().scaled(resolution, resolution);
    let to_canvas = AffineTransform::identity().scaled(1.0 / resolution, 1.0 / resolution);
    let moved = AffineTransform::new(1.0, 0.0, 0.0, 1.0, fraction[0], fraction[1]);
    let raster = multiply(from_canvas, multiply(moved, matrix));
    CanvasFilter {
        graph,
        space: Some(CanvasFilterSpace {
            raster,
            to_canvas,
            from_canvas,
        }),
    }
}

fn rect_edges(rect: IntRect) -> [i64; 4] {
    [
        i64::from(rect.x),
        i64::from(rect.y),
        i64::from(rect.x) + i64::from(rect.width),
        i64::from(rect.y) + i64::from(rect.height),
    ]
}

fn shadow_source_edges(output: IntRect, node: FilterNode<'_>) -> [i64; 4] {
    let FilterNode::DropShadowOnly { dx, dy, sigma_x, .. } = node else {
        unreachable!("a shadow is a drop shadow alone");
    };
    let reach = filter_graphs::shadow_reach(sigma_x);
    let [left, top, right, bottom] = rect_edges(output);
    let (dx, dy) = (f64::from(dx), f64::from(dy));
    [
        ((left as f64 - dx).floor() as i64).saturating_sub(reach),
        ((top as f64 - dy).floor() as i64).saturating_sub(reach),
        ((right as f64 - dx).ceil() as i64).saturating_add(reach),
        ((bottom as f64 - dy).ceil() as i64).saturating_add(reach),
    ]
}

fn canvas_layer_fits(composition: &GpuComposition, rect: IntRect) -> bool {
    let side = composition.max_texture_side() as i32;
    let bytes = u64::from(rect.width.max(1) as u32) * u64::from(rect.height.max(1) as u32) * 4;
    rect.width <= side && rect.height <= side && bytes <= composition.largest_paint_layer()
}

fn spare_effect_parts(composition: &GpuComposition, parts: Vec<(Texture, IntRect, IntRect, LayerGraph)>) {
    for (layer, ..) in parts {
        composition.spare_texture(layer);
    }
}

fn split_rect(rect: IntRect) -> Option<(IntRect, IntRect)> {
    if rect.width >= rect.height && rect.width > 1 {
        let half = rect.width / 2;
        Some((
            IntRect::new(rect.x, rect.y, half, rect.height),
            IntRect::new(rect.x + half, rect.y, rect.width - half, rect.height),
        ))
    } else if rect.height > 1 {
        let half = rect.height / 2;
        Some((
            IntRect::new(rect.x, rect.y, rect.width, half),
            IntRect::new(rect.x, rect.y + half, rect.width, rect.height - half),
        ))
    } else {
        None
    }
}

fn union_of_edges(a: [i64; 4], b: [i64; 4]) -> [i64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn intersection_of_edges(a: [i64; 4], b: [i64; 4]) -> Option<[i64; 4]> {
    let edges = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (edges[0] < edges[2] && edges[1] < edges[3]).then_some(edges)
}

fn rect_of_edges(edges: [i64; 4]) -> IntRect {
    let fit = |value: i64| value.clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32;
    let (left, top) = (fit(edges[0]), fit(edges[1]));
    IntRect::new(left, top, fit(edges[2]) - left, fit(edges[3]) - top)
}

fn draw_kind_of(command_type: DisplayListCommandType) -> NativeKind {
    match command_type {
        DisplayListCommandType::Canvas2DFillPath => NativeKind::FillPath,
        DisplayListCommandType::Canvas2DStrokePath => NativeKind::StrokePath,
        DisplayListCommandType::Canvas2DDrawGlyphRuns => NativeKind::Text,
        DisplayListCommandType::Canvas2DDrawImageFrame => NativeKind::DrawImage,
        DisplayListCommandType::Canvas2DDrawVideoFrame => NativeKind::DrawVideo,
        DisplayListCommandType::Canvas2DDrawCanvas => NativeKind::DrawCanvas,
        _ => NativeKind::FillPath,
    }
}

fn dashes_of(stroke: &Canvas2DStrokePath, payload: &[u8]) -> Option<Vec<f32>> {
    let dash_array: Vec<f32> = span_bytes(payload, stroke.dash_array)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_ne_bytes(*bytes))
        .collect();
    let has_dashes = dash_array.len() >= 2
        && dash_array.len().is_multiple_of(2)
        && dash_array.iter().all(|length| length.is_finite() && *length >= 0.0)
        && dash_array.iter().sum::<f32>() > 0.0;
    if has_dashes && !stroke.dash_offset.is_finite() {
        return None;
    }
    Some(if has_dashes { dash_array } else { Vec::new() })
}

/// How a draw into memory blends, see canvas_memory_draws.rs: source-over or copy, without a shadow or a filter. None for
/// any other compositing.
fn memory_blend(compositing: &Canvas2DCompositing) -> Option<MemoryBlend> {
    if compositing.has_shadow || compositing.has_filter || !(0.0..=1.0).contains(&compositing.global_alpha) {
        return None;
    }
    match compositing.compositing_and_blending_operator {
        CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::SourceOver => {
            Some(MemoryBlend::SourceOver)
        }
        CompositingAndBlendingOperator::Copy => Some(MemoryBlend::Copy),
        _ => None,
    }
}

/// The pixels of a rect under a matrix that scales and translates, where its edges land on whole pixels. None for any
/// other rect or matrix.
fn whole_pixels_of(matrix: AffineTransform, rect: FloatRect) -> Option<IntRect> {
    if !is_scale_translate(matrix) {
        return None;
    }
    shape_draws::whole_pixels(map_rect(matrix, [rect.x, rect.y, rect.right(), rect.bottom()]))
}

fn memory_coverage_draw(
    coverage: Option<Rc<compositor_renderer::Coverage>>,
    color: [u8; 4],
    clip: IntRect,
) -> MemoryDraw {
    let rect = coverage.as_ref().map_or(IntRect::default(), |coverage| {
        let region = coverage.clip();
        IntRect::new(region.x, region.y, region.width, region.height).intersected(clip)
    });
    MemoryDraw {
        rect,
        source: match coverage {
            Some(coverage) => MemorySource::Coverage { coverage, color },
            None => MemorySource::Color([0; 4]),
        },
        blend: MemoryBlend::SourceOver,
        cleared: IntRect::default(),
    }
}

/// Where an image draw maps the texels of its source rect one for one onto whole pixels, under a matrix that scales by
/// positive factors and translates: the pixels of the destination and the texels of the source. None for any other.
fn texel_for_pixel(matrix: AffineTransform, source: FloatRect, destination: FloatRect) -> Option<(IntRect, IntRect)> {
    if !(matrix.a() > 0.0 && matrix.d() > 0.0) || destination.width <= 0.0 || destination.height <= 0.0 {
        return None;
    }
    let texels = whole_pixels_of(AffineTransform::identity(), source)?;
    let pixels = whole_pixels_of(matrix, destination)?;
    (texels.x >= 0 && texels.y >= 0 && texels.width == pixels.width && texels.height == pixels.height)
        .then_some((pixels, texels))
}

/// Whether pixels in the color space are in that of a canvas whose map to XYZ D50 is `to_xyz_d50`, None for sRGB.
fn is_in_color_space(color_space: &ColorSpace, target: Option<[[f32; 3]; 3]>) -> bool {
    match color_space {
        ColorSpace::Srgb => target.is_none(),
        ColorSpace::Rgb {
            to_xyz_d50,
            transfer: TransferFunction::Parametric(curve),
        } if has_srgb_curve(curve) => {
            let target = target
                .unwrap_or_else(|| compositor_renderer::srgb_to_xyz_d50().map(|row| row.map(|value| value as f32)));
            same_color_matrix(to_xyz_d50, &target)
        }
        _ => false,
    }
}

fn same_color_matrix(source: &[[f32; 3]; 3], target: &[[f32; 3]; 3]) -> bool {
    source
        .iter()
        .flatten()
        .zip(target.iter().flatten())
        .all(|(a, b)| (a - b).abs() < 1e-4)
}

/// The bytes of the rows of a rect of pixels whose rows are `stride` bytes apart.
fn copy_rows(pixels: &[u8], stride: usize, rect: IntRect) -> Vec<u8> {
    let row_size = rect.width.max(0) as usize * 4;
    let mut bytes = Vec::with_capacity(row_size * rect.height.max(0) as usize);
    for y in 0..rect.height.max(0) as usize {
        let start = (rect.y as usize + y) * stride + rect.x as usize * 4;
        bytes.extend_from_slice(&pixels[start..start + row_size]);
    }
    bytes
}

fn compositing_of(command_type: DisplayListCommandType, payload: &[u8]) -> Option<Canvas2DCompositing> {
    Some(match command_type {
        DisplayListCommandType::Canvas2DFillPath => read_command::<Canvas2DFillPath>(payload).compositing,
        DisplayListCommandType::Canvas2DStrokePath => read_command::<Canvas2DStrokePath>(payload).compositing,
        DisplayListCommandType::Canvas2DDrawGlyphRuns => read_command::<Canvas2DDrawGlyphRuns>(payload).compositing,
        DisplayListCommandType::Canvas2DDrawImageFrame => read_command::<Canvas2DDrawImageFrame>(payload).compositing,
        DisplayListCommandType::Canvas2DDrawCanvas => read_command::<Canvas2DDrawCanvas>(payload).compositing,
        DisplayListCommandType::Canvas2DDrawVideoFrame => read_command::<Canvas2DDrawVideoFrame>(payload).compositing,
        _ => return None,
    })
}

/// Only the draw command changes. The data that the payload holds stays at its place.
fn payload_with_compositing(
    command_type: DisplayListCommandType,
    payload: &[u8],
    change: impl FnOnce(&mut Canvas2DCompositing),
) -> Option<Vec<u8>> {
    fn changed<C: Copy>(payload: &[u8], change: impl FnOnce(&mut C)) -> Vec<u8> {
        let mut command = read_command::<C>(payload);
        change(&mut command);
        let mut copy = payload.to_vec();
        // SAFETY: The copy holds at least one command, as `read_command()` checked, and the command is `Copy`.
        unsafe { std::ptr::write_unaligned(copy.as_mut_ptr().cast::<C>(), command) };
        copy
    }
    Some(match command_type {
        DisplayListCommandType::Canvas2DFillPath => {
            changed::<Canvas2DFillPath>(payload, |command| change(&mut command.compositing))
        }
        DisplayListCommandType::Canvas2DStrokePath => {
            changed::<Canvas2DStrokePath>(payload, |command| change(&mut command.compositing))
        }
        DisplayListCommandType::Canvas2DDrawGlyphRuns => {
            changed::<Canvas2DDrawGlyphRuns>(payload, |command| change(&mut command.compositing))
        }
        DisplayListCommandType::Canvas2DDrawImageFrame => {
            changed::<Canvas2DDrawImageFrame>(payload, |command| change(&mut command.compositing))
        }
        DisplayListCommandType::Canvas2DDrawCanvas => {
            changed::<Canvas2DDrawCanvas>(payload, |command| change(&mut command.compositing))
        }
        DisplayListCommandType::Canvas2DDrawVideoFrame => {
            changed::<Canvas2DDrawVideoFrame>(payload, |command| change(&mut command.compositing))
        }
        _ => return None,
    })
}

/// Native shadows require source-over and a paint of one alpha. Text using masks also needs a whole-pixel offset.
fn shadow_fallback(command_type: DisplayListCommandType, payload: &[u8]) -> Option<Reason> {
    let source_over = |compositing: &Canvas2DCompositing| {
        matches!(
            compositing.compositing_and_blending_operator,
            CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::SourceOver
        )
    };
    let usable = match command_type {
        DisplayListCommandType::Canvas2DFillPath | DisplayListCommandType::Canvas2DStrokePath => {
            let (compositing, paint) = if command_type == DisplayListCommandType::Canvas2DFillPath {
                let fill = read_command::<Canvas2DFillPath>(payload);
                (fill.compositing, fill.paint)
            } else {
                let stroke = read_command::<Canvas2DStrokePath>(payload);
                (stroke.compositing, stroke.paint)
            };
            let one_alpha = match paint.kind {
                Canvas2DPaintKind::Color => true,
                Canvas2DPaintKind::Pattern => false,
                _ => paint_is_opaque(&paint, payload),
            };
            source_over(&compositing) && one_alpha
        }
        DisplayListCommandType::Canvas2DDrawGlyphRuns => {
            let draw = read_command::<Canvas2DDrawGlyphRuns>(payload);
            let shadow = draw.compositing.shadow;
            source_over(&draw.compositing)
                && draw.paint.kind == Canvas2DPaintKind::Color
                && shadow.offset_x == shadow.offset_x.round()
                && shadow.offset_y == shadow.offset_y.round()
                && shadow.offset_x.abs() < 1e6
                && shadow.offset_y.abs() < 1e6
        }
        _ => false,
    };
    (!usable).then_some(Reason::Shadow)
}

/// The color of a shadow, with its alpha times the alpha of the draw that casts it, before rounding to eight bits.
fn shadow_color(color: Color, alpha_of_draw: f32) -> GpuColor {
    let alpha = (f32::from(color.alpha()) * alpha_of_draw).round().clamp(0.0, 255.0) as u32;
    GpuColor::from_argb((color.0 & 0x00ff_ffff) | (alpha << 24))
}

fn text_runs<'a>(
    draw: &Canvas2DDrawGlyphRuns,
    payload: &'a [u8],
) -> impl Iterator<Item = (Canvas2DGlyphRun, &'a [u8])> + use<'a> {
    let mut glyphs = span_bytes(payload, draw.glyphs);
    span_bytes(payload, draw.runs)
        .as_chunks::<{ size_of::<Canvas2DGlyphRun>() }>()
        .0
        .iter()
        .map(move |run| {
            let run = read_command::<Canvas2DGlyphRun>(run);
            // The tape validator checks that the runs split the glyph records exactly.
            let (records, rest) = glyphs.split_at(run.glyph_count as usize * GLYPH_RECORD_SIZE);
            glyphs = rest;
            (run, records)
        })
}

fn outline_text_coverage(
    context: &mut ShapeContext<'_>,
    path: &Path,
    key: &[u8],
    bold: Option<&Path>,
    bounds: [f32; 4],
    margin: i32,
) -> Result<Option<Rc<compositor_renderer::Coverage>>, LeafFallback> {
    fn elements(path: &Path) -> impl Iterator<Item = compositor_renderer::PathElement> + '_ {
        path_elements(path.verbs().iter().copied(), path.points(), path.conic_weights())
    }
    let rule = compositor_renderer::FillRule::NonZero;
    if let Some(bold) = bold {
        shape_draws::made_path_coverage(context, key, bounds, margin, |fills| {
            let inner = fills.fill(elements(path), rule, Sampling::Area)?;
            let edge = fills.fill(elements(bold), rule, Sampling::Supersampled)?;
            fills.combine(&inner, &edge, CoverageOp::Union)
        })
    } else {
        shape_draws::path_coverage(context, key, rule, bounds, margin, || Some(elements(path)))
    }
}

/// Whether glyph masks can draw the text under the canvas matrix.
fn takes_masks(draw: &Canvas2DDrawGlyphRuns, state: &DrawState) -> bool {
    let matrix = state.matrix;
    let upright = is_scale_translate(matrix) && matrix.a() > 0.0 && matrix.d() > 0.0;
    let scale = draw.horizontal_scale;
    upright && scale.is_finite() && scale > 0.0
}

/// The color that selects a coverage table for the run. Gradients use the mean of the stops.
fn text_paint_color(paint: &Canvas2DPaint, payload: &[u8]) -> Color {
    match paint.kind {
        Canvas2DPaintKind::Color => paint.color,
        Canvas2DPaintKind::Pattern => Color(0xff80_8080),
        _ => {
            let (colors, _) = span_bytes(payload, paint.color_stops.colors).as_chunks::<4>();
            if colors.is_empty() {
                return Color(0xff00_0000);
            }
            let (mut red, mut green, mut blue) = (0u64, 0u64, 0u64);
            for bytes in colors {
                let color = Color(u32::from_ne_bytes(*bytes));
                red += u64::from(color.red());
                green += u64::from(color.green());
                blue += u64::from(color.blue());
            }
            let count = colors.len() as u64;
            let mean = |sum| ((sum + count / 2) / count) as u8;
            Color::from_rgba(mean(red), mean(green), mean(blue), 255)
        }
    }
}

fn text_coverage(
    coverage: Rc<compositor_renderer::Coverage>,
    table: Option<&[u8; 256]>,
) -> Rc<compositor_renderer::Coverage> {
    let Some(table) = table else {
        return coverage;
    };
    let mut coverage = Rc::unwrap_or_clone(coverage);
    coverage.apply_alpha_table(table);
    Rc::new(coverage)
}

fn native_blend_mode(operator: CompositingAndBlendingOperator) -> BlendMode {
    shape_draws::blend_mode_of_operator(operator)
}

fn changes_pixels_outside_shape(operator: CompositingAndBlendingOperator) -> bool {
    use CompositingAndBlendingOperator as Operator;
    matches!(
        operator,
        Operator::Copy | Operator::SourceIn | Operator::SourceOut | Operator::DestinationIn | Operator::DestinationATop
    )
}

fn bounds_of_draw(
    command_type: DisplayListCommandType,
    payload: &[u8],
    state: &DrawState,
    size: IntSize,
    painting: &Canvas2DPainting<'_>,
) -> IntRect {
    let whole = rect_of_size(size);
    let clip = state.scissor.intersected(whole);
    let in_clip = |local: Option<[f32; 4]>, matrix: AffineTransform| match local {
        Some(local) => device_rect(map_rect(matrix, local), BOUNDS_MARGIN).intersected(clip),
        None => clip,
    };
    let compositing_takes_clip = |compositing: &Canvas2DCompositing| {
        compositing.has_filter
            || compositing.has_shadow
            || changes_pixels_outside_shape(compositing.compositing_and_blending_operator)
    };
    match command_type {
        DisplayListCommandType::Canvas2DFillPath => {
            let fill = read_command::<Canvas2DFillPath>(payload);
            if compositing_takes_clip(&fill.compositing) {
                return clip;
            }
            let (local, matrix) = local_bounds_of_path(payload, fill.path_data, fill.shape, state.matrix);
            in_clip(local, matrix)
        }
        DisplayListCommandType::Canvas2DStrokePath => {
            let stroke = read_command::<Canvas2DStrokePath>(payload);
            if compositing_takes_clip(&stroke.compositing) {
                return clip;
            }
            let (local, matrix) = local_bounds_of_path(payload, stroke.path_data, stroke.shape, state.matrix);
            let mut reach = 1.0f32;
            if stroke.join_style == JoinStyle::Miter {
                reach = reach.max(stroke.miter_limit);
            }
            if stroke.cap_style == CapStyle::Square {
                reach = reach.max(std::f32::consts::SQRT_2);
            }
            let reach = stroke.thickness.max(0.0) / 2.0 * reach;
            if !reach.is_finite() {
                return clip;
            }
            let local =
                local.map(|[left, top, right, bottom]| [left - reach, top - reach, right + reach, bottom + reach]);
            in_clip(local, matrix)
        }
        DisplayListCommandType::Canvas2DDrawGlyphRuns => {
            let draw = read_command::<Canvas2DDrawGlyphRuns>(payload);
            if compositing_takes_clip(&draw.compositing) {
                return clip;
            }
            let local = painting
                .bounds_of_command(command_type, payload)
                .map(|bounds| [bounds.x, bounds.y, bounds.right(), bounds.bottom()]);
            in_clip(local, state.matrix)
        }
        DisplayListCommandType::Canvas2DDrawImageFrame
        | DisplayListCommandType::Canvas2DDrawCanvas
        | DisplayListCommandType::Canvas2DDrawVideoFrame => {
            let (dst_rect, compositing) = match command_type {
                DisplayListCommandType::Canvas2DDrawImageFrame => {
                    let draw = read_command::<Canvas2DDrawImageFrame>(payload);
                    (draw.dst_rect, draw.compositing)
                }
                DisplayListCommandType::Canvas2DDrawCanvas => {
                    let draw = read_command::<Canvas2DDrawCanvas>(payload);
                    (draw.dst_rect, draw.compositing)
                }
                _ => {
                    let draw = read_command::<Canvas2DDrawVideoFrame>(payload);
                    (draw.dst_rect, draw.compositing)
                }
            };
            if compositing_takes_clip(&compositing) {
                return clip;
            }
            let local = [
                dst_rect.x.min(dst_rect.right()),
                dst_rect.y.min(dst_rect.bottom()),
                dst_rect.x.max(dst_rect.right()),
                dst_rect.y.max(dst_rect.bottom()),
            ];
            in_clip(Some(local), state.matrix)
        }
        DisplayListCommandType::Canvas2DClearRect => {
            let clear = read_command::<Canvas2DClearRect>(payload);
            let rect = clear.rect;
            let local = [
                rect.x.min(rect.right()),
                rect.y.min(rect.bottom()),
                rect.x.max(rect.right()),
                rect.y.max(rect.bottom()),
            ];
            in_clip(Some(local), state.matrix)
        }
        DisplayListCommandType::Canvas2DClearCanvas => whole,
        DisplayListCommandType::Canvas2DPutPixels => {
            let put = read_command::<Canvas2DPutPixels>(payload);
            IntRect::new(put.position.x, put.position.y, put.size.width, put.size.height).intersected(whole)
        }
        DisplayListCommandType::Canvas2DPutImageFrame => {
            painting
                .bounds_of_command(command_type, payload)
                .map_or(whole, |bounds| {
                    IntRect::new(
                        bounds.x as i32,
                        bounds.y as i32,
                        bounds.width as i32,
                        bounds.height as i32,
                    )
                    .intersected(whole)
                })
        }
        _ => whole,
    }
}

fn convert_put_image_data<'a>(
    canvas: CanvasPixels,
    canvas_size: IntSize,
    image_rect: IntRect,
    source_layout: PixelLayout,
    source_color: &ColorSpace,
    rows: impl Fn(usize) -> &'a [u8],
) -> Result<Option<(Vec<u8>, IntRect)>, std::collections::TryReserveError> {
    let target_layout = PixelLayout {
        rgba: false,
        unpremultiplied: canvas.opaque,
        opaque: false,
    };
    let target_color = canvas.color_space();
    let Some(converter) = RowConverter::new(source_layout, source_color, target_layout, &target_color) else {
        return Ok(None);
    };
    let rect = image_rect.intersected(rect_of_size(canvas_size));
    let mut bytes = Vec::new();
    if !rect.is_empty() {
        let row_size = rect.width as usize * 4;
        let length = row_size * rect.height as usize;
        bytes.try_reserve_exact(length)?;
        bytes.resize(length, 0);
        let x = (rect.x - image_rect.x) as usize * 4;
        let y = (rect.y - image_rect.y) as usize;
        for (row_index, row) in bytes.chunks_exact_mut(row_size).enumerate() {
            converter.convert(&rows(y + row_index)[x..x + row_size], row);
        }
    }
    Ok(Some((bytes, rect)))
}

fn paint_is_opaque(paint: &Canvas2DPaint, payload: &[u8]) -> bool {
    let covers_every_point = match paint.kind {
        Canvas2DPaintKind::Color => return paint.color.alpha() == 255,
        Canvas2DPaintKind::Pattern => return false,
        Canvas2DPaintKind::LinearGradient => paint.start_point != paint.end_point,
        Canvas2DPaintKind::ConicGradient => true,
        Canvas2DPaintKind::RadialGradient => {
            let distance = ak::math::hypot(
                f64::from(paint.end_point.x - paint.start_point.x),
                f64::from(paint.end_point.y - paint.start_point.y),
            );
            let (small, large) = (
                f64::from(paint.start_radius.min(paint.end_radius)),
                f64::from(paint.start_radius.max(paint.end_radius)),
            );
            small >= 0.0 && distance + small < large * (1.0 - 1e-4)
        }
    };
    let colors = span_bytes(payload, paint.color_stops.colors);
    covers_every_point
        && !colors.is_empty()
        && colors
            .as_chunks::<4>()
            .0
            .iter()
            .all(|bytes| Color(u32::from_ne_bytes(*bytes)).alpha() == 255)
}

/// The bounds of the path of a fill or a stroke in the coordinates of the draw, which the matrix maps to the canvas, as
/// (left, top, right, bottom), and that matrix. None where the path has no point.
fn local_bounds_of_path(
    payload: &[u8],
    path_data: DisplayListDataSpan,
    shape: PathShape,
    matrix: AffineTransform,
) -> (Option<[f32; 4]>, AffineTransform) {
    if let Some(shape) = ShapeOfPath::read(shape, payload) {
        let local = match shape.shape {
            Shape::Rect { x0, y0, x1, y1 } | Shape::RoundRect { x0, y0, x1, y1, .. } => {
                [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
            }
            Shape::Ellipse { center, radii, .. } => {
                let radius = radii.width.abs().max(radii.height.abs());
                [
                    center.x - radius,
                    center.y - radius,
                    center.x + radius,
                    center.y + radius,
                ]
            }
            Shape::Line { from, to } => [from.x.min(to.x), from.y.min(to.y), from.x.max(to.x), from.y.max(to.y)],
        };
        // A stroke grows the path in the coordinates of the draw.
        let local = shape.transform.map_or(local, |transform| map_rect(transform, local));
        return (Some(local), matrix);
    }
    let path = Path::from_serialized_bytes(span_bytes(payload, path_data));
    (shape_draws::path_bounds(&path), matrix)
}

const MOST_SEPARATE_LINES: usize = 4096;

/// The fast path covers paths whose nonempty subpaths each have a single line segment.
fn separate_lines_of(path: &Path) -> Option<Vec<(FloatPoint, FloatPoint)>> {
    let verbs = path.verbs();
    let points = path.points();
    if verbs.len() < 4 || !verbs.len().is_multiple_of(2) || verbs.len() / 2 > MOST_SEPARATE_LINES {
        return None;
    }
    let mut lines = Vec::with_capacity(verbs.len() / 2);
    for (pair, ends) in verbs.as_chunks::<2>().0.iter().zip(points.as_chunks::<2>().0) {
        if *pair != [PathVerb::Move, PathVerb::Line] {
            return None;
        }
        let (from, to) = (ends[0], ends[1]);
        if !(from.x.is_finite() && from.y.is_finite() && to.x.is_finite() && to.y.is_finite()) {
            return None;
        }
        if from != to {
            lines.push((from, to));
        }
    }
    (points.len() == verbs.len()).then_some(lines)
}

/// The stroker can draw an all-zero-length subpath as a dot, so the subpath is left out.
fn has_subpath_without_length(path: &Path) -> bool {
    let points = path.points();
    let mut next = 0;
    let mut current = FloatPoint { x: 0.0, y: 0.0 };
    let mut start = current;
    let mut subpath = (false, false);
    for verb in path.verbs() {
        let count = verb.stored_point_count();
        let Some(stored) = points.get(next..next + count) else {
            break;
        };
        next += count;
        match verb {
            PathVerb::Move => {
                if subpath.0 && !subpath.1 {
                    return true;
                }
                subpath = (false, false);
                current = stored[0];
                start = current;
            }
            PathVerb::Close => {
                subpath.0 = true;
                subpath.1 |= current != start;
                current = start;
            }
            _ => {
                subpath.0 = true;
                subpath.1 |= stored.iter().any(|point| *point != current);
                current = stored[count - 1];
            }
        }
    }
    subpath.0 && !subpath.1
}

/// The path is prevalidated, and pruning fits in its original entry count.
fn pruned_for_stroking(path: &Path) -> Vec<u8> {
    let (verbs, points, weights) = (path.verbs(), path.points(), path.conic_weights());
    let mut kept_verbs = Vec::with_capacity(verbs.len());
    let mut kept_points = Vec::with_capacity(points.len());
    let mut kept_weights = Vec::new();
    let (mut next_point, mut next_weight) = (0, 0);
    let mut current = FloatPoint { x: 0.0, y: 0.0 };
    let mut subpath_has_segments = false;
    for &verb in verbs {
        let count = verb.stored_point_count();
        let stored = &points[next_point..next_point + count];
        next_point += count;
        let weight = if verb == PathVerb::Conic {
            next_weight += 1;
            Some(weights[next_weight - 1])
        } else {
            None
        };
        match verb {
            PathVerb::Move => {
                current = stored[0];
                subpath_has_segments = false;
            }
            PathVerb::Close => {
                if subpath_has_segments {
                    kept_verbs.push(PathVerb::Close);
                }
                subpath_has_segments = false;
            }
            _ => {
                let start = current;
                current = stored[count - 1];
                if stored.iter().all(|point| *point == start) {
                    continue;
                }
                if !subpath_has_segments {
                    kept_verbs.push(PathVerb::Move);
                    kept_points.push(start);
                    subpath_has_segments = true;
                }
                kept_verbs.push(verb);
                kept_points.extend_from_slice(stored);
                kept_weights.extend(weight);
            }
        }
    }
    // The bytes of libgfx_rust::path::encoding: a version, the fill rule, two zero bytes, the counts, the verbs padded to
    // four bytes, the points and the weights, all little-endian.
    let serialized = path.serialize_to_bytes();
    let mut bytes = Vec::with_capacity(16 + kept_verbs.len().next_multiple_of(4) + kept_points.len() * 8);
    bytes.extend_from_slice(&serialized[..4]);
    for count in [kept_verbs.len(), kept_points.len(), kept_weights.len()] {
        bytes.extend_from_slice(&(count as u32).to_le_bytes());
    }
    bytes.extend(kept_verbs.iter().map(|verb| *verb as u8));
    bytes.resize(16 + kept_verbs.len().next_multiple_of(4), 0);
    for point in &kept_points {
        bytes.extend_from_slice(&point.x.to_le_bytes());
        bytes.extend_from_slice(&point.y.to_le_bytes());
    }
    for weight in &kept_weights {
        bytes.extend_from_slice(&weight.to_le_bytes());
    }
    bytes
}

/// The rect of pixels that covers the rect (left, top, right, bottom), grown by the margin, or the empty rect where it
/// is not finite.
fn device_rect(rect: [f32; 4], margin: f32) -> IntRect {
    let edges = rect.map(f64::from);
    if !edges.iter().all(|edge| edge.is_finite()) {
        return IntRect::default();
    }
    let clamp = |value: f64| value.clamp(-1e9, 1e9) as i64;
    let margin = f64::from(margin);
    let left = clamp((edges[0] - margin).floor());
    let top = clamp((edges[1] - margin).floor());
    let right = clamp((edges[2] + margin).ceil());
    let bottom = clamp((edges[3] + margin).ceil());
    let fit = |value: i64| value.clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32;
    IntRect::new(fit(left), fit(top), fit(right - left), fit(bottom - top))
}

fn round_half_up(value: f32) -> i32 {
    (f64::from(value) + 0.5)
        .floor()
        .clamp(f64::from(i32::MIN / 4), f64::from(i32::MAX / 4)) as i32
}

fn map_rect(matrix: AffineTransform, rect: [f32; 4]) -> [f32; 4] {
    let corners = [
        (rect[0], rect[1]),
        (rect[2], rect[1]),
        (rect[0], rect[3]),
        (rect[2], rect[3]),
    ]
    .map(|(x, y)| matrix.map_point(FloatPoint { x, y }));
    corners.iter().fold(
        [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
        |bounds, point| {
            [
                bounds[0].min(point.x),
                bounds[1].min(point.y),
                bounds[2].max(point.x),
                bounds[3].max(point.y),
            ]
        },
    )
}

fn is_scale_translate(matrix: AffineTransform) -> bool {
    matrix.b() == 0.0 && matrix.c() == 0.0
}

/// The matrix that maps through `second` first, then through `first`.
fn multiply(first: AffineTransform, second: AffineTransform) -> AffineTransform {
    let [a1, b1, c1, d1, e1, f1] = first.values;
    let [a2, b2, c2, d2, e2, f2] = second.values;
    AffineTransform::new(
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    )
}

/// The rotation by the angle, in radians, about the point.
fn rotation_about(center: FloatPoint, angle: f32) -> AffineTransform {
    if angle == 0.0 {
        return AffineTransform::identity();
    }
    let (sin, cos) = ak::math::sincos(angle);
    AffineTransform::new(
        cos,
        sin,
        -sin,
        cos,
        center.x - cos * center.x + sin * center.y,
        center.y - sin * center.x - cos * center.y,
    )
}

fn matrix_4x4(matrix: AffineTransform) -> FloatMatrix4x4 {
    let [a, b, c, d, e, f] = matrix.values;
    FloatMatrix4x4 {
        elements: [
            [a, c, 0.0, e],
            [b, d, 0.0, f],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

fn transform_of(matrix: AffineTransform) -> Transform {
    Transform {
        elements: matrix_4x4(matrix).elements,
    }
}

fn affine_of_transform(transform: &Transform) -> AffineTransform {
    let m = &transform.elements;
    AffineTransform::new(m[0][0], m[1][0], m[0][1], m[1][1], m[0][3], m[1][3])
}

fn sorted_rect(x0: f32, y0: f32, x1: f32, y1: f32) -> FloatRect {
    FloatRect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
}

/// The rect of a rounded rect with its corners in the order of the renderer, from the corners at (x0, y0), (x1, y0),
/// (x1, y1) and (x0, y1).
fn sorted_rounded_rect(x0: f32, y0: f32, x1: f32, y1: f32, radii: [libgfx_rust::FloatSize; 4]) -> (Rect, CornerRadii) {
    let corner = |index: usize| CornerRadius::new(radii[index].width, radii[index].height);
    let left_of = |x: f32| if x0 <= x1 { x == x0 } else { x == x1 };
    let top_of = |y: f32| if y0 <= y1 { y == y0 } else { y == y1 };
    let mut sorted = CornerRadii::default();
    for (index, (x, y)) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].into_iter().enumerate() {
        let slot = match (left_of(x), top_of(y)) {
            (true, true) => &mut sorted.top_left,
            (false, true) => &mut sorted.top_right,
            (false, false) => &mut sorted.bottom_right,
            (true, false) => &mut sorted.bottom_left,
        };
        *slot = corner(index);
    }
    let rect = sorted_rect(x0, y0, x1, y1);
    (Rect::new(rect.x, rect.y, rect.width, rect.height), sorted)
}

fn elliptical_corners(horizontal: f32, vertical: f32) -> CornerRadii {
    let corner = CornerRadius::new(horizontal, vertical);
    CornerRadii {
        top_left: corner,
        top_right: corner,
        bottom_right: corner,
        bottom_left: corner,
    }
}

fn encode_canvas_channel(value: f64, linear: bool) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let encoded = if linear {
        value
    } else if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * ak::math::pow(value, 1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round().clamp(0.0, 255.0) as u8
}

fn color_in_srgb(color: Color, to_xyz_d50: [[f32; 3]; 3], linear: bool) -> Color {
    let decode = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if linear {
            value
        } else if value <= 0.04045 {
            value / 12.92
        } else {
            ak::math::pow((value + 0.055) / 1.055, 2.4)
        }
    };
    let linear = [decode(color.red()), decode(color.green()), decode(color.blue())];
    let xyz: [f64; 3] = std::array::from_fn(|row| (0..3).map(|k| f64::from(to_xyz_d50[row][k]) * linear[k]).sum());
    let srgb = compositor_renderer::srgb_to_xyz_d50();
    let Some(inverse) = crate::surfaces::gpu_composition::invert3(&srgb) else {
        return color;
    };
    let rgb: [f64; 3] = std::array::from_fn(|row| (0..3).map(|k| inverse[row][k] * xyz[k]).sum());
    Color::from_rgba(
        encode_canvas_channel(rgb[0], false),
        encode_canvas_channel(rgb[1], false),
        encode_canvas_channel(rgb[2], false),
        color.alpha(),
    )
}

fn color_with_alpha(color: Color, global_alpha: f32) -> Color {
    if global_alpha >= 1.0 {
        return color;
    }
    let alpha = (f32::from(color.alpha()) * global_alpha).round().clamp(0.0, 255.0) as u32;
    Color((color.0 & 0x00ff_ffff) | (alpha << 24))
}
