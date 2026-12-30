/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callbacks of the event listeners and the observers that LibWeb creates for itself, whose objects are built-in
//! functions.

use ak::Utf16FlyString;
use libjs_rust::api::{NativeFunction, PropertyKey, Trace, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, ListenerSteps};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::CallbackInterface;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::realm_of_node_document;
use crate::bindings::world::on_main_thread;
use crate::dom::event::AnyEvent;
use crate::dom::event_target::{FlattenedOptions, add_an_event_listener};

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
