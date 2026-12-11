/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cache keeps one texture per context and frame ID. Before newer pixels overwrite it, any draws that read the
//! older pixels finish.

use crate::raster_host::{FfiImageFramePixels, FfiImageGainMap, ImageFramePixelFormat};
use crate::surfaces::gpu_composition::counters;
use ak::FastHasher;
use compositor_renderer::{AlphaType, ColorSpace, ImageError, Renderer, Texture, wgpu};
use libgfx_rust::IntRect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::time::{Duration, Instant};

pub const UNUSED_TEXTURE_KEEP_TIME: Duration = Duration::from_secs(5);

/// The bytes of GPU memory that the textures of image frames take, with their mip levels, above which those drawn least
/// recently go.
pub const IMAGE_TEXTURE_BUDGET_BYTES: u64 = 256 << 20;

/// Above this count, image textures are evicted to leave room for other textures in the view heap.
const IMAGE_TEXTURE_BUDGET_COUNT: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFallback {
    Missing,
    Format,
    ColorSpace,
    /// The frame has no single full-resolution texture. Its parts may hold the pixels.
    TooLarge,
    TextureCreationFailed,
    OmittedUnderPressure,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ImageKey {
    pub context_id: u64,
    pub frame_id: u64,
    pub gain_map: bool,
}

impl ImageKey {
    pub fn base(context_id: u64, frame_id: u64) -> Self {
        Self {
            context_id,
            frame_id,
            gain_map: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct ImageSlot(ImageKey);

#[derive(Clone)]
pub(super) struct ImagePart {
    pub texture: Texture,
    /// The region of the mip level that the part draws.
    pub rect: IntRect,
    /// The position of that area in the texture, after any border texels.
    pub inset: [u32; 2],
    /// The scale from the original image to the mip level that the part holds.
    pub scale: [f32; 2],
}

#[derive(Clone)]
pub(super) struct SampledImage {
    pub texture: Texture,
    pub texels_per_pixel: [f32; 2],
}

impl From<Texture> for SampledImage {
    fn from(texture: Texture) -> Self {
        Self {
            texture,
            texels_per_pixel: [1.0; 2],
        }
    }
}

struct ImageEntry {
    /// The identity of the pixels that the texture holds, or that could not go into a texture.
    pixels_id: u64,
    gain_map: FfiImageGainMap,
    texture: Result<Texture, ImageFallback>,
    /// The textures of a frame stored in parts or at a reduced level.
    parts: Vec<ImagePart>,
    packed: Option<Texture>,
    /// The color space that the texture converts from.
    color_space: ColorSpace,
    /// The value of the clock at the last draw, and the time of that draw.
    last_drawn: u64,
    drawn_at: Instant,
}

impl ImageEntry {
    fn holds_textures(&self) -> bool {
        self.texture.is_ok() || !self.parts.is_empty()
    }

    fn textures(&self) -> impl Iterator<Item = &Texture> {
        self.texture
            .as_ref()
            .ok()
            .into_iter()
            .chain(self.parts.iter().map(|part| &part.texture))
            .chain(self.packed.iter())
    }
}

counters! {
#[derive(Clone, Copy)]
pub struct ImageCounters {
    pub draws: u64,
    pub uploads: u64,
    pub updates: u64,
    pub upload_bytes: u64,
    pub uploading: Duration,
    pub evictions: u64,
    pub evicted_bytes: u64,
    pub forgotten: u64,
    pub mip_levels_made: u64,
    pub full_size_allocation_retries: u64,
    pub reduced_under_pressure: u64,
    pub released: u64,
    pub released_bytes: u64,
    pub gain_maps: [u64; GainMapOutcome::ALL.len()] => |counters, json| {
        super::gpu_composition::write_counts(
            json, "gain_maps", GainMapOutcome::ALL.map(|(_, name)| name), &counters.gain_maps,
        );
    },
}
}

#[derive(Clone, Copy)]
pub(super) enum GainMapOutcome {
    DrawnWithGain,
    NoExtendedTarget,
    HeadroomNotAboveBase,
    InvalidMetadata,
    HdrBase,
    UnsupportedAuxiliaryFormat,
    UnsupportedAuxiliaryParts,
    RepeatedDraw,
    TiledDraw,
    FilterImageInput,
    CanvasDraw,
    ClearDraw,
    ForcedDark,
    AuxiliaryPixelsMissing,
    UploadExhausted,
}

impl GainMapOutcome {
    const ALL: [(Self, &'static str); 15] = [
        (Self::DrawnWithGain, "drawn_with_gain"),
        (Self::NoExtendedTarget, "no_extended_target"),
        (Self::HeadroomNotAboveBase, "headroom_not_above_base"),
        (Self::InvalidMetadata, "invalid_metadata"),
        (Self::HdrBase, "hdr_base"),
        (Self::UnsupportedAuxiliaryFormat, "unsupported_auxiliary_format"),
        (Self::UnsupportedAuxiliaryParts, "unsupported_auxiliary_parts"),
        (Self::RepeatedDraw, "repeated_draw"),
        (Self::TiledDraw, "tiled_draw"),
        (Self::FilterImageInput, "filter_image_input"),
        (Self::CanvasDraw, "canvas_draw"),
        (Self::ClearDraw, "clear_draw"),
        (Self::ForcedDark, "forced_dark"),
        (Self::AuxiliaryPixelsMissing, "auxiliary_pixels_missing"),
        (Self::UploadExhausted, "upload_exhausted"),
    ];
}

#[derive(Default)]
pub struct ImageTextures {
    entries: HashMap<ImageKey, ImageEntry, BuildHasherDefault<FastHasher>>,
    clock: u64,
    frame_start: u64,
    drawing_frame_start: u64,
    counters: ImageCounters,
    eviction_order: Vec<(bool, u64, ImageKey)>,
    /// A frame with a gain map came in at some time. No entry has a gain map before that.
    seen_gain_map: bool,
}

impl ImageTextures {
    pub(super) fn held_pixels_id(&self, key: ImageKey) -> u64 {
        self.entries
            .get(&key)
            .filter(|entry| {
                !matches!(entry.texture, Err(ImageFallback::OmittedUnderPressure))
                    || entry.last_drawn > self.frame_start
            })
            .map_or(0, |entry| entry.pixels_id)
    }

    pub(super) fn draw_held(&mut self, key: ImageKey) -> Result<Texture, ImageFallback> {
        let Some(entry) = self.entries.get_mut(&key) else {
            return Err(ImageFallback::Missing);
        };
        self.clock += 1;
        entry.last_drawn = self.clock;
        entry.drawn_at = Instant::now();
        let texture = entry.texture.clone();
        self.counters.draws += u64::from(texture.is_ok() || !entry.parts.is_empty());
        texture
    }

    /// Puts pixels that the host lent into the texture of the frame, and answers the texture. `run_waiting_draws` runs
    /// the draws that wait in painters, which borrows the renderer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_lent(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: ImageKey,
        pixels: &FfiImageFramePixels,
        color_space: Option<ColorSpace>,
        reduced_sampler: bool,
        retire_memory: &mut dyn FnMut(),
        run_waiting_draws: &dyn Fn(),
    ) -> Result<Texture, ImageFallback> {
        let mut parts = Vec::new();
        let texture = self.fill(
            renderer,
            device,
            key,
            pixels,
            color_space.as_ref(),
            reduced_sampler,
            retire_memory,
            run_waiting_draws,
            &mut parts,
        );
        self.clock += 1;
        self.counters.draws += u64::from(texture.is_ok() || !parts.is_empty());
        self.seen_gain_map |= pixels.gain_map.auxiliary_id != 0;
        self.entries.insert(
            key,
            ImageEntry {
                pixels_id: pixels.id,
                gain_map: pixels.gain_map,
                texture: texture.clone(),
                parts,
                packed: None,
                color_space: color_space.unwrap_or_default(),
                last_drawn: self.clock,
                drawn_at: Instant::now(),
            },
        );
        texture
    }

    pub(super) fn gain_map(&self, key: ImageKey) -> Option<FfiImageGainMap> {
        if !self.seen_gain_map {
            return None;
        }
        let map = self.entries.get(&key)?.gain_map;
        (map.auxiliary_id != 0).then_some(map)
    }

    pub(super) fn count_gain_map(&mut self, outcome: GainMapOutcome) {
        self.counters.gain_maps[outcome as usize] += 1;
    }

    pub(super) fn parts(&self, key: ImageKey) -> Vec<ImagePart> {
        self.entries
            .get(&key)
            .map_or_else(Vec::new, |entry| entry.parts.clone())
    }

    /// The texture that samples the parts of a wide or tall frame as one image.
    pub(super) fn packed(
        &mut self,
        key: ImageKey,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        run_waiting_draws: &dyn Fn(),
        retire_memory: &dyn Fn(),
    ) -> Option<SampledImage> {
        let entry = self.entries.get(&key)?;
        let first = entry.parts.first()?;
        let texels_per_pixel = first.scale;
        if let Some(texture) = &entry.packed {
            return Some(SampledImage {
                texture: texture.clone(),
                texels_per_pixel,
            });
        }
        if entry.parts.len() == 1 {
            return Some(SampledImage {
                texture: first.texture.clone(),
                texels_per_pixel,
            });
        }
        let last = entry.parts.last()?;
        let horizontal = last.rect.x != 0;
        if horizontal && last.rect.y != 0 {
            return None;
        }
        let length_across = if horizontal {
            first.rect.height
        } else {
            first.rect.width
        };
        if length_across as usize * entry.parts.len() > renderer.borrow().max_texture_size() as usize {
            return None;
        }
        let packed_bytes = first.rect.width as u64 * first.rect.height as u64 * entry.parts.len() as u64 * 4;
        let parts = entry.parts.clone();
        let strips: Vec<_> = parts
            .iter()
            .map(|part| {
                let rect = compositor_renderer::IntRect::new(
                    part.inset[0] as i32,
                    part.inset[1] as i32,
                    part.rect.width,
                    part.rect.height,
                );
                (&part.texture, rect)
            })
            .collect();
        if self.make_room(packed_bytes, 1, Some(key), run_waiting_draws) {
            retire_memory();
        }
        let pack = || {
            let (packed, created) = compositor_renderer::checked_allocation(device, || {
                renderer.borrow_mut().pack_image_strips(&strips, horizontal)
            });
            packed.filter(|_| created)
        };
        let texture = pack().or_else(|| {
            run_waiting_draws();
            self.release(|candidate, _| candidate != key);
            retire_memory();
            pack()
        })?;
        self.entries.get_mut(&key)?.packed = Some(texture.clone());
        Some(SampledImage {
            texture,
            texels_per_pixel,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: ImageKey,
        pixels: &FfiImageFramePixels,
        color_space: Option<&ColorSpace>,
        reduced_sampler: bool,
        retire_memory: &mut dyn FnMut(),
        run_waiting_draws: &dyn Fn(),
        parts: &mut Vec<ImagePart>,
    ) -> Result<Texture, ImageFallback> {
        use ImageFramePixelFormat as F;
        let (alpha, red_first) = match pixels.format {
            F::Bgra8888Premultiplied => (AlphaType::Premultiplied, false),
            F::Bgra8888Unpremultiplied => (AlphaType::Unpremultiplied, false),
            // The decoders of the page write 255 into the fourth byte of opaque frames.
            F::Bgrx8888 => (AlphaType::Opaque, false),
            F::Rgba8888Premultiplied => (AlphaType::Premultiplied, true),
            F::Rgba8888Unpremultiplied => (AlphaType::Unpremultiplied, true),
            F::Rgbx8888 => (AlphaType::Opaque, true),
            F::Other => return Err(ImageFallback::Format),
        };
        let color_space = color_space.ok_or(ImageFallback::ColorSpace)?;
        let (Ok(width), Ok(height)) = (u32::try_from(pixels.size.width), u32::try_from(pixels.size.height)) else {
            return Err(ImageFallback::Missing);
        };
        if width == 0 || height == 0 || pixels.data.is_null() || pixels.stride < width as usize * 4 {
            return Err(ImageFallback::Missing);
        }
        let length = pixels
            .stride
            .checked_mul(height as usize - 1)
            .and_then(|offset| offset.checked_add(width as usize * 4))
            .filter(|length| *length <= isize::MAX as usize)
            .ok_or(ImageFallback::Missing)?;
        // SAFETY: The host lends the pixels of the frame, every row of them, until this call returns, and the copy for
        //         the GPU below is made before that.
        let lent = unsafe { ak::slice_from_raw_parts(pixels.data, length) };
        let swap;
        let (data, stride) = if red_first {
            swap = blue_first_copy(lent, pixels.stride, width as usize, height as usize)
                .ok_or(ImageFallback::OmittedUnderPressure)?;
            (&swap[..], width as usize * 4)
        } else {
            (lent, pixels.stride)
        };
        let base = ImageUpload {
            size: (width, height),
            data,
            stride,
            alpha,
            color_space,
        };
        let max_side = renderer.borrow().max_texture_size();
        let mut mip: Option<(Vec<u8>, (u32, u32))> = None;
        loop {
            let upload = mip.as_ref().map_or(base, |(data, size)| ImageUpload {
                size: *size,
                data,
                stride: size.0 as usize * 4,
                ..base
            });
            // A reduced sampler follows a failed full-size sampler. It fits in one texture.
            let needs_smaller_sampler =
                reduced_sampler && (mip.is_none() || upload.size.0.max(upload.size.1) > max_side);
            let result = if needs_smaller_sampler {
                Err(ImageFallback::TextureCreationFailed)
            } else {
                let first = self.fill_base(renderer, device, key, upload, run_waiting_draws, retire_memory, parts);
                if mip.is_none() && matches!(first, Err(ImageFallback::TextureCreationFailed)) {
                    self.counters.full_size_allocation_retries += 1;
                    run_waiting_draws();
                    self.release_cached();
                    retire_memory();
                    self.fill_base(renderer, device, key, upload, run_waiting_draws, retire_memory, parts)
                } else {
                    first
                }
            };
            if matches!(result, Err(ImageFallback::TextureCreationFailed)) {
                if upload.size == (1, 1) {
                    return Err(ImageFallback::OmittedUnderPressure);
                }
                let start = Instant::now();
                mip = Some(
                    halve_mip(upload.data, upload.size, upload.stride)
                        .map_err(|_| ImageFallback::OmittedUnderPressure)?,
                );
                self.counters.uploading += start.elapsed();
                continue;
            }
            if mip.is_none() {
                return result;
            }
            let (mip_width, mip_height) = upload.size;
            match result {
                Ok(texture) => parts.push(ImagePart {
                    texture,
                    rect: IntRect::new(0, 0, mip_width as i32, mip_height as i32),
                    inset: [0; 2],
                    scale: [1.0; 2],
                }),
                Err(ImageFallback::TooLarge) if !parts.is_empty() => {}
                Err(reason) => return Err(reason),
            }
            for part in parts {
                part.scale = [mip_width as f32 / width as f32, mip_height as f32 / height as f32];
            }
            self.counters.reduced_under_pressure += 1;
            return Err(ImageFallback::TooLarge);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_base(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: ImageKey,
        upload: ImageUpload<'_>,
        run_waiting_draws: &dyn Fn(),
        retire_memory: &mut dyn FnMut(),
        parts: &mut Vec<ImagePart>,
    ) -> Result<Texture, ImageFallback> {
        let (width, height) = upload.size;
        let max_side = renderer.borrow().max_texture_size();
        let in_parts = width > max_side || height > max_side;
        let bytes = u64::from(width) * u64::from(height) * 4;
        let start = Instant::now();
        if in_parts {
            let part_border = 1;
            self.entries.remove(&key);
            let step = max_side - 2 * part_border;
            let (columns, rows) = (width.div_ceil(step), height.div_ceil(step));
            let count = columns as usize * rows as usize;
            let bytes = u64::from(width + 2 * part_border * (columns - 1))
                * u64::from(height + 2 * part_border * (rows - 1))
                * 4;
            if self.make_room(bytes, count, None, run_waiting_draws) {
                retire_memory();
            }
            *parts = make_parts(renderer, device, (step, part_border), upload)?;
            self.counters.uploads += parts.len() as u64;
            self.counters.upload_bytes += bytes;
            self.counters.uploading += start.elapsed();
            return Err(ImageFallback::TooLarge);
        }
        let same_texture = self.entries.get(&key).and_then(|entry| {
            entry
                .texture
                .as_ref()
                .ok()
                .filter(|texture| {
                    texture.width() == width
                        && texture.height() == height
                        && texture.alpha_type() == upload.alpha
                        && &entry.color_space == upload.color_space
                })
                .cloned()
        });
        let texture = match same_texture {
            Some(texture) => {
                // The new pixels land before the next render, so the draws that read the old ones run first.
                run_waiting_draws();
                renderer
                    .borrow_mut()
                    .update_image(&texture, upload.data, upload.stride)
                    .map_err(|_| ImageFallback::Missing)?;
                self.counters.updates += 1;
                texture
            }
            None => {
                self.entries.remove(&key);
                if self.make_room(bytes, 1, None, run_waiting_draws) {
                    retire_memory();
                }
                let texture = upload.create(renderer, device)?;
                self.counters.uploads += 1;
                texture
            }
        };
        self.counters.upload_bytes += bytes;
        self.counters.uploading += start.elapsed();
        Ok(texture)
    }

    /// An image above the budget goes before other images. Smaller images drawn in the current frame stay if the
    /// new image can fit in the budget on its own. The result marks evicted images that this frame used.
    fn make_room(&mut self, bytes: u64, count: usize, keep: Option<ImageKey>, run_waiting_draws: &dyn Fn()) -> bool {
        let (mut used_count, mut used_bytes) = self.usage();
        let fits = |used_count, used_bytes| {
            used_count + count <= IMAGE_TEXTURE_BUDGET_COUNT && used_bytes + bytes <= IMAGE_TEXTURE_BUDGET_BYTES
        };
        if fits(used_count, used_bytes) {
            return false;
        }
        let new_image_exceeds_budget = bytes > IMAGE_TEXTURE_BUDGET_BYTES;
        self.eviction_order.clear();
        self.eviction_order
            .extend(self.entries.iter().filter_map(|(key, entry)| {
                if Some(*key) == keep || !entry.holds_textures() {
                    return None;
                }
                let oversized = entry.textures().map(Texture::memory_bytes).sum::<u64>() > IMAGE_TEXTURE_BUDGET_BYTES;
                (oversized || new_image_exceeds_budget || entry.last_drawn <= self.frame_start).then_some((
                    !oversized,
                    entry.last_drawn,
                    *key,
                ))
            }));
        if self.eviction_order.is_empty() {
            return false;
        }
        // The memory of a texture goes once no draw that waits holds it.
        run_waiting_draws();
        self.eviction_order
            .sort_unstable_by_key(|(fits, last_drawn, _)| (*fits, *last_drawn));
        let mut frame_used_evicted_images = false;
        for (_, _, key) in &self.eviction_order {
            let Some(entry) = self.entries.remove(key) else {
                continue;
            };
            let (freed_count, freed_bytes) = entry.textures().fold((0, 0), |(count, bytes), texture| {
                (count + 1, bytes + texture.memory_bytes())
            });
            frame_used_evicted_images |= entry.last_drawn > self.frame_start;
            used_count -= freed_count;
            used_bytes -= freed_bytes;
            self.counters.evictions += 1;
            self.counters.evicted_bytes += freed_bytes;
            if fits(used_count, used_bytes) {
                break;
            }
        }
        frame_used_evicted_images
    }

    pub fn keep_only(&mut self, context_id: u64, frame_ids: Option<&[u64]>) {
        let mut forgotten = 0;
        self.entries.retain(|key, entry| {
            let keeps = key.context_id != context_id || frame_ids.is_some_and(|ids| ids.contains(&key.frame_id));
            forgotten += u64::from(!keeps && entry.texture.is_ok());
            keeps
        });
        self.counters.forgotten += forgotten;
    }

    /// Starts a frame: the textures drawn so far can go for the budget.
    pub fn end_frame(&mut self) -> ImageCounters {
        if self.clock > self.frame_start {
            self.drawing_frame_start = self.frame_start;
        }
        self.frame_start = self.clock;
        std::mem::take(&mut self.counters)
    }

    pub fn drop_unused(&mut self, now: Instant) {
        self.release(|_, entry| now.duration_since(entry.drawn_at) >= UNUSED_TEXTURE_KEEP_TIME);
    }

    /// Drops the textures that the last frame with draws of images did not read, for a renderer that is idle.
    pub fn release_idle(&mut self) {
        let kept_from = self.drawing_frame_start;
        self.release(|_, entry| entry.last_drawn <= kept_from);
    }

    pub(super) fn release_cached(&mut self) {
        self.release(|_, _| true);
    }

    fn release(&mut self, drops: impl Fn(ImageKey, &ImageEntry) -> bool) {
        let (mut released, mut released_bytes) = (0, 0);
        self.entries.retain(|key, entry| {
            if !entry.holds_textures() || !drops(*key, entry) {
                return true;
            }
            released += 1;
            released_bytes += entry.textures().map(Texture::memory_bytes).sum::<u64>();
            false
        });
        self.counters.released += released;
        self.counters.released_bytes += released_bytes;
    }

    pub fn textures(&self) -> Vec<(ImageSlot, Texture)> {
        self.entries
            .iter()
            .filter_map(|(key, entry)| Some((ImageSlot(*key), entry.texture.as_ref().ok()?.clone())))
            .collect()
    }

    pub fn replace_texture(&mut self, slot: ImageSlot, texture: Texture) {
        if let Some(Ok(held)) = self.entries.get_mut(&slot.0).map(|entry| &mut entry.texture) {
            *held = texture;
        }
    }

    pub fn usage(&self) -> (usize, u64) {
        self.entries
            .values()
            .flat_map(ImageEntry::textures)
            .fold((0, 0), |(count, bytes), texture| {
                (count + 1, bytes + texture.memory_bytes())
            })
    }
}

#[derive(Clone, Copy)]
struct ImageUpload<'a> {
    size: (u32, u32),
    data: &'a [u8],
    stride: usize,
    alpha: AlphaType,
    color_space: &'a ColorSpace,
}

impl ImageUpload<'_> {
    fn create(self, renderer: &RefCell<Renderer>, device: &wgpu::Device) -> Result<Texture, ImageFallback> {
        let (texture, created) = compositor_renderer::checked_allocation(device, || {
            renderer.borrow_mut().create_image(
                self.size.0,
                self.size.1,
                self.alpha,
                self.color_space,
                self.data,
                self.stride,
            )
        });
        match texture {
            Ok(texture) if created => Ok(texture),
            Err(ImageError::TooLarge) => Err(ImageFallback::TooLarge),
            Err(ImageError::Invalid) => Err(ImageFallback::Missing),
            Ok(_) | Err(ImageError::TooManyTextures) => Err(ImageFallback::TextureCreationFailed),
        }
    }
}

/// The textures of the parts of a frame. A border holds the adjacent pixels across a seam.
fn make_parts(
    renderer: &RefCell<Renderer>,
    device: &wgpu::Device,
    (step, border): (u32, u32),
    upload: ImageUpload<'_>,
) -> Result<Vec<ImagePart>, ImageFallback> {
    let (width, height) = upload.size;
    let mut parts = Vec::new();
    for y in (0..height).step_by(step as usize) {
        for x in (0..width).step_by(step as usize) {
            let (part_width, part_height) = ((width - x).min(step), (height - y).min(step));
            let (left, top) = (x.saturating_sub(border), y.saturating_sub(border));
            let (right, bottom) = (
                (x + part_width + border).min(width),
                (y + part_height + border).min(height),
            );
            let first = top as usize * upload.stride + left as usize * 4;
            let texture = ImageUpload {
                size: (right - left, bottom - top),
                data: &upload.data[first..],
                ..upload
            }
            .create(renderer, device)?;
            let rect = IntRect::new(x as i32, y as i32, part_width as i32, part_height as i32);
            parts.push(ImagePart {
                texture,
                rect,
                inset: [x - left, y - top],
                scale: [1.0; 2],
            });
        }
    }
    Ok(parts)
}

pub(super) fn halve_mip(
    source: &[u8],
    (width, height): (u32, u32),
    stride: usize,
) -> Result<(Vec<u8>, (u32, u32)), ImageFallback> {
    // The taps match mipmap.wgsl. Each axis has a total weight of four.
    let weights = |side: u32| -> &[u16] {
        match side {
            1 => &[4],
            n if n.is_multiple_of(2) => &[2, 2],
            _ => &[1, 2, 1],
        }
    };
    let (wx, wy) = (weights(width), weights(height));
    let (next_width, next_height) = ((width / 2).max(1), (height / 2).max(1));
    let mut next = Vec::new();
    next.try_reserve_exact(next_width as usize * next_height as usize * 4)
        .map_err(|_| ImageFallback::TextureCreationFailed)?;
    for y in 0..next_height as usize {
        let first = 2 * y * stride;
        for x in 0..next_width as usize {
            let first = first + 8 * x;
            let mut sum = [0; 4];
            for (dy, &y_weight) in wy.iter().enumerate() {
                for (dx, &x_weight) in wx.iter().enumerate() {
                    let start = first + dy * stride + dx * 4;
                    let weight = x_weight * y_weight;
                    for (channel, &byte) in sum.iter_mut().zip(&source[start..start + 4]) {
                        *channel += u16::from(byte) * weight;
                    }
                }
            }
            next.extend_from_slice(&sum.map(|value| (f32::from(value) / 16.0).round_ties_even() as u8));
        }
    }
    Ok((next, (next_width, next_height)))
}

/// A copy of the rows of pixels with the first and the third byte of each pixel swapped, without padding.
pub(super) fn blue_first_copy(pixels: &[u8], stride: usize, width: usize, height: usize) -> Option<Vec<u8>> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(width.checked_mul(height)?.checked_mul(4)?)
        .ok()?;
    for row in 0..height {
        let start = row * stride;
        for pixel in pixels[start..start + width * 4].as_chunks::<4>().0 {
            copy.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    Some(copy)
}
