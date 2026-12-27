/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calling the callback of an event listener, steps 6 to 15 of inner invoke,
//! https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke, which the dispatch in libweb_rust runs for each
//! listener it gets to, and the callback of an event handler, which the event handler processing algorithm invokes.

use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, ThrowCompletionOr, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventTargetCell, ListenerCallback};

use crate::bindings::Exception;
use crate::bindings::callback::{CallbackFunction, CallbackTypeData};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::global_object::{CppWindow, window_cell_of_global_object, window_from_global_object};
use crate::bindings::interface::report_an_exception_to_global_object;
use crate::bindings::realm_data::{is_of_another_world, wrapper_world_of};
use crate::bindings::world;
use crate::bindings::world::on_main_thread;
use crate::bindings::world::with_call_context;
use crate::bindings::world_realms::realm_of_world_for_window;
use crate::dom::event::AnyEvent;
use crate::html::error_event::ErrorEvent;
use crate::html::promise_rejection_event::PromiseRejectionEvent;

/// targetGlobal of inner invoke for an event whose currentTarget, `current_target`, is not a node, if it is a Window:
/// the currentTarget's relevant global object. That of a target other than a Window is the global object of the realm
/// of its wrapper in `callback_realm`, the realm of the listener's callback: the realm it was created in.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
fn non_node_target_global(
    vm: &Vm,
    callback_realm: Gc<Realm>,
    current_target: NonNull<EventTargetCell>,
) -> Option<NonNull<EventTargetCell>> {
    let cx = on_main_thread(vm);
    // SAFETY: The event keeps its current target alive.
    if unsafe { dom_bindings::event_target_is_window(cx, current_target.as_ref()) } {
        return Some(current_target);
    }
    // SAFETY: An event target is a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { with_call_context(vm, callback_realm, |cx| wrap_wrappable(cx, current_target.cast())) };
    window_cell_of_global_object(wrapper.shape().realm().global_object())
}

/// Whether the global object of a listener or of its target, if it is the Window `window`, lets the listener run: that is
/// unless the Window's associated Document is not fully active.
fn is_fully_active_window(window: &CppWindow) -> bool {
    window.associated_document().is_fully_active()
}

/// Steps 6 to 15 of inner invoke for a listener with the callback `callback`, for the dispatch in libweb_rust, which ran
/// steps 1 to 5. Answers whether the callback threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
pub(crate) fn run_listener(
    event: &EventCell,
    callback: ListenerCallback<'_>,
    invocation_target_in_shadow_tree: bool,
    passive: bool,
) -> bool {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let callback = CallbackTypeData::of_listener(&callback);
    let callback_realm = callback.associated_realm();
    let event = AnyEvent::of_cell(event);

    // 6. Let targetGlobal be event's currentTarget's node document's relevant global object if event's currentTarget
    //    is a node; otherwise event's currentTarget's relevant global object.
    // SAFETY: The event keeps its current target alive.
    let current_target =
        dom_bindings::event_current_target(cx, event.core()).map(|target| unsafe { (target, target.as_ref()) });
    let target_global = current_target.and_then(|(target, target_cell)| {
        if dom_bindings::event_target_is_node(cx, target_cell) {
            dom_bindings::relevant_window(cx, target_cell)
        } else {
            non_node_target_global(vm, callback_realm, target)
        }
    });

    // 7. Let listenerGlobal be listener callback's associated realm's global object.
    let listener_window = window_from_global_object(callback_realm.global_object());

    // 8. If targetGlobal or listenerGlobal is a Window object whose associated Document is not fully active, then
    //    continue.
    if listener_window
        .as_ref()
        .is_some_and(|window| !is_fully_active_window(window))
    {
        return false;
    }
    // NB: Mostly, targetGlobal is listenerGlobal, which was just checked.
    let event_realm = if target_global.map(|target_global| target_global.as_ptr().cast())
        != listener_window.as_ref().map(CppWindow::as_ptr)
        && let Some(window) = target_global.and_then(|target_global| {
            // SAFETY: The target, or the realm of its wrapper, keeps its relevant global object alive.
            CppWindow::of_event_target(cx, unsafe { target_global.as_ref() })
        }) {
        if !is_fully_active_window(&window) {
            return false;
        }

        // INTEROP: A node adopted into another document keeps its original wrapper. Like Blink and Gecko, create
        //          the event wrapper in the realm of the new document, in the listener's world.
        let world = wrapper_world_of(vm, callback_realm);
        if world.is_main_world() {
            window.realm()
        } else {
            // SAFETY: The current target keeps its Window alive.
            unsafe { realm_of_world_for_window(vm, world, window.non_null()) }
        }
    } else {
        callback_realm
    };

    // 9. Let currentEvent be undefined.
    // 10. If listenerGlobal is a Window object:
    // NB: Each world has a current event of its own.
    let restore_current_event = listener_window.map(|window| {
        let world = wrapper_world_of(vm, callback_realm);

        // 1. Set currentEvent to listenerGlobal's current event.
        let current_event = window.current_event(&world);

        // 2. If invocationTargetInShadowTree is false, then set listenerGlobal's current event to event.
        if !invocation_target_in_shadow_tree {
            window.set_current_event(&world, Some(event));
        }
        (window, world, current_event)
    });

    // 11. If listener's passive is true, then set event's in passive listener flag.
    if passive {
        event.core().set_in_passive_listener(true);
    }

    // FIXME: 12. If listenerGlobal is a Window object, then record timing info for event listener given event and listener.

    // 13. Call a user object's operation with listener's callback, "handleEvent", « event », and event's currentTarget
    //     attribute value. If this throws an exception, then:
    //     1. Report exception for listener's callback's corresponding JavaScript object's associated realm's global
    //        object.
    //     2. Set legacyOutputDidListenersThrowFlag if given.
    // NB: The dispatch in libweb_rust sets the flag, given whether the callback threw.
    let threw = invoke_event_listener(vm, callback, event, event_realm);

    // 14. Unset event's in passive listener flag.
    event.core().set_in_passive_listener(false);

    // 15. If listenerGlobal is a Window object, then set listenerGlobal's current event to currentEvent.
    if let Some((window, world, current_event)) = restore_current_event {
        window.set_current_event(&world, current_event);
    }

    threw
}

/// Whether the callback of a listener is of the wrapper world that an event for one world is dispatched in. The events
/// that report an exception or a promise rejection of script of one world are for that world, so that script of another
/// world never sees what that script threw or rejected with, nor where.
pub(crate) fn listener_is_of_world_of_event(event: &EventCell, callback: ListenerCallback<'_>) -> bool {
    let callback = CallbackTypeData::of_listener(&callback);
    let event = AnyEvent::of_cell(event);
    let world_realm = if let Some(error_event) = event.downcast::<ErrorEvent>() {
        error_event.world_realm()
    } else {
        event
            .downcast::<PromiseRejectionEvent>()
            .and_then(|event| event.world_realm())
    };
    let Some(world_realm) = world_realm else {
        return true;
    };
    !is_of_another_world(Vm::of_this_thread(), callback.associated_realm(), world_realm)
}

/// Step 13 of inner invoke: calls a user object's operation with the listener's callback, "handleEvent", « event », and
/// the event's currentTarget attribute value, and reports what that throws for the global object of the callback's
/// associated realm. Answers whether it threw.
/// https://dom.spec.whatwg.org/#concept-event-listener-inner-invoke
fn invoke_event_listener(vm: &Vm, callback: &CallbackTypeData, event: AnyEvent, event_realm: Gc<Realm>) -> bool {
    let callback_realm = callback.associated_realm();
    let this_value = with_call_context(vm, callback_realm, |cx| event.current_target_wrapper(cx));
    let wrapped_event = with_call_context(vm, event_realm, |cx| event.wrap(cx));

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
    event: AnyEvent,
    error_arguments: Option<[Value; 5]>,
) -> ThrowCompletionOr<Value> {
    let callback_realm = callback.associated_realm();
    with_call_context(vm, callback_realm, |cx| {
        let this_value = event.current_target_wrapper(cx);
        let this_argument = this_value.map_or(Value::UNDEFINED, Value::from_object);

        cx.with_brand(|cx| {
            let result = match error_arguments {
                Some([message, filename, lineno, colno, error]) => {
                    callback.invoke(cx, this_argument, (message, filename, lineno, colno, error))
                }
                None => {
                    // NB: The listener already wrapped the event in this world.
                    let wrapped_event = event.wrap(cx);
                    callback.invoke(cx, this_argument, (Value::from_object(wrapped_event),))
                }
            };
            result.map(world::Value::raw).map_err(|exception| exception.throw(cx))
        })
    })
}
