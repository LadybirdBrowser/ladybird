/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gpu;
use crate::renderer::{EXTENDED_TEXTURE_FORMAT, TEXTURE_FORMAT};
use std::time::{Duration, Instant};

/// The sides of the textures that blurs draw into are multiples of this size.
const POOL_SIDE_STEP: u32 = 256;

/// The largest side of such a texture for the regions of shadows. The device limit can be lower. A filter takes
/// textures up to the device limit.
pub(crate) const MAX_POOL_SIDE: u32 = 4096;

/// A free texture of the pool that this many draw lists and blurs in a row did not use is dropped.
const POOL_KEEP_ROUNDS: u64 = 60;

/// The free textures of the pool take at most this many bytes. The oldest go first.
pub(crate) const POOL_FREE_BUDGET: u64 = 24 << 20;

const _: () = {
    assert!(MAX_POOL_SIDE.is_multiple_of(POOL_SIDE_STEP));
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BlurFormat {
    Mask,
    Color,
    ExtendedColor,
}

impl BlurFormat {
    pub(crate) fn for_color_format(format: wgpu::TextureFormat) -> Self {
        if format == EXTENDED_TEXTURE_FORMAT {
            Self::ExtendedColor
        } else {
            Self::Color
        }
    }

    pub(crate) fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Mask => wgpu::TextureFormat::R8Unorm,
            Self::Color => TEXTURE_FORMAT,
            Self::ExtendedColor => EXTENDED_TEXTURE_FORMAT,
        }
    }

    fn bytes_per_texel(self) -> u64 {
        match self {
            Self::Mask => 1,
            Self::Color => 4,
            Self::ExtendedColor => 8,
        }
    }
}

pub(crate) struct PooledTexture {
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    format: BlurFormat,
    paint_counted: bool,
}

impl PooledTexture {
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.texture.width(), self.texture.height())
    }

    pub(crate) fn bytes(&self) -> u64 {
        u64::from(self.texture.width()) * u64::from(self.texture.height()) * self.format.bytes_per_texel()
    }
}

/// A draw list or blur gives the textures back when its passes are recorded. The GPU runs later passes after them.
#[derive(Default)]
pub(crate) struct TexturePool {
    free: Vec<(PooledTexture, u64, Instant)>,
    round: u64,
    in_use_bytes: u64,
    peak_in_use_bytes: u64,
    refusals: u64,
    paint: Option<PaintPool>,
}

struct PaintPool {
    limit: u64,
    allocated: u64,
    under_pressure: bool,
}

impl TexturePool {
    pub(crate) fn begin_paint(&mut self, limit: u64) {
        for (texture, ..) in &mut self.free {
            texture.paint_counted = true;
        }
        self.paint = Some(PaintPool {
            limit,
            allocated: self.free_bytes(),
            under_pressure: false,
        });
    }

    pub(crate) fn paint_refusals(&self) -> u64 {
        self.refusals
    }

    pub(crate) fn retire_paint(&mut self) {
        let allocated = self.free_bytes() + self.in_use_bytes;
        if let Some(paint) = &mut self.paint {
            paint.allocated = allocated;
            paint.under_pressure = true;
            for (texture, ..) in &mut self.free {
                texture.paint_counted = true;
            }
        }
    }

    pub(crate) fn end_paint(&mut self) {
        if self.paint.take().is_some_and(|paint| paint.under_pressure) {
            self.end_round();
        }
    }

    /// A texture of the format with at least the size, which the caller gives back with `release()`.
    pub(crate) fn acquire(
        &mut self,
        device: &wgpu::Device,
        format: BlurFormat,
        size: (u32, u32),
    ) -> Option<PooledTexture> {
        self.acquire_impl(device, format, size, false)
    }

    fn acquire_impl(
        &mut self,
        device: &wgpu::Device,
        format: BlurFormat,
        (width, height): (u32, u32),
        filter: bool,
    ) -> Option<PooledTexture> {
        let (width, height) = (pool_side(width), pool_side(height));
        let area = u64::from(width) * u64::from(height);
        let found = self
            .free
            .iter()
            .enumerate()
            .filter(|(_, (texture, _, _))| {
                let (free_width, free_height) = texture.size();
                let free_area = u64::from(free_width) * u64::from(free_height);
                texture.format == format
                    && free_width >= width
                    && free_height >= height
                    && free_area <= 2 * area
                    && (!filter
                        || texture.paint_counted
                        || self
                            .paint
                            .as_ref()
                            .is_none_or(|paint| texture.bytes() <= paint.limit.saturating_sub(paint.allocated)))
            })
            .min_by_key(|(_, (texture, _, _))| texture.bytes())
            .map(|(index, _)| index);
        let mut texture = match found {
            Some(index) => self.free.swap_remove(index).0,
            None => {
                if filter && let Some(paint) = &mut self.paint {
                    let bytes = area * format.bytes_per_texel();
                    if bytes > paint.limit.saturating_sub(paint.allocated) {
                        self.refusals += 1;
                        return None;
                    }
                }
                let texture = try_create_pooled_texture(device, format, (width, height), POOL_USAGES);
                if texture.is_none() {
                    self.refusals += 1;
                }
                texture?
            }
        };
        if filter
            && !texture.paint_counted
            && let Some(paint) = &mut self.paint
        {
            paint.allocated += texture.bytes();
            texture.paint_counted = true;
        }
        self.in_use_bytes += texture.bytes();
        self.peak_in_use_bytes = self.peak_in_use_bytes.max(self.in_use_bytes);
        Some(texture)
    }

    pub(crate) fn release(&mut self, texture: PooledTexture) {
        self.in_use_bytes -= texture.bytes();
        self.free.push((texture, self.round, Instant::now()));
    }

    pub(crate) fn end_round(&mut self) -> u64 {
        let round = self.round;
        self.free.retain(|(_, last_use, _)| round - last_use < POOL_KEEP_ROUNDS);
        self.free.sort_by_key(|(_, last_use, _)| std::cmp::Reverse(*last_use));
        let budget = self
            .paint
            .as_ref()
            .filter(|paint| paint.under_pressure)
            .map_or(POOL_FREE_BUDGET, |paint| paint.limit);
        let mut bytes = 0;
        self.free.retain(|(texture, _, _)| {
            bytes += texture.bytes();
            bytes <= budget
        });
        self.round += 1;
        let peak = self.peak_in_use_bytes;
        self.peak_in_use_bytes = self.in_use_bytes;
        peak
    }

    pub(crate) fn free_bytes(&self) -> u64 {
        self.free.iter().map(|(texture, _, _)| texture.bytes()).sum()
    }

    pub(crate) fn in_use_bytes(&self) -> u64 {
        self.in_use_bytes
    }

    pub(crate) fn trim(&mut self) {
        self.free.clear();
    }

    /// Drops free textures that were given back at least `keep` ago. An idle renderer runs no rounds, see `end_round()`.
    pub(crate) fn drop_idle(&mut self, keep: Duration) {
        self.free.retain(|(_, _, given_back)| given_back.elapsed() < keep);
    }
}

pub(crate) fn pool_side(length: u32) -> u32 {
    length.max(1).next_multiple_of(POOL_SIDE_STEP)
}

pub(crate) const POOL_USAGES: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::COPY_DST);

pub(crate) fn try_create_pooled_texture(
    device: &wgpu::Device,
    format: BlurFormat,
    size: (u32, u32),
    usage: wgpu::TextureUsages,
) -> Option<PooledTexture> {
    let (label, _) = gpu::texture_allocation_name("compositor_renderer blur");
    let (texture, allocated) = gpu::checked_allocation(device, || {
        gpu::texture(device, &label, size, format.texture_format(), usage)
    });
    if !allocated {
        return None;
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Some(PooledTexture {
        texture,
        view,
        format,
        paint_counted: false,
    })
}

/// Place the highest rects first. Each row is as high as the first rect that it gets.
pub(crate) struct Shelves {
    width: u32,
    height: u32,
    rows: Vec<(u32, u32, u32)>,
}

impl Shelves {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rows: Vec::new(),
        }
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn used_height(&self) -> u32 {
        self.rows.last().map_or(0, |(top, row_height, _)| top + row_height)
    }

    pub(crate) fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width > self.width || height > self.height {
            return None;
        }
        for (top, row_height, used) in &mut self.rows {
            if height <= *row_height && width <= self.width - *used {
                let x = *used;
                *used += width;
                return Some((x, *top));
            }
        }
        let top = self.rows.last().map_or(0, |(top, row_height, _)| top + row_height);
        if height > self.height - top {
            return None;
        }
        self.rows.push((top, height, width));
        Some((0, top))
    }
}

pub(crate) fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    (clear, clear_alone): (bool, bool),
) -> wgpu::RenderPass<'a> {
    let load = if clear {
        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
    } else {
        wgpu::LoadOp::Load
    };
    crate::frame::begin_render_pass(encoder, label, view, load, clear_alone)
}
