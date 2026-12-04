/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callback reactions of custom elements, https://html.spec.whatwg.org/multipage/custom-elements.html#callback-reaction,
//! as invoking the custom element reactions of an element queue runs them. The queues and the reactions stay in C++,
//! which hands each callback reaction to one of the exports here, by the kind of its arguments.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, PrimitiveString, Realm, Value, Vm};

use crate::bindings::CallContext;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};

/// The VM whose heap the cell lives in.
fn vm_of_cell<Class>(cell: &LentCppCell<Class>) -> &Vm {
    // SAFETY: A lent cell is a cell of the heap of the VM, which creates the heap with itself as the context and
    //         outlives every cell in it.
    unsafe { &*libgc_api::capi::gc_cell_heap_context(core::ptr::from_ref(cell).cast()).cast::<Vm>() }
}

/// The wrapper of the cell, a Bindings::Wrappable, in the wrapper world of the realm of the call context.
fn wrapper_of<Class>(cx: &CallContext, cell: &LentCppCell<Class>) -> Value {
    // SAFETY: The cells lent as elements and documents are live wrappables.
    Value::from_object(unsafe { wrap_wrappable(cx, NonNull::from(cell).cast()) })
}

/// Invokes the callback function of a callback reaction of the element with the arguments that `arguments` converts in
/// the realm of the callback, and "report", and callback this value set to the element.
fn invoke_callback_reaction(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    arguments: impl FnOnce(&CallContext) -> ([Value; 4], usize),
) {
    let vm = vm_of_cell(element);
    // SAFETY: The callback of a callback reaction is a live WebIDL::CallbackType of a callback function.
    let callback = unsafe { CallbackFunction::from_raw(NonNull::from(callback).as_ptr().cast::<c_void>()) };
    let realm: Gc<Realm> = callback.callback_realm();
    let cx = CallContext::new(vm, realm);
    let this_value = wrapper_of(&cx, element);
    let (arguments, count) = arguments(&cx);
    callback.invoke_with_this_and_report(vm, this_value, &arguments[..count]);
}

fn string_or_null(vm: &Vm, string: Option<LentUtf16String<'_>>) -> Value {
    string.map_or(Value::NULL, |string| {
        Value::from_string(PrimitiveString::create(vm, string.to_utf16_string()))
    })
}

/// Invokes the callback of a callback reaction without arguments, or of the fallback steps of one with
/// connectedMoveCallback, of the element.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
) {
    invoke_callback_reaction(element, callback, |_| ([Value::UNDEFINED; 4], 0));
}

/// Invokes the adoptedCallback of a callback reaction of the element, with « oldDocument, newDocument ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_adopted_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    old_document: &LentCppCell<cpp_class::Document>,
    new_document: &LentCppCell<cpp_class::Document>,
) {
    invoke_callback_reaction(element, callback, |cx| {
        let old_document = wrapper_of(cx, old_document);
        let new_document = wrapper_of(cx, new_document);
        ([old_document, new_document, Value::UNDEFINED, Value::UNDEFINED], 2)
    });
}

/// Invokes the attributeChangedCallback of a callback reaction of the element, with « attribute's local name, oldValue,
/// newValue, attribute's namespace ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_attribute_changed_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    attribute_name: LentUtf16FlyString<'_>,
    old_value: Option<LentUtf16String<'_>>,
    new_value: Option<LentUtf16String<'_>>,
    namespace_: Option<LentUtf16FlyString<'_>>,
) {
    invoke_callback_reaction(element, callback, |cx| {
        let vm = cx.vm();
        let attribute_name = Value::from_string(PrimitiveString::create_from_fly_string(
            vm,
            &attribute_name.to_utf16_fly_string(),
        ));
        let old_value = string_or_null(vm, old_value);
        let new_value = string_or_null(vm, new_value);
        let namespace_ = namespace_.map_or(Value::NULL, |namespace_| {
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &namespace_.to_utf16_fly_string(),
            ))
        });
        ([attribute_name, old_value, new_value, namespace_], 4)
    });
}

/// Invokes the formAssociatedCallback of a callback reaction of the element, with « the associated form », or « null ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_form_associated_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    form: Option<&LentCppCell<cpp_class::Element>>,
) {
    invoke_callback_reaction(element, callback, |cx| {
        let form = form.map_or(Value::NULL, |form| wrapper_of(cx, form));
        ([form, Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED], 1)
    });
}

/// Invokes the formDisabledCallback of a callback reaction of the element, with « disabled ».
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_custom_element_form_disabled_callback(
    element: &LentCppCell<cpp_class::Element>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    is_disabled: bool,
) {
    invoke_callback_reaction(element, callback, |_| {
        (
            [
                if is_disabled { Value::TRUE } else { Value::FALSE },
                Value::UNDEFINED,
                Value::UNDEFINED,
                Value::UNDEFINED,
            ],
            1,
        )
    });
}
