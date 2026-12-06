/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Running classic scripts, https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script, and module
//! scripts, https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script. The scripts themselves stay
//! LibWeb's C++ HTML::ClassicScript and HTML::ModuleScript objects, which C++ creates and hands over to be run here.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Environment, Gc, JSCompletion, Module, OwnedExecutionContext, Script,
    ScriptOrModule, Throw, ThrowCompletionOr, Trace, Value, Vm, completion_into_abi, log_exception_if_enabled,
};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{WebIdlPromise, create_rejected_promise, create_resolved_promise, upon_rejection};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};
use crate::html::exception_reporting::{OmitError, report_an_exception, report_an_exception_for_script};
use crate::webidl::dom_exception::DOMExceptionFields;
use crate::webidl::quota_exceeded_error::{self, QuotaExceededErrorFields};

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

    /// Step 2 of running the HTML::ModuleScript, which answers whether it can run script with its settings object,
    /// and what running the script reads of it: writes its settings object, its error to rethrow, and its record (null
    /// if it has none).
    fn web_html_module_script_for_running(
        script: *mut c_void,
        settings_object: *mut *mut c_void,
        error_to_rethrow: *mut u64,
        record: *mut *mut c_void,
    ) -> bool;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script
pub(crate) fn run_a_classic_script(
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
        report_an_exception(
            vm,
            settings.global_object(),
            exception.value(),
            None,
            OmitError::No,
            Some(script),
        );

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

/// run_a_classic_script(), for C++: runs the HTML::ClassicScript with rethrow errors set to false, and returns whether
/// its evaluation status is a normal completion.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_a_classic_script(script: NonNull<c_void>) -> bool {
    let vm = Vm::of_this_thread();
    run_a_classic_script(vm, script, false, None).is_ok()
}

/// run_a_classic_script(), for C++: runs the HTML::ClassicScript with rethrow errors set to false. Returns true,
/// writing the string as a string that the caller owns, if its evaluation status is a normal completion whose value is
/// a String.
///
/// # Safety
/// The result must be valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_run_a_classic_script_for_string_result(
    script: NonNull<c_void>,
    result: *mut usize,
) -> bool {
    let vm = Vm::of_this_thread();
    let Ok(value) = run_a_classic_script(vm, script, false, None) else {
        return false;
    };
    if !value.is_string() {
        return false;
    }
    // SAFETY: The caller passes a pointer that is valid for a write.
    unsafe { result.write(value.as_string().utf16_string().into_raw()) };
    true
}

/// run_a_classic_script(), for C++: runs the HTML::ClassicScript with rethrow errors set to false, with the lexical
/// environment override, a live environment.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_a_classic_script_with_lexical_environment_override(
    script: NonNull<c_void>,
    lexical_environment_override: NonNull<c_void>,
) -> JSCompletion {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ passes a live environment.
    let lexical_environment_override = unsafe { Gc::from_non_null(lexical_environment_override.cast::<Environment>()) };
    completion_into_abi(run_a_classic_script(
        vm,
        script,
        false,
        Some(lexical_environment_override),
    ))
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script
fn run_a_module_script(vm: &Vm, script: NonNull<c_void>, prevent_error_reporting: bool) -> WebIdlPromise {
    // 1. Let settings be the settings object of script.
    // 2. Check if we can run script with settings. If this returns "do not run", then return a promise resolved with
    //    undefined.
    let mut settings = core::ptr::null_mut();
    let mut error_to_rethrow = 0;
    let mut record = core::ptr::null_mut();
    // SAFETY: The script is live, and the out parameters outlive the call.
    let can_run = unsafe {
        web_html_module_script_for_running(
            script.as_ptr(),
            &raw mut settings,
            &raw mut error_to_rethrow,
            &raw mut record,
        )
    };
    // SAFETY: LibWeb writes the live settings object of the script, which the script keeps alive.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(settings) };
    let realm = settings.realm();
    if !can_run {
        return create_resolved_promise(vm, realm, Value::UNDEFINED);
    }
    // SAFETY: LibWeb writes the error to rethrow of the script, which the script keeps alive.
    let error_to_rethrow = unsafe { Value::from_raw(error_to_rethrow) };

    // FIXME: 3. Record module script execution start time given script.

    // 4. Prepare to run script given settings.
    prepare_to_run_script(vm, &settings);

    // 5. Let evaluationPromise be null.
    // 6. If script's error to rethrow is not null, then set evaluationPromise to a promise rejected with script's error
    //    to rethrow.
    let evaluation_promise = if !error_to_rethrow.is_null() {
        create_rejected_promise(vm, realm, error_to_rethrow)
    }
    // 7. Otherwise:
    else {
        // 1. Let record be script's record.
        let record =
            NonNull::new(record.cast::<Module>()).expect("a module script without an error to rethrow has a record");
        // SAFETY: LibWeb writes the live record of the script, which the script keeps alive.
        let record = unsafe { Gc::from_non_null(record) };

        // AD-HOC: To ensure that LibJS can find the module on the stack, we push a new execution context.
        let module_execution_context = OwnedExecutionContext::create(0, 0, 0);
        module_execution_context.set_realm(Some(realm));
        module_execution_context.set_script_or_module(ScriptOrModule::Module(record));
        vm.push_execution_context(module_execution_context.as_non_null());

        // 2. Set evaluationPromise to record.Evaluate().
        // NOTE: This step will recursively evaluate all of the module's dependencies.
        //       If Evaluate fails to complete as a result of the user agent aborting the running script, then set
        //       evaluationPromise to a promise rejected with a new "QuotaExceededError" DOMException.
        let evaluation_promise = match record.evaluate(vm) {
            Ok(promise) => promise,
            Err(_) => {
                let error = quota_exceeded_error::create(
                    realm,
                    &QuotaExceededErrorFields {
                        dom_exception: DOMExceptionFields {
                            name: ak::Utf16String::from_utf8("QuotaExceededError"),
                            message: ak::Utf16String::from_utf8("Failed to evaluate module script"),
                        },
                        quota: None,
                        requested: None,
                    },
                );
                create_rejected_promise(vm, realm, Value::from_object(error))
            }
        };

        // AD-HOC: Pop the execution context mentioned above.
        assert_eq!(
            vm.running_execution_context(),
            Some(module_execution_context.as_non_null()),
            "the execution context of the module is running"
        );
        vm.pop_execution_context();

        evaluation_promise
    };

    // 8. If preventErrorReporting is false, then upon rejection of evaluationPromise with reason, report the exception
    //    given by reason for script.
    if !prevent_error_reporting {
        // SAFETY: The script is live.
        let script = SCRIPT_TO_REPORT_FOR_CLASS
            .allocate(vm, |_| ScriptToReportFor(unsafe { CppCell::from_raw(script.as_ptr()) }));
        with_temporary_execution_context_and_callbacks(realm, || {
            upon_rejection(vm, evaluation_promise, script, report_rejection_for_script);
        });
    }

    // 9. Clean up after running script with settings.
    clean_up_after_running_script(vm, &settings);

    // 10. Return evaluationPromise.
    evaluation_promise
}

/// The script whose evaluation promise reports the exception that it is rejected with.
#[derive(Trace)]
struct ScriptToReportFor(CppCell);

static SCRIPT_TO_REPORT_FOR_CLASS: EmbedderClass<ScriptToReportFor> = EmbedderClass::new("HTMLScriptToReportFor");

impl EmbedderValue for ScriptToReportFor {
    const CLASS: &'static EmbedderClass<Self> = &SCRIPT_TO_REPORT_FOR_CLASS;
}

/// Step 8 of run a module script, upon rejection of the evaluation promise with reason: reports the exception given by
/// reason for script.
fn report_rejection_for_script(
    cx: &CallContext,
    script: Gc<EmbedderCell<ScriptToReportFor>>,
    reason: Value,
) -> WebIdlResult<Value> {
    let script = NonNull::new(script.0.as_ptr()).expect("the script is live");
    report_an_exception_for_script(cx.vm(), script, reason);
    Ok(Value::UNDEFINED)
}

/// run_a_module_script(), for C++: runs the HTML::ModuleScript, reporting the exception that its evaluation promise is
/// rejected with unless `prevent_error_reporting` is true.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_a_module_script(script: NonNull<c_void>, prevent_error_reporting: bool) {
    let vm = Vm::of_this_thread();
    run_a_module_script(vm, script, prevent_error_reporting);
}
