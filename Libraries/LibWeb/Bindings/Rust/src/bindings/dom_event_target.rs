/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Event targets as the bindings of the members of EventTarget that are implemented in Rust hold them: the C++ object
//! behind a wrapper, found and checked without calling into C++ for any event target but a Window, and handed to
//! libweb_rust's entry points for the bindings, libweb_rust::dom::bindings.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Value, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};

use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};

unsafe extern "C" {
    /// The Window of the WindowProxy whose exotic object this is, or null if it is none, or has none in this process.
    fn web_bindings_window_of_window_proxy(object: *mut c_void) -> *mut EventTargetCell;
}

/// An event target that a binding runs on, as the start of its cell.
///
/// NB: A DomEventTarget lives only on the stack, where the conservative scan recognizes the start of the target's cell
///     and keeps the target alive, as it does for a GC::Ref<DOM::EventTarget> in C++. Nothing that the collector does
///     not scan holds one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DomEventTarget(NonNull<EventTargetCell>);

impl DomEventTarget {
    #[inline(always)]
    pub(crate) fn cell(&self) -> &EventTargetCell {
        // SAFETY: A DomEventTarget holds a live event target, see above.
        unsafe { self.0.as_ref() }
    }

    /// The event target that the object wraps, if it is a wrapper of one.
    #[inline(always)]
    fn of_wrapper(object: &Object) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let is_event_target = unsafe { dom_bindings::wrappable_is_event_target(wrappable) };
        is_event_target.then(|| Self(wrappable.cast()))
    }
}

/// The event target an operation of EventTarget runs on, if the this value is a wrapper of an event target or a
/// WindowProxy of a Window, with the realm of the this value. A nullish this value stands for the global object of the
/// current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_event_target(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(target) = DomEventTarget::of_wrapper(&object) {
            // NB: Of the event targets, only a Window is an object the security check checks.
            // SAFETY: The target is live, and the bindings run on the main thread.
            if unsafe { dom_bindings::event_target_is_window(target.cell()) } {
                perform_a_security_check(vm, this_value, identifier, check_type)?;
            }
            return Ok((target, object.shape().realm()));
        }
    }
    this_is_no_event_target(vm, this_value, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_no_event_target(
    vm: &Vm,
    this_value: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    if this_value.is_object() {
        let object = this_value.as_object();
        // SAFETY: The object is live.
        let window = unsafe { web_bindings_window_of_window_proxy(object.as_ptr().cast()) };
        if let Some(window) = NonNull::new(window) {
            return Ok((DomEventTarget(window), object.shape().realm()));
        }
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"EventTarget"])
}
