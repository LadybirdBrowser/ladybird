/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Objects, their properties and their internal methods.
//!
//! The exported functions of this file, and of the files that share its conversions, run on the thread that owns the
//! VM, and trust their arguments: `vm` is the embedder's VM, whose storage starts with the runtime's; objects, realms
//! and environments are live cells of its heap; a JSPropertyKey pointer points to a key that outlives the call; and
//! out parameters point to writable storage. Cells these functions return are not rooted: like every engine value,
//! they stay alive while the stack or a root reaches them.
//!
//! Completions follow the conventions of abi_types.rs, which are those of LibJS/HostObjectABI.h.

#![allow(
    clippy::missing_safety_doc,
    reason = "the module documentation states the contract every exported function shares"
)]

use crate::embedding::abi_types::{
    JSRealm, cell_from_abi, completion_into_abi, object_into_abi, optional_cell_from_abi, optional_object_into_abi,
    property_key_from_abi, vm_from_abi,
};
use crate::embedding::function::{JSNativeFunction, raw_native_function_from_abi};
use crate::layout::cell::Gc;
use crate::layout::host_class::{
    JS_PD_CONFIGURABLE, JS_PD_ENUMERABLE, JS_PD_HAS_CONFIGURABLE, JS_PD_HAS_ENUMERABLE, JS_PD_HAS_GET,
    JS_PD_HAS_PROPERTY_OFFSET, JS_PD_HAS_SET, JS_PD_HAS_VALUE, JS_PD_HAS_WRITABLE, JS_PD_PRESENT, JS_PD_WRITABLE,
    JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY, JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN, JSCompletion, JSGetCacheMetadata,
    JSObject, JSPropertyDescriptor, JSPropertyKey, JSSetCacheMetadata, JSVM, JSValue,
};
use crate::layout::value::Value;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, Object, PropertyLookupPhase, ShouldThrowExceptions,
};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::PropertyDescriptor;

// Conversions between the C types and the runtime's own, which the other files of the embedding module share.

const _: () = assert!(size_of::<JSValue>() == size_of::<Value>());

/// # Safety
///
/// `function` must be null or a live function object.
pub(crate) unsafe fn optional_function_from_abi(function: *mut JSObject) -> Option<Gc<FunctionObject>> {
    // SAFETY: The caller passes null or a live object.
    unsafe { optional_cell_from_abi::<JSObject>(function) }
        .map(|function| function.downcast::<FunctionObject>().expect("the object is a function"))
}

const ABSENT_PROPERTY_DESCRIPTOR: JSPropertyDescriptor = JSPropertyDescriptor {
    value: 0,
    get: core::ptr::null_mut(),
    set: core::ptr::null_mut(),
    property_offset: 0,
    flags: 0,
};

pub(crate) fn property_descriptor_to_abi(descriptor: Option<&PropertyDescriptor>) -> JSPropertyDescriptor {
    let mut abi_descriptor = ABSENT_PROPERTY_DESCRIPTOR;
    let Some(descriptor) = descriptor else {
        return abi_descriptor;
    };
    let mut flags = JS_PD_PRESENT;
    if let Some(value) = descriptor.value {
        flags |= JS_PD_HAS_VALUE;
        abi_descriptor.value = value.0;
    }
    if let Some(getter) = descriptor.get {
        flags |= JS_PD_HAS_GET;
        abi_descriptor.get = optional_object_into_abi(getter);
    }
    if let Some(setter) = descriptor.set {
        flags |= JS_PD_HAS_SET;
        abi_descriptor.set = optional_object_into_abi(setter);
    }
    let boolean_field_flags = |field: Option<bool>, has_field_flag: u16, field_is_true_flag: u16| match field {
        Some(true) => has_field_flag | field_is_true_flag,
        Some(false) => has_field_flag,
        None => 0,
    };
    flags |= boolean_field_flags(descriptor.writable, JS_PD_HAS_WRITABLE, JS_PD_WRITABLE);
    flags |= boolean_field_flags(descriptor.enumerable, JS_PD_HAS_ENUMERABLE, JS_PD_ENUMERABLE);
    flags |= boolean_field_flags(descriptor.configurable, JS_PD_HAS_CONFIGURABLE, JS_PD_CONFIGURABLE);
    if let Some(property_offset) = descriptor.property_offset {
        flags |= JS_PD_HAS_PROPERTY_OFFSET;
        abi_descriptor.property_offset = property_offset;
    }
    abi_descriptor.flags = flags;
    abi_descriptor
}

/// # Safety
///
/// The getter and setter of the descriptor must be null or live function objects.
pub(crate) unsafe fn property_descriptor_from_abi(abi_descriptor: &JSPropertyDescriptor) -> Option<PropertyDescriptor> {
    let has = |flag: u16| abi_descriptor.flags & flag != 0;
    if !has(JS_PD_PRESENT) {
        return None;
    }
    // SAFETY: The caller passes null or live functions as the getter and setter.
    let accessor_function = |function: *mut JSObject| unsafe { optional_function_from_abi(function) };
    Some(PropertyDescriptor {
        value: has(JS_PD_HAS_VALUE).then_some(Value::from_bits(abi_descriptor.value)),
        get: has(JS_PD_HAS_GET).then(|| accessor_function(abi_descriptor.get)),
        set: has(JS_PD_HAS_SET).then(|| accessor_function(abi_descriptor.set)),
        writable: has(JS_PD_HAS_WRITABLE).then_some(has(JS_PD_WRITABLE)),
        enumerable: has(JS_PD_HAS_ENUMERABLE).then_some(has(JS_PD_ENUMERABLE)),
        configurable: has(JS_PD_HAS_CONFIGURABLE).then_some(has(JS_PD_CONFIGURABLE)),
        property_offset: has(JS_PD_HAS_PROPERTY_OFFSET).then_some(abi_descriptor.property_offset),
    })
}

pub(crate) fn lookup_phase_from_abi(phase: u8) -> PropertyLookupPhase {
    match phase {
        JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY => PropertyLookupPhase::OwnProperty,
        JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN => PropertyLookupPhase::PrototypeChain,
        phase => panic!("{phase} is not a property lookup phase"),
    }
}

/// # Safety
///
/// `metadata` must be null or point to inline cache metadata the runtime handed out for a [[Get]] still running.
pub(crate) unsafe fn get_cache_metadata_from_abi<'metadata>(
    metadata: *mut JSGetCacheMetadata,
) -> Option<&'metadata mut CacheableGetPropertyMetadata> {
    // SAFETY: The runtime passes its own metadata through the embedder unchanged, as the caller guarantees.
    unsafe { metadata.cast::<CacheableGetPropertyMetadata>().as_mut() }
}

/// # Safety
///
/// `metadata` must be null or point to inline cache metadata the runtime handed out for a [[Set]] still running.
pub(crate) unsafe fn set_cache_metadata_from_abi<'metadata>(
    metadata: *mut JSSetCacheMetadata,
) -> Option<&'metadata mut CacheableSetPropertyMetadata> {
    // SAFETY: The runtime passes its own metadata through the embedder unchanged, as the caller guarantees.
    unsafe { metadata.cast::<CacheableSetPropertyMetadata>().as_mut() }
}

/// The bits of the attributes byte of a property, JS::Attribute.
pub const JS_ATTRIBUTE_WRITABLE: u8 = 1 << 0;
pub const JS_ATTRIBUTE_ENUMERABLE: u8 = 1 << 1;
pub const JS_ATTRIBUTE_CONFIGURABLE: u8 = 1 << 2;

const _: () = assert!(JS_ATTRIBUTE_WRITABLE == Attribute::WRITABLE);
const _: () = assert!(JS_ATTRIBUTE_ENUMERABLE == Attribute::ENUMERABLE);
const _: () = assert!(JS_ATTRIBUTE_CONFIGURABLE == Attribute::CONFIGURABLE);

// Creating objects

/// OrdinaryObjectCreate: a new ordinary object of the realm whose [[Prototype]] is `prototype`, which may be null.
/// Returns an unrooted object. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_create(
    vm: *mut JSVM,
    realm: *mut JSRealm,
    prototype: *mut JSObject,
) -> *mut JSObject {
    // SAFETY: See the module documentation.
    let (vm, realm, prototype) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSRealm>(realm),
            optional_cell_from_abi::<JSObject>(prototype),
        )
    };
    object_into_abi(Object::create(vm, realm, prototype))
}

// Operations on objects

/// Get(O, P). Borrows the key. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_get(
    vm: *mut JSVM,
    object: *mut JSObject,
    key: *const JSPropertyKey,
) -> JSCompletion {
    // SAFETY: See the module documentation.
    let (vm, object, key) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSObject>(object),
            property_key_from_abi(key),
        )
    };
    completion_into_abi(object.get(vm, key))
}

/// Set(O, P, V, Throw), with an unused payload. Borrows the key. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_set(
    vm: *mut JSVM,
    object: *mut JSObject,
    key: *const JSPropertyKey,
    value: JSValue,
    throw_exceptions: bool,
) -> JSCompletion {
    // SAFETY: See the module documentation.
    let (vm, object, key) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSObject>(object),
            property_key_from_abi(key),
        )
    };
    let throw_exceptions = if throw_exceptions {
        ShouldThrowExceptions::Yes
    } else {
        ShouldThrowExceptions::No
    };
    completion_into_abi(object.set(vm, key, Value::from_bits(value), throw_exceptions))
}

/// HasOwnProperty(O, P). Borrows the key. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_has_own_property(
    vm: *mut JSVM,
    object: *mut JSObject,
    key: *const JSPropertyKey,
) -> JSCompletion {
    // SAFETY: See the module documentation.
    let (vm, object, key) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSObject>(object),
            property_key_from_abi(key),
        )
    };
    completion_into_abi(object.has_own_property(vm, key))
}

// Defining properties directly in the object's storage, as built-in objects do

/// Stores a data property in the object's own storage, replacing any property of the key, without running any
/// internal method. The attributes are JS_ATTRIBUTE_* bits. Borrows the key. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_define_direct_property(
    vm: *mut JSVM,
    object: *mut JSObject,
    key: *const JSPropertyKey,
    value: JSValue,
    attributes: u8,
) {
    // SAFETY: See the module documentation.
    let (vm, object, key) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSObject>(object),
            property_key_from_abi(key),
        )
    };
    object.define_direct_property(vm, key, Value::from_bits(value), PropertyAttributes::new(attributes));
}

/// Defines a method whose behaviour is a raw native function, as a direct property of the key with the attributes.
/// The function's [[Realm]] is the realm, and its "name" property is the key. Borrows the key. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_object_define_native_function(
    vm: *mut JSVM,
    object: *mut JSObject,
    realm: *mut JSRealm,
    key: *const JSPropertyKey,
    behaviour: JSNativeFunction,
    length: i32,
    attributes: u8,
) {
    // SAFETY: See the module documentation.
    let (vm, object, realm, key) = unsafe {
        (
            vm_from_abi(vm),
            cell_from_abi::<JSObject>(object),
            cell_from_abi::<JSRealm>(realm),
            property_key_from_abi(key),
        )
    };
    object.define_native_function(
        vm,
        realm,
        key,
        raw_native_function_from_abi(behaviour),
        length,
        PropertyAttributes::new(attributes),
        None,
    );
}
