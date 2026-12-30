/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ops::Deref;

use ak::Utf16String;
use libgc_api::Trace;

use crate::embedding::host::host_object::host_object_has_impure_lookup_internal_methods;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::heap_function::create_heap_function;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::{NullableMember, RecordedCell};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::TypeError;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::module_namespace_object::ModuleNamespaceObject;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability};
use crate::runtime::promise_jobs::{
    PromiseJob, ThenAction, create_promise_resolve_thenable_job, perform_promise_resolve_thenable, run_as_job_callback,
};
use crate::runtime::promise_reaction::{PromiseReaction, PromiseReactionHandlers, PromiseReactionType, ThenFunctions};
use crate::runtime::promise_resolving_function::PromiseResolvingFunction;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::Shape;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::runtime::value::same_value;

// 27.2.4.7.1 PromiseResolve ( C, x ), https://tc39.es/ecma262/#sec-promise-resolve
pub fn promise_resolve(vm: &Vm, constructor: Gc<Object>, value: Value) -> ThrowCompletionOr<Gc<Object>> {
    let realm = vm.current_realm().expect("there is a current realm");

    // OPTIMIZATION: See try_promise_resolve().
    if let Some(promise) = try_promise_resolve(
        vm,
        realm,
        Value::from_object(constructor),
        value,
        FastPathCaller::Builtin,
    ) {
        return Ok(promise);
    }

    // 1. If IsPromise(x) is true, then
    if value.is_object()
        && let Some(promise) = value.as_object().downcast::<Promise>()
    {
        // a. Let xConstructor be ? Get(x, "constructor").
        let value_constructor = special_property_cache::get(vm, &value.as_object(), SpecialPropertyKey::Constructor)?;

        // b. If SameValue(xConstructor, C) is true, return x.
        if same_value(value_constructor, Value::from_object(constructor)) {
            return Ok(promise.upcast());
        }
    }

    // OPTIMIZATION: The resolving functions of the capability of an intrinsic Promise do not escape, so the promise is
    //               created and resolved directly instead of allocating them.
    if constructor == realm.intrinsics().promise_constructor(vm).upcast() {
        let promise = Promise::create(vm, realm);
        promise.resolve(vm, value);
        return Ok(promise.upcast());
    }

    // 2. Let promiseCapability be ? NewPromiseCapability(C).
    let promise_capability = new_promise_capability(vm, Value::from_object(constructor))?;

    // 3. Perform ? Call(promiseCapability.[[Resolve]], undefined, « x »).
    call_function_object(vm, promise_capability.resolve(), Value::UNDEFINED, &[value])?;

    // 4. Return promiseCapability.[[Promise]].
    Ok(promise_capability.promise())
}

/// Who takes a fast path of promises.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FastPathCaller {
    /// A builtin, in its native frame, which may start watching the intrinsics of its realm.
    Builtin,
    /// A JIT helper, which runs in the frame of the code that calls the builtin, and only asks what the realm knows of
    /// its intrinsics: starting to watch them changes their shapes, and helpers make no shapes. Neither may it make the
    /// shape of new promises.
    JitHelper,
}

impl FastPathCaller {
    #[inline]
    fn promise_species_is_unchanged(self, vm: &Vm, realm: Gc<Realm>) -> bool {
        match self {
            FastPathCaller::Builtin => realm_watchpoints::promise_species_is_unchanged(vm, realm),
            FastPathCaller::JitHelper => realm_watchpoints::promise_species_is_known_unchanged(realm),
        }
    }

    #[inline]
    pub(crate) fn promise_then_is_unchanged(self, vm: &Vm, realm: Gc<Realm>) -> bool {
        match self {
            FastPathCaller::Builtin => realm_watchpoints::promise_then_is_unchanged(vm, realm),
            FastPathCaller::JitHelper => realm_watchpoints::promise_then_is_known_unchanged(realm),
        }
    }

    /// A new promise of the realm, which a JIT helper only makes once the realm has the shape of new promises.
    #[inline]
    fn new_promise(self, vm: &Vm, realm: Gc<Realm>) -> Option<Gc<Promise>> {
        if self == FastPathCaller::JitHelper {
            realm.intrinsics().new_promise_shape_if_created()?;
        }
        Some(Promise::create(vm, realm))
    }
}

/// Whether `promise` has the shape that `realm` gives new promises, while SpeciesConstructor(promise, %Promise%) gives
/// %Promise% for promises of the realm without an own constructor. That shape has no own properties and
/// %Promise.prototype% as its prototype, so Get of the promise's "constructor" and "then" run no code.
#[inline]
pub(crate) fn is_plain_promise(vm: &Vm, realm: Gc<Realm>, promise: &Promise, caller: FastPathCaller) -> bool {
    // NB: Cheapest test first.
    Some(promise.shape()) == realm.intrinsics().new_promise_shape_if_created()
        && caller.promise_species_is_unchanged(vm, realm)
}

/// is_plain_promise() of a promise that PerformPromiseThen adds reactions to. A JIT helper declines a rejected promise
/// that nothing has handled: PerformPromiseThen performs HostPromiseRejectionTracker(promise, "handle") for it, which
/// looks at the running execution context, and that is not the builtin's without its native frame.
#[inline]
pub(crate) fn is_plain_promise_to_then(vm: &Vm, realm: Gc<Realm>, promise: &Promise, caller: FastPathCaller) -> bool {
    is_plain_promise(vm, realm, promise, caller)
        && !(caller == FastPathCaller::JitHelper && promise.state() == PromiseState::Rejected && !promise.is_handled())
}

/// The promise `value` is, if it is one.
#[inline]
pub(crate) fn as_promise(value: Value) -> Option<Gc<Promise>> {
    if !value.is_object() {
        return None;
    }
    value.as_object().downcast::<Promise>()
}

/// PromiseResolve(C, x) where C is %Promise% of `realm` and the steps run no code: x itself for a promise that
/// is_plain_promise() holds for, whose constructor is C, else a new promise fulfilled with x, for a primitive x and an
/// object whose "then" the special property cache knows is no function. None, having done nothing, otherwise.
#[inline(always)]
pub(crate) fn try_promise_resolve(
    vm: &Vm,
    realm: Gc<Realm>,
    constructor: Value,
    value: Value,
    caller: FastPathCaller,
) -> Option<Gc<Object>> {
    if !constructor.is_object() || constructor.as_object() != realm.intrinsics().promise_constructor(vm).upcast() {
        return None;
    }
    if value.is_object() {
        let object = value.as_object();
        if let Some(promise) = object.downcast::<Promise>() {
            return is_plain_promise(vm, realm, &promise, caller).then(|| promise.upcast());
        }
        if special_property_cache::known(&object, SpecialPropertyKey::Then).is_none_or(|then| then.is_function()) {
            return None;
        }
    }
    let promise = caller.new_promise(vm, realm)?;
    promise.fulfill_without_reactions(value);
    Some(promise.upcast())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyAccessKind {
    Any,
    Set,
    Get,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThenCallTiming {
    Sync,
    Deferred,
}

// PropertyAccessCouldRunUserCode ( o, propertyKey, kind ), https://tc39.es/proposal-thenable-curtailment/#sec-has-property-which-could-run-user-code
pub fn property_access_could_run_user_code(
    vm: &Vm,
    mut object: Gc<Object>,
    property_key: &PropertyKey,
    kind: PropertyAccessKind,
) -> bool {
    loop {
        // 1. Assert: The following steps do not run user code.

        // 2. If o has the [[GetPrototypeOf]] and [[GetOwnProperty]] internal methods as defined in 10.5, return true.
        if object.is_proxy_object() {
            return true;
        }

        // 3. If o has the [[GetPrototypeOf]] and [[GetOwnProperty]] internal methods as defined in 10.4.6, return true.
        if object.is::<ModuleNamespaceObject>() {
            return true;
        }

        // 4. If HostObjectHasImpureLookupInternalMethods(o) is true, return true.
        if host_object_has_impure_lookup_internal_methods(&object) {
            return true;
        }

        // 5. Let desc be ! o.[[GetOwnProperty]](propertyKey).
        let descriptor = object.internal_get_own_property(vm, property_key).must();

        // 6. If desc is not undefined, then
        if let Some(descriptor) = descriptor {
            // a. If IsAccessorDescriptor(desc) is true, then
            if descriptor.is_accessor_descriptor() {
                // i. If kind is either any or get, and desc.[[Get]] is not undefined, return true.
                if matches!(kind, PropertyAccessKind::Any | PropertyAccessKind::Get)
                    && matches!(descriptor.get, Some(Some(_)))
                {
                    return true;
                }

                // ii. If kind is either any or set, and desc.[[Set]] is not undefined, return true.
                if matches!(kind, PropertyAccessKind::Any | PropertyAccessKind::Set)
                    && matches!(descriptor.set, Some(Some(_)))
                {
                    return true;
                }
            }

            // b. Return false.
            return false;
        }

        // 7. Let proto be ! o.[[GetPrototypeOf]]().
        let prototype = object.internal_get_prototype_of(vm).must();

        // 8. If proto is null, return false.
        let Some(prototype) = prototype else {
            return false;
        };

        // 9. Return PropertyAccessCouldRunUserCode(proto, propertyKey, kind).
        object = prototype;
    }
}

// RequiresDeferredPromiseResolution ( value ), https://tc39.es/proposal-thenable-curtailment/#sec-requires-deferred-promise-resolution
fn requires_deferred_promise_resolution(vm: &Vm, value: Value) -> bool {
    // 1. If value is not an Object, return false.
    if !value.is_object() {
        return false;
    }
    let object = value.as_object();

    // OPTIMIZATION: The special property cache only knows what Get gives without running code.
    if let Some(then_value) = special_property_cache::known(&object, SpecialPropertyKey::Then) {
        return then_value.is_function();
    }

    // 2. If PropertyAccessCouldRunUserCode(value, "then", get) is true, return true.
    if property_access_could_run_user_code(vm, object, &NAMES.then, PropertyAccessKind::Get) {
        return true;
    }

    // 3. Let thenValue be ! Get(value, "then").
    // AD-HOC: Get throws when it runs out of native stack. The deferred steps then perform it again.
    let Ok(then_value) = special_property_cache::get(vm, &object, SpecialPropertyKey::Then) else {
        return true;
    };

    // 4. If IsCallable(thenValue) is true, return true.
    // 5. Return false.
    then_value.is_function()
}

// SafePromiseResolve ( promiseCapability, resolution ), https://tc39.es/proposal-thenable-curtailment/#sec-safe-promise-resolve
pub fn safe_promise_resolve(
    vm: &Vm,
    promise_capability: Gc<PromiseCapability>,
    resolution: Value,
) -> ThrowCompletionOr<Value> {
    // 1. If RequiresDeferredPromiseResolution(resolution) is false, then
    if !requires_deferred_promise_resolution(vm, resolution) {
        // a. Return ? Call(promiseCapability.[[Resolve]], undefined, « resolution »).
        return call_function_object(vm, promise_capability.resolve(), Value::UNDEFINED, &[resolution]);
    }

    // 2. Let promise be promiseCapability.[[Promise]].
    let promise = promise_capability
        .promise()
        .downcast::<Promise>()
        .expect("the capability has a Promise");

    // 3. Let deferredSteps be a new Abstract Closure that captures promise and resolution and performs the following steps when called:
    let active_script_or_module = vm.get_active_script_or_module();
    let deferred_steps = create_heap_function(
        vm,
        (promise, resolution, active_script_or_module),
        |vm, &(promise, resolution, active_script_or_module)| {
            // NB: The job calls deferredThen with HostCallJobCallback.
            run_as_job_callback(vm, Some(promise.shape().realm()), active_script_or_module, || {
                // a. Perform ? PerformPromiseResolution(promise, resolution, deferred).
                promise.perform_promise_resolution(vm, resolution, ThenCallTiming::Deferred);
            });

            // b. Return undefined.
            Ok(Value::UNDEFINED)
        },
    );

    // 4. Let deferredThen be CreateBuiltinFunction(deferredSteps, 0, "", « »).
    // 5. Let wrapper be OrdinaryObjectCreate(null).
    // 6. Perform ! CreateDataPropertyOrThrow(wrapper, "then", deferredThen).
    // 7. Return ? Call(promiseCapability.[[Resolve]], undefined, « wrapper »).
    // AD-HOC: Resolving promise with wrapper marks promiseCapability as already resolved and enqueues a job that
    //         performs deferredSteps. We do both directly, because an embedder may resolve a promise outside of script,
    //         where there is no current realm and HostMakeJobCallback has no state to capture.
    let resolve_function = promise_capability
        .resolve()
        .downcast::<PromiseResolvingFunction>()
        .expect("the capability has the resolve function of a Promise");
    if resolve_function.mark_already_resolved() {
        vm.host_enqueue_promise_job()(vm, PromiseJob::Function(deferred_steps), Some(promise.shape().realm()));
    }
    Ok(Value::UNDEFINED)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectionOperation {
    Reject,
    Handle,
}

/// The Record { [[Resolve]], [[Reject]] } CreateResolvingFunctions returns.
pub struct ResolvingFunctions {
    pub resolve: Gc<FunctionObject>,
    pub reject: Gc<FunctionObject>,
}

// 27.2 Promise Objects, https://tc39.es/ecma262/#sec-promise-objects
#[repr(C)]
#[derive(Trace)]
pub struct Promise {
    base: Object,
    // 27.2.6 Properties of Promise Instances, https://tc39.es/ecma262/#sec-properties-of-promise-instances
    state: Cell<PromiseState>, // [[PromiseState]]
    is_handled: Cell<bool>,    // [[PromiseIsHandled]]
    /// Whether something may resolve the promise: resolving functions CreateResolvingFunctions made for it, or the
    /// direct resolve() of a promise nothing else resolves.
    has_resolver: Cell<bool>,
    /// [[PromiseFulfillReactions]] and [[PromiseRejectReactions]], as a list that starts at the reactions added last.
    reactions: NullableMember<PromiseReaction>,
    result: RecordedCell<Value>, // [[PromiseResult]]
}

const _: () = assert!(size_of::<Promise>() == 48);

define_cell!(Promise, Object, extends: [Object]);

impl Deref for Promise {
    type Target = Object;

    fn deref(&self) -> &Object {
        &self.base
    }
}

impl Promise {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Promise> {
        let shape = realm.intrinsics().new_promise_shape(vm);
        // NB: Promises have nothing to initialize.
        allocate_object(vm, |_| Promise::new_with_shape(shape))
    }

    pub fn new(_: &DeferGc<'_>, vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Promise {
        Self::new_with_shape(Object::shape_for_new_object_with_prototype(vm, realm, Some(prototype)))
    }

    fn new_with_shape(shape: Gc<Shape>) -> Promise {
        Promise {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            state: Cell::new(PromiseState::Pending),
            is_handled: Cell::new(false),
            has_resolver: Cell::new(false),
            reactions: NullableMember::null(),
            result: RecordedCell::new(Value::UNDEFINED),
        }
    }

    pub fn as_gc(&self) -> Gc<Promise> {
        Gc::from_ref(self)
    }

    pub fn state(&self) -> PromiseState {
        self.state.get()
    }

    pub fn result(&self) -> Value {
        self.result.get()
    }

    pub fn is_handled(&self) -> bool {
        self.is_handled.get()
    }

    pub fn set_is_handled(&self) {
        self.is_handled.set(true);
    }

    /// Sets [[PromiseIsHandled]] to true, first telling the host when that handles a rejection, as PerformPromiseThen
    /// does when it adds a reaction to a settled promise.
    pub fn mark_handled(&self, vm: &Vm) {
        if self.state() == PromiseState::Rejected && !self.is_handled() {
            vm.host_promise_rejection_tracker()(vm, self.as_gc(), RejectionOperation::Handle);
        }
        self.set_is_handled();
    }

    /// Adds reactions to a pending promise as PerformPromiseThen does, but leaves [[PromiseIsHandled]] as it was, for a
    /// host that watches the promise without being a handler that script of the promise's realm added, so that the
    /// host still reports a rejection of the promise that has no other handler.
    pub fn perform_then_on_pending_without_handling(&self, vm: &Vm, on_fulfilled: Value, on_rejected: Value) {
        assert!(self.state() == PromiseState::Pending);
        let was_handled = self.is_handled.get();
        self.perform_then(vm, on_fulfilled, on_rejected, None);
        self.is_handled.set(was_handled);
    }

    fn is_settled(&self) -> bool {
        matches!(self.state.get(), PromiseState::Fulfilled | PromiseState::Rejected)
    }

    // 27.2.1.3 CreateResolvingFunctions ( promise ), https://tc39.es/ecma262/#sec-createresolvingfunctions
    pub fn create_resolving_functions(&self, vm: &Vm) -> ResolvingFunctions {
        self.create_resolving_functions_in_realm(vm, vm.current_realm().expect("there is a current realm"))
    }

    pub fn create_resolving_functions_in_realm(&self, vm: &Vm, realm: Gc<Realm>) -> ResolvingFunctions {
        self.has_resolver.set(true);

        // 1. Let alreadyResolved be the Record { [[Value]]: false }.
        // NOTE: This is stored directly on the resolve function. The reject function keeps the resolve function alive and
        //       uses the same bit.

        // 2. Let stepsResolve be the algorithm steps defined in Promise Resolve Functions.
        // 3. Let lengthResolve be the number of non-optional parameters of the function definition in Promise Resolve Functions.
        // 4. Let resolve be CreateBuiltinFunction(stepsResolve, lengthResolve, "", « [[Promise]], [[AlreadyResolved]] »).
        // 5. Set resolve.[[Promise]] to promise.
        // 6. Set resolve.[[AlreadyResolved]] to alreadyResolved.

        // 27.2.1.3.2 Promise Resolve Functions, https://tc39.es/ecma262/#sec-promise-resolve-functions
        let resolve_function = PromiseResolvingFunction::create_resolve(vm, realm, self.as_gc());

        // 7. Let stepsReject be the algorithm steps defined in Promise Reject Functions.
        // 8. Let lengthReject be the number of non-optional parameters of the function definition in Promise Reject Functions.
        // 9. Let reject be CreateBuiltinFunction(stepsReject, lengthReject, "", « [[Promise]], [[AlreadyResolved]] »).
        // 10. Set reject.[[Promise]] to promise.
        // 11. Set reject.[[AlreadyResolved]] to alreadyResolved.

        // 27.2.1.3.1 Promise Reject Functions, https://tc39.es/ecma262/#sec-promise-reject-functions
        let reject_function = PromiseResolvingFunction::create_reject(vm, realm, self.as_gc(), resolve_function);

        // 12. Return the Record { [[Resolve]]: resolve, [[Reject]]: reject }.
        ResolvingFunctions {
            resolve: resolve_function.upcast(),
            reject: reject_function.upcast(),
        }
    }

    // 27.2.1.3.2 Promise Resolve Functions, https://tc39.es/ecma262/#sec-promise-resolve-functions
    pub fn resolve_function_steps(vm: &Vm, promise: Gc<Promise>, already_resolved: &Cell<bool>) -> Value {
        let resolution = vm.argument(0);

        // 1. Let F be the active function object.
        // 2. Assert: F has a [[Promise]] internal slot whose value is an Object.
        // 3. Let promise be F.[[Promise]].

        // 4. Let alreadyResolved be F.[[AlreadyResolved]].
        // 5. If alreadyResolved.[[Value]] is true, return undefined.
        if already_resolved.get() {
            return Value::UNDEFINED;
        }

        // 6. Set alreadyResolved.[[Value]] to true.
        already_resolved.set(true);

        // NB: PerformPromiseResolution performs steps 7 to 16.
        promise.perform_promise_resolution(vm, resolution, ThenCallTiming::Sync);
        Value::UNDEFINED
    }

    /// Resolves the promise with `resolution` like the resolve function of new resolving functions would, for a promise
    /// that has none and that nothing else resolves.
    ///
    /// OPTIMIZATION: Nothing can call resolving functions that were never created, so resolving the promise directly is
    ///               the same as creating them and calling the resolve function, which finds alreadyResolved false.
    pub fn resolve(&self, vm: &Vm, resolution: Value) {
        assert!(
            !self.has_resolver.get(),
            "only a promise that nothing else resolves is resolved directly"
        );
        self.has_resolver.set(true);
        self.perform_promise_resolution(vm, resolution, ThenCallTiming::Sync);
    }

    // PerformPromiseResolution ( promise, resolution, thenCallTiming ), https://tc39.es/proposal-thenable-curtailment/#sec-perform-promise-resolution
    pub fn perform_promise_resolution(&self, vm: &Vm, resolution: Value, then_call_timing: ThenCallTiming) {
        let realm = vm.current_realm().expect("there is a current realm");
        let promise = self.as_gc();

        // 1. Assert: promise has a [[PromiseState]] internal slot.

        // 2. If SameValue(resolution, promise) is true, then
        if resolution.is_object() && resolution.as_object() == promise.upcast() {
            // a. Let selfResolutionError be a newly created TypeError object.
            let self_resolution_error =
                TypeError::create_with_message(vm, realm, Utf16String::from_utf8("Cannot resolve promise with itself"));

            // b. Perform RejectPromise(promise, selfResolutionError).
            promise.reject(vm, Value::from_object(self_resolution_error));

            // c. Return unused.
            return;
        }

        // 3. If resolution is not an Object, then
        if !resolution.is_object() {
            // a. Perform FulfillPromise(promise, resolution).
            promise.fulfill(vm, resolution);

            // b. Return unused.
            return;
        }

        // 4. Let then be Completion(Get(resolution, "then")).
        let then = special_property_cache::get(vm, &resolution.as_object(), SpecialPropertyKey::Then);

        // 5. If then is an abrupt completion, then
        let then_action = match then {
            Err(throw) => {
                // a. Perform RejectPromise(promise, then.[[Value]]).
                promise.reject(vm, throw.value());

                // b. Return unused.
                return;
            }
            // 6. Let thenAction be then.[[Value]].
            Ok(then_action) => then_action,
        };

        // 7. If IsCallable(thenAction) is false, then
        if !then_action.is_function() {
            // a. Perform FulfillPromise(promise, resolution).
            promise.fulfill(vm, resolution);

            // b. Return unused.
            return;
        }

        // 8. If thenCallTiming is deferred, then
        if then_call_timing == ThenCallTiming::Deferred {
            // a. Perform ! PerformPromiseResolveThenable(promise, resolution, thenAction).
            perform_promise_resolve_thenable(vm, promise, resolution, ThenAction::Function(then_action.as_function()))
                .must();

            // b. Return unused.
            return;
        }

        // 9. Let thenJobCallback be HostMakeJobCallback(thenAction).
        let then_job_callback = vm.host_make_job_callback()(vm, then_action.as_function());

        // 10. Let job be NewPromiseResolveThenableJob(promise, resolution, thenJobCallback).
        let job = create_promise_resolve_thenable_job(vm, promise, resolution, then_job_callback);

        // 11. Perform HostEnqueuePromiseJob(job.[[Job]], job.[[Realm]]).
        vm.host_enqueue_promise_job()(vm, job.job, job.realm);

        // 12. Return unused.
    }

    // 27.2.1.3.1 Promise Reject Functions, https://tc39.es/ecma262/#sec-promise-reject-functions
    pub fn reject_function_steps(vm: &Vm, promise: Gc<Promise>, already_resolved: &Cell<bool>) -> Value {
        let reason = vm.argument(0);

        // NB: An exception that rejects a promise is no longer thrown, even when the promise is already resolved.
        vm.forget_throw_site_of(reason);

        // 1. Let F be the active function object.
        // 2. Assert: F has a [[Promise]] internal slot whose value is an Object.
        // 3. Let promise be F.[[Promise]].

        // 4. Let alreadyResolved be F.[[AlreadyResolved]].
        // 5. If alreadyResolved.[[Value]] is true, return undefined.
        if already_resolved.get() {
            return Value::UNDEFINED;
        }

        // 6. Set alreadyResolved.[[Value]] to true.
        already_resolved.set(true);

        // 7. Perform RejectPromise(promise, reason).
        promise.reject(vm, reason);

        // 8. Return undefined.
        Value::UNDEFINED
    }

    /// FulfillPromise for a promise that has no reactions, and that nothing else resolves.
    pub fn fulfill_without_reactions(&self, value: Value) {
        assert!(self.state.get() == PromiseState::Pending);
        assert!(self.reactions.get().is_none() && !self.has_resolver.get());
        self.has_resolver.set(true);
        self.result.set(value);
        self.state.set(PromiseState::Fulfilled);
    }

    // 27.2.1.4 FulfillPromise ( promise, value ), https://tc39.es/ecma262/#sec-fulfillpromise
    pub fn fulfill(&self, vm: &Vm, value: Value) {
        // 1. Assert: The value of promise.[[PromiseState]] is pending.
        assert!(self.state.get() == PromiseState::Pending);

        // 2. Let reactions be promise.[[PromiseFulfillReactions]].
        // NOTE: This is a noop, we do these steps in a slightly different order.

        // 3. Set promise.[[PromiseResult]] to value.
        self.result.set(value);

        // 4. Set promise.[[PromiseFulfillReactions]] to undefined.
        // 5. Set promise.[[PromiseRejectReactions]] to undefined.

        // 6. Set promise.[[PromiseState]] to fulfilled.
        self.state.set(PromiseState::Fulfilled);

        // 7. Perform TriggerPromiseReactions(reactions, value).
        self.trigger_reactions(vm);

        // 8. Return unused.
    }

    // 27.2.1.7 RejectPromise ( promise, reason ), https://tc39.es/ecma262/#sec-rejectpromise
    pub fn reject(&self, vm: &Vm, reason: Value) {
        // NB: An exception that rejects a promise is no longer thrown.
        vm.forget_throw_site_of(reason);

        // 1. Assert: The value of promise.[[PromiseState]] is pending.
        assert!(self.state.get() == PromiseState::Pending);

        // 2. Let reactions be promise.[[PromiseRejectReactions]].
        // NOTE: This is a noop, we do these steps in a slightly different order.

        // 3. Set promise.[[PromiseResult]] to reason.
        self.result.set(reason);

        // 4. Set promise.[[PromiseFulfillReactions]] to undefined.
        // 5. Set promise.[[PromiseRejectReactions]] to undefined.

        // 6. Set promise.[[PromiseState]] to rejected.
        self.state.set(PromiseState::Rejected);

        // 7. If promise.[[PromiseIsHandled]] is false, perform HostPromiseRejectionTracker(promise, "reject").
        if !self.is_handled.get() {
            vm.host_promise_rejection_tracker()(vm, self.as_gc(), RejectionOperation::Reject);
        }

        // 8. Perform TriggerPromiseReactions(reactions, reason).
        self.trigger_reactions(vm);

        // 9. Return unused.
    }

    // 27.2.1.8 TriggerPromiseReactions ( reactions, argument ), https://tc39.es/ecma262/#sec-triggerpromisereactions
    fn trigger_reactions(&self, vm: &Vm) {
        assert!(self.is_settled());
        let reaction_type = if self.state.get() == PromiseState::Fulfilled {
            PromiseReactionType::Fulfill
        } else {
            PromiseReactionType::Reject
        };

        // NB: The list starts at the reactions added last, and the jobs are enqueued in the order they were added in.
        let mut reactions = None;
        let mut added_before = self.reactions.get();
        self.reactions.set(None);
        while let Some(reaction) = added_before {
            added_before = reaction.next();
            reaction.set_next(reactions);
            reactions = Some(reaction);
        }

        // 1. For each element reaction of reactions, do
        while let Some(reaction) = reactions {
            reactions = reaction.next();
            reaction.set_next(None);

            // a. Let job be NewPromiseReactionJob(reaction, argument).
            let job = reaction.job(vm, reaction_type, self.result.get());

            // b. Perform HostEnqueuePromiseJob(job.[[Job]], job.[[Realm]]).
            vm.host_enqueue_promise_job()(vm, job.job, job.realm);
        }

        // 2. Return unused.
    }

    pub fn perform_then(
        &self,
        vm: &Vm,
        on_fulfilled: Value,
        on_rejected: Value,
        result_capability: Option<Gc<PromiseCapability>>,
    ) -> Value {
        let functions = ThenFunctions::Values {
            on_fulfilled,
            on_rejected,
        };
        self.perform_then_with(vm, functions, result_capability)
    }

    // 27.2.5.4.1 PerformPromiseThen ( promise, onFulfilled, onRejected [ , resultCapability ] ), https://tc39.es/ecma262/#sec-performpromisethen
    pub fn perform_then_with(
        &self,
        vm: &Vm,
        functions: ThenFunctions,
        result_capability: Option<Gc<PromiseCapability>>,
    ) -> Value {
        let state = self.state.get();

        // 1. Assert: IsPromise(promise) is true.
        // 2. If resultCapability is not present, then
        //     a. Set resultCapability to undefined.

        let handlers = match functions {
            ThenFunctions::Values {
                on_fulfilled,
                on_rejected,
            } => {
                let make_job_callback = |function: Value| {
                    function
                        .is_function()
                        .then(|| vm.host_make_job_callback()(vm, function.as_function()))
                };

                // OPTIMIZATION: A settled promise only uses the handler of one of its reactions.
                // 3. If IsCallable(onFulfilled) is false, then
                //     a. Let onFulfilledJobCallback be empty.
                // 4. Else,
                //     a. Let onFulfilledJobCallback be HostMakeJobCallback(onFulfilled).
                let on_fulfilled_job_callback = if state == PromiseState::Rejected {
                    None
                } else {
                    make_job_callback(on_fulfilled)
                };

                // 5. If IsCallable(onRejected) is false, then
                //     a. Let onRejectedJobCallback be empty.
                // 6. Else,
                //     a. Let onRejectedJobCallback be HostMakeJobCallback(onRejected).
                let on_rejected_job_callback = if state == PromiseState::Fulfilled {
                    None
                } else {
                    make_job_callback(on_rejected)
                };

                PromiseReactionHandlers::JobCallbacks {
                    on_fulfilled: NullableMember::new(on_fulfilled_job_callback),
                    on_rejected: NullableMember::new(on_rejected_job_callback),
                }
            }
            ThenFunctions::OfAwait(handlers) => handlers,
        };

        // 7. Let fulfillReaction be the PromiseReaction Record { [[Capability]]: resultCapability, [[Type]]: fulfill, [[Handler]]: onFulfilledJobCallback }.
        // 8. Let rejectReaction be the PromiseReaction Record { [[Capability]]: resultCapability, [[Type]]: reject, [[Handler]]: onRejectedJobCallback }.
        // NB: One cell holds both reactions of a pending promise, and the job of a settled promise holds its reaction.

        match state {
            // 9. If promise.[[PromiseState]] is pending, then
            PromiseState::Pending => {
                // a. Append fulfillReaction as the last element of the List that is promise.[[PromiseFulfillReactions]].
                // b. Append rejectReaction as the last element of the List that is promise.[[PromiseRejectReactions]].
                let reaction = PromiseReaction::create(vm, result_capability, handlers);
                reaction.set_next(self.reactions.get());
                self.reactions.set(Some(reaction));
            }
            // 10. Else if promise.[[PromiseState]] is fulfilled, then
            PromiseState::Fulfilled => {
                // a. Let value be promise.[[PromiseResult]].
                let value = self.result.get();

                // b. Let fulfillJob be NewPromiseReactionJob(fulfillReaction, value).
                let fulfill_job = handlers.job(vm, result_capability, PromiseReactionType::Fulfill, value);

                // c. Perform HostEnqueuePromiseJob(fulfillJob.[[Job]], fulfillJob.[[Realm]]).
                vm.host_enqueue_promise_job()(vm, fulfill_job.job, fulfill_job.realm);
            }
            // 11. Else,
            PromiseState::Rejected => {
                // a. Assert: The value of promise.[[PromiseState]] is rejected.

                // b. Let reason be promise.[[PromiseResult]].
                let reason = self.result.get();

                // c. If promise.[[PromiseIsHandled]] is false, perform HostPromiseRejectionTracker(promise, "handle").
                if !self.is_handled.get() {
                    vm.host_promise_rejection_tracker()(vm, self.as_gc(), RejectionOperation::Handle);
                }

                // d. Let rejectJob be NewPromiseReactionJob(rejectReaction, reason).
                let reject_job = handlers.job(vm, result_capability, PromiseReactionType::Reject, reason);

                // e. Perform HostEnqueuePromiseJob(rejectJob.[[Job]], rejectJob.[[Realm]]).
                vm.host_enqueue_promise_job()(vm, reject_job.job, reject_job.realm);
            }
        }

        // 12. Set promise.[[PromiseIsHandled]] to true.
        self.is_handled.set(true);

        // 13. If resultCapability is undefined, then
        let Some(result_capability) = result_capability else {
            // a. Return undefined.
            return Value::UNDEFINED;
        };

        // 14. Else,
        //     a. Return resultCapability.[[Promise]].
        Value::from_object(result_capability.promise())
    }
}
