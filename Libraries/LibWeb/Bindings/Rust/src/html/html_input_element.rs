/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLInputElement that are implemented in Rust.

pub(crate) use super::autocomplete_element::{autocomplete, set_autocomplete};
use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Date, Object, Value};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException};

pub(crate) use super::form_associated_element::{
    check_validity, form, form_action, report_validity, set_custom_validity, set_form_action, validation_message,
    validity, will_validate,
};
pub(crate) use super::popover_target_attributes::{popover_target_element, set_popover_target_element};
use super::text_control::{
    input_exception, selection_direction_or_null, selection_end_or_null, selection_start_or_null,
    set_selection_direction_or_null, set_selection_end_or_null, set_selection_start_or_null,
};
pub(crate) use super::text_control::{select, set_range_text, set_range_text_in_range, set_selection_range};
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::file_api::file_list::FileList;

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn selection_start(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<u32>> {
    Ok(selection_start_or_null(this))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub(crate) fn set_selection_start(this: &DomNode, _: &mut CallContext, value: Option<u32>) -> WebIdlResult<()> {
    set_selection_start_or_null(this, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn selection_end(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<u32>> {
    Ok(selection_end_or_null(this))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub(crate) fn set_selection_end(this: &DomNode, _: &mut CallContext, value: Option<u32>) -> WebIdlResult<()> {
    set_selection_end_or_null(this, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn selection_direction(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
    Ok(selection_direction_or_null(this))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub(crate) fn set_selection_direction(
    this: &DomNode,
    _: &mut CallContext,
    direction: Option<Utf16String>,
) -> WebIdlResult<()> {
    set_selection_direction_or_null(this, direction.as_ref())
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
pub(crate) fn value_as_date<'w>(
    this: &DomNode,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<Option<world::Value<'w>>> {
    // SAFETY: The node is a live input element, and the bindings run on the main thread.
    let time_value = unsafe { dom_bindings::input_value_as_date(this.cell()) };
    Ok(time_value.map(|time_value| {
        Value::from_object(Date::create(cx.vm(), cx.realm(), time_value).upcast::<Object>()).to_world_value(cx)
    }))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
pub(crate) fn set_value_as_date<'w>(
    this: &DomNode,
    _: &mut BrandedCallContext<'w>,
    value: Option<world::Object<'w>>,
) -> WebIdlResult<()> {
    let time_value = match value {
        None => None,
        Some(object) => match object.raw().downcast::<Date>() {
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

#[derive(Clone, Copy)]
#[repr(u8)]
enum InputElementBoolean {
    Checked = 0,
    Indeterminate = 1,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum InputElementDimension {
    Height = 0,
    Width = 1,
}

unsafe extern "C" {
    fn web_html_input_element_boolean(element: *mut c_void, which: InputElementBoolean) -> bool;
    fn web_html_input_element_set_boolean(element: *mut c_void, which: InputElementBoolean, value: bool);
    fn web_html_input_element_dimension(element: *mut c_void, which: InputElementDimension) -> u32;
    fn web_html_input_element_set_dimension(element: *mut c_void, which: InputElementDimension, value: u32);
    fn web_html_input_element_type(element: *mut c_void) -> usize;
    fn web_html_input_element_set_type(element: *mut c_void, value: usize);
    fn web_html_input_element_files(element: *mut c_void) -> *mut c_void;
    fn web_html_input_element_set_files(element: *mut c_void, files: *mut c_void);
    fn web_html_input_element_show_picker(exception: *mut HookException, element: *mut c_void) -> bool;
}

fn boolean(this: &DomNode, which: InputElementBoolean) -> bool {
    // SAFETY: The node is a live input element.
    unsafe { web_html_input_element_boolean(this.as_ptr(), which) }
}

fn set_boolean(this: &DomNode, which: InputElementBoolean, value: bool) {
    // SAFETY: The node is a live input element.
    unsafe { web_html_input_element_set_boolean(this.as_ptr(), which, value) }
}

fn dimension(this: &DomNode, which: InputElementDimension) -> u32 {
    // SAFETY: The node is a live input element.
    unsafe { web_html_input_element_dimension(this.as_ptr(), which) }
}

fn set_dimension(this: &DomNode, which: InputElementDimension, value: u32) {
    // SAFETY: The node is a live input element.
    unsafe { web_html_input_element_set_dimension(this.as_ptr(), which, value) }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
pub(crate) fn checked(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    Ok(boolean(this, InputElementBoolean::Checked))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
pub(crate) fn set_checked(this: &DomNode, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
    set_boolean(this, InputElementBoolean::Checked, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn files(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Ref<FileList>>> {
    // SAFETY: The node is a live input element.
    let files = unsafe { web_html_input_element_files(this.as_ptr()) };
    // SAFETY: LibWeb returns null or the live cell of a FileList, which the input element keeps alive.
    Ok((!files.is_null()).then(|| unsafe { cell_from_abi::<FileList>(files) }))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn set_files(this: &DomNode, _: &mut CallContext, value: Option<Ref<FileList>>) -> WebIdlResult<()> {
    let files = value.map_or(core::ptr::null_mut(), cell_into_abi);
    // SAFETY: The node is a live input element, and the file list is null or live.
    unsafe { web_html_input_element_set_files(this.as_ptr(), files) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub(crate) fn height(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    Ok(dimension(this, InputElementDimension::Height))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub(crate) fn set_height(this: &DomNode, _: &mut CallContext, value: u32) -> WebIdlResult<()> {
    set_dimension(this, InputElementDimension::Height, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
pub(crate) fn indeterminate(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    Ok(boolean(this, InputElementBoolean::Indeterminate))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
pub(crate) fn set_indeterminate(this: &DomNode, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
    set_boolean(this, InputElementBoolean::Indeterminate, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-type
pub(crate) fn r#type(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16FlyString> {
    // SAFETY: The node is a live input element, and LibWeb returns an owned fly string.
    Ok(unsafe { Utf16FlyString::from_raw_owned(web_html_input_element_type(this.as_ptr())) })
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-type
pub(crate) fn set_type(this: &DomNode, _: &mut CallContext, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live input element, and the string is lent for the call.
    unsafe { web_html_input_element_set_type(this.as_ptr(), value.raw_identity()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
pub(crate) fn width(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    Ok(dimension(this, InputElementDimension::Width))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
pub(crate) fn set_width(this: &DomNode, _: &mut CallContext, value: u32) -> WebIdlResult<()> {
    set_dimension(this, InputElementDimension::Width, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker
pub(crate) fn show_picker(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, and the node is a live input element.
    if !unsafe { web_html_input_element_show_picker(&raw mut exception, this.as_ptr()) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}
