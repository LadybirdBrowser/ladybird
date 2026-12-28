/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tiles the layers of a context hold, the pool of their pixels, and the surface tiles are rastered through. The
//! pixels of a tile are pooled under the tile's content hash, which hashes all they depend on, so a layer finds the
//! tiles another layer or an earlier stack rastered. A window server that shows tiles shows each caret, scroll bar and
//! nested context from a surface of its own, painted anew each time what it draws changes, as a caret blinks, a thumb
//! moves or the nested context presents a frame.

use super::layer_overlay::{ModelTile, RasterCause};
use super::layers::LayerCompositingInFrame;
use super::tile_surfaces::{PlaceInSurface, SurfaceBeingFilled, rect_taken_by_small_tile};
use super::{PresentingEnvironment, inflated, size_of};
use crate::host::ContextTimer;
use crate::raster_host::{RasterHost, SurfaceBlend, SurfaceSampling};
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use crate::surfaces::presentable_surface::PresentableSurface;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::layers::{LayerIdentity, SpaceToFrame};
use libcompositing_rust::display_list::replay::ScrollbarPart;
use libcompositing_rust::display_list::summary::LiveContent;
use libcompositing_rust::display_list::tile_keys::{ContentHash, SurfaceOfMedia, TileCoverage};
use libcompositing_rust::display_list::tiles::{
    CellRange, SIZE_OF_TILE_SURFACE, TileCoord, entries_within, with_tile_border,
};
use libgfx_rust::{Color, IntRect, IntSize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

const RASTER_SCRATCH_SURFACE_RELEASE_DELAY: Duration = Duration::from_milliseconds(1000);
const TIME_SPARE_TILE_STAYS_POOLED_FOR_CONTENT_THAT_COMES_BACK: Duration = Duration::from_milliseconds(1000);
const TIME_SPARE_SURFACE_IS_KEPT_FOR_NEXT_TILE: Duration = Duration::from_milliseconds(1000);
// Keep a pool of spare tile surfaces for smooth scrolling: as many as hold the pixels of the tiles the layers hold, so
// that a frame which rasters every tile anew makes no surface, and always this few.
const SPARE_SURFACE_COUNT_KEPT_OVER_PIXEL_BUDGET: usize = 4;

fn size_of_own_surface_holding(rect: IntRect) -> IntSize {
    if rect.is_empty() {
        return size_of(rect);
    }
    let next_power_of_two = |length: i32| {
        u32::try_from(length)
            .ok()
            .and_then(u32::checked_next_power_of_two)
            .and_then(|power_of_two| i32::try_from(power_of_two).ok())
            .unwrap_or(length)
    };
    IntSize {
        width: next_power_of_two(rect.width),
        height: next_power_of_two(rect.height),
    }
}

/// A caret or a nested context has one surface, of no part of a scroll bar.
const SCROLLBAR_PARTS_OF_OWN_SURFACES_IN_PAINT_ORDER: [Option<ScrollbarPart>; 3] =
    [None, Some(ScrollbarPart::Gutter), Some(ScrollbarPart::Thumb)];

fn is_layer_of_nested_context(identity: &LayerIdentity) -> bool {
    matches!(
        identity,
        LayerIdentity::Media {
            content: LiveContent::CompositedContext(_),
            ..
        }
    )
}

pub(super) struct TileShownInFrame {
    pub(super) coord: TileCoord,
    pub(super) content_hash: ContentHash,
    pub(super) extended_range_headroom: Option<f32>,
    /// What the surface of an extended-range tile tells the window server it uses. The window server gives the display
    /// no more headroom than its layers say they use, so a tile that told it the headroom it is rastered for would
    /// keep the display at that headroom.
    pub(super) headroom_gain_maps_of_context_reach: f32,
    pub(super) part_of_cell_needed: IntRect,
    pub(super) raster_margin_in_device_pixels: Option<i32>,
    pub(super) coverage: TileCoverage,
}

impl TileShownInFrame {
    fn pixel_range(&self) -> PixelRange {
        if self.extended_range_headroom.is_some() {
            PixelRange::Extended
        } else {
            PixelRange::Standard
        }
    }
}

struct PooledTile {
    pixels: TilePixels,
    held_part_of_cell: IntRect,
    holds_current_pixels: bool,
    /// Of a tile no layer holds, when a layer last held it.
    last_held_at: MonotonicTime,
    held_at_latest_eviction: bool,
}

enum TilePixels {
    Surface {
        place: PlaceInSurface,
        every_pixel_is_opaque: bool,
    },
    OneColor(Color),
}

/// The surfaces of tiles that left the pool, kept for a while for the tiles rastered next, as a surface the window
/// server can show takes long to make. A tile takes one only once the window server no longer reads it.
#[derive(Default)]
struct SpareSurfaces {
    least_recently_spared_first: Vec<(Rc<PresentableSurface>, MonotonicTime)>,
    pixel_budget: u64,
}

fn pixel_count_of(size: IntSize) -> u64 {
    size.width.max(0) as u64 * size.height.max(0) as u64
}

impl SpareSurfaces {
    fn keep(&mut self, surface: Rc<PresentableSurface>, now: MonotonicTime) {
        self.least_recently_spared_first.push((surface, now));
        self.drop_surfaces_over_pixel_budget();
    }

    fn set_pixel_budget(&mut self, pixel_budget: u64) {
        self.pixel_budget = pixel_budget;
        self.drop_surfaces_over_pixel_budget();
    }

    fn drop_surfaces_over_pixel_budget(&mut self) {
        let spare = &mut self.least_recently_spared_first;
        let mut pixel_count: u64 = spare.iter().map(|(surface, _)| pixel_count_of(surface.size())).sum();
        let mut count_to_drop = 0;
        while spare.len() - count_to_drop > SPARE_SURFACE_COUNT_KEPT_OVER_PIXEL_BUDGET
            && pixel_count > self.pixel_budget
        {
            pixel_count -= pixel_count_of(spare[count_to_drop].0.size());
            count_to_drop += 1;
        }
        spare.drain(..count_to_drop);
    }

    fn keep_surface_of(&mut self, tile: PooledTile, now: MonotonicTime) {
        if let TilePixels::Surface { place, .. } = tile.pixels
            && let Some(surface) = place.into_surface_no_other_tile_holds()
        {
            self.keep(surface, now);
        }
    }

    fn take(
        &mut self,
        size: IntSize,
        is_usable: impl Fn(&Rc<PresentableSurface>) -> bool,
    ) -> Option<Rc<PresentableSurface>> {
        let position = self
            .least_recently_spared_first
            .iter()
            .position(|(surface, _)| surface.size() == size && is_usable(surface) && !surface.is_busy())?;
        Some(self.least_recently_spared_first.remove(position).0)
    }

    /// Drops the surfaces spared too long ago, and answers how long the least recently spared one left is still kept.
    fn drop_surfaces_spared_too_long_ago(&mut self, now: MonotonicTime) -> Option<Duration> {
        self.least_recently_spared_first
            .retain(|(_, spared_at)| now - *spared_at < TIME_SPARE_SURFACE_IS_KEPT_FOR_NEXT_TILE);
        self.least_recently_spared_first
            .first()
            .map(|(_, spared_at)| TIME_SPARE_SURFACE_IS_KEPT_FOR_NEXT_TILE - (now - *spared_at))
    }
}

impl PooledTile {
    fn holds_current_pixels_over_ignoring_backend(&self, part_of_cell_needed: IntRect) -> bool {
        self.holds_current_pixels && self.held_part_of_cell.contains_rect(part_of_cell_needed)
    }

    fn place(&self) -> Option<&PlaceInSurface> {
        match &self.pixels {
            TilePixels::Surface { place, .. } => Some(place),
            TilePixels::OneColor(_) => None,
        }
    }

    fn surface(&self) -> Option<&Rc<PresentableSurface>> {
        self.place().map(PlaceInSurface::surface)
    }

    /// The surface of the tile if it can be painted anew without painting over another tile.
    fn surface_of_its_own(&self) -> Option<&Rc<PresentableSurface>> {
        self.place()
            .filter(|place| place.count_of_tiles_in_surface() == 1)
            .map(PlaceInSurface::surface)
    }

    fn place_to_raster_into(&self) -> &PlaceInSurface {
        self.place().expect("a tile to raster has a surface")
    }

    fn raster_directly(&self, raster: &RasterHost, clear_color: Color, replay: impl FnOnce(&Rc<PaintingSurface>)) {
        let surface = self.place_to_raster_into().surface().painting_surface();
        let origin_of_layer_space = self.place_to_raster_into().rect_in_surface(IntRect::default());
        let state = surface
            .target_state()
            .translated(origin_of_layer_space.x as f32, origin_of_layer_space.y as f32)
            .clipped(with_tile_border(self.held_part_of_cell))
            .showing_only(self.held_part_of_cell);
        surface.with_target_state(state, || {
            raster.clear(surface, clear_color);
            replay(surface);
        });
    }

    fn coverage(&self) -> TileCoverage {
        match self.pixels {
            TilePixels::Surface {
                every_pixel_is_opaque: true,
                ..
            } => TileCoverage::Opaque,
            TilePixels::Surface {
                every_pixel_is_opaque: false,
                ..
            } => TileCoverage::Unknown,
            TilePixels::OneColor(color) => TileCoverage::OneColor(color),
        }
    }
}

type TilePool = HashMap<ContentHash, PooledTile>;

/// The tiles a layer holds, by cell.
#[derive(Default)]
struct HeldTiles {
    by_cell: BTreeMap<TileCoord, ContentHash>,
}

fn content_hashes_of_spare_tiles_least_recently_held_first(
    tile_pool: &TilePool,
    holder_count_by_content_hash: &HashMap<ContentHash, usize>,
) -> Vec<ContentHash> {
    let mut spare_tiles: Vec<(bool, MonotonicTime, ContentHash)> = tile_pool
        .iter()
        .filter(|(content_hash, tile)| {
            tile.surface().is_some() && holder_count_by_content_hash.get(*content_hash).copied().unwrap_or(0) == 0
        })
        .map(|(content_hash, tile)| (tile.held_at_latest_eviction, tile.last_held_at, *content_hash))
        .collect();
    spare_tiles.sort_unstable();
    spare_tiles
        .into_iter()
        .map(|(_, _, content_hash)| content_hash)
        .collect()
}

/// Takes a surface that spare tiles alone lie in, all of which leave the pool.
fn take_surface_of_spare_tiles(
    tile_pool: &mut TilePool,
    content_hashes_of_spare_tiles_least_recently_held_first: &mut Vec<ContentHash>,
    is_usable: impl Fn(&Rc<PresentableSurface>) -> bool,
) -> Option<Rc<PresentableSurface>> {
    let lies_in = |tile_pool: &TilePool, content_hash: &ContentHash, surface: &Rc<PresentableSurface>| {
        tile_pool
            .get(content_hash)
            .and_then(PooledTile::surface)
            .is_some_and(|surface_of_tile| Rc::ptr_eq(surface_of_tile, surface))
    };
    let surface = content_hashes_of_spare_tiles_least_recently_held_first
        .iter()
        .filter_map(|content_hash| tile_pool.get(content_hash)?.place())
        .find(|place| {
            is_usable(place.surface())
                && !place.surface().is_busy()
                && place.count_of_tiles_in_surface()
                    == content_hashes_of_spare_tiles_least_recently_held_first
                        .iter()
                        .filter(|content_hash| lies_in(tile_pool, content_hash, place.surface()))
                        .count()
        })?
        .surface()
        .clone();
    content_hashes_of_spare_tiles_least_recently_held_first.retain(|content_hash| {
        let is_in_surface_taken = lies_in(tile_pool, content_hash, &surface);
        if is_in_surface_taken {
            tile_pool.remove(content_hash);
        }
        !is_in_surface_taken
    });
    Some(surface)
}

fn pooled_held_tiles<'a>(
    held_tiles: &'a BTreeMap<TileCoord, ContentHash>,
    tile_pool: &'a TilePool,
) -> impl Iterator<Item = (TileCoord, &'a PooledTile)> {
    held_tiles
        .iter()
        .filter_map(|(coord, content_hash)| Some((*coord, tile_pool.get(content_hash)?)))
}

pub(super) enum TileDraw<'a> {
    TileSurface {
        coord: TileCoord,
        surface: &'a Rc<PresentableSurface>,
        every_pixel_is_opaque: bool,
        rect_in_layer_space: IntRect,
        /// What of the surface shows at `rect_in_layer_space`. Around it, the surface of a tile holds a border of what
        /// lies beside the tile, and past that whatever a tile it held before left there.
        rect_in_surface: IntRect,
    },
    FillOfJoinedOneColorTiles {
        rect_in_layer_space: IntRect,
        color: Color,
    },
}

/// What rastering the tiles a layer shows needs to know of the layer besides its tiles.
pub(super) struct LayerToRaster<'a> {
    pub(super) identity: LayerIdentity,
    pub(super) shown: &'a [TileShownInFrame],
    pub(super) rect_shown_in_layer_space: IntRect,
    pub(super) kept_tile_rect: IntRect,
    pub(super) clear_color: Color,
    /// What a raster of several tiles at once stays within, for a layer of the viewport's space: the viewport.
    pub(super) rastered_within: Option<IntRect>,
    /// Whether the window server shows the tiles of the layer, which their surfaces then have to let it.
    pub(super) shown_by_window_server: bool,
    /// Whether the window server that shows the context shows tiles, so that the surface of a new tile is one it can
    /// show, whoever shows the layer in this frame.
    pub(super) window_server_shows_tiles: bool,
}

pub(super) struct RasteredLayer {
    /// In the layer's space, where tiles are painted straight from the list into the frame instead.
    pub(super) rects_painted_straight: Vec<IntRect>,
    pub(super) tile_count: u64,
}

struct HeldOwnSurface {
    surface: Rc<PresentableSurface>,
    holds: SurfaceOfMedia,
}

/// The tiles the layers of a context hold under the identities of the layers, and the pool of their pixels.
#[derive(Default)]
pub(super) struct LayerTiles {
    held_by_layer: HashMap<LayerIdentity, HeldTiles>,
    pool: TilePool,
    /// The surfaces a window server that shows tiles shows each caret, scroll bar and nested context from.
    own_surface_by_layer_and_scrollbar_part: HashMap<(LayerIdentity, Option<ScrollbarPart>), HeldOwnSurface>,
    /// Whether a layer took or let go of tiles, or the pixels of pooled tiles changed, since spare tiles were last
    /// evicted.
    changed_since_eviction: bool,
    raster_scratch_surfaces: [Option<Rc<PaintingSurface>>; 2],
    spare_surfaces: SpareSurfaces,
    surface_small_tiles_go_into: SurfaceBeingFilled,
    surfaces_made: u64,
}

impl LayerTiles {
    /// Lets the system take the memory of the surfaces when it runs short, and answers whether there are surfaces and it
    /// may take that of all.
    pub(super) fn let_system_purge_surfaces(&mut self) -> bool {
        self.spare_surfaces = SpareSurfaces::default();
        let mut surfaces = self.pool.values().filter_map(PooledTile::surface).peekable();
        surfaces.peek().is_some() && surfaces.all(|surface| surface.let_system_purge_unless_in_use())
    }

    /// Keeps the system from purging the surfaces from now on. A tile whose surface it purged is rastered again by the
    /// next frame that shows it.
    pub(super) fn keep_system_from_purging_surfaces(&mut self) {
        for (surface, _) in &self.spare_surfaces.least_recently_spared_first {
            surface.keep_system_from_purging();
        }
        // A surface tells only the first of its tiles that the system purged it.
        let purged_surfaces: HashSet<*const PresentableSurface> = self
            .pool
            .values()
            .filter_map(PooledTile::surface)
            .filter(|surface| !surface.keep_system_from_purging())
            .map(Rc::as_ptr)
            .collect();
        for tile in self.pool.values_mut() {
            if tile
                .surface()
                .is_some_and(|surface| purged_surfaces.contains(&Rc::as_ptr(surface)))
            {
                tile.holds_current_pixels = false;
            }
        }
    }

    pub(super) fn surfaces_made(&self) -> u64 {
        self.surfaces_made
    }

    /// The coverage of the pooled tile of the content hash, where it holds current pixels over the part of its cell.
    pub(super) fn current_coverage(
        &self,
        content_hash: ContentHash,
        part_of_cell_needed: IntRect,
    ) -> Option<TileCoverage> {
        self.pool
            .get(&content_hash)
            .filter(|pooled| pooled.holds_current_pixels_over_ignoring_backend(part_of_cell_needed))
            .map(PooledTile::coverage)
    }

    pub(super) fn bounds_held_by(&self, identity: &LayerIdentity) -> IntRect {
        let Some(held) = self.held_by_layer.get(identity) else {
            return IntRect::default();
        };
        pooled_held_tiles(&held.by_cell, &self.pool).fold(IntRect::default(), |bounds, (_, tile)| {
            bounds.united(tile.held_part_of_cell)
        })
    }

    pub(super) fn model_tiles_of(&self, identity: &LayerIdentity) -> Vec<ModelTile> {
        let Some(held) = self.held_by_layer.get(identity) else {
            return Vec::new();
        };
        pooled_held_tiles(&held.by_cell, &self.pool)
            .map(|(coord, tile)| ModelTile {
                coord,
                held_part_of_cell: Some(tile.held_part_of_cell),
                is_one_color: tile.surface().is_none(),
                raster_count: 0,
                last_raster: None,
            })
            .collect()
    }

    pub(super) fn stale_rect_of_layer(
        &self,
        shown: &[TileShownInFrame],
        compositing: &LayerCompositingInFrame,
        viewport_rect: IntRect,
        composited_filter_read_reach: i32,
    ) -> IntRect {
        let no_held_tiles = BTreeMap::new();
        let held_tiles = self
            .held_by_layer
            .get(&compositing.identity)
            .map_or(&no_held_tiles, |held| &held.by_cell);
        let rect_shown_in_layer_space =
            compositing.rect_shown_in_layer_space(viewport_rect, composited_filter_read_reach);
        let in_frame_as_far_as_filters_around_layer_read = |rect_in_layer_space: IntRect| {
            compositing.rect_in_frame(
                inflated(rect_in_layer_space, composited_filter_read_reach),
                viewport_rect,
            )
        };
        let mut stale_rect = IntRect::default();
        debug_assert!(shown.is_sorted_by_key(|tile| tile.coord));
        for (coord, held_tile) in pooled_held_tiles(held_tiles, &self.pool) {
            if held_tile_lies_in_shown_rect_at_unshown_cell(coord, held_tile, rect_shown_in_layer_space, shown) {
                stale_rect = stale_rect.united(in_frame_as_far_as_filters_around_layer_read(
                    held_tile.held_part_of_cell,
                ));
            }
        }
        for tile in shown {
            let held_content_hash = held_tiles.get(&tile.coord);
            let tile_is_unchanged = held_content_hash == Some(&tile.content_hash)
                && self
                    .pool
                    .get(&tile.content_hash)
                    .is_some_and(|pooled| pooled.holds_current_pixels_over_ignoring_backend(tile.part_of_cell_needed));
            if tile_is_unchanged {
                continue;
            }
            stale_rect = stale_rect.united(in_frame_as_far_as_filters_around_layer_read(tile.part_of_cell_needed));
            if let Some(held_tile) = held_content_hash.and_then(|held_content_hash| self.pool.get(held_content_hash)) {
                stale_rect = stale_rect.united(in_frame_as_far_as_filters_around_layer_read(
                    held_tile.held_part_of_cell,
                ));
            }
        }
        stale_rect
    }

    /// Per content hash, how many layers hold or show a tile of it in the frame.
    pub(super) fn holder_counts(&self, shown_tiles_by_layer: &[Vec<TileShownInFrame>]) -> HashMap<ContentHash, usize> {
        let mut holder_count_by_content_hash: HashMap<ContentHash, usize> = HashMap::new();
        for content_hash in self.held_by_layer.values().flat_map(|held| held.by_cell.values()) {
            *holder_count_by_content_hash.entry(*content_hash).or_default() += 1;
        }
        for tile in shown_tiles_by_layer.iter().flatten() {
            *holder_count_by_content_hash.entry(tile.content_hash).or_default() += 1;
        }
        holder_count_by_content_hash
    }

    pub(super) fn draws_reaching_into(
        &self,
        compositing: &LayerCompositingInFrame,
        area_in_frame: IntRect,
    ) -> Vec<TileDraw<'_>> {
        let Some(held) = self.held_by_layer.get(&compositing.identity) else {
            return Vec::new();
        };
        let mut draws = Vec::new();
        let mut one_color_fills = Vec::new();
        // A transform can map the area to many more cells than the layer holds tiles at.
        let area_in_layer_space = compositing.space_to_frame.rect_in_space(area_in_frame);
        for (coord, content_hash) in entries_within(&held.by_cell, CellRange::touched_by(area_in_layer_space)) {
            let Some(tile) = self.pool.get(content_hash) else {
                continue;
            };
            if compositing
                .rect_in_frame(tile.held_part_of_cell, area_in_frame)
                .is_empty()
            {
                continue;
            }
            let rect_in_layer_space = tile.held_part_of_cell;
            match &tile.pixels {
                TilePixels::Surface {
                    place,
                    every_pixel_is_opaque,
                } => draws.push(TileDraw::TileSurface {
                    coord: *coord,
                    surface: place.surface(),
                    every_pixel_is_opaque: *every_pixel_is_opaque,
                    rect_in_layer_space,
                    rect_in_surface: place.rect_in_surface(rect_in_layer_space),
                }),
                TilePixels::OneColor(color) => one_color_fills.push((rect_in_layer_space, *color)),
            }
        }
        draws.extend(joined_rects_of_grid_given_row_by_row(one_color_fills).into_iter().map(
            |(rect_in_layer_space, color)| TileDraw::FillOfJoinedOneColorTiles {
                rect_in_layer_space,
                color,
            },
        ));
        draws
    }

    pub(super) fn has_layer(&self, identity: &LayerIdentity) -> bool {
        self.held_by_layer.contains_key(identity)
    }

    pub(super) fn copy_into(
        &self,
        raster: &RasterHost,
        target: &Rc<PaintingSurface>,
        area_in_frame: IntRect,
        compositing: &LayerCompositingInFrame,
        sampling: SurfaceSampling,
    ) {
        let SpaceToFrame::Offset(composite_offset) = compositing.space_to_frame else {
            unreachable!("the frame holds the layers of spaces it composites through a transform");
        };
        let copy = || {
            for draw in self.draws_reaching_into(compositing, area_in_frame) {
                match draw {
                    TileDraw::TileSurface {
                        surface,
                        rect_in_layer_space,
                        rect_in_surface,
                        ..
                    } => {
                        raster.draw_surface(
                            target,
                            surface.painting_surface(),
                            rect_in_surface,
                            rect_in_layer_space.translated(composite_offset.x, composite_offset.y),
                            SurfaceBlend::Source,
                            sampling,
                        );
                    }
                    TileDraw::FillOfJoinedOneColorTiles {
                        rect_in_layer_space,
                        color,
                    } => {
                        let rect = rect_in_layer_space.translated(composite_offset.x, composite_offset.y);
                        target.with_target_state(target.target_state().clipped(rect), || raster.clear(target, color));
                    }
                }
            }
        };
        if let Some(composite_clip) = compositing.composite_clip {
            target.with_target_state(target.target_state().clipped(composite_clip), copy);
        } else {
            copy();
        }
    }

    /// Drops the tiles of the layers that left the stack, whose pixels stay in the pool for a while.
    pub(super) fn keep_only_layers(&mut self, identities: &HashSet<LayerIdentity>) {
        let layer_count_before = self.held_by_layer.len();
        self.held_by_layer.retain(|identity, _| identities.contains(identity));
        self.changed_since_eviction |= self.held_by_layer.len() != layer_count_before;
        self.own_surface_by_layer_and_scrollbar_part
            .retain(|(identity, _), _| identities.contains(identity));
    }

    /// Keeps a surface that the window server shows what `drawn` tells of the caret, scroll bar or nested context of
    /// the layer of `identity` from, and paints it with `paint` where it holds other pixels, or is on another backend
    /// than `like`, as each time a caret blinks, a scroll bar fades or the nested context presents a frame. A surface
    /// that holds those pixels for another place, as that of a thumb that moved along its track, is shown there as it
    /// is. Nothing is painted into a surface the window server shows or still reads, so the layer takes a spare
    /// surface and spares the one it held. The sides of the surface of a caret or a scroll bar are powers of two, so
    /// that a scroll bar that grows or shrinks with the viewport mostly takes a spare one. Answers whether it painted.
    /// Where no surface can be had, the window server shows nothing of what `drawn` tells.
    pub(super) fn paint_own_surface(
        &mut self,
        env: &PresentingEnvironment<'_>,
        like: &Rc<PaintingSurface>,
        identity: LayerIdentity,
        drawn: SurfaceOfMedia,
        paint: impl FnOnce(&Rc<PaintingSurface>),
    ) -> bool {
        let usable = |surface: &Rc<PresentableSurface>| {
            surface.can_be_shown_by_window_server() && surface.painting_surface().shares_backend_with(like)
        };
        let key = (identity, drawn.scrollbar_part);
        if let Some(held) = self.own_surface_by_layer_and_scrollbar_part.get_mut(&key)
            && held.holds.content_hash == drawn.content_hash
            && size_of(held.holds.rect) == size_of(drawn.rect)
            && usable(&held.surface)
        {
            held.holds = drawn;
            return false;
        }
        self.spare_own_surface(env, &key);
        let size = if is_layer_of_nested_context(&identity) {
            size_of(drawn.rect)
        } else {
            size_of_own_surface_holding(drawn.rect)
        };
        let surfaces_made = &mut self.surfaces_made;
        let Some(surface) = self.spare_surfaces.take(size, usable).or_else(|| {
            let surface = create_tile_surface_on_backend_of(env.raster, size, like, true, PixelRange::Standard);
            *surfaces_made += u64::from(surface.is_some());
            surface.filter(usable)
        }) else {
            return false;
        };
        let (raster, target) = (env.raster, surface.painting_surface());
        raster.clear(target, Color::TRANSPARENT);
        let state = target
            .target_state()
            .translated(-drawn.rect.x as f32, -drawn.rect.y as f32)
            .clipped(drawn.rect);
        target.with_target_state(state, || paint(target));
        self.own_surface_by_layer_and_scrollbar_part
            .insert(key, HeldOwnSurface { surface, holds: drawn });
        true
    }

    fn spare_own_surface(&mut self, env: &PresentingEnvironment<'_>, key: &(LayerIdentity, Option<ScrollbarPart>)) {
        if let Some(left) = self.own_surface_by_layer_and_scrollbar_part.remove(key) {
            self.spare_surfaces.keep(left.surface, env.now);
            self.changed_since_eviction = true;
        }
    }

    /// Spares the surfaces of the layer of `identity` that hold none of `drawn`.
    pub(super) fn spare_own_surfaces_holding_none_of(
        &mut self,
        env: &PresentingEnvironment<'_>,
        identity: LayerIdentity,
        drawn: &[Option<SurfaceOfMedia>; 2],
    ) {
        for scrollbar_part in SCROLLBAR_PARTS_OF_OWN_SURFACES_IN_PAINT_ORDER {
            if !drawn
                .iter()
                .flatten()
                .any(|drawn| drawn.scrollbar_part == scrollbar_part)
            {
                self.spare_own_surface(env, &(identity, scrollbar_part));
            }
        }
    }

    /// The surfaces the window server shows the caret, scroll bar or nested context of the layer of `identity` from,
    /// in paint order, and where each lies in the layer's space.
    pub(super) fn own_surfaces_of(
        &self,
        identity: LayerIdentity,
    ) -> impl Iterator<Item = (Option<ScrollbarPart>, &Rc<PresentableSurface>, IntRect)> {
        SCROLLBAR_PARTS_OF_OWN_SURFACES_IN_PAINT_ORDER
            .into_iter()
            .filter_map(move |scrollbar_part| {
                let held = self
                    .own_surface_by_layer_and_scrollbar_part
                    .get(&(identity, scrollbar_part))?;
                Some((scrollbar_part, &held.surface, held.holds.rect))
            })
    }

    /// Evicts spare tiles where the tiles changed since spare tiles were last evicted, as otherwise every tile held then
    /// is still held, and the timer evicts what grows too old.
    pub(super) fn evict_spare_tiles_if_tiles_changed(&mut self, env: &PresentingEnvironment<'_>) {
        if self.changed_since_eviction {
            self.evict_spare_tiles(env);
        }
    }

    pub(super) fn evict_spare_tiles(&mut self, env: &PresentingEnvironment<'_>) {
        if let Some(time_until_a_spare_tile_grows_too_old) = self.evict_spare_tiles_at(env.now) {
            env.host.set_timer(
                env.context_id,
                ContextTimer::SpareTileEviction,
                time_until_a_spare_tile_grows_too_old,
            );
        }
    }

    /// Evicts spare tiles as of `now`, whose surfaces are kept for a while for the tiles rastered next, and answers how
    /// long the least recently held spare tile left stays pooled, or the least recently spared surface left is kept,
    /// whichever is shorter.
    fn evict_spare_tiles_at(&mut self, now: MonotonicTime) -> Option<Duration> {
        let held_content_hashes: HashSet<ContentHash> = self
            .held_by_layer
            .values()
            .flat_map(|held| held.by_cell.values().copied())
            .collect();
        let surface_pixel_count_of = |tile: &PooledTile| match &tile.pixels {
            TilePixels::Surface { place, .. } => {
                pixel_count_of(SIZE_OF_TILE_SURFACE) / place.count_of_tiles_in_surface() as u64
            }
            TilePixels::OneColor(_) => 0,
        };
        // Content that keeps changing needs as many spare surfaces whether its tiles share theirs or not, so each held tile
        // counts as one of its own.
        let mut spare_pixel_budget = 0u64;
        let mut spare_tiles: Vec<(MonotonicTime, ContentHash, u64)> = Vec::new();
        let mut content_hashes_of_tiles_to_evict: Vec<ContentHash> = Vec::new();
        for (content_hash, tile) in &mut self.pool {
            if held_content_hashes.contains(content_hash) {
                tile.held_at_latest_eviction = true;
                if tile.surface().is_some() {
                    spare_pixel_budget += pixel_count_of(SIZE_OF_TILE_SURFACE);
                }
                continue;
            }
            // A frame that lets go of tiles evicts spare tiles as it is committed, so a tile let go since the latest
            // eviction was held until now.
            if std::mem::take(&mut tile.held_at_latest_eviction) {
                tile.last_held_at = now;
            }
            if !tile.holds_current_pixels
                || now - tile.last_held_at >= TIME_SPARE_TILE_STAYS_POOLED_FOR_CONTENT_THAT_COMES_BACK
            {
                content_hashes_of_tiles_to_evict.push(*content_hash);
                continue;
            }
            spare_tiles.push((tile.last_held_at, *content_hash, surface_pixel_count_of(tile)));
        }
        self.changed_since_eviction = false;
        let spare_tiles_least_recently_held_first = {
            spare_tiles.sort_unstable();
            spare_tiles
        };
        let mut pixel_count_of_spare_tiles: u64 = spare_tiles_least_recently_held_first
            .iter()
            .map(|(_, _, pixel_count)| pixel_count)
            .sum();
        let mut evicted_count = 0;
        for (_, content_hash, pixel_count) in &spare_tiles_least_recently_held_first {
            if pixel_count_of_spare_tiles <= spare_pixel_budget {
                break;
            }
            content_hashes_of_tiles_to_evict.push(*content_hash);
            pixel_count_of_spare_tiles -= pixel_count;
            evicted_count += 1;
        }
        self.spare_surfaces.set_pixel_budget(spare_pixel_budget);
        for content_hash in content_hashes_of_tiles_to_evict {
            if let Some(evicted_tile) = self.pool.remove(&content_hash) {
                self.spare_surfaces.keep_surface_of(evicted_tile, now);
            }
        }
        let time_least_recently_held_spare_tile_stays_pooled = spare_tiles_least_recently_held_first
            .get(evicted_count)
            .map(|(least_recently_held_at, _, _)| {
                TIME_SPARE_TILE_STAYS_POOLED_FOR_CONTENT_THAT_COMES_BACK - (now - *least_recently_held_at)
            });
        let time_least_recently_spared_surface_is_kept = self.spare_surfaces.drop_surfaces_spared_too_long_ago(now);
        [
            time_least_recently_held_spare_tile_stays_pooled,
            time_least_recently_spared_surface_is_kept,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(super) fn release_raster_scratch_surface(&mut self) {
        self.raster_scratch_surfaces = Default::default();
    }

    /// Keeps the tiles the layer shows and those it may show again soon, and rasters the shown tiles that lack current
    /// pixels: `replay_tiles` replays the records of the tiles it is given into a target, and `record_raster` hears of
    /// each tile rastered or painted straight into the frame.
    pub(super) fn raster_layer(
        &mut self,
        env: &PresentingEnvironment<'_>,
        like: &Rc<PaintingSurface>,
        layer: LayerToRaster<'_>,
        holder_count_by_content_hash: &HashMap<ContentHash, usize>,
        replay_tiles: impl Fn(&Rc<PaintingSurface>, &[&TileShownInFrame], Option<f32>),
        mut record_raster: Option<impl FnMut(TileCoord, RasterCause, IntRect)>,
    ) -> RasteredLayer {
        let LayerToRaster {
            identity,
            shown,
            rect_shown_in_layer_space,
            kept_tile_rect,
            clear_color,
            rastered_within,
            shown_by_window_server,
            window_server_shows_tiles,
        } = layer;
        let raster = env.raster;
        let records_rasters = record_raster.is_some();
        let mut record = |coord: TileCoord, cause: RasterCause, rect: IntRect| {
            if let Some(record_raster) = &mut record_raster {
                record_raster(coord, cause, rect);
            }
        };
        let mut rects_painted_straight = Vec::new();
        let held = self.held_by_layer.entry(identity).or_default();
        let tile_pool = &mut self.pool;
        let spare_surfaces = &mut self.spare_surfaces;
        let surface_small_tiles_go_into = &mut self.surface_small_tiles_go_into;
        let surfaces_made = &mut self.surfaces_made;
        let mut spare_tiles_to_take_surfaces_of: Option<Vec<ContentHash>> = None;

        let held_tile_count_before = held.by_cell.len();
        debug_assert!(shown.is_sorted_by_key(|tile| tile.coord));
        held.by_cell.retain(|coord, content_hash| {
            !coord.cell_rect().intersected(kept_tile_rect).is_empty()
                && tile_pool.get(content_hash).is_some_and(|held_tile| {
                    !held_tile_lies_in_shown_rect_at_unshown_cell(*coord, held_tile, rect_shown_in_layer_space, shown)
                })
        });
        let mut held_tiles_changed = held.by_cell.len() != held_tile_count_before;

        let mut tiles_to_raster: Vec<TileToRaster> = Vec::new();
        for (shown_tile_index, tile) in shown.iter().enumerate() {
            let pixel_range = tile.pixel_range();
            let surface_can_be_drawn_and_shown = |surface: &Rc<PresentableSurface>| {
                surface.pixel_range() == pixel_range
                    && surface.painting_surface().shares_backend_with(like)
                    && (!shown_by_window_server || surface.can_be_shown_by_window_server())
            };
            let held_content_hash = held.by_cell.get(&tile.coord).copied();
            let raster_cause_for_overlay = records_rasters.then(|| {
                let tile_held_at_cell = held_content_hash.and_then(|held_content_hash| {
                    Some((
                        tile_pool.get(&held_content_hash)?,
                        held_content_hash == tile.content_hash,
                    ))
                });
                raster_cause_of(
                    tile_held_at_cell,
                    tile.part_of_cell_needed,
                    surface_can_be_drawn_and_shown,
                )
            });
            if held_content_hash != Some(tile.content_hash) {
                held.by_cell.insert(tile.coord, tile.content_hash);
                held_tiles_changed = true;
            }
            let pooled_tile_holds_needed_part_drawable_into_frame = |pooled: &PooledTile| {
                pooled.held_part_of_cell.contains_rect(tile.part_of_cell_needed)
                    && pooled.surface().is_none_or(surface_can_be_drawn_and_shown)
            };
            if tile_pool.get(&tile.content_hash).is_some_and(|pooled| {
                pooled_tile_holds_needed_part_drawable_into_frame(pooled) && pooled.holds_current_pixels
            }) {
                continue;
            }
            if let TileCoverage::OneColor(color) = tile.coverage {
                let replaced_tile = tile_pool.insert(
                    tile.content_hash,
                    PooledTile {
                        pixels: TilePixels::OneColor(color),
                        held_part_of_cell: tile.part_of_cell_needed,
                        holds_current_pixels: true,
                        last_held_at: env.now,
                        held_at_latest_eviction: false,
                    },
                );
                if let Some(replaced_tile) = replaced_tile {
                    spare_surfaces.keep_surface_of(replaced_tile, env.now);
                }
                held_tiles_changed = true;
                continue;
            }
            let every_pixel_is_opaque = tile.coverage == TileCoverage::Opaque;
            match tile_pool.get_mut(&tile.content_hash) {
                // Nothing is painted into a surface the window server shows or still reads, as it would show the
                // painting under way, and ahead of the frame the painting is for.
                Some(pooled)
                    if pooled.surface().is_some_and(|surface| !surface.is_busy())
                        && pooled_tile_holds_needed_part_drawable_into_frame(pooled) =>
                {
                    if let TilePixels::Surface {
                        every_pixel_is_opaque: pooled_every_pixel_is_opaque,
                        ..
                    } = &mut pooled.pixels
                    {
                        *pooled_every_pixel_is_opaque = every_pixel_is_opaque;
                    }
                }
                _ => {
                    let rect_taken_by_small_tile = (pixel_range == PixelRange::Standard)
                        .then(|| rect_taken_by_small_tile(tile.coord, tile.part_of_cell_needed))
                        .flatten();
                    let place_beside_other_small_tiles = rect_taken_by_small_tile.and_then(|rect_taken| {
                        surface_small_tiles_go_into.take_place(tile.coord, rect_taken, surface_can_be_drawn_and_shown)
                    });
                    let mut surface_no_tile_holds = || {
                        // The surface of the tile the layer held at the cell takes the new content hash, whatever part
                        // of the cell that tile held.
                        let surface_held_by_this_layer_alone = held_content_hash
                            .filter(|held_content_hash| {
                                *held_content_hash != tile.content_hash
                                    && holder_count_by_content_hash
                                        .get(held_content_hash)
                                        .copied()
                                        .unwrap_or(0)
                                        <= 1
                                    && tile_pool.get(held_content_hash).is_some_and(|held_tile| {
                                        held_tile.surface_of_its_own().is_some_and(|surface| {
                                            surface_can_be_drawn_and_shown(surface) && !surface.is_busy()
                                        })
                                    })
                            })
                            .and_then(|held_content_hash| tile_pool.remove(&held_content_hash))
                            .and_then(|held_tile| match held_tile.pixels {
                                TilePixels::Surface { place, .. } => place.into_surface_no_other_tile_holds(),
                                TilePixels::OneColor(_) => None,
                            });
                        surface_held_by_this_layer_alone
                            .or_else(|| spare_surfaces.take(SIZE_OF_TILE_SURFACE, surface_can_be_drawn_and_shown))
                            .or_else(|| {
                                if !window_server_shows_tiles {
                                    return None;
                                }
                                let spare_tiles = spare_tiles_to_take_surfaces_of.get_or_insert_with(|| {
                                    content_hashes_of_spare_tiles_least_recently_held_first(
                                        tile_pool,
                                        holder_count_by_content_hash,
                                    )
                                });
                                take_surface_of_spare_tiles(tile_pool, spare_tiles, surface_can_be_drawn_and_shown)
                            })
                            .or_else(|| {
                                let surface = create_tile_surface_on_backend_of(
                                    raster,
                                    SIZE_OF_TILE_SURFACE,
                                    like,
                                    window_server_shows_tiles,
                                    pixel_range,
                                );
                                *surfaces_made += u64::from(surface.is_some());
                                surface.filter(surface_can_be_drawn_and_shown)
                            })
                    };
                    let place = place_beside_other_small_tiles.or_else(|| {
                        let surface = surface_no_tile_holds()?;
                        match rect_taken_by_small_tile {
                            Some(rect_taken) => {
                                surface_small_tiles_go_into.take_first_place_in(surface, tile.coord, rect_taken)
                            }
                            None => Some(PlaceInSurface::alone_in(surface, tile.coord)),
                        }
                    });
                    let Some(place) = place else {
                        held.by_cell.remove(&tile.coord);
                        held_tiles_changed = true;
                        rects_painted_straight.push(tile.part_of_cell_needed);
                        record(
                            tile.coord,
                            RasterCause::PaintedStraightIntoTheFrame,
                            tile.part_of_cell_needed,
                        );
                        continue;
                    };
                    let replaced_tile = tile_pool.insert(
                        tile.content_hash,
                        PooledTile {
                            pixels: TilePixels::Surface {
                                place,
                                every_pixel_is_opaque,
                            },
                            held_part_of_cell: tile.part_of_cell_needed,
                            holds_current_pixels: false,
                            last_held_at: env.now,
                            held_at_latest_eviction: false,
                        },
                    );
                    if let Some(replaced_tile) = replaced_tile {
                        spare_surfaces.keep_surface_of(replaced_tile, env.now);
                    }
                }
            }
            tiles_to_raster.push(TileToRaster {
                shown_tile_index,
                raster_cause_for_overlay,
                was_rastered: false,
            });
        }
        if held_tiles_changed || !tiles_to_raster.is_empty() {
            self.changed_since_eviction = true;
        }
        if tiles_to_raster.is_empty() {
            return RasteredLayer {
                rects_painted_straight,
                tile_count: 0,
            };
        }

        let pooled_tile = |tile: &TileShownInFrame| {
            self.pool
                .get(&tile.content_hash)
                .expect("a tile to raster is in the pool")
        };
        let bounds_held_by = |tile_pool: &TilePool, tiles: &[&TileShownInFrame]| {
            tiles
                .iter()
                .filter_map(|tile| tile_pool.get(&tile.content_hash))
                .fold(IntRect::default(), |bounds, pooled| {
                    bounds.united(with_tile_border(pooled.held_part_of_cell))
                })
        };

        for batch in batch_tiles_to_raster_by_headroom(shown, &tiles_to_raster) {
            let batch_tiles: Vec<&TileShownInFrame> = batch
                .iter()
                .map(|&position_in_tiles_to_raster| {
                    &shown[tiles_to_raster[position_in_tiles_to_raster].shown_tile_index]
                })
                .collect();
            let headroom = batch_tiles[0].extended_range_headroom;
            let pixel_range = batch_tiles[0].pixel_range();
            let largest_raster_margin_if_every_one_is_known = batch_tiles.iter().try_fold(0i32, |largest, tile| {
                Some(largest.max(tile.raster_margin_in_device_pixels?))
            });
            let was_rastered = if largest_raster_margin_if_every_one_is_known == Some(0) {
                // Each tile can be replayed independently when no backdrop filter reads past its cell.
                for &tile in &batch_tiles {
                    pooled_tile(tile).raster_directly(raster, clear_color, |surface| {
                        replay_tiles(surface, &[tile], headroom);
                    });
                }
                true
            } else {
                // A backdrop filter reading by an unknown reach needs every shown tile of the layer replayed.
                let tiles_replayed: Vec<&TileShownInFrame> = match largest_raster_margin_if_every_one_is_known {
                    Some(_) => batch_tiles.clone(),
                    None => shown.iter().collect(),
                };
                let raster_margin = largest_raster_margin_if_every_one_is_known.unwrap_or(0);
                let mut scratch_rect_in_space = bounds_held_by(&self.pool, &tiles_replayed).inflated_edges(
                    raster_margin,
                    raster_margin,
                    raster_margin,
                    raster_margin,
                );
                if let Some(rastered_within) = rastered_within {
                    scratch_rect_in_space = scratch_rect_in_space.intersected(rastered_within);
                }
                scratch_rect_in_space = scratch_rect_in_space.united(bounds_held_by(&self.pool, &batch_tiles));
                let scratch = raster_scratch_surface_of_size(
                    &mut self.raster_scratch_surfaces[pixel_range as usize],
                    env,
                    size_of(scratch_rect_in_space),
                    like,
                    pixel_range,
                );
                if let Some(scratch) = &scratch {
                    replay_into_scratch_and_copy_into_tiles(
                        raster,
                        scratch,
                        batch_tiles.iter().copied().map(pooled_tile),
                        scratch_rect_in_space,
                        clear_color,
                        &|target| {
                            replay_tiles(target, &tiles_replayed, headroom);
                        },
                    );
                }
                scratch.is_some()
            };
            for position_in_tiles_to_raster in batch {
                tiles_to_raster[position_in_tiles_to_raster].was_rastered = was_rastered;
            }
        }

        for tile_to_raster in &tiles_to_raster {
            let tile = &shown[tile_to_raster.shown_tile_index];
            let Some(pooled) = self.pool.get_mut(&tile.content_hash) else {
                continue;
            };
            pooled.holds_current_pixels = tile_to_raster.was_rastered;
            if !tile_to_raster.was_rastered {
                rects_painted_straight.push(pooled.held_part_of_cell);
                record(
                    tile.coord,
                    RasterCause::PaintedStraightIntoTheFrame,
                    pooled.held_part_of_cell,
                );
            } else {
                if tile.extended_range_headroom.is_some()
                    && let Some(surface) = pooled.surface()
                {
                    raster.set_surface_content_headroom(surface, tile.headroom_gain_maps_of_context_reach);
                }
                if let Some(cause) = tile_to_raster.raster_cause_for_overlay {
                    record(tile.coord, cause, pooled.held_part_of_cell);
                }
            }
        }
        RasteredLayer {
            rects_painted_straight,
            tile_count: tiles_to_raster.len() as u64,
        }
    }
}

fn raster_scratch_surface_of_size(
    raster_scratch_surface: &mut Option<Rc<PaintingSurface>>,
    env: &PresentingEnvironment<'_>,
    size: IntSize,
    like: &Rc<PaintingSurface>,
    pixel_range: PixelRange,
) -> Option<Rc<PaintingSurface>> {
    let cached_surface_fits = raster_scratch_surface
        .as_ref()
        .is_some_and(|surface| surface.size() == size && surface.shares_backend_with(like));
    if !cached_surface_fits {
        *raster_scratch_surface = None;
        *raster_scratch_surface = Some(create_surface_on_backend_of(env.raster, size, like, pixel_range)?);
    }
    env.host.set_timer(
        env.context_id,
        ContextTimer::TileRasterScratchSurfaceRelease,
        RASTER_SCRATCH_SURFACE_RELEASE_DELAY,
    );
    raster_scratch_surface.clone()
}

fn replay_into_scratch_and_copy_into_tiles<'a>(
    raster: &RasterHost,
    scratch: &Rc<PaintingSurface>,
    target_tiles: impl Iterator<Item = &'a PooledTile> + Clone,
    scratch_rect_in_space: IntRect,
    clear_color: Color,
    replay: &dyn Fn(&Rc<PaintingSurface>),
) {
    raster.clear(scratch, clear_color);
    let state = scratch
        .target_state()
        .translated(-scratch_rect_in_space.x as f32, -scratch_rect_in_space.y as f32)
        .showing_only(
            target_tiles
                .clone()
                .fold(IntRect::default(), |shown, tile| shown.united(tile.held_part_of_cell)),
        );
    scratch.with_target_state(state, || replay(scratch));
    for tile in target_tiles {
        let rect_in_layer_space = with_tile_border(tile.held_part_of_cell);
        raster.draw_surface(
            tile.place_to_raster_into().surface().painting_surface(),
            scratch,
            rect_in_layer_space.translated(-scratch_rect_in_space.x, -scratch_rect_in_space.y),
            tile.place_to_raster_into().rect_in_surface(rect_in_layer_space),
            SurfaceBlend::Source,
            SurfaceSampling::Nearest,
        );
    }
}

// A surface that fell back to the CPU on a GPU backend would be allocated again with every frame.
fn create_surface_on_backend_of(
    raster: &RasterHost,
    size: IntSize,
    like: &Rc<PaintingSurface>,
    pixel_range: PixelRange,
) -> Option<Rc<PaintingSurface>> {
    let inherits_lcd_text = true;
    raster
        .create_surface(size, Some(like), inherits_lcd_text, pixel_range)
        .filter(|surface| surface.shares_backend_with(like))
}

/// A surface for a tile, which the window server can show as it is where it shows tiles and such a surface can be
/// made.
fn create_tile_surface_on_backend_of(
    raster: &RasterHost,
    size: IntSize,
    like: &Rc<PaintingSurface>,
    window_server_shows_tiles: bool,
    pixel_range: PixelRange,
) -> Option<Rc<PresentableSurface>> {
    let surface_window_server_can_show = window_server_shows_tiles
        .then(|| raster.create_presentable_surface(size, Some(like), pixel_range))
        .flatten()
        .filter(|surface| {
            surface.can_be_shown_by_window_server() && surface.painting_surface().shares_backend_with(like)
        });
    if pixel_range == PixelRange::Extended {
        return surface_window_server_can_show;
    }
    surface_window_server_can_show.or_else(|| {
        create_surface_on_backend_of(raster, size, like, pixel_range).map(PresentableSurface::shown_by_no_window_server)
    })
}

fn raster_cause_of(
    tile_held_at_cell: Option<(&PooledTile, bool)>,
    part_of_cell_needed: IntRect,
    surface_can_be_drawn_and_shown: impl Fn(&Rc<PresentableSurface>) -> bool,
) -> RasterCause {
    let Some((held_tile, held_content_hash_is_needed)) = tile_held_at_cell else {
        return RasterCause::NewlyShown;
    };
    if !held_tile.held_part_of_cell.contains_rect(part_of_cell_needed) {
        return RasterCause::HeldLessThanNeeded;
    }
    if held_tile
        .surface()
        .is_some_and(|surface| !surface_can_be_drawn_and_shown(surface))
    {
        return RasterCause::HeldOnAnotherBackend;
    }
    if held_content_hash_is_needed {
        RasterCause::HeldPixelsInvalidated
    } else {
        RasterCause::ContentHashChanged
    }
}

pub(super) fn joined_rects_of_grid_given_row_by_row<T: Copy + PartialEq>(
    rects: impl IntoIterator<Item = (IntRect, T)>,
) -> Vec<(IntRect, T)> {
    let mut rects_joined_within_rows: Vec<(IntRect, T)> = Vec::new();
    for (rect, value) in rects {
        if rect.is_empty() {
            continue;
        }
        if let Some((left, left_value)) = rects_joined_within_rows.last_mut()
            && *left_value == value
            && left.y == rect.y
            && left.height == rect.height
            && left.right() == rect.x
        {
            left.width += rect.width;
            continue;
        }
        rects_joined_within_rows.push((rect, value));
    }
    let mut joined: Vec<(IntRect, T)> = Vec::new();
    let mut index_of_joined_rect_by_left_width_and_bottom: HashMap<(i32, i32, i32), usize> = HashMap::new();
    for (row_rect, value) in rects_joined_within_rows {
        let left_width_and_bottom_of_rect_above = (row_rect.x, row_rect.width, row_rect.y);
        match index_of_joined_rect_by_left_width_and_bottom.get(&left_width_and_bottom_of_rect_above) {
            Some(&index) if joined[index].1 == value => {
                index_of_joined_rect_by_left_width_and_bottom.remove(&left_width_and_bottom_of_rect_above);
                joined[index].0.height += row_rect.height;
                index_of_joined_rect_by_left_width_and_bottom
                    .insert((row_rect.x, row_rect.width, joined[index].0.bottom()), index);
            }
            _ => {
                index_of_joined_rect_by_left_width_and_bottom
                    .insert((row_rect.x, row_rect.width, row_rect.bottom()), joined.len());
                joined.push((row_rect, value));
            }
        }
    }
    joined
}

fn held_tile_lies_in_shown_rect_at_unshown_cell(
    coord: TileCoord,
    held_tile: &PooledTile,
    rect_shown_in_layer_space: IntRect,
    shown_sorted_by_cell: &[TileShownInFrame],
) -> bool {
    !held_tile
        .held_part_of_cell
        .intersected(rect_shown_in_layer_space)
        .is_empty()
        && shown_sorted_by_cell
            .binary_search_by(|tile| tile.coord.cmp(&coord))
            .is_err()
}

struct TileToRaster {
    shown_tile_index: usize,
    raster_cause_for_overlay: Option<RasterCause>,
    was_rastered: bool,
}

fn batch_tiles_to_raster_by_headroom(shown: &[TileShownInFrame], tiles_to_raster: &[TileToRaster]) -> Vec<Vec<usize>> {
    let mut batches: Vec<(&TileShownInFrame, Vec<usize>)> = Vec::new();
    for (position_in_tiles_to_raster, tile_to_raster) in tiles_to_raster.iter().enumerate() {
        let tile = &shown[tile_to_raster.shown_tile_index];
        match batches
            .iter_mut()
            .find(|(first_tile, _)| first_tile.extended_range_headroom == tile.extended_range_headroom)
        {
            Some((_, batch)) => batch.push(position_in_tiles_to_raster),
            None => batches.push((tile, vec![position_in_tiles_to_raster])),
        }
    }
    batches.into_iter().map(|(_, batch)| batch).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::painting_surface::testing::surface_for_testing;
    use libcompositing_rust::display_list::layers::{CompositingIdentity, LayerIndex, LayerPresentation};
    use libcompositing_rust::display_list::tiles::TILE_BORDER_IN_DEVICE_PIXELS;
    use libgfx_rust::AffineTransform;

    const VIEWPORT: IntRect = IntRect::new(0, 0, 800, 600);

    const LAYER: LayerIdentity = LayerIdentity::Painted {
        placement: CompositingIdentity(1),
        ordinal: 0,
    };

    fn layer_composited_through(transform: AffineTransform) -> LayerCompositingInFrame {
        LayerCompositingInFrame {
            layer_index: LayerIndex(1),
            identity: LAYER,
            space_to_frame: SpaceToFrame::Transform(transform),
            composite_clip: None,
            rounded_composite_clips: Vec::new(),
            paths_of_composite_clips: Vec::new(),
            presentation: LayerPresentation::HeldByFrame,
        }
    }

    fn one_color_tiles_at(coords: &[TileCoord]) -> LayerTiles {
        let by_cell: BTreeMap<TileCoord, ContentHash> = coords
            .iter()
            .enumerate()
            .map(|(index, coord)| (*coord, index as ContentHash + 1))
            .collect();
        let pool: TilePool = by_cell
            .iter()
            .map(|(coord, content_hash)| {
                (
                    *content_hash,
                    PooledTile {
                        // A color of its own, so that no two tiles join into one fill.
                        pixels: TilePixels::OneColor(Color::from_rgb(0, 128, *content_hash as u8)),
                        held_part_of_cell: coord.cell_rect(),
                        holds_current_pixels: true,
                        last_held_at: MonotonicTime::default(),
                        held_at_latest_eviction: false,
                    },
                )
            })
            .collect();
        LayerTiles {
            held_by_layer: HashMap::from([(LAYER, HeldTiles { by_cell })]),
            pool,
            ..LayerTiles::default()
        }
    }

    fn rects_of_draws(draws: &[TileDraw<'_>]) -> Vec<IntRect> {
        draws
            .iter()
            .map(|draw| match draw {
                TileDraw::TileSurface {
                    rect_in_layer_space, ..
                }
                | TileDraw::FillOfJoinedOneColorTiles {
                    rect_in_layer_space, ..
                } => *rect_in_layer_space,
            })
            .collect()
    }

    // A layer of another process can show many tiles of one color, with colors that keep any two from joining.
    #[test]
    fn rects_of_a_grid_given_row_by_row_join_into_columns_without_a_search_of_every_joined_rect() {
        let cell = |column: i32, row: i32| IntRect::new(column * 16, row * 16, 16, 16);
        let grid = |columns: i32, rows: i32, value_of_cell: fn(i32, i32) -> i32| {
            (0..rows)
                .flat_map(move |row| (0..columns).map(move |column| (cell(column, row), value_of_cell(column, row))))
        };
        assert_eq!(
            joined_rects_of_grid_given_row_by_row(grid(300, 300, |column, _| column / 100)),
            [
                (IntRect::new(0, 0, 1600, 4800), 0),
                (IntRect::new(1600, 0, 1600, 4800), 1),
                (IntRect::new(3200, 0, 1600, 4800), 2),
            ]
        );
        let checkerboard = joined_rects_of_grid_given_row_by_row(grid(300, 300, |column, row| (column + row) % 2));
        assert_eq!(checkerboard.len(), 300 * 300);
        assert_eq!(checkerboard[300 * 300 - 1], (cell(299, 299), 0));
    }

    // A box that the compositor scales up from nothing shows at a tiny part of its raster scale at first.
    #[test]
    fn a_layer_shown_at_a_tiny_scale_draws_its_held_tiles_without_visiting_every_cell_the_viewport_maps_to() {
        let tiny_scale = 1.0e-5;
        let layer = layer_composited_through(AffineTransform::new(tiny_scale, 0.0, 0.0, tiny_scale, 400.0, 300.0));
        let shown_rect = layer.rect_shown_in_layer_space(VIEWPORT, 0);
        assert!(CellRange::touched_by(shown_rect).cell_count() > 1_000_000_000);
        let held_cells = [TileCoord::new(-1, -1), TileCoord::new(0, 0), TileCoord::new(3, 0)];
        let tiles = one_color_tiles_at(&held_cells);
        let draws = tiles.draws_reaching_into(&layer, VIEWPORT);
        assert_eq!(rects_of_draws(&draws), held_cells.map(TileCoord::cell_rect));
    }

    // A frame lets go of a tile that the screen showed through a spell of no frames.
    #[test]
    fn a_tile_let_go_after_a_spell_of_no_frames_stays_pooled_for_a_while() {
        let mut tiles = one_color_tiles_at(&[TileCoord::new(0, 0)]);
        let at_start = MonotonicTime::from_nanoseconds(1_000_000_000);
        assert_eq!(tiles.evict_spare_tiles_at(at_start), None);
        let after_spell_of_no_frames = at_start + Duration::from_milliseconds(10_000);
        tiles.keep_only_layers(&HashSet::new());
        assert_eq!(
            tiles.evict_spare_tiles_at(after_spell_of_no_frames),
            Some(TIME_SPARE_TILE_STAYS_POOLED_FOR_CONTENT_THAT_COMES_BACK)
        );
        assert_eq!(tiles.pool.len(), 1);
    }

    fn surface_of_size(size: IntSize) -> Rc<PresentableSurface> {
        PresentableSurface::shown_by_no_window_server(surface_for_testing(size, 0x10))
    }

    fn spare_tile_with_surface(
        surface: &Rc<PresentableSurface>,
        held_part_of_cell: IntRect,
        last_held_at_in_seconds: i64,
    ) -> PooledTile {
        PooledTile {
            pixels: TilePixels::Surface {
                place: PlaceInSurface::alone_in(
                    surface.clone(),
                    TileCoord::of_pixel(held_part_of_cell.x, held_part_of_cell.y),
                ),
                every_pixel_is_opaque: true,
            },
            held_part_of_cell,
            holds_current_pixels: true,
            last_held_at: MonotonicTime::from_nanoseconds(last_held_at_in_seconds * 1_000_000_000),
            held_at_latest_eviction: false,
        }
    }

    #[test]
    fn spare_surfaces_are_kept_past_the_few_while_they_fit_the_pixel_budget() {
        let size = IntSize { width: 8, height: 8 };
        let now = MonotonicTime::default();
        let surfaces: Vec<_> = (0..8).map(|_| surface_of_size(size)).collect();
        let mut spare_surfaces = SpareSurfaces::default();
        spare_surfaces.set_pixel_budget(6 * pixel_count_of(size));
        for surface in &surfaces {
            spare_surfaces.keep(surface.clone(), now);
        }
        assert_eq!(spare_surfaces.least_recently_spared_first.len(), 6);
        let least_recently_spared_left = spare_surfaces.take(size, |_| true).unwrap();
        assert!(Rc::ptr_eq(&least_recently_spared_left, &surfaces[2]));

        spare_surfaces.set_pixel_budget(0);
        assert_eq!(
            spare_surfaces.least_recently_spared_first.len(),
            SPARE_SURFACE_COUNT_KEPT_OVER_PIXEL_BUDGET
        );
        let least_recently_spared_left = spare_surfaces.take(size, |_| true).unwrap();
        assert!(Rc::ptr_eq(&least_recently_spared_left, &surfaces[4]));
    }

    #[test]
    fn a_tile_takes_the_surface_of_the_least_recently_held_spare_tile_that_is_free() {
        let cell = TileCoord::new(0, 0).cell_rect();
        let half_of_cell = IntRect::new(cell.x, cell.y, cell.width / 2, cell.height);
        let surfaces: Vec<_> = (0..5).map(|_| surface_of_size(SIZE_OF_TILE_SURFACE)).collect();
        let lease_of_least_recently_held = surfaces[0].lease();
        let mut pool: TilePool = HashMap::from([
            (1, spare_tile_with_surface(&surfaces[0], cell, 1)),
            (2, spare_tile_with_surface(&surfaces[1], cell, 2)),
            (3, spare_tile_with_surface(&surfaces[2], half_of_cell, 3)),
            (4, spare_tile_with_surface(&surfaces[3], cell, 4)),
            (5, spare_tile_with_surface(&surfaces[4], cell, 5)),
        ]);
        let holder_count_by_content_hash = HashMap::from([(2, 1)]);
        let mut spare_tiles =
            content_hashes_of_spare_tiles_least_recently_held_first(&pool, &holder_count_by_content_hash);
        assert_eq!(spare_tiles, [1, 3, 4, 5]);

        let taken = take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).unwrap();
        assert!(Rc::ptr_eq(&taken, &surfaces[2]));
        assert!(!pool.contains_key(&3));
        assert_eq!(spare_tiles, [1, 4, 5]);

        let taken = take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).unwrap();
        assert!(Rc::ptr_eq(&taken, &surfaces[3]));
        let taken = take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).unwrap();
        assert!(Rc::ptr_eq(&taken, &surfaces[4]));
        assert!(take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).is_none());
        assert_eq!(pool.len(), 2);
        drop(lease_of_least_recently_held);
    }

    /// Two small tiles side by side in one surface.
    fn pool_of_two_tiles_sharing(surface: Rc<PresentableSurface>) -> TilePool {
        let coord = TileCoord::new(0, 0);
        let part_of_cell = IntRect::new(0, 0, 100, 100);
        let rect_taken = rect_taken_by_small_tile(coord, part_of_cell).unwrap();
        let mut surface_being_filled = SurfaceBeingFilled::default();
        let first = surface_being_filled
            .take_first_place_in(surface, coord, rect_taken)
            .unwrap();
        let second = surface_being_filled.take_place(coord, rect_taken, |_| true).unwrap();
        [(1, first), (2, second)]
            .map(|(content_hash, place)| {
                (
                    content_hash,
                    PooledTile {
                        pixels: TilePixels::Surface {
                            place,
                            every_pixel_is_opaque: true,
                        },
                        held_part_of_cell: part_of_cell,
                        holds_current_pixels: true,
                        last_held_at: MonotonicTime::default(),
                        held_at_latest_eviction: true,
                    },
                )
            })
            .into()
    }

    #[test]
    fn a_small_tile_stays_pooled_for_a_while_and_its_surface_until_the_last_tile_in_it_leaves() {
        let surface = surface_of_size(SIZE_OF_TILE_SURFACE);
        let mut tiles = LayerTiles {
            held_by_layer: HashMap::from([(
                LAYER,
                HeldTiles {
                    by_cell: BTreeMap::from([(TileCoord::new(0, 0), 1)]),
                },
            )]),
            pool: pool_of_two_tiles_sharing(surface.clone()),
            ..LayerTiles::default()
        };
        let first_let_go_at = MonotonicTime::from_nanoseconds(1_000_000_000);
        tiles.evict_spare_tiles_at(first_let_go_at);
        assert_eq!(tiles.pool.len(), 2);

        let second_let_go_at = first_let_go_at + TIME_SPARE_TILE_STAYS_POOLED_FOR_CONTENT_THAT_COMES_BACK;
        tiles.evict_spare_tiles_at(second_let_go_at);
        assert!(tiles.pool.contains_key(&1) && tiles.pool.len() == 1);
        assert!(tiles.spare_surfaces.least_recently_spared_first.is_empty());

        tiles.held_by_layer.clear();
        tiles.evict_spare_tiles_at(second_let_go_at);
        assert!(tiles.pool.is_empty());
        let spared = tiles.spare_surfaces.take(SIZE_OF_TILE_SURFACE, |_| true).unwrap();
        assert!(Rc::ptr_eq(&spared, &surface));
    }

    #[test]
    fn as_many_spare_tiles_stay_pooled_where_the_held_tiles_share_a_surface() {
        let cell = TileCoord::new(0, 0).cell_rect();
        let mut pool = pool_of_two_tiles_sharing(surface_of_size(SIZE_OF_TILE_SURFACE));
        for content_hash in 3..6 {
            let surface = surface_of_size(SIZE_OF_TILE_SURFACE);
            pool.insert(content_hash, spare_tile_with_surface(&surface, cell, 5));
        }
        let mut tiles = LayerTiles {
            held_by_layer: HashMap::from([(
                LAYER,
                HeldTiles {
                    by_cell: BTreeMap::from([(TileCoord::new(0, 0), 1), (TileCoord::new(1, 0), 2)]),
                },
            )]),
            pool,
            ..LayerTiles::default()
        };
        tiles.evict_spare_tiles_at(MonotonicTime::from_nanoseconds(5_500_000_000));
        let mut pooled: Vec<_> = tiles.pool.keys().copied().collect();
        pooled.sort_unstable();
        assert_eq!(pooled, [1, 2, 4, 5]);
    }

    #[test]
    fn a_tile_takes_a_shared_surface_only_where_every_tile_in_it_is_spare() {
        let surface = surface_of_size(SIZE_OF_TILE_SURFACE);
        let mut pool = pool_of_two_tiles_sharing(surface.clone());
        let mut spare_tiles = content_hashes_of_spare_tiles_least_recently_held_first(&pool, &HashMap::from([(1, 1)]));
        assert_eq!(spare_tiles, [2]);
        assert!(take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).is_none());
        assert_eq!(pool.len(), 2);

        let mut spare_tiles = content_hashes_of_spare_tiles_least_recently_held_first(&pool, &HashMap::new());
        let taken = take_surface_of_spare_tiles(&mut pool, &mut spare_tiles, |_| true).unwrap();
        assert!(Rc::ptr_eq(&taken, &surface));
        assert!(pool.is_empty() && spare_tiles.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_tile_of_a_purged_surface_lacks_current_pixels() {
        use crate::cpp_object::FfiCppObject;
        use crate::surfaces::presentable_surface::{
            FfiWindowServerSurface, WindowServerSurfaceKind, compositor_presentable_surface_create,
        };
        use libcore_rust::io_surface::{IOSurfaceHandle, four_character_code};
        use std::ffi::c_void;

        const EMPTY: u32 = 2;
        unsafe extern "C" {
            fn IOSurfaceSetPurgeable(surface: *mut c_void, new_state: u32, old_state: *mut u32) -> i32;
        }

        let io_surface = IOSurfaceHandle::create(
            SIZE_OF_TILE_SURFACE.width,
            SIZE_OF_TILE_SURFACE.height,
            4,
            four_character_code(b"BGRA"),
        )
        .expect("an IOSurface");
        let painting_surface = surface_for_testing(SIZE_OF_TILE_SURFACE, 0x10);
        // SAFETY: The painting surface is live, and the IOSurface, which the surface retains, is of the kind given.
        let surface = unsafe {
            PresentableSurface::adopted_from_ffi(compositor_presentable_surface_create(
                Rc::as_ptr(&painting_surface),
                false,
                FfiWindowServerSurface {
                    kind: WindowServerSurfaceKind::IOSurface,
                    handle: io_surface.core_foundation_pointer(),
                    owner: FfiCppObject::default(),
                },
            ))
        }
        .expect("a surface");
        let mut tiles = LayerTiles {
            pool: pool_of_two_tiles_sharing(surface),
            ..LayerTiles::default()
        };
        assert!(tiles.let_system_purge_surfaces());
        tiles.keep_system_from_purging_surfaces();
        assert!(tiles.pool.values().all(|tile| tile.holds_current_pixels));

        assert!(tiles.let_system_purge_surfaces());
        // SAFETY: The surface is live, and the old state may be null.
        let purged =
            unsafe { IOSurfaceSetPurgeable(io_surface.core_foundation_pointer(), EMPTY, std::ptr::null_mut()) };
        assert_eq!(purged, 0);
        tiles.keep_system_from_purging_surfaces();
        assert!(tiles.pool.values().all(|tile| !tile.holds_current_pixels));
    }

    #[test]
    fn a_whole_cell_and_its_border_fill_the_tile_surface() {
        let cell = TileCoord::new(-1, 1).cell_rect();
        assert_eq!(size_of(with_tile_border(cell)), SIZE_OF_TILE_SURFACE);
    }

    #[test]
    fn a_tile_is_drawn_from_where_its_part_of_the_cell_lies_in_a_surface_of_the_whole_cell() {
        let coord = TileCoord::new(-1, 1);
        let cell = coord.cell_rect();
        let part_of_cell = IntRect::new(cell.x + 100, cell.y + 50, 300, 200);
        let surface = surface_of_size(SIZE_OF_TILE_SURFACE);
        let tiles = LayerTiles {
            held_by_layer: HashMap::from([(
                LAYER,
                HeldTiles {
                    by_cell: BTreeMap::from([(coord, 1)]),
                },
            )]),
            pool: HashMap::from([(1, spare_tile_with_surface(&surface, part_of_cell, 1))]),
            ..LayerTiles::default()
        };
        let layer = layer_composited_through(AffineTransform::new(1.0, 0.0, 0.0, 1.0, -cell.x as f32, -cell.y as f32));
        let draws = tiles.draws_reaching_into(&layer, VIEWPORT);
        let [
            TileDraw::TileSurface {
                rect_in_layer_space,
                rect_in_surface,
                ..
            },
        ] = draws.as_slice()
        else {
            panic!("the layer draws its one tile from a surface");
        };
        assert_eq!(*rect_in_layer_space, part_of_cell);
        assert_eq!(
            *rect_in_surface,
            IntRect::new(
                100 + TILE_BORDER_IN_DEVICE_PIXELS,
                50 + TILE_BORDER_IN_DEVICE_PIXELS,
                300,
                200
            )
        );
    }

    #[test]
    fn the_surface_of_a_scroll_bar_has_sides_of_the_next_powers_of_two() {
        let size_holding = |width, height| size_of_own_surface_holding(IntRect::new(7, 9, width, height));
        let size = |width, height| IntSize { width, height };
        assert_eq!(size_holding(40, 2310), size(64, 4096));
        assert_eq!(size_holding(40, 2048), size(64, 2048));
        assert_eq!(size_holding(3500, 43), size(4096, 64));
        assert_eq!(size_holding(2, 38), size(2, 64));
        assert_eq!(size_holding(0, 38), size(0, 38));
        assert_eq!(size_holding(i32::MAX, 1), size(i32::MAX, 1));
    }

    #[test]
    fn a_layer_whose_transform_is_not_finite_or_has_no_inverse_shows_nothing() {
        let tiles = one_color_tiles_at(&[TileCoord::new(0, 0)]);
        for transform in [
            AffineTransform::new(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0),
            AffineTransform::new(1.0, 0.0, 0.0, 1.0, f32::INFINITY, 0.0),
            AffineTransform::new(0.0, 0.0, 0.0, 1.0, 0.0, 0.0),
            AffineTransform::new(1.0e-30, 0.0, 0.0, 1.0e-30, 0.0, 0.0),
        ] {
            let layer = layer_composited_through(transform);
            assert_eq!(layer.rect_shown_in_layer_space(VIEWPORT, 0), IntRect::default());
            assert_eq!(
                layer.rect_in_frame(TileCoord::new(0, 0).cell_rect(), VIEWPORT),
                IntRect::default()
            );
            assert!(tiles.draws_reaching_into(&layer, VIEWPORT).is_empty());
        }
    }
}
