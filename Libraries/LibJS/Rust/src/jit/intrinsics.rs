/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime helpers of the intrinsics JIT code calls without a native frame (`libjs_jit::snapshot::IntrinsicHelpers`).
//! Each returns a value, or the empty value, having done nothing observable, for anything it does not handle; the
//! code then exits to the interpreter, which runs the instruction itself.

use ak::Utf16FlyString;
use libjs_jit::ir::PropertyTest;
use libjs_runtime_macros::jit_abi;

use crate::bytecode::executable::{KeyedPropertyLookup, PropertyLookupCacheEntryType};
use crate::gc::class::GcCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::array_prototype::{clamp_array_index, has_unobservable_element_writes};
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::module_namespace_object::ModuleNamespaceObject;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::ShapeKey;
use crate::runtime::typed_array::{is_valid_integer_index, typed_array_of_object};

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
    let array = receiver.as_object();
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if array.shape().realm() != realm
        || !has_unobservable_element_writes(&array)
        || array.shape().property_count() != 0
        || !realm_watchpoints::array_species_is_unchanged(vm, realm)
    {
        return Value::EMPTY.0;
    }
    let length = array.indexed_array_like_size();
    let start = clamp_array_index(start, length);
    let delete_count = (delete_count.max(0) as u32).min(length - start);
    if u64::from(length - delete_count) + u64::from(item_count) > u64::from(crate::runtime::value_storage::MAX_CAPACITY)
    {
        return Value::EMPTY.0;
    }
    let result = if RETURNS_REMOVED {
        Value::from_object(Array::create_from_dense_range(vm, realm, &array, start, delete_count))
    } else {
        Value::UNDEFINED
    };
    // SAFETY: The caller keeps these values on its native stack, which GC
    // scans while allocating the result. Element storage growth does not collect.
    let items = unsafe { ak::slice_from_raw_parts(items, item_count as usize) };
    array.splice_indexed_elements(start, delete_count, items.iter().copied());
    result.0
}

/// Whether looking up properties of the object runs no code and cannot throw. Proxies run traps, the bindings of
/// module namespaces may be uninitialized, and platform objects may check their embedder's rules.
fn has_ordinary_lookups(object: Gc<Object>) -> bool {
    if object.is_platform_object() || object.has_unimplemented_properties() {
        return false;
    }
    // NB: Neither class has subclasses.
    let class = object.class();
    !core::ptr::eq(class, ProxyObject::CLASS) && !core::ptr::eq(class, ModuleNamespaceObject::CLASS)
}

/// Whether the object is an ECMAScript function that has the property `key` without having made it yet.
fn has_lazy_function_property(object: Gc<Object>, key: &PropertyKey) -> bool {
    as_ecmascript_function_object(object).is_some_and(|function| function.has_lazy_property(key))
}

/// Whether the shape of the object has the own named property `key`. Remember hits and misses in the VM's
/// keyed property lookup cache. Array indices and objects with other properties need a full lookup.
fn has_own_named_property(vm: &Vm, object: Gc<Object>, key: &PropertyKey, enumerable_only: bool) -> Option<bool> {
    if !crate::bytecode::property_access::can_cache_keyed_property(&object, key)
        || !object.own_string_keyed_properties_are_in_shape()
        || (key.is_symbol() && !object.has_ordinary_get_own_property_for(key))
    {
        return None;
    }
    let shape = object.shape();
    let cache = vm.keyed_property_lookup_cache();
    if let Some(entry) = cache.lookup(shape, key) {
        // NB: Only names that are no array indices have entries, since the shape does not hold indexed properties.
        match entry.entry_type {
            PropertyLookupCacheEntryType::GetOwnProperty => return Some(!enumerable_only || entry.enumerable),
            PropertyLookupCacheEntryType::GetPropertyInPrototypeChain
            | PropertyLookupCacheEntryType::GetMissingProperty
            | PropertyLookupCacheEntryType::MissingOwnProperty => return Some(false),
            _ => {}
        }
    }
    let metadata = shape.lookup(key);
    let enumerable = metadata.is_some_and(|metadata| metadata.attributes.is_enumerable());
    cache.set_entry(
        KeyedPropertyLookup {
            entry_type: if metadata.is_some() {
                PropertyLookupCacheEntryType::GetOwnProperty
            } else {
                PropertyLookupCacheEntryType::MissingOwnProperty
            },
            enumerable,
            property_offset: metadata.map_or(0, |metadata| metadata.offset),
            ..KeyedPropertyLookup::for_shape(ShapeKey::of(shape))
        },
        key,
    );
    Some(if enumerable_only {
        enumerable
    } else {
        metadata.is_some()
    })
}

/// Check one object that passed has_ordinary_lookups(). Return None before an observable lookup.
fn has_own_property(vm: &Vm, object: Gc<Object>, key: &PropertyKey) -> Option<bool> {
    if key.is_number() {
        // NB: String objects and typed arrays answer this without making a substring or a BigInt.
        return object.has_own_property(vm, key).ok();
    }
    if let Some(result) = has_own_named_property(vm, object, key, false) {
        return Some(result);
    }
    if has_lazy_function_property(object, key) {
        return Some(true);
    }
    if object.property_may_wait_for_value(key) {
        return None;
    }
    object.has_own_property(vm, key).ok()
}

/// Leave nullish receivers and observable key conversions to the builtin.
fn test_primitive_property(vm: &Vm, receiver: Value, key: u64, enumerable_only: bool) -> u64 {
    let key = Value::from_bits(key);
    if receiver.is_nullish() || key.is_object() {
        return Value::EMPTY.0;
    }
    if !receiver.is_string() {
        return Value::FALSE.0;
    }
    let Some(key) = PropertyKey::from_value_without_coercion(vm, key) else {
        return Value::EMPTY.0;
    };
    Value::from_bool(receiver.primitive_has_own_property(&key, enumerable_only)).0
}

/// The inline probe leaves typed arrays without cached data and
/// dictionaries to the runtime. Neither needs a PropertyKey for an
/// int32 index. For "in", keep walking while storage answers for
/// indexed properties and [[GetPrototypeOf]] is ordinary.
#[inline]
fn test_indexed_property(mut object: Gc<Object>, index: u32, test: PropertyTest) -> Option<bool> {
    loop {
        if object.is_typed_array() {
            return Some(is_valid_integer_index(
                typed_array_of_object(&object),
                CanonicalIndex::new(CanonicalIndexType::Index, index),
            ));
        }
        if object.may_interfere_with_indexed_property_access() {
            return None;
        }
        if test == PropertyTest::Enumerable {
            return Some(
                object
                    .indexed_get(index)
                    .is_some_and(|entry| entry.attributes.is_enumerable()),
            );
        }
        let present = object.indexed_has(index);
        if present || test == PropertyTest::Own {
            return Some(present);
        }
        if object.is_array_exotic_object() && object.default_array_prototype_chain_intact() {
            return Some(false);
        }
        if !object.has_ordinary_get_prototype_of() {
            return None;
        }
        let Some(prototype) = object.prototype() else {
            return Some(false);
        };
        object = prototype;
    }
}

#[inline]
fn test_property(vm: &Vm, object: u64, key: u64, test: PropertyTest) -> u64 {
    let receiver = Value::from_bits(object);
    if !receiver.is_object() {
        return if test == PropertyTest::Any {
            Value::EMPTY.0
        } else {
            test_primitive_property(vm, receiver, key, test == PropertyTest::Enumerable)
        };
    }

    let object = receiver.as_object();
    let key = Value::from_bits(key);
    if key.is_non_negative_int32()
        && let Some(result) = test_indexed_property(object, key.as_i32() as u32, test)
    {
        return Value::from_bool(result).0;
    }
    // Reject exotic receivers before converting a key that the
    // interpreter would have to convert again.
    if !has_ordinary_lookups(object) {
        return Value::EMPTY.0;
    }
    let Some(key) = PropertyKey::from_value_without_coercion(vm, key) else {
        return Value::EMPTY.0;
    };
    let answer = match test {
        PropertyTest::Own => has_own_property(vm, object, &key),
        PropertyTest::Enumerable => {
            has_own_named_property(vm, object, &key, true).or_else(|| object.own_property_is_enumerable(&key))
        }
        PropertyTest::Any => return has_property(vm, object, key),
    };
    answer.map_or(Value::EMPTY, Value::from_bool).0
}

/// `Object.prototype.hasOwnProperty` called on `object` with `key`.
#[jit_abi]
pub extern "C" fn libjs_jit_has_own_property(vm: &Vm, object: u64, key: u64) -> u64 {
    test_property(vm, object, key, PropertyTest::Own)
}

/// `Object.prototype.propertyIsEnumerable` called on `object` with `key`.
#[jit_abi]
pub extern "C" fn libjs_jit_property_is_enumerable(vm: &Vm, object: u64, key: u64) -> u64 {
    test_property(vm, object, key, PropertyTest::Enumerable)
}

/// `key in object`.
///
/// JIT code calls this with its VM.
#[jit_abi]
pub extern "C" fn libjs_jit_has_property(vm: &Vm, key: u64, object: u64) -> u64 {
    test_property(vm, object, key, PropertyTest::Any)
}

fn has_property(vm: &Vm, mut current: Gc<Object>, key: PropertyKey) -> u64 {
    loop {
        // NB: A typed array never inherits an integer index. Let its [[HasProperty]] decide
        //     whether other strings (such as "-1") are canonical numeric index strings.
        if current.is_typed_array() && key.is_string() {
            return Value::EMPTY.0;
        }
        match has_own_property(vm, current, &key) {
            Some(true) => return Value::TRUE.0,
            Some(false) if key.is_number() && current.is_typed_array() => return Value::FALSE.0,
            Some(false) => {
                if key.is_number() && current.is_array_exotic_object() && current.default_array_prototype_chain_intact()
                {
                    return Value::FALSE.0;
                }
            }
            None => return Value::EMPTY.0,
        }
        let Some(prototype) = current.prototype() else {
            return Value::FALSE.0;
        };
        if !has_ordinary_lookups(prototype) {
            return Value::EMPTY.0;
        }
        current = prototype;
    }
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
    if !array.is_array_exotic_object() {
        return Value::EMPTY.0;
    }
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    if !realm_watchpoints::array_is_iterated_unobservably(vm, realm, &array) {
        return Value::EMPTY.0;
    }
    iterable.0
}
