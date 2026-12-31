/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The attributes of the SVG text content elements that layout positions and fits their characters by, and the element
//! that the href of a `<textPath>` or a `<pattern>` names.
//! https://svgwg.org/svg2-draft/text.html

use crate::css::parser::value_parser::parse_attribute_as_css_type;
use crate::css::style::host_atoms;
use crate::css::style_value::StyleValueData;
use crate::css::value_codes::{VALUE_TYPE_LENGTH_PERCENTAGE, VALUE_TYPE_NUMBER};
use crate::dom::element::Element;
use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::{BorrowedString, units_equal_ascii};
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute_in_no_namespace, in_quirks_mode};
use crate::layout::svg_formatting_context::{
    FfiSvgLengthValue, FfiSvgNumberPercentage, FfiSvgTextPosition, SVG_LENGTH_KIND_LENGTH, SVG_LENGTH_KIND_NUMBER,
    SVG_LENGTH_KIND_PERCENTAGE, SvgAttributeFacts,
};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::svg::attribute_parser::parse_svg_number_percentage;
use crate::svg::paint_servers::referenced_id;
use crate::svg::path_parser::parse_utf16_path;
use crate::svg::referrers::{ReferencingStyle, set_referenced_resource_ids};
use crate::svg::svg_length_value::{LengthValue, parse_css_length_value};
use std::sync::Arc;

/// A parsed `<number>`, `<length>` or `<percentage>` as layout reads it, or none for any other value, like one with a
/// math function.
fn length_value(style_value: &StyleValueData) -> Option<FfiSvgLengthValue> {
    match *style_value {
        StyleValueData::Number { value } => Some(FfiSvgLengthValue {
            value,
            kind: SVG_LENGTH_KIND_NUMBER,
            unit: 0,
        }),
        StyleValueData::Percentage { value } => Some(FfiSvgLengthValue {
            value,
            kind: SVG_LENGTH_KIND_PERCENTAGE,
            unit: 0,
        }),
        StyleValueData::Length { value, unit } => Some(FfiSvgLengthValue {
            value,
            kind: SVG_LENGTH_KIND_LENGTH,
            unit,
        }),
        _ => None,
    }
}

/// `value` parsed using the CSS syntax [ <number> | <length> | <percentage> ], if it parses to a scalar value.
pub(super) fn parse_length(value: &[u16]) -> Option<FfiSvgLengthValue> {
    length_value(parse_css_length_value(value)?.data())
}

/// `input` parsed as a list of lengths, percentages and numbers that are separated by commas and/or whitespace, or an
/// empty list where any of them is invalid.
fn parse_length_list(input: &[u16]) -> Vec<FfiSvgLengthValue> {
    let is_separator = |unit: u16| matches!(unit, 0x2c | 0x20 | 0x09 | 0x0a | 0x0d | 0x0c);
    let mut values = Vec::new();
    let mut position = 0;
    loop {
        // Skip whitespace, and at most one comma.
        let mut seen_comma = false;
        while position < input.len() && is_separator(input[position]) {
            if input[position] == u16::from(b',') {
                // A comma must separate two values.
                if seen_comma || values.is_empty() {
                    return Vec::new();
                }
                seen_comma = true;
            }
            position += 1;
        }
        if position >= input.len() {
            // A trailing comma is invalid.
            if seen_comma {
                return Vec::new();
            }
            return values;
        }

        let start = position;
        while position < input.len() && !is_separator(input[position]) {
            position += 1;
        }
        let Some(value) = parse_length(&input[start..position]) else {
            return Vec::new();
        };
        values.push(value);
    }
}

/// The values of a list of lengths, percentages and numbers that are separated by commas and/or whitespace, or an empty
/// list where any of them is invalid.
pub fn parse_svg_length_list(input: ak::Utf16StringUnits<'_>) -> Vec<LengthValue> {
    parse_length_list(&code_units(input))
        .into_iter()
        .map(|FfiSvgLengthValue { value, kind, unit }| match kind {
            SVG_LENGTH_KIND_NUMBER => LengthValue::Number(value),
            SVG_LENGTH_KIND_LENGTH => LengthValue::Length { value, unit },
            _ => LengthValue::Percentage(value),
        })
        .collect()
}

fn length_list_attribute(element: Element<'_>, name: usize) -> Vec<FfiSvgLengthValue> {
    attribute_in_no_namespace(element, name)
        .map_or_else(Vec::new, |value| parse_length_list(&code_units(value.units())))
}

fn is_text_positioning_element(class_id: NodeClassId) -> bool {
    matches!(class_id, NodeClassId::SVGTextElement | NodeClassId::SVGTSpanElement)
}

/// The entries of the positioning attributes of a text positioning element `element` for each of its addressable
/// characters, as written: a relative length follows the element's font, so layout turns it into pixels.
/// https://svgwg.org/svg2-draft/text.html#TSpanAttributes
// FIXME: Implement support for the rotate attribute.
pub(crate) fn text_positions(element: Element<'_>) -> Box<[FfiSvgTextPosition]> {
    if !is_text_positioning_element(element.node().class_id()) {
        return Box::default();
    }
    let [x, y, dx, dy] = [
        ak::fly_string_raw!("x"),
        ak::fly_string_raw!("y"),
        ak::fly_string_raw!("dx"),
        ak::fly_string_raw!("dy"),
    ]
    .map(|name| length_list_attribute(element, name));
    let length = x.len().max(y.len()).max(dx.len()).max(dy.len());
    let value_at = |values: &[FfiSvgLengthValue], index: usize| values.get(index).copied().unwrap_or_default();
    (0..length)
        .map(|index| FfiSvgTextPosition {
            x: value_at(&x, index),
            y: value_at(&y, index),
            dx: value_at(&dx, index),
            dy: value_at(&dy, index),
        })
        .collect()
}

/// The ‘textLength’ of a text content element `element`, where it gives a valid one.
/// https://svgwg.org/svg2-draft/text.html#TextElementTextLengthAttribute
fn text_length(element: Element<'_>) -> Option<FfiSvgLengthValue> {
    let value = code_units(attribute_in_no_namespace(element, ak::fly_string_raw!("textLength"))?.units());
    let in_quirks_mode = in_quirks_mode(element);
    // A negative value is an error (see Error processing).
    parse_attribute_as_css_type(in_quirks_mode, VALUE_TYPE_LENGTH_PERCENTAGE, &value)
        .and_then(|length| length_value(&length))
        .filter(|length| length.kind != SVG_LENGTH_KIND_NUMBER && length.value >= 0.0)
        .or_else(|| {
            parse_attribute_as_css_type(in_quirks_mode, VALUE_TYPE_NUMBER, &value)
                .and_then(|number| length_value(&number))
                .filter(|number| number.kind == SVG_LENGTH_KIND_NUMBER && number.value >= 0.0)
        })
}

/// The atom of the id that the href of `element` names, as the style mirror's id index answers for it, or zero where
/// it names none. Notes the id that the href of a `<textPath>` names.
fn reference_fragment_atom(main_thread: &mut MainThread<'_>, host: &DocumentHost, element: NodeRef) -> u32 {
    let id = referenced_id(main_thread, element).map(|id| ak::Utf16FlyString::from_utf16(&id));
    if element.class_id() == NodeClassId::SVGTextPathElement {
        let ids = id.clone().filter(|_| element.is_connected()).into_iter().collect();
        set_referenced_resource_ids(main_thread, element, ReferencingStyle::Href, ids);
    }
    // SAFETY: The name is a live Utf16FlyString.
    id.map_or(0, |id| unsafe { host_atoms::intern(host, id.raw_identity()) }.0)
}

/// Writes the ‘textLength’ and ‘lengthAdjust’ of a text content element, the ‘startOffset’, ‘path’ and ‘side’ of a
/// `<textPath>`, and the element that the href of a `<textPath>` or a `<pattern>` names into `facts`.
pub(crate) fn write_text_facts(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    facts: &mut SvgAttributeFacts,
) {
    let class_id = element.class_id();
    if class_id == NodeClassId::SVGTextPathElement || class_id == NodeClassId::SVGPatternElement {
        facts.reference_fragment_atom = reference_fragment_atom(main_thread, host, element);
    }
    let Some(view) = element.read(main_thread).as_element() else {
        return;
    };
    if is_text_positioning_element(class_id) || class_id == NodeClassId::SVGTextPathElement {
        if let Some(text_length) = text_length(view) {
            facts.rarer_mut().text_length = text_length;
        }
        // https://svgwg.org/svg2-draft/text.html#TextElementLengthAdjustAttribute
        // lengthAdjust = "spacing | spacingAndGlyphs"
        if attribute_in_no_namespace(view, ak::fly_string_raw!("lengthAdjust"))
            .is_some_and(|value| units_equal_ascii(value.units(), "spacingAndGlyphs"))
        {
            facts.rarer_mut().text_length_adjusts_glyphs = true;
        }
    }
    if class_id == NodeClassId::SVGTextPathElement {
        // https://svgwg.org/svg2-draft/text.html#TextPathElementStartOffsetAttribute
        facts.rarer_mut().text_path_start_offset = attribute_in_no_namespace(view, ak::fly_string_raw!("startOffset"))
            .and_then(|value| parse_svg_number_percentage(value.units()))
            .map_or_else(FfiSvgNumberPercentage::default, |(value, is_percentage)| {
                FfiSvgNumberPercentage {
                    value: if is_percentage { value / 100.0 } else { value },
                    is_percentage,
                }
            });
        // https://svgwg.org/svg2-draft/text.html#TextPathElementPathAttribute
        facts.rarer_mut().text_path_path = attribute_in_no_namespace(view, ak::fly_string_raw!("path"))
            .and_then(|value| parse_utf16_path(&code_units(value.units()), true))
            .filter(|path| !path.is_empty())
            .map(|path| Arc::new(path.to_gfx_path()));
        // https://svgwg.org/svg2-draft/text.html#TextPathElementSideAttribute
        facts.rarer_mut().text_path_is_on_right_side = attribute_in_no_namespace(view, ak::fly_string_raw!("side"))
            .is_some_and(|value| units_equal_ascii(value.units(), "right"));
    }
}

/// The attribute change steps of an SVG text content element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if !value_changed || name.namespace().is_some() {
        return;
    }
    let affects_layout = match name.local_name().raw_identity() {
        ak::fly_string_raw!("textLength") | ak::fly_string_raw!("lengthAdjust") => true,
        ak::fly_string_raw!("x") | ak::fly_string_raw!("y") | ak::fly_string_raw!("dx") | ak::fly_string_raw!("dy") => {
            element.class_id().is_a(NodeClassId::SVGTextPositioningElement)
        }
        ak::fly_string_raw!("href")
        | ak::fly_string_raw!("path")
        | ak::fly_string_raw!("side")
        | ak::fly_string_raw!("startOffset") => element.class_id() == NodeClassId::SVGTextPathElement,
        _ => false,
    };
    if affects_layout {
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::StyleChange);
    }
}
