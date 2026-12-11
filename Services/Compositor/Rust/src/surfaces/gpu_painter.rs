/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each offscreen draws in its own space. Lists wait until the paint ends, unless work must run early. LCD text needs an
//! opaque background covering the glyphs and their filter fringe.

use crate::raster_host::{FfiCanvasState, FfiGlyphRun, GlyphMaskFormat, GlyphRunDrawing, PaintingResources};
use crate::surfaces::canvas_state::{self, ClipElement, ClipPath, Edges, MatrixClass, normalized_perspective};
use crate::surfaces::filter_graphs::{self, FilterSpace, OwnedGraph};
use crate::surfaces::flat_planes::{self, Band, FlatRaster, Plane};
use crate::surfaces::glyph_masks::{
    GLYPH_RECORD_SIZE, GlyphCache, MOST_GLYPHS_OF_A_RUN, PlacedMask, RunFallback, RunMatrix, RunToPlace,
};
use crate::surfaces::gpu_composition::{
    self, Counter, GlyphOutlines, GpuComposition, GpuSide, LayerPart, ListBudget, counters, write_counts,
};
use crate::surfaces::gradient_draws::{self, Fill};
use crate::surfaces::image_draws::{self, ImageDraw, ImageShape};
use crate::surfaces::image_textures::{GainMapOutcome, ImageFallback, ImageKey, ImagePart};
use crate::surfaces::native_clips::{self, ChainClip, ClipFallback, NativeClip, Placement};
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::shadow_draws::{self, ShadowDraw, ShadowDrawShape};
use crate::surfaces::shape_draws::{self, ShapeContext, ShapeDraw, Shapes, to_gpu_float_rect, to_gpu_int_rect};
use crate::surfaces::tile_rasters::TileRasterKey;
use compositor_renderer::{
    Atlas, BackdropFilter, BackdropTexture, BlendMode, Clip, Color as GpuColor, Draw, EXTENDED_TEXTURE_FORMAT, Filter,
    FilterGraph, FilteredTexture, MaskKind, MaskPlacement, Pattern, Rect, RoundedRect, Shadow as RendererShadow,
    SourceConstraint, TEXTURE_FORMAT, TargetPart, Texture, Tiling, Transform, wgpu,
};
use libcompositing_rust::display_list::builder::read_command;
use libcompositing_rust::display_list::commands::command_bounding_rect_computed_from_payload;
use libcompositing_rust::display_list::commands::{
    ClipMode, DisplayListCommand, DisplayListCommandType, DrawCanvas, DrawEllipse, DrawGlyphRun, DrawLine,
    DrawRepeatedDecodedImageFrame, DrawRepeatedTile, DrawScaledDecodedImageFrame, DrawTiledDecodedImageFrame,
    DrawVideoFrame, FillPath, FillRoundedRectRing, PaintCaret, PaintConicGradient, PaintInnerBoxShadow,
    PaintLinearGradient, PaintOuterBoxShadow, PaintPathBoxShadow, PaintRadialGradient, PaintTextShadow, ReplayClip,
    ReplayLayer, StrokePath, TextShadowLayer,
};
use libcompositing_rust::display_list::paint_data::{ClipShape, Item, ItemDraw, Offscreen, OffscreenKind, PaintData};
use libcompositing_rust::display_list::tiles::TILE_BORDER_IN_DEVICE_PIXELS;
use libcompositing_rust::host::{CanvasAtStart, CompositedContextDraw, ResolvedFillRect, SurfaceDraw};
use libgfx_rust::filter::Filter as GfxFilter;
use libgfx_rust::{
    AffineTransform, CompositingAndBlendingOperator, FloatMatrix4x4, FloatRect, GlyphRunOrientation, IntPoint, IntRect,
    IntSize,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
enum ListTarget {
    Texture(Texture),
    Layer { part: LayerPart, row: usize },
}

type OpenDrawList = TargetDrawList<ListTarget>;
pub(super) type RecordedDrawList = TargetDrawList<Texture>;

pub(super) struct TargetDrawList<T> {
    pub target: T,
    list: DrawList,
}

impl<T> std::ops::Deref for TargetDrawList<T> {
    type Target = DrawList;

    fn deref(&self) -> &DrawList {
        &self.list
    }
}

impl<T> std::ops::DerefMut for TargetDrawList<T> {
    fn deref_mut(&mut self) -> &mut DrawList {
        &mut self.list
    }
}

impl OpenDrawList {
    fn color_format(&self) -> wgpu::TextureFormat {
        match &self.target {
            ListTarget::Texture(texture) => texture.wgpu_texture().format(),
            ListTarget::Layer { part, .. } => part.format,
        }
    }

    fn of_layer(part: LayerPart, row: usize) -> Self {
        Self {
            target: ListTarget::Layer { part, row },
            list: DrawList::new(part.part),
        }
    }

    fn take_for_render(&mut self) -> Self {
        Self {
            target: self.target.clone(),
            list: self.list.take_for_render(),
        }
    }

    fn target_texture(&self) -> Option<&Texture> {
        match &self.target {
            ListTarget::Texture(texture) => Some(texture),
            ListTarget::Layer { .. } => None,
        }
    }

    fn target_bytes(&self) -> u64 {
        match &self.target {
            ListTarget::Texture(texture) => texture.memory_bytes(),
            ListTarget::Layer { part, .. } => part.memory_bytes(),
        }
    }
}

impl RecordedDrawList {
    fn new(target: Texture) -> Self {
        let part = TargetPart {
            x: 0,
            y: 0,
            width: target.width(),
            height: target.height(),
        };
        Self::of_part(target, part)
    }

    fn of_part(target: Texture, part: TargetPart) -> Self {
        Self {
            target,
            list: DrawList::new(part),
        }
    }
}

pub(super) struct DrawList {
    /// Where the texture lies in the target of the painter, see `Renderer::render_part()`. The draws are in pixels of
    /// the target of the painter.
    pub part: TargetPart,
    draws: Vec<ListedDraw>,
    scissor: Option<IntRect>,
    pub clips: Vec<Rc<NativeClip>>,
    clip: Option<usize>,
    glyph_masks: Vec<PlacedMask>,
    images: Vec<ImageDraw>,
    shapes: Vec<ShapeDraw>,
    shadow_draws: Vec<ShadowDraw>,
    filter_draws: Vec<FilterDraw>,
    used: ListBudget,
    /// Textures of native layers that the draws read. They go back to the spares when the list goes into the queue.
    pub textures_to_release: Vec<Texture>,
    /// Whether the list took a draw other than a clear since it was made, also one that a render already ran.
    drew: bool,
    rendered: bool,
}

impl DrawList {
    const RECENT_CLIPS: usize = 4;

    fn new(part: TargetPart) -> Self {
        Self {
            part,
            draws: Vec::new(),
            scissor: None,
            clips: Vec::new(),
            clip: None,
            glyph_masks: Vec::new(),
            images: Vec::new(),
            shapes: Vec::new(),
            shadow_draws: Vec::new(),
            filter_draws: Vec::new(),
            used: ListBudget::default(),
            textures_to_release: Vec::new(),
            drew: false,
            rendered: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.draws.is_empty()
    }

    pub fn emptied(&self) -> Self {
        Self {
            drew: self.drew,
            rendered: self.rendered,
            ..Self::new(self.part)
        }
    }

    fn take_for_render(&mut self) -> Self {
        let mut rest = self.emptied();
        rest.rendered |= self
            .draws
            .iter()
            .any(|draw| !matches!(draw, ListedDraw::Clear | ListedDraw::Scissor(_) | ListedDraw::Clip(_)));
        std::mem::replace(self, rest)
    }

    /// A single draw can go straight into the parent for source-over at unit opacity. Both scissors and clips apply.
    fn move_into(&mut self, parent: &mut DrawList, placement: &Placement, budget: &ListBudget) -> bool {
        let draws = self
            .draws
            .iter()
            .filter(|draw| !matches!(draw, ListedDraw::Clear | ListedDraw::Scissor(_) | ListedDraw::Clip(_)))
            .count();
        if self.rendered || draws != 1 {
            return false;
        }
        let source_over = |blend_mode: BlendMode| blend_mode == BlendMode::SourceOver;
        let movable = self.draws.iter().enumerate().all(|(index, draw)| match draw {
            ListedDraw::Clear => index == 0,
            ListedDraw::Scissor(_) | ListedDraw::Clip(_) | ListedDraw::Shadows(_) => true,
            ListedDraw::MaskedTexture(_) => true,
            ListedDraw::Texture(draw) => source_over(draw.blend_mode),
            ListedDraw::Images(range) => self.images[range.clone()]
                .iter()
                .all(|image| source_over(image.blend_mode)),
            ListedDraw::Shapes(range) => self.shapes[range.clone()].iter().all(|shape| match shape {
                ShapeDraw::FillRect { blend_mode, .. }
                | ShapeDraw::FillRoundedRect { blend_mode, .. }
                | ShapeDraw::FillCoverage { blend_mode, .. } => source_over(*blend_mode),
                ShapeDraw::Ring(ring) => source_over(ring.blend_mode),
            }),
            ListedDraw::Glyphs { .. } | ListedDraw::Filter(_) => false,
        });
        if !movable {
            return false;
        }
        let combined: Vec<Rc<NativeClip>> = self
            .clips
            .iter()
            .map(|clip| match &placement.clip {
                Some(outer) => {
                    let mut elements = outer.elements.clone();
                    elements.extend(clip.elements.iter().cloned());
                    Rc::new(NativeClip {
                        elements,
                        bounds: intersect_int_rects(outer.bounds, clip.bounds),
                    })
                }
                None => clip.clone(),
            })
            .collect();
        let mut used = parent.used;
        used.add(&self.used);
        for clip in combined.iter().chain(placement.clip.as_ref()) {
            used.add_clip(clip);
        }
        if !used.fits(budget) {
            return false;
        }
        let mut scissor = placement.scissor;
        let mut clip = placement.clip.clone();
        for draw in std::mem::take(&mut self.draws) {
            match draw {
                ListedDraw::Clear => {}
                ListedDraw::Scissor(rect) => scissor = intersect_int_rects(placement.scissor, rect),
                ListedDraw::Clip(index) => {
                    clip = match index {
                        Some(index) => Some(combined[index].clone()),
                        None => placement.clip.clone(),
                    }
                }
                ListedDraw::Images(range) => {
                    let placed = Placement {
                        scissor,
                        clip: clip.clone(),
                    };
                    parent.push_images(&placed, &self.images[range]);
                }
                ListedDraw::Shapes(range) => {
                    let placed = Placement {
                        scissor,
                        clip: clip.clone(),
                    };
                    parent.push_shapes(&placed, &self.shapes[range]);
                }
                ListedDraw::Shadows(range) => {
                    let placed = Placement {
                        scissor,
                        clip: clip.clone(),
                    };
                    parent.push_shadows(&placed, &self.shadow_draws[range]);
                }
                draw @ (ListedDraw::Texture(_) | ListedDraw::MaskedTexture(_)) => {
                    let placed = Placement {
                        scissor,
                        clip: clip.clone(),
                    };
                    parent.push(&placed, draw);
                }
                ListedDraw::Glyphs { .. } | ListedDraw::Filter(_) => {
                    unreachable!("a list with these draws does not move")
                }
            }
        }
        parent.textures_to_release.append(&mut self.textures_to_release);
        true
    }

    fn push(&mut self, placement: &Placement, draw: ListedDraw) {
        self.drew = true;
        self.set_clip(placement.clip.as_ref());
        if self.scissor != Some(placement.scissor) {
            self.draws.push(ListedDraw::Scissor(placement.scissor));
            self.scissor = Some(placement.scissor);
        }
        self.draws.push(draw);
    }

    /// The index of the clip in the list. A clip that one of the last draws set has its index already.
    fn clip_index(&mut self, clip: &Rc<NativeClip>) -> usize {
        let recent = self.clips.len().saturating_sub(Self::RECENT_CLIPS);
        if let Some(index) = self.clips[recent..].iter().rposition(|listed| Rc::ptr_eq(listed, clip)) {
            return recent + index;
        }
        self.used.add_clip(clip);
        self.clips.push(clip.clone());
        self.clips.len() - 1
    }

    fn set_clip(&mut self, clip: Option<&Rc<NativeClip>>) {
        let index = clip.map(|clip| self.clip_index(clip));
        if self.clip != index {
            self.draws.push(ListedDraw::Clip(index));
            self.clip = index;
        }
    }

    fn fits(&self, placement: &Placement, more: &ListBudget, budget: &ListBudget) -> bool {
        let mut used = self.used;
        if let Some(clip) = &placement.clip {
            used.add_clip(clip);
        }
        used.add(more);
        used.fits(budget)
    }

    fn push_glyphs(&mut self, placement: &Placement, color: GpuColor, masks: &[PlacedMask]) {
        let start = self.glyph_masks.len();
        self.glyph_masks.extend_from_slice(masks);
        self.push(
            placement,
            ListedDraw::Glyphs {
                color,
                masks: start..self.glyph_masks.len(),
            },
        );
    }

    fn push_images(&mut self, placement: &Placement, images: &[ImageDraw]) {
        let start = self.images.len();
        self.used.gradient_texels += images
            .iter()
            .map(|draw| draw.texture.gain_map_data_texels())
            .sum::<usize>();
        self.images.extend_from_slice(images);
        self.push(placement, ListedDraw::Images(start..self.images.len()));
    }

    fn push_shapes(&mut self, placement: &Placement, shapes: &[ShapeDraw]) {
        let start = self.shapes.len();
        for draw in shapes {
            self.used.coverage_bytes += draw.coverage_bytes();
            self.used.gradient_texels += draw.gradient_texels();
            self.shapes.push(draw.clone());
        }
        self.push(placement, ListedDraw::Shapes(start..self.shapes.len()));
    }

    fn push_filter(&mut self, placement: &Placement, draw: FilterDraw) {
        self.filter_draws.push(draw);
        self.push(placement, ListedDraw::Filter(self.filter_draws.len() - 1));
    }

    fn push_shadows(&mut self, placement: &Placement, shadows: &[ShadowDraw]) {
        let start = self.shadow_draws.len();
        for shadow in shadows {
            self.used.coverage_bytes += shadow.coverage_bytes();
            self.used.shadow_texels += shadow.region_texels(placement.scissor);
            self.used.gradient_texels += shadow_draws::CACHED_SHADOW_DATA_TEXELS;
            self.shadow_draws.push(shadow.clone());
        }
        self.push(placement, ListedDraw::Shadows(start..self.shadow_draws.len()));
    }

    pub fn renderer_shadows<'a>(&'a self, glyph_atlas: &'a Atlas) -> Vec<RendererShadow<'a>> {
        self.shadow_draws
            .iter()
            .map(|shadow| shadow.as_shadow(glyph_atlas))
            .collect()
    }

    pub fn renderer_filter_graphs(&self) -> Vec<FilterGraph<'_>> {
        self.filter_draws.iter().map(|draw| draw.graph.graph()).collect()
    }

    pub fn renderer_filters<'a>(&'a self, graphs: &'a [FilterGraph<'a>]) -> Vec<RendererFilter<'a>> {
        self.filter_draws
            .iter()
            .zip(graphs)
            .map(|(draw, graph)| draw.as_filter(graph))
            .collect()
    }

    pub fn renderer_patterns(&self) -> Vec<Option<Pattern<'_>>> {
        self.shapes.iter().map(ShapeDraw::pattern).collect()
    }

    /// The draws for the renderer, which borrow the textures of the list, the atlases of glyph masks, the clips that
    /// `clips()` lent, the shadows that `renderer_shadows()` lent, the filters that `renderer_filters()` lent and the
    /// patterns that `renderer_patterns()` lent.
    pub fn draws<'a>(
        &'a self,
        glyphs: &'a GlyphCache,
        clips: &'a [Clip<'a>],
        shadows: &'a [RendererShadow<'a>],
        filters: &'a [RendererFilter<'a>],
        patterns: &'a [Option<Pattern<'a>>],
    ) -> Vec<Draw<'a>> {
        let mut draws = Vec::with_capacity(self.draws.len());
        for draw in &self.draws {
            match draw {
                ListedDraw::Clip(index) => draws.push(Draw::SetClip(index.map(|index| &clips[index]))),
                ListedDraw::Shadows(range) => {
                    for (draw, shadow) in self.shadow_draws[range.clone()].iter().zip(&shadows[range.clone()]) {
                        draw.push_draws(shadow, glyphs.atlas(), &mut draws);
                    }
                }
                ListedDraw::Shapes(range) => draws.extend(
                    self.shapes[range.clone()]
                        .iter()
                        .zip(&patterns[range.clone()])
                        .map(|(draw, pattern)| draw.as_draw(pattern.as_ref())),
                ),
                ListedDraw::Glyphs { color, masks } => {
                    draws.extend(self.glyph_masks[masks.clone()].iter().map(|mask| Draw::DrawMask {
                        atlas: glyphs.atlas_of(mask.format),
                        location: mask.location,
                        x: mask.x,
                        y: mask.y,
                        color: *color,
                        opacity: 1.0,
                        blend_mode: BlendMode::SourceOver,
                    }));
                }
                ListedDraw::Images(range) => draws.extend(self.images[range.clone()].iter().map(ImageDraw::as_draw)),
                ListedDraw::Filter(index) => draws.push(match &filters[*index] {
                    RendererFilter::Backdrop(backdrop) => Draw::BackdropFilter(backdrop),
                    RendererFilter::Filtered(filtered) => Draw::DrawFiltered(filtered),
                }),
                draw => draws.push(draw.as_draw()),
            }
        }
        draws
    }

    pub fn did_render(&mut self) -> Vec<Texture> {
        self.rendered |= self
            .draws
            .iter()
            .any(|draw| !matches!(draw, ListedDraw::Clear | ListedDraw::Scissor(_) | ListedDraw::Clip(_)));
        self.draws.clear();
        self.scissor = None;
        self.clips.clear();
        self.clip = None;
        self.glyph_masks.clear();
        self.images.clear();
        self.shapes.clear();
        self.shadow_draws.clear();
        self.filter_draws.clear();
        self.used = ListBudget::default();
        std::mem::take(&mut self.textures_to_release)
    }
}

enum ListedDraw {
    Scissor(IntRect),
    Clip(Option<usize>),
    /// Makes the pixels transparent. As the first draw of a list, this applies to the whole target.
    Clear,
    Shapes(std::ops::Range<usize>),
    /// Boxed, as the handles of the texture make it much larger than the other draws.
    Texture(Box<TextureDraw>),
    Glyphs {
        color: GpuColor,
        masks: std::ops::Range<usize>,
    },
    Images(std::ops::Range<usize>),
    Shadows(std::ops::Range<usize>),
    Filter(usize),
    /// Boxed, as the handles of the textures make it much larger than the other draws.
    MaskedTexture(Box<MaskedTextureDraw>),
}

#[derive(Clone)]
struct TextureDraw {
    texture: Texture,
    source: Rect,
    destination: Rect,
    transform: Transform,
    filter: Filter,
    opacity: f32,
    blend_mode: BlendMode,
    opaque: bool,
}

/// A texture multiplied by a mask, see `Draw::DrawMaskedTexture`.
#[derive(Clone)]
struct MaskedTextureDraw {
    texture: Texture,
    source: Rect,
    mask: Texture,
    mask_source: Rect,
    kind: MaskKind,
    destination: Rect,
    opacity: f32,
}

/// A draw through a filter graph, which `DrawList::filter_draws` holds.
#[derive(Clone)]
struct FilterDraw {
    graph: OwnedGraph,
    kind: FilterDrawKind,
}

#[derive(Clone)]
enum FilterDrawKind {
    Backdrop {
        region: RoundedRect,
        base_color: GpuColor,
        /// The pixels that hold the backdrop, where it is a layer.
        backdrop: Option<IntRect>,
        /// The texture that holds the backdrop, and the pixel of the target that its top-left texel holds, where it is
        /// not the target of the list.
        source: Option<(Texture, i32, i32)>,
    },
    Filtered {
        texture: Texture,
        source: compositor_renderer::IntRect,
        x: i32,
        y: i32,
        opacity: f32,
        blend_mode: BlendMode,
    },
}

pub enum RendererFilter<'a> {
    Backdrop(BackdropFilter<'a>),
    Filtered(FilteredTexture<'a>),
}

impl FilterDraw {
    fn as_filter<'a>(&'a self, graph: &'a FilterGraph<'a>) -> RendererFilter<'a> {
        match &self.kind {
            FilterDrawKind::Backdrop {
                region,
                base_color,
                backdrop,
                source,
            } => RendererFilter::Backdrop(BackdropFilter {
                region: *region,
                graph,
                base_color: *base_color,
                backdrop: backdrop.map(to_gpu_int_rect),
                source: source
                    .as_ref()
                    .map(|(texture, x, y)| BackdropTexture { texture, x: *x, y: *y }),
            }),
            FilterDrawKind::Filtered {
                texture,
                source,
                x,
                y,
                opacity,
                blend_mode,
            } => RendererFilter::Filtered(FilteredTexture {
                texture,
                source: *source,
                x: *x,
                y: *y,
                graph,
                opacity: *opacity,
                blend_mode: *blend_mode,
            }),
        }
    }
}

impl ListedDraw {
    fn as_draw(&self) -> Draw<'_> {
        match self {
            Self::Scissor(rect) => Draw::SetScissor(Some(to_gpu_int_rect(*rect))),
            Self::Clear => Draw::Clear(GpuColor::default()),
            Self::MaskedTexture(draw) => Draw::DrawMaskedTexture {
                texture: &draw.texture,
                source: draw.source,
                mask: &draw.mask,
                mask_source: draw.mask_source,
                kind: draw.kind,
                destination: draw.destination,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                opacity: draw.opacity,
            },
            Self::Texture(draw) => Draw::DrawTexture {
                texture: &draw.texture,
                source: draw.source,
                destination: draw.destination,
                transform: draw.transform,
                filter: draw.filter,
                opacity: draw.opacity,
                blend_mode: draw.blend_mode,
                opaque: draw.opaque,
            },
            Self::Glyphs { .. }
            | Self::Images(_)
            | Self::Shapes(_)
            | Self::Shadows(_)
            | Self::Filter(_)
            | Self::Clip(_) => {
                unreachable!(
                    "DrawList::draws() draws the masks of glyph runs, the images, the shapes, the shadows, the filters \
                     and the clips"
                )
            }
        }
    }
}

enum NativeDraw {
    Draw(ListedDraw),
    Glyphs(GpuColor),
    Images,
    Shapes,
    Shadows,
}

pub(super) struct PagePaintOptions {
    pub allows_lcd_text: bool,
    pub tile_origin: Option<[i32; 2]>,
    pub gain_map_headroom: f32,
}

pub(super) enum DecodedImage {
    Texture(Texture),
    Parts(Vec<ImagePart>),
}

/// The texture of a layer that a part of a split 3D plane drew, which later parts of the paint draw again, see
/// `PaintData::is_layer_on_polygon()`.
struct KeptLayer {
    offscreen: u32,
    texture: Texture,
    /// The pixels that the texture holds, and the pixel of the target that its top-left texel holds.
    bounds: IntRect,
    origin: (i32, i32),
}

/// The most bytes of the textures that a painter keeps for later parts of split 3D planes.
const MOST_KEPT_LAYER_BYTES: u64 = 32 << 20;

/// Queue when as many textures wait as the pool keeps, or at half of its bytes, which leaves room for textures from
/// other lists. A lower count queues the lists of pages with a few small layers in every frame and frees no memory.
const WAITING_TEXTURE_LIMITS: (usize, u64) = {
    let (count, bytes) = GpuComposition::spare_texture_limits();
    (count, bytes / 2)
};

/// The list that the draws go to now: that of the innermost native layer that is open, or that of the target.
fn current(lists: &mut [OpenDrawList]) -> &mut OpenDrawList {
    lists.last_mut().expect("a painter has the list of its target")
}

/// What a painter leaves when it closes.
struct Closed {
    counters: PainterCounters,
    /// The lists to render, in their order.
    renders: Vec<RecordedDrawList>,
    /// The rasters of tiles that the queue paints, which the cache takes once they are rendered.
    rastered_tiles: Vec<(TileRasterKey, Rc<PaintingSurface>)>,
}

/// A layer that the GPU draws.
struct NativeLayer {
    /// The pixels that the texture holds, within those of the layer.
    bounds: IntRect,
    /// The pixels of the whole layer.
    layer_bounds: IntRect,
    dither_origin: [i32; 2],
    opacity: f32,
    blend_mode: BlendMode,
    /// The filter that the texture goes through into the parent.
    filter: Option<OwnedGraph>,
    role: LayerRole,
    /// The mask that the texture is multiplied by before its effects apply.
    mask: Option<LayerMask>,
    /// Whether a mask layer that drew nothing closed over it, which leaves none of its pixels.
    masked_out: bool,
    /// Whether it is composited through the clip that it was pushed under, which is not one rect.
    through_clip: bool,
    /// Where its pixels are in a space of their own, see `LayerSpace`: the space, and the pixels of the space where the
    /// result of the filter is drawn.
    space: Option<(LayerSpace, IntRect)>,
    /// Whether it holds a plane drawn flat, see `flat_plane()`, whose pixels are in the space of the plane.
    flat: bool,
}

impl NativeLayer {
    fn allows_draw_to_move(&self) -> bool {
        !self.flat
            && self.role == LayerRole::Content
            && self.opacity >= 1.0
            && self.blend_mode == BlendMode::SourceOver
            && self.filter.is_none()
            && self.mask.is_none()
            && self.space.is_none()
            && !self.masked_out
    }
}

struct LayerFilter {
    graph: OwnedGraph,
    space: Option<LayerSpace>,
}

/// With skew or rotated unequal scaling, the filter runs after scaling the layer's axes and before the remaining transform.
#[derive(Clone, Copy, Debug)]
pub(super) struct LayerSpace {
    scale_x: f32,
    scale_y: f32,
    /// Maps pixels of the space to pixels of the parent, as x' = a x + c y + e and y' = b x + d y + f, in the order
    /// [a, b, c, d, e, f].
    pub(super) to_parent: [f32; 6],
    pub(super) to_space: [f32; 6],
}

impl LayerSpace {
    /// The space for a layer under the matrix, which has no perspective. None where it cannot be inverted.
    pub(super) fn of(matrix: &FloatMatrix4x4) -> Option<Self> {
        let m = matrix.elements.map(|row| row.map(f64::from));
        let (a, b, c, d, e, f) = (m[0][0], m[1][0], m[0][1], m[1][1], m[0][3], m[1][3]);
        let (scale_x, scale_y) = ((a * a + b * b).sqrt(), (c * c + d * d).sqrt());
        if !(scale_x > 0.0 && scale_y > 0.0 && scale_x.is_finite() && scale_y.is_finite()) {
            return None;
        }
        let [a, b, c, d] = [a / scale_x, b / scale_x, c / scale_y, d / scale_y];
        let determinant = a * d - b * c;
        if !(determinant.is_finite() && determinant != 0.0 && e.is_finite() && f.is_finite()) {
            return None;
        }
        let to_space = [
            d / determinant,
            -b / determinant,
            -c / determinant,
            a / determinant,
            (c * f - d * e) / determinant,
            (b * e - a * f) / determinant,
        ]
        .map(|value| value as f32);
        let scales = [scale_x as f32, scale_y as f32];
        scales
            .into_iter()
            .all(|scale| scale > 0.0 && scale.is_finite())
            .then_some(Self {
                scale_x: scales[0],
                scale_y: scales[1],
                to_parent: [a, b, c, d, e, f].map(|value| value as f32),
                to_space,
            })
            .filter(|space| space.to_space.into_iter().all(f32::is_finite))
    }

    fn reduced(mut self, by: f32) -> Self {
        self.scale_x /= by;
        self.scale_y /= by;
        for value in &mut self.to_parent[..4] {
            *value *= by;
        }
        for value in &mut self.to_space {
            *value /= by;
        }
        self
    }

    /// How the parameters of a filter map into pixels of the space.
    pub(super) fn filter_space(&self) -> FilterSpace {
        FilterSpace {
            scale_x: self.scale_x,
            scale_y: self.scale_y,
            ..FilterSpace::PIXELS
        }
    }

    fn matrix(&self) -> FloatMatrix4x4 {
        FloatMatrix4x4 {
            elements: [
                [self.scale_x, 0.0, 0.0, 0.0],
                [0.0, self.scale_y, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    fn as_matrix([a, b, c, d, e, f]: [f32; 6]) -> FloatMatrix4x4 {
        FloatMatrix4x4 {
            elements: [
                [a, c, 0.0, e],
                [b, d, 0.0, f],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// The pixels of the space that hold pixels of the parent within the edges.
    fn edges_in_space(&self, edges: Edges) -> Edges {
        if edges.is_empty() {
            return Edges::EMPTY;
        }
        let [a, b, c, d, e, f] = self.to_space;
        let corners = [
            (edges.left, edges.top),
            (edges.right, edges.top),
            (edges.left, edges.bottom),
            (edges.right, edges.bottom),
        ]
        .map(|(x, y)| {
            let (x, y) = (x as f32, y as f32);
            (a * x + c * y + e, b * x + d * y + f)
        });
        let left = corners.iter().map(|corner| corner.0).fold(f32::INFINITY, f32::min);
        let top = corners.iter().map(|corner| corner.1).fold(f32::INFINITY, f32::min);
        let right = corners.iter().map(|corner| corner.0).fold(f32::NEG_INFINITY, f32::max);
        let bottom = corners.iter().map(|corner| corner.1).fold(f32::NEG_INFINITY, f32::max);
        let limit = (i32::MAX / 4) as f32;
        canvas_state::round_out([left, top, right, bottom].map(|edge| edge.clamp(-limit, limit)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerRole {
    Content,
    Mask(MaskKind),
}

struct LayerMask {
    texture: Texture,
    origin: (i32, i32),
    kind: MaskKind,
}

/// The bounds and clip are in pixels of the offscreen. The serial distinguishes repeated traversal of the same offscreen.
#[derive(Clone, Copy)]
struct Level {
    bounds: Edges,
    to_space: Option<FloatMatrix4x4>,
    mask_rect: Option<(ReplayClip, FloatMatrix4x4)>,
    serial: u64,
}

#[derive(Clone, Default)]
struct OffscreenPart {
    split: bool,
    backdrop: Option<(Texture, IntRect)>,
}

#[derive(Clone, Copy)]
struct ItemRun<'p> {
    items: &'p [Item<'p>],
    base: u32,
    level: Level,
}

#[derive(Clone, Copy)]
struct FlatRun<'p> {
    run: ItemRun<'p>,
    above: u32,
    row: usize,
}

type PaintWork<'a, 'p> = Vec<PaintTask<'a, 'p>>;
type ResumePaint<'a, 'p> = Box<dyn FnOnce(&mut GpuPainter<'a>, &mut PaintWork<'a, 'p>) + 'p>;

enum PaintTask<'a, 'p> {
    Resume(ResumePaint<'a, 'p>),
    EnterTile(Box<PaintTile<'a>>),
    CloseTile,
}

struct PaintTile<'a> {
    painter: GpuPainter<'a>,
    native: NativeTile,
    key: Option<TileRasterKey>,
}

/// The raster of a tile on the GPU, see tile_rasters.rs.
#[derive(Clone)]
struct NativeTile {
    surface: Rc<PaintingSurface>,
    texture: Texture,
    /// For a raster larger than a texture, the part of it that the next command shows, see `TileRaster::shown`, in
    /// pixels of the raster, which the texture holds. None where the texture holds the whole raster.
    part: Option<IntRect>,
    /// The size of the whole raster, in pixels.
    raster: IntSize,
}

/// The most bytes that the part of a raster of a tile larger than a texture takes.
const MOST_TILE_PART_BYTES: u64 = 64 << 20;

/// The longest side of a part of a clip that `GpuPainter::leaf_in_parts()` splits further.
const SMALLEST_PATH_PART_SIDE: i32 = 256;

/// The stack to leave for one more level and its leaf draws, path rasterization, and calls into the host and wgpu.
const STACK_HEADROOM_FOR_LEVEL: usize = 256 * 1024;

/// The most levels of items that can be open where the bounds of the stack are unknown.
const MOST_NESTED_LEVELS_WITHOUT_STACK_BOUNDS: u32 = 128;

/// Why the GPU could not draw a call that it can draw in other states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeafFallback {
    /// A glyph has no mask that the atlas can hold.
    TextMask,
    /// The blur of the shadow needs a region larger than the renderer makes, or its regions take more than one render
    /// holds, also in the smallest part of the clip, see `GpuPainter::leaf_in_parts()`.
    ShadowTooLarge,
    /// The rasterizer of paths refused the path.
    PathRefused,
    /// The coverage of the shape takes more than one render holds, also in the smallest part of the clip, see
    /// `GpuPainter::leaf_in_parts()`.
    CoverageTooLarge,
    InvalidCommand,
    FlatPlane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerFallback {
    /// No texture can hold what the layer holds, as for the layer of a wide filter.
    LayerTooLarge,
    FlatPlane,
    EmptyFilterSpace,
    InvalidFilter,
}

#[derive(Clone, Copy)]
enum LayerNotInPlace {
    /// It has an opacity, a blend mode, a filter or a backdrop filter.
    Effects,
    /// It is a layer of a part of a split 3D plane.
    Polygon,
    /// It goes into the target through a clip that is not a rect of whole pixels.
    ClipShape,
    /// The target does not start transparent.
    Target,
    /// Its bounds are not known, are empty, reach past the target, or hold pixels where its content is not.
    Bounds,
}

const LAYER_NOT_IN_PLACE_NAMES: [&str; 5] = ["effects", "polygon", "clip_shape", "target", "bounds"];

counters! {
#[derive(Clone, Copy)]
pub struct PainterCounters {
    pub paints: u64,
    pub calls_by_class: [u64; 3] => |counters, json| {
        write_counts(json, "calls_by_class", ["state", "native_leaf", "native_layer"], &counters.calls_by_class);
    },
    pub calls_by_row: [u64; ROW_COUNT] => |counters, json| {
        write_rows(json, "calls_by_row", &counters.calls_by_row);
    },
    pub native_layers: u64,
    pub layer_textures_taken: u64,
    pub lists_queued_for_textures: u64,
    /// Backdrop filters that the GPU drew in place.
    pub native_backdrops: u64,
    pub native_filters: u64,
    pub native_masks: u64,
    /// Layers that empty the clip, inside which nothing draws.
    pub empty_layers: u64,
    /// Native layers that held no pixels, or masks of such layers, which got no render and no composite.
    pub layers_without_pixels: u64,
    /// Layers of parts of split 3D planes whose textures the painter kept, and those that it drew from a kept texture.
    pub kept_layers_drawn: u64,
    pub kept_layers_reused: u64,
    /// Layers without effects whose draw went into their parents, see `DrawList::move_into()`.
    pub layers_drawn_in_parent: u64,
    /// First layers of paints whose items the painter drew into the target, and those that it did not, by
    /// `LAYER_NOT_IN_PLACE_NAMES`, see `GpuPainter::layer_in_place()`.
    pub layers_in_place: u64,
    pub layers_not_in_place: [u64; LAYER_NOT_IN_PLACE_NAMES.len()] => |counters, json| {
        write_counts(json, "layers_not_in_place", LAYER_NOT_IN_PLACE_NAMES, &counters.layers_not_in_place);
    },
    /// Native draws and layers whose clip the renderer did not take, by `ClipFallback::ALL`.
    pub clip_fallbacks: [u64; ClipFallback::ALL.len()] => |counters, json| {
        write_counts(json, "clips_not_taken", ClipFallback::ALL.map(ClipFallback::name), &counters.clip_fallbacks);
    },
    /// Native draws by their clip: only a scissor rect where the clip keeps every pixel of its bounds, only a scissor
    /// rect made of the clips, and a clip of the renderer. Then the native layers composited through a clip of the
    /// renderer.
    pub draws_by_clip: [u64; 3],
    pub layers_through_clips: u64,
    /// Box and text shadows that the renderer draws, one for each layer of a text shadow.
    pub shadow_draws: u64,
    /// Lists of a painter that went into the queue early, as a list held what one render can hold.
    pub early_renders: u64,
    /// Rasters of tiles that the GPU painted, and those that came from the cache instead.
    pub tile_rasters: u64,
    pub tile_rasters_omitted_under_pressure: u64,
    pub tile_raster_sources_missing: u64,
    pub source_snapshots: u64,
    pub source_snapshots_omitted_under_pressure: u64,
    pub image_tiles_omitted_under_pressure: u64,
    pub image_uploads_omitted_under_pressure: u64,
    pub invalid_backdrop_edges: u64,
    pub invalid_filter_graphs: u64,
    pub invalid_page_geometry: u64,
    pub invalid_page_commands: u64,
    pub unavailable_replay_sources: u64,
    pub color_glyph_runs_omitted_under_pressure: u64,
    pub glyph_runs_drawn_from_small_masks: u64,
    pub tile_raster_hits: u64,
    /// Planes under perspective drawn flat, see `GpuPainter::flat_plane()`, and the textures of such planes that have a
    /// lower scale than the near end of what they hold asks.
    pub flat_planes: u64,
    pub flat_planes_lowered: u64,
    /// Bands of planes drawn flat whose texture could not hold them at the scale of their near end, see
    /// `flat_planes::Plane::bands()`.
    pub flat_plane_bands: u64,
    pub paint_texture_limit: u64,
    pub paint_texture_waits: u64,
    pub layers_over_memory_limit: u64,
    pub layers_reduced: u64,
    pub layers_clipped_in_parts: u64,
    pub layers_split: u64,
    pub page_geometry_omitted_under_pressure: u64,
    pub paths_omitted_after_raster_refusal: u64,
    pub layers_omitted_under_pressure: u64,
    pub layer_targets_omitted_by_row: [u64; ROW_COUNT] => |counters, json| {
        write_rows(json, "layer_targets_omitted_by_row", &counters.layer_targets_omitted_by_row);
    },
}
}

fn write_rows(json: &mut String, key: &str, counts: &[u64]) {
    let rows = counts.iter().enumerate().filter(|(_, count)| **count != 0);
    let (names, counts): (Vec<String>, Vec<u64>) = rows.map(|(row, count)| (row_name(row), *count)).unzip();
    write_counts(json, key, names, &counts);
}

pub struct GpuPainter<'a> {
    composition: &'a Rc<GpuComposition>,
    target: Rc<PaintingSurface>,
    lists: Vec<OpenDrawList>,
    renders: Vec<RecordedDrawList>,
    rastered_tiles: Vec<(TileRasterKey, Rc<PaintingSurface>)>,
    target_state: FfiCanvasState,
    color_format: wgpu::TextureFormat,
    size: IntSize,
    context_id: u64,
    resources: PaintingResources,
    allows_lcd_text: bool,
    base: Level,
    /// The matrix and clip of the item or offscreen, and the map into the space of the offscreen that it is in.
    matrix: FloatMatrix4x4,
    clip: ChainClip,
    to_space: Option<FloatMatrix4x4>,
    at_base: bool,
    /// The clips of the items of the paint, by their innermost entry and the serial of their level.
    chain_clips: HashMap<(u32, u64), ChainClip>,
    serials: u64,
    /// The count of offscreens whose items draw into the offscreen around them, as a layer with a backdrop filter and
    /// no other effect does.
    plain_levels: u32,
    /// The native layers that are open, innermost last.
    layers: Vec<NativeLayer>,
    /// The pixels where the target is known to be opaque below text, see the docs at the top. Empty where none are.
    opaque_text_background: IntRect,
    /// Whether every pixel of the target is transparent when the paint begins.
    target_is_transparent: bool,
    /// The bounds and dither origin of the layer drawn into the target, see `layer_in_place()`.
    layer_in_place: Option<(IntRect, [i32; 2])>,
    /// Where the border of the first tile would start in the target.
    tile_origin: Option<[i32; 2]>,
    gain_map_headroom: f32,
    /// The masks of the glyph run that is drawn now.
    glyph_masks: Vec<PlacedMask>,
    /// The draws of the image command that is drawn now.
    image_draws: Vec<ImageDraw>,
    /// The draws of the shape command that is drawn now.
    shapes: Shapes,
    /// The box or text shadows of the shadow command that is drawn now.
    shadow_draws: Vec<ShadowDraw>,
    leaf_part: Option<IntRect>,
    /// The raster of a tile that the GPU painted, which the command that is drawn now draws.
    next_tile: Option<NativeTile>,
    next_tile_skipped: bool,
    /// The paint row of the item that needs a flat plane.
    flat_request: Option<usize>,
    lowest_stack_address: Option<usize>,
    /// Where the stack bounds are unknown, the open levels of this painter and the painters that opened it.
    levels_open: u32,
    /// The layers that earlier parts of split 3D planes kept.
    kept_layers: Vec<KeptLayer>,
    pub counters: PainterCounters,
}

impl<'a> GpuPainter<'a> {
    /// Opens a painter on the target, whose texture holds its current pixels, and whose canvas has `target_state`: a
    /// matrix that only scales and translates, and a clip of one rect.
    pub(super) fn begin(
        composition: &'a Rc<GpuComposition>,
        target: &Rc<PaintingSurface>,
        target_state: FfiCanvasState,
        context_id: u64,
        resources: PaintingResources,
        options: PagePaintOptions,
    ) -> Self {
        let PagePaintOptions {
            allows_lcd_text,
            tile_origin,
            gain_map_headroom,
        } = options;
        let target_texture = match &*target.gpu_side().borrow() {
            GpuSide::Texture(side) => side.texture().clone(),
            _ => unreachable!("a painter of the GPU paints into a surface with a texture"),
        };
        let color_format = target_texture.wgpu_texture().format();
        let gain_map_headroom = if color_format == EXTENDED_TEXTURE_FORMAT && gain_map_headroom.is_finite() {
            gain_map_headroom.max(1.0)
        } else {
            1.0
        };
        let target_is_transparent = composition.is_cleared_to_transparent(&target_texture);
        composition.painted_targets.borrow_mut().push(target.clone());
        let RecordedDrawList { target: texture, list } = RecordedDrawList::new(target_texture);
        let root = OpenDrawList {
            target: ListTarget::Texture(texture),
            list,
        };
        Self {
            composition,
            target: target.clone(),
            lists: vec![root],
            renders: Vec::new(),
            rastered_tiles: Vec::new(),
            target_state,
            color_format,
            size: target.size(),
            context_id,
            resources,
            allows_lcd_text,
            base: Level {
                bounds: Edges {
                    left: 0,
                    top: 0,
                    right: target.size().width,
                    bottom: target.size().height,
                }
                .intersected(Edges::of(target_state.device_clip)),
                to_space: None,
                mask_rect: None,
                serial: 0,
            },
            matrix: FloatMatrix4x4::identity(),
            clip: ChainClip {
                bounds: Edges::EMPTY,
                whole: true,
                placement: Ok(Placement::rect(IntRect::default())),
                placements: None,
            },
            to_space: None,
            at_base: false,
            chain_clips: HashMap::new(),
            serials: 0,
            plain_levels: 0,
            layers: Vec::new(),
            opaque_text_background: IntRect::default(),
            target_is_transparent,
            layer_in_place: None,
            tile_origin: tile_origin.map(|[x, y]| {
                let axis = |origin: i32, translation: f32| {
                    origin
                        .saturating_add(translation.floor() as i32)
                        .saturating_sub(TILE_BORDER_IN_DEVICE_PIXELS)
                };
                [axis(x, target_state.translate_x), axis(y, target_state.translate_y)]
            }),
            gain_map_headroom,
            glyph_masks: Vec::new(),
            image_draws: Vec::new(),
            shapes: Shapes::default(),
            shadow_draws: Vec::new(),
            leaf_part: None,
            next_tile: None,
            next_tile_skipped: false,
            flat_request: None,
            lowest_stack_address: ak::stack::lowest_address_of_this_thread(),
            levels_open: 0,
            kept_layers: Vec::new(),
            counters: PainterCounters {
                paints: 1,
                ..Default::default()
            },
        }
    }

    pub fn canvas_at_start(&self) -> CanvasAtStart {
        CanvasAtStart {
            matrix: canvas_state::matrix_of_target(&self.target_state),
            clip_bounds: self.base.bounds.to_int_rect(),
        }
    }

    pub fn finish(self) -> PainterCounters {
        let composition = self.composition;
        let Closed {
            counters,
            renders,
            rastered_tiles,
        } = self.close();
        for mut list in renders {
            composition.render_list(&mut list);
        }
        let mut tile_rasters = composition.tile_rasters().borrow_mut();
        for (key, surface) in rastered_tiles {
            tile_rasters.add(key, surface);
        }
        counters
    }

    /// Closes what the replay left open, and answers the queue without running it.
    fn close(mut self) -> Closed {
        self.queue_open_lists();
        for kept in std::mem::take(&mut self.kept_layers) {
            self.composition.spare_texture(kept.texture);
        }
        let mut targets = self.composition.painted_targets.borrow_mut();
        let target = targets.pop().expect("the painter has a target");
        assert!(
            Rc::ptr_eq(&target, &self.target),
            "painters close in the order they opened"
        );
        drop(targets);
        Closed {
            counters: self.counters,
            renders: std::mem::take(&mut self.renders),
            rastered_tiles: std::mem::take(&mut self.rastered_tiles),
        }
    }

    /// Puts the lists that are open into the queue, outermost first, and leaves empty lists in their place.
    fn queue_open_lists(&mut self) {
        for index in 0..self.lists.len() {
            let list = self.lists[index].take_for_render();
            let texture = self.queue_layer(list);
            self.lists[index].target = ListTarget::Texture(texture);
        }
    }

    fn release_after_current(&mut self, textures: impl IntoIterator<Item = Texture>, reads: bool) {
        if !reads {
            for texture in textures {
                self.composition.spare_texture(texture);
            }
            return;
        }
        let list = current(&mut self.lists);
        list.textures_to_release.extend(textures);
        let (count, bytes) = WAITING_TEXTURE_LIMITS;
        if list.textures_to_release.len() < count
            && list.textures_to_release.iter().map(Texture::memory_bytes).sum::<u64>() < bytes
        {
            return;
        }
        // A single draw can move into the parent. Rendering it here can round its pixels again.
        if !list.rendered
            && self.layers.last().is_some_and(NativeLayer::allows_draw_to_move)
            && list
                .draws
                .iter()
                .filter(|draw| !matches!(draw, ListedDraw::Clear | ListedDraw::Scissor(_) | ListedDraw::Clip(_)))
                .nth(1)
                .is_none()
        {
            return;
        }
        let part = list.take_for_render();
        // Keep the budget and recent clips so the limit on draws stays the same.
        list.used = part.used;
        let recent = part.clips.len().saturating_sub(DrawList::RECENT_CLIPS);
        list.clips.extend_from_slice(&part.clips[recent..]);
        let texture = self.queue_layer(part);
        current(&mut self.lists).target = ListTarget::Texture(texture);
        self.counters.lists_queued_for_textures += 1;
    }

    /// Takes the target before the textures that the list reads go back to the spares.
    fn queue_layer(&mut self, OpenDrawList { target, mut list }: OpenDrawList) -> Texture {
        let texture = self.take_target(target);
        if self.composition.is_omitted_layer(&texture) {
            for texture in list.did_render() {
                self.composition.spare_texture(texture);
            }
        } else {
            self.queue(RecordedDrawList {
                target: texture.clone(),
                list,
            });
        }
        texture
    }

    fn take_target(&mut self, target: ListTarget) -> Texture {
        match target {
            ListTarget::Texture(texture) => texture,
            ListTarget::Layer { part, row } => match self.take_layer_part_texture(part) {
                Some(texture) => {
                    self.counters.layer_textures_taken += 1;
                    texture
                }
                None => {
                    self.counters.layers_omitted_under_pressure += 1;
                    self.counters.layer_targets_omitted_by_row[row] += 1;
                    self.composition.omitted_layer()
                }
            },
        }
    }

    fn color_layer_part(&self, bounds: IntRect, size: IntSize) -> Option<LayerPart> {
        self.composition
            .layer_part(bounds, size)
            .map(|part| part.with_format(self.color_format))
    }

    fn color_texel_bytes(&self) -> u64 {
        u64::from(self.color_format.block_copy_size(None).unwrap_or(4))
    }

    fn take_layer_part(&mut self, bounds: IntRect) -> Option<(Texture, TargetPart)> {
        let part = self.color_layer_part(bounds, self.size)?;
        Some((self.take_layer_part_texture(part)?, part.part))
    }

    fn take_layer_part_texture(&mut self, part: LayerPart) -> Option<Texture> {
        if let Some(texture) = self.composition.take_layer_part_texture(part) {
            return Some(texture);
        }
        if self.retire_lists() {
            return self.composition.take_layer_part_texture(part);
        }
        None
    }

    /// Runs work whose inputs are ready.
    fn retire_lists(&mut self) -> bool {
        for mut list in self.renders.drain(..) {
            self.composition.render_list(&mut list);
        }
        self.counters.paint_texture_waits += 1;
        self.composition.retire_paint_memory()
    }

    /// A list that takes one of these spares goes into the queue after the list that reads it.
    fn queue(&mut self, mut list: RecordedDrawList) {
        for texture in std::mem::take(&mut list.textures_to_release) {
            self.composition.spare_texture(texture);
        }
        self.renders.push(list);
    }

    fn canvas_state(&self) -> FfiCanvasState {
        let matrix = self.matrix;
        let m = &matrix.elements;
        FfiCanvasState {
            is_scale_translate: canvas_state::is_scale_translate(&matrix),
            scale_x: m[0][0],
            scale_y: m[1][1],
            translate_x: m[0][3],
            translate_y: m[1][3],
            clip_is_rect: self.clip.whole,
            device_clip: self.clip.bounds.to_int_rect(),
            draws_lcd_text: self.target_state.draws_lcd_text,
        }
    }

    pub fn paint(&mut self, data: &PaintData<'_>) {
        self.counters.unavailable_replay_sources += data.unavailable_replay_sources;
        let mut work = Vec::new();
        let base = self.base;
        self.items(data, &data.items, 0, &base, &mut work);
        if !work.is_empty() {
            self.resume_paint(work);
        }
    }

    /// The innermost suspended call adds its work first. Reverse each new group so its first task runs next.
    #[cold]
    fn resume_paint(&mut self, mut work: PaintWork<'a, '_>) {
        let mut tiles = Vec::new();
        work.reverse();
        while let Some(task) = work.pop() {
            let start = work.len();
            match task {
                PaintTask::EnterTile(mut tile) => {
                    tile.painter.levels_open = 0;
                    tiles.push(tile);
                }
                PaintTask::Resume(resume) => {
                    let painter = tiles.last_mut().map_or_else(|| &mut *self, |tile| &mut tile.painter);
                    resume(painter, &mut work);
                }
                PaintTask::CloseTile => {
                    let tile = tiles.pop().expect("the tile painter is open");
                    let parent = tiles.last_mut().map_or_else(|| &mut *self, |tile| &mut tile.painter);
                    let PaintTile { painter, native, key } = *tile;
                    parent.finish_tile(painter, native, key);
                }
            }
            work[start..].reverse();
        }
    }

    fn next_serial(&mut self) -> u64 {
        self.serials += 1;
        self.serials
    }

    /// Draws items whose clips go up to `base`. Where the stack is low, the walk continues after unwinding.
    fn items<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        items: &'p [Item<'p>],
        base: u32,
        level: &Level,
        work: &mut PaintWork<'a, 'p>,
    ) {
        let level = *level;
        let too_deep = match self.lowest_stack_address {
            Some(lowest_address) => {
                let marker = 0u8;
                (&raw const marker as usize).saturating_sub(lowest_address) < STACK_HEADROOM_FOR_LEVEL
            }
            None => self.levels_open >= MOST_NESTED_LEVELS_WITHOUT_STACK_BOUNDS,
        };
        let run = ItemRun { items, base, level };
        if too_deep {
            work.push(PaintTask::Resume(Box::new(move |painter, work| {
                painter.items_from(data, run, 0, work);
            })));
            return;
        }
        if self.lowest_stack_address.is_none() {
            self.levels_open += 1;
        }
        self.items_from(data, run, 0, work);
        if self.lowest_stack_address.is_none() {
            self.levels_open -= 1;
        }
    }

    fn items_from<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        run: ItemRun<'p>,
        mut index: usize,
        work: &mut PaintWork<'a, 'p>,
    ) {
        let start = work.len();
        while index < run.items.len() {
            let item = &run.items[index];
            let clips_not_taken = self.counters.clip_fallbacks;
            match item.draw {
                ItemDraw::Offscreen(offscreen) => self.offscreen(data, item, offscreen, run.base, &run.level, work),
                _ => self.leaf(data, item, run.base, &run.level, work),
            }
            if work.len() != start {
                work.push(PaintTask::Resume(Box::new(move |painter, work| {
                    if let Some(next) = painter.after_item(data, run, index, clips_not_taken, work) {
                        painter.items_from(data, run, next, work);
                    }
                })));
                return;
            }
            let Some(next) = self.after_item(data, run, index, clips_not_taken, work) else {
                return;
            };
            index = next;
        }
    }

    fn after_item<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        run: ItemRun<'p>,
        index: usize,
        clips_not_taken: [u64; ClipFallback::ALL.len()],
        work: &mut PaintWork<'a, 'p>,
    ) -> Option<usize> {
        let Some(row) = self.flat_request.take() else {
            return Some(index + 1);
        };
        self.counters.clip_fallbacks = clips_not_taken;
        let start = work.len();
        let next = self.flat_plane(data, run.items, index, (run.base, &run.level), row, work);
        if work.len() != start {
            work.push(PaintTask::Resume(Box::new(move |painter, work| {
                painter.items_from(data, run, next, work);
            })));
            return None;
        }
        Some(next)
    }

    fn in_space_of_layer(&self) -> bool {
        self.layers.iter().any(|native| native.space.is_some() || native.flat)
    }

    fn draws_flat(&self) -> bool {
        MatrixClass::of(&self.matrix) == MatrixClass::Perspective
    }

    /// The clips of the chain from the entry up to `base`, outermost first, under the matrices of the level.
    fn chain_elements<'d>(
        &self,
        data: &'d PaintData<'_>,
        entry: u32,
        base: u32,
        level: &Level,
    ) -> Vec<ClipElement<'d>> {
        let mut chain = Vec::new();
        let mut at = entry;
        while at != base && at != 0 {
            chain.push(at);
            at = data.clips[at as usize].parent;
        }
        let mut elements = Vec::with_capacity(chain.len() + 1);
        if let Some((clip, matrix)) = level.mask_rect {
            elements.push(ClipElement::Rect { clip, matrix });
        }
        for entry in chain.iter().rev() {
            let clip = &data.clips[*entry as usize];
            let matrix = canvas_state::mapped(level.to_space.as_ref(), &data.transforms[clip.transform as usize]);
            elements.push(match clip.shape {
                ClipShape::Nothing => continue,
                ClipShape::Rect(rect) => ClipElement::Rect { clip: rect, matrix },
                ClipShape::Path {
                    path,
                    winding_rule,
                    shape,
                } => ClipElement::Path {
                    path: ClipPath::Tree(path),
                    winding_rule,
                    mode: ClipMode::Intersect,
                    matrix,
                    shape,
                },
                ClipShape::PathBytes {
                    bytes,
                    winding_rule,
                    mode,
                    shape,
                } => ClipElement::Path {
                    path: ClipPath::Serialized(libgfx_rust::path::Path::from_serialized_bytes(bytes)),
                    winding_rule,
                    mode,
                    matrix,
                    shape,
                },
                ClipShape::Polygon { first, count } => {
                    let vertices = &data.vertices[first as usize..(first + count) as usize];
                    ClipElement::Polygon(match &level.to_space {
                        Some(to_space) => {
                            let m = &to_space.elements;
                            vertices
                                .iter()
                                .map(|vertex| {
                                    let w = m[3][0] * vertex.x + m[3][1] * vertex.y + m[3][3];
                                    libgfx_rust::FloatVector3 {
                                        x: (m[0][0] * vertex.x + m[0][1] * vertex.y + m[0][3]) / w,
                                        y: (m[1][0] * vertex.x + m[1][1] * vertex.y + m[1][3]) / w,
                                        z: vertex.z,
                                    }
                                })
                                .collect()
                        }
                        None => vertices.to_vec(),
                    })
                }
            });
        }
        elements
    }

    fn clip_limits(&self) -> native_clips::ClipLimits<'_> {
        native_clips::ClipLimits {
            side: self.composition.max_texture_side(),
            coverage_bytes: self.composition.list_budget().coverage_bytes / 2,
            composition: self.composition,
        }
    }

    /// The clip of the chain from the entry up to `base`, in the pixels of the level.
    fn chain_clip(&mut self, data: &PaintData<'_>, entry: u32, base: u32, level: &Level) -> ChainClip {
        if let Some(clip) = self.chain_clips.get(&(entry, level.serial)) {
            return clip.clone();
        }
        let elements = self.chain_elements(data, entry, base, level);
        self.counters.calls_by_class[0] += elements.len() as u64;
        let clip = native_clips::chain_clip(
            level.bounds,
            &elements,
            &mut self.composition.coverages().borrow_mut(),
            self.clip_limits(),
        );
        self.chain_clips.insert((entry, level.serial), clip.clone());
        clip
    }

    fn leaf<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        item: &'p Item<'p>,
        base: u32,
        level: &Level,
        work: &mut PaintWork<'a, 'p>,
    ) {
        self.matrix = canvas_state::mapped(level.to_space.as_ref(), &data.transforms[item.transform as usize]);
        self.clip = self.chain_clip(data, item.clip, base, level);
        self.at_base =
            level.serial == self.base.serial && item.clip == base && self.layers.is_empty() && self.plain_levels == 0;
        let row = row_of(&item.draw);
        if let ItemDraw::Command {
            command_type,
            tile_raster,
            ..
        } = item.draw
        {
            if !draws_natively(command_type) {
                self.counters.invalid_page_commands += 1;
                return;
            }
            if let Some(tile_raster) = tile_raster {
                let start = work.len();
                self.raster_tile(data, tile_raster, work);
                if work.len() != start {
                    let level = *level;
                    work.push(PaintTask::Resume(Box::new(move |painter, _| {
                        painter.finish_leaf(data, item, base, &level, row);
                    })));
                    return;
                }
            }
        }
        self.finish_leaf(data, item, base, level, row);
    }

    fn finish_leaf(&mut self, data: &PaintData<'_>, item: &Item<'_>, base: u32, level: &Level, row: usize) {
        if let ItemDraw::FillRect(fill) = &item.draw {
            self.note_opaque_text_background(fill);
        }
        if let Ok(placement) = self.native_placement() {
            let drawn = self.native_draw(&item.draw, placement, None);
            match drawn {
                Ok(Some((placement, draw))) => {
                    self.count_native(row, 1);
                    self.push_native(&placement, draw);
                }
                Ok(None) => self.count_native(row, 1),
                Err(LeafFallback::InvalidCommand) => self.counters.invalid_page_commands += 1,
                Err(LeafFallback::ShadowTooLarge) => self.leaf_in_parts(data, item, base, level, row),
                Err(_) if self.draws_flat() => self.flat_request = Some(row),
                Err(LeafFallback::FlatPlane) => self.counters.invalid_page_geometry += 1,
                Err(LeafFallback::PathRefused | LeafFallback::CoverageTooLarge) => {
                    self.leaf_in_parts(data, item, base, level, row);
                }
                Err(LeafFallback::TextMask) => self.composition.count_unavailable_small_glyph_masks(),
            }
        } else if self.draws_flat() {
            self.flat_request = Some(row);
        } else {
            self.leaf_in_parts(data, item, base, level, row);
        }
        self.next_tile = None;
        self.next_tile_skipped = false;
    }

    fn draws_in_parts(reason: LeafFallback) -> bool {
        matches!(
            reason,
            LeafFallback::ShadowTooLarge | LeafFallback::CoverageTooLarge | LeafFallback::PathRefused
        )
    }

    fn clip_part_can_split(part: Edges, reason: ClipFallback) -> bool {
        let smallest_side = match reason {
            ClipFallback::PathRefused => SMALLEST_PATH_PART_SIDE,
            ClipFallback::MaskTooLarge => 1,
        };
        (part.right - part.left).max(part.bottom - part.top) > smallest_side
    }

    fn omit_clip_part(&mut self, reason: ClipFallback) {
        self.counters.clip_fallbacks[reason as usize] += 1;
        self.composition.count_omitted_clip_mask();
    }

    /// A part that does not fit is split in two along its longer side. The parts do not overlap.
    fn leaf_in_parts(&mut self, data: &PaintData<'_>, item: &Item<'_>, base: u32, level: &Level, row: usize) {
        let elements = self.chain_elements(data, item.clip, base, level);
        let shadow_clip = self.clip.placement.as_ref().ok().map(|placement| placement.scissor);
        let mut parts = vec![self.clip.bounds];
        while let Some(part) = parts.pop() {
            self.clip = native_clips::chain_clip(
                level.bounds.intersected(part),
                &elements,
                &mut self.composition.coverages().borrow_mut(),
                self.clip_limits(),
            );
            if self.clip.bounds.is_empty() {
                continue;
            }
            let placement = match self.native_placement() {
                Ok(placement) => placement,
                Err(reason) => {
                    if Self::clip_part_can_split(part, reason) {
                        let (first, second) = split_bounds(part);
                        parts.extend([second, first]);
                    } else {
                        self.omit_clip_part(reason);
                    }
                    continue;
                }
            };
            self.leaf_part = Some(part.to_int_rect());
            let drawn = self.native_draw(&item.draw, placement, shadow_clip);
            self.leaf_part = None;
            match drawn {
                Ok(Some((placement, draw))) => {
                    self.push_native(&placement, draw);
                }
                Ok(None) => {}
                Err(LeafFallback::InvalidCommand) => {
                    self.counters.invalid_page_commands += 1;
                    return;
                }
                Err(LeafFallback::FlatPlane) => {
                    self.counters.invalid_page_geometry += 1;
                    return;
                }
                Err(reason)
                    if Self::draws_in_parts(reason)
                        && (part.right - part.left).max(part.bottom - part.top)
                            > if matches!(reason, LeafFallback::PathRefused) {
                                SMALLEST_PATH_PART_SIDE
                            } else {
                                1
                            } =>
                {
                    let (first, second) = split_bounds(part);
                    parts.extend([second, first]);
                }
                Err(LeafFallback::PathRefused) => self.counters.paths_omitted_after_raster_refusal += 1,
                Err(LeafFallback::ShadowTooLarge | LeafFallback::CoverageTooLarge) => {
                    self.counters.page_geometry_omitted_under_pressure += 1;
                }
                Err(LeafFallback::TextMask) => self.composition.count_unavailable_small_glyph_masks(),
            }
        }
        self.count_native(row, 1);
    }

    fn offscreen<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        item: &'p Item<'p>,
        index: u32,
        base: u32,
        level: &Level,
        work: &mut PaintWork<'a, 'p>,
    ) {
        self.offscreen_part(data, item, index, base, *level, OffscreenPart::default(), work);
    }

    #[allow(clippy::too_many_arguments)]
    fn offscreen_part<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        item: &'p Item<'p>,
        index: u32,
        base: u32,
        level: Level,
        mut part: OffscreenPart,
        work: &mut PaintWork<'a, 'p>,
    ) {
        let offscreen = &data.offscreens[index as usize];
        self.matrix = canvas_state::mapped(level.to_space.as_ref(), &data.transforms[item.transform as usize]);
        self.clip = self.chain_clip(data, item.clip, base, &level);
        if self.clip.placement.is_err() {
            let elements = self.chain_elements(data, item.clip, base, &level);
            let placements = self.split_clip_placements(level.bounds, self.clip.bounds, &elements);
            if placements.iter().all(|placement| placement.scissor.is_empty()) {
                return;
            }
            self.clip.placements = Some(placements);
            self.counters.layers_clipped_in_parts += 1;
        }
        self.to_space = level.to_space;
        let row = row_of_offscreen(&data.offscreens[index as usize].kind);
        let needs_parts = match offscreen.kind {
            OffscreenKind::Layer(layer) => self.layer(data, item, index, &layer, (base, &level, &part), work),
            OffscreenKind::MaskedContent { mask, backdrop, pixels } => {
                let opened = match backdrop.filter(|backdrop| backdrop.backdrop_filter_bytes_size != 0) {
                    Some(backdrop) => self.open_backdrop_layer(
                        &ReplayLayer {
                            filter_bytes: std::ptr::null(),
                            filter_bytes_size: 0,
                            ..backdrop
                        },
                        row,
                        part.backdrop.as_ref(),
                        || Self::offscreen_can_split(data, offscreen, true),
                    ),
                    None => self.open_sized_layer(data, offscreen, &plain_layer(), &part, row),
                };
                let mask_rect = Some(mask.rect.to_float());
                self.in_layer(
                    data,
                    offscreen,
                    opened,
                    (pixels.map(|pixels| (pixels, mask_rect)), None),
                    row,
                    work,
                )
            }
            OffscreenKind::Group { group, mask } => {
                let layer = ReplayLayer {
                    opacity: group.opacity,
                    blend_mode: group.compositing_and_blending_operator,
                    filter_bytes: group.filter_bytes,
                    filter_bytes_size: group.filter_bytes_size,
                    ..plain_layer()
                };
                let opened = self.open_sized_layer(data, offscreen, &layer, &part, row);
                self.in_layer(
                    data,
                    offscreen,
                    opened,
                    (mask.map(|mask| (mask, None)), None),
                    row,
                    work,
                )
            }
            OffscreenKind::ForceDarkVectorImage => {
                // The filter changes each pixel by itself alone, so it filters pixels of the target under any matrix.
                let filter = LayerFilter {
                    graph: OwnedGraph::force_dark(),
                    space: None,
                };
                let opened = self.open_layer(&plain_layer(), Some(filter), LayerRole::Content, row);
                self.in_layer(data, offscreen, opened, (None, None), row, work)
            }
            OffscreenKind::MaskPixels { .. } | OffscreenKind::TileRaster(_) => {
                unreachable!("the pixels of a mask and the raster of a tile are not drawn by an item")
            }
        };
        if !needs_parts {
            return;
        }
        if !part.split && !Self::offscreen_can_split(data, offscreen, false) {
            if !reads_backdrop(offscreen) || !Self::offscreen_can_split(data, offscreen, true) {
                self.counters.layers_omitted_under_pressure += 1;
                return;
            }
            self.queue_open_lists();
            let Some((parent, bounds)) = self.current_target_texture() else {
                self.counters.layers_omitted_under_pressure += 1;
                return;
            };
            let Some((backdrop, bounds)) = self.snapshot_backdrop(parent, bounds) else {
                self.counters.layers_omitted_under_pressure += 1;
                return;
            };
            part.backdrop = Some((backdrop.clone(), bounds));
            work.push(PaintTask::Resume(Box::new(move |painter, _| {
                painter.release_after_current([backdrop], true);
            })));
        }
        part.split = true;
        let bounds = self.clip.bounds;
        let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        if width.max(height) <= 1 {
            self.counters.layers_omitted_under_pressure += 1;
            return;
        }
        let (first, second) = split_bounds(bounds);
        self.counters.layers_split += 1;
        for bounds in [second, first] {
            let level = Level {
                bounds,
                serial: self.next_serial(),
                ..level
            };
            let part = part.clone();
            work.push(PaintTask::Resume(Box::new(move |painter, work| {
                painter.offscreen_part(data, item, index, base, level, part, work);
            })));
        }
    }

    fn split_clip_placements(&mut self, base: Edges, bounds: Edges, elements: &[ClipElement<'_>]) -> Rc<[Placement]> {
        let mut placements = Vec::new();
        let mut pending = vec![bounds];
        while let Some(part) = pending.pop() {
            let clip = native_clips::chain_clip(
                base.intersected(part),
                elements,
                &mut self.composition.coverages().borrow_mut(),
                self.clip_limits(),
            );
            match clip.placement {
                Ok(placement) => placements.push(placement),
                Err(reason) if Self::clip_part_can_split(part, reason) => {
                    let (first, second) = split_bounds(part);
                    pending.extend([second, first]);
                }
                Err(reason) => self.omit_clip_part(reason),
            }
        }
        placements.into()
    }

    fn offscreen_can_split(data: &PaintData<'_>, root: &Offscreen<'_>, has_backdrop: bool) -> bool {
        let mut pending = vec![root];
        while let Some(offscreen) = pending.pop() {
            if reads_backdrop(offscreen) && (!has_backdrop || !std::ptr::eq(offscreen, root)) {
                return false;
            }
            pending.extend(offscreen.items.iter().filter_map(|item| match item.draw {
                ItemDraw::Offscreen(index) => data.offscreens.get(index as usize),
                _ => None,
            }));
            let mask = match offscreen.kind {
                OffscreenKind::MaskedContent { pixels, .. } => pixels,
                OffscreenKind::Group { mask, .. } => mask,
                _ => None,
            };
            pending.extend(mask.and_then(|index| data.offscreens.get(index as usize)));
        }
        true
    }

    /// Draws the items of an offscreen into a native layer that opened at the level, or none where the layer holds no
    /// pixels, and the items of the pixels of its mask into the layer of its mask. Then closes both. `kept` is the index
    /// of a layer of a part of a split 3D plane, whose texture the painter keeps for later parts where it can.
    fn in_layer<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        offscreen: &'p Offscreen<'p>,
        opened: Result<Option<Level>, LayerFallback>,
        (mask, kept): (Option<(u32, Option<FloatRect>)>, Option<u32>),
        row: usize,
        work: &mut PaintWork<'a, 'p>,
    ) -> bool {
        let content = match opened {
            Ok(content) => content,
            Err(LayerFallback::LayerTooLarge) => return true,
            Err(LayerFallback::InvalidFilter) => {
                self.counters.invalid_filter_graphs += 1;
                return false;
            }
            Err(LayerFallback::EmptyFilterSpace) => {
                self.count_empty_filter_space();
                return false;
            }
            // A layer that reads the backdrop reads pixels that a flat plane does not hold.
            Err(LayerFallback::FlatPlane) if self.draws_flat() && !reads_backdrop(offscreen) => {
                self.flat_request = Some(row);
                return false;
            }
            Err(LayerFallback::FlatPlane) => {
                self.count_empty_filter_space();
                return false;
            }
        };
        self.count_native(row, 2);
        let Some(content) = content else {
            return false;
        };
        let state = (self.matrix, self.clip.clone());
        let start = work.len();
        self.items(data, &offscreen.items, offscreen.clip, &content, work);
        if work.len() != start {
            work.push(PaintTask::Resume(Box::new(move |painter, work| {
                painter.after_layer_content(data, content, mask, kept, state, work);
            })));
        } else {
            self.after_layer_content(data, content, mask, kept, state, work);
        }
        false
    }

    fn after_layer_content<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        content: Level,
        mask: Option<(u32, Option<FloatRect>)>,
        kept: Option<u32>,
        state: (FloatMatrix4x4, ChainClip),
        work: &mut PaintWork<'a, 'p>,
    ) {
        if let Some((pixels, rect)) = mask {
            let pixels = &data.offscreens[pixels as usize];
            let OffscreenKind::MaskPixels { kind, .. } = pixels.kind else {
                unreachable!("a mask holds the pixels of a mask");
            };
            let kind = match kind {
                libgfx_rust::MaskKind::Alpha => MaskKind::Alpha,
                libgfx_rust::MaskKind::Luminance => MaskKind::Luminance,
            };
            // The layer of the mask opens within the bounds of the content, with the rect of the mask inside.
            self.matrix = canvas_state::mapped(content.to_space.as_ref(), &data.transforms[pixels.transform as usize]);
            self.clip = ChainClip {
                bounds: content.bounds,
                whole: true,
                placement: Ok(Placement::rect(content.bounds.to_int_rect())),
                placements: None,
            };
            let mask_rect = rect.map(|rect| {
                let clip = ReplayClip {
                    anti_aliased: false,
                    rect: self.rect_of_whole_pixels(rect),
                    corner_radii: Default::default(),
                    mode: ClipMode::Intersect,
                };
                (clip, self.matrix)
            });
            self.to_space = content.to_space;
            let mask_row = row_of_offscreen(&pixels.kind);
            let opened = self.open_layer(&plain_layer(), None, LayerRole::Mask(kind), mask_row);
            if let Ok(Some(mask_level)) = opened {
                let mask_level = Level {
                    mask_rect,
                    serial: self.next_serial(),
                    ..mask_level
                };
                let start = work.len();
                self.items(data, &pixels.items, pixels.clip, &mask_level, work);
                if work.len() != start {
                    work.push(PaintTask::Resume(Box::new(move |painter, _| {
                        painter.finish_layer_mask(state, kept);
                    })));
                } else {
                    self.finish_layer_mask(state, kept);
                }
                return;
            }
            if opened.is_err() {
                self.counters.layers_omitted_under_pressure += 1;
                (self.matrix, self.clip) = state;
                let list = self.lists.pop().expect("the layer of the content is open");
                let layer = self.layers.pop().expect("the layer of the content is open");
                self.discard_layer(list, layer);
                return;
            }
            if let Some(layer) = self.layers.last_mut() {
                layer.masked_out = true;
            }
        }
        self.finish_layer_content(state, kept);
    }

    fn finish_layer_mask(&mut self, state: (FloatMatrix4x4, ChainClip), kept: Option<u32>) {
        let layer = self.layers.pop().expect("the layer of the mask is open");
        self.close_layer(layer, None);
        self.finish_layer_content(state, kept);
    }

    fn finish_layer_content(&mut self, state: (FloatMatrix4x4, ChainClip), kept: Option<u32>) {
        (self.matrix, self.clip) = state;
        let layer = self.layers.pop().expect("the layer of the content is open");
        self.close_layer(layer, kept);
    }

    fn layer<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        item: &Item<'p>,
        index: u32,
        layer: &ReplayLayer,
        (base, level, part): (u32, &Level, &OffscreenPart),
        work: &mut PaintWork<'a, 'p>,
    ) -> bool {
        let offscreen = &data.offscreens[index as usize];
        let row = row_of_offscreen(&data.offscreens[index as usize].kind);
        // NaN and opacity at least one count as opaque.
        let has_effects = layer.opacity < 1.0
            || !matches!(
                layer.blend_mode,
                CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::SourceOver
            )
            || layer.filter_bytes_size != 0;
        // Such a layer draws over the opaque text background, so LCD text inside sees opaque pixels.
        let draws_directly = layer.can_draw_directly_for_lcd_text && !self.opaque_text_background.is_empty();
        let backdrop_in_place = layer.backdrop_filter_bytes_size != 0 && !has_effects;
        if draws_directly || backdrop_in_place {
            if backdrop_in_place {
                let chain = self.chain_elements(data, item.clip, base, level);
                match self.draw_backdrop(layer, (level.bounds, &chain)) {
                    Ok(()) => self.counters.native_backdrops += 1,
                    Err(LayerFallback::EmptyFilterSpace | LayerFallback::FlatPlane) => self.count_empty_filter_space(),
                    Err(LayerFallback::InvalidFilter) => self.counters.invalid_filter_graphs += 1,
                    Err(LayerFallback::LayerTooLarge) => self.counters.layers_omitted_under_pressure += 1,
                }
                self.count_native(row, 2);
            } else {
                self.counters.calls_by_class[0] += 1;
            }
            self.plain_levels += 1;
            let start = work.len();
            self.items(data, &offscreen.items, base, level, work);
            if work.len() != start {
                work.push(PaintTask::Resume(Box::new(|painter, _| painter.plain_levels -= 1)));
            } else {
                self.plain_levels -= 1;
            }
            return false;
        }
        if let Some(held) = self.layer_in_place(item, offscreen, (layer, has_effects), level) {
            self.count_native(row, 2);
            self.counters.layers_in_place += 1;
            let target = current(&mut self.lists);
            if target.draws.is_empty() {
                target.draws.push(ListedDraw::Clear);
            }
            let inside = Level {
                bounds: Edges::of(held),
                to_space: self.to_space,
                mask_rect: None,
                serial: self.next_serial(),
            };
            self.layer_in_place = Some((held, self.layer_dither_origin(layer, held)));
            let start = work.len();
            self.items(data, &offscreen.items, offscreen.clip, &inside, work);
            if work.len() != start {
                work.push(PaintTask::Resume(Box::new(|painter, _| painter.layer_in_place = None)));
            } else {
                self.layer_in_place = None;
            }
            return false;
        }
        // NB: A layer that the builder made for a part of a split 3D plane is drawn through the polygon of the part, above
        //     the clips of its items, see paint_data.rs.
        let on_polygon = !part.split && item.clip != offscreen.clip && item.clip != base;
        if on_polygon && let Some(kept) = self.kept_layers.iter().find(|kept| kept.offscreen == index) {
            self.counters.kept_layers_reused += 1;
            let (texture, source, bounds) = (
                kept.texture.clone(),
                kept.bounds.translated(-kept.origin.0, -kept.origin.1),
                kept.bounds,
            );
            let placement = match self.clip.placement.clone() {
                Ok(placement) if placement.clip.is_some() => Placement {
                    scissor: placement.scissor.intersected(bounds),
                    clip: placement.clip,
                },
                _ => Placement::rect(bounds),
            };
            if !bounds.is_empty() && layer.opacity > 0.0 {
                self.count_native(row, 2);
                let draw = TextureDraw {
                    texture,
                    source: to_gpu_rect(source.to_float()),
                    destination: to_gpu_rect(bounds.to_float()),
                    transform: Transform::IDENTITY,
                    filter: Filter::Nearest,
                    opacity: layer.opacity,
                    blend_mode: shape_draws::blend_mode_of_operator(layer.blend_mode),
                    opaque: false,
                };
                for placement in self.layer_placements(placement, Some(bounds)) {
                    self.make_room_for(&placement, &ListBudget::default());
                    current(&mut self.lists).push(&placement, ListedDraw::Texture(Box::new(draw.clone())));
                }
            }
            return false;
        }
        // A layer right on the polygon of a part has bounds that do not depend on the polygon.
        let kept_bounds = on_polygon
            .then(|| {
                let below = self.chain_clip(data, offscreen.clip, base, level);
                let projected = canvas_state::projected_content_bounds(&self.matrix, layer)?;
                let bounds = below.bounds.intersected(projected);
                (!bounds.is_empty()).then_some(bounds)
            })
            .flatten();
        let opened = if layer.backdrop_filter_bytes_size != 0 {
            self.open_backdrop_layer(layer, row, part.backdrop.as_ref(), || {
                Self::offscreen_can_split(data, offscreen, true)
            })
        } else if let Some(bounds) = kept_bounds {
            self.open_layer_with_bounds(layer, None, LayerRole::Content, row, Some(bounds))
        } else {
            self.open_sized_layer(data, offscreen, layer, part, row)
        };
        self.in_layer(data, offscreen, opened, (None, kept_bounds.map(|_| index)), row, work)
    }

    fn open_sized_layer(
        &mut self,
        data: &PaintData<'_>,
        offscreen: &Offscreen<'_>,
        layer: &ReplayLayer,
        part: &OffscreenPart,
        row: usize,
    ) -> Result<Option<Level>, LayerFallback> {
        let opened = self
            .layer_filter(layer)
            .and_then(|filter| self.open_layer(layer, filter, LayerRole::Content, row));
        let bounds = self.clip.bounds;
        let part_cannot_shrink = (bounds.right - bounds.left).max(bounds.bottom - bounds.top) <= 1;
        match opened {
            Err(LayerFallback::LayerTooLarge)
                if part_cannot_shrink
                    || self.filter_halo_exceeds_part(layer)
                    || (!part.split && !Self::offscreen_can_split(data, offscreen, false)) =>
            {
                self.open_reduced_layer(layer, row)
            }
            result => result,
        }
    }

    /// The first layer can draw into its parent when its effects, clip, content bounds and the clear state make compositing redundant.
    fn layer_in_place(
        &mut self,
        item: &Item<'_>,
        offscreen: &Offscreen<'_>,
        (layer, has_effects): (&ReplayLayer, bool),
        level: &Level,
    ) -> Option<IntRect> {
        let first = level.serial == self.base.serial
            && self.layers.is_empty()
            && self.plain_levels == 0
            && self.lists.len() == 1
            && !self.lists[0].drew;
        if !first {
            return None;
        }
        let plain = !has_effects && layer.backdrop_filter_bytes_size == 0;
        let bounds = canvas_state::layer_bounds(layer, self.clip.bounds, &normalized_perspective(&self.matrix), Some);
        let content = canvas_state::layer_content_bounds(&self.matrix, layer);
        let held = Some(bounds.to_int_rect()).filter(|held| {
            !held.is_empty()
                && gpu_composition::rect_of_size(self.size).contains_rect(*held)
                && content.is_none_or(|content| Edges::of(*held).intersected(content).to_int_rect() == *held)
        });
        let reason = if !plain {
            LayerNotInPlace::Effects
        } else if item.clip != offscreen.clip {
            LayerNotInPlace::Polygon
        } else if !self.clip.whole {
            LayerNotInPlace::ClipShape
        } else if !self.target_is_transparent {
            LayerNotInPlace::Target
        } else if let Some(held) = held {
            return Some(held);
        } else {
            LayerNotInPlace::Bounds
        };
        self.counters.layers_not_in_place[reason as usize] += 1;
        None
    }

    fn raster_tile<'p>(&mut self, data: &'p PaintData<'p>, index: u32, work: &mut PaintWork<'a, 'p>) {
        let raster_offscreen = &data.offscreens[index as usize];
        let OffscreenKind::TileRaster(tile) = raster_offscreen.kind else {
            unreachable!("a command draws the raster of a tile");
        };
        let row = row_of_offscreen(&data.offscreens[index as usize].kind);
        let scale = tile.raster_scale.max(1);
        let raster = IntSize {
            width: tile.size.width.saturating_mul(scale),
            height: tile.size.height.saturating_mul(scale),
        };
        let native_tile = |surface: Rc<PaintingSurface>| {
            let texture = GpuComposition::texture_of(&surface)?;
            let raster = surface.size();
            Some(NativeTile {
                surface,
                texture,
                part: None,
                raster,
            })
        };
        let key = (tile.cacheable
            && raster.width <= self.composition.max_texture_side() as i32
            && raster.height <= self.composition.max_texture_side() as i32)
            .then_some(TileRasterKey {
                context_id: self.context_id,
                resources: self.resources,
                key: tile.key,
                width: raster.width,
                height: raster.height,
                format: self.color_format,
                gain_map_headroom_bits: self.gain_map_headroom.to_bits(),
            });
        let rastered_now = |key: &TileRasterKey| {
            self.rastered_tiles
                .iter()
                .find(|(rastered, _)| rastered == key)
                .map(|(_, surface)| surface.clone())
        };
        if let Some(key) = &key
            && let Some(cached) = rastered_now(key).or_else(|| self.composition.tile_rasters().borrow_mut().get(key))
            && let Some(cached) = native_tile(cached)
        {
            self.count_native(row, 2);
            self.counters.tile_raster_hits += 1;
            self.next_tile = Some(cached);
            return;
        }
        if raster.is_empty() || tile.shown.is_empty() {
            self.count_native(row, 2);
            self.next_tile_skipped = true;
            return;
        }
        let max_side = self.composition.max_texture_side() as i32;
        let fits = raster.width <= max_side
            && raster.height <= max_side
            && raster.width as u64 * raster.height as u64 * self.color_texel_bytes() <= MOST_TILE_PART_BYTES;
        let full_tile = |size| {
            self.composition
                .create_tile_surface(size, &self.target, self.color_format)
                .and_then(native_tile)
        };
        let native = if fits {
            full_tile(raster)
        } else {
            self.tile_raster_part(raster, tile.shown).ok().flatten()
        }
        .or_else(|| {
            let size = self.bounded_raster_size(
                [f64::from(raster.width), f64::from(raster.height)],
                MOST_TILE_PART_BYTES,
            );
            full_tile(size)
        });
        let Some(native) = native else {
            self.counters.tile_rasters_omitted_under_pressure += 1;
            self.next_tile_skipped = true;
            return;
        };
        let key = key.filter(|_| native.part.is_none() && native.raster == raster);
        let (part_x, part_y) = native.part.map_or((0, 0), |part| (part.x, part.y));
        let (scale_x, scale_y) = if native.part.is_none() && native.raster != raster {
            (
                native.raster.width as f32 / raster.width as f32,
                native.raster.height as f32 / raster.height as f32,
            )
        } else {
            (1.0, 1.0)
        };
        let target_state = FfiCanvasState {
            is_scale_translate: true,
            scale_x: scale as f32 * scale_x,
            scale_y: scale as f32 * scale_y,
            translate_x: -part_x as f32,
            translate_y: -part_y as f32,
            clip_is_rect: true,
            device_clip: IntRect::new(0, 0, native.texture.width() as i32, native.texture.height() as i32),
            draws_lcd_text: false,
        };
        // The painter of the raster starts with a transparent texture, and LCD text is not allowed in it.
        let mut painter = GpuPainter::begin(
            self.composition,
            &native.surface,
            target_state,
            self.context_id,
            self.resources,
            PagePaintOptions {
                allows_lcd_text: false,
                tile_origin: None,
                gain_map_headroom: self.gain_map_headroom,
            },
        );
        current(&mut painter.lists).draws.push(ListedDraw::Clear);
        painter.target_is_transparent = true;
        if painter.lowest_stack_address.is_none() {
            painter.levels_open = self.levels_open;
        }
        self.count_native(row, 2);
        let level = Level {
            to_space: (native.part.is_some() || scale_x != 1.0 || scale_y != 1.0).then_some(FloatMatrix4x4 {
                elements: [
                    [scale_x, 0.0, 0.0, -part_x as f32],
                    [0.0, scale_y, 0.0, -part_y as f32],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            }),
            ..painter.base
        };
        let start = work.len();
        painter.items(data, &raster_offscreen.items, raster_offscreen.clip, &level, work);
        if work.len() != start {
            let tile = PaintTile { painter, native, key };
            work.insert(start, PaintTask::EnterTile(Box::new(tile)));
            work.push(PaintTask::CloseTile);
        } else {
            self.finish_tile(painter, native, key);
        }
    }

    fn finish_tile(&mut self, painter: GpuPainter<'a>, native: NativeTile, key: Option<TileRasterKey>) {
        let closed = painter.close();
        self.counters.add(&closed.counters);
        self.counters.tile_rasters += 1;
        self.renders.extend(closed.renders);
        self.rastered_tiles.extend(closed.rastered_tiles);
        target_texture_is_current(&native.surface);
        if let Some(key) = key {
            self.rastered_tiles.push((key, native.surface.clone()));
        }
        self.next_tile = Some(native);
    }

    fn push_native(&mut self, placement: &Placement, draw: NativeDraw) {
        let more = self.budget_of(placement, &draw);
        let mut with_clip = more;
        if let Some(clip) = &placement.clip {
            with_clip.add_clip(clip);
        }
        let may_split = matches!(draw, NativeDraw::Shadows | NativeDraw::Shapes)
            || (matches!(draw, NativeDraw::Images) && more.gradient_texels != 0);
        let split_batch = may_split && !with_clip.fits(&self.composition.list_budget());
        if !split_batch {
            self.make_room_for(placement, &more);
        }
        let kind = if placement.clip.is_some() {
            2
        } else if self.clip.whole {
            0
        } else {
            1
        };
        self.counters.draws_by_clip[kind] += 1;
        if split_batch && matches!(draw, NativeDraw::Shadows) {
            let shadows = std::mem::take(&mut self.shadow_draws);
            for shadow in &shadows {
                let more = Self::shadow_budget(shadow, placement);
                self.make_room_for(placement, &more);
                current(&mut self.lists).push_shadows(placement, std::slice::from_ref(shadow));
            }
            self.counters.shadow_draws += shadows.len() as u64;
            self.shadow_draws = shadows;
            return;
        }
        if split_batch && matches!(draw, NativeDraw::Shapes) {
            let shapes = std::mem::take(&mut self.shapes.draws);
            for shape in &shapes {
                let more = Self::shape_budget(shape);
                self.make_room_for(placement, &more);
                current(&mut self.lists).push_shapes(placement, std::slice::from_ref(shape));
            }
            self.shapes.draws = shapes;
            return;
        }
        if split_batch && matches!(draw, NativeDraw::Images) {
            let images = std::mem::take(&mut self.image_draws);
            for draw in &images {
                let more = ListBudget {
                    gradient_texels: draw.texture.gain_map_data_texels(),
                    ..ListBudget::default()
                };
                self.make_room_for(placement, &more);
                current(&mut self.lists).push_images(placement, std::slice::from_ref(draw));
            }
            self.image_draws = images;
            return;
        }
        let list = current(&mut self.lists);
        match draw {
            NativeDraw::Draw(draw) => list.push(placement, draw),
            NativeDraw::Glyphs(color) => list.push_glyphs(placement, color, &self.glyph_masks),
            NativeDraw::Images => list.push_images(placement, &self.image_draws),
            NativeDraw::Shapes => list.push_shapes(placement, &self.shapes.draws),
            NativeDraw::Shadows => {
                list.push_shadows(placement, &self.shadow_draws);
                self.counters.shadow_draws += self.shadow_draws.len() as u64;
            }
        }
    }

    fn count_native(&mut self, row: usize, class: usize) {
        self.counters.calls_by_class[class] += 1;
        self.counters.calls_by_row[row] += 1;
    }

    fn make_room_for(&mut self, placement: &Placement, more: &ListBudget) {
        let budget = self.composition.list_budget();
        let list = &self.lists[self.lists.len() - 1];
        if !list.fits(placement, more, &budget) {
            self.counters.early_renders += 1;
            self.queue_open_lists();
        }
    }

    fn budget_of(&self, placement: &Placement, draw: &NativeDraw) -> ListBudget {
        let mut budget = ListBudget::default();
        match draw {
            NativeDraw::Images => {
                budget.gradient_texels = self
                    .image_draws
                    .iter()
                    .map(|draw| draw.texture.gain_map_data_texels())
                    .sum();
            }
            NativeDraw::Shapes => {
                for draw in &self.shapes.draws {
                    budget.add(&Self::shape_budget(draw));
                }
            }
            NativeDraw::Shadows => {
                for shadow in &self.shadow_draws {
                    budget.add(&Self::shadow_budget(shadow, placement));
                }
            }
            _ => {}
        }
        budget
    }

    fn shape_budget(shape: &ShapeDraw) -> ListBudget {
        ListBudget {
            coverage_bytes: shape.coverage_bytes(),
            gradient_texels: shape.gradient_texels(),
            ..ListBudget::default()
        }
    }

    fn shadow_budget(shadow: &ShadowDraw, placement: &Placement) -> ListBudget {
        ListBudget {
            coverage_bytes: shadow.coverage_bytes(),
            shadow_texels: shadow.region_texels(placement.scissor),
            gradient_texels: shadow_draws::CACHED_SHADOW_DATA_TEXELS,
            ..ListBudget::default()
        }
    }

    fn has_layer_clip(&self) -> bool {
        !self.clip.whole
            && (self.clip.placements.is_some()
                || self
                    .clip
                    .placement
                    .as_ref()
                    .is_ok_and(|placement| placement.clip.is_some()))
    }

    fn native_placement(&self) -> Result<Placement, ClipFallback> {
        self.clip.placement.clone()
    }

    fn native_draw(
        &mut self,
        draw: &ItemDraw<'_>,
        placement: Placement,
        shadow_clip: Option<IntRect>,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        let call = draw;
        if let ItemDraw::Command {
            command_type: DisplayListCommandType::BackdropFilterRegion,
            ..
        } = call
        {
            return Ok(None);
        }
        let state = self.canvas_state();
        // The draws below take the scissor rect as the clip. The shapes of the clip apply to them where it has any.
        let state = FfiCanvasState {
            clip_is_rect: true,
            device_clip: placement.scissor,
            ..state
        };
        let place = |scissor: IntRect| Placement {
            scissor,
            clip: placement.clip.clone(),
        };
        if let &ItemDraw::Command {
            command_type:
                command_type @ (DisplayListCommandType::DrawScaledDecodedImageFrame
                | DisplayListCommandType::DrawRepeatedDecodedImageFrame
                | DisplayListCommandType::DrawTiledDecodedImageFrame
                | DisplayListCommandType::DrawCanvas
                | DisplayListCommandType::DrawVideoFrame
                | DisplayListCommandType::DrawRepeatedTile),
            ..
        } = call
        {
            return Ok(self
                .native_image(call, command_type, &state, &placement)?
                .map(|(scissor, draw)| (place(scissor), draw)));
        }
        let clip = state.device_clip;
        if clip.is_empty() {
            return Ok(None);
        }
        match call {
            ItemDraw::FillRect(fill_rect) => {
                let blend_mode = shape_draws::blend_mode_of_operator(fill_rect.compositing_and_blending_operator);
                let rect = fill_rect.rect.to_float();
                let color = fill_rect.color;
                self.native_shapes(&placement, |context, out| {
                    shape_draws::fill_rect(context, rect, &Fill::Color(color), blend_mode, true, out)
                })
            }
            &ItemDraw::Command {
                command_type: DisplayListCommandType::DrawGlyphRun,
                payload,
                ..
            } => {
                let run = command::<DrawGlyphRun>(call).ok_or(LeafFallback::InvalidCommand)?;
                if run.stroke_width > 0.0 {
                    return self.native_text_stroke(&run, payload, &placement);
                }
                match self.native_glyph_run(&state, &run, payload, &placement) {
                    Err(reason @ (LeafFallback::FlatPlane | LeafFallback::TextMask)) => {
                        self.native_text_fill(&run, payload, &placement, reason)
                    }
                    drawn => Ok(drawn?.map(|(scissor, draw)| (place(scissor), draw))),
                }
            }
            &ItemDraw::Command {
                command_type:
                    command_type @ (DisplayListCommandType::PaintOuterBoxShadow
                    | DisplayListCommandType::PaintInnerBoxShadow
                    | DisplayListCommandType::PaintPathBoxShadow
                    | DisplayListCommandType::PaintTextShadow),
                payload,
                ..
            } => self.native_shadows(call, command_type, payload, &placement, &state, shadow_clip),
            &ItemDraw::Command {
                command_type, payload, ..
            } => self.native_shape_command(call, command_type, payload, &placement),
            ItemDraw::FillRectWithRoundedCorners(rounded) => {
                let rect = to_gpu_rect(rounded.rect.to_float());
                let radii = native_clips::radii_of(rounded.corner_radii);
                let color = rounded.color;
                self.native_shapes(&placement, |context, out| {
                    shape_draws::fill_rounded_rect(context, rect, radii, color, out)
                })
            }
            ItemDraw::Scrollbar(scrollbar) => {
                let scrollbar = *scrollbar;
                self.native_shapes(&placement, |context, out| {
                    shape_draws::scrollbar(context, &scrollbar, out)
                })
            }
            ItemDraw::SurfacePixels(draw) => {
                // SAFETY: The surface is a tile of a layer of the frame, which keeps its tiles until the paint ends.
                let source = unsafe { PaintingSurface::retained_from_ffi(draw.surface.cast_const().cast()) };
                if !(state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0) {
                    return Ok(self
                        .native_transformed_surface(&state, &source, draw)
                        .map(|(scissor, draw)| (place(scissor), draw)));
                }
                let sampling = if draw.filtered {
                    crate::raster_host::SurfaceSampling::Linear
                } else {
                    crate::raster_host::SurfaceSampling::Nearest
                };
                let Ok(planned) = gpu_composition::plan_surface_draw(
                    &state,
                    source.size(),
                    draw.source_rect,
                    draw.target_rect,
                    self.size,
                    sampling,
                ) else {
                    return Ok(self
                        .native_transformed_surface(&state, &source, draw)
                        .map(|(scissor, draw)| (place(scissor), draw)));
                };
                let Some(planned) = planned else {
                    return Ok(None);
                };
                let Some(image) = self.image_for_surface(&source) else {
                    return Ok(None);
                };
                let texture = match image {
                    DecodedImage::Texture(texture) if !texture.is_converted() => texture,
                    _ => {
                        self.push_surface_images(
                            image,
                            (planned.source, planned.destination, planned.transform),
                            planned.filter,
                            false,
                        );
                        return Ok(Some((place(planned.scissor), NativeDraw::Images)));
                    }
                };
                Ok(Some((
                    place(planned.scissor),
                    NativeDraw::Draw(ListedDraw::Texture(Box::new(TextureDraw {
                        texture,
                        source: planned.source,
                        destination: planned.destination,
                        transform: planned.transform,
                        filter: planned.filter,
                        opacity: 1.0,
                        blend_mode: BlendMode::SourceOver,
                        opaque: draw.opaque,
                    }))),
                )))
            }
            ItemDraw::CompositedContext(draw) => {
                if draw.surface.is_null() {
                    return Ok(None);
                }
                // SAFETY: The build of the paint data resolves each child context once, and the child keeps the surface
                //         that it resolved to until it is resolved again. Nothing resolves it before the paint ends.
                let source = unsafe { PaintingSurface::retained_from_ffi(draw.surface.cast_const().cast()) };
                Ok(self
                    .native_composited_context(&state, &source, draw)
                    .map(|(scissor, draw)| (place(scissor), draw)))
            }
            ItemDraw::Offscreen(_) => unreachable!("an offscreen is not a leaf"),
        }
    }

    fn native_shape_command(
        &mut self,
        call: &ItemDraw<'_>,
        command_type: DisplayListCommandType,
        payload: &[u8],
        placement: &Placement,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        use DisplayListCommandType as T;
        match command_type {
            T::PaintCaret => {
                let caret = command::<PaintCaret>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    shape_draws::fill_rect(
                        context,
                        caret.rect.to_float(),
                        &Fill::Color(caret.color),
                        BlendMode::SourceOver,
                        true,
                        out,
                    )
                })
            }
            T::FillRoundedRectRing => {
                let ring = command::<FillRoundedRectRing>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| shape_draws::ring(context, &ring, out))
            }
            T::FillPath => {
                let fill = command::<FillPath>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    shape_draws::fill_path(context, &fill, payload, out)
                })
            }
            T::StrokePath => {
                let stroke = command::<StrokePath>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    shape_draws::stroke_path(context, &stroke, payload, out)
                })
            }
            T::DrawLine => {
                let line = command::<DrawLine>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| shape_draws::line(context, &line, out))
            }
            T::DrawEllipse => {
                let ellipse = command::<DrawEllipse>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| shape_draws::ellipse(context, &ellipse, out))
            }
            T::PaintLinearGradient => {
                let gradient = command::<PaintLinearGradient>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    gradient_draws::linear(context, &gradient, payload, out)
                })
            }
            T::PaintRadialGradient => {
                let gradient = command::<PaintRadialGradient>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    gradient_draws::radial(context, &gradient, payload, out)
                })
            }
            T::PaintConicGradient => {
                let gradient = command::<PaintConicGradient>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.native_shapes(placement, |context, out| {
                    gradient_draws::conic(context, &gradient, payload, out)
                })
            }
            _ => {
                unreachable!("only the commands that paint_classes.rs makes native leaves get here")
            }
        }
    }

    fn native_shadows(
        &mut self,
        call: &ItemDraw<'_>,
        command_type: DisplayListCommandType,
        payload: &[u8],
        placement: &Placement,
        state: &FfiCanvasState,
        shadow_clip: Option<IntRect>,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        use DisplayListCommandType as T;
        if placement.scissor.is_empty() {
            return Ok(None);
        }
        self.shadow_draws.clear();
        match command_type {
            T::PaintOuterBoxShadow => {
                let shadow = command::<PaintOuterBoxShadow>(call).ok_or(LeafFallback::InvalidCommand)?;
                if shadow_draws::is_unblurred(shadow.blur_radius) {
                    return self.native_shapes(placement, |context, out| {
                        shadow_draws::unblurred_outer_box_shadow(context, &shadow, out)
                    });
                }
                self.with_shape_context(placement, |context, _, out| {
                    shadow_draws::outer_box_shadow(context, &shadow, out);
                });
            }
            T::PaintInnerBoxShadow => {
                let shadow = command::<PaintInnerBoxShadow>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.shapes.clear();
                self.with_shape_context(placement, |context, shapes, out| {
                    shadow_draws::inner_box_shadow(context, &shadow, shapes, out)
                })?;
                if !self.shapes.draws.is_empty() {
                    return self.finish_shapes(placement);
                }
            }
            T::PaintPathBoxShadow => {
                let shadow = command::<PaintPathBoxShadow>(call).ok_or(LeafFallback::InvalidCommand)?;
                self.with_shape_context(placement, |context, _, out| {
                    context.scissor = shadow_clip.unwrap_or(context.scissor);
                    shadow_draws::path_box_shadow(context, &shadow, payload, out)
                })?;
            }
            _ => {
                let shadow = command::<PaintTextShadow>(call).ok_or(LeafFallback::InvalidCommand)?;
                let state = FfiCanvasState {
                    device_clip: shadow_clip.unwrap_or(state.device_clip),
                    ..*state
                };
                self.native_text_shadow(&shadow, payload, &state)?;
            }
        }
        if self.shadow_draws.is_empty() {
            return Ok(None);
        }
        let budget = self.composition.list_budget();
        let glyphs = self.composition.glyphs();
        let clip = placement.scissor;
        for draw in &mut self.shadow_draws {
            let Some(requirements) = compositor_renderer::shadow_cache_requirements(
                &draw.as_shadow(glyphs.atlas()),
                shape_draws::to_gpu_int_rect(clip),
                self.composition.max_texture_side(),
                budget.coverage_bytes,
            ) else {
                continue;
            };
            if !requirements.fits {
                return Err(LeafFallback::ShadowTooLarge);
            }
            draw.cache_cost = Some((requirements.upload_bytes, requirements.region_texels()));
        }
        for shadow in &self.shadow_draws {
            let mut used = Self::shadow_budget(shadow, placement);
            if let Some(clip) = &placement.clip {
                used.add_clip(clip);
            }
            if !used.fits(&budget) {
                return Err(LeafFallback::ShadowTooLarge);
            }
        }
        Ok(Some((placement.clone(), NativeDraw::Shadows)))
    }

    fn native_text_shadow(
        &mut self,
        command: &PaintTextShadow,
        payload: &[u8],
        state: &FfiCanvasState,
    ) -> Result<(), LeafFallback> {
        let glyphs = shape_draws::span_bytes(payload, command.glyphs)?;
        if !glyphs.len().is_multiple_of(GLYPH_RECORD_SIZE) {
            return Err(LeafFallback::InvalidCommand);
        }
        if glyphs.is_empty() {
            return Ok(());
        }
        if glyphs.len() / GLYPH_RECORD_SIZE > MOST_GLYPHS_OF_A_RUN {
            return Ok(());
        }
        let layers: Vec<TextShadowLayer> = shape_draws::span_bytes(payload, command.layers)?
            .as_chunks::<{ size_of::<TextShadowLayer>() }>()
            .0
            .iter()
            .map(|layer| libcompositing_rust::display_list::builder::read_command::<TextShadowLayer>(layer))
            .collect();
        // The masks are made under the whole matrix. The blur uses its mean scale.
        let canvas = self.run_matrix(None)?;
        let upright = state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0;
        let matrix_of_layer = |rounded_offset| {
            let turned = matrix_of_shadow_layer(command, &canvas, rounded_offset);
            if upright { turned } else { turned.or(Some(canvas)) }
        };
        let strike = matrix_of_layer(IntPoint { x: 0, y: 0 }).unwrap_or(canvas);
        // NB: Text shadows are gray.
        let request = self
            .glyph_request(command.font_id.0, command.scale, command.font_smoothing)
            .with_matrix(strike.a, strike.d, strike.c, strike.b);
        let composition = self.composition;
        let scale = shadow_draws::scale_of(&self.matrix);
        let clip = state.device_clip;
        let mut omissions = 0;
        let mut small_runs = 0;
        let drawn = self.with_shape_context(&Placement::rect(clip), |context, _, shadows| {
            let mut place = |translation, rounded_offset, color, reach| {
                let state = FfiCanvasState {
                    device_clip: clip.inflated(reach, reach),
                    ..*state
                };
                let run = RunToPlace {
                    glyphs,
                    scale: command.scale,
                    translation,
                    color,
                    state: &state,
                    matrix: matrix_of_layer(rounded_offset),
                    alpha_of_color: true,
                    snaps_baseline: true,
                };
                let mut placed = Vec::new();
                match composition.place_page_glyph_run(&request, &run, &mut placed) {
                    Ok(false) => Ok(None),
                    Ok(true) => Ok((!placed.is_empty()).then(|| {
                        ShadowDrawShape::Masks(
                            placed
                                .iter()
                                .map(|mask| MaskPlacement {
                                    location: mask.location,
                                    x: mask.x,
                                    y: mask.y,
                                })
                                .collect(),
                        )
                    })),
                    Err(_) => {
                        if composition.has_color_glyphs(&request) {
                            let (masks, transform) = match Self::place_upright_masks(
                                composition,
                                &run,
                                &request,
                                run.matrix.unwrap_or(canvas),
                            ) {
                                Ok(Some(placed)) => placed,
                                Ok(None) => return Ok(None),
                                Err(LeafFallback::TextMask) => {
                                    omissions += 1;
                                    return Ok(None);
                                }
                                Err(reason) => return Err(reason),
                            };
                            let region = context
                                .target
                                .inflated(2 * reach, 2 * reach)
                                .intersected(state.device_clip.inflated(reach, reach));
                            let area = i64::from(region.width) * i64::from(region.height);
                            if region.width.max(region.height) > compositor_renderer::MAX_CLIP_SIZE || area > 16 << 20 {
                                return Err(LeafFallback::ShadowTooLarge);
                            }
                            let glyphs = composition.glyphs();
                            let masks: Vec<_> = masks
                                .into_iter()
                                .map(|mask| MaskPlacement {
                                    location: mask.location,
                                    x: mask.x,
                                    y: mask.y,
                                })
                                .collect();
                            let coverage = compositor_renderer::Coverage::from_resampled_masks(
                                glyphs.atlas(),
                                &masks,
                                transform,
                                to_gpu_int_rect(region),
                            );
                            if let Some(coverage) = coverage {
                                return Ok(Some(ShadowDrawShape::Coverage(Rc::new(coverage))));
                            }
                            omissions += 1;
                            return Ok(None);
                        }
                        let turn = RunMatrix::of_orientation(
                            command.rect.translated(rounded_offset.x, rounded_offset.y),
                            command.orientation,
                        );
                        let Some(outlines) = composition.glyph_outlines(&request, glyphs, b'h', |x, y, ascent| {
                            glyph_outline_transform(command.scale, translation, turn, x, y, ascent)
                        }) else {
                            composition.count_missing_font();
                            return Ok(None);
                        };
                        if !outlines.without_outlines.is_empty() {
                            let region = context
                                .target
                                .inflated(2 * reach, 2 * reach)
                                .intersected(state.device_clip);
                            if let Some(coverage) = Self::coverage_without_outlines(
                                composition,
                                &run,
                                &request,
                                run.matrix.unwrap_or(canvas),
                                &outlines.without_outlines,
                                region,
                            )
                            .map_err(|reason| {
                                if reason == LeafFallback::CoverageTooLarge {
                                    LeafFallback::ShadowTooLarge
                                } else {
                                    reason
                                }
                            })? {
                                small_runs += 1;
                                return Ok(Some(ShadowDrawShape::Coverage(coverage)));
                            }
                        }
                        let bold = if outlines.facts.has_synthetic_bold {
                            synthetic_bold_growth(outlines.facts.pixel_size * command.scale)
                        } else {
                            0.0
                        };
                        shape_draws::glyph_coverage(context, &outlines.path, &outlines.key, bold, reach)
                            .map(|coverage| coverage.map(ShadowDrawShape::Coverage))
                    }
                }
            };
            shadow_draws::text_shadow(command, &layers, scale, &mut place, shadows)
        });
        self.counters.color_glyph_runs_omitted_under_pressure += omissions;
        self.counters.glyph_runs_drawn_from_small_masks += small_runs;
        drawn
    }

    fn with_shape_context<R>(
        &mut self,
        placement: &Placement,
        work: impl FnOnce(&mut ShapeContext<'_>, &mut Shapes, &mut Vec<ShadowDraw>) -> R,
    ) -> R {
        let composition = self.composition;
        let mut coverages = composition.coverages().borrow_mut();
        let mut gradients = composition.gradients().borrow_mut();
        // NB: The texture of a layer can hold pixels past the target. Those of a layer with a space of its own are pixels
        //     of that space.
        let target = gpu_composition::rect_of_size(self.size);
        let target = match self.layers.last() {
            Some(layer) if self.in_space_of_layer() => layer.bounds,
            Some(layer) => target.united(layer.bounds),
            None => target,
        };
        let mut context = ShapeContext {
            matrix: self.matrix,
            scissor: placement.scissor,
            target: self.leaf_part.unwrap_or(target),
            coverages: &mut coverages,
            path_parts: false,
            gradients: &mut gradients,
            dither_origin: self
                .layers
                .last()
                .map(|layer| layer.dither_origin)
                .or(self.layer_in_place.map(|(_, origin)| origin))
                .or(self.tile_origin)
                .unwrap_or_default(),
            pattern: self
                .next_tile
                .as_ref()
                .filter(|tile| tile.part.is_none())
                .map(|tile| tile.texture.clone()),
        };
        let result = work(&mut context, &mut self.shapes, &mut self.shadow_draws);
        self.counters.tile_raster_sources_missing +=
            u64::from(std::mem::take(&mut self.shapes.missing_pattern) && !self.next_tile_skipped);
        result
    }

    fn native_shapes(
        &mut self,
        placement: &Placement,
        build: impl FnOnce(&mut ShapeContext<'_>, &mut Shapes) -> Result<(), LeafFallback>,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        if placement.scissor.is_empty() {
            return Ok(None);
        }
        self.shapes.clear();
        self.with_shape_context(placement, |context, shapes, _| build(context, shapes))?;
        self.finish_shapes(placement)
    }

    fn finish_shapes(&self, placement: &Placement) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        if self.shapes.draws.is_empty() {
            return Ok(None);
        }
        let budget = self.composition.list_budget();
        for shape in &self.shapes.draws {
            let mut used = Self::shape_budget(shape);
            if let Some(clip) = &placement.clip {
                used.add_clip(clip);
            }
            if !used.fits(&budget) {
                return Err(LeafFallback::CoverageTooLarge);
            }
        }
        Ok(Some((placement.clone(), NativeDraw::Shapes)))
    }

    /// The draw that follows blends with an opaque backdrop color inside the clip, and the result goes over the target.
    fn fill_clip_with_backdrop(&mut self, clip: IntRect, color: libgfx_rust::Color, placement: &Placement) {
        self.shapes.clear();
        self.shapes.draws.push(ShapeDraw::FillRect {
            rect: to_gpu_rect(clip.to_float()),
            transform: Transform::IDENTITY,
            paint: shape_draws::ShapePaint::Color(GpuColor::from_argb(color.0)),
            blend_mode: BlendMode::SourceOver,
            antialias: false,
        });
        self.push_native(placement, NativeDraw::Shapes);
    }

    fn native_image(
        &mut self,
        call: &ItemDraw<'_>,
        command_type: DisplayListCommandType,
        state: &FfiCanvasState,
        placement: &Placement,
    ) -> Result<Option<(IntRect, NativeDraw)>, LeafFallback> {
        let clip = state.device_clip;
        if clip.is_empty() {
            return Ok(None);
        }
        self.image_draws.clear();
        // With positive scales and translation, the draws are made in pixels of the target so equivalent placements round alike.
        let in_pixels = state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0;
        let transform = if in_pixels {
            Transform::IDENTITY
        } else if state.is_scale_translate {
            image_draws::scale_translate_transform(state)
        } else {
            Transform {
                elements: self.matrix.elements,
            }
        };
        let place = |rect: FloatRect| {
            if in_pixels {
                image_draws::map_to_pixels(state, rect)
            } else {
                to_gpu_rect(rect)
            }
        };
        // Scale the tile size the same way as its step so touching copies do not get gaps.
        let place_tile = |rect: FloatRect| {
            let mut tile = place(rect);
            if in_pixels {
                tile.width = rect.width * state.scale_x;
                tile.height = rect.height * state.scale_y;
            }
            tile
        };
        let outside_clip =
            |rect: FloatRect| state.is_scale_translate && image_draws::is_outside_clip(state, rect, clip);
        let place_clip = |scissor: IntRect| Placement {
            scissor,
            clip: placement.clip.clone(),
        };
        let matrix = self.matrix;
        let repeated_area = || {
            if in_pixels {
                return Ok(Some(Rect::new(
                    (clip.x - 1) as f32,
                    (clip.y - 1) as f32,
                    (clip.width + 2) as f32,
                    (clip.height + 2) as f32,
                )));
            }
            let area = image_draws::local_area_of_clip(&matrix, clip);
            if area.is_none() && MatrixClass::of(&matrix) == MatrixClass::Perspective {
                return Err(LeafFallback::FlatPlane);
            }
            Ok(area)
        };
        match command_type {
            DisplayListCommandType::DrawScaledDecodedImageFrame => {
                let command = command::<DrawScaledDecodedImageFrame>(call).ok_or(LeafFallback::InvalidCommand)?;
                let blend_mode = shape_draws::blend_mode_of_operator(command.compositing_and_blending_operator);
                if outside_clip(command.dst_rect) {
                    return Ok(None);
                }
                let force_dark =
                    self.image_forces_dark(command.apply_force_dark, command.frame_id.0, command.force_dark_as_fill);
                // A frame with a side longer than a texture can be is drawn in parts, each from the part of the source
                // that it holds to where that part lands.
                let Some(image) = self.decoded_image(command.frame_id.0) else {
                    return Ok(None);
                };
                let backdrop = command
                    .isolated_backdrop_color
                    .get()
                    .map(|color| GpuColor::from_argb(color.0));
                let source = command.src_rect.get().map(to_gpu_rect);
                let gain = self.image_gain(command.frame_id.0, &image, source, force_dark, blend_mode, backdrop);
                let blend_mode = if gain.is_some() && backdrop.is_some() {
                    BlendMode::SourceOver
                } else {
                    blend_mode
                };
                // The image blends with an opaque backdrop color inside its rect, and the result goes over the target.
                if command.isolated_backdrop_color.has_value && gain.is_none() {
                    let color = command.isolated_backdrop_color.value;
                    let rect = command.dst_rect;
                    let drawn = self.native_shapes(placement, |context, out| {
                        shape_draws::fill_rect(context, rect, &Fill::Color(color), BlendMode::SourceOver, true, out)
                    })?;
                    if let Some((placement, draw)) = drawn {
                        self.push_native(&placement, draw);
                    }
                }
                // A CSS or SVG transform can shrink an image beyond the scale chosen while recording it.
                let filter = |rect| {
                    let filter = image_draws::filter_of(command.scaling_mode);
                    let matrix = Transform {
                        elements: matrix.elements,
                    };
                    if filter == Filter::Bilinear
                        && source.is_none()
                        && matrix.shrinks_image(rect, to_gpu_rect(command.dst_rect))
                    {
                        Filter::BilinearMipmap
                    } else {
                        filter
                    }
                };
                let texture = match image {
                    DecodedImage::Texture(texture) => texture,
                    DecodedImage::Parts(parts) => {
                        let source = command
                            .src_rect
                            .get()
                            .map_or_else(|| image_draws::image_parts_bounds(&parts), to_gpu_rect);
                        self.image_draws.extend(image_draws::image_part_draws_with_gain(
                            parts,
                            source,
                            place(command.dst_rect),
                            transform,
                            filter(source),
                            blend_mode,
                            gain,
                        ));
                        if force_dark {
                            self.draw_images_forced_dark(placement, blend_mode);
                            return Ok(None);
                        }
                        return Ok(Some((clip, NativeDraw::Images)));
                    }
                };
                let (source, constraint) = match command.src_rect.get() {
                    Some(source) if !self.composition.is_omitted_layer(&texture) => {
                        (to_gpu_rect(source), SourceConstraint::Strict)
                    }
                    _ => (texture_rect(&texture), SourceConstraint::Fast),
                };
                let texture = match gain {
                    Some(gain) => gain.on_texture(texture, [1.0; 2], [0.0; 2]),
                    None => texture,
                };
                self.image_draws.push(ImageDraw {
                    texture,
                    shape: ImageShape::Rect {
                        source,
                        destination: place(command.dst_rect),
                        constraint,
                    },
                    transform,
                    filter: filter(source),
                    antialias: true,
                    blend_mode,
                });
                if force_dark {
                    self.draw_images_forced_dark(placement, blend_mode);
                    return Ok(None);
                }
            }
            DisplayListCommandType::DrawRepeatedDecodedImageFrame => {
                let command = command::<DrawRepeatedDecodedImageFrame>(call).ok_or(LeafFallback::InvalidCommand)?;
                let blend_mode = shape_draws::blend_mode_of_operator(command.compositing_and_blending_operator);
                let force_dark =
                    self.image_forces_dark(command.apply_force_dark, command.frame_id.0, command.force_dark_as_fill);
                let Some(image) = self.decoded_image(command.frame_id.0) else {
                    return Ok(None);
                };
                self.count_gain_map_base(command.frame_id.0, GainMapOutcome::RepeatedDraw);
                // The draw fills the clip, which is a rect in pixels of the target. A pixel of margin keeps every pixel
                // of the clip inside the area. This fails before any draw goes into the list.
                let Some(area) = repeated_area()? else {
                    return Ok(None);
                };
                if command.isolated_backdrop_color.has_value {
                    self.fill_clip_with_backdrop(clip, command.isolated_backdrop_color.value, &place_clip(clip));
                }
                let tile = place(command.dst_rect.to_float());
                let tiling = Tiling {
                    tile,
                    step_x: tile.width,
                    step_y: tile.height,
                    repeat_x: command.repeat.x,
                    repeat_y: command.repeat.y,
                };
                let filter = image_draws::filter_of(command.scaling_mode);
                let texture = match image {
                    DecodedImage::Texture(texture) => texture,
                    DecodedImage::Parts(parts) => {
                        let source = image_draws::image_parts_bounds(&parts);
                        let Some(texture) = self.raster_image_tile(None, parts, source, tiling, transform, filter)
                        else {
                            return Ok(None);
                        };
                        self.draw_image_tile(
                            repeated_image_tile(texture, tiling, area, transform, filter, false, blend_mode),
                            &place_clip(clip),
                            force_dark,
                        );
                        return Ok(None);
                    }
                };
                self.image_draws.push(repeated_image_tile(
                    texture, tiling, area, transform, filter, false, blend_mode,
                ));
                if force_dark {
                    self.draw_images_forced_dark(&place_clip(clip), blend_mode);
                    return Ok(None);
                }
            }
            DisplayListCommandType::DrawTiledDecodedImageFrame => {
                let command = command::<DrawTiledDecodedImageFrame>(call).ok_or(LeafFallback::InvalidCommand)?;
                let area = image_draws::tile_pattern(&command);
                if area.is_empty() || outside_clip(area) {
                    return Ok(None);
                }
                let copies = if in_pixels {
                    match image_draws::tile_copies(&command, state, clip) {
                        image_draws::TilePlacement::Empty => return Ok(None),
                        image_draws::TilePlacement::Repeated => None,
                        image_draws::TilePlacement::Copies(copies) => Some(copies),
                    }
                } else {
                    None
                };
                let blend_mode = BlendMode::SourceOver;
                let force_dark = self.image_forces_dark(command.apply_force_dark, command.frame_id.0, false);
                let filter = image_draws::filter_of(command.scaling_mode);
                let Some(image) = self.decoded_image(command.frame_id.0) else {
                    return Ok(None);
                };
                self.count_gain_map_base(command.frame_id.0, GainMapOutcome::TiledDraw);
                let (texture, parts) = match image {
                    DecodedImage::Texture(texture) => (Some(texture), Vec::new()),
                    DecodedImage::Parts(parts) => (None, parts),
                };
                let source = match &texture {
                    Some(texture) if self.composition.is_omitted_layer(texture) => texture_rect(texture),
                    _ => to_gpu_rect(command.src_rect),
                };
                if let (Some(copies), Some(texture)) = (copies, &texture) {
                    for destination in copies.rects() {
                        self.image_draws.push(ImageDraw {
                            texture: texture.clone(),
                            shape: ImageShape::Rect {
                                source,
                                destination,
                                constraint: SourceConstraint::Strict,
                            },
                            transform,
                            filter,
                            antialias: true,
                            blend_mode,
                        });
                    }
                    if force_dark {
                        self.draw_images_forced_dark(&place_clip(copies.scissor), blend_mode);
                        return Ok(None);
                    }
                    return Ok(Some((copies.scissor, NativeDraw::Images)));
                }
                let tile = place_tile(command.tile_rect);
                let step = command.tile_step;
                let tiling = Tiling {
                    tile,
                    step_x: step.width * if in_pixels { state.scale_x } else { 1.0 },
                    step_y: step.height * if in_pixels { state.scale_y } else { 1.0 },
                    repeat_x: command.tile_count_x.get() != Some(1),
                    repeat_y: command.tile_count_y.get() != Some(1),
                };
                let Some(texture) = self.raster_image_tile(texture, parts, source, tiling, transform, filter) else {
                    return Ok(None);
                };
                self.draw_image_tile(
                    repeated_image_tile(texture, tiling, place(area), transform, filter, true, blend_mode),
                    &place_clip(clip),
                    force_dark,
                );
                return Ok(None);
            }
            DisplayListCommandType::DrawRepeatedTile => {
                let command = command::<DrawRepeatedTile>(call).ok_or(LeafFallback::InvalidCommand)?;
                if self.next_tile_skipped {
                    return Ok(None);
                }
                let Some(tile) = self.next_tile.clone() else {
                    self.counters.tile_raster_sources_missing += 1;
                    return Ok(None);
                };
                let blend_mode = shape_draws::blend_mode_of_operator(command.compositing_and_blending_operator);
                let step = command.tile_step;
                let destination = command.dst_rect;
                let Some(area) = repeated_area()? else {
                    return Ok(None);
                };
                if command.isolated_backdrop_color.has_value {
                    self.fill_clip_with_backdrop(clip, command.isolated_backdrop_color.value, &place_clip(clip));
                }
                let (step_x, step_y) = if in_pixels {
                    (step.width * state.scale_x, step.height * state.scale_y)
                } else {
                    (step.width, step.height)
                };
                let tiling = Tiling {
                    tile: image_draws::first_copy_from_origin_with_step(
                        place_tile(destination),
                        step_x,
                        step_y,
                        command.repeat.x,
                        command.repeat.y,
                    ),
                    step_x,
                    step_y,
                    repeat_x: command.repeat.x,
                    repeat_y: command.repeat.y,
                };
                // No mip levels are read where the copies have gaps between them.
                let filter = match image_draws::filter_of(command.scaling_mode) {
                    Filter::BilinearMipmap
                        if step.width != destination.width
                            || step.height != destination.height
                            || tile.part.is_some() =>
                    {
                        Filter::Bilinear
                    }
                    filter => filter,
                };
                let tiling = match tile.part {
                    Some(part) => {
                        let (width, height) = (tile.raster.width as f32, tile.raster.height as f32);
                        let copy = tiling.tile;
                        Tiling {
                            tile: Rect::new(
                                copy.x + part.x as f32 / width * copy.width,
                                copy.y + part.y as f32 / height * copy.height,
                                part.width as f32 / width * copy.width,
                                part.height as f32 / height * copy.height,
                            ),
                            ..tiling
                        }
                    }
                    None => tiling,
                };
                if tiling.tile.width > step_x || tiling.tile.height > step_y {
                    let source = texture_rect(&tile.texture);
                    let Some(texture) =
                        self.raster_image_tile(Some(tile.texture), Vec::new(), source, tiling, transform, filter)
                    else {
                        return Ok(None);
                    };
                    self.draw_image_tile(
                        repeated_image_tile(texture, tiling, area, transform, filter, false, blend_mode),
                        &place_clip(clip),
                        false,
                    );
                    return Ok(None);
                }
                self.image_draws.push(ImageDraw {
                    shape: ImageShape::Repeated {
                        source: texture_rect(&tile.texture),
                        tiling,
                        area,
                    },
                    texture: tile.texture.clone(),
                    transform,
                    filter,
                    antialias: false,
                    blend_mode,
                });
            }
            DisplayListCommandType::DrawVideoFrame => {
                let command = command::<DrawVideoFrame>(call).ok_or(LeafFallback::InvalidCommand)?;
                // Video commands need the page's resources to resolve their frame.
                if outside_clip(command.dst_rect.to_float()) || self.resources != PaintingResources::Page {
                    return Ok(None);
                }
                let Ok(Some(image)) = self
                    .composition
                    .page_video_image(self.context_id, command.video_sink_handle.0)
                else {
                    return Ok(None);
                };
                let source = match &image {
                    DecodedImage::Texture(texture) => texture_rect(texture),
                    DecodedImage::Parts(parts) => image_draws::image_parts_bounds(parts),
                };
                self.push_surface_images(
                    image,
                    (source, place(command.dst_rect.to_float()), transform),
                    image_draws::filter_of(command.scaling_mode),
                    true,
                );
            }
            _ => {
                let command = command::<DrawCanvas>(call).ok_or(LeafFallback::InvalidCommand)?;
                if outside_clip(command.dst_rect.to_float()) {
                    return Ok(None);
                }
                let surface = (self.resources == PaintingResources::Page)
                    .then(|| self.composition.canvas_surface(self.context_id, command.canvas_id.0))
                    .flatten();
                let Some(surface) = surface else {
                    self.composition.count_missing_surface_source();
                    return Ok(None);
                };
                let Some(image) = self.image_for_surface(&surface) else {
                    return Ok(None);
                };
                let source = to_gpu_float_rect(gpu_composition::rect_of_size(surface.size()));
                self.push_surface_images(
                    image,
                    (source, place(command.dst_rect.to_float()), transform),
                    image_draws::filter_of(command.scaling_mode),
                    true,
                );
            }
        }
        Ok(Some((clip, NativeDraw::Images)))
    }

    fn image_for_surface(&mut self, source: &Rc<PaintingSurface>) -> Option<DecodedImage> {
        if !Rc::ptr_eq(source, &self.target) {
            return self.composition.current_surface_image(source);
        }

        self.queue_open_lists();
        let snapshot = if self.retire_lists() {
            GpuComposition::texture_of(source).and_then(|texture| self.composition.snapshot_render_target(&texture))
        } else {
            None
        };
        self.counters.source_snapshots += u64::from(snapshot.is_some());
        self.counters.source_snapshots_omitted_under_pressure += u64::from(snapshot.is_none());
        snapshot.map(DecodedImage::Texture)
    }

    fn push_surface_images(
        &mut self,
        image: DecodedImage,
        (source, destination, transform): (Rect, Rect, Transform),
        filter: Filter,
        antialias: bool,
    ) {
        self.image_draws.clear();
        match image {
            DecodedImage::Texture(texture) => self.image_draws.push(ImageDraw {
                texture,
                shape: ImageShape::Rect {
                    source,
                    destination,
                    constraint: SourceConstraint::Strict,
                },
                transform,
                filter,
                antialias,
                blend_mode: BlendMode::SourceOver,
            }),
            DecodedImage::Parts(parts) => {
                let whole = parts.len() == 1;
                self.image_draws.extend(
                    image_draws::image_part_draws(parts, source, destination, transform, filter, BlendMode::SourceOver)
                        .map(|mut draw| {
                            draw.antialias = whole && antialias;
                            draw
                        }),
                );
            }
        }
    }

    fn native_transformed_surface(
        &mut self,
        state: &FfiCanvasState,
        source: &Rc<PaintingSurface>,
        draw: &SurfaceDraw,
    ) -> Option<(IntRect, NativeDraw)> {
        let clip = state.device_clip;
        if clip.is_empty() || draw.source_rect.is_empty() || draw.target_rect.is_empty() {
            return None;
        }
        if !self.matrix.elements.iter().flatten().all(|value| value.is_finite()) {
            self.counters.invalid_page_geometry += 1;
            return None;
        }
        let (source_rect, target_rect) =
            gpu_composition::clip_surface_source(source.size(), draw.source_rect, draw.target_rect)?;
        let image = self.image_for_surface(source)?;
        let transform = Transform {
            elements: self.matrix.elements,
        };
        let filter = if draw.filtered {
            Filter::Bilinear
        } else {
            Filter::Nearest
        };
        match image {
            DecodedImage::Texture(texture) => {
                self.image_draws.clear();
                self.image_draws.push(image_draws::surface_draw(
                    texture,
                    source_rect,
                    target_rect,
                    transform,
                    filter,
                ));
            }
            _ => self.push_surface_images(
                image,
                (to_gpu_float_rect(source_rect), target_rect, transform),
                filter,
                false,
            ),
        }
        Some((clip, NativeDraw::Images))
    }

    fn native_composited_context(
        &mut self,
        state: &FfiCanvasState,
        source: &Rc<PaintingSurface>,
        draw: &CompositedContextDraw,
    ) -> Option<(IntRect, NativeDraw)> {
        let clip = state.device_clip;
        if clip.is_empty() {
            return None;
        }
        let in_pixels = state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0;
        let (destination, transform) = if in_pixels {
            if image_draws::is_outside_clip(state, draw.dst_rect, clip) {
                return None;
            }
            (image_draws::map_to_pixels(state, draw.dst_rect), Transform::IDENTITY)
        } else {
            let elements = self.matrix.elements;
            (to_gpu_rect(draw.dst_rect), Transform { elements })
        };
        let image = self.image_for_surface(source)?;
        self.push_surface_images(
            image,
            (to_gpu_rect(draw.src_rect), destination, transform),
            image_draws::filter_of(draw.scaling_mode),
            true,
        );
        Some((clip, NativeDraw::Images))
    }

    fn image_forces_dark(&self, applies: bool, frame_id: u64, as_fill: bool) -> bool {
        if !applies || self.resources != PaintingResources::Page {
            return false;
        }
        let host = self.composition.host();
        // SAFETY: The host outlives the composition.
        unsafe { (host.image_frame_should_force_dark)(host.host, self.context_id, frame_id, as_fill) }
    }

    fn draw_images_forced_dark(&mut self, placement: &Placement, blend_mode: BlendMode) {
        if !keeps_destination_under_transparent(blend_mode) {
            for draw in &mut self.image_draws {
                draw.texture = draw.texture.clone().with_force_dark();
            }
            self.push_native(placement, NativeDraw::Images);
            return;
        }

        let mut bounds = placement.scissor;
        if let [
            ImageDraw {
                shape: ImageShape::Rect { destination, .. },
                transform,
                ..
            },
        ] = self.image_draws.as_slice()
            && let Some(affine) = native_clips::affine_of(&FloatMatrix4x4 {
                elements: transform.elements,
            })
        {
            let (a, b, c, d, e, f) = (affine.a, affine.b, affine.c, affine.d, affine.e, affine.f);
            let corners = [
                (destination.x, destination.y),
                (destination.x + destination.width, destination.y),
                (destination.x, destination.y + destination.height),
                (destination.x + destination.width, destination.y + destination.height),
            ]
            .map(|(x, y)| (a * x + c * y + e, b * x + d * y + f));
            let left = corners.iter().map(|corner| corner.0).fold(f32::INFINITY, f32::min);
            let top = corners.iter().map(|corner| corner.1).fold(f32::INFINITY, f32::min);
            let right = corners.iter().map(|corner| corner.0).fold(f32::NEG_INFINITY, f32::max);
            let bottom = corners.iter().map(|corner| corner.1).fold(f32::NEG_INFINITY, f32::max);
            let limit = (i32::MAX / 4) as f32;
            let mapped = canvas_state::round_out([left, top, right, bottom].map(|edge| edge.clamp(-limit, limit)));
            bounds = Edges::of(bounds).intersected(mapped).to_int_rect();
        }
        if bounds.is_empty() {
            return;
        }
        for draw in &mut self.image_draws {
            draw.blend_mode = BlendMode::SourceOver;
        }
        let whole = bounds;
        let limit = self.composition.largest_paint_layer();
        let mut pending = vec![whole];
        while let Some(bounds) = pending.pop() {
            let part = self
                .color_layer_part(bounds, self.size)
                .filter(|part| part.memory_bytes() <= limit);
            let Some(part) = part else {
                if bounds.width.max(bounds.height) > 1 {
                    let (first, second) = split_bounds(Edges::of(bounds));
                    pending.extend([second.to_int_rect(), first.to_int_rect()]);
                    continue;
                }
                self.counters.image_tiles_omitted_under_pressure += 1;
                continue;
            };
            let Some(texture) = self.take_layer_part_texture(part) else {
                self.counters.image_tiles_omitted_under_pressure += 1;
                continue;
            };
            let mut list = RecordedDrawList::of_part(texture.clone(), part.part);
            list.draws.push(ListedDraw::Clear);
            list.push_images(&Placement::rect(bounds), &self.image_draws);
            self.queue(list);
            let placement = if bounds == whole {
                placement.clone()
            } else {
                Placement {
                    scissor: bounds,
                    clip: placement.clip.clone(),
                }
            };
            self.make_room_for(&placement, &self.budget_of(&placement, &NativeDraw::Images));
            let parent = current(&mut self.lists);
            parent.push_filter(
                &placement,
                FilterDraw {
                    graph: OwnedGraph::force_dark(),
                    kind: FilterDrawKind::Filtered {
                        texture: texture.clone(),
                        source: to_gpu_int_rect(bounds.translated(-part.part.x, -part.part.y)),
                        x: bounds.x,
                        y: bounds.y,
                        opacity: 1.0,
                        blend_mode,
                    },
                },
            );
            self.release_after_current([texture], true);
        }
    }

    fn decoded_image(&mut self, frame_id: u64) -> Option<DecodedImage> {
        let image = match self.page_image_texture(frame_id) {
            Ok(texture) => DecodedImage::Texture(texture),
            Err(ImageFallback::TooLarge) => {
                let parts = self.composition.image_frame_parts(self.context_id, frame_id);
                if parts.is_empty() {
                    self.counters.image_uploads_omitted_under_pressure += 1;
                    return None;
                }
                DecodedImage::Parts(parts)
            }
            Err(ImageFallback::OmittedUnderPressure | ImageFallback::TextureCreationFailed) => {
                self.counters.image_uploads_omitted_under_pressure += 1;
                return None;
            }
            Err(reason) => DecodedImage::Texture(self.image_source_after_failure(reason)),
        };
        Some(image)
    }

    fn count_gain_map_base(&self, frame_id: u64, outcome: GainMapOutcome) {
        if self.resources == PaintingResources::Page {
            self.composition
                .count_image_gain_base(ImageKey::base(self.context_id, frame_id), outcome);
        }
    }

    fn image_gain(
        &mut self,
        frame_id: u64,
        image: &DecodedImage,
        source: Option<Rect>,
        force_dark: bool,
        blend_mode: BlendMode,
        backdrop: Option<GpuColor>,
    ) -> Option<image_draws::GainMapPlacement> {
        let key = ImageKey::base(self.context_id, frame_id);
        let metadata = self.composition.image_gain_map(key)?;
        let whole = match image {
            DecodedImage::Texture(texture) if self.composition.is_omitted_layer(texture) => return None,
            DecodedImage::Texture(texture) => texture_rect(texture),
            DecodedImage::Parts(parts) => image_draws::image_parts_bounds(parts),
        };
        let draw = self.prepare_gain_map(key, metadata, force_dark, blend_mode, backdrop);
        match draw {
            Ok(map) => {
                self.composition.count_image_gain(GainMapOutcome::DrawnWithGain);
                Some(image_draws::GainMapPlacement::new(
                    Arc::new(map),
                    whole,
                    source.unwrap_or(whole),
                ))
            }
            Err(reason) => {
                self.composition.count_image_gain(reason);
                None
            }
        }
    }

    fn prepare_gain_map(
        &mut self,
        key: ImageKey,
        metadata: crate::raster_host::FfiImageGainMap,
        force_dark: bool,
        blend_mode: BlendMode,
        backdrop: Option<GpuColor>,
    ) -> Result<compositor_renderer::ImageGainMap, GainMapOutcome> {
        if force_dark {
            return Err(GainMapOutcome::ForcedDark);
        }
        if blend_mode == BlendMode::Clear {
            return Err(GainMapOutcome::ClearDraw);
        }
        if current(&mut self.lists).color_format() != EXTENDED_TEXTURE_FORMAT {
            return Err(GainMapOutcome::NoExtendedTarget);
        }
        if !metadata.valid {
            return Err(GainMapOutcome::InvalidMetadata);
        }
        if metadata.alternate_headroom < metadata.base_headroom {
            return Err(GainMapOutcome::HdrBase);
        }
        let headroom = ak::math::log2(self.gain_map_headroom);
        if headroom <= metadata.base_headroom {
            return Err(GainMapOutcome::HeadroomNotAboveBase);
        }
        let weight =
            ((headroom - metadata.base_headroom) / (metadata.alternate_headroom - metadata.base_headroom)).min(1.0);
        let key = ImageKey { gain_map: true, ..key };
        let texture = match self.page_image_rendition_texture(key) {
            Ok(texture) => texture,
            Err(ImageFallback::TooLarge) => {
                let mut parts = self.composition.image_rendition_parts(key);
                if parts.len() != 1 {
                    return Err(GainMapOutcome::UnsupportedAuxiliaryParts);
                }
                parts.remove(0).texture
            }
            Err(ImageFallback::Missing) => return Err(GainMapOutcome::AuxiliaryPixelsMissing),
            Err(ImageFallback::Format | ImageFallback::ColorSpace) => {
                return Err(GainMapOutcome::UnsupportedAuxiliaryFormat);
            }
            Err(ImageFallback::OmittedUnderPressure | ImageFallback::TextureCreationFailed) => {
                return Err(GainMapOutcome::UploadExhausted);
            }
        };
        Ok(compositor_renderer::ImageGainMap {
            texture,
            log_min: metadata.log_min,
            log_max: metadata.log_max,
            inverse_gamma: metadata.gamma.map(|gamma| 1.0 / gamma),
            base_offset: metadata.base_offset,
            alternate_offset: metadata.alternate_offset,
            weight,
            in_base_color_space: metadata.in_base_color_space,
            isolated_backdrop: backdrop.map(|color| (color, blend_mode)),
        })
    }

    fn page_image_texture(&mut self, frame_id: u64) -> Result<Texture, ImageFallback> {
        self.page_image_rendition_texture(ImageKey::base(self.context_id, frame_id))
    }

    fn page_image_rendition_texture(&mut self, key: ImageKey) -> Result<Texture, ImageFallback> {
        if self.resources != PaintingResources::Page {
            return Err(ImageFallback::Missing);
        }
        let composition = self.composition;
        let mut retire = || {
            self.queue_open_lists();
            if !self.retire_lists() {
                composition.retire_paint_memory();
            }
        };
        composition.image_rendition_texture(key, Some(&mut retire))
    }

    fn image_source_after_failure(&self, reason: ImageFallback) -> Texture {
        match reason {
            ImageFallback::Missing | ImageFallback::ColorSpace => self.composition.missing_image_source(),
            ImageFallback::Format => self.composition.invalid_image_format(),
            ImageFallback::TooLarge | ImageFallback::TextureCreationFailed | ImageFallback::OmittedUnderPressure => {
                self.composition.omit_filter_image_under_pressure()
            }
        }
    }

    fn page_filter_graph(&self, filter: &GfxFilter, space: FilterSpace, edge: Option<Rect>) -> Option<OwnedGraph> {
        filter_graphs::page_graph(filter, space, edge, &|frame_id, source, destination, filter| {
            if !(source.width > 0.0 && source.height > 0.0 && destination.width > 0.0 && destination.height > 0.0) {
                return None;
            }
            let image = self.filter_image(frame_id, source, destination, filter);
            if image.is_none() {
                self.composition.count_omitted_filter_image();
            }
            image
        })
    }

    fn filter_image(&self, frame_id: u64, source: Rect, destination: Rect, filter: Filter) -> Option<(Texture, Rect)> {
        let image = if self.resources == PaintingResources::Page {
            self.composition.image_frame_texture(self.context_id, frame_id, None)
        } else {
            Err(ImageFallback::Missing)
        };
        if image.is_ok() || matches!(image, Err(ImageFallback::TooLarge)) {
            self.count_gain_map_base(frame_id, GainMapOutcome::FilterImageInput);
        }
        let parts = match image {
            Ok(texture) => return Some((texture, source)),
            Err(ImageFallback::TooLarge) => self.composition.image_frame_parts(self.context_id, frame_id),
            Err(reason) => {
                return Some((self.image_source_after_failure(reason), source));
            }
        };
        let Some(first) = parts.first() else {
            return Some((self.composition.omit_filter_image_under_pressure(), source));
        };
        let [sx, sy] = first.scale;
        if parts.len() == 1 {
            let texture = parts.into_iter().next()?.texture;
            return Some((
                texture,
                Rect::new(source.x * sx, source.y * sy, source.width * sx, source.height * sy),
            ));
        }
        let size = self.bounded_raster_size(
            [
                f64::from(destination.width.min(source.width * sx)),
                f64::from(destination.height.min(source.height * sy)),
            ],
            self.composition.largest_paint_layer(),
        );
        let bounds = IntRect::new(0, 0, size.width, size.height);
        let part = self.color_layer_part(bounds, size)?;
        let take = || self.composition.take_layer_part_texture(part);
        let texture = take().or_else(|| {
            self.composition.retire_paint_memory();
            take()
        })?;
        let raster = to_gpu_rect(bounds.to_float());
        let draws: Vec<_> = image_draws::image_part_draws(
            parts,
            source,
            raster,
            Transform::IDENTITY,
            filter,
            BlendMode::SourceOver,
        )
        .collect();
        let commands: Vec<_> = std::iter::once(Draw::Clear(GpuColor::default()))
            .chain(draws.iter().map(ImageDraw::as_draw))
            .collect();
        self.composition.render_part(&texture, part.part, &commands);
        Some((texture, raster))
    }

    fn bounded_raster_size(&self, [width, height]: [f64; 2], bytes: u64) -> IntSize {
        let pixels = (bytes / self.color_texel_bytes()).max(1) as f64;
        let side = f64::from(self.composition.max_texture_side()).min(pixels);
        let scale = (pixels / (width * height))
            .sqrt()
            .min(side / width)
            .min(side / height)
            .min(1.0);
        let size = |length: f64| {
            let length = length * scale;
            if scale == 1.0 { length.round() } else { length.floor() }.max(1.0) as i32
        };
        let mut width = size(width);
        let mut height = size(height);
        if f64::from(width) * f64::from(height) > pixels {
            if width >= height {
                width = (pixels / f64::from(height)).floor().max(1.0) as i32;
            } else {
                height = (pixels / f64::from(width)).floor().max(1.0) as i32;
            }
        }
        IntSize { width, height }
    }

    /// Makes one period of a tiled image at the scale of the draw. Pixels beyond its image are transparent.
    fn raster_image_tile(
        &mut self,
        texture: Option<Texture>,
        parts: Vec<ImagePart>,
        source: Rect,
        tiling: Tiling,
        transform: Transform,
        filter: Filter,
    ) -> Option<Texture> {
        let m = transform.elements.map(|row| row.map(f64::from));
        let scale_x = ak::math::hypot(m[0][0], m[1][0]);
        let scale_y = ak::math::hypot(m[0][1], m[1][1]);
        let sides = [f64::from(tiling.step_x) * scale_x, f64::from(tiling.step_y) * scale_y];
        if !sides.into_iter().all(|side| side > 0.0 && side.is_finite()) {
            self.counters.invalid_page_geometry += 1;
            return None;
        }
        let size = self.bounded_raster_size(sides, self.composition.largest_paint_layer());
        let bounds = IntRect::new(0, 0, size.width, size.height);
        let Some(raster) = self
            .color_layer_part(bounds, size)
            .and_then(|part| self.take_layer_part_texture(part))
        else {
            self.counters.image_tiles_omitted_under_pressure += 1;
            return None;
        };
        let destination = Rect::new(
            0.0,
            0.0,
            raster.width() as f32 * tiling.tile.width / tiling.step_x,
            raster.height() as f32 * tiling.tile.height / tiling.step_y,
        );
        let transform = Transform::IDENTITY;
        let blend_mode = BlendMode::SourceOver;
        let draws = match texture {
            Some(texture) => vec![ImageDraw {
                texture,
                shape: ImageShape::Rect {
                    source,
                    destination,
                    constraint: SourceConstraint::Strict,
                },
                transform,
                filter,
                antialias: true,
                blend_mode,
            }],
            None => image_draws::image_part_draws(parts, source, destination, transform, filter, blend_mode).collect(),
        };
        let mut list = RecordedDrawList::new(raster.clone());
        list.draws.push(ListedDraw::Clear);
        list.push_images(&Placement::rect(bounds), &draws);
        self.queue(list);
        Some(raster)
    }

    fn draw_image_tile(&mut self, mut draw: ImageDraw, placement: &Placement, force_dark: bool) {
        let raster = draw.texture.clone();
        let blend_mode = draw.blend_mode;
        if draw.filter == Filter::BilinearMipmap {
            draw.filter = Filter::Bilinear;
        }
        self.image_draws.push(draw);
        if force_dark {
            self.draw_images_forced_dark(placement, blend_mode);
        } else {
            self.push_native(placement, NativeDraw::Images);
        }
        self.release_after_current([raster], true);
    }

    /// An opaque source-over fill under translation establishes the inward-rounded LCD background outside clips and offscreens.
    fn note_opaque_text_background(&mut self, fill: &ResolvedFillRect) {
        let matrix = self.matrix;
        let fills_opaque_pixels = self.allows_lcd_text
            && self.target_state.draws_lcd_text
            && fill.color.alpha() == 255
            && fill.compositing_and_blending_operator == CompositingAndBlendingOperator::Normal
            && self.at_base
            && is_translate(&matrix);
        if !fills_opaque_pixels {
            return;
        }
        let (x, y) = (matrix.elements[0][3], matrix.elements[1][3]);
        let rect = fill.rect;
        let left = (rect.x as f32 + x).ceil();
        let top = (rect.y as f32 + y).ceil();
        let right = ((rect.x + rect.width) as f32 + x).floor();
        let bottom = ((rect.y + rect.height) as f32 + y).floor();
        let edge = |value: f32| value.clamp(-1e9, 1e9) as i64;
        let (left, top, right, bottom) = (edge(left), edge(top), edge(right), edge(bottom));
        let clamp = |value: i64| value.clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32;
        let filled = IntRect::new(
            clamp(left),
            clamp(top),
            clamp(right - left.min(right)),
            clamp(bottom - top.min(bottom)),
        );
        let background = self.opaque_text_background;
        if background.is_empty() || (!filled.is_empty() && filled.contains_rect(background)) {
            self.opaque_text_background = filled;
        }
    }

    /// LCD requires a horizontal unstroked run, no open layer and two pixels of margin within the opaque background.
    fn run_draws_lcd_text(&self, run: &DrawGlyphRun, state: &FfiCanvasState) -> bool {
        let background = self.opaque_text_background;
        let matrix = self.matrix;
        if background.is_empty()
            || !self.layers.is_empty()
            || self.layer_in_place.is_some()
            || run.stroke_width != 0.0
            || run.orientation != GlyphRunOrientation::Horizontal
            || !state.draws_lcd_text
            || !is_translate(&matrix)
            || !self.composition.supports_lcd_masks()
        {
            return false;
        }
        let (x, y) = (matrix.elements[0][3], matrix.elements[1][3]);
        let bounds = run.glyph_bounding_rect;
        let left = (bounds.x - 2) as f32 + x;
        let top = (bounds.y - 2) as f32 + y;
        let right = (bounds.x + bounds.width + 2) as f32 + x;
        let bottom = (bounds.y + bounds.height + 2) as f32 + y;
        left < right
            && top < bottom
            && background.x as f32 <= left
            && background.y as f32 <= top
            && background.right() as f32 >= right
            && background.bottom() as f32 >= bottom
    }

    fn native_glyph_run(
        &mut self,
        state: &FfiCanvasState,
        run: &DrawGlyphRun,
        payload: &[u8],
        placement: &Placement,
    ) -> Result<Option<(IntRect, NativeDraw)>, LeafFallback> {
        // The masks are made under the whole matrix. A vertical run adds a quarter turn.
        let turn = RunMatrix::of_orientation(run.rect, run.orientation);
        let matrix = if turn.is_none() && state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0 {
            None
        } else {
            Some(self.run_matrix(turn)?)
        };
        let (scale_x, scale_y) = matrix.map_or((state.scale_x, state.scale_y), |m| (m.a, m.d));
        let (skew_x, skew_y) = matrix.map_or((0.0, 0.0), |m| (m.c, m.b));
        let lcd = self.run_draws_lcd_text(run, state);
        let start = run.glyphs.offset as usize;
        let glyphs = payload
            .get(start..start + run.glyphs.size as usize)
            .filter(|glyphs| glyphs.len().is_multiple_of(GLYPH_RECORD_SIZE))
            .ok_or(LeafFallback::InvalidCommand)?;
        if glyphs.is_empty() || run.color.alpha() == 0 {
            return Ok(None);
        }
        if glyphs.len() / GLYPH_RECORD_SIZE > MOST_GLYPHS_OF_A_RUN {
            return Ok(None);
        }
        let request = FfiGlyphRun {
            lcd,
            ..self
                .glyph_request(run.font_id.0, run.scale, run.font_smoothing)
                .with_matrix(scale_x, scale_y, skew_x, skew_y)
        };
        let to_place = RunToPlace {
            glyphs,
            scale: run.scale,
            translation: run.translation,
            color: run.color,
            state,
            matrix,
            alpha_of_color: false,
            snaps_baseline: true,
        };
        self.glyph_masks.clear();
        let placed = self
            .composition
            .place_page_glyph_run(&request, &to_place, &mut self.glyph_masks);
        let color_needs_upright_masks = matches!(placed, Err(RunFallback::Drawing(GlyphRunDrawing::ColorGlyphs)));
        let color_needs_smaller_masks = matches!(
            placed,
            Err(RunFallback::Mask | RunFallback::Drawing(GlyphRunDrawing::Paths))
        ) && self.composition.has_color_glyphs(&request);
        if color_needs_upright_masks || color_needs_smaller_masks {
            return self.native_turned_color_run(state, &to_place, &request, self.run_matrix(turn)?, placement);
        }
        let draws = placed.map_err(|_| LeafFallback::TextMask)?;
        if !draws || self.glyph_masks.is_empty() {
            return Ok(None);
        }
        Ok(Some((
            state.device_clip,
            NativeDraw::Glyphs(GpuColor::from_argb(run.color.0)),
        )))
    }

    /// Draws color masks made upright at a scale that fits.
    fn native_turned_color_run(
        &mut self,
        state: &FfiCanvasState,
        run: &RunToPlace<'_>,
        request: &FfiGlyphRun,
        matrix: RunMatrix,
        placement: &Placement,
    ) -> Result<Option<(IntRect, NativeDraw)>, LeafFallback> {
        let (placed, matrix) = match Self::place_upright_masks(self.composition, run, request, matrix) {
            Ok(Some(placed)) => placed,
            Ok(None) => return Ok(None),
            Err(LeafFallback::TextMask) => {
                self.counters.color_glyph_runs_omitted_under_pressure += 1;
                return Ok(None);
            }
            Err(reason) => return Err(reason),
        };
        let transform = Transform {
            elements: LayerSpace::as_matrix([matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f]).elements,
        };
        let glyphs = self.composition.glyphs();
        let atlas = glyphs.atlas_of(GlyphMaskFormat::Color);
        self.image_draws.clear();
        let mut local = FloatRect::default();
        for mask in &placed {
            let texture = match mask.format {
                GlyphMaskFormat::Color => atlas.texture(mask.location.page as usize),
                _ => None,
            };
            let Some(texture) = texture else {
                self.image_draws.clear();
                self.counters.color_glyph_runs_omitted_under_pressure += 1;
                return Ok(None);
            };
            let rect = mask.location.rect;
            let (width, height) = (rect.width as f32, rect.height as f32);
            let destination = FloatRect::new(mask.x as f32, mask.y as f32, width, height);
            local = local.united(destination);
            self.image_draws.push(ImageDraw {
                texture: texture.clone(),
                shape: ImageShape::Rect {
                    source: Rect::new(rect.x as f32, rect.y as f32, width, height),
                    destination: to_gpu_rect(destination),
                    constraint: SourceConstraint::Strict,
                },
                transform,
                filter: Filter::Bilinear,
                antialias: true,
                blend_mode: BlendMode::SourceOver,
            });
        }
        drop(glyphs);
        if run.color.alpha() == 255 {
            return Ok(Some((state.device_clip, NativeDraw::Images)));
        }
        // Apply the run's opacity once where the glyphs overlap.
        let mapped = canvas_state::map_rect_4x4(
            &FloatMatrix4x4 {
                elements: transform.elements,
            },
            [local.x, local.y, local.right(), local.bottom()],
        );
        let bounds = canvas_state::round_out(mapped.map(|edge| edge.clamp(-1e9, 1e9)));
        let bounds = bounds.intersected(Edges::of(state.device_clip)).to_int_rect();
        if bounds.is_empty() {
            return Ok(None);
        }
        let whole = bounds;
        let opacity = f32::from(run.color.alpha()) / 255.0;
        let limit = self.composition.largest_paint_layer();
        let mut pending = Vec::new();
        let mut bounds = bounds;
        let mut omitted = false;
        loop {
            let layer = self
                .color_layer_part(bounds, self.size)
                .filter(|part| part.memory_bytes() <= limit);
            if let Some(layer) = layer {
                if let Some(texture) = self.take_layer_part_texture(layer) {
                    self.draw_color_glyph_part(bounds, whole, layer.part, texture, placement, opacity);
                } else {
                    omitted = true;
                }
            } else if bounds.width.max(bounds.height) > 1 {
                let smallest = IntRect {
                    width: 1,
                    height: 1,
                    ..bounds
                };
                if self
                    .color_layer_part(smallest, self.size)
                    .is_some_and(|part| part.memory_bytes() <= limit)
                {
                    let (first, second) = split_bounds(Edges::of(bounds));
                    pending.push(second.to_int_rect());
                    bounds = first.to_int_rect();
                    continue;
                }
                omitted = true;
            } else {
                omitted = true;
            }
            let Some(next) = pending.pop() else { break };
            bounds = next;
        }
        self.counters.color_glyph_runs_omitted_under_pressure += u64::from(omitted);
        Ok(None)
    }

    fn draw_color_glyph_part(
        &mut self,
        bounds: IntRect,
        whole: IntRect,
        part: TargetPart,
        texture: Texture,
        placement: &Placement,
        opacity: f32,
    ) {
        let mut list = RecordedDrawList::of_part(texture.clone(), part);
        list.draws.push(ListedDraw::Clear);
        list.push_images(&Placement::rect(bounds), &self.image_draws);
        self.queue(list);
        let placement = if bounds == whole {
            placement.clone()
        } else {
            Placement {
                scissor: bounds,
                clip: placement.clip.clone(),
            }
        };
        self.push_native(
            &placement,
            NativeDraw::Draw(ListedDraw::Texture(Box::new(TextureDraw {
                texture: texture.clone(),
                source: to_gpu_rect(bounds.translated(-part.x, -part.y).to_float()),
                destination: to_gpu_rect(bounds.to_float()),
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                opacity,
                blend_mode: BlendMode::SourceOver,
                opaque: false,
            }))),
        );
        self.release_after_current([texture], true);
    }

    fn place_upright_masks(
        composition: &GpuComposition,
        run: &RunToPlace<'_>,
        request: &FfiGlyphRun,
        matrix: RunMatrix,
    ) -> Result<Option<(Vec<PlacedMask>, compositor_renderer::AffineTransform)>, LeafFallback> {
        let mut scale_x = ak::math::hypot(matrix.a, matrix.b);
        let mut scale_y = ak::math::hypot(matrix.c, matrix.d);
        // A rotation can round the two scales differently.
        if (scale_x - scale_y).abs() <= scale_x * 1e-6 {
            scale_y = scale_x;
        }
        if !(scale_x > 0.0 && scale_y > 0.0 && scale_x.is_finite() && scale_y.is_finite()) {
            composition.count_invalid_color_glyph_transform();
            return Ok(None);
        }
        let pixels = composition
            .glyph_run_font(request)
            .map_or(0.0, |font| font.facts().pixel_size * request.scale);
        let mut placed = Vec::new();
        let draws = loop {
            let upright_request = FfiGlyphRun {
                lcd: false,
                ..request.with_matrix(scale_x, scale_y, 0.0, 0.0)
            };
            let upright_state = FfiCanvasState {
                is_scale_translate: true,
                scale_x,
                scale_y,
                translate_x: 0.0,
                translate_y: 0.0,
                device_clip: IntRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2),
                ..*run.state
            };
            let upright_run = RunToPlace {
                state: &upright_state,
                matrix: None,
                ..*run
            };
            match composition.place_page_glyph_run(&upright_request, &upright_run, &mut placed) {
                Ok(draws) => break draws,
                Err(RunFallback::Mask | RunFallback::Drawing(GlyphRunDrawing::Paths))
                    if f64::from(pixels) * f64::from(scale_x.max(scale_y)) > 1.0 =>
                {
                    scale_x *= 0.5;
                    scale_y *= 0.5;
                    if scale_x == 0.0 || scale_y == 0.0 {
                        composition.count_invalid_color_glyph_transform();
                        return Ok(None);
                    }
                }
                Err(_) => return Err(LeafFallback::TextMask),
            }
        };
        if !draws || placed.is_empty() {
            return Ok(None);
        }
        let transform = compositor_renderer::AffineTransform {
            a: matrix.a / scale_x,
            b: matrix.b / scale_x,
            c: matrix.c / scale_y,
            d: matrix.d / scale_y,
            e: matrix.e,
            f: matrix.f,
        };
        Ok(Some((placed, transform)))
    }

    /// The stroke of the outlines of the glyphs of a run with a stroke width, see `shape_draws::stroke_glyphs()`. LibGfx
    /// gives the outlines, as for SVG text on a path, which are placed as the player places the glyphs. The outlines of
    /// a font with a synthetic oblique are slanted already, as HarfBuzz draws them.
    fn native_text_stroke(
        &mut self,
        run: &DrawGlyphRun,
        payload: &[u8],
        placement: &Placement,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        let Some(outlines) = self.glyph_outlines(run, payload, placement)? else {
            return Ok(None);
        };
        // A synthetic bold stroke is wider by how much the bold grows the glyph.
        let thickness = if outlines.facts.has_synthetic_bold {
            run.stroke_width + synthetic_bold_growth(outlines.facts.pixel_size * run.scale)
        } else {
            run.stroke_width
        };
        let color = run.color;
        let GlyphOutlines { path, key, .. } = outlines;
        // A stroke that fits a glyph mask uses the mask's coverage table.
        let table = self.run_matrix(None).ok().and_then(|matrix| {
            let request = self
                .glyph_request(run.font_id.0, run.scale, run.font_smoothing)
                .with_matrix(matrix.a, matrix.d, matrix.c, matrix.b);
            (self.composition.glyph_run_drawing(&request) == GlyphRunDrawing::Masks)
                .then(|| (self.composition.host().canvas_text_coverage)(color))
        });
        self.native_shapes(placement, |context, out| {
            shape_draws::stroke_glyphs(context, path, thickness, color, &key, out)?;
            if let Some(table) = table {
                for draw in &mut out.draws {
                    if let ShapeDraw::FillCoverage { coverage, .. } = draw {
                        Rc::make_mut(coverage).apply_alpha_table(&table.values);
                    }
                }
            }
            Ok(())
        })
    }

    fn coverage_without_outlines(
        composition: &GpuComposition,
        run: &RunToPlace<'_>,
        request: &FfiGlyphRun,
        matrix: RunMatrix,
        missing: &[u8],
        clip: IntRect,
    ) -> Result<Option<Rc<compositor_renderer::Coverage>>, LeafFallback> {
        let origin = run.translation;
        let matrix = RunMatrix {
            e: origin.x * matrix.a + (origin.y * matrix.c + matrix.e),
            f: origin.x * matrix.b + (origin.y * matrix.d + matrix.f),
            ..matrix
        };
        let run = RunToPlace {
            translation: libgfx_rust::FloatPoint::default(),
            snaps_baseline: false,
            ..*run
        };
        let masks_of = |run| match Self::place_upright_masks(composition, run, request, matrix) {
            Ok(masks) => masks,
            Err(_) => {
                composition.count_unavailable_small_glyph_masks();
                None
            }
        };
        let missing_run = RunToPlace { glyphs: missing, ..run };
        let Some((mut masks, mut transform)) = masks_of(&missing_run) else {
            return Ok(None);
        };
        if missing.len() < run.glyphs.len() {
            let Some(full) = masks_of(&run) else {
                return Ok(None);
            };
            (masks, transform) = full;
        }
        let bounds = masks.iter().fold(FloatRect::default(), |bounds, mask| {
            bounds.united(FloatRect::new(
                mask.x as f32,
                mask.y as f32,
                mask.location.rect.width as f32,
                mask.location.rect.height as f32,
            ))
        });
        let projection = LayerSpace::as_matrix([
            transform.a,
            transform.b,
            transform.c,
            transform.d,
            transform.e,
            transform.f,
        ]);
        let bounds = canvas_state::map_rect_4x4(&projection, [bounds.x, bounds.y, bounds.right(), bounds.bottom()]);
        let bounds = canvas_state::round_out(bounds.map(|edge| edge.clamp(-1e9, 1e9)));
        let region = bounds.intersected(Edges::of(clip)).to_int_rect();
        if region.is_empty() {
            return Ok(None);
        }
        let area = i64::from(region.width) * i64::from(region.height);
        if region.width.max(region.height) > compositor_renderer::MAX_CLIP_SIZE || area > 16 << 20 {
            return Err(LeafFallback::CoverageTooLarge);
        }
        let glyphs = composition.glyphs();
        let masks: Vec<_> = masks
            .into_iter()
            .map(|mask| MaskPlacement {
                location: mask.location,
                x: mask.x,
                y: mask.y,
            })
            .collect();
        let coverage = compositor_renderer::Coverage::from_resampled_masks(
            glyphs.atlas(),
            &masks,
            transform,
            to_gpu_int_rect(region),
        );
        if coverage.is_none() {
            composition.count_unavailable_small_glyph_masks();
        }
        Ok(coverage.map(Rc::new))
    }

    /// Fills the outlines of the run with the weight set by the font.
    fn native_text_fill(
        &mut self,
        run: &DrawGlyphRun,
        payload: &[u8],
        placement: &Placement,
        reason: LeafFallback,
    ) -> Result<Option<(Placement, NativeDraw)>, LeafFallback> {
        let request = self.glyph_request(run.font_id.0, run.scale, run.font_smoothing);
        if self.composition.has_color_glyphs(&request) {
            return Err(reason);
        }
        let Some(outlines) = self.glyph_outlines(run, payload, placement)? else {
            return Ok(None);
        };
        let bold = if outlines.facts.has_synthetic_bold {
            synthetic_bold_growth(outlines.facts.pixel_size * run.scale)
        } else {
            0.0
        };
        let color = run.color;
        let GlyphOutlines {
            path,
            key,
            without_outlines,
            ..
        } = outlines;
        if !without_outlines.is_empty()
            && let Ok(matrix) = self.run_matrix(RunMatrix::of_orientation(run.rect, run.orientation))
        {
            let state = self.canvas_state();
            let start = run.glyphs.offset as usize;
            let glyphs = &payload[start..start + run.glyphs.size as usize];
            let to_place = RunToPlace {
                glyphs,
                scale: run.scale,
                translation: run.translation,
                color,
                state: &state,
                matrix: Some(matrix),
                alpha_of_color: false,
                snaps_baseline: true,
            };
            if let Some(coverage) = Self::coverage_without_outlines(
                self.composition,
                &to_place,
                &request,
                matrix,
                &without_outlines,
                placement.scissor,
            )? {
                self.counters.glyph_runs_drawn_from_small_masks += 1;
                self.shapes.clear();
                self.shapes.draws.push(ShapeDraw::FillCoverage {
                    coverage,
                    paint: shape_draws::ShapePaint::Color(GpuColor::from_argb(color.0)),
                    opacity: 1.0,
                    blend_mode: BlendMode::SourceOver,
                });
                return self.finish_shapes(placement);
            }
        }
        self.native_shapes(placement, |context, out| {
            shape_draws::fill_glyphs(context, path, color, &key, bold, out)
        })
    }

    /// The outlines of the glyphs of a run in the local space of the run, placed as the player places the glyphs, and
    /// the key of their coverage. None where the run draws nothing.
    fn glyph_outlines(
        &self,
        run: &DrawGlyphRun,
        payload: &[u8],
        placement: &Placement,
    ) -> Result<Option<GlyphOutlines>, LeafFallback> {
        let start = run.glyphs.offset as usize;
        let glyphs = payload
            .get(start..start + run.glyphs.size as usize)
            .filter(|glyphs| glyphs.len().is_multiple_of(GLYPH_RECORD_SIZE))
            .ok_or(LeafFallback::InvalidCommand)?;
        if glyphs.is_empty() || run.color.alpha() == 0 || placement.scissor.is_empty() {
            return Ok(None);
        }
        if glyphs.len() / GLYPH_RECORD_SIZE > MOST_GLYPHS_OF_A_RUN {
            return Ok(None);
        }
        let request = self.glyph_request(run.font_id.0, run.scale, run.font_smoothing);
        let scale = run.scale;
        let turn = RunMatrix::of_orientation(run.rect, run.orientation);
        let outlines = self.composition.glyph_outlines(&request, glyphs, b'g', |x, y, ascent| {
            glyph_outline_transform(scale, run.translation, turn, x, y, ascent)
        });
        if outlines.is_none() {
            self.composition.count_missing_font();
        }
        Ok(outlines)
    }

    fn glyph_request(&self, font_id: u64, scale: f32, font_smoothing: u8) -> FfiGlyphRun {
        FfiGlyphRun::new(self.context_id, self.resources, font_id, scale, font_smoothing, false)
    }

    /// The matrix of the canvas as the matrix of a run, after the quarter turn of a vertical run.
    fn run_matrix(&self, turn: Option<RunMatrix>) -> Result<RunMatrix, LeafFallback> {
        let device = normalized_perspective(&self.matrix);
        if MatrixClass::of(&device) == MatrixClass::Perspective {
            return Err(LeafFallback::FlatPlane);
        }
        let m = &device.elements;
        let canvas = RunMatrix {
            a: m[0][0],
            b: m[1][0],
            c: m[0][1],
            d: m[1][1],
            e: m[0][3],
            f: m[1][3],
        };
        Ok(turn.map_or(canvas, |turn| canvas.after(&turn)))
    }

    /// For an oversized tile, only the part that the command shows needs a texture.
    fn tile_raster_part(&self, raster: IntSize, shown: IntRect) -> Result<Option<NativeTile>, ()> {
        if shown.is_empty() {
            return Err(());
        }
        let max_side = self.composition.max_texture_side() as i32;
        let in_raster = shown.x >= 0
            && shown.y >= 0
            && shown.x + shown.width <= raster.width
            && shown.y + shown.height <= raster.height;
        let bytes = shown.width as u64 * shown.height as u64 * self.color_texel_bytes();
        if !in_raster || shown.width > max_side || shown.height > max_side || bytes > MOST_TILE_PART_BYTES {
            return Ok(None);
        }
        let size = IntSize {
            width: shown.width,
            height: shown.height,
        };
        let Some(surface) = self
            .composition
            .create_tile_surface(size, &self.target, self.color_format)
        else {
            return Ok(None);
        };
        let Some(texture) = GpuComposition::texture_of(&surface) else {
            return Ok(None);
        };
        Ok(Some(NativeTile {
            surface,
            texture,
            part: Some(shown),
            raster,
        }))
    }

    /// Failure leaves the existing open layers unchanged. None means the layer has no drawable pixels.
    fn open_layer(
        &mut self,
        layer: &ReplayLayer,
        filter: Option<LayerFilter>,
        role: LayerRole,
        row: usize,
    ) -> Result<Option<Level>, LayerFallback> {
        self.open_layer_with_bounds(layer, filter, role, row, None)
    }

    fn open_layer_with_bounds(
        &mut self,
        layer: &ReplayLayer,
        filter: Option<LayerFilter>,
        role: LayerRole,
        row: usize,
        known_bounds: Option<Edges>,
    ) -> Result<Option<Level>, LayerFallback> {
        let filter = match filter {
            Some(LayerFilter {
                graph,
                space: Some(space),
            }) => return self.open_layer_in_space(layer, graph, space, role, row),
            Some(LayerFilter { graph, space: None }) => Some(graph),
            None => None,
        };
        // A filtered layer includes the pixels that its filter reads, up to its content bounds.
        let bounds = match &filter {
            None if known_bounds.is_some() => known_bounds.unwrap_or(Edges::EMPTY),
            Some(graph) => {
                canvas_state::layer_bounds(layer, self.clip.bounds, &normalized_perspective(&self.matrix), |clip| {
                    Self::filter_source_bounds(graph, clip)
                })
            }
            None => canvas_state::layer_bounds(layer, self.clip.bounds, &normalized_perspective(&self.matrix), Some),
        };
        let through_clip = !bounds.is_empty() && self.has_layer_clip();
        // The texture of the layer holds its bounds, which can reach past the target, as those of a filter do.
        let content = canvas_state::layer_content_bounds(&self.matrix, layer);
        // A filter that reads no source, as a flood alone, draws within the clip whatever the layer holds.
        let without_source = filter.as_ref().is_some_and(|graph| {
            graph.draws_without_source() && graph.skia_source_rect([0, 0, 1, 1]).is_none() && layer.opacity > 0.0
        });
        let clip = self.clip.bounds;
        let texture_bounds = if bounds.is_empty() && without_source && !clip.is_empty() {
            IntRect::new(clip.left, clip.top, 1, 1)
        } else {
            bounds.to_int_rect()
        };
        let part = if texture_bounds.is_empty() {
            None
        } else {
            let part = self.layer_part(texture_bounds, content, layer, role);
            if filter.is_some() && Self::layer_exceeds_memory(part, self.composition.largest_paint_layer()) {
                self.counters.layers_over_memory_limit += 1;
                return Err(LayerFallback::LayerTooLarge);
            }
            Some(part.ok_or(LayerFallback::LayerTooLarge)?)
        };
        let Some(part) = part else {
            self.counters.empty_layers += 1;
            return Ok(None);
        };
        self.open_native_layer(texture_bounds, part, layer, through_clip, filter, None, role, row);
        Ok(Some(Level {
            bounds: bounds.intersected(Edges::of(part.0)),
            to_space: self.to_space,
            mask_rect: None,
            serial: self.next_serial(),
        }))
    }

    fn filter_source_bounds(graph: &OwnedGraph, clip: Edges) -> Option<Edges> {
        let edges = [clip.left, clip.top, clip.right, clip.bottom].map(i64::from);
        let [left, top, right, bottom] = graph
            .skia_source_rect(edges)?
            .map(|edge| edge.clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32);
        Some(Edges {
            left,
            top,
            right,
            bottom,
        })
    }

    fn filter_halo_exceeds_part(&self, layer: &ReplayLayer) -> bool {
        let Ok(Some(filter)) = self.layer_filter(layer) else {
            return false;
        };
        let bounds = self.clip.bounds;
        let x = bounds.left + (bounds.right - bounds.left) / 2;
        let y = bounds.top + (bounds.bottom - bounds.top) / 2;
        let pixel = Edges::of(IntRect::new(x, y, 1, 1));
        let (matrix, clip) = match filter.space {
            Some(space) => (space.matrix(), space.edges_in_space(pixel)),
            None => (normalized_perspective(&self.matrix), pixel),
        };
        let source = canvas_state::layer_bounds(layer, clip, &matrix, |clip| {
            Self::filter_source_bounds(&filter.graph, clip)
        });
        !source.is_empty() && !self.filter_part_fits(source.to_int_rect(), self.composition.largest_paint_layer())
    }

    fn open_reduced_layer(&mut self, layer: &ReplayLayer, row: usize) -> Result<Option<Level>, LayerFallback> {
        let matrix = normalized_perspective(&self.matrix);
        if MatrixClass::of(&matrix) == MatrixClass::Perspective {
            return Err(LayerFallback::FlatPlane);
        }
        let space = LayerSpace::of(&matrix).ok_or(LayerFallback::EmptyFilterSpace)?;
        let filter = if layer.filter_bytes_size == 0 {
            None
        } else {
            Some(filter_of_layer(layer).ok_or(LayerFallback::InvalidFilter)?)
        };
        for level in 1..=31 {
            let reduction = (1u32 << level) as f32;
            let reduced = space.reduced(reduction);
            let graph = self.reduced_layer_graph(filter.as_ref(), reduced, reduction)?;
            match self.open_layer_in_space(layer, graph, reduced, LayerRole::Content, row) {
                Err(LayerFallback::LayerTooLarge) => {}
                result => {
                    self.counters.layers_reduced += u64::from(matches!(result, Ok(Some(_))));
                    return result;
                }
            }
        }
        Err(LayerFallback::LayerTooLarge)
    }

    fn reduced_layer_graph(
        &self,
        filter: Option<&GfxFilter>,
        space: LayerSpace,
        reduction: f32,
    ) -> Result<OwnedGraph, LayerFallback> {
        let Some(filter) = filter else {
            return Ok(OwnedGraph::default());
        };
        self.page_filter_graph(filter, space.filter_space(), None)
            .map(|graph| graph.limit_blurs_to(compositor_renderer::MAX_FILTER_SIGMA / reduction))
            .ok_or(LayerFallback::InvalidFilter)
    }

    /// As `open_layer()`, for a layer with a filter whose pixels are in a space of their own, see `LayerSpace`.
    fn open_layer_in_space(
        &mut self,
        layer: &ReplayLayer,
        graph: OwnedGraph,
        space: LayerSpace,
        role: LayerRole,
        row: usize,
    ) -> Result<Option<Level>, LayerFallback> {
        let matrix = space.matrix();
        let clip = space.edges_in_space(self.clip.bounds);
        let bounds = if self.clip.bounds.is_empty() {
            Edges::EMPTY
        } else {
            canvas_state::layer_bounds(layer, clip, &matrix, |clip| Self::filter_source_bounds(&graph, clip))
        };
        let through_clip = !bounds.is_empty() && self.has_layer_clip();
        let content = layer
            .content_bounds
            .has_value
            .then(|| canvas_state::content_bounds_under(&matrix, layer))
            .flatten();
        let without_source = graph.draws_without_source();
        let reads_no_source = without_source && graph.skia_source_rect([0, 0, 1, 1]).is_none() && layer.opacity > 0.0;
        let texture_bounds = if bounds.is_empty() && reads_no_source && !clip.is_empty() {
            IntRect::new(clip.left, clip.top, 1, 1)
        } else {
            bounds.to_int_rect()
        };
        // The result of the filter can reach as far from the pixels of the layer as the filter moves or spreads them,
        // and only matters within the clip.
        let output = if without_source {
            clip
        } else {
            let (reach_x, reach_y) = graph.largest_reach();
            let reach = |edge: i32, by: i64| {
                (i64::from(edge) + by).clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32
            };
            let held = Edges::of(texture_bounds);
            Edges {
                left: reach(held.left, -reach_x),
                top: reach(held.top, -reach_y),
                right: reach(held.right, reach_x),
                bottom: reach(held.bottom, reach_y),
            }
            .intersected(clip)
        };
        let part = if texture_bounds.is_empty() || output.is_empty() {
            None
        } else {
            let part = self.layer_part(texture_bounds, content, layer, role);
            let limit = self.composition.largest_paint_layer();
            if Self::layer_exceeds_memory(part, limit) || !self.filter_part_fits(output.to_int_rect(), limit) {
                self.counters.layers_over_memory_limit += 1;
                return Err(LayerFallback::LayerTooLarge);
            }
            Some(part.ok_or(LayerFallback::LayerTooLarge)?)
        };
        let Some(part) = part else {
            self.counters.empty_layers += 1;
            return Ok(None);
        };
        self.open_native_layer(
            texture_bounds,
            part,
            layer,
            through_clip,
            Some(graph),
            Some((space, output.to_int_rect())),
            role,
            row,
        );
        Ok(Some(Level {
            bounds: bounds.intersected(Edges::of(part.0)),
            to_space: Some(canvas_state::space_inside(
                &LayerSpace::as_matrix(space.to_space),
                self.to_space.as_ref(),
            )),
            mask_rect: None,
            serial: self.next_serial(),
        }))
    }

    /// Takes a layer with a backdrop filter and an opacity, a blend mode or a filter. The pixels of such a layer start
    /// with the filtered backdrop inside the region, and the layer is drawn into its parent with its effects. The GPU
    /// opens a native layer, whose texture starts with the backdrop filter of the texture of the parent, see
    /// `BackdropFilter::source`.
    fn open_backdrop_layer(
        &mut self,
        layer: &ReplayLayer,
        row: usize,
        source: Option<&(Texture, IntRect)>,
        can_split: impl FnOnce() -> bool,
    ) -> Result<Option<Level>, LayerFallback> {
        let projected = MatrixClass::of(&self.matrix) == MatrixClass::Perspective;
        let filter = self.layer_filter(layer)?;
        let in_layer_space = !projected
            && (self.filter_space().is_none() || filter.as_ref().is_some_and(|filter| filter.space.is_some()));
        let graph = if projected {
            Some(self.projected_backdrop_graph(layer)?)
        } else if in_layer_space {
            None
        } else {
            Some(self.backdrop_graph(layer)?)
        };
        let (rect, radii, _) = native_clips::mapped_rounded_rect(
            &self.matrix,
            to_gpu_rect(layer.backdrop_region.to_float()),
            native_clips::radii_of(layer.backdrop_corner_radii),
        );
        // Under perspective, the region clips the filtered backdrop as it projects.
        let projected_region = if projected {
            let region = ClipElement::Rect {
                clip: ReplayClip {
                    anti_aliased: true,
                    rect: layer.backdrop_region.to_float(),
                    corner_radii: layer.backdrop_corner_radii,
                    mode: ClipMode::Intersect,
                },
                matrix: self.matrix,
            };
            let elements = std::slice::from_ref(&region);
            let clip = native_clips::chain_clip(
                self.clip.bounds,
                elements,
                &mut self.composition.coverages().borrow_mut(),
                self.clip_limits(),
            );
            Some(match clip.placement {
                Ok(placement) => Rc::from([placement]),
                Err(_) => self.split_clip_placements(self.clip.bounds, clip.bounds, elements),
            })
        } else {
            None
        };
        // Inside a native layer, the backdrop is the pixels of the layer alone.
        let backdrop = self.backdrop_bounds();
        // NB: Such a layer has the size of the clip, without content bounds.
        let plain = ReplayLayer {
            backdrop_filter_bytes: std::ptr::null(),
            backdrop_filter_bytes_size: 0,
            content_bounds: Default::default(),
            ..*layer
        };
        // The backdrop is what the parent holds up to here.
        self.queue_open_lists();
        let (parent, parent_rect) = source
            .cloned()
            .or_else(|| self.current_target_texture())
            .ok_or(LayerFallback::LayerTooLarge)?;
        if self.composition.is_omitted_layer(&parent) {
            return Ok(None);
        }
        let Some(graph) = graph else {
            return self.open_backdrop_layer_in_space(layer, &plain, (parent, parent_rect), backdrop, row, 0);
        };
        let opened = self.open_layer(&plain, filter, LayerRole::Content, row);
        let Some(level) = (match opened {
            Err(LayerFallback::LayerTooLarge)
                if !projected && (self.filter_halo_exceeds_part(&plain) || !can_split()) =>
            {
                return self.open_backdrop_layer_in_space(layer, &plain, (parent, parent_rect), backdrop, row, 1);
            }
            result => result,
        })?
        else {
            // The layer empties the clip, and nothing inside draws.
            return Ok(None);
        };
        let held = self.layers.last().expect("the layer is open").bounds;
        let placements = projected_region.unwrap_or_else(|| Rc::from([Placement::rect(held)]));
        for placement in placements.iter() {
            let scissor = placement.scissor.intersected(held);
            if scissor.is_empty() {
                continue;
            }
            let region = if projected {
                RoundedRect {
                    rect: to_gpu_rect(scissor.to_float()),
                    radii: Default::default(),
                }
            } else {
                RoundedRect { rect, radii }
            };
            let placement = Placement {
                scissor,
                clip: placement.clip.clone(),
            };
            self.make_room_for(&placement, &ListBudget::default());
            current(&mut self.lists).push_filter(
                &placement,
                FilterDraw {
                    graph: graph.clone(),
                    kind: FilterDrawKind::Backdrop {
                        region,
                        base_color: GpuColor::from_argb(layer.backdrop_base_color.0),
                        backdrop,
                        source: Some((parent.clone(), parent_rect.x, parent_rect.y)),
                    },
                },
            );
        }
        self.counters.native_backdrops += 1;
        Ok(Some(level))
    }

    fn open_backdrop_layer_in_space(
        &mut self,
        layer: &ReplayLayer,
        plain: &ReplayLayer,
        parent: (Texture, IntRect),
        backdrop: Option<IntRect>,
        row: usize,
        first_level: u32,
    ) -> Result<Option<Level>, LayerFallback> {
        let matrix = normalized_perspective(&self.matrix);
        let space = LayerSpace::of(&matrix).ok_or(LayerFallback::EmptyFilterSpace)?;
        let held = backdrop.unwrap_or(parent.1).intersected(parent.1);
        let limit = self.composition.largest_paint_layer();
        let filter = if layer.filter_bytes_size == 0 {
            None
        } else {
            Some(filter_of_layer(layer).ok_or(LayerFallback::InvalidFilter)?)
        };

        for reduction_level in first_level..=31 {
            let reduction = (1u32 << reduction_level) as f32;
            let space = space.reduced(reduction);
            let graph = self.reduced_layer_graph(filter.as_ref(), space, reduction)?;
            let matrix_in_space = space.matrix();
            let clip = space.edges_in_space(self.clip.bounds);
            let content = canvas_state::layer_bounds(plain, clip, &matrix_in_space, |clip| {
                Self::filter_source_bounds(&graph, clip)
            });
            let (rect, radii, _) = native_clips::mapped_rounded_rect(
                &matrix_in_space,
                to_gpu_rect(layer.backdrop_region.to_float()),
                native_clips::radii_of(layer.backdrop_corner_radii),
            );
            let output = canvas_state::round_out([rect.x, rect.y, rect.x + rect.width, rect.y + rect.height])
                .intersected(content);
            if output.is_empty() {
                return self.open_reduced_layer(plain, row);
            }
            let edge = layer
                .backdrop_blur_edge
                .has_value
                .then(|| self.turned_blur_edge(&matrix, layer.backdrop_blur_edge.value, &space));
            let backdrop_graph = self
                .backdrop_graph_in(layer, space.filter_space(), edge)?
                .limit_blurs_to(compositor_renderer::MAX_FILTER_SIGMA / reduction);
            let read = Self::filter_source_bounds(&backdrop_graph, output)
                .unwrap_or(Edges::EMPTY)
                .intersected(space.edges_in_space(Edges::of(held)));
            let source = if read.is_empty() {
                IntRect::new(output.left, output.top, 1, 1)
            } else {
                read.to_int_rect()
            };
            if !self.filter_part_fits(source, limit) {
                continue;
            }

            let level = match self.open_layer_in_space(plain, graph, space, LayerRole::Content, row) {
                Err(LayerFallback::LayerTooLarge) => continue,
                result => result?,
            };
            let Some(level) = level else {
                return Ok(None);
            };
            let Some((texture, part)) = self.take_layer_part(source) else {
                self.counters.layers_omitted_under_pressure += 1;
                let list = self.lists.pop().expect("the layer is open");
                let layer = self.layers.pop().expect("the layer is open");
                self.discard_layer(list, layer);
                return Ok(None);
            };
            self.copy_backdrop_to_space(
                (parent.0.clone(), parent.1),
                held,
                source,
                space,
                (texture.clone(), part),
            );

            let list = current(&mut self.lists);
            list.push_filter(
                &Placement::rect(output.to_int_rect()),
                FilterDraw {
                    graph: backdrop_graph,
                    kind: FilterDrawKind::Backdrop {
                        region: RoundedRect { rect, radii },
                        base_color: GpuColor::from_argb(layer.backdrop_base_color.0),
                        backdrop: Some(space.edges_in_space(Edges::of(held)).to_int_rect()),
                        source: Some((texture.clone(), part.x, part.y)),
                    },
                },
            );
            list.textures_to_release.push(texture);
            self.counters.layers_reduced += u64::from(reduction_level != 0);
            self.counters.native_backdrops += 1;
            return Ok(Some(level));
        }
        Err(LayerFallback::LayerTooLarge)
    }

    fn copy_backdrop_to_space(
        &mut self,
        (parent, parent_rect): (Texture, IntRect),
        held: IntRect,
        source: IntRect,
        space: LayerSpace,
        (texture, part): (Texture, TargetPart),
    ) {
        let mut list = RecordedDrawList::of_part(texture, part);
        list.draws.push(ListedDraw::Clear);
        if !held.is_empty() {
            list.push(
                &Placement::rect(source),
                ListedDraw::Texture(Box::new(TextureDraw {
                    texture: parent,
                    source: to_gpu_rect(held.translated(-parent_rect.x, -parent_rect.y).to_float()),
                    destination: to_gpu_rect(held.to_float()),
                    transform: Transform {
                        elements: LayerSpace::as_matrix(space.to_space).elements,
                    },
                    filter: Filter::Bilinear,
                    opacity: 1.0,
                    blend_mode: BlendMode::SourceOver,
                    opaque: false,
                })),
            );
        }
        self.queue(list);
    }

    /// The pixels that a backdrop filter reads: those of the innermost layer, also of one drawn in place, or None for
    /// all of the target.
    fn backdrop_bounds(&self) -> Option<IntRect> {
        self.layers
            .last()
            .map(|native| native.layer_bounds)
            .or(self.layer_in_place.map(|(bounds, _)| bounds))
    }

    fn backdrop_target_bounds(&self) -> IntRect {
        if self.in_space_of_layer()
            && let Some(bounds) = self.backdrop_bounds()
        {
            return bounds;
        }
        gpu_composition::rect_of_size(self.size)
    }

    fn backdrop_graph(&mut self, layer: &ReplayLayer) -> Result<OwnedGraph, LayerFallback> {
        let space = self.filter_space().ok_or(LayerFallback::EmptyFilterSpace)?;
        let edge = layer.backdrop_blur_edge.has_value.then(|| {
            let edge = layer.backdrop_blur_edge.value;
            if !self.valid_backdrop_edge(edge) {
                return Rect::default();
            }
            let mapped = space.map_rect(edge);
            let edges = [mapped.x, mapped.y, mapped.x + mapped.width, mapped.y + mapped.height];
            let [left, top, right, bottom] = if edges.into_iter().all(f32::is_finite) {
                edges.map(f64::from)
            } else {
                let (x, y, width, height) = (
                    f64::from(edge.x),
                    f64::from(edge.y),
                    f64::from(edge.width),
                    f64::from(edge.height),
                );
                let map_x = |x: f64| x * f64::from(space.scale_x) + f64::from(space.translate_x);
                let map_y = |y: f64| y * f64::from(space.scale_y) + f64::from(space.translate_y);
                [map_x(x), map_y(y), map_x(x + width), map_y(y + height)]
            };
            let target = Edges::of(self.backdrop_target_bounds());
            let rounded = Edges {
                left: left.floor().max(f64::from(target.left)) as i32,
                top: top.floor().max(f64::from(target.top)) as i32,
                right: right.ceil().min(f64::from(target.right)) as i32,
                bottom: bottom.ceil().min(f64::from(target.bottom)) as i32,
            };
            if rounded.is_empty() {
                Rect::default()
            } else {
                to_gpu_rect(rounded.to_int_rect().to_float())
            }
        });
        self.backdrop_graph_in(layer, space, edge)
    }

    fn valid_backdrop_edge(&mut self, edge: FloatRect) -> bool {
        let finite = [edge.x, edge.y, edge.width, edge.height]
            .into_iter()
            .all(f32::is_finite);
        self.counters.invalid_backdrop_edges += u64::from(!finite);
        finite && edge.width > 0.0 && edge.height > 0.0
    }

    /// The graph of the backdrop filter of a layer in the space, whose blurs mirror at the edge, in pixels of the space.
    fn backdrop_graph_in(
        &self,
        layer: &ReplayLayer,
        space: FilterSpace,
        edge: Option<Rect>,
    ) -> Result<OwnedGraph, LayerFallback> {
        // SAFETY: The bytes are in what the paint source borrows, as its tree or its records, until the paint ends.
        let bytes = unsafe { ak::slice_from_raw_parts(layer.backdrop_filter_bytes, layer.backdrop_filter_bytes_size) };
        let filter = GfxFilter::deserialize(bytes).ok_or(LayerFallback::InvalidFilter)?;
        self.page_filter_graph(&filter, space, edge)
            .map(OwnedGraph::limit_blurs)
            .ok_or(LayerFallback::InvalidFilter)
    }

    /// The filtered backdrop goes over the backdrop inside the clipped region. Content draws over it in place.
    fn draw_backdrop(&mut self, layer: &ReplayLayer, chain: (Edges, &[ClipElement<'_>])) -> Result<(), LayerFallback> {
        if self.filter_space().is_none() {
            return self.draw_turned_backdrop(layer, chain);
        }
        let graph = self.backdrop_graph(layer)?;
        let backdrop = self.backdrop_bounds();
        let parts = self.clip.placements.clone();
        let placement = self
            .native_placement()
            .unwrap_or_else(|_| Placement::rect(self.clip.bounds.to_int_rect()));
        if placement.scissor.is_empty() {
            return Ok(());
        }
        let region = layer.backdrop_region;
        let (rect, radii, _) = native_clips::mapped_rounded_rect(
            &self.matrix,
            to_gpu_rect(region.to_float()),
            native_clips::radii_of(layer.backdrop_corner_radii),
        );
        self.push_backdrop_parts(
            placement,
            parts.as_deref(),
            FilterDraw {
                graph,
                kind: FilterDrawKind::Backdrop {
                    region: RoundedRect { rect, radii },
                    base_color: GpuColor::from_argb(layer.backdrop_base_color.0),
                    backdrop,
                    source: None,
                },
            },
        )
    }

    fn push_backdrop_parts(
        &mut self,
        placement: Placement,
        parts: Option<&[Placement]>,
        mut draw: FilterDraw,
    ) -> Result<(), LayerFallback> {
        let Some(parts) = parts else {
            self.make_room_for(&placement, &ListBudget::default());
            current(&mut self.lists).push_filter(&placement, draw);
            return Ok(());
        };
        if parts.iter().all(|part| part.scissor.is_empty()) {
            return Ok(());
        }
        self.queue_open_lists();
        let (target, bounds) = self.current_target_texture().ok_or(LayerFallback::LayerTooLarge)?;
        if self.composition.is_omitted_layer(&target) {
            return Ok(());
        }
        let Some((copy, bounds)) = self.snapshot_backdrop(target, bounds) else {
            self.counters.layers_omitted_under_pressure += 1;
            return Ok(());
        };
        if let FilterDrawKind::Backdrop { source, .. } = &mut draw.kind {
            *source = Some((copy.clone(), bounds.x, bounds.y));
        }
        for placement in parts.iter().filter(|part| !part.scissor.is_empty()) {
            self.make_room_for(placement, &ListBudget::default());
            current(&mut self.lists).push_filter(placement, draw.clone());
        }
        self.release_after_current([copy], true);
        Ok(())
    }

    fn snapshot_backdrop(&mut self, target: Texture, bounds: IntRect) -> Option<(Texture, IntRect)> {
        let (copy, part) = self.take_layer_part(bounds)?;
        let mut list = RecordedDrawList::of_part(copy.clone(), part);
        list.draws.push(ListedDraw::Clear);
        list.push(
            &Placement::rect(bounds),
            ListedDraw::Texture(Box::new(TextureDraw {
                texture: target,
                source: to_gpu_rect(bounds.translated(-bounds.x, -bounds.y).to_float()),
                destination: to_gpu_rect(bounds.to_float()),
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                opacity: 1.0,
                blend_mode: BlendMode::Source,
                opaque: false,
            })),
        );
        self.queue(list);
        let bounds = IntRect::new(part.x, part.y, copy.width() as i32, copy.height() as i32);
        Some((copy, bounds))
    }

    /// Pointwise filters run in target pixels under any transform. Other affine filters use a separate space.
    fn draw_turned_backdrop(
        &mut self,
        layer: &ReplayLayer,
        (base, chain): (Edges, &[ClipElement<'_>]),
    ) -> Result<(), LayerFallback> {
        let region = ClipElement::Rect {
            clip: ReplayClip {
                anti_aliased: true,
                rect: layer.backdrop_region.to_float(),
                corner_radii: layer.backdrop_corner_radii,
                mode: ClipMode::Intersect,
            },
            matrix: self.matrix,
        };
        let mut elements: Vec<ClipElement<'_>> = chain.iter().map(ClipElement::copy).collect();
        elements.push(region);
        let clip = native_clips::chain_clip(
            base,
            &elements,
            &mut self.composition.coverages().borrow_mut(),
            self.clip_limits(),
        );
        let parts = clip
            .placement
            .is_err()
            .then(|| self.split_clip_placements(base, clip.bounds, &elements));
        let placement = clip
            .placement
            .unwrap_or_else(|_| Placement::rect(clip.bounds.to_int_rect()));
        if placement.scissor.is_empty() {
            return Ok(());
        }
        let backdrop = self.backdrop_bounds();
        let base_color = GpuColor::from_argb(layer.backdrop_base_color.0);
        let matrix = normalized_perspective(&self.matrix);
        let pointwise = self
            .backdrop_graph_in(layer, FilterSpace::PIXELS, None)
            .ok()
            .filter(OwnedGraph::is_pointwise);
        // Under perspective, other graphs filter the backdrop in pixels of the target too, see
        // `projected_backdrop_graph()`.
        let graph = match pointwise {
            Some(graph) => Some(graph),
            None if MatrixClass::of(&matrix) == MatrixClass::Perspective => Some(self.projected_backdrop_graph(layer)?),
            None => None,
        };
        if let Some(graph) = graph {
            let region = RoundedRect {
                rect: to_gpu_rect(placement.scissor.to_float()),
                radii: Default::default(),
            };
            return self.push_backdrop_parts(
                placement,
                parts.as_deref(),
                FilterDraw {
                    graph,
                    kind: FilterDrawKind::Backdrop {
                        region,
                        base_color,
                        backdrop,
                        source: None,
                    },
                },
            );
        }
        let space = LayerSpace::of(&matrix).ok_or(LayerFallback::EmptyFilterSpace)?;
        let region = layer.backdrop_region.to_float();
        let output_in = |space: LayerSpace| {
            let region = canvas_state::round_out([
                region.x * space.scale_x,
                region.y * space.scale_y,
                (region.x + region.width) * space.scale_x,
                (region.y + region.height) * space.scale_y,
            ]);
            region.intersected(space.edges_in_space(Edges::of(placement.scissor)))
        };
        if output_in(space).is_empty() {
            return Ok(());
        }
        // The backdrop is what the parent holds up to here.
        self.queue_open_lists();
        let (parent, parent_rect) = self.current_target_texture().ok_or(LayerFallback::LayerTooLarge)?;
        if self.composition.is_omitted_layer(&parent) {
            return Ok(());
        }
        let held = backdrop.unwrap_or(parent_rect).intersected(parent_rect);
        let limit = self.composition.largest_paint_layer();
        let mut plan = None;
        for level in 0..=31 {
            let reduction = (1u32 << level) as f32;
            let reduced = space.reduced(reduction);
            let edge = if layer.backdrop_blur_edge.has_value {
                Some(self.turned_blur_edge(&matrix, layer.backdrop_blur_edge.value, &reduced))
            } else {
                None
            };
            let graph = self
                .backdrop_graph_in(layer, reduced.filter_space(), edge)?
                .limit_blurs_to(compositor_renderer::MAX_FILTER_SIGMA / reduction);
            let output = output_in(reduced).to_int_rect().inflated(4, 4);
            let needed = Self::filter_source_bounds(&graph, Edges::of(output)).unwrap_or(Edges::EMPTY);
            let source = needed.intersected(reduced.edges_in_space(Edges::of(held)));
            let source = if source.is_empty() {
                IntRect::new(output.x, output.y, 1, 1)
            } else {
                source.to_int_rect()
            };
            if self.filter_part_fits(source, limit) && self.filter_part_fits(output, limit) {
                self.counters.layers_reduced += u64::from(level != 0);
                plan = Some((reduced, graph, source, output));
                break;
            }
        }
        let Some((space, graph, source, output)) = plan else {
            self.counters.layers_over_memory_limit += 1;
            return Err(LayerFallback::LayerTooLarge);
        };
        let Some((backdrop_texture, backdrop_part)) = self.take_layer_part(source) else {
            self.counters.layers_omitted_under_pressure += 1;
            return Ok(());
        };
        let Some((filtered, filtered_part)) = self.take_layer_part(output) else {
            self.counters.layers_omitted_under_pressure += 1;
            self.composition.spare_texture(backdrop_texture);
            return Ok(());
        };
        self.copy_backdrop_to_space(
            (parent, parent_rect),
            held,
            source,
            space,
            (backdrop_texture.clone(), backdrop_part),
        );
        let mut list = RecordedDrawList::of_part(filtered.clone(), filtered_part);
        list.draws.push(ListedDraw::Clear);
        list.push_filter(
            &Placement::rect(output),
            FilterDraw {
                graph,
                kind: FilterDrawKind::Backdrop {
                    region: RoundedRect {
                        rect: to_gpu_rect(output.to_float()),
                        radii: Default::default(),
                    },
                    base_color,
                    backdrop: None,
                    source: Some((backdrop_texture.clone(), backdrop_part.x, backdrop_part.y)),
                },
            },
        );
        list.textures_to_release.push(backdrop_texture);
        self.queue(list);
        let placements = parts.as_deref().unwrap_or_else(|| std::slice::from_ref(&placement));
        for placement in placements.iter().filter(|part| !part.scissor.is_empty()) {
            self.make_room_for(placement, &ListBudget::default());
            current(&mut self.lists).push(
                placement,
                ListedDraw::Texture(Box::new(TextureDraw {
                    texture: filtered.clone(),
                    source: to_gpu_rect(output.translated(-filtered_part.x, -filtered_part.y).to_float()),
                    destination: to_gpu_rect(output.to_float()),
                    transform: Transform {
                        elements: LayerSpace::as_matrix(space.to_parent).elements,
                    },
                    filter: Filter::Bilinear,
                    opacity: 1.0,
                    blend_mode: BlendMode::SourceOver,
                    opaque: false,
                })),
            );
        }
        self.release_after_current([filtered], true);
        Ok(())
    }

    /// Under perspective, the mirror edge is projected and cut to the target. The filter parameters scale at the region center.
    fn projected_backdrop_graph(&mut self, layer: &ReplayLayer) -> Result<OwnedGraph, LayerFallback> {
        let space = self
            .projected_filter_space(layer.backdrop_region.to_float())
            .ok_or(LayerFallback::EmptyFilterSpace)?;
        let edge = layer.backdrop_blur_edge.has_value.then(|| {
            let edge = layer.backdrop_blur_edge.value;
            if !self.valid_backdrop_edge(edge) {
                return Rect::default();
            }
            let mapped = canvas_state::map_rect_4x4(
                &self.matrix,
                [edge.x, edge.y, edge.x + edge.width, edge.y + edge.height],
            );
            let target = Edges::of(gpu_composition::rect_of_size(self.size));
            let rounded = if mapped[0] < mapped[2] && mapped[1] < mapped[3] {
                canvas_state::round_out(mapped).intersected(target)
            } else {
                Edges::EMPTY
            };
            if rounded.is_empty() {
                Rect::new(0.0, 0.0, 0.0, 0.0)
            } else {
                to_gpu_rect(rounded.to_int_rect().to_float())
            }
        });
        self.backdrop_graph_in(layer, space, edge)
    }

    /// The filter scale is the square root of the projected area of one unit of the plane.
    fn projected_filter_space(&self, rect: FloatRect) -> Option<FilterSpace> {
        let m = self.matrix.elements.map(|row| row.map(f64::from));
        let (left, top, width, height) = (
            f64::from(rect.x),
            f64::from(rect.y),
            f64::from(rect.width),
            f64::from(rect.height),
        );
        let mut x = left + width / 2.0;
        let mut y = top + height / 2.0;
        let w_at = |x: f64, y: f64| m[3][0] * x + m[3][1] * y + m[3][3];
        if w_at(x, y) < f64::from(canvas_state::NEAREST_W) {
            let plane = Plane::of(&self.matrix)?;
            let clip = self.clip.bounds;
            let shown = [clip.left, clip.top, clip.right, clip.bottom].map(f64::from);
            let part = plane.visible_part(shown, Some([left, top, left + width, top + height]));
            if part.is_empty() {
                return None;
            }
            x = part.iter().map(|point| point[0]).sum::<f64>() / part.len() as f64;
            y = part.iter().map(|point| point[1]).sum::<f64>() / part.len() as f64;
        }
        let w = w_at(x, y);
        if !(w > 0.0 && w.is_finite()) {
            return None;
        }
        let target_x = (m[0][0] * x + m[0][1] * y + m[0][3]) / w;
        let target_y = (m[1][0] * x + m[1][1] * y + m[1][3]) / w;
        let a = (m[0][0] - target_x * m[3][0]) / w;
        let b = (m[0][1] - target_x * m[3][1]) / w;
        let c = (m[1][0] - target_y * m[3][0]) / w;
        let d = (m[1][1] - target_y * m[3][1]) / w;
        let scale = (a * d - b * c).abs().sqrt();
        let [scale, translate_x, translate_y] =
            [scale, target_x - scale * x, target_y - scale * y].map(|value| value as f32);
        (scale > 0.0 && [scale, translate_x, translate_y].into_iter().all(f32::is_finite)).then_some(FilterSpace {
            scale_x: scale,
            scale_y: scale,
            axes: [1.0, 0.0, 0.0, 1.0],
            translate_x,
            translate_y,
        })
    }

    fn count_empty_filter_space(&mut self) {
        if self.matrix.elements.iter().flatten().all(|value| value.is_finite()) {
            self.counters.empty_layers += 1;
        } else {
            self.counters.invalid_page_geometry += 1;
        }
    }

    /// The mirror edge is cut to the target in filter space. An edge narrower than two pixels grows by one pixel on each side.
    fn turned_blur_edge(&mut self, matrix: &FloatMatrix4x4, edge: FloatRect, space: &LayerSpace) -> Rect {
        if !self.valid_backdrop_edge(edge) {
            return Rect::default();
        }
        let m = matrix.elements.map(|row| row.map(f64::from));
        let (a, b, c, d, e, f) = (m[0][0], m[1][0], m[0][1], m[1][1], m[0][3], m[1][3]);
        let determinant = a * d - b * c;
        if !determinant.is_finite() || determinant == 0.0 {
            return Rect::default();
        }
        let inverse = |x: f32, y: f32| {
            let (x, y) = (f64::from(x) - e, f64::from(y) - f);
            ((d * x - c * y) / determinant, (a * y - b * x) / determinant)
        };
        let bounds = self.backdrop_target_bounds().to_float();
        let corners = [
            (bounds.x, bounds.y),
            (bounds.right(), bounds.y),
            (bounds.x, bounds.bottom()),
            (bounds.right(), bounds.bottom()),
        ]
        .map(|(x, y)| inverse(x, y));
        let surface_left = corners.iter().map(|corner| corner.0).fold(f64::INFINITY, f64::min);
        let surface_top = corners.iter().map(|corner| corner.1).fold(f64::INFINITY, f64::min);
        let surface_right = corners.iter().map(|corner| corner.0).fold(f64::NEG_INFINITY, f64::max);
        let surface_bottom = corners.iter().map(|corner| corner.1).fold(f64::NEG_INFINITY, f64::max);
        let mut left = f64::from(edge.x).max(surface_left);
        let mut top = f64::from(edge.y).max(surface_top);
        let mut right = (f64::from(edge.x) + f64::from(edge.width)).min(surface_right);
        let mut bottom = (f64::from(edge.y) + f64::from(edge.height)).min(surface_bottom);
        if !(left < right && top < bottom) {
            return Rect::default();
        }
        let sum = a * a + b * b + c * c + d * d;
        let largest = ((sum + (sum * sum - 4.0 * determinant * determinant).max(0.0).sqrt()) / 2.0).sqrt();
        let smallest = determinant.abs() / largest;
        if smallest > 0.0 {
            let pixel = 1.0 / smallest;
            if right - left < 2.0 * pixel {
                (left, right) = (left - pixel, right + pixel);
            }
            if bottom - top < 2.0 * pixel {
                (top, bottom) = (top - pixel, bottom + pixel);
            }
        }
        let (scale_x, scale_y) = (f64::from(space.scale_x), f64::from(space.scale_y));
        Rect::new(
            (left * scale_x) as f32,
            (top * scale_y) as f32,
            ((right - left) * scale_x) as f32,
            ((bottom - top) * scale_y) as f32,
        )
    }

    fn layer_filter(&self, layer: &ReplayLayer) -> Result<Option<LayerFilter>, LayerFallback> {
        if layer.filter_bytes_size == 0 {
            return Ok(None);
        }
        let filter = filter_of_layer(layer).ok_or(LayerFallback::InvalidFilter)?;
        let layer_filter = |graph: OwnedGraph, space: Option<LayerSpace>| {
            let mut graph = graph.limit_blurs();
            if let Some(origin) = self.tile_origin
                && space.is_none()
                && self.to_space.is_none()
            {
                graph.set_blur_origin(origin);
            }
            Some(LayerFilter { graph, space })
        };
        if let Some(space) = self.filter_space() {
            let graph = self
                .page_filter_graph(&filter, space, None)
                .ok_or(LayerFallback::InvalidFilter)?;
            return Ok(layer_filter(graph, None));
        }
        if let Some(graph) = self
            .turned_filter_space()
            .and_then(|space| self.page_filter_graph(&filter, space, None))
        {
            return Ok(layer_filter(graph, None));
        }
        // A graph that changes each pixel by itself alone gives the same pixels in any space, so it filters the pixels of
        // the target under any matrix.
        if let Some(graph) = self
            .page_filter_graph(&filter, FilterSpace::PIXELS, None)
            .filter(OwnedGraph::is_pointwise)
        {
            return Ok(Some(LayerFilter { graph, space: None }));
        }
        let matrix = normalized_perspective(&self.matrix);
        if MatrixClass::of(&matrix) == MatrixClass::Perspective {
            if layer.backdrop_filter_bytes_size == 0 {
                return Err(LayerFallback::FlatPlane);
            }
            let space = self
                .projected_filter_space(layer.backdrop_region.to_float())
                .ok_or(LayerFallback::EmptyFilterSpace)?;
            let graph = self
                .page_filter_graph(&filter, space, None)
                .ok_or(LayerFallback::InvalidFilter)?;
            return Ok(layer_filter(graph, None));
        }
        let space = LayerSpace::of(&matrix).ok_or(LayerFallback::EmptyFilterSpace)?;
        let graph = self
            .page_filter_graph(&filter, space.filter_space(), None)
            .ok_or(LayerFallback::InvalidFilter)?;
        Ok(layer_filter(graph, Some(space)))
    }

    fn filter_space(&self) -> Option<FilterSpace> {
        let matrix = normalized_perspective(&self.matrix);
        let m = &matrix.elements;
        (MatrixClass::of(&matrix) == MatrixClass::ScaleTranslate && m[0][0] > 0.0 && m[1][1] > 0.0).then(|| {
            FilterSpace {
                scale_x: m[0][0],
                scale_y: m[1][1],
                axes: [1.0, 0.0, 0.0, 1.0],
                translate_x: m[0][3],
                translate_y: m[1][3],
            }
        })
    }

    /// The filter can run in target pixels if the transformed axes line up with the target's or both scales are equal.
    fn turned_filter_space(&self) -> Option<FilterSpace> {
        let matrix = normalized_perspective(&self.matrix);
        if MatrixClass::of(&matrix) == MatrixClass::Perspective {
            return None;
        }
        let m = &matrix.elements;
        let (a, b, c, d) = (m[0][0], m[1][0], m[0][1], m[1][1]);
        let (scale_x, scale_y) = (ak::math::hypot(a, b), ak::math::hypot(c, d));
        if !(scale_x > 0.0 && scale_y > 0.0 && scale_x.is_finite() && scale_y.is_finite()) {
            return None;
        }
        // The sine and the cosine of a quarter turn are not exact in floats, so values this close to 0 are 0.
        let snapped = |value: f32| if value.abs() <= 1e-6 { 0.0 } else { value };
        let axes = [
            snapped(a / scale_x),
            snapped(b / scale_x),
            snapped(c / scale_y),
            snapped(d / scale_y),
        ];
        let space = |axes: [f32; 4], scale_y| FilterSpace {
            scale_x,
            scale_y,
            axes,
            translate_x: m[0][3],
            translate_y: m[1][3],
        };
        if axes[1] == 0.0 && axes[2] == 0.0 {
            let axes = [axes[0].signum(), 0.0, 0.0, axes[3].signum()];
            return (axes != [1.0, 0.0, 0.0, 1.0]).then(|| space(axes, scale_y));
        }
        if axes[0] == 0.0 && axes[3] == 0.0 {
            return Some(space([0.0, axes[1].signum(), axes[2].signum(), 0.0], scale_y));
        }
        let tolerance = 1e-6;
        let right_angle = (axes[0] * axes[2] + axes[1] * axes[3]).abs() <= tolerance;
        let alike = (scale_x - scale_y).abs() <= scale_x * tolerance;
        (right_angle && alike).then(|| space(axes, scale_x))
    }

    fn layer_part(
        &self,
        bounds: IntRect,
        content: Option<Edges>,
        layer: &ReplayLayer,
        role: LayerRole,
    ) -> Option<(IntRect, LayerPart)> {
        let blend_mode = shape_draws::blend_mode_of_operator(layer.blend_mode);
        // The whole layer blends, including transparent pixels outside the content bounds. These modes leave the pixels below them as they are.
        let held = match content {
            Some(content) if keeps_destination_under_transparent(blend_mode) => {
                Some(Edges::of(bounds).intersected(content).to_int_rect()).filter(|held| !held.is_empty())
            }
            _ => None,
        }
        .unwrap_or(bounds);
        let format = match role {
            LayerRole::Content => self.color_format,
            LayerRole::Mask(_) => TEXTURE_FORMAT,
        };
        let part = self.composition.layer_part(held, self.size)?.with_format(format);
        Some((held, part))
    }

    fn layer_exceeds_memory(part: Option<(IntRect, LayerPart)>, limit: u64) -> bool {
        part.is_none_or(|(_, part)| part.memory_bytes() > limit)
    }

    fn filter_part_fits(&self, bounds: IntRect, limit: u64) -> bool {
        self.color_layer_part(bounds, self.size)
            .is_some_and(|part| part.memory_bytes() <= limit)
    }

    /// The raster can cut off the start of the layer. The dither still starts at the layer's start.
    fn layer_dither_origin(&self, layer: &ReplayLayer, held: IntRect) -> [i32; 2] {
        let Some([x, y]) = self.tile_origin.filter(|_| self.to_space.is_none()) else {
            return [held.x, held.y];
        };
        let [left, top] = canvas_state::layer_content_bounds(&self.matrix, layer)
            .map_or([x, y], |content| [content.left.max(x), content.top.max(y)]);
        [
            if held.x == 0 { left.min(0) } else { held.x },
            if held.y == 0 { top.min(0) } else { held.y },
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn open_native_layer(
        &mut self,
        bounds: IntRect,
        (held, part): (IntRect, LayerPart),
        layer: &ReplayLayer,
        through_clip: bool,
        filter: Option<OwnedGraph>,
        space: Option<(LayerSpace, IntRect)>,
        role: LayerRole,
        row: usize,
    ) {
        self.counters.native_layers += 1;
        self.counters.layers_through_clips += u64::from(through_clip);
        let blend_mode = shape_draws::blend_mode_of_operator(layer.blend_mode);
        let mut list = OpenDrawList::of_layer(part, row);
        list.draws.push(ListedDraw::Clear);
        self.lists.push(list);
        let opacity = if layer.opacity < 1.0 {
            layer.opacity.max(0.0)
        } else {
            1.0
        };
        // A filtered layer's bounds are one pixel larger than its clip on each side.
        let layer_bounds = if filter.is_some() {
            bounds.inflated(2, 2)
        } else {
            bounds
        };
        self.layers.push(NativeLayer {
            bounds: held,
            layer_bounds,
            dither_origin: if space.is_some() {
                [held.x, held.y]
            } else {
                self.layer_dither_origin(layer, held)
            },
            opacity,
            blend_mode,
            filter,
            role,
            mask: None,
            masked_out: false,
            through_clip,
            space,
            flat: false,
        });
    }

    fn discard_layer(&self, mut list: OpenDrawList, layer: NativeLayer) {
        let mut textures = list.did_render();
        textures.extend(list.target_texture().cloned());
        textures.extend(layer.mask.map(|mask| mask.texture));
        for texture in textures {
            self.composition.spare_texture(texture);
        }
    }

    /// Closes a native layer as its role and effects say. A layer without effects can move its draw into its parent
    /// unless the painter keeps the texture, see `DrawList::move_into()`.
    fn close_layer(&mut self, mut layer: NativeLayer, kept: Option<u32>) {
        let mut list = self.lists.pop().expect("a native layer has a list of its own");
        let omitted = |texture: &Texture| self.composition.is_omitted_layer(texture);
        if layer.mask.as_ref().is_some_and(|mask| omitted(&mask.texture))
            || (matches!(layer.role, LayerRole::Content) && list.target_texture().is_some_and(omitted))
        {
            self.discard_layer(list, layer);
            return;
        }
        // A layer that holds no pixels, or whose mask leaves none, changes nothing in its parent where its effects
        // keep the pixels below transparent ones. So it gets no render and no composite. The same holds for the mask of
        // a layer that holds no pixels.
        let holds_nothing = !list.drew || layer.masked_out;
        let below_holds_nothing =
            matches!(layer.role, LayerRole::Mask(_)) && self.lists.last().is_some_and(|below| !below.drew);
        let changes_nothing = match layer.role {
            LayerRole::Mask(_) => below_holds_nothing,
            LayerRole::Content => {
                holds_nothing
                    && keeps_destination_under_transparent(layer.blend_mode)
                    && !layer.filter.as_ref().is_some_and(OwnedGraph::draws_without_source)
            }
        };
        if changes_nothing || (holds_nothing && matches!(layer.role, LayerRole::Mask(_))) {
            self.counters.layers_without_pixels += 1;
            if let (LayerRole::Mask(_), Some(below)) = (layer.role, self.layers.last_mut()) {
                below.masked_out = true;
            }
            self.discard_layer(list, layer);
            return;
        }
        if layer.masked_out {
            list.draws.clear();
            list.draws.push(ListedDraw::Clear);
        }
        let kept = kept.filter(|_| {
            if layer.filter.is_some() || layer.mask.is_some() || layer.space.is_some() || layer.masked_out {
                return false;
            }
            let kept_bytes: u64 = self.kept_layers.iter().map(|kept| kept.texture.memory_bytes()).sum();
            kept_bytes + list.target_bytes() <= MOST_KEPT_LAYER_BYTES
        });
        // A layer that goes into its parent with source-over and an opacity of 1 changes nothing where its one draw
        // blends with source-over: the draw goes into the parent.
        if kept.is_none() && self.clip.placements.is_none() && layer.allows_draw_to_move() {
            let placement = self.layer_placement(&layer);
            let budget = self.composition.list_budget();
            let parent = current(&mut self.lists);
            if !placement.scissor.is_empty() && list.move_into(parent, &placement, &budget) {
                if let Some(texture) = list.target_texture() {
                    self.composition.spare_texture(texture.clone());
                }
                self.counters.layers_drawn_in_parent += 1;
                self.release_after_current([], true);
                return;
            }
        }
        let mut origin = (list.part.x, list.part.y);
        let mut texture = self.queue_layer(list);
        if let LayerRole::Mask(kind) = layer.role {
            // The layer below takes the mask, and multiplies its pixels by it when it closes.
            let mask = LayerMask { texture, origin, kind };
            match self.layers.last_mut() {
                Some(below) => below.mask = Some(mask),
                None => self.composition.spare_texture(mask.texture),
            }
            return;
        }
        if self.composition.is_omitted_layer(&texture) {
            if let Some(mask) = layer.mask {
                self.composition.spare_texture(mask.texture);
            }
            return;
        }
        let (x, y) = origin;
        let source = layer.bounds.translated(-x, -y);
        if let Some(mask) = layer.mask.take() {
            let masked = MaskedTextureDraw {
                texture: texture.clone(),
                source: to_gpu_rect(source.to_float()),
                mask: mask.texture.clone(),
                mask_source: to_gpu_rect(layer.bounds.translated(-mask.origin.0, -mask.origin.1).to_float()),
                kind: mask.kind,
                destination: to_gpu_rect(layer.bounds.to_float()),
                opacity: 1.0,
            };
            self.counters.native_masks += 1;
            if layer.filter.is_none() && layer.blend_mode == BlendMode::SourceOver {
                let placement = self.layer_placement(&layer);
                let mut reads = false;
                for placement in self.layer_placements(placement, Some(layer.bounds)) {
                    if layer.opacity > 0.0 {
                        let draw = MaskedTextureDraw {
                            opacity: layer.opacity,
                            ..masked.clone()
                        };
                        self.make_room_for(&placement, &ListBudget::default());
                        current(&mut self.lists).push(&placement, ListedDraw::MaskedTexture(Box::new(draw)));
                        reads = true;
                    }
                }
                self.release_after_current([texture, mask.texture], reads);
                return;
            }
            let Some((masked_texture, part)) = self.take_layer_part(layer.bounds) else {
                self.counters.layers_omitted_under_pressure += 1;
                self.release_after_current([texture, mask.texture], false);
                return;
            };
            let mut list = RecordedDrawList::of_part(masked_texture.clone(), part);
            list.draws.push(ListedDraw::Clear);
            list.push(
                &Placement::rect(layer.bounds),
                ListedDraw::MaskedTexture(Box::new(masked)),
            );
            list.textures_to_release
                .push(std::mem::replace(&mut texture, masked_texture));
            list.textures_to_release.push(mask.texture);
            self.queue(list);
            origin = (part.x, part.y);
        }
        let (x, y) = origin;
        let source = layer.bounds.translated(-x, -y);
        if let Some((space, output)) = layer.space
            && let Some(graph) = layer.filter.take()
        {
            self.close_layer_in_space(layer, texture, graph, space, output, source);
            return;
        }
        // The layer goes through the clip that it was pushed under, which the save stack holds again.
        if let Some(graph) = layer.filter {
            let placement = self
                .native_placement()
                .unwrap_or_else(|_| Placement::rect(layer.bounds));
            let mut placements = self.layer_placements(placement, None).peekable();
            let mut graph = Some(graph);
            let mut reads = false;
            while let Some(placement) = placements.next() {
                if layer.opacity > 0.0 {
                    self.make_room_for(&placement, &ListBudget::default());
                    let graph = if placements.peek().is_some() {
                        graph.as_ref().expect("the layer has a graph").clone()
                    } else {
                        graph.take().expect("the layer has a graph")
                    };
                    current(&mut self.lists).push_filter(
                        &placement,
                        FilterDraw {
                            graph,
                            kind: FilterDrawKind::Filtered {
                                texture: texture.clone(),
                                source: to_gpu_int_rect(source),
                                x: layer.bounds.x,
                                y: layer.bounds.y,
                                opacity: layer.opacity,
                                blend_mode: layer.blend_mode,
                            },
                        },
                    );
                    reads = true;
                }
            }
            self.counters.native_filters += 1;
            self.release_after_current([texture], reads);
            return;
        }
        let placement = self.layer_placement(&layer);
        let mut reads = false;
        for placement in self.layer_placements(placement, Some(layer.bounds)) {
            if layer.opacity > 0.0 && !layer.bounds.is_empty() {
                self.make_room_for(&placement, &ListBudget::default());
                current(&mut self.lists).push(
                    &placement,
                    ListedDraw::Texture(Box::new(TextureDraw {
                        texture: texture.clone(),
                        source: to_gpu_rect(source.to_float()),
                        destination: to_gpu_rect(layer.bounds.to_float()),
                        transform: Transform::IDENTITY,
                        filter: Filter::Nearest,
                        opacity: layer.opacity,
                        blend_mode: layer.blend_mode,
                        opaque: false,
                    })),
                );
                reads = true;
            }
        }
        if let Some(offscreen) = kept {
            self.counters.kept_layers_drawn += 1;
            self.kept_layers.push(KeptLayer {
                offscreen,
                texture,
                bounds: layer.bounds,
                origin,
            });
        } else {
            self.release_after_current([texture], reads);
        }
    }

    /// The filter runs in the layer's own pixels. Its result composites through the original clip under the remaining transform.
    fn close_layer_in_space(
        &mut self,
        layer: NativeLayer,
        texture: Texture,
        graph: OwnedGraph,
        space: LayerSpace,
        output: IntRect,
        source: IntRect,
    ) {
        self.counters.native_filters += 1;
        if layer.opacity <= 0.0 {
            self.composition.spare_texture(texture);
            return;
        }
        let Some((filtered, part)) = self.take_layer_part(output) else {
            self.counters.layers_omitted_under_pressure += 1;
            self.composition.spare_texture(texture);
            return;
        };
        let mut list = RecordedDrawList::of_part(filtered.clone(), part);
        list.draws.push(ListedDraw::Clear);
        list.push_filter(
            &Placement::rect(output),
            FilterDraw {
                graph,
                kind: FilterDrawKind::Filtered {
                    texture: texture.clone(),
                    source: to_gpu_int_rect(source),
                    x: layer.bounds.x,
                    y: layer.bounds.y,
                    opacity: 1.0,
                    blend_mode: BlendMode::SourceOver,
                },
            },
        );
        list.textures_to_release.push(texture);
        self.queue(list);
        let placement = self
            .native_placement()
            .unwrap_or_else(|_| Placement::rect(self.clip.bounds.to_int_rect()));
        let mut reads = false;
        for placement in self.layer_placements(placement, None) {
            self.make_room_for(&placement, &ListBudget::default());
            current(&mut self.lists).push(
                &placement,
                ListedDraw::Texture(Box::new(TextureDraw {
                    texture: filtered.clone(),
                    source: to_gpu_rect(output.translated(-part.x, -part.y).to_float()),
                    destination: to_gpu_rect(output.to_float()),
                    transform: Transform {
                        elements: LayerSpace::as_matrix(space.to_parent).elements,
                    },
                    filter: Filter::Bilinear,
                    opacity: layer.opacity,
                    blend_mode: layer.blend_mode,
                    opaque: false,
                })),
            );
            reads = true;
        }
        self.release_after_current([filtered], reads);
    }

    fn layer_placements(&self, single: Placement, bounds: Option<IntRect>) -> impl Iterator<Item = Placement> + use<> {
        let parts = self.clip.placements.as_deref().map(<[Placement]>::to_vec);
        let single = parts.is_none().then_some(single);
        single
            .into_iter()
            .chain(parts.into_iter().flatten())
            .filter_map(move |mut placement| {
                if let Some(bounds) = bounds {
                    placement.scissor = placement.scissor.intersected(bounds);
                }
                (!placement.scissor.is_empty()).then_some(placement)
            })
    }

    /// Where a layer without a filter goes into its parent: within its bounds, through the clip that it was pushed
    /// under, which the save stack holds again.
    fn layer_placement(&mut self, layer: &NativeLayer) -> Placement {
        match layer.through_clip.then(|| self.native_placement()) {
            Some(Ok(placement)) => Placement {
                scissor: placement.scissor.intersected(layer.bounds),
                clip: placement.clip,
            },
            _ => Placement::rect(layer.bounds),
        }
    }

    /// For positive scales and translation, each clip edge in pixels is rounded with ties up, then mapped back.
    fn rect_of_whole_pixels(&self, rect: FloatRect) -> FloatRect {
        let state = self.matrix_state();
        if !(state.is_scale_translate && state.scale_x > 0.0 && state.scale_y > 0.0) {
            return rect;
        }
        let [left, top, right, bottom] =
            map_scale_translate(&state, rect).map(|edge| canvas_state::round_to_int(edge) as f32);
        let local_x = |x: f32| (x - state.translate_x) / state.scale_x;
        let local_y = |y: f32| (y - state.translate_y) / state.scale_y;
        let rounded = FloatRect::new(
            local_x(left),
            local_y(top),
            local_x(right) - local_x(left),
            local_y(bottom) - local_y(top),
        );
        if [rounded.x, rounded.y, rounded.width, rounded.height]
            .iter()
            .all(|value| value.is_finite())
        {
            rounded
        } else {
            rect
        }
    }

    fn matrix_state(&self) -> FfiCanvasState {
        let matrix = normalized_perspective(&self.matrix);
        let m = &matrix.elements;
        FfiCanvasState {
            is_scale_translate: MatrixClass::of(&matrix) == MatrixClass::ScaleTranslate,
            scale_x: m[0][0],
            scale_y: m[1][1],
            translate_x: m[0][3],
            translate_y: m[1][3],
            ..Default::default()
        }
    }

    fn current_target_texture(&mut self) -> Option<(Texture, IntRect)> {
        let target = self.lists.last()?.target.clone();
        let texture = self.take_target(target);
        let list = self.lists.last_mut().expect("there is a target list");
        list.target = ListTarget::Texture(texture.clone());
        let part = list.part;
        let rect = IntRect::new(part.x, part.y, texture.width() as i32, texture.height() as i32);
        Some((texture, rect))
    }
}

impl<'a> GpuPainter<'a> {
    /// A run of draws on the same projected plane can share a flat raster. Clips above the plane apply when it composites.
    fn flat_plane<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        items: &'p [Item<'p>],
        start: usize,
        (base, level): (u32, &Level),
        row: usize,
        work: &mut PaintWork<'a, 'p>,
    ) -> usize {
        let first = &items[start];
        let matrix = canvas_state::mapped(level.to_space.as_ref(), &data.transforms[first.transform as usize]);
        let Some(plane) = Plane::of(&matrix) else {
            self.count_native(row, 1);
            return start + 1;
        };
        let into_plane = canvas_state::space_inside(&plane.to_plane(), level.to_space.as_ref());
        let above = clip_above_plane(data, first.clip, base, &into_plane);
        let mut end = start + 1;
        while !is_on_polygon(data, first)
            && end < items.len()
            && joins_plane(data, &items[end], base, &into_plane, above)
        {
            end += 1;
        }
        let run = &items[start..end];
        let clip = self.chain_clip(data, above, base, level);
        // The pixels around the clip too, so that the filters of the image at the edges of the clip read the plane.
        let edges = clip.bounds;
        let shown = [edges.left, edges.top, edges.right, edges.bottom].map(f64::from);
        let shown = [shown[0] - 2.0, shown[1] - 2.0, shown[2] + 2.0, shown[3] + 2.0];
        let part = if edges.is_empty() {
            Vec::new()
        } else {
            plane.visible_part(shown, self.plane_content_bounds(data, run, &into_plane))
        };
        let most_side = flat_planes::MOST_SIDE.min(self.composition.max_texture_side() as i32);
        let Some(raster) = plane.raster(&part, most_side, flat_planes::MOST_TEXELS) else {
            for item in run {
                self.count_native(row_of(&item.draw), 1);
            }
            return end;
        };
        self.counters.flat_planes += 1;
        // A part that a texture cannot hold at the scale of its near end, as one that comes near the viewer, goes in
        // bands of its distance, each at the scale of its own near end, see `Plane::bands()`.
        let bands = if raster.lowered { plane.bands(&part) } else { Vec::new() };
        let run = FlatRun {
            run: ItemRun {
                items: run,
                base,
                level: *level,
            },
            above,
            row,
        };
        if bands.is_empty() {
            self.draw_flat_part(data, run, raster, None, work);
        } else {
            self.draw_flat_bands(data, run, plane, bands.into_iter(), shown, work);
        }
        end
    }

    fn draw_flat_bands<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        run: FlatRun<'p>,
        plane: Plane,
        mut bands: std::vec::IntoIter<Band>,
        shown: [f64; 4],
        work: &mut PaintWork<'a, 'p>,
    ) {
        let most_side = flat_planes::MOST_SIDE.min(self.composition.max_texture_side() as i32);
        while let Some(band) = bands.next() {
            let Some(raster) = plane.raster(&band.part, most_side, flat_planes::MOST_TEXELS) else {
                continue;
            };
            self.counters.flat_plane_bands += 1;
            let region = plane.band_region(&band, shown);
            let start = work.len();
            self.draw_flat_part(data, run, raster, Some(region), work);
            if work.len() != start {
                work.push(PaintTask::Resume(Box::new(move |painter, work| {
                    painter.draw_flat_bands(data, run, plane, bands, shown, work);
                })));
                return;
            }
        }
    }

    /// `region`, when given, is a convex polygon in the current level's pixels.
    fn draw_flat_part<'p>(
        &mut self,
        data: &'p PaintData<'p>,
        context: FlatRun<'p>,
        raster: FlatRaster,
        region: Option<Vec<[f64; 2]>>,
        work: &mut PaintWork<'a, 'p>,
    ) {
        let FlatRun { run, above, row } = context;
        let level = run.level;
        let to_space = canvas_state::space_inside(&raster.to_space, level.to_space.as_ref());
        if !is_in_plane(&to_space, &data.transforms[run.items[0].transform as usize]) {
            self.counters.invalid_page_geometry += 1;
            return;
        }
        self.counters.flat_planes_lowered += u64::from(raster.lowered);
        let bounds = IntRect::new(0, 0, raster.width, raster.height);
        // Room around the texture, so that planes of sizes near this one take the same spare textures.
        let max_side = self.composition.max_texture_side() as i32;
        let room = |side: i32| (side.saturating_add(255) / 256 * 256).min(max_side);
        let room = IntSize {
            width: room(raster.width),
            height: room(raster.height),
        };
        let Some(part) = self.color_layer_part(bounds, room) else {
            self.counters.layers_omitted_under_pressure += 1;
            return;
        };
        let mut list = OpenDrawList::of_layer(part, row);
        list.draws.push(ListedDraw::Clear);
        self.lists.push(list);
        self.layers.push(NativeLayer {
            bounds,
            layer_bounds: bounds,
            dither_origin: [bounds.x, bounds.y],
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            filter: None,
            role: LayerRole::Content,
            mask: None,
            masked_out: false,
            through_clip: false,
            space: None,
            flat: true,
        });
        let inside = Level {
            bounds: Edges::of(bounds),
            to_space: Some(to_space),
            mask_rect: None,
            serial: self.next_serial(),
        };
        let start = work.len();
        self.items(data, run.items, above, &inside, work);
        if work.len() != start {
            work.push(PaintTask::Resume(Box::new(move |painter, _| {
                painter.finish_flat_part(data, context, raster, region);
            })));
        } else {
            self.finish_flat_part(data, context, raster, region);
        }
    }

    fn finish_flat_part(
        &mut self,
        data: &PaintData<'_>,
        context: FlatRun<'_>,
        raster: FlatRaster,
        region: Option<Vec<[f64; 2]>>,
    ) {
        self.layers.pop();
        let mut list = self.lists.pop().expect("the plane has a list of its own");
        if !list.drew {
            self.counters.layers_without_pixels += 1;
            let mut textures = list.did_render();
            textures.extend(list.target_texture().cloned());
            for texture in textures {
                self.composition.spare_texture(texture);
            }
            return;
        }
        let origin = (list.part.x, list.part.y);
        let texture = self.queue_layer(list);
        if self.composition.is_omitted_layer(&texture) {
            return;
        }
        let FlatRun { run, above, .. } = context;
        let bounds = IntRect::new(0, 0, raster.width, raster.height);
        let mut elements = self.chain_elements(data, above, run.base, &run.level);
        if let Some(region) = region {
            let vertices = region.iter().map(|&[x, y]| libgfx_rust::FloatVector3 {
                x: x as f32,
                y: y as f32,
                z: 0.0,
            });
            elements.push(ClipElement::Polygon(vertices.collect()));
        }
        let clip = native_clips::chain_clip(
            run.level.bounds,
            &elements,
            &mut self.composition.coverages().borrow_mut(),
            self.clip_limits(),
        );
        let placements: Rc<[Placement]> = match &clip.placement {
            Ok(placement) => Rc::from([placement.clone()]),
            Err(_) => self.split_clip_placements(run.level.bounds, clip.bounds, &elements),
        };
        self.clip = clip;
        let mut reads = false;
        for placement in placements.iter().filter(|placement| !placement.scissor.is_empty()) {
            reads = true;
            let (x, y) = origin;
            self.image_draws.clear();
            self.image_draws.push(ImageDraw {
                texture: texture.clone(),
                shape: ImageShape::Rect {
                    source: to_gpu_rect(bounds.translated(-x, -y).to_float()),
                    destination: to_gpu_rect(bounds.to_float()),
                    constraint: SourceConstraint::Fast,
                },
                transform: Transform {
                    elements: raster.to_parent.elements,
                },
                // The far end of the plane is minified, where mip levels keep it from aliasing.
                filter: Filter::BilinearMipmap,
                antialias: false,
                blend_mode: BlendMode::SourceOver,
            });
            self.push_native(placement, NativeDraw::Images);
        }
        self.release_after_current([texture], reads);
    }

    /// The bounds are in units of the plane that `into_plane` maps into, or None if any item has unknown bounds.
    fn plane_content_bounds(
        &self,
        data: &PaintData<'_>,
        items: &[Item<'_>],
        into_plane: &FloatMatrix4x4,
    ) -> Option<[f64; 4]> {
        let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for item in items {
            let rect = self.local_bounds_of_item(data, item)?;
            let m = canvas_state::mapped(Some(into_plane), &data.transforms[item.transform as usize]).elements;
            let w = f64::from(m[3][3]);
            if m[3][0] != 0.0 || m[3][1] != 0.0 || w.is_nan() || w <= 0.0 {
                return None;
            }
            for (x, y) in [
                (rect.x, rect.y),
                (rect.x + rect.width, rect.y),
                (rect.x, rect.y + rect.height),
                (rect.x + rect.width, rect.y + rect.height),
            ] {
                let (x, y) = (f64::from(x), f64::from(y));
                let plane_x = (f64::from(m[0][0]) * x + f64::from(m[0][1]) * y + f64::from(m[0][3])) / w;
                let plane_y = (f64::from(m[1][0]) * x + f64::from(m[1][1]) * y + f64::from(m[1][3])) / w;
                bounds = [
                    bounds[0].min(plane_x),
                    bounds[1].min(plane_y),
                    bounds[2].max(plane_x),
                    bounds[3].max(plane_y),
                ];
            }
        }
        let [left, top, right, bottom] = bounds;
        bounds
            .iter()
            .all(|edge| edge.is_finite())
            .then_some([left - 1.0, top - 1.0, right + 1.0, bottom + 1.0])
    }

    fn local_bounds_of_item(&self, data: &PaintData<'_>, item: &Item<'_>) -> Option<FloatRect> {
        let (content, layer) = match item.draw {
            ItemDraw::Command {
                command_type, payload, ..
            } => {
                return command_bounding_rect_computed_from_payload(command_type, payload).map(|rect| rect.to_float());
            }
            ItemDraw::FillRect(fill) => return Some(fill.rect.to_float()),
            ItemDraw::FillRectWithRoundedCorners(fill) => return Some(fill.rect.to_float()),
            ItemDraw::Scrollbar(scrollbar) => {
                return Some(united(scrollbar.gutter_rect, scrollbar.thumb_rect));
            }
            ItemDraw::CompositedContext(draw) => return Some(draw.dst_rect),
            ItemDraw::SurfacePixels(draw) => return Some(draw.target_rect.to_float()),
            ItemDraw::Offscreen(index) => match data.offscreens[index as usize].kind {
                OffscreenKind::Layer(layer) if layer.content_bounds.has_value => (layer.content_bounds.value, layer),
                OffscreenKind::MaskedContent { mask, .. } => return Some(mask.rect.to_float()),
                OffscreenKind::Group { group, .. } => (
                    group.clip_rect,
                    ReplayLayer {
                        filter_bytes: group.filter_bytes,
                        filter_bytes_size: group.filter_bytes_size,
                        ..plain_layer()
                    },
                ),
                _ => return None,
            },
        };
        if layer.filter_bytes_size == 0 {
            return Some(content);
        }
        let filter = filter_of_layer(&layer)?;
        let graph = self.page_filter_graph(&filter, FilterSpace::PIXELS, None)?;
        if graph.draws_without_source() {
            return None;
        }
        let (reach_x, reach_y) = graph.largest_reach();
        let (reach_x, reach_y) = (reach_x as f32, reach_y as f32);
        Some(FloatRect::new(
            content.x - reach_x,
            content.y - reach_y,
            content.width + 2.0 * reach_x,
            content.height + 2.0 * reach_y,
        ))
    }
}

fn is_on_polygon(data: &PaintData<'_>, item: &Item<'_>) -> bool {
    matches!(item.draw, ItemDraw::Offscreen(index) if data.offscreens[index as usize].clip != item.clip)
}

fn reads_backdrop(offscreen: &Offscreen<'_>) -> bool {
    match offscreen.kind {
        OffscreenKind::Layer(layer) => layer.backdrop_filter_bytes_size != 0,
        OffscreenKind::MaskedContent { backdrop, .. } => {
            backdrop.is_some_and(|backdrop| backdrop.backdrop_filter_bytes_size != 0)
        }
        _ => false,
    }
}

fn is_in_plane(into_plane: &FloatMatrix4x4, matrix: &FloatMatrix4x4) -> bool {
    MatrixClass::of(&canvas_state::mapped(Some(into_plane), matrix)) != MatrixClass::Perspective
}

/// The clips below this one are drawn in the plane. A split-plane polygon is in target space.
fn clip_above_plane(data: &PaintData<'_>, entry: u32, base: u32, into_plane: &FloatMatrix4x4) -> u32 {
    let mut at = entry;
    while at != base && at != 0 {
        let clip = &data.clips[at as usize];
        let in_plane = match clip.shape {
            ClipShape::Nothing => true,
            ClipShape::Polygon { .. } => false,
            _ => is_in_plane(into_plane, &data.transforms[clip.transform as usize]),
        };
        if !in_plane {
            break;
        }
        at = clip.parent;
    }
    at
}

/// A draw joins the plane if its matrix maps into the plane without perspective, it has the same outer clips, and it reads no backdrop.
fn joins_plane(data: &PaintData<'_>, item: &Item<'_>, base: u32, into_plane: &FloatMatrix4x4, above: u32) -> bool {
    if is_on_polygon(data, item) {
        return false;
    }
    if let ItemDraw::Offscreen(index) = item.draw
        && reads_backdrop(&data.offscreens[index as usize])
    {
        return false;
    }
    is_in_plane(into_plane, &data.transforms[item.transform as usize])
        && clip_above_plane(data, item.clip, base, into_plane) == above
}

fn filter_of_layer(layer: &ReplayLayer) -> Option<GfxFilter> {
    // SAFETY: The bytes are in what the paint source borrows, as its tree or its records, until the paint ends.
    let bytes = unsafe { ak::slice_from_raw_parts(layer.filter_bytes, layer.filter_bytes_size) };
    GfxFilter::deserialize(bytes)
}

fn united(a: FloatRect, b: FloatRect) -> FloatRect {
    let left = a.x.min(b.x);
    let top = a.y.min(b.y);
    let right = (a.x + a.width).max(b.x + b.width);
    let bottom = (a.y + a.height).max(b.y + b.height);
    FloatRect::new(left, top, right - left, bottom - top)
}

fn intersect_int_rects(a: IntRect, b: IntRect) -> IntRect {
    Edges::of(a).intersected(Edges::of(b)).to_int_rect()
}

fn map_scale_translate(state: &FfiCanvasState, rect: FloatRect) -> [f32; 4] {
    let x0 = rect.x * state.scale_x + state.translate_x;
    let x1 = (rect.x + rect.width) * state.scale_x + state.translate_x;
    let y0 = rect.y * state.scale_y + state.translate_y;
    let y1 = (rect.y + rect.height) * state.scale_y + state.translate_y;
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

fn is_translate(matrix: &FloatMatrix4x4) -> bool {
    canvas_state::is_scale_translate(matrix) && matrix.elements[0][0] == 1.0 && matrix.elements[1][1] == 1.0
}

/// The matrix of a layer of a text shadow as the matrix of a run under the canvas matrix: a vertical run turns about the
/// corner of its rect, which the layer moves by its offset in whole pixels.
fn glyph_outline_transform(
    scale: f32,
    translation: libgfx_rust::FloatPoint,
    turn: Option<RunMatrix>,
    x: f32,
    y: f32,
    ascent: f32,
) -> AffineTransform {
    let glyph = RunMatrix {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: scale,
        e: x * scale + translation.x,
        f: (y + ascent) * scale + translation.y,
    };
    let m = turn.map_or(glyph, |turn| turn.after(&glyph));
    AffineTransform {
        values: [m.a, m.b, m.c, m.d, m.e, m.f],
    }
}

fn matrix_of_shadow_layer(
    command: &PaintTextShadow,
    canvas: &RunMatrix,
    rounded_offset: IntPoint,
) -> Option<RunMatrix> {
    RunMatrix::of_orientation(
        command.rect.translated(rounded_offset.x, rounded_offset.y),
        command.orientation,
    )
    .map(|turn| canvas.after(&turn))
}

pub(super) fn split_bounds(bounds: Edges) -> (Edges, Edges) {
    let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    if width >= height {
        let middle = bounds.left + width / 2;
        (
            Edges {
                right: middle,
                ..bounds
            },
            Edges { left: middle, ..bounds },
        )
    } else {
        let middle = bounds.top + height / 2;
        (
            Edges {
                bottom: middle,
                ..bounds
            },
            Edges { top: middle, ..bounds },
        )
    }
}

fn to_gpu_rect(rect: FloatRect) -> Rect {
    Rect::new(rect.x, rect.y, rect.width, rect.height)
}

fn repeated_image_tile(
    texture: Texture,
    mut tiling: Tiling,
    area: Rect,
    transform: Transform,
    filter: Filter,
    antialias: bool,
    blend_mode: BlendMode,
) -> ImageDraw {
    tiling.tile.width = tiling.step_x;
    tiling.tile.height = tiling.step_y;
    tiling.tile = image_draws::first_copy_from_origin(tiling.tile, tiling.repeat_x, tiling.repeat_y);
    ImageDraw {
        shape: ImageShape::Repeated {
            source: texture_rect(&texture),
            tiling,
            area,
        },
        texture,
        transform,
        filter,
        antialias,
        blend_mode,
    }
}

fn texture_rect(texture: &Texture) -> Rect {
    Rect::new(0.0, 0.0, texture.width() as f32, texture.height() as f32)
}

fn plain_layer() -> ReplayLayer {
    ReplayLayer {
        opacity: 1.0,
        blend_mode: CompositingAndBlendingOperator::Normal,
        can_draw_directly_for_lcd_text: false,
        filter_bytes: std::ptr::null(),
        filter_bytes_size: 0,
        backdrop_filter_bytes: std::ptr::null(),
        backdrop_filter_bytes_size: 0,
        backdrop_region: IntRect::default(),
        backdrop_corner_radii: Default::default(),
        backdrop_base_color: libgfx_rust::Color::TRANSPARENT,
        backdrop_blur_edge: Default::default(),
        filter_cache_key: 0,
        content_bounds: Default::default(),
        color_filter: Default::default(),
        is_masked: false,
    }
}

fn keeps_destination_under_transparent(blend_mode: BlendMode) -> bool {
    !matches!(
        blend_mode,
        BlendMode::Source
            | BlendMode::Clear
            | BlendMode::SourceIn
            | BlendMode::DestinationIn
            | BlendMode::SourceOut
            | BlendMode::DestinationAtop
    )
}

pub fn target_texture_is_current(target: &PaintingSurface) {
    gpu_composition::texture_alone_is_current(target);
}

/// How much a synthetic bold grows a glyph of this size in local units, in all: 1/24 of the size at 9 units, falling to
/// 1/32 at 5 units and at 36 units and above, as synthetic_bold_strength() of GlyphMasksFreeType.cpp grows the masks.
pub(super) fn synthetic_bold_growth(size: f32) -> f32 {
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t.clamp(0.0, 1.0);
    let share = if size < 9.0 {
        mix(1.0 / 32.0, 1.0 / 24.0, (size - 5.0) / 4.0)
    } else {
        mix(1.0 / 24.0, 1.0 / 32.0, (size - 9.0) / 27.0)
    };
    size * share
}

fn command<C: DisplayListCommand>(draw: &ItemDraw<'_>) -> Option<C> {
    match *draw {
        ItemDraw::Command {
            command_type, payload, ..
        } if command_type == C::COMMAND_TYPE && payload.len() >= size_of::<C>() => Some(read_command::<C>(payload)),
        _ => None,
    }
}

const OTHER_ROWS: [&str; 9] = [
    "fill_rect",
    "fill_rect_with_rounded_corners",
    "paint_scrollbar",
    "draw_composited_context",
    "draw_surface",
    "push_layer",
    "push_mask",
    "begin_isolated_group",
    "begin_tile_raster",
];
const ROW_COUNT: usize =
    libcompositing_rust::display_list::commands::DISPLAY_LIST_COMMAND_TYPE_COUNT + OTHER_ROWS.len();

fn row_of(draw: &ItemDraw<'_>) -> usize {
    let other = |index: usize| libcompositing_rust::display_list::commands::DISPLAY_LIST_COMMAND_TYPE_COUNT + index;
    match draw {
        ItemDraw::Command { command_type, .. } => *command_type as usize,
        ItemDraw::FillRect(_) => other(0),
        ItemDraw::FillRectWithRoundedCorners(_) => other(1),
        ItemDraw::Scrollbar(_) => other(2),
        ItemDraw::CompositedContext(_) => other(3),
        ItemDraw::SurfacePixels(_) => other(4),
        ItemDraw::Offscreen(_) => other(5),
    }
}

fn row_of_offscreen(kind: &OffscreenKind) -> usize {
    let other = |index: usize| libcompositing_rust::display_list::commands::DISPLAY_LIST_COMMAND_TYPE_COUNT + index;
    match kind {
        OffscreenKind::Layer(_) => other(5),
        OffscreenKind::MaskedContent { .. } | OffscreenKind::MaskPixels { .. } => other(6),
        OffscreenKind::Group { .. } => other(7),
        OffscreenKind::TileRaster(_) => other(8),
        OffscreenKind::ForceDarkVectorImage => DisplayListCommandType::PaintVectorImage as usize,
    }
}

pub fn row_name(row: usize) -> String {
    let commands = libcompositing_rust::display_list::commands::DISPLAY_LIST_COMMAND_TYPE_COUNT;
    if row >= commands {
        return OTHER_ROWS[row - commands].to_string();
    }
    DisplayListCommandType::from_u8(row as u8).map_or_else(
        || "unknown_command".to_string(),
        |command_type| format!("{command_type:?}"),
    )
}

fn draws_natively(command_type: DisplayListCommandType) -> bool {
    use DisplayListCommandType as T;
    match command_type {
        T::PaintCaret
            | T::DrawGlyphRun
            | T::DrawCanvas
            | T::DrawTiledDecodedImageFrame
            | T::FillRoundedRectRing
            | T::StrokePath
            | T::DrawEllipse
            | T::DrawLine
            | T::PaintOuterBoxShadow
            | T::PaintInnerBoxShadow
            | T::PaintPathBoxShadow
            | T::PaintTextShadow
            | T::DrawVideoFrame
            | T::FillPath
            | T::PaintLinearGradient
            | T::PaintRadialGradient
            | T::PaintConicGradient
            | T::DrawRepeatedTile
            | T::DrawScaledDecodedImageFrame
            | T::DrawRepeatedDecodedImageFrame
            // The layer of the effect draws the backdrop filter. The record draws nothing.
            | T::BackdropFilterRegion => true,
        T::FillRect
        | T::FillRectWithRoundedCorners
        | T::PaintScrollBar
        | T::DrawCompositedContext
        | T::PaintVectorImage
        | T::DrawIsolatedGroup
        | T::DeclareMaskContent
        | T::CompositorWheelHitTestTarget
        | T::CompositorWheelHitTestTargetWithCornerRadii
        | T::CompositorMainThreadWheelEventRegion
        | T::CompositorScrollbar
        | T::CompositorBlockingWheelEventRegion
        | T::CompositorNestedContextWheelRegion
        | T::Canvas2DFillPath
        | T::Canvas2DStrokePath
        | T::Canvas2DDrawGlyphRuns
        | T::Canvas2DClearRect
        | T::Canvas2DDrawImageFrame
        | T::Canvas2DDrawCanvas
        | T::Canvas2DDrawVideoFrame
        | T::Canvas2DSetTransform
        | T::Canvas2DSave
        | T::Canvas2DRestore
        | T::Canvas2DClipPath
        | T::Canvas2DReset
        | T::Canvas2DClearCanvas
        | T::Canvas2DPutImageFrame
        | T::Canvas2DPutPixels => false,
    }
}
