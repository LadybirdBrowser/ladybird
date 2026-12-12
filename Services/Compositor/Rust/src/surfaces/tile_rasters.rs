/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The replay rasters the records of a tile just before the command that draws the raster.

use crate::raster_host::PaintingResources;
use crate::surfaces::painting_surface::PaintingSurface;
use ak::FastHasher;
use compositor_renderer::wgpu;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::rc::Rc;
use std::time::{Duration, Instant};

const BUDGET_BYTES: u64 = 32 << 20;
const IDLE_TIME: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileRasterKey {
    pub context_id: u64,
    pub resources: PaintingResources,
    pub key: u64,
    /// The size of the raster, in pixels.
    pub width: i32,
    pub height: i32,
    pub format: wgpu::TextureFormat,
    pub gain_map_headroom_bits: u32,
}

struct Entry {
    surface: Rc<PaintingSurface>,
    bytes: u64,
    last_used: Instant,
}

pub struct TileRasters {
    entries: HashMap<TileRasterKey, Entry, BuildHasherDefault<FastHasher>>,
    bytes: u64,
    swept_at: Instant,
}

impl Default for TileRasters {
    fn default() -> Self {
        Self {
            entries: HashMap::default(),
            bytes: 0,
            swept_at: Instant::now(),
        }
    }
}

impl TileRasters {
    pub fn get(&mut self, key: &TileRasterKey) -> Option<Rc<PaintingSurface>> {
        let entry = self.entries.get_mut(key)?;
        entry.last_used = Instant::now();
        Some(entry.surface.clone())
    }

    pub fn add(&mut self, key: TileRasterKey, surface: Rc<PaintingSurface>) {
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes -= entry.bytes;
        }
        let size = surface.size();
        let bytes = size.width.max(0) as u64
            * size.height.max(0) as u64
            * u64::from(key.format.block_copy_size(None).unwrap_or(4));
        let now = Instant::now();
        if self.bytes + bytes > BUDGET_BYTES {
            if now.duration_since(self.swept_at) < IDLE_TIME {
                return;
            }
            self.swept_at = now;
            let mut freed = 0;
            self.entries.retain(|_, entry| {
                let keeps = now.duration_since(entry.last_used) < IDLE_TIME;
                if !keeps {
                    freed += entry.bytes;
                }
                keeps
            });
            self.bytes -= freed;
            if self.bytes + bytes > BUDGET_BYTES {
                return;
            }
        }
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                surface,
                bytes,
                last_used: now,
            },
        );
    }

    pub fn forget_context(&mut self, context_id: u64) {
        let mut freed = 0;
        self.entries.retain(|key, entry| {
            let keeps = key.context_id != context_id;
            if !keeps {
                freed += entry.bytes;
            }
            keeps
        });
        self.bytes -= freed;
    }

    pub fn usage(&self) -> (usize, u64) {
        (self.entries.len(), self.bytes)
    }
}
