/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime helpers of the intrinsics JIT code calls without a native frame (`libjs_jit::snapshot::IntrinsicHelpers`).
//! Each returns a value, or the empty value, having done nothing observable, for anything it does not handle; the
//! code then exits to the interpreter, which runs the instruction itself.

use ak::Utf16FlyString;
use libjs_runtime_macros::jit_abi;

use crate::bytecode::executable::{KeyedPropertyLookup, KeyedPropertyLookupCache, PropertyLookupCacheEntryType};
use crate::gc::class::GcCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::array_prototype::has_unobservable_element_writes;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::module_namespace_object::ModuleNamespaceObject;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::{PropertyKey, StringMayBeNumber};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::ShapeKey;
use crate::runtime::string_object::StringObject;
use crate::runtime::typed_array::{ContentType, TypedArrayBase};

/// The primitive string for an already mapped ASCII word.
///
/// # Safety
///
/// `word` must hold an AK short ASCII string with a valid tag, length
/// and zeroed unused bytes.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_short_string_cache_miss(vm: &Vm, word: u64) -> u64 {
    debug_assert!(ak::has_short_ascii_storage(word as usize));
    // SAFETY: A short ASCII word is already a fly string. Its storage
    // needs no reference count.
    let string = unsafe { Utf16FlyString::from_raw_owned(word as usize) };
    Value::from_string(PrimitiveString::create_after_short_string_cache_miss(vm, &string)).0
}

/// The key snapshot of a for-in loop, where the receiver's shape already has one.
#[jit_abi]
pub extern "C" fn libjs_jit_open_property_iteration(_vm: &Vm, receiver: u64) -> u64 {
    use crate::interpreter::slow_paths::property_access::cached_property_iterator_for_shape;
    let receiver = Value::from_bits(receiver);
    if receiver.is_object()
        && let Some(keys) = cached_property_iterator_for_shape(receiver.as_object())
    {
        return Value::with_cell_tag(libjs_abi::value::IS_CELL_BIT, keys).0;
    }
    Value::EMPTY.0
}

/// The packed-array path of Array.prototype.splice, without coercions or
/// calls of species constructors, for calls whose result is used.
///
/// # Safety
///
/// Like `splice_packed_array()`.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_array_splice(
    vm: &Vm,
    receiver: u64,
    start: i32,
    delete_count: i32,
    items: *const Value,
    item_count: u32,
) -> u64 {
    // SAFETY: The caller promises the same.
    unsafe { splice_packed_array::<true>(vm, receiver, start, delete_count, items, item_count) }
}

/// Like `libjs_jit_array_splice()`, for calls whose result is unused.
///
/// # Safety
///
/// Like `splice_packed_array()`.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_array_splice_without_result(
    vm: &Vm,
    receiver: u64,
    start: i32,
    delete_count: i32,
    items: *const Value,
    item_count: u32,
) -> u64 {
    // SAFETY: The caller promises the same.
    unsafe { splice_packed_array::<false>(vm, receiver, start, delete_count, items, item_count) }
}

/// Splices a packed array, and returns the array of the removed elements with `RETURNS_REMOVED` or undefined without,
/// or returns the empty value for other receivers. All checks precede the observable work.
///
/// # Safety
///
/// `items` points to `item_count` live, aligned values on the caller's native
/// stack, outside any object's element storage, for the duration of the call.
unsafe fn splice_packed_array<const RETURNS_REMOVED: bool>(
    vm: &Vm,
    receiver: u64,
    start: i32,
    delete_count: i32,
    items: *const Value,
    item_count: u32,
) -> u64 {
    let receiver = Value::from_bits(receiver);
    if !receiver.is_object() {
        return Value::EMPTY.0;
    }
    let Some(array) = receiver.as_object().downcast::<Array>() else {
        return Value::EMPTY.0;
    };
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if array.realm() != realm
        || !has_unobservable_element_writes(&array)
        || array.shape().property_count() != 0
        || !realm_watchpoints::array_species_is_unchanged(vm, realm)
    {
        return Value::EMPTY.0;
    }
    let length = array.indexed_array_like_size();
    let start = if start < 0 {
        (i64::from(length) + i64::from(start)).max(0) as u32
    } else {
        (start as u32).min(length)
    };
    let delete_count = (delete_count.max(0) as u32).min(length - start);
    if u64::from(length - delete_count) + u64::from(item_count) > u64::from(u32::MAX) {
        return Value::EMPTY.0;
    }
    let result = if RETURNS_REMOVED {
        Value::from_object(Array::create_from_packed_range(vm, realm, &array, start, delete_count))
    } else {
        Value::UNDEFINED
    };
    // SAFETY: The caller keeps these values on its native stack, which GC
    // scans while allocating the result. Element storage growth does not collect.
    let items = unsafe { ak::slice_from_raw_parts(items, item_count as usize) };
    array.splice_packed_indexed_elements(start, delete_count, items.iter().copied());
    result.0
}

/// The property key of a string or symbol, which converting runs no code for.
fn string_or_symbol_key(vm: &Vm, key: Value) -> Option<PropertyKey> {
    if !key.is_string() && !key.is_symbol() {
        return None;
    }
    key.to_property_key(vm).ok()
}

/// Whether looking up properties of the object runs no code and cannot throw. Proxies run traps, the bindings of
/// module namespaces may be uninitialized, and platform objects may check their embedder's rules.
fn has_ordinary_lookups(object: Gc<Object>) -> bool {
    // NB: Neither class has subclasses.
    let class = object.class();
    !core::ptr::eq(class, ProxyObject::CLASS)
        && !core::ptr::eq(class, ModuleNamespaceObject::CLASS)
        && !object.is_platform_object()
}

/// Whether the object is an ECMAScript function that has the property `key` without having made it yet.
fn has_lazy_function_property(object: Gc<Object>, key: &PropertyKey) -> bool {
    as_ecmascript_function_object(object).is_some_and(|function| function.has_lazy_property(key))
}

/// Whether looking up the property `key` of the object creates nothing.
fn lookup_creates_nothing(object: Gc<Object>, key: &PropertyKey) -> bool {
    if has_lazy_function_property(object, key) {
        return false;
    }
    if key.is_number() {
        return !object.is::<StringObject>()
            && !object
                .downcast::<TypedArrayBase>()
                .is_some_and(|typed_array| typed_array.content_type() == ContentType::BigInt);
    }
    !key.is_string() || !object.has_intrinsic_accessors()
}

/// Whether looking up the property `key` creates nothing in the object or in its prototypes.
fn prototype_chain_lookup_creates_nothing(object: Gc<Object>, key: &PropertyKey) -> bool {
    let mut holder = Some(object);
    while let Some(current) = holder {
        if !lookup_creates_nothing(current, key) {
            return false;
        }
        holder = current.prototype();
    }
    true
}

/// The fly string of a string key.
fn fly_string_key(vm: &Vm, key: Value) -> Option<Utf16FlyString> {
    key.is_string().then(|| key.as_string().fly_string(vm))
}

/// Whether an object whose own string-keyed properties are those of its shape has the own property `name`, from the
/// VM's keyed property lookup cache, whose entries for an own property or its absence this remembers too, or from its
/// shape. Returns `None` for other objects and for array indices.
fn has_own_string_property(vm: &Vm, object: Gc<Object>, name: &Utf16FlyString) -> Option<bool> {
    if !object.own_string_keyed_properties_are_in_shape() {
        return None;
    }
    let shape = object.shape();
    let cache = vm.keyed_property_lookup_cache();
    let index = KeyedPropertyLookupCache::entry_index_for(shape, name);
    if let Some(entry) = cache.lookup(index, shape, name)
        && entry.shape_key() == Some(ShapeKey::of(shape))
    {
        // NB: Only names that are no array indices have entries, since the shape does not hold indexed properties.
        match entry.entry_type {
            PropertyLookupCacheEntryType::GetOwnProperty => return Some(true),
            PropertyLookupCacheEntryType::GetPropertyInPrototypeChain
            | PropertyLookupCacheEntryType::GetMissingProperty
            | PropertyLookupCacheEntryType::MissingOwnProperty => return Some(false),
            _ => {}
        }
    }
    // NB: Array indices are indexed properties, which the shape does not hold.
    let key = PropertyKey::from_fly_string(name.clone(), StringMayBeNumber::Yes);
    if key.is_number() {
        return None;
    }
    let metadata = shape.lookup(&key);
    cache.set_entry(
        index,
        KeyedPropertyLookup {
            entry_type: if metadata.is_some() {
                PropertyLookupCacheEntryType::GetOwnProperty
            } else {
                PropertyLookupCacheEntryType::MissingOwnProperty
            },
            property_offset: metadata.map_or(0, |metadata| metadata.offset),
            ..KeyedPropertyLookup::for_shape(ShapeKey::of(shape))
        },
        name,
    );
    Some(metadata.is_some())
}

/// `Object.prototype.hasOwnProperty` called on `object` with `key`.
///
/// JIT code calls this with its VM.
#[jit_abi]
pub extern "C" fn libjs_jit_has_own_property(vm: &Vm, object: u64, key: u64) -> u64 {
    let (object, key) = (Value::from_bits(object), Value::from_bits(key));
    if !object.is_object() || !has_ordinary_lookups(object.as_object()) {
        return Value::EMPTY.0;
    }
    let object = object.as_object();
    let key = if key.is_int32() && key.as_i32() >= 0 {
        PropertyKey::from(key.as_i32().cast_unsigned())
    } else {
        // NB: Objects with other own string-keyed properties, like the length of arrays, need no fly string.
        if object.own_string_keyed_properties_are_in_shape()
            && let Some(name) = fly_string_key(vm, key)
            && let Some(result) = has_own_string_property(vm, object, &name)
        {
            return Value::from_bool(result).0;
        }
        let Some(key) = string_or_symbol_key(vm, key) else {
            return Value::EMPTY.0;
        };
        key
    };
    if has_lazy_function_property(object, &key) {
        return Value::TRUE.0;
    }
    if !lookup_creates_nothing(object, &key) {
        return Value::EMPTY.0;
    }
    object
        .has_own_property(vm, &key)
        .map_or(Value::EMPTY, Value::from_bool)
        .0
}

/// `key in object`.
///
/// JIT code calls this with its VM.
#[jit_abi]
pub extern "C" fn libjs_jit_has_property(vm: &Vm, key: u64, object: u64) -> u64 {
    let (key_value, object) = (Value::from_bits(key), Value::from_bits(object));
    let index_key = key_value.is_int32() && key_value.as_i32() >= 0;
    if !object.is_object() || !(key_value.is_string() || key_value.is_symbol() || index_key) {
        return Value::EMPTY.0;
    }
    // NB: [[HasProperty]] of ordinary objects asks their prototypes, so every object of the chain must look up its
    //     properties without running code.
    let mut holder = Some(object.as_object());
    while let Some(current) = holder {
        if !has_ordinary_lookups(current) {
            return Value::EMPTY.0;
        }
        holder = current.prototype();
    }
    if index_key {
        let key = PropertyKey::from(key_value.as_i32().cast_unsigned());
        if !prototype_chain_lookup_creates_nothing(object.as_object(), &key) {
            return Value::EMPTY.0;
        }
        return object
            .as_object()
            .has_property(vm, &key)
            .map_or(Value::EMPTY, Value::from_bool)
            .0;
    }
    let name = fly_string_key(vm, key_value);
    let mut holder = Some(object.as_object());
    while let Some(current) = holder {
        match name
            .as_ref()
            .and_then(|name| has_own_string_property(vm, current, name))
        {
            Some(true) => return Value::TRUE.0,
            Some(false) => holder = current.prototype(),
            None => {
                let Some(key) = string_or_symbol_key(vm, key_value) else {
                    return Value::EMPTY.0;
                };
                if has_lazy_function_property(current, &key) {
                    return Value::TRUE.0;
                }
                if !prototype_chain_lookup_creates_nothing(current, &key) {
                    return Value::EMPTY.0;
                }
                return current.has_property(vm, &key).map_or(Value::EMPTY, Value::from_bool).0;
            }
        }
    }
    Value::FALSE.0
}

/// `GetIterator(iterable, sync)` in fast array mode (see `get_iterator()` in the interpreter's slow paths): the
/// iterable, if it is an array whose iterator method is `%Array.prototype.values%` of the realm of JIT code and whose
/// iterators have the builtin `next` method, so that nothing can observe the iterator GetIterator would make. The
/// empty value otherwise.
///
/// JIT code calls this with its VM.
#[jit_abi]
pub extern "C" fn libjs_jit_open_array_iteration(vm: &Vm, iterable: u64) -> u64 {
    let iterable = Value::from_bits(iterable);
    if !iterable.is_object() {
        return Value::EMPTY.0;
    }
    let array = iterable.as_object();
    if array.downcast::<Array>().is_none() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !realm_watchpoints::array_is_iterated_unobservably(vm, realm, &array) {
        return Value::EMPTY.0;
    }
    iterable.0
}
