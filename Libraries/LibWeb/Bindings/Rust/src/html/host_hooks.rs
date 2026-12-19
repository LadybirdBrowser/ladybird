/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostEnsureCanAddPrivateElement, HostEnsureCanCompileStrings and HostGetCodeForEval, three of the JavaScript
//! specification host hooks,
//! https://html.spec.whatwg.org/multipage/webappapis.html#javascript-specification-host-hooks, which the VM of every
//! agent calls.

use ak::Utf16String;
use libjs_rust::api::{
    CompilationType, ErrorKind, Gc, Object, PrimitiveString, Realm, ThrowCompletionOr, Utf16View, Value, Vm,
};

use crate::bindings::conversions::window_proxy_from_object;
use crate::bindings::interface::implementation_if_wrapper;
use crate::content_security_policy::blocking_algorithms::{
    ensure_csp_does_not_block_string_compilation, policies_of_global_govern_compilation_in,
};
use crate::html::location::Location;
use crate::trusted_types::trusted_script::TrustedScript;

/// https://html.spec.whatwg.org/multipage/webappapis.html#the-hostensurecanaddprivateelement-implementation
pub(crate) fn host_ensure_can_add_private_element(vm: &Vm, object: &Object) -> ThrowCompletionOr<()> {
    let object = Gc::from_ref(object);

    // 1. If O is a WindowProxy object, or implements Location, then return ThrowCompletion(a new TypeError).
    if window_proxy_from_object(object).is_some() || implementation_if_wrapper::<Location>(object).is_some() {
        return vm.throw_completion_with_message(
            ErrorKind::TypeError,
            "Cannot add private elements to window or location object".to_string(),
        );
    }

    // 2. Return NormalCompletion(unused).
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#hostensurecancompilestrings(realm,-parameterstrings,-bodystring,-codestring,-compilationtype,-parameterargs,-bodyarg)
#[allow(clippy::too_many_arguments, reason = "the hook takes the spec's arguments")]
pub(crate) fn host_ensure_can_compile_strings(
    vm: &Vm,
    realm: Gc<Realm>,
    parameter_strings: &[Utf16String],
    body_string: Utf16View<'_>,
    code_string: Utf16View<'_>,
    compilation_type: CompilationType,
    parameter_args: &[Value],
    body_arg: Value,
) -> ThrowCompletionOr<()> {
    // NB: See policies_of_global_govern_compilation_in().
    if !policies_of_global_govern_compilation_in(vm, realm) {
        return Ok(());
    }

    // 1. Perform ? EnsureCSPDoesNotBlockStringCompilation(realm, parameterStrings, bodyString, codeString,
    //    compilationType, parameterArgs, bodyArg). [CSP]
    ensure_csp_does_not_block_string_compilation(
        vm,
        realm,
        parameter_strings,
        body_string,
        code_string,
        compilation_type,
        parameter_args,
        body_arg,
    )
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
