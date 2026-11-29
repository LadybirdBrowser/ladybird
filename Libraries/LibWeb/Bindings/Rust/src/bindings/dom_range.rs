/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Ranges as the bindings of the members of AbstractRange and Range that are implemented in Rust hold them: the C++
//! object behind a wrapper, found and checked without calling into C++, and handed to libweb_rust's entry points for
//! the bindings, libweb_rust::dom::bindings.

use core::ptr::NonNull;

use libjs_rust::api::{ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Value, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, RangeCell, RangeInterface};

use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};

/// A range that a binding runs on or receives, as the start of its cell.
///
/// NB: A DomRange lives only on the stack, where the conservative scan recognizes the start of the range's cell and
///     keeps the range alive, as it does for a GC::Ref<DOM::Range> in C++. Nothing that the collector does not scan
///     holds one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DomRange(NonNull<RangeCell>);

impl DomRange {
    #[inline(always)]
    pub(crate) fn cell(&self) -> &RangeCell {
        // SAFETY: A DomRange holds a live range, see above.
        unsafe { self.0.as_ref() }
    }

    /// The range that implements `interface` that the object wraps, if it is a wrapper of one.
    #[inline(always)]
    pub(crate) fn of_wrapper(object: &Object, interface: RangeInterface) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let is_range = unsafe { dom_bindings::wrappable_is_range(wrappable, interface) };
        is_range.then(|| Self(wrappable.cast()))
    }
}

/// The range an attribute or an operation of AbstractRange or Range runs on, if the this value is a wrapper of a range
/// that implements `interface`, with the wrapper's realm. A nullish this value stands for the global object of the
/// current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_range(
    vm: &Vm,
    interface: RangeInterface,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomRange, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(range) = DomRange::of_wrapper(&object, interface) {
            return Ok((range, object.shape().realm()));
        }
    }
    this_is_not_a_range(vm, this_value, name, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_not_a_range(
    vm: &Vm,
    this_value: Value,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomRange, Gc<Realm>)> {
    // NB: This runs after the check above, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// A range that implements `interface`, whose name is `name`, converted from a JS value,
/// https://webidl.spec.whatwg.org/#js-interface
#[inline(always)]
pub(crate) fn to_dom_range(
    vm: &Vm,
    value: Value,
    interface: RangeInterface,
    name: &str,
) -> ThrowCompletionOr<DomRange> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object()
        && let Some(range) = DomRange::of_wrapper(&value.as_object(), interface)
    {
        return Ok(range);
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}
