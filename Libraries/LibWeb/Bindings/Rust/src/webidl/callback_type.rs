/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callbacks of the event listeners and the observers that LibWeb creates for itself, whose objects are built-in
//! functions.

use core::ffi::c_void;

use ak::Utf16FlyString;
use libjs_rust::api::{NativeFunction, PropertyKey, Trace, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, ListenerSteps};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::CallbackInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::realm_of_node_document;
use crate::bindings::world::on_main_thread;
use crate::dom::event::AnyEvent;
use crate::dom::event_target::{FlattenedOptions, add_an_event_listener};

unsafe extern "C" {
    /// Runs the WebIDL::NativeCallbackSteps with the DOM::Event, or with null.
    fn web_webidl_run_native_callback_steps(steps: *mut c_void, event: *mut c_void);
}

/// A callback whose object is CreateBuiltinFunction(behaviour, 0, "", « », realm) in the realm of the settings object,
/// which is its callback context. The behaviour runs the steps with the captures and the event that its first argument
/// is the wrapper of, or with none if it is not one, and returns undefined.
fn create_native_callback<C: Trace + 'static>(
    vm: &Vm,
    settings_object: &CppEnvironmentSettingsObject,
    captures: C,
    steps: impl Fn(&Vm, &C, Option<AnyEvent>) + 'static,
) -> CallbackInterface {
    let function = NativeFunction::create(
        vm,
        captures,
        move |vm, captures| {
            steps(vm, captures, AnyEvent::of_value(vm.argument(0)));
            Ok(Value::UNDEFINED)
        },
        0,
        const { &PropertyKey::from_constant_string("") },
        Some(settings_object.realm()),
        None,
        None,
    );
    CallbackInterface::create(vm, function.upcast(), settings_object)
}

/// See create_native_callback(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_native_callback(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    steps: &LentCppCell<cpp_class::NativeCallbackSteps>,
) -> *mut c_void {
    create_native_callback(
        settings_object.vm(),
        &CppEnvironmentSettingsObject::from_lent(settings_object),
        CppCell::from_lent(steps),
        |_, steps, event| {
            let event = event.map_or(core::ptr::null_mut(), |event| event.as_ptr());
            // SAFETY: The function keeps the steps alive, and its argument keeps the event alive.
            unsafe { web_webidl_run_native_callback_steps(steps.as_ptr(), event) };
        },
    )
    .as_ptr()
}

/// Runs `steps` with the captures and each event of the type `event_type` at `target`.
pub(crate) fn add_native_event_listener<C: Trace + 'static>(
    vm: &Vm,
    target: &NodeCell,
    event_type: Utf16FlyString,
    captures: C,
    steps: impl Fn(&Vm, &C, AnyEvent) + 'static,
) {
    let settings_object = settings_object_of_realm(vm, realm_of_node_document(target));
    let callback = create_native_callback(vm, &settings_object, captures, move |vm, captures, event| {
        if let Some(event) = event {
            steps(vm, captures, event);
        }
    });
    let callback = callback.cell();
    add_an_event_listener(
        vm,
        dom_bindings::event_target_of_node(target),
        event_type,
        Some((callback.callback_object(), callback.callback_context())),
        Some(callback),
        FlattenedOptions::default(),
    );
}

#[derive(Trace)]
struct ElementListener {
    #[gc(untraced = "the reference is weak")]
    element: WeakCppCell,
    #[gc(untraced)]
    steps: ListenerSteps,
}

/// Runs `steps` for `element` with each event of the type `event_type` at `target`, which does not keep the element
/// alive.
pub(crate) fn listen_for_events(
    target: &NodeCell,
    event_type: Utf16FlyString,
    element: &NodeCell,
    steps: ListenerSteps,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The element is live.
    let element = unsafe { CppCell::from_raw(DomNode::from(element).as_ptr()) };
    let listener = ElementListener {
        element: WeakCppCell::new(vm, &element),
        steps,
    };
    add_native_event_listener(vm, target, event_type, listener, |vm, listener, event| {
        // SAFETY: The weak reference is to a node.
        let element = listener
            .element
            .get()
            .and_then(|cell| unsafe { DomNode::from_ptr(cell.as_ptr()) });
        if let Some(element) = element {
            listener.steps.run(on_main_thread(vm), element.cell(), event.cell());
        }
    });
}
