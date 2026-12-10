/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the APIs for the selection of text controls that HTMLInputElement and HTMLTextAreaElement share,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#textFieldSelection

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, InputException};

use super::html_form_element::SelectionMode;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The exception that `exception` describes.
pub(crate) fn input_exception(exception: InputException) -> Exception {
    match exception {
        InputException::TypeError(message) => Exception::type_error(message),
        InputException::InvalidState(message) => Exception::Dom("InvalidStateError", Utf16String::from_utf8(message)),
        InputException::IndexSize(message) => Exception::Dom("IndexSizeError", Utf16String::from_utf8(message)),
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
pub(crate) fn select(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_select(this.cell()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn selection_start_or_null(this: &DomNode) -> Option<u32> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_selection_start(this.cell()) }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn set_selection_start_or_null(this: &DomNode, value: Option<u32>) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_selection_start(this.cell(), value) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn selection_end_or_null(this: &DomNode) -> Option<u32> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_selection_end(this.cell()) }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn set_selection_end_or_null(this: &DomNode, value: Option<u32>) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_selection_end(this.cell(), value) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn selection_direction_or_null(this: &DomNode) -> Option<Utf16String> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_selection_direction(this.cell()) }.map(Utf16String::from_utf8)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn set_selection_direction_or_null(this: &DomNode, direction: Option<&Utf16String>) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_selection_direction(this.cell(), direction) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
pub(crate) fn set_range_text(this: &DomNode, _: &BrandedCallContext<'_>, replacement: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_range_text(this.cell(), &replacement, None) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
pub(crate) fn set_range_text_in_range(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    replacement: Utf16String,
    start: u32,
    end: u32,
    selection_mode: SelectionMode,
) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_range_text(this.cell(), &replacement, Some((start, end, selection_mode))) }
        .map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
pub(crate) fn set_selection_range(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    start: u32,
    end: u32,
    direction: Option<Utf16String>,
) -> WebIdlResult<()> {
    // SAFETY: The node is a live input or textarea element, and the bindings run on the main thread.
    unsafe { dom_bindings::text_control_set_selection_range(this.cell(), start, end, direction.as_ref()) }
        .map_err(input_exception)
}
