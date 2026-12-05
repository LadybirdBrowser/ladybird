/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostEnsureCanAddPrivateElement and HostGetCodeForEval, two of the JavaScript specification host hooks,
//! https://html.spec.whatwg.org/multipage/webappapis.html#javascript-specification-host-hooks, which the VM of every
//! agent calls.

use libjs_rust::api::{ErrorKind, Gc, Object, PrimitiveString, ThrowCompletionOr, Vm};

use crate::bindings::conversions::window_proxy_from_object;
use crate::bindings::interface::implementation_if_wrapper;
use crate::bindings::location::is_location_wrapper;
use crate::trusted_types::trusted_script::TrustedScript;

/// https://html.spec.whatwg.org/multipage/webappapis.html#the-hostensurecanaddprivateelement-implementation
pub(crate) fn host_ensure_can_add_private_element(vm: &Vm, object: &Object) -> ThrowCompletionOr<()> {
    let object = Gc::from_ref(object);

    // 1. If O is a WindowProxy object, or implements Location, then return ThrowCompletion(a new TypeError).
    if window_proxy_from_object(object).is_some() || is_location_wrapper(object) {
        return vm.throw_completion_with_message(
            ErrorKind::TypeError,
            "Cannot add private elements to window or location object".to_string(),
        );
    }

    // 2. Return NormalCompletion(unused).
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#the-hostgetcodeforeval-implementation
pub(crate) fn host_get_code_for_eval(vm: &Vm, argument: &Object) -> Option<Gc<PrimitiveString>> {
    // 1. If argument is a TrustedScript object, then return argument's data.
    if let Some(trusted_script) = implementation_if_wrapper::<TrustedScript>(Gc::from_ref(argument)) {
        return Some(PrimitiveString::create(vm, trusted_script.data().clone()));
    }

    // 2. Otherwise, return no-code.
    None
}
