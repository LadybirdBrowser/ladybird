/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calling the callback of an event listener, steps 6 to 15 of inner invoke,
//! https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, which the dispatch in libweb_rust runs for each
//! listener it gets to, and the callback of an event handler, which the event handler processing algorithm invokes.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object, Realm, ThrowCompletionOr, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventState, EventTargetCell};

use crate::bindings::Exception;
use crate::bindings::callback::{CallbackFunction, CallbackInterface};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::global_object::window_cell_of_global_object;
use crate::bindings::interface::{InterfaceCell, report_an_exception_to_global_object};
use crate::bindings::realm_data::{is_of_another_world, wrapper_world_of};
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

unsafe extern "C" {
    /// Steps 8 to 15 of inner invoke where the listener's callback's associated realm's global object is the Window
    /// `listener_window`, whose wrapper world is `listener_world`, or where the event's currentTarget is a node, or
    /// where its relevant global object is the Window `target_global`: those that need the state of a Window and of
    /// its associated Document, which LibWeb's C++ code keeps, in DOM/EventDispatcher.cpp. It calls
    /// web_dom_invoke_event_listener() for step 13, and answers whether the callback threw.
    fn web_dom_run_listener_with_window(
        event: &EventCell,
        callback: NonNull<c_void>,
        listener_window: Option<NonNull<EventTargetCell>>,
        listener_world: *mut c_void,
        target_global: Option<NonNull<EventTargetCell>>,
        invocation_target_in_shadow_tree: bool,
        passive: bool,
    ) -> bool;
}

/// targetGlobal of inner invoke for an event whose currentTarget, `current_target`, is not a node, if it is a Window:
/// the currentTarget's relevant global object. That of a target other than a Window is the global object of the realm
/// of its wrapper in `callback_realm`, the realm of the listener's callback: the realm it was created in.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
fn non_node_target_global(
    vm: &Vm,
    callback_realm: Gc<Realm>,
    current_target: NonNull<EventTargetCell>,
) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: The event keeps its current target alive.
    if unsafe { dom_bindings::event_target_is_window(current_target.as_ref()) } {
        return Some(current_target);
    }
    // SAFETY: An event target is a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { with_call_context(vm, callback_realm, |cx| wrap_wrappable(cx, current_target.cast())) };
    window_cell_of_global_object(wrapper.shape().realm().global_object())
}

/// Steps 6 to 15 of inner invoke for a listener whose callback is the WebIDL::CallbackType `callback`, for the dispatch
/// in libweb_rust, which ran steps 1 to 5, and which DOM/EventDispatcher.cpp registers this with. Answers whether the
/// callback threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
///
/// # Safety
///
/// The event and the callback must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_run_listener(
    event: &EventCell,
    callback: NonNull<c_void>,
    invocation_target_in_shadow_tree: bool,
    passive: bool,
) -> bool {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live WebIDL::CallbackType.
    let callback_interface =
        CallbackInterface::from_lent(unsafe { callback.cast::<LentCppCell<cpp_class::CallbackType>>().as_ref() });
    let callback_realm = callback_interface.associated_realm();

    // 6. Let targetGlobal be event's currentTarget's node document's relevant global object if event's currentTarget
    //    is a node; otherwise event's currentTarget's relevant global object.
    // NB: LibWeb's C++ code finds that of a node, see web_dom_run_listener_with_window().
    // SAFETY: The event is live, and dispatched on this thread.
    let current_target = unsafe { dom_bindings::event_current_target(event) };
    // SAFETY: The event keeps its current target alive.
    let current_target_is_node = current_target
        .is_some_and(|current_target| unsafe { dom_bindings::event_target_is_node(current_target.as_ref()) });
    let target_global = match current_target {
        Some(current_target) if !current_target_is_node => non_node_target_global(vm, callback_realm, current_target),
        _ => None,
    };

    // 7. Let listenerGlobal be listener callback's associated realm's global object.
    let listener_window = window_cell_of_global_object(callback_realm.global_object());

    if listener_window.is_some() || current_target_is_node || target_global.is_some() {
        let listener_world = match listener_window {
            Some(_) => wrapper_world_of(vm, callback_realm).as_ptr(),
            None => core::ptr::null_mut(),
        };
        // SAFETY: The event and the callback are live, the callback's realm keeps the listener's Window alive, and the
        //         event keeps its current target alive, whose wrapper's realm keeps the target's Window alive.
        return unsafe {
            web_dom_run_listener_with_window(
                event,
                callback,
                listener_window,
                listener_world,
                target_global,
                invocation_target_in_shadow_tree,
                passive,
            )
        };
    }

    // NB: Neither targetGlobal nor listenerGlobal is a Window object, so steps 8, 10 and 15 do nothing, and currentEvent
    //     of step 9 is never read.

    // 11. If listener's passive is true, then set event's in passive listener flag.
    if passive {
        // SAFETY: The event is live, and dispatched on this thread.
        unsafe { dom_bindings::set_event_state(event, EventState::InPassiveListener(true)) };
    }

    // FIXME: 12. If listenerGlobal is a Window object, then record timing info for event listener given event and listener.

    // 13. Call a user object's operation with listener's callback, "handleEvent", « event », and event's currentTarget
    //     attribute value. If this throws an exception, then:
    //     1. Report exception for listener's callback's corresponding JavaScript object's associated realm's global
    //        object.
    //     2. Set legacyOutputDidListenersThrowFlag if given.
    // NB: The dispatch in libweb_rust sets the flag, given whether the callback threw.
    let threw = invoke_event_listener(vm, &callback_interface, NonNull::from(event).cast());

    // 14. Unset event's in passive listener flag.
    // SAFETY: The event is live, and dispatched on this thread.
    unsafe { dom_bindings::set_event_state(event, EventState::InPassiveListener(false)) };

    threw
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

/// Step 13 of inner invoke, for LibWeb's C++ code, see invoke_event_listener().
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_invoke_event_listener(
    callback: &LentCppCell<cpp_class::CallbackType>,
    event: &LentCppCell<cpp_class::Event>,
) -> bool {
    invoke_event_listener(
        Vm::of_this_thread(),
        &CallbackInterface::from_lent(callback),
        NonNull::from(event).cast(),
    )
}

/// Step 13 of inner invoke: calls a user object's operation with the listener's callback, "handleEvent", « event », and
/// the event's currentTarget attribute value, and reports what that throws for the global object of the callback's
/// associated realm. Answers whether it threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
fn invoke_event_listener(vm: &Vm, callback: &CallbackInterface, event: NonNull<c_void>) -> bool {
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
