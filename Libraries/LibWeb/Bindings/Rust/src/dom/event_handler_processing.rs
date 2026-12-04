/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event handler processing algorithm,
//! https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm, which the listener of
//! every activated event handler runs. Getting the current value of the event handler, which compiles an uncompiled
//! handler, stays in LibWeb's C++ code.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    Gc, Object, PrimitiveString, PropertyKey, RawNativeFunction, Realm, ThrowCompletionOr, Value, Vm, raw_native,
    wrappable_of,
};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::interface::InterfaceCell;
use crate::dom::event_listener_invocation::invoke_event_handler;
use crate::html::before_unload_event::BeforeUnloadEvent;
use crate::html::error_event::ErrorEvent;

unsafe extern "C" {
    /// Steps 2 to 5 of the event handler processing algorithm, given the event's currentTarget and type: the current
    /// value of the event handler, a WebIDL::CallbackType, or null if the algorithm returns before it invokes it. Writes
    /// the ErrorEvent that the event is if special error event handling is true, the BeforeUnloadEvent that the event
    /// is if it is one, and whether the event's type is beforeunload, to the out parameters.
    fn web_dom_current_event_handler_for_event(
        event: *mut c_void,
        special_error_event: *mut *const InterfaceCell,
        before_unload_event: *mut *const InterfaceCell,
        is_beforeunload: *mut bool,
    ) -> *mut c_void;

    fn web_bindings_event_set_canceled(event: *mut c_void);
}

/// The steps of the callback of the listener that activating an event handler adds: the event handler processing
/// algorithm, given the event that it is called with, whose currentTarget and type are the eventTarget and name of
/// the event handler.
fn event_handler_listener_steps(vm: &Vm) -> ThrowCompletionOr<Value> {
    // The event dispatcher should only call this with one argument.
    assert_eq!(vm.argument_count(), 1);

    // The argument must be an object and it must be an Event.
    let argument = vm.argument(0);
    assert!(argument.is_object());
    let event = wrappable_of(&argument.as_object()).expect("the listener of an event handler is called with an Event");

    process_event_handler_for_event(vm, event)?;
    Ok(Value::UNDEFINED)
}

// https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm
fn process_event_handler_for_event(vm: &Vm, event: NonNull<c_void>) -> ThrowCompletionOr<()> {
    // FIXME: 1. If the result of WebDriver BiDi scripting is enabled with eventTarget's relevant settings object is
    //           false, then return.

    // 2. Let callback be the result of getting the current value of the event handler given eventTarget and name.
    // 3. If callback is null, then return.
    // 4. If callback's associated realm's global object is a Window object whose associated Document is not fully
    //    active, then return.
    // 5. Let special error event handling be true if event is an ErrorEvent object, event's type is error, and event's
    //    currentTarget implements the WindowOrWorkerGlobalScope mixin. Otherwise, let special error event handling be
    //    false.
    let mut special_error_event: *const InterfaceCell = core::ptr::null();
    let mut before_unload_event: *const InterfaceCell = core::ptr::null();
    let mut is_beforeunload = false;
    // SAFETY: The event is live, and the out parameters outlive the call.
    let callback = unsafe {
        web_dom_current_event_handler_for_event(
            event.as_ptr(),
            &raw mut special_error_event,
            &raw mut before_unload_event,
            &raw mut is_beforeunload,
        )
    };
    if callback.is_null() {
        return Ok(());
    }
    // SAFETY: LibWeb returns a live WebIDL::CallbackType.
    let callback = unsafe { CallbackFunction::from_raw(callback) };
    // SAFETY: LibWeb writes null or the cell of a live ErrorEvent, which the event keeps alive.
    let special_error_event = unsafe { special_error_event.as_ref() }.map(InterfaceCell::implementation::<ErrorEvent>);
    // SAFETY: LibWeb writes null or the cell of a live BeforeUnloadEvent, which the event keeps alive.
    let before_unload_event =
        unsafe { before_unload_event.as_ref() }.map(InterfaceCell::implementation::<BeforeUnloadEvent>);

    // 6. Process the Event object event as follows:
    //    -> If special error event handling is true
    //           Invoke callback with five arguments, the first one having the value of event's message attribute, the
    //           second having the value of event's filename attribute, the third having the value of event's lineno
    //           attribute, the fourth having the value of event's colno attribute, the fifth having the value of
    //           event's error attribute, and with the callback this value set to event's currentTarget. Let return
    //           value be the callback's return value. [WEBIDL]
    //    -> Otherwise
    //           Invoke callback with one argument, the value of which is the Event object event, with the callback
    //           this value set to event's currentTarget. Let return value be the callback's return value. [WEBIDL]
    // If an exception gets thrown by the callback, end these steps and allow the exception to propagate. (It will
    // propagate to the DOM event dispatch logic, which will then report the exception.)
    let return_value = match special_error_event {
        Some(error_event) => {
            let (message, filename, lineno, colno, error) = error_event.error_information();
            let error_arguments = [
                Value::from_string(PrimitiveString::create(vm, message)),
                Value::from_string(PrimitiveString::create(vm, filename)),
                value_from_u32(lineno),
                value_from_u32(colno),
                error,
            ];
            invoke_event_handler(vm, &callback, event, Some(&error_arguments))?
        }
        None => invoke_event_handler(vm, &callback, event, None)?,
    };

    // 7. Process return value as follows:
    if let Some(before_unload_event) = before_unload_event
        && is_beforeunload
    {
        // -> If event is a BeforeUnloadEvent object and event's type is "beforeunload"
        //        If return value is not null, then:
        if !return_value.is_nullish() {
            // 1. Set event's canceled flag.
            // SAFETY: The event is live.
            unsafe { web_bindings_event_set_canceled(event.as_ptr()) };

            // 2. If event's returnValue attribute's value is the empty string, then set event's returnValue
            //    attribute's value to return value.
            if before_unload_event.return_value_is_empty() {
                before_unload_event.set_return_value_to(return_value.to_utf16_string(vm)?);
            }
        }
    }

    if special_error_event.is_some() {
        // -> If special error event handling is true
        //        If return value is true, then set event's canceled flag.
        // NB: the return type of EventHandler is `any`, so no coercion happens, meaning we have to check if it's a
        //     boolean first.
        if return_value.is_boolean() && return_value.as_bool() {
            // SAFETY: The event is live.
            unsafe { web_bindings_event_set_canceled(event.as_ptr()) };
        }
    } else {
        // -> Otherwise
        //        If return value is false, then set event's canceled flag.
        // NB: the return type of EventHandler is `any`, so no coercion happens, meaning we have to check if it's a
        //     boolean first.
        // NOTE: If we've gotten to this "Otherwise" clause because event's type is "beforeunload" but event is not a
        //       BeforeUnloadEvent object, then return value will never be false, since in such cases return value will
        //       have been coerced into either null or a DOMString.
        if return_value.is_boolean() && !return_value.as_bool() && !is_beforeunload {
            // SAFETY: The event is live.
            unsafe { web_bindings_event_set_canceled(event.as_ptr()) };
        }
    }

    Ok(())
}

/// The number value of the integer, as C++ makes a JS::Value of a u32.
fn value_from_u32(value: u32) -> Value {
    i32::try_from(value).map_or_else(|_| Value::from_f64(f64::from(value)), Value::from_i32)
}

/// The function of the callback that step 4 of activating an event handler creates, in the realm, for C++.
/// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_create_event_handler_listener_function(vm: &Vm, realm: Gc<Realm>) -> *mut c_void {
    // 4. Let callback be the result of creating a Web IDL EventListener instance representing a reference to a
    //    function of one argument that executes the steps of the event handler processing algorithm, given
    //    eventTarget, name, and its argument.
    // NB: The listener is eventTarget's and has type name, so the event that it is called with gives both, and the
    //     function needs no captures.
    let function = RawNativeFunction::create(
        vm,
        raw_native!(event_handler_listener_steps),
        0,
        &PropertyKey::from_utf8(""),
        Some(realm),
        None,
        None,
    );
    function.upcast::<Object>().as_ptr().cast()
}
