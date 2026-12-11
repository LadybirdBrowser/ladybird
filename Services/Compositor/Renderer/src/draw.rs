/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! All coordinates are in pixels with the origin at the top-left corner. Pixel centers are at half-integers.

use crate::atlas::{Atlas, AtlasLocation};
use crate::clip::Clip;
use crate::coverage::Coverage;
use crate::filter::FilterGraph;
use crate::gradient::Gradient;
use crate::path::AffineTransform;
use crate::renderer::Texture;

/// An 8-bit color that is not premultiplied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Color {
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// Makes a color from a 0xAARRGGBB value, the layout of the Gfx color.
    pub const fn from_argb(argb: u32) -> Self {
        Self::new((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, (argb >> 24) as u8)
    }

    pub(crate) fn premultiplied(self) -> [f32; 4] {
        let premultiply = |channel: u8| (u32::from(channel) * u32::from(self.alpha) + 127) / 255;
        [
            premultiply(self.red) as f32 / 255.0,
            premultiply(self.green) as f32 / 255.0,
            premultiply(self.blue) as f32 / 255.0,
            f32::from(self.alpha) / 255.0,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Paint<'a> {
    Color(Color),
    Gradient(&'a Gradient),
    Pattern(&'a Pattern<'a>),
}

/// The texels are filtered as the alpha type says and premultiplied after.
#[derive(Clone, Copy, Debug)]
pub struct Pattern<'a> {
    pub texture: &'a Texture,
    /// Maps texels to the space where the draw fills: the local space of a rect or rounded rect, or target pixels for path coverage.
    pub transform: AffineTransform,
    /// Repeated copies touch, and the filter reads across their seams. An axis without repeat has one copy with transparent texels around it.
    pub repeat_x: bool,
    pub repeat_y: bool,
    /// `Filter::BilinearMipmap` filters as `Filter::Bilinear`.
    pub filter: Filter,
}

impl From<Color> for Paint<'_> {
    fn from(color: Color) -> Self {
        Self::Color(color)
    }
}

/// A rect whose width or height is not positive is empty. Draws with an empty rect draw nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub(crate) fn is_empty_or_invalid(self) -> bool {
        let finite = [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite());
        !(finite && self.width > 0.0 && self.height > 0.0)
    }

    /// Returns (left, top, right, bottom).
    pub(crate) fn edges(self) -> [f32; 4] {
        [self.x, self.y, self.x + self.width, self.y + self.height]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IntRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl IntRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }
}

/// The texture holds a rect in a larger target, whose top-left pixel is (0, 0). The rect can reach past the larger target on any side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetPart {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// This is the layout of the Gfx 4x4 matrix. The renderer maps the point (x, y, 0, 1) and divides by w.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub elements: [[f32; 4]; 4],
}

impl Transform {
    pub const IDENTITY: Self = Self {
        elements: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub const fn translation(x: f32, y: f32) -> Self {
        let mut transform = Self::IDENTITY;
        transform.elements[0][3] = x;
        transform.elements[1][3] = y;
        transform
    }

    /// Whether a whole image drawn to the destination shrinks in every direction after transformation.
    pub fn shrinks_image(mut self, source: Rect, destination: Rect) -> bool {
        let m = &mut self.elements;
        if m[0][0] == 1.0 && m[1][1] == 1.0 && m[0][1] == 0.0 && m[1][0] == 0.0 {
            return false;
        }
        for row in &mut m[..2] {
            row[0] *= destination.width / source.width;
            row[1] *= destination.height / source.height;
        }
        crate::instance::singular_values(&self).is_some_and(|(_, largest)| largest < 1.0)
    }

    #[inline]
    pub(crate) fn is_affine(&self) -> bool {
        let m = &self.elements;
        m[3][0] == 0.0 && m[3][1] == 0.0 && m[3][3] == 1.0
    }

    #[inline]
    pub(crate) fn scales_and_translates(&self) -> bool {
        self.is_affine() && self.elements[0][1] == 0.0 && self.elements[1][0] == 0.0
    }
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// If one radius is zero or less, the corner is square.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CornerRadius {
    pub horizontal: f32,
    pub vertical: f32,
}

impl CornerRadius {
    pub const fn new(horizontal: f32, vertical: f32) -> Self {
        Self { horizontal, vertical }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CornerRadii {
    pub top_left: CornerRadius,
    pub top_right: CornerRadius,
    pub bottom_right: CornerRadius,
    pub bottom_left: CornerRadius,
}

impl CornerRadii {
    pub const fn uniform(radius: f32) -> Self {
        let corner = CornerRadius::new(radius, radius);
        Self {
            top_left: corner,
            top_right: corner,
            bottom_right: corner,
            bottom_left: corner,
        }
    }
}

/// Where a pixel is partly covered with coverage c, it gets destination + (result - destination) * c. For Plus, the
/// source is multiplied by c before the sum is clamped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    #[default]
    SourceOver,
    Source,
    Clear,
    DestinationOver,
    SourceIn,
    DestinationIn,
    SourceOut,
    DestinationOut,
    SourceAtop,
    DestinationAtop,
    Xor,
    /// out = min(source + destination, 1), the "lighter" operator of canvas.
    Plus,
    /// out = min(source + destination, 1), with the coverage applied after the clamp.
    PlusLighter,
    /// Plus-darker, on each channel:
    /// out = clamp(clamp(destination alpha + source alpha) - clamp(destination alpha - destination)
    /// - clamp(source alpha - source)), where clamp() limits a value to 0 to 1.
    PlusDarker,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    Nearest,
    Bilinear,
    /// Only whole-texture fast and repeated image draws read mip levels. Strict image and texture draws filter as bilinear.
    BilinearMipmap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlphaType {
    /// Color times alpha. Render targets and atlas pages always hold this.
    #[default]
    Premultiplied,
    /// Image draws filter the texels and mix the mip levels as they are, and multiply color by alpha after that.
    Unpremultiplied,
    /// Image draws take the alpha channel as 1, whatever it holds.
    Opaque,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SourceConstraint {
    /// Only the texels that the source rect touches. Past the edge of those texels, filters repeat the edge texels.
    #[default]
    Strict,
    /// Only the texels touched by the given rect, independent of the drawn source rect.
    Subset(Rect),
    /// Any texel of the texture. Filters at the edge of the source rect read the texels next to it.
    Fast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoundedRect {
    pub rect: Rect,
    pub radii: CornerRadii,
}

/// Both rounded rects are in local space under the transform. Each pixel gets the coverage of `outer` less that of
/// `inner`. A gradient that needs data texels or a pattern uses a clip, which multiplies the two coverages.
#[derive(Clone, Copy, Debug)]
pub struct RoundedRectRing<'a> {
    pub outer: RoundedRect,
    pub inner: RoundedRect,
    pub transform: Transform,
    pub paint: Paint<'a>,
    pub blend_mode: BlendMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tiling {
    /// Where one copy of the source lands, in local space.
    pub tile: Rect,
    /// The step is in local space. A larger step leaves a transparent gap, and a smaller one counts as the size of the tile.
    pub step_x: f32,
    pub step_y: f32,
    /// Without a repeat on an axis, only the copies at the tile are drawn on that axis, and the rest is transparent.
    pub repeat_x: bool,
    pub repeat_y: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaskKind {
    #[default]
    Alpha,
    /// The luminance of the premultiplied texel of the mask: 0.2126 red + 0.7152 green + 0.0722 blue.
    Luminance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskPlacement {
    pub location: AtlasLocation,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug)]
pub enum ShadowShape<'a> {
    RoundedRect(RoundedRect),
    /// An inner box shadow inside a rounded rect clip, with a hole and draw bounds in local space.
    Inset {
        bounds: Rect,
        hole: RoundedRect,
    },
    /// The coverage of a path, at its place in target pixels. The transform does not apply to it.
    Coverage(&'a Coverage),
    /// Regions of a mask atlas, such as glyphs, at whole target pixels, blurred as one mask. The transform does not apply to them.
    Masks {
        atlas: &'a Atlas,
        masks: &'a [MaskPlacement],
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub enum ShadowClip<'a> {
    #[default]
    None,
    /// Only inside the rounded rect, which is in local space: each pixel is drawn times its coverage.
    InsideRoundedRect(RoundedRect),
    /// Only outside the rounded rect: each pixel is drawn times 1 minus its coverage.
    OutsideRoundedRect(RoundedRect),
    /// Only inside the coverage of a path, in target pixels: each pixel is drawn times its coverage.
    InsideCoverage(&'a Coverage),
    /// Only outside the coverage of a path: each pixel is drawn times 1 minus its coverage.
    OutsideCoverage(&'a Coverage),
}

#[derive(Clone, Copy, Debug)]
pub struct Shadow<'a> {
    pub shape: ShadowShape<'a>,
    /// Maps the rounded rects of the shape and of the clip from local space to target pixels.
    pub transform: Transform,
    /// Sigma is in local units. It is scaled by the geometric mean of the transformed axes, at the shape center under perspective.
    pub sigma: f32,
    pub color: Color,
    pub clip: ShadowClip<'a>,
}

#[derive(Clone, Copy, Debug)]
pub struct FilteredTexture<'a> {
    pub texture: &'a Texture,
    /// The texels of the texture that the graph reads as its source. Around them, it reads transparent texels.
    pub source: IntRect,
    /// Where the top-left texel of `source` lands in the target. Filter space is the space of target pixels.
    pub x: i32,
    pub y: i32,
    pub graph: &'a FilterGraph<'a>,
    pub opacity: f32,
    pub blend_mode: BlendMode,
}

#[derive(Clone, Copy, Debug)]
pub struct BackdropFilter<'a> {
    /// The region of the target, in target pixels, that gets the filtered backdrop. Its edges are antialiased.
    pub region: RoundedRect,
    /// The graph, whose source is the backdrop. As the player builds it, a blur that mirrors at the edge of the backdrop
    /// reads its input through a crop with `CropEdge::Mirror`.
    pub graph: &'a FilterGraph<'a>,
    pub base_color: Color,
    /// The pixels that hold the backdrop, in target pixels: past their edges, the backdrop repeats its edge pixels. None for the whole input.
    pub backdrop: Option<IntRect>,
    /// None reads the target. An explicit backdrop must have the format of targets.
    pub source: Option<BackdropTexture<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct BackdropTexture<'a> {
    pub texture: &'a Texture,
    /// Where texel (0, 0) of the texture lies, in target pixels.
    pub x: i32,
    pub y: i32,
}

/// A blend or backdrop filter reads the target as the list drew it up to that draw. Draws with no shared pixels can share a break.
#[derive(Clone, Copy, Debug)]
pub enum Draw<'a> {
    Clear(Color),
    /// Limits the following draws to a rect of target pixels. `None` removes the limit.
    SetScissor(Option<IntRect>),
    /// A coincident edge under the same transform takes its coverage from the clip alone, so that two edges on each other do not square it.
    SetClip(Option<&'a Clip<'a>>),
    FillRect {
        rect: Rect,
        transform: Transform,
        paint: Paint<'a>,
        blend_mode: BlendMode,
        /// Without antialiasing under scale and translation, a pixel center on an edge counts at the right and bottom only.
        antialias: bool,
    },
    /// Always antialiased.
    FillRoundedRect {
        rect: Rect,
        radii: CornerRadii,
        transform: Transform,
        paint: Paint<'a>,
        blend_mode: BlendMode,
    },
    /// By reference, so that the other draws stay small.
    FillRoundedRectRing(&'a RoundedRectRing<'a>),
    /// The texels count as premultiplied. Blends other than SourceOver also apply where the texels are transparent.
    DrawTexture {
        texture: &'a Texture,
        /// In texels.
        source: Rect,
        destination: Rect,
        transform: Transform,
        filter: Filter,
        /// Multiplies the texels. It is rounded to 8 bits.
        opacity: f32,
        blend_mode: BlendMode,
        /// Every texel of `source` is opaque.
        opaque: bool,
    },
    /// The pixels of the coverage are at their place in its clip rect, in target pixels.
    FillCoverage {
        coverage: &'a Coverage,
        paint: Paint<'a>,
        opacity: f32,
        blend_mode: BlendMode,
    },
    /// Draws a region of an atlas at a whole-pixel position. Nothing is drawn if the location is outside a page. LCD masks
    /// require SourceOver and device support. Color masks multiply the premultiplied texel by the paint alpha alone.
    DrawMask {
        atlas: &'a Atlas,
        location: AtlasLocation,
        x: i32,
        y: i32,
        color: Color,
        opacity: f32,
        blend_mode: BlendMode,
    },
    DrawImage {
        texture: &'a Texture,
        /// In texels.
        source: Rect,
        destination: Rect,
        transform: Transform,
        filter: Filter,
        constraint: SourceConstraint,
        antialias: bool,
        /// Limits the draw to a rounded rect in local space, always with antialiasing.
        clip: Option<&'a RoundedRect>,
        opacity: f32,
        blend_mode: BlendMode,
    },
    /// At a seam where two copies touch, the filter reads the texels of the next copy. At a gap it reads transparent texels.
    DrawImageRepeated {
        texture: &'a Texture,
        /// Nothing is drawn if it is not a rect of whole texels inside the texture.
        source: Rect,
        tiling: Tiling,
        /// In local space.
        area: Rect,
        transform: Transform,
        filter: Filter,
        antialias: bool,
        clip: Option<&'a RoundedRect>,
        blend_mode: BlendMode,
    },
    DrawMaskedTexture {
        texture: &'a Texture,
        /// In texels.
        source: Rect,
        mask: &'a Texture,
        /// In texels of the mask.
        mask_source: Rect,
        kind: MaskKind,
        destination: Rect,
        transform: Transform,
        filter: Filter,
        opacity: f32,
    },
    Shadow(&'a Shadow<'a>),
    /// A blend mode that changes the destination under a transparent source, such as SourceIn, changes all the pixels in the scissor and clip.
    DrawFiltered(&'a FilteredTexture<'a>),
    /// A backdrop drawn from the target breaks the list. An explicit backdrop texture does not.
    BackdropFilter(&'a BackdropFilter<'a>),
}
