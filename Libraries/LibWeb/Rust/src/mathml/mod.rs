/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of MathML elements that Rust runs, see dom/element_steps.rs.

pub(crate) mod math_ml_anchor_element;
pub(crate) mod presentational_hints;

use ak::Utf16StringUnits;

use crate::css::parser::value_parser::parse_attribute_as_css_type;
use crate::css::style_compute::{absolute_length_to_px, em_length_unit, ex_length_unit, length_unit_is_absolute};
use crate::css::style_value::StyleValueData;
use crate::css::value_codes::VALUE_TYPE_LENGTH_PERCENTAGE;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::cssom_view::host_of;
use crate::dom::element::Element;
use crate::dom::event_handlers::{EventHandlerContentAttributes, element_event_handler_attribute_changed};
use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::{attribute, in_quirks_mode};
use crate::layout::layout_changes::set_math_attribute_facts;
use crate::layout::math_formatting_context::{MathAttributeFacts, MathLength, math_boolean, math_length_unit};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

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
        Some(value) if value.eq_ignore_ascii_case("true") => math_boolean::TRUE,
        Some(value) if value.eq_ignore_ascii_case("false") => math_boolean::FALSE,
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
    if value.eq_ignore_ascii_case("infix") {
        return 1;
    }
    if value.eq_ignore_ascii_case("prefix") {
        return 2;
    }
    if value.eq_ignore_ascii_case("postfix") {
        return 3;
    }
    0
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let local_name = name.local_name().raw_identity();

    // https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
    if matches!(name.local_name().units(), Utf16StringUnits::Ascii(units) if units.starts_with(b"on")) {
        let value = changed_attribute_value(main_thread, element, name, |value| value.raw());
        element_event_handler_attribute_changed(
            main_thread,
            element,
            EventHandlerContentAttributes::Global,
            local_name,
            value,
        );
    }

    if value_changed && layout_reads_attribute(local_name) {
        if let Some(host) = host_of(main_thread, element) {
            publish_attribute_facts(host, element.read(main_thread));
        }
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::MathMLAttributeChange);
    }
}

fn layout_reads_attribute(name: usize) -> bool {
    [
        ak::fly_string_raw!("width"),
        ak::fly_string_raw!("height"),
        ak::fly_string_raw!("depth"),
        ak::fly_string_raw!("lspace"),
        ak::fly_string_raw!("rspace"),
        ak::fly_string_raw!("voffset"),
        ak::fly_string_raw!("linethickness"),
        ak::fly_string_raw!("minsize"),
        ak::fly_string_raw!("maxsize"),
        ak::fly_string_raw!("form"),
        ak::fly_string_raw!("stretchy"),
        ak::fly_string_raw!("symmetric"),
        ak::fly_string_raw!("largeop"),
        ak::fly_string_raw!("movablelimits"),
        ak::fly_string_raw!("accent"),
        ak::fly_string_raw!("accentunder"),
    ]
    .contains(&name)
}

/// Publishes the MathML attributes of `element`, for C++.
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
    publish_attribute_facts(host, node);
}

/// Publishes the MathML attributes of `node` that the layout of its box reads.
fn publish_attribute_facts(host: &DocumentHost, node: Node<'_>) {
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
