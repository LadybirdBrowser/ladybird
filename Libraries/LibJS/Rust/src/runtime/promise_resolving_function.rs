/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::NullableMember;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{
    NATIVE_FUNCTION_METHODS, NATIVE_FUNCTION_VIRTUAL_METHODS, NativeFunction, NativeFunctionMethods,
};
use crate::runtime::object::{ObjectMethods, allocate_object};
use crate::runtime::promise::{Promise, PromiseState, ResolvingFunctions, ThenCallTiming};
use crate::runtime::realm::Realm;
use crate::snapshot::expect;

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "PromiseResolvingFunction", after = PromiseResolvingFunction::check_loaded)]
pub struct PromiseResolvingFunction {
    base: NativeFunction,
    /// Only the resolve function holds the promise. The first call to either function takes it.
    #[snapshot("[[Promise]], unless [[AlreadyResolved]]")]
    promise: NullableMember<Promise>,
    /// Only the reject function holds the resolve function.
    #[snapshot("the resolve function, for a reject function")]
    resolve_function: NullableMember<PromiseResolvingFunction>,
}

const _: () = assert!(size_of::<PromiseResolvingFunction>() == 80);

static PROMISE_RESOLVING_FUNCTION_VIRTUAL_METHODS: NativeFunctionMethods = NativeFunctionMethods {
    call: PromiseResolvingFunction::call,
    // NB: An embedder resolves a promise as a step that cannot throw, and it can do so at any stack depth. What these
    //     steps run of script, a "then" getter, is a checked call of its own, and its error rejects the promise.
    ignores_stack_space_limit: true,
    ..NATIVE_FUNCTION_VIRTUAL_METHODS
};

static PROMISE_RESOLVING_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    native_function: Some(&PROMISE_RESOLVING_FUNCTION_VIRTUAL_METHODS),
    ..NATIVE_FUNCTION_METHODS
};

define_cell!(
    PromiseResolvingFunction,
    Object,
    extends: [NativeFunction, FunctionObject, Object],
    methods: PROMISE_RESOLVING_FUNCTION_METHODS
);

impl PromiseResolvingFunction {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let resolve_function = self.resolve_function.get();
        expect(
            resolve_function.is_none_or(|resolve| self.promise.is_null() && resolve.resolve_function.is_null()),
            "the function that rejects a promise does not go by the one that resolves it",
        )?;
        let promise = self.promise.get();
        expect(
            promise.is_none_or(|promise| promise.state() == PromiseState::Pending),
            "a promise is settled, and its resolving functions were not called yet",
        )
    }

    // 27.2.1.3 CreateResolvingFunctions ( promise ), https://tc39.es/ecma262/#sec-createresolvingfunctions
    /// Pass None for a pair that has already resolved its promise.
    pub(super) fn create_pair(vm: &Vm, realm: Gc<Realm>, promise: Option<Gc<Promise>>) -> ResolvingFunctions {
        let create = |promise, resolve_function| {
            allocate_object(vm, |_| Self {
                base: NativeFunction::new_anonymous(vm, Self::CLASS, realm, 1),
                promise: NullableMember::new(promise),
                resolve_function: NullableMember::new(resolve_function),
            })
        };

        // 1. Let alreadyResolved be the Record { [[Value]]: false }.
        // NB: The promise slot of the resolve function doubles as [[AlreadyResolved]]. The reject function
        //     keeps the resolve function alive and takes the promise from the same slot.

        // 2. Let stepsResolve be the algorithm steps defined in Promise Resolve Functions.
        // 3. Let lengthResolve be the number of non-optional parameters of the function definition in Promise Resolve Functions.
        // 4. Let resolve be CreateBuiltinFunction(stepsResolve, lengthResolve, "", « [[Promise]], [[AlreadyResolved]] »).
        // 5. Set resolve.[[Promise]] to promise.
        // 6. Set resolve.[[AlreadyResolved]] to alreadyResolved.

        let resolve_function = create(promise, None);

        // 7. Let stepsReject be the algorithm steps defined in Promise Reject Functions.
        // 8. Let lengthReject be the number of non-optional parameters of the function definition in Promise Reject Functions.
        // 9. Let reject be CreateBuiltinFunction(stepsReject, lengthReject, "", « [[Promise]], [[AlreadyResolved]] »).
        // 10. Set reject.[[Promise]] to promise.
        // 11. Set reject.[[AlreadyResolved]] to alreadyResolved.

        let reject_function = create(None, Some(resolve_function));

        // 12. Return the Record { [[Resolve]]: resolve, [[Reject]]: reject }.
        ResolvingFunctions {
            resolve: resolve_function.upcast(),
            reject: reject_function.upcast(),
        }
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the call of a native function returns a completion"
    )]
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let function: &PromiseResolvingFunction = cast_ref(function);
        Ok(match function.resolve_function.get() {
            Some(resolve) => resolve.reject(vm, vm.argument(0)),
            None => function.resolve(vm, vm.argument(0)),
        })
    }

    // 27.2.1.3.2 Promise Resolve Functions, https://tc39.es/ecma262/#sec-promise-resolve-functions
    fn resolve(&self, vm: &Vm, resolution: Value) -> Value {
        // 1. Let F be the active function object.
        // 2. Assert: F has a [[Promise]] internal slot whose value is an Object.
        // 3. Let promise be F.[[Promise]].

        // 4. Let alreadyResolved be F.[[AlreadyResolved]].
        // 5. If alreadyResolved.[[Value]] is true, return undefined.
        // 6. Set alreadyResolved.[[Value]] to true.
        let Some(promise) = self.take_promise() else {
            return Value::UNDEFINED;
        };

        // NB: PerformPromiseResolution performs steps 7 to 16.
        promise.perform_promise_resolution(vm, resolution, ThenCallTiming::Sync);
        Value::UNDEFINED
    }

    // 27.2.1.3.1 Promise Reject Functions, https://tc39.es/ecma262/#sec-promise-reject-functions
    fn reject(&self, vm: &Vm, reason: Value) -> Value {
        // NB: An exception that rejects a promise is no longer thrown, even when the promise is already resolved.
        vm.forget_throw_site_of(reason);

        // 1. Let F be the active function object.
        // 2. Assert: F has a [[Promise]] internal slot whose value is an Object.
        // 3. Let promise be F.[[Promise]].

        // 4. Let alreadyResolved be F.[[AlreadyResolved]].
        // 5. If alreadyResolved.[[Value]] is true, return undefined.
        // 6. Set alreadyResolved.[[Value]] to true.
        let Some(promise) = self.take_promise() else {
            return Value::UNDEFINED;
        };

        // 7. Perform RejectPromise(promise, reason).
        promise.reject(vm, reason);

        // 8. Return undefined.
        Value::UNDEFINED
    }

    /// OPTIMIZATION: Resolving with a primitive cannot call a getter or reject. When the realm
    ///               stays the same, this needs no execution context of its own.
    #[cfg(feature = "jit")]
    pub(crate) fn try_resolve_primitive(&self, vm: &Vm, resolution: Value) -> Option<Value> {
        if resolution.is_object() || !self.resolve_function.is_null() || vm.current_realm() != Some(self.base.realm()) {
            return None;
        }
        Some(self.resolve(vm, resolution))
    }

    /// Taking the promise sets the shared [[AlreadyResolved]] to true.
    pub(super) fn take_promise(&self) -> Option<Gc<Promise>> {
        debug_assert!(self.resolve_function.is_null());
        self.promise.take()
    }
}
