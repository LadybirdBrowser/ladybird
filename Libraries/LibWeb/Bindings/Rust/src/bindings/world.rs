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
//! Why this keeps the worlds apart:
//! - A branded value cannot outlive the closure of its call: the result of `with_brand()` names no brand, and a field
//!   of a struct that outlives the call cannot name a lifetime that only the closure knows. So nothing can keep a
//!   value of one call and return it from another, except through `StoredValue` and `StoredPromise`.
//! - The brands of two calls never unify, as each is a fresh lifetime that the closure knows nothing about, and the
//!   brand is invariant. So a value of one call cannot be passed where a value of another call is expected.
//! - Values that outlive a call are kept as `StoredValue` and `StoredPromise`, which name no brand. Storing a value is
//!   always allowed, and the only way back to a branded value is `load()`, which converts the value for the world of
//!   the call that loads it: a wrapper of the same platform object in that world, a structured clone, or a promise
//!   that mirrors the stored one.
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
use core::ops::Deref;

use libjs_rust::api::{self as raw, Gc, ThrowCompletionOr, Trace};

use crate::bindings::CallContext;
use crate::bindings::conversions::ToJs;
use crate::bindings::promise::{WebIdlPromise, promise_object};
use crate::bindings::world_value::{
    operation_promise_object_for_world_of_call, promise_object_for_world_of_call, value_for_world_of_call,
};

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

impl Value<'_> {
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

/// A Promise object of the wrapper world of the call whose context has the brand `'w`.
pub(crate) type Promise<'w> = Object<'w, raw::Promise>;

/// The context of a call whose values are branded with `'w`: a `CallContext`, which unbranded code takes as it is, and
/// the brand. There is only ever one context of a brand, which `CallContext::with_brand()` creates.
// NB: The context derefs to the CallContext but does not deref mutably, as replacing it through a mutable reference
//     would change the realm, and with it the world, that the values of the brand are of.
pub(crate) struct BrandedCallContext<'w> {
    call_context: CallContext<'w>,
    brand: Brand<'w>,
}

impl<'w> Deref for BrandedCallContext<'w> {
    type Target = CallContext<'w>;

    fn deref(&self) -> &CallContext<'w> {
        &self.call_context
    }
}

impl CallContext<'_> {
    /// Runs the steps with a context of the same realm whose values carry a brand that no other call has.
    pub(crate) fn with_brand<R>(&self, steps: impl for<'w> FnOnce(&mut BrandedCallContext<'w>) -> R) -> R {
        steps(&mut BrandedCallContext {
            call_context: CallContext::new(self.vm(), self.realm()),
            brand: PhantomData,
        })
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

    /// The promise that the C++ steps of an operation return, which is for the call alone, as script of the world of
    /// the call sees it: the promise itself if it is of that world, and else the promise of the realm of the call that
    /// mirrors it, which reports its rejection in place of the promise. Only the bindings call this.
    pub(in crate::bindings) fn operation_promise(&self, promise: Gc<raw::Promise>) -> Promise<'w> {
        Object::new(operation_promise_object_for_world_of_call(self, promise))
    }

    /// The JS value of a result of the call, for the generated bindings to return to script.
    pub(in crate::bindings) fn return_value(&self, result: impl ReturnValue<'w>) -> raw::Value {
        result.into_raw_value()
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
        Value::new(value_for_world_of_call(cx, self.0))
    }

    /// The value as load() returns it, except that a Promise is the promise that StoredPromise::load() returns. This
    /// may run script too.
    pub(crate) fn load_mirroring_a_promise<'w>(self, cx: &BrandedCallContext<'w>) -> Value<'w> {
        if self.0.is_object()
            && let Some(promise) = self.0.as_object().downcast::<raw::Promise>()
        {
            return Value::new(raw::Value::from_object(promise_object_for_world_of_call(cx, promise)));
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
}

/// NB: Storing a value of any world is safe, as loading it converts it for the world that loads it.
impl From<raw::Value> for StoredValue {
    fn from(value: raw::Value) -> Self {
        Self(value)
    }
}

/// A stored value converted for the world of the realm of the context.
impl ToJs for StoredValue {
    fn to_js(self, cx: &CallContext) -> ThrowCompletionOr<raw::Value> {
        Ok(cx.with_brand(|cx| self.load(cx).raw()))
    }
}

/// A promise that an object keeps beyond the call that created it, which it returns to script of every world as that
/// world may see it.
#[derive(Clone, Copy, Trace)]
#[repr(transparent)]
pub(crate) struct StoredPromise(WebIdlPromise);

impl StoredPromise {
    /// The promise as script of the world of the call sees it: the promise itself if it is of that world, and else the
    /// promise of the realm of the call that mirrors it.
    pub(crate) fn load<'w>(self, cx: &BrandedCallContext<'w>) -> Promise<'w> {
        Object::new(promise_object_for_world_of_call(cx, promise_object(self.0)))
    }

    /// The promise without a world, for code that does not take branded values yet.
    pub(crate) fn raw(self) -> WebIdlPromise {
        self.0
    }
}

/// NB: Storing a promise of any world is safe, as loading it mirrors it for the world that loads it.
impl From<WebIdlPromise> for StoredPromise {
    fn from(promise: WebIdlPromise) -> Self {
        Self(promise)
    }
}

impl ToJs for StoredPromise {
    fn to_js(self, cx: &CallContext) -> ThrowCompletionOr<raw::Value> {
        Ok(cx.with_brand(|cx| raw::Value::from_object(self.load(cx).raw())))
    }
}
