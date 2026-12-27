/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The surfaces that hold the pixels of tiles. They all have the size of a whole tile, so that any tile can take over
//! the surface of any other. Small tiles, as those of a sticky header or a narrow sidebar, share surfaces with each
//! other, whichever layers they belong to.

use crate::surfaces::presentable_surface::PresentableSurface;
use libcompositing_rust::display_list::tiles::{SIZE_OF_TILE_SURFACE, TileCoord, with_tile_border};
use libgfx_rust::{IntPoint, IntRect};
use std::rc::{Rc, Weak};

/// A tile lies at the same place in a shared surface, modulo this, as in a surface of its own, so that Skia dithers its
/// gradients alike in both.
const DITHER_PERIOD_IN_DEVICE_PIXELS: i32 = 8;

/// What a small tile takes of a surface, as it would lie in a surface of its own. A tile is small where that is at most
/// half as wide or half as high as the surface.
pub(super) fn rect_taken_by_small_tile(coord: TileCoord, part_of_cell: IntRect) -> Option<IntRect> {
    const PERIOD: i32 = DITHER_PERIOD_IN_DEVICE_PIXELS;
    let origin = with_tile_border(coord.cell_rect());
    let rect = with_tile_border(part_of_cell).translated(-origin.x, -origin.y);
    let (x, y) = (rect.x / PERIOD * PERIOD, rect.y / PERIOD * PERIOD);
    let width = (rect.right() - x + PERIOD - 1) / PERIOD * PERIOD;
    let height = (rect.bottom() - y + PERIOD - 1) / PERIOD * PERIOD;
    let is_small = width <= SIZE_OF_TILE_SURFACE.width / 2 || height <= SIZE_OF_TILE_SURFACE.height / 2;
    is_small.then(|| IntRect::new(x, y, width, height))
}

struct SurfaceOfTiles(Rc<PresentableSurface>);

/// Where the pixels of a tile lie.
pub(super) struct PlaceInSurface {
    surface: Rc<SurfaceOfTiles>,
    origin_of_surface_in_layer_space: IntPoint,
}

impl PlaceInSurface {
    pub(super) fn alone_in(surface: Rc<PresentableSurface>, coord: TileCoord) -> Self {
        let rect_of_surface = with_tile_border(coord.cell_rect());
        Self {
            surface: Rc::new(SurfaceOfTiles(surface)),
            origin_of_surface_in_layer_space: IntPoint {
                x: rect_of_surface.x,
                y: rect_of_surface.y,
            },
        }
    }

    pub(super) fn surface(&self) -> &Rc<PresentableSurface> {
        &self.surface.0
    }

    pub(super) fn count_of_tiles_in_surface(&self) -> usize {
        Rc::strong_count(&self.surface)
    }

    pub(super) fn rect_in_surface(&self, rect_in_layer_space: IntRect) -> IntRect {
        let origin = self.origin_of_surface_in_layer_space;
        rect_in_layer_space.translated(-origin.x, -origin.y)
    }

    /// Lets go of the surface, and answers it where no other tile holds it.
    pub(super) fn into_surface_no_other_tile_holds(self) -> Option<Rc<PresentableSurface>> {
        Rc::into_inner(self.surface).map(|surface| surface.0)
    }
}

/// The surface that small tiles go into, beside each other in rows. Nothing is painted into a surface that the window
/// server shows, so where it shows tiles, mostly those that turn up in the same frame come to share one.
#[derive(Default)]
pub(super) struct SurfaceBeingFilled {
    surface: Weak<SurfaceOfTiles>,
    end_of_latest_tile_in_row: i32,
    top_of_row: i32,
    height_of_row: i32,
}

impl SurfaceBeingFilled {
    pub(super) fn take_place(
        &mut self,
        coord: TileCoord,
        rect_taken: IntRect,
        is_usable: impl Fn(&Rc<PresentableSurface>) -> bool,
    ) -> Option<PlaceInSurface> {
        let surface = self
            .surface
            .upgrade()
            .filter(|surface| is_usable(&surface.0) && !surface.0.is_busy())?;
        if self.end_of_latest_tile_in_row + rect_taken.width > SIZE_OF_TILE_SURFACE.width {
            self.top_of_row += self.height_of_row;
            self.end_of_latest_tile_in_row = 0;
            self.height_of_row = 0;
        }
        if self.top_of_row + rect_taken.height > SIZE_OF_TILE_SURFACE.height {
            return None;
        }
        let rect_of_own_surface = with_tile_border(coord.cell_rect());
        let place = PlaceInSurface {
            surface,
            origin_of_surface_in_layer_space: IntPoint {
                x: rect_of_own_surface.x + rect_taken.x - self.end_of_latest_tile_in_row,
                y: rect_of_own_surface.y + rect_taken.y - self.top_of_row,
            },
        };
        self.end_of_latest_tile_in_row += rect_taken.width;
        self.height_of_row = self.height_of_row.max(rect_taken.height);
        Some(place)
    }

    /// Goes on with a surface that no tile holds.
    pub(super) fn take_first_place_in(
        &mut self,
        surface: Rc<PresentableSurface>,
        coord: TileCoord,
        rect_taken: IntRect,
    ) -> Option<PlaceInSurface> {
        let surface = Rc::new(SurfaceOfTiles(surface));
        *self = Self {
            surface: Rc::downgrade(&surface),
            ..Self::default()
        };
        self.take_place(coord, rect_taken, |_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::painting_surface::testing::surface_for_testing;

    fn surface() -> Rc<PresentableSurface> {
        PresentableSurface::shown_by_no_window_server(surface_for_testing(SIZE_OF_TILE_SURFACE, 0x10))
    }

    fn part_of_cell(coord: TileCoord, x_in_cell: i32, y_in_cell: i32, width: i32, height: i32) -> IntRect {
        let cell = coord.cell_rect();
        IntRect::new(cell.x + x_in_cell, cell.y + y_in_cell, width, height)
    }

    #[test]
    fn a_tile_is_small_where_it_takes_at_most_half_of_a_surface_in_either_direction() {
        let coord = TileCoord::new(-1, 2);
        let is_small =
            |x, y, width, height| rect_taken_by_small_tile(coord, part_of_cell(coord, x, y, width, height)).is_some();
        assert!(!is_small(0, 0, 1022, 510));
        assert!(is_small(0, 0, 510, 510));
        assert!(!is_small(0, 0, 511, 510));
        assert!(!is_small(1, 0, 510, 510));
        assert!(is_small(0, 0, 1022, 254));
        assert!(!is_small(0, 0, 1022, 255));
        assert!(is_small(1021, 509, 1, 1));
    }

    #[test]
    fn small_tiles_overlap_no_other_and_lie_where_gradients_dither_as_in_surfaces_of_their_own() {
        let mut surface_being_filled = SurfaceBeingFilled::default();
        let mut places: Vec<(PlaceInSurface, IntRect)> = Vec::new();
        let mut surface_count = 0;
        for (index, (x_in_cell, y_in_cell, width, height)) in [
            (0, 0, 1, 1),
            (13, 5, 200, 505),
            (0, 300, 1022, 90),
            (1000, 0, 22, 510),
            (3, 7, 500, 20),
            (512, 250, 510, 260),
            (77, 3, 40, 40),
            (0, 0, 1022, 254),
        ]
        .into_iter()
        .cycle()
        .take(24)
        .enumerate()
        {
            let coord = TileCoord::new(index as i32 % 5 - 2, index as i32 - 9);
            let part_and_border = with_tile_border(part_of_cell(coord, x_in_cell, y_in_cell, width, height));
            let taken = rect_taken_by_small_tile(coord, part_of_cell(coord, x_in_cell, y_in_cell, width, height))
                .expect("a small tile");
            let place = surface_being_filled
                .take_place(coord, taken, |_| true)
                .or_else(|| {
                    surface_count += 1;
                    surface_being_filled.take_first_place_in(surface(), coord, taken)
                })
                .expect("a place");
            let rect = place.rect_in_surface(part_and_border);
            let rect_in_own_surface = PlaceInSurface::alone_in(surface(), coord).rect_in_surface(part_and_border);
            assert!(IntRect::new(0, 0, SIZE_OF_TILE_SURFACE.width, SIZE_OF_TILE_SURFACE.height).contains_rect(rect));
            assert_eq!((rect.x - rect_in_own_surface.x) % DITHER_PERIOD_IN_DEVICE_PIXELS, 0);
            assert_eq!((rect.y - rect_in_own_surface.y) % DITHER_PERIOD_IN_DEVICE_PIXELS, 0);
            for (other, other_rect) in &places {
                assert!(!Rc::ptr_eq(other.surface(), place.surface()) || other_rect.intersected(rect).is_empty());
            }
            places.push((place, rect));
        }
        assert!(surface_count < places.len());
    }

    #[test]
    fn a_surface_takes_no_more_tiles_while_it_is_shown_or_once_no_tile_holds_it() {
        let coord = TileCoord::new(0, 0);
        let taken = rect_taken_by_small_tile(coord, part_of_cell(coord, 0, 0, 100, 100)).unwrap();
        let mut surface_being_filled = SurfaceBeingFilled::default();
        let first = surface_being_filled
            .take_first_place_in(surface(), coord, taken)
            .unwrap();
        let shown = first.surface().lease();
        assert!(surface_being_filled.take_place(coord, taken, |_| true).is_none());
        drop(shown);
        assert!(surface_being_filled.take_place(coord, taken, |_| false).is_none());

        let second = surface_being_filled.take_place(coord, taken, |_| true).unwrap();
        assert!(Rc::ptr_eq(first.surface(), second.surface()));
        assert!(first.into_surface_no_other_tile_holds().is_none());
        assert!(second.into_surface_no_other_tile_holds().is_some());
        assert!(surface_being_filled.take_place(coord, taken, |_| true).is_none());
    }
}
