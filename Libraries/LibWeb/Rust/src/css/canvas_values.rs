/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The CSS values of a 2D canvas context: the colors, lengths and filters that its attributes are set to, parsed as
//! the canvas parses them, and resolved against its canvas and its font.

use std::cell::Cell;

use libcompositing_rust::filter_bytes::{FfiFilterFunction, FfiFilterFunctionKind};
use libgfx_rust::{Color, ColorFilterType};

use crate::css::absolutize::{AbsolutizationContext, Absolutized, absolutize, number_from_value};
use crate::css::color_conversion;
pub use crate::css::color_resolution::FfiColorResolutionStyle;
use crate::css::color_resolution::{
    ColorResolutionInput, PREFERRED_COLOR_SCHEME_LIGHT, Rgba, resolve_color_for_interpolation, to_color,
};
use crate::css::css_pixels::CssPixels;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::parser::value_parser::{
    FfiValueParsingContext, FfiValueParsingContextKind, ParseContext, ParseOutcome, RandomFunctionIndex,
    parse_css_value_from_source, parse_entire_css_primitive_from_source,
};
use crate::css::property_metadata::property_id;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style_compute::{FfiFontMetrics, FfiLengthResolutionContext};
use crate::css::style_value::{RetainedStyleValueData, ShadowPayload, StyleValueData};
use crate::css::table_group_builder::{angle_degrees, length_px_unrounded};
use crate::css::value_codes::{VALUE_TYPE_COLOR, VALUE_TYPE_LENGTH};

/// A parsed CSS value of a canvas context, which it keeps to resolve again on every use.
pub type CanvasStyleValue = RetainedStyleValueData;

// The `CSS::Parser::SpecialContext` that the values of a canvas context are parsed in.
const SPECIAL_CONTEXT_CANVAS_CONTEXT_GENERIC_VALUE: u16 = 0;

// The kinds of a `StyleValueData::Filter`.
const FILTER_KIND_BLUR: u8 = 0;
const FILTER_KIND_DROP_SHADOW: u8 = 1;
const FILTER_KIND_HUE_ROTATE: u8 = 2;
const FILTER_KIND_COLOR: u8 = 3;

// The color types of the predefined color spaces of a canvas, in the order of Web::Bindings::PredefinedColorSpace.
const PREDEFINED_COLOR_SPACE_COLOR_TYPES: [u8; 4] = [
    color_conversion::SRGB,
    color_conversion::SRGB_LINEAR,
    color_conversion::DISPLAY_P3,
    color_conversion::DISPLAY_P3_LINEAR,
];

/// Parses the text with the parser state of the values of a canvas context, as a value of the property if there is
/// one.
fn with_canvas_parse_context<R>(property: Option<u16>, parse: impl FnOnce(&ParseContext) -> R) -> R {
    let special = FfiValueParsingContext {
        kind: FfiValueParsingContextKind::Special,
        value: SPECIAL_CONTEXT_CANVAS_CONTEXT_GENERIC_VALUE,
        secondary_value: 0,
        name: Default::default(),
    };
    let value_contexts = match property {
        Some(property) => [
            special,
            FfiValueParsingContext {
                kind: FfiValueParsingContextKind::Property,
                value: property,
                ..special
            },
        ],
        None => [special, special],
    };
    let random_function_index = RandomFunctionIndex::new(0);
    let context = ParseContext {
        value_contexts: ak::Span::new(&value_contexts[..if property.is_some() { 2 } else { 1 }]),
        random_function_index: Some(&random_function_index),
        ..Default::default()
    };
    parse(&context)
}

/// The text parsed as one value of the primitive CSS value type, as a canvas context parses it.
fn parse_primitive(text: &ak::Utf16String, value_type: u8) -> Option<CanvasStyleValue> {
    if text.is_empty() {
        return None;
    }
    let source: TokenizerInput = text.as_units().into();
    with_canvas_parse_context(None, |context| {
        // NB: This is CSS::infinite_range, the range of a single precision float.
        parse_entire_css_primitive_from_source(context, value_type, source, f64::from(f32::MIN), f64::from(f32::MAX))
    })
    .map(RetainedStyleValueData::from_arc)
}

/// https://drafts.csswg.org/css-color-4/#parse-a-css-color-value
/// The text parsed as a CSS <color>, unless it is not one.
pub fn parse_color(text: &ak::Utf16String) -> Option<CanvasStyleValue> {
    parse_primitive(text, VALUE_TYPE_COLOR)
}

/// The text parsed as a CSS <length> and the serialization of the length, unless it is not one.
pub fn parse_length(text: &ak::Utf16String) -> Option<(CanvasStyleValue, ak::Utf16String)> {
    let length = parse_primitive(text, VALUE_TYPE_LENGTH)?;
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, length.data(), SerializationMode::Normal);
    Some((length, sink.into_utf16_string()))
}

/// The metrics of the font of a canvas context, which font-relative lengths resolve against.
#[derive(Clone, Copy)]
pub struct CanvasFontMetrics {
    /// The computed size of the font in pixels, unrounded.
    pub font_size: f64,
    pub x_height: f32,
    pub cap_height: f32,
    pub zero_advance: f32,
}

/// What the values of a canvas context resolve against: the viewport of its canvas, the font of the context, and the
/// computed style that colors resolve against, which is that of a canvas element and none for an OffscreenCanvas.
pub struct CanvasEnvironment<'a> {
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub font: CanvasFontMetrics,
    /// Finds the computed style that colors resolve against, whose group payloads stay live until the next style
    /// update. It is only asked for when a color is resolved.
    pub color_style: &'a dyn Fn() -> FfiColorResolutionStyle,
}

/// The style of no element, which colors of an OffscreenCanvas resolve against.
pub fn no_color_style() -> FfiColorResolutionStyle {
    FfiColorResolutionStyle {
        inherited_ui_values: core::ptr::null(),
        inherited_text_values: core::ptr::null(),
    }
}

impl CanvasEnvironment<'_> {
    fn length_resolution_context(&self) -> FfiLengthResolutionContext {
        // NB: The metrics are CSSPixels in C++, so they are quantized as CSSPixels are.
        let metrics = FfiFontMetrics {
            font_size: self.font.font_size,
            x_height: CssPixels::nearest_value_for_f32(self.font.x_height).to_double(),
            cap_height: CssPixels::nearest_value_for_f32(self.font.cap_height).to_double(),
            zero_advance: CssPixels::nearest_value_for_f32(self.font.zero_advance).to_double(),
            // NB: This is CSS::InitialValues::line_height().
            line_height: 0.0,
        };
        FfiLengthResolutionContext {
            viewport_width: self.viewport_width,
            viewport_height: self.viewport_height,
            font_metrics: metrics,
            root_font_metrics: metrics,
            zoom: 1.0,
            // NB: A canvas context has no writing mode, so its inline axis is the horizontal one.
            subject_inline_axis_is_horizontal: true,
            ..Default::default()
        }
    }

    /// The value with the lengths in it absolutized against the canvas and the font.
    fn absolutize(&self, value: &CanvasStyleValue) -> CanvasStyleValue {
        let length = self.length_resolution_context();
        let context = AbsolutizationContext {
            length: &length,
            // FIXME: The spec doesn't specify what color scheme should be used here but other browsers always use light
            //        so we do too for compatibility. See https://github.com/whatwg/html/issues/12505
            scheme: Some(PREFERRED_COLOR_SCHEME_LIGHT),
            resolved_viewport_relative_length: Cell::new(false),
            // NB: Tree counting and random() functions aren't allowed in non-font canvas context values.
            tree_counting: None,
            random_base_values: &[],
            document_base_url: &[],
            style_sheet_resource_context: None,
            current_color: None,
        };
        match absolutize(value.data(), &context) {
            Some(Absolutized::Changed(value)) => value,
            Some(Absolutized::Unchanged) | None => value.clone_retained(),
        }
    }
}

/// What a color resolves against in the style.
fn color_resolution_input(style: &FfiColorResolutionStyle) -> ColorResolutionInput<'_> {
    // SAFETY: The environment finds a style whose group payloads stay live while no style update runs, which no
    //         resolution of a color does.
    unsafe { ColorResolutionInput::for_ffi_style(style) }
}

fn gfx_color(color: Rgba) -> Color {
    Color::from_rgba(color.r, color.g, color.b, color.a)
}

/// NB: A color is converted to the color space of a context, and clipped to its gamut, as the 'relative-colorimetric'
///     rendering intent does, which the conversions of the pixels of a context also use.
fn color_in_predefined_color_space(
    color: &StyleValueData,
    input: &ColorResolutionInput,
    color_space: u8,
    srgb_color: Color,
) -> Color {
    let target = PREDEFINED_COLOR_SPACE_COLOR_TYPES[usize::from(color_space)];
    if target == color_conversion::SRGB {
        return srgb_color;
    }
    let components = resolve_color_for_interpolation(color, input)
        .and_then(|resolved| color_conversion::convert(resolved.color_type, target, resolved.components));
    let Some(components) = components else {
        return srgb_color;
    };
    // NB: A NaN component quantizes to zero.
    let quantize = |component: f32| (component * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::from_rgba(
        quantize(components[0]),
        quantize(components[1]),
        quantize(components[2]),
        quantize(components[3]),
    )
}

/// The used color of a parsed CSS color, resolved against the environment, in sRGB and in the predefined color space
/// (the underlying value of a Web::Bindings::PredefinedColorSpace).
pub fn resolve_color(value: &CanvasStyleValue, environment: &CanvasEnvironment, color_space: u8) -> (Color, Color) {
    let absolutized = environment.absolutize(value);
    let style = (environment.color_style)();
    let input = color_resolution_input(&style);
    let srgb = to_color(absolutized.data(), &input).map_or(Color::default(), gfx_color);
    (
        srgb,
        color_in_predefined_color_space(absolutized.data(), &input, color_space, srgb),
    )
}

/// https://drafts.csswg.org/css-color/#parse-a-css-color-value
/// The text parsed as a CSS color with nothing to resolve it against, written in each predefined color space in the
/// order of Web::Bindings::PredefinedColorSpace, unless it is not a color.
pub fn parse_color_in_every_color_space(text: &ak::Utf16String) -> Option<[Color; 4]> {
    let color = parse_color(text)?;
    let input = crate::css::color_resolution::EMPTY_INPUT;
    let srgb = gfx_color(to_color(color.data(), &input)?);
    Some(core::array::from_fn(|color_space| {
        color_in_predefined_color_space(color.data(), &input, color_space as u8, srgb)
    }))
}

/// A parsed CSS length in CSS pixels, resolved against the environment.
pub fn resolve_length(value: &CanvasStyleValue, environment: &CanvasEnvironment) -> f32 {
    let absolutized = environment.absolutize(value);
    css_pixels_of(absolutized.data())
}

/// The C++ Length::from_style_value() followed by absolute_length_to_px().
fn css_pixels_of(length: &StyleValueData) -> f32 {
    CssPixels::nearest_value_for(length_px_unrounded(length, None).unwrap_or(0.0)).to_float()
}

/// An entry of a <filter-value-list>.
pub enum CanvasFilterEntry {
    /// A filter function, with its lengths and colors resolved.
    Function(FfiFilterFunction),
    /// A reference to an SVG filter, by the URL in it.
    Reference(ak::Utf16String),
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-filter
/// The entries of the text parsed as a <filter-value-list>, with the lengths and colors of its functions resolved
/// against the environment, unless it is not one.
pub fn parse_filter(text: &ak::Utf16String, environment: &CanvasEnvironment) -> Option<Vec<CanvasFilterEntry>> {
    // 2. Let parsedValue be the result of parsing the given values as a <filter-value-list>.
    //    If any property-independent style sheet syntax like 'inherit' or 'initial' is present,
    //    then this parsing must return failure.
    if text.is_empty() {
        return None;
    }
    let source: TokenizerInput = text.as_units().into();
    let ParseOutcome::Parsed(value) = with_canvas_parse_context(Some(property_id::FILTER), |context| {
        parse_css_value_from_source(context, property_id::FILTER, source)
    }) else {
        return None;
    };
    let value = RetainedStyleValueData::from_arc(value);
    if !matches!(value.data(), StyleValueData::ValueList { .. }) {
        return None;
    }

    let absolutized = environment.absolutize(&value);
    let StyleValueData::ValueList { values, .. } = absolutized.data() else {
        return None;
    };
    let plain = |kind, amount| FfiFilterFunction {
        kind,
        amount,
        offset_x: 0.0,
        offset_y: 0.0,
        color: Color::default(),
        color_operation: ColorFilterType::Brightness,
    };
    let mut entries = Vec::with_capacity(values.as_slice().len());
    for item in values.as_slice() {
        let function = match item.data() {
            StyleValueData::Url(url) => {
                let url = match url.url.units() {
                    TokenizerInput::Latin1(units) => ak::Utf16String::from_latin1(units),
                    TokenizerInput::Utf16(units) => ak::Utf16String::from_utf16(units),
                };
                entries.push(CanvasFilterEntry::Reference(url));
                continue;
            }
            StyleValueData::Filter {
                kind,
                color_operation,
                value,
            } => match *kind {
                FILTER_KIND_BLUR => plain(
                    FfiFilterFunctionKind::Blur,
                    length_px_unrounded(value.data(), None).unwrap_or(0.0) as f32,
                ),
                FILTER_KIND_COLOR => FfiFilterFunction {
                    color_operation: ColorFilterType::from_i32(i32::from(*color_operation))?,
                    ..plain(
                        FfiFilterFunctionKind::Color,
                        number_from_value(value.data(), 1.0).unwrap_or(1.0) as f32,
                    )
                },
                FILTER_KIND_HUE_ROTATE => plain(
                    FfiFilterFunctionKind::HueRotate,
                    angle_degrees(value.data()).unwrap_or(0.0) as f32,
                ),
                FILTER_KIND_DROP_SHADOW => {
                    let StyleValueData::Shadow(shadow) = value.data() else {
                        return None;
                    };
                    let ShadowPayload {
                        color,
                        offset_x,
                        offset_y,
                        blur_radius,
                        ..
                    } = &**shadow;
                    FfiFilterFunction {
                        kind: FfiFilterFunctionKind::DropShadow,
                        amount: blur_radius.optional_data().map_or(0.0, css_pixels_of),
                        offset_x: css_pixels_of(offset_x.data()),
                        offset_y: css_pixels_of(offset_y.data()),
                        color: color
                            .optional_data()
                            .and_then(|color| to_color(color, &color_resolution_input(&(environment.color_style)())))
                            .map_or(Color::from_rgb(0, 0, 0), gfx_color),
                        color_operation: ColorFilterType::Brightness,
                    }
                }
                _ => return None,
            },
            _ => return None,
        };
        entries.push(CanvasFilterEntry::Function(function));
    }
    Some(entries)
}
