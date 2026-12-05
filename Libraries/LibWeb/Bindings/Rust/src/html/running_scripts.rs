/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Running classic scripts, https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script. The scripts
//! themselves stay LibWeb's C++ HTML::ClassicScript objects, which C++ creates and hands over to be run here.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    Environment, Gc, JSCompletion, Script, Throw, ThrowCompletionOr, Value, Vm, completion_into_abi,
    log_exception_if_enabled,
};

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::{CallContext, Exception};
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};

unsafe extern "C" {
    /// Step 2 of running the HTML::ClassicScript, which answers whether it can run script with its settings object,
    /// and what running the script reads of it: writes its settings object, its error to rethrow, its record (null if
    /// it has none), and whether its muted errors is true.
    fn web_html_classic_script_for_running(
        script: *mut c_void,
        settings_object: *mut *mut c_void,
        error_to_rethrow: *mut u64,
        record: *mut *mut c_void,
        muted_errors: *mut bool,
    ) -> bool;

    /// Reports the exception for the global object of the settings object of the HTML::Script, with the script as the
    /// script that the error comes from.
    fn web_html_report_an_exception_for_script(script: *mut c_void, exception: u64);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script
fn run_a_classic_script(
    vm: &Vm,
    script: NonNull<c_void>,
    rethrow_errors: bool,
    lexical_environment_override: Option<Gc<Environment>>,
) -> ThrowCompletionOr<Value> {
    // 1. Let settings be the settings object of script.
    // 2. Check if we can run script with settings. If this returns "do not run", then return NormalCompletion(empty).
    let mut settings = core::ptr::null_mut();
    let mut error_to_rethrow = 0;
    let mut record = core::ptr::null_mut();
    let mut muted_errors = false;
    // SAFETY: The script is live, and the out parameters outlive the call.
    let can_run = unsafe {
        web_html_classic_script_for_running(
            script.as_ptr(),
            &raw mut settings,
            &raw mut error_to_rethrow,
            &raw mut record,
            &raw mut muted_errors,
        )
    };
    if !can_run {
        return Ok(Value::UNDEFINED);
    }
    // SAFETY: LibWeb writes the live settings object of the script, which the script keeps alive.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(settings) };
    // SAFETY: LibWeb writes the error to rethrow of the script, which the script keeps alive.
    let error_to_rethrow = unsafe { Value::from_raw(error_to_rethrow) };

    // FIXME: 3. Record classic script execution start time given script.

    // 4. Prepare to run script given settings.
    prepare_to_run_script(vm, &settings);

    // 5. Let evaluationStatus be null.
    // 6. If script's error to rethrow is not null, then set evaluationStatus to ThrowCompletion(script's error to
    //    rethrow).
    let evaluation_status = if !error_to_rethrow.is_null() {
        log_exception_if_enabled(vm, error_to_rethrow);
        Err(Throw::new(error_to_rethrow))
    }
    // 7. Otherwise, set evaluationStatus to ScriptEvaluation(script's record).
    else {
        let record =
            NonNull::new(record.cast::<Script>()).expect("a classic script without an error to rethrow has a record");
        // SAFETY: LibWeb writes the live record of the script, which the script keeps alive.
        vm.run_script(unsafe { Gc::from_non_null(record) }, lexical_environment_override)

        // FIXME: If ScriptEvaluation does not complete because the user agent has aborted the running script, leave
        //        evaluationStatus as null.
    };

    // 8. If evaluationStatus is an abrupt completion, then:
    if let Err(exception) = evaluation_status {
        // 1. If rethrow errors is true and script's muted errors is false, then:
        if rethrow_errors && !muted_errors {
            // 1. Clean up after running script with settings.
            clean_up_after_running_script(vm, &settings);

            // 2. Rethrow evaluationStatus.[[Value]].
            log_exception_if_enabled(vm, exception.value());
            return Err(exception);
        }

        // 2. If rethrow errors is true and script's muted errors is true, then:
        if rethrow_errors && muted_errors {
            // 1. Clean up after running script with settings.
            clean_up_after_running_script(vm, &settings);

            // 2. Throw a "NetworkError" DOMException.
            let cx = CallContext::new(vm, settings.realm());
            let exception = Exception::Dom("NetworkError", ak::Utf16String::from_utf8("Script error.")).throw(&cx);
            log_exception_if_enabled(vm, exception.value());
            return Err(exception);
        }

        // 3. Otherwise, rethrow errors is false. Perform the following steps:
        // 1. Report an exception given by evaluationStatus.[[Value]] for script's settings object's global object.
        // SAFETY: The script and the exception are live.
        unsafe { web_html_report_an_exception_for_script(script.as_ptr(), exception.value().to_raw()) };

        // 2. Clean up after running script with settings.
        clean_up_after_running_script(vm, &settings);

        // 3. Return evaluationStatus.
        return Err(exception);
    }

    // 9. Clean up after running script with settings.
    clean_up_after_running_script(vm, &settings);

    // 10. If evaluationStatus is a normal completion, then return evaluationStatus.
    evaluation_status

    // FIXME: 11. If we've reached this point, evaluationStatus was left as null because the script was aborted
    //            prematurely during evaluation.
    //            Return ThrowCompletion(a new "QuotaExceededError" DOMException).
}

/// run_a_classic_script(), for C++: runs the HTML::ClassicScript, rethrowing the errors that it throws if
/// `rethrow_errors` is true, with the lexical environment override, an environment or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_a_classic_script(
    vm: &Vm,
    script: NonNull<c_void>,
    rethrow_errors: bool,
    lexical_environment_override: *mut c_void,
) -> JSCompletion {
    let lexical_environment_override =
        NonNull::new(lexical_environment_override.cast::<Environment>()).map(|environment| {
            // SAFETY: C++ passes null or a live environment.
            unsafe { Gc::from_non_null(environment) }
        });
    completion_into_abi(run_a_classic_script(
        vm,
        script,
        rethrow_errors,
        lexical_environment_override,
    ))
}
