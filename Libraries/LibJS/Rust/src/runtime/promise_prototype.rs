/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::Member;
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
use crate::runtime::promise::{
    FastPathCaller, Promise, PromiseState, as_promise, can_invoke_intrinsic_then, is_plain_promise_to_then,
    promise_resolve,
};
use crate::runtime::promise_capability::new_promise_capability;
use crate::runtime::promise_reaction::{PromiseReactionHandlers, PromiseReactionType, ReactionCapability};
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

define_prototype!(PromisePrototype);

const DISPLAY_NAME: &str = "Promise";

/// The behaviour of Promise.prototype.then, which is_original_then_function() recognizes.
pub(crate) static THEN_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::then);
/// Promise.prototype.catch, which JIT code calls through a runtime helper.
pub(crate) static CATCH_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::catch_);
/// Promise.prototype.finally, which JIT code calls through a runtime helper.
pub(crate) static FINALLY_FUNCTION: RawNativeFunctionPointer = raw_native!(PromisePrototype::finally);

/// PerformPromiseThen with a result promise whose resolving functions never escape.
fn then_with_result(
    vm: &Vm,
    result: Gc<Promise>,
    promise: Gc<Promise>,
    on_fulfilled: Value,
    on_rejected: Value,
) -> Value {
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
    Some(then_with_result(
        vm,
        Promise::create(vm, realm),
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
    if !can_invoke_intrinsic_then(vm, realm, &promise, caller) {
        return None;
    }
    Some(then_with_result(
        vm,
        Promise::create(vm, realm),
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
    if !can_invoke_intrinsic_then(vm, realm, &promise, caller) {
        return None;
    }
    let constructor = realm.intrinsics().promise_constructor(vm).upcast();
    let (then_finally, catch_finally) = finally_functions(vm, constructor, on_finally, Some(promise.state()));
    Some(then_with_result(
        vm,
        Promise::create(vm, realm),
        promise,
        then_finally,
        catch_finally,
    ))
}

/// Steps 5 and 6 of Promise.prototype.finally: thenFinally and catchFinally of onFinally and the constructor C.
fn finally_functions(
    vm: &Vm,
    constructor: Gc<FunctionObject>,
    on_finally: Value,
    state: Option<PromiseState>,
) -> (Value, Value) {
    // 5. If IsCallable(onFinally) is false, then
    if !on_finally.is_function() {
        // a. Let thenFinally be onFinally.
        // b. Let catchFinally be onFinally.
        return (on_finally, on_finally);
    }

    // 6. Else,
    // OPTIMIZATION: Only the builtin then of a settled promise can discard one of the handlers.
    let create = |reaction_type| {
        Value::from_object(NativeFunction::create_anonymous_closure(
            vm,
            Finally {
                constructor,
                on_finally,
                reaction_type,
            },
            1,
        ))
    };

    // a. Let thenFinallyClosure be a new Abstract Closure with parameters (value) that captures onFinally and C and performs the following steps when called:
    // b. Let thenFinally be CreateBuiltinFunction(thenFinallyClosure, 1, "", « »).
    let then_finally = if state == Some(PromiseState::Rejected) {
        Value::UNDEFINED
    } else {
        create(PromiseReactionType::Fulfill)
    };

    // c. Let catchFinallyClosure be a new Abstract Closure with parameters (reason) that captures onFinally and C and performs the following steps when called:
    // d. Let catchFinally be CreateBuiltinFunction(catchFinallyClosure, 1, "", « »).
    let catch_finally = if state == Some(PromiseState::Fulfilled) {
        Value::UNDEFINED
    } else {
        create(PromiseReactionType::Reject)
    };

    (then_finally, catch_finally)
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
        // OPTIMIZATION: See then_with_result().
        if let Some(result) = Promise::try_create_from_constructor(vm, realm, constructor.upcast()) {
            return Ok(then_with_result(vm, result, promise, on_fulfilled, on_rejected));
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
        let (then_finally, catch_finally) = finally_functions(vm, constructor, on_finally, None);

        // 7. Return ? Invoke(promise, "then", « thenFinally, catchFinally »).
        promise.invoke(vm, &NAMES.then, &[then_finally, catch_finally])
    }
}

/// Promise.prototype.finally: thenFinallyClosure and catchFinallyClosure
#[derive(Trace, Snapshot)]
pub(crate) struct Finally {
    #[snapshot("C")]
    constructor: Gc<FunctionObject>,
    #[snapshot("onFinally")]
    on_finally: Value,
    #[snapshot("what the promise did")]
    reaction_type: PromiseReactionType,
}

impl NativeClosure for Finally {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // i. Let result be ? Call(onFinally, undefined).
        let result = call(vm, self.on_finally, Value::UNDEFINED, &[])?;

        // ii. Let promise be ? PromiseResolve(C, result).
        let promise = promise_resolve(vm, self.constructor.upcast(), result)?;

        // OPTIMIZATION: With the builtin then and species, the fulfillment handler can keep the
        //               original completion directly in its reaction. A rejection still passes through.
        let realm = vm.current_realm().expect("there is a current realm");
        if let Some(promise) = promise.downcast::<Promise>()
            && can_invoke_intrinsic_then(vm, realm, &promise, FastPathCaller::Builtin)
        {
            let result = Promise::create(vm, realm);
            let handlers = PromiseReactionHandlers::FinallyContinuation {
                result: Member::new(result),
                reaction_type: self.reaction_type,
                value,
            };
            promise.perform_then_with(vm, handlers);
            return Ok(Value::from_object(result));
        }

        // iii. Let returnValue be a new Abstract Closure with no parameters that captures value and performs the following steps when called:
        // iv. Let valueThunk be CreateBuiltinFunction(returnValue, 0, "", « »).
        // iii. Let throwReason be a new Abstract Closure with no parameters that captures reason and performs the following steps when called:
        // iv. Let thrower be CreateBuiltinFunction(throwReason, 0, "", « »).
        let handler = NativeFunction::create_anonymous_closure(
            vm,
            FinallyContinuation {
                reaction_type: self.reaction_type,
                value,
            },
            0,
        );
        // v. Return ? Invoke(promise, "then", « valueThunk »).
        // v. Return ? Invoke(promise, "then", « thrower »).
        Value::from_object(promise).invoke(vm, &NAMES.then, &[Value::from_object(handler)])
    }
}

/// The value thunk and thrower of Promise.prototype.finally.
#[derive(Trace, Snapshot)]
pub(crate) struct FinallyContinuation {
    #[snapshot("what the promise did")]
    reaction_type: PromiseReactionType,
    #[snapshot("value or reason")]
    value: Value,
}

impl NativeClosure for FinallyContinuation {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        match self.reaction_type {
            // 1. Return value.
            PromiseReactionType::Fulfill => Ok(self.value),
            // 1. Return ThrowCompletion(reason).
            PromiseReactionType::Reject => {
                crate::embedding::completion::log_exception_if_enabled(vm, self.value);
                Err(Throw::new(self.value))
            }
        }
    }
}
