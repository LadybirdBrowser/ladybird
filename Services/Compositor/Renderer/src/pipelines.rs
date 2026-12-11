/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::blend::{Program, RareKey, SourceOverAlpha};
use crate::gpu;
use crate::instance::{Instance, QuadInstance};
use crate::renderer::{MaskQuads, Pipeline, TEXTURE_FORMAT};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// The second bool tells if it is the variant of fills for batches with rings, see primitives.wgsl.
    Draw(Pipeline, bool, bool),
    MaskQuads(MaskQuads),
    Rare(RareKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Module {
    Primitives,
    Quads,
    /// Fills and quads of the pipelines of LCD masks, see lcd.wgsl. Only a device with dual-source blending makes them.
    LcdFills,
    LcdQuads,
    /// The entry points of the draws that read the destination, see blend.rs. The pipelines that the renderer makes at
    /// start leave them out, so that they cost nothing at start. The modules of patterns hold all their entry points.
    PrimitivesDestination,
    QuadsDestination,
}

const MODULES: usize = Module::QuadsDestination as usize + 1;

/// The shader modules, by `Module`, then the same modules with dual-source blending, see `Module::source()`. The first
/// thread that needs a module makes it.
type Modules = [OnceLock<wgpu::ShaderModule>; 2 * MODULES];

const DESTINATION: &str = include_str!("destination.wgsl");

impl Module {
    /// With dual-source blending, dual.wgsl comes first and takes the place of destination.wgsl.
    fn source(self, dual: bool) -> String {
        if !dual {
            return self.files().concat();
        }
        let files = self.files().iter().filter(|file| **file != DESTINATION);
        std::iter::once(include_str!("dual.wgsl"))
            .chain(files.copied())
            .collect()
    }

    fn files(self) -> &'static [&'static str] {
        const BLEND: &str = include_str!("blend.wgsl");
        const CLIP: &str = include_str!("clip.wgsl");
        const COVERAGE: &str = include_str!("coverage.wgsl");
        const GRADIENT: &str = include_str!("gradient.wgsl");
        const LCD: &str = include_str!("lcd.wgsl");
        const PRIMITIVES: &str = include_str!("primitives.wgsl");
        const QUAD_COVERAGE: &str = include_str!("quad_coverage.wgsl");
        const QUADS: &str = include_str!("quads.wgsl");
        match self {
            Self::Primitives => &[COVERAGE, CLIP, PRIMITIVES, QUAD_COVERAGE, GRADIENT],
            Self::Quads => &[COVERAGE, CLIP, QUADS, QUAD_COVERAGE, GRADIENT],
            Self::LcdFills => &[
                LCD,
                COVERAGE,
                CLIP,
                PRIMITIVES,
                QUAD_COVERAGE,
                GRADIENT,
                include_str!("lcd_fills.wgsl"),
            ],
            Self::LcdQuads => &[
                LCD,
                COVERAGE,
                CLIP,
                QUADS,
                QUAD_COVERAGE,
                GRADIENT,
                include_str!("lcd_quads.wgsl"),
            ],
            Self::PrimitivesDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                PRIMITIVES,
                QUAD_COVERAGE,
                GRADIENT,
                include_str!("primitives_destination.wgsl"),
            ],
            Self::QuadsDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                QUADS,
                QUAD_COVERAGE,
                GRADIENT,
                include_str!("quads_destination.wgsl"),
            ],
        }
    }
}

/// Group 0 of each pipeline that draws into a target or into a page is the clip, see clip.wgsl.
#[derive(Clone)]
pub(crate) struct Layouts {
    /// Group 1 has the layout of `texture` and fills do not read it, groups 2 and 3 hold the mask texture and the alpha
    /// texture of quads.
    pub(crate) fill: wgpu::PipelineLayout,
    /// Group 1 is the texture.
    pub(crate) texture: wgpu::PipelineLayout,
    /// Group 1 is the alpha texture, group 2 the mask texture.
    pub(crate) quads: wgpu::PipelineLayout,
}

#[derive(Default)]
pub(crate) struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.write_u64(u64::from(value));
    }

    fn write_isize(&mut self, value: isize) {
        self.write_u64(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

pub(crate) struct Pipelines {
    shared: Arc<Shared>,
    pipelines: HashMap<(Key, wgpu::TextureFormat), wgpu::RenderPipeline, BuildHasherDefault<KeyHasher>>,
}

impl Pipelines {
    pub(crate) fn new(layouts: Layouts, source_over_alpha: SourceOverAlpha) -> Self {
        let shared = Arc::new(Shared {
            layouts,
            source_over_alpha,
            modules: std::array::from_fn(|_| OnceLock::new()),
        });
        Self {
            shared,
            pipelines: HashMap::default(),
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.pipelines.len()
    }

    pub(crate) fn get(&self, key: Key) -> Option<&wgpu::RenderPipeline> {
        self.get_for_format(key, TEXTURE_FORMAT)
    }

    pub(crate) fn get_for_format(&self, key: Key, format: wgpu::TextureFormat) -> Option<&wgpu::RenderPipeline> {
        self.pipelines.get(&(key, format))
    }

    pub(crate) fn make_for_format(&mut self, device: &wgpu::Device, key: Key, format: wgpu::TextureFormat) -> bool {
        if self.pipelines.contains_key(&(key, format)) {
            return false;
        }
        let pipeline = self.shared.create(device, key, format);
        self.pipelines.insert((key, format), pipeline);
        true
    }
}

struct Shared {
    layouts: Layouts,
    source_over_alpha: SourceOverAlpha,
    modules: Modules,
}

impl Shared {
    fn create(&self, device: &wgpu::Device, key: Key, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        create(
            device,
            &self.modules,
            &self.layouts,
            self.source_over_alpha,
            key,
            format,
        )
    }
}

fn create(
    device: &wgpu::Device,
    modules: &Modules,
    layouts: &Layouts,
    alpha: SourceOverAlpha,
    key: Key,
    color_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let (module, layout, instances, entry, target, constants) = match key {
        Key::Draw(pipeline, clipped, rings) => {
            let (layout, entry, module) = match pipeline {
                Pipeline::FillLcd => (&layouts.fill, "lcd_fill_fragment", Module::LcdFills),
                Pipeline::TextureCopy | Pipeline::TextureCopySourceOver => {
                    (&layouts.texture, "texture_copy_fragment", Module::Primitives)
                }
                _ if pipeline.samples_texture() => (&layouts.texture, "texture_fragment", Module::Primitives),
                _ => (&layouts.fill, "fill_fragment", Module::Primitives),
            };
            let target = (color_format, pipeline.blend(alpha));
            (
                module,
                layout,
                Some(Instance::LAYOUT),
                entry,
                target,
                constants(clipped, rings),
            )
        }
        Key::MaskQuads(pipeline) => (
            Module::Quads,
            &layouts.quads,
            Some(QuadInstance::LAYOUT),
            pipeline.fragment_entry(),
            (wgpu::TextureFormat::R8Unorm, pipeline.blend()),
            constants(false, true),
        ),
        Key::Rare(rare) => {
            let (layout, instances, rings) = match rare.program {
                Program::Fill => (&layouts.fill, Instance::LAYOUT, true),
                Program::Texture => (&layouts.texture, Instance::LAYOUT, false),
                Program::Quads => (&layouts.quads, QuadInstance::LAYOUT, true),
            };
            (
                rare.program.module(rare.output),
                layout,
                Some(instances),
                rare.program.fragment_entry(rare.output),
                (color_format, rare.output.blend(alpha)),
                constants(rare.clipped, rings),
            )
        }
    };
    let dual = matches!(key, Key::Rare(rare) if rare.output.dual_mode().is_some());
    let module = modules[module as usize + usize::from(dual) * MODULES].get_or_init(|| {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor_renderer"),
            source: wgpu::ShaderSource::Wgsl(module.source(dual).into()),
        })
    });
    let mut constants = constants.to_vec();
    if let Key::Rare(rare) = key
        && let Some(mode) = rare.output.dual_mode()
    {
        constants.push(("DUAL_MODE", f64::from(mode as u32)));
    }
    gpu::pipeline(device, module, layout, instances, entry, target, &constants)
}

/// The override constants of the fragment stage of a pipeline that draws. Without a clip, the shaders hold no code of
/// clips, see CLIPPED in clip.wgsl. Without rings, the fills and texture draws hold no code of rings, see RINGS in
/// primitives.wgsl; the other modules have no rings, so their pipelines pass true.
pub(crate) fn constants(clipped: bool, rings: bool) -> &'static [(&'static str, f64)] {
    match (clipped, rings) {
        (true, true) => &[],
        (false, true) => &[("CLIPPED", 0.0)],
        (true, false) => &[("RINGS", 0.0)],
        (false, false) => &[("CLIPPED", 0.0), ("RINGS", 0.0)],
    }
}
