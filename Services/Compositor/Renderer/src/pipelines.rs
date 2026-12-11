/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::blend::{Program, RareKey, SourceOverAlpha};
use crate::blur::{BlurInstance, BlurPass};
use crate::gpu;
use crate::image::{ImageInstance, ImageVariant};
use crate::instance::{Instance, QuadInstance};
use crate::renderer::{EXTENDED_TEXTURE_FORMAT, ImagePipeline, MaskQuads, Pipeline, TEXTURE_FORMAT};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// The second bool tells if it is the variant of fills for batches with rings, see primitives.wgsl.
    Draw(Pipeline, bool, bool),
    Image(ImagePipeline, bool, ImageVariant),
    MaskFill,
    MaskQuads(MaskQuads),
    Rare(RareKey),
    Blur(BlurPass),
    MipLevels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Module {
    Primitives,
    Quads,
    Images,
    /// Fills and quads of the pipelines of LCD masks, see lcd.wgsl. Only a device with dual-source blending makes them.
    LcdFills,
    LcdQuads,
    ConvertedImages,
    /// The entry points of the draws that read the destination, see blend.rs. The pipelines that the renderer makes at
    /// start leave them out, so that they cost nothing at start. The modules of patterns hold all their entry points.
    PrimitivesDestination,
    QuadsDestination,
    ImagesDestination,
    ConvertedImagesDestination,
    GainImages,
    GainImagesDestination,
    PatternFills,
    PatternQuads,
    Blurs,
    MipLevels,
}

const MODULES: usize = Module::MipLevels as usize + 1;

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
        const BLUR: &str = include_str!("blur.wgsl");
        const CLIP: &str = include_str!("clip.wgsl");
        // colors.wgsl reads linear_to_srgb() of source_color.wgsl.
        const COLORS: &str = concat!(include_str!("source_color.wgsl"), include_str!("colors.wgsl"));
        const COVERAGE: &str = include_str!("coverage.wgsl");
        const GRADIENT: &str = include_str!("gradient.wgsl");
        const IMAGES: &str = include_str!("images.wgsl");
        const IMAGES_CONVERTED: &str = include_str!("images_converted.wgsl");
        const IMAGES_GAIN: &str = include_str!("images_gain.wgsl");
        const LCD: &str = include_str!("lcd.wgsl");
        const SAMPLING: &str = include_str!("image_sampling.wgsl");
        const PATTERN: &str = include_str!("pattern.wgsl");
        const PRIMITIVES: &str = concat!(
            include_str!("region.wgsl"),
            include_str!("shadow_profile.wgsl"),
            include_str!("primitives.wgsl")
        );
        const QUAD_COVERAGE: &str = include_str!("quad_coverage.wgsl");
        const QUADS: &str = include_str!("quads.wgsl");
        const REGION: &str = include_str!("region.wgsl");
        match self {
            Self::Primitives => &[COVERAGE, CLIP, PRIMITIVES, QUAD_COVERAGE, GRADIENT, COLORS],
            Self::Quads => &[COVERAGE, CLIP, QUADS, QUAD_COVERAGE, GRADIENT],
            Self::Images => &[COVERAGE, CLIP, SAMPLING, IMAGES],
            Self::LcdFills => &[
                LCD,
                COVERAGE,
                CLIP,
                PRIMITIVES,
                QUAD_COVERAGE,
                GRADIENT,
                COLORS,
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
            Self::ConvertedImages => &[COVERAGE, CLIP, SAMPLING, IMAGES, COLORS, IMAGES_CONVERTED],
            Self::PrimitivesDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                PRIMITIVES,
                QUAD_COVERAGE,
                GRADIENT,
                COLORS,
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
            Self::ImagesDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                SAMPLING,
                IMAGES,
                include_str!("images_destination.wgsl"),
            ],
            Self::ConvertedImagesDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                SAMPLING,
                IMAGES,
                COLORS,
                IMAGES_CONVERTED,
                include_str!("images_converted_destination.wgsl"),
            ],
            Self::GainImages => &[
                COVERAGE,
                CLIP,
                BLEND,
                SAMPLING,
                IMAGES,
                COLORS,
                IMAGES_CONVERTED,
                IMAGES_GAIN,
            ],
            Self::GainImagesDestination => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                SAMPLING,
                IMAGES,
                COLORS,
                IMAGES_CONVERTED,
                IMAGES_GAIN,
                include_str!("images_gain_destination.wgsl"),
            ],
            Self::PatternFills => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                PRIMITIVES,
                QUAD_COVERAGE,
                GRADIENT,
                COLORS,
                SAMPLING,
                PATTERN,
                include_str!("pattern_fills.wgsl"),
            ],
            Self::PatternQuads => &[
                COVERAGE,
                CLIP,
                BLEND,
                DESTINATION,
                QUADS,
                QUAD_COVERAGE,
                GRADIENT,
                SAMPLING,
                PATTERN,
                include_str!("pattern_quads.wgsl"),
            ],
            Self::Blurs => &[REGION, BLUR],
            Self::MipLevels => &[include_str!("mipmap.wgsl")],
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
    /// Group 1 is the base level and the mip levels of the image.
    pub(crate) images: wgpu::PipelineLayout,
    pub(crate) gain_images: wgpu::PipelineLayout,
    pub(crate) pattern_fills: wgpu::PipelineLayout,
    pub(crate) pattern_quads: wgpu::PipelineLayout,
    /// Group 1 is the page of the region of a shadow, group 2 the page of its clip.
    /// The passes of blurs read a texture, and the passes along an axis also the kernels.
    pub(crate) blur: wgpu::PipelineLayout,
    pub(crate) blur_copy: wgpu::PipelineLayout,
    pub(crate) mip_levels: wgpu::PipelineLayout,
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

    /// Makes the pipeline if it does not exist yet, or takes it from the warm-up, after a wait while a thread makes it.
    /// Returns true if it did.
    pub(crate) fn make(&mut self, device: &wgpu::Device, key: Key) -> bool {
        self.make_for_format(device, key, TEXTURE_FORMAT)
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
    let replace = |format| (format, None);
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
        Key::Image(pipeline, clipped, image_variant) => (
            Module::Images,
            &layouts.images,
            Some(ImageInstance::LAYOUT),
            "fragment_main",
            (color_format, pipeline.blend(alpha)),
            image_constants(clipped, image_variant),
        ),
        Key::MaskFill => {
            let target = (wgpu::TextureFormat::R8Unorm, MaskQuads::Over.blend());
            let instances = Some(Instance::LAYOUT);
            (
                Module::Primitives,
                &layouts.fill,
                instances,
                "fill_fragment",
                target,
                constants(false, false),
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
                Program::PatternFill => (&layouts.pattern_fills, Instance::LAYOUT, false),
                Program::Texture => (&layouts.texture, Instance::LAYOUT, false),
                Program::Quads => (&layouts.quads, QuadInstance::LAYOUT, true),
                Program::PatternQuads => (&layouts.pattern_quads, QuadInstance::LAYOUT, true),
                Program::Image | Program::ConvertedImage => (&layouts.images, ImageInstance::LAYOUT, true),
                Program::GainImage => (&layouts.gain_images, ImageInstance::LAYOUT, true),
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
        Key::Blur(pass) => {
            let (layout, entry, format) = match pass {
                BlurPass::Prepare(format) => (&layouts.blur_copy, "prepare_fragment", format.texture_format()),
                BlurPass::Blur(format) => (&layouts.blur, "blur_fragment", format.texture_format()),
            };
            let target = replace(format);
            (
                Module::Blurs,
                layout,
                Some(BlurInstance::LAYOUT),
                entry,
                target,
                &[][..],
            )
        }
        Key::MipLevels => (
            Module::MipLevels,
            &layouts.mip_levels,
            None,
            "fragment_main",
            replace(color_format),
            &[][..],
        ),
    };
    let dual = matches!(key, Key::Rare(rare) if rare.output.dual_mode().is_some());
    let module = modules[module as usize + usize::from(dual) * MODULES].get_or_init(|| {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor_renderer"),
            source: wgpu::ShaderSource::Wgsl(module.source(dual).into()),
        })
    });
    let mut constants = constants.to_vec();
    if color_format == EXTENDED_TEXTURE_FORMAT
        && matches!(key, Key::Rare(rare) if matches!(rare.program, Program::ConvertedImage | Program::GainImage))
    {
        constants.push(("EXTENDED_RANGE", 1.0));
    }
    if let Key::Rare(rare) = key {
        if let Some(mode) = rare.output.dual_mode() {
            constants.push(("DUAL_MODE", f64::from(mode as u32)));
        }
        if rare.program == Program::Fill && rare.output.reads() {
            constants.push(("ANALYTIC_SHADOWS", 0.0));
        }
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

fn image_constants(clipped: bool, image_variant: ImageVariant) -> &'static [(&'static str, f64)] {
    match (clipped, image_variant) {
        (false, ImageVariant::Simple) => &[("CLIPPED", 0.0), ("SIMPLE_ONLY", 1.0)],
        (true, ImageVariant::Simple) => &[("SIMPLE_ONLY", 1.0)],
        (false, ImageVariant::General) => &[("CLIPPED", 0.0)],
        (true, ImageVariant::General) => &[],
    }
}
