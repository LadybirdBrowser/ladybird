/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The renderer makes mip levels the first time that a draw reads them after the texels change. The levels below the base live in a second texture.

use crate::draw::AlphaType;
use crate::frame;
use crate::gpu;
use crate::image::mip_level_count;
use crate::pipelines::{Key, Pipelines};
use crate::renderer::LiveTexture;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

/// What the clones of a texture share beyond the texture itself.
#[derive(Debug)]
pub(crate) struct TextureState {
    pub(crate) alpha: AlphaType,
    // The logical length along x, or its negative along y, where consecutive strips are packed along the other axis.
    pub(crate) tiled_length: i32,
    /// The data of the conversion of the texels to sRGB, see source_color.rs, or None for texels in sRGB.
    pub(crate) conversion: Option<Box<[[f32; 4]]>>,
    /// Grows each time the texels change, so that mip levels made before are made again.
    version: AtomicU64,
    mips: Mutex<Mips>,
    /// The bind group that fills and quads use to read a page of an atlas.
    pub(crate) texel_bind_group: OnceLock<wgpu::BindGroup>,
    live: Arc<LiveTexture>,
}

#[derive(Debug)]
struct Mips {
    levels: Option<MipLevels>,
    /// The bind group of image draws: the base level, then the levels below it that are made, or the base level
    /// again.
    bind_group: Option<wgpu::BindGroup>,
}

#[derive(Debug)]
struct MipLevels {
    id: u64,
    texture: wgpu::Texture,
    version: u64,
    made: u32,
}

pub(crate) struct MipJob {
    base: wgpu::Texture,
    levels: wgpu::Texture,
    range: std::ops::Range<u32>,
}

impl TextureState {
    pub(crate) fn allocation_info(&self) -> Option<(u64, &'static str)> {
        self.live.allocation
    }

    pub(crate) fn allocation(&self) -> Weak<LiveTexture> {
        Arc::downgrade(&self.live)
    }

    pub(crate) fn new(live: Arc<LiveTexture>) -> Self {
        Self {
            alpha: AlphaType::Premultiplied,
            tiled_length: 0,
            conversion: None,
            version: AtomicU64::new(0),
            mips: Mutex::new(Mips {
                levels: None,
                bind_group: None,
            }),
            texel_bind_group: OnceLock::new(),
            live,
        }
    }

    /// A state with another alpha type and conversion, for a texture that no draw read yet.
    pub(crate) fn with_source(&self, alpha: AlphaType, conversion: Option<Box<[[f32; 4]]>>) -> Self {
        let bind_group = self
            .mips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .bind_group
            .clone();
        Self {
            alpha,
            tiled_length: self.tiled_length,
            conversion,
            mips: Mutex::new(Mips {
                levels: None,
                bind_group,
            }),
            ..Self::new(self.live.clone())
        }
    }

    pub(crate) fn texels_change(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn mip_allocation_id(&self) -> Option<u64> {
        self.mips
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .levels
            .as_ref()
            .map(|levels| levels.id)
    }

    pub(crate) fn release_mip_levels(&self) {
        let mut mips = self.mips.lock().unwrap_or_else(PoisonError::into_inner);
        if mips.levels.take().is_some() {
            mips.bind_group = None;
        }
    }

    pub(crate) fn mip_bytes(&self) -> u64 {
        let mips = self.mips.lock().unwrap_or_else(PoisonError::into_inner);
        mips.levels.as_ref().map_or(0, |levels| texture_bytes(&levels.texture))
    }
}

pub(crate) struct MipGenerator {
    pub(crate) layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl MipGenerator {
    pub(crate) fn new(device: &wgpu::Device, sampler: &wgpu::Sampler) -> Self {
        let layout = gpu::bind_group_layout(
            device,
            "compositor_renderer mip level",
            &[
                gpu::texture_entry(0, true),
                gpu::sampler_entry(1, wgpu::SamplerBindingType::Filtering),
            ],
        );
        Self {
            layout,
            sampler: sampler.clone(),
        }
    }

    pub(crate) fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &Pipelines,
        jobs: &[MipJob],
    ) -> u32 {
        let mut made = 0;
        for job in jobs {
            let Some(pipeline) = pipelines.get_for_format(Key::MipLevels, job.levels.format()) else {
                continue;
            };
            for level in job.range.clone() {
                let above = match level {
                    0 => job.base.create_view(&wgpu::TextureViewDescriptor::default()),
                    _ => level_view(&job.levels, level - 1),
                };
                let label = "compositor_renderer mip level";
                let bind_group = gpu::texture_bind_group(device, label, &self.layout, &above, Some(&self.sampler));
                let target = level_view(&job.levels, level);
                let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
                let mut pass = frame::begin_render_pass(encoder, label, &target, clear, false);
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
                made += 1;
            }
        }
        made
    }
}

pub(crate) fn prepare_pipelines(device: &wgpu::Device, pipelines: &mut Pipelines, jobs: &[MipJob]) -> u32 {
    let mut made = 0;
    let mut previous = None;
    for job in jobs {
        let format = job.levels.format();
        if previous != Some(format) {
            made += u32::from(pipelines.make_for_format(device, Key::MipLevels, format));
            previous = Some(format);
        }
    }
    made
}

#[derive(Clone)]
pub(crate) struct ImageBindings {
    pub(crate) layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 4],
}

impl ImageBindings {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let layout = gpu::bind_group_layout(
            device,
            "compositor_renderer image",
            &[
                gpu::texture_entry(0, true),
                gpu::texture_entry(1, true),
                gpu::sampler_entry(2, wgpu::SamplerBindingType::Filtering),
                gpu::sampler_entry(3, wgpu::SamplerBindingType::Filtering),
                gpu::sampler_entry(4, wgpu::SamplerBindingType::Filtering),
                gpu::sampler_entry(5, wgpu::SamplerBindingType::Filtering),
            ],
        );
        use wgpu::AddressMode::{ClampToEdge, Repeat};
        let samplers = [
            (ClampToEdge, ClampToEdge),
            (Repeat, ClampToEdge),
            (ClampToEdge, Repeat),
            (Repeat, Repeat),
        ]
        .map(|(address_mode_u, address_mode_v)| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("compositor_renderer image"),
                address_mode_u,
                address_mode_v,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        });
        Self { layout, samplers }
    }

    /// The bind group of image draws, with mip levels down to `deepest`. The draw list makes any levels it needs.
    pub(crate) fn for_texture(
        &self,
        device: &wgpu::Device,
        texture: &wgpu::Texture,
        state: &TextureState,
        deepest: u32,
        jobs: &mut Vec<MipJob>,
    ) -> wgpu::BindGroup {
        let mut mips = state.mips.lock().unwrap_or_else(PoisonError::into_inner);
        let needed = deepest.min(mip_level_count(texture.width(), texture.height()));
        let version = state.version.load(Ordering::Relaxed);
        let up_to_date = |levels: &MipLevels| levels.version == version && levels.made >= needed;
        if needed == 0 || mips.levels.as_ref().is_some_and(up_to_date) {
            return mips
                .bind_group
                .get_or_insert_with(|| {
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    self.bind_group(device, texture, &view)
                })
                .clone();
        }
        let (levels, first, id) = match mips.levels.take() {
            Some(levels) if levels.version == version => (levels.texture, levels.made, levels.id),
            Some(levels) => (levels.texture, 0, levels.id),
            None => {
                let (levels, id) = create_levels(device, texture);
                (levels, 0, id)
            }
        };
        jobs.push(MipJob {
            base: texture.clone(),
            levels: levels.clone(),
            range: first..needed,
        });
        let view = levels.create_view(&wgpu::TextureViewDescriptor {
            mip_level_count: Some(needed),
            ..Default::default()
        });
        let bind_group = self.bind_group(device, texture, &view);
        mips.bind_group = Some(bind_group.clone());
        mips.levels = Some(MipLevels {
            id,
            texture: levels,
            version,
            made: needed,
        });
        bind_group
    }

    pub(crate) fn bind_group(
        &self,
        device: &wgpu::Device,
        texture: &wgpu::Texture,
        levels: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let base = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group_from_views(device, &base, levels)
    }

    pub(crate) fn bind_group_from_views(
        &self,
        device: &wgpu::Device,
        base: &wgpu::TextureView,
        levels: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let resources = [
            (0, wgpu::BindingResource::TextureView(base)),
            (1, wgpu::BindingResource::TextureView(levels)),
            (2, wgpu::BindingResource::Sampler(&self.samplers[0])),
            (3, wgpu::BindingResource::Sampler(&self.samplers[1])),
            (4, wgpu::BindingResource::Sampler(&self.samplers[2])),
            (5, wgpu::BindingResource::Sampler(&self.samplers[3])),
        ];
        gpu::bind_group(device, "compositor_renderer image", &self.layout, &resources)
    }
}

/// A texture for the levels below the base level of `texture`. Its base level is level 1 of the texture.
fn create_levels(device: &wgpu::Device, texture: &wgpu::Texture) -> (wgpu::Texture, u64) {
    let (width, height) = (texture.width(), texture.height());
    let (label, id) = gpu::texture_allocation_name("compositor_renderer mip levels");
    let levels = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&label),
        size: wgpu::Extent3d {
            width: (width / 2).max(1),
            height: (height / 2).max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_level_count(width, height),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: texture.format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    (levels, id)
}

fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

pub(crate) fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let texel = u64::from(texture.format().block_copy_size(None).unwrap_or(4));
    (0..texture.mip_level_count())
        .map(|level| {
            let width = u64::from((texture.width() >> level).max(1));
            let height = u64::from((texture.height() >> level).max(1));
            width * height * texel
        })
        .sum()
}
