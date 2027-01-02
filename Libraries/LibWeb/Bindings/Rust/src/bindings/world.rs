/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Script values branded with the wrapper world of the call they belong to, so that the compiler rejects code that
//! hands script of one world a value of another.
//!
//! A `Value<'w>` or a `Promise<'w>` is a value of the wrapper world of one call: the call whose
//! `BrandedCallContext<'w>` has the same lifetime `'w`. That lifetime is the brand. It is invariant and it names no
//! data, so it costs nothing at run time. Only `CallContext::with_brand()` creates a branded context, and it hands it
//! to a closure that must accept a context of any lifetime, so every call of the closure gets a brand of its own that
//! the compiler cannot equate with any other.
//!
//! If a realm is current, it is of the world of the context too, as the engine creates most of what it throws in it.
//!
//! Why this keeps the worlds apart:
//! - A branded value cannot outlive the closure of its call: the result of `with_brand()` names no brand, and a field
//!   of a struct that outlives the call cannot name a lifetime that only the closure knows. So nothing can keep a
//!   value of one call and return it from another, except through `StoredValue`, `StoredPromise` and `StoredIterator`.
//! - The brands of two calls never unify, as each is a fresh lifetime that the closure knows nothing about, and the
//!   brand is invariant. So a value of one call cannot be passed where a value of another call is expected.
//! - Values that outlive a call are kept as `StoredValue` and `StoredPromise`, which name no brand. Storing a value is
//!   always allowed, and the only way back to a branded value is `load()`, which converts the value for the world of
//!   the call that loads it: a wrapper of the same platform object in that world, a structured clone, or a promise
//!   that mirrors the stored one.
//! - An iterator that outlives a call is kept as a `StoredIterator`. Nothing converts one for another world, so using it
//!   checks at run time that it is of the world of the call.
//! - The generated bindings declare the members of an interface that takes and returns script values in terms of
//!   these types, so a member that returns a stored value without loading it does not compile.
//!
//! What remains trusted:
//! - The meaning of the brand: the generated bindings pick the realm of a call by the realm rule of REALM_POLICY.md,
//!   which is of the world of the script that called. Code that brands a context of a realm it picks itself gets
//!   values of that realm's world, which it cannot hand anywhere but back into that world.
//! - `BrandedCallContext::argument_unchecked()`, through which the generated bindings brand the arguments of a call.
//!   That holds as long as script only ever holds values of its own world, which is the invariant this upholds.
//! - `raw()` leaves the brand, for code that does not know it yet. It cannot bring a value back: nothing outside of
//!   this module and the generated bindings turns a raw value into a branded one without a check.
//! - The conversions of `world_value`, and `unsafe` code anywhere in the crate.

use core::marker::PhantomData;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    self as raw, Array, Gc, MarkedVec, PropertyKey, ThrowCompletionOr, Trace, Vm, create_iterator_result_object,
};
use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::promise::PromiseRef;

use crate::bindings::conversions::{ByteString, CppInterface, ToJs, UsvString};
use crate::bindings::dom_node::{DomNode, wrap_node};
use crate::bindings::interface::{Interface, Ref, wrap};
use crate::bindings::promise::{
    WebIdlPromise, create_promise, mark_promise_as_handled, promise_from_abi, promise_object, promise_realm,
    react_to_promise, reject_promise, reject_promise_with_exception, resolve_promise,
};
use crate::bindings::realm_data::is_of_another_world;
use crate::bindings::world_value::{
    operation_promise_object_for_world_of_call, promise_object_for_world_of_call,
    same_platform_object_in_realm as same_platform_object_in_realm_of, set_value_for_world_of_call,
    value_for_world_of_call,
};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::html::environments::run_in_realm;

/// The brand of the values of one call: a lifetime that is invariant, so that the compiler never shortens or extends
/// it to match another, and that names no data.
type Brand<'w> = PhantomData<fn(&'w ()) -> &'w ()>;

/// A script value of the wrapper world of the call whose context has the brand `'w`.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub(crate) struct Value<'w> {
    value: raw::Value,
    brand: Brand<'w>,
}

impl<'w> Value<'w> {
    pub(crate) const UNDEFINED: Self = Self::new(raw::Value::UNDEFINED);
    pub(crate) const NULL: Self = Self::new(raw::Value::NULL);

    /// NB: Only this module brands a value, after it checked or converted the value for the world of the brand.
    const fn new(value: raw::Value) -> Self {
        Self {
            value,
            brand: PhantomData,
        }
    }

    /// The value without its brand, for code that does not take branded values yet.
    pub(crate) fn raw(self) -> raw::Value {
        self.value
    }

    pub(crate) fn is_undefined(self) -> bool {
        self.value.is_undefined()
    }

    /// The object that the value is, which is of the world of the value too.
    pub(crate) fn as_object(self) -> Option<Object<'w>> {
        self.value.is_object().then(|| Object::new(self.value.as_object()))
    }

    fn raw_values(values: &[Self]) -> &[raw::Value] {
        // SAFETY: Value is a transparent wrapper of a raw value.
        unsafe { ak::slice_from_raw_parts(values.as_ptr().cast::<raw::Value>(), values.len()) }
    }
}

/// An object of the wrapper world of the call whose context has the brand `'w`.
#[repr(transparent)]
pub(crate) struct Object<'w, T = raw::Object> {
    object: Gc<T>,
    brand: Brand<'w>,
}

impl<T> Clone for Object<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Object<'_, T> {}

impl<T> Object<'_, T> {
    /// NB: Only this module brands an object, after it checked or converted the object for the world of the brand.
    fn new(object: Gc<T>) -> Self {
        Self {
            object,
            brand: PhantomData,
        }
    }

    /// The object without its brand, for code that does not take branded values yet.
    pub(crate) fn raw(self) -> Gc<T> {
        self.object
    }
}

impl<'w> Object<'w> {
    pub(crate) fn as_value(self) -> Value<'w> {
        Value::new(raw::Value::from_object(self.object))
    }
}

/// A Promise object of the wrapper world of the call whose context has the brand `'w`.
pub(crate) type Promise<'w> = Object<'w, raw::Promise>;

/// The context of a call whose values are branded with `'w`: a `CallContext`, which only the bindings see, and the
/// brand. There is only ever one context of a brand, which `CallContext::with_brand()` creates.
// NB: The context gives no mutable access to its CallContext, as replacing it would change the realm, and with it the
//     world, that the values of the brand are of.
pub(crate) struct BrandedCallContext<'w> {
    call_context: CallContext<'w>,
    brand: Brand<'w>,
}

impl<'w> BrandedCallContext<'w> {
    /// The VM of the call.
    pub(crate) fn vm(&self) -> &'w Vm {
        self.call_context.vm()
    }

    /// The realm that the call creates its results in.
    pub(crate) fn realm(&self) -> Gc<raw::Realm> {
        self.call_context.realm()
    }

    /// Runs the steps with a context of the same realm whose values carry a brand that no other call has.
    pub(crate) fn with_brand<R>(&self, steps: impl for<'v> FnOnce(&mut BrandedCallContext<'v>) -> R) -> R {
        self.call_context.with_brand(steps)
    }

    /// The context without its brand, for the code of the bindings that does not take branded values yet.
    pub(in crate::bindings) fn call_context(&self) -> &CallContext<'w> {
        &self.call_context
    }
}

/// The proof that a call that holds `_vm` runs on the main thread: a VM is neither Send nor Sync, so it is reached only
/// on the thread that owns it, the main thread of the agent, whose DOM the bindings reach.
pub(crate) fn on_main_thread(_vm: &Vm) -> OnMainThreadByContract {
    // SAFETY: See above.
    unsafe { OnMainThreadByContract::new() }
}

// SAFETY: A context borrows the VM of the call, which is neither Send nor Sync, so it exists only on the thread that
//         owns the VM: the main thread of the agent, whose DOM the bindings reach.
unsafe impl libweb_rust::dom::bindings::OnMainThread for &BrandedCallContext<'_> {}

impl CallContext<'_> {
    /// Runs the steps with a context of the same realm whose values carry a brand that no other call has.
    /// NB: Each caller passes a closure of its own, so inlining this does not copy the steps.
    #[inline(always)]
    pub(crate) fn with_brand<R>(&self, steps: impl for<'w> FnOnce(&mut BrandedCallContext<'w>) -> R) -> R {
        debug_assert!(
            self.vm()
                .current_realm()
                .is_none_or(|current_realm| !current_realm.is_isolated_from(self.realm())),
            "the current realm is of the world of the context"
        );
        steps(&mut BrandedCallContext {
            call_context: CallContext::new(self.vm(), self.realm()),
            brand: PhantomData,
        })
    }
}

pub(crate) fn run_in_world_of_realm<R>(vm: &Vm, realm: Gc<raw::Realm>, steps: impl FnOnce() -> R) -> R {
    if vm
        .current_realm()
        .is_some_and(|current_realm| current_realm == realm || !current_realm.is_isolated_from(realm))
    {
        return steps();
    }
    run_in_realm(vm, realm, steps)
}

/// Runs the steps with a context of the realm whose values carry a brand that no other call has, for the steps that
/// run outside a call of the bindings, such as those of a task, or that use values of another world than the call.
pub(crate) fn with_call_context<R>(
    vm: &Vm,
    realm: Gc<raw::Realm>,
    steps: impl for<'w> FnOnce(&BrandedCallContext<'w>) -> R,
) -> R {
    let steps = || CallContext::new(vm, realm).with_brand(|cx| steps(cx));
    // NB: Callbacks perform a microtask checkpoint only on an empty stack, so the steps keep an empty one.
    if vm.current_realm().is_none() {
        return steps();
    }
    run_in_world_of_realm(vm, realm, steps)
}

impl<'w> BrandedCallContext<'w> {
    /// https://tc39.es/ecma262/#sec-call
    pub(crate) fn call(
        &self,
        function: Object<'w, raw::FunctionObject>,
        this_value: Value<'w>,
        arguments: &[Value<'w>],
    ) -> ThrowCompletionOr<Value<'w>> {
        let function = raw::Value::from_object(function.object.upcast::<raw::Object>());
        self.run_script(|| raw::call(self.vm(), function, this_value.value, Value::raw_values(arguments)))
            .map(Value::new)
    }

    /// https://tc39.es/ecma262/#sec-getmethod
    pub(crate) fn get_method(
        &self,
        value: Value<'w>,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<Object<'w, raw::FunctionObject>>> {
        let method = self.run_script(|| value.value.get_method(self.vm(), property_key))?;
        Ok(method.map(Object::new))
    }

    /// https://tc39.es/ecma262/#sec-getiterator
    pub(crate) fn get_iterator(&self, value: Value<'w>, kind: raw::IteratorHint) -> ThrowCompletionOr<StoredIterator> {
        self.run_script(|| raw::get_iterator(self.vm(), value.value, kind))
            .map(StoredIterator)
    }

    /// https://tc39.es/ecma262/#sec-iteratorcomplete
    pub(crate) fn iterator_complete(&self, iterator_result: Object<'w>) -> ThrowCompletionOr<bool> {
        self.run_script(|| raw::iterator_complete(self.vm(), iterator_result.object))
    }

    /// https://tc39.es/ecma262/#sec-iteratorvalue
    pub(crate) fn iterator_value(&self, iterator_result: Object<'w>) -> ThrowCompletionOr<Value<'w>> {
        self.run_script(|| raw::iterator_value(self.vm(), iterator_result.object))
            .map(Value::new)
    }

    fn run_script<R>(&self, steps: impl FnOnce() -> R) -> R {
        run_in_world_of_realm(self.vm(), self.realm(), steps)
    }
}

/// https://tc39.es/ecma262/#sec-iterator-records
#[derive(Clone, Copy, Trace)]
pub(crate) struct StoredIterator(Gc<raw::IteratorRecord>);

impl StoredIterator {
    pub(crate) fn iterator<'w>(self, cx: &BrandedCallContext<'w>) -> Object<'w> {
        self.verify_is_of_world_of(cx);
        Object::new(self.0.iterator())
    }

    /// https://tc39.es/ecma262/#sec-iteratornext
    pub(crate) fn next<'w>(self, cx: &BrandedCallContext<'w>) -> ThrowCompletionOr<Object<'w>> {
        self.verify_is_of_world_of(cx);
        cx.run_script(|| raw::iterator_next(cx.vm(), &self.0, None))
            .map(Object::new)
    }

    fn verify_is_of_world_of(self, cx: &BrandedCallContext<'_>) {
        assert!(
            !is_of_another_world(cx.vm(), cx.realm(), self.0.iterator().shape().realm()),
            "a stored iterator is of the world of the call"
        );
    }
}

impl<'w> BrandedCallContext<'w> {
    /// The value of an argument of the call, branded as a value of its world.
    ///
    /// # Safety
    ///
    /// The value must be an argument that script passed to the call, which is of the world of the realm of the call
    /// as long as script only holds values of its own world. Only the generated bindings call this.
    pub(in crate::bindings) unsafe fn argument_unchecked(&self, argument: raw::Value) -> Value<'w> {
        Value::new(argument)
    }

    /// The object of an argument of the call, branded as an object of its world.
    ///
    /// # Safety
    ///
    /// As argument_unchecked(): the object must be the value of an argument that script passed to the call.
    pub(in crate::bindings) unsafe fn object_argument_unchecked(&self, argument: Gc<raw::Object>) -> Object<'w> {
        Object::new(argument)
    }

    /// The promise that the steps of an operation return, which is for the call alone, as script of the world of
    /// the call sees it: the promise itself if it is of that world, and else the promise of the realm of the call that
    /// mirrors it, which reports its rejection in place of the promise.
    pub(crate) fn operation_promise(&self, promise: Gc<raw::Promise>) -> Promise<'w> {
        Object::new(operation_promise_object_for_world_of_call(self.call_context(), promise))
    }

    /// The JS value of a result of the call, for the generated bindings to return to script.
    pub(in crate::bindings) fn return_value(&self, result: impl ReturnValue<'w>) -> raw::Value {
        result.into_raw_value()
    }
}

/// A script value of any wrapper world, which an operation that is [ReturnsValuesOfOtherWorlds] returns to script of
/// the world of the call as it is, see Meta/Generators/libweb_bindings/REALM_POLICY.md: a test hook that reaches into
/// another world on purpose.
// NB: It is no ReturnValue, so that no other member can return it: the generated bindings take it only from such an
//     operation. Meta/Linters/check_libweb_raw_script_values.py allows only this module and the Internals object of
//     tests to name it.
pub(crate) struct ValueOfOtherWorlds(raw::Value);

impl ValueOfOtherWorlds {
    pub(crate) fn new(value: raw::Value) -> Self {
        Self(value)
    }

    /// The JS value, for the generated bindings of an operation that is [ReturnsValuesOfOtherWorlds] alone to return to
    /// script as it is.
    pub(in crate::bindings) fn into_value_for_script(self) -> raw::Value {
        self.0
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A branded result that the generated bindings return to script of the world of the brand.
// NB: Sealed, as a raw type that implemented it would reach script of any world without a brand.
pub(crate) trait ReturnValue<'w>: sealed::Sealed {
    fn into_raw_value(self) -> raw::Value;
}

impl sealed::Sealed for Value<'_> {}

impl<T> sealed::Sealed for Object<'_, T> {}

impl<T: sealed::Sealed> sealed::Sealed for Option<T> {}

impl<'w> ReturnValue<'w> for Value<'w> {
    fn into_raw_value(self) -> raw::Value {
        self.value
    }
}

impl<'w, T> ReturnValue<'w> for Object<'w, T> {
    fn into_raw_value(self) -> raw::Value {
        raw::Value::from_object(self.object)
    }
}

/// https://webidl.spec.whatwg.org/#js-nullable-type
impl<'w, T: ReturnValue<'w>> ReturnValue<'w> for Option<T> {
    fn into_raw_value(self) -> raw::Value {
        self.map_or(raw::Value::NULL, ReturnValue::into_raw_value)
    }
}

/// A script value that an object keeps beyond the call that gave it, which it returns to script of every world as
/// that world may see it.
#[derive(Clone, Copy, Trace)]
#[repr(transparent)]
pub(crate) struct StoredValue(raw::Value);

impl libsnapshot_rust::field::AtRest for StoredValue {
    fn is_at_rest(&self) -> bool {
        self.0.is_nullish()
    }
}

impl SnapshotField for StoredValue {
    fn wire() -> Wire {
        raw::Value::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.0.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        raw::Value::read(loader).map(Self)
    }
}

impl StoredValue {
    pub(crate) const UNDEFINED: Self = Self(raw::Value::UNDEFINED);
    pub(crate) const NULL: Self = Self(raw::Value::NULL);

    pub(crate) fn store(value: Value<'_>) -> Self {
        Self(value.value)
    }

    /// The value as script of the world of the call sees it: the value itself if it is no object or an object of that
    /// world, the wrapper of the same platform object in that world, or else a structured clone of the value in the
    /// realm of the call, or null if the value cannot be cloned.
    ///
    /// This may run script, as the structured clone runs getters: hold no borrow across it.
    pub(crate) fn load<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        Value::new(value_for_world_of_call(cx.call_context(), self.0))
    }

    /// Makes `object`, an object of the realm of the call, what load() returns there from now on in place of the clone
    /// of the value, which is a value of another world that cannot be cloned, as for an attribute that is [SameObject]
    /// and returns an object of its own then.
    pub(crate) fn keep_in_place_of_clone(self, cx: &BrandedCallContext<'_>, object: Gc<raw::Object>) {
        set_value_for_world_of_call(cx.call_context(), self.0, raw::Value::from_object(object));
    }

    /// The value as load() returns it, except that a Promise is the promise that StoredPromise::load() returns. This
    /// may run script too.
    pub(crate) fn load_mirroring_a_promise<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        if self.0.is_object()
            && let Some(promise) = self.0.as_object().downcast::<raw::Promise>()
        {
            return Value::new(raw::Value::from_object(promise_object_for_world_of_call(
                cx.call_context(),
                promise,
            )));
        }
        self.load(cx)
    }

    pub(crate) fn is_undefined(self) -> bool {
        self.0.is_undefined()
    }

    pub(crate) fn is_null(self) -> bool {
        self.0.is_null()
    }

    /// The value without a world, for code that does not take branded values yet.
    pub(crate) fn raw(self) -> raw::Value {
        self.0
    }

    /// The values without a world, as raw() returns each, without a copy.
    pub(crate) fn raw_values(values: &[Self]) -> &[raw::Value] {
        // SAFETY: StoredValue is a transparent wrapper of a raw value.
        unsafe { ak::slice_from_raw_parts(values.as_ptr().cast::<raw::Value>(), values.len()) }
    }
}

/// NB: Storing a value of any world is safe, as loading it converts it for the world that loads it.
impl From<raw::Value> for StoredValue {
    fn from(value: raw::Value) -> Self {
        Self(value)
    }
}

/// A stored value converted for the world of the realm of the context.
impl ToJs for StoredValue {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<raw::Value> {
        Ok(cx.with_brand(|cx| self.load(cx).raw()))
    }
}

/// A promise that an object keeps beyond the call that created it, which it returns to script of every world as that
/// world may see it.
#[derive(Clone, Copy, PartialEq, Eq, Trace)]
#[repr(transparent)]
pub(crate) struct StoredPromise(WebIdlPromise);

impl StoredPromise {
    /// A new promise in the realm, https://webidl.spec.whatwg.org/#a-new-promise
    pub(crate) fn create(vm: &Vm, realm: Gc<raw::Realm>) -> Self {
        Self(create_promise(vm, realm))
    }

    /// A new promise in the realm, resolved with the value, https://webidl.spec.whatwg.org/#a-promise-resolved-with
    pub(crate) fn create_resolved(vm: &Vm, realm: Gc<raw::Realm>, value: impl ToWorldValue) -> Self {
        let promise = Self::create(vm, realm);
        promise.resolve(vm, value);
        promise
    }

    /// A new promise in the realm, rejected with the reason, https://webidl.spec.whatwg.org/#a-promise-rejected-with
    pub(crate) fn create_rejected(vm: &Vm, realm: Gc<raw::Realm>, reason: impl ToWorldValue) -> Self {
        let promise = Self::create(vm, realm);
        promise.reject(vm, reason);
        promise
    }

    /// A new promise in the realm, rejected with the exception, which is created in that realm,
    /// https://webidl.spec.whatwg.org/#a-promise-rejected-with
    pub(crate) fn create_rejected_with_exception(vm: &Vm, realm: Gc<raw::Realm>, exception: Exception) -> Self {
        let promise = Self::create(vm, realm);
        promise.reject_with_exception(vm, exception);
        promise
    }

    /// The promise as script of the world of the call sees it: the promise itself if it is of that world, and else the
    /// promise of the realm of the call that mirrors it.
    pub(crate) fn load<'w>(self, cx: &BrandedCallContext<'w>) -> Promise<'w> {
        Object::new(promise_object_for_world_of_call(
            cx.call_context(),
            promise_object(self.0),
        ))
    }

    /// The promise as load() returns it, for an operation that returns it for the call alone: the promise that mirrors
    /// it in another world reports its rejection in its place.
    pub(crate) fn load_as_operation_result<'w>(self, cx: &BrandedCallContext<'w>) -> Promise<'w> {
        cx.operation_promise(promise_object(self.0))
    }

    /// The realm of the promise, which its reactions run in.
    pub(crate) fn realm(self) -> Gc<raw::Realm> {
        promise_realm(self.0)
    }

    /// Resolves the promise with the value, converted for the world of the promise, https://webidl.spec.whatwg.org/#resolve
    pub(crate) fn resolve(self, vm: &Vm, value: impl ToWorldValue) {
        let value = self.with_context_of_settlement(vm, |cx| value.to_world_value(cx).value);
        resolve_promise(vm, self.0, value);
    }

    /// Rejects the promise with the reason, converted for the world of the promise, https://webidl.spec.whatwg.org/#reject
    pub(crate) fn reject(self, vm: &Vm, reason: impl ToWorldValue) {
        let reason = self.with_context_of_settlement(vm, |cx| reason.to_world_value(cx).value);
        reject_promise(vm, self.0, reason);
    }

    /// Rejects the promise with the exception, which is created in the realm of the promise.
    pub(crate) fn reject_with_exception(self, vm: &Vm, exception: Exception) {
        reject_promise_with_exception(vm, self.0, exception);
    }

    /// https://webidl.spec.whatwg.org/#mark-a-promise-as-handled
    pub(crate) fn mark_as_handled(self, vm: &Vm) {
        mark_promise_as_handled(vm, self.0);
    }

    /// Reacts to the promise with the steps, https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled,
    /// which are given the value or the reason as script of the realm of the promise sees it.
    pub(crate) fn react(self, vm: &Vm, steps: impl PromiseSteps) -> Self {
        fn upon_fulfillment<S: PromiseSteps>(
            cx: &BrandedCallContext<'_>,
            steps: S,
            value: raw::Value,
        ) -> WebIdlResult<raw::Value> {
            cx.with_brand(|cx| Ok(steps.fulfilled(cx, value.to_world_value(cx))?.value))
        }
        fn upon_rejection<S: PromiseSteps>(
            cx: &BrandedCallContext<'_>,
            steps: S,
            reason: raw::Value,
        ) -> WebIdlResult<raw::Value> {
            cx.with_brand(|cx| Ok(steps.rejected(cx, reason.to_world_value(cx))?.value))
        }
        Self(react_to_promise(
            vm,
            self.0,
            steps,
            Some(upon_fulfillment),
            Some(upon_rejection),
        ))
    }

    /// Performs the steps upon fulfillment of the promise, which are only PromiseSteps::fulfilled(),
    /// https://webidl.spec.whatwg.org/#upon-fulfillment
    pub(crate) fn upon_fulfillment(self, vm: &Vm, steps: impl PromiseSteps) -> Self {
        self.react(vm, steps)
    }

    /// Performs the steps upon rejection of the promise, which are only PromiseSteps::rejected(),
    /// https://webidl.spec.whatwg.org/#upon-rejection
    pub(crate) fn upon_rejection(self, vm: &Vm, steps: impl PromiseSteps) -> Self {
        self.react(vm, steps)
    }

    /// The promise as a WebIDL::Promise, for C++ to keep. C++ hands it back as one, which code stores again.
    pub(crate) fn as_ptr(self) -> *mut core::ffi::c_void {
        self.0.as_ptr().cast()
    }

    /// The promise without a world, for code that does not take branded values yet.
    pub(crate) fn raw(self) -> WebIdlPromise {
        self.0
    }

    /// Runs the steps with a context of the realm that settling the promise converts a value in: the current realm, as
    /// https://webidl.spec.whatwg.org/#resolve converts in, if it is of the world of the promise, and else the realm of
    /// the promise, as script of the world of the promise must not get a value of another.
    // NB: The fast path is a compare of the current realm with the realm of the promise.
    fn with_context_of_settlement<R>(self, vm: &Vm, steps: impl for<'p> FnOnce(&BrandedCallContext<'p>) -> R) -> R {
        let promise_realm = promise_realm(self.0);
        let realm = match vm.current_realm() {
            Some(current_realm) if !is_of_another_world(vm, promise_realm, current_realm) => current_realm,
            _ => promise_realm,
        };
        with_call_context(vm, realm, steps)
    }
}

/// NB: Storing a promise of any world is safe, as loading it mirrors it for the world that loads it.
impl From<WebIdlPromise> for StoredPromise {
    fn from(promise: WebIdlPromise) -> Self {
        Self(promise)
    }
}

impl From<PromiseRef> for StoredPromise {
    fn from(promise: PromiseRef) -> Self {
        // SAFETY: A PromiseRef is a live promise of the bindings.
        Self(unsafe { promise_from_abi(promise.cell().as_ptr()) })
    }
}

impl From<StoredPromise> for PromiseRef {
    fn from(promise: StoredPromise) -> Self {
        // SAFETY: The caller holds the promise on the stack, which keeps it alive.
        unsafe { Self::from_cell(promise.0.as_non_null().cast()) }
    }
}

impl ToJs for StoredPromise {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<raw::Value> {
        Ok(cx.with_brand(|cx| raw::Value::from_object(self.load(cx).raw())))
    }
}

/// Steps that wait for a stored promise, and in their fields what they capture,
/// https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled. They are given a context of the realm of
/// the promise, and the value or the reason as script of that realm sees it.
pub(crate) trait PromiseSteps: Trace + Copy + 'static {
    /// The steps to be run if the promise was fulfilled. Without them, the result is the value.
    fn fulfilled<'p>(self, _: &BrandedCallContext<'p>, value: Value<'p>) -> WebIdlResult<Value<'p>> {
        Ok(value)
    }

    /// The steps to be run if the promise was rejected. Without them, the result is a promise rejected with the reason.
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: Value<'p>) -> WebIdlResult<Value<'p>> {
        Ok(StoredPromise::create_rejected(cx.vm(), cx.realm(), reason).to_world_value(cx))
    }
}

/// Data of an implementation that converts to a script value of the world of a call, in the realm of the call: a
/// platform object to its wrapper in that world, a primitive to itself, a script value to what StoredValue::load()
/// returns for it. Promises are settled and callbacks are called with such data, so that the value is made for the
/// world of the promise or the callback.
pub(crate) trait ToWorldValue {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w>;
}

/// NB: A value of another call is stored and loaded, which costs a check for an object, for a promise, and a compare of
///     its realm with the realm of the call. A promise of another world is the promise that mirrors it, which leaves
///     what script of its own world observes of it alone, as when it settles a promise or is passed to a callback.
impl ToWorldValue for Value<'_> {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        StoredValue::store(self).load_mirroring_a_promise(cx)
    }
}

/// NB: A raw value is stored and loaded as a value of another call is.
impl ToWorldValue for raw::Value {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        StoredValue(self).load_mirroring_a_promise(cx)
    }
}

impl ToWorldValue for StoredValue {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        self.load_mirroring_a_promise(cx)
    }
}

impl ToWorldValue for StoredPromise {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        Value::new(raw::Value::from_object(self.load(cx).object))
    }
}

/// https://webidl.spec.whatwg.org/#js-interface
impl<T: Interface> ToWorldValue for Ref<T> {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        // NB: wrap() returns the wrapper of the object in the world of the realm of the context.
        Value::new(raw::Value::from_object(wrap(cx, self)))
    }
}

impl ToWorldValue for DomNode {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        // NB: wrap_node() returns the wrapper of the node in the world of the realm of the context.
        Value::new(raw::Value::from_object(wrap_node(cx, self)))
    }
}

/// NB: The object of a C++ interface is held as a wrapper, of any world, which is loaded as any stored value is.
impl ToWorldValue for CppInterface {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        raw::Value::from_object(self.wrapper()).to_world_value(cx)
    }
}

/// https://webidl.spec.whatwg.org/#js-nullable-type
impl<T: ToWorldValue> ToWorldValue for Option<T> {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        self.map_or(Value::NULL, |value| value.to_world_value(cx))
    }
}

/// https://webidl.spec.whatwg.org/#js-sequence: a new Array of the realm of the call, whose elements are converted for
/// its world. The list keeps the elements alive while converting them allocates.
impl<T: ToWorldValue + Trace + Clone + 'static> ToWorldValue for &MarkedVec<'_, T> {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        let vm = cx.vm();
        let length = self.len();
        let array = Array::create(vm, cx.realm(), length as u64, None)
            .expect("an array of the length of a sequence in memory can be created");
        for index in 0..length {
            // NB: Each element is copied out, so that no borrow of the list is held while converting it runs script.
            let element = self
                .get(index)
                .expect("the list keeps its length")
                .to_world_value(cx)
                .value;
            let index = u32::try_from(index).expect("an array of the length of the sequence was created");
            array
                .create_data_property(vm, &PropertyKey::from(index), element, None, None)
                .expect("defining an element of a new array does not throw");
        }
        Value::new(raw::Value::from_object(array))
    }
}

/// Types whose ToJs conversion makes a primitive, which is of every world. `$reason` is why the conversion does not
/// throw.
macro_rules! primitive_to_world_value {
    ($reason:literal: $($type:ty),*) => {
        $(
            impl ToWorldValue for $type {
                fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
                    Value::new(self.to_js(cx).expect($reason))
                }
            }
        )*
    };
}

primitive_to_world_value!(
    "converting a primitive other than a string to a JS value does not throw":
    (),
    bool,
    u8,
    i16,
    u16,
    i32,
    u32,
    i64,
    u64,
    f32,
    f64
);

// NB: Converting a string throws if it is longer than a JS string can be. This conversion cannot throw, so such a
//     string aborts here, as it does wherever a string is created without checking its length first.
primitive_to_world_value!(
    "a string converted for a world is within the length limit of a JS string":
    Utf16String,
    Utf16FlyString,
    UsvString,
    ByteString
);

/// The arguments of an invocation of a callback, a tuple of data that converts to script values of the world of the
/// callback, in its realm, see ToWorldValue.
pub(crate) trait CallbackArguments {
    type Values: ArgumentValues;

    fn to_world_values(self, cx: &BrandedCallContext<'_>) -> Self::Values;
}

/// The values of the arguments of a call, converted for the world of the callback, which stay alive until the call.
pub(crate) trait ArgumentValues {
    fn with_values<R>(&self, steps: impl FnOnce(&[raw::Value]) -> R) -> R;
}

impl<const N: usize> ArgumentValues for [raw::Value; N] {
    fn with_values<R>(&self, steps: impl FnOnce(&[raw::Value]) -> R) -> R {
        steps(self)
    }
}

macro_rules! callback_arguments {
    (@count) => { 0 };
    (@count $head:ident $($tail:ident)*) => { 1 + callback_arguments!(@count $($tail)*) };
    ($($name:ident),*) => {
        impl<$($name: ToWorldValue),*> CallbackArguments for ($($name,)*) {
            type Values = [raw::Value; callback_arguments!(@count $($name)*)];

            #[allow(non_snake_case, unused_variables)]
            fn to_world_values(self, cx: &BrandedCallContext<'_>) -> Self::Values {
                let ($($name,)*) = self;
                [$($name.to_world_value(cx).value),*]
            }
        }
    };
}

callback_arguments!();
callback_arguments!(A);
callback_arguments!(A, B);
callback_arguments!(A, B, C);
callback_arguments!(A, B, C, D);
callback_arguments!(A, B, C, D, E);

/// A list of stored values, as the arguments of a timer, converted for the world of the callback.
impl<'a> CallbackArguments for &'a [StoredValue] {
    type Values = ListValues<'a>;

    fn to_world_values(self, cx: &BrandedCallContext<'_>) -> Self::Values {
        StoredValue::raw_values(self).to_world_values(cx)
    }
}

/// A list of raw values, as the variadic arguments of a call, converted for the world of the callback as a value of
/// another call is.
// NB: The values are lent as they are, without a copy, if each is already of the world of the callback.
impl<'a> CallbackArguments for &'a [raw::Value] {
    type Values = ListValues<'a>;

    fn to_world_values(self, cx: &BrandedCallContext<'_>) -> Self::Values {
        let (vm, realm) = (cx.vm(), cx.realm());
        if self
            .iter()
            .all(|value| !value.is_object() || !is_of_another_world(vm, realm, value.as_object().shape().realm()))
        {
            return ListValues::Lent(self);
        }
        let converted = MarkedVec::new(Vm::of_this_thread());
        for value in self {
            converted.push(value.to_world_value(cx).value);
        }
        ListValues::Converted(converted)
    }
}

/// Arguments followed by a list of raw values, as the variadic arguments of a call, each converted for the world of
/// the callback as a value of another call is.
pub(crate) struct Variadic<'a, A>(pub(crate) A, pub(crate) &'a [raw::Value]);

impl<A: CallbackArguments> CallbackArguments for Variadic<'_, A> {
    type Values = ListValues<'static>;

    fn to_world_values(self, cx: &BrandedCallContext<'_>) -> Self::Values {
        let converted = MarkedVec::new(Vm::of_this_thread());
        self.0
            .to_world_values(cx)
            .with_values(|values| converted.extend_from_slice(values));
        for value in self.1 {
            converted.push(value.to_world_value(cx).value);
        }
        ListValues::Converted(converted)
    }
}

/// A list of values converted for the world of a callback, which lends the values that need no conversion as they are.
// NB: A MarkedVec keeps the converted values alive until the call, as the conversion of each can collect garbage.
pub(crate) enum ListValues<'a> {
    Lent(&'a [raw::Value]),
    Converted(MarkedVec<'static, raw::Value>),
}

impl ArgumentValues for ListValues<'_> {
    fn with_values<R>(&self, steps: impl FnOnce(&[raw::Value]) -> R) -> R {
        match self {
            Self::Lent(values) => steps(values),
            Self::Converted(values) => steps(&values.values()),
        }
    }
}

/// An iterator result object, https://tc39.es/ecma262/#sec-createiterresultobject, created in the realm of the call.
pub(crate) struct IteratorResult<T> {
    pub(crate) value: T,
    pub(crate) done: bool,
}

impl<T: ToWorldValue> ToWorldValue for IteratorResult<T> {
    fn to_world_value<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        let value = self.value.to_world_value(cx).value;
        Value::new(raw::Value::from_object(create_iterator_result_object(
            cx.vm(),
            cx.realm(),
            value,
            self.done,
        )))
    }
}

/// The value converted for the world of the realm, for the bindings' own promise steps, which keep values of the
/// promises they wait for in a promise of the realm, and for the values that exceptions throw into the realm.
pub(in crate::bindings) fn value_for_world_of_realm(vm: &Vm, realm: Gc<raw::Realm>, value: raw::Value) -> raw::Value {
    with_call_context(vm, realm, |cx| value.to_world_value(cx).value)
}

/// The wrapper in the realm of the same platform object as the object, if it is one, which no script runs to find.
pub(crate) fn same_platform_object_in_realm(
    vm: &Vm,
    realm: Gc<raw::Realm>,
    object: Gc<raw::Object>,
) -> Option<Gc<raw::Object>> {
    same_platform_object_in_realm_of(vm, realm, object)
}
