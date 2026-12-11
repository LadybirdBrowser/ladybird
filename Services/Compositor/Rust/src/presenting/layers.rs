/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The layers a frame is painted in, each cached as tiles from one frame and one list to the next, and what of them the
//! window server shows above the frame by itself.

mod precomposited_effects;

use precomposited_effects::precomposited_effects_of_frame;
pub(super) use precomposited_effects::{PrecompositedEffect, SurfacesOfPrecompositedEffects};

use super::damage::FrameDamage;
use super::layer_overlay::{
    FrameWorkCounts, LayerOverlayModel, MediaPresentation, ModelLayer, ModelLayerContent, NamedVisualContextNode,
    PaintedLayerPresentation, RasterCountsByCause, layers_whose_names_are_shown,
};
use super::tile_keying::{
    LayerTileKeyingInputs, LiveContentVersionsSnapshot, PendingTileKeying, TileKeyingAttempt, TileKeyingJob,
};
use super::tiles::{LayerTiles, LayerToRaster, TileDraw, TileShownInFrame, joined_rects_of_grid_given_row_by_row};
use super::window_server::{WhyMediaIsReplayed, WindowServerLayers};
use super::{
    ContextPresenting, FrameToPaint, NestedContexts, PresentingEnvironment, composite_inside_effects_of_frame,
    inflated, rect_of_size, replay_into, replay_with_scroll_offsets,
};
use crate::layer_plan::LayerPlan;
use crate::raster_host::{LiveContent, SurfaceSampling};
use crate::surfaces::painting_surface::{PaintingSurface, TargetState};
use crate::window_server::PlannedSublayer;
use libcompositing_rust::display_list::commands::{
    CanvasId, CompositorContextId, EffectNodeIndex, ImageFrameResourceId, SpatialNodeIndex, VideoSinkHandle,
};
use libcompositing_rust::display_list::depth_sorted_plan::DepthSortedReplayStep;
use libcompositing_rust::display_list::effect_geometry::{
    backdrop_filter_read_reach, composited_filter_read_reach_in_device_pixels, spreading_filter_of,
};
use libcompositing_rust::display_list::layers::{
    CompositeChild, CompositeClipPath, CompositingIdentity, GroupIndex, Layer, LayerContent, LayerIdentity, LayerIndex,
    LayerPresentation, LayerStack, LayeringObstacles, NodeNamesFromIndices, RasterSpaceIndex, SpaceToFrame,
    VisualContextNodeNamer, WhatWindowServerShowsOfFrame, WhyFrameHoldsLayer, WhyListIsOneLayer,
    WindowServerCompositing, WindowServerPlacementsOfEffects, WindowServerPlacementsOfMedia,
};
use libcompositing_rust::display_list::paint_source::CompositeSteps;
use libcompositing_rust::display_list::placement::{
    RasterSpaceGeometry, RasterSpaceGeometrySnapshot, RasterSpaces, WhatEverySpaceOfTreeShares, raster_scroll_offsets,
};
use libcompositing_rust::display_list::reach::Reach;
use libcompositing_rust::display_list::replay::{
    CompositeClipsOfRaster, CompositedInto, EffectGeometrySharedAmongReplays, PlaneGeometry, ReplaySelection,
};
use libcompositing_rust::display_list::storage::ListSpan;
use libcompositing_rust::display_list::tile_keys::{
    ContentHash, FrameStateReadByReplay, KeyedTile, LayerRasterSettings, LayerTileKeys, LiveContentVersions,
    SurfaceOfMedia, TileCoverage, TileKeyingOfList, TileKeyingOfRasterSpace,
};
use libcompositing_rust::display_list::tiles::{TILE_HEIGHT_IN_DEVICE_PIXELS, TILE_WIDTH_IN_DEVICE_PIXELS};
use libcompositing_rust::scrolling::DisplayList;
use libcompositing_rust::visual_context::{
    EntriesWorkedOutAsRead, SpatialNodeTransforms, VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::{
    AffineTransform, Color, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize, IntPoint, IntRect,
    affine_to_matrix, enclosing_int_rect, multiply_affine,
};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Weak as ArcWeak};

fn verify_tile_keys_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LADYBIRD_VERIFY_TILE_KEYS").is_some_and(|value| value == "1"))
}

// A frame drawn with a plan may show tiles, of one color or not, that take as many pixels as this many layers that each
// show every cell a rect of the viewport's size can touch, which a viewport smaller than a cell needs whole. A tile of
// one color takes the pixels it shows, and any other tile those of a whole cell, which its surface holds whatever part
// of the cell the tile needs. The layers of a page show two or three viewports of tiles. A frame whose plan shows more
// is drawn as one layer, which shows no more than one such layer.
const MAXIMUM_LAYERS_OF_TILES_A_PLAN_SHOWS: u64 = 16;
// Each shown tile costs work whatever part of its cell it shows, so a frame drawn with a plan may show at most this many
// tiles per cell that one such layer can touch. The pages of the tests show at most about twenty.
const MAXIMUM_TILES_A_PLAN_SHOWS_PER_CELL_ONE_LAYER_SHOWS: u64 = 64;

// Growing damage over what composited effects read takes a pass over them for each one it newly reaches. Past this many
// passes, the damage grows over all they read, which holds what more passes would add.
const MAXIMUM_PASSES_GROWING_DAMAGE_OVER_WHAT_COMPOSITED_EFFECTS_READ: usize = 8;
// A tile below is tested against the opaque rects of the layers above, and against at most this many parts of it left
// uncovered. Past either bound, tiles are not hidden but drawn, which is right, only slower.
const MAXIMUM_OPAQUE_RECTS_HIDING_TILES_BELOW: usize = 128;
const MAXIMUM_UNCOVERED_PARTS_OF_TILE: usize = 64;
const MAXIMUM_COMPOSITED_EFFECT_READS_TESTED_ONE_BY_ONE: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct MediaRecordsReplayedInFrame {
    content_hash: ContentHash,
    reach_in_frame: IntRect,
    /// The surfaces the layer of a caret, a scroll bar or a nested context shows it from, in paint order.
    surfaces: [Option<SurfaceOfMedia>; 2],
}

struct LiveContentVersionsOfFrame<'a> {
    live_content: &'a LiveContent,
    nested_contexts: &'a dyn NestedContexts,
}

impl LiveContentVersions for LiveContentVersionsOfFrame<'_> {
    fn canvas_content_generation(&self, canvas: CanvasId) -> u64 {
        self.live_content
            .canvases
            .get(&canvas.0)
            .map_or(0, |canvas| canvas.content_generation)
    }

    fn video_frame_id(&self, video_sink: VideoSinkHandle) -> Option<u64> {
        self.live_content
            .video_sinks
            .get(&video_sink.0)
            .and_then(|sink| sink.frame.is_some().then_some(sink.frame_id))
    }

    fn image_frame_pixel_generation(&self, image_frame: ImageFrameResourceId) -> Option<u64> {
        self.live_content
            .image_frames
            .get(&image_frame.0)
            .map(|frame| frame.pixel_generation)
    }

    fn image_frame_has_gain_map(&self, image_frame: ImageFrameResourceId) -> bool {
        self.live_content
            .image_frames
            .get(&image_frame.0)
            .is_some_and(|frame| frame.gain_map_headroom > 1.0)
    }

    fn nested_context_frame_generation(&self, nested_context: CompositorContextId) -> Option<u64> {
        self.nested_contexts.frame_generation_of(nested_context)
    }
}

/// Where a frame composites a layer: offset by the scroll offsets of its space's anchors, within its composite clip
/// and the rounded composite clips and paths of composite clips inside it, and how the layer reaches the screen.
#[derive(Clone, Debug)]
pub struct LayerCompositingInFrame {
    /// Where the layer is in the stack the frame draws with.
    pub(super) layer_index: LayerIndex,
    pub(super) identity: LayerIdentity,
    pub(super) space_to_frame: SpaceToFrame,
    pub(super) composite_clip: Option<IntRect>,
    pub(super) rounded_composite_clips: Vec<(IntRect, CornerRadii)>,
    pub(super) paths_of_composite_clips: Vec<CompositeClipPath>,
    /// An effect group it names is one of the stack the frame draws with.
    pub(super) presentation: LayerPresentation,
}

// Two frames composite a layer alike wherever their stacks hold it, and however a layer the frame does not hold reaches
// the screen.
impl PartialEq for LayerCompositingInFrame {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            layer_index: _,
            identity,
            space_to_frame,
            composite_clip,
            rounded_composite_clips,
            paths_of_composite_clips,
            presentation,
        } = self;
        *identity == other.identity
            && *space_to_frame == other.space_to_frame
            && *composite_clip == other.composite_clip
            && *rounded_composite_clips == other.rounded_composite_clips
            && *paths_of_composite_clips == other.paths_of_composite_clips
            && presentation.is_held_by_frame() == other.presentation.is_held_by_frame()
    }
}

impl LayerCompositingInFrame {
    pub(super) fn is_held_by_frame(&self) -> bool {
        self.presentation.is_held_by_frame()
    }

    pub(super) fn rect_in_frame(&self, rect_in_layer_space: IntRect, within: IntRect) -> IntRect {
        rect_in_frame_of_space(rect_in_layer_space, self.space_to_frame, self.composite_clip, within)
    }

    pub(super) fn rect_shown_in_layer_space(
        &self,
        viewport_rect: IntRect,
        composited_filter_read_reach: i32,
    ) -> IntRect {
        rect_shown_in_space(
            self.space_to_frame,
            self.composite_clip,
            viewport_rect,
            composited_filter_read_reach,
        )
    }

    /// The layer composited, in the stack the frame worked out its compositing with.
    pub(super) fn layer_in<'a>(&self, stack: &'a LayerStack) -> Layer<'a> {
        let layer = stack.layer(self.layer_index);
        debug_assert!(layer.identity == self.identity);
        layer
    }
}

/// The tile keys of a layer of the stack of frames, and the geometry they were bound with besides the list of the stack.
struct LayerTileKeysOfFrame {
    geometry: Arc<RasterSpaceGeometrySnapshot>,
    tile_keys: LayerTileKeys,
}

struct TooManyTiles;

/// What a frame paints of its layers: where it composites them, the tiles it shows of each, and the media and composited
/// effects it draws.
pub struct LayerUpdate {
    pub(super) layers: PaintedLayers,
    /// What each composited effect that reads past each of its pixels reads and draws as the frame places it.
    read_reaches_of_composited_effects_in_frame: Vec<IntRect>,
    // Per layer of the stack.
    shown_tiles_by_layer: Vec<Vec<TileShownInFrame>>,
    composited_filter_read_reach_by_layer: Vec<i32>,
    // Per raster space of the stack.
    composite_offsets: Vec<IntPoint>,
    spaces_to_frame: Vec<SpaceToFrame>,
    pub(super) frame_allows_lcd_text: bool,
    /// Whether the window server shows by itself a canvas or video that draws something else than in the latest frame,
    /// or that was no layer of it, which the window server shows only once the frame is presented.
    pub(super) media_shown_by_window_server_changed: bool,
    work_counts: FrameWorkCounts,
}

impl LayerUpdate {
    fn shown_tiles_of_layer(&self, layer_index: LayerIndex) -> &[TileShownInFrame] {
        &self.shown_tiles_by_layer[layer_index.0]
    }

    pub fn shown_by_window_server(&self) -> bool {
        self.layers.shown_by_window_server()
    }

    pub fn window_server_shows_every_layer(&self) -> bool {
        self.layers.window_server_shows_every_layer()
    }

    /// Has the frame hold every layer, as where the window server could not be given what it was to show.
    pub(super) fn hold_every_layer_in_frame(&mut self) {
        for compositing in &mut self.layers.compositing_of_layers {
            compositing.presentation = LayerPresentation::HeldByFrame;
        }
        self.layers.precomposited_effects.clear();
    }

    /// The damage grown over all that a composited effect reads wherever it reaches that, as compositing the effect
    /// reads what is composited below it, which the frame painted before holds only under what it composited above.
    pub fn damage_grown_over_what_composited_effects_read(&self, mut damage: IntRect) -> IntRect {
        for _ in 0..MAXIMUM_PASSES_GROWING_DAMAGE_OVER_WHAT_COMPOSITED_EFFECTS_READ {
            let mut grew = false;
            for &read_reach in &self.read_reaches_of_composited_effects_in_frame {
                if !read_reach.intersected(damage).is_empty() && !damage.contains_rect(read_reach) {
                    damage = damage.united(read_reach);
                    grew = true;
                }
            }
            if !grew {
                return damage;
            }
        }
        self.read_reaches_of_composited_effects_in_frame
            .iter()
            .fold(damage, |damage, &read_reach| damage.united(read_reach))
    }
}

#[derive(Clone)]
struct CachedRasterSpaceGeometry {
    tree_copy_number: u64,
    tree_copy_without_animation_samples: u64,
    geometry: Rc<RasterSpaceGeometry<'static>>,
}

#[derive(Clone)]
struct NameOfLayerForOverlay {
    name: Rc<str>,
    name_without_index_and_raster_space: Rc<str>,
    raster_space: Rc<str>,
    nodes_named: Rc<[NamedVisualContextNode]>,
}

/// Names the nodes of the tree by their indices, as the overlay of layers does, noting each node it names once.
#[derive(Default)]
struct NodeNamesFromIndicesNotingNodes {
    nodes_named: RefCell<Vec<NamedVisualContextNode>>,
}

impl NodeNamesFromIndicesNotingNodes {
    fn note(&self, node: NamedVisualContextNode) {
        let mut nodes_named = self.nodes_named.borrow_mut();
        if !nodes_named.contains(&node) {
            nodes_named.push(node);
        }
    }
}

impl VisualContextNodeNamer for NodeNamesFromIndicesNotingNodes {
    fn name_of_spatial_node(&self, index: SpatialNodeIndex) -> String {
        self.note(NamedVisualContextNode::Spatial(index.0));
        NodeNamesFromIndices.name_of_spatial_node(index)
    }

    fn name_of_effect_node(&self, index: EffectNodeIndex) -> String {
        self.note(NamedVisualContextNode::Effect(index.0));
        NodeNamesFromIndices.name_of_effect_node(index)
    }
}

/// The stack that frames draw with, and what they keep of it from one frame to the next while they draw with the same
/// plan, whose trees hold the same nodes and differ only in their values.
struct StackOfFrames {
    /// The compositor's plan, or none for one layer that replays the whole list, for frames of a plan that shows more
    /// tiles than a frame may. One plan stands for one list, one tree without the samples of the compositor's
    /// animations, one viewport, and the scroll offsets the plan reads.
    layer_plan: Option<LayerPlan>,
    /// The stack of the plan, or of one layer, at the raster scale of the frames.
    stack: Arc<LayerStack>,
    // Keeps the address of the list the frames draw from being taken by another list.
    display_list: Weak<DisplayList>,
    raster_spaces: Option<RasterSpaces>,
    geometry_by_space: Vec<Option<CachedRasterSpaceGeometry>>,
    /// With the copy of the tree without the samples of the compositor's animations it was worked out of, as it reads
    /// no sample.
    what_every_space_of_tree_shares: Option<(u64, Arc<WhatEverySpaceOfTreeShares>)>,
    /// By layer index, the tile keys of the layers as the latest frame drawn with the stack keyed its tiles, painted or not,
    /// or none for a layer no frame has bound yet.
    tile_keys: Vec<Option<LayerTileKeysOfFrame>>,
    took_plan_into_use: bool,
    /// What the layers overlay calls the layers whose names it shows, and the nodes of the tree each name mentions,
    /// worked out by the first frame that shows each.
    names_of_layers_for_overlay: RefCell<HashMap<LayerIndex, NameOfLayerForOverlay>>,
}

impl StackOfFrames {
    /// Keeps the geometries of the spaces of the stack the latest frame drew with where the spaces are at the same
    /// anchors, as the geometry of a space does not depend on the viewport. Every layer starts with no tile keys.
    fn new(
        layer_plan: Option<LayerPlan>,
        stack: Arc<LayerStack>,
        display_list: &Rc<DisplayList>,
        latest: Option<&StackOfFrames>,
    ) -> Self {
        let geometry_by_space = match latest {
            Some(latest)
                if latest
                    .stack
                    .spaces
                    .iter()
                    .map(|space| space.anchor)
                    .eq(stack.spaces.iter().map(|space| space.anchor)) =>
            {
                latest.geometry_by_space.clone()
            }
            _ => (0..stack.spaces.len()).map(|_| None).collect(),
        };
        let layer_count = stack.layers().len();
        Self {
            took_plan_into_use: layer_plan.is_some(),
            layer_plan,
            tile_keys: (0..layer_count).map(|_| None).collect(),
            stack,
            display_list: Rc::downgrade(display_list),
            raster_spaces: None,
            geometry_by_space,
            what_every_space_of_tree_shares: None,
            names_of_layers_for_overlay: RefCell::default(),
        }
    }

    fn painted_layers_without_tile_keys(&self) -> impl Iterator<Item = LayerIndex> {
        self.stack
            .layers()
            .zip(&self.tile_keys)
            .enumerate()
            .filter_map(|(index, (layer, keys))| {
                (matches!(layer.content, LayerContent::Painted(_)) && keys.is_none()).then_some(LayerIndex(index))
            })
    }

    /// Per raster space, its geometry under the tree and the scroll offsets of the frame.
    fn geometries_of_spaces(
        &mut self,
        tree: &Arc<VisualContextTree>,
        scroll_offsets: &[FloatPoint],
    ) -> Vec<Rc<RasterSpaceGeometry<'static>>> {
        let stack = &self.stack;
        let mut geometries = Vec::with_capacity(stack.spaces.len());
        for (space_index, cached_geometry) in self.geometry_by_space.iter_mut().enumerate() {
            let raster_space_index = RasterSpaceIndex(space_index);
            // A space that holds nothing moving within it reads neither the animation samples nor the offsets of
            // anchors the plan composites separately.
            let nodes_whose_scroll_offset_geometry_readers_read = self
                .layer_plan
                .as_ref()
                .filter(|_| !stack.space_holds_content_that_moves_within_it(raster_space_index))
                .map(|layer_plan| &*layer_plan.nodes_whose_scroll_offset_plan_reads);
            let offsets_in_space = || raster_scroll_offsets(&stack.spaces, raster_space_index, scroll_offsets);
            let mut compared_offsets = None;
            if let Some(cached) = cached_geometry
                && (cached.tree_copy_number == tree.copy.number()
                    || (nodes_whose_scroll_offset_geometry_readers_read.is_some()
                        && cached.tree_copy_without_animation_samples == tree.copy_without_animation_samples()))
                && match nodes_whose_scroll_offset_geometry_readers_read {
                    Some(nodes) => {
                        let offset_of_node =
                            |offsets: &[FloatPoint], node: u32| offsets.get(node as usize).copied().unwrap_or_default();
                        nodes.iter().all(|&node| {
                            offset_of_node(cached.geometry.raster_scroll_offsets(), node)
                                == offset_of_node(scroll_offsets, node)
                        })
                    }
                    None => {
                        cached.geometry.raster_scroll_offsets() == compared_offsets.insert(offsets_in_space()).as_ref()
                    }
                }
            {
                cached.geometry.world.read_tree(tree);
                geometries.push(cached.geometry.clone());
                continue;
            }
            let raster_spaces = self
                .raster_spaces
                .get_or_insert_with(|| RasterSpaces::of_spaces(tree, stack.spaces.clone()));
            let tree_copy_without_animation_samples = tree.copy_without_animation_samples();
            let what_every_space_of_tree_shares = match &self.what_every_space_of_tree_shares {
                Some((tree_copy, shares)) if *tree_copy == tree_copy_without_animation_samples => shares,
                _ => {
                    &self
                        .what_every_space_of_tree_shares
                        .insert((
                            tree_copy_without_animation_samples,
                            WhatEverySpaceOfTreeShares::of(tree),
                        ))
                        .1
                }
            };
            let raster_scroll_offsets = compared_offsets.unwrap_or_else(offsets_in_space);
            let world = Rc::new(WorldTransformsWorkedOutAsRead::new(
                tree.clone(),
                raster_scroll_offsets.clone(),
                Some(FloatMatrix4x4::identity()),
                stack.spaces[space_index].raster_root(),
                EntriesWorkedOutAsRead::default(),
            ));
            let geometry = Rc::new(RasterSpaceGeometry::with_world(
                raster_spaces,
                raster_space_index,
                raster_scroll_offsets,
                world,
                what_every_space_of_tree_shares,
            ));
            *cached_geometry = Some(CachedRasterSpaceGeometry {
                tree_copy_number: tree.copy.number(),
                tree_copy_without_animation_samples: tree.copy_without_animation_samples(),
                geometry: geometry.clone(),
            });
            geometries.push(geometry);
        }
        geometries
    }
}

/// What of a list and a tree keeps the tiles of a stack of one layer from replaying only the records that reach them,
/// worked out once for both.
struct LayeringObstaclesOfListAndTree {
    // Keeps the address of the list from being taken by another list.
    display_list: Weak<DisplayList>,
    tree_copy_number: u64,
    obstacles: LayeringObstacles,
}

/// What a frame does with its layers. Those of the latest frame that was painted, or that showed nothing new, are what a
/// snapshot of the frame on screen and what the window server shows above it are composited with until another frame is
/// painted.
pub struct PaintedLayers {
    /// The stack the frame draws with.
    pub(super) stack: Arc<LayerStack>,
    /// From the base layer up, the layers that can hold something, and where the frame composites each.
    pub(super) compositing_of_layers: Vec<LayerCompositingInFrame>,
    /// The effects the frame precomposites and shows something of, bottom to top.
    pub(super) precomposited_effects: Vec<PrecompositedEffect>,
    pub(super) window_server_placements_of_media: WindowServerPlacementsOfMedia,
    pub(super) window_server_placements_of_effects: WindowServerPlacementsOfEffects,
    /// The capabilities used to choose presentation, or why the window server shows no layers.
    window_server_compositing: Result<WindowServerCompositing, WhyMediaIsReplayed>,
    /// From the pixels of the raster, which the layers are composited in, to those of the frame, where the frame shows
    /// the raster through a transform.
    pub(super) raster_to_frame: Option<AffineTransform>,
    content_hash_by_composited_node: HashMap<CompositingIdentity, ContentHash>,
    media_replayed_by_identity: HashMap<LayerIdentity, MediaRecordsReplayedInFrame>,
}

impl PaintedLayers {
    /// Whether the window server shows layers of the frame, by themselves or inside precomposited effects.
    pub fn shown_by_window_server(&self) -> bool {
        self.compositing_of_layers
            .iter()
            .any(|compositing| !compositing.is_held_by_frame())
    }

    /// Whether the window server shows every layer of the frame that can show in the viewport, so that the frame draws
    /// none and needs no store. It shows the base layer only where it shows every such layer above it.
    pub fn window_server_shows_every_layer(&self) -> bool {
        self.compositing_of_layers
            .first()
            .is_some_and(|base_layer_compositing| !base_layer_compositing.is_held_by_frame())
    }
}

/// The layers of the frames of a context, their tiles, and what of them the window server shows.
#[derive(Default)]
pub struct ContextLayers {
    /// The stack frames draw with and the geometry and keys they keep from earlier frames.
    live_stack: Option<StackOfFrames>,
    /// The next stack, held while its first frame waits for the tile keying job.
    pending_stack: Option<StackOfFrames>,
    layering_obstacles_of_one_layer_frames: Option<LayeringObstaclesOfListAndTree>,
    pub(super) tiles: LayerTiles,
    pub(super) surfaces_of_precomposited_effects: SurfacesOfPrecompositedEffects,
    pub(super) window_server: WindowServerLayers,
    /// The plan whose frames at a raster scale show more tiles than a frame may, which frames at that scale draw as one
    /// layer until another plan comes. The address of its stack is kept from being taken by the stack of another plan.
    plan_showing_too_many_tiles: Option<(ArcWeak<LayerStack>, i32)>,
}

impl ContextLayers {
    fn defer_stack(&mut self, live_stack: Option<StackOfFrames>) {
        self.pending_stack = std::mem::replace(&mut self.live_stack, live_stack);
    }

    pub(super) fn make_pending_stack_live(&mut self) {
        self.live_stack = self.pending_stack.take();
    }

    pub(super) fn discard_pending_stack(&mut self) {
        self.pending_stack = None;
    }

    pub(super) fn live_layer_plan(
        &self,
        painted: &super::PaintedFrame,
        raster_scale: i32,
    ) -> Result<Option<LayerPlan>, &'static str> {
        let live_stack = self.live_stack.as_ref().ok_or("stack")?;
        if !Arc::ptr_eq(&live_stack.stack, &painted.layers.stack)
            || !std::ptr::eq(live_stack.display_list.as_ptr(), Rc::as_ptr(&painted.display_list))
        {
            return Err("stack");
        }
        if live_stack.stack.raster_scale != raster_scale {
            return Err("raster");
        }
        Ok(live_stack.layer_plan.clone())
    }

    pub fn spare_tile_eviction_timer_fired(&mut self, env: &PresentingEnvironment<'_>) {
        self.tiles.evict_spare_tiles(env);
    }

    /// Whether frames at `raster_scale` draw `layer_plan` as one layer, as a frame drawn with it at that scale showed
    /// more tiles than a frame may.
    fn plan_shows_too_many_tiles(&self, layer_plan: &LayerPlan, raster_scale: i32) -> bool {
        self.plan_showing_too_many_tiles.as_ref().is_some_and(|(stack, scale)| {
            *scale == raster_scale && std::ptr::eq(stack.as_ptr(), Arc::as_ptr(&layer_plan.stack))
        })
    }

    /// Has later frames draw the plan of the stack the frame took as one layer, as the frame showed more tiles than a
    /// frame may.
    fn draw_plan_of_frames_as_one_layer(&mut self) {
        let live_stack = self
            .live_stack
            .as_ref()
            .expect("only a frame drawn with a plan has a budget of tiles");
        let layer_plan = live_stack
            .layer_plan
            .as_ref()
            .expect("only a frame drawn with a plan has a budget of tiles");
        self.plan_showing_too_many_tiles = Some((Arc::downgrade(&layer_plan.stack), live_stack.stack.raster_scale));
    }

    /// The stack of one layer that replays the whole list within the viewport of a plan that shows more tiles than a
    /// frame may, with what of the list and the tree keeps its tiles from replaying only the records that reach them,
    /// as a plan of one layer has.
    fn one_layer_stack_of_frame(
        &mut self,
        display_list: &Rc<DisplayList>,
        tree: &VisualContextTree,
        viewport_rect: IntRect,
    ) -> LayerStack {
        let obstacles = match &self.layering_obstacles_of_one_layer_frames {
            Some(of_list_and_tree)
                if of_list_and_tree.tree_copy_number == tree.copy.number()
                    && std::ptr::eq(of_list_and_tree.display_list.as_ptr(), Rc::as_ptr(display_list)) =>
            {
                of_list_and_tree.obstacles
            }
            _ => {
                let obstacles = LayeringObstacles::of(tree);
                self.layering_obstacles_of_one_layer_frames = Some(LayeringObstaclesOfListAndTree {
                    display_list: Rc::downgrade(display_list),
                    tree_copy_number: tree.copy.number(),
                    obstacles,
                });
                obstacles
            }
        };
        LayerStack::one_layer_replaying_whole_list(
            viewport_rect,
            display_list.storage().run_count(),
            Some(WhyListIsOneLayer::PlanShowsTooManyTiles),
            obstacles,
        )
    }

    /// Takes the stack a frame draws with: the compositor's plan, or for a plan that shows more tiles than a frame may,
    /// one layer that replays the whole list. Keeps what frames kept of the stack where the frame before drew with the
    /// same plan, or with the same one layer of the same list, and answers whether the frame took another stack.
    fn take_stack_of_frame(
        &mut self,
        layer_plan: Option<&LayerPlan>,
        display_list: &Rc<DisplayList>,
        one_layer: impl FnOnce(&mut Self) -> LayerStack,
        raster_scale: i32,
        displaced_live_stack: Option<&mut Option<StackOfFrames>>,
    ) -> bool {
        if let Some(layer_plan) = layer_plan
            && self.live_stack.as_ref().is_some_and(|latest| {
                latest.stack.raster_scale == raster_scale
                    && latest
                        .layer_plan
                        .as_ref()
                        .is_some_and(|latest_plan| Arc::ptr_eq(&latest_plan.stack, &layer_plan.stack))
            })
        {
            return false;
        }
        let stack = match layer_plan {
            Some(layer_plan) if raster_scale == 1 => layer_plan.stack.clone(),
            Some(layer_plan) => Arc::new(layer_plan.stack.at_raster_scale(raster_scale)),
            None => {
                let one_layer = one_layer(self);
                let latest_drew_same_one_layer = self.live_stack.as_ref().is_some_and(|latest| {
                    latest.layer_plan.is_none()
                        && std::ptr::eq(latest.display_list.as_ptr(), Rc::as_ptr(display_list))
                        && *latest.stack == one_layer
                });
                if latest_drew_same_one_layer {
                    return false;
                }
                Arc::new(one_layer)
            }
        };
        // Each stack checks its geometry against the frame and replaces its own cache entry if needed.
        // The worker gets immutable snapshots and builds its own transform cache.
        let next = StackOfFrames::new(layer_plan.cloned(), stack, display_list, self.live_stack.as_ref());
        let latest = self.live_stack.replace(next);
        if let Some(displaced_live_stack) = displaced_live_stack {
            *displaced_live_stack = latest;
        }
        true
    }

    pub fn tile_raster_scratch_surface_release_timer_fired(&mut self) {
        self.tiles.release_raster_scratch_surface();
    }
}

/// How a space whose rasters a frame composites through `space_to_frame` shows in the frame, where the frame maps the
/// raster of the page to its pixels through `raster_to_frame`.
fn space_to_frame_through(raster_to_frame: AffineTransform, space_to_frame: SpaceToFrame) -> SpaceToFrame {
    match space_to_frame {
        SpaceToFrame::Offset(offset) => {
            SpaceToFrame::Transform(raster_to_frame.translated(offset.x as f32, offset.y as f32))
        }
        SpaceToFrame::Transform(transform) => SpaceToFrame::Transform(multiply_affine(raster_to_frame, transform)),
        SpaceToFrame::Projective(matrix) => {
            SpaceToFrame::Projective(affine_to_matrix(raster_to_frame).multiplied(matrix))
        }
    }
}

/// The state with which what is drawn goes from the pixels of the raster to those of the frame, through
/// `raster_to_frame`, a scale and a translation, where the frame has one. Also answers `damage_rect` of the frame in
/// the pixels of the raster, and how tiles are sampled there.
fn raster_composite_state(
    state: TargetState,
    raster_to_frame: Option<AffineTransform>,
    damage_rect: IntRect,
) -> (TargetState, IntRect, SurfaceSampling) {
    match raster_to_frame {
        Some(transform) => {
            debug_assert!(transform.b() == 0.0 && transform.c() == 0.0);
            let state = state.transformed(
                FloatSize {
                    width: transform.a(),
                    height: transform.d(),
                },
                FloatPoint {
                    x: transform.e(),
                    y: transform.f(),
                },
            );
            (
                state,
                SpaceToFrame::Transform(transform).rect_in_space(damage_rect),
                if transform.is_whole_pixel_translation() {
                    SurfaceSampling::Nearest
                } else {
                    SurfaceSampling::Linear
                },
            )
        }
        None => (state, damage_rect, SurfaceSampling::Nearest),
    }
}

fn rect_shown_in_space(
    space_to_frame: SpaceToFrame,
    composite_clip: Option<IntRect>,
    viewport_rect: IntRect,
    composited_filter_read_reach: i32,
) -> IntRect {
    let shown_in_viewport = match composite_clip {
        Some(clip) => viewport_rect.intersected(clip),
        None => viewport_rect,
    };
    inflated(
        space_to_frame.rect_in_space(shown_in_viewport),
        composited_filter_read_reach,
    )
}

fn rect_in_frame_of_space(
    rect_in_space: IntRect,
    space_to_frame: SpaceToFrame,
    composite_clip: Option<IntRect>,
    within: IntRect,
) -> IntRect {
    let rect_in_frame = space_to_frame.rect_in_frame(rect_in_space).intersected(within);
    composite_clip.map_or(rect_in_frame, |composite_clip| {
        rect_in_frame.intersected(composite_clip)
    })
}

/// Where the viewport's space of the stack reaches: the viewport the stack was made within, or more for a stack of one
/// layer that a frame scales or moves.
fn extent_of_viewport_space(stack: &LayerStack) -> IntRect {
    stack.spaces[RasterSpaceIndex::VIEWPORT.0].extent
}

fn rect_of_kept_tiles(
    raster_space_index: RasterSpaceIndex,
    rect_shown: IntRect,
    viewport_rect: IntRect,
    rect_of_raster_shown: IntRect,
    composited_filter_read_reach: i32,
) -> IntRect {
    if raster_space_index == RasterSpaceIndex::VIEWPORT {
        return inflated(rect_of_raster_shown, composited_filter_read_reach);
    }
    if rect_shown.is_empty() {
        return IntRect::default();
    }
    let (margin_x_kept_for_scrolling_back, margin_y_kept_for_scrolling_back) =
        (viewport_rect.width / 2, viewport_rect.height / 2);
    rect_shown.inflated_edges(
        margin_y_kept_for_scrolling_back,
        margin_x_kept_for_scrolling_back,
        margin_y_kept_for_scrolling_back,
        margin_x_kept_for_scrolling_back,
    )
}

fn composited_filter_read_reach_by_layer(
    stack: &LayerStack,
    tree: &VisualContextTree,
    geometries: &[Rc<RasterSpaceGeometry<'static>>],
) -> Vec<i32> {
    stack.summed_read_reach_of_composited_filters_by_layer(|node_index, effect| {
        let effect_node = &tree.effect_nodes[effect.0 as usize];
        spreading_filter_of(effect_node).map_or(0, |filter| {
            composited_filter_read_reach_in_device_pixels(
                filter,
                &geometries[stack.group(node_index).placement.raster_space_index.0]
                    .world
                    .draw_matrix(effect_node.spatial),
            )
        })
    })
}

/// How many cells a rect of the size of `viewport_rect` can touch.
fn cells_one_layer_shows_at_most(viewport_rect: IntRect) -> u64 {
    let most_cells_along = |length: i32, tile_length: i32| (length.max(1) as u64 - 1).div_ceil(tile_length as u64) + 1;
    most_cells_along(viewport_rect.width, TILE_WIDTH_IN_DEVICE_PIXELS)
        * most_cells_along(viewport_rect.height, TILE_HEIGHT_IN_DEVICE_PIXELS)
}

/// The tiles a frame drawn with a plan shows so far, which it counts as it keys them, against how many it may show.
struct TileBudgetOfFrame {
    most_tiles: u64,
    most_tile_pixels: u64,
    tiles: u64,
    tile_pixels: u64,
}

impl TileBudgetOfFrame {
    fn within(viewport_rect: IntRect) -> Self {
        let cells = cells_one_layer_shows_at_most(viewport_rect);
        let cell_pixels = TILE_WIDTH_IN_DEVICE_PIXELS as u64 * TILE_HEIGHT_IN_DEVICE_PIXELS as u64;
        Self {
            most_tiles: MAXIMUM_TILES_A_PLAN_SHOWS_PER_CELL_ONE_LAYER_SHOWS * cells,
            most_tile_pixels: MAXIMUM_LAYERS_OF_TILES_A_PLAN_SHOWS * cells * cell_pixels,
            tiles: 0,
            tile_pixels: 0,
        }
    }

    /// Counts a tile that shows `part_of_cell_needed`, and answers whether the frame still shows no more than it may.
    fn takes_tile(&mut self, part_of_cell_needed: IntRect, coverage: TileCoverage) -> bool {
        self.tiles += 1;
        self.tile_pixels += match coverage {
            TileCoverage::OneColor(_) => {
                part_of_cell_needed.width.max(0) as u64 * part_of_cell_needed.height.max(0) as u64
            }
            TileCoverage::Opaque | TileCoverage::Unknown => {
                TILE_WIDTH_IN_DEVICE_PIXELS as u64 * TILE_HEIGHT_IN_DEVICE_PIXELS as u64
            }
        };
        self.tiles <= self.most_tiles && self.tile_pixels <= self.most_tile_pixels
    }
}

fn rect_is_covered_by_union_of(rect: IntRect, covering_rects: &[IntRect]) -> bool {
    if covering_rects.iter().any(|cover| cover.contains_rect(rect)) {
        return true;
    }
    if covering_rects.iter().all(|cover| cover.intersected(rect).is_empty()) {
        return false;
    }
    let mut uncovered_parts = vec![rect];
    for &cover in covering_rects {
        if cover.intersected(rect).is_empty() {
            continue;
        }
        uncovered_parts = uncovered_parts
            .into_iter()
            .flat_map(|part| {
                let overlap = part.intersected(cover);
                if overlap.is_empty() {
                    return vec![part];
                }
                let above_overlap = IntRect::new(part.x, part.y, part.width, overlap.y - part.y);
                let below_overlap =
                    IntRect::new(part.x, overlap.bottom(), part.width, part.bottom() - overlap.bottom());
                let left_of_overlap = IntRect::new(part.x, overlap.y, overlap.x - part.x, overlap.height);
                let right_of_overlap = IntRect::new(
                    overlap.right(),
                    overlap.y,
                    part.right() - overlap.right(),
                    overlap.height,
                );
                [above_overlap, below_overlap, left_of_overlap, right_of_overlap]
                    .into_iter()
                    .filter(|piece| !piece.is_empty())
                    .collect()
            })
            .collect();
        if uncovered_parts.is_empty() {
            return true;
        }
        if uncovered_parts.len() > MAXIMUM_UNCOVERED_PARTS_OF_TILE {
            return false;
        }
    }
    uncovered_parts.is_empty()
}

// A tile below is tested against what at most `MAXIMUM_COMPOSITED_EFFECT_READS_TESTED_ONE_BY_ONE` composited effects
// read, one by one. Past that, it is tested against the bounds of all they read, which hides fewer tiles.
fn composited_effect_reads_tiles_are_tested_against(read_reaches_in_frame: &[IntRect]) -> Cow<'_, [IntRect]> {
    if read_reaches_in_frame.len() <= MAXIMUM_COMPOSITED_EFFECT_READS_TESTED_ONE_BY_ONE {
        return Cow::Borrowed(read_reaches_in_frame);
    }
    Cow::Owned(vec![
        read_reaches_in_frame
            .iter()
            .fold(IntRect::default(), |bounds, &read_reach| bounds.united(read_reach)),
    ])
}

// A backdrop filter that reads past its tile by an unknown reach reads its layer's tiles wherever they are, so none of
// them may be hidden.
fn hide_tiles_covered_by_opaque_tiles_above(
    stack: &LayerStack,
    shown_tiles_by_layer: &mut [Vec<TileShownInFrame>],
    compositing_of_layers: &[LayerCompositingInFrame],
    read_reaches_of_composited_effects_in_frame: &[IntRect],
    viewport_rect: IntRect,
    is_hidden_from_view: impl Fn(&LayerIdentity) -> bool,
) -> usize {
    let composited_effect_reads_tested_against_tiles =
        composited_effect_reads_tiles_are_tested_against(read_reaches_of_composited_effects_in_frame);
    let mut opaque_rects_in_frame_above: Vec<IntRect> = Vec::new();
    let mut hidden_tile_count = 0;
    for compositing in compositing_of_layers.iter().rev() {
        if opaque_rects_in_frame_above.len() > MAXIMUM_OPAQUE_RECTS_HIDING_TILES_BELOW {
            break;
        }
        let layer_index = compositing.layer_index;
        let layer = &stack.layer(layer_index);
        if !matches!(layer.content, LayerContent::Painted(_)) {
            continue;
        }
        let shown = &mut shown_tiles_by_layer[layer_index.0];
        let every_backdrop_read_reach_is_known = shown.iter().all(|tile| tile.raster_margin_in_device_pixels.is_some());
        if !opaque_rects_in_frame_above.is_empty() && every_backdrop_read_reach_is_known {
            let tile_count_before = shown.len();
            shown.retain(|tile| {
                let needed_rect_in_frame = compositing.rect_in_frame(tile.part_of_cell_needed, viewport_rect);
                let is_read_by_composited_effect = composited_effect_reads_tested_against_tiles
                    .iter()
                    .any(|read_reach| !read_reach.intersected(needed_rect_in_frame).is_empty());
                needed_rect_in_frame.is_empty()
                    || is_read_by_composited_effect
                    || !rect_is_covered_by_union_of(needed_rect_in_frame, &opaque_rects_in_frame_above)
            });
            hidden_tile_count += tile_count_before - shown.len();
        }
        // A layer the window server shows is above every layer the frame holds, so it covers the layers below it
        // whichever of the two composites it.
        let is_inside_composited_effects = stack.layer_is_inside_composited_effects(layer_index);
        let covers_layers_below = !is_inside_composited_effects
            && compositing.rounded_composite_clips.is_empty()
            && compositing.paths_of_composite_clips.is_empty()
            && matches!(compositing.space_to_frame, SpaceToFrame::Offset(_))
            && !is_hidden_from_view(&compositing.identity);
        if covers_layers_below {
            let opaque_rects_in_frame = shown
                .iter()
                .filter(|tile| tile.is_opaque_where_frame_shows_it)
                .map(|tile| (compositing.rect_in_frame(tile.part_of_cell_needed, viewport_rect), ()));
            opaque_rects_in_frame_above.extend(
                joined_rects_of_grid_given_row_by_row(opaque_rects_in_frame)
                    .into_iter()
                    .map(|(rect, _)| rect),
            );
        }
    }
    hidden_tile_count
}

fn layer_allows_lcd_text(stack: &LayerStack, layer_index: LayerIndex, frame_allows_lcd_text: bool) -> bool {
    frame_allows_lcd_text && layer_index == stack.base_layer && !stack.layer_is_inside_composited_effects(layer_index)
}

fn clear_color_of_layer(stack: &LayerStack, layer_index: LayerIndex, surface_clear_color: Color) -> Color {
    if layer_index == stack.base_layer {
        surface_clear_color
    } else {
        Color::TRANSPARENT
    }
}

/// Where a frame that composites the layers it holds as the frame before did, except through other transforms of
/// spaces whose anchors the compositor animates, needs painting: where those layers were in the frame before, as the
/// tiles that frame held of them and their reach tell, and where they are now. None for a frame that composites
/// anything else it holds differently.
fn damage_of_layers_moved_by_animated_transforms(
    compositing_of_latest_frame: &[LayerCompositingInFrame],
    bounds_of_tiles_held_by: impl Fn(&LayerIdentity) -> IntRect,
    layer_update: &LayerUpdate,
    viewport_rect: IntRect,
) -> Option<IntRect> {
    if compositing_of_latest_frame.len() != layer_update.layers.compositing_of_layers.len() {
        return None;
    }
    let mut damage = IntRect::default();
    for (latest, current) in compositing_of_latest_frame
        .iter()
        .zip(&layer_update.layers.compositing_of_layers)
    {
        if latest == current {
            continue;
        }
        // The window server moves and clips a layer it shows, by itself or inside a precomposited effect, which changes
        // nothing of what the frame holds.
        let window_server_shows_layer_in_both_frames =
            latest.identity == current.identity && !latest.is_held_by_frame() && !current.is_held_by_frame();
        if window_server_shows_layer_in_both_frames {
            continue;
        }
        let moved_by_animated_transform = !matches!(latest.space_to_frame, SpaceToFrame::Offset(_))
            && !matches!(current.space_to_frame, SpaceToFrame::Offset(_))
            && LayerCompositingInFrame {
                space_to_frame: current.space_to_frame,
                ..latest.clone()
            } == *current;
        if !moved_by_animated_transform {
            return None;
        }
        let composited_filter_read_reach = layer_update.composited_filter_read_reach_by_layer[current.layer_index.0];
        let reach_in_layer_space = layer_update.layers.stack.layer(current.layer_index).reach;
        // A new list can shrink the reach of the layer, and the frame before showed every tile it held of the layer.
        let held_in_latest_frame = bounds_of_tiles_held_by(&latest.identity);
        damage = damage
            .united(latest.rect_in_frame(
                inflated(
                    reach_in_layer_space.united(held_in_latest_frame),
                    composited_filter_read_reach,
                ),
                viewport_rect,
            ))
            .united(current.rect_in_frame(
                inflated(reach_in_layer_space, composited_filter_read_reach),
                viewport_rect,
            ));
    }
    Some(damage)
}

struct CompositedEffectsOfFrame {
    stale_rect: IntRect,
    read_reaches_in_frame: Vec<IntRect>,
    content_hash_by_composited_node: HashMap<CompositingIdentity, ContentHash>,
}

#[allow(clippy::too_many_arguments)]
fn composited_effects_of_frame(
    stack: &LayerStack,
    tree: &VisualContextTree,
    geometries: &[Rc<RasterSpaceGeometry<'static>>],
    tile_keying_by_raster_space: &[TileKeyingOfRasterSpace<'_>],
    composite_offsets: &[IntPoint],
    spaces_to_frame: &[SpaceToFrame],
    viewport_rect: IntRect,
    content_hash_by_composited_node_of_painted_frame: Option<&HashMap<CompositingIdentity, ContentHash>>,
) -> CompositedEffectsOfFrame {
    let mut effects = CompositedEffectsOfFrame {
        stale_rect: IntRect::default(),
        read_reaches_in_frame: Vec::new(),
        content_hash_by_composited_node: HashMap::new(),
    };
    for composited in stack.groups() {
        let node = composited;
        let space_to_frame = spaces_to_frame[node.placement.raster_space_index.0];
        let composite_clip = stack.composite_clip_of_node_in_viewport(node.placement, composite_offsets);
        let rect_in_frame_of_reach = |reach: Reach<IntRect>, rect_if_anywhere: IntRect| match reach {
            Reach::Within(rect) => rect_in_frame_of_space(rect, space_to_frame, composite_clip, viewport_rect),
            Reach::Nothing => IntRect::default(),
            Reach::Anywhere => rect_if_anywhere,
        };
        let viewport_rect_within_composite_clip = composite_clip.map_or(viewport_rect, |composite_clip| {
            viewport_rect.intersected(composite_clip)
        });
        let node_reach_in_frame = rect_in_frame_of_reach(node.reach, viewport_rect_within_composite_clip);
        let content_hash = tile_keying_by_raster_space[node.placement.raster_space_index.0]
            .content_hash_of_composited_effect(composited.effect);
        if content_hash_by_composited_node_of_painted_frame
            .and_then(|content_hashes| content_hashes.get(&node.identity))
            != Some(&content_hash)
        {
            effects.stale_rect = effects.stale_rect.united(node_reach_in_frame);
        }
        effects
            .content_hash_by_composited_node
            .insert(node.identity, content_hash);
        if composited.filter_spreads_what_it_composites {
            effects.read_reaches_in_frame.push(node_reach_in_frame);
        } else if composited.reads_what_is_composited_below_it {
            let backdrop_read_reach = backdrop_filter_read_reach(
                tree,
                &geometries[node.placement.raster_space_index.0],
                composited.effect,
            );
            effects
                .read_reaches_in_frame
                .push(rect_in_frame_of_reach(backdrop_read_reach, node_reach_in_frame));
        }
    }
    effects
}

/// Which layers above the base layer a pass over the layers of a frame composites.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LayersToComposite {
    HeldByFrame,
    /// By itself or inside a precomposited effect, as a snapshot of the frame on screen composites them.
    ShownByWindowServer,
    /// Inside the group, as precompositing the effect composites them.
    InsidePrecompositedEffect(GroupIndex),
}

impl LayersToComposite {
    fn includes(self, compositing: &LayerCompositingInFrame) -> bool {
        match self {
            LayersToComposite::HeldByFrame => compositing.is_held_by_frame(),
            LayersToComposite::ShownByWindowServer => !compositing.is_held_by_frame(),
            LayersToComposite::InsidePrecompositedEffect(group_index) => {
                compositing.presentation == LayerPresentation::InPrecompositedEffect(group_index)
            }
        }
    }
}

pub(super) enum CompositionStep<Composited> {
    EnterGroup(GroupIndex),
    LeaveGroup,
    Composite(Composited),
}

/// Visit the selected leaves and precomposited surfaces in tree order. An empty subtree must not enter an
/// effect, since entering a backdrop filter can draw even when none of its children are shown.
pub(super) fn visit_compositing_tree<T>(
    stack: &LayerStack,
    root: Option<GroupIndex>,
    select: impl Fn(CompositeChild) -> Option<T>,
    mut visit: impl FnMut(CompositionStep<T>),
) {
    fn visit_child<T>(
        stack: &LayerStack,
        child: CompositeChild,
        visible: &[bool],
        select: &impl Fn(CompositeChild) -> Option<T>,
        visit: &mut impl FnMut(CompositionStep<T>),
    ) {
        if let Some(item) = select(child) {
            visit(CompositionStep::Composite(item));
        } else if let CompositeChild::Group(group) = child
            && visible[group.0]
        {
            visit(CompositionStep::EnterGroup(group));
            for inner in stack.children(Some(group)) {
                visit_child(stack, inner, visible, select, visit);
            }
            visit(CompositionStep::LeaveGroup);
        }
    }
    let mut visible = vec![false; stack.groups().len() + 1];
    for group in stack.groups().rev() {
        visible[group.group_index.0] = stack
            .children(Some(group.group_index))
            .any(|child| select(child).is_some() || matches!(child, CompositeChild::Group(inner) if visible[inner.0]));
    }
    if let Some(group) = root {
        visit_child(stack, CompositeChild::Group(group), &visible, &select, &mut visit);
    } else {
        for child in stack.children(None) {
            visit_child(stack, child, &visible, &select, &mut visit);
        }
    }
}

/// Where the steps that start at `start` stop compositing layers of planes of 3D rendering contexts and the effects of
/// the elements of planes around them, which the frame composites in the order of a depth sort, or none where the step
/// at `start` composites neither. Those effects are composited in the spaces of planes.
fn end_of_steps_of_planes(
    stack: &LayerStack,
    steps: &[CompositionStep<&LayerCompositingInFrame>],
    start: usize,
) -> Option<usize> {
    let is_of_a_plane = |step: &CompositionStep<&LayerCompositingInFrame>| {
        let space = match step {
            CompositionStep::EnterGroup(group) => stack.group(*group).placement.raster_space_index,
            CompositionStep::Composite(compositing) => stack.space_of_layer(compositing.layer_index),
            CompositionStep::LeaveGroup => return false,
        };
        stack.spaces[space.0].is_of_a_plane()
    };
    if !is_of_a_plane(&steps[start]) {
        return None;
    }
    let mut groups_entered = 0;
    let mut end = start;
    while let Some(step) = steps.get(end) {
        match step {
            CompositionStep::LeaveGroup if groups_entered == 0 => break,
            CompositionStep::LeaveGroup => groups_entered -= 1,
            _ if groups_entered == 0 && !is_of_a_plane(step) => break,
            CompositionStep::EnterGroup(_) => groups_entered += 1,
            CompositionStep::Composite(_) => {}
        }
        end += 1;
    }
    Some(end)
}

impl ContextPresenting {
    /// Works out the layers of the frame within `viewport_rect` of its own pixels: those of the plan, or for a plan that
    /// shows more tiles than a frame may, one layer that replays the whole list.
    ///
    /// Keys the tiles the frame shows of each layer, and answers too the rect of the viewport that the tiles to raster
    /// again, the tiles that go, and the media replayed anew cover. A pooled tile holds current pixels for as long as
    /// its content hash is what a frame shows, as the hash covers all that its pixels depend on. What a frame is made
    /// to repaint leaves the tiles as they are: it is either drawn over the layers by the compositor, as its scroll
    /// bars are, or told by the content hashes of the tiles that hold it, as a caret's blink is.
    pub(super) fn layer_update_for(
        &mut self,
        env: &PresentingEnvironment<'_>,
        frame: &FrameToPaint<'_>,
        viewport_rect: IntRect,
        live_content: &LiveContent,
        frame_allows_lcd_text: bool,
        tile_keying_attempt: &mut TileKeyingAttempt<'_>,
    ) -> Option<(LayerUpdate, IntRect)> {
        let mut displaced_live_stack = None;
        if !matches!(tile_keying_attempt, TileKeyingAttempt::LiveStack) {
            let tree = &frame.frame_inputs.visual_context_tree;
            let layer_plan = frame
                .frame_inputs
                .layer_plan
                .held()
                .expect("a frame that does not draw with the live stack has a plan");
            let raster_scale = frame.frame_inputs.raster_scale;
            let plan_shows_too_many_tiles = self.layers.plan_shows_too_many_tiles(layer_plan, raster_scale);
            let one_layer = |layers: &mut ContextLayers| {
                layers
                    .one_layer_stack_of_frame(frame.display_list, tree, layer_plan.inputs.viewport_rect())
                    .at_raster_scale(raster_scale)
            };
            self.layers.take_stack_of_frame(
                (!plan_shows_too_many_tiles).then_some(layer_plan),
                frame.display_list,
                one_layer,
                raster_scale,
                matches!(tile_keying_attempt, TileKeyingAttempt::MaySubmit(_)).then_some(&mut displaced_live_stack),
            );
        }
        let (mut layer_update, stale_rect) = match self.layer_update_of_stack(
            env,
            frame,
            viewport_rect,
            live_content,
            frame_allows_lcd_text,
            tile_keying_attempt,
        ) {
            Ok(Some(update)) => update,
            Ok(None) => {
                self.layers.defer_stack(displaced_live_stack);
                return None;
            }
            Err(TooManyTiles) if matches!(tile_keying_attempt, TileKeyingAttempt::LiveStack) => return None,
            Err(TooManyTiles) => {
                // Frames draw the plan as one layer from now on. The budget does not hold a frame of one layer.
                self.layers.draw_plan_of_frames_as_one_layer();
                *tile_keying_attempt = TileKeyingAttempt::Synchronous;
                return self.layer_update_for(
                    env,
                    frame,
                    viewport_rect,
                    live_content,
                    frame_allows_lcd_text,
                    tile_keying_attempt,
                );
            }
        };
        layer_update.work_counts.took_plan_into_use =
            std::mem::take(&mut self.layers.live_stack.as_mut().unwrap().took_plan_into_use);
        Some((layer_update, stale_rect))
    }

    /// Where a frame that composites its layers as the last painted one did, except through other transforms of spaces
    /// whose anchors the compositor animates, needs painting: where those layers were and are. None for a frame that
    /// composites anything else differently.
    pub(super) fn damage_of_layers_moved_by_animated_transforms(
        &self,
        layer_update: &LayerUpdate,
        viewport_rect: IntRect,
    ) -> Option<IntRect> {
        damage_of_layers_moved_by_animated_transforms(
            &self.painted_frame.as_ref()?.layers.compositing_of_layers,
            |identity| self.layers.tiles.bounds_held_by(identity),
            layer_update,
            viewport_rect,
        )
    }

    fn layer_update_of_stack(
        &mut self,
        env: &PresentingEnvironment<'_>,
        frame: &FrameToPaint<'_>,
        viewport_rect: IntRect,
        live_content: &LiveContent,
        frame_allows_lcd_text: bool,
        tile_keying_attempt: &mut TileKeyingAttempt<'_>,
    ) -> Result<Option<(LayerUpdate, IntRect)>, TooManyTiles> {
        let storage = frame.display_list.storage();
        let tree = &frame.frame_inputs.visual_context_tree;
        let scroll_offsets = frame.frame_inputs.presented_scroll_state_snapshot.device_offsets();
        let live_stack = self
            .layers
            .live_stack
            .as_mut()
            .expect("a frame with layers has a stack");
        let geometries = live_stack.geometries_of_spaces(tree, scroll_offsets);
        let stack_the_frame_draws_with = live_stack.stack.clone();
        // A frame that scales its raster down shows more of the raster than its own pixels.
        let raster_shown_through_frame = frame.rect_of_raster_shown_in(viewport_rect);
        let stack = stack_the_frame_draws_with.as_ref();
        let extent_of_viewport_space = extent_of_viewport_space(stack);
        let rect_of_raster_shown = raster_shown_through_frame.intersected(extent_of_viewport_space);
        let world_of_frame = WorldTransformsWorkedOutAsRead::new(
            tree.as_ref(),
            scroll_offsets,
            Some(FloatMatrix4x4::identity()),
            None,
            EntriesWorkedOutAsRead::default(),
        );
        let composite_offsets = stack.composite_offsets(scroll_offsets);
        let spaces_to_frame = stack.spaces_to_frame(&composite_offsets, |anchor| world_of_frame.draw_matrix(anchor));
        let live_content_versions = LiveContentVersionsOfFrame {
            live_content,
            nested_contexts: env.nested_contexts,
        };
        let surface_clear_color = frame.surface_clear_color();
        let root_group_color = frame.display_list.root_group_color();
        let composited_filter_read_reach_by_layer = composited_filter_read_reach_by_layer(stack, tree, &geometries);
        let keying_inputs_of_layer = |layer_index: LayerIndex, clip: Option<IntRect>| {
            let raster_space_index = stack.space_of_layer(layer_index);
            let read_reach = composited_filter_read_reach_by_layer[layer_index.0];
            let shown_rect = rect_shown_in_space(
                spaces_to_frame[raster_space_index.0],
                clip,
                rect_of_raster_shown,
                read_reach,
            );
            let clear_color = clear_color_of_layer(stack, layer_index, surface_clear_color);
            let raster_settings_hash = LayerRasterSettings {
                raster_space_identity: stack.spaces[raster_space_index.0].identity,
                clear_color,
                root_group_color,
                allows_lcd_text: layer_allows_lcd_text(stack, layer_index, frame_allows_lcd_text),
            }
            .content_hash();
            LayerTileKeyingInputs {
                shown_rect,
                kept_rect: rect_of_kept_tiles(
                    raster_space_index,
                    shown_rect,
                    viewport_rect,
                    rect_of_raster_shown,
                    read_reach,
                ),
                coverage_clip: (raster_space_index == RasterSpaceIndex::VIEWPORT)
                    .then(|| inflated(extent_of_viewport_space, read_reach)),
                raster_settings_hash,
                clear_color,
            }
        };
        if let TileKeyingAttempt::MaySubmit(submit) = tile_keying_attempt {
            let layers: Vec<_> = live_stack
                .painted_layers_without_tile_keys()
                .map(|index| {
                    let clip = stack.composite_clip_of_layer_in_viewport(index, &composite_offsets);
                    (index, keying_inputs_of_layer(index, clip))
                })
                .collect();
            if !layers.is_empty() {
                let (pending, task) = PendingTileKeying::new(TileKeyingJob {
                    storage: storage.clone(),
                    tree: tree.clone(),
                    stack: stack_the_frame_draws_with.clone(),
                    geometries: geometries.iter().map(|geometry| geometry.snapshot().clone()).collect(),
                    layers,
                    scrollbars: frame.frame_inputs.scrollbars.clone(),
                    time_ns: frame.frame_inputs.painted_at.nanoseconds(),
                    live_content: LiveContentVersionsSnapshot::take(storage.summary(), &live_content_versions),
                });
                submit(task);
                self.pending_stack.keys = Some(pending);
                return Ok(None);
            }
        }

        // A submitted job may finish under different frame values. Only choose how to present
        // the layers when this call is going to draw them.
        let mut tile_budget = live_stack.layer_plan.is_some().then(|| {
            TileBudgetOfFrame::within(IntRect::new(
                0,
                0,
                viewport_rect.width.max(raster_shown_through_frame.width),
                viewport_rect.height.max(raster_shown_through_frame.height),
            ))
        });
        let window_server_compositing = self.window_server_compositing(env);
        let (window_server_placements_of_media, window_server_placements_of_effects) = match window_server_compositing {
            Ok(compositing) => (
                stack.window_server_placements_of_media(storage, tree, &world_of_frame, extent_of_viewport_space),
                stack.window_server_placements_of_composited_effects(tree, &world_of_frame, compositing),
            ),
            Err(_) => Default::default(),
        };
        let presentation_by_layer = stack.presentation_of_layers(
            &composite_offsets,
            &spaces_to_frame,
            &WhatWindowServerShowsOfFrame {
                compositing: window_server_compositing.unwrap_or_default(),
                can_show_media_of_layer: &|layer_index| {
                    self.why_window_server_does_not_show_media_layer(
                        env,
                        &window_server_placements_of_media,
                        layer_index,
                        &stack.layer(layer_index),
                        live_content,
                    )
                    .is_none()
                },
                can_composite_effect_of_node: &|node_index| {
                    matches!(window_server_placements_of_effects.of_node(node_index), Some(Ok(_)))
                },
                can_precomposite_effect_of_node: &|node_index| {
                    window_server_placements_of_effects.can_precomposite_effect_of_node(node_index)
                },
            },
        );
        let compositing_of_layers: Vec<_> = presentation_by_layer
            .into_iter()
            .enumerate()
            .map(|(index, presentation)| {
                let layer_index = LayerIndex(index);
                let layer = stack.layer(layer_index);
                LayerCompositingInFrame {
                    layer_index,
                    identity: layer.identity,
                    space_to_frame: spaces_to_frame[layer.placement.raster_space_index.0],
                    composite_clip: stack.composite_clip_of_node_in_viewport(layer.placement, &composite_offsets),
                    rounded_composite_clips: stack
                        .rounded_composite_clips_of_node_in_viewport(layer.placement, &composite_offsets),
                    paths_of_composite_clips: stack
                        .paths_of_composite_clips_of_node_in_viewport(layer.placement, &composite_offsets),
                    presentation,
                }
            })
            .collect();
        let mut headroom_gain_maps_of_context_reach = 1.0f32;
        if !live_content.image_frames.is_empty() {
            // The context can hold resources of two lists. Only the images this frame can draw affect its headroom.
            let mut include_headroom = |id| {
                if let Some(image) = live_content.image_frames.get(&id) {
                    headroom_gain_maps_of_context_reach =
                        headroom_gain_maps_of_context_reach.max(image.gain_map_headroom);
                }
            };
            for &id in &storage.summary().image_frame_ids {
                include_headroom(id);
            }
            tree.for_each_effects_filter_image_frame_id(&mut include_headroom);
        }
        let headroom_of_display_for_gain_maps = env
            .window_server_may_show_high_dynamic_range
            .then(|| self.quantized_high_dynamic_range_headroom())
            .flatten();
        let live_stack = self.layers.live_stack.as_mut().unwrap();
        let tile_keys_by_layer = &mut live_stack.tile_keys;
        let mut work_counts = FrameWorkCounts::default();
        let warmed_layers = if let Some(prepared) = tile_keying_attempt.take_completed() {
            let (layers, chunks_placed) =
                prepared.into_layers_for_frame(storage, tree, &stack_the_frame_draws_with, |index, snapshot| {
                    let geometry = &geometries[stack.space_of_layer(index).0];
                    tile_keys_by_layer[index.0].is_none() && Arc::ptr_eq(geometry.snapshot(), snapshot)
                });
            work_counts.chunks_placed = chunks_placed;
            layers
        } else {
            Vec::new()
        };
        let mut warmed_layers = warmed_layers.into_iter().peekable();
        let tile_keying_of_list = TileKeyingOfList::new(
            storage,
            tree,
            stack,
            FrameStateReadByReplay {
                scrollbars: &frame.frame_inputs.scrollbars,
                time_ns: frame.frame_inputs.painted_at.nanoseconds(),
                live_content: &live_content_versions,
            },
        );
        let tile_keying_by_raster_space: Vec<TileKeyingOfRasterSpace<'_>> = geometries
            .iter()
            .map(|geometry| TileKeyingOfRasterSpace::new(&tile_keying_of_list, geometry))
            .collect();
        let mut shown_tiles_by_layer: Vec<Vec<TileShownInFrame>> =
            (0..stack.layers().len()).map(|_| Vec::new()).collect();
        let mut frame_shows_too_many_tiles = false;
        for (position, layer) in stack.layers().enumerate() {
            if !matches!(layer.content, LayerContent::Painted(_)) {
                continue;
            }
            let layer_index = LayerIndex(position);
            let raster_space_index = layer.placement.raster_space_index;
            let tile_keying = &tile_keying_by_raster_space[raster_space_index.0];
            let compositing = &compositing_of_layers[position];
            let inputs = keying_inputs_of_layer(layer_index, compositing.composite_clip);
            let shown_rect = inputs.shown_rect;
            let geometry = &geometries[raster_space_index.0];
            let tile_keys_slot = &mut tile_keys_by_layer[position];
            let adopted = warmed_layers.peek().is_some_and(|layer| layer.index == layer_index);
            let mut warmed_coverage = Vec::new();
            if adopted {
                let warmed = warmed_layers.next().unwrap();
                *tile_keys_slot = Some(LayerTileKeysOfFrame {
                    geometry: geometry.snapshot().clone(),
                    tile_keys: warmed.keys,
                });
                work_counts.cells_binned += warmed.cells_binned;
                if warmed.inputs.coverage_clip == inputs.coverage_clip
                    && warmed.inputs.clear_color == inputs.clear_color
                {
                    warmed_coverage = warmed.coverage_by_cell;
                }
            }
            let tile_keys = tile_keys_slot.get_or_insert_with(|| LayerTileKeysOfFrame {
                geometry: geometry.snapshot().clone(),
                tile_keys: tile_keying.bind_layer(stack, layer_index),
            });
            if !Arc::ptr_eq(&tile_keys.geometry, geometry.snapshot()) {
                tile_keying.rebind_layer(stack, &mut tile_keys.tile_keys);
                tile_keys.geometry = geometry.snapshot().clone();
            }
            work_counts.cells_binned += inputs.key_tiles(tile_keying, &mut tile_keys.tile_keys, stack);
            // Coverage is keyed by the tile content, including effect samples that leave the binding intact.
            let warmed_coverage_of_tile = |tile: &KeyedTile| {
                let index = warmed_coverage.binary_search_by_key(&tile.coord, |cell| cell.0).ok()?;
                let (_, hash, coverage) = warmed_coverage[index];
                (hash == tile.content_hash).then_some(coverage)
            };
            if adopted && verify_tile_keys_enabled() {
                let mut fresh = tile_keying.bind_layer(stack, layer_index);
                inputs.key_tiles(tile_keying, &mut fresh, stack);
                tile_keys.tile_keys.assert_matches_fresh_keys(&fresh, shown_rect);
                for tile in fresh.tiles_within(shown_rect) {
                    if let Some(coverage) = warmed_coverage_of_tile(tile) {
                        assert_eq!(
                            coverage,
                            tile_keying.coverage_of_tile(
                                &fresh,
                                tile,
                                inputs.part_of_cell_needed(stack, tile),
                                inputs.clear_color
                            ),
                            "Compositor tile key verification failed: different coverage for layer {:?}, cell {:?}",
                            layer_index,
                            tile.coord,
                        );
                    }
                }
                let _ = writeln!(std::io::stderr(), "Compositor: verified adopted tile keys");
            }
            for tile in tile_keys.tile_keys.tiles_within(shown_rect) {
                let part_of_cell_needed = inputs.part_of_cell_needed(stack, tile);
                if part_of_cell_needed.is_empty() {
                    continue;
                }
                let extended_range_headroom = if tile.draws_image_with_gain_map
                    && compositing.presentation == LayerPresentation::ShownByWindowServer
                    && window_server_compositing.is_ok_and(|compositing| compositing.shows_extended_range_tiles)
                {
                    headroom_of_display_for_gain_maps
                        .map(|headroom_of_display| headroom_of_display.min(headroom_gain_maps_of_context_reach))
                } else {
                    None
                };
                let content_hash = extended_range_headroom.map_or(tile.content_hash, |headroom| {
                    tile.content_hash_with_gain_map_headroom(headroom)
                });
                let coverage = self
                    .layers
                    .tiles
                    .current_coverage(content_hash, part_of_cell_needed)
                    .or_else(|| warmed_coverage_of_tile(tile))
                    .unwrap_or_else(|| {
                        tile_keying.coverage_of_tile(
                            &tile_keys.tile_keys,
                            tile,
                            part_of_cell_needed,
                            inputs.clear_color,
                        )
                    });
                if let Some(tile_budget) = &mut tile_budget
                    && !tile_budget.takes_tile(part_of_cell_needed, coverage)
                {
                    frame_shows_too_many_tiles = true;
                    break;
                }
                // A tile whose part reaches past the frame can be opaque where the frame shows it, and so hide the tiles below it there.
                let is_opaque_where_frame_shows_it = coverage.is_opaque()
                    || (tile.layer_index != stack.base_layer
                        && compositing_of_layers
                            .binary_search_by_key(&tile.layer_index, |compositing| compositing.layer_index)
                            .ok()
                            .is_some_and(|position| {
                                let compositing = &compositing_of_layers[position];
                                let SpaceToFrame::Offset(offset) = compositing.space_to_frame else {
                                    return false;
                                };
                                let shown = compositing
                                    .rect_in_frame(part_of_cell_needed, rect_of_raster_shown)
                                    .translated(-offset.x, -offset.y);
                                let part = part_of_cell_needed;
                                !shown.is_empty()
                                    && [
                                        IntRect::new(shown.x, part.y, shown.width, part.height),
                                        IntRect::new(part.x, shown.y, part.width, shown.height),
                                    ]
                                    .into_iter()
                                    .filter(|cut_part| *cut_part != part)
                                    .any(|cut_part| {
                                        self.layers.tiles.is_opaque_over(content_hash, cut_part, |cut_part| {
                                            tile_keying.coverage_of_tile(
                                                &tile_keys.tile_keys,
                                                tile,
                                                cut_part,
                                                inputs.clear_color,
                                            )
                                        })
                                    })
                            }));
                shown_tiles_by_layer[tile.layer_index.0].push(TileShownInFrame {
                    coord: tile.coord,
                    content_hash,
                    extended_range_headroom,
                    headroom_gain_maps_of_context_reach,
                    part_of_cell_needed,
                    raster_margin_in_device_pixels: tile.raster_margin_in_device_pixels,
                    coverage,
                    is_opaque_where_frame_shows_it,
                });
            }
            if frame_shows_too_many_tiles {
                break;
            }
        }
        if frame_shows_too_many_tiles {
            return Err(TooManyTiles);
        }
        if frame.updates_layer_overlay {
            self.layer_overlay
                .switch_for_frame(frame.frame_inputs.overlays.compositor_layers.as_ref());
        }
        work_counts.chunks_placed += tile_keying_by_raster_space
            .iter()
            .map(|tile_keying| tile_keying.chunks_placed())
            .sum::<u64>();

        let painted = self.painted_frame.as_ref().map(|painted_frame| &painted_frame.layers);
        let composited_effects = composited_effects_of_frame(
            stack,
            tree,
            &geometries,
            &tile_keying_by_raster_space,
            &composite_offsets,
            &spaces_to_frame,
            rect_of_raster_shown,
            painted.map(|painted| &painted.content_hash_by_composited_node),
        );
        let mut stale_rect = composited_effects.stale_rect;
        work_counts.tiles_covered_by_opaque_tiles_above = hide_tiles_covered_by_opaque_tiles_above(
            stack,
            &mut shown_tiles_by_layer,
            &compositing_of_layers,
            &composited_effects.read_reaches_in_frame,
            rect_of_raster_shown,
            |identity| self.layer_overlay.hides_layer(identity),
        ) as u64;
        let mut media_replayed_by_identity = HashMap::new();
        let mut media_shown_by_window_server_changed = false;
        for compositing in &compositing_of_layers {
            let layer_index = compositing.layer_index;
            let layer = &stack.layer(layer_index);
            if let Some(media) = layer.content.placed_media() {
                let tile_keying = &tile_keying_by_raster_space[stack.space_of_layer(layer_index).0];
                let media_replayed = MediaRecordsReplayedInFrame {
                    content_hash: tile_keying.content_hash_of_media(media),
                    reach_in_frame: compositing.rect_in_frame(layer.reach, rect_of_raster_shown),
                    surfaces: match layer.content {
                        LayerContent::OwnSurface(media) => tile_keying.surfaces_of_media(media),
                        LayerContent::Media(_) | LayerContent::Painted(_) => [None, None],
                    },
                };
                let media_replayed_in_latest_frame =
                    painted.and_then(|painted| painted.media_replayed_by_identity.get(&layer.identity).copied());
                if compositing.is_held_by_frame() && media_replayed_in_latest_frame != Some(media_replayed) {
                    stale_rect = stale_rect.united(media_replayed.reach_in_frame).united(
                        media_replayed_in_latest_frame.map_or(IntRect::default(), |latest| latest.reach_in_frame),
                    );
                }
                if compositing.presentation == LayerPresentation::ShownByWindowServer
                    && matches!(layer.content, LayerContent::Media(_))
                    && media_replayed_in_latest_frame
                        .is_none_or(|latest| latest.content_hash != media_replayed.content_hash)
                {
                    media_shown_by_window_server_changed = true;
                }
                media_replayed_by_identity.insert(layer.identity, media_replayed);
                continue;
            }
            work_counts.shown_tiles_of_one_color += shown_tiles_by_layer[layer_index.0]
                .iter()
                .filter(|tile| matches!(tile.coverage, TileCoverage::OneColor(_)))
                .count() as u64;
            // The window server shows the tiles of the layer as they are, or inside a precomposited effect, so the
            // frame holds nothing that goes stale with them.
            if !compositing.is_held_by_frame() {
                continue;
            }
            stale_rect = stale_rect.united(self.layers.tiles.stale_rect_of_layer(
                &shown_tiles_by_layer[layer_index.0],
                compositing,
                rect_of_raster_shown,
                composited_filter_read_reach_by_layer[layer_index.0],
            ));
        }
        let precomposited_effects = precomposited_effects_of_frame(
            stack,
            tree,
            &geometries,
            &composite_offsets,
            &spaces_to_frame,
            rect_of_raster_shown,
            &compositing_of_layers,
        );
        let layer_update = LayerUpdate {
            layers: PaintedLayers {
                stack: stack_the_frame_draws_with,
                compositing_of_layers,
                precomposited_effects,
                window_server_placements_of_media,
                window_server_placements_of_effects,
                window_server_compositing,
                raster_to_frame: frame.frame_inputs.raster_to_frame,
                content_hash_by_composited_node: composited_effects.content_hash_by_composited_node,
                media_replayed_by_identity,
            },
            read_reaches_of_composited_effects_in_frame: composited_effects.read_reaches_in_frame,
            shown_tiles_by_layer,
            composited_filter_read_reach_by_layer,
            composite_offsets,
            spaces_to_frame,
            frame_allows_lcd_text,
            media_shown_by_window_server_changed,
            work_counts,
        };
        Ok(Some((layer_update, stale_rect)))
    }

    fn update_layer_overlay_with_frame(
        &mut self,
        env: &PresentingEnvironment<'_>,
        frame: &FrameToPaint<'_>,
        layer_update: &LayerUpdate,
        window_server_shows_layers: bool,
        some_tiles_were_painted_straight: bool,
        live_content: &LiveContent,
    ) {
        if self.layer_overlay.overlay().is_none() {
            return;
        }
        let live_stack = self
            .layers
            .live_stack
            .as_ref()
            .expect("a frame with layers has a stack");
        let stack = &layer_update.layers.stack;
        let hidden_by_layer: Vec<bool> = layer_update
            .layers
            .compositing_of_layers
            .iter()
            .map(|compositing| self.layer_overlay.hides_layer(&compositing.identity))
            .collect();
        let name_is_shown_by_layer = layers_whose_names_are_shown(&hidden_by_layer);
        let mut names_of_layers = live_stack.names_of_layers_for_overlay.borrow_mut();
        let name_not_shown = NameOfLayerForOverlay {
            name: Rc::from(""),
            name_without_index_and_raster_space: Rc::from(""),
            raster_space: Rc::from(""),
            nodes_named: Rc::default(),
        };
        let why_context_shows_no_media = layer_update.layers.window_server_compositing.err();
        let layers = layer_update
            .layers
            .compositing_of_layers
            .iter()
            .enumerate()
            .map(|(position, compositing)| {
                let layer_index = compositing.layer_index;
                let layer = &stack.layer(layer_index);
                let content = match &layer.content {
                    LayerContent::Painted(_) => ModelLayerContent::Painted {
                        tiles: self.layers.tiles.model_tiles_of(&compositing.identity),
                        presentation: if !window_server_shows_layers || compositing.is_held_by_frame() {
                            let why = match why_context_shows_no_media {
                                Some(why_context_shows_no_media) => why_context_shows_no_media.to_string(),
                                None if some_tiles_were_painted_straight => {
                                    WhyMediaIsReplayed::TilesWerePaintedStraightIntoTheFrame.to_string()
                                }
                                None => self
                                    .why_frame_holds_layer(env, &layer_update.layers, layer_index, live_content)
                                    .to_string(),
                            };
                            PaintedLayerPresentation::HeldByFrame { why }
                        } else if compositing.presentation == LayerPresentation::ShownByWindowServer {
                            PaintedLayerPresentation::ShownByWindowServer
                        } else {
                            PaintedLayerPresentation::InPrecompositedEffect
                        },
                    },
                    LayerContent::Media(_) | LayerContent::OwnSurface(_) => ModelLayerContent::Media {
                        reach: layer.reach,
                        presentation: if window_server_shows_layers
                            && compositing.presentation == LayerPresentation::ShownByWindowServer
                        {
                            MediaPresentation::ShownByWindowServer
                        } else {
                            let why = match why_context_shows_no_media {
                                Some(why_context_shows_no_media) => why_context_shows_no_media.to_string(),
                                None if window_server_shows_layers && !compositing.is_held_by_frame() => {
                                    WhyMediaIsReplayed::InsideAPrecompositedEffect.to_string()
                                }
                                // The compositor paints the surface of a caret, scroll bar or nested context, which the
                                // frame holds only as it holds a painted layer.
                                None if matches!(layer.content, LayerContent::OwnSurface(_)) => self
                                    .why_frame_holds_layer(env, &layer_update.layers, layer_index, live_content)
                                    .to_string(),
                                None => self
                                    .why_window_server_does_not_show_media_layer(
                                        env,
                                        &layer_update.layers.window_server_placements_of_media,
                                        layer_index,
                                        layer,
                                        live_content,
                                    )
                                    .unwrap_or(if some_tiles_were_painted_straight {
                                        WhyMediaIsReplayed::TilesWerePaintedStraightIntoTheFrame
                                    } else if stack.layer_is_inside_composited_effects(layer_index) {
                                        WhyMediaIsReplayed::InsideAnEffectTheCompositorComposites
                                    } else {
                                        WhyMediaIsReplayed::UnderALayerTheFrameHolds
                                    })
                                    .to_string(),
                            };
                            MediaPresentation::Replayed { why }
                        },
                    },
                };
                let NameOfLayerForOverlay {
                    name,
                    name_without_index_and_raster_space,
                    raster_space,
                    nodes_named,
                } = if name_is_shown_by_layer[position] {
                    names_of_layers
                        .entry(layer_index)
                        .or_insert_with(|| {
                            let node_namer = NodeNamesFromIndicesNotingNodes::default();
                            let name = Rc::from(stack.name_of_layer(layer_index, &node_namer));
                            let name_without_index_and_raster_space =
                                Rc::from(stack.name_of_layer_without_index_and_raster_space(layer_index, &node_namer));
                            let raster_space = Rc::from(stack.name_of_raster_space_of_layer(layer_index, &node_namer));
                            NameOfLayerForOverlay {
                                name,
                                name_without_index_and_raster_space,
                                raster_space,
                                nodes_named: Rc::from(node_namer.nodes_named.into_inner()),
                            }
                        })
                        .clone()
                } else {
                    name_not_shown.clone()
                };
                let (space_to_frame, composite_clip) = match frame.frame_inputs.raster_to_frame {
                    Some(raster_to_frame) => (
                        space_to_frame_through(raster_to_frame, compositing.space_to_frame),
                        compositing
                            .composite_clip
                            .map(|clip| SpaceToFrame::Transform(raster_to_frame).rect_in_frame(clip)),
                    ),
                    None => (compositing.space_to_frame, compositing.composite_clip),
                };
                ModelLayer {
                    identity: compositing.identity,
                    layer_index,
                    name,
                    name_without_index_and_raster_space,
                    raster_space,
                    nodes_named,
                    hidden: hidden_by_layer[position],
                    space_to_frame,
                    composite_clip,
                    content,
                    raster_counts_since_reset: RasterCountsByCause::default(),
                }
            })
            .collect();
        let model = LayerOverlayModel {
            viewport_rect: self.raster_rect(),
            layers,
            why_list_is_one_layer: stack.why_list_is_one_layer.map(|why| why.to_string()),
            notes_of_layer_stack: live_stack
                .layer_plan
                .as_ref()
                .map_or_else(Arc::default, |layer_plan| layer_plan.note_lines.clone()),
            work_counts_of_frame: layer_update.work_counts,
            visual_context_tree_structural_epoch: frame.frame_inputs.visual_context_tree.structural_epoch,
            raster_counts_since_reset: RasterCountsByCause::default(),
            frames_rastering_since_reset: 0,
        };
        let painted_at = frame.frame_inputs.painted_at;
        let device_pixel_ratio = self.device_pixel_ratio;
        let shaper = env.host.overlay_label_shaper(env.context_id);
        if let Some(overlay) = self.layer_overlay.overlay_mut() {
            overlay.update_with_frame(model, painted_at, device_pixel_ratio, &shaper);
        }
    }

    fn why_frame_holds_layer(
        &self,
        env: &PresentingEnvironment<'_>,
        painted_layers: &PaintedLayers,
        layer_index: LayerIndex,
        live_content: &LiveContent,
    ) -> WhyFrameHoldsLayer {
        let stack = &painted_layers.stack;
        stack.why_frame_holds_layer(
            layer_index,
            &WhatWindowServerShowsOfFrame {
                compositing: painted_layers.window_server_compositing.unwrap_or_default(),
                can_show_media_of_layer: &|media_layer_index| {
                    self.why_window_server_does_not_show_media_layer(
                        env,
                        &painted_layers.window_server_placements_of_media,
                        media_layer_index,
                        &stack.layer(media_layer_index),
                        live_content,
                    )
                    .is_none()
                },
                can_composite_effect_of_node: &|node_index| {
                    matches!(
                        painted_layers.window_server_placements_of_effects.of_node(node_index),
                        Some(Ok(_))
                    )
                },
                can_precomposite_effect_of_node: &|node_index| {
                    painted_layers
                        .window_server_placements_of_effects
                        .can_precomposite_effect_of_node(node_index)
                },
            },
        )
    }

    /// Takes in which layers left the stack with the frame painted, or that shows nothing new, whose tiles stay in the
    /// pool for a while, and answers what the frame did with its layers.
    pub(super) fn commit_layer_update(
        &mut self,
        env: &PresentingEnvironment<'_>,
        layer_update: LayerUpdate,
    ) -> PaintedLayers {
        let painted_layers = layer_update.layers;
        let frame_draws_with_stack_of_painted_frame = self
            .painted_frame
            .as_ref()
            .is_some_and(|painted_frame| Arc::ptr_eq(&painted_frame.layers.stack, &painted_layers.stack));
        let layers = &mut self.layers;
        if !frame_draws_with_stack_of_painted_frame {
            let identities_in_stack: HashSet<LayerIdentity> = painted_layers
                .compositing_of_layers
                .iter()
                .map(|compositing| compositing.identity)
                .collect();
            layers.tiles.keep_only_layers(&identities_in_stack);
        }
        layers.tiles.evict_spare_tiles_if_tiles_changed(env);
        painted_layers
    }

    /// Rasters the tiles of the layers of the frame, made like `like`, precomposites the effects the frame
    /// precomposites, and presents the layers the window server shows to it. Where it cannot be given them, the frame
    /// holds every layer and repaints all of the raster. A frame that changes nothing it holds rasters no tile unless
    /// the window server shows layers of it, and keeps the overlays the window server shows where they draw as in the
    /// latest frame. Answers the sublayers the window server shows of the frame, bottom to top, and the rects of the
    /// frame where tiles are painted straight from the list.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn raster_and_present_layers(
        &mut self,
        env: &PresentingEnvironment<'_>,
        like: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        frame_damage: &mut FrameDamage,
        live_content: &LiveContent,
        frame_changes_nothing_it_holds: bool,
        overlays_draw_same_as_in_latest_frame: bool,
    ) -> (Vec<PlannedSublayer>, Vec<IntRect>) {
        let layer_update = &mut frame_damage.layers;
        let rects_painted_straight = if frame_changes_nothing_it_holds && !layer_update.shown_by_window_server() {
            Vec::new()
        } else {
            self.raster_tiles_of_layers(env, like, frame, layer_update)
        };

        // The overlay goes into the surface the window server shows the overlays from, so it is worked out first,
        // expecting presenting to the window server to succeed.
        let expected_shown_by_window_server =
            layer_update.shown_by_window_server() && rects_painted_straight.is_empty();
        self.update_layer_overlay_with_frame(
            env,
            frame,
            layer_update,
            expected_shown_by_window_server,
            !rects_painted_straight.is_empty(),
            live_content,
        );

        let mut sublayers = Vec::new();
        if layer_update.shown_by_window_server() {
            let can_present_layers_to_window_server =
                rects_painted_straight.is_empty() && self.precomposite_effects(env, like, frame, layer_update);
            let presented_sublayers = can_present_layers_to_window_server
                .then(|| {
                    self.present_layers_to_window_server(
                        env,
                        frame,
                        &layer_update.layers,
                        like,
                        frame_changes_nothing_it_holds && overlays_draw_same_as_in_latest_frame,
                    )
                })
                .flatten();
            match presented_sublayers {
                Some(presented_sublayers) => sublayers = presented_sublayers,
                None => {
                    layer_update.hold_every_layer_in_frame();
                    frame_damage.rect_in_raster_device_pixels = self.raster_rect();
                }
            }
        }
        let layer_update = &frame_damage.layers;
        if layer_update.shown_by_window_server() != expected_shown_by_window_server {
            self.update_layer_overlay_with_frame(
                env,
                frame,
                layer_update,
                layer_update.shown_by_window_server(),
                !rects_painted_straight.is_empty(),
                live_content,
            );
        }
        self.layers
            .surfaces_of_precomposited_effects
            .keep_only_those_of(&layer_update.layers.precomposited_effects);
        self.layer_overlay.did_paint_frame();
        (sublayers, rects_painted_straight)
    }

    /// Rasters the tiles that each painted layer of the frame shows and that lack current pixels, and answers the
    /// rects of the frame where tiles are painted straight from the list instead.
    fn raster_tiles_of_layers(
        &mut self,
        env: &PresentingEnvironment<'_>,
        like: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        layer_update: &mut LayerUpdate,
    ) -> Vec<IntRect> {
        let viewport_rect = self.raster_rect();
        let surface_clear_color = frame.surface_clear_color();
        let painted_at = frame.frame_inputs.painted_at;
        let holder_count_by_content_hash = self.layers.tiles.holder_counts(&layer_update.shown_tiles_by_layer);
        let tile_surfaces_made_before = self.layers.tiles.surfaces_made();
        let live_stack = self
            .layers
            .live_stack
            .as_ref()
            .expect("a frame with layers has a stack");
        debug_assert!(Arc::ptr_eq(&layer_update.layers.stack, &live_stack.stack));
        let stack = layer_update.layers.stack.as_ref();
        let extent_of_viewport_space = extent_of_viewport_space(stack);
        let rect_of_raster_shown = frame
            .rect_of_raster_shown_in(viewport_rect)
            .intersected(extent_of_viewport_space);
        let effect_geometry_by_raster_space: Vec<EffectGeometrySharedAmongReplays> =
            stack.spaces.iter().map(|_| Default::default()).collect();
        let mut rects_painted_straight = Vec::new();
        for compositing in &layer_update.layers.compositing_of_layers {
            let layer_index = compositing.layer_index;
            let layer = &stack.layer(layer_index);
            if matches!(layer.content, LayerContent::Media(_)) {
                continue;
            }
            let raster_space_index = stack.space_of_layer(layer_index);
            let composited_filter_read_reach = layer_update.composited_filter_read_reach_by_layer[layer_index.0];
            let rect_shown_in_layer_space =
                compositing.rect_shown_in_layer_space(rect_of_raster_shown, composited_filter_read_reach);
            let allows_lcd_text = layer_allows_lcd_text(stack, layer_index, layer_update.frame_allows_lcd_text);
            let tile_keys = || {
                live_stack.tile_keys[layer_index.0]
                    .as_ref()
                    .expect("a painted layer the frame shows has tile keys")
            };
            // Replays the records within `record_spans`, or the whole list, into a target whose origin is that of the
            // layer's space, and of each scroll bar only `scrollbar_part`, if that is a part.
            let replay_part_of_scrollbars = |target: &Rc<PaintingSurface>,
                                             record_spans: Option<&[ListSpan]>,
                                             gain_map_headroom,
                                             scrollbar_part,
                                             tile_origin| {
                let geometry = &live_stack.geometry_by_space[raster_space_index.0]
                    .as_ref()
                    .expect("frame geometry is available")
                    .geometry;
                let selection = ReplaySelection {
                    record_spans,
                    clips_left_to_composite: (!geometry.clips_left_to_composite().is_empty())
                        .then_some(geometry.clips_left_to_composite()),
                    composited_effect: stack.effect_of_layer(layer_index),
                    allows_lcd_text,
                    gain_map_headroom,
                    raster_root: stack.spaces[raster_space_index.0].raster_root(),
                    records_are_of_one_plane: stack.spaces[raster_space_index.0].is_of_a_plane(),
                    effect_geometry_shared_among_replays: Some(&effect_geometry_by_raster_space[raster_space_index.0]),
                    scrollbar_part,
                    ..ReplaySelection::default()
                };
                replay_with_scroll_offsets(
                    env,
                    target,
                    frame,
                    selection,
                    geometry.raster_scroll_offsets(),
                    tile_origin,
                );
            };
            let replay = |target: &Rc<PaintingSurface>, record_spans: Option<&[ListSpan]>, gain_map_headroom| {
                replay_part_of_scrollbars(
                    target,
                    record_spans,
                    gain_map_headroom,
                    None,
                    Some([layer.reach.x, layer.reach.y]),
                );
            };
            if let LayerContent::OwnSurface(media) = layer.content {
                let shows_in_frame = !layer.reach.intersected(rect_shown_in_layer_space).is_empty();
                let surfaces = if compositing.presentation == LayerPresentation::ShownByWindowServer && shows_in_frame {
                    layer_update.layers.media_replayed_by_identity[&compositing.identity].surfaces
                } else {
                    [None, None]
                };
                self.layers
                    .tiles
                    .spare_own_surfaces_holding_none_of(env, compositing.identity, &surfaces);
                for drawn in surfaces.into_iter().flatten() {
                    let painted =
                        self.layers
                            .tiles
                            .paint_own_surface(env, like, compositing.identity, drawn, |target| {
                                let record_spans = std::slice::from_ref(&media.record_span);
                                replay_part_of_scrollbars(target, Some(record_spans), None, drawn.scrollbar_part, None);
                            });
                    layer_update.work_counts.tiles_rastered += u64::from(painted);
                }
                continue;
            }
            let replay_tiles =
                |target: &Rc<PaintingSurface>, tiles_replayed: &[&TileShownInFrame], gain_map_headroom| {
                    let tile_keys = &tile_keys().tile_keys;
                    let record_spans = tile_keys.record_spans_of_tiles(
                        tiles_replayed
                            .iter()
                            .map(|tile| tile_keys.tile(tile.coord).expect("a shown tile is keyed")),
                    );
                    replay(target, record_spans.as_deref(), gain_map_headroom);
                };
            let rastered = self.layers.tiles.raster_layer(
                env,
                like,
                LayerToRaster {
                    identity: compositing.identity,
                    shown: layer_update.shown_tiles_of_layer(layer_index),
                    rect_shown_in_layer_space,
                    kept_tile_rect: rect_of_kept_tiles(
                        raster_space_index,
                        rect_shown_in_layer_space,
                        viewport_rect,
                        rect_of_raster_shown,
                        composited_filter_read_reach,
                    ),
                    clear_color: clear_color_of_layer(stack, layer_index, surface_clear_color),
                    rastered_within: stack.rect_rasters_of_space_stay_within(raster_space_index),
                    shown_by_window_server: compositing.presentation == LayerPresentation::ShownByWindowServer,
                    window_server_shows_tiles: layer_update.layers.window_server_compositing.is_ok(),
                },
                &holder_count_by_content_hash,
                replay_tiles,
                self.layer_overlay.overlay_mut().map(|overlay| {
                    move |coord, cause, rect| {
                        overlay.record_raster(compositing.identity, coord, cause, rect, painted_at);
                    }
                }),
            );
            rects_painted_straight.extend(
                rastered
                    .rects_painted_straight
                    .into_iter()
                    .map(|rect_in_layer_space| compositing.rect_in_frame(rect_in_layer_space, rect_of_raster_shown)),
            );
            layer_update.work_counts.tiles_rastered += rastered.tile_count;
        }
        layer_update.work_counts.tile_surfaces_made += self.layers.tiles.surfaces_made() - tile_surfaces_made_before;
        rects_painted_straight
    }

    /// Composites what the frame holds of its layers into the surface over `damage_rect`, and answers the rect it
    /// painted. Unless `paints_ui_overlays` is set, the frame leaves out the overlays of the browser and of the layers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn composite_frame_from_layers(
        &mut self,
        env: &PresentingEnvironment<'_>,
        surface: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        mut damage_rect: IntRect,
        layer_update: &LayerUpdate,
        rects_painted_straight: &[IntRect],
        paints_ui_overlays: bool,
    ) -> IntRect {
        // A store can miss the damage of several frames, which joined can reach part of what a composited effect reads.
        // A frame that maps the raster to its pixels through a transform repaints all of them, and what effects read is
        // in the pixels of the raster.
        if frame.frame_inputs.raster_to_frame.is_none() {
            damage_rect = layer_update.damage_grown_over_what_composited_effects_read(damage_rect);
        }
        let raster_to_frame = frame.frame_inputs.raster_to_frame;
        let window_server_shows_layers = layer_update.shown_by_window_server();
        let raster = env.raster;
        let state = surface.target_state().clipped(damage_rect);
        // The layers can leave pixels of the frame uncovered at its edges, where it does not show the raster as it is or
        // holds more than the viewport, as the surface of a nested context drawn at a fractional phase does.
        if raster_to_frame.is_some() || self.raster_rect() != rect_of_size(self.viewport_size) {
            surface.with_target_state(state, || raster.clear(surface, frame.surface_clear_color()));
        }
        // The layers, and what is painted straight from the list, are in the pixels of the raster. The overlays are in
        // those of the frame.
        let (raster_state, damage_rect_in_raster, sampling) =
            raster_composite_state(state, raster_to_frame, damage_rect);
        surface.with_target_state(raster_state, || {
            if let Some(base_layer_compositing) = layer_update
                .layers
                .compositing_of_layers
                .first()
                .filter(|base_layer_compositing| base_layer_compositing.is_held_by_frame())
            {
                if self.layer_overlay.hides_layer(&base_layer_compositing.identity) {
                    raster.clear(surface, frame.surface_clear_color());
                } else if self.layers.tiles.has_layer(&base_layer_compositing.identity) {
                    // The base layer replaces what is below it. Clear any pixels left outside a clipped base layer.
                    if base_layer_compositing.composite_clip.is_some() {
                        raster.clear(surface, frame.surface_clear_color());
                    }
                    self.layers.tiles.copy_into(
                        raster,
                        surface,
                        damage_rect_in_raster,
                        base_layer_compositing,
                        sampling,
                    );
                }
            }
            self.composite_layers_above_base_of_stack(
                env,
                surface,
                frame,
                damage_rect_in_raster,
                &layer_update.layers,
                &layer_update.composited_filter_read_reach_by_layer,
                LayersToComposite::HeldByFrame,
            );
            if !window_server_shows_layers {
                let selection_painting_straight = ReplaySelection {
                    allows_lcd_text: layer_update.frame_allows_lcd_text,
                    ..Default::default()
                };
                for &rect_painted_straight in rects_painted_straight {
                    let damaged_rect_painted_straight = rect_painted_straight.intersected(damage_rect_in_raster);
                    if damaged_rect_painted_straight.is_empty() {
                        continue;
                    }
                    let state = raster_state.clipped(damaged_rect_painted_straight);
                    surface.with_target_state(state, || {
                        raster.clear(surface, frame.surface_clear_color());
                        replay_into(env, surface, frame, selection_painting_straight);
                    });
                }
            }
        });
        if !window_server_shows_layers && paints_ui_overlays {
            let state = state.transformed(self.raster_scale, self.raster_translation);
            surface.with_target_state(state, || self.paint_overlays(env, surface, frame.frame_inputs));
        }
        if !window_server_shows_layers {
            self.layers.window_server.did_paint_compositor_overlays_into_store();
        }
        damage_rect
    }

    /// Composites the layers that the window server showed with the latest frame, by themselves or inside precomposited
    /// effects, into the surface, which holds the rest of the frame, as for a snapshot of the frame on screen.
    pub(super) fn composite_layers_shown_by_window_server(
        &self,
        env: &PresentingEnvironment<'_>,
        surface: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        damage_rect: IntRect,
        painted: &PaintedLayers,
    ) {
        let raster = env.raster;
        let (state, damage_rect_in_raster, sampling) =
            raster_composite_state(surface.target_state(), painted.raster_to_frame, damage_rect);
        surface.with_target_state(state, || {
            if let Some(base_layer_compositing) = painted
                .compositing_of_layers
                .first()
                .filter(|base_layer_compositing| !base_layer_compositing.is_held_by_frame())
            {
                raster.clear(surface, frame.surface_clear_color());
                if !self.layer_overlay.hides_layer(&base_layer_compositing.identity) {
                    self.layers.tiles.copy_into(
                        raster,
                        surface,
                        damage_rect_in_raster,
                        base_layer_compositing,
                        sampling,
                    );
                }
            }
            self.composite_layers_above_base_of_stack(
                env,
                surface,
                frame,
                damage_rect_in_raster,
                painted,
                &[],
                LayersToComposite::ShownByWindowServer,
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_layers_above_base_of_stack(
        &self,
        env: &PresentingEnvironment<'_>,
        surface: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        damage_rect: IntRect,
        painted_layers: &PaintedLayers,
        composited_filter_read_reach_by_layer: &[i32],
        layers_to_composite: LayersToComposite,
    ) {
        let (stack, compositing_of_layers) = (&painted_layers.stack, &painted_layers.compositing_of_layers);
        if !compositing_of_layers
            .iter()
            .skip(1)
            .any(|compositing| layers_to_composite.includes(compositing))
        {
            return;
        }
        // The window server composites the effects around a precomposited effect, around the surface of that effect.
        let (composited_into, outermost_group) = match layers_to_composite {
            LayersToComposite::InsidePrecompositedEffect(group_index) => (
                CompositedInto::SurfaceOfPrecompositedEffect {
                    effect_composited_around_surface: stack
                        .group(group_index)
                        .parent
                        .map(|parent| stack.group(parent).effect),
                    frame_rect: self.raster_rect().to_float(),
                },
                Some(group_index),
            ),
            LayersToComposite::HeldByFrame | LayersToComposite::ShownByWindowServer => {
                (CompositedInto::SurfaceOfFrame, None)
            }
        };
        let mut composite_steps = CompositeSteps::default();
        {
            let compositing_session = &mut composite_steps;
            let plane_geometry = std::cell::OnceCell::new();
            let mut steps = Vec::new();
            visit_compositing_tree(
                stack,
                outermost_group,
                |child| {
                    let CompositeChild::Layer(index) = child else {
                        return None;
                    };
                    let layer = &compositing_of_layers[index.0];
                    (index != stack.base_layer
                        && layers_to_composite.includes(layer)
                        && !self.layer_overlay.hides_layer(&layer.identity))
                    .then_some(layer)
                },
                |step| steps.push(step),
            );
            let mut index = 0;
            while index < steps.len() {
                if let Some(end) = end_of_steps_of_planes(stack, &steps, index) {
                    let geometry = plane_geometry.get_or_init(|| {
                        let state = surface.target_state();
                        let matrix = affine_to_matrix(AffineTransform {
                            values: [
                                state.scale_x,
                                0.0,
                                0.0,
                                state.scale_y,
                                state.translate_x,
                                state.translate_y,
                            ],
                        });
                        PlaneGeometry::new(
                            &frame.frame_inputs.visual_context_tree,
                            frame.frame_inputs.presented_scroll_state_snapshot.device_offsets(),
                            matrix,
                        )
                    });
                    self.composite_planes_sorted_by_depth(
                        geometry,
                        compositing_session,
                        stack,
                        &steps[index..end],
                        damage_rect,
                        composited_filter_read_reach_by_layer,
                    );
                    index = end;
                    continue;
                }
                match steps[index] {
                    CompositionStep::EnterGroup(group) => compositing_session.enter_effect(stack.group(group).effect),
                    CompositionStep::LeaveGroup => compositing_session.leave_effect(),
                    CompositionStep::Composite(compositing) => self.composite_layer(
                        compositing_session,
                        stack,
                        compositing,
                        damage_rect,
                        composited_filter_read_reach_by_layer,
                    ),
                }
                index += 1;
            }
        }
        composite_inside_effects_of_frame(env, surface, frame, composited_into, &composite_steps);
    }

    /// Composites the layers of planes of 3D rendering contexts that `steps` composite, with the effects of the
    /// elements of planes around them, in the order the depth sort of the planes gives, each piece of a plane that
    /// another plane cuts within a clip to that piece.
    fn composite_planes_sorted_by_depth(
        &self,
        geometry: &PlaneGeometry<'_>,
        compositing_session: &mut CompositeSteps,
        stack: &LayerStack,
        steps: &[CompositionStep<&LayerCompositingInFrame>],
        damage_rect: IntRect,
        composited_filter_read_reach_by_layer: &[i32],
    ) {
        let mut layers: Vec<(&LayerCompositingInFrame, Vec<GroupIndex>)> = Vec::new();
        let mut groups = Vec::new();
        for step in steps {
            match step {
                CompositionStep::EnterGroup(group) => groups.push(*group),
                CompositionStep::LeaveGroup => {
                    groups.pop();
                }
                CompositionStep::Composite(compositing) => layers.push((compositing, groups.clone())),
            }
        }
        let content_of_planes: Vec<(SpatialNodeIndex, IntRect)> = layers
            .iter()
            .map(|(compositing, _)| {
                let layer = compositing.layer_in(stack);
                let space = &stack.spaces[layer.placement.raster_space_index.0];
                let reach_in_plane = match (space.raster_root(), compositing.space_to_frame) {
                    (Some(raster_root), _) => {
                        let reach = layer.reach.to_float();
                        FloatRect::new(
                            reach.x / raster_root.raster_scale,
                            reach.y / raster_root.raster_scale,
                            reach.width / raster_root.raster_scale,
                            reach.height / raster_root.raster_scale,
                        )
                    }
                    (None, SpaceToFrame::Offset(offset)) => geometry
                        .bounds_in_node_of_rect_of_raster_pixels(
                            space.anchor,
                            layer.reach.translated(offset.x, offset.y),
                        )
                        .unwrap_or_default(),
                    (None, _) => FloatRect::default(),
                };
                (space.anchor, enclosing_int_rect(reach_in_plane))
            })
            .collect();
        let plan = geometry.depth_sorted_plan_of_planes(&content_of_planes);
        let mut entered: Vec<(GroupIndex, usize)> = Vec::new();
        let mut plane_clip_count = 0;
        let leave_groups_down_to =
            |session: &mut CompositeSteps, entered: &mut Vec<(GroupIndex, usize)>, count: usize| {
                while entered.len() > count {
                    entered.pop();
                    session.leave_effect();
                }
            };
        let groups_entered_shared_with = |entered: &[(GroupIndex, usize)], groups_around_layer: &[GroupIndex]| {
            entered
                .iter()
                .zip(groups_around_layer)
                .take_while(|((entered, _), group)| entered == *group)
                .count()
        };
        for (step_index, step) in plan.steps.iter().enumerate() {
            match *step {
                DepthSortedReplayStep::RunSpan { first_run, run_count } => {
                    for (compositing, groups_around_layer) in
                        &layers[first_run as usize..(first_run + run_count) as usize]
                    {
                        let shared = groups_entered_shared_with(&entered, groups_around_layer);
                        leave_groups_down_to(compositing_session, &mut entered, shared);
                        for &group in &groups_around_layer[shared..] {
                            compositing_session.enter_effect(stack.group(group).effect);
                            entered.push((group, plane_clip_count));
                        }
                        self.composite_layer(
                            compositing_session,
                            stack,
                            compositing,
                            damage_rect,
                            composited_filter_read_reach_by_layer,
                        );
                    }
                }
                DepthSortedReplayStep::PushPlaneClip {
                    vertex_offset,
                    vertex_count,
                } => {
                    let next_layer = plan.steps[step_index + 1..].iter().find_map(|step| match *step {
                        DepthSortedReplayStep::RunSpan { first_run, .. } => Some(first_run as usize),
                        _ => None,
                    });
                    let shared = next_layer.map_or(0, |layer| groups_entered_shared_with(&entered, &layers[layer].1));
                    leave_groups_down_to(compositing_session, &mut entered, shared);
                    let vertex_offset = vertex_offset as usize;
                    compositing_session
                        .push_plane_clip(&plan.vertices[vertex_offset..vertex_offset + vertex_count as usize]);
                    plane_clip_count += 1;
                }
                DepthSortedReplayStep::PopPlaneClip => {
                    let entered_outside_clip = entered
                        .iter()
                        .take_while(|(_, clips_pushed)| *clips_pushed < plane_clip_count)
                        .count();
                    leave_groups_down_to(compositing_session, &mut entered, entered_outside_clip);
                    compositing_session.pop_plane_clip();
                    plane_clip_count -= 1;
                }
            }
        }
        leave_groups_down_to(compositing_session, &mut entered, 0);
    }

    /// Composites what the frame holds of a layer inside the innermost effect `compositing_session` entered.
    fn composite_layer(
        &self,
        compositing_session: &mut CompositeSteps,
        stack: &LayerStack,
        compositing: &LayerCompositingInFrame,
        damage_rect: IntRect,
        composited_filter_read_reach_by_layer: &[i32],
    ) {
        let layer = compositing.layer_in(stack);
        let damage_grown_by_filter_reads = inflated(
            damage_rect,
            composited_filter_read_reach_by_layer
                .get(compositing.layer_index.0)
                .copied()
                .unwrap_or(0),
        );
        if let Some(media) = layer.content.placed_media() {
            if !compositing
                .rect_in_frame(layer.reach, damage_grown_by_filter_reads)
                .is_empty()
            {
                compositing_session.replay_records(media.record_span);
            }
            return;
        }
        let clips_of_layer = CompositeClipsOfRaster {
            rect: compositing.composite_clip,
            rounded_rects: &compositing.rounded_composite_clips,
            paths: &compositing.paths_of_composite_clips,
        };
        let layer_to_frame_offset = match compositing.space_to_frame {
            SpaceToFrame::Offset(offset) => offset,
            SpaceToFrame::Transform(_) | SpaceToFrame::Projective(_) => IntPoint::default(),
        };
        let layer_to_frame_transform = compositing.space_to_frame.matrix();
        for draw in self
            .layers
            .tiles
            .draws_reaching_into(compositing, damage_grown_by_filter_reads)
        {
            match draw {
                TileDraw::TileSurface {
                    surface,
                    every_pixel_is_opaque,
                    rect_in_layer_space,
                    rect_in_surface,
                    ..
                } => compositing_session.draw_raster(
                    surface.painting_surface().as_ffi().cast_mut().cast(),
                    rect_in_surface,
                    rect_in_layer_space.translated(layer_to_frame_offset.x, layer_to_frame_offset.y),
                    clips_of_layer,
                    layer_to_frame_transform,
                    every_pixel_is_opaque,
                ),
                TileDraw::FillOfJoinedOneColorTiles {
                    rect_in_layer_space,
                    color,
                } if color.alpha() != 0 => {
                    compositing_session.fill_rect(
                        rect_in_layer_space.translated(layer_to_frame_offset.x, layer_to_frame_offset.y),
                        color,
                        clips_of_layer,
                        layer_to_frame_transform,
                    );
                }
                TileDraw::FillOfJoinedOneColorTiles { .. } => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::builder::DisplayListBuilder;
    use libcompositing_rust::display_list::commands::{
        ContextRef, EffectNodeIndex, FillRect, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
    };
    use libcompositing_rust::display_list::storage::DisplayListStorage;
    use libcompositing_rust::display_list::tiles::TileCoord;
    use libcompositing_rust::visual_context::{SpatialData, TransformData, TransformDataRole};
    use libgfx_rust::{AffineTransform, CompositingAndBlendingOperator, FloatRect};
    use std::sync::Arc;

    const VIEWPORT: IntRect = IntRect::new(0, 0, 800, 600);

    fn tree_of_viewport() -> Arc<VisualContextTree> {
        Arc::new(VisualContextTree::create(TransformData {
            matrix: FloatMatrix4x4::identity(),
            origin: FloatPoint::default(),
            sorting_context_root_index: None,
            flattens_inherited_transform: false,
            role: TransformDataRole::CssTransform,
            synthetic_plane: false,
            establishes_sorting_context: false,
            bounds: FloatRect::default(),
        }))
    }

    fn display_list_recorded_by(builder: DisplayListBuilder, tree: &Arc<VisualContextTree>) -> Rc<DisplayList> {
        Rc::new(DisplayList::new(
            DisplayListStorage::recorded(&builder.finish(), tree.clone()),
            1,
            tree.structural_epoch,
            None,
            None,
            Default::default(),
        ))
    }

    fn empty_display_list(tree: &Arc<VisualContextTree>) -> Rc<DisplayList> {
        display_list_recorded_by(DisplayListBuilder::new(), tree)
    }

    fn one_layer_of(display_list: &Rc<DisplayList>, viewport_rect: IntRect) -> LayerStack {
        LayerStack::one_layer_replaying_whole_list(
            viewport_rect,
            display_list.storage().run_count(),
            None,
            LayeringObstacles::default(),
        )
    }

    fn frame_keeps_what_frames_kept_of_the_stack(
        layers: &mut ContextLayers,
        layer_plan: Option<&LayerPlan>,
        display_list: &Rc<DisplayList>,
        one_layer: LayerStack,
    ) -> bool {
        !layers.take_stack_of_frame(layer_plan, display_list, |_| one_layer, 1, None)
    }

    // Frames distinguish stack objects even where their plans have the same content.
    fn plan_and_copy(display_list: &Rc<DisplayList>, tree: &Arc<VisualContextTree>) -> (LayerPlan, LayerPlan) {
        let plan = LayerPlan {
            inputs: Arc::new(
                libcompositing_rust::display_list::layers::planning::InputsOfLayerPlan::new(
                    display_list.storage().clone(),
                    tree.clone(),
                    Arc::default(),
                    &[],
                    VIEWPORT,
                ),
            ),
            stack: Arc::new(one_layer_of(display_list, VIEWPORT)),
            nodes_whose_scroll_offset_plan_reads: Arc::default(),
            note_lines: Arc::default(),
        };
        let plan_copy = LayerPlan {
            stack: Arc::new((*plan.stack).clone()),
            ..plan.clone()
        };
        (plan, plan_copy)
    }

    #[test]
    fn frames_keep_what_they_kept_of_a_stack_only_while_they_draw_with_the_same_plan() {
        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let (plan, plan_copy) = plan_and_copy(&display_list, &tree);
        let mut layers = ContextLayers::default();
        let one_layer = || one_layer_of(&display_list, VIEWPORT);
        let mut keeps =
            |layer_plan| frame_keeps_what_frames_kept_of_the_stack(&mut layers, layer_plan, &display_list, one_layer());
        assert!(!keeps(Some(&plan)));
        assert!(keeps(Some(&plan)));
        assert!(!keeps(Some(&plan_copy)));
        assert!(!keeps(None));
        assert!(keeps(None));
        assert!(!keeps(Some(&plan_copy)));
    }

    #[test]
    fn frames_of_one_layer_keep_their_stack_only_while_it_is_the_same() {
        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let another_display_list = empty_display_list(&tree);
        let resized_viewport = IntRect::new(0, 0, 400, 300);
        let mut layers = ContextLayers::default();
        let mut keeps = |display_list: &Rc<DisplayList>, viewport_rect: IntRect| {
            let one_layer = one_layer_of(display_list, viewport_rect);
            frame_keeps_what_frames_kept_of_the_stack(&mut layers, None, display_list, one_layer)
        };
        assert!(!keeps(&display_list, VIEWPORT));
        assert!(keeps(&display_list, VIEWPORT));
        assert!(!keeps(&another_display_list, VIEWPORT));
        assert!(!keeps(&another_display_list, resized_viewport));
        assert!(keeps(&another_display_list, resized_viewport));
    }

    #[test]
    fn a_new_stack_keeps_the_geometries_of_spaces_at_the_same_anchors() {
        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let resized_viewport = IntRect::new(0, 0, 400, 300);
        let mut layers = ContextLayers::default();
        layers.take_stack_of_frame(None, &display_list, |_| one_layer_of(&display_list, VIEWPORT), 1, None);
        let live_stack = layers.live_stack.as_mut().expect("the frame took a stack");
        let geometry = live_stack.geometries_of_spaces(&tree, &[]).remove(0);

        assert!(layers.take_stack_of_frame(
            None,
            &display_list,
            |_| one_layer_of(&display_list, resized_viewport),
            1,
            None,
        ));
        let resized = layers.live_stack.as_mut().expect("the frame took a stack");
        assert!(Rc::ptr_eq(&resized.geometries_of_spaces(&tree, &[])[0], &geometry));
    }

    // A red plane in front of a blue plane that covers the viewport, though the red plane comes first in the list, as
    // `transform-style: preserve-3d` and `translateZ()` make them.
    fn planes_sorted_by_depth() -> (Arc<VisualContextTree>, Rc<DisplayList>) {
        let mut tree = (*tree_of_viewport()).clone();
        let plane = |tree: &mut VisualContextTree,
                     parent: SpatialNodeIndex,
                     sorting_context_root: Option<SpatialNodeIndex>,
                     matrix: FloatMatrix4x4| {
            tree.append_spatial(
                SpatialData::Transform(TransformData {
                    matrix,
                    origin: FloatPoint::default(),
                    sorting_context_root_index: sorting_context_root,
                    flattens_inherited_transform: false,
                    role: TransformDataRole::CssTransform,
                    synthetic_plane: false,
                    establishes_sorting_context: sorting_context_root.is_none(),
                    bounds: VIEWPORT.to_float(),
                }),
                parent,
            )
        };
        let context_root = plane(&mut tree, VISUAL_VIEWPORT_NODE_INDEX, None, FloatMatrix4x4::identity());
        let mut moved_forward = FloatMatrix4x4::identity();
        moved_forward.elements[2][3] = 10.0;
        let red_plane = plane(&mut tree, context_root, Some(context_root), moved_forward);
        let blue_plane = plane(&mut tree, context_root, Some(context_root), FloatMatrix4x4::identity());
        let tree = Arc::new(tree);
        let mut builder = DisplayListBuilder::new();
        for (spatial, color) in [
            (red_plane, Color::from_rgb(255, 0, 0)),
            (blue_plane, Color::from_rgb(0, 0, 255)),
        ] {
            builder.append(
                &FillRect {
                    rect: VIEWPORT,
                    color,
                    compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    background_color_animation_effect: EffectNodeIndex::NONE,
                },
                &[],
                ContextRef {
                    spatial,
                    ..ContextRef::default()
                },
            );
        }
        let display_list = display_list_recorded_by(builder, &tree);
        (tree, display_list)
    }

    #[test]
    fn frames_of_one_layer_look_at_a_list_and_a_tree_once_for_what_keeps_tiles_from_replaying_part_of_it() {
        let (tree, display_list) = planes_sorted_by_depth();
        let mut layers = ContextLayers::default();
        let stack = layers.one_layer_stack_of_frame(&display_list, &tree, VIEWPORT);
        assert!(stack.one_layer_list_cannot_tell_which_records_show_in_tile());

        // The list and the tree are looked at once for the frames that draw them.
        let obstacles_of_list_and_tree = stack.layering_obstacles;
        layers
            .layering_obstacles_of_one_layer_frames
            .as_mut()
            .expect("the obstacles of the list and the tree are kept")
            .obstacles
            .sorts_planes_by_depth = false;
        let stack_of_next_frame = layers.one_layer_stack_of_frame(&display_list, &tree, VIEWPORT);
        assert!(!stack_of_next_frame.layering_obstacles.sorts_planes_by_depth);
        let another_tree = Arc::new((*tree).clone());
        let stack_of_another_tree = layers.one_layer_stack_of_frame(&display_list, &another_tree, VIEWPORT);
        assert_eq!(stack_of_another_tree.layering_obstacles, obstacles_of_list_and_tree);
    }

    // A frame of a pinch that zooms twice as far in as the raster, and pans by 100 by 50 device pixels of the frame.
    #[test]
    fn a_frame_that_scales_the_raster_shows_and_keeps_the_tiles_of_what_it_shows_of_the_raster() {
        let raster_to_frame = AffineTransform::new(2.0, 0.0, 0.0, 2.0, -100.0, -50.0);
        let shown = SpaceToFrame::Transform(raster_to_frame).rect_in_space(VIEWPORT);
        assert_eq!(shown, IntRect::new(50, 25, 400, 300));
        assert_eq!(
            rect_of_kept_tiles(RasterSpaceIndex::VIEWPORT, shown, VIEWPORT, shown, 0),
            shown
        );
        // A space that the frame composites at an offset goes through the scale of the frame as well.
        let space_to_frame = space_to_frame_through(raster_to_frame, SpaceToFrame::Offset(IntPoint { x: 10, y: 20 }));
        assert_eq!(
            space_to_frame.rect_in_frame(IntRect::new(0, 0, 10, 10)),
            IntRect::new(-80, -10, 20, 20)
        );
    }

    // A spinner that the compositor rotates, whose label a new list makes shorter.
    #[test]
    fn a_layer_moved_by_an_animated_transform_damages_what_it_showed_in_the_frame_before() {
        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let short_label = IntRect::new(0, 0, 100, 20);
        let long_label = IntRect::new(0, 0, 300, 20);
        // The one layer of the stack reaches as far as the short label.
        let stack = one_layer_of(&display_list, short_label);
        let composited_at = |y: f32| LayerCompositingInFrame {
            layer_index: LayerIndex(0),
            identity: stack.layer(LayerIndex(0)).identity,
            space_to_frame: SpaceToFrame::Transform(AffineTransform::new(1.0, 0.0, 0.0, 1.0, 100.0, y)),
            composite_clip: None,
            rounded_composite_clips: Vec::new(),
            paths_of_composite_clips: Vec::new(),
            presentation: LayerPresentation::HeldByFrame,
        };
        let (latest, current) = (composited_at(100.0), composited_at(200.0));
        let layer_update = layer_update_of(Arc::new(stack), vec![current.clone()], Vec::new());
        // The frame before held the tiles of the long label.
        let damage = damage_of_layers_moved_by_animated_transforms(
            std::slice::from_ref(&latest),
            |_| long_label,
            &layer_update,
            VIEWPORT,
        )
        .expect("only an animated transform moved the layer");
        assert!(damage.contains_rect(latest.rect_in_frame(long_label, VIEWPORT)));
        assert!(damage.contains_rect(current.rect_in_frame(short_label, VIEWPORT)));
    }

    // A plane of 200 by 100 pixels whose far side recedes in perspective: a point at x of the plane lands at
    // (x + 100) / (1 + x / 1000), so the plane's horizon is at x = 1000 of the frame.
    #[test]
    fn a_plane_composited_in_perspective_shows_and_damages_where_it_projects() {
        let receding = |offset: f32| {
            SpaceToFrame::Projective(FloatMatrix4x4 {
                elements: [
                    [1.0, 0.0, 0.0, offset],
                    [0.0, 1.0, 0.0, offset],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.001, 0.0, 0.0, 1.0],
                ],
            })
        };
        let plane = IntRect::new(0, 0, 200, 100);
        assert_eq!(receding(100.0).rect_in_frame(plane), IntRect::new(100, 83, 150, 117));
        assert!(
            receding(100.0)
                .rect_in_space(IntRect::new(100, 83, 150, 117))
                .contains_rect(plane)
        );
        // Past the horizon the frame shows no point of the plane in front of the eye, so the frame can show any of it.
        assert!(receding(100.0).rect_in_space(IntRect::new(900, 0, 200, 100)).width > 1_000_000);

        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let stack = one_layer_of(&display_list, plane);
        let composited_at = |offset: f32| LayerCompositingInFrame {
            layer_index: LayerIndex(0),
            identity: stack.layer(LayerIndex(0)).identity,
            space_to_frame: receding(offset),
            composite_clip: None,
            rounded_composite_clips: Vec::new(),
            paths_of_composite_clips: Vec::new(),
            presentation: LayerPresentation::HeldByFrame,
        };
        let (latest, current) = (composited_at(100.0), composited_at(300.0));
        let layer_update = layer_update_of(Arc::new(stack), vec![current.clone()], Vec::new());
        let damage = damage_of_layers_moved_by_animated_transforms(
            std::slice::from_ref(&latest),
            |_| plane,
            &layer_update,
            VIEWPORT,
        )
        .expect("only the matrix of the plane changed");
        assert!(damage.contains_rect(latest.rect_in_frame(plane, VIEWPORT)));
        assert!(damage.contains_rect(current.rect_in_frame(plane, VIEWPORT)));
    }

    // The layer update of a frame that shows no tiles, of a stack whose layers it each composites.
    fn layer_update_of(
        stack: Arc<LayerStack>,
        compositing_of_layers: Vec<LayerCompositingInFrame>,
        read_reaches_of_composited_effects_in_frame: Vec<IntRect>,
    ) -> LayerUpdate {
        LayerUpdate {
            shown_tiles_by_layer: compositing_of_layers.iter().map(|_| Vec::new()).collect(),
            composited_filter_read_reach_by_layer: vec![0; compositing_of_layers.len()],
            composite_offsets: Vec::new(),
            spaces_to_frame: Vec::new(),
            layers: PaintedLayers {
                stack,
                compositing_of_layers,
                precomposited_effects: Vec::new(),
                window_server_placements_of_media: WindowServerPlacementsOfMedia::default(),
                window_server_placements_of_effects: WindowServerPlacementsOfEffects::default(),
                window_server_compositing: Err(WhyMediaIsReplayed::ContextBelongsToNoRemoteLayer),
                raster_to_frame: None,
                content_hash_by_composited_node: HashMap::new(),
                media_replayed_by_identity: HashMap::new(),
            },
            read_reaches_of_composited_effects_in_frame,
            frame_allows_lcd_text: false,
            media_shown_by_window_server_changed: false,
            work_counts: FrameWorkCounts::default(),
        }
    }

    fn layer_update_with_read_reaches(read_reaches_of_composited_effects_in_frame: Vec<IntRect>) -> LayerUpdate {
        let stack = one_layer_of(&empty_display_list(&tree_of_viewport()), VIEWPORT);
        layer_update_of(Arc::new(stack), Vec::new(), read_reaches_of_composited_effects_in_frame)
    }

    // Composited effects whose reads overlap in a chain, listed from the far end of the chain, so that each pass over
    // them grows the damage by one more.
    #[test]
    fn damage_grows_over_a_long_chain_of_what_composited_effects_read_in_a_bounded_number_of_passes() {
        let chain_of_reads = |length: i32| -> Vec<IntRect> {
            (0..length)
                .rev()
                .map(|index| IntRect::new(10 + index * 10, 0, 15, 10))
                .collect()
        };
        let damage = IntRect::new(0, 0, 12, 10);
        let read_apart = IntRect::new(500, 500, 10, 10);
        let mut short_chain = chain_of_reads(3);
        short_chain.push(read_apart);
        let grown = layer_update_with_read_reaches(short_chain).damage_grown_over_what_composited_effects_read(damage);
        assert_eq!(grown, IntRect::new(0, 0, 45, 10));

        let length = 4 * MAXIMUM_PASSES_GROWING_DAMAGE_OVER_WHAT_COMPOSITED_EFFECTS_READ as i32;
        let long_chain = chain_of_reads(length);
        let grown =
            layer_update_with_read_reaches(long_chain.clone()).damage_grown_over_what_composited_effects_read(damage);
        assert!(long_chain.iter().all(|read| grown.contains_rect(*read)));
        assert!(
            layer_update_with_read_reaches(long_chain).damage_grown_over_what_composited_effects_read(read_apart)
                == read_apart
        );
    }

    // The squares of a checkerboard, light ones first, as layers above would leave them, split what they leave of a
    // tile into many parts before the dark ones cover the rest.
    #[test]
    fn a_tile_that_rects_cover_only_after_splitting_it_into_many_parts_is_not_hidden() {
        let tile = IntRect::new(0, 0, 512, 512);
        let squares_of_color = |color: i32| {
            (0..32)
                .flat_map(|row| (0..32).map(move |column| (row, column)))
                .filter(move |(row, column)| (row + column) % 2 == color)
                .map(|(row, column)| IntRect::new(column * 16, row * 16, 16, 16))
        };
        let checkerboard: Vec<IntRect> = squares_of_color(0).chain(squares_of_color(1)).collect();
        assert!(!rect_is_covered_by_union_of(tile, &checkerboard));
        assert!(rect_is_covered_by_union_of(
            tile,
            &[IntRect::new(0, 0, 300, 512), IntRect::new(200, 0, 312, 512)]
        ));
    }

    // A frame from another process can composite many effects that each read past each of their pixels.
    #[test]
    fn tiles_are_tested_against_the_bounds_of_what_composited_effects_read_past_a_bound() {
        let reads: Vec<IntRect> = (0..MAXIMUM_COMPOSITED_EFFECT_READS_TESTED_ONE_BY_ONE as i32)
            .map(|index| IntRect::new(index * 10, 0, 5, 5))
            .collect();
        assert_eq!(*composited_effect_reads_tiles_are_tested_against(&reads), reads[..]);
        let mut reads_past_bound = reads;
        reads_past_bound.push(IntRect::new(0, 1000, 5, 5));
        let tested = composited_effect_reads_tiles_are_tested_against(&reads_past_bound);
        assert_eq!(tested.len(), 1);
        assert!(reads_past_bound.iter().all(|read| tested[0].contains_rect(*read)));
    }

    // Many layers that each hold a fill of the whole viewport, of one color or not, or many small fills.
    #[test]
    fn a_frame_drawn_with_a_plan_shows_tiles_of_any_color_up_to_a_budget_of_pixels_and_of_tiles() {
        // A viewport of 800 by 600 pixels touches at most 2 by 3 cells.
        let cells_shown_most = MAXIMUM_LAYERS_OF_TILES_A_PLAN_SHOWS * 6;
        let whole_cell = TileCoord::new(0, 0).cell_rect();
        let one_pixel = IntRect::new(0, 0, 1, 1);
        let one_color = TileCoverage::OneColor(Color::from_rgb(255, 255, 255));
        for coverage in [TileCoverage::Opaque, TileCoverage::Unknown, one_color] {
            let mut budget_of_whole_cells = TileBudgetOfFrame::within(VIEWPORT);
            assert!((0..cells_shown_most).all(|_| budget_of_whole_cells.takes_tile(whole_cell, coverage)));
            assert!(!budget_of_whole_cells.takes_tile(one_pixel, coverage));
        }
        let mut budget_of_small_tiles_with_surfaces = TileBudgetOfFrame::within(VIEWPORT);
        assert!(
            (0..cells_shown_most)
                .all(|_| budget_of_small_tiles_with_surfaces.takes_tile(one_pixel, TileCoverage::Unknown))
        );
        assert!(!budget_of_small_tiles_with_surfaces.takes_tile(one_pixel, TileCoverage::Unknown));
        let tiles_shown_most = MAXIMUM_TILES_A_PLAN_SHOWS_PER_CELL_ONE_LAYER_SHOWS * 6;
        let mut budget_of_small_tiles_of_one_color = TileBudgetOfFrame::within(VIEWPORT);
        assert!((0..tiles_shown_most).all(|_| budget_of_small_tiles_of_one_color.takes_tile(one_pixel, one_color)));
        assert!(!budget_of_small_tiles_of_one_color.takes_tile(one_pixel, one_color));
    }

    #[test]
    fn a_plan_whose_frame_shows_more_tiles_than_a_frame_may_is_drawn_as_one_layer_until_another_plan_comes() {
        let tree = tree_of_viewport();
        let display_list = empty_display_list(&tree);
        let (plan, plan_copy) = plan_and_copy(&display_list, &tree);
        let mut layers = ContextLayers::default();
        layers.take_stack_of_frame(
            Some(&plan),
            &display_list,
            |_| unreachable!("a frame drawn with a plan takes its stack"),
            1,
            None,
        );
        assert!(!layers.plan_shows_too_many_tiles(&plan, 1));
        layers.draw_plan_of_frames_as_one_layer();
        assert!(layers.plan_shows_too_many_tiles(&plan, 1));
        assert!(!layers.plan_shows_too_many_tiles(&plan, 2));
        assert!(!layers.plan_shows_too_many_tiles(&plan_copy, 1));
    }

    // An iframe smaller than a cell shows a whole cell of each layer whose space it scrolls.
    #[test]
    fn the_tiles_of_a_viewport_smaller_than_a_cell_are_counted_in_whole_cells() {
        assert_eq!(cells_one_layer_shows_at_most(IntRect::new(0, 0, 1, 1)), 1);
        assert_eq!(cells_one_layer_shows_at_most(IntRect::new(0, 0, 100, 40)), 4);
        assert_eq!(cells_one_layer_shows_at_most(IntRect::new(0, 0, 1500, 1)), 3);
        assert_eq!(cells_one_layer_shows_at_most(VIEWPORT), 6);
        assert_eq!(cells_one_layer_shows_at_most(IntRect::new(0, 0, 2049, 513)), 6);
    }
}
