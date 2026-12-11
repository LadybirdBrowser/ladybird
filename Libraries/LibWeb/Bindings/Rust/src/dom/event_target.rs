/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of EventTarget that are implemented in Rust, https://dom.spec.whatwg.org/#interface-eventtarget

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::bindings::{self as dom_bindings, DispatchEventError, EventTargetCell};

use crate::bindings::WebIdlResult;
use crate::bindings::callback::{CallbackInterfaceObject, create_callback_type};
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_event::DomEvent;
use crate::bindings::dom_event::is_mouse_event;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::interface::{ConstructedCppCell, Ref, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::abort_signal::AbortSignal;
use crate::html::environments::incumbent_settings_object;

unsafe extern "C" {
    fn web_dom_event_target_create_for_constructor() -> *mut c_void;
    /// Makes an event listener whose type is the interned string whose raw word is `type_`, whose callback is the
    /// WebIDL::CallbackType `callback`, and whose capture, passive, once and signal are the others, and runs steps 5
    /// and 6 of adding it to the event target, whose event listener list contains no event listener like it.
    fn web_bindings_append_event_listener(
        target: *const EventTargetCell,
        type_: usize,
        callback: *mut c_void,
        capture: bool,
        passive: bool,
        once: bool,
        signal: *mut c_void,
    );
}

/// https://dom.spec.whatwg.org/#dictdef-eventlisteneroptions
pub(crate) struct EventListenerOptions {
    pub(crate) capture: bool,
}

/// https://dom.spec.whatwg.org/#dictdef-addeventlisteneroptions
pub(crate) struct AddEventListenerOptions {
    pub(crate) parent: EventListenerOptions,
    pub(crate) once: bool,
    pub(crate) passive: Option<bool>,
    pub(crate) signal: Option<Ref<AbortSignal>>,
}

pub(crate) enum EventListenerOptionsOrBoolean {
    EventListenerOptions(EventListenerOptions),
    Boolean(bool),
}

pub(crate) enum AddEventListenerOptionsOrBoolean {
    AddEventListenerOptions(AddEventListenerOptions),
    Boolean(bool),
}

// https://dom.spec.whatwg.org/#concept-flatten-options
#[inline(always)]
fn flatten(options: &EventListenerOptionsOrBoolean) -> bool {
    match options {
        // 1. If options is a boolean, then return options.
        EventListenerOptionsOrBoolean::Boolean(options) => *options,
        // 2. Return options["capture"].
        EventListenerOptionsOrBoolean::EventListenerOptions(options) => options.capture,
    }
}

/// The capture, passive, once and signal of the options.
struct FlattenedOptions {
    capture: bool,
    passive: Option<bool>,
    once: bool,
    signal: Option<Ref<AbortSignal>>,
}

// https://dom.spec.whatwg.org/#event-flatten-more
#[inline(always)]
fn flatten_more(options: AddEventListenerOptionsOrBoolean) -> FlattenedOptions {
    match options {
        AddEventListenerOptionsOrBoolean::Boolean(capture) => {
            // 1. Let capture be the result of flattening options.
            // 2. Let once be false.
            // 3. Let passive and signal be null.
            // 5. Return capture, passive, once, and signal.
            FlattenedOptions {
                capture,
                passive: None,
                once: false,
                signal: None,
            }
        }
        // 4. If options is a dictionary, then:
        AddEventListenerOptionsOrBoolean::AddEventListenerOptions(options) => FlattenedOptions {
            // 1. Let capture be the result of flattening options.
            capture: options.parent.capture,
            // 4.2. If options["passive"] exists, then set passive to options["passive"].
            passive: options.passive,
            // 4.1. Set once to options["once"].
            once: options.once,
            // 4.3. If options["signal"] exists, then set signal to options["signal"].
            signal: options.signal,
        },
    }
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-addeventlistener
#[inline(always)]
pub(crate) fn add_event_listener(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    type_: Utf16String,
    callback: Option<CallbackInterfaceObject>,
    options: AddEventListenerOptionsOrBoolean,
) -> WebIdlResult<()> {
    // 1. Let capture, passive, once, and signal be the result of flattening more options.
    let FlattenedOptions {
        capture,
        passive,
        once,
        signal,
    } = flatten_more(options);

    // 2. Add an event listener with this and an event listener whose type is type, callback is callback, capture is
    //    capture, passive is passive, once is once, and signal is signal.

    // https://dom.spec.whatwg.org/#add-an-event-listener
    // 2. If listener’s signal is not null and is aborted, then return.
    if signal.as_ref().is_some_and(|signal| signal.aborted()) {
        return Ok(());
    }

    // 3. If listener’s callback is null, then return.
    let Some(callback) = callback else {
        return Ok(());
    };

    // 4. If listener’s passive is null, then set it to the default passive value given listener’s type and eventTarget.
    // 5. If eventTarget’s event listener list does not contain an event listener whose type is listener’s type,
    //    callback is listener’s callback, and capture is listener’s capture, then append listener to eventTarget’s
    //    event listener list.
    let event_type = Utf16FlyString::from_utf16_string(&type_);
    let callback_object = callback.object();
    let callback = callback_object.as_non_null().cast::<c_void>();
    // SAFETY: The target and the callback are live, and the bindings run on the main thread.
    let Some(passive) =
        (unsafe { dom_bindings::event_listener_to_append(this.cell(), &event_type, callback, capture, passive) })
    else {
        // NB: Step 6 adds the abort steps to remove the listener only to a listener that step 5 appends: the steps
        //     would remove a listener that the list does not contain, which does nothing.
        return Ok(());
    };

    // 6. If listener’s signal is not null, then add the following abort steps to it:
    //     1. Remove an event listener with eventTarget and listener.
    // NB: C++ makes the listener, appends it, and adds the abort steps. Its callback is the IDL callback interface type
    //     value of the callback, with the incumbent settings object as its callback context, which is the one that was
    //     incumbent when the bindings converted the callback argument to it.
    //     https://webidl.spec.whatwg.org/#js-callback-interface
    // SAFETY: The target, the callback and the signal are live, the type is an interned string that the call borrows,
    //         and LibWeb returns a live callback, which the listener keeps alive.
    unsafe {
        let callback = create_callback_type(cx.vm(), callback_object, &incumbent_settings_object(cx.vm()));
        web_bindings_append_event_listener(
            this.cell(),
            event_type.raw_identity(),
            callback,
            capture,
            passive,
            once,
            signal.map_or(core::ptr::null_mut(), cell_into_abi),
        );
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
#[inline(always)]
pub(crate) fn remove_event_listener(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    type_: Utf16String,
    callback: Option<CallbackInterfaceObject>,
    options: EventListenerOptionsOrBoolean,
) -> WebIdlResult<()> {
    // 1. Let capture be the result of flattening options.
    let capture = flatten(&options);

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture
    //    is capture, then remove an event listener with this and that event listener.
    let event_type = Utf16FlyString::from_utf16_string(&type_);
    let callback = callback.map(|callback| callback.object().as_non_null().cast::<c_void>());
    // SAFETY: The target and the callback are live, and the bindings run on the main thread.
    unsafe { dom_bindings::remove_event_listener(this.cell(), &event_type, callback, capture) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-dispatchevent
pub(crate) fn dispatch_event(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    event: CppInterface,
) -> WebIdlResult<bool> {
    let event_wrapper = event;
    let event = DomEvent::of_wrapper(&event_wrapper).expect("a wrapper of an Event wraps one");

    // 1. If event's dispatch flag is set, or if its initialized flag is not set, then throw an "InvalidStateError"
    //    DOMException.
    // 2. Initialize event's isTrusted attribute to false.
    // SAFETY: The event is live, and the bindings run on the main thread.
    match unsafe { dom_bindings::prepare_to_dispatch_event_for_bindings(event.cell()) } {
        Ok(()) => {}
        Err(DispatchEventError::BeingDispatched) => {
            return Err(dom_exception(
                "InvalidStateError",
                "The event is already being dispatched.",
            ));
        }
        Err(DispatchEventError::NotInitialized) => {
            return Err(dom_exception(
                "InvalidStateError",
                "Cannot dispatch an uninitialized event.",
            ));
        }
    }

    // 3. Return the result of dispatching event to this.
    // NB: The event is not trusted, so EventTarget::dispatch_event() has no activation notification steps to run
    //     before it dispatches it, and libweb_rust dispatches it without C++.
    // SAFETY: The event target and the event are live, which this call's arguments keep them, and the bindings run on
    //         the main thread.
    Ok(unsafe { dom_bindings::dispatch_untrusted_event(event.cell(), this.cell(), || is_mouse_event(&event_wrapper)) })
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-eventtarget
pub(crate) fn construct(_: &BrandedCallContext<'_>) -> WebIdlResult<ConstructedCppCell> {
    // The new EventTarget() constructor steps are to do nothing.
    // SAFETY: LibWeb creates a new EventTarget.
    let target = unsafe { web_dom_event_target_create_for_constructor() };
    Ok(ConstructedCppCell(
        core::ptr::NonNull::new(target).expect("LibWeb creates the event target"),
    ))
}
