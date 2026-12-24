/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::builder::read_command;
use super::nested_records::span_bytes;
use crate::display_list_record_fields;
use libgfx_rust::*;
use libipc_rust::wire::{Decode, Encode};
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

// The layout of records and runs on the tape, which only Rust reads.
pub use super::tape::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum DisplayListCommandType {
    DrawGlyphRun,
    FillRect,
    PaintCaret,
    DrawScaledDecodedImageFrame,
    DrawRepeatedDecodedImageFrame,
    DrawRepeatedTile,
    DrawTiledDecodedImageFrame,
    DrawCompositedContext,
    DrawCanvas,
    DrawVideoFrame,
    PaintLinearGradient,
    PaintRadialGradient,
    PaintConicGradient,
    PaintOuterBoxShadow,
    PaintInnerBoxShadow,
    PaintPathBoxShadow,
    PaintTextShadow,
    FillRectWithRoundedCorners,
    FillRoundedRectRing,
    FillPath,
    StrokePath,
    DrawEllipse,
    DrawLine,
    BackdropFilterRegion,
    DrawRect,
    PaintVectorImage,
    DrawIsolatedGroup,
    DeclareMaskContent,
    CompositorWheelHitTestTarget,
    CompositorWheelHitTestTargetWithCornerRadii,
    CompositorMainThreadWheelEventRegion,
    CompositorScrollbar,
    CompositorBlockingWheelEventRegion,
    PaintScrollBar,
    CompositorNestedContextWheelRegion,
    Canvas2DFillPath,
    Canvas2DStrokePath,
    Canvas2DDrawGlyphRuns,
    Canvas2DClearRect,
    Canvas2DDrawImageFrame,
    Canvas2DDrawCanvas,
    Canvas2DDrawVideoFrame,
    Canvas2DSetTransform,
    Canvas2DSave,
    Canvas2DRestore,
    Canvas2DClipPath,
    Canvas2DReset,
    Canvas2DClearCanvas,
    Canvas2DPutImageFrame,
    Canvas2DPutPixels,
    Canvas2DSolidFillPath,
    Canvas2DSolidStrokePath,
}

impl DisplayListCommandType {
    pub const fn is_compositor_metadata(self) -> bool {
        matches!(
            self,
            Self::CompositorWheelHitTestTarget
                | Self::CompositorWheelHitTestTargetWithCornerRadii
                | Self::CompositorMainThreadWheelEventRegion
                | Self::CompositorScrollbar
                | Self::CompositorBlockingWheelEventRegion
                | Self::CompositorNestedContextWheelRegion
        )
    }

    /// A top-level record of this command is the only record of its run: a canvas, video, nested context, caret or
    /// scroll bar, which the compositor can give a layer of its own between the records around it.
    pub const fn is_alone_in_its_run(self) -> bool {
        matches!(
            self,
            Self::DrawCanvas
                | Self::DrawVideoFrame
                | Self::DrawCompositedContext
                | Self::PaintCaret
                | Self::PaintScrollBar
        )
    }

    /// A command of the stream of a 2D canvas, which the canvas replays against its own surface in recording order,
    /// under the state that the commands before it saved, transformed, clipped and restored. Such a command draws no
    /// known rect, and the display list of a page never holds one. Its name starts with "Canvas2D", and it comes after
    /// every other command.
    pub const fn is_canvas_2d(self) -> bool {
        self as u8 >= Self::Canvas2DFillPath as u8
    }
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct SpatialNodeIndex(pub u32);

// Indices into the clip and effect trees. `u32::MAX` is the absent node.
macro_rules! optional_node_index {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
        #[derive(Immutable, IntoBytes, TryFromBytes)]
        #[repr(transparent)]
        pub struct $name(pub u32);

        impl $name {
            pub const NONE: Self = Self(u32::MAX);

            pub const fn is_none(self) -> bool {
                self.0 == u32::MAX
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::NONE
            }
        }
    };
}

optional_node_index!(ClipNodeIndex);
optional_node_index!(EffectNodeIndex);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct ContextRef {
    pub spatial: SpatialNodeIndex,
    pub clip: ClipNodeIndex,
    pub effect: EffectNodeIndex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum ClipMode {
    #[default]
    Intersect,
    Difference,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ReplayClip {
    pub rect: FloatRect,
    pub corner_radii: CornerRadii,
    pub mode: ClipMode,
    /// Whether a pixel that the edge crosses is covered in part. Otherwise the edge follows whole pixels.
    pub anti_aliased: bool,
}

/// What a layer does to the colors of all that was drawn into it, before it is composited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LayerColorFilter {
    #[default]
    None,
    /// Inverts the lightness as force dark does for an image, which the layer holds the whole of.
    ForceDarkImage,
    /// Leaves of each pixel only its lightness, as its alpha.
    LuminanceToAlpha,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct ReplayLayer {
    pub opacity: f32,
    pub blend_mode: CompositingAndBlendingOperator,
    pub filter_bytes: *const u8,
    pub filter_bytes_size: usize,
    pub backdrop_filter_bytes: *const u8,
    pub backdrop_filter_bytes_size: usize,
    pub backdrop_region: IntRect,
    pub backdrop_corner_radii: CornerRadii,
    /// The color the backdrop is read over, transparent unless the parent layer is the root isolation layer.
    pub backdrop_base_color: Color,
    /// Where a blur() in the backdrop filter mirrors: the border box of the box, in the effect's space. The clips around
    /// the box clip what the filter draws, not where it mirrors. None when the filter holds no such blur.
    pub backdrop_blur_edge: OptionalFloatRect,
    /// The same for as long as the effect's filters are, which lets a painter keep what it builds from them. Zero
    /// where nothing tells that, and a painter keeps nothing.
    pub filter_cache_key: u64,
    /// Bounds of everything replay draws into the layer, in the effect's space, when known.
    pub content_bounds: OptionalFloatRect,
    pub color_filter: LayerColorFilter,
    /// Whether a layer that masks this one is composited into it before it is popped, which takes away from all that
    /// it holds, its backdrop included.
    pub is_masked: bool,
    pub draws_content_onto_canvas_below: bool,
    /// The layer only filters one source-over image sampled without interpolation. A painter that can
    /// apply the filter to the image directly can draw it without an intermediate surface.
    pub filters_single_image: bool,
    /// Where it has a color, the layer draws only the shadow of what it holds, offset and blurred in its coordinates.
    pub shadow_color: OptionalColor,
    pub shadow_offset: FloatPoint,
    pub shadow_sigma: f32,
}

impl Default for ReplayLayer {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter_bytes: std::ptr::null(),
            filter_bytes_size: 0,
            backdrop_filter_bytes: std::ptr::null(),
            backdrop_filter_bytes_size: 0,
            backdrop_region: IntRect::default(),
            backdrop_corner_radii: CornerRadii::default(),
            backdrop_base_color: Color::TRANSPARENT,
            backdrop_blur_edge: OptionalFloatRect::none(),
            filter_cache_key: 0,
            content_bounds: OptionalFloatRect::none(),
            color_filter: LayerColorFilter::None,
            is_masked: false,
            draws_content_onto_canvas_below: false,
            filters_single_image: false,
            shadow_color: OptionalColor::none(),
            shadow_offset: FloatPoint::default(),
            shadow_sigma: 0.0,
        }
    }
}

impl ContextRef {
    pub const fn spatial_only(spatial: SpatialNodeIndex) -> Self {
        Self {
            spatial,
            clip: ClipNodeIndex::NONE,
            effect: EffectNodeIndex::NONE,
        }
    }
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct FontResourceId(pub u64);

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct ImageFrameResourceId(pub u64);

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct VideoSinkHandle(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Immutable, IntoBytes, TryFromBytes)]
#[repr(transparent)]
pub struct DisplayListResourceId(pub u64);

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct CanvasId(pub u64);

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Encode,
    Decode,
    Immutable,
    IntoBytes,
    TryFromBytes,
)]
#[repr(transparent)]
pub struct CompositorContextId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[repr(transparent)]
pub struct UniqueNodeId(pub i64);

pub const VISUAL_VIEWPORT_NODE_INDEX: SpatialNodeIndex = SpatialNodeIndex(0);

macro_rules! optional_value {
    ($name:ident($value:ty), none: $none:expr) => {
        impl $name {
            pub const fn none() -> Self {
                Self {
                    value: $none,
                    has_value: false,
                }
            }
            pub const fn some(value: $value) -> Self {
                Self {
                    value,
                    has_value: true,
                }
            }
            pub fn get(self) -> Option<$value> {
                self.has_value.then_some(self.value)
            }
        }

        impl From<Option<$value>> for $name {
            fn from(value: Option<$value>) -> Self {
                match value {
                    Some(value) => Self::some(value),
                    None => Self::none(),
                }
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct OptionalFloatRect {
    pub value: FloatRect,
    pub has_value: bool,
}
optional_value!(OptionalFloatRect(FloatRect), none: FloatRect::new(0.0, 0.0, 0.0, 0.0));

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct OptionalColor {
    pub value: Color,
    pub has_value: bool,
}
optional_value!(OptionalColor(Color), none: Color(0));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct DisplayListDataSpan {
    // Offset into the command payload containing this span.
    pub offset: u32,
    pub size: u32,
}

impl DisplayListDataSpan {
    pub const fn is_empty(self) -> bool {
        self.size == 0
    }
}

/// An sRGB color whose components can be outside of the range from 0 to 1, as they are for a color outside of its gamut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct UnclampedColor {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DisplayListGradientColorStops {
    pub colors: DisplayListDataSpan,
    /// Each color as an [`UnclampedColor`], where some of them are outside of the sRGB gamut. Otherwise empty.
    pub unclamped_colors: DisplayListDataSpan,
    pub positions: DisplayListDataSpan,
    pub repeating: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct DisplayListGlyph {
    pub position: FloatPoint,
    pub glyph_id: u32,
}
display_list_record_fields!(DisplayListGlyph { position, glyph_id });

impl From<text_layout::PlacedGlyph> for DisplayListGlyph {
    fn from(placed: text_layout::PlacedGlyph) -> Self {
        Self {
            position: FloatPoint {
                x: placed.x,
                y: placed.y,
            },
            glyph_id: u32::from(placed.glyph.glyph_id),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum PathPaintKind {
    #[default]
    Color,
    LinearGradient,
    RadialGradient,
    Pattern,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum DisplayListGradientSpreadMethod {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PathGradient {
    pub transform: AffineTransform,
    pub start_point: FloatPoint,
    pub start_radius: f32,
    pub end_point: FloatPoint,
    pub end_radius: f32,
    pub color_stops: DisplayListGradientColorStops,
    pub spread_method: DisplayListGradientSpreadMethod,
    pub color_space: InterpolationColorSpace,
}
display_list_record_fields!(PathGradient {
    transform,
    start_point,
    start_radius,
    end_point,
    end_radius,
    color_stops,
    spread_method,
    color_space
});

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PathPattern {
    pub tile: DisplayListDataSpan,
    pub tile_rect: FloatRect,
    pub content_scale: FloatSize,
    pub transform: AffineTransform,
}
display_list_record_fields!(PathPattern {
    tile,
    tile_rect,
    content_scale = FloatSize {
        width: 1.0,
        height: 1.0
    },
    transform
});

/// What paints a path: a color, or the gradient or pattern that follows the command in its payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PathPaint {
    pub kind: PathPaintKind,
    pub color: Color,
    /// A `PathGradient` or a `PathPattern`, as `kind` says. Empty for a color.
    pub style: DisplayListDataSpan,
}

pub enum PathPaintStyle {
    Color(Color),
    LinearGradient(PathGradient),
    RadialGradient(PathGradient),
    Pattern(PathPattern),
}

impl PathPaint {
    pub fn with_color(color: Color) -> Self {
        Self {
            color,
            ..Self::default()
        }
    }

    /// Reads the paint out of the payload of the command that holds it.
    pub fn read_style(self, payload: &[u8]) -> PathPaintStyle {
        let style = span_bytes(payload, self.style);
        match self.kind {
            PathPaintKind::Color => PathPaintStyle::Color(self.color),
            PathPaintKind::LinearGradient => PathPaintStyle::LinearGradient(read_command(style)),
            PathPaintKind::RadialGradient => PathPaintStyle::RadialGradient(read_command(style)),
            PathPaintKind::Pattern => PathPaintStyle::Pattern(read_command(style)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct Repeat {
    pub x: bool,
    pub y: bool,
}
display_list_record_fields!(Repeat { x, y });

/// How a draw blends: with what is already painted, or with an opaque color of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct Blend {
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    /// Transparent where the draw blends with what is already painted.
    pub isolated_backdrop_color: Color,
}
display_list_record_fields!(Blend {
    compositing_and_blending_operator,
    isolated_backdrop_color = Color::TRANSPARENT
});

impl Blend {
    pub const NORMAL: Self = Self::with_destination(CompositingAndBlendingOperator::Normal);

    pub const fn with_destination(compositing_and_blending_operator: CompositingAndBlendingOperator) -> Self {
        Self {
            compositing_and_blending_operator,
            isolated_backdrop_color: Color::TRANSPARENT,
        }
    }

    pub fn isolated_backdrop_color(self) -> Option<Color> {
        (self.isolated_backdrop_color.alpha() != 0).then_some(self.isolated_backdrop_color)
    }

    /// The operator the draw applies to its destination, or none where it blends with a backdrop of its own.
    pub fn destination_operator(self) -> Option<CompositingAndBlendingOperator> {
        self.isolated_backdrop_color()
            .is_none()
            .then_some(self.compositing_and_blending_operator)
    }
}

/// The bytes of a command go on a tape that is hashed and sent to another process, so a command has no padding, which
/// `IntoBytes` checks.
pub trait DisplayListCommand: Copy + Immutable + IntoBytes + TryFromBytes + super::record_fields::RecordFields {
    const COMMAND_TYPE: DisplayListCommandType;
    // Encloses everything the command draws. Only compositor metadata, which draws nothing, and the commands of the
    // canvas 2D stream, which draw under state that only replay knows, have none.
    fn bounding_rect(&self) -> Option<IntRect> {
        const {
            assert!(
                Self::COMMAND_TYPE.is_compositor_metadata() || Self::COMMAND_TYPE.is_canvas_2d(),
                "a draw command must report its bounding rect"
            );
        };
        None
    }
}

pub trait CommandStructVisitor {
    type Output;
    fn visit<C: DisplayListCommand>(self) -> Self::Output;
}

/// Hands `visitor` the command struct of `command_type`.
pub fn visit_command_struct<V: CommandStructVisitor>(command_type: DisplayListCommandType, visitor: V) -> V::Output {
    use DisplayListCommandType as T;
    match command_type {
        T::DrawGlyphRun => visitor.visit::<DrawGlyphRun>(),
        T::FillRect => visitor.visit::<FillRect>(),
        T::PaintCaret => visitor.visit::<PaintCaret>(),
        T::DrawScaledDecodedImageFrame => visitor.visit::<DrawScaledDecodedImageFrame>(),
        T::DrawRepeatedDecodedImageFrame => visitor.visit::<DrawRepeatedDecodedImageFrame>(),
        T::DrawRepeatedTile => visitor.visit::<DrawRepeatedTile>(),
        T::DrawTiledDecodedImageFrame => visitor.visit::<DrawTiledDecodedImageFrame>(),
        T::DrawCompositedContext => visitor.visit::<DrawCompositedContext>(),
        T::DrawCanvas => visitor.visit::<DrawCanvas>(),
        T::DrawVideoFrame => visitor.visit::<DrawVideoFrame>(),
        T::PaintLinearGradient => visitor.visit::<PaintLinearGradient>(),
        T::PaintRadialGradient => visitor.visit::<PaintRadialGradient>(),
        T::PaintConicGradient => visitor.visit::<PaintConicGradient>(),
        T::PaintOuterBoxShadow => visitor.visit::<PaintOuterBoxShadow>(),
        T::PaintInnerBoxShadow => visitor.visit::<PaintInnerBoxShadow>(),
        T::PaintPathBoxShadow => visitor.visit::<PaintPathBoxShadow>(),
        T::PaintTextShadow => visitor.visit::<PaintTextShadow>(),
        T::FillRectWithRoundedCorners => visitor.visit::<FillRectWithRoundedCorners>(),
        T::FillRoundedRectRing => visitor.visit::<FillRoundedRectRing>(),
        T::FillPath => visitor.visit::<FillPath>(),
        T::StrokePath => visitor.visit::<StrokePath>(),
        T::DrawEllipse => visitor.visit::<DrawEllipse>(),
        T::DrawLine => visitor.visit::<DrawLine>(),
        T::BackdropFilterRegion => visitor.visit::<BackdropFilterRegion>(),
        T::DrawRect => visitor.visit::<DrawRect>(),
        T::PaintVectorImage => visitor.visit::<PaintVectorImage>(),
        T::DrawIsolatedGroup => visitor.visit::<DrawIsolatedGroup>(),
        T::DeclareMaskContent => visitor.visit::<DeclareMaskContent>(),
        T::CompositorWheelHitTestTarget => visitor.visit::<CompositorWheelHitTestTarget>(),
        T::CompositorWheelHitTestTargetWithCornerRadii => {
            visitor.visit::<CompositorWheelHitTestTargetWithCornerRadii>()
        }
        T::CompositorMainThreadWheelEventRegion => visitor.visit::<CompositorMainThreadWheelEventRegion>(),
        T::CompositorScrollbar => visitor.visit::<CompositorScrollbar>(),
        T::CompositorBlockingWheelEventRegion => visitor.visit::<CompositorBlockingWheelEventRegion>(),
        T::PaintScrollBar => visitor.visit::<PaintScrollBar>(),
        T::CompositorNestedContextWheelRegion => visitor.visit::<CompositorNestedContextWheelRegion>(),
        T::Canvas2DSolidFillPath => visitor.visit::<Canvas2DSolidFillPath>(),
        T::Canvas2DFillPath => visitor.visit::<Canvas2DFillPath>(),
        T::Canvas2DSolidStrokePath => visitor.visit::<Canvas2DSolidStrokePath>(),
        T::Canvas2DStrokePath => visitor.visit::<Canvas2DStrokePath>(),
        T::Canvas2DDrawGlyphRuns => visitor.visit::<Canvas2DDrawGlyphRuns>(),
        T::Canvas2DClearRect => visitor.visit::<Canvas2DClearRect>(),
        T::Canvas2DDrawImageFrame => visitor.visit::<Canvas2DDrawImageFrame>(),
        T::Canvas2DDrawCanvas => visitor.visit::<Canvas2DDrawCanvas>(),
        T::Canvas2DDrawVideoFrame => visitor.visit::<Canvas2DDrawVideoFrame>(),
        T::Canvas2DSetTransform => visitor.visit::<Canvas2DSetTransform>(),
        T::Canvas2DSave => visitor.visit::<Canvas2DSave>(),
        T::Canvas2DRestore => visitor.visit::<Canvas2DRestore>(),
        T::Canvas2DClipPath => visitor.visit::<Canvas2DClipPath>(),
        T::Canvas2DReset => visitor.visit::<Canvas2DReset>(),
        T::Canvas2DClearCanvas => visitor.visit::<Canvas2DClearCanvas>(),
        T::Canvas2DPutImageFrame => visitor.visit::<Canvas2DPutImageFrame>(),
        T::Canvas2DPutPixels => visitor.visit::<Canvas2DPutPixels>(),
    }
}

macro_rules! display_list_command_drawing_no_known_rect {
    ($name:ident) => {
        impl DisplayListCommand for $name {
            const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::$name;
        }
    };
}

pub fn command_bounding_rect_computed_from_payload(
    command_type: DisplayListCommandType,
    payload: &[u8],
) -> Option<IntRect> {
    struct BoundingRect<'a>(&'a [u8]);
    impl CommandStructVisitor for BoundingRect<'_> {
        type Output = Option<IntRect>;
        fn visit<C: DisplayListCommand>(self) -> Option<IntRect> {
            read_command::<C>(self.0).bounding_rect()
        }
    }
    visit_command_struct(command_type, BoundingRect(payload))
}

/// The `-webkit-font-smoothing` that glyphs are drawn with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum FontSmoothing {
    #[default]
    Auto,
    None,
    Antialiased,
    SubpixelAntialiased,
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawGlyphRun {
    /// Zero fills the glyphs; a positive device-pixel width strokes their outlines.
    pub stroke_width: f32,
    pub font_id: FontResourceId,
    pub glyphs: DisplayListDataSpan,
    pub rect: IntRect,
    pub glyph_bounding_rect: IntRect,
    pub translation: FloatPoint,
    pub scale: f32,
    /// How much the glyphs and their positions are drawn narrower than they are shaped.
    pub horizontal_scale: f32,
    pub color: Color,
    pub orientation: GlyphRunOrientation,
    pub font_smoothing: FontSmoothing,
}
display_list_record_fields!(DrawGlyphRun {
    stroke_width,
    font_id,
    glyphs,
    rect,
    glyph_bounding_rect,
    translation,
    scale = 1.0,
    horizontal_scale = 1.0,
    color,
    orientation,
    font_smoothing
});

impl DisplayListCommand for DrawGlyphRun {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawGlyphRun;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.glyph_bounding_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct FillRect {
    pub rect: IntRect,
    pub color: Color,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub background_color_animation_effect: EffectNodeIndex,
}
display_list_record_fields!(FillRect {
    rect,
    color,
    compositing_and_blending_operator,
    background_color_animation_effect
});

impl DisplayListCommand for FillRect {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::FillRect;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintCaret {
    pub rect: IntRect,
    pub color: Color,
    pub blink_cycle_start_time_ns: i64,
    pub should_blink: bool,
}
display_list_record_fields!(PaintCaret {
    rect,
    color,
    blink_cycle_start_time_ns,
    should_blink
});

impl DisplayListCommand for PaintCaret {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintCaret;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawScaledDecodedImageFrame {
    pub dst_rect: FloatRect,
    /// Empty where the whole image is drawn.
    pub src_rect: FloatRect,
    pub frame_id: ImageFrameResourceId,
    pub scaling_mode: ScalingMode,
    pub blend: Blend,
    pub apply_force_dark: bool,
    /// The image is drawn as a background fill, which force-dark inverts only when it's light.
    pub force_dark_as_fill: bool,
}
display_list_record_fields!(DrawScaledDecodedImageFrame {
    dst_rect,
    src_rect,
    frame_id,
    scaling_mode,
    blend,
    apply_force_dark,
    force_dark_as_fill
});

impl DrawScaledDecodedImageFrame {
    /// The part of the image that is drawn, or none for the whole image.
    pub fn src_rect(&self) -> Option<FloatRect> {
        (!self.src_rect.is_empty()).then_some(self.src_rect)
    }
}

impl DisplayListCommand for DrawScaledDecodedImageFrame {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawScaledDecodedImageFrame;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.dst_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawRepeatedDecodedImageFrame {
    pub dst_rect: FloatRect,
    pub tile_step: FloatSize,
    pub clip_rect: IntRect,
    pub frame_id: ImageFrameResourceId,
    pub scaling_mode: ScalingMode,
    pub repeat: Repeat,
    pub blend: Blend,
    pub apply_force_dark: bool,
    /// The image is drawn as a background fill, which force-dark inverts only when it's light.
    pub force_dark_as_fill: bool,
}
display_list_record_fields!(DrawRepeatedDecodedImageFrame {
    dst_rect,
    tile_step,
    clip_rect,
    frame_id,
    scaling_mode,
    repeat,
    blend,
    apply_force_dark,
    force_dark_as_fill
});

impl DisplayListCommand for DrawRepeatedDecodedImageFrame {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawRepeatedDecodedImageFrame;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.clip_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawRepeatedTile {
    pub dst_rect: FloatRect,
    pub clip_rect: IntRect,
    pub tile_size: IntSize,
    pub tile_step: FloatSize,
    // Tile records paint into a raster of tile_size, with its origin at (0, 0).
    pub tile: DisplayListDataSpan,
    pub scaling_mode: ScalingMode,
    pub blend: Blend,
    pub repeat: Repeat,
}
display_list_record_fields!(DrawRepeatedTile {
    dst_rect,
    clip_rect,
    tile_size,
    tile_step,
    tile,
    scaling_mode,
    blend,
    repeat
});

impl DisplayListCommand for DrawRepeatedTile {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawRepeatedTile;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.clip_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawTiledDecodedImageFrame {
    pub tile_rect: FloatRect,
    pub painted_rect: FloatRect,
    pub src_rect: FloatRect,
    pub tile_step: FloatSize,
    pub frame_id: ImageFrameResourceId,
    pub scaling_mode: ScalingMode,
    pub repeat: Repeat,
    pub apply_force_dark: bool,
}
display_list_record_fields!(DrawTiledDecodedImageFrame {
    tile_rect,
    painted_rect,
    src_rect,
    tile_step,
    frame_id,
    scaling_mode,
    repeat,
    apply_force_dark
});

impl DisplayListCommand for DrawTiledDecodedImageFrame {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawTiledDecodedImageFrame;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.painted_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawCompositedContext {
    pub dst_rect: FloatRect,
    pub child_context_id: CompositorContextId,
    pub scaling_mode: ScalingMode,
    pub spatial_node_index: SpatialNodeIndex,
    pub snap_origin_if_untransformed: bool,
}
display_list_record_fields!(DrawCompositedContext {
    dst_rect,
    child_context_id,
    scaling_mode,
    spatial_node_index,
    snap_origin_if_untransformed
});

impl DisplayListCommand for DrawCompositedContext {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawCompositedContext;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.dst_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawCanvas {
    pub dst_rect: IntRect,
    pub canvas_id: CanvasId,
    pub scaling_mode: ScalingMode,
}
display_list_record_fields!(DrawCanvas {
    dst_rect,
    canvas_id,
    scaling_mode
});

impl DisplayListCommand for DrawCanvas {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawCanvas;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.dst_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawVideoFrame {
    pub dst_rect: IntRect,
    pub video_sink_handle: VideoSinkHandle,
    pub scaling_mode: ScalingMode,
}
display_list_record_fields!(DrawVideoFrame {
    dst_rect,
    video_sink_handle,
    scaling_mode
});

impl DisplayListCommand for DrawVideoFrame {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawVideoFrame;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.dst_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintLinearGradient {
    pub gradient_rect: FloatRect,
    pub gradient_angle: f32,
    pub color_stops: DisplayListGradientColorStops,
    pub first_stop_position: f32,
    pub repeat_length: f32,
    pub interpolation_method: GradientInterpolationMethod,
    pub blend: Blend,
}
display_list_record_fields!(PaintLinearGradient {
    gradient_rect,
    gradient_angle,
    color_stops,
    first_stop_position,
    repeat_length,
    interpolation_method,
    blend
});

impl DisplayListCommand for PaintLinearGradient {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintLinearGradient;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.gradient_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintOuterBoxShadow {
    pub color: Color,
    pub blur_radius: f32,
    pub device_content_rect: IntRect,
    pub content_corner_radii: CornerRadii,
    pub shadow_rect: IntRect,
    pub shadow_corner_radii: CornerRadii,
}
display_list_record_fields!(PaintOuterBoxShadow {
    color,
    blur_radius,
    device_content_rect,
    content_corner_radii,
    shadow_rect,
    shadow_corner_radii
});

impl DisplayListCommand for PaintOuterBoxShadow {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintOuterBoxShadow;
    fn bounding_rect(&self) -> Option<IntRect> {
        let blur_margin = i64::from((self.blur_radius * 2.0).ceil() as i32);
        let rect = self.shadow_rect;
        Some(int_rect_of_edges_within_record_bounds_limit(
            i64::from(rect.x) - blur_margin,
            i64::from(rect.y) - blur_margin,
            i64::from(rect.x) + i64::from(rect.width) + blur_margin,
            i64::from(rect.y) + i64::from(rect.height) + blur_margin,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintInnerBoxShadow {
    pub color: Color,
    pub blur_radius: f32,
    pub device_content_rect: IntRect,
    pub content_corner_radii: CornerRadii,
    pub outer_shadow_rect: IntRect,
    pub inner_shadow_rect: IntRect,
    pub inner_shadow_corner_radii: CornerRadii,
}
display_list_record_fields!(PaintInnerBoxShadow {
    color,
    blur_radius,
    device_content_rect,
    content_corner_radii,
    outer_shadow_rect,
    inner_shadow_rect,
    inner_shadow_corner_radii
});

impl DisplayListCommand for PaintInnerBoxShadow {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintInnerBoxShadow;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.device_content_rect)
    }
}

/// A box shadow of a box whose shape is a path: an outer shadow drawn outside the shape, or an inner one drawn inside
/// it. The shadow's shape is the box's shape grown by the spread distance for an outer shadow, or what lies outside
/// the box's shape shrunk by it for an inner one, moved by the offset. When the spread shadow shape path is not empty,
/// it is the box's shape grown or shrunk by the spread distance, so the player does not have to compute that.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintPathBoxShadow {
    pub color: Color,
    pub blur_radius: f32,
    pub spread_distance: f32,
    pub offset: FloatPoint,
    pub shape_path_bounding_rect: FloatRect,
    pub shape_path_data: DisplayListDataSpan,
    pub spread_shadow_shape_path_data: DisplayListDataSpan,
    pub inner: bool,
}
display_list_record_fields!(PaintPathBoxShadow {
    color,
    blur_radius,
    spread_distance,
    offset,
    shape_path_bounding_rect,
    shape_path_data,
    spread_shadow_shape_path_data,
    inner
});

impl DisplayListCommand for PaintPathBoxShadow {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintPathBoxShadow;
    fn bounding_rect(&self) -> Option<IntRect> {
        let shape_rect = enclosing_int_rect(self.shape_path_bounding_rect);
        if self.inner {
            return Some(shape_rect);
        }
        // NB: A spread shadow shape lies within the shape's bounds grown by the spread. Otherwise, the player grows the
        //     shape by the outline of a miter-joined stroke, whose miters reach out to Skia's default miter limit of 4
        //     times half the stroke width, so up to 4 times the spread at sharp corners.
        const MITER_LIMIT: f32 = 4.0;
        let spread_reach = if self.spread_shadow_shape_path_data.is_empty() {
            self.spread_distance.max(0.0) * MITER_LIMIT
        } else {
            self.spread_distance.max(0.0)
        };
        let margin = spread_reach.ceil() as i64 + i64::from((self.blur_radius * 2.0).ceil() as i32);
        let left = i64::from(shape_rect.x) - margin + self.offset.x.floor() as i64;
        let top = i64::from(shape_rect.y) - margin + self.offset.y.floor() as i64;
        Some(int_rect_of_edges_within_record_bounds_limit(
            left,
            top,
            left + i64::from(shape_rect.width) + 2 * margin + 1,
            top + i64::from(shape_rect.height) + 2 * margin + 1,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct TextShadowLayer {
    // Added to the glyph run's translation.
    pub offset: FloatPoint,
    // Added to the glyph run's rect, which is the rotation pivot of vertical text.
    pub rounded_offset: IntPoint,
    pub blur_radius: f32,
    pub color: Color,
}
display_list_record_fields!(TextShadowLayer {
    offset,
    rounded_offset,
    blur_radius,
    color
});

// Every text-shadow layer of one glyph run, in painting order (the bottom-most layer first).
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintTextShadow {
    pub font_id: FontResourceId,
    pub glyphs: DisplayListDataSpan,
    pub layers: DisplayListDataSpan,
    pub shadows_bounding_rect: IntRect,
    pub rect: IntRect,
    pub translation: FloatPoint,
    pub scale: f32,
    /// How much the glyphs and their positions are drawn narrower than they are shaped.
    pub horizontal_scale: f32,
    pub orientation: GlyphRunOrientation,
    pub font_smoothing: FontSmoothing,
}
display_list_record_fields!(PaintTextShadow {
    font_id,
    glyphs,
    layers,
    shadows_bounding_rect,
    rect,
    translation,
    scale = 1.0,
    horizontal_scale = 1.0,
    orientation,
    font_smoothing
});

impl DisplayListCommand for PaintTextShadow {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintTextShadow;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.shadows_bounding_rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct FillRectWithRoundedCorners {
    pub rect: IntRect,
    pub color: Color,
    pub corner_radii: CornerRadii,
    pub background_color_animation_effect: EffectNodeIndex,
}
display_list_record_fields!(FillRectWithRoundedCorners {
    rect,
    color,
    corner_radii,
    background_color_animation_effect
});

impl DisplayListCommand for FillRectWithRoundedCorners {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::FillRectWithRoundedCorners;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

/// The band between a rounded rect and the same rect shrunk by an edge width on each side, with each corner
/// of the inner outline keeping the outer radius minus the widths of its two adjacent edges (square once
/// either reaches zero). This is the shape of a uniformly colored CSS border, painted in one draw.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct FillRoundedRectRing {
    pub rect: IntRect,
    pub corner_radii: CornerRadii,
    pub top_width: i32,
    pub right_width: i32,
    pub bottom_width: i32,
    pub left_width: i32,
    pub color: Color,
}
display_list_record_fields!(FillRoundedRectRing {
    rect,
    corner_radii,
    top_width,
    right_width,
    bottom_width,
    left_width,
    color
});

impl FillRoundedRectRing {
    /// The widths of the top, right, bottom and left edges, each cut to what the rect holds besides the edge across from
    /// it.
    pub fn widths_within_rect(&self) -> [i32; 4] {
        let top = self.top_width.clamp(0, self.rect.height.max(0));
        let bottom = self.bottom_width.clamp(0, (self.rect.height - top).max(0));
        let left = self.left_width.clamp(0, self.rect.width.max(0));
        let right = self.right_width.clamp(0, (self.rect.width - left).max(0));
        [top, right, bottom, left]
    }

    /// The rect inside the inner edge of the ring as if its corners were square, which the ring leaves unfilled. None
    /// where it lies past the coordinates a rect holds.
    pub fn unfilled_inner_rect(&self) -> Option<IntRect> {
        let [top, right, bottom, left] = self.widths_within_rect();
        Some(IntRect::new(
            self.rect.x.checked_add(left)?,
            self.rect.y.checked_add(top)?,
            self.rect.width - left - right,
            self.rect.height - top - bottom,
        ))
    }
}

impl DisplayListCommand for FillRoundedRectRing {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::FillRoundedRectRing;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct FillPath {
    pub path_bounding_rect: FloatRect,
    pub path_data: DisplayListDataSpan,
    pub opacity: f32,
    pub paint: PathPaint,
    pub winding_rule: WindingRule,
    pub should_anti_alias: ShouldAntiAlias,
}
display_list_record_fields!(FillPath {
    path_bounding_rect,
    path_data,
    opacity = 1.0,
    paint,
    winding_rule,
    should_anti_alias
});

impl DisplayListCommand for FillPath {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::FillPath;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.path_bounding_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct StrokePath {
    pub cap_style: CapStyle,
    pub join_style: JoinStyle,
    pub miter_limit: f32,
    pub dash_array: DisplayListDataSpan,
    pub dash_offset: f32,
    pub path_bounding_rect: FloatRect,
    pub path_data: DisplayListDataSpan,
    pub opacity: f32,
    pub paint: PathPaint,
    pub thickness: f32,
    pub should_anti_alias: ShouldAntiAlias,
}
display_list_record_fields!(StrokePath {
    cap_style,
    join_style,
    miter_limit = 4.0,
    dash_array,
    dash_offset,
    path_bounding_rect,
    path_data,
    opacity = 1.0,
    paint,
    thickness,
    should_anti_alias
});

impl DisplayListCommand for StrokePath {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::StrokePath;
    // The path bounding rect reaches half the thickness past the path, as far as round and bevel
    // joins and butt and round caps paint. Miter joins reach out to the miter limit times that, and
    // the corners of square caps reach out diagonally.
    fn bounding_rect(&self) -> Option<IntRect> {
        let mut reach_multiplier: f32 = 1.0;
        if matches!(self.join_style, JoinStyle::Miter) {
            reach_multiplier = reach_multiplier.max(self.miter_limit);
        }
        if matches!(self.cap_style, CapStyle::Square) {
            reach_multiplier = reach_multiplier.max(std::f32::consts::SQRT_2);
        }
        let reach_past_path_bounding_rect = self.thickness / 2.0 * (reach_multiplier - 1.0);
        Some(enclosing_int_rect(self.path_bounding_rect.inflated(
            2.0 * reach_past_path_bounding_rect,
            2.0 * reach_past_path_bounding_rect,
        )))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawEllipse {
    pub rect: IntRect,
    pub color: Color,
    pub thickness: i32,
}
display_list_record_fields!(DrawEllipse { rect, color, thickness });

impl DisplayListCommand for DrawEllipse {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawEllipse;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawLine {
    pub color: Color,
    pub from: IntPoint,
    pub to: IntPoint,
    pub thickness: i32,
    pub style: LineStyle,
}
display_list_record_fields!(DrawLine {
    color,
    from,
    to,
    thickness,
    style
});

impl DisplayListCommand for DrawLine {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawLine;
    fn bounding_rect(&self) -> Option<IntRect> {
        let thickness = i64::from(self.thickness);
        let left = i64::from(self.from.x.min(self.to.x)) - thickness / 2;
        let top = i64::from(self.from.y.min(self.to.y)) - thickness / 2;
        Some(int_rect_of_edges_within_record_bounds_limit(
            left,
            top,
            left + (i64::from(self.from.x) - i64::from(self.to.x)).abs() + thickness,
            top + (i64::from(self.from.y) - i64::from(self.to.y)).abs() + thickness,
        ))
    }
}

// The backdrop filter is applied by the effect the box records under. This command holds the box's
// place in paint order, so the effect is entered there even when the box paints nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct BackdropFilterRegion {
    pub rect: IntRect,
}
display_list_record_fields!(BackdropFilterRegion { rect });

impl DisplayListCommand for BackdropFilterRegion {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::BackdropFilterRegion;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawRect {
    pub rect: IntRect,
    pub color: Color,
}
display_list_record_fields!(DrawRect { rect, color });

impl DisplayListCommand for DrawRect {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawRect;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintRadialGradient {
    pub start_radius: f32,
    pub end_radius: f32,
    pub rect: IntRect,
    pub color_stops: DisplayListGradientColorStops,
    pub interpolation_method: GradientInterpolationMethod,
    pub center: FloatPoint,
    pub size: FloatSize,
    pub blend: Blend,
}
display_list_record_fields!(PaintRadialGradient {
    start_radius,
    end_radius,
    rect,
    color_stops,
    interpolation_method,
    center,
    size,
    blend
});

impl DisplayListCommand for PaintRadialGradient {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintRadialGradient;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintConicGradient {
    pub rect: IntRect,
    pub start_angle: f32,
    pub color_stops: DisplayListGradientColorStops,
    pub first_stop_position: f32,
    pub repeat_length: f32,
    pub interpolation_method: GradientInterpolationMethod,
    pub position: FloatPoint,
    pub blend: Blend,
}
display_list_record_fields!(PaintConicGradient {
    rect,
    start_angle,
    color_stops,
    first_stop_position,
    repeat_length,
    interpolation_method,
    position,
    blend
});

impl DisplayListCommand for PaintConicGradient {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintConicGradient;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

// Paints the records an SVG image's document was recorded as, scaled from the size they were recorded at into `rect`.
// The records name no visual context of their own and sit in this command's payload. The process that records a tape
// leaves them out and names them by `vector_image_id` until it sends the tape, so that a tape it keeps does not hold a
// copy of the image for each place that draws it.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintVectorImage {
    pub vector_image_id: DisplayListResourceId,
    pub rect: FloatRect,
    pub recorded_size: IntSize,
    pub records: DisplayListDataSpan,
    // Whether a raster of the records can differ from replaying them in place: they draw content that changes under
    // them.
    pub requires_direct_replay: bool,
    // Whether force-dark inverts the image where a sample of it comes out as an icon or line art.
    pub apply_force_dark: bool,
}
display_list_record_fields!(PaintVectorImage {
    vector_image_id,
    rect,
    recorded_size,
    records,
    requires_direct_replay,
    apply_force_dark
});

impl DisplayListCommand for PaintVectorImage {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintVectorImage;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.rect))
    }
}

// Plays the content records inside an internally scoped saveLayer that carries
// the group's opacity, blend and filter, optionally masked by a second run of
// records composited with DestinationIn, so a group that must not blend with
// the canvas needs no clips or effects. Both runs are recorded in place inside
// this command's payload under its context.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DrawIsolatedGroup {
    pub clip_rect: FloatRect,
    pub content: DisplayListDataSpan,
    pub mask: DisplayListDataSpan,
    pub filter: DisplayListDataSpan,
    pub opacity: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub mask_kind: MaskKind,
}
display_list_record_fields!(DrawIsolatedGroup {
    clip_rect,
    content,
    mask,
    filter,
    opacity = 1.0,
    compositing_and_blending_operator,
    mask_kind
});

impl DisplayListCommand for DrawIsolatedGroup {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DrawIsolatedGroup;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(enclosing_int_rect(self.clip_rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct DeclareMaskContent {
    pub rect: IntRect,
    pub effect: EffectNodeIndex,
    pub content: DisplayListDataSpan,
}
display_list_record_fields!(DeclareMaskContent { rect, effect, content });

impl DisplayListCommand for DeclareMaskContent {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::DeclareMaskContent;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(self.rect)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorBlockingWheelEventRegion {
    pub rect: FloatRect,
}
display_list_record_fields!(CompositorBlockingWheelEventRegion { rect });
display_list_command_drawing_no_known_rect!(CompositorBlockingWheelEventRegion);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorWheelHitTestTarget {
    pub target_scroll_node_index: SpatialNodeIndex,
    pub rect: FloatRect,
}
display_list_record_fields!(CompositorWheelHitTestTarget {
    target_scroll_node_index,
    rect
});
display_list_command_drawing_no_known_rect!(CompositorWheelHitTestTarget);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorWheelHitTestTargetWithCornerRadii {
    pub target_scroll_node_index: SpatialNodeIndex,
    pub rect: FloatRect,
    pub corner_radii: CornerRadii,
}
display_list_record_fields!(CompositorWheelHitTestTargetWithCornerRadii {
    target_scroll_node_index,
    rect,
    corner_radii
});
display_list_command_drawing_no_known_rect!(CompositorWheelHitTestTargetWithCornerRadii);

/// Where a nested context is painted: its content box, clipped to the rounded padding edge. The compositor can hand a
/// wheel inside both `rect` and `viewport_rect` that nothing painted later covers to the nested context's own scroll
/// nodes. The viewport of the nested context is drawn over `viewport_rect`, which may be smaller than `rect` or reach
/// out of it.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorNestedContextWheelRegion {
    pub rect: FloatRect,
    pub viewport_rect: FloatRect,
    pub corner_radii: CornerRadii,
    pub child_context_id: CompositorContextId,
}
display_list_record_fields!(CompositorNestedContextWheelRegion {
    rect,
    viewport_rect,
    corner_radii,
    child_context_id
});
display_list_command_drawing_no_known_rect!(CompositorNestedContextWheelRegion);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorMainThreadWheelEventRegion {
    pub rect: FloatRect,
}
display_list_record_fields!(CompositorMainThreadWheelEventRegion { rect });
display_list_command_drawing_no_known_rect!(CompositorMainThreadWheelEventRegion);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct CompositorScrollbar {
    pub scroll_node_index: SpatialNodeIndex,
    pub thumb_rect: IntRect,
    pub track_rect: IntRect,
    pub expanded_gutter_rect: IntRect,
    pub expanded_thumb_rect: IntRect,
    pub scroll_size: f64,
    pub expanded_scroll_size: f64,
    pub min_scroll_offset: f32,
    pub max_scroll_offset: f32,
    pub vertical: bool,
    pub ignores_pointer_input: bool,
}
display_list_record_fields!(CompositorScrollbar {
    scroll_node_index,
    thumb_rect,
    track_rect,
    expanded_gutter_rect,
    expanded_thumb_rect,
    scroll_size,
    expanded_scroll_size,
    min_scroll_offset,
    max_scroll_offset,
    vertical,
    ignores_pointer_input
});
display_list_command_drawing_no_known_rect!(CompositorScrollbar);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct PaintScrollBar {
    pub scroll_node_index: SpatialNodeIndex,
    pub gutter_rect: IntRect,
    pub thumb_rect: IntRect,
    pub track_rect: IntRect,
    // The compositor presents the scrollbar growing into this rect as it is hovered.
    pub expanded_gutter_rect: IntRect,
    pub scroll_size: f64,
    pub thumb_color: Color,
    pub thumb_outline_color: Color,
    pub track_color: Color,
    pub vertical: bool,
}
display_list_record_fields!(PaintScrollBar {
    scroll_node_index,
    gutter_rect,
    thumb_rect,
    track_rect,
    expanded_gutter_rect,
    scroll_size,
    thumb_color,
    thumb_outline_color,
    track_color,
    vertical
});

impl DisplayListCommand for PaintScrollBar {
    const COMMAND_TYPE: DisplayListCommandType = DisplayListCommandType::PaintScrollBar;
    fn bounding_rect(&self) -> Option<IntRect> {
        Some(
            int_rect_within_record_bounds_limit(self.track_rect)
                .united(int_rect_within_record_bounds_limit(self.thumb_rect))
                .united(int_rect_within_record_bounds_limit(self.expanded_gutter_rect)),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum Canvas2DPaintKind {
    #[default]
    Color,
    LinearGradient,
    RadialGradient,
    ConicGradient,
    Pattern,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum Canvas2DPatternRepetition {
    #[default]
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

/// The fill or stroke style of a 2D canvas draw. Only the fields of its kind are read: the color, the points and the
/// radii of a gradient, which are in the coordinates the draw is transformed from, or the image of a pattern. A
/// pattern without an image is one whose image was not available when script created it. A pattern samples its image
/// with the nearest neighbor where the context has image smoothing disabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DPaint {
    pub kind: Canvas2DPaintKind,
    pub pattern_repetition: Canvas2DPatternRepetition,
    pub pattern_has_image: bool,
    pub pattern_smoothing_disabled: bool,
    pub color: Color,
    pub start_point: FloatPoint,
    pub end_point: FloatPoint,
    pub start_radius: f32,
    pub end_radius: f32,
    pub start_angle: f32,
    pub color_stops: DisplayListGradientColorStops,
    pub pattern_image_id: ImageFrameResourceId,
    pub pattern_transform: AffineTransform,
}
display_list_record_fields!(Canvas2DPaint {
    kind,
    pattern_repetition,
    pattern_has_image,
    pattern_smoothing_disabled,
    color,
    start_point,
    end_point,
    start_radius,
    end_radius,
    start_angle,
    color_stops,
    pattern_image_id,
    pattern_transform
});

/// The shadow that a 2D canvas draw casts, with its offset and blur in the coordinates of the canvas, which the
/// current transformation matrix does not affect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DShadow {
    pub color: Color,
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
}
display_list_record_fields!(Canvas2DShadow {
    color,
    offset_x,
    offset_y,
    blur
});

/// How a 2D canvas draw composites onto the canvas: through the serialized filter graph of the context, if it has one,
/// with the global alpha of the context, with its compositing and blending operator, and with the shadow that it
/// casts, if it casts one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DCompositing {
    /// Empty where the draw goes through no filter.
    pub filter: DisplayListDataSpan,
    pub filter_in_bitmap_space: bool,
    pub global_alpha: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    /// Transparent where the draw casts no shadow.
    pub shadow: Canvas2DShadow,
}
display_list_record_fields!(Canvas2DCompositing {
    filter,
    filter_in_bitmap_space,
    global_alpha = 1.0,
    compositing_and_blending_operator,
    shadow = Canvas2DShadow::default()
});

impl Canvas2DCompositing {
    pub fn has_filter(&self) -> bool {
        !self.filter.is_empty()
    }

    pub fn has_shadow(&self) -> bool {
        self.shadow.color.alpha() != 0
    }
}

/// A solid color composited source-over, without a filter or shadow.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DSolidFillPath {
    pub path_data: DisplayListDataSpan,
    pub color: Color,
    pub global_alpha: f32,
    pub winding_rule: WindingRule,
}
display_list_record_fields!(Canvas2DSolidFillPath {
    path_data,
    color,
    global_alpha = 1.0,
    winding_rule
});
display_list_command_drawing_no_known_rect!(Canvas2DSolidFillPath);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DFillPath {
    pub path_data: DisplayListDataSpan,
    pub paint: Canvas2DPaint,
    pub winding_rule: WindingRule,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DFillPath {
    path_data,
    paint,
    winding_rule,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DFillPath);

/// An undashed stroke of a solid color composited source-over, without a filter or shadow.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DSolidStrokePath {
    pub path_data: DisplayListDataSpan,
    pub color: Color,
    pub global_alpha: f32,
    pub thickness: f32,
    pub cap_style: CapStyle,
    pub join_style: JoinStyle,
    pub miter_limit: f32,
}
display_list_record_fields!(Canvas2DSolidStrokePath {
    path_data,
    color,
    global_alpha = 1.0,
    thickness,
    cap_style,
    join_style,
    miter_limit
});
display_list_command_drawing_no_known_rect!(Canvas2DSolidStrokePath);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DStrokePath {
    pub path_data: DisplayListDataSpan,
    pub paint: Canvas2DPaint,
    pub thickness: f32,
    pub cap_style: CapStyle,
    pub join_style: JoinStyle,
    pub miter_limit: f32,
    pub dash_array: DisplayListDataSpan,
    pub dash_offset: f32,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DStrokePath {
    path_data,
    paint,
    thickness,
    cap_style,
    join_style,
    miter_limit,
    dash_array,
    dash_offset,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DStrokePath);

// A font and how many of the next glyphs of a Canvas2DDrawGlyphRuns it draws.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct Canvas2DGlyphRun {
    pub font_id: FontResourceId,
    pub glyph_count: u64,
}
display_list_record_fields!(Canvas2DGlyphRun { font_id, glyph_count });

// The glyphs of a text, positioned relative to the translation, with the top of the line box at the glyph position.
// The text is a single draw, so that its runs of different fonts share one shadow and one composite. The horizontal
// scale condenses the glyphs and their positions towards the translation.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DDrawGlyphRuns {
    pub runs: DisplayListDataSpan,
    pub glyphs: DisplayListDataSpan,
    pub translation: FloatPoint,
    pub horizontal_scale: f32,
    pub paint: Canvas2DPaint,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DDrawGlyphRuns {
    runs,
    glyphs,
    translation,
    horizontal_scale = 1.0,
    paint,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DDrawGlyphRuns);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DClearRect {
    pub rect: FloatRect,
    pub color: Color,
}
display_list_record_fields!(Canvas2DClearRect { rect, color });
display_list_command_drawing_no_known_rect!(Canvas2DClearRect);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DDrawImageFrame {
    pub frame_id: ImageFrameResourceId,
    pub dst_rect: FloatRect,
    pub src_rect: FloatRect,
    pub scaling_mode: ScalingMode,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DDrawImageFrame {
    frame_id,
    dst_rect,
    src_rect,
    scaling_mode,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DDrawImageFrame);

// Draws what another canvas of the same connection holds at this point of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DDrawCanvas {
    pub source_canvas_id: CanvasId,
    pub dst_rect: FloatRect,
    pub src_rect: FloatRect,
    pub scaling_mode: ScalingMode,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DDrawCanvas {
    source_canvas_id,
    dst_rect,
    src_rect,
    scaling_mode,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DDrawCanvas);

// Draws a frame of a video that WebContent holds for the stream, named by the handle of its sink and its generation.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DDrawVideoFrame {
    pub video_sink_handle: u64,
    pub generation: u64,
    pub dst_rect: FloatRect,
    pub src_rect: FloatRect,
    pub scaling_mode: ScalingMode,
    pub compositing: Canvas2DCompositing,
}
display_list_record_fields!(Canvas2DDrawVideoFrame {
    video_sink_handle,
    generation,
    dst_rect,
    src_rect,
    scaling_mode,
    compositing
});
display_list_command_drawing_no_known_rect!(Canvas2DDrawVideoFrame);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DSetTransform {
    pub transform: AffineTransform,
}
display_list_record_fields!(Canvas2DSetTransform { transform });
display_list_command_drawing_no_known_rect!(Canvas2DSetTransform);

#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DSave {}
display_list_record_fields!(Canvas2DSave {});
display_list_command_drawing_no_known_rect!(Canvas2DSave);

#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DRestore {}
display_list_record_fields!(Canvas2DRestore {});
display_list_command_drawing_no_known_rect!(Canvas2DRestore);

#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DClipPath {
    pub path_data: DisplayListDataSpan,
    pub winding_rule: WindingRule,
}
display_list_record_fields!(Canvas2DClipPath {
    path_data,
    winding_rule
});
display_list_command_drawing_no_known_rect!(Canvas2DClipPath);

// Drops every saved state and clip, back to the state the canvas was created with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DReset {}
display_list_record_fields!(Canvas2DReset {});
display_list_command_drawing_no_known_rect!(Canvas2DReset);

// Sets every pixel of the canvas to the color, outside of any transform or clip.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DClearCanvas {
    pub color: Color,
}
display_list_record_fields!(Canvas2DClearCanvas { color });
display_list_command_drawing_no_known_rect!(Canvas2DClearCanvas);

// Sets the pixels of the canvas at the position to those of the frame, regardless of the transform, the clip and the
// compositing of the context, as putImageData() does.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DPutImageFrame {
    pub frame_id: ImageFrameResourceId,
    pub position: IntPoint,
    pub replaces_every_pixel_of_canvas: bool,
}
display_list_record_fields!(Canvas2DPutImageFrame {
    frame_id,
    position,
    replaces_every_pixel_of_canvas
});
display_list_command_drawing_no_known_rect!(Canvas2DPutImageFrame);

/// The color space that the pixels of a context, and the colors of its commands, are in: the values of
/// Web::Bindings::PredefinedColorSpace, https://html.spec.whatwg.org/multipage/canvas.html#predefinedcolorspace
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(u8)]
pub enum Canvas2DColorSpace {
    #[default]
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
}

// Canvas2DPutImageFrame, for the unpremultiplied RGBA8888 pixels the record carries rather than those of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Immutable, IntoBytes, TryFromBytes)]
#[repr(C, packed)]
pub struct Canvas2DPutPixels {
    pub pixels: DisplayListDataSpan,
    pub position: IntPoint,
    pub size: IntSize,
    pub color_space: Canvas2DColorSpace,
    pub replaces_every_pixel_of_canvas: bool,
}
display_list_record_fields!(Canvas2DPutPixels {
    pixels,
    position,
    size,
    color_space,
    replaces_every_pixel_of_canvas
});
display_list_command_drawing_no_known_rect!(Canvas2DPutPixels);

/// How far from the origin the bounds of a record reach at most, so that the bounds of any two records unite into a rect
/// whose edges fit.
pub const RECORD_BOUNDS_LIMIT_IN_DEVICE_PIXELS: i64 = (1 << 30) - 1;

/// The rect between the edges, cut to `RECORD_BOUNDS_LIMIT_IN_DEVICE_PIXELS` from the origin.
pub fn int_rect_of_edges_within_record_bounds_limit(left: i64, top: i64, right: i64, bottom: i64) -> IntRect {
    let limit = RECORD_BOUNDS_LIMIT_IN_DEVICE_PIXELS;
    let [left, top, right, bottom] = [left, top, right, bottom].map(|edge| edge.clamp(-limit, limit) as i32);
    IntRect::new(left, top, right - left, bottom - top)
}

/// `rect` cut to `RECORD_BOUNDS_LIMIT_IN_DEVICE_PIXELS` from the origin, whatever its edges.
pub fn int_rect_within_record_bounds_limit(rect: IntRect) -> IntRect {
    int_rect_of_edges_within_record_bounds_limit(
        i64::from(rect.x),
        i64::from(rect.y),
        i64::from(rect.x) + i64::from(rect.width),
        i64::from(rect.y) + i64::from(rect.height),
    )
}

/// The smallest rect of whole pixels that holds `rect`, cut to `RECORD_BOUNDS_LIMIT_IN_DEVICE_PIXELS` from the origin.
pub fn enclosing_int_rect_within_record_bounds_limit(rect: FloatRect) -> IntRect {
    int_rect_of_edges_within_record_bounds_limit(
        rect.x.floor() as i64,
        rect.y.floor() as i64,
        rect.right().ceil() as i64,
        rect.bottom().ceil() as i64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_of_the_canvas_2d_stream_are_the_ones_whose_names_say_so() {
        for value in 0..=DisplayListCommandType::Canvas2DSolidStrokePath as u8 {
            let command_type = DisplayListCommandType::try_read_from_bytes(&[value]).unwrap();
            let name = format!("{command_type:?}");
            assert_eq!(command_type.is_canvas_2d(), name.starts_with("Canvas2D"), "{name}");
            assert!(!(command_type.is_canvas_2d() && command_type.is_compositor_metadata()));
        }
    }
}
