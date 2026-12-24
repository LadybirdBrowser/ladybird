/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks a display list tape that comes from another process before anything reads it. A tape that passes has
//! well formed records, valid enum and bool bytes, and spans inside their payloads, so the typed reads that replay,
//! damage and the player make of it are sound. The tape of a page and that of a 2D canvas each hold only the
//! commands of their own kind.

use super::builder::{COMMAND_ALIGNMENT, HEADER_SIZE, bounding_rect_computed_from_payload, read_command, read_header};
use super::commands::*;
use libgfx_rust::filter::Filter;
use libgfx_rust::{
    CapStyle, Color, CompositingAndBlendingOperator, GlyphRunOrientation, GradientInterpolationMethod,
    GradientInterpolationType, HueInterpolationMethod, IntRect, IntSize, InterpolationColorSpace, JoinStyle, LineStyle,
    MaskKind, Orientation, PolarColorSpace, RectangularColorSpace, ScalingMode, ShouldAntiAlias, WindingRule,
};
use std::mem::{align_of, offset_of, size_of};

pub type ValidationError = &'static str;

const RUN_SIZE: usize = size_of::<DisplayListCommandRun>();

// An enum that a tape stores as its raw discriminant.
trait TapeEnum {
    const SIZE: usize;
    fn is_valid(raw: i64) -> bool;
}

macro_rules! tape_enum {
    ($name:ident as $repr:ty { $($variant:ident),+ $(,)? }) => {
        impl TapeEnum for $name {
            const SIZE: usize = size_of::<$repr>();
            fn is_valid(raw: i64) -> bool {
                // A variant added to the enum does not compile here until it is listed.
                fn _every_variant_is_listed(value: $name) {
                    match value {
                        $($name::$variant => {})+
                    }
                }
                $(raw == $name::$variant as $repr as i64)||+
            }
        }
    };
}

tape_enum!(InlineClipKind as u8 { Rect, RoundedRect, Path });
tape_enum!(ClipMode as u8 { Intersect, Difference });
tape_enum!(PathPaintKind as u8 { Color, PaintStyle });
tape_enum!(DisplayListPaintStyleType as u8 { None, LinearGradient, RadialGradient, Pattern });
tape_enum!(DisplayListGradientSpreadMethod as u8 { Pad, Repeat, Reflect });
tape_enum!(Canvas2DPaintKind as u8 {
    Color,
    LinearGradient,
    RadialGradient,
    ConicGradient,
    Pattern,
});
tape_enum!(Canvas2DPatternRepetition as u8 { Repeat, RepeatX, RepeatY, NoRepeat });
tape_enum!(WindingRule as i32 { Nonzero, EvenOdd });
tape_enum!(LineStyle as u8 { Solid, Dotted, Dashed });
tape_enum!(ScalingMode as i32 { None, Bilinear, BilinearMipmap, NearestNeighbor });
tape_enum!(Canvas2DColorSpace as u8 { Srgb, SrgbLinear, DisplayP3, DisplayP3Linear });
tape_enum!(MaskKind as i32 { Alpha, Luminance });
tape_enum!(ShouldAntiAlias as u8 { Yes, No });
tape_enum!(InterpolationColorSpace as i32 { LinearRGB, SRGB });
tape_enum!(CapStyle as i32 { Butt, Round, Square });
tape_enum!(JoinStyle as i32 { Miter, Round, Bevel });
tape_enum!(Orientation as i32 { Horizontal, Vertical });
tape_enum!(GlyphRunOrientation as i32 { Horizontal, Vertical, VerticalCounterclockwise });
tape_enum!(GradientInterpolationType as u8 { Rectangular, Polar });
tape_enum!(RectangularColorSpace as u8 {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    Lab,
    Oklab,
    Xyz,
    XyzD50,
    XyzD65,
});
tape_enum!(PolarColorSpace as u8 { Hsl, Hwb, Lch, Oklch });
tape_enum!(HueInterpolationMethod as u8 { Shorter, Longer, Increasing, Decreasing });

impl TapeEnum for CompositingAndBlendingOperator {
    const SIZE: usize = size_of::<i32>();
    fn is_valid(raw: i64) -> bool {
        i32::try_from(raw).ok().and_then(Self::from_i32).is_some()
    }
}

// The bytes of one command payload. Offsets are relative to the payload start, where the command struct begins.
#[derive(Clone, Copy)]
struct Payload<'a> {
    bytes: &'a [u8],
}

impl Payload<'_> {
    fn u8_at(self, offset: usize) -> u8 {
        self.bytes[offset]
    }

    fn u32_at(self, offset: usize) -> u32 {
        u32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }

    fn u64_at(self, offset: usize) -> u64 {
        u64::from_ne_bytes(self.bytes[offset..offset + 8].try_into().unwrap())
    }

    fn i32_at(self, offset: usize) -> i32 {
        i32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }

    fn f32_at(self, offset: usize) -> f32 {
        f32::from_ne_bytes(self.bytes[offset..offset + 4].try_into().unwrap())
    }

    fn shadow_blur_radius_at(self, offset: usize) -> Result<(), ValidationError> {
        let radius = self.f32_at(offset);
        if !radius.is_finite() || radius < 0.0 {
            return Err("Shadow blur radius must be finite and nonnegative");
        }
        Ok(())
    }

    fn bool_at(self, offset: usize) -> Result<(), ValidationError> {
        if self.u8_at(offset) > 1 {
            return Err("Display list command has an invalid bool");
        }
        Ok(())
    }

    fn enum_at<E: TapeEnum>(self, offset: usize) -> Result<(), ValidationError> {
        let raw = match E::SIZE {
            1 => i64::from(self.u8_at(offset)),
            4 => i64::from(self.i32_at(offset)),
            _ => unreachable!(),
        };
        if !E::is_valid(raw) {
            return Err("Display list command has an invalid enum value");
        }
        Ok(())
    }

    // A span of opaque bytes, which must lie inside the payload.
    fn span_at(self, offset: usize) -> Result<(usize, usize), ValidationError> {
        let start = self.u32_at(offset + offset_of!(DisplayListDataSpan, offset)) as usize;
        let size = self.u32_at(offset + offset_of!(DisplayListDataSpan, size)) as usize;
        if start.checked_add(size).is_none_or(|end| end > self.bytes.len()) {
            return Err("Display list span exceeds its command payload");
        }
        Ok((start, size))
    }

    // A span that holds a serialized filter graph, which the player builds without checking it.
    fn filter_span_at(self, offset: usize) -> Result<Filter, ValidationError> {
        let (start, size) = self.span_at(offset)?;
        Filter::deserialize(&self.bytes[start..start + size]).ok_or("Display list command has a malformed filter")
    }

    // A span of `T` values, which the player reads in place.
    fn array_span_at<T>(self, offset: usize) -> Result<usize, ValidationError> {
        let (start, size) = self.span_at(offset)?;
        if !size.is_multiple_of(size_of::<T>()) || !start.is_multiple_of(align_of::<T>()) {
            return Err("Display list array span is not a whole number of aligned values");
        }
        Ok(size / size_of::<T>())
    }
}

// Collects the nested record spans of one payload, which must not overlap each other, the command struct or the
// tail entries. Each nested byte then belongs to one record stream, and checking every stream stays linear.
struct NestedSpans<'a> {
    payload: Payload<'a>,
    struct_size: usize,
    entries_offset: usize,
    spans: Vec<(usize, usize)>,
}

impl NestedSpans<'_> {
    fn add(&mut self, offset: usize) -> Result<(), ValidationError> {
        let (start, size) = self.payload.span_at(offset)?;
        if size == 0 {
            return Ok(());
        }
        if !start.is_multiple_of(COMMAND_ALIGNMENT) || !size.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Nested display list records are not aligned");
        }
        if start < self.struct_size || start + size > self.entries_offset {
            return Err("Nested display list records overlap their command");
        }
        if self
            .spans
            .iter()
            .any(|&(other_start, other_size)| start < other_start + other_size && other_start < start + size)
        {
            return Err("Nested display list records overlap each other");
        }
        self.spans.push((start, size));
        Ok(())
    }
}

fn validate_color_stops(payload: Payload, offset: usize, must_have_stops: bool) -> Result<(), ValidationError> {
    let colors = payload.array_span_at::<Color>(offset + offset_of!(DisplayListGradientColorStops, colors))?;
    let positions = payload.array_span_at::<f32>(offset + offset_of!(DisplayListGradientColorStops, positions))?;
    payload.bool_at(offset + offset_of!(DisplayListGradientColorStops, repeating))?;
    if colors != positions {
        return Err("Display list gradient has a different number of colors and positions");
    }
    if must_have_stops && colors == 0 {
        return Err("Display list gradient has no color stops");
    }
    Ok(())
}

fn validate_interpolation_method(payload: Payload, offset: usize) -> Result<(), ValidationError> {
    payload
        .enum_at::<GradientInterpolationType>(offset + offset_of!(GradientInterpolationMethod, interpolation_type))?;
    payload
        .enum_at::<RectangularColorSpace>(offset + offset_of!(GradientInterpolationMethod, rectangular_color_space))?;
    payload.enum_at::<PolarColorSpace>(offset + offset_of!(GradientInterpolationMethod, polar_color_space))?;
    payload
        .enum_at::<HueInterpolationMethod>(offset + offset_of!(GradientInterpolationMethod, hue_interpolation_method))
}

fn validate_optional_at(payload: Payload, offset: usize, has_value_offset: usize) -> Result<(), ValidationError> {
    payload.bool_at(offset + has_value_offset)
}

fn validate_paint_style(
    payload: Payload,
    offset: usize,
    paint_kind_offset: usize,
    nested: &mut NestedSpans,
) -> Result<(), ValidationError> {
    payload.enum_at::<PathPaintKind>(paint_kind_offset)?;
    let style_type_offset = offset + offset_of!(DisplayListPaintStyle, paint_style_type);
    payload.enum_at::<DisplayListPaintStyleType>(style_type_offset)?;
    let gradient = offset + offset_of!(DisplayListPaintStyle, gradient);
    validate_optional_at(
        payload,
        gradient + offset_of!(DisplayListGradientPaintStyle, gradient_transform),
        offset_of!(OptionalAffineTransform, has_value),
    )?;
    payload.enum_at::<DisplayListGradientSpreadMethod>(
        gradient + offset_of!(DisplayListGradientPaintStyle, spread_method),
    )?;
    payload.enum_at::<InterpolationColorSpace>(gradient + offset_of!(DisplayListGradientPaintStyle, color_space))?;
    validate_color_stops(
        payload,
        gradient + offset_of!(DisplayListGradientPaintStyle, color_stops),
        false,
    )?;
    validate_optional_at(
        payload,
        offset + offset_of!(DisplayListPaintStyle, pattern_transform),
        offset_of!(OptionalAffineTransform, has_value),
    )?;
    let pattern_tile = offset + offset_of!(DisplayListPaintStyle, pattern_tile);
    let paints_pattern = payload.u8_at(paint_kind_offset) == PathPaintKind::PaintStyle as u8
        && payload.u8_at(style_type_offset) == DisplayListPaintStyleType::Pattern as u8;
    if paints_pattern {
        nested.add(pattern_tile)
    } else {
        payload.span_at(pattern_tile).map(|_| ())
    }
}

// The runs must split the glyphs exactly, since the player hands each run the glyphs that follow the previous run.
fn validate_canvas_2d_glyph_runs(payload: Payload) -> Result<(), ValidationError> {
    const MISMATCH: ValidationError = "Canvas glyph runs do not cover their glyphs";

    let run_count = payload.array_span_at::<Canvas2DGlyphRun>(offset_of!(Canvas2DDrawGlyphRuns, runs))?;
    let glyph_count = payload.array_span_at::<DisplayListGlyph>(offset_of!(Canvas2DDrawGlyphRuns, glyphs))?;
    let (runs_start, _) = payload.span_at(offset_of!(Canvas2DDrawGlyphRuns, runs))?;
    let mut remaining_glyphs = glyph_count as u64;
    for run in 0..run_count {
        let run_offset = runs_start + run * size_of::<Canvas2DGlyphRun>();
        let run_glyph_count = payload.u64_at(run_offset + offset_of!(Canvas2DGlyphRun, glyph_count));
        remaining_glyphs = remaining_glyphs.checked_sub(run_glyph_count).ok_or(MISMATCH)?;
    }
    if remaining_glyphs != 0 {
        return Err(MISMATCH);
    }
    if !payload
        .f32_at(offset_of!(Canvas2DDrawGlyphRuns, horizontal_scale))
        .is_finite()
    {
        return Err("Canvas glyph runs have a horizontal scale that is not finite");
    }
    Ok(())
}

fn validate_canvas_2d_paint(payload: Payload, offset: usize) -> Result<(), ValidationError> {
    payload.enum_at::<Canvas2DPaintKind>(offset + offset_of!(Canvas2DPaint, kind))?;
    payload.enum_at::<Canvas2DPatternRepetition>(offset + offset_of!(Canvas2DPaint, pattern_repetition))?;
    payload.bool_at(offset + offset_of!(Canvas2DPaint, pattern_has_image))?;
    payload.bool_at(offset + offset_of!(Canvas2DPaint, pattern_smoothing_disabled))?;
    validate_color_stops(payload, offset + offset_of!(Canvas2DPaint, color_stops), false)?;
    validate_optional_at(
        payload,
        offset + offset_of!(Canvas2DPaint, pattern_transform),
        offset_of!(OptionalAffineTransform, has_value),
    )
}

fn validate_canvas_2d_global_alpha(global_alpha: f32) -> Result<(), ValidationError> {
    if !(0.0..=1.0).contains(&global_alpha) {
        return Err("Canvas 2D stream command has a global alpha outside 0 to 1");
    }
    Ok(())
}

fn validate_canvas_2d_compositing(payload: Payload, offset: usize) -> Result<(), ValidationError> {
    payload.span_at(offset + offset_of!(Canvas2DCompositing, filter))?;
    payload.bool_at(offset + offset_of!(Canvas2DCompositing, has_filter))?;
    if payload.u8_at(offset + offset_of!(Canvas2DCompositing, has_filter)) != 0 {
        // Decoding refuses a malformed filter, or one nested too deeply. A filter may draw the images of its feImage
        // primitives: The player takes them from the frames that came with the commands, and draws any other as nothing.
        payload.filter_span_at(offset + offset_of!(Canvas2DCompositing, filter))?;
    }
    payload.bool_at(offset + offset_of!(Canvas2DCompositing, filter_in_bitmap_space))?;
    validate_canvas_2d_global_alpha(payload.f32_at(offset + offset_of!(Canvas2DCompositing, global_alpha)))?;
    payload.enum_at::<CompositingAndBlendingOperator>(
        offset + offset_of!(Canvas2DCompositing, compositing_and_blending_operator),
    )?;
    payload.bool_at(offset + offset_of!(Canvas2DCompositing, has_shadow))?;
    let shadow_offset = offset + offset_of!(Canvas2DCompositing, shadow);
    let shadow_offset_x = payload.f32_at(shadow_offset + offset_of!(Canvas2DShadow, offset_x));
    let shadow_offset_y = payload.f32_at(shadow_offset + offset_of!(Canvas2DShadow, offset_y));
    let shadow_blur = payload.f32_at(shadow_offset + offset_of!(Canvas2DShadow, blur));
    if !shadow_offset_x.is_finite() || !shadow_offset_y.is_finite() || !(shadow_blur.is_finite() && shadow_blur >= 0.0)
    {
        return Err("Canvas 2D stream command has a shadow with an offset or blur that is not finite or is negative");
    }
    Ok(())
}

fn command_struct_size(command_type: DisplayListCommandType) -> usize {
    struct StructSize;
    impl CommandStructVisitor for StructSize {
        type Output = usize;
        fn visit<C: DisplayListCommand>(self) -> usize {
            size_of::<C>()
        }
    }
    visit_command_struct(command_type, StructSize)
}

// Checks the fields of the command struct at the start of `payload` whose bytes could hold an invalid value.
fn validate_command_fields(
    command_type: DisplayListCommandType,
    payload: Payload,
    nested: &mut NestedSpans,
) -> Result<(), ValidationError> {
    use DisplayListCommandType as T;
    let p = payload;
    match command_type {
        T::DrawGlyphRun => {
            let stroke_width = p.f32_at(offset_of!(DrawGlyphRun, stroke_width));
            if !stroke_width.is_finite() || stroke_width < 0.0 {
                return Err("Glyph run stroke width must be finite and nonnegative");
            }
            p.array_span_at::<DisplayListGlyph>(offset_of!(DrawGlyphRun, glyphs))?;
            p.enum_at::<GlyphRunOrientation>(offset_of!(DrawGlyphRun, orientation))?;
            if !p.f32_at(offset_of!(DrawGlyphRun, horizontal_scale)).is_finite() {
                return Err("Glyph run horizontal scale must be finite");
            }
        }
        T::FillRect => {
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(FillRect, compositing_and_blending_operator))?;
        }
        T::PaintCaret => p.bool_at(offset_of!(PaintCaret, should_blink))?,
        T::DrawScaledDecodedImageFrame => {
            validate_optional_at(
                p,
                offset_of!(DrawScaledDecodedImageFrame, src_rect),
                offset_of!(OptionalFloatRect, has_value),
            )?;
            p.enum_at::<ScalingMode>(offset_of!(DrawScaledDecodedImageFrame, scaling_mode))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                DrawScaledDecodedImageFrame,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(DrawScaledDecodedImageFrame, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
            p.bool_at(offset_of!(DrawScaledDecodedImageFrame, apply_force_dark))?;
            p.bool_at(offset_of!(DrawScaledDecodedImageFrame, force_dark_as_fill))?;
        }
        T::DrawRepeatedDecodedImageFrame => {
            p.enum_at::<ScalingMode>(offset_of!(DrawRepeatedDecodedImageFrame, scaling_mode))?;
            let repeat = offset_of!(DrawRepeatedDecodedImageFrame, repeat);
            p.bool_at(repeat + offset_of!(Repeat, x))?;
            p.bool_at(repeat + offset_of!(Repeat, y))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                DrawRepeatedDecodedImageFrame,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(DrawRepeatedDecodedImageFrame, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
            p.bool_at(offset_of!(DrawRepeatedDecodedImageFrame, apply_force_dark))?;
            p.bool_at(offset_of!(DrawRepeatedDecodedImageFrame, force_dark_as_fill))?;
        }
        T::DrawRepeatedTile => {
            nested.add(offset_of!(DrawRepeatedTile, tile))?;
            p.enum_at::<ScalingMode>(offset_of!(DrawRepeatedTile, scaling_mode))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                DrawRepeatedTile,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(DrawRepeatedTile, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
            let repeat = offset_of!(DrawRepeatedTile, repeat);
            p.bool_at(repeat + offset_of!(Repeat, x))?;
            p.bool_at(repeat + offset_of!(Repeat, y))?;
        }
        T::DrawTiledDecodedImageFrame => {
            p.enum_at::<ScalingMode>(offset_of!(DrawTiledDecodedImageFrame, scaling_mode))?;
            validate_optional_at(
                p,
                offset_of!(DrawTiledDecodedImageFrame, tile_count_x),
                offset_of!(OptionalU32, has_value),
            )?;
            validate_optional_at(
                p,
                offset_of!(DrawTiledDecodedImageFrame, tile_count_y),
                offset_of!(OptionalU32, has_value),
            )?;
            p.bool_at(offset_of!(DrawTiledDecodedImageFrame, apply_force_dark))?;
        }
        T::DrawCompositedContext => {
            p.enum_at::<ScalingMode>(offset_of!(DrawCompositedContext, scaling_mode))?;
            p.bool_at(offset_of!(DrawCompositedContext, snap_origin_if_untransformed))?;
        }
        T::DrawCanvas => p.enum_at::<ScalingMode>(offset_of!(DrawCanvas, scaling_mode))?,
        T::DrawVideoFrame => p.enum_at::<ScalingMode>(offset_of!(DrawVideoFrame, scaling_mode))?,
        T::PaintLinearGradient => {
            validate_color_stops(p, offset_of!(PaintLinearGradient, color_stops), true)?;
            validate_interpolation_method(p, offset_of!(PaintLinearGradient, interpolation_method))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                PaintLinearGradient,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(PaintLinearGradient, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
        }
        T::PaintRadialGradient => {
            validate_color_stops(p, offset_of!(PaintRadialGradient, color_stops), true)?;
            validate_interpolation_method(p, offset_of!(PaintRadialGradient, interpolation_method))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                PaintRadialGradient,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(PaintRadialGradient, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
        }
        T::PaintConicGradient => {
            validate_color_stops(p, offset_of!(PaintConicGradient, color_stops), true)?;
            validate_interpolation_method(p, offset_of!(PaintConicGradient, interpolation_method))?;
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                PaintConicGradient,
                compositing_and_blending_operator
            ))?;
            validate_optional_at(
                p,
                offset_of!(PaintConicGradient, isolated_backdrop_color),
                offset_of!(OptionalColor, has_value),
            )?;
        }
        T::PaintTextShadow => {
            p.array_span_at::<DisplayListGlyph>(offset_of!(PaintTextShadow, glyphs))?;
            let layer_count = p.array_span_at::<TextShadowLayer>(offset_of!(PaintTextShadow, layers))?;
            let (layers_start, _) = p.span_at(offset_of!(PaintTextShadow, layers))?;
            for layer in 0..layer_count {
                let offset = layers_start + layer * size_of::<TextShadowLayer>();
                p.shadow_blur_radius_at(offset + offset_of!(TextShadowLayer, blur_radius))?;
            }
            p.enum_at::<GlyphRunOrientation>(offset_of!(PaintTextShadow, orientation))?;
            if !p.f32_at(offset_of!(PaintTextShadow, horizontal_scale)).is_finite() {
                return Err("Text shadow horizontal scale must be finite");
            }
        }
        T::PaintOuterBoxShadow => p.shadow_blur_radius_at(offset_of!(PaintOuterBoxShadow, blur_radius))?,
        T::PaintInnerBoxShadow => p.shadow_blur_radius_at(offset_of!(PaintInnerBoxShadow, blur_radius))?,
        T::PaintPathBoxShadow => {
            p.shadow_blur_radius_at(offset_of!(PaintPathBoxShadow, blur_radius))?;
            p.span_at(offset_of!(PaintPathBoxShadow, shape_path_data))?;
            p.span_at(offset_of!(PaintPathBoxShadow, spread_shadow_shape_path_data))?;
            p.bool_at(offset_of!(PaintPathBoxShadow, inner))?;
        }
        T::FillPath => {
            p.span_at(offset_of!(FillPath, path_data))?;
            validate_paint_style(
                p,
                offset_of!(FillPath, paint_style),
                offset_of!(FillPath, paint_kind),
                nested,
            )?;
            p.enum_at::<WindingRule>(offset_of!(FillPath, winding_rule))?;
            p.enum_at::<ShouldAntiAlias>(offset_of!(FillPath, should_anti_alias))?;
        }
        T::StrokePath => {
            p.enum_at::<CapStyle>(offset_of!(StrokePath, cap_style))?;
            p.enum_at::<JoinStyle>(offset_of!(StrokePath, join_style))?;
            p.array_span_at::<f32>(offset_of!(StrokePath, dash_array))?;
            p.span_at(offset_of!(StrokePath, path_data))?;
            validate_paint_style(
                p,
                offset_of!(StrokePath, paint_style),
                offset_of!(StrokePath, paint_kind),
                nested,
            )?;
            p.enum_at::<ShouldAntiAlias>(offset_of!(StrokePath, should_anti_alias))?;
        }
        T::DrawLine => p.enum_at::<LineStyle>(offset_of!(DrawLine, style))?,
        T::DrawRect => p.bool_at(offset_of!(DrawRect, rough))?,
        T::DrawIsolatedGroup => {
            nested.add(offset_of!(DrawIsolatedGroup, content))?;
            nested.add(offset_of!(DrawIsolatedGroup, mask))?;
            // A group without a filter has an empty span.
            if p.span_at(offset_of!(DrawIsolatedGroup, filter))?.1 != 0 {
                p.filter_span_at(offset_of!(DrawIsolatedGroup, filter))?;
            }
            p.enum_at::<CompositingAndBlendingOperator>(offset_of!(
                DrawIsolatedGroup,
                compositing_and_blending_operator
            ))?;
            p.enum_at::<MaskKind>(offset_of!(DrawIsolatedGroup, mask_kind))?;
        }
        T::DeclareMaskContent => nested.add(offset_of!(DeclareMaskContent, content))?,
        T::PaintVectorImage => {
            nested.add(offset_of!(PaintVectorImage, records))?;
            p.bool_at(offset_of!(PaintVectorImage, requires_direct_replay))?;
            p.bool_at(offset_of!(PaintVectorImage, apply_force_dark))?;
        }
        T::CompositorScrollbar => {
            p.bool_at(offset_of!(CompositorScrollbar, vertical))?;
            p.bool_at(offset_of!(CompositorScrollbar, ignores_pointer_input))?;
        }
        T::PaintScrollBar => p.bool_at(offset_of!(PaintScrollBar, vertical))?,
        T::Canvas2DSolidFillPath => {
            p.span_at(offset_of!(Canvas2DSolidFillPath, path_data))?;
            validate_canvas_2d_global_alpha(p.f32_at(offset_of!(Canvas2DSolidFillPath, global_alpha)))?;
            p.enum_at::<WindingRule>(offset_of!(Canvas2DSolidFillPath, winding_rule))?;
        }
        T::Canvas2DFillPath => {
            p.span_at(offset_of!(Canvas2DFillPath, path_data))?;
            validate_canvas_2d_paint(p, offset_of!(Canvas2DFillPath, paint))?;
            p.enum_at::<WindingRule>(offset_of!(Canvas2DFillPath, winding_rule))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DFillPath, compositing))?;
        }
        T::Canvas2DSolidStrokePath => {
            p.span_at(offset_of!(Canvas2DSolidStrokePath, path_data))?;
            validate_canvas_2d_global_alpha(p.f32_at(offset_of!(Canvas2DSolidStrokePath, global_alpha)))?;
            p.enum_at::<CapStyle>(offset_of!(Canvas2DSolidStrokePath, cap_style))?;
            p.enum_at::<JoinStyle>(offset_of!(Canvas2DSolidStrokePath, join_style))?;
        }
        T::Canvas2DStrokePath => {
            p.span_at(offset_of!(Canvas2DStrokePath, path_data))?;
            validate_canvas_2d_paint(p, offset_of!(Canvas2DStrokePath, paint))?;
            p.enum_at::<CapStyle>(offset_of!(Canvas2DStrokePath, cap_style))?;
            p.enum_at::<JoinStyle>(offset_of!(Canvas2DStrokePath, join_style))?;
            p.array_span_at::<f32>(offset_of!(Canvas2DStrokePath, dash_array))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DStrokePath, compositing))?;
        }
        T::Canvas2DDrawGlyphRuns => {
            validate_canvas_2d_glyph_runs(p)?;
            validate_canvas_2d_paint(p, offset_of!(Canvas2DDrawGlyphRuns, paint))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DDrawGlyphRuns, compositing))?;
        }
        T::Canvas2DDrawImageFrame => {
            p.enum_at::<ScalingMode>(offset_of!(Canvas2DDrawImageFrame, scaling_mode))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DDrawImageFrame, compositing))?;
        }
        T::Canvas2DDrawCanvas => {
            p.enum_at::<ScalingMode>(offset_of!(Canvas2DDrawCanvas, scaling_mode))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DDrawCanvas, compositing))?;
        }
        T::Canvas2DDrawVideoFrame => {
            p.enum_at::<ScalingMode>(offset_of!(Canvas2DDrawVideoFrame, scaling_mode))?;
            validate_canvas_2d_compositing(p, offset_of!(Canvas2DDrawVideoFrame, compositing))?;
        }
        T::Canvas2DClipPath => {
            p.span_at(offset_of!(Canvas2DClipPath, path_data))?;
            p.enum_at::<WindingRule>(offset_of!(Canvas2DClipPath, winding_rule))?;
        }
        T::Canvas2DPutPixels => {
            let (_, size) = p.span_at(offset_of!(Canvas2DPutPixels, pixels))?;
            let size_offset = offset_of!(Canvas2DPutPixels, size);
            let width = p.i32_at(size_offset + offset_of!(IntSize, width));
            let height = p.i32_at(size_offset + offset_of!(IntSize, height));
            let pixels_size = i64::from(width)
                .checked_mul(i64::from(height))
                .and_then(|area| area.checked_mul(4))
                .and_then(|pixels_size| usize::try_from(pixels_size).ok());
            if width <= 0 || height <= 0 || pixels_size != Some(size) {
                return Err("Canvas 2D pixels do not fill their size");
            }
            p.enum_at::<Canvas2DColorSpace>(offset_of!(Canvas2DPutPixels, color_space))?;
            p.bool_at(offset_of!(Canvas2DPutPixels, replaces_every_pixel_of_canvas))?;
        }
        T::Canvas2DPutImageFrame => p.bool_at(offset_of!(Canvas2DPutImageFrame, replaces_every_pixel_of_canvas))?,
        T::FillRectWithRoundedCorners
        | T::FillRoundedRectRing
        | T::DrawEllipse
        | T::BackdropFilterRegion
        | T::CompositorWheelHitTestTarget
        | T::CompositorWheelHitTestTargetWithCornerRadii
        | T::CompositorMainThreadWheelEventRegion
        | T::CompositorBlockingWheelEventRegion
        | T::CompositorNestedContextWheelRegion
        | T::Canvas2DClearRect
        | T::Canvas2DSetTransform
        | T::Canvas2DSave
        | T::Canvas2DRestore
        | T::Canvas2DReset
        | T::Canvas2DClearCanvas => {}
    }
    Ok(())
}

fn validate_inline_clip(payload: Payload, offset: usize) -> Result<(), ValidationError> {
    payload.enum_at::<InlineClipKind>(offset + offset_of!(DisplayListInlineClip, kind))?;
    payload.enum_at::<ClipMode>(offset + offset_of!(DisplayListInlineClip, mode))?;
    payload.enum_at::<WindingRule>(offset + offset_of!(DisplayListInlineClip, path_winding_rule))?;
    payload.span_at(offset + offset_of!(DisplayListInlineClip, path_data))?;
    Ok(())
}

// What a run says about its records, recomputed from their payloads by the rules the builder summarizes them with.
#[derive(Default)]
struct RunSummary {
    ink_bounds: IntRect,
    has_compositor_metadata: bool,
    record_count: usize,
    holds_a_record_that_is_alone_in_its_run: bool,
}

impl RunSummary {
    fn note(&mut self, header: &DisplayListCommandHeader, payload: &[u8]) {
        self.record_count += 1;
        self.holds_a_record_that_is_alone_in_its_run |= header.command_type.is_alone_in_its_run();
        if header.command_type.is_compositor_metadata() {
            self.has_compositor_metadata = true;
        } else {
            self.ink_bounds = self
                .ink_bounds
                .united(bounding_rect_computed_from_payload(header, payload).unwrap_or_default());
        }
    }

    fn matches(&self, run: &DisplayListCommandRun) -> bool {
        // Merging runs can leave a different empty rect than one walk over the records does; any empty rect
        // means the same thing.
        let ink_bounds_match =
            self.ink_bounds == run.ink_bounds || (self.ink_bounds.is_empty() && run.ink_bounds.is_empty());
        ink_bounds_match && self.has_compositor_metadata == run.has_compositor_metadata
    }
}

// The kind of tape whose records are checked, which decides the commands they may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TapeKind {
    DisplayList,
    RecordsNestedInDisplayListRecord,
    Canvas2D,
}

fn validate_header_bytes(bytes: &[u8], kind: TapeKind) -> Result<DisplayListCommandHeader, ValidationError> {
    if bytes.len() < HEADER_SIZE {
        return Err("Display list ends inside a command header");
    }
    if DisplayListCommandType::from_u8(bytes[offset_of!(DisplayListCommandHeader, command_type)]).is_none() {
        return Err("Display list command has an invalid type");
    }
    if bytes[offset_of!(DisplayListCommandHeader, has_inline_transform)] > 1 {
        return Err("Display list command header has an invalid bool");
    }
    let header = read_header(bytes);
    match kind {
        TapeKind::DisplayList | TapeKind::RecordsNestedInDisplayListRecord => {
            if header.command_type.is_canvas_2d() {
                return Err("Display list holds a command of the canvas 2D stream");
            }
            // Tile keys and caret blinks find carets and scroll bars only among top-level records.
            if kind == TapeKind::RecordsNestedInDisplayListRecord
                && matches!(
                    header.command_type,
                    DisplayListCommandType::PaintCaret | DisplayListCommandType::PaintScrollBar
                )
            {
                return Err("Display list holds a caret or scroll bar inside another record");
            }
        }
        TapeKind::Canvas2D => {
            if !header.command_type.is_canvas_2d() {
                return Err("Canvas 2D stream holds a command of a display list");
            }
            // A canvas draws its commands one by one under its state.
            if header.inline_clip_count != 0 || header.has_inline_transform {
                return Err("Canvas 2D stream command has inline clips or an inline transform");
            }
        }
    }
    Ok(header)
}

// Checks one stream of records, and pushes the nested record streams its commands hold onto `pending`.
fn validate_records<'a>(
    records: &'a [u8],
    kind: TapeKind,
    pending: &mut Vec<&'a [u8]>,
    mut summary: Option<&mut RunSummary>,
) -> Result<(), ValidationError> {
    let mut offset = 0;
    while offset < records.len() {
        let header = validate_header_bytes(&records[offset..], kind)?;
        let payload_size = header.payload_size as usize;
        let payload_start = offset + HEADER_SIZE;
        if !payload_size.is_multiple_of(COMMAND_ALIGNMENT) || payload_size > records.len() - payload_start {
            return Err("Display list command record does not fit its stream");
        }
        let payload = Payload {
            bytes: &records[payload_start..payload_start + payload_size],
        };
        let entries_size = usize::from(header.inline_clip_count) * INLINE_CLIP_ENTRY_SIZE
            + if header.has_inline_transform {
                INLINE_TRANSFORM_ENTRY_SIZE
            } else {
                0
            };
        let struct_size = command_struct_size(header.command_type);
        if entries_size > payload_size || struct_size > payload_size - entries_size {
            return Err("Display list command payload is too small for its command");
        }
        let entries_offset = payload_size - entries_size;
        if !entries_offset.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Display list command tail entries are not aligned");
        }
        let mut nested = NestedSpans {
            payload,
            struct_size,
            entries_offset,
            spans: Vec::new(),
        };
        validate_command_fields(header.command_type, payload, &mut nested)?;
        let clips_offset = entries_offset
            + if header.has_inline_transform {
                INLINE_TRANSFORM_ENTRY_SIZE
            } else {
                0
            };
        for index in 0..usize::from(header.inline_clip_count) {
            validate_inline_clip(payload, clips_offset + index * INLINE_CLIP_ENTRY_SIZE)?;
        }
        for (start, size) in nested.spans {
            pending.push(&payload.bytes[start..start + size]);
        }
        if let Some(summary) = summary.as_deref_mut() {
            summary.note(&header, payload.bytes);
        }
        offset = payload_start + payload_size;
    }
    Ok(())
}

fn read_run(bytes: &[u8]) -> Result<DisplayListCommandRun, ValidationError> {
    if bytes[offset_of!(DisplayListCommandRun, has_compositor_metadata)] > 1 {
        return Err("Display list command run has an invalid bool");
    }
    Ok(read_command(bytes))
}

/// Checks a tape and the raw bytes of its run table. Runs must start at zero, follow each other without gaps, stay
/// aligned, end at the tape's end, and summarize their records the way the builder does. Returns the runs.
pub fn validate_tape(tape: &[u8], run_bytes: &[u8]) -> Result<Vec<DisplayListCommandRun>, ValidationError> {
    if !tape.len().is_multiple_of(COMMAND_ALIGNMENT) || u32::try_from(tape.len()).is_err() {
        return Err("Display list tape has an invalid size");
    }
    if !run_bytes.len().is_multiple_of(RUN_SIZE) {
        return Err("Display list run table has an invalid size");
    }
    let mut runs = Vec::with_capacity(run_bytes.len() / RUN_SIZE);
    let mut pending = Vec::new();
    let mut next_offset = 0;
    for run_record in run_bytes.as_chunks::<RUN_SIZE>().0 {
        let run = read_run(run_record)?;
        let size = run.size as usize;
        if run.offset as usize != next_offset || size == 0 || !size.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Display list command runs do not cover the tape");
        }
        if size > tape.len() - next_offset {
            return Err("Display list command runs exceed the tape");
        }
        let mut summary = RunSummary::default();
        validate_records(
            &tape[next_offset..next_offset + size],
            TapeKind::DisplayList,
            &mut pending,
            Some(&mut summary),
        )?;
        while let Some(records) = pending.pop() {
            validate_records(records, TapeKind::RecordsNestedInDisplayListRecord, &mut pending, None)?;
        }
        if !summary.matches(&run) {
            return Err("Display list command run summary disagrees with its records");
        }
        if summary.holds_a_record_that_is_alone_in_its_run && summary.record_count != 1 {
            return Err("Display list command run holds a record that is alone in its run with other records");
        }
        next_offset += size;
        runs.push(run);
    }
    if next_offset != tape.len() {
        return Err("Display list command runs do not cover the tape");
    }
    Ok(runs)
}

/// Checks the tape of a segment of the canvas 2D stream, which is a run of records with no run table, each a command
/// of the canvas 2D stream that holds no nested records.
pub fn validate_canvas_2d_tape(tape: &[u8]) -> Result<(), ValidationError> {
    if !tape.len().is_multiple_of(COMMAND_ALIGNMENT) || u32::try_from(tape.len()).is_err() {
        return Err("Canvas 2D stream tape has an invalid size");
    }
    let mut pending = Vec::new();
    validate_records(tape, TapeKind::Canvas2D, &mut pending, None)?;
    debug_assert!(
        pending.is_empty(),
        "no command of the canvas 2D stream holds nested records"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::DisplayListBuilder;
    use crate::display_list::storage::write_run_with_zeroed_padding;
    use crate::display_list::test_fixtures::{caret, fill, scroll_bar};

    fn fill_rect() -> FillRect {
        fill(IntRect::new(0, 0, 10, 10), Color::default())
    }

    fn run_table_bytes(runs: &[DisplayListCommandRun]) -> Vec<u8> {
        let mut bytes = vec![0; runs.len() * RUN_SIZE];
        for (run, out) in runs.iter().zip(bytes.chunks_exact_mut(RUN_SIZE)) {
            write_run_with_zeroed_padding(run, out);
        }
        bytes
    }

    // A list from another process can hold records whose rects, clips and shadows reach past where coordinates fit.
    #[test]
    fn records_reaching_past_where_coordinates_fit_validate_with_bounds_whose_edges_fit() {
        use crate::display_list::builder::PendingInlineClip;
        use crate::display_list::commands::PaintOuterBoxShadow;
        use libgfx_rust::{CornerRadii, FloatRect};
        let mut builder = DisplayListBuilder::new();
        let fill_past_the_right_edge = FillRect {
            rect: IntRect::new(2_147_483_000, 0, 1000, 10),
            ..fill_rect()
        };
        builder.append(&fill_past_the_right_edge, &[], ContextRef::default());
        builder.append(&fill_past_the_right_edge, &[], ContextRef::default());
        builder.append_with_inline_clips(
            &fill_rect(),
            &[],
            ContextRef::default(),
            &[PendingInlineClip::intersecting_float_rect(FloatRect::new(
                2.0e9, 0.0, 2.0e8, 10.0,
            ))],
        );
        builder.append(
            &PaintOuterBoxShadow {
                color: Color::default(),
                blur_radius: i32::MAX as f32,
                device_content_rect: IntRect::new(0, 0, 10, 10),
                content_corner_radii: CornerRadii::default(),
                shadow_rect: IntRect::new(0, 0, 10, 10),
                shadow_corner_radii: CornerRadii::default(),
            },
            &[],
            ContextRef::default(),
        );
        let recorded = builder.finish();
        assert!(validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs)).is_ok());
        let edge_fits = |near: i32, length: i32| i32::try_from(i64::from(near) + i64::from(length)).is_ok();
        assert!(recorded.command_runs.iter().all(|run| {
            edge_fits(run.ink_bounds.x, run.ink_bounds.width) && edge_fits(run.ink_bounds.y, run.ink_bounds.height)
        }));
        // The blur of the shadow reaches as far as bounds do.
        assert!(
            recorded.command_runs[0]
                .ink_bounds
                .contains_rect(IntRect::new(0, 0, 10, 10))
        );
    }

    #[test]
    fn run_ink_bounds_are_checked_against_the_payloads_of_their_records() {
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_rect(), &[], ContextRef::default());
        let recorded = builder.finish();
        let run_bytes = run_table_bytes(&recorded.command_runs);
        assert!(validate_tape(&recorded.bytes, &run_bytes).is_ok());

        let mut widened_tape = recorded.bytes.clone();
        let width_offset = HEADER_SIZE + offset_of!(FillRect, rect) + offset_of!(IntRect, width);
        widened_tape[width_offset..width_offset + 4].copy_from_slice(&20i32.to_ne_bytes());
        assert_eq!(
            validate_tape(&widened_tape, &run_bytes),
            Err("Display list command run summary disagrees with its records")
        );

        let widened_runs = [DisplayListCommandRun {
            ink_bounds: IntRect::new(0, 0, 20, 10),
            ..recorded.command_runs[0]
        }];
        assert!(validate_tape(&widened_tape, &run_table_bytes(&widened_runs)).is_ok());
    }

    #[test]
    fn an_isolated_group_with_a_filter_that_the_player_cannot_build_is_rejected() {
        let validate = |filter: &[u8]| {
            let mut builder = DisplayListBuilder::new();
            let mut group = builder.begin_group::<DrawIsolatedGroup>(Vec::new());
            builder.append(&fill_rect(), &[], ContextRef::default());
            let filter = builder.append_group_inline_data(&mut group, filter);
            let content = builder.group_content_span(&group);
            builder.finish_group(
                group,
                &DrawIsolatedGroup {
                    clip_rect: IntRect::new(0, 0, 10, 10).to_float(),
                    content,
                    mask: DisplayListDataSpan::default(),
                    filter,
                    opacity: 1.0,
                    compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    mask_kind: MaskKind::Alpha,
                },
                ContextRef::default(),
            );
            let recorded = builder.finish();
            validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs)).map(|_| ())
        };
        let blur = Filter::blur(2.0, 2.0, None).serialize();
        assert_eq!(validate(&blur), Ok(()));
        assert_eq!(validate(&[]), Ok(()));
        assert_eq!(
            validate(&blur[..blur.len() - 1]),
            Err("Display list command has a malformed filter")
        );
    }

    #[test]
    fn shadow_blur_radii_must_be_finite_and_nonnegative() {
        use libgfx_rust::CornerRadii;

        fn check(command: &impl DisplayListCommand, data: &[u8], expected: Result<(), ValidationError>) {
            let mut builder = DisplayListBuilder::new();
            builder.append(command, data, ContextRef::default());
            let recorded = builder.finish();
            let runs = run_table_bytes(&recorded.command_runs);
            assert_eq!(validate_tape(&recorded.bytes, &runs).map(|_| ()), expected);
        }

        let invalid = Err("Shadow blur radius must be finite and nonnegative");
        for (blur_radius, expected) in [
            (0.0_f32, Ok(())),
            (0.5, Ok(())),
            (f32::NAN, invalid),
            (f32::INFINITY, invalid),
            (f32::NEG_INFINITY, invalid),
            (-0.25, invalid),
        ] {
            let rect = IntRect::new(0, 0, 10, 10);
            check(
                &PaintOuterBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    device_content_rect: rect,
                    content_corner_radii: CornerRadii::default(),
                    shadow_rect: rect,
                    shadow_corner_radii: CornerRadii::default(),
                },
                &[],
                expected,
            );
            check(
                &PaintInnerBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    device_content_rect: rect,
                    content_corner_radii: CornerRadii::default(),
                    outer_shadow_rect: rect,
                    inner_shadow_rect: rect,
                    inner_shadow_corner_radii: CornerRadii::default(),
                },
                &[],
                expected,
            );
            check(
                &PaintPathBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    spread_distance: 0.0,
                    offset: Default::default(),
                    shape_path_bounding_rect: rect.to_float(),
                    shape_path_data: DisplayListDataSpan::default(),
                    spread_shadow_shape_path_data: DisplayListDataSpan::default(),
                    inner: false,
                },
                &[],
                expected,
            );
            let mut layers = [0; size_of::<[TextShadowLayer; 2]>()];
            let start = size_of::<TextShadowLayer>() + offset_of!(TextShadowLayer, blur_radius);
            layers[start..start + 4].copy_from_slice(&blur_radius.to_ne_bytes());
            check(
                &PaintTextShadow {
                    font_id: FontResourceId(1),
                    glyphs: DisplayListDataSpan::default(),
                    layers: DisplayListDataSpan {
                        offset: size_of::<PaintTextShadow>() as u32,
                        size: layers.len() as u32,
                    },
                    shadows_bounding_rect: rect,
                    rect,
                    translation: Default::default(),
                    scale: 1.0,
                    horizontal_scale: 1.0,
                    orientation: GlyphRunOrientation::Horizontal,
                    font_smoothing: 0,
                },
                &layers,
                expected,
            );
        }
    }

    #[test]
    fn each_bool_of_a_compositor_scrollbar_is_checked() {
        let mut builder = DisplayListBuilder::new();
        builder.append(
            &CompositorScrollbar {
                scroll_node_index: SpatialNodeIndex(1),
                thumb_rect: IntRect::new(90, 0, 10, 25),
                track_rect: IntRect::new(90, 0, 10, 100),
                expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
                expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
                scroll_size: 0.25,
                expanded_scroll_size: 0.25,
                min_scroll_offset: 0.0,
                max_scroll_offset: 300.0,
                vertical: true,
                ignores_pointer_input: false,
            },
            &[],
            ContextRef::default(),
        );
        let recorded = builder.finish();
        let run_bytes = run_table_bytes(&recorded.command_runs);
        assert!(validate_tape(&recorded.bytes, &run_bytes).is_ok());
        for offset in [
            offset_of!(CompositorScrollbar, vertical),
            offset_of!(CompositorScrollbar, ignores_pointer_input),
        ] {
            let mut tape = recorded.bytes.clone();
            tape[HEADER_SIZE + offset] = 2;
            assert_eq!(
                validate_tape(&tape, &run_bytes),
                Err("Display list command has an invalid bool")
            );
        }
    }

    #[test]
    fn a_caret_or_scroll_bar_is_refused_inside_another_record() {
        let caret = caret(IntRect::new(0, 0, 1, 10));
        let scroll_bar = scroll_bar(SpatialNodeIndex(1), IntRect::new(90, 0, 10, 100));
        let validate = |builder: DisplayListBuilder| {
            let recorded = builder.finish();
            validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs))
        };

        let mut top_level = DisplayListBuilder::new();
        top_level.append(&caret, &[], ContextRef::default());
        top_level.append(&scroll_bar, &[], ContextRef::default());
        assert!(validate(top_level).is_ok());

        let mut caret_in_group = DisplayListBuilder::new();
        let group = caret_in_group.begin_group::<DrawIsolatedGroup>(Vec::new());
        caret_in_group.append(&caret, &[], ContextRef::default());
        let content = caret_in_group.group_content_span(&group);
        caret_in_group.finish_group(
            group,
            &DrawIsolatedGroup {
                clip_rect: IntRect::new(0, 0, 10, 10).to_float(),
                content,
                mask: DisplayListDataSpan::default(),
                filter: DisplayListDataSpan::default(),
                opacity: 1.0,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                mask_kind: MaskKind::Alpha,
            },
            ContextRef::default(),
        );
        assert_eq!(
            validate(caret_in_group),
            Err("Display list holds a caret or scroll bar inside another record")
        );

        let mut scroll_bar_in_mask_content = DisplayListBuilder::new();
        let declaration = scroll_bar_in_mask_content.begin_group::<DeclareMaskContent>(Vec::new());
        scroll_bar_in_mask_content.append(&scroll_bar, &[], ContextRef::default());
        let content = scroll_bar_in_mask_content.group_content_span(&declaration);
        scroll_bar_in_mask_content.finish_group(
            declaration,
            &DeclareMaskContent {
                rect: IntRect::new(0, 0, 100, 100),
                effect: EffectNodeIndex(1),
                content,
            },
            ContextRef::default(),
        );
        assert_eq!(
            validate(scroll_bar_in_mask_content),
            Err("Display list holds a caret or scroll bar inside another record")
        );
    }
}
