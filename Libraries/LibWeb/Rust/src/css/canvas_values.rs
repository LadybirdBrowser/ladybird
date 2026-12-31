/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The CSS values of a 2D canvas context: the colors, lengths and filters that its attributes are set to, parsed as
//! the canvas parses them, and resolved against its canvas and its font.

use std::cell::Cell;
use std::sync::Arc;

use libcompositing_rust::filter_bytes::{FfiFilterFunction, FfiFilterFunctionKind};
use libgfx_rust::font::FrozenFontList;
use libgfx_rust::{Color, ColorFilterType};

use crate::css::absolutize::{
    AbsolutizationContext, Absolutized, ElementFacts, absolutize, absolutize_with_element_facts, number_from_value,
};
use crate::css::calc::{
    resolve_calculated_length_without_context, resolve_calculated_number_without_context,
    resolve_calculated_percentage_without_context,
};
use crate::css::color_conversion;
use crate::css::color_resolution::{
    ColorResolutionInput, PREFERRED_COLOR_SCHEME_LIGHT, Rgba, resolve_color_for_interpolation, to_color,
};
use crate::css::css_enums::{font_style_keyword, keyword};
use crate::css::css_pixels::CssPixels;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::parser::value_parser::{
    FfiValueParsingContext, ParseContext, RandomFunctionIndex, SpecialContext, parse_entire_css_primitive_from_source,
    parse_property_value_in_special_context,
};
use crate::css::property_metadata::property_id;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style::bridge::{
    FONT_RESOLUTION_FEATURE_INPUT_COUNT, FfiHostHandle, FontResolutionFeatureInput, FontResolutionRequest,
    FontSizeAdjustKind,
};
use crate::css::style::computed_style_read::{handle_value, is_in_display_none_subtree};
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::style_computer::DEFAULT_USER_FONT_SIZE;
use crate::css::style::style_update::update_style_for_element;
use crate::css::style::{FontRequest, PublishedFontFaces, ResolvedFor};
use crate::css::style_compute::{
    FfiComputedNumber, FfiFontMetrics, FfiLengthResolutionContext, collect_external_value_dependencies,
    compute_font_style, initial_value_handle, length_unit_is_absolute, px_length_unit, rust_compute_font_size,
    rust_compute_font_weight, rust_compute_font_width, value_is_computationally_independent,
};
use crate::css::style_value::{
    RetainedPropertyIdList, RetainedStyleValueData, RetainedStyleValueDataList, ShadowPayload, ShorthandPayload,
    StyleValueBox, StyleValueData,
};
use crate::css::table_group_builder::{angle_degrees, length_px_unrounded};
use crate::css::value_codes::{VALUE_TYPE_COLOR, VALUE_TYPE_LENGTH};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::cssom_view::viewport_rect;
use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::node::NodeCell;
use crate::html::navigable_container::node_navigable;
use crate::platform::font_plugin::FontPlugin;
use crate::stage::OnMainThread;

/// A parsed CSS value of a canvas context, which it keeps to resolve again on every use.
pub type CanvasStyleValue = RetainedStyleValueData;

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

/// The text parsed as one value of the primitive CSS value type, as a canvas context parses it.
fn parse_primitive(text: &ak::Utf16String, value_type: u8) -> Option<CanvasStyleValue> {
    if text.is_empty() {
        return None;
    }
    let special = FfiValueParsingContext::special(SpecialContext::CanvasContextGenericValue);
    let random_function_index = RandomFunctionIndex::new(0);
    let context = ParseContext {
        value_contexts: ak::Span::new(core::slice::from_ref(&special)),
        random_function_index: Some(&random_function_index),
        ..Default::default()
    };
    // NB: This is CSS::infinite_range, the range of a single precision float.
    parse_entire_css_primitive_from_source(
        &context,
        value_type,
        text.as_units().into(),
        f64::from(f32::MIN),
        f64::from(f32::MAX),
    )
    .map(RetainedStyleValueData::from_arc)
}

/// https://drafts.csswg.org/css-color-4/#parse-a-css-color-value
/// The text parsed as a CSS <color>, unless it is not one.
pub fn parse_color(text: &ak::Utf16String) -> Option<CanvasStyleValue> {
    parse_primitive(text, VALUE_TYPE_COLOR)
}

/// Whether `color` resolves without an element, whose style lengths in it could be relative to.
/// https://drafts.css-houdini.org/css-properties-values-api/#computationally-independent
pub fn color_is_computationally_independent(color: &CanvasStyleValue) -> bool {
    value_is_computationally_independent(color.data()) == Some(true)
}

/// The text parsed as a CSS <length> and the serialization of the length, unless it is not one.
pub fn parse_length(text: &ak::Utf16String) -> Option<(CanvasStyleValue, ak::Utf16String)> {
    let length = parse_primitive(text, VALUE_TYPE_LENGTH)?;
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, length.data(), SerializationMode::Normal);
    Some((length, sink.into_utf16_string()))
}

/// The metrics of the font of a canvas context, which font-relative lengths resolve against.
#[repr(C)]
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
    /// Finds the computed style that colors resolve against. It is only asked for when a color is resolved.
    pub color_style: &'a dyn Fn() -> CanvasColorStyle,
}

/// The computed style that the colors of a canvas resolve against.
pub struct CanvasColorStyle {
    scheme: Option<u8>,
    current_color: Option<Rgba>,
    current_color_value: Option<RetainedStyleValueData>,
}

impl CanvasColorStyle {
    /// The style of no element, which colors of an OffscreenCanvas resolve against.
    pub const NONE: Self = Self {
        scheme: None,
        current_color: None,
        current_color_value: None,
    };

    /// The style of the canvas element, brought up to date.
    pub fn of_element(cx: impl OnMainThread, canvas: &NodeCell) -> Self {
        let (mut main_thread, canvas) = main_thread_and_node(cx, canvas);
        let canvas = AbstractElement::of_element(canvas);
        update_style_for_element(&mut main_thread, canvas, FfiStyleUpdateMode::OnlyIfNeeded);
        canvas.installed_style(&main_thread).map_or(Self::NONE, |style| {
            let style = style.computed_values();
            Self {
                scheme: Some(style.inherited_ui().color_scheme),
                current_color: Some(Rgba::from_packed(style.inherited_text().color)),
                current_color_value: handle_value(&style.inherited_text().color_style_value)
                    .map(RetainedStyleValueData::from_arc),
            }
        })
    }

    /// What a color resolves against in the style.
    fn color_resolution_input(&self) -> ColorResolutionInput<'_> {
        ColorResolutionInput {
            scheme: self.scheme,
            current_color: self.current_color,
            current_color_value: self.current_color_value.as_ref().map(RetainedStyleValueData::data),
            length: None,
            channels: None,
        }
    }
}

impl CanvasEnvironment<'_> {
    fn length_resolution_context(&self) -> FfiLengthResolutionContext {
        let font = self.font;
        // NB: The initial value of line-height is `normal`, which counts as 0 here.
        let metrics = FfiFontMetrics::new(font.font_size, [font.x_height, font.cap_height, font.zero_advance], 0.0);
        // NB: A canvas context has no writing mode, so its inline axis is the horizontal one.
        FfiLengthResolutionContext::new(
            (self.viewport_width, self.viewport_height),
            (metrics, false),
            (metrics, false),
            true,
        )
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
    let input = style.color_resolution_input();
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
    let value = parse_property_value_in_special_context(
        SpecialContext::CanvasContextGenericValue,
        property_id::FILTER,
        text.as_units().into(),
    )?;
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
                            .and_then(|color| to_color(color, &(environment.color_style)().color_resolution_input()))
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

/// The metrics of the default font of a context, 10px sans-serif, which font-relative lengths resolve against.
pub fn default_font_metrics() -> CanvasFontMetrics {
    // NB: The default font for a canvas is 10px sans-serif so we use a point size of 8 here.
    let font = FontPlugin::the().default_font(8.0);
    let metrics = &font.facts().metrics;
    CanvasFontMetrics {
        font_size: 10.0,
        x_height: metrics.x_height,
        cap_height: metrics.cap_height,
        zero_advance: metrics.advance_of_ascii_zero,
    }
}

/// What the font of a canvas context inherits: from a canvas element that is connected and has a navigable, its computed
/// style, and otherwise the initial values with a font size of 10px.
pub struct CanvasFontEnvironment {
    font_size: CssPixels,
    math_depth: i32,
    font_weight: f64,
}

impl Default for CanvasFontEnvironment {
    fn default() -> Self {
        Self {
            font_size: CssPixels::from_integer(10),
            math_depth: 0,
            font_weight: 400.0,
        }
    }
}

impl CanvasFontEnvironment {
    /// What `font` inherits from the canvas element, whose style, which the lengths of the font resolve against, this
    /// brings up to date.
    pub fn of_element(cx: impl OnMainThread, canvas: &NodeCell, font: &CanvasParsedFont) -> Self {
        let (mut main_thread, canvas) = main_thread_and_node(cx, canvas);
        // NB: Container query length units are relative to the size of a container, which layout decides.
        if collect_external_value_dependencies(font.value.data()).container_relative_length_unit_mask != 0 {
            update_layout(&mut main_thread, canvas.document(), UpdateLayoutReason::CanvasFont);
        }
        // NB: Once pending style work is settled, the canvas's installed style is current, unless it is below
        //     display:none, where style updates leave it stale. Only then is its style computed again.
        let element = AbstractElement::of_element(canvas);
        update_style_for_element(&mut main_thread, element, FfiStyleUpdateMode::OnlyIfNeeded);
        if element
            .installed_style(&main_thread)
            .is_none_or(is_in_display_none_subtree)
        {
            update_style_for_element(&mut main_thread, element, FfiStyleUpdateMode::Normal);
        }

        if !canvas.is_connected() || node_navigable(canvas).is_none() {
            return Self::default();
        }
        // NOTE: The canvas itself is considered the inheritance parent
        element
            .installed_style(&main_thread)
            .map_or_else(Self::default, |style| {
                let font = style.computed_values().font();
                Self {
                    font_size: font.font_size,
                    math_depth: font.math_depth,
                    font_weight: font.font_weight,
                }
            })
    }
}

/// The size of the viewport that the lengths of the canvas element resolve against.
pub fn viewport_size(cx: impl OnMainThread, canvas: &NodeCell) -> (f64, f64) {
    let (_, canvas) = main_thread_and_node(cx, canvas);
    let viewport = viewport_rect(canvas.document());
    (viewport.width.to_double(), viewport.height.to_double())
}

/// The text drawing styles of a context that select the fonts of its text beside its font, by the indices of their
/// values in their IDL enumerations.
#[derive(Clone, Copy)]
pub struct CanvasFontSelection {
    pub font_kerning: u8,
    pub font_stretch: u8,
    pub font_variant_caps: u8,
    pub text_rendering: u8,
}

/// The font of a canvas context.
pub struct CanvasFont {
    /// The cascade of fonts that its text is drawn with.
    pub cascade: Arc<FrozenFontList>,
    /// The computed size of the font in pixels, unrounded, which lengths relative to it scale.
    pub font_size: f64,
    /// What the font attribute returns.
    pub serialized: ak::Utf16String,
}

/// The value of the longhand of the shorthand value.
fn longhand_of(value: &StyleValueData, property: u16) -> Option<&RetainedStyleValueData> {
    let StyleValueData::Shorthand(shorthand) = value else {
        return None;
    };
    let ShorthandPayload {
        sub_properties, values, ..
    } = &**shorthand;
    values
        .as_slice()
        .get(sub_properties.as_slice().iter().position(|id| *id == property)?)
}

/// A computed number of a font property: the absolutized value if it is the computed value, the number that the
/// computation gives, or the number that the calculation resolves to.
fn computed_number(
    absolutized: CanvasStyleValue,
    compute: impl FnOnce(&StyleValueData) -> FfiComputedNumber,
    resolve_calculation: impl FnOnce(&StyleValueData) -> Option<f64>,
    value_of: impl FnOnce(f64) -> StyleValueData,
) -> Option<CanvasStyleValue> {
    let computation = compute(absolutized.data());
    if computation.handled {
        if computation.unchanged {
            return Some(absolutized);
        }
        return Some(RetainedStyleValueData::from_owned(value_of(computation.value)));
    }
    let value = resolve_calculation(absolutized.data())?;
    Some(RetainedStyleValueData::from_owned(value_of(value)))
}

/// A value of the font attribute, parsed as a CSS font.
#[derive(Clone)]
pub struct CanvasParsedFont {
    value: RetainedStyleValueData,
    is_context_independent: bool,
}

impl CanvasParsedFont {
    /// Whether the font resolves to the same font whatever the style of the canvas and the size of the viewport are.
    pub fn is_context_independent(&self) -> bool {
        self.is_context_independent
    }
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-font
/// A value of the font attribute, parsed as a CSS font, unless the value is not one. A canvas element parses the value
/// as on-screen canvas context font values are parsed.
pub fn parse_font(text: &ak::Utf16String, is_on_screen: bool) -> Option<CanvasParsedFont> {
    // The font IDL attribute, on setting, must be parsed as a CSS <'font'> value (but without supporting
    // property-independent style sheet syntax like 'inherit'),
    let special_context = if is_on_screen {
        SpecialContext::OnScreenCanvasContextFontValue
    } else {
        SpecialContext::CanvasContextGenericValue
    };
    let parsed = parse_property_value_in_special_context(special_context, property_id::FONT, text.as_units().into());

    // If the new value is syntactically incorrect (including using property-independent style sheet syntax like
    // 'inherit' or 'initial'), then it must be ignored, without assigning a new font value.
    let value = RetainedStyleValueData::from_arc(parsed?);
    if !matches!(value.data(), StyleValueData::Shorthand(_)) {
        return None;
    }

    // OPTIMIZATION: A font whose size, weight, style and width are all absolute resolves to the same font whatever the
    //               style of the canvas and the size of the viewport are. The context keeps such a font, so that it
    //               does not resolve the same value again.
    let longhand = |property| longhand_of(value.data(), property).map(RetainedStyleValueData::data);
    let font_size_is_absolute = matches!(longhand(property_id::FONT_SIZE), Some(StyleValueData::Length { unit, .. }) if length_unit_is_absolute(*unit));
    let font_weight_is_absolute = matches!(
        longhand(property_id::FONT_WEIGHT),
        Some(
            StyleValueData::Number { .. }
                | StyleValueData::Keyword {
                    keyword: keyword::NORMAL | keyword::BOLD
                }
        )
    );
    let font_style_is_absolute = matches!(
        longhand(property_id::FONT_STYLE),
        Some(StyleValueData::FontStyle { angle_value, .. })
            if matches!(angle_value.optional_data(), None | Some(StyleValueData::Angle { .. }))
    );
    let font_width_is_absolute = matches!(
        longhand(property_id::FONT_WIDTH),
        Some(StyleValueData::Keyword { .. } | StyleValueData::Percentage { .. })
    );
    let is_context_independent =
        font_size_is_absolute && font_weight_is_absolute && font_style_is_absolute && font_width_is_absolute;

    Some(CanvasParsedFont {
        value,
        is_context_independent,
    })
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-font
/// The font that a parsed value of the font attribute describes, resolved in the environment, unless a calculation in
/// it does not resolve. A canvas element, whose style is up to date, resolves its lengths against itself. An OffscreenCanvas resolves them against
/// the default font of a context.
pub fn resolve_font(
    font: &CanvasParsedFont,
    environment: &CanvasFontEnvironment,
    font_faces: &PublishedFontFaces,
    element: Option<(impl OnMainThread, &NodeCell)>,
    font_selection: CanvasFontSelection,
) -> Option<CanvasFont> {
    // and the resulting font must be assigned to the context, with the 'line-height' component forced to 'normal',
    // with the 'font-size' component converted to CSS pixels, and with system fonts being computed to explicit values.
    let font = &font.value;
    let longhand = |property| longhand_of(font.data(), property).expect("a font value has every longhand of font");

    // FIXME: We will need to absolutize this once we support ident() functions
    let font_family = longhand(property_id::FONT_FAMILY).clone_retained();

    let is_connected = element
        .as_ref()
        .is_some_and(|&(cx, cell)| bindings::is_connected(cx, cell));
    // NB: Tree counting functions are allowed in the font of a canvas element, connected or not, unlike in that of an
    //     OffscreenCanvas.
    let mut element_facts = element.map(|(cx, cell)| ElementFacts::of_script_call(cx, cell));
    let viewport = element_facts.as_mut().and_then(ElementFacts::viewport_size);
    let length = match &mut element_facts {
        Some(facts) if is_connected && viewport.is_some() => facts.length_resolution_context_and_color_scheme().0,
        _ => {
            let viewport = viewport.unwrap_or_default();
            CanvasEnvironment {
                viewport_width: viewport.width,
                viewport_height: viewport.height,
                font: default_font_metrics(),
                color_style: &|| CanvasColorStyle::NONE,
            }
            .length_resolution_context()
        }
    };
    let absolutized = |property| {
        let value = longhand(property);
        match absolutize_with_element_facts(value.data(), &length, None, &[], element_facts.as_ref()) {
            Some(Absolutized::Changed(value)) => value,
            Some(Absolutized::Unchanged) | None => value.clone_retained(),
        }
    };

    let inherited_font_size = environment.font_size.to_double();
    let font_size = computed_number(
        absolutized(property_id::FONT_SIZE),
        |value| {
            rust_compute_font_size(
                value,
                // NOTE: Since we can't set a math depth directly here we always use the inherited value for the
                //       computed value
                environment.math_depth,
                environment.font_size.raw_value(),
                environment.math_depth,
                DEFAULT_USER_FONT_SIZE.raw_value(),
            )
        },
        |calculation| resolve_calculated_length_without_context(calculation, inherited_font_size),
        |value| StyleValueData::Length {
            unit: px_length_unit(),
            value,
        },
    )?;
    let font_style = {
        let absolutized = absolutized(property_id::FONT_STYLE);
        if let Some(font_style) = compute_font_style(absolutized.data()) {
            RetainedStyleValueData::from_owned(StyleValueData::FontStyle {
                font_style,
                angle_value: RetainedStyleValueData::none(),
            })
        } else {
            absolutized
        }
    };
    let font_weight = computed_number(
        absolutized(property_id::FONT_WEIGHT),
        |value| rust_compute_font_weight(value, environment.font_weight),
        resolve_calculated_number_without_context,
        |value| StyleValueData::Number { value },
    )?;
    let font_width = computed_number(
        absolutized(property_id::FONT_WIDTH),
        rust_compute_font_width,
        resolve_calculated_percentage_without_context,
        |value| StyleValueData::Percentage { value },
    )?;
    // NB: This doesn't require absolutization since only the font-variant-caps longhand can be set and that can only
    //     be a keyword value
    let font_variant = longhand(property_id::FONT_VARIANT).clone_retained();

    let initial = |property| initial_value_handle(property).clone_retained();
    let resolved_font = StyleValueData::Shorthand(StyleValueBox::new(ShorthandPayload {
        shorthand_property: property_id::FONT,
        sub_properties: RetainedPropertyIdList::from_vec(vec![
            // Set explicitly https://drafts.csswg.org/css-fonts/#font-prop
            property_id::FONT_FAMILY,
            property_id::FONT_SIZE,
            property_id::FONT_WIDTH,
            property_id::FONT_STYLE,
            property_id::FONT_VARIANT,
            property_id::FONT_WEIGHT,
            property_id::LINE_HEIGHT,
            // Reset implicitly https://drafts.csswg.org/css-fonts/#font-prop
            property_id::FONT_FEATURE_SETTINGS,
            property_id::FONT_KERNING,
            property_id::FONT_LANGUAGE_OVERRIDE,
            property_id::FONT_OPTICAL_SIZING,
            property_id::FONT_VARIATION_SETTINGS,
            property_id::FONT_SIZE_ADJUST,
        ]),
        values: RetainedStyleValueDataList::from_retained_values(vec![
            // Set explicitly
            font_family.clone_retained(),
            font_size.clone_retained(),
            font_width.clone_retained(),
            font_style.clone_retained(),
            font_variant.clone_retained(),
            font_weight.clone_retained(),
            // NB: line-height is forced to normal (i.e. the initial value)
            initial(property_id::LINE_HEIGHT),
            // Reset implicitly
            initial(property_id::FONT_FEATURE_SETTINGS),
            initial(property_id::FONT_KERNING),
            initial(property_id::FONT_LANGUAGE_OVERRIDE),
            initial(property_id::FONT_OPTICAL_SIZING),
            initial(property_id::FONT_VARIATION_SETTINGS),
            initial(property_id::FONT_SIZE_ADJUST),
        ]),
    }));

    let mut feature_values: [Option<RetainedStyleValueData>; FONT_RESOLUTION_FEATURE_INPUT_COUNT] = Default::default();
    let keyword_value = |keyword| RetainedStyleValueData::from_owned(StyleValueData::Keyword { keyword });
    if let Some(caps) = longhand_of(font_variant.data(), property_id::FONT_VARIANT_CAPS)
        && matches!(
            caps.data(),
            StyleValueData::Keyword {
                keyword: keyword::SMALL_CAPS
            }
        )
    {
        feature_values[FontResolutionFeatureInput::FontVariantCaps as usize] = Some(caps.clone_retained());
    }

    // https://html.spec.whatwg.org/multipage/canvas.html#text-preparation-algorithm
    // NB: The text preparation algorithm sets 'font-kerning', 'font-stretch', 'font-variant-caps' and SVG
    //     'text-rendering' from the fontKerning, fontStretch, fontVariantCaps and textRendering attributes of the
    //     context. They select the fonts of the text, so they are applied when the font is resolved.
    // AD-HOC: fontStretch and fontVariantCaps only apply when they are not "normal", so that the font-stretch and
    //         font-variant-caps components of the font still apply when they are.
    let StyleValueData::Percentage {
        value: mut font_width_percentage,
    } = *font_width.data()
    else {
        return None;
    };
    const FONT_KERNING_KEYWORDS: [u16; 3] = [keyword::AUTO, keyword::NORMAL, keyword::NONE];
    if font_selection.font_kerning != 0
        && let Some(keyword) = FONT_KERNING_KEYWORDS.get(usize::from(font_selection.font_kerning))
    {
        feature_values[FontResolutionFeatureInput::FontKerning as usize] = Some(keyword_value(*keyword));
    }
    const FONT_STRETCH_PERCENTAGES: [f64; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
    if font_selection.font_stretch != 4
        && let Some(percentage) = FONT_STRETCH_PERCENTAGES.get(usize::from(font_selection.font_stretch))
    {
        font_width_percentage = *percentage;
    }
    const FONT_VARIANT_CAPS_KEYWORDS: [u16; 7] = [
        keyword::NORMAL,
        keyword::SMALL_CAPS,
        keyword::ALL_SMALL_CAPS,
        keyword::PETITE_CAPS,
        keyword::ALL_PETITE_CAPS,
        keyword::UNICASE,
        keyword::TITLING_CAPS,
    ];
    if font_selection.font_variant_caps != 0
        && let Some(keyword) = FONT_VARIANT_CAPS_KEYWORDS.get(usize::from(font_selection.font_variant_caps))
    {
        feature_values[FontResolutionFeatureInput::FontVariantCaps as usize] = Some(keyword_value(*keyword));
    }
    const TEXT_RENDERING_KEYWORDS: [u16; 4] = [
        keyword::AUTO,
        keyword::OPTIMIZESPEED,
        keyword::OPTIMIZELEGIBILITY,
        keyword::GEOMETRICPRECISION,
    ];
    if font_selection.text_rendering != 0
        && let Some(keyword) = TEXT_RENDERING_KEYWORDS.get(usize::from(font_selection.text_rendering))
    {
        feature_values[FontResolutionFeatureInput::TextRendering as usize] = Some(keyword_value(*keyword));
    }

    let font_size_px = length_px_unrounded(font_size.data(), None)?;
    let font_slope = match font_style.data() {
        StyleValueData::FontStyle { font_style, .. } => match *font_style {
            font_style_keyword::ITALIC => 1,
            font_style_keyword::OBLIQUE => 2,
            // FIXME: Implement `left`, `right`, and `oblique <angle>`
            _ => 0,
        },
        _ => 0,
    };
    let StyleValueData::Number { value: font_weight } = *font_weight.data() else {
        return None;
    };
    let handle = |value: &RetainedStyleValueData| FfiHostHandle::from_pointer(value.pointer().cast());
    // https://drafts.csswg.org/css-font-loading/#font-source
    let request = FontRequest::new(FontResolutionRequest {
        font_family: handle(&font_family),
        font_feature_values: core::array::from_fn(|index| {
            feature_values[index]
                .as_ref()
                .map_or(FfiHostHandle::from_pointer(core::ptr::null()), handle)
        }),
        font_size_raw: CssPixels::nearest_value_for(font_size_px).raw_value(),
        font_slope,
        font_weight,
        font_width: font_width_percentage,
        // NB: This is FontOpticalSizing::Auto.
        font_optical_sizing: 0,
        generic_font_language: Default::default(),
        font_oblique_angle: 14.0,
        font_synthesis: 0,
        font_size_adjust: FontSizeAdjustKind::None,
        font_size_adjust_metric: 0,
        font_size_adjust_value: 0.0,
        font_feature_values_scope: 0,
        font_environment_generation: font_faces.environment_generation(),
    });
    let resolved = font_faces.resolve(&request, ResolvedFor::Fork);

    // On getting, the font attribute must return the serialized form of the current font of the context (with no
    // 'line-height' component).
    let mut serialized = TextSink::new();
    serialize_style_value(&mut serialized, &resolved_font, SerializationMode::ResolvedValue);
    Some(CanvasFont {
        cascade: resolved.cascade,
        font_size: font_size_px,
        serialized: serialized.into_utf16_string(),
    })
}

// NB: A style sheet loads and unloads its fonts when it is added, removed, enabled or disabled, but a change of what
//     its media queries match waits for the next style update. An @font-face rule inside an @media rule can come or go
//     there, so the font environment generation of a canvas element is current only after that update.
pub fn update_style_for_font(cx: impl OnMainThread, canvas: &NodeCell) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, canvas);
    if canvas.document_core().needs_media_rule_evaluation() {
        update_style_for_element(
            &mut main_thread,
            AbstractElement::of_element(canvas),
            FfiStyleUpdateMode::OnlyIfNeeded,
        );
    }
}
