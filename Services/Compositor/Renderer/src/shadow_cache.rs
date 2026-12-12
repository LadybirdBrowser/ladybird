/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cache of the blurred regions of shadows, which lives across draw lists and frames. The flush records new regions
//! before the work of the frame. Large inputs reuse scratch space in chunks.

use crate::blur::{self, BlurFormat, BlurInstance, PooledTexture};
use crate::draw::IntRect;
use crate::renderer::MaskStep;
use guillotiere::{AllocId, AtlasAllocator, size2};
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::time::{Duration, Instant};

const PAGE_SIDE: u32 = 2048;
const FIRST_PAGE_SIDE: u32 = 512;

pub(crate) const SCRATCH_SIDE: u32 = 1024;

/// A page grows where the regions that this many frames read take more than half of it. Regions that come back every few frames then stay.
const RECENT_FRAMES: u64 = 16;

const SCRATCH_KEEP_TIME: Duration = Duration::from_secs(2);

/// The key of a region: the kind of its shape and what the texels depend on, as numbers, see shadow.rs.
pub(crate) type CacheKey = [u64; 8];

struct Entry {
    place: IntRect,
    allocation: AllocId,
    last_use: u64,
    last_list: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShadowCacheCounters {
    pub hits: u64,
    pub made: u64,
    pub evictions: u64,
    pub refused: u64,
    pub growths: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlacementFailure {
    Refused,
    Grow,
    Pressure,
    BatchFull,
    Allocation,
}

pub(crate) struct NewRegions {
    /// The first scratch texture holds shapes at their blur level, and the second holds shapes at full resolution for averaging.
    places: AtlasAllocator,
    staging: AtlasAllocator,
    pub(crate) shapes: Vec<MaskStep>,
    pub(crate) staged_shapes: Vec<MaskStep>,
    /// The draws that come before the shapes of each of the two textures where the device needs them, see
    /// `Batches::push_mask_zero()`.
    pub(crate) zeros: Vec<MaskStep>,
    pub(crate) staged_zeros: Vec<MaskStep>,
    /// The averages of the shapes at full resolution, into the first texture; the blurs along x, from the first texture
    /// into the second; and the blurs along y, from the second texture into the page, or back into the first texture.
    pub(crate) prepares: Vec<BlurInstance>,
    /// Chunks reuse the second scratch texture after the other prepares.
    pub(crate) chunks: Vec<(Vec<MaskStep>, BlurInstance)>,
    pub(crate) horizontal: Vec<BlurInstance>,
    pub(crate) vertical: Vec<BlurInstance>,
    /// With `PageWrites::Copies`, the copies of the blurred regions: from their rect in the first scratch texture to
    /// their rect in the page.
    pub(crate) copies: Vec<(IntRect, IntRect)>,
}

impl NewRegions {
    fn new(side: u32) -> Self {
        Self {
            places: AtlasAllocator::new(size2(side as i32, side as i32)),
            staging: AtlasAllocator::new(size2(side as i32, side as i32)),
            shapes: Vec::new(),
            staged_shapes: Vec::new(),
            zeros: Vec::new(),
            staged_zeros: Vec::new(),
            prepares: Vec::new(),
            chunks: Vec::new(),
            horizontal: Vec::new(),
            vertical: Vec::new(),
            copies: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.vertical.is_empty()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NewPlace {
    pub(crate) page: IntRect,
    pub(crate) scratch: IntRect,
    pub(crate) staging: Option<IntRect>,
}

/// On radv, drawing into a cache page can leave texels from an old region, so the page takes copies instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageWrites {
    Draws,
    /// The blur along y draws each region back into the first scratch texture, and a copy then puts it into the page,
    /// which is not a render target.
    Copies,
}

impl Maker {
    fn make(&self, side: u32, usage: wgpu::TextureUsages) -> Option<PooledTexture> {
        blur::try_create_pooled_texture(
            &self.device,
            &self.layout,
            &self.sampler,
            BlurFormat::Mask,
            (side, side),
            usage,
        )
    }
}

struct Maker {
    device: wgpu::Device,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

pub(crate) struct ShadowCache {
    pub(crate) page_writes: PageWrites,
    maker: Maker,
    max_page_side: u32,
    scratch_side: u32,
    page: Option<PooledTexture>,
    scratch: Option<[PooledTexture; 2]>,
    /// The page before it grew, which the next flush copies into the new page first.
    old_page: Option<PooledTexture>,
    grow_to: u32,
    /// Whether a list of the pending frame reads the page or placed a region in it, which keeps the page as it is.
    read_in_frame: bool,
    scratch_used_at: Instant,
    allocator: AtlasAllocator,
    entries: HashMap<CacheKey, Entry>,
    /// The number of the pending frame, which grows at each flush. The regions that it reads are not evicted.
    frame: u64,
    list: u64,
    retry_placement: bool,
    retry_scratch: bool,
    hash_keys: RandomState,
    start_over: bool,
    pub(crate) new: NewRegions,
    pub(crate) counters: ShadowCacheCounters,
}

impl ShadowCache {
    pub(crate) fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        max_side: u32,
        page_writes: PageWrites,
    ) -> Self {
        Self {
            page_writes,
            maker: Maker {
                device: device.clone(),
                layout: layout.clone(),
                sampler: sampler.clone(),
            },
            max_page_side: PAGE_SIDE.min(max_side),
            scratch_side: SCRATCH_SIDE.min(max_side),
            page: None,
            scratch: None,
            old_page: None,
            grow_to: 0,
            read_in_frame: false,
            scratch_used_at: Instant::now(),
            allocator: AtlasAllocator::new(size2(1, 1)),
            entries: HashMap::new(),
            frame: 0,
            list: 0,
            retry_placement: false,
            retry_scratch: false,
            hash_keys: RandomState::new(),
            start_over: false,
            new: NewRegions::new(1),
            counters: ShadowCacheCounters::default(),
        }
    }

    pub(crate) fn begin_list(&mut self, retry_placement: bool) -> bool {
        self.list += 1;
        self.retry_placement = retry_placement;
        self.retry_scratch = retry_placement && !self.new.is_empty();
        self.make_page()
    }

    /// Makes or grows the page before any pending list reads it. Returns true if the bind group must change.
    fn make_page(&mut self) -> bool {
        let side = match &self.page {
            None => self.grow_to.max(FIRST_PAGE_SIDE.min(self.max_page_side)),
            Some(_) if self.grow_to != 0 && !self.read_in_frame && self.old_page.is_none() => self.grow_to,
            Some(_) => return false,
        };
        self.grow_to = 0;
        let usage = match self.page_writes {
            PageWrites::Draws => blur::POOL_USAGES | wgpu::TextureUsages::COPY_SRC,
            PageWrites::Copies => {
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC
            }
        };
        let page = if self.page.is_none() {
            let mut side = side;
            loop {
                if let Some(page) = self.maker.make(side, usage) {
                    break page;
                }
                if side <= 128 {
                    return false;
                }
                side /= 2;
            }
        } else {
            let Some(page) = self.maker.make(side, usage) else {
                return false;
            };
            page
        };
        let side = page.size().0;
        match self.page.replace(page) {
            Some(old) => {
                self.allocator.grow(size2(side as i32, side as i32));
                self.old_page = (!self.entries.is_empty()).then_some(old);
                self.counters.growths += 1;
            }
            None => {
                self.allocator = AtlasAllocator::new(size2(side as i32, side as i32));
                self.new = NewRegions::new(self.scratch_side);
            }
        }
        true
    }

    pub(crate) fn page(&self) -> Option<&PooledTexture> {
        self.page.as_ref()
    }

    fn has_large_page(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.size().0 > FIRST_PAGE_SIDE)
    }

    /// Makes a new page of the same size, into which the next flush copies the page and its regions, where no list of
    /// the pending frame reads the page and no copy waits. Returns true if the page changed, as `make_page()` does.
    pub(crate) fn move_page(&mut self) -> bool {
        let Some(page) = &self.page else {
            return false;
        };
        if self.read_in_frame || self.old_page.is_some() {
            return false;
        }
        let Some(new_page) = self.maker.make(page.size().0, page.texture.usage()) else {
            return false;
        };
        self.old_page = self.page.replace(new_page);
        true
    }

    pub(crate) fn reserve_scratch(&mut self) -> bool {
        if self.scratch.is_some() {
            return true;
        }
        let usage = match self.page_writes {
            PageWrites::Draws => blur::POOL_USAGES,
            PageWrites::Copies => blur::POOL_USAGES | wgpu::TextureUsages::COPY_SRC,
        };
        let mut side = self.scratch_side;
        loop {
            let pair = self
                .maker
                .make(side, usage)
                .and_then(|first| self.maker.make(side, usage).map(|second| [first, second]));
            if let Some(pair) = pair {
                self.scratch = Some(pair);
                if side != self.scratch_side {
                    self.scratch_side = side;
                    self.new = NewRegions::new(side);
                }
                return true;
            }
            if side <= 128 {
                return false;
            }
            side /= 2;
        }
    }

    pub(crate) fn region_textures(&mut self) -> (&PooledTexture, &[PooledTexture; 2]) {
        self.scratch_used_at = Instant::now();
        (
            self.page.as_ref().expect("admitted shadow regions have a page"),
            self.scratch
                .as_ref()
                .expect("admitted shadow regions have scratch textures"),
        )
    }

    pub(crate) fn scratch_size(&self) -> (u32, u32) {
        (self.scratch_side, self.scratch_side)
    }

    pub(crate) fn has_work(&self) -> bool {
        !self.new.is_empty() || self.old_page.is_some()
    }

    pub(crate) fn take_old_page(&mut self) -> Option<PooledTexture> {
        self.old_page.take()
    }

    /// The largest side of a region at its level, and of a shape at full resolution: the side of a scratch texture.
    pub(crate) fn max_region_side(&self) -> u32 {
        self.scratch_side
    }

    pub(crate) fn hasher(&self) -> std::collections::hash_map::DefaultHasher {
        self.hash_keys.build_hasher()
    }

    /// The place of the region of the key if the cache holds it, which the pending frame then reads.
    pub(crate) fn find(&mut self, key: &CacheKey) -> Option<IntRect> {
        let frame = self.frame;
        let entry = self.entries.get_mut(key)?;
        entry.last_use = frame;
        entry.last_list = self.list;
        self.read_in_frame = true;
        self.counters.hits += 1;
        Some(entry.place)
    }

    pub(crate) fn place(
        &mut self,
        key: CacheKey,
        size: (u32, u32),
        staging: Option<(u32, u32)>,
    ) -> Result<NewPlace, PlacementFailure> {
        match self.try_place(size, staging) {
            Ok((place, allocation)) => {
                self.entries.insert(
                    key,
                    Entry {
                        place: place.page,
                        allocation,
                        last_use: self.frame,
                        last_list: self.list,
                    },
                );
                self.counters.made += 1;
                self.read_in_frame = true;
                Ok(place)
            }
            Err(reason) => {
                self.counters.refused += u64::from(reason == PlacementFailure::Refused);
                Err(reason)
            }
        }
    }

    fn try_place(
        &mut self,
        (width, height): (u32, u32),
        staging: Option<(u32, u32)>,
    ) -> Result<(NewPlace, AllocId), PlacementFailure> {
        let side = self.max_region_side();
        let fits = |(w, h): (u32, u32)| w.min(h) > 0 && w.max(h) <= side;
        if !fits((width, height)) || staging.is_some_and(|size| !fits(size)) {
            return Err(PlacementFailure::Refused);
        }
        let required = width.max(height);
        if required > self.allocator.size().width as u32 {
            self.grow_to = self.grow_to.max(required.next_power_of_two().min(self.max_page_side));
            if self.read_in_frame && self.grow_to < self.max_page_side {
                let mut grown = self.allocator.clone();
                grown.grow(size2(self.grow_to as i32, self.grow_to as i32));
                for entry in self.entries.values().filter(|entry| entry.last_list != self.list) {
                    grown.deallocate(entry.allocation);
                }
                if grown.allocate(size2(width as i32, height as i32)).is_none() {
                    self.grow_to = (self.grow_to * 2).min(self.max_page_side);
                }
            }
            if !self.make_page() {
                return Err(if self.retry_placement {
                    PlacementFailure::Grow
                } else {
                    PlacementFailure::BatchFull
                });
            }
        }
        let rect_at = |corner: guillotiere::Point, (width, height): (u32, u32)| {
            IntRect::new(corner.x, corner.y, width as i32, height as i32)
        };
        // The scratch textures first, so that a region that does not fit them evicts nothing from the page.
        let scratch_full = if self.retry_scratch {
            PlacementFailure::Pressure
        } else {
            PlacementFailure::BatchFull
        };
        let scratch = self
            .new
            .places
            .allocate(size2(width as i32, height as i32))
            .ok_or(scratch_full)?;
        let staged = match staging {
            Some(size) => match self.new.staging.allocate(size2(size.0 as i32, size.1 as i32)) {
                Some(allocation) => Some((allocation.id, rect_at(allocation.rectangle.min, size))),
                None => {
                    self.new.places.deallocate(scratch.id);
                    return Err(scratch_full);
                }
            },
            None => None,
        };
        let allocation = self.allocate(width, height).inspect_err(|_| {
            self.new.places.deallocate(scratch.id);
            if let Some((id, _)) = staged {
                self.new.staging.deallocate(id);
            }
        })?;
        let place = NewPlace {
            page: rect_at(allocation.rectangle.min, (width, height)),
            scratch: rect_at(scratch.rectangle.min, (width, height)),
            staging: staged.map(|(_, rect)| rect),
        };
        Ok((place, allocation.id))
    }

    /// The cache drops regions that the pending frame does not read. It frees a quarter of the page to avoid sorting again for the next regions.
    fn allocate(&mut self, width: u32, height: u32) -> Result<guillotiere::Allocation, PlacementFailure> {
        let size = size2(width as i32, height as i32);
        if let Some(allocation) = self.allocator.allocate(size) {
            return Ok(allocation);
        }
        let page = self.allocator.size();
        if page.width < self.max_page_side as i32
            && self.recent_texels() * 2 > i64::from(page.width) * i64::from(page.height)
        {
            self.grow_to = self.grow_to.max((page.width as u32 * 2).min(self.max_page_side));
        }
        let mut evictable: Vec<(u64, CacheKey)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.last_use < self.frame)
            .map(|(key, entry)| (entry.last_use, *key))
            .collect();
        evictable.sort_unstable_by_key(|(last_use, _)| *last_use);
        let quarter = i64::from(page.width) * i64::from(page.height) / 4;
        let mut freed = 0;
        for (_, key) in evictable {
            if let Some(entry) = self.entries.remove(&key) {
                self.allocator.deallocate(entry.allocation);
                self.counters.evictions += 1;
                freed += i64::from(entry.place.width) * i64::from(entry.place.height);
            }
            if freed >= quarter
                && let Some(allocation) = self.allocator.allocate(size)
            {
                return Ok(allocation);
            }
        }
        if let Some(allocation) = self.allocator.allocate(size) {
            return Ok(allocation);
        }
        // The allocator merges a freed rect only with free rects of the same cut. It starts over once the pending frame reads no regions.
        if self.entries.is_empty() {
            self.allocator.clear();
            return self.allocator.allocate(size).ok_or(PlacementFailure::Refused);
        }
        if self.retry_placement {
            if self.grow_to != 0 {
                return Err(PlacementFailure::Grow);
            }
            if self
                .entries
                .values()
                .any(|entry| entry.last_use == self.frame && entry.last_list != self.list)
            {
                return Err(PlacementFailure::Pressure);
            }
            if page.width < self.max_page_side as i32 {
                self.grow_to = (page.width as u32 * 2).min(self.max_page_side);
                return Err(PlacementFailure::Grow);
            }
        }
        if page.width < self.max_page_side as i32 {
            self.grow_to = self.grow_to.max((page.width as u32 * 2).min(self.max_page_side));
        }
        self.start_over = true;
        Err(PlacementFailure::BatchFull)
    }

    fn recent_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .values()
            .filter(|entry| self.frame - entry.last_use <= RECENT_FRAMES)
    }

    fn recent_texels(&self) -> i64 {
        self.recent_entries()
            .map(|entry| i64::from(entry.place.width) * i64::from(entry.place.height))
            .sum()
    }

    pub(crate) fn take_new(&mut self) -> NewRegions {
        let side = self.max_region_side().max(1);
        std::mem::replace(&mut self.new, NewRegions::new(side))
    }

    pub(crate) fn end_frame(&mut self) -> bool {
        self.frame += 1;
        self.read_in_frame = false;
        if self.scratch_used_at.elapsed() >= SCRATCH_KEEP_TIME {
            self.scratch = None;
        }
        if self.start_over {
            self.start_over = false;
            self.counters.evictions += self.entries.len() as u64;
            self.entries.clear();
            self.allocator.clear();
        } else if self.grow_to == 0
            && self.has_large_page()
            && self.recent_texels() * 2 <= i64::from(FIRST_PAGE_SIDE).pow(2)
            && self
                .recent_entries()
                .all(|entry| entry.place.width.max(entry.place.height) <= FIRST_PAGE_SIDE as i32)
        {
            self.counters.evictions += self.entries.len() as u64;
            self.trim();
            return true;
        }
        false
    }

    pub(crate) fn page_bytes(&self) -> u64 {
        self.page.iter().chain(&self.old_page).map(PooledTexture::bytes).sum()
    }

    pub(crate) fn scratch_bytes(&self) -> u64 {
        self.scratch.iter().flatten().map(PooledTexture::bytes).sum()
    }

    pub(crate) fn release_idle(&mut self) {
        self.scratch = None;
        if self.has_large_page() {
            let side = self.grow_to.max(self.allocator.size().width as u32);
            self.trim();
            self.grow_to = side;
        }
    }

    /// Drops the textures and all regions. The pending frame must have no new regions.
    pub(crate) fn trim(&mut self) {
        self.page = None;
        self.scratch = None;
        self.old_page = None;
        self.grow_to = 0;
        self.entries.clear();
        self.allocator = AtlasAllocator::new(size2(1, 1));
        self.new = NewRegions::new(1);
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}
