/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of MathML elements that Rust runs, see dom/element_steps.rs.

pub(crate) mod presentational_hints;

use crate::css::parser::value_parser::parse_attribute_as_css_type;
use crate::css::style_compute::{absolute_length_to_px, em_length_unit, ex_length_unit, length_unit_is_absolute};
use crate::css::style_value::StyleValueData;
use crate::css::value_codes::VALUE_TYPE_LENGTH_PERCENTAGE;
use crate::dom::element::Element;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute, equals_ignoring_case, in_quirks_mode};
use crate::layout::layout_changes::set_math_attribute_facts;
use crate::layout::math_formatting_context::{MathAttributeFacts, MathLength, math_boolean, math_length_unit};
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!(without_host);

/// The value of the attribute `name` of `element` as a MathML length: a `<length-percentage>` that is a percentage, an
/// absolute length, or a length in em or ex.
fn math_length_attribute(element: Element<'_>, name: usize) -> MathLength {
    let Some(value) = attribute(element, name) else {
        return MathLength::default();
    };
    let Some(style_value) = parse_attribute_as_css_type(
        in_quirks_mode(element),
        VALUE_TYPE_LENGTH_PERCENTAGE,
        &code_units(value.units()),
    ) else {
        return MathLength::default();
    };
    match *style_value {
        StyleValueData::Percentage { value } => MathLength {
            unit: math_length_unit::PERCENTAGE,
            value: value as f32,
        },
        StyleValueData::Length { value, unit } if length_unit_is_absolute(unit) => MathLength {
            unit: math_length_unit::PX,
            value: absolute_length_to_px(value, unit).unwrap_or_default() as f32,
        },
        StyleValueData::Length { value, unit } if unit == em_length_unit() => MathLength {
            unit: math_length_unit::EM,
            value: value as f32,
        },
        StyleValueData::Length { value, unit } if unit == ex_length_unit() => MathLength {
            unit: math_length_unit::EX,
            value: value as f32,
        },
        // FIXME: Publish the other relative lengths, which resolve against the box that reads them.
        _ => MathLength::default(),
    }
}

/// The value of the boolean attribute `name` of `element`.
fn math_boolean_attribute(element: Element<'_>, name: usize) -> u8 {
    match attribute(element, name).map(|value| value.units()) {
        Some(value) if equals_ignoring_case(value, "true") => math_boolean::TRUE,
        Some(value) if equals_ignoring_case(value, "false") => math_boolean::FALSE,
        _ => 0,
    }
}

// https://w3c.github.io/mathml-core/#dfn-form
fn math_form_attribute(element: Element<'_>) -> u8 {
    let Some(value) = attribute(element, ak::fly_string_raw!("form")).map(|value| value.units()) else {
        return 0;
    };
    // The corresponding form attribute on the <mo> element, if present, must be an ASCII case-insensitive match to
    // one of these values.
    // NB: The published form is one plus OperatorForm.
    if equals_ignoring_case(value, "infix") {
        return 1;
    }
    if equals_ignoring_case(value, "prefix") {
        return 2;
    }
    if equals_ignoring_case(value, "postfix") {
        return 3;
    }
    0
}

/// Publishes the MathML attributes of `element`, which the layout of its box reads, keyed by its style node. An element
/// with no style node has no box and publishes nothing.
///
/// # Safety
///
/// `host` must be the host of the element's document, the element must be live, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_mathml_publish_attribute_facts(host: &DocumentHost, element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let node = unsafe { NodeRef::from_cell(element, &main_thread) }.read(&main_thread);
    let Some(style_node) = node.core().style_node_id() else {
        return;
    };
    let element = node.as_element().expect("a MathML element is an element");
    let facts = MathAttributeFacts {
        width: math_length_attribute(element, ak::fly_string_raw!("width")),
        height: math_length_attribute(element, ak::fly_string_raw!("height")),
        depth: math_length_attribute(element, ak::fly_string_raw!("depth")),
        lspace: math_length_attribute(element, ak::fly_string_raw!("lspace")),
        rspace: math_length_attribute(element, ak::fly_string_raw!("rspace")),
        voffset: math_length_attribute(element, ak::fly_string_raw!("voffset")),
        linethickness: math_length_attribute(element, ak::fly_string_raw!("linethickness")),
        minsize: math_length_attribute(element, ak::fly_string_raw!("minsize")),
        maxsize: math_length_attribute(element, ak::fly_string_raw!("maxsize")),
        form: math_form_attribute(element),
        stretchy: math_boolean_attribute(element, ak::fly_string_raw!("stretchy")),
        symmetric: math_boolean_attribute(element, ak::fly_string_raw!("symmetric")),
        largeop: math_boolean_attribute(element, ak::fly_string_raw!("largeop")),
        movablelimits: math_boolean_attribute(element, ak::fly_string_raw!("movablelimits")),
        accent: math_boolean_attribute(element, ak::fly_string_raw!("accent")),
        accentunder: math_boolean_attribute(element, ak::fly_string_raw!("accentunder")),
    };
    set_math_attribute_facts(host, style_node, facts);
}
