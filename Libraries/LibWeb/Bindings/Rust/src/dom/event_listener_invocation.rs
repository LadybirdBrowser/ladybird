/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calling the callback of an event listener, step 13 of inner invoke,
//! https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, which the dispatch in libweb_rust runs for each
//! listener it gets to through LibWeb's C++ code, and the callback of an event handler, which the event handler
//! processing algorithm of LibWeb's C++ code invokes.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, JSCompletion, Object, Realm, Value, Vm, completion_into_abi};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell};

use crate::bindings::CallContext;
use crate::bindings::callback::{CallbackFunction, CallbackInterface};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::report_an_exception_to_global_object;
use crate::dom::event::current_target_value;

/// The event's currentTarget attribute value in the realm, which is null if the event has no current target.
fn current_target_wrapper(cx: &CallContext, event: NonNull<c_void>) -> Option<Gc<Object>> {
    // SAFETY: The event is live, and dispatched on this thread.
    let current_target = unsafe { dom_bindings::event_current_target(event.cast::<EventCell>().as_ref()) }?;
    // SAFETY: The event keeps its current target alive.
    if unsafe { dom_bindings::event_target_is_window(current_target.as_ref()) } {
        // NB: The value of a Window is its WindowProxy, which C++ finds.
        let value = current_target_value(event, cx);
        return Some(value.as_object());
    }
    // SAFETY: An event target is a live Bindings::GCAllocatedWrappable.
    Some(unsafe { wrap_wrappable(cx, current_target.cast()) })
}

/// Step 13 of inner invoke: calls a user object's operation with the listener's callback, "handleEvent", « event », and
/// the event's currentTarget attribute value, and reports what that throws for the global object of the callback's
/// associated realm. Answers whether it threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_invoke_event_listener(
    vm: &Vm,
    callback: &LentCppCell<cpp_class::CallbackType>,
    event: &LentCppCell<cpp_class::Event>,
) -> bool {
    let callback = CallbackInterface::from_lent(callback);
    let event = NonNull::from(event).cast::<c_void>();
    let callback_realm = callback.associated_realm();
    let this_value = current_target_wrapper(&CallContext::new(vm, callback_realm), event);
    let event_realm: Gc<Realm> = this_value.map_or(callback_realm, |this_value| this_value.shape().realm());
    // SAFETY: An event is a live Bindings::GCAllocatedWrappable.
    let wrapped_event = unsafe { wrap_wrappable(&CallContext::new(vm, event_realm), event) };

    // 13. Call a user object’s operation with listener’s callback, "handleEvent", « event », and event’s currentTarget
    //     attribute value.
    let result = callback.call_handle_event(
        vm,
        this_value.map(Value::from_object),
        &[Value::from_object(wrapped_event)],
    );

    // If this throws an exception, then:
    let Err(error) = result else {
        return false;
    };

    // 1. Report exception for listener’s callback’s corresponding JavaScript object’s associated realm’s global object.
    report_an_exception_to_global_object(callback.associated_realm(), error.value());
    true
}

/// The invocation of the event handler's callback in step 6 of the event handler processing algorithm, with the event's
/// currentTarget attribute value as callback this value: with the five values in `error_arguments` as arguments if
/// special error event handling is true, and otherwise with the event as its argument. Returns the completion.
/// https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm
///
/// # Safety
///
/// `error_arguments` must be null or point to five live values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_invoke_event_handler(
    vm: &Vm,
    callback: &LentCppCell<cpp_class::CallbackType>,
    event: &LentCppCell<cpp_class::Event>,
    error_arguments: *const Value,
) -> JSCompletion {
    let callback = CallbackFunction::from_lent(callback);
    let event = NonNull::from(event).cast::<c_void>();
    let callback_realm = callback.associated_realm();
    let this_value = current_target_wrapper(&CallContext::new(vm, callback_realm), event);

    // NB: The arguments of special error event handling come from C++, which reads the event's error information.
    if !error_arguments.is_null() {
        // SAFETY: Guaranteed by the caller.
        let arguments = unsafe { ak::slice_from_raw_parts(error_arguments, 5) };
        return completion_into_abi(callback.invoke(vm, this_value.map(Value::from_object), arguments));
    }

    let event_realm: Gc<Realm> = this_value.map_or(callback_realm, |this_value| this_value.shape().realm());
    // SAFETY: An event is a live Bindings::GCAllocatedWrappable.
    let wrapped_event = unsafe { wrap_wrappable(&CallContext::new(vm, event_realm), event) };
    completion_into_abi(callback.invoke(
        vm,
        this_value.map(Value::from_object),
        &[Value::from_object(wrapped_event)],
    ))
}
