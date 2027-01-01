/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::{Member, NullableMember};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call_function_object, construct};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeClosure, NativeFunction};
use crate::runtime::promise::Promise;
use crate::runtime::promise_resolving_function::PromiseResolvingFunction;
use crate::runtime::realm::Realm;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::snapshot::expect;

// 27.2.1.1 PromiseCapability Records, https://tc39.es/ecma262/#sec-promisecapability-records
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "PromiseCapability", after = PromiseCapability::check_loaded)]
pub struct PromiseCapability {
    header: CellHeader,
    #[snapshot("[[Promise]]")]
    promise: Member<Object>,
    #[snapshot("[[Resolve]]")]
    resolve: NullableMember<FunctionObject>,
    #[snapshot("[[Reject]]")]
    reject: NullableMember<FunctionObject>,
    /// The realm of the resolving functions, for a capability that has not created them.
    #[snapshot("realm of the resolving functions that are not made yet")]
    realm: NullableMember<Realm>,
    /// [[AlreadyResolved]] until the resolving functions are created.
    #[snapshot("[[AlreadyResolved]] before the resolving functions were made")]
    already_resolved: Cell<bool>,
}

const _: () = assert!(size_of::<PromiseCapability>() == 32);

define_cell!(PromiseCapability, Other);

impl PromiseCapability {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let nothing_settles_it = "a PromiseCapability has nothing that settles its promise";
        if self.realm.is_null() {
            return expect(!self.resolve.is_null() && !self.reject.is_null(), nothing_settles_it);
        }
        let promise = self.promise().downcast::<Promise>();
        let promise = promise.ok_or_else(|| Refusal::damaged(nothing_settles_it))?;
        if self.was_resolved_directly() {
            return Ok(());
        }
        promise.check_loaded_is_unresolved()
    }

    pub fn create(
        vm: &Vm,
        promise: Gc<Object>,
        resolve: Gc<FunctionObject>,
        reject: Gc<FunctionObject>,
    ) -> Gc<PromiseCapability> {
        vm.heap().allocate(|_| PromiseCapability {
            header: CellHeader::for_class(Self::CLASS),
            promise: Member::new(promise),
            resolve: NullableMember::new(Some(resolve)),
            reject: NullableMember::new(Some(reject)),
            realm: NullableMember::new(None),
            already_resolved: Cell::new(false),
        })
    }

    /// OPTIMIZATION: A capability whose [[Resolve]] and [[Reject]] no script can reach does not need them to be functions,
    ///               so long as we create them before passing either to script or the host.
    pub fn create_for_promise_without_resolving_functions(
        vm: &Vm,
        realm: Gc<Realm>,
        promise: Gc<Promise>,
    ) -> Gc<PromiseCapability> {
        vm.heap().allocate(|_| PromiseCapability {
            header: CellHeader::for_class(Self::CLASS),
            promise: Member::new(promise.upcast()),
            resolve: NullableMember::new(None),
            reject: NullableMember::new(None),
            realm: NullableMember::new(Some(realm)),
            already_resolved: Cell::new(false),
        })
    }

    fn as_intrinsic(&self) -> Option<IntrinsicPromiseCapability> {
        let realm = self.realm.get()?;
        let promise = self
            .promise()
            .downcast::<Promise>()
            .expect("a capability without resolving functions has a Promise");
        Some(IntrinsicPromiseCapability { promise, realm })
    }

    pub(super) fn was_resolved_directly(&self) -> bool {
        self.already_resolved.get()
    }

    /// The iterator may have run jobs before exposing the functions to a custom then.
    /// In that case the pair must start out inactive, even if the promise is still pending.
    pub(super) fn materialize_resolving_functions(&self, vm: &Vm) {
        let Some(capability) = self.as_intrinsic() else { return };
        let pair = if self.was_resolved_directly() {
            PromiseResolvingFunction::create_pair(vm, capability.realm, None)
        } else {
            capability
                .promise
                .create_resolving_functions_in_realm(vm, capability.realm)
        };
        self.resolve.set(Some(pair.resolve));
        self.reject.set(Some(pair.reject));
        self.realm.set(None);
    }

    pub fn call_resolve(&self, vm: &Vm, resolution: Value) -> ThrowCompletionOr<Value> {
        match self.as_intrinsic() {
            Some(_) if self.already_resolved.replace(true) => Ok(Value::UNDEFINED),
            Some(capability) => capability.call_resolve(vm, resolution),
            None => call_function_object(vm, self.resolve(), Value::UNDEFINED, &[resolution]),
        }
    }

    pub fn call_reject(&self, vm: &Vm, reason: Value) -> ThrowCompletionOr<Value> {
        match self.as_intrinsic() {
            Some(_) if self.already_resolved.replace(true) => Ok(Value::UNDEFINED),
            Some(capability) => capability.call_reject(vm, reason),
            None => call_function_object(vm, self.reject(), Value::UNDEFINED, &[reason]),
        }
    }

    pub fn promise(&self) -> Gc<Object> {
        self.promise.get()
    }

    pub fn resolve(&self) -> Gc<FunctionObject> {
        self.resolve.get().expect("this capability has resolving functions")
    }

    pub fn reject(&self) -> Gc<FunctionObject> {
        self.reject.get().expect("this capability has resolving functions")
    }
}

/// A PromiseCapability Record of %Promise% whose [[Resolve]] and [[Reject]] nothing else can reach.
///
/// OPTIMIZATION: The resolving functions are only created when the host may look for the running one.
#[derive(Clone, Copy, Trace, Snapshot)]
pub struct IntrinsicPromiseCapability {
    #[snapshot("[[Promise]]")]
    promise: Gc<Promise>,
    #[snapshot("realm")]
    realm: Gc<Realm>,
}

impl IntrinsicPromiseCapability {
    pub(super) fn from_promise(promise: Gc<Promise>) -> Self {
        Self {
            promise,
            realm: promise.shape().realm(),
        }
    }

    pub fn new(vm: &Vm, realm: Gc<Realm>) -> Self {
        Self {
            promise: Promise::create(vm, realm),
            realm,
        }
    }

    pub fn promise(&self) -> Gc<Promise> {
        self.promise
    }

    pub fn call_resolve(&self, vm: &Vm, resolution: Value) -> ThrowCompletionOr<Value> {
        // NB: Resolving the promise only rejects it right away with the promise itself, or when getting "then" throws.
        let may_reject = resolution.is_object()
            && (resolution == Value::from_object(self.promise)
                || special_property_cache::known(&resolution.as_object(), SpecialPropertyKey::Then).is_none());
        if self.needs_resolving_functions(vm, may_reject) {
            let resolve = self.promise.create_resolving_functions_in_realm(vm, self.realm).resolve;
            return call_function_object(vm, resolve, Value::UNDEFINED, &[resolution]);
        }
        self.promise.resolve(vm, resolution);
        Ok(Value::UNDEFINED)
    }

    pub fn call_reject(&self, vm: &Vm, reason: Value) -> ThrowCompletionOr<Value> {
        if self.needs_resolving_functions(vm, true) {
            let reject = self.promise.create_resolving_functions_in_realm(vm, self.realm).reject;
            return call_function_object(vm, reject, Value::UNDEFINED, &[reason]);
        }
        self.promise.reject(vm, reason);
        Ok(Value::UNDEFINED)
    }

    fn needs_resolving_functions(&self, vm: &Vm, may_reject: bool) -> bool {
        vm.current_realm() != Some(self.realm) || (may_reject && !self.promise.is_handled())
    }
}

// 27.2.1.1.1 IfAbruptRejectPromise ( value, capability ), https://tc39.es/ecma262/#sec-ifabruptrejectpromise
/// TRY_OR_REJECT(vm, capability, expression), for a function that returns ThrowCompletionOr<Value>.
macro_rules! try_or_reject {
    ($vm:expr, $capability:expr, $expression:expr) => {
        match $expression {
            Ok(value) => value,
            // 1. If value is an abrupt completion, then
            Err(throw) => {
                let throw: $crate::runtime::completion::Throw = throw;
                // a. Perform ? Call(capability.[[Reject]], undefined, « value.[[Value]] »).
                $capability.call_reject($vm, throw.value())?;

                // b. Return capability.[[Promise]].
                return Ok($crate::layout::value::Value::from_object($capability.promise()));
            }
        }
        // 2. Else if value is a Completion Record, set value to value.[[Value]].
    };
}

// 27.2.1.1.1 IfAbruptRejectPromise ( value, capability ), https://tc39.es/ecma262/#sec-ifabruptrejectpromise
/// TRY_OR_MUST_REJECT(vm, capability, expression), for a function that returns the capability's promise, and whose
/// capability's reject function cannot throw.
macro_rules! try_or_must_reject {
    ($vm:expr, $capability:expr, $expression:expr) => {
        match $expression {
            Ok(value) => value,
            // 1. If value is an abrupt completion, then
            Err(throw) => {
                let throw: $crate::runtime::completion::Throw = throw;
                // a. Perform ? Call(capability.[[Reject]], undefined, « value.[[Value]] »).
                $crate::runtime::completion::Must::must($capability.call_reject($vm, throw.value()));

                // b. Return capability.[[Promise]].
                return $capability.promise();
            }
        }
        // 2. Else if value is a Completion Record, set value to value.[[Value]].
    };
}

pub(crate) use {try_or_must_reject, try_or_reject};

/// The Record { [[Resolve]], [[Reject]] } the executor of NewPromiseCapability fills in.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "ResolvingFunctions")]
pub(crate) struct ResolvingFunctions {
    header: CellHeader,
    #[snapshot("[[Resolve]]")]
    resolve: Cell<Value>,
    #[snapshot("[[Reject]]")]
    reject: Cell<Value>,
}

define_cell!(ResolvingFunctions, Other);

// 27.2.1.5 NewPromiseCapability ( C ), https://tc39.es/ecma262/#sec-newpromisecapability
pub fn new_promise_capability(vm: &Vm, constructor: Value) -> ThrowCompletionOr<Gc<PromiseCapability>> {
    let realm = vm.current_realm().expect("there is a current realm");

    // 1. If IsConstructor(C) is false, throw a TypeError exception.
    if !constructor.is_constructor() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor]);
    }

    // 2. NOTE: C is assumed to be a constructor function that supports the parameter conventions of the Promise constructor (see 27.2.3.1).

    // OPTIMIZATION: If only the built-in constructor would see the executor, make the capability directly.
    if let Some(promise) = Promise::try_create_from_constructor(vm, realm, constructor.as_object()) {
        let resolving_functions = promise.create_resolving_functions(vm);
        return Ok(PromiseCapability::create(
            vm,
            promise.upcast(),
            resolving_functions.resolve,
            resolving_functions.reject,
        ));
    }

    // 3. Let resolvingFunctions be the Record { [[Resolve]]: undefined, [[Reject]]: undefined }.
    let resolving_functions = vm.heap().allocate(|_| ResolvingFunctions {
        header: CellHeader::for_class(ResolvingFunctions::CLASS),
        resolve: Cell::new(Value::UNDEFINED),
        reject: Cell::new(Value::UNDEFINED),
    });

    // 4. Let executorClosure be a new Abstract Closure with parameters (resolve, reject) that captures resolvingFunctions and performs the following steps when called:
    // 5. Let executor be CreateBuiltinFunction(executorClosure, 2, "", « »).
    let executor = NativeFunction::create_anonymous_closure(vm, CapabilitiesExecutor { resolving_functions }, 2);

    // 6. Let promise be ? Construct(C, « executor »).
    let promise = construct(vm, constructor.as_function(), &[Value::from_object(executor)], None)?;

    //  7. If IsCallable(resolvingFunctions.[[Resolve]]) is false, throw a TypeError exception.
    let resolve = resolving_functions.resolve.get();
    if !resolve.is_function() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAFunction,
            &[&"Promise capability resolve value"],
        );
    }

    // 8. If IsCallable(resolvingFunctions.[[Reject]]) is false, throw a TypeError exception.
    let reject = resolving_functions.reject.get();
    if !reject.is_function() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAFunction,
            &[&"Promise capability reject value"],
        );
    }

    // 9. Return the PromiseCapability Record { [[Promise]]: promise, [[Resolve]]: resolvingFunctions.[[Resolve]], [[Reject]]: resolvingFunctions.[[Reject]] }.
    Ok(PromiseCapability::create(
        vm,
        promise,
        resolve.as_function(),
        reject.as_function(),
    ))
}

/// NewPromiseCapability: executorClosure
#[derive(Trace, Snapshot)]
pub(crate) struct CapabilitiesExecutor {
    #[snapshot("resolvingFunctions")]
    resolving_functions: Gc<ResolvingFunctions>,
}

impl NativeClosure for CapabilitiesExecutor {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self { resolving_functions } = *self;
        let resolve = vm.argument(0);
        let reject = vm.argument(1);

        // No idea what other engines say here.
        // a. If promiseCapability.[[Resolve]] is not undefined, throw a TypeError exception.
        if !resolving_functions.resolve.get().is_undefined() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::GetCapabilitiesExecutorCalledMultipleTimes,
                &[],
            );
        }

        // b. If promiseCapability.[[Reject]] is not undefined, throw a TypeError exception.
        if !resolving_functions.reject.get().is_undefined() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::GetCapabilitiesExecutorCalledMultipleTimes,
                &[],
            );
        }

        // c. Set promiseCapability.[[Resolve]] to resolve.
        resolving_functions.resolve.set(resolve);

        // d. Set promiseCapability.[[Reject]] to reject.
        resolving_functions.reject.set(reject);

        // e. Return undefined.
        Ok(Value::UNDEFINED)
    }
}
