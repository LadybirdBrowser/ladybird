/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cache keeps one texture per context and video sink. Pending reads finish before the next frame overwrites the
//! texture.

use crate::backing_stores::{FfiRendererImage, RendererImage};
use crate::color_spaces::resolve_color_space;
use crate::raster_host::{FfiVideoFramePlanes, FfiVideoPlane};
use crate::surfaces::gpu_composition::counters;
use crate::surfaces::image_textures::ImagePart;
use ak::FastHasher;
use compositor_renderer::{
    ChromaSiting, ColorSpace, ImageError, ParametricCurve, Plane, Renderer, Texture, ToneMap, TransferFunction,
    VideoFrame, VideoPlanes, YuvMatrix, wgpu,
};
use libgfx_rust::{IntRect, IntSize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFallback {
    Surface,
    Format,
    ColorSpace,
    TooLarge,
    TextureCreationFailed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VideoUse {
    Page,
    PageReduced(u32),
    Canvas,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct VideoKey {
    pub context_id: u64,
    pub sink: u64,
}

#[derive(Clone)]
struct VideoEntry {
    /// The identity of the frame that the texture holds, or that could not go into a texture.
    frame_id: u64,
    source_size: IntSize,
    texture: Result<Texture, VideoFallback>,
    parts: Option<Rc<[ImagePart]>>,
    /// The color space of the texels, which draws convert to sRGB: that of the frame, or sRGB after a tone map.
    color_space: ColorSpace,
    used: Instant,
}

counters! {
#[derive(Clone, Copy)]
pub struct VideoCounters {
    pub draws: u64,
    pub frames: u64,
    pub new_textures: u64,
    pub tiled_frames: u64,
    pub reduced_under_pressure: u64,
    pub color_spaces_defaulted: u64,
    pub surface_frames: u64,
    pub plane_bytes: u64,
    pub converting: Duration,
    /// Draws of a frame that another key held already, which converted nothing.
    pub shared_frames: u64,
}
}

#[derive(Default)]
pub struct VideoTextures {
    entries: HashMap<VideoKey, VideoEntry, BuildHasherDefault<FastHasher>>,
    counters: VideoCounters,
}

impl VideoTextures {
    /// The identity of the frame that the cache holds for the sink, or 0.
    pub fn held_frame_id(&self, context_id: u64, sink: u64) -> u64 {
        self.entries
            .get(&VideoKey { context_id, sink })
            .map_or(0, |entry| entry.frame_id)
    }

    pub fn draw_held(&mut self, context_id: u64, sink: u64) -> Option<Result<Texture, VideoFallback>> {
        let entry = self.entries.get_mut(&VideoKey { context_id, sink })?;
        entry.used = Instant::now();
        let texture = entry.texture.clone();
        self.counters.draws += u64::from(texture.is_ok() || entry.parts.is_some());
        Some(texture)
    }

    pub(super) fn parts(&self, context_id: u64, sink: u64) -> Vec<ImagePart> {
        self.entries
            .get(&VideoKey { context_id, sink })
            .and_then(|entry| entry.parts.as_deref())
            .map_or_else(Vec::new, <[ImagePart]>::to_vec)
    }

    pub(super) fn color_space_of_entry(&self, context_id: u64, sink: u64) -> Option<ColorSpace> {
        self.entries
            .get(&VideoKey { context_id, sink })
            .map(|entry| entry.color_space.clone())
    }

    pub(super) fn sampling_of(&self, texture: &Texture) -> Option<(ColorSpace, IntSize)> {
        self.entries.values().find_map(|entry| match &entry.texture {
            Ok(held) if held.wgpu_texture() == texture.wgpu_texture() => {
                Some((entry.color_space.clone(), entry.source_size))
            }
            _ => None,
        })
    }

    pub fn drop_unused(&mut self, drops: impl Fn(u64) -> bool, unused_for: Duration) {
        let now = Instant::now();
        self.entries
            .retain(|key, entry| !drops(key.context_id) || now.duration_since(entry.used) < unused_for);
    }

    pub(super) fn draw_lent(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: VideoKey,
        frame: &FfiVideoFramePlanes,
        usage: VideoUse,
        run_waiting_draws: &dyn Fn(),
    ) -> Result<Texture, VideoFallback> {
        // SAFETY: The host hands the textures over the planes of a surface over with the frame.
        let surface_planes = unsafe { adopt_surface_planes(frame) };
        if matches!(usage, VideoUse::PageReduced(_)) && !frame.in_memory {
            return Err(VideoFallback::TextureCreationFailed);
        }
        let canvas = usage == VideoUse::Canvas;
        let shared = self.entries.iter_mut().find_map(|(other, entry)| {
            (other.sink == key.sink && *other != key && entry.frame_id == frame.frame_id)
                .then_some(entry)
                .and_then(|entry| {
                    entry.used = Instant::now();
                    if !frame.in_memory && !canvas && entry.parts.is_some() {
                        return Some((Err(VideoFallback::TooLarge), Some(entry.clone())));
                    }
                    entry
                        .texture
                        .as_ref()
                        .ok()
                        .filter(|texture| {
                            canvas
                                || (texture.width() == frame.size.width as u32
                                    && texture.height() == frame.size.height as u32)
                        })
                        .map(|texture| (Ok(texture.clone()), None))
                })
        });
        if let Some((result, entry)) = shared {
            if let Some(entry) = entry {
                self.entries.insert(key, entry);
            }
            self.counters.draws += 1;
            self.counters.shared_frames += 1;
            return result;
        }
        let color_space = resolve_color_space(&frame.color_space, false).or_else(|| {
            if canvas {
                return None;
            }
            self.counters.color_spaces_defaulted += 1;
            Some(ColorSpace::Srgb)
        });
        let color = color_space.map(|color_space| video_color(color_space, frame.peak_luminance));
        let mut parts = Vec::new();
        let texture = match &color {
            Some(color) => self.fill(
                renderer,
                device,
                key,
                frame,
                surface_planes,
                color,
                usage,
                run_waiting_draws,
                &mut parts,
            ),
            None => Err(VideoFallback::ColorSpace),
        };
        self.counters.draws += u64::from(texture.is_ok() || !parts.is_empty());
        self.entries.insert(
            key,
            VideoEntry {
                frame_id: frame.frame_id,
                source_size: frame.size,
                texture: texture.clone(),
                parts: (!parts.is_empty()).then(|| parts.into()),
                color_space: match color {
                    Some((color_space, None)) => color_space,
                    _ => ColorSpace::Srgb,
                },
                used: Instant::now(),
            },
        );
        texture
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: VideoKey,
        frame: &FfiVideoFramePlanes,
        surface_planes: Option<[RendererImage; 2]>,
        color: &(ColorSpace, Option<ToneMap>),
        usage: VideoUse,
        run_waiting_draws: &dyn Fn(),
        parts: &mut Vec<ImagePart>,
    ) -> Result<Texture, VideoFallback> {
        let surface_planes = surface_planes.filter(|_| !frame.in_memory);
        if !frame.in_memory && surface_planes.is_none() {
            return Err(VideoFallback::Surface);
        }
        let (Ok(width), Ok(height)) = (u32::try_from(frame.size.width), u32::try_from(frame.size.height)) else {
            return Err(VideoFallback::Format);
        };
        if !frame.rgba.data.is_null() {
            if width == 0
                || height == 0
                || frame.rgba.size > isize::MAX as usize
                || frame.rgba.stride < width as usize * 4
                || frame.rgba.size / frame.rgba.stride < height as usize
            {
                return Err(VideoFallback::Format);
            }
            // SAFETY: The host keeps the bitmap alive during this call. The complete rows fit as checked above.
            let bytes = unsafe { ak::slice_from_raw_parts(frame.rgba.data, frame.rgba.size) };
            let pixels =
                super::image_textures::blue_first_copy(bytes, frame.rgba.stride, width as usize, height as usize)
                    .ok_or(VideoFallback::TextureCreationFailed)?;
            run_waiting_draws();
            return renderer
                .borrow_mut()
                .create_image(
                    width,
                    height,
                    compositor_renderer::AlphaType::Premultiplied,
                    &color.0,
                    &pixels,
                    width as usize * 4,
                )
                .map_err(|error| match error {
                    ImageError::TooLarge => VideoFallback::TooLarge,
                    ImageError::Invalid => VideoFallback::Format,
                    ImageError::TooManyTextures => VideoFallback::TextureCreationFailed,
                });
        }
        if width == 0
            || height == 0
            || (frame.in_memory
                && frame
                    .planes
                    .iter()
                    .any(|plane| plane.data.is_null() || plane.size > isize::MAX as usize))
        {
            return Err(VideoFallback::Format);
        }
        let (color_space, tone_map) = color;
        let start = Instant::now();
        // SAFETY: The host lends the planes, with their sizes, until this call returns, and the copies for the GPU
        //         below are made before that.
        let plane = |plane: &FfiVideoPlane| Plane {
            data: unsafe { ak::slice_from_raw_parts(plane.data, plane.size) },
            stride: plane.stride,
        };
        let max_side = renderer.borrow().max_texture_size();
        let canvas = usage == VideoUse::Canvas;
        let (surface_textures, acquire) = match surface_planes {
            Some(images) => {
                if canvas && width.max(height) > max_side {
                    return Err(VideoFallback::TooLarge);
                }
                let textures = wrap_surface_planes(device, images, frame, width, height)?;
                let acquire = acquire_surface_planes(device, &textures)?;
                (Some(textures), acquire)
            }
            None => (None, None),
        };
        let mut target = [width, height];
        let reduced;
        let planes = match &surface_textures {
            Some([y, uv]) => VideoPlanes::BiplanarTextures { y, uv },
            None if matches!(usage, VideoUse::PageReduced(_))
                || (usage == VideoUse::Canvas && width.max(height) > max_side) =>
            {
                if let VideoUse::PageReduced(level) = usage {
                    target = target.map(|side| side.div_ceil(1 << level));
                } else {
                    target = target.map(|mut side| {
                        while side > max_side {
                            side = side.div_ceil(2);
                        }
                        side
                    });
                }
                let [y, u, v] = frame.planes.each_ref().map(plane);
                let chroma = |[width, height]: [u32; 2]| {
                    [
                        width.div_ceil(1 << u32::from(frame.subsampling_x)),
                        height.div_ceil(1 << u32::from(frame.subsampling_y)),
                    ]
                };
                let bytes = if frame.bit_depth > 8 { 2 } else { 1 };
                reduced = [
                    reduce_plane(y, [width, height], target, bytes)?,
                    reduce_plane(u, chroma([width, height]), chroma(target), bytes)?,
                    reduce_plane(v, chroma([width, height]), chroma(target), bytes)?,
                ];
                VideoPlanes::Planar {
                    y: Plane {
                        data: &reduced[0],
                        stride: target[0] as usize * bytes,
                    },
                    u: Plane {
                        data: &reduced[1],
                        stride: chroma(target)[0] as usize * bytes,
                    },
                    v: Plane {
                        data: &reduced[2],
                        stride: chroma(target)[0] as usize * bytes,
                    },
                }
            }
            None => VideoPlanes::Planar {
                y: plane(&frame.planes[0]),
                u: plane(&frame.planes[1]),
                v: plane(&frame.planes[2]),
            },
        };
        let [width, height] = target;
        let video_frame = VideoFrame {
            width,
            height,
            bit_depth: u32::from(frame.bit_depth),
            subsampling_x: frame.subsampling_x,
            subsampling_y: frame.subsampling_y,
            // The host does not tell where the chroma samples lie, so they lie where H.264 and H.265 put them when a stream does not say.
            chroma_siting: ChromaSiting::VIDEO,
            planes,
            matrix: matrix_of(frame.matrix_coefficients),
            full_range: frame.full_range,
            color_space,
            tone_map: *tone_map,
        };
        let held = self
            .entries
            .get(&key)
            .and_then(|entry| entry.texture.as_ref().ok())
            .filter(|texture| texture.width() == width && texture.height() == height)
            .cloned();
        // The new frame lands before the next render, so the draws that read the frame before run first.
        run_waiting_draws();
        let reduced_under_pressure = u64::from(matches!(usage, VideoUse::PageReduced(_)));
        if width.max(height) > max_side && usage != VideoUse::Canvas {
            *parts = self.fill_parts(renderer, device, key, video_frame, max_side, acquire)?;
            self.counters.tiled_frames += 1;
            self.counters.reduced_under_pressure += reduced_under_pressure;
            self.counters.frames += 1;
            self.counters.surface_frames += u64::from(surface_textures.is_some());
            self.counters.converting += start.elapsed();
            return Err(VideoFallback::TooLarge);
        }
        // A conversion from the planes of a surface goes into the next submission, after the command buffer that
        // acquires them.
        let mut acquire = acquire;
        let mut acquire_before_conversion = |renderer: &mut Renderer| {
            if let Some(acquire) = acquire.take() {
                renderer.put_first(acquire);
            }
        };
        let updated = held.filter(|texture| {
            let mut renderer = renderer.borrow_mut();
            let updated = renderer.update_video_frame(texture, &video_frame).is_ok();
            if updated {
                acquire_before_conversion(&mut renderer);
            }
            updated
        });
        let texture = match updated {
            Some(texture) => texture,
            None => {
                self.entries.remove(&key);
                let texture = create_frame_texture(renderer, device, &video_frame, [0; 2], [width, height], false)?;
                acquire_before_conversion(&mut renderer.borrow_mut());
                self.counters.new_textures += 1;
                texture
            }
        };
        // wgpu lets go of the textures over the planes once the GPU is done with them.
        drop(surface_textures);
        self.counters.frames += 1;
        self.counters.reduced_under_pressure += reduced_under_pressure;
        if !frame.in_memory {
            self.counters.surface_frames += 1;
            self.counters.converting += start.elapsed();
            return Ok(texture);
        }
        let sample = if frame.bit_depth > 8 { 2 } else { 1 };
        let chroma = |size: u32, subsampled: bool| (u64::from(size) + u64::from(subsampled)) >> u64::from(subsampled);
        let chroma_samples = chroma(width, frame.subsampling_x) * chroma(height, frame.subsampling_y);
        self.counters.plane_bytes += (u64::from(width) * u64::from(height) + 2 * chroma_samples) * sample;
        self.counters.converting += start.elapsed();
        Ok(texture)
    }

    fn fill_parts(
        &mut self,
        renderer: &RefCell<Renderer>,
        device: &wgpu::Device,
        key: VideoKey,
        video: VideoFrame<'_>,
        max_side: u32,
        acquire: Option<wgpu::CommandBuffer>,
    ) -> Result<Vec<ImagePart>, VideoFallback> {
        if !video.has_valid_planes() {
            return Err(VideoFallback::Format);
        }

        // The input origin is on the chroma grid. Its border lets both the conversion and the image draw sample past the core.
        let border = 4;
        let step = max_side.saturating_sub(2 * border) & !1;
        if step == 0 {
            return Err(VideoFallback::TextureCreationFailed);
        }

        let imported = matches!(video.planes, VideoPlanes::BiplanarTextures { .. });
        let color_space = if video.tone_map.is_some() {
            &ColorSpace::Srgb
        } else {
            video.color_space
        };
        let old = self
            .entries
            .remove(&key)
            .filter(|entry| &entry.color_space == color_space)
            .and_then(|entry| entry.parts)
            .filter(|parts| Rc::strong_count(parts) == 1);
        let old = old.as_deref().unwrap_or_default();
        let mut parts = Vec::new();
        let bytes = if video.bit_depth > 8 { 2 } else { 1 };
        for top in (0..video.height).step_by(step as usize) {
            for left in (0..video.width).step_by(step as usize) {
                let (x, y0) = (left.saturating_sub(border), top.saturating_sub(border));
                let right = (left + step).min(video.width);
                let bottom = (top + step).min(video.height);
                let width = (right + border).min(video.width) - x;
                let height = (bottom + border).min(video.height) - y0;
                let slice =
                    |plane: Plane<'_>, x: u32, y: u32| -> usize { y as usize * plane.stride + x as usize * bytes };
                let (part, origin, plane_bytes) = if let VideoPlanes::Planar { y, u, v } = video.planes {
                    let xy = (
                        x >> u32::from(video.subsampling_x),
                        y0 >> u32::from(video.subsampling_y),
                    );
                    let planes = VideoPlanes::Planar {
                        y: Plane {
                            data: &y.data[slice(y, x, y0)..],
                            stride: y.stride,
                        },
                        u: Plane {
                            data: &u.data[slice(u, xy.0, xy.1)..],
                            stride: u.stride,
                        },
                        v: Plane {
                            data: &v.data[slice(v, xy.0, xy.1)..],
                            stride: v.stride,
                        },
                    };
                    let chroma =
                        |n: u32, subsampled: bool| (u64::from(n) + u64::from(subsampled)) >> u64::from(subsampled);
                    let plane_bytes = (u64::from(width) * u64::from(height)
                        + 2 * chroma(width, video.subsampling_x) * chroma(height, video.subsampling_y))
                        * bytes as u64;
                    (
                        VideoFrame {
                            width,
                            height,
                            planes,
                            ..video
                        },
                        [0; 2],
                        plane_bytes,
                    )
                } else {
                    (video, [x, y0], 0)
                };
                let rect = IntRect::new(left as i32, top as i32, (right - left) as i32, (bottom - top) as i32);
                let updated = old.get(parts.len()).filter(|old| {
                    old.rect == rect
                        && if imported {
                            (old.texture.width(), old.texture.height()) == (width, height)
                        } else {
                            renderer
                                .borrow_mut()
                                .update_video_frame_region(&old.texture, &part, origin, [width, height])
                                .is_ok()
                        }
                });
                let texture = match updated {
                    Some(old) => old.texture.clone(),
                    None => {
                        let texture = create_frame_texture(renderer, device, &part, origin, [width, height], imported)?;
                        self.counters.new_textures += 1;
                        texture
                    }
                };
                self.counters.plane_bytes += plane_bytes;
                parts.push(ImagePart {
                    texture,
                    rect,
                    inset: [left - x, top - y0],
                    scale: [1.0; 2],
                });
            }
        }
        if imported {
            // Every output texture exists before the renderer acquires the input planes.
            let mut renderer = renderer.borrow_mut();
            if let Some(acquire) = acquire {
                renderer.put_first(acquire);
            }
            for part in &parts {
                let origin = [part.rect.x as u32 - part.inset[0], part.rect.y as u32 - part.inset[1]];
                let size = [part.texture.width(), part.texture.height()];
                renderer
                    .update_video_frame_region(&part.texture, &video, origin, size)
                    .map_err(|_| VideoFallback::Format)?;
            }
        }
        Ok(parts)
    }

    pub fn keep_only(&mut self, context_id: u64, sinks: Option<&[u64]>) {
        self.entries
            .retain(|key, _| key.context_id != context_id || sinks.is_some_and(|sinks| sinks.contains(&key.sink)));
    }

    pub fn end_frame(&mut self) -> VideoCounters {
        std::mem::take(&mut self.counters)
    }

    pub fn usage(&self) -> (usize, u64) {
        let mut shared_parts = HashSet::new();
        self.entries
            .values()
            .flat_map(|entry| {
                let parts = entry
                    .parts
                    .as_ref()
                    .filter(|parts| Rc::strong_count(parts) == 1 || shared_parts.insert(Rc::as_ptr(parts)));
                entry.texture.as_ref().ok().into_iter().chain(
                    parts
                        .into_iter()
                        .flat_map(|parts| parts.iter().map(|part| &part.texture)),
                )
            })
            .fold((0, 0), |(count, bytes), texture| {
                (count + 1, bytes + texture.memory_bytes())
            })
    }
}

fn create_frame_texture(
    renderer: &RefCell<Renderer>,
    device: &wgpu::Device,
    frame: &VideoFrame<'_>,
    origin: [u32; 2],
    size: [u32; 2],
    allocate_only: bool,
) -> Result<Texture, VideoFallback> {
    let (texture, allocated) = compositor_renderer::checked_allocation(device, || {
        if allocate_only {
            renderer.borrow().allocate_video_frame_region(frame, origin, size)
        } else {
            renderer.borrow_mut().create_video_frame_region(frame, origin, size)
        }
    });
    match texture {
        Ok(texture) if allocated => Ok(texture),
        Err(ImageError::TooLarge) => Err(VideoFallback::TooLarge),
        Err(ImageError::Invalid) => Err(VideoFallback::Format),
        Ok(_) | Err(ImageError::TooManyTextures) => Err(VideoFallback::TextureCreationFailed),
    }
}

/// # Safety
/// The images of the frame must be handed over with their release functions, or null.
unsafe fn adopt_surface_planes(frame: &FfiVideoFramePlanes) -> Option<[RendererImage; 2]> {
    let [y, uv] = frame.surface_planes.each_ref().map(|image| {
        let image = FfiRendererImage {
            image: image.image,
            owner: image.owner,
            release: image.release,
        };
        // SAFETY: As the caller says.
        unsafe { RendererImage::adopt(image) }
    });
    Some([y?, uv?])
}

/// Wraps the textures that the host made over the plane of Y and the plane of U and V of a surface, as the renderer
/// takes them: a byte of a sample in each channel.
#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "android"
))]
fn wrap_surface_planes(
    device: &wgpu::Device,
    [y, uv]: [RendererImage; 2],
    frame: &FfiVideoFramePlanes,
    width: u32,
    height: u32,
) -> Result<[wgpu::Texture; 2], VideoFallback> {
    use crate::surfaces::shared_texture::wrap_video_plane;
    let (luma_format, chroma_format) = if frame.bit_depth > 8 {
        (wgpu::TextureFormat::Rg8Unorm, wgpu::TextureFormat::Rgba8Unorm)
    } else {
        (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
    };
    let chroma = |size: u32, subsampled: bool| (size + u32::from(subsampled)) >> u32::from(subsampled);
    let failed = |_| VideoFallback::Surface;
    Ok([
        wrap_video_plane(device, y, luma_format, width, height).map_err(failed)?,
        wrap_video_plane(
            device,
            uv,
            chroma_format,
            chroma(width, frame.subsampling_x),
            chroma(height, frame.subsampling_y),
        )
        .map_err(failed)?,
    ])
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "android"
)))]
fn wrap_surface_planes(
    _: &wgpu::Device,
    _: [RendererImage; 2],
    _: &FfiVideoFramePlanes,
    _: u32,
    _: u32,
) -> Result<[wgpu::Texture; 2], VideoFallback> {
    Err(VideoFallback::Surface)
}

/// With Vulkan, the command buffer that acquires the textures over the planes of a surface from the decoder, which must
/// go before the conversion in submission order.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
fn acquire_surface_planes(
    device: &wgpu::Device,
    textures: &[wgpu::Texture; 2],
) -> Result<Option<wgpu::CommandBuffer>, VideoFallback> {
    crate::surfaces::shared_texture::acquire_video_planes(device, textures)
        .map(Some)
        .ok_or(VideoFallback::Surface)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "android")))]
#[allow(clippy::unnecessary_wraps)]
fn acquire_surface_planes(
    _: &wgpu::Device,
    _: &[wgpu::Texture; 2],
) -> Result<Option<wgpu::CommandBuffer>, VideoFallback> {
    Ok(None)
}

fn reduce_plane(
    plane: Plane<'_>,
    [source_width, source_height]: [u32; 2],
    [width, height]: [u32; 2],
    bytes: usize,
) -> Result<Vec<u8>, VideoFallback> {
    let row_bytes = source_width as usize * bytes;
    if source_height == 0 || source_width == 0 || plane.stride < row_bytes {
        return Err(VideoFallback::Format);
    }
    let length = plane
        .stride
        .checked_mul(source_height as usize - 1)
        .and_then(|length| length.checked_add(row_bytes))
        .ok_or(VideoFallback::Format)?;
    if plane.data.len() < length {
        return Err(VideoFallback::Format);
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(width as usize * height as usize * bytes)
        .map_err(|_| VideoFallback::TextureCreationFailed)?;
    let edge =
        |index: u32, source: u32, target: u32| (u64::from(index) * u64::from(source) / u64::from(target)) as usize;
    for y in 0..height {
        let y0 = edge(y, source_height, height);
        let y1 = edge(y + 1, source_height, height);
        for x in 0..width {
            let x0 = edge(x, source_width, width);
            let x1 = edge(x + 1, source_width, width);
            let mut sum = 0u64;
            for row in y0..y1 {
                let offset = row * plane.stride;
                let values = &plane.data[offset + x0 * bytes..offset + x1 * bytes];
                sum += if bytes == 1 {
                    values.iter().map(|value| u64::from(*value)).sum::<u64>()
                } else {
                    values
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|value| u64::from(u16::from_le_bytes(*value)))
                        .sum::<u64>()
                };
            }
            let count = ((x1 - x0) * (y1 - y0)) as u64;
            let value = (sum + count / 2) / count;
            result.extend_from_slice(&value.to_le_bytes()[..bytes]);
        }
    }
    Ok(result)
}

/// The matrix of the MatrixCoefficients of ITU-T H.273, as the player takes it: BT.709 for one that it does not know.
fn matrix_of(code: u8) -> YuvMatrix {
    let (kr, kb) = match code {
        0 => return YuvMatrix::Identity,
        4 => (0.30, 0.11),
        5 | 6 => (0.299, 0.114),
        7 => (0.212, 0.087),
        9 | 10 => (0.2627, 0.0593),
        _ => (0.2126, 0.0722),
    };
    YuvMatrix::Coefficients { kr, kb }
}

fn video_color(mut color_space: ColorSpace, peak_luminance: f32) -> (ColorSpace, Option<ToneMap>) {
    // The light of the brightest pixel of the content, which the player takes as 1000 cd/m² where the frame does not tell it.
    let peak = if peak_luminance > 0.0 { peak_luminance } else { 1000.0 };
    let tone_map = match &mut color_space {
        ColorSpace::Rgb {
            transfer: TransferFunction::Pq { white },
            ..
        } => {
            // The player puts SDR white at 100 cd/m².
            const WHITE: f32 = 100.0;
            *white = WHITE;
            Some(ToneMap {
                headroom: ak::math::log2(peak / WHITE),
                encoding: ParametricCurve::gamma(2.4),
            })
        }
        ColorSpace::Rgb {
            transfer: TransferFunction::Hlg { white, .. },
            ..
        } => Some(ToneMap {
            headroom: ak::math::log2(peak / *white),
            encoding: ParametricCurve::SRGB,
        }),
        _ => None,
    };
    (color_space, tone_map)
}
