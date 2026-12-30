/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values and the promises that an object stores once and returns to script of every wrapper world, as the data of
//! a message, the state of the history or the ready promise of a font face set: they are of the realm of one world,
//! which script of another world must not see, as it would reach the objects of that realm through them.
//!
//! Script of another world sees the same platform object through its own wrapper, and any other object as a structured
//! clone in its own realm, which the realm keeps for as long as the value lives, so that each read returns the same
//! clone, as other browsers do for their isolated worlds. A promise is a promise of the realm of the world that mirrors
//! the stored promise: the realm creates it on first use and keeps it for as long as the stored promise lives, and it
//! settles as the stored promise does, with the value or the reason that script of the world sees.
//!
//! Nothing of this is created for script of the world of the stored values, so the main world pays for none of it.

use libjs_rust::api::{
    Gc, NativeClosure, NativeFunction, Object, Promise, PromiseState, PropertyKey, Realm, ThrowCompletionOr, Trace,
    Value, Vm, wrappable_of,
};

use crate::bindings::CallContext;
use crate::bindings::conversions::{window_proxy_from_object, window_proxy_to_js};
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{WebIdlPromise, create_promise, promise_object, reject_promise};
use crate::bindings::realm_data::{is_of_another_world, page_object_of_handle, realm_data, weak_map_in};
use crate::bindings::world::with_call_context;
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::{structured_deserialize_with_transfer, structured_serialize_with_transfer};

#[cfg(web_idl_bindings)]
use crate::bindings::generated::wrapper_of_rust_interface_object_in_realm;

/// Without the generated bindings there are no wrappers of interfaces implemented in Rust.
#[cfg(not(web_idl_bindings))]
fn wrapper_of_rust_interface_object_in_realm(
    _: &crate::bindings::world::BrandedCallContext<'_>,
    _: Gc<Object>,
) -> Option<Gc<Object>> {
    None
}

/// The wrapper in the world of the realm of the call of the object that the platform object wraps, if it is a
/// platform object, or the WindowProxy that script of the realm of the call sees for the same browsing context, if it
/// is a WindowProxy.
fn same_platform_object_in_realm_of_call(cx: &CallContext, object: Gc<Object>) -> Option<Gc<Object>> {
    if let Some(window_proxy) = window_proxy_from_object(object) {
        return Some(cx.with_brand(|cx| window_proxy_to_js(cx, window_proxy)).as_object());
    }
    if let Some(wrappable) = wrappable_of(&object) {
        // SAFETY: A platform object holds a live Bindings::Wrappable, and the realm of a call is a realm of LibWeb.
        return Some(unsafe { wrap_wrappable_in_realm(cx.vm(), cx.realm(), wrappable) });
    }
    cx.with_brand(|cx| wrapper_of_rust_interface_object_in_realm(cx, object))
}

/// The wrapper in the realm of the same platform object as the object, if it is one.
pub(in crate::bindings) fn same_platform_object_in_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
) -> Option<Gc<Object>> {
    with_call_context(vm, realm, |cx| {
        same_platform_object_in_realm_of_call(cx.call_context(), object)
    })
}

/// The value that an object stored, as script of the realm of the call may see it: the value itself if it is no object
/// or an object of a realm of the world of the call, the wrapper of the same platform object in the world of the call,
/// or else the clone of the value in the realm of the call, or null if the value cannot be cloned. A handle that a
/// content script has for an object of the page counts as that object.
pub(crate) fn value_for_world_of_call(cx: &CallContext, value: Value) -> Value {
    if !value.is_object() {
        return value;
    }
    let vm = cx.vm();
    let realm = cx.realm();
    let object = value.as_object();
    if !is_of_another_world(vm, realm, object.shape().realm()) {
        return value;
    }
    if let Some(page_object) = page_object_of_handle(value) {
        return value_for_world_of_call(cx, page_object);
    }
    if let Some(wrapper) = same_platform_object_in_realm_of_call(cx, object) {
        return Value::from_object(wrapper);
    }

    let data = realm_data(vm, realm);
    let clones = weak_map_in(vm, realm, &data.world_value_clones);
    if let Some(clone) = clones.weak_map_get(value.as_cell()) {
        return clone;
    }
    let serialized = with_call_context(vm, object.shape().realm(), |cx| {
        structured_serialize_with_transfer(cx, value, &[] as &[Gc<Object>])
    });
    let clone = serialized.map_or(Value::NULL, |serialized| {
        let deserialized = cx.with_brand(|cx| {
            structured_deserialize_with_transfer(cx, serialized).map_or(Value::NULL, |record| record.deserialized)
        });
        TransferRecord::discard(serialized);
        deserialized
    });
    // NB: Serializing the value runs the getters of its objects, which may have read the same value through here.
    if let Some(clone) = clones.weak_map_get(value.as_cell()) {
        return clone;
    }
    clones.weak_map_set(vm, value.as_cell(), clone);
    clone
}

/// Makes `value` what value_for_world_of_call() gives script of the realm of the call for `stored` from now on, which
/// must be a value of another world that it found no clone of, so that a getter that stands in for it with an object
/// of its own returns the same object every time.
pub(crate) fn set_value_for_world_of_call(cx: &CallContext, stored: Value, value: Value) {
    let vm = cx.vm();
    let realm = cx.realm();
    let clones = weak_map_in(vm, realm, &realm_data(vm, realm).world_value_clones);
    assert!(
        clones
            .weak_map_get(stored.as_cell())
            .is_some_and(|clone| clone.is_null()),
        "only a value of another world without a clone gets a value of its own"
    );
    clones.weak_map_set(vm, stored.as_cell(), value);
}

/// The promise that an object stored, as script of the realm of the call may see it: the promise itself if it is of a
/// realm of the world of the call, and else the promise of the realm of the call that mirrors it.
pub(crate) fn promise_object_for_world_of_call(cx: &CallContext, stored: Gc<Promise>) -> Gc<Promise> {
    mirror_promise_for_world_of_call(cx, stored, Mirror::OfStoredPromise)
}

/// The Promise object that the C++ steps of an operation return, which is for the call alone, as script of the realm of
/// the call may see it: the promise itself if it is of a realm of the world of the call, and else the promise of the
/// realm of the call that mirrors it. No script of the world of the promise sees it then, so it is handled, and a
/// rejection of the mirror that script of the world of the call does not handle is reported to that world instead.
pub(crate) fn operation_promise_object_for_world_of_call(cx: &CallContext, promise: Gc<Promise>) -> Gc<Promise> {
    mirror_promise_for_world_of_call(cx, promise, Mirror::OfOperationResult)
}

/// What a mirror stands in for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mirror {
    /// A promise that script of its own world may see as well, whose rejection that world reports if it does not
    /// handle it, but not the world of the mirror.
    OfStoredPromise,
    /// The promise of an operation, which only script of the world of the mirror sees, which reports its rejection if
    /// it does not handle it.
    OfOperationResult,
}

fn mirror_promise_for_world_of_call(cx: &CallContext, promise: Gc<Promise>, kind: Mirror) -> Gc<Promise> {
    let vm = cx.vm();
    let realm = cx.realm();
    if !is_of_another_world(vm, realm, promise.shape().realm()) {
        return promise;
    }

    let data = realm_data(vm, realm);
    let mirrors = weak_map_in(vm, realm, &data.world_promise_mirrors);
    let key = Value::from_object(promise.upcast::<Object>()).as_cell();
    if let Some(mirror) = mirrors.weak_map_get(key) {
        return mirror.as_object().downcast::<Promise>().expect("a mirror is a Promise");
    }

    let mirror = create_promise(vm, realm);
    mirrors.weak_map_set(vm, key, Value::from_object(mirror.promise()));
    // NB: Reading a stored promise in another world must not report a rejection that its own world does not.
    if kind == Mirror::OfStoredPromise {
        promise_object(mirror).set_is_handled();
    }
    match promise.state() {
        PromiseState::Fulfilled => settle_mirror(vm, mirror, PromiseState::Fulfilled, promise.result()),
        PromiseState::Rejected => {
            if kind == Mirror::OfOperationResult {
                promise.mark_handled(vm);
            }
            settle_mirror(vm, mirror, PromiseState::Rejected, promise.result());
        }
        PromiseState::Pending => {
            // NB: The reactions run in the realm of the mirror, which they capture.
            let name = const { PropertyKey::from_constant_string("") };
            let on_fulfilled =
                NativeFunction::create_closure(vm, MirrorFulfilled { mirror }, 1, &name, Some(realm), None);
            let on_rejected =
                NativeFunction::create_closure(vm, MirrorRejected { mirror }, 1, &name, Some(realm), None);
            let (on_fulfilled, on_rejected) = (
                Value::from_object(on_fulfilled.upcast::<Object>()),
                Value::from_object(on_rejected.upcast::<Object>()),
            );
            match kind {
                // NB: Reading the promise in another world must not change what script of its own world observes, so
                //     the reactions leave the stored promise unhandled if it was, and its world still reports its
                //     rejection.
                Mirror::OfStoredPromise => {
                    promise.perform_then_on_pending_without_handling(vm, on_fulfilled, on_rejected);
                }
                Mirror::OfOperationResult => {
                    promise.perform_then(vm, on_fulfilled, on_rejected, None);
                }
            }
        }
    }
    promise_object(mirror)
}

/// Upon fulfillment of a pending promise.
#[derive(Trace)]
struct MirrorFulfilled {
    mirror: WebIdlPromise,
}

impl NativeClosure for MirrorFulfilled {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        settle_mirror(vm, self.mirror, PromiseState::Fulfilled, vm.argument(0));
        Ok(Value::UNDEFINED)
    }
}

/// Upon rejection of a pending promise.
#[derive(Trace)]
struct MirrorRejected {
    mirror: WebIdlPromise,
}

impl NativeClosure for MirrorRejected {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        settle_mirror(vm, self.mirror, PromiseState::Rejected, vm.argument(0));
        Ok(Value::UNDEFINED)
    }
}

/// Settles the mirror as the promise settled, with the value or the reason as script of the realm of the mirror sees it.
fn settle_mirror(vm: &Vm, mirror: WebIdlPromise, state: PromiseState, result: Value) {
    let realm = mirror.promise().shape().realm();
    with_temporary_execution_context(realm, || {
        let cx = CallContext::new(vm, realm);
        let result = value_for_world_of_call(&cx, result);
        if matches!(state, PromiseState::Fulfilled) {
            // NB: The stored promise is fulfilled with the value already, so the mirror is too, without looking for a
            //     then() of the value, which script of the world of the mirror could define.
            promise_object(mirror).fulfill(vm, result);
        } else {
            reject_promise(vm, mirror, result);
        }
    });
}
