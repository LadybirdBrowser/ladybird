/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! During warm-up, threads make the pipelines that pages often need, see `WARM_UP`.

use crate::blend::{Output, Program, RareKey, SourceOverAlpha};
use crate::blur::{BlurFormat, BlurInstance, BlurPass};
use crate::filter::{FilterInstance, FilterPipeline};
use crate::gpu;
use crate::image::{ImageInstance, ImageVariant};
use crate::instance::{Instance, QuadInstance};
use crate::renderer::{
    EXTENDED_TEXTURE_FORMAT, ImagePipeline, LONG_QUAD_RUN_PIPELINE, MaskQuads, Pipeline, TEXTURE_FORMAT,
};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// The second bool tells if it is the variant of fills for batches with rings, see primitives.wgsl.
    Draw(Pipeline, bool, bool),
    Image(ImagePipeline, bool, ImageVariant),
    MaskFill,
    MaskQuads(MaskQuads),
    Rare(RareKey),
    Filter(FilterPipeline),
    Blur(BlurPass),
    MipLevels,
    Video,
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
    Filters,
    MipLevels,
    Video,
}

const MODULES: usize = Module::Video as usize + 1;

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
        const FILTER: &str = include_str!("filter.wgsl");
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
        const SOURCE_COLOR: &str = include_str!("source_color.wgsl");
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
            Self::Filters => &[BLEND, COLORS, SAMPLING, FILTER],
            Self::MipLevels => &[include_str!("mipmap.wgsl")],
            Self::Video => &[SOURCE_COLOR, include_str!("video.wgsl")],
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
    /// Group 1 is the texture, group 2 the mask.
    pub(crate) masked_texture: wgpu::PipelineLayout,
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
    pub(crate) filters: wgpu::PipelineLayout,
    pub(crate) filter_images: wgpu::PipelineLayout,
    pub(crate) mip_levels: wgpu::PipelineLayout,
    pub(crate) video: wgpu::PipelineLayout,
    /// The bind group of the pass of video frames, see video.rs.
    pub(crate) video_planes: wgpu::BindGroupLayout,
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
    /// On a Vulkan software adapter each draw makes the pipelines it needs, so the renderer holds memory only for the pipelines that it used.
    pub(crate) fn new(device: &wgpu::Device, layouts: Layouts, source_over_alpha: SourceOverAlpha) -> Self {
        let adapter = device.adapter_info();
        let threads = if adapter.backend == wgpu::Backend::Vulkan && adapter.device_type == wgpu::DeviceType::Cpu {
            0
        } else {
            let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get().saturating_sub(1));
            threads.clamp(1, WARM_UP_THREADS)
        };
        let shared = Arc::new(Shared {
            layouts,
            source_over_alpha,
            modules: std::array::from_fn(|_| OnceLock::new()),
            warmed: std::array::from_fn(|_| OnceLock::new()),
            next: AtomicUsize::new(0),
            threads: AtomicUsize::new(threads),
            stop: AtomicBool::new(false),
        });
        for _ in 0..threads {
            let (shared, device) = (shared.clone(), device.clone());
            let _ = std::thread::Builder::new()
                .name("Pipeline warm-up".to_string())
                .spawn(move || shared.warm_up(&device));
        }
        Self {
            shared,
            pipelines: HashMap::default(),
        }
    }

    pub(crate) fn layouts(&self) -> &Layouts {
        &self.shared.layouts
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
        let warm = (format == TEXTURE_FORMAT)
            .then(|| WARM_UP.iter().position(|(warm, _)| *warm == key))
            .flatten();
        let pipeline = match warm {
            Some(index) => self.shared.warm(device, index).clone(),
            None => self.shared.create(device, key, format),
        };
        self.pipelines.insert((key, format), pipeline);
        true
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// A pipeline can reuse the compiled shaders of the earlier pipeline it names, including on D3D12 through wgpu.
const WARM_UP: [(Key, Option<usize>); 28] = [
    (Key::Draw(Pipeline::FillSourceOver, false, false), None),
    (Key::Draw(Pipeline::FillSourceOver, true, true), None),
    (
        Key::Image(ImagePipeline::SourceOver, false, ImageVariant::General),
        None,
    ),
    (Key::Image(ImagePipeline::SourceOver, false, ImageVariant::Simple), None),
    (Key::Rare(LONG_QUAD_RUN_PIPELINE), None),
    (Key::Draw(Pipeline::TextureSourceOver, false, false), None),
    (Key::Draw(Pipeline::FillReplace, false, false), Some(0)),
    (Key::Draw(Pipeline::TextureReplace, false, false), Some(5)),
    (Key::Draw(Pipeline::TextureCopy, false, false), None),
    (Key::Draw(Pipeline::TextureCopySourceOver, false, false), Some(8)),
    (Key::MipLevels, None),
    (Key::Blur(BlurPass::Blur(BlurFormat::Mask)), None),
    (Key::Blur(BlurPass::Prepare(BlurFormat::Color)), None),
    (Key::Blur(BlurPass::Blur(BlurFormat::Color)), None),
    (Key::Draw(Pipeline::FillSourceOver, false, true), None),
    (Key::Draw(Pipeline::FillSourceOver, true, false), None),
    (Key::MaskFill, None),
    (Key::MaskQuads(MaskQuads::Multiply), None),
    (Key::Image(ImagePipeline::SourceOver, true, ImageVariant::Simple), None),
    (Key::Draw(Pipeline::TextureSourceOver, true, false), None),
    (
        Key::Rare(RareKey {
            program: Program::FilteredTexture,
            output: Output::SourceOver,
            clipped: false,
        }),
        None,
    ),
    (
        Key::Rare(RareKey {
            program: Program::Image,
            output: Output::SourceOver,
            clipped: false,
        }),
        Some(2),
    ),
    (
        Key::Rare(RareKey {
            program: Program::Image,
            output: Output::ReadsDestination,
            clipped: true,
        }),
        None,
    ),
    (Key::Image(ImagePipeline::SourceOver, true, ImageVariant::General), None),
    (
        Key::Rare(RareKey {
            program: Program::FilteredTexture,
            output: Output::ReadsDestination,
            clipped: true,
        }),
        None,
    ),
    (
        Key::Rare(RareKey {
            program: Program::Texture,
            output: Output::ReadsDestination,
            clipped: true,
        }),
        None,
    ),
    (Key::Draw(Pipeline::MaskedTexture, true, false), None),
    (
        Key::Rare(RareKey {
            program: Program::Fill,
            output: Output::SourceOver,
            clipped: true,
        }),
        Some(1),
    ),
];

// A pipeline that names another with the same shaders comes after that one, so that no thread waits for a pipeline that it makes itself.
const _: () = {
    let mut index = 0;
    while index < WARM_UP.len() {
        if let Some(first) = WARM_UP[index].1 {
            assert!(first < index);
        }
        index += 1;
    }
};

const WARM_UP_THREADS: usize = 3;

struct Shared {
    layouts: Layouts,
    source_over_alpha: SourceOverAlpha,
    modules: Modules,
    warmed: [OnceLock<wgpu::RenderPipeline>; WARM_UP.len()],
    next: AtomicUsize,
    threads: AtomicUsize,
    stop: AtomicBool,
}

impl Shared {
    fn warm_up(&self, device: &wgpu::Device) {
        while !self.stop.load(Ordering::Relaxed) {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            if index >= WARM_UP.len() {
                break;
            }
            self.warm(device, index);
        }
        if self.threads.fetch_sub(1, Ordering::AcqRel) == 1 {
            give_back_free_memory();
        }
    }

    /// The pipeline of `WARM_UP` at `index`. The caller makes it if no thread has started it, else waits until the
    /// thread that makes it is done. A thread of the warm-up that comes to it later takes it as it is.
    fn warm(&self, device: &wgpu::Device, index: usize) -> &wgpu::RenderPipeline {
        let (key, same_shaders) = WARM_UP[index];
        self.warmed[index].get_or_init(|| {
            if let Some(first) = same_shaders {
                self.warm(device, first);
            }
            self.create(device, key, TEXTURE_FORMAT)
        })
    }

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

/// The driver compiles with memory from the C allocator, which can retain a thread's free heap after the thread stops.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn give_back_free_memory() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: malloc_trim() takes no pointers. It gives back only memory that no allocation holds.
    unsafe { malloc_trim(0) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn give_back_free_memory() {}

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
                Pipeline::MaskedTexture => (&layouts.masked_texture, "masked_texture_fragment", Module::Primitives),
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
                Program::Texture | Program::FilteredTexture => (&layouts.texture, Instance::LAYOUT, false),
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
        Key::Filter(pipeline) => {
            let blend = (pipeline == FilterPipeline::CopyOver).then(|| crate::blend::source_over(alpha));
            let instances = Some(FilterInstance::LAYOUT);
            let layout = if pipeline == FilterPipeline::Image {
                &layouts.filter_images
            } else {
                &layouts.filters
            };
            (
                Module::Filters,
                layout,
                instances,
                pipeline.entry(),
                (color_format, blend),
                &[][..],
            )
        }
        Key::Blur(pass) => {
            let (layout, entry, format) = match pass {
                BlurPass::Prepare(format) => (&layouts.blur_copy, "prepare_fragment", format.texture_format()),
                BlurPass::Blur(format) => (&layouts.blur, "blur_fragment", format.texture_format()),
                BlurPass::Output => (&layouts.blur_copy, "output_fragment", color_format),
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
        Key::Video => (
            Module::Video,
            &layouts.video,
            None,
            "fragment_main",
            replace(TEXTURE_FORMAT),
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
        && (matches!(key, Key::Rare(rare) if matches!(rare.program, Program::ConvertedImage | Program::GainImage | Program::FilteredTexture))
            || matches!(key, Key::Filter(FilterPipeline::Color | FilterPipeline::Image)))
    {
        constants.push(("EXTENDED_RANGE", 1.0));
    }
    if let Key::Rare(rare) = key {
        if rare.program == Program::FilteredTexture {
            constants.push(("COLORS", 1.0));
        }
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
