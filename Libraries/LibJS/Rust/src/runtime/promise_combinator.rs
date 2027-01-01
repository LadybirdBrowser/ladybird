/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::{Member, NullableMember};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call, species_constructor};
use crate::runtime::aggregate_error::AggregateError;
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, Must, Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::get_iterator_values;
use crate::runtime::job_callback::{JobCallback, uses_default_job_callbacks};
use crate::runtime::native_function::{
    NATIVE_FUNCTION_METHODS, NATIVE_FUNCTION_VIRTUAL_METHODS, NativeFunction, NativeFunctionMethods,
};
use crate::runtime::object::{ObjectMethods, allocate_object};
use crate::runtime::promise::{
    FastPathCaller, PromiseResolution, as_promise, can_invoke_intrinsic_then, promise_resolve,
};
use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability};
use crate::runtime::promise_constructor::RESOLVE_FUNCTION;
use crate::runtime::promise_prototype::PromisePrototype;
use crate::runtime::promise_reaction::PromiseReactionType::{Fulfill, Reject};
use crate::runtime::promise_reaction::{PromiseReactionHandlers, PromiseReactionType};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::snapshot::{RealmLoader, expect};

#[derive(Clone, Copy, PartialEq, Eq, Trace, Snapshot)]
pub(super) enum CombinatorKind {
    All,
    AllSettled,
    Any,
    Race,
}

/// The List `values` of a combinator, in the array that script gets once it is complete.
#[derive(Trace)]
struct CollectedValues(NullableMember<Array>);

/// Nothing but the combinator has the array, so the file doesn't say that there is one.
impl SnapshotField for CollectedValues {
    fn wire() -> Wire {
        Wire::optional(Wire::list(Value::wire()))
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let values = self.0.get();
        writer.write_boolean(values.is_some());
        let Some(values) = values else { return };
        let count = values.indexed_array_like_size();
        writer.write_unsigned(u64::from(count));
        for index in 0..count {
            writer.enter_entry(|| format!("[{index}]"));
            let element = values.indexed_get(index).expect("each element has a slot");
            element.value.write(writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        if !loader.read_boolean()? {
            return Ok(Self(NullableMember::null()));
        }
        let RealmLoader {
            vm, defer_gc, realm, ..
        } = RealmLoader::of(loader);
        let count = loader.read_count()?;
        let mut values = defer_gc.cover(Vec::with_capacity(count));
        for _ in 0..count {
            values.push(Value::read(loader)?);
        }
        let array = Array::create_from(vm, *realm, &values);
        Ok(Self(NullableMember::new(Some(array))))
    }
}

/// The state shared by all element functions of one call to a promise combinator.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "PromiseCombinator", after = PromiseCombinator::check_loaded)]
pub struct PromiseCombinator {
    header: CellHeader,
    #[snapshot("what it waits for")]
    kind: CombinatorKind,
    #[snapshot("realm")]
    realm: Member<Realm>,
    #[snapshot("[[Capability]]")]
    capability: Member<PromiseCapability>,
    #[snapshot("values")]
    values: CollectedValues,
    #[snapshot("HostMakeJobCallback of [[Resolve]]")]
    resolve_job: NullableMember<JobCallback>,
    #[snapshot("HostMakeJobCallback of [[Reject]]")]
    reject_job: NullableMember<JobCallback>,
    #[snapshot("remainingElementsCount")]
    remaining: Cell<u64>,
}

define_cell!(PromiseCombinator, Other);

impl PromiseCombinator {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let remaining = self.remaining.get();
        let can_go_on = match self.values.0.get() {
            // NB: One is for the iterable, and stays if that threw.
            Some(values) => {
                self.kind != CombinatorKind::Race
                    && (1..=u64::from(values.indexed_array_like_size()) + 1).contains(&remaining)
            }
            None => self.kind == CombinatorKind::Race || remaining == 0,
        };
        expect(
            can_go_on,
            "a combinator does not wait for as many promises as it has values",
        )
    }

    pub(super) fn check_loaded_index(&self, index: u32) -> Result<(), Refusal> {
        let values = self.values.0.get();
        expect(
            values.is_none_or(|values| index < values.indexed_array_like_size()),
            "a combinator has no value with the index of a promise it waits for",
        )
    }

    pub(super) fn realm(&self) -> Gc<Realm> {
        self.realm.get()
    }

    // 27.2.4.1.2 PerformPromiseAll, https://tc39.es/ecma262/#sec-performpromiseall
    // 27.2.4.2.1 PerformPromiseAllSettled, https://tc39.es/ecma262/#sec-performpromiseallsettled
    // 27.2.4.3.1 PerformPromiseAny, https://tc39.es/ecma262/#sec-performpromiseany
    // 27.2.4.5.1 PerformPromiseRace, https://tc39.es/ecma262/#sec-performpromiserace
    pub(super) fn perform(
        vm: &Vm,
        kind: CombinatorKind,
        iterable: Value,
        constructor: Value,
        capability: Gc<PromiseCapability>,
        resolve: Value,
    ) -> ThrowCompletionOr<()> {
        let realm = vm.current_realm().expect("there is a current realm");
        let intrinsic = constructor.as_function() == realm.intrinsics().promise_constructor(vm).upcast();
        let builtin_resolve = resolve.as_function().realm() == Some(realm)
            && is_raw_native_function_running(vm, resolve.as_function(), RESOLVE_FUNCTION);

        // 1. Let values be a new empty List.
        // 2. Let remainingElementsCount be the Record { [[Value]]: 1 }.
        // OPTIMIZATION: The result array can serve as the list until it escapes. Race collects no values.
        let values = (kind != CombinatorKind::Race).then(|| Array::create(vm, realm, 0, None).must());
        let state = vm.heap().allocate(|_| Self {
            header: CellHeader::for_class(Self::CLASS),
            kind,
            realm: Member::new(realm),
            capability: Member::new(capability),
            values: CollectedValues(NullableMember::new(values)),
            resolve_job: NullableMember::null(),
            reject_job: NullableMember::null(),
            remaining: Cell::new(1),
        });

        let capture_callbacks = !uses_default_job_callbacks(vm);
        let react = |index: u32, source: PromiseResolution| {
            // NB: All handlers are registered from this invocation, with the same incumbent settings.
            if capture_callbacks && state.resolve_job.is_null() {
                capability.materialize_resolving_functions(vm);
                state
                    .resolve_job
                    .set(Some(vm.host_make_job_callback()(vm, capability.resolve())));
                state
                    .reject_job
                    .set(Some(vm.host_make_job_callback()(vm, capability.reject())));
            }
            let handlers = PromiseReactionHandlers::Combinator {
                state: Member::new(state),
                index,
            };
            source.perform_then_with(vm, handlers);
            Ok(())
        };

        // 4. Repeat,
        let visit = |next: Value| -> ThrowCompletionOr<()> {
            // c. Append undefined to values.
            let index = if let Some(values) = values {
                let index = values.indexed_array_like_size();
                if index == u32::MAX {
                    return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
                }
                values.indexed_append(Value::UNDEFINED, DEFAULT_ATTRIBUTES);
                // Set remainingElementsCount.[[Value]] to remainingElementsCount.[[Value]] + 1.
                state.remaining.set(state.remaining.get() + 1);
                index
            } else {
                0
            };

            // d. Let nextPromise be ? Call(promiseResolve, ctor, « next »).
            // OPTIMIZATION: With the built-in resolve, then and species, only the reaction
            //               is observable. A thenable can still change any of these during resolution.
            if builtin_resolve
                && intrinsic
                && realm_watchpoints::promise_species_is_unchanged(vm, realm)
                && realm_watchpoints::promise_then_is_unchanged(vm, realm)
                && let Some(source) = PromiseResolution::try_resolve(vm, realm, next, FastPathCaller::Builtin)
            {
                return react(index, source);
            }
            let next_promise = if builtin_resolve {
                Value::from_object(promise_resolve(vm, constructor.as_object(), next)?)
            } else {
                call(vm, resolve, constructor, &[next])?
            };

            // Perform ? Invoke(nextPromise, "then", « onFulfilled, onRejected »).
            if intrinsic
                && let Some(promise) = as_promise(next_promise)
                && can_invoke_intrinsic_then(vm, realm, &promise, FastPathCaller::Builtin)
            {
                return react(index, PromiseResolution::Promise(promise));
            }

            let then = next_promise.get(vm, &NAMES.then)?;
            // OPTIMIZATION: Even after an observable lookup, the original then with the
            //               default species need not create a result that nobody uses.
            if intrinsic
                && let Some(promise) = as_promise(next_promise)
                && PromisePrototype::is_original_then_function(vm, then)
                && then.as_function().realm() == Some(realm)
            {
                let default = realm.intrinsics().promise_constructor(vm).upcast();
                let species = species_constructor(vm, &promise, default)?;
                if species == default {
                    return react(index, PromiseResolution::Promise(promise));
                }
                let result = new_promise_capability(vm, Value::from_object(species))?;
                let (on_fulfilled, on_rejected) = Self::element_functions(vm, state, index);
                promise.perform_then(vm, on_fulfilled, on_rejected, Some(result));
            } else {
                let (on_fulfilled, on_rejected) = Self::element_functions(vm, state, index);
                call(vm, then, next_promise, &[on_fulfilled, on_rejected])?;
            }
            Ok(())
        };
        get_iterator_values(vm, iterable, |next| visit(next).err().map(Completion::from)).into_throw_completion_or()?;

        // b. If next is done, then
        if values.is_some()
            && let Some((reaction_type, result)) = state.finish_one(vm)
        {
            if reaction_type == Reject {
                crate::embedding::completion::log_exception_if_enabled(vm, result);
                return Err(Throw::new(result));
            }
            // Perform ? Call(resultCapability.[[Resolve]], undefined, « valuesArray »).
            capability.call_resolve(vm, result)?;
        }
        Ok(())
    }

    fn element_functions(vm: &Vm, state: Gc<Self>, index: u32) -> (Value, Value) {
        let capability = state.capability.get();
        capability.materialize_resolving_functions(vm);
        let element = |reaction_type| {
            Value::from_object(PromiseResolvingElementFunction::create(vm, state, index, reaction_type))
        };
        let on_fulfilled = match state.kind {
            CombinatorKind::All | CombinatorKind::AllSettled => element(Fulfill),
            CombinatorKind::Any | CombinatorKind::Race => Value::from_object(capability.resolve()),
        };
        let on_rejected = match state.kind {
            CombinatorKind::AllSettled | CombinatorKind::Any => element(Reject),
            CombinatorKind::All | CombinatorKind::Race => Value::from_object(capability.reject()),
        };
        (on_fulfilled, on_rejected)
    }

    pub(super) fn run_job(
        &self,
        vm: &Vm,
        index: u32,
        reaction_type: PromiseReactionType,
        value: Value,
    ) -> ThrowCompletionOr<Value> {
        let capability = self.capability.get();
        // OPTIMIZATION: Further calls would just check [[AlreadyResolved]].
        if capability.was_resolved_directly() {
            return Ok(Value::UNDEFINED);
        }
        let Some((reaction_type, result)) = self.settle_element(vm, index, reaction_type, value) else {
            return Ok(Value::UNDEFINED);
        };
        let callback = match reaction_type {
            Fulfill => self.resolve_job.get(),
            Reject => self.reject_job.get(),
        };
        if let Some(callback) = callback {
            return vm.host_call_job_callback()(vm, callback, Value::UNDEFINED, &[result]);
        }
        match reaction_type {
            Fulfill => capability.call_resolve(vm, result),
            Reject => capability.call_reject(vm, result),
        }
    }

    fn settle_element(
        &self,
        vm: &Vm,
        index: u32,
        reaction_type: PromiseReactionType,
        value: Value,
    ) -> Option<(PromiseReactionType, Value)> {
        if matches!(
            (self.kind, reaction_type),
            (CombinatorKind::Race, _) | (CombinatorKind::All, Reject) | (CombinatorKind::Any, Fulfill)
        ) {
            return Some((reaction_type, value));
        }
        let values = self.values.0.get()?;
        let value = if self.kind == CombinatorKind::AllSettled {
            // NB: The two callbacks share this slot as their [[AlreadyCalled]] flag. Both outcomes
            //     store an object, even when the input settles with undefined.
            if !values
                .indexed_get(index)
                .expect("a slot was reserved for this element")
                .value
                .is_undefined()
            {
                return None;
            }
            settlement_record(vm, self.realm(), reaction_type, value)
        } else {
            value
        };

        // Set values[thisIndex] to value.
        values.set_packed_indexed_element(index, value);
        self.finish_one(vm)
    }

    fn finish_one(&self, vm: &Vm) -> Option<(PromiseReactionType, Value)> {
        // Set remainingElementsCount.[[Value]] to remainingElementsCount.[[Value]] - 1.
        let remaining = self.remaining.get() - 1;
        self.remaining.set(remaining);
        // If remainingElementsCount.[[Value]] = 0, then
        if remaining != 0 {
            return None;
        }

        // Let valuesArray be CreateArrayFromList(values).
        // NB: Detach the array before calling out. A saved allSettled callback must never read
        //     or write it after script gets a chance to change it.
        let values = self.values.0.take().expect("this combinator collects values");
        if self.kind != CombinatorKind::Any {
            return Some((Fulfill, Value::from_object(values)));
        }

        // Let aggregateError be a newly created AggregateError object.
        let error = AggregateError::create(vm, self.realm());
        // Perform ! DefinePropertyOrThrow(aggregateError, "errors", PropertyDescriptor { [[Configurable]]: true, [[Enumerable]]: false, [[Writable]]: true, [[Value]]: CreateArrayFromList(errors) }).
        let mut descriptor = PropertyDescriptor {
            value: Some(Value::from_object(values)),
            writable: Some(true),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        };
        error
            .define_property_or_throw(vm, &NAMES.errors, &mut descriptor)
            .must();
        Some((Reject, Value::from_object(error)))
    }
}

// PerformPromiseAllSettled, https://tc39.es/ecma262/#sec-performpromiseallsettled
fn settlement_record(vm: &Vm, realm: Gc<Realm>, reaction_type: PromiseReactionType, value: Value) -> Value {
    // Let obj be OrdinaryObjectCreate(%Object.prototype%).
    let (shape, status) = match reaction_type {
        // Perform ! CreateDataPropertyOrThrow(obj, "status", "fulfilled").
        // Perform ! CreateDataPropertyOrThrow(obj, "value", value).
        Fulfill => (
            realm.intrinsics().promise_fulfilled_result_shape(vm),
            vm.cached_strings().fulfilled,
        ),
        // Perform ! CreateDataPropertyOrThrow(obj, "status", "rejected").
        // Perform ! CreateDataPropertyOrThrow(obj, "reason", error).
        Reject => (
            realm.intrinsics().promise_rejected_result_shape(vm),
            vm.cached_strings().rejected,
        ),
    };
    let object = Object::create_with_premade_shape(vm, shape);
    object.initialize_direct_values(&[Value::from_string(status), value]);
    Value::from_object(object)
}

/// An element function exposed to script by an observable call to then.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "PromiseResolvingElementFunction", after = PromiseResolvingElementFunction::check_loaded)]
pub struct PromiseResolvingElementFunction {
    base: NativeFunction,
    #[snapshot("the combinator, unless [[AlreadyCalled]]")]
    state: NullableMember<PromiseCombinator>,
    #[snapshot("[[Index]]")]
    index: u32,
    #[snapshot("what the promise did")]
    reaction_type: PromiseReactionType,
}

static PROMISE_RESOLVING_ELEMENT_FUNCTION_VIRTUAL_METHODS: NativeFunctionMethods = NativeFunctionMethods {
    call: PromiseResolvingElementFunction::call,
    ..NATIVE_FUNCTION_VIRTUAL_METHODS
};

static PROMISE_RESOLVING_ELEMENT_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    native_function: Some(&PROMISE_RESOLVING_ELEMENT_FUNCTION_VIRTUAL_METHODS),
    ..NATIVE_FUNCTION_METHODS
};

define_cell!(
    PromiseResolvingElementFunction,
    Object,
    extends: [NativeFunction, FunctionObject, Object],
    methods: PROMISE_RESOLVING_ELEMENT_FUNCTION_METHODS
);

impl PromiseResolvingElementFunction {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let state = self.state.get();
        state.map_or(Ok(()), |state| state.check_loaded_index(self.index))
    }

    fn create(vm: &Vm, state: Gc<PromiseCombinator>, index: u32, reaction_type: PromiseReactionType) -> Gc<Self> {
        let realm = state.realm();
        allocate_object(vm, |_| Self {
            base: NativeFunction::new_anonymous(vm, Self::CLASS, realm, 1),
            state: NullableMember::new(Some(state)),
            index,
            reaction_type,
        })
    }

    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        // Let activeFunc be the active function object.
        let function: &PromiseResolvingElementFunction = cast_ref(function);
        // If activeFunc.[[AlreadyCalled]] is true, return undefined.
        // Set activeFunc.[[AlreadyCalled]] to true.
        let Some(state) = function.state.take() else {
            return Ok(Value::UNDEFINED);
        };
        let Some((reaction_type, result)) =
            state.settle_element(vm, function.index, function.reaction_type, vm.argument(0))
        else {
            return Ok(Value::UNDEFINED);
        };
        let capability = state.capability.get();
        match reaction_type {
            Fulfill => capability.call_resolve(vm, result),
            Reject => capability.call_reject(vm, result),
        }
    }
}
