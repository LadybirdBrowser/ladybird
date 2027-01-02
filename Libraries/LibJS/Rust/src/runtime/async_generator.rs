/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ptr::NonNull;
use std::collections::VecDeque;

use libgc_api::Trace;
use libjs_abi::SuspendKind;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{Finalize, GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::member::Member;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::get_prototype_from_constructor;
use crate::runtime::async_generator_request::AsyncGeneratorRequest;
use crate::runtime::completion::{Completion, CompletionType, Must, ThrowCompletionOr};
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::{NativeClosure, NativeFunction};
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::promise::{PromiseResolution, intrinsic_promise_resolve};
use crate::runtime::promise_capability::IntrinsicPromiseCapability;
use crate::runtime::promise_jobs::run_as_job_callback;
use crate::runtime::promise_reaction::PromiseReactionHandlers;
use crate::runtime::realm::Realm;
use crate::snapshot::frames::check_paused_function;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace, Snapshot)]
pub enum AsyncGeneratorState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    DrainingQueue,
    Completed,
}

// 27.6.2 Properties of AsyncGenerator Instances, https://tc39.es/ecma262/#sec-properties-of-asyncgenerator-intances
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "AsyncGenerator", after = AsyncGenerator::check_loaded)]
pub struct AsyncGenerator {
    base: Object,
    #[snapshot("[[AsyncGeneratorState]]")]
    async_generator_state: Cell<AsyncGeneratorState>, // [[AsyncGeneratorState]]
    #[snapshot("[[AsyncGeneratorContext]]")]
    async_generator_context: GcRefCell<Option<OwnedExecutionContext>>, // [[AsyncGeneratorContext]]
    #[snapshot("[[AsyncGeneratorQueue]]")]
    async_generator_queue: GcRefCell<VecDeque<AsyncGeneratorRequest>>, // [[AsyncGeneratorQueue]]
    #[snapshot(made_again = "only the built-in functions of a page could have another")]
    generator_brand: Option<&'static str>, // [[GeneratorBrand]]
    /// The script or module that the last await of a generator without one of its own captured from its caller.
    #[snapshot("[[ScriptOrModule]] of the caller")]
    script_or_module_of_caller: GcRefCell<ScriptOrModule>,
}

define_cell!(AsyncGenerator, Object, extends: [Object], finalize: finalize);

impl Finalize for AsyncGenerator {
    fn finalize(&self) {
        drop(self.async_generator_queue.replace(VecDeque::new()));
        drop(self.async_generator_context.replace(None));
    }
}

impl AsyncGenerator {
    /// Calls `with` with the context of the function, if it did not complete yet.
    pub(crate) fn with_paused_function(&self, with: impl FnOnce(&ExecutionContext)) {
        if let Some(context) = &*self.async_generator_context.borrow() {
            with(context);
        }
    }

    fn check_loaded(&self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        use AsyncGeneratorState::{Completed, DrainingQueue};
        let is_suspended = !matches!(self.async_generator_state.get(), DrainingQueue | Completed);
        check_paused_function(self.async_generator_context.borrow().as_deref(), is_suspended, loader)?;
        let queue = self.async_generator_queue.borrow();
        let mut promises = queue.iter().map(|request| request.capability.promise());
        promises.try_for_each(|promise| promise.check_loaded_is_unresolved())
    }

    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        generating_function: Gc<FunctionObject>,
        execution_context: OwnedExecutionContext,
    ) -> Gc<AsyncGenerator> {
        // 2. Let _generator_ be ? OrdinaryCreateFromConstructor(_functionObject_, *"%AsyncGeneratorPrototype%"*,
        //    « [[AsyncGeneratorState]], [[AsyncGeneratorContext]], [[AsyncGeneratorQueue]], [[GeneratorBrand]] »).
        let generating_function_prototype_object =
            get_prototype_from_constructor(vm, generating_function, |intrinsics, _| {
                intrinsics.async_generator_prototype()
            })
            .must();

        realm.create_object(vm, |_| AsyncGenerator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(generating_function_prototype_object),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            async_generator_state: Cell::new(AsyncGeneratorState::SuspendedStart),
            async_generator_context: GcRefCell::new(Some(execution_context)),
            async_generator_queue: GcRefCell::new(VecDeque::new()),
            generator_brand: None,
            script_or_module_of_caller: GcRefCell::new(ScriptOrModule::Empty),
        })
    }

    fn as_gc(&self) -> Gc<AsyncGenerator> {
        Gc::from_ref(self)
    }

    /// [[AsyncGeneratorContext]]. It lives out of line until the generator body can no longer be resumed, so the pointer
    /// stays valid for as long as the body is suspended or executing.
    fn async_generator_context(&self) -> NonNull<ExecutionContext> {
        self.async_generator_context
            .borrow()
            .as_ref()
            .expect("a resumable async generator has its execution context")
            .as_non_null()
    }

    fn async_generator_context_ref(&self) -> &ExecutionContext {
        // SAFETY: Only discarding the context frees it, which happens once the body can no longer be resumed.
        unsafe { self.async_generator_context().as_ref() }
    }

    pub fn realm_of_context(&self) -> Option<Gc<Realm>> {
        self.async_generator_context_ref().realm()
    }

    /// Once the generator body has returned or thrown, or the generator completed before its body started, its context
    /// is never resumed again. Any execution state associated with the generator can be discarded at this point.
    /// NB: Draining the queue does not need the context, and releasing it right away stops a completed generator from
    ///     keeping its frame (and everything the frame references) alive until the generator itself is collected.
    pub fn discard_execution_context(&self) {
        drop(self.async_generator_context.replace(None));
    }

    pub fn async_generator_state(&self) -> AsyncGeneratorState {
        self.async_generator_state.get()
    }

    pub fn set_async_generator_state(&self, value: AsyncGeneratorState) {
        self.async_generator_state.set(value);
    }

    pub fn generator_brand(&self) -> Option<&'static str> {
        self.generator_brand
    }

    // 27.6.3.4 AsyncGeneratorEnqueue ( generator, completion, promiseCapability ), https://tc39.es/ecma262/#sec-asyncgeneratorenqueue
    pub fn async_generator_enqueue(&self, completion: Completion, promise_capability: IntrinsicPromiseCapability) {
        // 1. Let request be AsyncGeneratorRequest { [[Completion]]: completion, [[Capability]]: promiseCapability }.
        let request = AsyncGeneratorRequest {
            completion,
            capability: promise_capability,
        };

        // 2. Append request to generator.[[AsyncGeneratorQueue]].
        self.async_generator_queue.push_back(request);

        // 3. Return unused.
    }

    fn queue_is_empty(&self) -> bool {
        self.async_generator_queue.borrow().is_empty()
    }

    fn first_request(&self) -> AsyncGeneratorRequest {
        *self
            .async_generator_queue
            .borrow()
            .front()
            .expect("the queue is not empty")
    }

    // 27.7.5.3 Await ( arg ), https://tc39.es/ecma262/#await
    fn r#await(&self, vm: &Vm, arg: Value) -> ThrowCompletionOr<()> {
        let realm = vm.current_realm().expect("there is a current realm");

        // 1. Let asyncContext be the running execution context.
        // NB: That is the generator's own context, which execute() runs in.
        debug_assert!(vm.running_execution_context() == Some(self.async_generator_context()));

        // 2. Let promise be ? PromiseResolve(%Promise%, arg).
        let promise = PromiseResolution::for_await(vm, realm, arg)?;

        // 3. Let fulfilledClosure be a new Abstract Closure with parameters (value) that captures asyncContext and
        //    performs the following steps when called:
        // 4. Let onFulfilled be CreateBuiltinFunction(fulfilledClosure, 1, "", « »).
        // 5. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures asyncContext and
        //    performs the following steps when called:
        // 6. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
        // 7. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
        // NB: resume_after_await() implements both closures.
        promise.perform_then_with(
            vm,
            PromiseReactionHandlers::AsyncGeneratorAwait(Member::new(self.as_gc())),
        );

        if matches!(
            self.async_generator_context_ref().script_or_module(),
            ScriptOrModule::Empty
        ) {
            *self.script_or_module_of_caller.borrow_mut(vm) = vm.get_active_script_or_module();
        }

        // 8. Return ? RunCallerContext(empty).
        vm.pop_execution_context();
        Ok(())
    }

    pub fn resume_after_await(&self, vm: &Vm, value: Value, fulfilled: bool) -> ThrowCompletionOr<Value> {
        let script_or_module_of_caller = self.script_or_module_of_caller.replace(ScriptOrModule::Empty);
        if matches!(script_or_module_of_caller, ScriptOrModule::Empty) {
            return self.run_suspended_context(vm, value, fulfilled);
        }
        run_as_job_callback(vm, self.realm_of_context(), script_or_module_of_caller, || {
            self.run_suspended_context(vm, value, fulfilled)
        })
    }

    fn run_suspended_context(&self, vm: &Vm, value: Value, fulfilled: bool) -> ThrowCompletionOr<Value> {
        // 3.a. Perform Completion(RunSuspendedContext(asyncContext, NormalCompletion(value))).
        // 5.a. Perform Completion(RunSuspendedContext(asyncContext, ThrowCompletion(reason))).

        // 9.4.7 RunSuspendedContext ( context, completionRecord ), https://tc39.es/ecma262/#sec-runsuspendedcontext
        // 1. Let callerContext be the running execution context.
        let caller_context = vm.running_execution_context();
        let script_or_module = self.async_generator_context_ref().script_or_module();

        // 2. Suspend callerContext.
        // 3. Push context onto the execution context stack; context is now the running execution context.
        vm.push_resumed_execution_context_checking_stack_space(self.async_generator_context())?;

        // 4. Resume the suspended evaluation of context passing completionRecord as the result of the operation that
        //    suspended it. Let result be the Completion Record passed by the resumed computation.
        let completion = if fulfilled {
            Completion::normal(value)
        } else {
            crate::embedding::completion::log_exception_if_enabled(vm, value);
            Completion::new(CompletionType::Throw, value)
        };
        if let Some(result) = self.execute(vm, completion) {
            // NB: HostCallJobCallback would call the function of the await with the script of the generator active.
            run_as_job_callback(vm, vm.current_realm(), script_or_module, || self.finish(vm, result));
        }

        // 5. Assert: When we reach this step, context has already been removed from the execution context stack and
        //    callerContext is the running execution context again.
        assert!(vm.running_execution_context() == caller_context);

        // 3.b, 5.b. NOTE: The Completion Record returned by RunSuspendedContext is intentionally ignored.
        // 3.c, 5.c. Return NormalCompletion(undefined).
        Ok(Value::UNDEFINED)
    }

    /// Runs the body until it awaits or yields, or gives its result once it has finished.
    fn execute(&self, vm: &Vm, mut completion: Completion) -> Option<Completion> {
        let result = loop {
            let result_value = vm.resume_suspended_bytecode(completion);

            let context = self.async_generator_context_ref();
            let value = match result_value {
                Ok(value) if context.is_suspended() => value,
                Ok(value) => break Completion::normal(value),
                Err(exception) => break Completion::new(CompletionType::Throw, exception),
            };

            if context.suspend_kind.get() == SuspendKind::Await {
                if let Err(throw) = self.r#await(vm, value) {
                    completion = throw.into();
                    continue;
                }
                return None;
            }

            // 27.6.3.8 AsyncGeneratorYield ( value ), https://tc39.es/ecma262/#sec-asyncgeneratoryield
            // 1. Let genContext be the running execution context.
            // 2. Assert: genContext is the execution context of a generator.
            // 3. Let generator be the value of the Generator component of genContext.
            // 4. Assert: GetGeneratorKind() is async.
            // NOTE: genContext is `m_async_generator_context`, generator is `this`.

            // 5. Let completion be NormalCompletion(value).
            let yield_completion = Completion::normal(value);

            // 6. Assert: The execution context stack has at least two elements.
            let previous_context = vm
                .previous_execution_context()
                .expect("the async generator was resumed from another context");

            // 7. Let previousContext be the second to top element of the execution context stack.
            // 8. Let previousRealm be previousContext's Realm.
            // SAFETY: The contexts on the execution context stack are live.
            let previous_realm = unsafe { previous_context.as_ref() }.realm();

            // 9. Perform AsyncGeneratorCompleteStep(generator, completion, false, previousRealm).
            self.complete_step(vm, yield_completion, false, previous_realm);

            // 10. Let queue be generator.[[AsyncGeneratorQueue]].
            // 11. If queue is not empty, then
            if !self.queue_is_empty() {
                // a. NOTE: Execution continues without suspending the generator.
                // b. Let toYield be the first element of queue.
                let to_yield = self.first_request();

                // c. Let resumptionValue be Completion(toYield.[[Completion]]).
                completion = to_yield.completion;

                // d. Return ? AsyncGeneratorUnwrapYieldResumption(resumptionValue).
                // NOTE: AsyncGeneratorUnwrapYieldResumption is performed inside the continuation block inside the generator,
                //       so we just need to enter the generator again.
                continue;
            }
            // 12. Else,
            else {
                // a. Set generator.[[AsyncGeneratorState]] to suspendedYield.
                self.async_generator_state.set(AsyncGeneratorState::SuspendedYield);

                // b. Remove genContext from the execution context stack and restore the execution context that is at the top of the
                //    execution context stack as the running execution context.
                vm.pop_execution_context();

                // c. Let callerContext be the running execution context.
                // d. Resume callerContext passing undefined. If genContext is ever resumed again, let resumptionValue be the Completion Record with which it is resumed.
                // e. Assert: If control reaches here, then genContext is the running execution context again.
                // f. Return ? AsyncGeneratorUnwrapYieldResumption(resumptionValue).
                // NOTE: e-f are performed whenever someone calls `execute` again.
                return None;
            }
        };

        // 27.9.3.2 AsyncGeneratorStart ( gen, genBody ), https://tc39.es/ecma262/#sec-asyncgeneratorstart
        // 4.e. Assert: If we return here, the async generator either threw an exception or performed either an implicit or explicit return.
        // 4.f. Remove acGenContext from the execution context stack and restore the execution context that is at the top of the execution context stack as the running execution context.
        vm.pop_execution_context();
        self.discard_execution_context();
        Some(result)
    }

    // 27.9.3.2 AsyncGeneratorStart ( gen, genBody ), https://tc39.es/ecma262/#sec-asyncgeneratorstart
    fn finish(&self, vm: &Vm, result: Completion) {
        // 4.g. Set acGen.[[AsyncGeneratorState]] to draining-queue.
        self.async_generator_state.set(AsyncGeneratorState::DrainingQueue);

        // 4.h. If result is a normal completion, set result to NormalCompletion(undefined).
        // 4.i. If result is a return completion, set result to NormalCompletion(result.[[Value]]).
        // 4.j. Perform AsyncGeneratorCompleteStep(acGen, result, true).
        self.complete_step(vm, result, true, None);

        // 4.k. Perform AsyncGeneratorDrainQueue(acGen).
        self.drain_queue(vm);

        // 4.l. Let callerContext be the running execution context.
        // 4.m. Resume callerContext, passing NormalCompletion(undefined).
        // 4.n. Assert: This step is never reached.
    }

    // 27.9.3.6 AsyncGeneratorResume ( gen, completion ), https://tc39.es/ecma262/#sec-asyncgeneratorresume
    pub fn resume(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<()> {
        // 1. Assert: gen.[[AsyncGeneratorState]] is either suspended-start or suspended-yield.
        assert!(matches!(
            self.async_generator_state.get(),
            AsyncGeneratorState::SuspendedStart | AsyncGeneratorState::SuspendedYield
        ));

        // 2. Let genContext be gen.[[AsyncGeneratorContext]].
        let generator_context = self.async_generator_context();

        // 3. Set gen.[[AsyncGeneratorState]] to executing.
        // NB: Set below instead, so that a stack overflow leaves the generator resumable.

        // 4. Perform ! RunSuspendedContext(genContext, completion).
        // 9.4.7 RunSuspendedContext ( context, completionRecord ), https://tc39.es/ecma262/#sec-runsuspendedcontext
        // 1. Let callerContext be the running execution context.
        let caller_context = vm.running_execution_context();

        // 2. Suspend callerContext.
        // 3. Push context onto the execution context stack; context is now the running execution context.
        if let Err(throw) = vm.push_resumed_execution_context_checking_stack_space(generator_context) {
            // NB: The caller rejects the promise of the request.
            self.async_generator_queue.borrow_mut(vm).pop_back();
            return Err(throw);
        }
        self.async_generator_state.set(AsyncGeneratorState::Executing);

        // 4. Resume the suspended evaluation of context passing completionRecord as the result of the operation that
        //    suspended it. Let result be the Completion Record passed by the resumed computation.
        if let Some(result) = self.execute(vm, completion) {
            self.finish(vm, result);
        }

        // 5. Assert: When we reach this step, context has already been removed from the execution context stack and
        //    callerContext is the running execution context again.
        assert!(vm.running_execution_context() == caller_context);

        // 5. Return unused.
        Ok(())
    }

    // 27.9.3.9 AsyncGeneratorAwaitReturn ( gen ), https://tc39.es/ecma262/#sec-asyncgeneratorawaitreturn
    pub fn await_return(&self, vm: &Vm) {
        let realm = vm.current_realm().expect("there is a current realm");

        // 1. Assert: gen.[[AsyncGeneratorState]] is draining-queue.
        assert!(self.async_generator_state.get() == AsyncGeneratorState::DrainingQueue);

        // 2. Let queue be gen.[[AsyncGeneratorQueue]].
        // 3. Assert: queue is not empty.
        assert!(!self.queue_is_empty());

        // 4. Let next be the first element of queue.
        let next = self.first_request();

        // 5. Let completion be Completion(next.[[Completion]]).
        let completion = next.completion;

        // 6. Assert: completion is a return completion.
        assert!(completion.completion_type() == CompletionType::Return);

        // 7. Let promiseCompletion be Completion(PromiseResolve(%Promise%, completion.[[Value]])).
        let promise_completion = intrinsic_promise_resolve(vm, realm, completion.value());

        // 8. If promiseCompletion is an abrupt completion, then
        // 9. Assert: promiseCompletion is a normal completion.
        // 10. Let promise be promiseCompletion.[[Value]].
        let promise = match promise_completion {
            Err(throw) => {
                // a. Perform AsyncGeneratorCompleteStep(gen, promiseCompletion, true).
                self.complete_step(vm, throw.into(), true, None);

                // b. Perform AsyncGeneratorDrainQueue(gen).
                self.drain_queue(vm);

                // c. Return unused.
                return;
            }
            Ok(promise) => promise,
        };

        // 11. Let fulfilledClosure be a new Abstract Closure with parameters (value) that captures gen and performs
        //    the following steps when called:
        // 12. Let onFulfilled be CreateBuiltinFunction(fulfilledClosure, 1, "", « »).
        let on_fulfilled = NativeFunction::create_anonymous_closure(
            vm,
            ReturnAwaited {
                generator: self.as_gc(),
            },
            1,
        );

        // 13. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures gen and performs
        //    the following steps when called:
        // 14. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
        let on_rejected = NativeFunction::create_anonymous_closure(
            vm,
            ReturnRejected {
                generator: self.as_gc(),
            },
            1,
        );

        // 15. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
        promise.perform_then(
            vm,
            Value::from_object(on_fulfilled),
            Value::from_object(on_rejected),
            None,
        );

        // 16. Return unused.
    }

    // 27.6.3.5 AsyncGeneratorCompleteStep ( generator, completion, done [ , realm ] ), https://tc39.es/ecma262/#sec-asyncgeneratorcompletestep
    pub fn complete_step(&self, vm: &Vm, completion: Completion, done: bool, realm: Option<Gc<Realm>>) {
        // 1. Assert: generator.[[AsyncGeneratorQueue]] is not empty.
        // 2. Let next be the first element of generator.[[AsyncGeneratorQueue]].
        // 3. Remove the first element from generator.[[AsyncGeneratorQueue]].
        let next = self.async_generator_queue.pop_front().expect("the queue is not empty");

        // 4. Let promiseCapability be next.[[Capability]].
        let promise_capability = next.capability;

        // 5. Let value be completion.[[Value]].
        let value = completion.value();

        // 6. If completion.[[Type]] is throw, then
        if completion.completion_type() == CompletionType::Throw {
            // a. Perform ! Call(promiseCapability.[[Reject]], undefined, « value »).
            promise_capability.call_reject(vm, value).must();
        }
        // 7. Else,
        else {
            // a. Assert: completion.[[Type]] is normal.
            assert!(completion.completion_type() == CompletionType::Normal);

            // b. If realm is present, then
            //    i. Let oldRealm be the running execution context's Realm.
            //    ii. Set the running execution context's Realm to realm.
            //    iii. Let iteratorResult be CreateIterResultObject(value, done).
            //    iv. Set the running execution context's Realm to oldRealm.
            // c. Else,
            //    i. Let iteratorResult be CreateIterResultObject(value, done).
            let iterator_result_realm = realm.unwrap_or_else(|| vm.current_realm().expect("there is a current realm"));
            let iterator_result = create_iterator_result_object(vm, iterator_result_realm, value, done);

            // d. Perform ! Call(promiseCapability.[[Resolve]], undefined, « iteratorResult »).
            promise_capability
                .call_resolve(vm, Value::from_object(iterator_result))
                .must();
        }

        // 8. Return unused.
    }

    // 27.9.3.10 AsyncGeneratorDrainQueue ( gen ), https://tc39.es/ecma262/#sec-asyncgeneratordrainqueue
    pub fn drain_queue(&self, vm: &Vm) {
        // 1. Assert: gen.[[AsyncGeneratorState]] is draining-queue.
        assert!(self.async_generator_state.get() == AsyncGeneratorState::DrainingQueue);

        // 2. Let queue be gen.[[AsyncGeneratorQueue]].
        // 3. Repeat, while queue is not empty,
        while !self.queue_is_empty() {
            // a. Let next be the first element of queue.
            let next = self.first_request();

            // b. Let completion be Completion(next.[[Completion]]).
            let mut completion = next.completion;

            // c. If completion is a return completion, then
            if completion.completion_type() == CompletionType::Return {
                // i. Perform AsyncGeneratorAwaitReturn(gen).
                self.await_return(vm);

                // ii. Return unused.
                return;
            }

            // d. If completion is a normal completion, then
            if completion.completion_type() == CompletionType::Normal {
                // i. Set completion to NormalCompletion(undefined).
                completion = Completion::normal(Value::UNDEFINED);
            }

            // e. Perform AsyncGeneratorCompleteStep(gen, completion, true).
            self.complete_step(vm, completion, true, None);
        }

        // 4. Set gen.[[AsyncGeneratorState]] to completed.
        self.async_generator_state.set(AsyncGeneratorState::Completed);

        // 5. Return unused.
    }
}

/// AsyncGeneratorAwaitReturn: fulfilledClosure
#[derive(Trace, Snapshot)]
pub(crate) struct ReturnAwaited {
    #[snapshot("gen")]
    generator: Gc<AsyncGenerator>,
}

impl NativeClosure for ReturnAwaited {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self { generator } = *self;
        // a. Assert: gen.[[AsyncGeneratorState]] is draining-queue.
        assert!(generator.async_generator_state.get() == AsyncGeneratorState::DrainingQueue);

        // b. Let result be NormalCompletion(value).
        let result = Completion::normal(vm.argument(0));

        // c. Perform AsyncGeneratorCompleteStep(gen, result, true).
        generator.complete_step(vm, result, true, None);

        // d. Perform AsyncGeneratorDrainQueue(gen).
        generator.drain_queue(vm);

        // e. Return NormalCompletion(undefined).
        Ok(Value::UNDEFINED)
    }
}

/// AsyncGeneratorAwaitReturn: rejectedClosure
#[derive(Trace, Snapshot)]
pub(crate) struct ReturnRejected {
    #[snapshot("gen")]
    generator: Gc<AsyncGenerator>,
}

impl NativeClosure for ReturnRejected {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self { generator } = *self;
        // a. Assert: gen.[[AsyncGeneratorState]] is draining-queue.
        assert!(generator.async_generator_state.get() == AsyncGeneratorState::DrainingQueue);

        // b. Let result be ThrowCompletion(reason).
        crate::embedding::completion::log_exception_if_enabled(vm, vm.argument(0));
        let result = Completion::new(CompletionType::Throw, vm.argument(0));

        // c. Perform AsyncGeneratorCompleteStep(gen, result, true).
        generator.complete_step(vm, result, true, None);

        // d. Perform AsyncGeneratorDrainQueue(gen).
        generator.drain_queue(vm);

        // e. Return NormalCompletion(undefined).
        Ok(Value::UNDEFINED)
    }
}
