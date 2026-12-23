/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The states and properties that WAI-ARIA gives an element: the values of its ARIA attributes, and the default ARIA
//! state and property semantics that stand in for the attributes it does not have.
//! https://html.spec.whatwg.org/multipage/dom.html#wai-aria

use crate::dom::element::as_element;
use crate::dom::element::is_custom;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::RootedNodes;
use crate::html::aria_role::to_ak_number;
use crate::html::attr_associated::ReflectedElementsAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::get_the_attr_associated_elements;
use crate::html::attr_associated::internal_content_attribute;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

/// The default ARIA state and property semantics of `element` for the state or property whose name has the raw word
/// `state_or_property`, which must refer to no elements, or none where it has the default value.
/// https://html.spec.whatwg.org/multipage/dom.html#wai-aria
fn default_aria_state_or_property_value(element: NodeRef, state_or_property: usize) -> Option<ak::Utf16String> {
    // For a custom element element, the default ARIA state and property semantics, for a state or property named
    // stateOrProperty, are determined as follows:
    if !element.class_id().is_a(NodeClassId::HTMLElement) || !is_custom(element) {
        return None;
    }

    // 1. If element's attached internals is non-null:
    //    1. If element's attached internals's get the stateOrProperty-associated element exists, then return the
    //       result of running it.
    //    2. If element's attached internals's get the stateOrProperty-associated elements exists, then return the
    //       result of running it.
    // NB: append_elements_referred_to() does this for the properties that refer to elements.

    // 2. If element's internal content attribute map[stateOrProperty] exists, then return it.
    // 3. Return the default value for stateOrProperty.
    // NB: The caller falls back to the default value when we return no value.
    internal_content_attribute(element, state_or_property)
}

/// The value of the ARIA attribute of `element` whose name has the raw word `name`, which must refer to no elements, or
/// that of its default ARIA state and property semantics where it does not have the attribute.
pub(crate) fn value_or_default_semantics(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: usize,
) -> Option<ak::Utf16String> {
    if let Some(value) = attribute(as_element(main_thread, element), name) {
        return Some(value.to_utf16_string());
    }
    default_aria_state_or_property_value(element, name)
}

/// Appends the elements that the aria-labelledby or aria-describedby of `element` refers to: its attr-associated
/// elements if it has the attribute, and otherwise those that its default ARIA state and property semantics give.
pub(crate) fn append_elements_referred_to(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    reference: ReflectedElementsAttribute,
    elements: &mut RootedNodes<'_>,
) {
    let has_content_attribute = has_attribute(as_element(main_thread, element), reference.local_name().raw_identity());
    let target = if has_content_attribute {
        ReflectedTarget::Element
    } else if element.class_id().is_a(NodeClassId::HTMLElement) && is_custom(element) {
        ReflectedTarget::ElementInternals
    } else {
        return;
    };
    get_the_attr_associated_elements(main_thread, element, target, reference, |attr_element| {
        elements.push(attr_element);
    });
}

/// Whether `element` has a global WAI-ARIA state or property.
/// https://www.w3.org/TR/wai-aria-1.2/#global_states
pub(crate) fn has_global_aria_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    as_element(main_thread, element).attributes().iter().any(|attribute| {
        matches!(
            attribute.name().as_string().raw_identity(),
            ak::fly_string_raw!("aria-atomic")
                | ak::fly_string_raw!("aria-braillelabel")
                | ak::fly_string_raw!("aria-brailleroledescription")
                | ak::fly_string_raw!("aria-busy")
                | ak::fly_string_raw!("aria-controls")
                | ak::fly_string_raw!("aria-current")
                | ak::fly_string_raw!("aria-describedby")
                | ak::fly_string_raw!("aria-description")
                | ak::fly_string_raw!("aria-details")
                | ak::fly_string_raw!("aria-disabled")
                | ak::fly_string_raw!("aria-dropeffect")
                | ak::fly_string_raw!("aria-errormessage")
                | ak::fly_string_raw!("aria-flowto")
                | ak::fly_string_raw!("aria-grabbed")
                | ak::fly_string_raw!("aria-haspopup")
                | ak::fly_string_raw!("aria-hidden")
                | ak::fly_string_raw!("aria-invalid")
                | ak::fly_string_raw!("aria-keyshortcuts")
                | ak::fly_string_raw!("aria-label")
                | ak::fly_string_raw!("aria-labelledby")
                | ak::fly_string_raw!("aria-live")
                | ak::fly_string_raw!("aria-owns")
                | ak::fly_string_raw!("aria-relevant")
                | ak::fly_string_raw!("aria-roledescription")
        )
    })
}

/// The aria-level of `element` or its default semantics for it, as the integer that it is, or None where it has none.
/// https://w3c.github.io/aria/#aria-level
pub(crate) fn aria_level(main_thread: &MainThread<'_>, element: NodeRef) -> Option<i32> {
    // https://w3c.github.io/html-aam/#el-h1-h6
    // NB: The default aria-level of a heading element is the number in its tag name.
    let has_content_attribute = has_attribute(as_element(main_thread, element), ak::fly_string_raw!("aria-level"));
    if !has_content_attribute && element.class_id() == NodeClassId::HTMLHeadingElement {
        let local_name = as_element(main_thread, element).local_name();
        return Some(i32::from(local_name.units().code_unit_at(1)) - i32::from(b'0'));
    }
    to_ak_number(value_or_default_semantics(main_thread, element, ak::fly_string_raw!("aria-level"))?.as_units())
}
