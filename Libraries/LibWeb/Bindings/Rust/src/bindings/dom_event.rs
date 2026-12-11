/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Events as the bindings of the members of Event that are implemented in Rust hold them: the C++ DOM::Event behind a
//! wrapper, found and checked without calling into C++.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, JSHostClass, Realm, ThrowCompletionOr, Value, Vm, is_host_instance_of, wrappable_of,
};

use libweb_rust::dom::bindings::EventCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};

/// The host class of the wrappers of Event objects, which the host classes of the wrappers of the objects of every interface
/// that inherits from Event derive from.
#[cfg(web_idl_bindings)]
fn event_wrapper_host_class() -> &'static JSHostClass {
    &crate::bindings::generated::wrapper_classes::EVENT_WRAPPER_HOST_CLASS
}

#[cfg(not(web_idl_bindings))]
fn event_wrapper_host_class() -> &'static JSHostClass {
    unreachable!("there are no wrappers of Event objects without their bindings")
}

/// Whether the event that `wrapper` wraps is a MouseEvent object: its wrapper is one of MouseEvent or of an interface
/// that inherits from it, as the C++ object of every such event is a MouseEvent.
#[cfg(web_idl_bindings)]
pub(crate) fn is_mouse_event(wrapper: &CppInterface) -> bool {
    is_host_instance_of(
        &wrapper.wrapper(),
        &crate::bindings::generated::wrapper_classes::MOUSE_EVENT_WRAPPER_HOST_CLASS,
    )
}

#[cfg(not(web_idl_bindings))]
pub(crate) fn is_mouse_event(_: &CppInterface) -> bool {
    unreachable!("there are no wrappers of MouseEvent objects without their bindings")
}

/// An event that a binding runs on, as the start of the cell of its DOM::Event.
///
/// NB: A DomEvent lives only on the stack, where the conservative scan recognizes the start of the event's cell and
///     keeps the event alive, as it does for a GC::Ref<DOM::Event> in C++.
#[derive(Clone, Copy)]
pub(crate) struct DomEvent(NonNull<c_void>);

impl DomEvent {
    /// The event that the wrapper of an event wraps, if it is one.
    #[inline(always)]
    pub(crate) fn of_wrapper(wrapper: &CppInterface) -> Option<Self> {
        wrappable_of(&wrapper.wrapper()).map(Self)
    }

    /// The event that the value is the wrapper of, if it is one.
    pub(crate) fn of_value(value: Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        let host_class = event_wrapper_host_class();
        if !is_host_instance_of(&object, host_class) {
            return None;
        }
        wrappable_of(&object).map(Self)
    }

    /// The start of the event's cell, as LibWeb's C++ exports take it.
    #[inline(always)]
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// The cell of the event, as libweb_rust takes it.
    #[inline(always)]
    pub(crate) fn cell(&self) -> &EventCell {
        // SAFETY: A DomEvent holds a live event, see above.
        unsafe { self.0.cast::<EventCell>().as_ref() }
    }
}

/// The event an attribute or an operation of Event runs on, if the this value is a wrapper of one, with the wrapper's
/// realm. A nullish this value stands for the global object of the current realm.
/// https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_event(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEvent, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        let host_class = event_wrapper_host_class();
        // NB: The wrappable slot of every wrapper of an event holds its DOM::Event, which is the C++ object of an
        //     event of an interface implemented in Rust.
        if is_host_instance_of(&object, host_class)
            && let Some(event) = wrappable_of(&object)
        {
            return Ok((DomEvent(event), object.shape().realm()));
        }
    }
    this_is_no_event(vm, this_value, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_no_event(
    vm: &Vm,
    this_value: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEvent, Gc<Realm>)> {
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Event"])
}
