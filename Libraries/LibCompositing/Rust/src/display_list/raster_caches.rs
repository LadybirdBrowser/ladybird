/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgfx_rust::IntSize;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct RasterCaches<Raster> {
    pub(crate) repeated_tiles: RepeatedTileRasterCache<Raster>,
}

impl<Raster> Default for RasterCaches<Raster> {
    fn default() -> Self {
        Self {
            repeated_tiles: RepeatedTileRasterCache::new(),
        }
    }
}

const IDLE_DURATION: Duration = Duration::from_millis(250);

fn byte_size_of_raster(width: i32, height: i32) -> usize {
    width as usize * height as usize * 4
}

struct BudgetSweptOfIdleRasters {
    limit_in_bytes: usize,
    held_bytes: usize,
    last_sweep: Instant,
}

impl BudgetSweptOfIdleRasters {
    fn new(limit_in_bytes: usize) -> Self {
        Self {
            limit_in_bytes,
            held_bytes: 0,
            last_sweep: Instant::now(),
        }
    }

    fn has_room_for(&mut self, bytes: usize, drop_rasters_idle_at: impl FnOnce(Instant) -> usize) -> bool {
        if self.held_bytes + bytes <= self.limit_in_bytes {
            return true;
        }
        let now = Instant::now();
        if now - self.last_sweep < IDLE_DURATION {
            return false;
        }
        self.last_sweep = now;
        self.held_bytes -= drop_rasters_idle_at(now);
        self.held_bytes + bytes <= self.limit_in_bytes
    }
}

struct RepeatedTileRaster<Raster> {
    raster_size: IntSize,
    raster: Rc<Raster>,
    last_used: Instant,
}

pub(crate) struct RepeatedTileRasterCache<Raster> {
    rasters_by_key: HashMap<u64, RepeatedTileRaster<Raster>>,
    budget: BudgetSweptOfIdleRasters,
}

impl<Raster> RepeatedTileRasterCache<Raster> {
    fn new() -> Self {
        Self {
            rasters_by_key: HashMap::new(),
            budget: BudgetSweptOfIdleRasters::new(32 * 1024 * 1024),
        }
    }

    pub(crate) fn raster(&mut self, key: u64, raster_size: IntSize) -> Option<Rc<Raster>> {
        let tile = self
            .rasters_by_key
            .get_mut(&key)
            .filter(|tile| tile.raster_size == raster_size)?;
        tile.last_used = Instant::now();
        Some(tile.raster.clone())
    }

    pub(crate) fn keep(&mut self, key: u64, raster_size: IntSize, raster: Rc<Raster>) {
        // When the budget is exceeded, evict the rasters that no recent frame drew. If the tiles in use still leave no
        // room, skip caching this one instead of evicting tiles in use, so that tiles that one frame draws together do
        // not evict each other and get rebuilt on every frame. Sweeps happen at most once per idle duration, so a
        // working set that overflows the budget does not rescan the cache for every tile it skips.
        if let Some(replaced) = self.rasters_by_key.remove(&key) {
            self.budget.held_bytes -= byte_size_of_raster(replaced.raster_size.width, replaced.raster_size.height);
        }
        let raster_bytes = byte_size_of_raster(raster_size.width, raster_size.height);
        let rasters_by_key = &mut self.rasters_by_key;
        if !self.budget.has_room_for(raster_bytes, |now| {
            let mut dropped_bytes = 0;
            rasters_by_key.retain(|_, tile| {
                let is_idle = now - tile.last_used >= IDLE_DURATION;
                if is_idle {
                    dropped_bytes += byte_size_of_raster(tile.raster_size.width, tile.raster_size.height);
                }
                !is_idle
            });
            dropped_bytes
        }) {
            return;
        }
        self.budget.held_bytes += raster_bytes;
        self.rasters_by_key.insert(
            key,
            RepeatedTileRaster {
                raster_size,
                raster,
                last_used: Instant::now(),
            },
        );
    }
}
