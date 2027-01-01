/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Execute Script and Execute Async Script of WebDriver, https://w3c.github.io/webdriver/#executing-script

use std::rc::Rc;

use ak::{Span, Utf16String};
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    EcmascriptFunctionObject, EmbedderCell, EmbedderClass, EmbedderValue, FunctionKind, Gc, GcRefCell, MarkedVec,
    Realm, Root, ThrowCompletionOr, Trace, Value, Vm, call, compile_dynamic_function,
};

use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{
    WaitingSteps, WebIdlPromise, create_promise, create_rejected_promise, create_resolved_promise, deferred_invoke,
    promise_object, react_to_promise, reject_promise, resolve_promise,
};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::CppDocument;
use crate::html::environments::{
    clean_up_after_running_a_callback, clean_up_after_running_script, prepare_to_run_a_callback, prepare_to_run_script,
};
use crate::html::navigable::CppBrowsingContext;
use crate::infra::json::utf16_string_of_utf8;
use crate::page::state::PageStateRef;
use crate::platform::timer::CppTimer;
use crate::webdriver::commands::Command;
use crate::webdriver::json::{
    ErrorCode, Json, ScriptArguments, Session, WebDriverError, json_deserialize_script_arguments,
};
use crate::webdriver::properties::{get_property, object_of};

/// The state of an execution of a script, which the steps that run in parallel and the reactions to its promise share.
#[derive(Trace)]
pub(crate) struct ScriptExecution {
    realm: Gc<Realm>,
    #[gc(untraced = "it holds no GC cells")]
    script: Rc<Script>,
    arguments: Gc<EmbedderCell<ScriptArguments>>,
    timer: GcRefCell<Option<CppTimer>>,
    command: Command,
    promise: WebIdlPromise,
}

pub(crate) type ScriptExecutionRef = Gc<EmbedderCell<ScriptExecution>>;

static SCRIPT_EXECUTION_CLASS: EmbedderClass<ScriptExecution> = EmbedderClass::new("WebDriverScriptExecution");

impl EmbedderValue for ScriptExecution {
    const CLASS: &'static EmbedderClass<Self> = &SCRIPT_EXECUTION_CLASS;
}

/// https://w3c.github.io/webdriver/#dfn-execute-a-function-body
fn execute_a_function_body(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    body: &Utf16String,
    parameters: &[Value],
) -> ThrowCompletionOr<Value> {
    // 1. Let window be the associated window of the current browsing context’s active document.
    // 2. Let environment settings be the environment settings object for window.
    let environment_settings = browsing_context
        .active_document()
        .expect("the current browsing context has an active document")
        .relevant_settings_object();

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

/// Ends the wait for the execution, and answers false if it ended before.
fn stop_waiting_for_execution(vm: &Vm, execution: ScriptExecutionRef) -> bool {
    let mut running_script = execution.command.page.webdriver_input.running_script.borrow_mut(vm);
    if *running_script != Some(execution) {
        return false;
    }
    *running_script = None;
    if let Some(timer) = &*execution.timer.borrow() {
        timer.stop();
    }
    true
}

/// Resolves or rejects the promise of the execution with the value, as the reactions to the promise of the script do.
fn settle_promise_of_execution(cx: &BrandedCallContext<'_>, execution: ScriptExecutionRef, value: Value, reject: bool) {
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
fn run_script_in_parallel(vm: &Vm, execution: ScriptExecutionRef) {
    let realm = execution.realm;
    with_temporary_execution_context_and_callbacks(realm, || {
        if !execution.script.asynchronous {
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
                &execution.command.browsing_context,
                &execution.script.body,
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
        let script_result = execute_a_function_body(
            vm,
            &execution.command.browsing_context,
            &execution.script.body,
            &arguments.values(),
        );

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
fn complete_execution(cx: &BrandedCallContext<'_>, execution: ScriptExecutionRef, value: Value, rejected: bool) {
    let vm = cx.vm();
    if !stop_waiting_for_execution(vm, execution) {
        return;
    }
    let value = Root::new(vm, value);
    execution.command.complete_with(|builder| {
        // 11. If promise is fulfilled with value v, let result be JSON clone with session and v, and return success
        //     with data result.
        // 12. If promise is rejected with reason r, let result be JSON clone with session and r, and return error with
        //     error code javascript error and data result.
        // NB: LibWeb adds what the builder holds to the error.
        Session::new(vm, execution.command.browsing_context.clone()).json_clone(builder, value.value())?;
        if rejected {
            return Err(WebDriverError::new(
                ErrorCode::JavascriptError,
                "Script returned an error",
            ));
        }
        Ok(())
    });
}

/// A command that executes a script.
pub(super) struct Script {
    pub(super) body: Utf16String,
    pub(super) asynchronous: bool,
    pub(super) timeout: Option<u64>,
}

/// Steps 4 to 12 of Execute Script and of Execute Async Script, https://w3c.github.io/webdriver/#execute-script and
/// https://w3c.github.io/webdriver/#execute-async-script
pub(super) fn execute_script(
    vm: &Vm,
    command: Command,
    document: &CppDocument,
    script: Rc<Script>,
    arguments: Gc<EmbedderCell<ScriptArguments>>,
) {
    let realm = document.relevant_settings_object().realm();

    // AD-HOC: An execution context is required for Promise creation hooks.
    with_temporary_execution_context_and_callbacks(realm, || {
        // 7. Let promise be a new Promise.
        let promise = create_promise(vm, realm);
        let page = command.page;
        let execution = SCRIPT_EXECUTION_CLASS.allocate(vm, |_| ScriptExecution {
            realm,
            script: Rc::clone(&script),
            arguments,
            timer: GcRefCell::new(None),
            command,
            promise,
        });
        *page.webdriver_input.running_script.borrow_mut(vm) = Some(execution);

        // 4. Let timeout be session's session timeouts' script timeout.
        // 5. Let timer be a new timer.
        // 6. If timeout is not null:
        if let Some(timeout) = script.timeout {
            // 1. Start the timer with timer and timeout.
            let timer = CppTimer::create_single_shot(vm, timeout, ScriptTimeout { execution });
            *execution.timer.borrow_mut(vm) = Some(timer);
        }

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

/// Completes the script that the page runs for a command, as a dialog opened.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_page_did_open_dialog(page: PageStateRef) {
    // https://w3c.github.io/webdriver/#dfn-execute-a-function-body
    // If at any point during the algorithm a user prompt appears, immediately return Completion { [[Type]]: normal,
    // [[Value]]: null, [[Target]]: empty }, but continue to run the other steps of this algorithm in parallel.
    let vm = Vm::of_this_thread();
    let running_script = *page.webdriver_input.running_script.borrow();
    if let Some(execution) = running_script.filter(|execution| stop_waiting_for_execution(vm, *execution)) {
        execution.command.complete(Ok(Json::Null));
    }
}

/// https://w3c.github.io/webdriver/#dfn-extract-the-script-arguments-from-a-request
pub(super) fn extract_the_script_arguments_from_a_request(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    parameters: &Json,
) -> Result<(Utf16String, Gc<EmbedderCell<ScriptArguments>>), WebDriverError> {
    let parameters = object_of(parameters)?;

    // 1. Let script be the result of getting a property named script from the parameters.
    // 2. If script is not a String, return error with error code invalid argument.
    let script = get_property::<&[u8]>(parameters, "script")?;

    // 3. Let args be the result of getting a property named args from the parameters.
    // 4. If args is not an Array return error with error code invalid argument.
    let args = get_property::<&[Json]>(parameters, "args")?;

    // 5. Let arguments be the result of calling the JSON deserialize algorithm with arguments args.
    let arguments = json_deserialize_script_arguments(vm, browsing_context, args)?;

    // 6. Return success with data script and arguments.
    Ok((utf16_string_of_utf8(Span::new(script)), arguments))
}

/// Return a script timeout error when the timer fires.
#[derive(Clone, Trace)]
struct ScriptTimeout {
    execution: ScriptExecutionRef,
}

impl WaitingSteps for ScriptTimeout {
    fn run(self, vm: &Vm) {
        let Self { execution } = self;
        // 10. If promise is still pending and timer's timeout fired flag is set, return error with error code
        //     script timeout.
        if stop_waiting_for_execution(vm, execution) {
            let error = WebDriverError::new(ErrorCode::ScriptTimeoutError, "Script timed out");
            execution.command.complete(Err(error));
        }
    }
}
