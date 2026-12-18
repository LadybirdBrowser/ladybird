/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Execute Script and Execute Async Script of WebDriver, https://w3c.github.io/webdriver/#executing-script

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Span, Utf16String};
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    EcmascriptFunctionObject, EmbedderCell, EmbedderClass, EmbedderValue, FunctionKind, Gc, MarkedVec, Realm, Root,
    ThrowCompletionOr, Trace, Value, Vm, call, compile_dynamic_function,
};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{
    WebIdlPromise, create_promise, create_rejected_promise, create_resolved_promise, deferred_invoke, promise_object,
    react_to_promise, reject_promise, resolve_promise,
};
use crate::bindings::world::BrandedCallContext;
use crate::html::environments::{
    clean_up_after_running_a_callback, clean_up_after_running_script, prepare_to_run_a_callback, prepare_to_run_script,
};
use crate::infra::json::utf16_string_of_utf8;
use crate::webdriver::json::{
    ErrorSlot, JsonBuilder, JsonCloneSteps, ScriptArguments, Session, json_clone_steps, script_arguments_from_raw,
};

unsafe extern "C" {
    /// The environment settings object for the associated window of the active document of the browsing context.
    fn web_webdriver_active_window_settings(browsing_context: *mut c_void) -> *mut c_void;

    /// Completes the execution of a script whose promise settled, unless the timer of the execution timed out: stops
    /// the timer, and runs the completion steps with the result of the JSON clone steps, which LibWeb runs given the
    /// context, as the data of an error if the promise was rejected.
    fn web_webdriver_complete_script(
        timer: *mut c_void,
        on_complete: *mut c_void,
        rejected: bool,
        context: *mut c_void,
        steps: JsonCloneSteps,
    );
}

/// The state of an execution of a script, which the steps that run in parallel and the reactions to its promise share.
#[derive(Trace)]
struct ScriptExecution {
    browsing_context: CppCell,
    realm: Gc<Realm>,
    #[gc(untraced)]
    body: Utf16String,
    arguments: Gc<EmbedderCell<ScriptArguments>>,
    #[gc(untraced)]
    asynchronous: bool,
    timer: CppCell,
    on_complete: CppCell,
    promise: WebIdlPromise,
}

static SCRIPT_EXECUTION_CLASS: EmbedderClass<ScriptExecution> = EmbedderClass::new("WebDriverScriptExecution");

impl EmbedderValue for ScriptExecution {
    const CLASS: &'static EmbedderClass<Self> = &SCRIPT_EXECUTION_CLASS;
}

/// https://w3c.github.io/webdriver/#dfn-execute-a-function-body
fn execute_a_function_body(
    vm: &Vm,
    browsing_context: &CppCell,
    body: &Utf16String,
    parameters: &[Value],
) -> ThrowCompletionOr<Value> {
    // 1. Let window be the associated window of the current browsing context’s active document.
    // 2. Let environment settings be the environment settings object for window.
    // SAFETY: The browsing context is live, and LibWeb returns the live settings object.
    let environment_settings = unsafe {
        CppEnvironmentSettingsObject::from_raw(web_webdriver_active_window_settings(browsing_context.as_ptr()))
    };

    // 3. Let global scope be environment settings realm’s global environment.
    let realm = environment_settings.realm();
    let global_scope = realm.global_environment();

    // FIXME: This does not handle scripts which contain `await` statements. It is not as as simple as declaring this
    //        function async, unfortunately. See: https://github.com/w3c/webdriver/issues/1436
    let body = body.to_utf16();
    let mut source_text = Vec::with_capacity(body.len() + 40);
    source_text.extend("(function() {\n            ".encode_utf16());
    source_text.extend_from_slice(&body);
    source_text.extend("\n        })".encode_utf16());
    let source_text = Utf16String::from_utf16(&source_text);

    let compiled_function = compile_dynamic_function(vm, &source_text, &[], &body, FunctionKind::Normal);

    // 4. If body is not parsable as a FunctionBody or if parsing detects an early error, return Completion { [[Type]]:
    //    normal, [[Value]]: null, [[Target]]: empty }.
    let Ok(function_data) = compiled_function else {
        return Ok(Value::NULL);
    };

    // 6. Prepare to run script with environment settings.
    prepare_to_run_script(vm, &environment_settings);

    // 7. Prepare to run a callback with environment settings.
    prepare_to_run_a_callback(vm, &environment_settings);

    // 8. Let function be the result of calling FunctionCreate.
    let function = EcmascriptFunctionObject::create_from_function_data(
        vm,
        realm,
        function_data,
        Some(global_scope.upcast()),
        None,
    );
    function.set_script_or_module(vm.get_active_script_or_module());

    // 9. Let completion be Function.[[Call]](window, parameters) with function as the this value.
    // NOTE: This is not entirely clear, but I don't think they mean actually passing `function` as
    // the this value argument, but using it as the object [[Call]] is executed on.
    let completion = call(
        vm,
        Value::from_object(function),
        Value::from_object(environment_settings.global_object()),
        parameters,
    );

    // 10. Clean up after running a callback with environment settings.
    clean_up_after_running_a_callback(vm, &environment_settings);

    // 11. Clean up after running a script with environment settings.
    clean_up_after_running_script(vm, &environment_settings);

    // 12. Return completion.
    completion
}

/// Resolves or rejects the promise of the execution with the value, as the reactions to the promise of the script do.
fn settle_promise_of_execution(
    cx: &BrandedCallContext<'_>,
    execution: Gc<EmbedderCell<ScriptExecution>>,
    value: Value,
    reject: bool,
) {
    with_temporary_execution_context_and_callbacks(execution.realm, || {
        if reject {
            reject_promise(cx.vm(), execution.promise, value);
        } else {
            resolve_promise(cx.vm(), execution.promise, value);
        }
    });
}

/// Step 8 of Execute Script and of Execute Async Script, which run in parallel,
/// https://w3c.github.io/webdriver/#execute-script and https://w3c.github.io/webdriver/#execute-async-script
fn run_script_in_parallel(vm: &Vm, execution: Gc<EmbedderCell<ScriptExecution>>) {
    let realm = execution.realm;
    with_temporary_execution_context_and_callbacks(realm, || {
        if !execution.asynchronous {
            // 1. Let scriptPromise be the result of promise-calling execute a function body, with arguments body and
            //    arguments.
            // https://w3ctag.github.io/promises-guide/#should-promise-call
            // If the developer supplies you with a function that you expect to return a promise, you should also allow
            // it to return a thenable or non-promise value, or even throw an exception, and treat all these cases as
            // if they had returned an analogous promise. This should be done by converting the returned value to a
            // promise, as if by using Promise.resolve(), and catching thrown exceptions and converting those into a
            // promise as if by using Promise.reject(). We call this "promise-calling" the function.
            let script_promise = match execute_a_function_body(
                vm,
                &execution.browsing_context,
                &execution.body,
                &execution.arguments.values,
            ) {
                Ok(value) => create_resolved_promise(vm, realm, value),
                Err(throw) => create_rejected_promise(vm, realm, throw.value()),
            };

            // 2. Upon fulfillment of scriptPromise with value v, resolve promise with value v.
            // 3. Upon rejection of scriptPromise with value r, reject promise with value r.
            react_to_promise(
                vm,
                script_promise,
                execution,
                Some(|cx, execution, value| {
                    settle_promise_of_execution(cx, execution, value, false);
                    Ok(Value::UNDEFINED)
                }),
                Some(|cx, execution, reason| {
                    settle_promise_of_execution(cx, execution, reason, true);
                    Ok(Value::UNDEFINED)
                }),
            );
            return;
        }

        // 1. Let resolvingFunctions be CreateResolvingFunctions(promise).
        let resolving_functions = promise_object(execution.promise).create_resolving_functions(vm);

        // 2. Append resolvingFunctions.[[Resolve]] to arguments.
        let arguments = MarkedVec::with_capacity(vm, execution.arguments.values.len() + 1);
        arguments.extend_from_slice(&execution.arguments.values);
        arguments.push(Value::from_object(resolving_functions.resolve));

        // 3. Let scriptResult be the result of calling execute a function body, with arguments body and arguments.
        let script_result =
            execute_a_function_body(vm, &execution.browsing_context, &execution.body, &arguments.values());

        // 4. If scriptResult.[[Type]] is not normal, then reject promise with value scriptResult.[[Value]], and abort
        //    these steps.
        // NOTE: Prior revisions of this specification did not recognize the return value of the provided script.
        //       In order to preserve legacy behavior, the return value only influences the command if it is a
        //       "thenable"  object or if determining this produces an exception.
        let script_result = match script_result {
            Ok(value) => value,
            Err(throw) => {
                reject_promise(vm, execution.promise, throw.value());
                return;
            }
        };

        // 5. If Type(scriptResult.[[Value]]) is not Object, then abort these steps.
        if !script_result.is_object() {
            return;
        }

        // 6. Let then be Get(scriptResult.[[Value]], "then").
        let then = script_result.as_object().get(vm, &NAMES.then);

        // 7. If then.[[Type]] is not normal, then reject promise with value then.[[Value]], and abort these steps.
        let then = match then {
            Ok(then) => then,
            Err(throw) => {
                reject_promise(vm, execution.promise, throw.value());
                return;
            }
        };

        // 8. If IsCallable(then.[[Type]]) is false, then abort these steps.
        if !then.is_function() {
            return;
        }

        // 9. Let scriptPromise be PromiseResolve(Promise, scriptResult.[[Value]]).
        let script_promise = create_resolved_promise(vm, realm, script_result);

        // 10. Upon fulfillment of scriptPromise with value v, resolve promise with value v.
        // 11. Upon rejection of scriptPromise with value r, reject promise with value r.
        react_to_promise(
            vm,
            script_promise,
            execution,
            Some(|cx, execution, value| {
                settle_promise_of_execution(cx, execution, value, false);
                Ok(Value::UNDEFINED)
            }),
            Some(|cx, execution, reason| {
                settle_promise_of_execution(cx, execution, reason, true);
                Ok(Value::UNDEFINED)
            }),
        );
    });
}

/// Completes the execution with the value of its promise, which was fulfilled with it, or rejected where `rejected`.
fn complete_execution(
    cx: &BrandedCallContext<'_>,
    execution: Gc<EmbedderCell<ScriptExecution>>,
    value: Value,
    rejected: bool,
) {
    let vm = cx.vm();
    let value = Root::new(vm, value);
    let browsing_context = execution.browsing_context.as_ptr();
    let mut steps = |builder: &JsonBuilder, error: &ErrorSlot| {
        // SAFETY: The execution keeps the browsing context alive.
        let mut session = unsafe { Session::new(vm, browsing_context, error) };
        session.json_clone(builder, value.value()).is_ok()
    };
    let (context, steps) = json_clone_steps(&mut steps);
    // SAFETY: The execution keeps the timer and the completion steps alive, and the context outlives the call.
    unsafe {
        web_webdriver_complete_script(
            execution.timer.as_ptr(),
            execution.on_complete.as_ptr(),
            rejected,
            context,
            steps,
        );
    }
}

/// Steps 7 to 9 of Execute Script, or of Execute Async Script where `asynchronous`, given the body and the arguments of
/// the script, the timer, and the steps that complete the execution, which run once the promise of step 7 settles,
/// https://w3c.github.io/webdriver/#execute-script and https://w3c.github.io/webdriver/#execute-async-script
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_execute_script(
    browsing_context: &LentCppCell<cpp_class::Cell>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    body: Span<'_, u8>,
    arguments: &LentCppCell<cpp_class::Cell>,
    asynchronous: bool,
    timer: &LentCppCell<cpp_class::Cell>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = browsing_context.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: C++ passes the arguments that web_webdriver_json_deserialize_script_arguments() returned.
    let arguments = unsafe { script_arguments_from_raw(NonNull::from(arguments).as_ptr().cast()) };

    // AD-HOC: An execution context is required for Promise creation hooks.
    with_temporary_execution_context_and_callbacks(realm, || {
        // 7. Let promise be a new Promise.
        let promise = create_promise(vm, realm);
        let execution = SCRIPT_EXECUTION_CLASS.allocate(vm, |_| ScriptExecution {
            browsing_context: CppCell::from_lent(browsing_context),
            realm,
            body: utf16_string_of_utf8(body),
            arguments,
            asynchronous,
            timer: CppCell::from_lent(timer),
            on_complete: CppCell::from_lent(on_complete),
            promise,
        });

        // 8. Run the following substeps in parallel:
        deferred_invoke(vm, execution, run_script_in_parallel);

        // 9. Wait until promise is resolved, or timer's timeout fired flag is set, whichever occurs first.
        react_to_promise(
            vm,
            promise,
            execution,
            Some(|cx, execution, value| {
                complete_execution(cx, execution, value, false);
                Ok(Value::UNDEFINED)
            }),
            Some(|cx, execution, reason| {
                complete_execution(cx, execution, reason, true);
                Ok(Value::UNDEFINED)
            }),
        );
    });
}
