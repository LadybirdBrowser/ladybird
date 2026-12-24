/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The content hashes of a painted layer’s tiles, which alone decide whether a tile is rastered again.
//!
//! A tile's content hash covers what it holds: the records of the layer that can show in it, as the geometry of the
//! layer's raster space places their visual contexts, and the frame state those records read. A chunk is placed once for
//! each placement of the contexts of its runs, and the placement is cached on the chunk for every list that names it. A
//! layer bound to another list or geometry bins its tiles again, and a tile that holds what it held before gets the
//! content hash it had before.

use super::builder::read_command;
use super::commands::{
    ClipNodeIndex, ContextRef, DisplayListCommandType, DrawCompositedContext, EffectNodeIndex, PaintCaret,
    PaintScrollBar, SpatialNodeIndex,
};
use super::effect_geometry::{
    FiltersOfEffects, LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS, backdrop_filter_read_reach,
    filter_read_reach_in_device_pixels, nearest_effects_at_or_above_where, spreading_filter_of,
};
use super::layers::planning::PlacedMedia;
use super::layers::{LayerContent, LayerIndex, LayerStack};
use super::nested_records::for_each_command_including_nested;
use super::placement::{
    ANTIALIASING_MARGIN_IN_DEVICE_PIXELS, CachedNodeValues, DepthSorting, FiltersAndClipsOfList, RasterSpaceGeometry,
    enclosing_int_rect_within_extent_limit, is_finite_rect,
};
use super::reach::Reach;
use super::replay::{
    ScrollbarPart, ScrollbarShownByFrame, caret_is_visible_at_time, scrollbar_presented_by_frame,
    scrollbar_shown_by_frame,
};
use super::storage::{ChunkIndexInList, DisplayListStorage, ListChunk, ListPosition, ListSpan, RunIndexInChunk};
use super::summary::{LiveContent, live_content_of};
use super::tiles::{CellRange, TileCoord, entries_within, for_each_entry_within, with_tile_border};
use super::window_server_placement::RoundedRect;
use crate::display_list::commands::{CanvasId, CompositorContextId, ImageFrameResourceId, VideoSinkHandle};
use crate::fast_hash::FastMap;
use crate::visual_context::{
    ClipData, ClipNodeData, EffectNode, EffectNodeData, SpatialNodeTransforms, VisualContextTree,
    WorldTransformsWorkedOutAsRead, device_offset_for_index,
};
use foldhash::fast::{FixedState, FoldHasher};
use libgfx_rust::{Color, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect, IntRect};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::sync::Arc;

mod chunk_placement;
mod coverage;

pub(crate) use chunk_placement::ChunkRecord;
pub use chunk_placement::{ChunkPlacedInRasterSpace, PlacedRecordRangeIndex, RecordIndexInChunk, RecordTable};
use chunk_placement::{PlacedRecordRange, background_color_animation_effect_of};
pub use coverage::TileCoverage;

pub type ContentHash = u128;

const LOW_HALF_SEED: u64 = 0x243f_6a88_85a3_08d3;
const HIGH_HALF_SEED: u64 = 0x1319_8a2e_0370_7344;
// The farthest past its cell that a tile is rastered, in device pixels. A tile whose backdrop filters read farther takes
// how far as not known, which keeps the rects that rastering inflates by it within the limits of an `IntRect`.
const LARGEST_RASTER_MARGIN_IN_DEVICE_PIXELS: i32 = 4 * LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS as i32;

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameStateHash {
    hash: ContentHash,
    draws_image_with_gain_map: bool,
}

struct ContentHasher {
    low: FoldHasher<'static>,
    high: FoldHasher<'static>,
    draws_image_with_gain_map: bool,
}

impl ContentHasher {
    fn new() -> Self {
        Self {
            low: FixedState::with_seed(LOW_HALF_SEED).build_hasher(),
            high: FixedState::with_seed(HIGH_HALF_SEED).build_hasher(),
            draws_image_with_gain_map: false,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        self.low.write(bytes);
        self.high.write(bytes);
    }

    fn write_u64(&mut self, value: u64) {
        self.low.write_u64(value);
        self.high.write_u64(value);
    }

    fn write_u32(&mut self, value: u32) {
        self.low.write_u32(value);
        self.high.write_u32(value);
    }

    fn write_i32(&mut self, value: i32) {
        self.write_u32(value as u32);
    }

    fn write_bool(&mut self, value: bool) {
        self.write_u32(u32::from(value));
    }

    fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    fn write_content_hash(&mut self, content_hash: ContentHash) {
        self.write_u64(content_hash as u64);
        self.write_u64((content_hash >> 64) as u64);
    }

    fn write_int_rect(&mut self, rect: IntRect) {
        self.write_i32(rect.x);
        self.write_i32(rect.y);
        self.write_i32(rect.width);
        self.write_i32(rect.height);
    }

    fn write_float_rect(&mut self, rect: FloatRect) {
        self.write_f32(rect.x);
        self.write_f32(rect.y);
        self.write_f32(rect.width);
        self.write_f32(rect.height);
    }

    fn write_float_point(&mut self, point: FloatPoint) {
        self.write_f32(point.x);
        self.write_f32(point.y);
    }

    fn write_matrix(&mut self, matrix: &FloatMatrix4x4) {
        for row in &matrix.elements {
            for value in row {
                self.write_f32(*value);
            }
        }
    }

    fn write_corner_radii(&mut self, corner_radii: &libgfx_rust::CornerRadii) {
        for corner in [
            corner_radii.top_left,
            corner_radii.top_right,
            corner_radii.bottom_right,
            corner_radii.bottom_left,
        ] {
            self.write_i32(corner.horizontal_radius);
            self.write_i32(corner.vertical_radius);
        }
    }

    fn write_frame_state(&mut self, frame_state: FrameStateHash) {
        self.write_content_hash(frame_state.hash);
        self.draws_image_with_gain_map |= frame_state.draws_image_with_gain_map;
    }

    fn finish_frame_state(&self) -> FrameStateHash {
        FrameStateHash {
            hash: self.finish(),
            draws_image_with_gain_map: self.draws_image_with_gain_map,
        }
    }

    fn finish(&self) -> ContentHash {
        (u128::from(self.high.finish()) << 64) | u128::from(self.low.finish())
    }
}

pub trait LiveContentVersions {
    fn canvas_content_generation(&self, canvas: CanvasId) -> u64;
    fn video_frame_id(&self, video_sink: VideoSinkHandle) -> Option<u64>;
    fn image_frame_pixel_generation(&self, image_frame: ImageFrameResourceId) -> Option<u64>;
    fn image_frame_has_gain_map(&self, _image_frame: ImageFrameResourceId) -> bool {
        false
    }
    fn nested_context_frame_generation(&self, nested_context: CompositorContextId) -> Option<u64>;
}

#[derive(Clone, Copy)]
pub struct FrameStateReadByReplay<'a> {
    pub scrollbars: &'a [ScrollbarShownByFrame],
    pub time_ns: i64,
    pub live_content: &'a dyn LiveContentVersions,
}

#[derive(Clone, Copy)]
pub struct LayerRasterSettings {
    pub raster_space_identity: u64,
    pub clear_color: Color,
    pub root_group_color: Color,
    pub allows_lcd_text: bool,
}

impl LayerRasterSettings {
    pub fn content_hash(&self) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.write_u64(self.raster_space_identity);
        hasher.write_u32(self.clear_color.0);
        hasher.write_u32(self.root_group_color.0);
        hasher.write_bool(self.allows_lcd_text);
        hasher.finish()
    }
}

pub struct TileKeyingOfList<'a> {
    display_list: &'a DisplayListStorage,
    tree: &'a VisualContextTree,
    frame_state: FrameStateReadByReplay<'a>,
    // Worked out on first use, as most frames bind no layer and key no tile.
    depth_sorting: OnceCell<Arc<DepthSorting>>,
    has_backdrop_filter: OnceCell<bool>,
    filters_of_effects: OnceCell<FiltersOfEffects>,
    filters_inside_composited_effects: OnceCell<FiltersOfEffects>,
    tree_sorts_planes_by_depth: bool,
    frame_state_hash: FrameStateHash,
    innermost_composited_effect_by_effect_index: Vec<EffectNodeIndex>,
    /// Per effect, the nearest effect at or around it that the compositor composites or that is not a plain group,
    /// once the coverage of a tile asks.
    nearest_composited_or_not_plain_effect_by_effect_index: OnceCell<Vec<EffectNodeIndex>>,
    /// Per effect, the nearest effect at or around it that the compositor composites or whose blend mode can lower the
    /// alpha of what is below it, once the coverage of a tile asks.
    nearest_composited_or_alpha_lowering_effect_by_effect_index: OnceCell<Vec<EffectNodeIndex>>,
    /// Per effect, the nearest mask at or around it whose content reads frame state hashed for the list, once the
    /// binding of a layer asks.
    nearest_mask_with_content_reading_frame_state_hashed_for_the_list_by_effect_index: OnceCell<Vec<EffectNodeIndex>>,
}

impl<'a> TileKeyingOfList<'a> {
    /// Prepares keying the tiles of a frame's list, of which `stack` was worked out.
    pub fn new(
        display_list: &'a DisplayListStorage,
        tree: &'a VisualContextTree,
        stack: &LayerStack,
        frame_state: FrameStateReadByReplay<'a>,
    ) -> Self {
        let mut is_composited_by_effect_index = vec![false; tree.effect_nodes.len()];
        for composited in stack.groups() {
            is_composited_by_effect_index[composited.effect.0 as usize] = true;
        }
        let innermost_composited_effect_by_effect_index =
            nearest_effects_at_or_above_where(tree, |effect, _| is_composited_by_effect_index[effect.0 as usize]);
        Self {
            display_list,
            tree,
            frame_state,
            depth_sorting: OnceCell::new(),
            has_backdrop_filter: OnceCell::new(),
            filters_of_effects: OnceCell::new(),
            filters_inside_composited_effects: OnceCell::new(),
            tree_sorts_planes_by_depth: stack.layering_obstacles.sorts_planes_by_depth,
            frame_state_hash: frame_state_hash_of(display_list, stack, &frame_state),
            innermost_composited_effect_by_effect_index,
            nearest_composited_or_not_plain_effect_by_effect_index: OnceCell::new(),
            nearest_composited_or_alpha_lowering_effect_by_effect_index: OnceCell::new(),
            nearest_mask_with_content_reading_frame_state_hashed_for_the_list_by_effect_index: OnceCell::new(),
        }
    }

    /// The record that declares the content the mask `mask_effect` composites, with its chunk, if the list holds one.
    fn record_declaring_content_of_mask(
        &self,
        mask_effect: EffectNodeIndex,
    ) -> Option<(&'a ListChunk, &'a ChunkRecord)> {
        let position = self.display_list.declaration_of_mask_content(mask_effect)?;
        let chunk = self.display_list.chunk(position.chunk_index);
        let table = chunk.record_table();
        let record_index = table
            .record_indices_between_offsets(position.offset, position.offset + 1)
            .start;
        Some((chunk, table.record(record_index)))
    }

    /// Replaying a layer can read frame state in its own records or in the content of an enclosing mask.
    fn held_runs_read_frame_state_hashed_for_the_list(&self, held_chunks: &[ChunkHeldByLayer]) -> bool {
        if held_chunks
            .iter()
            .any(|held| held.placement.reads_frame_state_hashed_for_the_list)
        {
            return true;
        }
        if self.display_list.summary().mask_declarations.is_empty() {
            return false;
        }
        let nearest_mask_by_effect_index = self
            .nearest_mask_with_content_reading_frame_state_hashed_for_the_list_by_effect_index
            .get_or_init(|| {
                nearest_effects_at_or_above_where(self.tree, |effect, node| {
                    matches!(node.data, EffectNodeData::Mask(_))
                        && self
                            .record_declaring_content_of_mask(effect)
                            .is_some_and(|(_, record)| record.reads_frame_state_hashed_for_the_list())
                })
            });
        held_chunks.iter().any(|held| {
            let runs = self.display_list.chunk(held.chunk_index).runs();
            held.placement.runs.iter().any(|placed| {
                let effect = runs[placed.run_index.0 as usize].context.effect;
                nearest_mask_by_effect_index
                    .get(effect.0 as usize)
                    .is_some_and(|mask| !mask.is_none())
            })
        })
    }

    fn depth_sorting(&self) -> &DepthSorting {
        self.depth_sorting
            .get_or_init(|| self.display_list.depth_sorting(self.tree))
    }

    fn filters_of_effects(&self) -> &FiltersOfEffects {
        self.filters_of_effects
            .get_or_init(|| FiltersOfEffects::of(self.tree, None, false))
    }

    fn filters_inside_composited_effects(&self) -> &FiltersOfEffects {
        self.filters_inside_composited_effects.get_or_init(|| {
            FiltersOfEffects::of(
                self.tree,
                Some(&self.innermost_composited_effect_by_effect_index),
                false,
            )
        })
    }

    fn depth_sorting_root(&self, spatial: SpatialNodeIndex) -> Option<SpatialNodeIndex> {
        if !self.tree_sorts_planes_by_depth {
            return None;
        }
        self.depth_sorting().root_of_context_sorting_planes_by_depth(spatial)
    }

    fn compositor_composites(&self, effect: EffectNodeIndex) -> bool {
        self.innermost_composited_effect_by_effect_index[effect.0 as usize] == effect
    }
}

// Hashes what the frame shows of `content`, which the command of `payload` draws: the version of a canvas, video, image
// or nested context, whether a caret shows, and where the thumb of a scroll bar is, how far it grows and how much it
// fades.
fn write_live_content_shown_by_frame(
    hasher: &mut ContentHasher,
    frame_state: &FrameStateReadByReplay<'_>,
    content: LiveContent,
    command_type: DisplayListCommandType,
    payload: &[u8],
) {
    let live_content = frame_state.live_content;
    match content {
        LiveContent::Canvas(canvas) => hasher.write_u64(live_content.canvas_content_generation(canvas)),
        LiveContent::VideoFrame(video_sink) => {
            hasher.write_u64(live_content.video_frame_id(video_sink).unwrap_or(u64::MAX));
        }
        LiveContent::ImageFrame(image_frame) => {
            hasher.write_u64(
                live_content
                    .image_frame_pixel_generation(image_frame)
                    .unwrap_or(u64::MAX),
            );
            hasher.draws_image_with_gain_map |= matches!(
                command_type,
                DisplayListCommandType::DrawScaledDecodedImageFrame
                    | DisplayListCommandType::DrawRepeatedDecodedImageFrame
            ) && live_content.image_frame_has_gain_map(image_frame);
        }

        LiveContent::CompositedContext(nested_context) => hasher.write_u64(
            live_content
                .nested_context_frame_generation(nested_context)
                .unwrap_or(u64::MAX),
        ),
        LiveContent::Caret => hasher.write_bool(caret_is_visible_at_time(
            &read_command::<PaintCaret>(payload),
            frame_state.time_ns,
        )),
        LiveContent::ScrollBar { .. } => {
            match scrollbar_shown_by_frame(frame_state.scrollbars, &read_command::<PaintScrollBar>(payload)) {
                Some(scrollbar) => {
                    hasher.write_u32(1);
                    write_scrollbar_shown_by_frame(hasher, scrollbar);
                }
                None => hasher.write_u32(2),
            }
        }
    }
}

fn write_scrollbar_shown_by_frame(hasher: &mut ContentHasher, scrollbar: &ScrollbarShownByFrame) {
    hasher.write_float_rect(scrollbar.gutter_rect);
    hasher.write_float_rect(scrollbar.thumb_rect);
    hasher.write_f32(scrollbar.expansion);
    hasher.write_f32(scrollbar.opacity);
}

// The hash of what the frame shows of the live content that the records of layers draw, which the tiles of a layer that
// holds such records read. Live content with a layer of its own is in no layer, so a blinking caret or a moving thumb
// with a layer keys no tile anew.
fn frame_state_hash_of(
    display_list: &DisplayListStorage,
    stack: &LayerStack,
    frame_state: &FrameStateReadByReplay<'_>,
) -> FrameStateHash {
    // Packing may combine painted runs, but it emits media layers in the order of the live records.
    let mut records_with_layers = stack
        .layers()
        .filter_map(|layer| layer.content.placed_media().map(|media| media.record_span.begin))
        .peekable();
    let mut hasher = ContentHasher::new();
    for draw in &display_list.summary().live_content_records {
        let position = draw.record.position;
        if records_with_layers.next_if_eq(&position).is_some() {
            continue;
        }
        let (header, payload) = display_list
            .chunk(position.chunk_index)
            .record_at(position.offset + draw.draw_offset_in_record);
        write_live_content_shown_by_frame(&mut hasher, frame_state, draw.content, header.command_type, payload);
    }
    debug_assert!(records_with_layers.next().is_none());
    hasher.finish_frame_state()
}

struct BackdropReadInLayer {
    first_record_position: ListPosition,
    region_reach: Reach<IntRect>,
    backdrop_read_reach: Reach<IntRect>,
    read_reach_in_device_pixels: Option<i32>,
    spread_past_region_in_device_pixels: i32,
    /// The rect that the filter reads its backdrop within however far it reaches, where it reads past a pixel only
    /// through blurs that mirror at the edge of its region.
    reads_backdrop_only_within: Option<IntRect>,
}

// The most backdrop reads that a layer follows one by one, and the most passes over them that follow the reach of
// content through reads that read one another. Past either, content that a backdrop read can reach reaches the regions
// of every backdrop read of the layer, and the cells those regions touch take what their tiles read as not known.
const MAXIMUM_BACKDROP_READS_A_BAND_FOLLOWS_ONE_BY_ONE: usize = 64;
const MAXIMUM_PASSES_OVER_BACKDROP_READS: usize = 8;

/// The backdrop reads of the tiles of a layer, in the order that a replay enters their effects: the paint order of their
/// first records, and an effect before the effects inside it.
struct BackdropReadsOfLayer {
    reads_in_paint_order: Vec<BackdropReadInLayer>,
    region_reach_of_every_read: Reach<IntRect>,
}

impl BackdropReadsOfLayer {
    fn new(reads_in_paint_order: Vec<BackdropReadInLayer>) -> Self {
        debug_assert!(
            reads_in_paint_order
                .windows(2)
                .all(|pair| pair[0].first_record_position <= pair[1].first_record_position)
        );
        let region_reach_of_every_read = reads_in_paint_order
            .iter()
            .fold(Reach::Nothing, |united, read| united.united(read.region_reach));
        Self {
            reads_in_paint_order,
            region_reach_of_every_read,
        }
    }

    fn is_empty(&self) -> bool {
        self.reads_in_paint_order.is_empty()
    }

    fn are_followed_one_by_one(&self) -> bool {
        self.reads_in_paint_order.len() <= MAXIMUM_BACKDROP_READS_A_BAND_FOLLOWS_ONE_BY_ONE
    }

    // A tile that shows part of a backdrop filter's region must also hold what the filter reads past that part.
    fn reach_extended_through_reads(&self, mut reach: Reach<IntRect>, paint_position: ListPosition) -> Reach<IntRect> {
        let first_read_painted_after = self
            .reads_in_paint_order
            .partition_point(|read| read.first_record_position <= paint_position);
        let reads_painted_after = &self.reads_in_paint_order[first_read_painted_after..];
        if reads_painted_after.is_empty() {
            return reach;
        }
        if !self.are_followed_one_by_one() {
            return reach.united(self.region_reach_of_every_read);
        }
        let pass_count = self.reads_in_paint_order.len() + 1;
        for _ in 0..pass_count.min(MAXIMUM_PASSES_OVER_BACKDROP_READS) {
            let mut reach_grew = false;
            for backdrop_read in reads_painted_after {
                let Reach::Within(rect) = reach else {
                    continue;
                };
                if !backdrop_read.backdrop_read_reach.touches(rect) {
                    continue;
                }
                let reach_through_backdrop_read =
                    match (backdrop_read.region_reach, backdrop_read.read_reach_in_device_pixels) {
                        (Reach::Within(region), Some(read_reach_in_device_pixels)) => {
                            let distance =
                                read_reach_in_device_pixels + backdrop_read.spread_past_region_in_device_pixels;
                            Reach::Within(
                                rect.inflated_edges(distance, distance, distance, distance)
                                    .intersected(region),
                            )
                        }
                        (region_reach, _) => region_reach,
                    };
                let extended = reach.united(reach_through_backdrop_read);
                if extended != reach {
                    reach = extended;
                    reach_grew = true;
                }
            }
            if !reach_grew {
                return reach;
            }
        }
        if pass_count > MAXIMUM_PASSES_OVER_BACKDROP_READS {
            return reach.united(self.region_reach_of_every_read);
        }
        reach
    }

    /// How far past `cell` its tiles are rastered, in device pixels: as far as they read through the backdrop filters
    /// that show in them, or none where that is not known or is farther than
    /// `LARGEST_RASTER_MARGIN_IN_DEVICE_PIXELS`.
    fn raster_margin_of_cell(&self, cell: IntRect) -> Option<i32> {
        if !self.are_followed_one_by_one() {
            return (!self.region_reach_of_every_read.touches(cell)).then_some(0);
        }
        let largest_margin = LARGEST_RASTER_MARGIN_IN_DEVICE_PIXELS;
        let margin_past_cell = |read: IntRect| {
            [
                cell.x - read.x,
                read.right() - cell.right(),
                cell.y - read.y,
                read.bottom() - cell.bottom(),
            ]
            .into_iter()
            .fold(0, i32::max)
        };
        // A backdrop filter reads what was painted before it, so the read that a replay enters last is followed first.
        let mut read_by_tiles_of_cell = cell;
        for backdrop_read in self.reads_in_paint_order.iter().rev() {
            let part_showing_filtered_backdrop = match backdrop_read.region_reach {
                Reach::Nothing => continue,
                Reach::Within(region) => region.intersected(read_by_tiles_of_cell),
                Reach::Anywhere => return None,
            };
            if part_showing_filtered_backdrop.is_empty() {
                continue;
            }
            let distance = backdrop_read
                .read_reach_in_device_pixels?
                .saturating_add(backdrop_read.spread_past_region_in_device_pixels);
            if distance > largest_margin {
                return None;
            }
            let mut read_through_filter =
                part_showing_filtered_backdrop.inflated_edges(distance, distance, distance, distance);
            if let Some(within) = backdrop_read.reads_backdrop_only_within {
                read_through_filter = read_through_filter.intersected(within);
            }
            read_by_tiles_of_cell = read_by_tiles_of_cell.united(read_through_filter);
            if margin_past_cell(read_by_tiles_of_cell) > largest_margin {
                return None;
            }
        }
        Some(margin_past_cell(read_by_tiles_of_cell))
    }
}

impl RoundedRect {
    /// The rect in device pixels, where its space maps onto them by a scale and a translation.
    fn device_aligned_of(
        world: &WorldTransformsWorkedOutAsRead<'_>,
        spatial: SpatialNodeIndex,
        rect: FloatRect,
        corner_radii: &CornerRadii,
    ) -> Option<Self> {
        let matrix = world.draw_matrix(spatial);
        if !matrix.is_2d_affine() {
            return None;
        }
        let affine = matrix.extract_2d_affine();
        if affine.b() != 0.0 || affine.c() != 0.0 || affine.a() <= 0.0 || affine.d() <= 0.0 {
            return None;
        }
        let rect = world.map_rect_to_root(spatial, rect);
        if !is_finite_rect(rect) {
            return None;
        }
        let radius_in_device_pixels = |radius: &libgfx_rust::CornerRadius| {
            (
                radius.horizontal_radius as f32 * affine.a(),
                radius.vertical_radius as f32 * affine.d(),
            )
        };
        Some(Self {
            rect,
            horizontal_and_vertical_radii_clockwise_from_top_left: [
                radius_in_device_pixels(&corner_radii.top_left),
                radius_in_device_pixels(&corner_radii.top_right),
                radius_in_device_pixels(&corner_radii.bottom_right),
                radius_in_device_pixels(&corner_radii.bottom_left),
            ],
        })
    }

    fn write_part_within_or_whole_if_corner_reaches_in(&self, hasher: &mut ContentHasher, area: FloatRect) {
        for (horizontal, vertical) in self.horizontal_and_vertical_radii_clockwise_from_top_left {
            hasher.write_f32(horizontal);
            hasher.write_f32(vertical);
        }
        let rect = self.rect;
        if self.rounded_corner_reaches_into(area) {
            hasher.write_u32(1);
            hasher.write_float_rect(rect);
            return;
        }
        let part = rect.intersected(area);
        if part.is_empty() {
            hasher.write_u32(2);
            return;
        }
        hasher.write_u32(3);
        hasher.write_float_rect(part);
    }
}

struct ContentHashesNearArea {
    area: FloatRect,
    content_hash_by_clip: FastMap<u32, ContentHash>,
    content_hash_by_effect: FastMap<u32, ContentHash>,
}

impl ContentHashesNearArea {
    /// The area that the tiles of the cell at `coord` raster within, where their raster margin is known.
    fn of_cell(coord: TileCoord, raster_margin_in_device_pixels: Option<i32>) -> Option<Self> {
        raster_margin_in_device_pixels.map(|backdrop_read_margin| {
            let margin = 2.0 * (ANTIALIASING_MARGIN_IN_DEVICE_PIXELS + backdrop_read_margin) as f32;
            Self {
                area: coord.cell_rect().to_float().inflated(margin, margin),
                content_hash_by_clip: FastMap::default(),
                content_hash_by_effect: FastMap::default(),
            }
        })
    }
}

/// Index in a binding's `held_chunks`. A layer can skip chunks, and a list can name the same chunk more than once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct HeldChunkIndex(u32);

/// Chunks are held in paint order, and the placement appends ranges in run and record order.
/// Ordering by these two indices therefore orders the records of any set of tiles of this layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TileReplayItem {
    slot: HeldChunkIndex,
    range_index: PlacedRecordRangeIndex,
}

/// A tile of a painted layer, with the hash of what it holds, the replay items of the layer replayed into it, and how
/// far past its cell content is read to raster it.
#[derive(Debug, PartialEq, Eq)]
pub struct KeyedTile {
    pub layer_index: LayerIndex,
    pub coord: TileCoord,
    pub content_hash: ContentHash,
    pub draws_image_with_gain_map: bool,
    pub raster_margin_in_device_pixels: Option<i32>,
    /// The part of the tile's cell that what it holds can reach.
    pub content_bounds: IntRect,
    replay_items_in_paint_order: Vec<TileReplayItem>,
}

impl KeyedTile {
    pub fn content_hash_with_gain_map_headroom(&self, headroom: f32) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(self.content_hash);
        hasher.write_f32(headroom);
        hasher.finish()
    }
}

/// A chunk that the spans of a layer hold runs of. The spans hold whole runs.
struct ChunkHeldByLayer {
    chunk_index: ChunkIndexInList,
    placement: Arc<ChunkPlacedInRasterSpace>,
    reach_of_held_records: Reach<IntRect>,
}

struct RunReplayedWholeWhereverSortingContextShows {
    reach: Reach<IntRect>,
}

type RunsReplayedWhole = HashMap<(ChunkIndexInList, RunIndexInChunk), RunReplayedWholeWhereverSortingContextShows>;

struct LayerBoundToListAndGeometry {
    /// In the order of their chunks, as the spans of a layer are in paint order.
    held_chunks: Vec<ChunkHeldByLayer>,
    runs_replayed_whole: RunsReplayedWhole,
    backdrop_reads: BackdropReadsOfLayer,
    /// Only a whole-list fallback that sorts planes by depth needs every record in every tile.
    replays_every_record_into_every_tile: bool,
    replays_records_reading_frame_state_hashed_for_the_list: bool,
}

impl LayerBoundToListAndGeometry {
    fn held_chunk(&self, slot: HeldChunkIndex) -> &ChunkHeldByLayer {
        &self.held_chunks[slot.0 as usize]
    }

    fn placed_record_range(&self, slot: HeldChunkIndex, range_index: PlacedRecordRangeIndex) -> &PlacedRecordRange {
        &self.held_chunk(slot).placement.record_ranges[range_index.0 as usize]
    }

    fn placed_range_and_reach(
        &self,
        slot: HeldChunkIndex,
        range_index: PlacedRecordRangeIndex,
    ) -> (&PlacedRecordRange, Reach<IntRect>) {
        let held_chunk = self.held_chunk(slot);
        let chunk_index = held_chunk.chunk_index;
        let range = &held_chunk.placement.record_ranges[range_index.0 as usize];
        let reach = if let Some(run_replayed_whole) = self.runs_replayed_whole.get(&(chunk_index, range.run_index)) {
            run_replayed_whole.reach
        } else {
            self.backdrop_reads
                .reach_extended_through_reads(range.reach, ListPosition::new(chunk_index, range.begin_offset))
        };
        (range, reach)
    }

    fn record_spans_in_paint_order(&self, items: &[TileReplayItem]) -> Vec<ListSpan> {
        // Touching draws can merge within a chunk. A new chunk always starts a new span.
        let mut spans: Vec<ListSpan> = Vec::with_capacity(items.len().min(self.held_chunks.len()));
        for item in items {
            let chunk_index = self.held_chunk(item.slot).chunk_index;
            let range = self.placed_record_range(item.slot, item.range_index);
            let begin = ListPosition::new(chunk_index, range.begin_offset);
            let end = ListPosition::new(chunk_index, range.end_offset);
            if let Some(last) = spans.last_mut() {
                debug_assert!(last.begin <= begin);
                if last.end >= begin {
                    last.end = last.end.max(end);
                    continue;
                }
            }
            spans.push(ListSpan { begin, end });
        }
        spans
    }

    fn for_each_held_item(&self, slot: HeldChunkIndex, mut visit: impl FnMut(TileReplayItem, Reach<IntRect>)) {
        let held_chunk = self.held_chunk(slot);
        for ranges_of_run in &held_chunk.placement.runs {
            let run_index = ranges_of_run.run_index;
            if let Some(run_replayed_whole) = self.runs_replayed_whole.get(&(held_chunk.chunk_index, run_index)) {
                // A depth-sorted run uses only the whole-run range that follows its binned ranges.
                visit(
                    TileReplayItem {
                        slot,
                        range_index: ranges_of_run.end_binned_range_index,
                    },
                    run_replayed_whole.reach,
                );
                continue;
            }
            for range_index in (ranges_of_run.first_binned_range_index.0..ranges_of_run.end_binned_range_index.0)
                .map(PlacedRecordRangeIndex)
            {
                let range = &held_chunk.placement.record_ranges[range_index.0 as usize];
                let paint_position = ListPosition::new(held_chunk.chunk_index, range.begin_offset);
                visit(
                    TileReplayItem { slot, range_index },
                    self.backdrop_reads
                        .reach_extended_through_reads(range.reach, paint_position),
                );
            }
        }
    }

    fn work_out_reach_of_held_records(&mut self, display_list: &DisplayListStorage) {
        for held_chunk_index in 0..self.held_chunks.len() {
            let held_chunk = &self.held_chunks[held_chunk_index];
            let mut reach_of_runs_replayed_whole = Reach::Nothing;
            let mut reach_of_runs_binned_range_by_range = Reach::Nothing;
            for run in &held_chunk.placement.runs {
                match self.runs_replayed_whole.get(&(held_chunk.chunk_index, run.run_index)) {
                    Some(run_replayed_whole) => {
                        reach_of_runs_replayed_whole = reach_of_runs_replayed_whole.united(run_replayed_whole.reach);
                    }
                    None => {
                        reach_of_runs_binned_range_by_range =
                            reach_of_runs_binned_range_by_range.united(run.reach_of_binned_ranges);
                    }
                }
            }
            // A backdrop filter can extend content painted before it past the cells that content reaches.
            if !self.backdrop_reads.is_empty() {
                let first_held_offset = held_chunk.placement.runs.first().map_or(0, |run| {
                    display_list.chunk(held_chunk.chunk_index).runs()[run.run_index.0 as usize].offset
                });
                reach_of_runs_binned_range_by_range = self.backdrop_reads.reach_extended_through_reads(
                    reach_of_runs_binned_range_by_range,
                    ListPosition::new(held_chunk.chunk_index, first_held_offset),
                );
            }
            self.held_chunks[held_chunk_index].reach_of_held_records =
                reach_of_runs_replayed_whole.united(reach_of_runs_binned_range_by_range);
        }
    }
}

/// What a painted layer’s tiles hold, kept from frame to frame while the layer is bound to one list and one
/// geometry: the tiles keyed so far, binned against the list, the geometry and the layer of the stack they are bound to.
/// Every tile is keyed again where a value of the frame that some tile of the layer can read changed.
pub struct LayerTileKeys {
    layer: LayerIndex,
    cells: BTreeMap<TileCoord, Option<KeyedTile>>,
    /// The cells where the layer holds tiles at every cell it can hold something in, as the latest frame keyed them.
    /// Only the cells where the layer can hold something have an entry in `cells`, so a frame that shows no cell outside
    /// these looks for no cell to key.
    cells_looked_at: CellRange,
    bound_layer: LayerBoundToListAndGeometry,
    values_of_frame_tiles_were_keyed_with: Option<TileKeyInputs>,
}

/// What the tiles of a layer read of a frame besides the records they replay. A frame keys every tile of the layer again
/// where any of these differs from the frame before.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TileKeyInputs {
    frame_state_hash: Option<FrameStateHash>,
    tree_copy_number: u64,
    raster_settings_hash: ContentHash,
    rect_rasters_of_space_stay_within: Option<IntRect>,
}

/// What keying the shown tiles of a layer did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileKeyingCounts {
    pub tiles_keyed: usize,
    /// The cells binned anew where the layer holds something.
    pub cells_binned: usize,
}

impl LayerTileKeys {
    /// Checks the result of keying through a fresh binding of the same layer for the frame being drawn.
    pub fn assert_matches_fresh_keys(&self, fresh: &Self, shown_rect: IntRect) {
        assert!(
            self.layer == fresh.layer
                && self.values_of_frame_tiles_were_keyed_with == fresh.values_of_frame_tiles_were_keyed_with,
            "Compositor tile key verification failed: different key inputs for layer {:?}",
            self.layer,
        );
        let mut fresh_tiles = fresh.tiles_within(shown_rect);
        for tile in self.tiles_within(shown_rect) {
            assert_eq!(
                Some(tile),
                fresh_tiles.next(),
                "Compositor tile key verification failed for layer {:?}, cell {:?}",
                self.layer,
                tile.coord,
            );
        }
        assert!(
            fresh_tiles.next().is_none(),
            "Compositor tile key verification failed: missing shown tiles for layer {:?}",
            self.layer,
        );
    }

    /// Binding joins the reach of all held runs of each depth-sorted context and replays those runs whole.
    pub fn binding_reads_same_depth_sorting(
        &self,
        storage: &DisplayListStorage,
        before: &DepthSorting,
        now: &DepthSorting,
    ) -> bool {
        self.bound_layer.held_chunks.iter().all(|held| {
            let runs = storage.chunk(held.chunk_index).runs();
            held.placement.runs.iter().all(|run| {
                let spatial = runs[run.run_index.0 as usize].context.spatial;
                before.root_of_context_sorting_planes_by_depth(spatial)
                    == now.root_of_context_sorting_planes_by_depth(spatial)
            })
        })
    }

    pub fn tile(&self, coord: TileCoord) -> Option<&KeyedTile> {
        self.cells.get(&coord)?.as_ref()
    }

    /// The keyed tiles within `rect`, by row and then by column. A rect of any size costs no more than the cells the
    /// layer holds.
    pub fn tiles_within(&self, rect: IntRect) -> impl Iterator<Item = &KeyedTile> {
        entries_within(&self.cells, CellRange::touched_by(rect)).flat_map(|(_, tiles)| tiles)
    }

    /// The records to replay for these tiles, or `None` if each tile replays the whole list.
    pub fn record_spans_of_tiles<'a>(&self, tiles: impl IntoIterator<Item = &'a KeyedTile>) -> Option<Vec<ListSpan>> {
        let bound_layer = &self.bound_layer;
        if bound_layer.replays_every_record_into_every_tile {
            return None;
        }
        let mut items_by_tile = tiles
            .into_iter()
            .map(|tile| tile.replay_items_in_paint_order.as_slice());
        let first = items_by_tile.next().unwrap_or_default();
        let Some(second) = items_by_tile.next() else {
            return Some(bound_layer.record_spans_in_paint_order(first));
        };
        // A draw can reach several tiles. Merge the compact indices before looking up any byte ranges.
        let mut items = Vec::with_capacity(first.len() + second.len());
        items.extend_from_slice(first);
        items.extend_from_slice(second);
        for tile_items in items_by_tile {
            items.extend_from_slice(tile_items);
        }
        items.sort_unstable();
        items.dedup();
        Some(bound_layer.record_spans_in_paint_order(&items))
    }
}

/// The most cells that one layer keys in a frame. A frame keys only the cells where the layer can hold something and
/// that the frame shows. A viewport of a real size shows content at a sane scale in far fewer cells. A transform that
/// the compositor animates can show large content at a small part of the scale it is rastered at, and then the frame
/// shows many more cells of it. This bounds the work and the tiles of the layer in such a frame: it keys only the cells
/// nearest to the middle of the shown rect, and shows nothing in the others.
pub const MAXIMUM_CELLS_ONE_LAYER_KEYS_IN_A_FRAME: usize = 4096;

/// Make empty bins for the new cells the layer can draw into. The set of coordinates already
/// lists each cell once in row order. Keep that order so binning can look up individual rows.
/// If more cells qualify than the layer can key in a frame, keep only the window nearest
/// the middle of the shown rect and forget every cell outside the window.
fn bins_for_new_cells(
    cells: &mut BTreeMap<TileCoord, Option<KeyedTile>>,
    cells_looked_at: &mut CellRange,
    bound_layer: &LayerBoundToListAndGeometry,
    holds_base_layer: bool,
    shown_rect: IntRect,
) -> Vec<(TileCoord, Option<KeyedTile>)> {
    let shown_cells = CellRange::touched_by(shown_rect);
    if cells_looked_at.holds_every_cell_of(shown_cells) {
        return Vec::new();
    }
    // The base layer's space maps to the frame by an offset, so it shows about as many cells as the viewport.
    // The frame's tile budget bounds stacks that show more.
    let mut ranges_of_content: Vec<CellRange> = if holds_base_layer {
        vec![shown_cells]
    } else {
        let area_of_shown_cells = shown_cells.rect();
        bound_layer
            .held_chunks
            .iter()
            .map(|held_chunk| CellRange::touched_by(held_chunk.reach_of_held_records.part_of(area_of_shown_cells)))
            .filter(|range| !range.is_empty())
            .collect()
    };
    ranges_of_content.sort_unstable();
    ranges_of_content.dedup();
    let coords_of_content =
        match coords_within_ranges_up_to(&ranges_of_content, MAXIMUM_CELLS_ONE_LAYER_KEYS_IN_A_FRAME) {
            Some(coords_of_content) => {
                *cells_looked_at = shown_cells;
                coords_of_content
            }
            None => {
                let middle = TileCoord::of_pixel(
                    shown_rect.x + shown_rect.width / 2,
                    shown_rect.y + shown_rect.height / 2,
                );
                let window = window_within_budget(
                    &ranges_of_content,
                    shown_cells,
                    middle,
                    MAXIMUM_CELLS_ONE_LAYER_KEYS_IN_A_FRAME,
                );
                cells.retain(|coord, _| window.contains(*coord));
                *cells_looked_at = window.intersected(shown_cells);
                ranges_of_content
                    .iter()
                    .flat_map(|range| range.intersected(window).coords())
                    .collect()
            }
        };
    coords_of_content
        .into_iter()
        .filter(|coord| !cells.contains_key(coord))
        .map(|coord| (coord, None))
        .collect()
}

/// The cells of `ranges`, row by row, or none where they are more than `limit`. It visits at most `limit` cells of a
/// range, and stops when it has found more than `limit`.
fn coords_within_ranges_up_to(ranges: &[CellRange], limit: usize) -> Option<BTreeSet<TileCoord>> {
    let mut coords = BTreeSet::new();
    for range in ranges {
        if range.cell_count() > limit as u64 {
            return None;
        }
        coords.extend(range.coords());
        if coords.len() > limit {
            return None;
        }
    }
    Some(coords)
}

/// The largest window of cells around `middle` where `ranges` hold at most `budget` cells, or no cell where the ranges
/// hold more at `middle` alone. The ranges lie within `shown_cells` and hold more than `budget` cells there. A cell of
/// two ranges counts twice, so ranges that overlap can make the window hold fewer cells than `budget`.
fn window_within_budget(ranges: &[CellRange], shown_cells: CellRange, middle: TileCoord, budget: usize) -> CellRange {
    let cells_of_ranges_within = |distance: i32| -> u64 {
        let window = CellRange::around(middle, distance);
        ranges.iter().map(|range| range.intersected(window).cell_count()).sum()
    };
    if cells_of_ranges_within(0) > budget as u64 {
        return CellRange::NONE;
    }
    // The window at the distance to the farthest shown cell holds every range whole.
    let mut distance_within_budget = 0;
    let mut distance_past_budget = [
        shown_cells.last_row - middle.row,
        middle.row - shown_cells.first_row,
        shown_cells.last_column - middle.column,
        middle.column - shown_cells.first_column,
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
    .max(1);
    while distance_past_budget - distance_within_budget > 1 {
        let distance = distance_within_budget + (distance_past_budget - distance_within_budget) / 2;
        if cells_of_ranges_within(distance) <= budget as u64 {
            distance_within_budget = distance;
        } else {
            distance_past_budget = distance;
        }
    }
    CellRange::around(middle, distance_within_budget)
}

/// Collect the chain from the requested node up to the first known value. Return that value, or
/// the value above the root. Popping the pending nodes visits parents first without recursion, even
/// for a very deep clip or effect chain.
fn collect_nodes_up_to_known_value<Value>(
    pending: &mut Vec<u32>,
    mut index: u32,
    parent_index: impl Fn(u32) -> u32,
    value_above_root: Value,
    mut known_value: impl FnMut(u32) -> Option<Value>,
) -> Value {
    pending.clear();
    while index != u32::MAX {
        if let Some(value) = known_value(index) {
            return value;
        }
        pending.push(index);
        index = parent_index(index);
    }
    value_above_root
}

#[derive(Clone, Copy, PartialEq)]
enum EffectHashScope {
    AllEffects,
    EffectsDrawnInsideTiles,
    /// Every effect, but of those the compositor composites only what places their content: not their opacity or
    /// blend mode, which compositing applies, so that a chunk stays placed while the compositor animates them.
    WhatPlacingReads,
}

/// A surface that the layer of a caret, a scroll bar or a nested context shows what a frame draws of it from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceOfMedia {
    /// The part of a scroll bar the surface holds, or none for a caret or a nested context, which one surface holds.
    pub scrollbar_part: Option<ScrollbarPart>,
    /// The pixels of the raster of the layer's space that the surface holds.
    pub rect: IntRect,
    /// The hash of what the frame draws into the surface, which tells it from anything else drawn into a surface of
    /// the same size.
    pub content_hash: ContentHash,
}

pub struct TileKeyingOfRasterSpace<'a> {
    list: &'a TileKeyingOfList<'a>,
    geometry: &'a RasterSpaceGeometry<'a>,
    spatial_content_hashes: RefCell<CachedNodeValues<ContentHash>>,
    clip_content_hashes: RefCell<CachedNodeValues<ContentHash>>,
    effect_content_hashes_by_scope: [RefCell<CachedNodeValues<ContentHash>>; 3],
    /// Per effect, once worked out, how far past each pixel its filter and the filters around it read, in device
    /// pixels, or none where that is not known.
    read_reach_of_filters_at_and_around_by_effect_index: RefCell<Vec<Option<Option<i32>>>>,
    rastered_bounds_of_clips_by_first_and_end_clip: RefCell<HashMap<(ClipNodeIndex, ClipNodeIndex), Option<FloatRect>>>,
    clips_without_rastered_bounds: RefCell<Vec<ClipNodeIndex>>,
    // Hashing an effect can visit its output clip while the effect chain is still pending.
    pending_clips: RefCell<Vec<u32>>,
    pending_effects: RefCell<Vec<u32>>,
    chunks_placed: Cell<u64>,
}

const CONTENT_HASH_OF_EFFECT_LEFT_OUT_OF_TILES: ContentHash = 1;

impl<'a> TileKeyingOfRasterSpace<'a> {
    pub fn new(list: &'a TileKeyingOfList<'a>, geometry: &'a RasterSpaceGeometry<'a>) -> Self {
        Self {
            list,
            geometry,
            spatial_content_hashes: RefCell::default(),
            clip_content_hashes: RefCell::default(),
            effect_content_hashes_by_scope: Default::default(),
            read_reach_of_filters_at_and_around_by_effect_index: RefCell::new(Vec::new()),
            rastered_bounds_of_clips_by_first_and_end_clip: RefCell::new(HashMap::new()),
            clips_without_rastered_bounds: RefCell::new(Vec::new()),
            pending_clips: RefCell::default(),
            pending_effects: RefCell::default(),
            chunks_placed: Cell::new(0),
        }
    }

    /// How many chunks were placed in the space since it was made, rather than found placed alike before.
    pub fn chunks_placed(&self) -> u64 {
        self.chunks_placed.get()
    }

    /// The root of the 3D sorting context whose depth sort a raster of the space replays content of `spatial` in. A
    /// space that rasters the subtree of a node in the node's own coordinates, as the space of a plane does, runs no
    /// depth sort: the frame sorts the rasters of planes.
    fn depth_sorting_root(&self, spatial: SpatialNodeIndex) -> Option<SpatialNodeIndex> {
        if self.geometry.raster_root().is_some() || self.geometry.is_of_a_plane() {
            return None;
        }
        self.list.depth_sorting_root(spatial)
    }

    fn reach_of_content_within(&self, rect: FloatRect, context: ContextRef) -> Reach<IntRect> {
        let list = self.list;
        let filters_and_clips = FiltersAndClipsOfList {
            tree: list.tree,
            filters: list.filters_of_effects(),
        };
        let composited_effect = if context.effect.is_none() {
            EffectNodeIndex::NONE
        } else {
            list.innermost_composited_effect_by_effect_index[context.effect.0 as usize]
        };
        if composited_effect.is_none()
            || list
                .filters_of_effects()
                .nearest_spreading_effect_at_or_above(composited_effect)
                .is_none()
        {
            return self.geometry.reach_of_content(&filters_and_clips, rect, context);
        }
        self.geometry.reach_of_content_inside_composited_effect(
            &filters_and_clips,
            list.filters_inside_composited_effects(),
            rect,
            context,
            composited_effect,
            self.read_reach_in_device_pixels_of_filters_at_and_around(composited_effect),
            |first_clip, end_clip| {
                self.geometry.rastered_bounds_of_clips_from_up_to(
                    list.tree,
                    first_clip,
                    end_clip,
                    &mut self.rastered_bounds_of_clips_by_first_and_end_clip.borrow_mut(),
                    &mut self.clips_without_rastered_bounds.borrow_mut(),
                )
            },
        )
    }

    fn read_reach_in_device_pixels_of_filters_at_and_around(&self, composited_effect: EffectNodeIndex) -> Option<i32> {
        let tree = self.list.tree;
        let mut known_read_reach_by_effect_index =
            self.read_reach_of_filters_at_and_around_by_effect_index.borrow_mut();
        if known_read_reach_by_effect_index.is_empty() {
            known_read_reach_by_effect_index.resize(tree.effect_nodes.len(), None);
        }
        let mut pending = self.pending_effects.borrow_mut();
        let mut read_reach = collect_nodes_up_to_known_value(
            &mut pending,
            composited_effect.0,
            |effect| tree.effect_nodes[effect as usize].parent.0,
            Some(0i32),
            |effect| known_read_reach_by_effect_index[effect as usize],
        );
        while let Some(effect) = pending.pop() {
            let node = &tree.effect_nodes[effect as usize];
            if let Some(filter) = spreading_filter_of(node) {
                read_reach = read_reach.and_then(|sum| {
                    let filter_read_reach =
                        filter_read_reach_in_device_pixels(filter, &self.geometry.world.draw_matrix(node.spatial))?;
                    Some(sum.saturating_add(filter_read_reach))
                });
            }
            known_read_reach_by_effect_index[effect as usize] = Some(read_reach);
        }
        read_reach
    }

    fn backdrop_read_in_layer(
        &self,
        effect: EffectNodeIndex,
        first_record_position: ListPosition,
    ) -> BackdropReadInLayer {
        let tree = self.list.tree;
        let node = &tree.effect_nodes[effect.0 as usize];
        let EffectNodeData::Effects(effects) = &node.data else {
            unreachable!("only effects with a backdrop filter are read as backdrops");
        };
        let backdrop_filter = effects
            .backdrop_filter
            .as_ref()
            .expect("only effects with a backdrop filter are read as backdrops");
        let region_in_effect_space = backdrop_filter.region.to_float();
        let backdrop_context = ContextRef {
            spatial: node.spatial,
            clip: node.output_clip,
            effect,
        };
        let region_reach = self.reach_of_content_within(region_in_effect_space, backdrop_context);
        let region_in_device_pixels = Some(
            self.geometry
                .world
                .map_rect_to_root(node.spatial, region_in_effect_space),
        )
        .filter(|rect| is_finite_rect(*rect))
        .map(enclosing_int_rect_within_extent_limit);
        let read_reach_in_device_pixels = region_in_device_pixels.and_then(|_| {
            filter_read_reach_in_device_pixels(&backdrop_filter.filter, &self.geometry.world.draw_matrix(node.spatial))
        });
        let spread_past_region_in_device_pixels = match (region_reach, region_in_device_pixels) {
            (Reach::Within(spread), Some(region)) if read_reach_in_device_pixels.is_some() => [
                region.x - spread.x,
                spread.right() - region.right(),
                region.y - spread.y,
                spread.bottom() - region.bottom(),
            ]
            .into_iter()
            .fold(0, i32::max),
            _ => 0,
        };
        // The edge that the blurs mirror at spans whole pixels, and those are the pixels of a space of its own where
        // the region is turned.
        let reads_backdrop_only_within = region_in_device_pixels
            .filter(|_| {
                libgfx_rust::filter::Filter::serialized_reads_source_only_inside_edge_its_blurs_mirror_at(
                    &backdrop_filter.filter,
                )
            })
            .map(|region| {
                let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
                region.inflated_edges(margin, margin, margin, margin)
            });
        BackdropReadInLayer {
            first_record_position,
            region_reach,
            backdrop_read_reach: backdrop_filter_read_reach(tree, self.geometry, effect),
            read_reach_in_device_pixels,
            spread_past_region_in_device_pixels,
            reads_backdrop_only_within,
        }
    }

    fn spatial_content_hash(&self, spatial: SpatialNodeIndex) -> ContentHash {
        let mut hashes = self.spatial_content_hashes.borrow_mut();
        if let Some(cached) = hashes.get(spatial.0) {
            return cached;
        }
        let mut hasher = ContentHasher::new();
        hasher.write_matrix(&self.geometry.world.draw_matrix(spatial));
        hasher.write_bool(self.geometry.world.is_backface_culled(spatial));
        hashes.cache(spatial.0, hasher.finish(), self.list.tree.spatial_nodes.len())
    }

    fn clip_content_hash(&self, clip: ClipNodeIndex) -> ContentHash {
        let tree = self.list.tree;
        let mut hashes = self.clip_content_hashes.borrow_mut();
        let mut pending = self.pending_clips.borrow_mut();
        let mut content_hash = collect_nodes_up_to_known_value(
            &mut pending,
            clip.0,
            |clip| tree.clip_nodes[clip as usize].parent.0,
            0,
            |clip| hashes.get(clip),
        );
        while let Some(index) = pending.pop() {
            let clip = ClipNodeIndex(index);
            if !self.geometry.clip_is_left_to_composite(clip) {
                let mut hasher = ContentHasher::new();
                hasher.write_content_hash(content_hash);
                self.write_clip_node(&mut hasher, clip);
                content_hash = hasher.finish();
            }
            hashes.cache(clip.0, content_hash, tree.clip_nodes.len());
        }
        content_hash
    }

    fn write_clip_node(&self, hasher: &mut ContentHasher, clip: ClipNodeIndex) {
        let node = &self.list.tree.clip_nodes[clip.0 as usize];
        hasher.write_content_hash(self.spatial_content_hash(node.spatial));
        hasher.write_bool(node.clips_everything);
        match &node.data {
            ClipNodeData::Rect(data) => {
                hasher.write_u32(1);
                hasher.write_float_rect(data.rect);
                hasher.write_corner_radii(&data.corner_radii);
                hasher.write_u32(data.mode as u32);
            }
            ClipNodeData::Path(data) => {
                hasher.write_u32(2);
                hasher.write_int_rect(data.bounding_rect);
                hasher.write_u32(data.fill_rule as u32);
                hasher.write_bytes(&data.path.serialize_to_bytes());
            }
            ClipNodeData::Dead => hasher.write_u32(3),
        }
    }

    fn clip_content_hash_near_area(&self, clip: ClipNodeIndex, near_area: &mut ContentHashesNearArea) -> ContentHash {
        let tree = self.list.tree;
        let mut pending = self.pending_clips.borrow_mut();
        let mut content_hash = collect_nodes_up_to_known_value(
            &mut pending,
            clip.0,
            |clip| tree.clip_nodes[clip as usize].parent.0,
            0,
            |clip| near_area.content_hash_by_clip.get(&clip).copied(),
        );
        while let Some(index) = pending.pop() {
            let clip = ClipNodeIndex(index);
            content_hash = self.content_hash_of_clip_near_area(clip, content_hash, near_area);
            near_area.content_hash_by_clip.insert(clip.0, content_hash);
        }
        content_hash
    }

    fn content_hash_of_clip_near_area(
        &self,
        clip: ClipNodeIndex,
        parent_hash: ContentHash,
        near_area: &ContentHashesNearArea,
    ) -> ContentHash {
        let node = &self.list.tree.clip_nodes[clip.0 as usize];
        if self.geometry.clip_is_left_to_composite(clip) {
            parent_hash
        } else {
            let mut hasher = ContentHasher::new();
            hasher.write_content_hash(parent_hash);
            let device_aligned_rect_and_mode = match &node.data {
                ClipNodeData::Rect(ClipData {
                    rect,
                    corner_radii,
                    mode,
                }) => RoundedRect::device_aligned_of(&self.geometry.world, node.spatial, *rect, corner_radii)
                    .map(|rect| (rect, *mode)),
                _ => None,
            };
            match device_aligned_rect_and_mode {
                Some((rect, mode)) => {
                    hasher.write_u32(4);
                    hasher.write_bool(node.clips_everything);
                    hasher.write_u32(mode as u32);
                    rect.write_part_within_or_whole_if_corner_reaches_in(&mut hasher, near_area.area);
                }
                None => self.write_clip_node(&mut hasher, clip),
            }
            hasher.finish()
        }
    }

    fn effect_content_hash(&self, effect: EffectNodeIndex, scope: EffectHashScope) -> ContentHash {
        let tree = self.list.tree;
        let mut cached_hashes = self.effect_content_hashes_by_scope[scope as usize].borrow_mut();
        let mut pending = self.pending_effects.borrow_mut();
        let mut content_hash = collect_nodes_up_to_known_value(
            &mut pending,
            effect.0,
            |effect| tree.effect_nodes[effect as usize].parent.0,
            0,
            |effect| {
                if scope == EffectHashScope::EffectsDrawnInsideTiles
                    && self.list.compositor_composites(EffectNodeIndex(effect))
                {
                    return Some(CONTENT_HASH_OF_EFFECT_LEFT_OUT_OF_TILES);
                }
                cached_hashes.get(effect)
            },
        );
        while let Some(index) = pending.pop() {
            let effect = EffectNodeIndex(index);
            content_hash = self.content_hash_of_effect_node(
                effect,
                content_hash,
                self.clip_content_hash(tree.effect_output_clip(effect)),
                scope,
            );
            cached_hashes.cache(effect.0, content_hash, tree.effect_nodes.len());
        }
        content_hash
    }

    fn effect_content_hash_inside_tiles_near_area(
        &self,
        effect: EffectNodeIndex,
        near_area: &mut ContentHashesNearArea,
    ) -> ContentHash {
        let tree = self.list.tree;
        let mut pending = self.pending_effects.borrow_mut();
        let mut content_hash = collect_nodes_up_to_known_value(
            &mut pending,
            effect.0,
            |effect| tree.effect_nodes[effect as usize].parent.0,
            0,
            |effect| {
                if self.list.compositor_composites(EffectNodeIndex(effect)) {
                    return Some(CONTENT_HASH_OF_EFFECT_LEFT_OUT_OF_TILES);
                }
                near_area.content_hash_by_effect.get(&effect).copied()
            },
        );
        while let Some(index) = pending.pop() {
            let effect = EffectNodeIndex(index);
            let output_clip_hash = self.clip_content_hash_near_area(tree.effect_output_clip(effect), near_area);
            content_hash = self.content_hash_of_effect_node(
                effect,
                content_hash,
                output_clip_hash,
                EffectHashScope::EffectsDrawnInsideTiles,
            );
            near_area.content_hash_by_effect.insert(effect.0, content_hash);
        }
        content_hash
    }

    fn content_hash_of_effect_node(
        &self,
        effect: EffectNodeIndex,
        parent_hash: ContentHash,
        output_clip_hash: ContentHash,
        scope: EffectHashScope,
    ) -> ContentHash {
        let tree = self.list.tree;
        let node = &tree.effect_nodes[effect.0 as usize];
        let mut hasher = ContentHasher::new();
        // Sibling nodes of equal values are composited as a group each, so the index tells them apart.
        hasher.write_u32(effect.0);
        hasher.write_content_hash(parent_hash);
        hasher.write_content_hash(self.spatial_content_hash(node.spatial));
        hasher.write_content_hash(output_clip_hash);
        hasher.write_bool(tree.root_isolation_effect == Some(effect));
        let tiles_leave_effect_out = self.list.compositor_composites(effect);
        hasher.write_bool(tiles_leave_effect_out);
        match &node.data {
            EffectNodeData::Effects(effects) => {
                hasher.write_u32(1);
                hasher.write_bool(effects.isolation);
                let hashes_what_compositing_applies =
                    !(scope == EffectHashScope::WhatPlacingReads && tiles_leave_effect_out);
                if hashes_what_compositing_applies {
                    hasher.write_f32(effects.opacity);
                    hasher.write_u32(effects.blend_mode as u32);
                }
                match &effects.filter {
                    Some(filter) => hasher.write_bytes(filter),
                    None => hasher.write_u64(u64::MAX),
                }
                match &effects.backdrop_filter {
                    Some(backdrop_filter) => {
                        hasher.write_bytes(&backdrop_filter.filter);
                        hasher.write_int_rect(backdrop_filter.region);
                        hasher.write_corner_radii(&backdrop_filter.corner_radii);
                    }
                    None => hasher.write_u64(u64::MAX),
                }
            }
            EffectNodeData::Mask(mask) => {
                hasher.write_u32(2);
                hasher.write_int_rect(mask.rect);
                hasher.write_u32(mask.kind as u32);
                hasher.write_u32(mask.origin as u32);
                hasher.write_bool(mask.masks_backdrop);
                // NB: A mask composites its content where the mask is, so the content places nothing.
                match self.list.record_declaring_content_of_mask(effect) {
                    Some((chunk, record)) if scope != EffectHashScope::WhatPlacingReads => {
                        hasher.write_content_hash(record.content_hash_of_bytes);
                        if record.frame_state_read_flags != 0 {
                            self.write_frame_state_read_by_record(&mut hasher, chunk, record);
                        }
                    }
                    _ => hasher.write_u64(u64::MAX),
                }
            }
            EffectNodeData::BackgroundColorAnimation => hasher.write_u32(3),
            EffectNodeData::Dead => hasher.write_u32(4),
        }
        hasher.finish()
    }

    fn context_content_hash(&self, context: ContextRef, scope: EffectHashScope) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(self.spatial_content_hash(context.spatial));
        hasher.write_content_hash(self.clip_content_hash(context.clip));
        hasher.write_content_hash(self.effect_content_hash(context.effect, scope));
        hasher.finish()
    }

    fn content_hash_of_placed_range_near_area(
        &self,
        chunk: &ListChunk,
        range: &PlacedRecordRange,
        near_area: &mut ContentHashesNearArea,
    ) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(self.spatial_content_hash(range.context.spatial));
        hasher.write_content_hash(self.clip_content_hash_near_area(range.context.clip, near_area));
        hasher.write_content_hash(self.effect_content_hash_inside_tiles_near_area(range.context.effect, near_area));
        match &range.device_aligned_fill {
            Some(fill) => {
                hasher.write_content_hash(fill.content_hash_except_rects);
                fill.rect
                    .write_part_within_or_whole_if_corner_reaches_in(&mut hasher, near_area.area);
                // The inner rect's corners curve only within the outer rect's, whose part tells of them.
                if let Some(unfilled_inner_rect) = &fill.unfilled_inner_rect_of_ring {
                    unfilled_inner_rect.write_part_within_or_whole_if_corner_reaches_in(&mut hasher, near_area.area);
                }
            }
            None => {
                for record in chunk
                    .record_table()
                    .records_in(range.first_record_index..range.end_record_index)
                {
                    hasher.write_content_hash(record.content_hash_of_bytes);
                }
            }
        }
        hasher.finish()
    }

    fn write_frame_state_read_by_record(&self, hasher: &mut ContentHasher, chunk: &ListChunk, record: &ChunkRecord) {
        let list = self.list;
        let frame_state = &list.frame_state;
        let record_bytes = &chunk.records()[record.offset as usize..record.end_offset as usize];
        debug_assert_ne!(record.frame_state_read_flags, 0);
        let tree = list.tree;
        for_each_command_including_nested(record_bytes, &mut |command_type, _, payload| {
            if let Some(content) = live_content_of(command_type, payload) {
                hasher.write_u32(match content {
                    LiveContent::Canvas(_) => 1,
                    LiveContent::VideoFrame(_) => 2,
                    LiveContent::ImageFrame(_) => 3,
                    LiveContent::CompositedContext(_) => 4,
                    LiveContent::Caret => 5,
                    LiveContent::ScrollBar { .. } => 6,
                });
                write_live_content_shown_by_frame(hasher, frame_state, content, command_type, payload);
                match content {
                    LiveContent::CompositedContext(_) => {
                        let command = read_command::<DrawCompositedContext>(payload);
                        hasher.write_bool(tree.translations_snap_to_device_pixels(command.spatial_node_index));
                    }
                    // A scroll bar that the frame does not show is drawn where the scroll offset its tiles are
                    // rastered at puts it.
                    LiveContent::ScrollBar { scroll_node, .. } => hasher.write_float_point(device_offset_for_index(
                        self.geometry.raster_scroll_offsets(),
                        scroll_node,
                    )),
                    _ => {}
                }
            }
            let background_color_animation_effect = background_color_animation_effect_of(command_type, payload);
            if !background_color_animation_effect.is_none() {
                let sampled = tree.sampled_background_color(background_color_animation_effect);
                hasher.write_u32(sampled.map_or(u32::MAX, |color| color.0));
                hasher.write_bool(sampled.is_some());
            }
        });
    }

    fn content_hash_of_records_without_frame_state(&self, context: ContextRef, records: &[ChunkRecord]) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(self.context_content_hash(context, EffectHashScope::EffectsDrawnInsideTiles));
        for record in records {
            hasher.write_content_hash(record.content_hash_of_bytes);
        }
        hasher.finish()
    }

    fn with_frame_state_of_records(
        &self,
        hash: ContentHash,
        chunk: &ListChunk,
        records: &[ChunkRecord],
    ) -> FrameStateHash {
        if records.iter().all(|record| record.frame_state_read_flags == 0) {
            return FrameStateHash {
                hash,
                draws_image_with_gain_map: false,
            };
        }
        let mut frame_state = ContentHasher::new();
        for record in records.iter().filter(|record| record.frame_state_read_flags != 0) {
            self.write_frame_state_read_by_record(&mut frame_state, chunk, record);
        }
        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(hash);
        hasher.write_frame_state(frame_state.finish_frame_state());
        hasher.finish_frame_state()
    }

    fn content_hash_of_run(&self, chunk: &ListChunk, run_index: RunIndexInChunk) -> FrameStateHash {
        let table = chunk.record_table();
        let records = table.records_in(table.record_indices_of_run(run_index));
        let hash =
            self.content_hash_of_records_without_frame_state(chunk.runs()[run_index.0 as usize].context, records);
        self.with_frame_state_of_records(hash, chunk, records)
    }

    /// What a media layer draws in the frame. Its record occupies a run of its own.
    pub fn content_hash_of_media(&self, media: &PlacedMedia) -> ContentHash {
        let (chunk, run_index) = media.chunk_and_run(self.list.display_list);
        self.content_hash_of_run(chunk, run_index).hash
    }

    /// The surfaces that the layer of `media`, a caret, a scroll bar or a nested context, shows what the frame draws of
    /// it from, in paint order. A scroll bar has one for its gutter, where the frame fills it, and one for its thumb.
    /// The content hash of the thumb tells how it looks and not where it is, unless a clip can cut it, so a thumb
    /// that moves along its track keeps its surface.
    pub fn surfaces_of_media(&self, media: &PlacedMedia) -> [Option<SurfaceOfMedia>; 2] {
        let list = self.list;
        let (chunk, run_index) = media.chunk_and_run(list.display_list);
        let context = chunk.runs()[run_index.0 as usize].context;
        let table = chunk.record_table();
        let records = table.records_in(table.record_indices_of_run(run_index));
        let mut scroll_bar = None;
        for record in records {
            let record_bytes = &chunk.records()[record.offset as usize..record.end_offset as usize];
            for_each_command_including_nested(record_bytes, &mut |command_type, _, payload| {
                if command_type == DisplayListCommandType::PaintScrollBar {
                    scroll_bar = Some(read_command::<PaintScrollBar>(payload));
                }
            });
        }
        let Some(scroll_bar) = scroll_bar else {
            let mut hasher = ContentHasher::new();
            hasher.write_content_hash(self.content_hash_of_run(chunk, run_index).hash);
            hasher.write_int_rect(media.reach);
            return [
                Some(SurfaceOfMedia {
                    scrollbar_part: None,
                    rect: media.reach,
                    content_hash: hasher.finish(),
                }),
                None,
            ];
        };
        let scrollbar = scrollbar_presented_by_frame(
            list.frame_state.scrollbars,
            self.geometry.raster_scroll_offsets(),
            &scroll_bar,
        );
        if scrollbar.opacity <= 0.0 {
            return [None, None];
        }
        let content_hash_of_records = self.content_hash_of_records_without_frame_state(context, records);
        let surface_drawn_within =
            |part: ScrollbarPart,
             drawn_within: FloatRect,
             write_what_is_drawn: &dyn Fn(&mut ContentHasher, IntRect)| {
                let rect = self.reach_of_content_within(drawn_within, context).part_of(media.reach);
                if drawn_within.is_empty() || rect.is_empty() {
                    return None;
                }
                let mut hasher = ContentHasher::new();
                hasher.write_content_hash(content_hash_of_records);
                hasher.write_u32(part as u32);
                hasher.write_f32(scrollbar.opacity);
                hasher.write_i32(rect.width);
                hasher.write_i32(rect.height);
                write_what_is_drawn(&mut hasher, rect);
                Some(SurfaceOfMedia {
                    scrollbar_part: Some(part),
                    rect,
                    content_hash: hasher.finish(),
                })
            };
        let gutter = (scrollbar.track_color.alpha() != 0)
            .then(|| {
                surface_drawn_within(ScrollbarPart::Gutter, scrollbar.gutter_rect, &|hasher, rect| {
                    hasher.write_u32(scrollbar.track_color.0);
                    hasher.write_float_rect(scrollbar.gutter_rect);
                    hasher.write_i32(rect.x);
                    hasher.write_i32(rect.y);
                })
            })
            .flatten();
        let thumb = scrollbar.thumb_rect;
        // Half of the outline of a thumb, which is a pixel wide, is outside the thumb.
        let thumb_with_outline = thumb.inflated(1.0, 1.0);
        let thumb = surface_drawn_within(ScrollbarPart::Thumb, thumb_with_outline, &|hasher, rect| {
            hasher.write_f32(thumb.width);
            hasher.write_f32(thumb.height);
            // A thumb with an edge between pixels is antialiased.
            hasher.write_f32(thumb.x.fract());
            hasher.write_f32(thumb.y.fract());
            let matrix = self.geometry.world.draw_matrix(context.spatial);
            let looks_the_same_wherever_it_is = matrix.is_2d_affine()
                && self
                    .geometry
                    .rastered_clips_leave_all_of(list.tree, context.clip, rect.to_float());
            hasher.write_bool(looks_the_same_wherever_it_is);
            if looks_the_same_wherever_it_is {
                let to_raster = matrix.extract_2d_affine();
                let thumb_origin_in_raster = to_raster.map_point(FloatPoint { x: thumb.x, y: thumb.y });
                hasher.write_f32(to_raster.a());
                hasher.write_f32(to_raster.b());
                hasher.write_f32(to_raster.c());
                hasher.write_f32(to_raster.d());
                hasher.write_f32(thumb_origin_in_raster.x - rect.x as f32);
                hasher.write_f32(thumb_origin_in_raster.y - rect.y as f32);
            } else {
                hasher.write_f32(thumb.x);
                hasher.write_f32(thumb.y);
                hasher.write_i32(rect.x);
                hasher.write_i32(rect.y);
            }
        });
        [gutter, thumb]
    }

    /// The hash of what compositing the layers of a node inside `effect` reads of the effect: its values, where it is,
    /// and the clips it is entered within, which changes wherever the composited effect draws differently.
    pub fn content_hash_of_composited_effect(&self, effect: EffectNodeIndex) -> ContentHash {
        self.effect_content_hash(effect, EffectHashScope::AllEffects)
    }

    fn write_depth_sorting(&self, hasher: &mut ContentHasher, spatial: SpatialNodeIndex) {
        if let Some(root) = self.depth_sorting_root(spatial) {
            hasher.write_u32(1);
            hasher.write_u32(root.0);
        }
    }

    fn content_hash_of_whole_list(&self) -> FrameStateHash {
        let mut hasher = ContentHasher::new();
        for chunk in self.list.display_list.chunks() {
            for (index, run) in chunk.runs().iter().enumerate() {
                let run_index = RunIndexInChunk(index as u32);
                hasher.write_frame_state(self.content_hash_of_run(chunk, run_index));
                self.write_depth_sorting(&mut hasher, run.context.spatial);
            }
        }
        hasher.finish_frame_state()
    }

    fn write_replay_item(
        &self,
        hasher: &mut ContentHasher,
        bound_layer: &LayerBoundToListAndGeometry,
        item: TileReplayItem,
        near_area: Option<&mut ContentHashesNearArea>,
    ) {
        let chunk_index = bound_layer.held_chunk(item.slot).chunk_index;
        let chunk = self.list.display_list.chunk(chunk_index);
        let range = bound_layer.placed_record_range(item.slot, item.range_index);
        let records = chunk
            .record_table()
            .records_in(range.first_record_index..range.end_record_index);
        let hash = match near_area {
            Some(near_area) if range.is_spread_by_no_filter => {
                self.content_hash_of_placed_range_near_area(chunk, range, near_area)
            }
            _ => self.content_hash_of_records_without_frame_state(range.context, records),
        };
        hasher.write_frame_state(self.with_frame_state_of_records(hash, chunk, records));
        self.write_depth_sorting(hasher, range.context.spatial);
    }

    fn bind_layer_to_list_and_geometry(
        &self,
        stack: &LayerStack,
        layer_index: LayerIndex,
        previous_chunks: Option<Vec<ChunkHeldByLayer>>,
    ) -> LayerBoundToListAndGeometry {
        let display_list = self.list.display_list;
        if stack.one_layer_list_cannot_tell_which_records_show_in_tile() {
            debug_assert_eq!(stack.base_layer, layer_index);
            return LayerBoundToListAndGeometry {
                held_chunks: Vec::new(),
                runs_replayed_whole: HashMap::new(),
                backdrop_reads: BackdropReadsOfLayer::new(Vec::new()),
                replays_every_record_into_every_tile: true,
                replays_records_reading_frame_state_hashed_for_the_list: !display_list
                    .summary()
                    .live_content_records
                    .is_empty(),
            };
        }
        let LayerContent::Painted(runs) = stack.layer(layer_index).content else {
            unreachable!("only painted layers are bound to tiles");
        };
        let held_chunks = if let Some(mut chunks) = previous_chunks {
            for held in &mut chunks {
                let chunk = display_list.chunk(held.chunk_index);
                let indices = held.placement.runs.iter().map(|run| run.run_index);
                let hash = self.placement_inputs_hash(chunk, indices.clone());
                if hash != held.placement.placement_inputs_hash() {
                    held.placement = self.placement_of_runs_of_chunk(chunk, indices, hash);
                }
            }
            chunks
        } else {
            self.held_chunks_with_their_placements(runs)
        };
        let backdrop_reads = self.backdrop_reads_of_held_runs(stack, layer_index, &held_chunks);
        let runs_replayed_whole = self.runs_replayed_whole(&held_chunks, &backdrop_reads);
        let held_runs_read_frame_state_hashed_for_the_list =
            self.list.held_runs_read_frame_state_hashed_for_the_list(&held_chunks);
        let mut bound_layer = LayerBoundToListAndGeometry {
            held_chunks,
            runs_replayed_whole,
            backdrop_reads,
            replays_every_record_into_every_tile: false,
            replays_records_reading_frame_state_hashed_for_the_list: held_runs_read_frame_state_hashed_for_the_list,
        };
        bound_layer.work_out_reach_of_held_records(display_list);
        bound_layer
    }

    fn held_chunks_with_their_placements(&self, ranges: &[Range<usize>]) -> Vec<ChunkHeldByLayer> {
        let mut parts = ranges
            .iter()
            .flat_map(|runs| self.list.display_list.parts_of_run_range(runs.clone()))
            .peekable();
        let mut held_chunks = Vec::new();
        let mut held_run_indices = Vec::new();
        while let Some((chunk_index, runs)) = parts.next() {
            held_run_indices.clear();
            held_run_indices.extend(runs.map(RunIndexInChunk));
            // The layer can skip runs inside this chunk, for example around a canvas.
            while let Some((_, runs)) = parts.next_if(|(chunk, _)| *chunk == chunk_index) {
                held_run_indices.extend(runs.map(RunIndexInChunk));
            }
            let chunk = self.list.display_list.chunk(chunk_index);
            let indices = held_run_indices.iter().copied();
            let hash = self.placement_inputs_hash(chunk, indices.clone());
            let placement = self.placement_of_runs_of_chunk(chunk, indices, hash);
            held_chunks.push(ChunkHeldByLayer {
                chunk_index,
                placement,
                reach_of_held_records: Reach::Nothing,
            });
        }
        held_chunks
    }

    fn backdrop_reads_of_held_runs(
        &self,
        stack: &LayerStack,
        layer_index: LayerIndex,
        held_chunks: &[ChunkHeldByLayer],
    ) -> BackdropReadsOfLayer {
        let display_list = self.list.display_list;
        let tree = self.list.tree;
        let reads_backdrop = |node: &EffectNode| matches!(&node.data, EffectNodeData::Effects(effects) if effects.backdrop_filter.is_some());
        if !self
            .list
            .has_backdrop_filter
            .get_or_init(|| tree.effect_nodes.iter().any(reads_backdrop))
        {
            return BackdropReadsOfLayer::new(Vec::new());
        }
        let effect_composited_around_layer = stack.effect_of_layer(layer_index).unwrap_or(EffectNodeIndex::NONE);
        let mut effect_was_visited = vec![false; tree.effect_nodes.len()];
        let mut backdrop_reads_in_paint_order = Vec::new();
        for held_chunk in held_chunks {
            let runs = display_list.chunk(held_chunk.chunk_index).runs();
            for placed in &held_chunk.placement.runs {
                let run = &runs[placed.run_index.0 as usize];
                let first_read_entered_at_run = backdrop_reads_in_paint_order.len();
                let mut effect = run.context.effect;
                while !effect.is_none()
                    && effect != effect_composited_around_layer
                    && !effect_was_visited[effect.0 as usize]
                {
                    effect_was_visited[effect.0 as usize] = true;
                    let node = &tree.effect_nodes[effect.0 as usize];
                    if reads_backdrop(node) {
                        backdrop_reads_in_paint_order.push(
                            self.backdrop_read_in_layer(effect, ListPosition::new(held_chunk.chunk_index, run.offset)),
                        );
                    }
                    effect = node.parent;
                }
                backdrop_reads_in_paint_order[first_read_entered_at_run..].reverse();
            }
        }
        BackdropReadsOfLayer::new(backdrop_reads_in_paint_order)
    }

    /// The held runs of the 3D sorting contexts that sort their planes by depth, which replay whole wherever any run of
    /// their context shows.
    fn runs_replayed_whole(
        &self,
        held_chunks: &[ChunkHeldByLayer],
        backdrop_reads: &BackdropReadsOfLayer,
    ) -> RunsReplayedWhole {
        let list = self.list;
        if !list.tree_sorts_planes_by_depth || self.geometry.raster_root().is_some() || self.geometry.is_of_a_plane() {
            return RunsReplayedWhole::default();
        }
        let display_list = list.display_list;
        // A depth sort splits and orders the planes of its context by every one of them, so the runs of the context
        // replay whole wherever any of them shows.
        let mut reach_and_first_position_by_root_of_sorting_context: BTreeMap<u32, (Reach<IntRect>, ListPosition)> =
            BTreeMap::new();
        let mut held_runs_replayed_whole: Vec<(ChunkIndexInList, RunIndexInChunk, SpatialNodeIndex)> = Vec::new();
        for held_chunk in held_chunks {
            let runs = display_list.chunk(held_chunk.chunk_index).runs();
            for placed in &held_chunk.placement.runs {
                let run_index = placed.run_index;
                let run = &runs[run_index.0 as usize];
                let Some(root_of_sorting_context) = self.depth_sorting_root(run.context.spatial) else {
                    continue;
                };
                let position = ListPosition::new(held_chunk.chunk_index, run.offset);
                let whole_run_reach =
                    held_chunk.placement.record_ranges[placed.end_binned_range_index.0 as usize].reach;
                reach_and_first_position_by_root_of_sorting_context
                    .entry(root_of_sorting_context.0)
                    .and_modify(|(united_reach, first_position)| {
                        *united_reach = united_reach.united(whole_run_reach);
                        *first_position = (*first_position).min(position);
                    })
                    .or_insert((whole_run_reach, position));
                held_runs_replayed_whole.push((held_chunk.chunk_index, run_index, root_of_sorting_context));
            }
        }
        held_runs_replayed_whole
            .into_iter()
            .map(|(chunk_index, run_index, root_of_sorting_context)| {
                let (sorting_context_reach, first_position) =
                    reach_and_first_position_by_root_of_sorting_context[&root_of_sorting_context.0];
                let run_replayed_whole = RunReplayedWholeWhereverSortingContextShows {
                    reach: backdrop_reads.reach_extended_through_reads(sorting_context_reach, first_position),
                };
                ((chunk_index, run_index), run_replayed_whole)
            })
            .collect()
    }

    /// The tiles of `layer_index` bound to the list and the geometry of the frame and to the layer in `stack`, with no
    /// tile keyed yet.
    pub fn bind_layer(&self, stack: &LayerStack, layer_index: LayerIndex) -> LayerTileKeys {
        self.bind_layer_with_previous_chunks(stack, layer_index, None)
    }

    /// The geometry changed within the same stack and display list. The layer still holds the same runs
    /// in the same chunks, but they can reach different cells and read different pixels.
    pub fn rebind_layer(&self, stack: &LayerStack, keys: &mut LayerTileKeys) {
        let chunks = std::mem::take(&mut keys.bound_layer.held_chunks);
        *keys = self.bind_layer_with_previous_chunks(stack, keys.layer, Some(chunks));
    }

    fn bind_layer_with_previous_chunks(
        &self,
        stack: &LayerStack,
        layer_index: LayerIndex,
        previous_chunks: Option<Vec<ChunkHeldByLayer>>,
    ) -> LayerTileKeys {
        LayerTileKeys {
            layer: layer_index,
            cells: BTreeMap::new(),
            cells_looked_at: CellRange::NONE,
            bound_layer: self.bind_layer_to_list_and_geometry(stack, layer_index, previous_chunks),
            values_of_frame_tiles_were_keyed_with: None,
        }
    }

    /// Bin the layer's runs into newly visible cells. Rehash cached tiles when their raster settings, geometry
    /// or frame inputs change, and release cells outside the retained area.
    pub fn key_shown_tiles(
        &self,
        tile_keys: &mut LayerTileKeys,
        stack: &LayerStack,
        raster_settings_hash: ContentHash,
        shown_rect: IntRect,
        kept_rect: IntRect,
    ) -> TileKeyingCounts {
        let list = self.list;
        let layer_index = tile_keys.layer;
        let layer = &stack.layer(layer_index);
        tile_keys
            .cells
            .retain(|coord, _| !coord.cell_rect().intersected(kept_rect).is_empty());
        tile_keys.cells_looked_at = tile_keys.cells_looked_at.intersected(CellRange::touched_by(kept_rect));
        let bound_layer = &tile_keys.bound_layer;
        let mut bins = bins_for_new_cells(
            &mut tile_keys.cells,
            &mut tile_keys.cells_looked_at,
            bound_layer,
            stack.base_layer == layer_index,
            shown_rect,
        );

        let mut counts = TileKeyingCounts::default();
        let rect_rasters_of_space_stay_within =
            stack.rect_rasters_of_space_stay_within(layer.placement.raster_space_index);
        let values_of_frame = TileKeyInputs {
            frame_state_hash: bound_layer
                .replays_records_reading_frame_state_hashed_for_the_list
                .then_some(list.frame_state_hash),
            tree_copy_number: list.tree.copy.number(),
            raster_settings_hash,
            rect_rasters_of_space_stay_within,
        };
        // A whole-list replay reads the same records in every cell. Share its hash only for this frame.
        let whole_list_hash = OnceCell::new();
        let key_tile = |tile: &mut KeyedTile| {
            self.key_tile(
                bound_layer,
                tile,
                raster_settings_hash,
                rect_rasters_of_space_stay_within,
                &whole_list_hash,
            );
        };
        if tile_keys.values_of_frame_tiles_were_keyed_with.replace(values_of_frame) != Some(values_of_frame) {
            for tile in tile_keys.cells.values_mut().flatten() {
                key_tile(tile);
                counts.tiles_keyed += 1;
            }
        }

        if bins.is_empty() {
            return counts;
        }
        self.bin_new_cells(bound_layer, stack, layer_index, &mut bins);
        for (coord, mut tile) in bins {
            if let Some(tile) = &mut tile {
                key_tile(tile);
                counts.tiles_keyed += 1;
                counts.cells_binned += 1;
            }
            tile_keys.cells.insert(coord, tile);
        }
        counts
    }

    /// Bin the runs already assigned to this layer, including the border each tile rasters around its cell.
    fn bin_new_cells(
        &self,
        bound_layer: &LayerBoundToListAndGeometry,
        stack: &LayerStack,
        layer_index: LayerIndex,
        bins: &mut [(TileCoord, Option<KeyedTile>)],
    ) {
        let is_base = stack.base_layer == layer_index;
        let new_cells_area_with_tile_borders = with_tile_border(
            bins.iter()
                .fold(IntRect::default(), |cells, (coord, _)| cells.united(coord.cell_rect())),
        );
        let replays_nonempty_list =
            bound_layer.replays_every_record_into_every_tile && self.list.display_list.run_count() > 0;
        let empty_tile = |coord: TileCoord| KeyedTile {
            coord,
            layer_index,
            content_hash: 0,
            draws_image_with_gain_map: false,
            content_bounds: if replays_nonempty_list {
                coord.cell_rect()
            } else {
                IntRect::default()
            },
            raster_margin_in_device_pixels: bound_layer.backdrop_reads.raster_margin_of_cell(coord.cell_rect()),
            replay_items_in_paint_order: Vec::new(),
        };
        if is_base {
            for (coord, bin) in bins.iter_mut() {
                *bin = Some(empty_tile(*coord));
            }
        }
        let mut add_to_bins = |item: TileReplayItem, reach: Reach<IntRect>| {
            let reach_in_new_cells = reach.part_of(new_cells_area_with_tile_borders);
            if reach_in_new_cells.is_empty() {
                return;
            }
            let cells_whose_tile_borders_the_item_reaches = CellRange::touched_by(with_tile_border(reach_in_new_cells));
            // The new cells can lie far apart, with many more cells between them than they are.
            for_each_entry_within(bins, cells_whose_tile_borders_the_item_reaches, |coord, bin| {
                let tile = bin.get_or_insert_with(|| empty_tile(coord));
                tile.content_bounds = tile.content_bounds.united(reach.part_of(coord.cell_rect()));
                tile.replay_items_in_paint_order.push(item);
            });
        };
        for (slot, held_chunk) in bound_layer.held_chunks.iter().enumerate() {
            if held_chunk
                .reach_of_held_records
                .part_of(new_cells_area_with_tile_borders)
                .is_empty()
            {
                continue;
            }
            bound_layer.for_each_held_item(HeldChunkIndex(slot as u32), &mut add_to_bins);
        }
    }

    /// Hash the tile and its raster border. An empty cell in a transparent layer has no tile.
    fn key_tile(
        &self,
        bound_layer: &LayerBoundToListAndGeometry,
        tile: &mut KeyedTile,
        raster_settings_hash: ContentHash,
        rect_rasters_stay_within: Option<IntRect>,
        whole_list_hash: &OnceCell<FrameStateHash>,
    ) {
        let coord = tile.coord;
        let raster_margin_of_cell = tile.raster_margin_in_device_pixels;
        let part_of_rect_rasters_stay_within_that_tiles_of_cell_read =
            rect_rasters_stay_within.and_then(|within| match raster_margin_of_cell {
                Some(0) => None,
                Some(margin) => {
                    Some(within.intersected(
                        with_tile_border(coord.cell_rect()).inflated_edges(margin, margin, margin, margin),
                    ))
                }
                None => Some(within),
            });

        let mut hasher = ContentHasher::new();
        hasher.write_content_hash(raster_settings_hash);
        hasher.write_i32(coord.column);
        hasher.write_i32(coord.row);
        hasher.write_bool(bound_layer.replays_every_record_into_every_tile);
        match part_of_rect_rasters_stay_within_that_tiles_of_cell_read {
            Some(part) => hasher.write_int_rect(part),
            None => hasher.write_u32(0),
        }
        if bound_layer.replays_every_record_into_every_tile {
            hasher.write_frame_state(*whole_list_hash.get_or_init(|| self.content_hash_of_whole_list()));
        } else {
            let mut near_area = ContentHashesNearArea::of_cell(coord, raster_margin_of_cell);
            for &item in &tile.replay_items_in_paint_order {
                self.write_replay_item(&mut hasher, bound_layer, item, near_area.as_mut());
            }
        }
        tile.content_hash = hasher.finish();
        tile.draws_image_with_gain_map = hasher.draws_image_with_gain_map
            || (bound_layer.replays_every_record_into_every_tile
                && self.list.frame_state_hash.draws_image_with_gain_map);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::DisplayListBuilder;
    use crate::display_list::commands::{
        DeclareMaskContent, FillRect, FillRoundedRectRing, VISUAL_VIEWPORT_NODE_INDEX,
    };
    use crate::display_list::layers::planning::{LayerStackInputs, plan_layer_stack};
    use crate::display_list::layers::{
        CompositingNode, LayerIdentity, LayerStack, LayeringObstacles, SpaceToFrame, WhyListIsOneLayer,
    };
    use crate::display_list::placement::{
        RasterSpaceIndex, RasterSpaces, WhatEverySpaceOfTreeShares, raster_scroll_offsets,
    };
    use crate::display_list::test_fixtures::{
        GREEN, ListOfOneChunk, NO_FRAME_STATE, VIEWPORT, animation_of, canvas, caret, chunk_of, effects,
        element_with_filter, fill, frosted_glass, opacity_animation_of, raster_settings_hash_by_layer, transform,
        transform_animation_of, tree_with_document_scroll, tree_with_root_isolation_effect,
    };
    use crate::display_list::tiles::{TILE_HEIGHT_IN_DEVICE_PIXELS, TILE_WIDTH_IN_DEVICE_PIXELS};
    use crate::host::FfiVisualAnimationTargetKind;
    use crate::visual_context::VisualContextTree;
    use crate::visual_context::{EffectsData, SpatialData, TransformData};
    use libgfx_rust::{AffineTransform, CompositingAndBlendingOperator};

    const RED: Color = Color::from_rgb(255, 0, 0);
    const BLUE: Color = Color::from_rgb(0, 0, 255);

    // The recorder declares a mask's content in the run of the masked box's own background. The compositor composites
    // a mask around a layer of its own, so no tile inside the mask replays the declaration or the records painted with
    // it, and the mask itself is keyed with the content.
    #[test]
    fn a_mask_the_compositor_composites_is_keyed_with_the_content_it_declares_which_no_tile_inside_it_replays() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let masked = alpha_mask(&mut tree, root, IntRect::new(0, 0, 100, 400));
        let faded = tree.append_effect_node_under(masked, effects(1.0, CompositingAndBlendingOperator::Normal));
        tree.set_visual_animations(vec![opacity_animation_of(faded.effect, 0.0, 1.0)]);

        let content_hash_of_mask_declaring_content_of = |color_of_mask_content: Color| {
            let mut list = ListOfOneChunk::default();
            let declaration_position = ListPosition::new(ChunkIndexInList(0), list.builder.byte_size() as u32);
            let declaration = list.builder.begin_group::<DeclareMaskContent>(Vec::new());
            list.builder
                .append(&fill(IntRect::new(0, 0, 100, 400), color_of_mask_content), &[], masked);
            let content = list.builder.group_content_span(&declaration);
            list.builder.finish_group(
                declaration,
                &DeclareMaskContent {
                    rect: IntRect::new(0, 0, 100, 400),
                    effect: masked.effect,
                    content,
                },
                masked,
            );
            let background_position = ListPosition::new(ChunkIndexInList(0), list.builder.byte_size() as u32);
            list = list
                .with(fill(IntRect::new(0, 0, 100, 400), BLUE), masked)
                .with(fill(IntRect::new(0, 200, 30, 30), GREEN), faded);
            let foreground_position = ListPosition::new(ChunkIndexInList(0), list.builder.byte_size() as u32);
            list = list.with(fill(IntRect::new(10, 210, 80, 80), RED), masked);

            let display_list = list.storage();
            let stack = stack_of(&display_list, &tree.with_visual_animation_samples(0));
            assert!(stack.groups().any(|composited| composited.effect == masked.effect));
            let layer = stack.layer_of_run(display_list.run_count() - 1).unwrap();
            let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
            let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
            let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
            let mut tile_keys = raster_space.bind_layer(&stack, layer);
            key_layer(&raster_space, &mut tile_keys, &stack, layer, VIEWPORT);
            let spans = tile_keys
                .record_spans_of_tiles(tile_keys.tiles_within(TileCoord::new(0, 0).cell_rect()))
                .unwrap();
            assert!(spans.iter().any(|span| span.contains(foreground_position)));
            assert!(!spans.iter().any(|span| span.contains(declaration_position)));
            assert!(!spans.iter().any(|span| span.contains(background_position)));
            raster_space.content_hash_of_composited_effect(masked.effect)
        };
        assert_eq!(
            content_hash_of_mask_declaring_content_of(GREEN),
            content_hash_of_mask_declaring_content_of(GREEN)
        );
        assert_ne!(
            content_hash_of_mask_declaring_content_of(GREEN),
            content_hash_of_mask_declaring_content_of(RED)
        );
    }

    fn stack_of(display_list: &DisplayListStorage, tree: &VisualContextTree) -> LayerStack {
        plan_layer_stack(&LayerStackInputs {
            list: display_list,
            tree,
            scroll_offsets: &[],
            viewport_rect: VIEWPORT,
            scrollers_in_use: &tree.compositor_scroll_table().scrollers_a_wheel_can_scroll(),
            still_canvases: &[],
        })
        .stack
    }

    fn one_layer_replaying_whole_list_within(viewport: IntRect, display_list: &DisplayListStorage) -> LayerStack {
        LayerStack::one_layer_replaying_whole_list(
            viewport,
            display_list.run_count(),
            None,
            LayeringObstacles::default(),
        )
    }

    fn alpha_mask(tree: &mut VisualContextTree, parent: ContextRef, rect: IntRect) -> ContextRef {
        tree.append_effect_node_under(
            parent,
            EffectNodeData::Mask(crate::visual_context::MaskData {
                rect,
                kind: libgfx_rust::MaskKind::Alpha,
                origin: crate::visual_context::MaskLayerOrigin::CssMaskLayers,
                masks_backdrop: false,
            }),
        )
    }

    fn geometry_of_space<'a>(
        tree: &'a VisualContextTree,
        stack: &LayerStack,
        raster_space_index: RasterSpaceIndex,
    ) -> RasterSpaceGeometry<'a> {
        let spaces = RasterSpaces::of_spaces(tree, stack.spaces.clone());
        RasterSpaceGeometry::new(
            tree,
            &spaces,
            raster_space_index,
            Arc::default(),
            &WhatEverySpaceOfTreeShares::of(tree),
        )
    }

    // Keys the tiles of the layer within `shown_rect`, and forgets those outside it.
    fn key_layer(
        raster_space: &TileKeyingOfRasterSpace<'_>,
        tile_keys: &mut LayerTileKeys,
        stack: &LayerStack,
        layer_index: LayerIndex,
        shown_rect: IntRect,
    ) -> TileKeyingCounts {
        raster_space.key_shown_tiles(
            tile_keys,
            stack,
            raster_settings_hash_by_layer(stack)[layer_index.0],
            shown_rect,
            shown_rect,
        )
    }

    #[test]
    fn a_wide_run_has_one_owner_in_all_three_tiles_across_a_canvas() {
        let (tree, root) = tree_with_root_isolation_effect(1.0);
        let viewport = IntRect::new(0, 0, 3 * TILE_WIDTH_IN_DEVICE_PIXELS, TILE_HEIGHT_IN_DEVICE_PIXELS);
        for (top, expected_owner) in [(150, LayerIndex(0)), (50, LayerIndex(2))] {
            let mut list = ListOfOneChunk::default()
                .with(fill(viewport, GREEN), root)
                .with(canvas(IntRect::new(10, 10, 100, 100), 1), root)
                .with(fill(IntRect::new(20, 20, 40, 40), BLUE), root);
            let wide_record = ListPosition::new(ChunkIndexInList(0), list.builder.byte_size() as u32);
            list = list.with(
                fill(IntRect::new(10, top, 2 * TILE_WIDTH_IN_DEVICE_PIXELS + 100, 30), RED),
                root,
            );
            let list = list.storage();
            let stack = plan_layer_stack(&LayerStackInputs {
                list: &list,
                tree: &tree,
                scroll_offsets: &[],
                viewport_rect: viewport,
                scrollers_in_use: &[],
                still_canvases: &[],
            })
            .stack;
            assert_eq!(stack.layers().len(), 3);
            let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
            let keys = TileKeyingOfList::new(&list, &tree, &stack, NO_FRAME_STATE);
            let space = TileKeyingOfRasterSpace::new(&keys, &geometry);
            for layer in [stack.base_layer, LayerIndex(2)] {
                let mut keys = space.bind_layer(&stack, layer);
                key_layer(&space, &mut keys, &stack, layer, viewport);
                for column in 0..3 {
                    let tile = keys.tile(TileCoord::new(column, 0));
                    let replays_wide_record = keys
                        .record_spans_of_tiles(tile)
                        .unwrap()
                        .iter()
                        .any(|span| span.contains(wide_record));
                    assert_eq!(
                        replays_wide_record,
                        layer == expected_owner,
                        "column {column}, top {top}"
                    );
                    if expected_owner == stack.base_layer && layer != expected_owner && column > 0 {
                        assert!(tile.is_none());
                    }
                }
            }
        }
    }

    fn tiles_within(tile_keys: &LayerTileKeys, rect: IntRect) -> Vec<(TileCoord, LayerIndex, ContentHash)> {
        tile_keys
            .tiles_within(rect)
            .map(|tile| (tile.coord, tile.layer_index, tile.content_hash))
            .collect()
    }

    // Each frame binds the layer again under a geometry of its own.
    fn key_layer_in_frames_in_turn(
        frames: &[(&DisplayListStorage, &VisualContextTree, &LayerStack)],
        raster_space_index: RasterSpaceIndex,
        layer_index: LayerIndex,
    ) -> Vec<(u64, TileKeyingCounts, Vec<(TileCoord, LayerIndex, ContentHash)>)> {
        frames
            .iter()
            .map(|&(display_list, tree, stack)| {
                let list_keying = TileKeyingOfList::new(display_list, tree, stack, NO_FRAME_STATE);
                let geometry = geometry_of_space(tree, stack, raster_space_index);
                let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
                let mut tile_keys = raster_space.bind_layer(stack, layer_index);
                let counts = key_layer(&raster_space, &mut tile_keys, stack, layer_index, VIEWPORT);
                (raster_space.chunks_placed(), counts, tiles_within(&tile_keys, VIEWPORT))
            })
            .collect()
    }

    fn animated_box_tree_and_list(
        animated_operation: crate::host::FfiVisualAnimationTransformOperationKind,
        value_at_end: f32,
    ) -> (VisualContextTree, Arc<DisplayListStorage>, SpatialNodeIndex) {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let moving_node = tree.append_spatial(
            SpatialData::Transform(TransformData {
                origin: FloatPoint::default(),
                ..transform(FloatRect::new(0.0, 0.0, 50.0, 50.0))
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        tree.set_visual_animations(vec![transform_animation_of(
            moving_node,
            animated_operation,
            0.0,
            value_at_end,
        )]);
        let moving = ContextRef {
            spatial: moving_node,
            ..root
        };
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(VIEWPORT, GREEN), root),
            chunk_of(fill(IntRect::new(100, 300, 50, 50), BLUE), moving),
            chunk_of(fill(IntRect::new(600, 400, 20, 20), RED), root),
        ])
        .unwrap();
        (tree, display_list, moving_node)
    }

    // A skew through a right angle leaves nothing to bound where the box goes, so it stays in the tiles of the viewport.
    #[test]
    fn an_animation_sample_places_again_only_the_chunks_under_the_node_it_moves() {
        let (tree, display_list, _) =
            animated_box_tree_and_list(crate::host::FfiVisualAnimationTransformOperationKind::SkewX, 2.0);
        let at_start = tree.with_visual_animation_samples(0);
        let halfway = tree.with_visual_animation_samples(500_000_000);
        let stack = stack_of(&display_list, &at_start);
        assert_eq!(stack.spaces.len(), 2);
        assert_eq!(stack.layers().len(), 1);
        assert_eq!(
            stack_of(&display_list, &halfway).layers().collect::<Vec<_>>(),
            stack.layers().collect::<Vec<_>>()
        );

        let turns = key_layer_in_frames_in_turn(
            &[(&display_list, &at_start, &stack), (&display_list, &halfway, &stack)],
            RasterSpaceIndex::VIEWPORT,
            LayerIndex(0),
        );
        assert_eq!(turns[0].0, 3);
        // Only the chunk under the moving node is placed again.
        assert_eq!(turns[1].0, 1);
    }

    #[test]
    fn an_animation_sample_leaves_the_tiles_of_the_space_of_the_node_it_moves_alike() {
        let (tree, display_list, moving_node) =
            animated_box_tree_and_list(crate::host::FfiVisualAnimationTransformOperationKind::TranslateX, 400.0);
        let at_start = tree.with_visual_animation_samples(0);
        let halfway = tree.with_visual_animation_samples(500_000_000);
        let stack = stack_of(&display_list, &at_start);
        let animated_space = RasterSpaceIndex(1);
        assert_eq!(stack.spaces[animated_space.0].anchor, moving_node);
        let turns = key_layer_in_frames_in_turn(
            &[(&display_list, &at_start, &stack), (&display_list, &halfway, &stack)],
            animated_space,
            layer_of_space(&stack, animated_space),
        );
        assert_eq!(turns[0].0, 1);
        let (chunks_placed, _, hashes) = &turns[1];
        assert_eq!(*chunks_placed, 0);
        assert_eq!(hashes, &turns[0].2);
    }

    // A page that scrolls, with a 3D rendering context of two planes that sort by depth: a card that `card_matrix` turns,
    // and a badge in front of the plane of the context.
    fn page_with_a_card_and_a_badge(
        card_matrix: FloatMatrix4x4,
    ) -> (VisualContextTree, ContextRef, ContextRef, ContextRef) {
        let (mut tree, _, document) = tree_with_document_scroll();
        let context_root = tree.append_spatial(
            SpatialData::Transform(TransformData {
                establishes_sorting_context: true,
                ..transform(VIEWPORT.to_float())
            }),
            document.spatial,
        );
        let mut plane = |matrix| ContextRef {
            spatial: tree.append_spatial(
                SpatialData::Transform(TransformData {
                    matrix,
                    sorting_context_root_index: Some(context_root),
                    ..transform(FloatRect::new(100.0, 100.0, 200.0, 200.0))
                }),
                context_root,
            ),
            ..document
        };
        let card = plane(card_matrix);
        let badge = plane(libgfx_rust::translation_matrix(0.0, 0.0, 20.0));
        let mut receding = FloatMatrix4x4::identity();
        receding.elements[3][0] = 0.001;
        plane(receding);
        (tree, document, card, badge)
    }

    fn page_card_and_badge(
        document: ContextRef,
        card: ContextRef,
        badge: ContextRef,
        color_of_card: Color,
    ) -> Arc<DisplayListStorage> {
        ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), document)
            .with(fill(IntRect::new(100, 100, 200, 200), color_of_card), card)
            .with(fill(IntRect::new(150, 150, 50, 50), BLUE), badge)
            .storage()
    }

    // Per layer, the hashes of the tiles it holds within the viewport, each keyed in its space under `scroll_offsets`.
    fn tile_hashes_of_each_layer(
        display_list: &DisplayListStorage,
        tree: &VisualContextTree,
        stack: &LayerStack,
        scroll_offsets: &[FloatPoint],
    ) -> Vec<Vec<(TileCoord, LayerIndex, ContentHash)>> {
        let list_keying = TileKeyingOfList::new(display_list, tree, stack, NO_FRAME_STATE);
        let spaces = RasterSpaces::of_spaces(tree, stack.spaces.clone());
        let what_every_space_shares = WhatEverySpaceOfTreeShares::of(tree);
        (0..stack.layers().len())
            .map(|index| {
                let layer_index = LayerIndex(index);
                let space = stack.space_of_layer(layer_index);
                let offsets = raster_scroll_offsets(&stack.spaces, space, scroll_offsets);
                let geometry = RasterSpaceGeometry::new(tree, &spaces, space, offsets, &what_every_space_shares);
                let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
                let mut tile_keys = raster_space.bind_layer(stack, layer_index);
                key_layer(&raster_space, &mut tile_keys, stack, layer_index, VIEWPORT);
                tiles_within(&tile_keys, VIEWPORT)
            })
            .collect()
    }

    fn receding_to_the_right_by(perspective: f32) -> FloatMatrix4x4 {
        let mut matrix = FloatMatrix4x4::identity();
        matrix.elements[3][0] = perspective;
        matrix
    }

    #[test]
    fn turning_a_plane_shown_in_perspective_keys_no_tile_anew() {
        let (tilted, document, card, badge) = page_with_a_card_and_a_badge(receding_to_the_right_by(0.0004));
        let (turned, _, _, _) = page_with_a_card_and_a_badge(receding_to_the_right_by(0.0006));
        let list = page_card_and_badge(document, card, badge, RED);
        let (tilted_stack, turned_stack) = (stack_of(&list, &tilted), stack_of(&list, &turned));
        assert_eq!(
            tilted_stack.layers().map(|layer| layer.identity).collect::<Vec<_>>(),
            turned_stack.layers().map(|layer| layer.identity).collect::<Vec<_>>()
        );
        for run in [1, 2] {
            let layer = tilted_stack.layer_of_run(run).unwrap();
            assert!(tilted_stack.spaces[tilted_stack.space_of_layer(layer).0].is_of_a_plane());
        }
        let layer_of_card = tilted_stack.layer_of_run(1).unwrap();
        assert!(
            tilted_stack.spaces[tilted_stack.space_of_layer(layer_of_card).0]
                .raster_root()
                .is_some()
        );
        let hashes_when_tilted = tile_hashes_of_each_layer(&list, &tilted, &tilted_stack, &[]);
        assert!(hashes_when_tilted.iter().all(|hashes| !hashes.is_empty()));
        assert_eq!(
            hashes_when_tilted,
            tile_hashes_of_each_layer(&list, &turned, &turned_stack, &[])
        );
    }

    #[test]
    fn a_plane_shown_without_perspective_is_rastered_as_content_of_the_space_around_it() {
        let (at_rest, document, card, badge) =
            page_with_a_card_and_a_badge(libgfx_rust::translation_matrix(0.0, 0.0, 10.0));
        let (moved, _, _, _) = page_with_a_card_and_a_badge(libgfx_rust::translation_matrix(40.0, 0.0, 10.0));
        let list = page_card_and_badge(document, card, badge, RED);
        let (stack_at_rest, moved_stack) = (stack_of(&list, &at_rest), stack_of(&list, &moved));
        let (layer_of_card, layer_of_badge) = (
            stack_at_rest.layer_of_run(1).unwrap(),
            stack_at_rest.layer_of_run(2).unwrap(),
        );
        let space_of_card = stack_at_rest.space_of_layer(layer_of_card);
        assert!(stack_at_rest.spaces[space_of_card.0].is_of_a_plane());
        assert!(stack_at_rest.spaces[space_of_card.0].raster_root().is_none());
        let composite_offsets = stack_at_rest.composite_offsets(&[]);
        assert_eq!(
            stack_at_rest.spaces_to_frame(&composite_offsets, |_| FloatMatrix4x4::identity())[space_of_card.0],
            SpaceToFrame::Offset(composite_offsets[space_of_card.0])
        );
        let (before, after) = (
            tile_hashes_of_each_layer(&list, &at_rest, &stack_at_rest, &[]),
            tile_hashes_of_each_layer(&list, &moved, &moved_stack, &[]),
        );
        assert_ne!(before[layer_of_card.0], after[layer_of_card.0]);
        assert_eq!(before[layer_of_badge.0], after[layer_of_badge.0]);
    }

    #[test]
    fn new_content_of_one_plane_keys_anew_only_the_tiles_of_its_layer() {
        let (tree, document, card, badge) =
            page_with_a_card_and_a_badge(libgfx_rust::translation_matrix(0.0, 0.0, 10.0));
        let (red_card, blue_card) = (
            page_card_and_badge(document, card, badge, RED),
            page_card_and_badge(document, card, badge, BLUE),
        );
        let stack = stack_of(&red_card, &tree);
        assert_eq!(stack, stack_of(&blue_card, &tree));
        let layer_of_card = stack.layer_of_run(1).unwrap();
        let (before, after) = (
            tile_hashes_of_each_layer(&red_card, &tree, &stack, &[]),
            tile_hashes_of_each_layer(&blue_card, &tree, &stack, &[]),
        );
        for (index, (before, after)) in before.iter().zip(&after).enumerate() {
            assert_eq!(before == after, index != layer_of_card.0, "layer {index}");
        }
    }

    #[test]
    fn scrolling_over_planes_at_rest_keys_none_of_their_tiles_anew() {
        let (tree, document, card, badge) =
            page_with_a_card_and_a_badge(libgfx_rust::translation_matrix(0.0, 0.0, 10.0));
        let list = page_card_and_badge(document, card, badge, RED);
        let stack = stack_of(&list, &tree);
        let mut scrolled = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        scrolled[document.spatial.0 as usize] = FloatPoint { x: 0.0, y: 300.0 };
        let (before, after) = (
            tile_hashes_of_each_layer(&list, &tree, &stack, &[]),
            tile_hashes_of_each_layer(&list, &tree, &stack, &scrolled),
        );
        for layer in [1, 2].map(|run| stack.layer_of_run(run).unwrap()) {
            assert_eq!(before[layer.0], after[layer.0]);
        }
    }

    // As the compositor keys a layer across the samples of its animations where the plan says the space of the layer
    // holds nothing that moves within it: under the geometry of the first frame, to which the layer is bound once.
    fn counts_and_viewport_tile_hashes_of_samples_keyed_in_turn_under_one_geometry(
        display_list: &DisplayListStorage,
        stack: &LayerStack,
        layer_index: LayerIndex,
        samples: &[&VisualContextTree],
    ) -> Vec<(TileKeyingCounts, Vec<(TileCoord, LayerIndex, ContentHash)>)> {
        let raster_space_index = stack.space_of_layer(layer_index);
        assert!(!stack.space_holds_content_that_moves_within_it(raster_space_index));
        let geometry = geometry_of_space(samples[0], stack, raster_space_index);
        let mut tile_keys_bound_in_first_frame = None;
        samples
            .iter()
            .map(|tree| {
                let list_keying = TileKeyingOfList::new(display_list, tree, stack, NO_FRAME_STATE);
                let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
                let tile_keys =
                    tile_keys_bound_in_first_frame.get_or_insert_with(|| raster_space.bind_layer(stack, layer_index));
                let counts = key_layer(&raster_space, tile_keys, stack, layer_index, VIEWPORT);
                (counts, tiles_within(tile_keys, VIEWPORT))
            })
            .collect()
    }

    #[test]
    fn a_ring_whose_inner_edges_lie_past_the_coordinate_range_is_no_device_aligned_fill() {
        let (tree, root) = tree_with_root_isolation_effect(1.0);
        let near_the_limit = i32::MAX - 100;
        let list = ListOfOneChunk::default().with(
            FillRoundedRectRing {
                rect: IntRect::new(near_the_limit, near_the_limit, 200, 200),
                corner_radii: CornerRadii::default(),
                top_width: 150,
                right_width: 10,
                bottom_width: 10,
                left_width: 150,
                color: GREEN,
            },
            root,
        );
        let display_list = DisplayListStorage::of_builder(&list.builder);
        let stack = stack_of(&display_list, &tree);
        let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let chunk = display_list.chunk(ChunkIndexInList(0));
        let ring_record = chunk.record_table().record(RecordIndexInChunk(0));
        assert!(
            raster_space
                .device_aligned_fill_of_record(chunk, ring_record, root)
                .is_none()
        );
    }

    struct CanvasesAtGeneration(u64);

    impl LiveContentVersions for CanvasesAtGeneration {
        fn canvas_content_generation(&self, _: CanvasId) -> u64 {
            self.0
        }
        fn video_frame_id(&self, _: VideoSinkHandle) -> Option<u64> {
            None
        }
        fn image_frame_pixel_generation(&self, _: ImageFrameResourceId) -> Option<u64> {
            None
        }
        fn nested_context_frame_generation(&self, _: CompositorContextId) -> Option<u64> {
            None
        }
    }

    // How many tiles each frame keys of the layer that holds the record of `run_index`, under one geometry, as the
    // canvases of the list are at a new generation in each frame, and the tiles of the layer in the viewport after it.
    fn tiles_keyed_and_kept_in_frames_with_a_new_canvas_generation(
        list: &ListOfOneChunk,
        tree: &VisualContextTree,
        run_index: usize,
    ) -> Vec<(usize, Vec<(TileCoord, LayerIndex, ContentHash)>)> {
        let display_list = DisplayListStorage::of_builder(&list.builder);
        let stack = stack_of(&display_list, tree);
        let layer_index = stack.layer_of_run(run_index).unwrap();
        let raster_space_index = stack.space_of_layer(layer_index);
        let geometry = geometry_of_space(tree, &stack, raster_space_index);
        let mut tile_keys_bound_in_first_frame = None;
        (0..3)
            .map(|generation| {
                let live_content = CanvasesAtGeneration(generation);
                let frame_state = FrameStateReadByReplay {
                    live_content: &live_content,
                    ..NO_FRAME_STATE
                };
                let list_keying = TileKeyingOfList::new(&display_list, tree, &stack, frame_state);
                let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
                let tile_keys =
                    tile_keys_bound_in_first_frame.get_or_insert_with(|| raster_space.bind_layer(&stack, layer_index));
                let tiles_keyed = key_layer(&raster_space, tile_keys, &stack, layer_index, VIEWPORT).tiles_keyed;
                (tiles_keyed, tiles_within(tile_keys, VIEWPORT))
            })
            .collect()
    }

    // A caret with a layer of its own is in no painted layer, so its blinking keys no tile anew, even of a layer that holds other
    // live content and so reads the frame state of the list.
    #[test]
    fn a_caret_with_a_layer_keys_no_tile_anew_as_it_blinks() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let moved_by_filter = element_with_filter(
            &mut tree,
            root,
            Some(Arc::new(
                libgfx_rust::filter::Filter::Offset {
                    dx: 40.0,
                    dy: 0.0,
                    input: None,
                }
                .serialize(),
            )),
        );
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(canvas(IntRect::new(100, 100, 200, 100), 1), moved_by_filter)
            .with(caret(IntRect::new(20, 20, 2, 16)), root);
        let display_list = DisplayListStorage::of_builder(&list.builder);
        let stack = stack_of(&display_list, &tree);
        let has_layer_of = |content: LiveContent| {
            stack
                .layers()
                .any(|layer| layer.identity == LayerIdentity::Media { content, ordinal: 0 })
        };
        assert!(has_layer_of(LiveContent::Caret) && !has_layer_of(LiveContent::Canvas(CanvasId(1))));
        let layer_index = stack.layer_of_run(1).unwrap();
        let raster_space_index = stack.space_of_layer(layer_index);
        let geometry = geometry_of_space(&tree, &stack, raster_space_index);
        let live_content = CanvasesAtGeneration(0);
        let mut tile_keys_bound_in_first_frame = None;
        // The caret shows, hides and shows again.
        let tiles_keyed: Vec<usize> = [0, 600_000_000, 1_200_000_000]
            .into_iter()
            .map(|time_ns| {
                let frame_state = FrameStateReadByReplay {
                    live_content: &live_content,
                    time_ns,
                    ..NO_FRAME_STATE
                };
                let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, frame_state);
                let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
                let tile_keys =
                    tile_keys_bound_in_first_frame.get_or_insert_with(|| raster_space.bind_layer(&stack, layer_index));
                key_layer(&raster_space, tile_keys, &stack, layer_index, VIEWPORT).tiles_keyed
            })
            .collect();
        assert!(tiles_keyed[0] > 0);
        assert_eq!(tiles_keyed[1..], [0, 0]);
    }

    #[test]
    fn a_new_canvas_frame_keys_again_only_the_layers_whose_records_draw_the_canvas() {
        let canvas_rect = IntRect::new(100, 100, 200, 100);
        let (tree, root) = tree_with_root_isolation_effect(1.0);
        let list_with_canvas_in_own_layer = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(canvas(canvas_rect, 1), root);
        let display_list = DisplayListStorage::of_builder(&list_with_canvas_in_own_layer.builder);
        assert!(
            stack_of(&display_list, &tree)
                .layers()
                .any(|layer| matches!(layer.identity, LayerIdentity::Media { .. }))
        );
        let frames =
            tiles_keyed_and_kept_in_frames_with_a_new_canvas_generation(&list_with_canvas_in_own_layer, &tree, 0);
        assert!(frames[0].0 > 0);
        assert_eq!([frames[1].0, frames[2].0], [0, 0]);

        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let moved_by_filter = element_with_filter(
            &mut tree,
            root,
            Some(Arc::new(
                libgfx_rust::filter::Filter::Offset {
                    dx: 40.0,
                    dy: 0.0,
                    input: None,
                }
                .serialize(),
            )),
        );
        let list_with_canvas_in_filter = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(canvas(canvas_rect, 1), moved_by_filter);
        let display_list = DisplayListStorage::of_builder(&list_with_canvas_in_filter.builder);
        assert!(
            !stack_of(&display_list, &tree)
                .layers()
                .any(|layer| matches!(layer.identity, LayerIdentity::Media { .. }))
        );
        let frames = tiles_keyed_and_kept_in_frames_with_a_new_canvas_generation(&list_with_canvas_in_filter, &tree, 1);
        assert!(frames[0].0 > 0);
        assert_eq!([frames[1].0, frames[2].0], [frames[0].0, frames[0].0]);
        let cell_drawing_the_canvas = cell_of(canvas_rect);
        assert_eq!(
            cells_whose_hashes_differ(&frames[0].1, &frames[1].1),
            [cell_drawing_the_canvas]
        );
        assert_eq!(
            cells_whose_hashes_differ(&frames[1].1, &frames[2].1),
            [cell_drawing_the_canvas]
        );
    }

    fn cells_whose_hashes_differ(
        before: &[(TileCoord, LayerIndex, ContentHash)],
        after: &[(TileCoord, LayerIndex, ContentHash)],
    ) -> Vec<TileCoord> {
        before
            .iter()
            .zip(after)
            .filter(|(before, after)| before != after)
            .map(|(before, _)| before.0)
            .collect()
    }

    fn cell_of(rect: IntRect) -> TileCoord {
        TileCoord::of_pixel(rect.x, rect.y)
    }

    // A raster of several tiles of the viewport's space stays within the viewport, so a tile whose backdrop blur reads
    // past its cell shows the edge of the viewport where the blur reads past it.
    #[test]
    fn a_tile_whose_backdrop_blur_reads_past_its_cell_is_keyed_with_the_part_of_the_viewport_its_raster_reads() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let region_of_glass = IntRect::new(100, 450, 200, 100);
        let glass = frosted_glass(&mut tree, root, region_of_glass);
        let page = IntRect::new(0, 0, 1100, 700);
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(page, GREEN), root),
            chunk_of(fill(region_of_glass, BLUE), glass),
        ])
        .unwrap();
        let cell_above_bottom_edge_of_glass = cell_of(region_of_glass);
        let cell_below_bottom_edge_of_glass = TileCoord::of_pixel(region_of_glass.x, region_of_glass.bottom());
        assert_ne!(cell_above_bottom_edge_of_glass, cell_below_bottom_edge_of_glass);
        let tiles_of_page_within_viewport = |viewport: IntRect| {
            let stack = one_layer_replaying_whole_list_within(viewport, &display_list);
            assert_eq!(
                stack.rect_rasters_of_space_stay_within(RasterSpaceIndex::VIEWPORT),
                Some(viewport)
            );
            let (tile_keys, _) = tile_keys_after_frames_showing(
                (&display_list, &tree, &stack),
                RasterSpaceIndex::VIEWPORT,
                LayerIndex(0),
                &[page],
            );
            for cell_of_glass in [cell_above_bottom_edge_of_glass, cell_below_bottom_edge_of_glass] {
                assert!(
                    tile_keys
                        .tile(cell_of_glass)
                        .and_then(|tile| tile.raster_margin_in_device_pixels)
                        .is_some_and(|margin| margin > 0)
                );
            }
            tiles_within(&tile_keys, page)
        };
        // Only the bottom edge of the viewport moves, past the cells right of the glass too, whose tiles read nothing
        // past their cells.
        let tiles_within_shorter_viewport = tiles_of_page_within_viewport(IntRect::new(0, 0, 1100, 600));
        let tiles_within_taller_viewport = tiles_of_page_within_viewport(page);
        assert_eq!(tiles_within_shorter_viewport.len(), 4);
        assert_eq!(
            cells_whose_hashes_differ(&tiles_within_shorter_viewport, &tiles_within_taller_viewport),
            [cell_below_bottom_edge_of_glass]
        );
    }

    // Each sample keys every tile of the layer again, and only the tile that draws a value the sample changed gets a new
    // hash.
    fn assert_only_the_cell_drawing_the_sampled_value_gets_a_new_hash(
        display_list: &DisplayListStorage,
        stack: &LayerStack,
        layer_index: LayerIndex,
        tree: &VisualContextTree,
        cell_drawing_the_sampled_value: TileCoord,
    ) {
        let at_start = tree.with_visual_animation_samples(0);
        let halfway = tree.with_visual_animation_samples(500_000_000);
        let halfway_again = tree.with_visual_animation_samples(500_000_000);
        let turns = counts_and_viewport_tile_hashes_of_samples_keyed_in_turn_under_one_geometry(
            display_list,
            stack,
            layer_index,
            &[&at_start, &halfway, &halfway_again],
        );
        let keyed_from_nothing = key_layer_in_frames_in_turn(
            &[(display_list, &halfway, stack)],
            RasterSpaceIndex::VIEWPORT,
            layer_index,
        );
        assert_eq!(turns[1].1, keyed_from_nothing[0].2);
        assert_eq!(
            cells_whose_hashes_differ(&turns[0].1, &turns[1].1),
            [cell_drawing_the_sampled_value]
        );
        assert_eq!(turns[1].0.tiles_keyed, turns[1].1.len());
        assert_eq!(turns[2].0.tiles_keyed, turns[2].1.len());
        assert_eq!(turns[2].1, turns[1].1);
    }

    #[test]
    fn a_tile_kept_through_an_animation_sample_reads_the_sampled_background_color_again() {
        use crate::visual_animation::{VisualAnimationKeyframe, VisualAnimationValue};
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let animated_color = tree.append_effect(
            EffectNodeData::BackgroundColorAnimation,
            root.effect,
            VISUAL_VIEWPORT_NODE_INDEX,
            ClipNodeIndex::NONE,
        );
        let color_at = |offset: f64, color: Color| VisualAnimationKeyframe {
            offset,
            easing: crate::easing::Easing::default(),
            value: VisualAnimationValue::BackgroundColor(color),
        };
        tree.set_visual_animations(vec![animation_of(
            FfiVisualAnimationTargetKind::BackgroundColor,
            animated_color.0,
            vec![color_at(0.0, RED), color_at(1.0, BLUE)],
        )]);
        let animated_box = IntRect::new(600, 400, 20, 20);
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(VIEWPORT, GREEN), root),
            chunk_of(
                FillRect {
                    background_color_animation_effect: animated_color,
                    ..fill(animated_box, RED)
                },
                ContextRef {
                    effect: animated_color,
                    ..root
                },
            ),
        ])
        .unwrap();
        let stack = stack_of(&display_list, &tree.with_visual_animation_samples(0));
        assert_only_the_cell_drawing_the_sampled_value_gets_a_new_hash(
            &display_list,
            &stack,
            LayerIndex(0),
            &tree,
            cell_of(animated_box),
        );
    }

    struct ListWithBoxWhoseAnimatedOpacityHasNoLayer {
        display_list: Arc<DisplayListStorage>,
        stack: LayerStack,
        effect_without_layer: EffectNodeIndex,
        layer_of_box_without_layer: LayerIndex,
    }

    const BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER: IntRect = IntRect::new(600, 550, 20, 20);

    // The compositor gives layers of their own to the first effects in paint order whose opacity it animates, up to a
    // limit, and tiles draw the opacity of the others. The box of the last one is inside `around_box_without_layer`.
    fn list_with_a_box_whose_animated_opacity_has_no_layer(
        tree: &mut VisualContextTree,
        root: ContextRef,
        around_box_without_layer: ContextRef,
    ) -> ListWithBoxWhoseAnimatedOpacityHasNoLayer {
        use crate::display_list::layers::planning::MAXIMUM_ANIMATED_NODES_WITH_LAYERS;
        use crate::visual_animation::VisualAnimation;
        let faded: Vec<ContextRef> = (0..=MAXIMUM_ANIMATED_NODES_WITH_LAYERS)
            .map(|index| {
                let parent = if index == MAXIMUM_ANIMATED_NODES_WITH_LAYERS {
                    around_box_without_layer
                } else {
                    root
                };
                tree.append_effect_node_under(parent, effects(1.0, CompositingAndBlendingOperator::Normal))
            })
            .collect();
        tree.set_visual_animations(vec![VisualAnimation {
            node_indices: faded.iter().map(|context| context.effect.0).collect(),
            ..opacity_animation_of(faded[0].effect, 1.0, 0.2)
        }]);
        let mut chunks = vec![chunk_of(fill(VIEWPORT, GREEN), root)];
        chunks.extend(faded.iter().enumerate().map(|(index, &context)| {
            let rect = if index == MAXIMUM_ANIMATED_NODES_WITH_LAYERS {
                BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER
            } else {
                IntRect::new(10 + 12 * index as i32, 10, 10, 10)
            };
            chunk_of(fill(rect, BLUE), context)
        }));
        let display_list = DisplayListStorage::of_chunks(chunks).unwrap();
        let stack = stack_of(&display_list, &tree.with_visual_animation_samples(0));
        let effect_without_layer = faded[MAXIMUM_ANIMATED_NODES_WITH_LAYERS].effect;
        assert_eq!(stack.groups().len(), MAXIMUM_ANIMATED_NODES_WITH_LAYERS);
        assert!(
            stack
                .groups()
                .all(|composited| composited.effect != effect_without_layer)
        );
        let layer_of_box_without_layer = stack.layer_of_run(faded.len()).unwrap();
        ListWithBoxWhoseAnimatedOpacityHasNoLayer {
            display_list,
            stack,
            effect_without_layer,
            layer_of_box_without_layer,
        }
    }

    #[test]
    fn a_tile_kept_through_an_animation_sample_reads_the_sampled_opacity_of_an_effect_without_a_layer_again() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let list = list_with_a_box_whose_animated_opacity_has_no_layer(&mut tree, root, root);
        assert_only_the_cell_drawing_the_sampled_value_gets_a_new_hash(
            &list.display_list,
            &list.stack,
            list.layer_of_box_without_layer,
            &tree,
            cell_of(BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER),
        );
    }

    #[test]
    fn a_kept_tile_reads_the_sampled_opacity_of_an_effect_without_a_layer_inside_a_blur_again() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let blurred = element_with_filter(
            &mut tree,
            root,
            Some(Arc::new(libgfx_rust::filter::Filter::blur(4.0, 4.0, None).serialize())),
        );
        let list = list_with_a_box_whose_animated_opacity_has_no_layer(&mut tree, root, blurred);
        let list_keying = TileKeyingOfList::new(&list.display_list, &tree, &list.stack, NO_FRAME_STATE);
        assert_eq!(
            list_keying
                .filters_of_effects()
                .nearest_spreading_effect_at_or_above(list.effect_without_layer),
            blurred.effect
        );
        assert_only_the_cell_drawing_the_sampled_value_gets_a_new_hash(
            &list.display_list,
            &list.stack,
            list.layer_of_box_without_layer,
            &tree,
            cell_of(BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER),
        );
    }

    // An effect that holds a backdrop filter gets no layer for the animation of its opacity.
    #[test]
    fn a_kept_tile_with_no_raster_margin_known_reads_the_sampled_opacity_of_an_effect_without_a_layer_again() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        // An effect that blends with what is below it gets no layer for its animated opacity.
        let faded = tree.append_effect_node_under(root, effects(1.0, CompositingAndBlendingOperator::Overlay));
        tree.set_visual_animations(vec![opacity_animation_of(faded.effect, 1.0, 0.2)]);
        let region_of_glass = IntRect::new(590, 540, 40, 40);
        let blur_radius_past_largest_raster_margin = LARGEST_RASTER_MARGIN_IN_DEVICE_PIXELS as f32;
        let glass = tree.append_effect_node_under(
            faded,
            EffectNodeData::Effects(EffectsData {
                isolation: false,
                opacity: 1.0,
                blend_mode: CompositingAndBlendingOperator::Normal,
                filter: None,
                backdrop_filter: Some(crate::visual_context::BackdropFilterData {
                    filter: Arc::new(
                        libgfx_rust::filter::Filter::blur(
                            blur_radius_past_largest_raster_margin,
                            blur_radius_past_largest_raster_margin,
                            None,
                        )
                        .serialize(),
                    ),
                    region: region_of_glass,
                    corner_radii: CornerRadii::default(),
                }),
            }),
        );
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(VIEWPORT, GREEN), root),
            chunk_of(fill(BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER, BLUE), faded),
            chunk_of(fill(region_of_glass, BLUE), glass),
        ])
        .unwrap();
        let stack = stack_of(&display_list, &tree.with_visual_animation_samples(0));
        assert!(stack.groups().len() == 0);
        let (tile_keys, _) = tile_keys_after_frames_showing(
            (&display_list, &tree, &stack),
            RasterSpaceIndex::VIEWPORT,
            LayerIndex(0),
            &[VIEWPORT],
        );
        let cell_of_box = cell_of(BOX_WHOSE_ANIMATED_OPACITY_HAS_NO_LAYER);
        assert_eq!(
            tile_keys
                .tile(cell_of_box)
                .map(|tile| tile.raster_margin_in_device_pixels),
            Some(None)
        );
        assert_only_the_cell_drawing_the_sampled_value_gets_a_new_hash(
            &display_list,
            &stack,
            LayerIndex(0),
            &tree,
            cell_of_box,
        );
    }

    // A tree from another process can nest plain effects as deep as it likes, each clipped by a chain of clips as deep.
    // A red plane in front of a blue plane that covers the viewport, though the red plane comes first in the list, as
    // `transform-style: preserve-3d` and `translateZ()` make them, drawn as one layer.
    #[test]
    fn the_tiles_of_one_layer_over_planes_sorted_by_depth_replay_the_whole_list_and_have_no_coverage_known() {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let context_root = tree.append_spatial(
            SpatialData::Transform(TransformData {
                establishes_sorting_context: true,
                ..transform(VIEWPORT.to_float())
            }),
            viewport.spatial,
        );
        let mut plane_at = |matrix: FloatMatrix4x4| ContextRef {
            spatial: tree.append_spatial(
                SpatialData::Transform(TransformData {
                    matrix,
                    sorting_context_root_index: Some(context_root),
                    ..transform(VIEWPORT.to_float())
                }),
                context_root,
            ),
            ..viewport
        };
        let mut moved_forward = FloatMatrix4x4::identity();
        moved_forward.elements[2][3] = 10.0;
        let red_plane = plane_at(moved_forward);
        let blue_plane = plane_at(FloatMatrix4x4::identity());
        let display_list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, RED), red_plane)
            .with(fill(VIEWPORT, BLUE), blue_plane)
            .storage();
        let stack = LayerStack::one_layer_replaying_whole_list(
            VIEWPORT,
            display_list.run_count(),
            Some(WhyListIsOneLayer::PlanShowsTooManyTiles),
            LayeringObstacles::of(&tree),
        );
        assert!(stack.one_layer_list_cannot_tell_which_records_show_in_tile());
        let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let mut tile_keys = raster_space.bind_layer(&stack, LayerIndex(0));
        key_layer(&raster_space, &mut tile_keys, &stack, LayerIndex(0), VIEWPORT);
        // Walked in list order from the opaque clear color, the blue fill would cover what the red plane draws.
        let tile = tile_keys
            .tile(TileCoord::new(0, 0))
            .expect("the base layer holds a tile at every shown cell");
        let white = Color::from_rgb(255, 255, 255);
        let part_of_cell_in_viewport = tile.coord.cell_rect().intersected(VIEWPORT);
        assert_eq!(
            raster_space.coverage_of_tile(&tile_keys, tile, part_of_cell_in_viewport, white),
            TileCoverage::Unknown
        );
    }

    #[test]
    fn the_coverage_of_a_tile_under_deeply_nested_effects_and_clips_holds_what_its_fills_draw() {
        use crate::visual_context::VisualContextNodeSink;
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let mut innermost = root;
        for _ in 0..20_000 {
            innermost = tree.append_clip_node_under(innermost, ClipNodeData::rect_clip(VIEWPORT.to_float()));
            innermost = tree.append_effect_node_under(innermost, effects(1.0, CompositingAndBlendingOperator::Normal));
        }
        let multiplied_fill = FillRect {
            compositing_and_blending_operator: CompositingAndBlendingOperator::Multiply,
            ..fill(VIEWPORT, BLUE)
        };
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(VIEWPORT, GREEN), innermost),
            chunk_of(multiplied_fill, innermost),
        ])
        .unwrap();
        let stack = stack_of(&display_list, &tree);
        let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let mut tile_keys = raster_space.bind_layer(&stack, LayerIndex(0));
        key_layer(&raster_space, &mut tile_keys, &stack, LayerIndex(0), VIEWPORT);
        let tile = tile_keys
            .tile(TileCoord::new(0, 0))
            .expect("the base layer holds a tile at every shown cell");
        let part_of_cell_in_viewport = tile.coord.cell_rect().intersected(VIEWPORT);
        assert_eq!(
            raster_space.coverage_of_tile(&tile_keys, tile, part_of_cell_in_viewport, Color::TRANSPARENT),
            TileCoverage::Opaque
        );
    }

    fn layer_of_space(stack: &LayerStack, raster_space_index: RasterSpaceIndex) -> LayerIndex {
        LayerIndex(
            stack
                .layers()
                .position(|layer| layer.placement.raster_space_index == raster_space_index)
                .expect("the space has a layer"),
        )
    }

    // The rect of the space that the viewport shows through a transform that scales the space by `scale`.
    fn viewport_in_space_scaled_by(scale: f32) -> IntRect {
        SpaceToFrame::Transform(AffineTransform::new(scale, 0.0, 0.0, scale, 0.0, 0.0)).rect_in_space(VIEWPORT)
    }

    fn tile_keys_after_frames_showing(
        frame: (&DisplayListStorage, &VisualContextTree, &LayerStack),
        raster_space_index: RasterSpaceIndex,
        layer_index: LayerIndex,
        shown_rects: &[IntRect],
    ) -> (LayerTileKeys, Vec<TileKeyingCounts>) {
        let (display_list, tree, stack) = frame;
        let list_keying = TileKeyingOfList::new(display_list, tree, stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(tree, stack, raster_space_index);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let mut tile_keys = raster_space.bind_layer(stack, layer_index);
        let counts = shown_rects
            .iter()
            .map(|&shown_rect| key_layer(&raster_space, &mut tile_keys, stack, layer_index, shown_rect))
            .collect();
        (tile_keys, counts)
    }

    fn viewport_filled_with_green() -> (VisualContextTree, Arc<DisplayListStorage>) {
        let (tree, root) = tree_with_root_isolation_effect(1.0);
        let display_list = DisplayListStorage::of_chunks(vec![chunk_of(fill(VIEWPORT, GREEN), root)]).unwrap();
        (tree, display_list)
    }

    // A tree from another process can chain clips and effects as deep as it holds nodes.
    #[test]
    fn content_inside_a_chain_of_100000_clips_and_effects_is_keyed() {
        const CHAIN_LENGTH: usize = 100_000;
        let (mut tree, mut context) = tree_with_root_isolation_effect(1.0);
        for _ in 0..CHAIN_LENGTH {
            let clip = tree.append_clip(
                ClipNodeData::rect_clip(VIEWPORT.to_float()),
                context.clip,
                context.spatial,
            );
            context = tree.append_effect_node_under(
                ContextRef { clip, ..context },
                effects(1.0, CompositingAndBlendingOperator::Normal),
            );
        }
        let display_list =
            DisplayListStorage::of_builder(&ListOfOneChunk::default().with(fill(VIEWPORT, GREEN), context).builder);
        let stack = one_layer_replaying_whole_list_within(VIEWPORT, &display_list);
        let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let mut tile_keys = raster_space.bind_layer(&stack, LayerIndex(0));
        key_layer(&raster_space, &mut tile_keys, &stack, LayerIndex(0), VIEWPORT);
        assert_eq!(
            tiles_within(&tile_keys, VIEWPORT).len() as u64,
            CellRange::touched_by(VIEWPORT).cell_count()
        );
        assert_ne!(raster_space.content_hash_of_composited_effect(context.effect), 0);
    }

    fn backdrop_read_of_viewport(read_reach: i32, spread_past_region: i32) -> BackdropReadInLayer {
        BackdropReadInLayer {
            first_record_position: ListPosition::default(),
            region_reach: Reach::Within(VIEWPORT),
            backdrop_read_reach: Reach::Within(VIEWPORT),
            read_reach_in_device_pixels: Some(read_reach),
            spread_past_region_in_device_pixels: spread_past_region,
            reads_backdrop_only_within: None,
        }
    }

    // A backdrop filter in a tree from another process can spread what it reads about as far as the extent of a space.
    #[test]
    fn a_tile_whose_backdrop_filters_read_farther_than_the_largest_raster_margin_has_no_margin_known() {
        let cell = TileCoord::new(0, 0).cell_rect();
        let largest = LARGEST_RASTER_MARGIN_IN_DEVICE_PIXELS;
        // The reads show as far as the bottom of the viewport, which is where they reach farthest past the cell.
        let largest_past_viewport = largest - (VIEWPORT.bottom() - cell.bottom());
        let at_largest = [
            backdrop_read_of_viewport(2000, largest_past_viewport - 2000),
            backdrop_read_of_viewport(100, 0),
        ];
        let raster_margin_of_cell =
            |reads: Vec<BackdropReadInLayer>| BackdropReadsOfLayer::new(reads).raster_margin_of_cell(cell);
        assert_eq!(raster_margin_of_cell(at_largest.into()), Some(largest));
        let past_largest = [
            backdrop_read_of_viewport(2001, largest_past_viewport - 2000),
            backdrop_read_of_viewport(100, 0),
        ];
        assert_eq!(raster_margin_of_cell(past_largest.into()), None);
        let spread_as_far_as_the_extent: Vec<BackdropReadInLayer> =
            (0..5).map(|_| backdrop_read_of_viewport(2051, 1 << 29)).collect();
        assert_eq!(raster_margin_of_cell(spread_as_far_as_the_extent), None);
        let elsewhere = BackdropReadInLayer {
            region_reach: Reach::Within(TileCoord::new(4, 4).cell_rect()),
            ..backdrop_read_of_viewport(2051, 1 << 29)
        };
        assert_eq!(raster_margin_of_cell(vec![elsewhere]), Some(0));
    }

    // A tree from another process can put any number of backdrop filters in one layer.
    #[test]
    fn a_layer_follows_backdrop_reads_one_by_one_up_to_a_bound_and_takes_their_regions_as_reached_past_it() {
        let backdrop_reads = |count: usize| {
            BackdropReadsOfLayer::new(
                (0..count as i32)
                    .map(|index| {
                        let region = IntRect::new(TILE_WIDTH_IN_DEVICE_PIXELS + 88 + index, 0, 1, 1);
                        BackdropReadInLayer {
                            first_record_position: ListPosition::new(ChunkIndexInList(0), 100 + index as u32),
                            region_reach: Reach::Within(region),
                            backdrop_read_reach: Reach::Within(region.inflated_edges(1, 1, 1, 1)),
                            read_reach_in_device_pixels: Some(1),
                            spread_past_region_in_device_pixels: 0,
                            reads_backdrop_only_within: None,
                        }
                    })
                    .collect(),
            )
        };
        let content_reach = Reach::Within(IntRect::new(0, 0, 10, 10));
        let painted_before_every_read = ListPosition::new(ChunkIndexInList(0), 0);
        let cell_of_regions = TileCoord::new(1, 0).cell_rect();
        let cell_of_content = TileCoord::new(0, 0).cell_rect();

        let followed = backdrop_reads(MAXIMUM_BACKDROP_READS_A_BAND_FOLLOWS_ONE_BY_ONE);
        assert_eq!(
            followed.reach_extended_through_reads(content_reach, painted_before_every_read),
            content_reach
        );
        assert_eq!(followed.raster_margin_of_cell(cell_of_regions), Some(1));
        assert_eq!(followed.raster_margin_of_cell(cell_of_content), Some(0));

        let past_bound = backdrop_reads(MAXIMUM_BACKDROP_READS_A_BAND_FOLLOWS_ONE_BY_ONE + 1);
        assert_eq!(
            past_bound.reach_extended_through_reads(content_reach, painted_before_every_read),
            content_reach.united(past_bound.region_reach_of_every_read)
        );
        assert_eq!(past_bound.raster_margin_of_cell(cell_of_regions), None);
        assert_eq!(past_bound.raster_margin_of_cell(cell_of_content), Some(0));
    }

    // The region of a backdrop filter in a tree from another process can lie past the extent of any space.
    #[test]
    fn a_backdrop_filter_whose_region_lies_past_the_extent_limit_reads_within_rects_whose_edges_fit() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let region_past_extent_limit = IntRect::new(i32::MAX - 1000, 0, 1000, 100);
        let frosted = frosted_glass(&mut tree, root, region_past_extent_limit);
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(region_past_extent_limit, BLUE), frosted);
        let display_list = DisplayListStorage::of_builder(&list.builder);
        let stack = one_layer_replaying_whole_list_within(VIEWPORT, &display_list);
        let list_keying = TileKeyingOfList::new(&display_list, &tree, &stack, NO_FRAME_STATE);
        let geometry = geometry_of_space(&tree, &stack, RasterSpaceIndex::VIEWPORT);
        let raster_space = TileKeyingOfRasterSpace::new(&list_keying, &geometry);
        let backdrop_read = raster_space.backdrop_read_in_layer(frosted.effect, display_list.whole_span().begin);
        let edges_fit_in_int_rect = |reach: Reach<IntRect>| match reach {
            Reach::Within(rect) => {
                rect.x.checked_add(rect.width).is_some() && rect.y.checked_add(rect.height).is_some()
            }
            Reach::Nothing | Reach::Anywhere => true,
        };
        assert!(edges_fit_in_int_rect(backdrop_read.backdrop_read_reach));
        assert!(edges_fit_in_int_rect(backdrop_read.region_reach));
        let (tile_keys, _) = tile_keys_after_frames_showing(
            (&display_list, &tree, &stack),
            RasterSpaceIndex::VIEWPORT,
            LayerIndex(0),
            &[VIEWPORT],
        );
        assert_eq!(
            tiles_within(&tile_keys, VIEWPORT).len() as u64,
            CellRange::touched_by(VIEWPORT).cell_count()
        );
    }

    // A box that the compositor scales up from nothing shows at a tiny part of its raster scale at first.
    #[test]
    fn a_layer_shown_at_a_tiny_part_of_its_raster_scale_keys_only_the_cells_its_content_reaches() {
        let (tree, display_list, _) =
            animated_box_tree_and_list(crate::host::FfiVisualAnimationTransformOperationKind::TranslateX, 400.0);
        let at_start = tree.with_visual_animation_samples(0);
        let stack = stack_of(&display_list, &at_start);
        let animated_space = RasterSpaceIndex(1);
        let layer = layer_of_space(&stack, animated_space);
        let shown_rect = viewport_in_space_scaled_by(1.0e-4);
        assert!(CellRange::touched_by(shown_rect).cell_count() > 50_000_000);

        let frame = (&*display_list, &at_start, &stack);
        let (keyed_at_tiny_scale, counts) =
            tile_keys_after_frames_showing(frame, animated_space, layer, &[shown_rect, shown_rect]);
        let tiles = tiles_within(&keyed_at_tiny_scale, shown_rect);
        let (keyed_at_raster_scale, _) = tile_keys_after_frames_showing(frame, animated_space, layer, &[VIEWPORT]);
        assert!(!tiles.is_empty());
        assert_eq!(tiles, tiles_within(&keyed_at_raster_scale, VIEWPORT));
        let mut cells_of_tiles: Vec<TileCoord> = tiles.iter().map(|(coord, _, _)| *coord).collect();
        cells_of_tiles.dedup();
        assert!(keyed_at_tiny_scale.cells.keys().copied().eq(cells_of_tiles));
        // A frame that shows the same rect again looks for no cell to key.
        assert_eq!(counts[1], TileKeyingCounts::default());
    }

    // A scroll within the rows and columns of cells that a frame showed shows no new cell, so the layer must have keyed
    // every cell of those that it holds something in, also where its content lies outside the pixels that frame showed.
    #[test]
    fn a_layer_keys_content_in_a_shown_cell_outside_the_shown_pixels_before_a_scroll_shows_it() {
        let (mut tree, _, document) = tree_with_document_scroll();
        let faded = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
        tree.set_visual_animations(vec![opacity_animation_of(faded.effect, 1.0, 0.2)]);
        let box_below_viewport = IntRect::new(100, 700, 100, 200);
        let display_list = DisplayListStorage::of_chunks(vec![
            chunk_of(fill(IntRect::new(0, 0, 800, 2600), GREEN), document),
            chunk_of(fill(box_below_viewport, BLUE), faded),
        ])
        .unwrap();
        let tree = tree.with_visual_animation_samples(0);
        let stack = stack_of(&display_list, &tree);
        let layer_of_box = stack.layer_of_run(1).unwrap();
        assert_ne!(layer_of_box, stack.base_layer);
        let scrolled_by_200 = VIEWPORT.translated(0, 200);
        assert_eq!(CellRange::touched_by(scrolled_by_200), CellRange::touched_by(VIEWPORT));
        assert!(VIEWPORT.intersected(box_below_viewport).is_empty());

        let document_space = stack.space_of_layer(layer_of_box);
        assert_ne!(document_space, RasterSpaceIndex::VIEWPORT);
        let (tile_keys, _) = tile_keys_after_frames_showing(
            (&display_list, &tree, &stack),
            document_space,
            layer_of_box,
            &[VIEWPORT, scrolled_by_200],
        );
        assert_eq!(
            tiles_within(&tile_keys, scrolled_by_200.intersected(box_below_viewport))
                .iter()
                .map(|(coord, _, _)| *coord)
                .collect::<Vec<_>>(),
            [cell_of(box_below_viewport)]
        );
    }

    #[test]
    fn a_layer_keys_at_most_the_budget_of_cells_nearest_to_the_middle_of_what_it_shows() {
        let (tree, display_list) = viewport_filled_with_green();
        let stack = stack_of(&display_list, &tree);
        assert_eq!(stack.base_layer, LayerIndex(0));
        // The layer of the base layer holds a tile at every cell it shows.
        let shown_rect = viewport_in_space_scaled_by(1.0e-4);
        let moved_shown_rect = shown_rect.translated(10 * TILE_WIDTH_IN_DEVICE_PIXELS, 0);
        let (tile_keys, counts) = tile_keys_after_frames_showing(
            (&display_list, &tree, &stack),
            RasterSpaceIndex::VIEWPORT,
            LayerIndex(0),
            &[shown_rect, shown_rect, moved_shown_rect],
        );
        let middle_of = |rect: IntRect| TileCoord::of_pixel(rect.x + rect.width / 2, rect.y + rect.height / 2);
        assert!(
            counts
                .iter()
                .all(|counts| counts.tiles_keyed <= MAXIMUM_CELLS_ONE_LAYER_KEYS_IN_A_FRAME)
        );
        assert!(counts[0].tiles_keyed > MAXIMUM_CELLS_ONE_LAYER_KEYS_IN_A_FRAME / 2);
        assert_eq!(counts[1], TileKeyingCounts::default());
        // Moving the window by ten columns keys the cells it now holds and forgets those it left.
        let window = CellRange::around(middle_of(moved_shown_rect), 31);
        assert_eq!(window.cell_count(), 63 * 63);
        assert_eq!(counts[2].tiles_keyed, 10 * 63);
        assert!(
            tile_keys
                .cells
                .keys()
                .copied()
                .eq(window.coords().collect::<BTreeSet<_>>())
        );
        assert_eq!(
            tiles_within(&tile_keys, moved_shown_rect).len(),
            window.cell_count() as usize
        );
    }

    #[test]
    fn a_space_whose_transform_is_not_finite_or_has_no_inverse_keys_nothing() {
        let (tree, display_list) = viewport_filled_with_green();
        let stack = stack_of(&display_list, &tree);
        for transform in [
            AffineTransform::new(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0),
            AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, f32::INFINITY),
            AffineTransform::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            AffineTransform::new(1.0e-30, 0.0, 0.0, 1.0e-30, 0.0, 0.0),
        ] {
            let shown_rect = SpaceToFrame::Transform(transform).rect_in_space(VIEWPORT);
            assert_eq!(shown_rect, IntRect::default());
            let (tile_keys, counts) = tile_keys_after_frames_showing(
                (&display_list, &tree, &stack),
                RasterSpaceIndex::VIEWPORT,
                LayerIndex(0),
                &[shown_rect],
            );
            assert!(tile_keys.cells.is_empty());
            assert_eq!(counts[0], TileKeyingCounts::default());
        }
    }

    // A layer of what a mask holds can leave out the declaration of the mask's content, which another layer holds.
    #[test]
    fn a_tile_of_masked_content_is_keyed_with_the_content_its_mask_declares_in_a_chunk_its_layer_does_not_hold() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let masked = alpha_mask(&mut tree, root, IntRect::new(0, 0, 100, 100));
        let content_hash_of_tile_of_masked_box_with_mask_content_of = |color_of_mask_content: Color| {
            let mut builder = DisplayListBuilder::new();
            let declaration = builder.begin_group::<DeclareMaskContent>(Vec::new());
            builder.append(&fill(IntRect::new(0, 0, 50, 50), color_of_mask_content), &[], root);
            let content = builder.group_content_span(&declaration);
            builder.finish_group(
                declaration,
                &DeclareMaskContent {
                    rect: IntRect::new(0, 0, 100, 100),
                    effect: masked.effect,
                    content,
                },
                root,
            );
            let display_list = DisplayListStorage::of_chunks(vec![
                Arc::new(ListChunk::copied(builder.bytes(), builder.command_runs(), 0)),
                chunk_of(fill(IntRect::new(10, 10, 80, 80), BLUE), masked),
            ])
            .unwrap();
            let mut masked_box_alone = one_layer_replaying_whole_list_within(VIEWPORT, &display_list);
            let CompositingNode::Painted(base) = &mut masked_box_alone.tree[0].0[0] else {
                unreachable!()
            };
            base.runs[0].start = display_list.first_run_of_chunk(ChunkIndexInList(1));
            let (tile_keys, _) = tile_keys_after_frames_showing(
                (&display_list, &tree, &masked_box_alone),
                RasterSpaceIndex::VIEWPORT,
                LayerIndex(0),
                &[VIEWPORT],
            );
            let tile_of_masked_box = tile_keys.tile(TileCoord::new(0, 0)).unwrap();
            let declaration_position = ListPosition::new(ChunkIndexInList(0), 0);
            assert!(
                !tile_keys
                    .record_spans_of_tiles([tile_of_masked_box])
                    .unwrap()
                    .iter()
                    .any(|span| span.contains(declaration_position))
            );
            tile_of_masked_box.content_hash
        };
        assert_eq!(
            content_hash_of_tile_of_masked_box_with_mask_content_of(GREEN),
            content_hash_of_tile_of_masked_box_with_mask_content_of(GREEN)
        );
        assert_ne!(
            content_hash_of_tile_of_masked_box_with_mask_content_of(GREEN),
            content_hash_of_tile_of_masked_box_with_mask_content_of(RED)
        );
    }

    // A group around the whole page, as an isolated root element makes, with a masked box in one cell and another box
    // of the group in a cell the masked box does not reach.
    #[test]
    fn a_tile_holds_only_the_records_that_reach_it_in_a_group_that_holds_a_mask() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let group = tree.append_effect_node_under(root, effects(1.0, CompositingAndBlendingOperator::Normal));
        let masked = alpha_mask(&mut tree, group, IntRect::new(0, 0, 100, 100));
        let masked_box = IntRect::new(10, 10, 80, 80);
        let far_box = IntRect::new(10, 530, 80, 40);
        assert_ne!(cell_of(masked_box), cell_of(far_box));
        let content_hashes_of_tiles_of_masked_box_and_far_box_of = |color_of_far_box: Color| {
            let mut list = ListOfOneChunk::default().with(fill(masked_box, BLUE), masked);
            let far_box_position = ListPosition::new(ChunkIndexInList(0), list.builder.byte_size() as u32);
            list = list.with(fill(far_box, color_of_far_box), group);
            let display_list = list.storage();
            let stack = stack_of(&display_list, &tree);
            let layer_index = layer_of_space(&stack, RasterSpaceIndex::VIEWPORT);
            let (tile_keys, _) = tile_keys_after_frames_showing(
                (&display_list, &tree, &stack),
                RasterSpaceIndex::VIEWPORT,
                layer_index,
                &[VIEWPORT],
            );
            let tile_of_masked_box = tile_keys.tile(cell_of(masked_box)).unwrap();
            let tile_of_far_box = tile_keys.tile(cell_of(far_box)).unwrap();
            assert!(
                !tile_keys
                    .record_spans_of_tiles([tile_of_masked_box])
                    .unwrap()
                    .iter()
                    .any(|span| span.contains(far_box_position))
            );
            assert!(
                tile_keys
                    .record_spans_of_tiles([tile_of_far_box])
                    .unwrap()
                    .iter()
                    .any(|span| span.contains(far_box_position))
            );
            (tile_of_masked_box.content_hash, tile_of_far_box.content_hash)
        };
        let (tile_of_masked_box_beside_green, tile_of_green_far_box) =
            content_hashes_of_tiles_of_masked_box_and_far_box_of(GREEN);
        let (tile_of_masked_box_beside_red, tile_of_red_far_box) =
            content_hashes_of_tiles_of_masked_box_and_far_box_of(RED);
        assert_eq!(tile_of_masked_box_beside_green, tile_of_masked_box_beside_red);
        assert_ne!(tile_of_green_far_box, tile_of_red_far_box);
    }
}
