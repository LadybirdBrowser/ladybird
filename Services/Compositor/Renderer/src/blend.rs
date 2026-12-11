/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where a pixel is partly covered, a draw gives destination + (result - destination) * coverage. Blends that the GPU
//! cannot express directly read a copy of the destination.

use crate::blur::{self, Shelves};
use crate::draw::{BlendMode, IntRect};
use crate::geometry::{Edges, intersect};
use crate::pipelines::Module;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Common,
    Fixed(Output),
    /// A pipeline with dual-source blending where the device has it, else one that reads a copy of the destination.
    Dual(Output),
    ReadsDestination,
}

pub(crate) fn route(mode: BlendMode) -> Route {
    match mode {
        BlendMode::SourceOver | BlendMode::Source | BlendMode::Clear => Route::Common,
        BlendMode::DestinationOver => Route::Fixed(Output::DestinationOver),
        BlendMode::DestinationOut => Route::Fixed(Output::DestinationOut),
        BlendMode::SourceAtop => Route::Fixed(Output::SourceAtop),
        BlendMode::Xor => Route::Fixed(Output::Xor),
        BlendMode::Plus => Route::Fixed(Output::Plus),
        BlendMode::Screen => Route::Fixed(Output::Screen),
        BlendMode::Exclusion => Route::Fixed(Output::Exclusion),
        BlendMode::Multiply => Route::Dual(Output::Multiply),
        BlendMode::SourceIn => Route::Dual(Output::SourceIn),
        BlendMode::SourceOut => Route::Dual(Output::SourceOut),
        BlendMode::DestinationIn => Route::Dual(Output::DestinationIn),
        BlendMode::DestinationAtop => Route::Dual(Output::DestinationAtop),
        _ => Route::ReadsDestination,
    }
}

/// Returns true if a draw in the mode with a transparent source leaves the destination as it is.
pub(crate) fn keeps_destination_under_transparent(mode: BlendMode) -> bool {
    !matches!(
        mode,
        BlendMode::Source
            | BlendMode::Clear
            | BlendMode::SourceIn
            | BlendMode::DestinationIn
            | BlendMode::SourceOut
            | BlendMode::DestinationAtop
    )
}

pub(crate) fn is_source_over_on_transparent(mode: BlendMode) -> bool {
    (BlendMode::Multiply as u32..=BlendMode::Luminosity as u32).contains(&(mode as u32))
}

// blend.wgsl has the values of the modes that it computes.
const _: () = {
    assert!(BlendMode::Source as u32 == 1);
    assert!(BlendMode::SourceIn as u32 == 4);
    assert!(BlendMode::DestinationAtop as u32 == 9);
    assert!(BlendMode::PlusLighter as u32 == 12);
    assert!(BlendMode::Multiply as u32 == 14);
    assert!(BlendMode::ColorDodge as u32 == 19);
    assert!(BlendMode::Luminosity as u32 == 28);
};

/// On radv, a draw of mixed alpha with factors (1, 1 - source alpha) can lose pixels of alpha 1 where the triangles meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceOverAlpha {
    FromSource,
    /// The equivalent factors (1 - destination alpha, 1) make the GPU read the destination for every texel.
    ReadsDestination,
}

pub(crate) fn source_over(alpha: SourceOverAlpha) -> wgpu::BlendState {
    use wgpu::BlendFactor::{One, OneMinusDstAlpha, OneMinusSrcAlpha};
    let component = |src_factor, dst_factor| wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState {
        color: component(One, OneMinusSrcAlpha),
        alpha: match alpha {
            SourceOverAlpha::FromSource => component(One, OneMinusSrcAlpha),
            SourceOverAlpha::ReadsDestination => component(OneMinusDstAlpha, One),
        },
    }
}

/// For LCD masks, each color channel gets source + destination * (1 - the channel of the second source). Alpha uses source-over.
pub(crate) fn lcd(alpha: SourceOverAlpha) -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrc1,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: source_over(alpha).alpha,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Output {
    SourceOver,
    DestinationOver,
    DestinationOut,
    SourceAtop,
    Xor,
    Plus,
    Screen,
    Exclusion,
    ReadsDestination,
    /// Quads of LCD masks, and the quads with source-over that join their batches, see lcd.wgsl.
    Lcd,
    /// The modes of dual-source blending, see dual.wgsl. A device without `wgpu::Features::DUAL_SOURCE_BLENDING`
    /// cannot make their pipelines.
    Multiply,
    SourceIn,
    SourceOut,
    DestinationIn,
    DestinationAtop,
}

impl Output {
    pub(crate) fn reads(self) -> bool {
        self == Self::ReadsDestination || self.dual_mode().is_some()
    }

    /// The blend mode that a pipeline of dual-source blending computes, which its shader takes, see dual.wgsl.
    pub(crate) fn dual_mode(self) -> Option<BlendMode> {
        match self {
            Self::Multiply => Some(BlendMode::Multiply),
            Self::SourceIn => Some(BlendMode::SourceIn),
            Self::SourceOut => Some(BlendMode::SourceOut),
            Self::DestinationIn => Some(BlendMode::DestinationIn),
            Self::DestinationAtop => Some(BlendMode::DestinationAtop),
            _ => None,
        }
    }

    /// The blend state of the output. `alpha` picks the factors of the states whose factors let a GPU write a texel
    /// without a read of the destination: source-over, Screen and the alpha of Exclusion and Multiply. The other
    /// states read the destination for their source, or have a source factor of 0, with which the GPU of
    /// `SourceOverAlpha` lost no texel.
    pub(crate) fn blend(self, alpha: SourceOverAlpha) -> Option<wgpu::BlendState> {
        use wgpu::BlendFactor::{
            DstAlpha, One, OneMinusDst, OneMinusDstAlpha, OneMinusSrc, OneMinusSrcAlpha, Src1, Zero,
        };
        let component = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        let with_source_over_alpha = |src_factor, dst_factor| {
            Some(wgpu::BlendState {
                color: component(src_factor, dst_factor),
                alpha: source_over(alpha).alpha,
            })
        };
        let (source, destination) = match self {
            Self::SourceOver => return Some(source_over(alpha)),
            Self::Lcd => return Some(lcd(alpha)),
            Self::Exclusion => return with_source_over_alpha(OneMinusDst, OneMinusSrc),
            Self::Multiply => return with_source_over_alpha(OneMinusDstAlpha, Src1),
            Self::DestinationOver => (OneMinusDstAlpha, One),
            Self::DestinationOut => (Zero, OneMinusSrcAlpha),
            Self::SourceAtop => (DstAlpha, OneMinusSrcAlpha),
            Self::Xor => (OneMinusDstAlpha, OneMinusSrcAlpha),
            Self::Plus => (One, One),
            // s + d * (1 - s) in each channel, also in the alpha channel: the factor of the destination is 1 - source.
            // As s * (1 - d) + d, the same value, each channel reads the destination.
            Self::Screen => match alpha {
                SourceOverAlpha::FromSource => (One, OneMinusSrc),
                SourceOverAlpha::ReadsDestination => (OneMinusDst, One),
            },
            Self::ReadsDestination => return None,
            Self::SourceIn => (DstAlpha, Src1),
            Self::SourceOut | Self::DestinationAtop => (OneMinusDstAlpha, Src1),
            Self::DestinationIn => (Zero, Src1),
        };
        Some(wgpu::BlendState {
            color: component(source, destination),
            alpha: component(source, destination),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Program {
    Fill,
    Texture,
    /// `Instance`s of texture draws of the results of filter graphs, which can apply a chain of color operations, see
    /// COLORS in primitives.wgsl.
    FilteredTexture,
    Quads,
    Image,
    ConvertedImage,
    GainImage,
    PatternFill,
    PatternQuads,
}

impl Program {
    pub(crate) fn fragment_entry(self, output: Output) -> &'static str {
        if output == Output::Lcd {
            return "lcd_quad_fragment";
        }
        match (self, output.reads()) {
            (Self::Fill, false) => "fill_fragment",
            (Self::Fill, true) => "fill_destination_fragment",
            (Self::Texture | Self::FilteredTexture, false) => "texture_fragment",
            (Self::Texture | Self::FilteredTexture, true) => "texture_destination_fragment",
            (Self::Quads | Self::Image, false) => "fragment_main",
            (Self::Quads | Self::Image, true) => "destination_fragment",
            (Self::ConvertedImage, false) => "converted_fragment",
            (Self::ConvertedImage, true) => "converted_destination_fragment",
            (Self::GainImage, false) => "gain_fragment",
            (Self::GainImage, true) => "gain_destination_fragment",
            (Self::PatternFill | Self::PatternQuads, false) => "pattern_fragment",
            (Self::PatternFill | Self::PatternQuads, true) => "pattern_destination_fragment",
        }
    }
}

impl Program {
    pub(crate) fn module(self, output: Output) -> Module {
        if output == Output::Lcd {
            return Module::LcdQuads;
        }
        match (self, output.reads()) {
            (Self::PatternFill, _) => Module::PatternFills,
            (Self::PatternQuads, _) => Module::PatternQuads,
            (Self::Fill | Self::Texture | Self::FilteredTexture, true) => Module::PrimitivesDestination,
            (Self::Quads, true) => Module::QuadsDestination,
            (Self::Image, true) => Module::ImagesDestination,
            (Self::ConvertedImage, true) => Module::ConvertedImagesDestination,
            (Self::GainImage, true) => Module::GainImagesDestination,
            (Self::Fill | Self::Texture | Self::FilteredTexture, false) => Module::Primitives,
            (Self::Quads, false) => Module::Quads,
            (Self::Image, false) => Module::Images,
            (Self::ConvertedImage, false) => Module::ConvertedImages,
            (Self::GainImage, false) => Module::GainImages,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RareKey {
    pub(crate) program: Program,
    pub(crate) output: Output,
    pub(crate) clipped: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DestinationCopy {
    /// In target pixels.
    pub(crate) source: IntRect,
    /// The top-left corner in the texture of the copies.
    pub(crate) place: (u32, u32),
}

/// All breaks use the same texture. The GPU writes it again after the draws of the preceding break read it.
#[derive(Default)]
pub(crate) struct DestinationReads {
    pub(crate) breaks: Vec<Vec<DestinationCopy>>,
    shelves: Option<Shelves>,
    pub(crate) size: (u32, u32),
    pub(crate) steps_after_last_read: usize,
}

impl DestinationReads {
    /// It joins the copies of the last break if `joins` and if it shares no pixel with them. Otherwise it starts a break, which the caller records.
    pub(crate) fn place(
        &mut self,
        region: Edges,
        joins: bool,
        width: u32,
        max_side: u32,
    ) -> Option<((u32, u32), bool)> {
        let size = ((region[2] - region[0]) as u32, (region[3] - region[1]) as u32);
        let overlaps = |copies: &[DestinationCopy]| {
            copies.iter().any(|copy| {
                let source = copy.source;
                let edges = [
                    i64::from(source.x),
                    i64::from(source.y),
                    i64::from(source.x) + i64::from(source.width),
                    i64::from(source.y) + i64::from(source.height),
                ];
                intersect(edges, region).is_some()
            })
        };
        let mut placed = None;
        if joins
            && let (Some(copies), Some(shelves)) = (self.breaks.last(), self.shelves.as_mut())
            && !overlaps(copies)
        {
            placed = shelves.allocate(size.0, size.1).map(|place| (place, false));
        }
        if placed.is_none() {
            let width = blur::pool_side(width).min(max_side);
            let mut shelves = Shelves::new(width, max_side);
            placed = shelves.allocate(size.0, size.1).map(|place| (place, true));
            if placed.is_some() {
                self.breaks.push(Vec::new());
                self.shelves = Some(shelves);
            }
        }
        let (place, starts_break) = placed?;
        let source = IntRect::new(region[0] as i32, region[1] as i32, size.0 as i32, size.1 as i32);
        let copies = self.breaks.last_mut()?;
        match copies.last_mut() {
            Some(last)
                if last.source.y == source.y
                    && last.source.height == source.height
                    && last.source.x + last.source.width == source.x
                    && last.place.0 + last.source.width as u32 == place.0
                    && last.place.1 == place.1 =>
            {
                last.source.width += source.width;
            }
            _ => copies.push(DestinationCopy { source, place }),
        }
        let used_height = self.shelves.as_ref().map_or(0, Shelves::used_height);
        let width = self.shelves.as_ref().map_or(0, Shelves::width);
        self.size = (self.size.0.max(width), self.size.1.max(used_height));
        Some((place, starts_break))
    }
}
