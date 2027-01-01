/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call, species_constructor};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{
    NativeClosure, NativeFunction, RawNativeFunction, RawNativeFunctionPointer, raw_native,
};
use crate::runtime::object::define_prototype;
use crate::runtime::promise::{FastPathCaller, Promise, as_promise, is_plain_promise_to_then, promise_resolve};
use crate::runtime::promise_capability::new_promise_capability;
use crate::runtime::promise_reaction::ReactionCapability;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use libgc_api::Trace;

define_prototype!(PromisePrototype);

const DISPLAY_NAME: &str = "Promise";

/// The behaviour of Promise.prototype.then, which is_original_then_function() recognizes.
pub(crate) static THEN_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::then);
/// Promise.prototype.catch, which JIT code calls through a runtime helper.
pub(crate) static CATCH_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::catch_);
/// Promise.prototype.finally, which JIT code calls through a runtime helper.
pub(crate) static FINALLY_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::finally);

/// PerformPromiseThen(promise, onFulfilled, onRejected, resultCapability) for the capability that
/// NewPromiseCapability(%Promise%) makes in `realm`, as Promise.prototype.then of `realm` takes it where
/// SpeciesConstructor gives %Promise%.
///
/// OPTIMIZATION: The resolving functions of the capability would never reach any script.
fn then_with_intrinsic_species(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: Gc<Promise>,
    on_fulfilled: Value,
    on_rejected: Value,
) -> Value {
    let result = Promise::create(vm, realm);
    promise.perform_then_with_callbacks(
        vm,
        on_fulfilled,
        on_rejected,
        Some(ReactionCapability::intrinsic(result)),
    );
    Value::from_object(result)
}

/// Promise.prototype.then of `realm` for a promise that is_plain_promise_to_then() holds for, whose SpeciesConstructor
/// gives %Promise% without running code. None, having done nothing, otherwise.
#[inline]
pub(crate) fn try_then(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: Gc<Promise>,
    on_fulfilled: Value,
    on_rejected: Value,
    caller: FastPathCaller,
) -> Option<Value> {
    if !is_plain_promise_to_then(vm, realm, &promise, caller) {
        return None;
    }
    Some(then_with_intrinsic_species(
        vm,
        realm,
        promise,
        on_fulfilled,
        on_rejected,
    ))
}

/// Promise.prototype.catch of `realm` for a promise that is_plain_promise_to_then() holds for, while
/// %Promise.prototype%.then is the builtin then of the realm, which Invoke(promise, "then", « undefined, onRejected »)
/// calls. None, having done nothing, otherwise.
#[inline]
pub(crate) fn try_catch(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: Gc<Promise>,
    on_rejected: Value,
    caller: FastPathCaller,
) -> Option<Value> {
    if !is_plain_promise_to_then(vm, realm, &promise, caller) || !caller.promise_then_is_unchanged(vm, realm) {
        return None;
    }
    Some(then_with_intrinsic_species(
        vm,
        realm,
        promise,
        Value::UNDEFINED,
        on_rejected,
    ))
}

/// Promise.prototype.finally of `realm` for a promise that is_plain_promise_to_then() holds for, while
/// %Promise.prototype%.then is the builtin then of the realm, which Invoke(promise, "then", « thenFinally, catchFinally »)
/// calls. None, having done nothing, otherwise.
#[inline]
pub(crate) fn try_finally(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: Gc<Promise>,
    on_finally: Value,
    caller: FastPathCaller,
) -> Option<Value> {
    if !is_plain_promise_to_then(vm, realm, &promise, caller) || !caller.promise_then_is_unchanged(vm, realm) {
        return None;
    }
    let constructor = realm.intrinsics().promise_constructor(vm).upcast();
    let (then_finally, catch_finally) = finally_functions(vm, constructor, on_finally);
    Some(then_with_intrinsic_species(
        vm,
        realm,
        promise,
        then_finally,
        catch_finally,
    ))
}

/// Steps 5 and 6 of Promise.prototype.finally: thenFinally and catchFinally of onFinally and the constructor C.
fn finally_functions(vm: &Vm, constructor: Gc<FunctionObject>, on_finally: Value) -> (Value, Value) {
    // 5. If IsCallable(onFinally) is false, then
    if !on_finally.is_function() {
        // a. Let thenFinally be onFinally.
        // b. Let catchFinally be onFinally.
        return (on_finally, on_finally);
    }

    // 6. Else,
    // a. Let thenFinallyClosure be a new Abstract Closure with parameters (value) that captures onFinally and C and performs the following steps when called:
    // b. Let thenFinally be CreateBuiltinFunction(thenFinallyClosure, 1, "", « »).
    let then_finally = NativeFunction::create_anonymous_closure(
        vm,
        ThenFinally {
            constructor,
            on_finally,
        },
        1,
    );

    // c. Let catchFinallyClosure be a new Abstract Closure with parameters (reason) that captures onFinally and C and performs the following steps when called:
    // d. Let catchFinally be CreateBuiltinFunction(catchFinallyClosure, 1, "", « »).
    let catch_finally = NativeFunction::create_anonymous_closure(
        vm,
        CatchFinally {
            constructor,
            on_finally,
        },
        1,
    );

    (Value::from_object(then_finally), Value::from_object(catch_finally))
}

impl PromisePrototype {
    pub fn is_original_then_function(vm: &Vm, value: Value) -> bool {
        if !value.is_object() {
            return false;
        }
        let Some(function) = value.as_object().downcast::<RawNativeFunction>() else {
            return false;
        };
        let (Some(native_function), Some(then)) = (function.native_function(vm), THEN_FUNCTION) else {
            return false;
        };
        core::ptr::fn_addr_eq(native_function, then)
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("then", THEN_FUNCTION, 2),
                method("catch", CATCH_FUNCTION, 1),
                method("finally", FINALLY_FUNCTION, 1),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().promise_constructor(vm))
                }),
                // 27.2.5.5 Promise.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-promise.prototype-@@tostringtag
                string("@@toStringTag", "Promise"),
            ]),
        );
    }

    // 27.2.5.4 Promise.prototype.then ( onFulfilled, onRejected ), https://tc39.es/ecma262/#sec-promise.prototype.then
    fn then(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        let on_fulfilled = vm.argument(0);
        let on_rejected = vm.argument(1);

        // 1. Let promise be the this value.
        // 2. If IsPromise(promise) is false, throw a TypeError exception.
        let promise = typed_this_object::<Promise>(vm, DISPLAY_NAME)?;

        // OPTIMIZATION: See try_then().
        if let Some(result) = try_then(vm, realm, promise, on_fulfilled, on_rejected, FastPathCaller::Builtin) {
            return Ok(result);
        }

        // 3. Let C be ? SpeciesConstructor(promise, %Promise%).
        let constructor = species_constructor(vm, &promise, realm.intrinsics().promise_constructor(vm).upcast())?;

        // 4. Let resultCapability be ? NewPromiseCapability(C).
        // 5. Return PerformPromiseThen(promise, onFulfilled, onRejected, resultCapability).
        // OPTIMIZATION: See then_with_intrinsic_species().
        if constructor == realm.intrinsics().promise_constructor(vm).upcast() {
            return Ok(then_with_intrinsic_species(
                vm,
                realm,
                promise,
                on_fulfilled,
                on_rejected,
            ));
        }
        let result_capability = new_promise_capability(vm, Value::from_object(constructor))?;
        Ok(promise.perform_then(vm, on_fulfilled, on_rejected, Some(result_capability)))
    }

    // 27.2.5.1 Promise.prototype.catch ( onRejected ), https://tc39.es/ecma262/#sec-promise.prototype.catch
    fn catch_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let on_rejected = vm.argument(0);

        // 1. Let promise be the this value.
        let this_value = vm.this_value();

        // OPTIMIZATION: See try_catch().
        let realm = vm.current_realm().expect("there is a current realm");
        if let Some(result) = as_promise(this_value)
            .and_then(|promise| try_catch(vm, realm, promise, on_rejected, FastPathCaller::Builtin))
        {
            return Ok(result);
        }

        // 2. Return ? Invoke(promise, "then", « undefined, onRejected »).
        this_value.invoke(vm, &NAMES.then, &[Value::UNDEFINED, on_rejected])
    }

    // 27.2.5.3 Promise.prototype.finally ( onFinally ), https://tc39.es/ecma262/#sec-promise.prototype.finally
    fn finally(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        let on_finally = vm.argument(0);

        // 1. Let promise be the this value.
        let promise = vm.this_value();

        // OPTIMIZATION: See try_finally().
        if let Some(result) =
            as_promise(promise).and_then(|promise| try_finally(vm, realm, promise, on_finally, FastPathCaller::Builtin))
        {
            return Ok(result);
        }

        // 2. If Type(promise) is not Object, throw a TypeError exception.
        if !promise.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&promise]);
        }

        // 3. Let C be ? SpeciesConstructor(promise, %Promise%).
        let constructor = species_constructor(
            vm,
            &promise.as_object(),
            realm.intrinsics().promise_constructor(vm).upcast(),
        )?;

        // 4. Assert: IsConstructor(C) is true.

        // 5. If IsCallable(onFinally) is false, then
        // 6. Else,
        let (then_finally, catch_finally) = finally_functions(vm, constructor, on_finally);

        // 7. Return ? Invoke(promise, "then", « thenFinally, catchFinally »).
        promise.invoke(vm, &NAMES.then, &[then_finally, catch_finally])
    }
}

/// Promise.prototype.finally: thenFinallyClosure
#[derive(Trace)]
struct ThenFinally {
    constructor: Gc<FunctionObject>,
    on_finally: Value,
}

impl NativeClosure for ThenFinally {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self {
            constructor,
            on_finally,
        } = *self;
        let value = vm.argument(0);

        // i. Let result be ? Call(onFinally, undefined).
        let result = call(vm, on_finally, Value::UNDEFINED, &[])?;

        // ii. Let promise be ? PromiseResolve(C, result).
        let promise = promise_resolve(vm, constructor.upcast(), result)?;

        // iii. Let returnValue be a new Abstract Closure with no parameters that captures value and performs the following steps when called:
        // iv. Let valueThunk be CreateBuiltinFunction(returnValue, 0, "", « »).
        let value_thunk = NativeFunction::create_anonymous_closure(vm, ValueThunk { value }, 0);

        // v. Return ? Invoke(promise, "then", « valueThunk »).
        Value::from_object(promise).invoke(vm, &NAMES.then, &[Value::from_object(value_thunk)])
    }
}

/// Promise.prototype.finally: catchFinallyClosure
#[derive(Trace)]
struct CatchFinally {
    constructor: Gc<FunctionObject>,
    on_finally: Value,
}

impl NativeClosure for CatchFinally {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self {
            constructor,
            on_finally,
        } = *self;
        let reason = vm.argument(0);

        // i. Let result be ? Call(onFinally, undefined).
        let result = call(vm, on_finally, Value::UNDEFINED, &[])?;

        // ii. Let promise be ? PromiseResolve(C, result).
        let promise = promise_resolve(vm, constructor.upcast(), result)?;

        // iii. Let throwReason be a new Abstract Closure with no parameters that captures reason and performs the following steps when called:
        // iv. Let thrower be CreateBuiltinFunction(throwReason, 0, "", « »).
        let thrower = NativeFunction::create_anonymous_closure(vm, Thrower { reason }, 0);

        // v. Return ? Invoke(promise, "then", « thrower »).
        Value::from_object(promise).invoke(vm, &NAMES.then, &[Value::from_object(thrower)])
    }
}

/// Promise.prototype.finally: returnValue
#[derive(Trace)]
struct ValueThunk {
    value: Value,
}

impl NativeClosure for ValueThunk {
    fn call(&self, _: &Vm) -> ThrowCompletionOr<Value> {
        let Self { value } = *self;
        // 1. Return value.
        Ok(value)
    }
}

/// Promise.prototype.finally: throwReason
#[derive(Trace)]
struct Thrower {
    reason: Value,
}

impl NativeClosure for Thrower {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self { reason } = *self;
        // 1. Return ThrowCompletion(reason).
        crate::embedding::completion::log_exception_if_enabled(vm, reason);
        Err(Throw::new(reason))
    }
}
