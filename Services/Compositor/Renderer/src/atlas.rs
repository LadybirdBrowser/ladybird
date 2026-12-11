/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each page keeps a copy of its texels in memory. The renderer records changes before the next work that can read the page.

use crate::draw::IntRect;
use crate::renderer::{Renderer, TexelCopy, Texture};
use guillotiere::{AllocId, AtlasAllocator, size2};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const FIRST_PAGE_SIZE: u32 = 512;
const MAX_PAGE_SIZE: u32 = 4096;

/// The side of the parts of a page whose changes go to the texture in one copy each.
const PLOT_SIDE: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasFormat {
    /// One byte of coverage per texel. `Draw::DrawMask` draws it with a color.
    Mask,
    /// Premultiplied BGRA, 4 bytes per texel
    Color,
    /// Three bytes of coverage per texel, already in the order of the subpixels of the display. Only LCD draws read them.
    LcdMask,
}

impl AtlasFormat {
    pub fn bytes_per_texel(self) -> usize {
        match self {
            Self::Mask => 1,
            Self::Color => 4,
            Self::LcdMask => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasLocation {
    pub page: u32,
    pub rect: IntRect,
}

/// A region of an atlas. It cannot be copied, so that it is freed only once.
#[derive(Debug, PartialEq, Eq)]
pub struct AtlasRegion {
    atlas_id: u32,
    generation: u32,
    location: AtlasLocation,
    allocation: AllocId,
}

impl AtlasRegion {
    pub fn location(&self) -> AtlasLocation {
        self.location
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageUsage {
    pub width: u32,
    pub height: u32,
    pub used_texels: u64,
    pub regions: u32,
}

struct Page {
    texture: Texture,
    allocator: AtlasAllocator,
    used_texels: u64,
    regions: u32,
    /// Shared with the renderer while the page has changes that are not recorded.
    texels: Arc<Mutex<PageTexels>>,
    bytes: PageBytes,
}

/// The bytes of the pages of all atlases of a renderer: their textures, and the copies of their texels in memory. See
/// `Renderer::memory_report()`.
#[derive(Default)]
pub(crate) struct AtlasBytes {
    pub(crate) textures: AtomicU64,
    pub(crate) copies: AtomicU64,
}

/// The bytes of one page in `AtlasBytes`, which it takes back when the page goes.
struct PageBytes {
    totals: Arc<AtlasBytes>,
    texture: u64,
    copy: u64,
}

impl PageBytes {
    fn new(totals: &Arc<AtlasBytes>, texture: &Texture, texels: &Mutex<PageTexels>) -> Self {
        let texture = texture.memory_bytes();
        let copy = texels.lock().unwrap_or_else(PoisonError::into_inner).texels.len() as u64;
        totals.textures.fetch_add(texture, Ordering::Relaxed);
        totals.copies.fetch_add(copy, Ordering::Relaxed);
        Self {
            totals: totals.clone(),
            texture,
            copy,
        }
    }
}

impl Drop for PageBytes {
    fn drop(&mut self) {
        self.totals.textures.fetch_sub(self.texture, Ordering::Relaxed);
        self.totals.copies.fetch_sub(self.copy, Ordering::Relaxed);
    }
}

pub(crate) struct PageTexels {
    texture: wgpu::Texture,
    bytes_per_texel: usize,
    lcd: bool,
    texels: Vec<u8>,
    /// By part, row by row: the rect that holds the changes whose top-left corner lies in the part.
    changed: Vec<Option<IntRect>>,
    queued: bool,
}

impl PageTexels {
    fn new(texture: &Texture, format: AtlasFormat) -> Self {
        let parts = texture.width().div_ceil(PLOT_SIDE) * texture.height().div_ceil(PLOT_SIDE);
        Self {
            texture: texture.wgpu_texture().clone(),
            bytes_per_texel: texture.bytes_per_texel(),
            lcd: format == AtlasFormat::LcdMask,
            texels: vec![0; texture.width() as usize * texture.height() as usize * texture.bytes_per_texel()],
            changed: vec![None; parts as usize],
            queued: false,
        }
    }

    fn row_size(&self) -> usize {
        self.texture.width() as usize * self.bytes_per_texel
    }

    pub(crate) fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    /// The rows of an LCD mask have 3 bytes per texel, and the page gets the largest of the three as the fourth byte.
    fn write(&mut self, rect: IntRect, pixels: &[u8], stride: usize) {
        let (row_size, rect_row_size) = (self.row_size(), rect.width as usize * self.bytes_per_texel);
        let start = rect.y as usize * row_size + rect.x as usize * self.bytes_per_texel;
        for row in 0..rect.height as usize {
            let texels = &mut self.texels[start + row * row_size..][..rect_row_size];
            if self.lcd {
                let source = pixels[row * stride..][..rect.width as usize * 3].as_chunks::<3>().0;
                for (texel, &[red, green, blue]) in texels.as_chunks_mut::<4>().0.iter_mut().zip(source) {
                    *texel = [red, green, blue, red.max(green).max(blue)];
                }
            } else {
                texels.copy_from_slice(&pixels[row * stride..][..rect_row_size]);
            }
        }
        let parts_per_row = self.texture.width().div_ceil(PLOT_SIDE) as usize;
        let part = (rect.y as u32 / PLOT_SIDE) as usize * parts_per_row + (rect.x as u32 / PLOT_SIDE) as usize;
        let changed = &mut self.changed[part];
        *changed = Some(changed.map_or(rect, |changed| union(changed, rect)));
    }
}

pub struct Atlas {
    id: u32,
    /// Clearing frees all regions and changes their generation, so their locations cannot be reused through old handles.
    generation: u32,
    format: AtlasFormat,
    max_page_size: u32,
    pages: Vec<Page>,
}

impl std::fmt::Debug for Atlas {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Atlas")
            .field("id", &self.id)
            .field("format", &self.format)
            .field("pages", &self.pages.len())
            .finish()
    }
}

impl Atlas {
    pub fn format(&self) -> AtlasFormat {
        self.format
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_textures(&self) -> impl Iterator<Item = &Texture> {
        self.pages.iter().map(|page| &page.texture)
    }

    pub fn page_usage(&self, page: usize) -> Option<PageUsage> {
        let page = self.pages.get(page)?;
        Some(PageUsage {
            width: page.texture.width(),
            height: page.texture.height(),
            used_texels: page.used_texels,
            regions: page.regions,
        })
    }

    /// The texture of a page of a color atlas, for `Draw::DrawTexture` and `Draw::DrawImage`. None for a mask atlas.
    pub fn texture(&self, page: usize) -> Option<&Texture> {
        match self.format {
            AtlasFormat::Color => self.pages.get(page).map(|page| &page.texture),
            AtlasFormat::Mask | AtlasFormat::LcdMask => None,
        }
    }

    pub(crate) fn texture_for(&self, location: AtlasLocation) -> Option<&Texture> {
        let texture = &self.pages.get(location.page as usize)?.texture;
        let rect = location.rect;
        let inside = rect.x >= 0
            && rect.y >= 0
            && rect.width > 0
            && rect.height > 0
            && i64::from(rect.x) + i64::from(rect.width) <= i64::from(texture.width())
            && i64::from(rect.y) + i64::from(rect.height) <= i64::from(texture.height());
        inside.then_some(texture)
    }

    /// Calls `row` from top to bottom with the copy in memory, which has every upload. Returns false, and calls
    /// nothing, if the location is not inside a page.
    pub(crate) fn read_rows(&self, location: AtlasLocation, mut row: impl FnMut(&[u8])) -> bool {
        if self.texture_for(location).is_none() {
            return false;
        }
        let page = self.pages[location.page as usize]
            .texels
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (row_size, bytes_per_texel) = (page.row_size(), page.bytes_per_texel);
        let rect = location.rect;
        let start = rect.y as usize * row_size + rect.x as usize * bytes_per_texel;
        let length = rect.width as usize * bytes_per_texel;
        for index in 0..rect.height as usize {
            row(&page.texels[start + index * row_size..][..length]);
        }
        true
    }

    fn owns(&self, region: &AtlasRegion) -> bool {
        region.atlas_id == self.id
            && region.generation == self.generation
            && (region.location.page as usize) < self.pages.len()
    }

    /// Frees a region. A region of another atlas, or of this atlas before `clear()`, is ignored.
    pub fn free(&mut self, region: AtlasRegion) {
        if !self.owns(&region) {
            return;
        }
        let page = &mut self.pages[region.location.page as usize];
        page.allocator.deallocate(region.allocation);
        let rect = region.location.rect;
        page.used_texels -= rect.width as u64 * rect.height as u64;
        page.regions -= 1;
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        for page in &mut self.pages {
            page.allocator.clear();
            page.used_texels = 0;
            page.regions = 0;
        }
    }
}

impl Renderer {
    pub fn create_atlas(&self, format: AtlasFormat) -> Atlas {
        Atlas {
            id: self.next_atlas_id(),
            generation: 0,
            format,
            max_page_size: self.max_texture_size().min(MAX_PAGE_SIZE),
            pages: Vec::new(),
        }
    }

    pub fn allocate_in_atlas(&mut self, atlas: &mut Atlas, width: u32, height: u32) -> Option<AtlasRegion> {
        if width == 0 || height == 0 || width > atlas.max_page_size || height > atlas.max_page_size {
            return None;
        }
        for index in 0..atlas.pages.len() {
            if let Some(region) = allocate_in_page(atlas, index, width, height) {
                return Some(region);
            }
        }
        // Pages before the last are as large as they can be, because a page is only added when the last one is.
        if let Some(index) = atlas.pages.len().checked_sub(1) {
            loop {
                let page = &atlas.pages[index];
                let (old_width, old_height) = (page.texture.width(), page.texture.height());
                if old_width.max(old_height) >= atlas.max_page_size && old_width.min(old_height) >= atlas.max_page_size
                {
                    break;
                }
                let (new_width, new_height) = if old_width <= old_height {
                    ((old_width * 2).min(atlas.max_page_size), old_height)
                } else {
                    (old_width, (old_height * 2).min(atlas.max_page_size))
                };
                self.grow_page(atlas, index, new_width, new_height);
                if let Some(region) = allocate_in_page(atlas, index, width, height) {
                    return Some(region);
                }
            }
        }
        let side = FIRST_PAGE_SIZE
            .max(width.next_power_of_two())
            .max(height.next_power_of_two());
        let side = side.min(atlas.max_page_size);
        let texture = self.create_atlas_texture(atlas.format, side, side);
        let texels = Arc::new(Mutex::new(PageTexels::new(&texture, atlas.format)));
        atlas.pages.push(Page {
            bytes: PageBytes::new(self.atlas_bytes(), &texture, &texels),
            texels,
            texture,
            allocator: AtlasAllocator::new(size2(side as i32, side as i32)),
            used_texels: 0,
            regions: 0,
        });
        allocate_in_page(atlas, atlas.pages.len() - 1, width, height)
    }

    /// Returns false, and writes nothing, if the region is not valid for the atlas or the memory is too small.
    pub fn upload_to_atlas(&mut self, atlas: &Atlas, region: &AtlasRegion, pixels: &[u8], stride: usize) -> bool {
        if !atlas.owns(region) {
            return false;
        }
        let page = &atlas.pages[region.location.page as usize];
        let rect = region.location.rect;
        let row_size = rect.width as usize * atlas.format.bytes_per_texel();
        if stride < row_size || pixels.len() < stride * (rect.height as usize - 1) + row_size {
            return false;
        }
        page.texture.texels_change();
        let mut texels = page.texels.lock().unwrap_or_else(PoisonError::into_inner);
        texels.write(rect, pixels, stride);
        if !texels.queued {
            texels.queued = true;
            self.queue_atlas_page(page.texels.clone());
        }
        true
    }

    pub(crate) fn record_page_changes(&mut self, pages: Vec<Arc<Mutex<PageTexels>>>) {
        for page in pages {
            let mut page = page.lock().unwrap_or_else(PoisonError::into_inner);
            page.queued = false;
            let texture = page.texture.clone();
            self.before_atlas_upload(&texture);
            let (row_size, bytes_per_texel) = (page.row_size(), page.bytes_per_texel);
            for part in 0..page.changed.len() {
                let Some(rect) = page.changed[part].take() else {
                    continue;
                };
                let copy = TexelCopy {
                    x: rect.x as u32,
                    y: rect.y as u32,
                    width: rect.width as u32,
                    height: rect.height as u32,
                };
                let start = rect.y as usize * row_size + rect.x as usize * bytes_per_texel;
                self.write_texels(&texture, copy, &page.texels[start..], row_size);
            }
        }
    }

    pub fn replace_atlas_page(&mut self, atlas: &mut Atlas, index: usize, texture: Texture) {
        let page = &mut atlas.pages[index];
        assert!(self.copy_texels(&page.texture, &texture));
        page.texels.lock().unwrap_or_else(PoisonError::into_inner).texture = texture.wgpu_texture().clone();
        page.texture = texture;
    }

    fn grow_page(&mut self, atlas: &mut Atlas, index: usize, width: u32, height: u32) {
        let texture = self.create_atlas_texture(atlas.format, width, height);
        // The changes that wait go into the old texture first, which the copy then carries over.
        self.record_atlas_uploads();
        self.copy_texture(&atlas.pages[index].texture, &texture);
        let page = &mut atlas.pages[index];
        let mut texels = PageTexels::new(&texture, atlas.format);
        let old = page.texels.lock().unwrap_or_else(PoisonError::into_inner);
        let (old_row_size, row_size) = (old.row_size(), texels.row_size());
        for (row, old_row) in old.texels.chunks(old_row_size).enumerate() {
            texels.texels[row * row_size..][..old_row_size].copy_from_slice(old_row);
        }
        drop(old);
        page.texels = Arc::new(Mutex::new(texels));
        page.bytes = PageBytes::new(self.atlas_bytes(), &texture, &page.texels);
        let grows = (width, height) != (page.texture.width(), page.texture.height());
        page.texture = texture;
        if grows {
            page.allocator.grow(size2(width as i32, height as i32));
        }
    }
}

fn allocate_in_page(atlas: &mut Atlas, index: usize, width: u32, height: u32) -> Option<AtlasRegion> {
    let page = &mut atlas.pages[index];
    let allocation = page.allocator.allocate(size2(width as i32, height as i32))?;
    page.used_texels += u64::from(width) * u64::from(height);
    page.regions += 1;
    let min = allocation.rectangle.min;
    Some(AtlasRegion {
        atlas_id: atlas.id,
        generation: atlas.generation,
        location: AtlasLocation {
            page: index as u32,
            rect: IntRect::new(min.x, min.y, width as i32, height as i32),
        },
        allocation: allocation.id,
    })
}

fn union(a: IntRect, b: IntRect) -> IntRect {
    let (left, top) = (a.x.min(b.x), a.y.min(b.y));
    let right = (a.x + a.width).max(b.x + b.width);
    let bottom = (a.y + a.height).max(b.y + b.height);
    IntRect::new(left, top, right - left, bottom - top)
}
