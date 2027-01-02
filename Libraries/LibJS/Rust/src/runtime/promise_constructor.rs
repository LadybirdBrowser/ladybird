/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    SYMBOL_SPECIES_GETTER, call, call_function_object, ordinary_create_from_constructor_of,
};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::function_prototype::with_arguments_after_the_first;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::promise::{Promise, promise_resolve};
use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability, try_or_reject};
use crate::runtime::promise_combinator::{CombinatorKind, PromiseCombinator};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{getter, length, method, prototype, static_property_table, string};

/// Promise.resolve, which JIT code calls through a runtime helper.
pub(crate) static RESOLVE_FUNCTION: RawNativeFunctionPointer = raw_native!(PromiseConstructor::resolve);

// 27.2.4.1.1 GetPromiseResolve ( promiseConstructor ), https://tc39.es/ecma262/#sec-getpromiseresolve
fn get_promise_resolve(vm: &Vm, constructor: Value) -> ThrowCompletionOr<Value> {
    assert!(constructor.is_constructor());

    // 1. Let promiseResolve be ? Get(promiseConstructor, "resolve").
    let promise_resolve = constructor.get(vm, &NAMES.resolve)?;

    // 2. If IsCallable(promiseResolve) is false, throw a TypeError exception.
    if !promise_resolve.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&promise_resolve]);
    }

    // 3. Return promiseResolve.
    Ok(promise_resolve)
}

/// Steps 1 to 9 of Promise.all, Promise.allSettled, Promise.any and Promise.race, which only differ in the operation
/// they perform.
fn promise_combinator(vm: &Vm, kind: CombinatorKind) -> ThrowCompletionOr<Value> {
    // 1. Let C be the this value.
    let constructor = Value::from_object(vm.this_value().to_object(vm)?);

    // 2. Let promiseCapability be ? NewPromiseCapability(C).
    let realm = vm.current_realm().expect("there is a current realm");
    let promise_capability =
        if let Some(result) = Promise::try_create_from_constructor(vm, realm, constructor.as_object()) {
            PromiseCapability::create_for_promise_without_resolving_functions(vm, realm, result)
        } else {
            new_promise_capability(vm, constructor)?
        };

    // 3. Let promiseResolve be Completion(GetPromiseResolve(C)).
    // 4. IfAbruptRejectPromise(promiseResolve, promiseCapability).
    let promise_resolve = try_or_reject!(vm, promise_capability, get_promise_resolve(vm, constructor));

    // 5. Let iteratorRecord be Completion(GetIterator(iterable, sync)).
    // 6. IfAbruptRejectPromise(iteratorRecord, promiseCapability).
    // 7. Let result be Completion(PerformPromiseAll(iteratorRecord, C, promiseCapability, promiseResolve)).
    // NB: get_iterator_values() handles GetIterator and IteratorClose for all four combinators.
    let result = PromiseCombinator::perform(
        vm,
        kind,
        vm.argument(0),
        constructor,
        promise_capability,
        promise_resolve,
    );

    // 8. If result is an abrupt completion, then
    //     b. IfAbruptRejectPromise(result, promiseCapability).
    try_or_reject!(vm, promise_capability, result);

    // 9. Return ? result.
    Ok(Value::from_object(promise_capability.promise()))
}

define_constructor!(PromiseConstructor, Promise, requires_new: "Promise");

impl PromiseConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 27.2.4.4 Promise.prototype, https://tc39.es/ecma262/#sec-promise.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().promise_prototype(vm)) }),
                method("all", raw_native!(PromiseConstructor::all), 1),
                method("allSettled", raw_native!(PromiseConstructor::all_settled), 1),
                method("any", raw_native!(PromiseConstructor::any), 1),
                method("race", raw_native!(PromiseConstructor::race), 1),
                method("reject", raw_native!(PromiseConstructor::reject), 1),
                method("resolve", RESOLVE_FUNCTION, 1),
                method("try", raw_native!(PromiseConstructor::try_), 1),
                method("withResolvers", raw_native!(PromiseConstructor::with_resolvers), 0),
                getter("@@species", SYMBOL_SPECIES_GETTER),
                length(1),
                string("name", "Promise"),
            ]),
        );
    }

    // 27.2.3.1 Promise ( executor ), https://tc39.es/ecma262/#sec-promise-executor
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("there is a current realm");

        let executor = vm.argument(0);

        // 2. If IsCallable(executor) is false, throw a TypeError exception.
        if !executor.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::PromiseExecutorNotAFunction, &[]);
        }

        // 3. Let promise be ? OrdinaryCreateFromConstructor(NewTarget, "%Promise.prototype%", « [[PromiseState]], [[PromiseResult]], [[PromiseFulfillReactions]], [[PromiseRejectReactions]], [[PromiseIsHandled]] »).
        // 4. Set promise.[[PromiseState]] to pending.
        // 5. Set promise.[[PromiseFulfillReactions]] to a new empty List.
        // 6. Set promise.[[PromiseRejectReactions]] to a new empty List.
        // 7. Set promise.[[PromiseIsHandled]] to false.
        // OPTIMIZATION: The intrinsic Promise constructor's "prototype" is a non-writable, non-configurable data
        //               property, so its promises get the premade shape of promises with %Promise.prototype%.
        let promise = if new_target == function.as_function_object_gc() {
            Promise::create(vm, realm)
        } else {
            ordinary_create_from_constructor_of(
                vm,
                realm,
                new_target,
                |intrinsics, vm| intrinsics.promise_prototype(vm),
                |defer_gc, prototype| Promise::new(defer_gc, vm, realm, prototype),
            )?
        };

        // 8. Let resolvingFunctions be CreateResolvingFunctions(promise).
        let resolving_functions = promise.create_resolving_functions(vm);

        // 9. Let completion be Completion(Call(executor, undefined, « resolvingFunctions.[[Resolve]], resolvingFunctions.[[Reject]] »)).
        let completion = call_function_object(
            vm,
            executor.as_function(),
            Value::UNDEFINED,
            &[
                Value::from_object(resolving_functions.resolve),
                Value::from_object(resolving_functions.reject),
            ],
        );

        // 10. If completion is an abrupt completion, then
        if let Err(throw) = completion {
            // a. Perform ? Call(resolvingFunctions.[[Reject]], undefined, « completion.[[Value]] »).
            call_function_object(vm, resolving_functions.reject, Value::UNDEFINED, &[throw.value()])?;
        }

        // 11. Return promise.
        Ok(promise.upcast())
    }

    // 27.2.4.1 Promise.all ( iterable ), https://tc39.es/ecma262/#sec-promise.all
    fn all(vm: &Vm) -> ThrowCompletionOr<Value> {
        promise_combinator(vm, CombinatorKind::All)
    }

    // 27.2.4.2 Promise.allSettled ( iterable ), https://tc39.es/ecma262/#sec-promise.allsettled
    fn all_settled(vm: &Vm) -> ThrowCompletionOr<Value> {
        promise_combinator(vm, CombinatorKind::AllSettled)
    }

    // 27.2.4.3 Promise.any ( iterable ), https://tc39.es/ecma262/#sec-promise.any
    fn any(vm: &Vm) -> ThrowCompletionOr<Value> {
        promise_combinator(vm, CombinatorKind::Any)
    }

    // 27.2.4.5 Promise.race ( iterable ), https://tc39.es/ecma262/#sec-promise.race
    fn race(vm: &Vm) -> ThrowCompletionOr<Value> {
        promise_combinator(vm, CombinatorKind::Race)
    }

    // 27.2.4.6 Promise.reject ( r ), https://tc39.es/ecma262/#sec-promise.reject
    fn reject(vm: &Vm) -> ThrowCompletionOr<Value> {
        let reason = vm.argument(0);

        // 1. Let C be the this value.
        let constructor = vm.this_value().to_object(vm)?;

        Self::reject_with_constructor(vm, constructor, reason)
    }

    fn reject_with_constructor(vm: &Vm, constructor: Gc<Object>, reason: Value) -> ThrowCompletionOr<Value> {
        // OPTIMIZATION: When the resolving functions cannot escape we can reject the promise directly.
        let realm = vm.current_realm().expect("there is a current realm");
        if let Some(promise) = Promise::try_create_from_constructor(vm, realm, constructor) {
            promise.reject(vm, reason);
            return Ok(Value::from_object(promise));
        }

        // 2. Let promiseCapability be ? NewPromiseCapability(C).
        let promise_capability = new_promise_capability(vm, Value::from_object(constructor))?;

        // 3. Perform ? Call(promiseCapability.[[Reject]], undefined, « r »).
        call_function_object(vm, promise_capability.reject(), Value::UNDEFINED, &[reason])?;

        // 4. Return promiseCapability.[[Promise]].
        Ok(Value::from_object(promise_capability.promise()))
    }

    // 27.2.4.7 Promise.resolve ( x ), https://tc39.es/ecma262/#sec-promise.resolve
    fn resolve(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let C be the this value.
        let constructor = vm.this_value();

        // 2. If Type(C) is not Object, throw a TypeError exception.
        if !constructor.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&constructor]);
        }

        // 3. Return ? PromiseResolve(C, x).
        Ok(Value::from_object(promise_resolve(vm, constructor.as_object(), value)?))
    }

    // 27.2.4.8 Promise.try ( callback, ...args ), https://tc39.es/ecma262/#sec-promise.try
    fn try_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let callback = vm.argument(0);

        // 1. Let ctor be the this value.
        let constructor = vm.this_value();

        // 2. If ctor is not an Object, throw a TypeError exception.
        if !constructor.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&constructor]);
        }

        // 3. Let status be Completion(Call(callback, undefined, args)).
        let status = with_arguments_after_the_first(vm, |args| call(vm, callback, Value::UNDEFINED, args));

        match status {
            // 4. If status is an abrupt completion, then
            Err(throw) => {
                // a. Let promiseCapability be ? NewPromiseCapability(ctor).
                // b. Perform ? Call(promiseCapability.[[Reject]], undefined, « status.[[Value]] »).
                // c. Return promiseCapability.[[Promise]].
                Self::reject_with_constructor(vm, constructor.as_object(), throw.value())
            }
            // 5. Else,
            Ok(value) => {
                // a. Return ? PromiseResolve(ctor, ! status).
                Ok(Value::from_object(promise_resolve(vm, constructor.as_object(), value)?))
            }
        }
    }

    // 27.2.4.9 Promise.withResolvers ( ), https://tc39.es/ecma262/#sec-promise.withResolvers
    fn with_resolvers(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        // 1. Let C be the this value.
        let constructor = vm.this_value();

        // 2. Let promiseCapability be ? NewPromiseCapability(C).
        let promise_capability = new_promise_capability(vm, constructor)?;

        // 3. Let obj be OrdinaryObjectCreate(%Object.prototype%).
        let object = Object::create_with_premade_shape(vm, realm.intrinsics().promise_with_resolvers_shape(vm));

        // 4. Perform ! CreateDataPropertyOrThrow(obj, "promise", promiseCapability.[[Promise]]).
        // 5. Perform ! CreateDataPropertyOrThrow(obj, "resolve", promiseCapability.[[Resolve]]).
        // 6. Perform ! CreateDataPropertyOrThrow(obj, "reject", promiseCapability.[[Reject]]).
        object.initialize_direct_values(&[
            Value::from_object(promise_capability.promise()),
            Value::from_object(promise_capability.resolve()),
            Value::from_object(promise_capability.reject()),
        ]);

        // 7. Return obj.
        Ok(Value::from_object(object))
    }
}
