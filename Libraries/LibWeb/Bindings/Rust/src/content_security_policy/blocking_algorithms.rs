/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the Content Security Policy blocking algorithms that take JavaScript values or throw, around the
//! steps that check the CSP list, which Libraries/LibWeb/ContentSecurityPolicy/BlockingAlgorithms.cpp runs.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{CompilationType, ErrorKind, Gc, Realm, ThrowCompletionOr, Utf16View, Value, Vm};

use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::implementation_if_wrapper;
use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};
use crate::web_assembly::errors::{WebAssemblyError, throw_webassembly_error};

unsafe extern "C" {
    /// Returns STRING_COMPILATION_ALLOWED if steps 3 to 5 of EnsureCSPDoesNotBlockStringCompilation, given the
    /// settings object of the realm and the source string, result in "Allowed", and STRING_COMPILATION_BLOCKED if they
    /// result in "Blocked". With check_trusted_types, returns STRING_COMPILATION_REQUIRES_TRUSTED_TYPES without running
    /// them if the 'script' sink group requires Trusted Types.
    fn web_content_security_policy_ensure_does_not_block_string_compilation(
        settings_object: *mut c_void,
        source_string: usize,
        check_trusted_types: bool,
    ) -> u8;

    /// Whether steps 1 to 3 of EnsureCSPDoesNotBlockWasmByteCompilation, given the settings object of the realm, result
    /// in "Blocked".
    fn web_content_security_policy_ensure_does_not_block_wasm_byte_compilation(settings_object: *mut c_void) -> bool;
}

// NB: The values of ContentSecurityPolicy::StringCompilationResult.
const STRING_COMPILATION_ALLOWED: u8 = 0;
const STRING_COMPILATION_BLOCKED: u8 = 1;
const STRING_COMPILATION_REQUIRES_TRUSTED_TYPES: u8 = 2;

fn throw_eval_error<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_message(ErrorKind::EvalError, "Blocked by Content Security Policy".to_string())
}

/// Whether the value implements TrustedScript, with the data.
// NB: The callers assert that the data is equal to a string, which this checks instead.
fn is_trusted_script_with_data(value: Value, data: Utf16View<'_>) -> bool {
    value.is_object()
        && implementation_if_wrapper::<TrustedScript>(value.as_object())
            .is_some_and(|trusted_script| Utf16View::of_string(trusted_script.data()) == data)
}

/// Whether the policies of the global of the realm govern the code that script of the realm compiles, which they do
/// unless the realm is of a wrapper world other than the main one.
///
/// INTEROP: The policies of a page do not govern the strings and WebAssembly bytes that script of another world, such
///          as the content script of an extension, compiles. That world shares the global's settings object, which
///          holds the policies of the page, so the algorithms below would apply those.
// FIXME: An extension world should get the content script policy of its extension.
pub(crate) fn policies_of_global_govern_compilation_in(vm: &Vm, realm: Gc<Realm>) -> bool {
    wrapper_world_if_set_up(vm, realm).is_none_or(|world| world.is_main_world())
}

/// Whether steps 3 to 5 of EnsureCSPDoesNotBlockStringCompilation, given the settings object and the source string,
/// result in "Blocked", as they decide for a compilation type of "TIMER", whose earlier steps check nothing.
pub(crate) fn blocks_timer_string_compilation(
    settings_object: &CppEnvironmentSettingsObject,
    source: &Utf16String,
) -> bool {
    // SAFETY: The settings object is live, and the source string is lent for the call.
    let result = unsafe {
        web_content_security_policy_ensure_does_not_block_string_compilation(
            settings_object.as_ptr(),
            source.raw_identity(),
            false,
        )
    };
    result == STRING_COMPILATION_BLOCKED
}

/// https://w3c.github.io/webappsec-csp/#can-compile-strings
#[allow(
    clippy::too_many_arguments,
    reason = "the algorithm takes the arguments of HostEnsureCanCompileStrings"
)]
pub(crate) fn ensure_csp_does_not_block_string_compilation(
    vm: &Vm,
    realm: Gc<Realm>,
    parameter_strings: &[Utf16String],
    body_string: Utf16View<'_>,
    code_string: Utf16View<'_>,
    compilation_type: CompilationType,
    parameter_args: &[Value],
    body_arg: Value,
) -> ThrowCompletionOr<()> {
    // 1. Let sourceString be codeString.
    let mut source_string = code_string.to_utf16_string();

    // 2. If compilationType is not "TIMER", then:
    // NB: Unless the 'script' sink group requires Trusted Types, getting a Trusted Type compliant string in step 2.4.1
    //     returns codeString, so sourceString stays codeString. LibWeb checks that, and runs steps 3 to 5 right away
    //     if it does not.
    let settings_object = settings_object_of_realm(vm, realm);
    let mut result = STRING_COMPILATION_REQUIRES_TRUSTED_TYPES;
    if !matches!(compilation_type, CompilationType::Timer) {
        // SAFETY: The settings object is live, and the source string is lent for the call.
        result = unsafe {
            web_content_security_policy_ensure_does_not_block_string_compilation(
                settings_object.as_ptr(),
                source_string.raw_identity(),
                true,
            )
        };
    }
    if result == STRING_COMPILATION_REQUIRES_TRUSTED_TYPES {
        if !matches!(compilation_type, CompilationType::Timer) {
            // 1. Let compilationSink be "Function" if compilationType is "FUNCTION", and "eval" otherwise.
            let compilation_sink = if matches!(compilation_type, CompilationType::Function) {
                "Function"
            } else {
                "eval"
            };

            // 2. Let isTrusted be true if bodyArg implements TrustedScript, and false otherwise.
            let mut is_trusted = is_trusted_script_with_data(body_arg, body_string);

            // 3. If isTrusted is true, then:
            if is_trusted {
                // 1. Assert: bodyString is equal to bodyArg’s data.
                // NB: is_trusted_script_with_data() also performs the data equality check from this step.

                // 2. Assert: parameterArgs’ size is equal to parameterStrings’ size.
                assert_eq!(parameter_args.len(), parameter_strings.len());

                // 3. For each index of the range 0 to parameterArgs’ size:
                //    1. Let arg be parameterArgs[index].
                //    2. If arg implements TrustedScript, then:
                //       1. Assert: parameterStrings[index] is equal to arg’s data.
                //    3. Otherwise, set isTrusted to false.
                is_trusted = parameter_args
                    .iter()
                    .zip(parameter_strings)
                    .all(|(arg, string)| is_trusted_script_with_data(*arg, Utf16View::of_string(string)));
            }

            // 4. If isTrusted is false, then:
            if !is_trusted {
                // 1. Set sourceString to the result of executing the get trusted type compliant string algorithm,
                //    with TrustedScript, realm, codeString, compilationSink, and 'script'.
                // 2. If the algorithm throws an error, throw an EvalError.
                let Ok(compliant_string) = get_trusted_type_compliant_string(
                    vm,
                    TrustedTypeName::TrustedScript,
                    realm.global_object(),
                    &TrustedTypeOrString::String(source_string),
                    &Utf16String::from_utf8(compilation_sink),
                    &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
                ) else {
                    return throw_eval_error(vm);
                };
                source_string = compliant_string;

                // 3. If sourceString is not equal to codeString, throw an EvalError.
                if Utf16View::of_string(&source_string) != code_string {
                    return throw_eval_error(vm);
                }
            }
        }

        // 3. Let result be "Allowed".
        // 4. Let global be realm’s global object.
        // 5. For each policy of global’s CSP list:
        // SAFETY: The settings object is live, and the source string is lent for the call.
        result = unsafe {
            web_content_security_policy_ensure_does_not_block_string_compilation(
                settings_object.as_ptr(),
                source_string.raw_identity(),
                false,
            )
        };
    }

    // 6. If result is "Blocked", throw an EvalError exception.
    if result == STRING_COMPILATION_BLOCKED {
        return throw_eval_error(vm);
    }
    debug_assert_eq!(result, STRING_COMPILATION_ALLOWED);
    Ok(())
}

/// https://w3c.github.io/webappsec-csp/#can-compile-wasm-bytes
pub(crate) fn ensure_csp_does_not_block_wasm_byte_compilation(vm: &Vm, realm: Gc<Realm>) -> ThrowCompletionOr<()> {
    // 1. Let global be realm’s global object.
    // 2. Let result be "Allowed".
    // 3. For each policy of global’s CSP list:
    let settings_object = settings_object_of_realm(vm, realm);
    // SAFETY: The settings object is live.
    let blocked =
        unsafe { web_content_security_policy_ensure_does_not_block_wasm_byte_compilation(settings_object.as_ptr()) };

    // 4. If result is "Blocked", throw a WebAssembly.CompileError exception.
    if blocked {
        return Err(throw_webassembly_error(
            vm,
            realm,
            WebAssemblyError::Compile,
            "Blocked by Content Security Policy",
        ));
    }
    Ok(())
}
