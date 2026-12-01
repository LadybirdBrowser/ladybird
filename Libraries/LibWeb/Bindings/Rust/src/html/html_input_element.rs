/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLInputElement that are implemented in Rust.

use ak::Utf16String;
use libjs_rust::api::{Date, Gc, Object};
use libweb_rust::dom::bindings::{self as dom_bindings, InputException};

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};
pub(crate) use super::popover_target_attributes::{popover_target_element, set_popover_target_element};
use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, Exception, WebIdlResult};

fn input_exception(exception: InputException) -> Exception {
    match exception {
        InputException::TypeError(message) => Exception::type_error(message),
        InputException::InvalidState(message) => Exception::Dom("InvalidStateError", Utf16String::from_utf8(message)),
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub(crate) fn value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::input_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub(crate) fn set_value(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    unsafe { dom_bindings::input_set_value(this.cell(), value) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
pub(crate) fn value_as_date(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Option<Gc<Object>>> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    let time_value = unsafe { dom_bindings::input_value_as_date(this.cell()) };
    Ok(time_value.map(|time_value| Date::create(cx.vm(), cx.realm(), time_value).upcast::<Object>()))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
pub(crate) fn set_value_as_date(this: &DomNode, _: &mut CallContext, value: Option<Gc<Object>>) -> WebIdlResult<()> {
    let time_value = match value {
        None => None,
        Some(object) => match object.downcast::<Date>() {
            Some(date) => Some(date.date_value()),
            None => return Err(Exception::type_error("valueAsDate: input is not a Date")),
        },
    };
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    unsafe { dom_bindings::input_set_value_as_date(this.cell(), time_value) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn value_as_number(this: &DomNode, _: &mut CallContext) -> WebIdlResult<f64> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::input_value_as_number(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn set_value_as_number(this: &DomNode, _: &mut CallContext, value: f64) -> WebIdlResult<()> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    unsafe { dom_bindings::input_set_value_as_number(this.cell(), value) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup
pub(crate) fn step_up(this: &DomNode, _: &mut CallContext, n: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    unsafe { dom_bindings::input_step_up_or_down(this.cell(), false, n) }.map_err(input_exception)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepdown
pub(crate) fn step_down(this: &DomNode, _: &mut CallContext, n: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    unsafe { dom_bindings::input_step_up_or_down(this.cell(), true, n) }.map_err(input_exception)
}
