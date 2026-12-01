/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLInputElement that are implemented in Rust.

use ak::Utf16String;
use libjs_rust::api::{Date, Gc, Object};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, InputException};

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};
pub(crate) use super::popover_target_attributes::{popover_target_element, set_popover_target_element};
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::{CallContext, Exception, WebIdlResult};

fn input_exception(cx: &CallContext, exception: InputException, slot: &mut HookException) -> Exception {
    match exception {
        InputException::TypeError(message) => Exception::type_error(message),
        InputException::InvalidState(message) => Exception::Dom("InvalidStateError", Utf16String::from_utf8(message)),
        InputException::Hook => hook_exception(cx.vm(), slot),
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
pub(crate) fn value_as_date(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Option<Gc<Object>>> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    let time_value = unsafe { dom_bindings::input_value_as_date(this.cell()) };
    Ok(time_value.map(|time_value| Date::create(cx.vm(), cx.realm(), time_value).upcast::<Object>()))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
pub(crate) fn set_value_as_date(this: &DomNode, cx: &mut CallContext, value: Option<Gc<Object>>) -> WebIdlResult<()> {
    let time_value = match value {
        None => None,
        Some(object) => match object.downcast::<Date>() {
            Some(date) => Some(date.date_value()),
            None => return Err(Exception::type_error("valueAsDate: input is not a Date")),
        },
    };
    let mut slot = HookException::new();
    // SAFETY: The node is a live input element, the slot holds no exception, and the bindings run on the main thread.
    unsafe { dom_bindings::input_set_value_as_date(this.cell(), time_value, &mut slot) }
        .map_err(|exception| input_exception(cx, exception, &mut slot))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn value_as_number(this: &DomNode, _: &mut CallContext) -> WebIdlResult<f64> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::input_value_as_number(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn set_value_as_number(this: &DomNode, cx: &mut CallContext, value: f64) -> WebIdlResult<()> {
    let mut slot = HookException::new();
    // SAFETY: The node is a live input element, the slot holds no exception, and the bindings run on the main thread.
    unsafe { dom_bindings::input_set_value_as_number(this.cell(), value, &mut slot) }
        .map_err(|exception| input_exception(cx, exception, &mut slot))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup
pub(crate) fn step_up(this: &DomNode, cx: &mut CallContext, n: i32) -> WebIdlResult<()> {
    let mut slot = HookException::new();
    // SAFETY: The node is a live input element, the slot holds no exception, and the bindings run on the main thread.
    unsafe { dom_bindings::input_step_up_or_down(this.cell(), false, n, &mut slot) }
        .map_err(|exception| input_exception(cx, exception, &mut slot))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepdown
pub(crate) fn step_down(this: &DomNode, cx: &mut CallContext, n: i32) -> WebIdlResult<()> {
    let mut slot = HookException::new();
    // SAFETY: The node is a live input element, the slot holds no exception, and the bindings run on the main thread.
    unsafe { dom_bindings::input_step_up_or_down(this.cell(), true, n, &mut slot) }
        .map_err(|exception| input_exception(cx, exception, &mut slot))
}
