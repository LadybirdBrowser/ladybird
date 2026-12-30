/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::execution_context::ScriptOrModule;
use crate::layout::member::Member;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, CompletionType, ThrowCompletionOr};
use crate::runtime::promise::{Promise, PromiseState, promise_resolve};
use crate::runtime::promise_jobs::{PromiseJob, run_as_job_callback};
use crate::runtime::promise_reaction::{PromiseReactionHandlers, ThenFunctions};
use crate::runtime::realm::Realm;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};

#[repr(C)]
#[derive(Trace)]
pub struct AsyncFunctionDriverWrapper {
    header: CellHeader,
    top_level_promise: Gc<Promise>,
    #[gc(owned = "the driver owns its context until the function completes or the driver dies")]
    context: GcRefCell<Option<OwnedExecutionContext>>,
    /// The script or module that the awaits of a function without one of its own capture from its caller.
    script_or_module_of_caller: ScriptOrModule,
}

define_cell!(AsyncFunctionDriverWrapper, Other);

/// Whether awaiting `promise` can skip PromiseResolve and the reaction, since it is an already-settled intrinsic Promise
/// whose constructor is the intrinsic %Promise%.
fn is_settled_intrinsic_promise(vm: &Vm, realm: Gc<Realm>, promise: &Promise) -> bool {
    if promise.state() == PromiseState::Pending {
        return false;
    }
    let promise_constructor = Value::from_object(realm.intrinsics().promise_constructor(vm));
    if let Some(constructor) = special_property_cache::known(promise, SpecialPropertyKey::Constructor) {
        return constructor == promise_constructor;
    }

    // NB: The cache gives up for good once an object that is not a promise has the shape of one.
    let promise_prototype = realm.intrinsics().promise_prototype(vm);
    let is_settled_intrinsic_promise = promise.shape().property_count() == 0
        && promise.shape().prototype() == Some(promise_prototype)
        && promise_prototype.get_without_side_effects(vm, &NAMES.constructor) == promise_constructor;
    if is_settled_intrinsic_promise {
        special_property_cache::learn(
            vm,
            promise,
            SpecialPropertyKey::Constructor,
            &NAMES.constructor,
            promise_constructor,
        );
    }
    is_settled_intrinsic_promise
}

impl AsyncFunctionDriverWrapper {
    // 15.8.4 Runtime Semantics: EvaluateAsyncFunctionBody, https://tc39.es/ecma262/#sec-runtime-semantics-evaluateasyncfunctionbody
    // 27.7.5.1 AsyncFunctionStart ( promiseCapability, asyncFuncBody ), https://tc39.es/ecma262/#sec-async-functions-abstract-operations-async-function-start
    /// Starts an async function whose bytecode just ran in its call's execution context until it first awaited,
    /// returned or threw (`result`).
    pub fn start(vm: &Vm, realm: Gc<Realm>, result: Result<Value, Value>) -> Gc<Promise> {
        // 1. Let promiseCapability be ! NewPromiseCapability(%Promise%).
        let promise = Promise::create(vm, realm);

        // OPTIMIZATION: A returned value that is not an object fulfills the promise, which has no reactions yet.
        if let Ok(value) = result
            && !value.is_object()
            && !vm.running_execution_context_ref().is_suspended()
        {
            promise.fulfill_without_reactions(if value.is_empty() { Value::UNDEFINED } else { value });
            return promise;
        }

        Self::run(vm, promise, None, result);
        promise
    }

    /// The call runs in its own context until the first await that schedules a job. Only then does the function
    /// need a driver and a copy of the frame. All later awaits resume that same frame.
    fn create(vm: &Vm, top_level_promise: Gc<Promise>) -> Gc<Self> {
        let script_or_module_of_caller = match vm.running_execution_context_ref().script_or_module() {
            ScriptOrModule::Empty => vm.get_active_script_or_module(),
            _ => ScriptOrModule::Empty,
        };
        vm.heap().allocate(|_| Self {
            header: CellHeader::for_class(Self::CLASS),
            top_level_promise,
            context: GcRefCell::new(Some(vm.running_execution_context_ref().copy_for_suspension())),
            script_or_module_of_caller,
        })
    }

    // 27.7.5.2 AsyncBlockStart ( promiseCapability, asyncBody, asyncContext ), https://tc39.es/ecma262/#sec-asyncblockstart
    // 27.7.5.3 Await ( arg ), https://tc39.es/ecma262/#await
    /// Settles the function's promise, schedules a continuation, or resumes the running frame right away.
    fn run(vm: &Vm, top_level_promise: Gc<Promise>, driver: Option<Gc<Self>>, mut result: Result<Value, Value>) {
        loop {
            let value = match result {
                // 3. If completion is an abrupt completion, then
                //     a. Perform ! Call(promiseCapability.[[Reject]], undefined, « completion.[[Value]] »).
                // NB: The same goes for a throw completion of the body (AsyncBlockStart).
                Err(exception) => {
                    top_level_promise.reject(vm, exception);
                    return;
                }
                Ok(value) if value.is_empty() => Value::UNDEFINED,
                Ok(value) => value,
            };
            if !vm.running_execution_context_ref().is_suspended() {
                // NB: Calling resolve directly adopts returned thenables without an extra await. Nothing else
                //     resolves this promise, so it needs no resolving functions.
                top_level_promise.resolve(vm, value);
                return;
            }

            // 1. Let asyncContext be the running execution context.
            let realm = vm.current_realm().expect("an async function runs in a realm");
            let on_suspend = || driver.unwrap_or_else(|| Self::create(vm, top_level_promise));

            // OPTIMIZATION: Primitives and settled intrinsic promises need no wrapping or promise reactions.
            let settled = if !value.is_object() {
                None
            } else if let Some(promise) = value.as_object().downcast::<Promise>()
                && is_settled_intrinsic_promise(vm, realm, &promise)
            {
                Some(promise)
            } else {
                // 2. Let promise be ? PromiseResolve(%Promise%, arg).
                let promise = match promise_resolve(vm, realm.intrinsics().promise_constructor(vm).upcast(), value) {
                    Ok(promise) => promise
                        .downcast::<Promise>()
                        .expect("PromiseResolve of %Promise% returns a Promise"),
                    Err(throw) => {
                        // NB: A throwing constructor getter resumes the same context synchronously, even on the first await.
                        result = vm.resume_suspended_bytecode(throw.into());
                        continue;
                    }
                };
                // 3. Let fulfilledClosure be a new Abstract Closure with parameters (value) that captures asyncContext and
                //    performs the following steps when called:
                // 4. Let onFulfilled be CreateBuiltinFunction(fulfilledClosure, 1, "", « »).
                // 5. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures asyncContext and
                //    performs the following steps when called:
                // 6. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
                // 7. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
                let handlers = PromiseReactionHandlers::AsyncFunctionAwait(Member::new(on_suspend()));
                promise.perform_then_with(vm, ThenFunctions::OfAwait(handlers), None);

                // NB: The caller pops the context. The job of the reaction resumes it in resume().
                // 8. Return ? RunCallerContext(empty).
                return;
            };

            // OPTIMIZATION: Once resumed from a job, if the queue is empty no other job can observe the difference
            //               in execution order from resuming synchronously. The initial call must always suspend.
            let value = settled.map_or(value, |promise| promise.result());
            let fulfilled = settled.is_none_or(|promise| promise.state() == PromiseState::Fulfilled);
            let resume_now = driver.is_some() && vm.host_promise_job_queue_is_empty()(vm);
            if !resume_now {
                Self::schedule_resume(on_suspend(), vm, value, fulfilled);
            }
            if let Some(promise) = settled {
                promise.mark_handled(vm);
            }
            if !resume_now {
                return;
            }
            result = Self::resume_bytecode(vm, value, fulfilled);
        }
    }

    fn schedule_resume(this: Gc<Self>, vm: &Vm, value: Value, fulfilled: bool) {
        let job = PromiseJob::ResumeAsyncFunction {
            driver: this,
            value,
            fulfilled,
        };
        vm.host_enqueue_promise_job()(vm, job, vm.current_realm());
    }

    pub fn realm(&self) -> Option<Gc<Realm>> {
        self.context
            .borrow()
            .as_ref()
            .expect("the function is suspended")
            .realm()
    }

    /// Runs the reaction of an await, in the async function's own frame.
    pub fn resume(this: Gc<Self>, vm: &Vm, value: Value, fulfilled: bool) -> ThrowCompletionOr<Value> {
        if matches!(this.script_or_module_of_caller, ScriptOrModule::Empty) {
            return Self::run_suspended_context(this, vm, value, fulfilled);
        }
        run_as_job_callback(vm, this.realm(), this.script_or_module_of_caller, || {
            Self::run_suspended_context(this, vm, value, fulfilled)
        })
    }

    fn run_suspended_context(this: Gc<Self>, vm: &Vm, value: Value, fulfilled: bool) -> ThrowCompletionOr<Value> {
        // 3.a. Perform Completion(RunSuspendedContext(asyncContext, NormalCompletion(value))).
        // 5.a. Perform Completion(RunSuspendedContext(asyncContext, ThrowCompletion(reason))).

        // 9.4.7 RunSuspendedContext ( context, completionRecord ), https://tc39.es/ecma262/#sec-runsuspendedcontext
        // 1. Let callerContext be the running execution context.
        let caller_context = vm.running_execution_context();

        // 2. Suspend callerContext.
        // 3. Push context onto the execution context stack; context is now the running execution context.
        let context = this
            .context
            .borrow()
            .as_ref()
            .expect("the function is suspended")
            .as_non_null();
        vm.push_resumed_execution_context_checking_stack_space(context)?;

        // 4. Resume the suspended evaluation of context passing completionRecord as the result of the operation that
        //    suspended it. Let result be the Completion Record passed by the resumed computation.
        let result = Self::resume_bytecode(vm, value, fulfilled);
        Self::run(vm, this.top_level_promise, Some(this), result);
        let done = !vm.running_execution_context_ref().is_suspended();
        vm.pop_execution_context();
        if done {
            drop(this.context.replace(None));
        }

        // 5. Assert: When we reach this step, context has already been removed from the execution context stack and
        //    callerContext is the running execution context again.
        assert!(vm.running_execution_context() == caller_context);

        // 3.b, 5.b. NOTE: The Completion Record returned by RunSuspendedContext is intentionally ignored.
        // 3.c, 5.c. Return NormalCompletion(undefined).
        Ok(Value::UNDEFINED)
    }

    fn resume_bytecode(vm: &Vm, value: Value, fulfilled: bool) -> Result<Value, Value> {
        let completion = if fulfilled {
            Completion::normal(value)
        } else {
            crate::embedding::completion::log_exception_if_enabled(vm, value);
            Completion::new(CompletionType::Throw, value)
        };
        vm.resume_suspended_bytecode(completion)
    }
}
