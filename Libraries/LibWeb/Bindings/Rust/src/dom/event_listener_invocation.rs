/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calling the callback of an event listener, step 13 of inner invoke,
//! https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, which the dispatch in libweb_rust runs for each
//! listener it gets to through LibWeb's C++ code, and the callback of an event handler, which the event handler
//! processing algorithm invokes.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object, Realm, ThrowCompletionOr, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell};

use crate::bindings::Exception;
use crate::bindings::callback::{CallbackFunction, CallbackInterface};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{InterfaceCell, report_an_exception_to_global_object};
use crate::bindings::realm_data::is_of_another_world;
use crate::bindings::world;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::html::error_event::ErrorEvent;
use crate::html::promise_rejection_event::PromiseRejectionEvent;

/// The event's currentTarget attribute value in the realm, which is null if the event has no current target.
fn current_target_wrapper(cx: &BrandedCallContext<'_>, event: NonNull<c_void>) -> Option<Gc<Object>> {
    // SAFETY: The event is live.
    crate::dom::event::current_target_wrapper(cx, unsafe { event.cast::<EventCell>().as_ref() })
}

/// targetGlobal of inner invoke for an event whose currentTarget is not a node, if it is a Window: the currentTarget's
/// relevant global object. That of a target other than a Window is the global object of the realm of its wrapper in
/// the realm of the listener's callback: the realm it was created in.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_current_target_global(
    callback: &LentCppCell<cpp_class::CallbackType>,
    event: &LentCppCell<cpp_class::Event>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event = NonNull::from(event).cast::<EventCell>();
    // SAFETY: The event is live, and dispatched on this thread.
    let Some(current_target) = (unsafe { dom_bindings::event_current_target(event.as_ref()) }) else {
        return core::ptr::null_mut();
    };
    // SAFETY: The event keeps its current target alive.
    if unsafe { dom_bindings::event_target_is_window(current_target.as_ref()) } {
        return current_target.as_ptr().cast();
    }
    let callback = CallbackInterface::from_lent(callback);
    // SAFETY: An event target is a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe {
        with_call_context(vm, callback.associated_realm(), |cx| {
            wrap_wrappable(cx, current_target.cast())
        })
    };
    window_from_global_object(wrapper.shape().realm().global_object())
        .map_or(core::ptr::null_mut(), |window| window.as_event_target().as_ptr())
}

/// Whether the callback of a listener is of the wrapper world that an event for one world is dispatched in, for C++,
/// which passes the ErrorEvent or the PromiseRejectionEvent that owns the event, whichever does. The events that report
/// an exception or a promise rejection of script of one world are for that world, so that script of another world never
/// sees what that script threw or rejected with, nor where.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_listener_is_of_world_of_event(
    callback: &LentCppCell<cpp_class::CallbackType>,
    error_event: Option<&InterfaceCell>,
    promise_rejection_event: Option<&InterfaceCell>,
) -> bool {
    let world_realm = match (error_event, promise_rejection_event) {
        (Some(error_event), _) => error_event.implementation::<ErrorEvent>().world_realm(),
        (None, Some(promise_rejection_event)) => promise_rejection_event
            .implementation::<PromiseRejectionEvent>()
            .world_realm(),
        (None, None) => None,
    };
    let Some(world_realm) = world_realm else {
        return true;
    };
    let callback = CallbackInterface::from_lent(callback);
    !is_of_another_world(Vm::of_this_thread(), callback.associated_realm(), world_realm)
}

/// Step 13 of inner invoke: calls a user object's operation with the listener's callback, "handleEvent", « event », and
/// the event's currentTarget attribute value, and reports what that throws for the global object of the callback's
/// associated realm. Answers whether it threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_invoke_event_listener(
    callback: &LentCppCell<cpp_class::CallbackType>,
    event: &LentCppCell<cpp_class::Event>,
) -> bool {
    let vm = Vm::of_this_thread();
    let callback = CallbackInterface::from_lent(callback);
    let event = NonNull::from(event).cast::<c_void>();
    let callback_realm = callback.associated_realm();
    let this_value = with_call_context(vm, callback_realm, |cx| current_target_wrapper(cx, event));
    let event_realm: Gc<Realm> = this_value.map_or(callback_realm, |this_value| this_value.shape().realm());
    // SAFETY: An event is a live Bindings::GCAllocatedWrappable.
    let wrapped_event = unsafe { with_call_context(vm, event_realm, |cx| wrap_wrappable(cx, event)) };

    // 13. Call a user object’s operation with listener’s callback, "handleEvent", « event », and event’s currentTarget
    //     attribute value.
    let result = callback.call_handle_event(
        vm,
        this_value.map_or(Value::UNDEFINED, Value::from_object),
        (Value::from_object(wrapped_event),),
    );

    // If this throws an exception, then:
    let Err(Exception::Thrown(error)) = result else {
        return false;
    };

    // 1. Report exception for listener’s callback’s corresponding JavaScript object’s associated realm’s global object.
    report_an_exception_to_global_object(callback.associated_realm(), error.value());
    true
}

/// The invocation of the event handler's callback in step 6 of the event handler processing algorithm, with the event's
/// currentTarget attribute value as callback this value: with the five error arguments if special error event
/// handling is true, and otherwise with the event as its argument. Returns the callback's return value.
/// https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm
pub(crate) fn invoke_event_handler(
    vm: &Vm,
    callback: &CallbackFunction,
    event: NonNull<c_void>,
    error_arguments: Option<[Value; 5]>,
) -> ThrowCompletionOr<Value> {
    let callback_realm = callback.associated_realm();
    with_call_context(vm, callback_realm, |cx| {
        let this_value = current_target_wrapper(cx, event);
        let this_argument = this_value.map_or(Value::UNDEFINED, Value::from_object);

        cx.with_brand(|cx| {
            let result = match error_arguments {
                Some([message, filename, lineno, colno, error]) => {
                    callback.invoke(cx, this_argument, (message, filename, lineno, colno, error))
                }
                None => {
                    let event_realm: Gc<Realm> =
                        this_value.map_or(callback_realm, |this_value| this_value.shape().realm());
                    // SAFETY: An event is a live Bindings::GCAllocatedWrappable.
                    let wrapped_event = unsafe { with_call_context(vm, event_realm, |cx| wrap_wrappable(cx, event)) };
                    callback.invoke(cx, this_argument, (Value::from_object(wrapped_event),))
                }
            };
            result.map(world::Value::raw).map_err(|exception| exception.throw(cx))
        })
    })
}
