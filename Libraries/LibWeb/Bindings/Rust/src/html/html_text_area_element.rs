/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTextAreaElement that are implemented in Rust.

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};

pub(crate) use super::text_control::{select, set_range_text, set_range_text_in_range, set_selection_range};

pub(crate) use super::autocomplete_element::{autocomplete, set_autocomplete};
use std::sync::LazyLock;

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::bindings as dom_bindings;

use super::text_control::{
    selection_direction_or_null, selection_end_or_null, selection_start_or_null, set_selection_direction_or_null,
    set_selection_end_or_null, set_selection_start_or_null,
};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn selection_start(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(selection_start_or_null(this).expect("selectionStart applies to textarea elements"))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn set_selection_start(this: &DomNode, _: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    set_selection_start_or_null(this, Some(value))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn selection_end(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(selection_end_or_null(this).expect("selectionEnd applies to textarea elements"))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn set_selection_end(this: &DomNode, _: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    set_selection_end_or_null(this, Some(value))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn selection_direction(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(selection_direction_or_null(this).expect("selectionDirection applies to textarea elements"))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn set_selection_direction(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    direction: Utf16String,
) -> WebIdlResult<()> {
    // NOTE: The selectionDirection setter never returns an error for textarea elements.
    set_selection_direction_or_null(this, Some(&direction))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn default_value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_default_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub(crate) fn set_default_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_area_set_default_value(this.cell(), &value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub(crate) fn value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub(crate) fn set_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_area_set_value(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
pub(crate) fn text_length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_area_text_length(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-type
pub(crate) fn r#type(_: &DomNode, _: &CallContext) -> WebIdlResult<Utf16FlyString> {
    static TEXTAREA: LazyLock<Utf16FlyString> = LazyLock::new(|| Utf16FlyString::from_utf8("textarea"));
    // The type IDL attribute must return the value "textarea".
    Ok(TEXTAREA.clone())
}
