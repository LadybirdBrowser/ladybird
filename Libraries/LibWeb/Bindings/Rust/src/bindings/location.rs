/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Location objects as the bindings of the members of Location that are implemented in Rust hold them: the wrapper,
//! found without calling into C++, whose security check runs before any of the steps of a member.

use core::ffi::c_void;

use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, JSHostClass, Object, Realm, ThrowCompletionOr, Value, Vm, is_host_instance_of,
};

use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};

unsafe extern "C" {
    /// The host class of the wrappers of Location objects, which lives for as long as the program runs.
    static web_bindings_location_wrapper_host_class: *const JSHostClass;
}

/// Whether the object is a wrapper of a Location object, which is what implementing Location means for an object.
pub(crate) fn is_location_wrapper(object: Gc<Object>) -> bool {
    // SAFETY: LibWeb defines the host class, which lives for as long as the program runs.
    let host_class = unsafe { &*web_bindings_location_wrapper_host_class };
    is_host_instance_of(&object, host_class)
}

/// When the security check of a member of Location runs.
#[derive(Clone, Copy)]
pub(crate) enum SecurityCheck {
    /// Before anything else that the member does, such as converting its argument, a USVString. A member whose
    /// argument is a string leaves it to the C++ steps it calls too, as converting it can neither run script nor
    /// throw.
    BeforeConvertingTheArgument,
    /// In the C++ steps that the member calls, before anything else, for a member that converts no arguments.
    Deferred,
}

/// The Location that a member runs on, as its wrapper, with the identifier and the type of the security check that
/// the C++ steps it calls perform first if the check was deferred.
pub(crate) struct LocationReceiver {
    wrapper: Gc<Object>,
    deferred_security_check: Option<(&'static str, SecurityCheckType)>,
}

impl LocationReceiver {
    /// The wrapper, and the identifier and the type of the security check that the C++ steps perform first, whose
    /// identifier is empty if the check already ran, as C++ takes them.
    #[inline(always)]
    pub(crate) fn to_abi(&self) -> (*mut c_void, ak::Span<'static, u8>, u8) {
        let (identifier, check_type) = match self.deferred_security_check {
            Some((identifier, check_type)) => (identifier, check_type),
            None => ("", SecurityCheckType::Method),
        };
        (
            self.wrapper.as_ptr().cast(),
            ak::Span::new(identifier.as_bytes()),
            check_type as u8,
        )
    }
}

/// The Location an attribute or an operation of Location runs on, if the this value is a wrapper of one, with the realm
/// of the this value. A nullish this value stands for the global object of the current realm.
/// https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_location(
    vm: &Vm,
    identifier: &'static str,
    check_type: SecurityCheckType,
    security_check: SecurityCheck,
) -> ThrowCompletionOr<(LocationReceiver, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        // SAFETY: LibWeb defines the host class, which lives for as long as the program runs.
        let host_class = unsafe { &*web_bindings_location_wrapper_host_class };
        if is_host_instance_of(&object, host_class) {
            // NB: Every Location object is one that the security check checks.
            let deferred_security_check = match security_check {
                SecurityCheck::BeforeConvertingTheArgument
                    if vm.argument_count() == 0 || !vm.argument(0).is_string() =>
                {
                    perform_a_security_check(vm, this_value, identifier, check_type)?;
                    None
                }
                _ => Some((identifier, check_type)),
            };
            let receiver = LocationReceiver {
                wrapper: object,
                deferred_security_check,
            };
            return Ok((receiver, object.shape().realm()));
        }
    }
    this_is_no_location(vm, this_value, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_no_location(
    vm: &Vm,
    this_value: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(LocationReceiver, Gc<Realm>)> {
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Location"])
}
