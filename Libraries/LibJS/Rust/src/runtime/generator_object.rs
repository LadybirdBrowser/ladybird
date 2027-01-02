/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ptr::NonNull;

use libgc_api::Trace;
use libjs_abi::SuspendKind;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{Class, Finalize, GcCell, cast_ref, define_cell, downcast_ref};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::get_prototype_from_constructor;
use crate::runtime::completion::{Completion, CompletionType, Must, Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator_helper::IteratorHelper;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::snapshot::expect;
use crate::snapshot::frames::check_paused_function;

/// GeneratorObject::IterationResult: what resuming a generator produced.
#[derive(Clone, Copy, Debug)]
pub struct IterationResult {
    pub done: bool,
    pub value: Value,
    /// Whether `value` already is the iterator result object to hand out, as yield* forwards the results of the
    /// iterator it delegates to.
    pub value_is_iterator_result: bool,
}

impl IterationResult {
    pub fn new(value: Value, done: bool) -> Self {
        Self::new_with_value_is_iterator_result(value, done, false)
    }

    pub fn new_with_value_is_iterator_result(value: Value, done: bool, value_is_iterator_result: bool) -> Self {
        Self {
            done,
            value,
            value_is_iterator_result,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace, Snapshot)]
pub enum GeneratorState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    Completed,
}

#[derive(Clone, Copy, PartialEq, Eq, Trace, Snapshot)]
pub enum GeneratorBrand {
    Empty,
    IteratorHelper,
}

impl GeneratorBrand {
    fn name(self) -> &'static str {
        match self {
            Self::Empty => "<empty>",
            Self::IteratorHelper => "Iterator Helper",
        }
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Generator", after = GeneratorObject::check_loaded)]
pub struct GeneratorObject {
    base: Object,
    #[gc(owned = "the context is the generator's own, which only its finalizer frees, once the generator is dead")]
    #[snapshot("[[GeneratorContext]]")]
    execution_context: GcRefCell<Option<OwnedExecutionContext>>,
    #[snapshot("[[GeneratorState]]")]
    generator_state: Cell<GeneratorState>,
    #[snapshot("[[GeneratorBrand]]")]
    generator_brand: GeneratorBrand,
}

define_cell!(GeneratorObject, Object, extends: [Object], finalize: finalize);

impl Finalize for GeneratorObject {
    fn finalize(&self) {
        drop(self.execution_context.replace(None));
    }
}

impl GeneratorObject {
    /// Calls `with` with the context of the function, if it did not complete yet.
    pub(crate) fn with_paused_function(&self, with: impl FnOnce(&ExecutionContext)) {
        if let Some(context) = &*self.execution_context.borrow() {
            with(context);
        }
    }

    fn check_loaded(&self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        let is_iterator_helper = downcast_ref::<Object, IteratorHelper>(self).is_some();
        expect(
            is_iterator_helper == (self.generator_brand == GeneratorBrand::IteratorHelper),
            "a generator has the brand of another one",
        )?;
        let is_suspended = self.generator_state.get() != GeneratorState::Completed;
        check_paused_function(self.execution_context.borrow().as_deref(), is_suspended, loader)
    }

    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        generating_function: Gc<FunctionObject>,
        execution_context: OwnedExecutionContext,
    ) -> Gc<GeneratorObject> {
        // 2. Let _gen_ be ? OrdinaryCreateFromConstructor(_funcObj_, *"%GeneratorPrototype%"*,
        //    « [[GeneratorState]], [[GeneratorContext]], [[GeneratorBrand]] »).
        let generating_function_prototype_object =
            get_prototype_from_constructor(vm, generating_function, |intrinsics, _| {
                intrinsics.generator_prototype()
            })
            .must();

        realm.create_object(vm, |_| {
            GeneratorObject::new(
                vm,
                Self::CLASS,
                realm,
                Some(generating_function_prototype_object),
                execution_context,
                GeneratorBrand::Empty,
            )
        })
    }

    /// The constructor of GeneratorObject, for it and the classes that extend it.
    pub fn new(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        prototype: Option<Gc<Object>>,
        execution_context: OwnedExecutionContext,
        generator_brand: GeneratorBrand,
    ) -> GeneratorObject {
        GeneratorObject {
            base: Object::new_with_prototype(vm, class, realm, prototype, MayInterfereWithIndexedPropertyAccess::No),
            execution_context: GcRefCell::new(Some(execution_context)),
            generator_state: Cell::new(GeneratorState::SuspendedStart),
            generator_brand,
        }
    }

    /// [[GeneratorContext]]. It lives out of line until the generator completes or is finalized, so the pointer stays
    /// valid for as long as the generator is not completed.
    fn generator_context(&self) -> NonNull<ExecutionContext> {
        self.execution_context
            .borrow()
            .as_ref()
            .expect("a live generator has its execution context")
            .as_non_null()
    }

    /// The Realm of [[GeneratorContext]], until the generator completes.
    pub fn realm_of_context(&self) -> Option<Gc<Realm>> {
        self.execution_context
            .borrow()
            .as_ref()
            .and_then(|context| context.realm_of_resumed_frame())
    }

    /// Once a generator enters the completed state it never leaves it and its associated execution context is never
    /// resumed. Any execution state associated with generator can be discarded at this point.
    /// NB: Freeing the context right away, rather than when the generator is finalized, lets the next generator reuse
    ///     its memory while it is still in the cache.
    pub(super) fn complete(&self) {
        self.generator_state.set(GeneratorState::Completed);
        drop(self.execution_context.replace(None));
    }

    pub fn generator_state(&self) -> GeneratorState {
        self.generator_state.get()
    }

    // 27.5.3.2 GeneratorValidate ( generator, generatorBrand ), https://tc39.es/ecma262/#sec-generatorvalidate
    #[inline]
    fn validate(&self, vm: &Vm, generator_brand: GeneratorBrand) -> ThrowCompletionOr<GeneratorState> {
        // 1. Perform ? RequireInternalSlot(generator, [[GeneratorState]]).
        // 2. Perform ? RequireInternalSlot(generator, [[GeneratorBrand]]).
        // NOTE: Already done by the caller of resume or resume_abrupt, as they wouldn't have a GeneratorObject otherwise.

        // 3. If generator.[[GeneratorBrand]] is not the same value as generatorBrand, throw a TypeError exception.
        if self.generator_brand != generator_brand {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::GeneratorBrandMismatch,
                &[&self.generator_brand.name(), &generator_brand.name()],
            );
        }

        // 4. Assert: generator also has a [[GeneratorContext]] internal slot.
        // NOTE: Done by already being a GeneratorObject.

        // 5. Let state be generator.[[GeneratorState]].
        let state = self.generator_state.get();

        // 6. If state is executing, throw a TypeError exception.
        if state == GeneratorState::Executing {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::GeneratorAlreadyExecuting, &[]);
        }

        // 7. Return state.
        Ok(state)
    }

    fn execute(vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        let value = vm.resume_suspended_bytecode(completion).map_err(Throw::new)?;
        let context = vm.running_execution_context_ref();
        let done = !context.is_suspended();
        let value_is_iterator_result = !done && context.suspend_kind.get() == SuspendKind::YieldIteratorResult;
        Ok(IterationResult::new_with_value_is_iterator_result(
            value,
            done,
            value_is_iterator_result,
        ))
    }

    // 27.5.3.3 GeneratorResume ( gen, value, genBrand ), https://tc39.es/ecma262/#sec-generatorresume
    #[inline]
    pub fn resume(&self, vm: &Vm, value: Value, generator_brand: GeneratorBrand) -> ThrowCompletionOr<IterationResult> {
        // 1. Let state be ? GeneratorValidate(gen, genBrand).
        let state = self.validate(vm, generator_brand)?;

        // 2. If state is completed, return CreateIteratorResultObject(undefined, true).
        if state == GeneratorState::Completed {
            return Ok(IterationResult::new(Value::UNDEFINED, true));
        }

        // 3. Assert: state is either suspended-start or suspended-yield.
        assert!(state == GeneratorState::SuspendedStart || state == GeneratorState::SuspendedYield);

        // 4. Let genContext be gen.[[GeneratorContext]].
        // 5. Set gen.[[GeneratorState]] to executing.
        // 6. Return ? RunSuspendedContext(genContext, NormalCompletion(value)).
        self.run_suspended_context(vm, Completion::normal(value))
    }

    // 27.5.3.4 GeneratorResumeAbrupt ( gen, abruptCompletion, genBrand ), https://tc39.es/ecma262/#sec-generatorresumeabrupt
    pub fn resume_abrupt(
        &self,
        vm: &Vm,
        abrupt_completion: Completion,
        generator_brand: GeneratorBrand,
    ) -> ThrowCompletionOr<IterationResult> {
        // 1. Let state be ? GeneratorValidate(gen, genBrand).
        let mut state = self.validate(vm, generator_brand)?;

        // 2. If state is suspended-start, then
        if state == GeneratorState::SuspendedStart {
            // a. Set gen.[[GeneratorState]] to completed.
            // b. NOTE: Once a generator enters the completed state it never leaves it and its associated execution
            //    context is never resumed. Any execution state associated with gen can be discarded at this point.
            self.complete();

            // c. Set state to completed.
            state = GeneratorState::Completed;
        }

        // 3. If state is completed, then
        if state == GeneratorState::Completed {
            // a. If abruptCompletion is a return completion, then
            if abrupt_completion.completion_type() == CompletionType::Return {
                // i. Return CreateIteratorResultObject(abruptCompletion.[[Value]], true).
                return Ok(IterationResult::new(abrupt_completion.value(), true));
            }

            // b. Return ? abruptCompletion.
            return Err(abrupt_completion.release_error());
        }

        // 4. Assert: state is suspended-yield.
        assert!(state == GeneratorState::SuspendedYield);

        // 5. Let genContext be gen.[[GeneratorContext]].
        // 6. Set gen.[[GeneratorState]] to executing.
        // 7. Return ? RunSuspendedContext(genContext, abruptCompletion).
        self.run_suspended_context(vm, abrupt_completion)
    }

    // 9.4.7 RunSuspendedContext ( context, completionRecord ), https://tc39.es/ecma262/#sec-runsuspendedcontext
    fn run_suspended_context(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        let context = self.generator_context();

        // 1. Let callerContext be the running execution context.
        let caller_context = vm.running_execution_context();

        // 2. Suspend callerContext.
        // 3. Push context onto the execution context stack; context is now the running execution context.
        vm.push_resumed_execution_context_checking_stack_space(context)?;

        // NB: Set only after the stack check, so that a stack overflow leaves the generator resumable.
        self.generator_state.set(GeneratorState::Executing);

        // 4. Resume the suspended evaluation of context passing completionRecord as the result of the operation that
        //    suspended it. Let result be the Completion Record passed by the resumed computation.
        let result = match self.generator_brand {
            GeneratorBrand::Empty => Self::execute(vm, completion),
            GeneratorBrand::IteratorHelper => {
                let helper: &IteratorHelper = cast_ref(self);
                helper.execute(vm, completion)
            }
        };
        vm.pop_execution_context();

        // NB: Both kinds of generator stay executing through any iterator close. Only a yield keeps
        //     the context alive. Returning or throwing completes the generator.
        if matches!(result, Ok(IterationResult { done: false, .. })) {
            self.generator_state.set(GeneratorState::SuspendedYield);
        } else {
            self.complete();
        }

        // 5. Assert: When we reach this step, context has already been removed from the execution context stack and
        //    callerContext is the running execution context again.
        assert!(vm.running_execution_context() == caller_context);

        // 6. Return Completion(result).
        result
    }
}
