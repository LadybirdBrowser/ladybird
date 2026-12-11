/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The items of a paint in paint order, with tables of transforms and clips. The clips of the items inside an offscreen
//! go up to its clip. The outer clips apply when it is drawn into its parent. Split 3D planes share offscreens whose
//! pixels are independent of their polygons.

use crate::display_list::builder::{bounding_rect_computed_from_payload, inline_transform_of, read_command};
use crate::display_list::builder::{for_each_command, inline_clips_of};
use crate::display_list::commands::{
    ClipMode, ClipNodeIndex, DisplayListCommandType, DrawIsolatedGroup, EffectNodeIndex, FillPath, InlineClipKind,
    PaintCaret, PaintVectorImage, ReplayClip, ReplayLayer, SpatialNodeIndex, StrokePath,
};
use crate::display_list::effect_geometry::Extent;
use crate::display_list::nested_records::{holds_nested_records, span_bytes};
use crate::display_list::paint_source::{CompositeStep, CompositeSteps, PaintSource};
use crate::display_list::path_shape::{Shape, ShapeOfPath};
use crate::display_list::replay::{
    CompositedContextUnavailable, ReplayFrame, ReplayGeometry, ReplayStep, ResolvedCompositedContext, ScrollbarPart,
    bounds_hide, caret_is_visible_at_time, clip_bounds_cut_to, clip_bounds_grown_by_reach_of, composited_context_draw,
    pattern_tile_raster, placed_vector_image, presented_scrollbar, repeated_tile_raster, resolved_fill_rect,
    resolved_fill_rect_with_rounded_corners, return_replay_scratch_storage, take_replay_scratch_storage,
    vector_image_placement, visible_rect_of,
};
use crate::host::{
    CanvasAtStart, CompositedContextDraw, PresentedScrollbar, ResolvedFillRect, ResolvedFillRectWithRoundedCorners,
    SurfaceDraw, TileRaster,
};
use crate::visual_context::world_transforms::WorldTransformsWorkedOutAsRead;
use crate::visual_context::{
    ClipNodeData, ContextRef, EffectNodeData, RectMapping, SpatialNodeTransforms, VisualContextTree,
    matrix_translates_by_whole_device_pixels,
};
use libgfx_rust::path::Path;
use libgfx_rust::{
    CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatRect, FloatVector3, IntRect, MaskKind,
    WindingRule, affine_to_matrix,
};
use std::collections::HashMap;

pub struct PaintData<'a> {
    /// Entry 0 is the matrix that the paint starts with.
    pub transforms: Vec<FloatMatrix4x4>,
    pub clips: Vec<ClipEntry<'a>>,
    pub vertices: Vec<FloatVector3>,
    pub items: Vec<Item<'a>>,
    pub offscreens: Vec<Offscreen<'a>>,
    pub unavailable_replay_sources: u64,
}

#[derive(Clone, Copy)]
pub struct Item<'a> {
    pub transform: u32,
    pub clip: u32,
    pub draw: ItemDraw<'a>,
}

#[derive(Clone, Copy)]
pub enum ItemDraw<'a> {
    /// The command struct starts the recorded payload. A record that fills or repeats a tile names the offscreen of that raster.
    Command {
        command_type: DisplayListCommandType,
        payload: &'a [u8],
        tile_raster: Option<u32>,
    },
    FillRect(ResolvedFillRect),
    FillRectWithRoundedCorners(ResolvedFillRectWithRoundedCorners),
    Scrollbar(PresentedScrollbar),
    CompositedContext(CompositedContextDraw),
    SurfacePixels(SurfaceDraw),
    Offscreen(u32),
}

pub struct ClipEntry<'a> {
    pub parent: u32,
    pub transform: u32,
    pub shape: ClipShape<'a>,
}

#[derive(Clone, Copy)]
pub enum ClipShape<'a> {
    /// Entry 0, which clips nothing.
    Nothing,
    Rect(ReplayClip),
    Path {
        path: &'a Path,
        winding_rule: WindingRule,
        shape: Option<Shape>,
    },
    PathBytes {
        bytes: &'a [u8],
        winding_rule: WindingRule,
        mode: ClipMode,
        shape: Option<Shape>,
    },
    /// The vertices of `PaintData::vertices` in the range, in pixels of the target.
    Polygon {
        first: u32,
        count: u32,
    },
}

pub struct Offscreen<'a> {
    pub kind: OffscreenKind,
    pub transform: u32,
    /// The clip entry bounds the offscreen's pixels. Its draw names that entry, or the split polygon right above it.
    pub clip: u32,
    pub items: Vec<Item<'a>>,
}

#[derive(Clone, Copy)]
pub struct IsolatedGroup {
    pub clip_rect: FloatRect,
    pub opacity: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub filter_bytes: *const u8,
    pub filter_bytes_size: usize,
}

#[derive(Clone, Copy)]
pub struct ReplayMask {
    pub rect: IntRect,
    pub kind: MaskKind,
}

#[derive(Clone, Copy)]
pub enum OffscreenKind {
    Layer(ReplayLayer),
    /// The content of a mask, inside the rect of the mask, which `pixels` masks. `backdrop` is the layer whose backdrop
    /// filter the content starts with.
    MaskedContent {
        mask: ReplayMask,
        backdrop: Option<ReplayLayer>,
        pixels: Option<u32>,
    },
    /// The pixels of a mask, inside the rect of a mask of `MaskedContent` where it has one.
    MaskPixels {
        kind: MaskKind,
        rect: Option<FloatRect>,
    },
    Group {
        group: IsolatedGroup,
        mask: Option<u32>,
    },
    TileRaster(TileRaster),
    /// An SVG image that force dark inverts as one picture: its items go into one layer, which goes through the color
    /// filter that force dark gives images.
    ForceDarkVectorImage,
}

pub fn build_paint_data<'a>(source: &'a PaintSource<'a>, start: CanvasAtStart) -> PaintData<'a> {
    let mut builder = Builder::new(start);
    match source {
        PaintSource::List {
            tree,
            display_list,
            root_group_color,
            frame,
            selection,
        } => {
            builder.scrollbar_part = selection.scrollbar_part;
            let mut scratch = take_replay_scratch_storage();
            let geometry = ReplayGeometry::new(
                tree,
                display_list,
                *root_group_color,
                frame,
                *selection,
                start.matrix,
                &mut scratch,
            );
            let mut walk = ListWalk::new(&mut builder, geometry);
            let steps = walk.geometry.steps();
            for step in &steps.steps {
                walk.step(*step, &steps.vertices);
            }
            walk.leave_to(0);
            walk.geometry.into_scratch(&mut scratch);
            return_replay_scratch_storage(scratch);
        }
        PaintSource::Composite {
            tree,
            display_list,
            root_group_color,
            frame,
            composited_into,
            steps,
        } => {
            let (composited_effect, frame_edge_backdrop_blurs_mirror_at) = composited_into.effect_and_frame_rect();
            let selection = crate::display_list::replay::ReplaySelection {
                skip_root_isolation_layer: true,
                composited_effect,
                frame_edge_backdrop_blurs_mirror_at,
                ..Default::default()
            };
            let mut scratch = take_replay_scratch_storage();
            let geometry = ReplayGeometry::new(
                tree,
                display_list,
                *root_group_color,
                frame,
                selection,
                start.matrix,
                &mut scratch,
            );
            let mut walk = ListWalk::new(&mut builder, geometry);
            walk.composite(steps);
            walk.leave_to(0);
            walk.geometry.into_scratch(&mut scratch);
            return_replay_scratch_storage(scratch);
        }
        PaintSource::Overlay { tree, parts } => {
            let frame = ReplayFrame::unscrolled(0);
            for part in *parts {
                if let Some(layer) = part.layer {
                    let scope = builder.scopes[builder.current_scope() as usize];
                    builder.open(OffscreenKind::Layer(layer), 0, Some(0), scope);
                }
                let at = At {
                    transform: 0,
                    clip: 0,
                    scope: builder.current_scope(),
                };
                builder.records(tree, part.records, at, &frame);
                if part.layer.is_some() {
                    builder.close();
                }
            }
        }
    }
    builder.data
}

#[derive(Clone, Copy)]
struct At {
    transform: u32,
    clip: u32,
    scope: u32,
}

/// The clips of the items of an offscreen go up to `base`, and the replay culls them with `bounds` at the level of its layer.
#[derive(Clone, Copy)]
struct Scope {
    base: u32,
    base_node: ClipNodeIndex,
    bounds: Option<FloatRect>,
}

struct OpenOffscreen {
    index: u32,
    scope: u32,
}

struct Builder<'a> {
    data: PaintData<'a>,
    /// The bounds are in pixels of the target. None where nothing bounds the clip.
    clip_bounds: Vec<Option<FloatRect>>,
    scopes: Vec<Scope>,
    open: Vec<OpenOffscreen>,
    target_scope: u32,
    scrollbar_part: Option<ScrollbarPart>,
    space_transforms: HashMap<u32, u32>,
    identity: Option<u32>,
    /// Resolves each child once per build because another resolve could drop the surface before the painter draws it.
    composited_contexts: HashMap<u64, Result<Option<ResolvedCompositedContext>, CompositedContextUnavailable>>,
}

impl<'a> Builder<'a> {
    fn new(start: CanvasAtStart) -> Self {
        let bounds = Some(start.clip_bounds.to_float());
        Self {
            data: PaintData {
                transforms: vec![start.matrix],
                clips: vec![ClipEntry {
                    parent: 0,
                    transform: 0,
                    shape: ClipShape::Nothing,
                }],
                vertices: Vec::new(),
                items: Vec::new(),
                offscreens: Vec::new(),
                unavailable_replay_sources: 0,
            },
            clip_bounds: vec![bounds],
            scopes: vec![Scope {
                base: 0,
                base_node: ClipNodeIndex::NONE,
                bounds,
            }],
            open: Vec::new(),
            target_scope: 0,
            scrollbar_part: None,
            space_transforms: HashMap::new(),
            identity: None,
            composited_contexts: HashMap::new(),
        }
    }

    fn current_scope(&self) -> u32 {
        self.open.last().map_or(self.target_scope, |open| open.scope)
    }

    fn items(&mut self) -> &mut Vec<Item<'a>> {
        match self.open.last() {
            Some(open) => &mut self.data.offscreens[open.index as usize].items,
            None => &mut self.data.items,
        }
    }

    fn add_item(&mut self, transform: u32, clip: u32, draw: ItemDraw<'a>) {
        self.items().push(Item { transform, clip, draw });
    }

    fn add_transform(&mut self, matrix: FloatMatrix4x4) -> u32 {
        self.data.transforms.push(matrix);
        (self.data.transforms.len() - 1) as u32
    }

    fn identity(&mut self) -> u32 {
        if let Some(identity) = self.identity {
            return identity;
        }
        let identity = self.add_transform(FloatMatrix4x4::identity());
        self.identity = Some(identity);
        identity
    }

    fn matrix(&self, transform: u32) -> FloatMatrix4x4 {
        self.data.transforms[transform as usize]
    }

    fn space_transform(&mut self, world: &WorldTransformsWorkedOutAsRead<'_>, spatial: SpatialNodeIndex) -> u32 {
        let draw_space = world.draw_space_of(spatial);
        if let Some(transform) = self.space_transforms.get(&draw_space.0) {
            return *transform;
        }
        let transform = self.add_transform(world.to_root_matrix(draw_space));
        self.space_transforms.insert(draw_space.0, transform);
        transform
    }

    fn bounds_in(&self, clip: u32, scope: u32) -> Option<FloatRect> {
        let scope = &self.scopes[scope as usize];
        if clip == scope.base {
            return scope.bounds;
        }
        self.clip_bounds[clip as usize]
    }

    /// Adds a clip entry inside `parent` of the scope. `cut` is the rect, in the space of the transform, that the
    /// replay cuts the bounds of its clip to, where it cuts them.
    fn add_clip(
        &mut self,
        parent: u32,
        scope: u32,
        transform: u32,
        shape: ClipShape<'a>,
        cut: Option<FloatRect>,
    ) -> u32 {
        let bounds = self.bounds_in(parent, scope);
        let bounds = match cut {
            Some(rect) => clip_bounds_cut_to(bounds, &self.matrix(transform), rect),
            None => bounds,
        };
        self.data.clips.push(ClipEntry {
            parent,
            transform,
            shape,
        });
        self.clip_bounds.push(bounds);
        (self.data.clips.len() - 1) as u32
    }

    fn add_scope(&mut self, base: u32, base_node: ClipNodeIndex, bounds: Option<FloatRect>) -> u32 {
        self.scopes.push(Scope {
            base,
            base_node,
            bounds,
        });
        (self.scopes.len() - 1) as u32
    }

    /// The pixels of a mask and the raster of a tile have no item that draws them into their parent when they open.
    fn open(&mut self, kind: OffscreenKind, transform: u32, drawn_through: Option<u32>, scope: Scope) -> u32 {
        let index = self.data.offscreens.len() as u32;
        if let Some(clip) = drawn_through {
            self.add_item(transform, clip, ItemDraw::Offscreen(index));
        }
        self.data.offscreens.push(Offscreen {
            kind,
            transform,
            clip: scope.base,
            items: Vec::new(),
        });
        let scope = self.add_scope(scope.base, scope.base_node, scope.bounds);
        self.open.push(OpenOffscreen { index, scope });
        index
    }

    fn scope_inside(&self, clip: u32, base_node: ClipNodeIndex) -> Scope {
        Scope {
            base: clip,
            base_node,
            bounds: self.bounds_in(clip, self.current_scope()),
        }
    }

    fn close(&mut self) -> u32 {
        self.open.pop().expect("an offscreen is open").index
    }

    fn records(&mut self, tree: &'a VisualContextTree, records: &'a [u8], at: At, frame: &ReplayFrame<'_>) {
        for_each_command(records, |header, _, payload| {
            // NB: A mask composites the content it declares where the mask is, whatever the declaration is recorded under.
            if header.command_type.is_compositor_metadata()
                || header.command_type == DisplayListCommandType::DeclareMaskContent
            {
                return;
            }
            let matrix = self.matrix(at.transform);
            let bounds = self.bounds_in(at.clip, at.scope);
            if holds_nested_records(header.command_type, payload) {
                let bounding_rect = bounding_rect_computed_from_payload(header, payload).unwrap_or_default();
                if bounding_rect.is_empty() || bounds_hide(bounds, &matrix, bounding_rect.to_float()) {
                    return;
                }
            }
            let mut clip = at.clip;
            for inline_clip in inline_clips_of(header, payload) {
                let rect = inline_clip.clip_rect_or_path_device_bounds;
                let cut = (inline_clip.mode == ClipMode::Intersect).then_some(rect);
                let shape = match inline_clip.kind {
                    InlineClipKind::Path => ClipShape::PathBytes {
                        bytes: span_bytes(payload, inline_clip.path_data),
                        winding_rule: inline_clip.path_winding_rule,
                        mode: inline_clip.mode,
                        shape: (inline_clip.path_shape != 0)
                            .then(|| read_command(&payload[inline_clip.path_shape as usize..]))
                            .and_then(|shape| ShapeOfPath::read(shape, payload))
                            .filter(|shape| shape.transform.is_none())
                            .map(|shape| shape.shape),
                    },
                    InlineClipKind::Rect | InlineClipKind::RoundedRect => ClipShape::Rect(ReplayClip {
                        anti_aliased: true,
                        rect,
                        corner_radii: inline_clip.corner_radii,
                        mode: inline_clip.mode,
                    }),
                };
                clip = self.add_clip(clip, at.scope, at.transform, shape, cut);
            }
            let transform = match inline_transform_of(header, payload) {
                Some(inline) => self.add_transform(matrix.multiplied(affine_to_matrix(inline))),
                None => at.transform,
            };
            let at = At { transform, clip, ..at };
            self.record(tree, header.command_type, payload, at, frame);
        });
    }

    fn record(
        &mut self,
        tree: &'a VisualContextTree,
        command_type: DisplayListCommandType,
        payload: &'a [u8],
        at: At,
        frame: &ReplayFrame<'_>,
    ) {
        type T = DisplayListCommandType;
        let matrix = self.matrix(at.transform);
        let visible_rect = visible_rect_of(self.bounds_in(at.clip, at.scope));
        let command = |tile_raster| ItemDraw::Command {
            command_type,
            payload,
            tile_raster,
        };
        let draw = match command_type {
            T::FillRect => ItemDraw::FillRect(resolved_fill_rect(tree, payload)),
            T::FillRectWithRoundedCorners => {
                ItemDraw::FillRectWithRoundedCorners(resolved_fill_rect_with_rounded_corners(tree, payload))
            }
            T::PaintCaret => {
                if !caret_is_visible_at_time(&read_command::<PaintCaret>(payload), frame.time_ns) {
                    return;
                }
                command(None)
            }
            T::PaintScrollBar => ItemDraw::Scrollbar(presented_scrollbar(frame, payload, self.scrollbar_part)),
            T::DrawCompositedContext => {
                let resolved = &mut self.composited_contexts;
                let resolve = |child_context_id, destination_rect| {
                    *resolved.entry(child_context_id).or_insert_with(|| {
                        frame
                            .composited_contexts
                            .resolve(child_context_id, destination_rect, &matrix, visible_rect)
                    })
                };
                match composited_context_draw(tree, payload, resolve) {
                    Ok(Some(draw)) => ItemDraw::CompositedContext(draw),
                    Ok(None) => return,
                    Err(CompositedContextUnavailable) => {
                        self.data.unavailable_replay_sources += 1;
                        return;
                    }
                }
            }
            T::DrawIsolatedGroup => {
                self.isolated_group(tree, payload, at, frame);
                return;
            }
            T::DrawRepeatedTile => {
                let Some((tile, records)) = repeated_tile_raster(payload, &matrix, visible_rect) else {
                    return;
                };
                let raster = self.tile_raster(tree, tile, records, frame);
                command(Some(raster))
            }
            T::FillPath | T::StrokePath => {
                let tile = if command_type == T::FillPath {
                    let fill = read_command::<FillPath>(payload);
                    pattern_tile_raster(fill.paint_kind, &fill.paint_style).map(|tile| (tile, fill.paint_style))
                } else {
                    let stroke = read_command::<StrokePath>(payload);
                    pattern_tile_raster(stroke.paint_kind, &stroke.paint_style).map(|tile| (tile, stroke.paint_style))
                };
                let raster = tile.map(|(tile, paint_style)| {
                    self.tile_raster(tree, tile, span_bytes(payload, paint_style.pattern_tile), frame)
                });
                command(raster)
            }
            T::PaintVectorImage => {
                let vector_image = read_command::<PaintVectorImage>(payload);
                let placement = vector_image_placement(&vector_image, &matrix);
                if placement.rect.is_empty() {
                    return;
                }
                let placed = placed_vector_image(&matrix, &placement);
                let clip_transform = at.transform;
                let clip = self.add_clip(
                    at.clip,
                    at.scope,
                    clip_transform,
                    ClipShape::Rect(ReplayClip {
                        anti_aliased: false,
                        rect: placed.clip_rect,
                        corner_radii: CornerRadii::default(),
                        mode: ClipMode::Intersect,
                    }),
                    Some(placed.clip_rect),
                );
                let transform = if placed.matrix == matrix {
                    clip_transform
                } else {
                    self.add_transform(placed.matrix)
                };
                let vector_image_frame = ReplayFrame {
                    scroll_offsets: &[],
                    scrollbars: &[],
                    ..*frame
                };
                let records = span_bytes(payload, vector_image.records);
                let mut inside = At { transform, clip, ..at };
                // The image is inverted as one picture, once its records have composited it.
                if vector_image.apply_force_dark {
                    let scope = self.scope_inside(clip, self.scopes[at.scope as usize].base_node);
                    self.open(OffscreenKind::ForceDarkVectorImage, clip_transform, Some(clip), scope);
                    inside.scope = self.current_scope();
                }
                self.records(tree, records, inside, &vector_image_frame);
                if vector_image.apply_force_dark {
                    self.close();
                }
                return;
            }
            _ => command(None),
        };
        self.add_item(at.transform, at.clip, draw);
    }

    fn isolated_group(&mut self, tree: &'a VisualContextTree, payload: &'a [u8], at: At, frame: &ReplayFrame<'_>) {
        let command = read_command::<DrawIsolatedGroup>(payload);
        let filter = span_bytes(payload, command.filter);
        let group = IsolatedGroup {
            clip_rect: command.clip_rect,
            opacity: command.opacity,
            compositing_and_blending_operator: command.compositing_and_blending_operator,
            filter_bytes: filter.as_ptr(),
            filter_bytes_size: filter.len(),
        };
        let clip = self.add_clip(
            at.clip,
            at.scope,
            at.transform,
            ClipShape::Rect(ReplayClip {
                anti_aliased: true,
                rect: command.clip_rect,
                corner_radii: CornerRadii::default(),
                mode: ClipMode::Intersect,
            }),
            Some(command.clip_rect),
        );
        let scope = Scope {
            bounds: clip_bounds_grown_by_reach_of(self.clip_bounds[clip as usize], filter, &self.matrix(at.transform)),
            ..self.scope_inside(clip, self.scopes[at.scope as usize].base_node)
        };
        let index = self.open(
            OffscreenKind::Group { group, mask: None },
            at.transform,
            Some(clip),
            scope,
        );
        let inside = At {
            transform: at.transform,
            clip,
            scope: self.current_scope(),
        };
        self.records(tree, span_bytes(payload, command.content), inside, frame);
        if command.mask.size != 0 {
            let scope = self.scopes[inside.scope as usize];
            let pixels = self.open(
                OffscreenKind::MaskPixels {
                    kind: command.mask_kind,
                    rect: None,
                },
                at.transform,
                None,
                scope,
            );
            let mask_at = At {
                scope: self.current_scope(),
                ..inside
            };
            self.records(tree, span_bytes(payload, command.mask), mask_at, frame);
            self.close();
            if let OffscreenKind::Group { mask, .. } = &mut self.data.offscreens[index as usize].kind {
                *mask = Some(pixels);
            }
        }
        self.close();
    }

    fn tile_raster(
        &mut self,
        tree: &'a VisualContextTree,
        tile: TileRaster,
        records: &'a [u8],
        frame: &ReplayFrame<'_>,
    ) -> u32 {
        let scale = tile.raster_scale.max(1) as f32;
        let transform = self.add_transform(libgfx_rust::scale_matrix(scale, scale, 1.0));
        let bounds = Some(FloatRect::new(
            0.0,
            0.0,
            tile.size.width as f32 * scale,
            tile.size.height as f32 * scale,
        ));
        let scope = Scope {
            base: 0,
            base_node: ClipNodeIndex::NONE,
            bounds,
        };
        let index = self.open(OffscreenKind::TileRaster(tile), transform, None, scope);
        let at = At {
            transform,
            clip: 0,
            scope: self.current_scope(),
        };
        let tile_frame = ReplayFrame {
            scroll_offsets: &[],
            ..*frame
        };
        self.records(tree, records, at, &tile_frame);
        self.close();
        index
    }
}

struct EnteredEffect {
    effect: EffectNodeIndex,
    offscreens: u8,
}

/// Layers for the same effect and runs can share pixels when culling does not depend on the split polygon.
struct LayerOfPart {
    effect: EffectNodeIndex,
    offscreen: u32,
    runs: (usize, usize),
}

struct ListWalk<'a, 'b> {
    builder: &'b mut Builder<'a>,
    geometry: ReplayGeometry<'a>,
    entered: Vec<EnteredEffect>,
    clip_entries: HashMap<(u32, u32), u32>,
    root_scope: Option<u32>,
    part_polygon: Option<u32>,
    part_scope: Option<u32>,
    layers_of_parts: Vec<LayerOfPart>,
    open_layers_of_part: Vec<(u32, (usize, usize))>,
    run_index: usize,
    /// The counts of entered effects that the steps of a composite entered, innermost last.
    composite_entered: Vec<usize>,
}

impl<'a, 'b> ListWalk<'a, 'b> {
    fn new(builder: &'b mut Builder<'a>, geometry: ReplayGeometry<'a>) -> Self {
        Self {
            builder,
            geometry,
            entered: Vec::new(),
            clip_entries: HashMap::new(),
            root_scope: None,
            part_polygon: None,
            part_scope: None,
            layers_of_parts: Vec::new(),
            open_layers_of_part: Vec::new(),
            run_index: 0,
            composite_entered: Vec::new(),
        }
    }

    fn tree(&self) -> &'a VisualContextTree {
        self.geometry.tree
    }

    fn space_transform(&mut self, spatial: SpatialNodeIndex) -> u32 {
        self.builder.space_transform(&self.geometry.world, spatial)
    }

    fn clip_entry(&mut self, clip: ClipNodeIndex, scope: u32) -> u32 {
        let base = self.builder.scopes[scope as usize];
        if clip == base.base_node || clip.is_none() {
            return base.base;
        }
        if let Some(entry) = self.clip_entries.get(&(clip.0, scope)) {
            return *entry;
        }
        let tree = self.tree();
        let node = &tree.clip_nodes[clip.0 as usize];
        let parent = self.clip_entry(node.parent, scope);
        if self.geometry.clip_is_left_to_composite(clip) {
            self.clip_entries.insert((clip.0, scope), parent);
            return parent;
        }
        let transform = self.space_transform(node.spatial);
        let (shape, cut) = match &node.data {
            ClipNodeData::Rect(data) => (
                ClipShape::Rect(ReplayClip {
                    anti_aliased: true,
                    rect: data.rect,
                    corner_radii: data.corner_radii,
                    mode: data.mode,
                }),
                (data.mode == ClipMode::Intersect).then_some(data.rect),
            ),
            ClipNodeData::Path(clip_path) => {
                let finite = clip_path
                    .path
                    .points()
                    .iter()
                    .all(|point| point.x.is_finite() && point.y.is_finite());
                let [x, y, width, height] = clip_path.path.bounding_box();
                (
                    ClipShape::Path {
                        path: &clip_path.path,
                        winding_rule: clip_path.fill_rule,
                        shape: clip_path.shape,
                    },
                    finite.then(|| FloatRect::new(x, y, width, height)),
                )
            }
            ClipNodeData::Dead => unreachable!("a run never records under a tombstoned clip"),
        };
        let entry = self.builder.add_clip(parent, scope, transform, shape, cut);
        self.clip_entries.insert((clip.0, scope), entry);
        entry
    }

    fn scope(&self) -> u32 {
        self.builder.current_scope()
    }

    fn step(&mut self, step: ReplayStep, vertices: &[FloatVector3]) {
        let tree = self.tree();
        let root_isolation_effect = tree.root_isolation_effect;
        let entered_below_plane_clips = usize::from(root_isolation_effect.is_some());
        match step {
            ReplayStep::Records {
                run_index,
                chunk_index,
                run,
                begin_offset,
                end_offset,
            } => self.run(run_index, chunk_index, run, begin_offset, end_offset),
            ReplayStep::PushPlaneClip {
                vertex_offset,
                vertex_count,
            } => {
                if let Some(root_isolation_effect) = root_isolation_effect {
                    self.enter(
                        ContextRef {
                            spatial: tree.effect_nodes[root_isolation_effect.0 as usize].spatial,
                            clip: ClipNodeIndex::NONE,
                            effect: root_isolation_effect,
                        },
                        false,
                    );
                }
                self.leave_to(entered_below_plane_clips);
                let polygon = &vertices[vertex_offset as usize..(vertex_offset + vertex_count) as usize];
                let level_scope = self.scope();
                let (entry, part_scope) = self.plane_clip(polygon);
                self.root_scope = Some(level_scope);
                self.set_level_scope(part_scope);
                self.part_polygon = Some(entry);
                self.part_scope = Some(part_scope);
            }
            ReplayStep::PopPlaneClip => {
                self.leave_to(entered_below_plane_clips);
                if let Some(root_scope) = self.root_scope.take() {
                    self.set_level_scope(root_scope);
                }
                self.part_polygon = None;
                self.part_scope = None;
            }
        }
    }

    fn plane_clip(&mut self, polygon: &[FloatVector3]) -> (u32, u32) {
        let level_scope = self.scope();
        let first = self.builder.data.vertices.len() as u32;
        self.builder.data.vertices.extend_from_slice(polygon);
        let identity = self.builder.identity();
        let base = self.builder.scopes[level_scope as usize].base;
        let entry = self.builder.add_clip(
            base,
            level_scope,
            identity,
            ClipShape::Polygon {
                first,
                count: polygon.len() as u32,
            },
            bounding_rect_of_vertices(polygon),
        );
        let bounds = self.builder.clip_bounds[entry as usize];
        let part_scope = self
            .builder
            .add_scope(entry, self.builder.scopes[level_scope as usize].base_node, bounds);
        (entry, part_scope)
    }

    /// Sets the scope of the items of the offscreen that the clips of planes sit right above: that of the root
    /// isolation layer, which is the only one open then, or the target where it has none.
    fn set_level_scope(&mut self, scope: u32) {
        match self.builder.open.last_mut() {
            Some(open) => open.scope = scope,
            None => self.builder.target_scope = scope,
        }
    }

    fn run(
        &mut self,
        run_index: usize,
        chunk_index: crate::display_list::storage::ChunkIndexInList,
        run: crate::display_list::commands::DisplayListCommandRun,
        begin_offset: u32,
        end_offset: u32,
    ) {
        self.run_index = run_index;
        if self.geometry.world.is_backface_culled(run.context.spatial)
            || self.geometry.culling.context_culls_everything(run.context)
            || run.ink_bounds.is_empty()
        {
            return;
        }
        if !self.enter(run.context, true) {
            return;
        }
        let scope = self.scope();
        let clip = self.clip_entry(run.context.clip, scope);
        let transform = self.space_transform(run.context.spatial);
        let bounds = self.builder.bounds_in(clip, scope);
        if bounds_hide(bounds, &self.builder.matrix(transform), run.ink_bounds.to_float()) {
            return;
        }
        for (_, runs) in &mut self.open_layers_of_part {
            runs.1 = run_index;
        }
        let display_list = self.geometry.display_list;
        let records = &display_list.chunk(chunk_index).records()[begin_offset as usize..end_offset as usize];
        let at = At { transform, clip, scope };
        let tree = self.tree();
        let frame = self.geometry.frame;
        self.builder.records(tree, records, at, frame);
    }

    fn effects_to(&self, effect: EffectNodeIndex) -> Vec<EffectNodeIndex> {
        let mut effects: Vec<EffectNodeIndex> = self.tree().effect_chain_from(effect).collect();
        effects.reverse();
        effects
    }

    /// Enters the context: leaves the effects that it is not inside, and enters those that it is inside, which open
    /// offscreens where the replay pushes layers. Answers false where an effect that it enters is culled, as the
    /// replay culls it, which leaves the effects entered before.
    fn enter(&mut self, context: ContextRef, may_cull: bool) -> bool {
        let target = self.effects_to(context.effect);
        let common = self
            .entered
            .iter()
            .zip(&target)
            .take_while(|(entered, effect)| entered.effect == **effect)
            .count();
        self.leave_to(common);
        let first_offscreen = self.builder.data.offscreens.len();
        let tree = self.tree();
        for &effect in &target[common..] {
            let node = &tree.effect_nodes[effect.0 as usize];
            let left_to_composite = self.geometry.effect_is_left_to_composite(effect);
            if !left_to_composite && node.data.pushes_layer() && may_cull {
                let scope = self.scope();
                let output_clip = node.output_clip;
                let output_clip = self.clip_entry(output_clip, scope);
                let culled = match self.geometry.effect_geometry(effect).output {
                    Extent::Nothing => true,
                    Extent::Within(output) => bounds_hide(
                        self.builder.bounds_in(output_clip, scope),
                        &self.geometry.world.draw_matrix(node.spatial),
                        output,
                    ),
                    Extent::Anywhere => false,
                };
                if culled {
                    self.take_back_effects(common, first_offscreen);
                    return false;
                }
            }
            let offscreens = self.open_effect(effect, left_to_composite, &target);
            self.entered.push(EnteredEffect { effect, offscreens });
        }
        true
    }

    /// Takes back the effects that `enter()` entered before the one that it culled, with their offscreens, which hold
    /// no item. The clips and transforms that they added stay unused.
    fn take_back_effects(&mut self, common: usize, first_offscreen: usize) {
        for entered in self.entered.drain(common..) {
            for _ in 0..entered.offscreens {
                self.builder.open.pop();
            }
        }
        let first = first_offscreen as u32;
        self.builder
            .items()
            .retain(|item| !matches!(item.draw, ItemDraw::Offscreen(index) if index >= first));
        self.builder.data.offscreens.truncate(first_offscreen);
    }

    fn open_effect(&mut self, effect: EffectNodeIndex, left_to_composite: bool, target: &[EffectNodeIndex]) -> u8 {
        let tree = self.tree();
        let node = &tree.effect_nodes[effect.0 as usize];
        if !self.geometry.effect_layer_is_pushed(effect) {
            return 0;
        }
        let transform = self.space_transform(node.spatial);
        let scope = self.scope();
        let output_clip = node.output_clip;
        let clip = self.clip_entry(output_clip, scope);
        if left_to_composite {
            let layer = self.geometry.layer_standing_in_for(effect);
            self.open_layer(layer, transform, clip, output_clip);
            return 1;
        }
        match &node.data {
            EffectNodeData::Effects(effects) => {
                let (layer, isolation_layer) = self.geometry.layers_of_effect(effect, effects);
                self.open_layer(layer, transform, clip, output_clip);
                let Some(isolation_layer) = isolation_layer else {
                    return 1;
                };
                let base = self.builder.scopes[self.scope() as usize].base;
                let scope = self.builder.scope_inside(base, output_clip);
                self.builder
                    .open(OffscreenKind::Layer(isolation_layer), transform, Some(base), scope);
                2
            }
            EffectNodeData::Mask(mask) => {
                let backdrop_inside = target
                    .iter()
                    .skip_while(|entered| **entered != effect)
                    .skip(1)
                    .copied()
                    .find(|inside| crate::display_list::replay::backdrop_is_drawn_by_masks(tree, *inside));
                let backdrop = self
                    .geometry
                    .backdrop_layer_of_outermost_mask(effect, mask, backdrop_inside);
                let mask = ReplayMask {
                    rect: mask.rect,
                    kind: mask.kind,
                };
                let rect = self.builder.add_clip(
                    clip,
                    scope,
                    transform,
                    ClipShape::Rect(ReplayClip {
                        anti_aliased: true,
                        rect: mask.rect.to_float(),
                        corner_radii: CornerRadii::default(),
                        mode: ClipMode::Intersect,
                    }),
                    Some(mask.rect.to_float()),
                );
                let scope = self.builder.scope_inside(rect, output_clip);
                self.builder.open(
                    OffscreenKind::MaskedContent {
                        mask,
                        backdrop,
                        pixels: None,
                    },
                    transform,
                    Some(rect),
                    scope,
                );
                1
            }
            EffectNodeData::BackgroundColorAnimation | EffectNodeData::Dead => 0,
        }
    }

    fn open_layer(&mut self, layer: ReplayLayer, transform: u32, clip: u32, output_clip: ClipNodeIndex) {
        let scope = self.scope();
        // NB: A layer right on the polygon of a part, without a filter, has pixels that do not depend on the polygon, so
        //     that later parts can draw it again.
        let on_polygon = self.part_polygon == Some(clip)
            && self.part_scope == Some(scope)
            && layer.filter_bytes_size == 0
            && layer.backdrop_filter_bytes_size == 0
            && layer.content_bounds.has_value
            && !layer.can_draw_directly_for_lcd_text;
        let mut inside = self.builder.scope_inside(clip, output_clip);
        if on_polygon {
            inside.base = self.builder.data.clips[clip as usize].parent;
            inside.bounds = self.builder.bounds_in(inside.base, self.root_scope.unwrap_or(scope));
        }
        // SAFETY: The tree keeps the filter bytes alive.
        let filter = unsafe { ak::slice_from_raw_parts(layer.filter_bytes, layer.filter_bytes_size) };
        inside.bounds = clip_bounds_grown_by_reach_of(inside.bounds, filter, &self.builder.matrix(transform));
        let index = self
            .builder
            .open(OffscreenKind::Layer(layer), transform, Some(clip), inside);
        if on_polygon {
            self.open_layers_of_part.push((index, (self.run_index, self.run_index)));
        }
    }

    fn leave_to(&mut self, count: usize) {
        while self.entered.len() > count {
            let entered = self.entered.pop().expect("an effect is entered");
            for _ in 0..entered.offscreens {
                self.close_offscreen(entered.effect);
            }
        }
    }

    fn close_offscreen(&mut self, effect: EffectNodeIndex) {
        let opened = self.builder.open.last().expect("an offscreen is open");
        let index = opened.index;
        let scope = opened.scope;
        if let OffscreenKind::MaskedContent { mask, .. } = self.builder.data.offscreens[index as usize].kind {
            let tree = self.tree();
            let node = &tree.effect_nodes[effect.0 as usize];
            let transform = self.space_transform(node.spatial);
            let base = self.builder.scopes[scope as usize];
            let pixels = self.builder.open(
                OffscreenKind::MaskPixels {
                    kind: mask.kind,
                    rect: Some(mask.rect.to_float()),
                },
                transform,
                None,
                base,
            );
            if let Some(content) = self.geometry.display_list.records_of_mask_content(effect) {
                let at = At {
                    transform,
                    clip: base.base,
                    scope: self.scope(),
                };
                let frame = self.geometry.frame;
                self.builder.records(tree, content, at, frame);
            }
            self.builder.close();
            if let OffscreenKind::MaskedContent { pixels: slot, .. } =
                &mut self.builder.data.offscreens[index as usize].kind
            {
                *slot = Some(pixels);
            }
        }
        self.builder.close();
        self.share_layer_of_part(effect, index);
    }

    fn share_layer_of_part(&mut self, effect: EffectNodeIndex, index: u32) {
        let Some(position) = self
            .open_layers_of_part
            .iter()
            .position(|(offscreen, _)| *offscreen == index)
        else {
            return;
        };
        let (_, runs) = self.open_layers_of_part.remove(position);
        let earlier = self
            .layers_of_parts
            .iter()
            .find(|layer| layer.effect == effect && layer.runs == runs)
            .map(|layer| layer.offscreen);
        let Some(earlier) = earlier else {
            self.layers_of_parts.push(LayerOfPart {
                effect,
                offscreen: index,
                runs,
            });
            return;
        };
        // NB: The layer and the offscreens inside it are the last ones, which go with it.
        let items = self.builder.items();
        if let Some(item) = items.last_mut()
            && matches!(item.draw, ItemDraw::Offscreen(drawn) if drawn == index)
        {
            item.draw = ItemDraw::Offscreen(earlier);
        }
        self.builder.data.offscreens.truncate(index as usize);
    }

    fn composite(&mut self, steps: &'a CompositeSteps) {
        let tree = self.tree();
        let mut plane_scopes = Vec::new();
        for step in &steps.steps {
            match *step {
                CompositeStep::PushPlaneClip { first, count } => {
                    self.leave_to(self.composite_entered.last().copied().unwrap_or(0));
                    plane_scopes.push(self.scope());
                    let (_, scope) = self.plane_clip(steps.plane_clip(first, count));
                    self.set_level_scope(scope);
                }
                CompositeStep::PopPlaneClip => {
                    self.leave_to(self.composite_entered.last().copied().unwrap_or(0));
                    self.set_level_scope(plane_scopes.pop().expect("a plane clip was pushed"));
                }
                CompositeStep::EnterEffect(effect) => {
                    let node = &tree.effect_nodes[effect.0 as usize];
                    let clip = node.output_clip;
                    let context = ContextRef {
                        spatial: node.spatial,
                        clip,
                        effect,
                    };
                    self.enter(context, false);
                    self.composite_entered.push(self.entered.len());
                }
                CompositeStep::LeaveEffect => {
                    self.composite_entered.pop();
                    self.leave_to(self.composite_entered.last().copied().unwrap_or(0));
                }
                CompositeStep::DrawRaster {
                    surface,
                    source_rect,
                    target_rect,
                    clips,
                    target_to_surface,
                    opaque,
                } => {
                    if source_rect.is_empty() || target_rect.is_empty() {
                        continue;
                    }
                    if surface.is_null() {
                        self.builder.data.unavailable_replay_sources += 1;
                        continue;
                    }
                    let filtered = target_to_surface.is_some()
                        || !matrix_translates_by_whole_device_pixels(&self.builder.matrix(0));
                    let draw = ItemDraw::SurfacePixels(SurfaceDraw {
                        surface,
                        source_rect,
                        target_rect,
                        filtered,
                        opaque,
                    });
                    self.composite_draw(draw, target_rect, steps, &clips, target_to_surface);
                }
                CompositeStep::FillRect {
                    rect,
                    color,
                    clips,
                    rect_to_surface,
                } => {
                    let draw = ItemDraw::FillRect(ResolvedFillRect {
                        rect,
                        color,
                        compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    });
                    self.composite_draw(draw, rect, steps, &clips, rect_to_surface);
                }
                CompositeStep::ReplayRecords(span) => {
                    self.leave_to(self.composite_entered.last().copied().unwrap_or(0));
                    let mut run_steps = Vec::new();
                    self.geometry.steps_of_span(span, &mut run_steps);
                    for step in run_steps {
                        self.step(step, &[]);
                    }
                }
            }
        }
    }

    /// Adds a draw at the pixels of the target inside the innermost effect entered, within the clips, which are at the
    /// pixels of the target, as `CompositingInsideEffects` draws it.
    fn composite_draw(
        &mut self,
        draw: ItemDraw<'a>,
        drawn_rect: IntRect,
        steps: &'a CompositeSteps,
        clips: &crate::display_list::paint_source::CompositeStepClips,
        drawn_to_target: Option<FloatMatrix4x4>,
    ) {
        self.leave_to(self.composite_entered.last().copied().unwrap_or(0));
        let scope = self.scope();
        let mut clip = self.builder.scopes[scope as usize].base;
        let clips = steps.clips_of(clips);
        let rects = clips
            .rect
            .map(|rect| (rect, CornerRadii::default()))
            .into_iter()
            .chain(clips.rounded_rects.iter().copied());
        for (rect, corner_radii) in rects {
            let rect = rect.to_float();
            clip = self.builder.add_clip(
                clip,
                scope,
                0,
                ClipShape::Rect(ReplayClip {
                    anti_aliased: true,
                    rect,
                    corner_radii,
                    mode: ClipMode::Intersect,
                }),
                Some(rect),
            );
        }
        let drawn_rect = drawn_rect.to_float();
        let drawn_rect =
            drawn_to_target.map_or(drawn_rect, |transform| RectMapping::new(transform).map_rect(drawn_rect));
        let drawn_rect = clips
            .rect
            .map_or(drawn_rect, |clip_rect| drawn_rect.intersected(clip_rect.to_float()));
        for path in clips.paths.iter().filter(|path| !path.leaves_all_of(drawn_rect)) {
            let matrix = self
                .builder
                .matrix(0)
                .multiplied(affine_to_matrix(path.path_to_clipped_pixels));
            let transform = self.builder.add_transform(matrix);
            clip = self.builder.add_clip(
                clip,
                scope,
                transform,
                ClipShape::Path {
                    path: &path.path,
                    winding_rule: path.fill_rule,
                    shape: None,
                },
                None,
            );
        }
        let transform = match drawn_to_target {
            Some(transform) => {
                let matrix = self.builder.matrix(0).multiplied(transform);
                self.builder.add_transform(matrix)
            }
            None => 0,
        };
        self.builder.add_item(transform, clip, draw);
    }
}

fn bounding_rect_of_vertices(vertices: &[FloatVector3]) -> Option<FloatRect> {
    let first = vertices.first()?;
    let (left, top, right, bottom) = vertices.iter().fold(
        (first.x, first.y, first.x, first.y),
        |(left, top, right, bottom), vertex| {
            (
                left.min(vertex.x),
                top.min(vertex.y),
                right.max(vertex.x),
                bottom.max(vertex.y),
            )
        },
    );
    Some(FloatRect::new(left, top, right - left, bottom - top))
}
