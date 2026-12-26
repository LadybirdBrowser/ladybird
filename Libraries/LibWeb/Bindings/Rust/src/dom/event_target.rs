/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of EventTarget that are implemented in Rust, https://dom.spec.whatwg.org/#interface-eventtarget

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libjs_rust::api::{EmbedderCell, Gc, GcWeak, Object, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventListenerRef, EventTargetCell};
use libweb_rust::dom::event::EventCell;

use crate::bindings::WebIdlResult;
use crate::bindings::callback::{CallbackInterface, CallbackInterfaceObject, CallbackTypeData};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEventTarget, WeakCppEventTarget};
use crate::bindings::interface::{ConstructedCppCell, Ref};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::dom::document::document_of;
use crate::dom::dom_event_listener::{DomEventListener, DomEventListenerInit, event_listener_ref};
use crate::dom::event::AnyEvent;
use crate::html::environments::incumbent_settings_object;
use crate::html::window::{NotifyPageClient, Window};
use crate::ui_events::keyboard_event::KeyboardEvent;
use crate::ui_events::pointer_event::{PointerEvent, is_mouse_pointer_event};

unsafe extern "C" {
    fn web_dom_event_target_create_for_constructor() -> *mut c_void;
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
#[derive(Default)]
pub(crate) struct FlattenedOptions {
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
    let options = flatten_more(options);

    // 2. Add an event listener with this and an event listener whose type is type, callback is callback, capture is
    //    capture, passive is passive, once is once, and signal is signal.
    add_an_event_listener(
        cx.vm(),
        this.cell(),
        Utf16FlyString::from_utf16_string(&type_),
        callback.map(|callback| (callback.object(), incumbent_settings_object(cx.vm()))),
        None,
        options,
    );
    Ok(())
}

/// Returns the listener if it is appended. `callback` is the callback with its callback context.
/// https://dom.spec.whatwg.org/#add-an-event-listener
#[inline(always)]
pub(crate) fn add_an_event_listener(
    vm: &Vm,
    event_target: &EventTargetCell,
    r#type: Utf16FlyString,
    callback: Option<(Gc<Object>, CppEnvironmentSettingsObject)>,
    callback_cell: Option<Gc<EmbedderCell<CallbackTypeData>>>,
    options: FlattenedOptions,
) -> Option<EventListenerRef> {
    let cx = on_main_thread(vm);
    let FlattenedOptions {
        capture,
        passive,
        once,
        signal,
    } = options;

    // FIXME: 1. If eventTarget is a ServiceWorkerGlobalScope object, its service worker’s script resource’s has ever
    //           been evaluated flag is set, and listener’s type matches the type attribute value of any of the service
    //           worker events, then report a warning to the console that this might not give the expected results.
    //           [SERVICE-WORKERS]

    // 2. If listener’s signal is non-null and is aborted, then return.
    if signal.as_ref().is_some_and(|signal| signal.aborted()) {
        return None;
    }

    // 3. If listener’s callback is null, then return.
    let (callback, callback_context) = callback?;

    // 4. If listener’s passive is null, then set it to the default passive value given listener’s type and eventTarget.
    // 5. If eventTarget’s event listener list does not contain an event listener whose type is listener’s type,
    //    callback is listener’s callback, and capture is listener’s capture, then append listener to eventTarget’s
    //    event listener list.
    // OPTIMIZATION: The listener is only created if the list does not contain an event listener like it.
    // SAFETY: The callback is a live object.
    let passive = unsafe {
        dom_bindings::event_listener_to_append(
            cx,
            event_target,
            &r#type,
            callback.as_non_null().cast::<c_void>(),
            capture,
            passive,
        )
    };
    let Some(passive) = passive else {
        // NB: Step 6 adds the abort steps to remove the listener only to a listener that step 5 appends: the steps
        //     would remove a listener that the list does not contain, which does nothing.
        return None;
    };
    let listener = DomEventListener::create(
        vm,
        callback,
        &callback_context,
        DomEventListenerInit {
            r#type,
            callback_cell,
            capture,
            passive: Some(passive),
            once,
        },
    );
    dom_bindings::append_event_listener(cx, event_target, event_listener_ref(listener));

    // 6. If listener’s signal is non-null, then add the following abort steps to it:
    if let Some(signal) = signal {
        // SAFETY: The event target is live.
        let event_target = unsafe { CppEventTarget::from_raw(core::ptr::from_ref(event_target).cast_mut().cast()) };
        // 1. Remove an event listener with eventTarget and listener.
        // NB: These are remove_an_event_listener_of_aborted_signal(). The target holds the listener for as long as it
        //     is in its list, so a signal that outlives either has nothing left to remove.
        AbortSignal::add_abort_algorithm(
            signal,
            vm,
            AbortAlgorithm::RemoveEventListener {
                event_target: WeakCppEventTarget::new(vm, &event_target),
                listener: GcWeak::new(vm.heap(), listener),
            },
        );
    }

    Some(event_listener_ref(listener))
}

/// The abort steps that adding an event listener adds to its signal,
/// https://dom.spec.whatwg.org/#add-an-event-listener
pub(crate) fn remove_an_event_listener_of_aborted_signal(
    vm: &Vm,
    event_target: &CppEventTarget,
    listener: Gc<EmbedderCell<DomEventListener>>,
) {
    // 1. Remove an event listener with eventTarget and listener.
    dom_bindings::remove_an_event_listener(on_main_thread(vm), event_target.cell(), event_listener_ref(listener));
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
#[inline(always)]
pub(crate) fn remove_event_listener(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    type_: Utf16String,
    callback: Option<CallbackInterfaceObject>,
    options: EventListenerOptionsOrBoolean,
) -> WebIdlResult<()> {
    // 1. Let capture be the result of flattening options.
    let capture = flatten(&options);

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture
    //    is capture, then remove an event listener with this and that event listener.
    // NB: The callback of every listener in the list is not null.
    let Some(callback) = callback else {
        return Ok(());
    };
    let event_type = Utf16FlyString::from_utf16_string(&type_);
    // SAFETY: The callback is a live object.
    unsafe {
        dom_bindings::remove_event_listener(
            cx,
            this.cell(),
            &event_type,
            callback.object().as_non_null().cast::<c_void>(),
            capture,
        );
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#activation-triggering-input-event
fn is_activation_triggering_input_event(event: AnyEvent) -> bool {
    // An activation triggering input event is any event whose isTrusted attribute is true and whose type is one of:
    if !event.core().is_trusted() {
        return false;
    }

    match event.core().r#type().raw_identity() {
        // "keydown", provided the key is neither the Esc key nor a shortcut key reserved by the user agent;
        ak::fly_string_raw!("keydown") => event
            .downcast::<KeyboardEvent>()
            .is_none_or(|event| event.key_code_value() != KeyCode::Key_Escape as u32),

        // "mousedown";
        ak::fly_string_raw!("mousedown") => true,

        // "pointerdown", provided the event's pointerType is "mouse";
        ak::fly_string_raw!("pointerdown") => is_mouse_pointer_event(event.cell()),

        // "pointerup", provided the event's pointerType is not "mouse"; or
        ak::fly_string_raw!("pointerup") => {
            event.downcast::<PointerEvent>().is_some() && !is_mouse_pointer_event(event.cell())
        }

        // "touchend".
        ak::fly_string_raw!("touchend") => true,

        _ => false,
    }
}

// https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
pub(crate) fn run_activation_notification_steps_before_dispatching(
    vm: &Vm,
    event_target: &EventTargetCell,
    event: AnyEvent,
) {
    // When a user interaction causes firing of an activation triggering input event in a Document document, the user
    // agent must perform the following activation notification steps before dispatching the event:
    if is_activation_triggering_input_event(event)
        && let Some(node) = dom_bindings::event_target_as_node(on_main_thread(vm), event_target)
    {
        Window::run_activation_notification_steps(vm, &document_of(vm, node.cell()), NotifyPageClient::Yes);
    }
}

/// Dispatches the event to the event target, and returns false if its canceled flag is set. Runs script.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub(crate) fn dispatch(vm: &Vm, event_target: &EventTargetCell, event: AnyEvent) -> bool {
    run_activation_notification_steps_before_dispatching(vm, event_target, event);
    dom_bindings::dispatch_event(on_main_thread(vm), event.cell(), event_target)
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-dispatchevent
pub(crate) fn dispatch_event(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    event: AnyEvent,
) -> WebIdlResult<bool> {
    // 1. If event's dispatch flag is set, or if its initialized flag is not set, then throw an "InvalidStateError"
    //    DOMException.
    if event.core().dispatch() {
        return Err(dom_exception(
            "InvalidStateError",
            "The event is already being dispatched.",
        ));
    }
    if !event.core().initialized() {
        return Err(dom_exception(
            "InvalidStateError",
            "Cannot dispatch an uninitialized event.",
        ));
    }

    // 2. Initialize event's isTrusted attribute to false.
    event.core().set_is_trusted(false);

    // 3. Return the result of dispatching event to this.
    Ok(dom_bindings::dispatch_untrusted_event(cx, event.cell(), this.cell()))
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

/// Adds an event listener with the event target and an event listener of the type and the callback, for C++.
/// https://dom.spec.whatwg.org/#dom-eventtarget-addeventlistener
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_event_target_add_event_listener(
    event_target: &EventTargetCell,
    r#type: LentUtf16FlyString<'_>,
    callback: &LentCppCell<cpp_class::CallbackType>,
    capture: bool,
    once: bool,
) {
    let vm = callback.vm();
    let callback = CallbackInterface::from_lent(callback).cell();
    add_an_event_listener(
        vm,
        event_target,
        r#type.to_utf16_fly_string(),
        Some((callback.callback_object(), callback.callback_context())),
        Some(callback),
        FlattenedOptions {
            capture,
            once,
            ..FlattenedOptions::default()
        },
    );
}

/// Dispatches the event to the event target, for C++. https://dom.spec.whatwg.org/#concept-event-dispatch
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_event_target_dispatch_event(event_target: &EventTargetCell, event: &EventCell) -> bool {
    dispatch(Vm::of_this_thread(), event_target, AnyEvent::of_cell(event))
}
