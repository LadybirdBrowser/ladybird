/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values that an object stores once and returns to script of every wrapper world, as the data of a message or the
//! state of the history: they are of the realm of one world, which script of another world must not see, as it would
//! reach the objects of that realm through them.
//!
//! Script of another world sees the same platform object through its own wrapper, and any other object as a structured
//! clone in its own realm, which the realm keeps for as long as the value lives, so that each read returns the same
//! clone, as other browsers do for their isolated worlds.
//!
//! Nothing of this is created for script of the world of the stored values, so the main world pays for none of it.

use libjs_rust::api::{Gc, Object, Realm, Value, Vm, WeakMap, wrappable_of};

use crate::bindings::CallContext;
use crate::bindings::realm_data::{realm_data, wrapper_world_if_set_up};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::{structured_deserialize_with_transfer, structured_serialize_with_transfer};

#[cfg(web_idl_bindings)]
use crate::bindings::generated::wrapper_of_rust_interface_object_in_realm;

/// Without the generated bindings there are no wrappers of interfaces implemented in Rust.
#[cfg(not(web_idl_bindings))]
fn wrapper_of_rust_interface_object_in_realm(_: &CallContext, _: Gc<Object>) -> Option<Gc<Object>> {
    None
}

/// Whether script of the realm is of another wrapper world than the realm of a stored value.
fn is_of_another_world(vm: &Vm, realm: Gc<Realm>, value_realm: Gc<Realm>) -> bool {
    if value_realm == realm {
        return false;
    }
    match (
        wrapper_world_if_set_up(vm, realm),
        wrapper_world_if_set_up(vm, value_realm),
    ) {
        (Some(world), Some(value_world)) => world != value_world,
        _ => false,
    }
}

/// The weak map of the realm in the slot, which the first use creates.
fn weak_map_in(vm: &Vm, realm: Gc<Realm>, slot: &core::cell::Cell<Option<Gc<WeakMap>>>) -> Gc<WeakMap> {
    if let Some(map) = slot.get() {
        return map;
    }
    let map = WeakMap::create(vm, realm);
    slot.set(Some(map));
    map
}

/// The wrapper in the world of the realm of the call of the object that the platform object wraps, if it is a
/// platform object.
fn same_platform_object_in_realm_of_call(cx: &CallContext, object: Gc<Object>) -> Option<Gc<Object>> {
    if let Some(wrappable) = wrappable_of(&object) {
        // SAFETY: A platform object holds a live Bindings::Wrappable, and the realm of a call is a realm of LibWeb.
        return Some(unsafe { wrap_wrappable_in_realm(cx.vm(), cx.realm(), wrappable) });
    }
    wrapper_of_rust_interface_object_in_realm(cx, object)
}

/// The value that an object stored, as script of the realm of the call may see it: the value itself if it is no object
/// or an object of a realm of the world of the call, the wrapper of the same platform object in the world of the call,
/// or else the clone of the value in the realm of the call, or null if the value cannot be cloned.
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
    if let Some(wrapper) = same_platform_object_in_realm_of_call(cx, object) {
        return Value::from_object(wrapper);
    }

    let data = realm_data(vm, realm);
    let clones = weak_map_in(vm, realm, &data.world_value_clones);
    if let Some(clone) = clones.weak_map_get(value.as_cell()) {
        return clone;
    }
    let clone = structured_serialize_with_transfer(cx, value, &[]).map_or(Value::NULL, |serialized| {
        let deserialized = structured_deserialize_with_transfer(cx, serialized);
        TransferRecord::discard(serialized);
        deserialized.map_or(Value::NULL, |record| record.deserialized)
    });
    clones.weak_map_set(vm, value.as_cell(), clone);
    clone
}
