/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The value of an input element in the Color state, https://html.spec.whatwg.org/multipage/input.html#color-state-(type=color)

use crate::css::color_conversion;
use crate::css::color_resolution::{EMPTY_INPUT, resolve_color_for_interpolation, to_color};
use crate::css::css_string::CssString;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex, parse_entire_css_primitive_from_source};
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style_value::{
    ColorBase, ColorFunctionPayload, RetainedStyleValueData, StyleValueBox, StyleValueData, shared_style_value,
};
use crate::css::style_value_arc::StyleValueArc;
use crate::css::value_codes::{COLOR_SYNTAX_MODERN, VALUE_TYPE_COLOR};
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::{StringField, equals_ignoring_ascii_case};
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace, has_attribute};
use crate::html::text_control::{TEXT_CONTROL_DIRTY_VALUE, text_control_core};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://html.spec.whatwg.org/multipage/infrastructure.html#parse-a-css-color-value
/// The input parsed as a <color>, unless it is not one. NB: The used color is resolved against the initial values of
/// the properties as it is converted to a color space, see [`used_color_components_in_color_space`].
fn parse_a_css_color_value(input: TokenizerInput<'_>) -> Option<StyleValueArc> {
    // 1. Parse input as a <color>. If the result is failure, return failure; otherwise, let color be the result.
    if input.is_empty() {
        return None;
    }
    let random_function_index = RandomFunctionIndex::new(0);
    let context = ParseContext {
        random_function_index: Some(&random_function_index),
        ..Default::default()
    };
    // NB: This is CSS::infinite_range, the range of a single precision float.
    parse_entire_css_primitive_from_source(
        &context,
        VALUE_TYPE_COLOR,
        input,
        f64::from(f32::MIN),
        f64::from(f32::MAX),
    )

    // 3. Let used color be the result of resolving color to a used color. If the value of other properties on the
    //    element a <color> is on is required to do the resolution (such as resolving a 'currentcolor' or system
    //    color), use element if it was passed, or the initial values of the properties if not.
    // 4. Return used color.
}

/// Whether parsing the value parses as a CSS color value.
pub(crate) fn parses_as_a_css_color_value(value: &ak::Utf16String) -> bool {
    parse_a_css_color_value(value.as_units().into()).is_some()
}

/// The color resolved to a used color against the initial values of the properties, and converted to the color space
/// of the color type.
fn used_color_components_in_color_space(color: &StyleValueData, color_type: u8) -> [f32; 4] {
    let Some(components) = resolve_color_for_interpolation(color, &EMPTY_INPUT)
        .and_then(|resolved| color_conversion::convert(resolved.color_type, color_type, resolved.components))
    else {
        return [0.0, 0.0, 0.0, 1.0];
    };

    // NB: Converting a color with infinite components to another color space can produce infinite or NaN components,
    //     which serialize to strings that do not parse as a color. Keep the components finite.
    components.map(|component| {
        if component.is_nan() {
            0.0
        } else {
            component.clamp(f32::MIN, f32::MAX)
        }
    })
}

/// The value of `input` as a color, resolved against the initial values of the properties, or opaque black where it
/// does not parse as one.
fn value_as_color(input: NodeRef) -> [u8; 4] {
    let value = text_control_core(&input).value();
    parse_a_css_color_value(value.as_units().into())
        .and_then(|color| to_color(&color, &EMPTY_INPUT))
        .map_or([0, 0, 0, 255], |color| [color.r, color.g, color.b, color.a])
}

/// https://html.spec.whatwg.org/multipage/input.html#update-a-color-well-control-color
/// NB: This returns the string that the element's value is set to, as the value sanitization algorithm does. Callers
///     that are about to set the element's value to element_value pass it, as the value sanitization algorithm runs
///     before the new value is stored.
pub(crate) fn update_a_color_well_control_color(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    element_value: ak::Utf16String,
) -> ak::Utf16String {
    let element = as_element(main_thread, input);

    // 1. Assert: element is an input element whose type attribute is in the Color state.

    // 2. Let value be the result of running these steps:
    //    1. If element's dirty value flag is false, then return the result of getting an attribute by namespace and
    //       local name given null, "value", and element.
    //    2. Return element's value.
    let attribute_value;
    let value = if !text_control_core(&input).has(TEXT_CONTROL_DIRTY_VALUE) {
        attribute_value = attribute_in_no_namespace(element, ak::fly_string_raw!("value")).map(StringField::units);
        attribute_value.map_or(TokenizerInput::Latin1(&[]), TokenizerInput::from)
    } else {
        element_value.as_units().into()
    };

    // 3. Let color be the result of parsing value.
    // 4. If color is failure, then set color to opaque black.
    let color = parse_a_css_color_value(value).unwrap_or_else(opaque_black);

    // 5. Set element's value to the result of serializing a color well control color given element and color.
    serialize_a_color_well_control_color(main_thread, input, &color)
}

/// Opaque black, as rgb(0, 0, 0) in the legacy syntax.
fn opaque_black() -> StyleValueArc {
    let number = |value| RetainedStyleValueData::from_arc(shared_style_value(StyleValueData::Number { value }));
    StyleValueArc::new(StyleValueData::ColorFunction(StyleValueBox::new(
        ColorFunctionPayload {
            color_base: ColorBase {
                has_color_type: true,
                color_type: color_conversion::RGB,
                color_syntax: 0,
            },
            channel_0: number(0.0),
            channel_1: number(0.0),
            channel_2: number(0.0),
            alpha: number(1.0),
            has_name: false,
            name: CssString::none(),
            origin_color: RetainedStyleValueData::none(),
        },
    )))
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-colorspace
/// Whether the colorspace attribute of `input` is in the Display P3 state, rather than the Limited sRGB state.
fn colorspace_is_display_p3(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    // The attribute's missing value default and invalid value default are both the Limited sRGB state.
    attribute(as_element(main_thread, input), ak::fly_string_raw!("colorspace"))
        .is_some_and(|value| equals_ignoring_ascii_case(value.units(), ak::Utf16StringUnits::Ascii(b"display-p3")))
}

/// https://html.spec.whatwg.org/multipage/input.html#serialize-a-color-well-control-color
fn serialize_a_color_well_control_color(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    color: &StyleValueData,
) -> ak::Utf16String {
    // 1. Assert: element is an input element whose type attribute is in the Color state.

    // 2. Let htmlCompatible be false.
    let mut html_compatible = false;

    // 3. If element's alpha attribute is not specified, then set color's alpha component to be fully opaque.
    // NB: Converting color to another color space keeps its alpha component, so this is applied as part of the
    //     conversion below.
    let has_alpha_attribute = has_attribute(as_element(main_thread, input), ak::fly_string_raw!("alpha"));
    let convert_color = |color_type| {
        let mut components = used_color_components_in_color_space(color, color_type);
        if !has_alpha_attribute {
            components[3] = 1.0;
        }
        components
    };

    let mut components;
    let color_type;

    // 4. If element's colorspace attribute is in the Limited sRGB state:
    if !colorspace_is_display_p3(main_thread, input) {
        // 1. Set color to color converted to the 'srgb' color space.
        color_type = color_conversion::SRGB;
        components = convert_color(color_type);

        // 2. Round each of color's components so they are in the range 0 to 255, inclusive. Components are to be
        //    rounded towards +∞.
        for component in &mut components {
            *component = ((*component * 255.0).clamp(0.0, 255.0) + 0.5).floor();
        }

        // 3. If element's alpha attribute is not specified, then set htmlCompatible to true.
        if !has_alpha_attribute {
            html_compatible = true;
        }
        // NOTE: This intentionally uses a different serialization path for compatibility with an earlier version of
        //       the color well control.
        // 4. Otherwise, set color to color converted using the 'color()' function.
        else {
            for component in &mut components {
                *component /= 255.0;
            }
        }
    }
    // Otherwise:
    else {
        // 1. Assert: element's colorspace attribute is in the Display P3 state.

        // 2. Set color to color converted to the 'display-p3' color space.
        color_type = color_conversion::DISPLAY_P3;
        components = convert_color(color_type);
    }

    // 5. Return the result of serializing color. If htmlCompatible is true, then do so with HTML-compatible
    //    serialization requested.
    // https://drafts.csswg.org/css-color-4/#HTML-compatible-serialization-of-srgb
    if html_compatible {
        let [red, green, blue, _] = components.map(|component| component as u8);
        return ak::Utf16String::from_ascii(format!("#{red:02x}{green:02x}{blue:02x}").as_bytes());
    }

    let number = |index: usize| {
        RetainedStyleValueData::from_arc(shared_style_value(StyleValueData::Number {
            value: f64::from(components[index]),
        }))
    };
    let serialized_color = StyleValueData::ColorFunction(StyleValueBox::new(ColorFunctionPayload {
        color_base: ColorBase {
            has_color_type: true,
            color_type,
            color_syntax: COLOR_SYNTAX_MODERN,
        },
        channel_0: number(0),
        channel_1: number(1),
        channel_2: number(2),
        alpha: number(3),
        has_name: false,
        name: CssString::none(),
        origin_color: RetainedStyleValueData::none(),
    }));
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, &serialized_color, SerializationMode::Normal);
    sink.into_utf16_string()
}

/// The value of `input`, an input element, as a color, resolved against the initial values of the properties, or
/// opaque black where it does not parse as one, as the word of a Gfx::Color, which Color::from_bgra() takes, for C++,
/// which shows it in the color picker.
///
/// # Safety
///
/// The element must be a live input element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_value_as_color(input: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, input) = unsafe { main_thread_and_node(input) };
    let [red, green, blue, alpha] = value_as_color(input);
    u32::from_be_bytes([alpha, red, green, blue])
}
