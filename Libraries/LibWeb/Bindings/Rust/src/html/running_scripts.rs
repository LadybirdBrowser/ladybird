/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Running classic scripts, https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script, and module
//! scripts, https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script. The scripts themselves stay
//! LibWeb's C++ HTML::ClassicScript and HTML::ModuleScript objects, which C++ hands over to be run here, and whose
//! records and errors scripts.rs keeps.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Environment, Gc, JSONObject, OwnedExecutionContext, ScriptOrModule,
    Throw, ThrowCompletionOr, Trace, Value, Vm, log_exception_if_enabled,
};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{
    WebIdlPromise, create_rejected_promise, create_resolved_promise, react_to_promise, upon_rejection,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::environments::{clean_up_after_running_script, prepare_to_run_script};
use crate::html::exception_reporting::{OmitError, report_an_exception, report_an_exception_for_script};
use crate::html::microtask_queue::{perform_a_microtask_checkpoint, verify_script_is_allowed};
use crate::html::scripts::javascript_state_of;
use crate::webidl::dom_exception::DOMExceptionFields;
use crate::webidl::quota_exceeded_error::{self, QuotaExceededErrorFields};

unsafe extern "C" {
    /// Step 2 of running the HTML::ClassicScript, which answers whether it can run script with its settings object,
    /// bypassing disabled scripting if asked to, and what running the script reads of it: writes its settings object
    /// and whether its muted errors is true.
    fn web_html_classic_script_for_running(
        script: *mut c_void,
        bypass_disabled_scripting: bool,
        settings_object: *mut *mut c_void,
        muted_errors: *mut bool,
    ) -> bool;

    /// Step 2 of running the HTML::ModuleScript, which answers whether it can run script with its settings object,
    /// bypassing disabled scripting if asked to, and writes its settings object.
    fn web_html_module_script_for_running(
        script: *mut c_void,
        bypass_disabled_scripting: bool,
        settings_object: *mut *mut c_void,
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
    // NB: Script of a wrapper world other than the main one bypasses disabled scripting, see can_run_script() in C++.
    let bypass_disabled_scripting = javascript_state_of(script).world_realm().is_some();
    let mut settings = core::ptr::null_mut();
    let mut muted_errors = false;
    // SAFETY: The script is live, and the out parameters outlive the call.
    let can_run = unsafe {
        web_html_classic_script_for_running(
            script.as_ptr(),
            bypass_disabled_scripting,
            &raw mut settings,
            &raw mut muted_errors,
        )
    };
    if !can_run {
        return Ok(Value::UNDEFINED);
    }
    // SAFETY: LibWeb writes the live settings object of the script, which the script keeps alive.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(settings) };
    let state = javascript_state_of(script);
    let error_to_rethrow = state.error_to_rethrow();

    // FIXME: 3. Record classic script execution start time given script.

    verify_script_is_allowed(vm);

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
        let record = state
            .script_record()
            .expect("a classic script without an error to rethrow has a record");
        vm.run_script(record, lexical_environment_override)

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
            let realm = state.world_realm().unwrap_or_else(|| settings.realm());
            let exception = with_call_context(vm, realm, |cx| {
                Exception::Dom("NetworkError", ak::Utf16String::from_utf8("Script error.")).throw(cx)
            });
            log_exception_if_enabled(vm, exception.value());
            return Err(exception);
        }

        // 3. Otherwise, rethrow errors is false. Perform the following steps:
        // 1. Report an exception given by evaluationStatus.[[Value]] for script's settings object's global object.
        // NB: A script of a wrapper world other than the main one reports it for the global object of the realm of
        //     that world, as script of the main world must not see what it threw.
        let global = state
            .world_realm()
            .map_or_else(|| settings.global_object(), |realm| realm.global_object());
        report_an_exception(vm, global, exception.value(), None, OmitError::No, Some(script));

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

/// The JSON of the value, as JSON.stringify() gives it, run with the settings object of the script. A value that has no
/// JSON, such as undefined, or whose serialization throws, is null.
fn json_of_result(vm: &Vm, settings: &CppEnvironmentSettingsObject, value: Value) -> ak::Utf16String {
    prepare_to_run_script(vm, settings);
    let json = JSONObject::stringify_impl(vm, value, Value::UNDEFINED, Value::UNDEFINED);
    clean_up_after_running_script(vm, settings);
    match json {
        Ok(Some(json)) => json,
        _ => ak::Utf16String::from_utf8("null"),
    }
}

/// The message of what a script threw: the message of an Error or a DOMException, or the value itself as a string.
/// NB: Whatever the script threw must not get to run here, so this reads no accessor and stays away from the traps of
///     a proxy, as extract_error_information() does.
fn message_of_thrown_value(vm: &Vm, value: Value) -> ak::Utf16String {
    if !value.is_object() {
        return value.to_utf16_string_without_side_effects();
    }
    let object = value.as_object();
    if let Some(fields) = DOMExceptionFields::of_if_dom_exception(object) {
        return fields.message;
    }
    let has_message = !object.is_proxy_object() && matches!(object.has_own_property(vm, &vm.names.message), Ok(true));
    if has_message {
        return object
            .get_without_side_effects(vm, &vm.names.message)
            .to_utf16_string_without_side_effects();
    }
    value.to_utf16_string_without_side_effects()
}

/// Called once with what a script's result settled to: whether it threw or was rejected, and the JSON of its value or
/// the message of what it threw, as a string that the callee owns.
type OnResultSettled = unsafe extern "C" fn(context: u64, threw: bool, string: usize);

fn report_settled_result(on_settled: OnResultSettled, context: u64, threw: bool, string: ak::Utf16String) {
    // SAFETY: The caller of run_a_classic_script_for_settled_json_result() passes a callback that is safe to call with
    //         its context once.
    unsafe { on_settled(context, threw, string.into_raw()) };
}

/// run_a_classic_script(), for C++: runs the HTML::ClassicScript with rethrow errors set to false, and calls
/// `on_settled` once with the message of what it threw, or else with the JSON of its result if `wants_result` is true,
/// and null if not. A result that is an object settles first as await would settle it, so that the callback hears of a
/// promise once it is fulfilled or rejected, which may be after this returns, or never.
///
/// # Safety
/// `on_settled` must be safe to call once with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_run_a_classic_script_for_settled_json_result(
    script: NonNull<c_void>,
    wants_result: bool,
    context: u64,
    on_settled: OnResultSettled,
) {
    let vm = Vm::of_this_thread();
    let value = match run_a_classic_script(vm, script, false, None) {
        Ok(value) => value,
        Err(exception) => {
            let message = message_of_thrown_value(vm, exception.value());
            return report_settled_result(on_settled, context, true, message);
        }
    };
    if !wants_result {
        return report_settled_result(on_settled, context, false, ak::Utf16String::from_utf8("null"));
    }
    // NB: Serializing the value may run script, such as a toJSON() method, which runs as the script did, with its
    //     settings object. A script that may no longer run has a result of null.
    let mut settings = core::ptr::null_mut();
    let mut muted_errors = false;
    let state = javascript_state_of(script);
    let bypass_disabled_scripting = state.world_realm().is_some();
    // SAFETY: The script is live, and the out parameters outlive the call.
    let can_run = unsafe {
        web_html_classic_script_for_running(
            script.as_ptr(),
            bypass_disabled_scripting,
            &raw mut settings,
            &raw mut muted_errors,
        )
    };
    if !can_run {
        return report_settled_result(on_settled, context, false, ak::Utf16String::from_utf8("null"));
    }
    // SAFETY: LibWeb writes the live settings object of the script, which the script keeps alive.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(settings) };
    if !value.is_object() {
        let json = json_of_result(vm, &settings, value);
        return report_settled_result(on_settled, context, false, json);
    }

    fn on_fulfilled(_: &BrandedCallContext<'_>, captures: (u64, usize), value: Value) -> WebIdlResult<Value> {
        let vm = Vm::of_this_thread();
        // NB: The reaction runs as a promise job of the realm of the script, which prepared its settings object.
        let json = match JSONObject::stringify_impl(vm, value, Value::UNDEFINED, Value::UNDEFINED) {
            Ok(Some(json)) => json,
            _ => ak::Utf16String::from_utf8("null"),
        };
        report_settled_result(callback_of(captures.1), captures.0, false, json);
        Ok(Value::UNDEFINED)
    }
    fn on_rejected(_: &BrandedCallContext<'_>, captures: (u64, usize), reason: Value) -> WebIdlResult<Value> {
        let message = message_of_thrown_value(Vm::of_this_thread(), reason);
        report_settled_result(callback_of(captures.1), captures.0, true, message);
        Ok(Value::UNDEFINED)
    }
    fn callback_of(address: usize) -> OnResultSettled {
        // SAFETY: The address is that of the callback that run_a_classic_script_for_settled_json_result() was given.
        unsafe { core::mem::transmute::<usize, OnResultSettled>(address) }
    }

    let realm = state.realm(&settings);
    with_temporary_execution_context_and_callbacks(realm, || {
        let promise = create_resolved_promise(vm, realm, value);
        react_to_promise(
            vm,
            promise,
            (context, on_settled as usize),
            Some(on_fulfilled),
            Some(on_rejected),
        );
    });
    // NB: A promise that settled already gets its reaction in the next microtask checkpoint, which comes now rather
    //     than after some later task.
    if vm.running_execution_context().is_none() {
        perform_a_microtask_checkpoint(vm);
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script
pub(crate) fn run_a_module_script(vm: &Vm, script: NonNull<c_void>, prevent_error_reporting: bool) -> WebIdlPromise {
    // 1. Let settings be the settings object of script.
    // 2. Check if we can run script with settings. If this returns "do not run", then return a promise resolved with
    //    undefined.
    // NB: Script of a wrapper world other than the main one bypasses disabled scripting, see can_run_script() in C++.
    let state = javascript_state_of(script);
    let bypass_disabled_scripting = state.world_realm().is_some();
    let mut settings = core::ptr::null_mut();
    // SAFETY: The script is live, and the out parameter outlives the call.
    let can_run =
        unsafe { web_html_module_script_for_running(script.as_ptr(), bypass_disabled_scripting, &raw mut settings) };
    // SAFETY: LibWeb writes the live settings object of the script, which the script keeps alive.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(settings) };
    let realm = state.realm(&settings);
    if !can_run {
        return create_resolved_promise(vm, realm, Value::UNDEFINED);
    }
    let error_to_rethrow = state.error_to_rethrow();

    // FIXME: 3. Record module script execution start time given script.

    verify_script_is_allowed(vm);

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
        let record = state
            .module_record()
            .expect("a module script without an error to rethrow has a record");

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
    cx: &BrandedCallContext<'_>,
    script: Gc<EmbedderCell<ScriptToReportFor>>,
    reason: Value,
) -> WebIdlResult<Value> {
    let script = NonNull::new(script.0.as_ptr()).expect("the script is live");
    report_an_exception_for_script(cx.vm(), script, reason);
    Ok(Value::UNDEFINED)
}

/// run_a_module_script(), for C++: runs the HTML::ModuleScript, reporting the exception that its evaluation promise is
/// rejected with unless `prevent_error_reporting` is true, and returns the evaluation promise.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_a_module_script(script: NonNull<c_void>, prevent_error_reporting: bool) -> *mut c_void {
    let vm = Vm::of_this_thread();
    run_a_module_script(vm, script, prevent_error_reporting).as_ptr().cast()
}
