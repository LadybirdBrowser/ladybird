/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The output element.
//! https://html.spec.whatwg.org/multipage/form-elements.html#the-output-element

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks;
use crate::dom::hooks::TokenListAttribute;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::descendant_text_content;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

/// The state of an output element.
#[derive(Trace)]
#[repr(C)]
pub struct OutputCore {
    /// The DOMTokenList that the htmlFor IDL attribute returns, which reflects the for content attribute, from the
    /// first time it is asked for.
    html_for: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-output-default-value-override
    #[gc(untraced = "a string holds no cells")]
    default_value_override: UnsafeCell<Option<ak::Utf16String>>,
}

impl RustPayload for OutputCore {
    const NAME: &'static str = "HTMLOutputElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            html_for: WrappableMember::null(),
            // An output element has a default value override (null or a string). Initially it must be null.
            default_value_override: UnsafeCell::new(None),
        }
    }

    /// Frees the default value override, as LibGC destroys the element.
    fn release(&self) {
        // SAFETY: Nothing borrows the default value override of an element that is being destroyed.
        drop(unsafe { (*self.default_value_override.get()).take() });
    }
}

/// The class of the output elements, whose state is an OutputCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<OutputCore>();

/// The core of `output`, an output element.
#[inline(always)]
fn output_core(output: &NodeRef) -> &OutputCore {
    assert!(output.class_id() == NodeClassId::HTMLOutputElement);
    // SAFETY: The payload of an output element is an OutputCore.
    unsafe { output.payload::<OutputCore>() }
}

/// The default value override of `output`, as a reference of its own to the string, if it is not null.
fn default_value_override(output: NodeRef) -> Option<ak::Utf16String> {
    // SAFETY: Nothing writes the default value override while it is read.
    unsafe { (*output_core(&output).default_value_override.get()).clone() }
}

/// Sets the default value override of `output` to `value`.
fn set_default_value_override(output: NodeRef, value: Option<ak::Utf16String>) {
    // SAFETY: Nothing borrows the default value override across a change to it.
    let old_value = unsafe { core::ptr::replace(output_core(&output).default_value_override.get(), value) };
    drop(old_value);
}

/// String replace all with `value` within `output`.
fn string_replace_all_within(main_thread: &mut MainThread<'_>, output: NodeRef, value: &ak::Utf16String) {
    // SAFETY: The string lives for the call.
    let value = unsafe { BorrowedString::from_raw(value.raw_identity()) };
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, output, value, list)) };
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
pub(crate) fn default_value(main_thread: &MainThread<'_>, output: NodeRef) -> ak::Utf16String {
    // 1. If this element's default value override is non-null, then return it.
    if let Some(default_value_override) = default_value_override(output) {
        return default_value_override;
    }

    // 2. Return this element's descendant text content.
    descendant_text_content(main_thread, output)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
pub(crate) fn set_default_value(main_thread: &mut MainThread<'_>, output: NodeRef, value: &ak::Utf16String) {
    // 1. If this's default value override is null, then string replace all with the given value within this and return.
    if default_value_override(output).is_none() {
        string_replace_all_within(main_thread, output, value);
        return;
    }

    // 2. Set this's default value override to the given value.
    set_default_value_override(output, Some(value.clone()));
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
pub(crate) fn value(main_thread: &MainThread<'_>, output: NodeRef) -> ak::Utf16String {
    // The value getter steps are to return this's descendant text content.
    descendant_text_content(main_thread, output)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
pub(crate) fn set_value(main_thread: &mut MainThread<'_>, output: NodeRef, value: &ak::Utf16String) {
    // 1. Set this's default value override to its default value.
    let default_value = default_value(main_thread, output);
    set_default_value_override(output, Some(default_value));

    // 2. String replace all with the given value within this.
    string_replace_all_within(main_thread, output, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#the-output-element:concept-form-reset-control
pub(crate) fn reset_algorithm(main_thread: &mut MainThread<'_>, output: NodeRef) {
    // 1. String replace all with this element's default value within this element.
    let default_value = default_value(main_thread, output);
    string_replace_all_within(main_thread, output, &default_value);

    // 2. Set this element's default value override to null.
    set_default_value_override(output, None);
}

/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
pub(crate) fn clear_algorithm(main_thread: &mut MainThread<'_>, output: NodeRef) {
    // The clear algorithm for output elements is set the element's value mode flag to default
    let default_value = default_value(main_thread, output);
    set_default_value_override(output, Some(default_value));
    // and then to set the element's textContent IDL attribute to an empty string (thus clearing the element's child
    // nodes).
    string_replace_all_within(main_thread, output, &ak::Utf16String::from_ascii(b""));
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-htmlfor
pub(crate) fn html_for(main_thread: &mut MainThread<'_>, output: NodeRef) -> NonNull<c_void> {
    // The htmlFor IDL attribute must reflect the for content attribute.
    let core = output_core(&output);
    if let Some(list) = core.html_for.get() {
        return list;
    }
    let list = hooks::create_dom_token_list(main_thread, output, TokenListAttribute::For);
    output_core(&output).html_for.set(list);
    list
}

/// The attribute change steps of an output element, which keep its DOMTokenList for the for attribute in step.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    output: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() || !matches!(name.local_name().units(), ak::Utf16StringUnits::Ascii(b"for")) {
        return;
    }
    let Some(list) = output_core(&output).html_for.get() else {
        return;
    };
    let value = output
        .read(main_thread)
        .as_element()
        .and_then(|element| attribute(element, "for"))
        .map(|value| value.to_utf16_string());
    hooks::dom_token_list_attribute_changed(main_thread, list, value.as_ref());
}
