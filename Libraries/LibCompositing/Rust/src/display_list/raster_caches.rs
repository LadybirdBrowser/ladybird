/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgfx_rust::{IntRect, IntSize};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct RasterCaches<Raster> {
    pub(crate) vector_images: VectorImageRasterCache<Raster>,
    pub(crate) repeated_tiles: RepeatedTileRasterCache<Raster>,
}

impl<Raster> Default for RasterCaches<Raster> {
    fn default() -> Self {
        Self {
            vector_images: VectorImageRasterCache::new(),
            repeated_tiles: RepeatedTileRasterCache::new(),
        }
    }
}

impl<Raster> RasterCaches<Raster> {
    pub fn forget_vector_images_other_than(&mut self, drawn_vector_image_ids: &[u64]) {
        self.vector_images.forget_images_other_than(drawn_vector_image_ids);
    }
}

const IDLE_DURATION: Duration = Duration::from_millis(250);

pub(crate) fn byte_size_of_raster(width: i32, height: i32) -> usize {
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

struct VectorImageRaster<Raster> {
    raster_scale: i32,
    rect_in_raster_pixels: IntRect,
    raster: Rc<Raster>,
    last_used: Instant,
}

pub(crate) struct VectorImageRasterCache<Raster> {
    rasters_by_image_id_most_recently_used_first: HashMap<u64, Vec<VectorImageRaster<Raster>>>,
    force_dark_inverts_by_image_id: HashMap<u64, bool>,
    reserved_bytes: usize,
    budget: BudgetSweptOfIdleRasters,
}

impl<Raster> VectorImageRasterCache<Raster> {
    // The same image can be painted at several places in one frame (repeated SVG images, atlas-style images
    // painted in many small slices), each with its own visible sub-rectangle, so a single image keeps a
    // bounded set of rasters, most recently used first.
    const MAX_RASTERS_PER_IMAGE: usize = 32;

    fn new() -> Self {
        Self {
            rasters_by_image_id_most_recently_used_first: HashMap::new(),
            force_dark_inverts_by_image_id: HashMap::new(),
            reserved_bytes: 0,
            budget: BudgetSweptOfIdleRasters::new(64 * 1024 * 1024),
        }
    }

    pub(crate) fn raster_holding(
        &mut self,
        image_id: u64,
        raster_scale: i32,
        rect_in_raster_pixels: IntRect,
    ) -> Option<(Rc<Raster>, IntRect)> {
        let rasters = self.rasters_by_image_id_most_recently_used_first.get_mut(&image_id)?;
        let index = rasters.iter().position(|raster| {
            raster.raster_scale == raster_scale && raster.rect_in_raster_pixels.contains_rect(rect_in_raster_pixels)
        })?;
        let mut raster = rasters.remove(index);
        raster.last_used = Instant::now();
        let holding = (raster.raster.clone(), raster.rect_in_raster_pixels);
        rasters.insert(0, raster);
        Some(holding)
    }

    pub(crate) fn force_dark_inverts(&self, image_id: u64) -> Option<bool> {
        self.force_dark_inverts_by_image_id.get(&image_id).copied()
    }

    pub(crate) fn keep_force_dark_verdict(&mut self, image_id: u64, inverts: bool) {
        self.force_dark_inverts_by_image_id.insert(image_id, inverts);
    }

    pub(crate) fn has_raster_at_scale(&self, image_id: u64, raster_scale: i32) -> bool {
        self.rasters_by_image_id_most_recently_used_first
            .get(&image_id)
            .is_some_and(|rasters| rasters.iter().any(|raster| raster.raster_scale == raster_scale))
    }

    pub(crate) fn reserve(&mut self, rect_in_raster_pixels: IntRect) -> bool {
        // When the budget is exceeded, evict rasters that are not part of the active working set (not used
        // recently). If everything is recently used, the live working set genuinely exceeds the budget; then skip
        // caching this raster instead of evicting hot entries, so an oversized page degrades to direct replay for
        // the overflow instead of thrashing the whole cache. Sweeps happen at most once per idle duration, so a
        // working set that overflows the budget does not rescan the cache for every image it skips.
        let raster_bytes = byte_size_of_raster(rect_in_raster_pixels.width, rect_in_raster_pixels.height);
        let rasters_by_image_id = &mut self.rasters_by_image_id_most_recently_used_first;
        if !self.budget.has_room_for(self.reserved_bytes + raster_bytes, |now| {
            let mut dropped_bytes = 0;
            for rasters in rasters_by_image_id.values_mut() {
                rasters.retain(|raster| {
                    let is_idle = now - raster.last_used >= IDLE_DURATION;
                    if is_idle {
                        dropped_bytes += byte_size_of_raster(
                            raster.rect_in_raster_pixels.width,
                            raster.rect_in_raster_pixels.height,
                        );
                    }
                    !is_idle
                });
            }
            dropped_bytes
        }) {
            return false;
        }
        // Reserve before rasterizing: the records of an image can create other cached rasters while they are painted.
        self.reserved_bytes += raster_bytes;
        true
    }

    pub(crate) fn finish_reserved(
        &mut self,
        image_id: u64,
        raster_scale: i32,
        rect_in_raster_pixels: IntRect,
        raster: Option<Raster>,
    ) -> Option<Rc<Raster>> {
        let raster_bytes = byte_size_of_raster(rect_in_raster_pixels.width, rect_in_raster_pixels.height);
        self.reserved_bytes -= raster_bytes;
        let raster = Rc::new(raster?);
        let rasters = self
            .rasters_by_image_id_most_recently_used_first
            .entry(image_id)
            .or_default();
        if rasters.len() == Self::MAX_RASTERS_PER_IMAGE
            && let Some(least_recently_used) = rasters.pop()
        {
            self.budget.held_bytes -= byte_size_of_raster(
                least_recently_used.rect_in_raster_pixels.width,
                least_recently_used.rect_in_raster_pixels.height,
            );
        }
        rasters.insert(
            0,
            VectorImageRaster {
                raster_scale,
                rect_in_raster_pixels,
                raster: raster.clone(),
                last_used: Instant::now(),
            },
        );
        self.budget.held_bytes += raster_bytes;
        Some(raster)
    }

    fn forget_images_other_than(&mut self, drawn_image_ids: &[u64]) {
        if self.rasters_by_image_id_most_recently_used_first.is_empty()
            && self.force_dark_inverts_by_image_id.is_empty()
        {
            return;
        }
        let drawn_image_ids: HashSet<u64> = drawn_image_ids.iter().copied().collect();
        self.force_dark_inverts_by_image_id
            .retain(|image_id, _| drawn_image_ids.contains(image_id));
        let budget = &mut self.budget;
        self.rasters_by_image_id_most_recently_used_first
            .retain(|image_id, rasters| {
                if drawn_image_ids.contains(image_id) {
                    return true;
                }
                for raster in rasters.iter() {
                    budget.held_bytes -=
                        byte_size_of_raster(raster.rect_in_raster_pixels.width, raster.rect_in_raster_pixels.height);
                }
                false
            });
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
