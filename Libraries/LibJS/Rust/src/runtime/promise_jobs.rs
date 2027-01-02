/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::heap_function::{HeapFunction, create_heap_function};
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ScriptOrModule;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call_function_object, get_function_realm};
use crate::runtime::async_function_driver_wrapper::AsyncFunctionDriverWrapper;
use crate::runtime::async_generator::AsyncGenerator;
use crate::runtime::completion::{Completion, CompletionType, ThrowCompletionOr};
use crate::runtime::error::InternalError;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::job_callback::JobCallback;
use crate::runtime::promise::{FastPathCaller, Promise, PromiseState, as_promise, is_plain_promise};
use crate::runtime::promise_combinator::PromiseCombinator;
use crate::runtime::promise_prototype::PromisePrototype;
use crate::runtime::promise_reaction::{PromiseReactionType, ReactionCapability};
use crate::runtime::realm::Realm;

/// A Job that HostEnqueuePromiseJob enqueues, https://tc39.es/ecma262/#sec-jobs
#[derive(Clone, Copy, Trace)]
pub enum PromiseJob {
    Reaction {
        capability: Option<ReactionCapability>,
        handler: Option<Gc<JobCallback>>,
        reaction_type: PromiseReactionType,
        argument: Value,
    },
    Combinator {
        state: Gc<PromiseCombinator>,
        index: u32,
        reaction_type: PromiseReactionType,
        argument: Value,
    },
    Fulfill {
        promise: Gc<Promise>,
        value: Value,
    },
    ResolveThenable {
        promise_to_resolve: Gc<Promise>,
        thenable: Value,
        then: Gc<JobCallback>,
    },
    ResumeAsyncFunction {
        driver: Gc<AsyncFunctionDriverWrapper>,
        value: Value,
        fulfilled: bool,
    },
    ResumeAsyncGenerator {
        generator: Gc<AsyncGenerator>,
        value: Value,
        fulfilled: bool,
    },
    Function(Gc<HeapFunction>),
}

const _: () = assert!(size_of::<PromiseJob>() == 32);

impl PromiseJob {
    pub fn run(self, vm: &Vm) -> ThrowCompletionOr<Value> {
        match self {
            PromiseJob::Reaction {
                capability,
                handler,
                reaction_type,
                argument,
            } => run_reaction_job(vm, capability, handler, reaction_type, argument),
            PromiseJob::Combinator {
                state,
                index,
                reaction_type,
                argument,
            } => state.run_job(vm, index, reaction_type, argument),
            // a. Return ? PerformPromiseResolveThenable(promiseToResolve, thenable, then).
            PromiseJob::Fulfill { promise, value } => {
                promise.fulfill(vm, value);
                Ok(Value::UNDEFINED)
            }
            PromiseJob::ResolveThenable {
                promise_to_resolve,
                thenable,
                then,
            } => perform_promise_resolve_thenable(vm, promise_to_resolve, thenable, ThenAction::JobCallback(then)),
            PromiseJob::ResumeAsyncFunction {
                driver,
                value,
                fulfilled,
            } => AsyncFunctionDriverWrapper::resume(driver, vm, value, fulfilled),
            PromiseJob::ResumeAsyncGenerator {
                generator,
                value,
                fulfilled,
            } => {
                let realm = generator
                    .realm_of_context()
                    .expect("an async generator awaits in a realm");
                run_as_function_of_realm(vm, realm, || generator.resume_after_await(vm, value, fulfilled))
            }
            PromiseJob::Function(function) => HeapFunction::call(function, vm),
        }
    }

    /// The job as a function, for an embedder that keeps its jobs as functions.
    pub fn into_heap_function(self, vm: &Vm) -> Gc<HeapFunction> {
        match self {
            PromiseJob::Function(function) => function,
            job => create_heap_function(vm, job, |vm, job: &PromiseJob| job.run(vm)),
        }
    }
}

/// The Record { [[Job]], [[Realm]] } of the abstract operations that create promise jobs.
pub struct PromiseJobAndRealm {
    pub job: PromiseJob,
    pub realm: Option<Gc<Realm>>,
}

// 27.2.2.1 NewPromiseReactionJob ( reaction, argument ), https://tc39.es/ecma262/#sec-newpromisereactionjob
fn run_reaction_job(
    vm: &Vm,
    promise_capability: Option<ReactionCapability>,
    handler: Option<Gc<JobCallback>>,
    reaction_type: PromiseReactionType,
    argument: Value,
) -> ThrowCompletionOr<Value> {
    // a. Let promiseCapability be reaction.[[Capability]].
    // b. Let type be reaction.[[Type]].
    // c. Let handler be reaction.[[Handler]].

    let handler_result: Completion = match handler {
        // d. If handler is empty, then
        None => {
            // i. If type is Fulfill, let handlerResult be NormalCompletion(argument).
            if reaction_type == PromiseReactionType::Fulfill {
                Completion::normal(argument)
            }
            // ii. Else,
            else {
                // 1. Assert: type is Reject.
                assert!(reaction_type == PromiseReactionType::Reject);

                // 2. Let handlerResult be ThrowCompletion(argument).
                crate::embedding::completion::log_exception_if_enabled(vm, argument);
                Completion::new(CompletionType::Throw, argument)
            }
        }
        // e. Else, let handlerResult be Completion(HostCallJobCallback(handler, undefined, « argument »)).
        Some(handler) => vm.host_call_job_callback()(vm, handler, Value::UNDEFINED, &[argument]).into(),
    };

    // f. If promiseCapability is undefined, then
    let Some(promise_capability) = promise_capability else {
        // i. Assert: handlerResult is not an abrupt completion.
        // NB: Like MUST_OR_THROW_INTERNAL_ERROR, this lets the InternalError of a handler that ran out of stack through.
        if handler_result.is_error() {
            let value = handler_result.value();
            assert!(value.is_object() && value.as_object().is::<InternalError>());
            return Err(handler_result.release_error());
        }

        // ii. Return empty.
        return Ok(Value::UNDEFINED);
    };

    // g. Assert: promiseCapability is a PromiseCapability Record.

    // h. If handlerResult is an abrupt completion, then
    if handler_result.is_abrupt() {
        // i. Return ? Call(promiseCapability.[[Reject]], undefined, « handlerResult.[[Value]] »).
        promise_capability.call_reject(vm, handler_result.value())
    }
    // i. Else,
    else {
        // i. Return ? Call(promiseCapability.[[Resolve]], undefined, « handlerResult.[[Value]] »).
        promise_capability.call_resolve(vm, handler_result.value())
    }
}

// 27.2.2.1 NewPromiseReactionJob ( reaction, argument ), https://tc39.es/ecma262/#sec-newpromisereactionjob
pub fn create_promise_reaction_job(
    vm: &Vm,
    capability: Option<ReactionCapability>,
    handler: Option<Gc<JobCallback>>,
    reaction_type: PromiseReactionType,
    argument: Value,
) -> PromiseJobAndRealm {
    // 1. Let job be a new Job Abstract Closure with no parameters that captures reaction and argument and performs the following steps when called:
    //    See run_reaction_job for "the following steps".
    let job = PromiseJob::Reaction {
        capability,
        handler,
        reaction_type,
        argument,
    };

    // 2. Let handlerRealm be null.
    let mut handler_realm = None;

    // 3. If reaction.[[Handler]] is not empty, then
    if let Some(handler) = handler {
        // a. Let getHandlerRealmResult be Completion(GetFunctionRealm(reaction.[[Handler]].[[Callback]])).
        let get_handler_realm_result = get_function_realm(vm, handler.callback());

        // b. If getHandlerRealmResult is a normal completion, set handlerRealm to getHandlerRealmResult.[[Value]].
        handler_realm = match get_handler_realm_result {
            Ok(realm) => Some(realm),
            // c. Else, set handlerRealm to the current Realm Record.
            Err(_) => vm.current_realm(),
        };

        // d. NOTE: handlerRealm is never null unless the handler is undefined. When the handler is a revoked Proxy and no ECMAScript code runs, handlerRealm is used to create error objects.
    }

    // 4. Return the Record { [[Job]]: job, [[Realm]]: handlerRealm }.
    PromiseJobAndRealm {
        job,
        realm: handler_realm,
    }
}

/// Runs `steps` with `realm` as the current realm, as a call of a built-in function of `realm` would.
fn run_as_function_of_realm<T>(vm: &Vm, realm: Gc<Realm>, steps: impl FnOnce() -> T) -> T {
    if vm.current_realm() == Some(realm) {
        return steps();
    }
    run_in_new_execution_context(vm, Some(realm), ScriptOrModule::Empty, steps)
}

/// Runs `steps` as HostCallJobCallback calls a built-in function of `realm`, given the script or module that was active
/// when HostMakeJobCallback made the JobCallback.
pub fn run_as_job_callback<T>(
    vm: &Vm,
    realm: Option<Gc<Realm>>,
    active_script_or_module: ScriptOrModule,
    steps: impl FnOnce() -> T,
) -> T {
    let script_realm = match active_script_or_module {
        ScriptOrModule::Empty => return run_in_new_execution_context(vm, realm, ScriptOrModule::Empty, steps),
        ScriptOrModule::Script(script) => script.realm(),
        ScriptOrModule::Module(module) => module.realm(),
    };
    run_in_new_execution_context(vm, Some(script_realm), active_script_or_module, || {
        run_in_new_execution_context(vm, realm, ScriptOrModule::Empty, steps)
    })
}

pub fn run_in_new_execution_context<T>(
    vm: &Vm,
    realm: Option<Gc<Realm>>,
    script_or_module: ScriptOrModule,
    steps: impl FnOnce() -> T,
) -> T {
    let context = OwnedExecutionContext::create(0, 0, 0);
    context.set_realm(realm);
    context.set_script_or_module(script_or_module);
    vm.push_execution_context(context.as_non_null());
    let result = steps();
    vm.pop_execution_context();
    result
}

#[derive(Clone, Copy)]
pub enum ThenAction {
    JobCallback(Gc<JobCallback>),
    Function(Gc<FunctionObject>),
}

// PerformPromiseResolveThenable ( promiseToResolve, thenable, then ), https://tc39.es/proposal-thenable-curtailment/#sec-perform-promise-resolve-thenable
pub fn perform_promise_resolve_thenable(
    vm: &Vm,
    promise_to_resolve: Gc<Promise>,
    thenable: Value,
    then: ThenAction,
) -> ThrowCompletionOr<Value> {
    // OPTIMIZATION: The original then on an intrinsic promise fulfilled with a primitive
    //               would only enqueue a call to resolve. No code can see its result or the
    //               resolving functions. Check species here, since it can change after the
    //               lookup of then, and leave the fulfillment in its own job.
    if let Some(source) = as_promise(thenable)
        && source.state() == PromiseState::Fulfilled
        && !source.result().is_object()
        && let ThenAction::JobCallback(callback) = then
        && PromisePrototype::is_original_then_function(vm, Value::from_object(callback.callback()))
        && let Some(realm) = callback.callback().realm()
        && is_plain_promise(vm, realm, &source, FastPathCaller::Builtin)
    {
        source.set_is_handled();
        let job = PromiseJob::Fulfill {
            promise: promise_to_resolve,
            value: source.result(),
        };
        vm.host_enqueue_promise_job()(vm, job, Some(realm));
        return Ok(Value::UNDEFINED);
    }

    // 1. Let resolvingFunctions be CreateResolvingFunctions(promiseToResolve).
    let resolving_functions = promise_to_resolve.create_resolving_functions(vm);

    let arguments = [
        Value::from_object(resolving_functions.resolve),
        Value::from_object(resolving_functions.reject),
    ];
    let then_call_result = match then {
        // 2. If then is a function object, then
        //     a. Let thenCallResult be Completion(Call(then, thenable, « resolvingFunctions.[[Resolve]], resolvingFunctions.[[Reject]] »)).
        ThenAction::Function(then) => call_function_object(vm, then, thenable, &arguments),
        // 3. Else,
        //     a. Let thenCallResult be Completion(HostCallJobCallback(then, thenable, « resolvingFunctions.[[Resolve]], resolvingFunctions.[[Reject]] »)).
        ThenAction::JobCallback(then) => vm.host_call_job_callback()(vm, then, thenable, &arguments),
    };

    // 4. If thenCallResult is an abrupt completion, then
    if let Err(throw) = then_call_result {
        // a. Return ! Call(resolvingFunctions.[[Reject]], undefined, « thenCallResult.[[Value]] »).
        return call_function_object(vm, resolving_functions.reject, Value::UNDEFINED, &[throw.value()]);
    }

    // 5. Return ! thenCallResult.
    then_call_result
}

// NewPromiseResolveThenableJob ( promiseToResolve, thenable, then ), https://tc39.es/proposal-thenable-curtailment/#sec-newpromiseresolvethenablejob
pub fn create_promise_resolve_thenable_job(
    vm: &Vm,
    promise_to_resolve: Gc<Promise>,
    thenable: Value,
    then: Gc<JobCallback>,
) -> PromiseJobAndRealm {
    // 2. Let getThenRealmResult be Completion(GetFunctionRealm(then.[[Callback]])).
    let get_then_realm_result = get_function_realm(vm, then.callback());

    let then_realm = match get_then_realm_result {
        // 3. If getThenRealmResult is a normal completion, let thenRealm be getThenRealmResult.[[Value]].
        Ok(realm) => realm,
        // 4. Else, let thenRealm be the current Realm Record.
        Err(_) => vm.current_realm().expect("there is a current realm"),
    };

    // 5. NOTE: thenRealm is never null. When then.[[Callback]] is a revoked Proxy and no code runs, thenRealm is used to create error objects.

    // 1. Let job be a new Job Abstract Closure with no parameters that captures promiseToResolve, thenable, and then and performs the following steps when called:
    //    See PromiseJob::run for "the following steps".
    let job = PromiseJob::ResolveThenable {
        promise_to_resolve,
        thenable,
        then,
    };

    // 6. Return the Record { [[Job]]: job, [[Realm]]: thenRealm }.
    PromiseJobAndRealm {
        job,
        realm: Some(then_realm),
    }
}
