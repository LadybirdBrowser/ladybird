/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event handler processing algorithm,
//! https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm, which the listener of
//! every activated event handler runs.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    Gc, Object, PrimitiveString, PropertyKey, RawNativeFunction, RawNativeFunctionPointer, Realm, ThrowCompletionOr,
    Value, Vm, wrappable_of,
};

use crate::bindings::CallContext;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::interface::InterfaceCell;
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_of};
use crate::bindings::world_boundary::web_native;
use crate::bindings::world_value::value_for_world_of_call;
use crate::dom::event_handlers::{UncompiledEventHandler, compile_event_handler};
use crate::dom::event_listener_invocation::invoke_event_handler;
use crate::html::before_unload_event::BeforeUnloadEvent;
use crate::html::error_event::ErrorEvent;

unsafe extern "C" {
    /// Steps 2 to 5 of the event handler processing algorithm, given the event's currentTarget and type: the current
    /// value of the event handler, a WebIDL::CallbackType, or null if the algorithm returns before it invokes it. Writes
    /// the ErrorEvent that the event is if special error event handling is true, the BeforeUnloadEvent that the event
    /// is if it is one, and whether the event's type is beforeunload, to the out parameters. For an event handler whose
    /// value is an internal raw uncompiled handler, writes it to `uncompiled_handler` instead, and returns null.
    fn web_dom_current_event_handler_for_event(
        event: *mut c_void,
        uncompiled_handler: *mut UncompiledEventHandler,
        special_error_event: *mut *const InterfaceCell,
        before_unload_event: *mut *const InterfaceCell,
        is_beforeunload: *mut bool,
    ) -> *mut c_void;

    /// Steps 2 to 5 of the event handler processing algorithm, as web_dom_current_event_handler_for_event() runs them,
    /// with the event handler of `world`, a Web::Bindings::WrapperWorld other than the main one, which is never
    /// uncompiled.
    fn web_dom_current_other_world_event_handler_for_event(
        event: *mut c_void,
        world: *mut c_void,
        special_error_event: *mut *const InterfaceCell,
        before_unload_event: *mut *const InterfaceCell,
        is_beforeunload: *mut bool,
    ) -> *mut c_void;

    /// Steps 4 and 5 of the event handler processing algorithm, given callback, as
    /// web_dom_current_event_handler_for_event() runs them.
    fn web_dom_event_handler_callback_for_event(
        event: *mut c_void,
        callback: *mut c_void,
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
    process_event_handler_for_event(vm, event_of_listener_call(vm), None)?;
    Ok(Value::UNDEFINED)
}

/// The steps of the callback of the listener of an event handler of a wrapper world other than the main one, whose
/// function is in a realm of that world: the event handler processing algorithm with the event handler of that world.
fn other_world_event_handler_listener_steps(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm
        .current_realm()
        .expect("the listener of an event handler runs in the realm of its function");
    process_event_handler_for_event(vm, event_of_listener_call(vm), Some(wrapper_world_of(vm, realm)))?;
    Ok(Value::UNDEFINED)
}

/// The Event that the listener of an event handler is called with.
#[inline(always)]
fn event_of_listener_call(vm: &Vm) -> NonNull<c_void> {
    // The event dispatcher should only call this with one argument.
    assert_eq!(vm.argument_count(), 1);

    // The argument must be an object and it must be an Event.
    let argument = vm.argument(0);
    assert!(argument.is_object());
    wrappable_of(&argument.as_object()).expect("the listener of an event handler is called with an Event")
}

// https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm
// NB: With the event handler of `other_world`, a wrapper world other than the main one, if any.
#[inline(always)]
fn process_event_handler_for_event(
    vm: &Vm,
    event: NonNull<c_void>,
    other_world: Option<WrapperWorld>,
) -> ThrowCompletionOr<()> {
    // FIXME: 1. If the result of WebDriver BiDi scripting is enabled with eventTarget's relevant settings object is
    //           false, then return.

    // 2. Let callback be the result of getting the current value of the event handler given eventTarget and name.
    // 3. If callback is null, then return.
    // 4. If callback's associated realm's global object is a Window object whose associated Document is not fully
    //    active, then return.
    // 5. Let special error event handling be true if event is an ErrorEvent object, event's type is error, and event's
    //    currentTarget implements the WindowOrWorkerGlobalScope mixin. Otherwise, let special error event handling be
    //    false.
    let mut uncompiled_handler = UncompiledEventHandler::none();
    let mut special_error_event: *const InterfaceCell = core::ptr::null();
    let mut before_unload_event: *const InterfaceCell = core::ptr::null();
    let mut is_beforeunload = false;
    // SAFETY: The event and the world are live, and the out parameters outlive the call.
    let mut callback = unsafe {
        match other_world {
            None => web_dom_current_event_handler_for_event(
                event.as_ptr(),
                &raw mut uncompiled_handler,
                &raw mut special_error_event,
                &raw mut before_unload_event,
                &raw mut is_beforeunload,
            ),
            Some(world) => web_dom_current_other_world_event_handler_for_event(
                event.as_ptr(),
                world.as_ptr(),
                &raw mut special_error_event,
                &raw mut before_unload_event,
                &raw mut is_beforeunload,
            ),
        }
    };
    if callback.is_null() {
        if !uncompiled_handler.is_some() {
            return Ok(());
        }
        // NB: Getting the current value of an event handler whose value is an internal raw uncompiled handler
        //     compiles it, after which steps 3 to 5 run with its new value.
        let Some(compiled_callback) = compile_event_handler(vm, &uncompiled_handler) else {
            return Ok(());
        };
        // SAFETY: The event and the callback are live, and the out parameters outlive the call.
        callback = unsafe {
            web_dom_event_handler_callback_for_event(
                event.as_ptr(),
                compiled_callback.as_ptr(),
                &raw mut special_error_event,
                &raw mut before_unload_event,
                &raw mut is_beforeunload,
            )
        };
        if callback.is_null() {
            return Ok(());
        }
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
            // NB: The error is a value of the wrapper world of the script that threw it, or that created the event.
            //     The callback of another world gets it as the event's error attribute gives it to script of that
            //     world, as it must never get an object of another world.
            let error = value_for_world_of_call(&CallContext::new(vm, callback.associated_realm()), error);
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

/// The function of the callback that step 4 of activating an event handler creates, in the realm.
/// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
pub(crate) fn create_event_handler_listener_function(vm: &Vm, realm: Gc<Realm>) -> Gc<Object> {
    create_listener_function(vm, realm, web_native!(event_handler_listener_steps))
}

/// The function of the callback that step 4 of activating an event handler of a wrapper world other than the main one
/// creates, in the realm of that world.
pub(crate) fn create_other_world_event_handler_listener_function(vm: &Vm, realm: Gc<Realm>) -> Gc<Object> {
    create_listener_function(vm, realm, web_native!(other_world_event_handler_listener_steps))
}

fn create_listener_function(vm: &Vm, realm: Gc<Realm>, steps: RawNativeFunctionPointer) -> Gc<Object> {
    // NB: The listener is eventTarget's and has type name, so the event that it is called with gives both, and the
    //     function needs no captures.
    let function = RawNativeFunction::create(vm, steps, 0, &PropertyKey::from_utf8(""), Some(realm), None, None);
    function.upcast::<Object>()
}
