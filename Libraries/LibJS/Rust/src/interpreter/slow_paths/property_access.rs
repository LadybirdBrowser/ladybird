/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slow paths for property access and its inline caches, and their helpers.

use core::ops::ControlFlow;
use std::collections::HashSet;

use ak::Utf16FlyString;
use libjs_abi::PutKind;
use libjs_abi::value as nan_box;
use smallvec::SmallVec;

use super::{calls, feedback, strict_at, throw_error};
use crate::bytecode::encoding::Operand;
use crate::bytecode::executable::{
    Executable, KeyedPropertyLookup, KeyedPropertyLookupCache, ObjectPropertyIteratorCacheData,
    ObjectPropertyIteratorFastPath, PropertyLookupCache, PropertyLookupCacheEntry, PropertyLookupCacheEntryType,
    PropertyLookupCacheTier,
};
use crate::bytecode::feedback::keyed_feedback_bits;
use crate::bytecode::op;
use crate::bytecode::operand::NO_CACHE_INDEX;
use crate::bytecode::property_access::{
    self, AccessorCalls, CachedPut, CallAccessors, GetByIdMode, Got, Put, Strict, TakeAccessors, base_object_for_get,
    call_cached_getter, get_by_value_with_keyed_cache, get_by_value_with_keyed_cache_as, get_cached_property_value,
    get_with_property_lookup_cache, lets_embedder_keep_object_for_added_property, property_addition_is_cacheable,
    put_by_property_key, put_by_property_key_as, put_through_cache, throw_if_nullish_put_base,
};
use crate::gc::class::GcCell;
use crate::gc::class::class_of;
use crate::gc::root::MarkedVec;
use crate::interpreter::runtime_functions::{SlowPathControl, asm_try};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::shape::{Shape, WatchpointSet};
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::array_buffer::{ElementType, Order};
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::{EcmascriptFunctionObject, as_ecmascript_function_object};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableGetPropertyMetadataType, CacheableSetPropertyMetadata,
    CacheableSetPropertyMetadataType, IndexedStorageKind, Object, SeenObjects, WantedAccessorParts,
};
use crate::runtime::private_environment::PrivateEnvironment;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::shape::ShapeKey;
use crate::runtime::typed_array::{Kind, is_valid_integer_index, typed_array_of_object};

pub(crate) fn put_kind_from_operand(kind: u8) -> PutKind {
    match kind {
        0 => PutKind::Normal,
        1 => PutKind::Getter,
        2 => PutKind::Setter,
        3 => PutKind::Prototype,
        4 => PutKind::Own,
        _ => unreachable!("the bytecode only holds valid put kinds"),
    }
}

fn is_non_negative_int32(value: Value) -> bool {
    value.is_int32() && value.as_i32() >= 0
}

/// The source text of the base of the member access that is running, for the error of a null or undefined base.
fn base_text(vm: &Vm) -> Option<Utf16FlyString> {
    let program_counter = vm.running_execution_context_ref().program_counter.get();
    vm.current_executable().base_text_at(program_counter)
}

fn running_private_environment(vm: &Vm) -> Gc<PrivateEnvironment> {
    vm.running_execution_context_if_any()
        .expect("private names are used in an execution context")
        .private_environment()
        .expect("private names are used where a private environment is active")
}

/// The key of cache entries for private accesses of the running code (see PropertyLookupCacheEntry::key), or nothing if
/// its frames keep their own private environment, where the interpreter does not look.
fn private_access_cache_key(vm: &Vm, private_environment: Gc<PrivateEnvironment>) -> Option<u64> {
    (!vm.running_execution_context_ref().keeps_private_environment())
        .then(|| Value::with_cell_tag(nan_box::IS_CELL_BIT, private_environment).0)
}

#[cold]
fn throw_type_error(vm: &Vm, pc: u32, error_type: ErrorType) -> SlowPathControl {
    throw_error(vm, pc, ErrorKind::TypeError, error_type, &[])
}

/// Remembers the handler of the first proxy with a `get` trap that a GetById saw in its cache, if that is empty, for the
/// JIT compiler.
#[cold]
fn remember_proxy(vm: &Vm, instruction: &op::GetById, proxy: &ProxyObject) {
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let is_empty = match cache.tier() {
        PropertyLookupCacheTier::Empty => true,
        // NB: The cache that sites past the last one share is never written, and has no entry.
        PropertyLookupCacheTier::Monomorphic => cache
            .first_entry()
            .is_some_and(|entry| entry.entry_type == PropertyLookupCacheEntryType::Empty),
        PropertyLookupCacheTier::Polymorphic | PropertyLookupCacheTier::Megamorphic => false,
    };
    if is_empty && ProxyObject::find_get_trap(proxy.handler()).is_some() {
        cache.update(PropertyLookupCacheEntryType::GetThroughProxy, |entry| {
            entry.shape = Some(ShapeKey::of(proxy.shape()));
            entry.prototype = Some(proxy.handler());
            entry.property_offset = instruction.property.index_in(executable.bytecode()) as u32;
        });
    }
}

pub fn get_by_id(vm: &Vm, pc: u32, instruction: &op::GetById, values: &mut op::GetByIdValues) -> SlowPathControl {
    if values.base.is_object()
        && let Some(proxy) = values.base.as_object().downcast::<ProxyObject>()
    {
        remember_proxy(vm, instruction, &proxy);
    }
    values.dst = asm_try!(vm, pc, get_by_id_impl(vm, instruction, values.base));
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetById::LENGTH)
}

pub fn get_by_id_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetById,
    values: &mut op::GetByIdValues,
) -> SlowPathControl {
    if let Some(control) = crate::jit::calls::get_by_id_from_jit(vm, pc, instruction, values) {
        return control;
    }
    values.dst = asm_try!(vm, pc, get_by_id_impl(vm, instruction, values.base));
    SlowPathControl::continue_at(pc + op::GetById::LENGTH)
}

fn get_by_id_impl(vm: &Vm, instruction: &op::GetById, base_value: Value) -> ThrowCompletionOr<Value> {
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let property_key = executable.get_property_key(&instruction.property);
    property_access::get_by_id(
        vm,
        GetByIdMode::Normal,
        || base_text(vm),
        property_key,
        base_value,
        base_value,
        cache,
    )
}

// The interpreter has found a getter on a cache hit. Recover the entry it used.
// A polymorphic cache can hit any of its four entries. For a megamorphic cache
// the interpreter only reads the last hit, which entries() returns on its own.
fn accessor_entry(cache: &PropertyLookupCache, object: Gc<Object>) -> Option<&PropertyLookupCacheEntry> {
    let entries = cache.entries();
    if let [entry] = entries {
        return Some(entry);
    }
    let shape = object.shape();
    entries.iter().find(|entry| entry.shape.get() == Some(shape))
}

// NB: The interpreter pushes the frames of getters like those of calls without arguments, and has their length in
//     call_length().
const _: () = assert!(op::GetById::LENGTH as usize == core::mem::offset_of!(op::Call, arguments));

#[inline(always)]
pub fn get_by_id_cached_accessor(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetById,
    values: &mut op::GetByIdValues,
) -> SlowPathControl {
    let object = values.base.as_object();
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let entry = accessor_entry(cache, object)
        .expect("the interpreter found the accessor through the cache")
        .get();

    let holder = entry.prototype.unwrap_or(object);
    let value = holder.get_direct(entry.property_offset);
    assert!(value.is_accessor());
    // NB: The lookup without the cache gives a property that holds a shared accessor one of its own.
    if property_access::is_shared_accessor(value) {
        return get_by_id(vm, pc, instruction, values);
    }
    let getter = value.as_accessor().getter(vm);
    if let Some(getter) = getter {
        if entry.prototype.is_none()
            && let Some(slot) = accessor_entry(cache, object)
        {
            slot.getter.set(Some(getter));
        }
        if let Some(function) = as_ecmascript_function_object(getter)
            && function.can_inline_call()
            && vm.is_in_current_realm(function.as_function_object_gc())
        {
            // NB: Stack traces show the caller at its program counter.
            vm.running_execution_context_ref().program_counter.set(pc);
            if vm
                .push_inline_frame(
                    function,
                    function.inline_call_executable(),
                    &[],
                    pc + instruction.length(),
                    instruction.dst.0.into(),
                    Value::from_object(object),
                    None,
                    false,
                )
                .is_some()
            {
                return calls::start_inline_frame(vm);
            }
        }
    }

    values.dst = asm_try!(vm, pc, call_cached_getter(vm, getter, Value::from_object(object)));
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetById::LENGTH)
}

pub fn get_by_id_with_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByIdWithThis,
    values: &mut op::GetByIdWithThisValues,
) -> SlowPathControl {
    let base_value = values.base;
    let this_value = values.this_value;
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let property_key = executable.get_property_key(&instruction.property);
    let value = asm_try!(
        vm,
        pc,
        property_access::get_by_id(
            vm,
            GetByIdMode::WithThis,
            || None,
            property_key,
            base_value,
            this_value,
            cache,
        )
    );
    values.dst = value;
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetByIdWithThis::LENGTH)
}

pub fn put_by_id(vm: &Vm, pc: u32, instruction: &op::PutById, values: &mut op::PutByIdValues) -> SlowPathControl {
    asm_try!(vm, pc, put_by_id_as::<CallAccessors>(vm, pc, instruction, values));
    SlowPathControl::continue_at(pc + op::PutById::LENGTH)
}

/// The PutById slow path of JIT code: setters that the instruction's property lookup cache finds are called the way
/// calls from JIT code call their callees where they can be.
pub fn put_by_id_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutById,
    values: &mut op::PutByIdValues,
) -> SlowPathControl {
    let return_pc = pc + op::PutById::LENGTH;
    match asm_try!(vm, pc, put_by_id_as::<TakeAccessors>(vm, pc, instruction, values)) {
        Put::Done => SlowPathControl::continue_at(return_pc),
        Put::Setter(setter) => {
            crate::jit::calls::call_setter_from_jit(vm, pc, return_pc, values.base, setter, values.src)
        }
    }
}

#[inline(always)]
fn put_by_id_as<A: AccessorCalls>(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutById,
    values: &op::PutByIdValues,
) -> ThrowCompletionOr<A::Put> {
    let value = values.src;
    let base = values.base;
    let executable = vm.current_executable();
    let property_key = executable.get_property_key(&instruction.property);
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    // NB: A megamorphic put sees more shapes than its hash tables hold, so one that they miss goes through the VM's keyed
    //     property store cache, which has room for many more, but does not hold setters.
    if cache.is_megamorphic()
        && base.is_object()
        && base.as_object().is_cacheable_across_realms()
        && property_key.is_string()
        && put_kind_from_operand(instruction.kind) == PutKind::Normal
    {
        match put_through_cache(base.as_object(), value, cache, 0, Some(property_key)) {
            CachedPut::Done => return Ok(A::done()),
            CachedPut::Accessor(accessor) => {
                if let Some(setter) = accessor.setter(vm) {
                    return A::setter(vm, setter, base, value);
                }
            }
            CachedPut::Miss => {}
        }
        put_by_value_with_keyed_store_cache(vm, pc, base, value, property_key, Some((cache, 0)))?;
        return Ok(A::done());
    }
    put_by_property_key_as::<A>(
        vm,
        base,
        base,
        value,
        || base_text(vm),
        property_key,
        put_kind_from_operand(instruction.kind),
        strict_at(vm, pc),
        Some(cache),
        0,
    )
}

pub fn put_by_id_with_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByIdWithThis,
    values: &mut op::PutByIdWithThisValues,
) -> SlowPathControl {
    let value = values.src;
    let base = values.base;
    let executable = vm.current_executable();
    let name = executable.get_property_key(&instruction.property);
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    asm_try!(
        vm,
        pc,
        put_by_property_key(
            vm,
            base,
            values.this_value,
            value,
            || None,
            name,
            PutKind::Normal,
            strict_at(vm, pc),
            Some(cache),
            0,
        )
    );
    SlowPathControl::continue_at(pc + op::PutByIdWithThis::LENGTH)
}

/// The key under which a keyed access with the given key Value is cached in its instruction's property lookup cache
/// (see PropertyLookupCacheEntry::key): the key Value itself for string and symbol keys, which the cache matches by
/// identity, or 0 for keys that are not cached, like array indices.
fn keyed_property_lookup_cache_key(key: Value, property_key: &PropertyKey) -> u64 {
    if (key.is_string() && property_key.is_string()) || key.is_symbol() {
        return key.0;
    }
    0
}

/// Whether a GetByValue or PutByValue slow path uses the instruction's property lookup cache.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyedSiteCache {
    Use,
    /// The instruction's property lookup cache is keyed generic (see PropertyLookupCache::is_keyed_generic()).
    Skip,
}

/// The part of the GetByValue slow path that uses the instruction's property lookup cache, kept out of line so that
/// the slow path for keys that are not cached stays small.
#[inline(never)]
fn get_by_value_with_site_cache<A: AccessorCalls>(
    vm: &Vm,
    object: Gc<Object>,
    base: Value,
    property_key: &PropertyKey,
    cache: &PropertyLookupCache,
    cache_key: u64,
) -> ThrowCompletionOr<A::Get> {
    if property_key.is_symbol() {
        return get_with_property_lookup_cache(vm, object, property_key, base, cache, cache_key, false).map(A::value);
    }
    get_by_value_with_keyed_cache_as::<A>(vm, object, base, property_key, Some((cache, cache_key)))
}

/// The string of the code unit of the string `string` at `index`, if there is one there and it is an ASCII one.
fn ascii_code_unit_string_at(vm: &Vm, string: Value, index: i32) -> Option<Value> {
    let index = usize::try_from(index).ok()?;
    let string = string.as_string();
    let view = string.utf16_string_view();
    if index >= view.length_in_code_units() {
        return None;
    }
    let code_unit = u8::try_from(view.code_unit_at(index))
        .ok()
        .filter(|code_unit| *code_unit < 0x80)?;
    Some(Value::from_string(vm.single_ascii_character_string(code_unit)))
}

pub fn get_by_value(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> SlowPathControl {
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    values.dst = asm_try!(
        vm,
        pc,
        get_by_value_impl(vm, instruction, values.base, values.property, KeyedSiteCache::Use)
    );
    feedback::record_get_by_value_result(vm, instruction, values.property, values.dst);
    SlowPathControl::continue_at(pc + op::GetByValue::LENGTH)
}

pub fn get_by_value_uncached(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> SlowPathControl {
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    values.dst = asm_try!(
        vm,
        pc,
        get_by_value_impl(vm, instruction, values.base, values.property, KeyedSiteCache::Skip)
    );
    feedback::record_get_by_value_result(vm, instruction, values.property, values.dst);
    SlowPathControl::continue_at(pc + op::GetByValue::LENGTH)
}

pub fn get_by_value_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> SlowPathControl {
    values.dst = match cached_get_by_value_slot(vm, instruction, values.base, values.property) {
        Some(value) if !value.is_accessor() => value,
        Some(value) if can_call_cached_keyed_getter(&values.base.as_object(), value) => {
            return crate::jit::calls::call_getter_from_jit(
                vm,
                pc,
                pc + op::GetByValue::LENGTH,
                instruction.dst,
                values.base,
                value,
                &mut values.dst,
            );
        }
        _ => match asm_try!(
            vm,
            pc,
            get_by_value_impl_as::<TakeAccessors>(vm, instruction, values.base, values.property, KeyedSiteCache::Use)
        ) {
            Got::Value(value) => value,
            Got::CachedAccessor(accessor) => {
                return call_found_getter_from_jit(
                    vm,
                    pc,
                    pc + op::GetByValue::LENGTH,
                    instruction.dst,
                    values.base,
                    accessor,
                    &mut values.dst,
                );
            }
        },
    };
    SlowPathControl::continue_at(pc + op::GetByValue::LENGTH)
}

/// A cached getter may also depend on a private slot of the receiver. An exotic object can share a shape with
/// an ordinary object but intercept an inherited name, e.g. "-1" on a typed array. Without converting the key,
/// leave these cases and lazy function properties to the full lookup.
#[inline(always)]
fn can_call_cached_keyed_getter(object: &Object, value: Value) -> bool {
    value.as_accessor().cached_value_key().is_none()
        && object.has_ordinary_named_property_lookup()
        && !object.is_ecmascript_function_object()
        && !object.has_magical_length_property()
        && object.is_cacheable_across_realms()
}

/// Calls the getter of `accessor`, which a cache other than the instruction's own found for a get of `receiver` from
/// JIT code, like the getters of the instruction's own cache: in an inline frame where it can, and as the full slow
/// path calls it otherwise.
pub(crate) fn call_found_getter_from_jit(
    vm: &Vm,
    pc: u32,
    return_pc: u32,
    dst: Operand,
    receiver: Value,
    accessor: Value,
    result: &mut Value,
) -> SlowPathControl {
    if receiver.is_object() && can_call_cached_keyed_getter(&receiver.as_object(), accessor) {
        return crate::jit::calls::call_getter_from_jit(vm, pc, return_pc, dst, receiver, accessor, result);
    }
    *result = asm_try!(vm, pc, get_cached_property_value(vm, accessor, receiver));
    SlowPathControl::continue_at(return_pc)
}

#[inline(always)]
fn get_by_value_impl(
    vm: &Vm,
    instruction: &op::GetByValue,
    base_value: Value,
    property_key_value: Value,
    site_cache: KeyedSiteCache,
) -> ThrowCompletionOr<Value> {
    get_by_value_impl_as::<CallAccessors>(vm, instruction, base_value, property_key_value, site_cache)
}

/// Like `get_by_value_impl()`, with a getter that the VM's keyed property lookup cache finds handed over as `A` says.
fn get_by_value_impl_as<A: AccessorCalls>(
    vm: &Vm,
    instruction: &op::GetByValue,
    base_value: Value,
    property_key_value: Value,
    site_cache: KeyedSiteCache,
) -> ThrowCompletionOr<A::Get> {
    // OPTIMIZATION: An index of a string reads a string of one code unit, and the VM has those of ASCII code units.
    if base_value.is_string()
        && property_key_value.is_int32()
        && let Some(value) = ascii_code_unit_string_at(vm, base_value, property_key_value.as_i32())
    {
        return Ok(A::value(value));
    }
    // A non-negative int32 is already an array index. Neither the keyed site cache nor the
    // VM's named property cache can answer it. Keep [[Get]] for exotic objects and holes.
    if base_value.is_object() && is_non_negative_int32(property_key_value) {
        let object = base_value.as_object();
        let index = property_key_value.as_i32() as u32;
        return match try_get_indexed_element_without_lookup(object, index) {
            Some(value) => Ok(A::value(value)),
            None => object.get(vm, &PropertyKey::from(index)).map(A::value),
        };
    }
    let object = base_object_for_get(vm, base_value, || base_text(vm), &property_key_value)?;
    let property_key = property_key_value.to_property_key(vm)?;
    if base_value.is_string() {
        let string_value = base_value.as_string().get(vm, &property_key)?;
        if let Some(string_value) = string_value {
            return Ok(A::value(string_value));
        }
    }
    if site_cache == KeyedSiteCache::Use {
        let cache_key = keyed_property_lookup_cache_key(property_key_value, &property_key);
        let executable = vm.current_executable();
        let cache = executable.property_lookup_cache(instruction.cache as usize);
        if cache_key != 0 && !cache.is_keyed_generic() {
            return get_by_value_with_site_cache::<A>(vm, object, base_value, &property_key, cache, cache_key);
        }
    }
    get_by_value_with_keyed_cache_as::<A>(vm, object, base_value, &property_key, None)
}

pub fn get_by_value_with_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByValueWithThis,
    values: &mut op::GetByValueWithThisValues,
) -> SlowPathControl {
    let property_key_value = values.property;
    let object = asm_try!(vm, pc, values.base.to_object(vm));
    let property_key = asm_try!(vm, pc, property_key_value.to_property_key(vm));
    let value = asm_try!(
        vm,
        pc,
        get_by_value_with_keyed_cache(vm, object, values.this_value, &property_key, None)
    );
    values.dst = value;
    feedback::record_value(vm, instruction.value_feedback, values.dst);
    SlowPathControl::continue_at(pc + op::GetByValueWithThis::LENGTH)
}

pub fn get_length(vm: &Vm, pc: u32, instruction: &op::GetLength, values: &mut op::GetLengthValues) -> SlowPathControl {
    let base_value = values.base;
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let value = asm_try!(
        vm,
        pc,
        property_access::get_by_id(
            vm,
            GetByIdMode::Length,
            || base_text(vm),
            &NAMES.length,
            base_value,
            base_value,
            cache,
        )
    );
    values.dst = value;
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetLength::LENGTH)
}

pub fn get_method(vm: &Vm, pc: u32, instruction: &op::GetMethod, values: &mut op::GetMethodValues) -> SlowPathControl {
    let executable = vm.current_executable();
    let property_key = executable.get_property_key(&instruction.property);
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let method = asm_try!(vm, pc, values.object.get_method_with_cache(vm, property_key, cache));
    values.dst = method.map_or(Value::UNDEFINED, Value::from_object);
    SlowPathControl::continue_at(pc + op::GetMethod::LENGTH)
}

pub fn put_by_value(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByValue,
    values: &mut op::PutByValueValues,
) -> SlowPathControl {
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    asm_try!(
        vm,
        pc,
        put_by_value_impl(vm, pc, instruction, values, KeyedSiteCache::Use)
    );
    SlowPathControl::continue_at(pc + op::PutByValue::LENGTH)
}

pub fn put_by_value_uncached(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByValue,
    values: &mut op::PutByValueValues,
) -> SlowPathControl {
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    asm_try!(
        vm,
        pc,
        put_by_value_impl(vm, pc, instruction, values, KeyedSiteCache::Skip)
    );
    SlowPathControl::continue_at(pc + op::PutByValue::LENGTH)
}

pub fn put_by_value_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByValue,
    values: &mut op::PutByValueValues,
) -> SlowPathControl {
    let return_pc = pc + op::PutByValue::LENGTH;
    match put_by_value_through_cache(vm, instruction, values) {
        CachedPut::Done => return SlowPathControl::continue_at(return_pc),
        CachedPut::Accessor(accessor) => {
            if let Some(setter) = accessor.setter(vm) {
                return crate::jit::calls::call_setter_from_jit(vm, pc, return_pc, values.base, setter, values.src);
            }
        }
        CachedPut::Miss => {}
    }
    asm_try!(
        vm,
        pc,
        put_by_value_impl(vm, pc, instruction, values, KeyedSiteCache::Use)
    );
    SlowPathControl::continue_at(return_pc)
}

fn put_by_value_impl(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByValue,
    values: &op::PutByValueValues,
    site_cache: KeyedSiteCache,
) -> ThrowCompletionOr<()> {
    let value = values.src;
    let base = values.base;
    let property = values.property;
    let kind = put_kind_from_operand(instruction.kind);
    // OPTIMIZATION: The interpreter stores existing elements inline. Handle appends and
    //               stores from JIT code that fill a hole before converting the index to a key.
    if property.is_int32() && kind == PutKind::Normal && try_put_array_element(values) {
        return Ok(());
    }
    // NB: PutValue converts the base to an object before it converts the key to a property key.
    throw_if_nullish_put_base(vm, base, || base_text(vm), &property, strict_at(vm, pc))?;
    let property_key = property.to_property_key(vm)?;
    let cache_key = match site_cache {
        KeyedSiteCache::Use => keyed_property_lookup_cache_key(property, &property_key),
        KeyedSiteCache::Skip => 0,
    };
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let site_cache = (cache_key != 0 && !cache.is_keyed_generic()).then_some(cache);
    if base.is_object()
        && base.as_object().is_cacheable_across_realms()
        && property_key.is_string()
        && kind == PutKind::Normal
    {
        let site_cache = site_cache.map(|cache| (cache, cache_key));
        return put_by_value_with_keyed_store_cache(vm, pc, base, value, &property_key, site_cache);
    }
    put_by_property_key(
        vm,
        base,
        base,
        value,
        || base_text(vm),
        &property_key,
        kind,
        strict_at(vm, pc),
        site_cache,
        cache_key,
    )
}

/// A plain string-keyed put into an object that the instruction's own cache does not take: through the VM's keyed
/// property store cache, which remembers the writable own data properties such puts change and the properties they
/// add by shape and name, like the keyed property lookup cache does for gets. Any other put is remembered as one to
/// make without a cache. What a put teaches is also remembered in `site_cache`, the instruction's own cache, if one is
/// given, under the key given with it (see PropertyLookupCacheEntry::key).
fn put_by_value_with_keyed_store_cache(
    vm: &Vm,
    pc: u32,
    base: Value,
    value: Value,
    property_key: &PropertyKey,
    site_cache: Option<(&PropertyLookupCache, u64)>,
) -> ThrowCompletionOr<()> {
    let object = base.as_object();
    let name = property_key.as_string();
    let shape = object.shape();
    let store_cache = vm.keyed_property_store_cache();
    let index = KeyedPropertyLookupCache::entry_index_for(shape, name);
    let put = || property_access::put_on_cache_miss(vm, base, object, base, value, property_key, strict_at(vm, pc));
    let shape_key = ShapeKey::of(shape);
    // NB: The instruction's own cache learns the puts this cache makes for it, like the caches of megamorphic gets do
    //     (see `get_by_value_with_keyed_cache()`), so that its compiled code finds the entry inline again.
    let remember = |entry: &KeyedPropertyLookup| {
        if let Some((site_cache, site_cache_key)) = site_cache {
            site_cache.update(entry.entry_type, |site_entry| {
                site_entry.key = site_cache_key;
                site_entry.shape = Some(shape_key);
                site_entry.property_offset = entry.property_offset;
                site_entry.writes_data_property = entry.writes_data_property;
                site_entry.new_shape = entry.new_shape;
                site_entry.prototype_chain_validity = entry.prototype_chain_validity;
            });
        }
    };
    if let Some(entry) = store_cache.lookup(index, shape, name)
        && entry.shape_key() == Some(shape_key)
    {
        match entry.entry_type {
            PropertyLookupCacheEntryType::ChangeOwnProperty => {
                if !object.get_direct(entry.property_offset).is_accessor() {
                    object.put_direct_from_cache(entry.property_offset, value);
                    remember(&entry);
                    return Ok(());
                }
            }
            PropertyLookupCacheEntryType::AddOwnProperty => {
                // NB: These are the checks of an addition through the cache of a put (see put_through_cache()).
                let new_shape = entry.new_shape.expect("additions have a new shape");
                if property_addition_is_cacheable(&object, Some(property_key))
                    && entry
                        .prototype_chain_validity
                        .is_none_or(|validity| validity.is_valid())
                    && lets_embedder_keep_object_for_added_property(&object)
                {
                    object.unsafe_set_shape(new_shape);
                    object.initialize_direct(entry.property_offset, value);
                    remember(&entry);
                    return Ok(());
                }
            }
            // NB: Another put, like one that calls a setter, can still teach the instruction's own cache.
            _ => {}
        }
    }

    let mut lookup = KeyedPropertyLookup::for_shape(shape_key);
    if let Some(mut entry) = put()? {
        // NB: Two names whose entries share a slot of this cache would otherwise miss both caches all the time.
        if let Some((site_cache, site_cache_key)) = site_cache {
            entry.key = site_cache_key;
            site_cache.update(entry.entry_type, |slot| *slot = entry);
        }
        debug_assert_eq!(entry.shape, Some(shape_key));
        match entry.entry_type {
            PropertyLookupCacheEntryType::ChangeOwnProperty if entry.writes_data_property => {
                lookup.entry_type = entry.entry_type;
                lookup.property_offset = entry.property_offset;
                lookup.writes_data_property = true;
            }
            PropertyLookupCacheEntryType::AddOwnProperty => {
                lookup.entry_type = entry.entry_type;
                lookup.property_offset = entry.property_offset;
                lookup.prototype_chain_validity = entry.prototype_chain_validity;
                lookup.new_shape = entry.new_shape;
            }
            _ => {}
        }
    } else if ShapeKey::of(shape) != shape_key {
        // OPTIMIZATION: The put changed a dictionary shape in place, which gave it another generation. No object has
        //               the shape with the old one again, so there is nothing to remember about it.
        return Ok(());
    }
    store_cache.set_entry(index, lookup, name);
    Ok(())
}

pub fn put_by_value_with_this(vm: &Vm, pc: u32, values: &mut op::PutByValueWithThisValues) -> SlowPathControl {
    let value = values.src;
    let base = values.base;
    let this_value = values.this_value;
    // NB: PutValue converts the base to an object before it converts the key to a property key.
    asm_try!(
        vm,
        pc,
        throw_if_nullish_put_base(vm, base, || None, &values.property, strict_at(vm, pc))
    );
    let property_key = asm_try!(vm, pc, values.property.to_property_key(vm));
    asm_try!(
        vm,
        pc,
        put_by_property_key(
            vm,
            base,
            this_value,
            value,
            || None,
            &property_key,
            PutKind::Normal,
            strict_at(vm, pc),
            None,
            0,
        )
    );
    SlowPathControl::continue_at(pc + op::PutByValueWithThis::LENGTH)
}

pub fn put_by_spread(vm: &Vm, pc: u32, values: &mut op::PutBySpreadValues) -> SlowPathControl {
    let value = values.src;
    let base = values.base;

    // a. Let baseObj be ? ToObject(V.[[Base]]).
    let object = asm_try!(vm, pc, base.to_object(vm));

    asm_try!(vm, pc, object.copy_data_properties(vm, value, &[], &[]));
    SlowPathControl::continue_at(pc + op::PutBySpread::LENGTH)
}

// 13.5.1.2 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-delete-operator-runtime-semantics-evaluation
// UnaryExpression : delete UnaryExpression
fn delete_property(vm: &Vm, base: Value, property_key: &PropertyKey, strict: Strict) -> ThrowCompletionOr<bool> {
    // 5. If IsPropertyReference(ref) is true, then
    // a. Assert: IsPrivateReference(ref) is false.
    // b. If IsSuperReference(ref) is true, throw a ReferenceError exception.
    // NB: The bytecode generator emits the throw.

    // c. Let baseObj be ? ToObject(ref.[[Base]]).
    let base_obj = base.to_object(vm)?;

    // d. Let deleteStatus be ? baseObj.[[Delete]](ref.[[ReferencedName]]).
    let delete_status = base_obj.internal_delete(vm, property_key)?;

    // e. If deleteStatus is false and ref.[[Strict]] is true, throw a TypeError exception.
    if !delete_status && strict == Strict::Yes {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ReferenceNullishDeleteProperty,
            &[property_key, &base],
        );
    }

    // f. Return deleteStatus.
    Ok(delete_status)
}

pub fn delete_by_id(
    vm: &Vm,
    pc: u32,
    instruction: &op::DeleteById,
    values: &mut op::DeleteByIdValues,
) -> SlowPathControl {
    let property_key = vm.current_executable().get_property_key(&instruction.property).clone();
    let result = asm_try!(
        vm,
        pc,
        delete_property(vm, values.base, &property_key, strict_at(vm, pc))
    );
    values.dst = Value::from_bool(result);
    SlowPathControl::continue_at(pc + op::DeleteById::LENGTH)
}

pub fn delete_by_value(vm: &Vm, pc: u32, values: &mut op::DeleteByValueValues) -> SlowPathControl {
    // NB: delete converts the base to an object before it converts the key to a property key.
    if values.base.is_nullish() {
        asm_try!(vm, pc, values.base.to_object(vm));
    }
    let property_key = asm_try!(vm, pc, values.property.to_property_key(vm));
    let result = asm_try!(
        vm,
        pc,
        delete_property(vm, values.base, &property_key, strict_at(vm, pc))
    );
    values.dst = Value::from_bool(result);
    SlowPathControl::continue_at(pc + op::DeleteByValue::LENGTH)
}

pub fn copy_object_excluding_properties(
    vm: &Vm,
    pc: u32,
    instruction: &op::CopyObjectExcludingProperties,
    values: &mut op::CopyObjectExcludingPropertiesValues,
    excluded_names: &[Value],
) -> SlowPathControl {
    let excluded_names = super::operand_list(vm, instruction.excluded_names_are_in_array, excluded_names);
    let excluded_names = excluded_names.values();
    let excluded_names = &*excluded_names;
    let realm = vm.current_realm().expect("there is a current realm");
    let from_object = values.from_object;
    let to_object = Object::create(vm, realm, Some(realm.object_prototype()));

    // NB: The names are primitives, so making their keys runs no code.
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "the operands keep the symbols among the keys alive")
    )]
    let excluded_name_keys: SmallVec<[PropertyKey; 8]> = excluded_names
        .iter()
        .map(|name| name.to_property_key(vm).must())
        .collect();

    asm_try!(
        vm,
        pc,
        to_object.copy_data_properties(vm, from_object, &excluded_name_keys, &[])
    );
    values.dst = Value::from_object(to_object);
    SlowPathControl::continue_at(pc + instruction.length())
}

pub fn create_data_property_or_throw(
    vm: &Vm,
    pc: u32,
    values: &mut op::CreateDataPropertyOrThrowValues,
) -> SlowPathControl {
    let object = values.object.as_object();
    let value = values.value;

    // Defining an own data property ignores inherited setters. Recheck the result array
    // on every write, as a species constructor can expose it to the callback.
    if is_non_negative_int32(values.property)
        && let Some(array) = object.downcast::<Array>()
        && !array.may_interfere_with_indexed_property_access()
        && !array.is_proxy_target()
        && array.extensible()
        && array.length_is_writable()
        && array.indexed_storage_kind() != IndexedStorageKind::Dictionary
    {
        let index = values.property.as_i32() as u32;
        if index == array.indexed_array_like_size() {
            array.indexed_append(value, DEFAULT_ATTRIBUTES);
        } else {
            array.indexed_put(index, value, DEFAULT_ATTRIBUTES);
        }
    } else {
        let property = asm_try!(vm, pc, values.property.to_property_key(vm));
        asm_try!(vm, pc, object.create_data_property_or_throw(vm, &property, value));
    }
    SlowPathControl::continue_at(pc + op::CreateDataPropertyOrThrow::LENGTH)
}

pub fn new_object(vm: &Vm, pc: u32, instruction: &op::NewObject, values: &mut op::NewObjectValues) -> SlowPathControl {
    let realm = vm.current_realm().expect("there is a current realm");

    if instruction.cache != NO_CACHE_INDEX {
        let executable = vm.current_executable();
        let cache = executable.object_shape_cache(instruction.cache.into());
        if let Some(cached_shape) = cache.get() {
            values.dst = Value::from_object(Object::create_with_premade_shape(vm, cached_shape));
            return SlowPathControl::continue_at(pc + op::NewObject::LENGTH);
        }
    }

    values.dst = Value::from_object(Object::create(vm, realm, Some(realm.object_prototype())));
    SlowPathControl::continue_at(pc + op::NewObject::LENGTH)
}

pub fn new_object_with_no_prototype(
    vm: &Vm,
    pc: u32,
    values: &mut op::NewObjectWithNoPrototypeValues,
) -> SlowPathControl {
    let realm = vm.current_realm().expect("there is a current realm");
    values.dst = Value::from_object(Object::create(vm, realm, None));
    SlowPathControl::continue_at(pc + op::NewObjectWithNoPrototype::LENGTH)
}

pub fn init_object_literal_property(
    vm: &Vm,
    pc: u32,
    instruction: &op::InitObjectLiteralProperty,
    values: &mut op::InitObjectLiteralPropertyValues,
) -> SlowPathControl {
    let object = values.object.as_object();
    let value = values.src;
    let executable = vm.current_executable();
    let cache = executable.object_shape_cache(instruction.shape_cache_index.into());
    let offset = u32::from(instruction.property_offset);

    let cached_shape = cache.get();
    if let Some(cached_shape) = cached_shape
        && object.shape() == cached_shape
    {
        object.initialize_direct(offset, value);
        return SlowPathControl::continue_at(pc + op::InitObjectLiteralProperty::LENGTH);
    }

    let property_key = executable.get_property_key(&instruction.property);
    object.define_direct_property(
        vm,
        property_key,
        value,
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::WRITABLE | Attribute::CONFIGURABLE),
    );

    debug_assert!(!object.shape().is_dictionary());
    debug_assert_eq!(
        object.shape().lookup(property_key).map(|metadata| metadata.offset),
        Some(offset)
    );
    if instruction.is_last && cached_shape.is_none() {
        cache.set(Some(object.shape()));
    }

    SlowPathControl::continue_at(pc + op::InitObjectLiteralProperty::LENGTH)
}

pub fn has_private_id(
    vm: &Vm,
    pc: u32,
    instruction: &op::HasPrivateId,
    values: &mut op::HasPrivateIdValues,
) -> SlowPathControl {
    let base = values.base;
    if !base.is_object() {
        return throw_type_error(vm, pc, ErrorType::InOperatorWithObject);
    }

    let private_environment = running_private_environment(vm);
    let private_name =
        private_environment.resolve_private_identifier(vm.current_executable().get_identifier(&instruction.property));
    values.dst = Value::from_bool(base.as_object().private_element_find(&private_name).is_some());
    SlowPathControl::continue_at(pc + op::HasPrivateId::LENGTH)
}

pub fn add_private_name(vm: &Vm, pc: u32, instruction: &op::AddPrivateName) -> SlowPathControl {
    let name = vm.current_executable().get_identifier(&instruction.name).clone();
    running_private_environment(vm).add_private_name(vm, name);
    SlowPathControl::continue_at(pc + op::AddPrivateName::LENGTH)
}

pub fn get_private_by_id(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetPrivateById,
    values: &mut op::GetPrivateByIdValues,
) -> SlowPathControl {
    values.dst = asm_try!(vm, pc, get_private_by_id_impl(vm, instruction, values.base));
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetPrivateById::LENGTH)
}

fn get_private_by_id_impl(vm: &Vm, instruction: &op::GetPrivateById, base: Value) -> ThrowCompletionOr<Value> {
    // 6.2.4.9 MakePrivateReference ( baseValue, privateIdentifier ), https://tc39.es/ecma262/#sec-makeprivatereference
    // 1. Let privEnv be the running execution context's PrivateEnvironment.
    // 2. Assert: privEnv is not null.
    let private_environment = running_private_environment(vm);

    // OPTIMIZATION: Try the entries of the cache that the interpreter does not look at.
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let cache_key = private_access_cache_key(vm, private_environment);
    if let Some(key) = cache_key
        && base.is_object()
        && let Some(value) = property_access::cached_property_slot(base.as_object(), cache, key)
    {
        return Ok(value);
    }

    // 3. Let privateName be ResolvePrivateIdentifier(privEnv, privateIdentifier).
    let private_name = private_environment.resolve_private_identifier(executable.get_identifier(&instruction.property));

    // 6.2.4.5 GetValue ( V ), https://tc39.es/ecma262/#sec-getvalue
    // 4. If IsPropertyReference(V) is true, then
    // a. Let baseObj be ? ToObject(V.[[Base]]).
    let base_obj = base.to_object(vm)?;

    // b. If IsPrivateReference(V) is true, then
    // i. Return ? PrivateGet(baseObj, V.[[ReferencedName]]).
    let mut cacheable_metadata = CacheableGetPropertyMetadata::default();
    let value = base_obj.private_get(vm, &private_name, &mut cacheable_metadata)?;

    if cacheable_metadata.r#type == CacheableGetPropertyMetadataType::GetOwnProperty
        && let Some(key) = cache_key
    {
        cache.update(PropertyLookupCacheEntryType::GetOwnProperty, |entry| {
            entry.key = key;
            entry.shape = Some(ShapeKey::of(base_obj.shape()));
            entry.property_offset = cacheable_metadata
                .property_offset
                .expect("cacheable metadata has an offset");
        });
    }
    Ok(value)
}

pub fn put_private_by_id(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutPrivateById,
    values: &mut op::PutPrivateByIdValues,
) -> SlowPathControl {
    // 6.2.4.9 MakePrivateReference ( baseValue, privateIdentifier ), https://tc39.es/ecma262/#sec-makeprivatereference
    // 1. Let privEnv be the running execution context's PrivateEnvironment.
    // 2. Assert: privEnv is not null.
    let private_environment = running_private_environment(vm);

    // OPTIMIZATION: Try the entries of the cache that the interpreter does not look at.
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let cache_key = private_access_cache_key(vm, private_environment);
    if let Some(key) = cache_key
        && values.base.is_object()
        && let CachedPut::Done = put_through_cache(values.base.as_object(), values.src, cache, key, None)
    {
        return SlowPathControl::continue_at(pc + op::PutPrivateById::LENGTH);
    }

    // 3. Let privateName be ResolvePrivateIdentifier(privEnv, privateIdentifier).
    let private_name = private_environment.resolve_private_identifier(executable.get_identifier(&instruction.property));

    // 6.2.4.6 PutValue ( V, W ), https://tc39.es/ecma262/#sec-putvalue
    // 5. If IsPropertyReference(V) is true, then
    // a. Let baseObj be ? ToObject(V.[[Base]]).
    let base_obj = asm_try!(vm, pc, values.base.to_object(vm));

    // b. If IsPrivateReference(V) is true, then
    // i. Return ? PrivateSet(baseObj, V.[[ReferencedName]], W).
    let mut cacheable_metadata = CacheableSetPropertyMetadata::default();
    asm_try!(
        vm,
        pc,
        base_obj.private_set(vm, &private_name, values.src, &mut cacheable_metadata)
    );

    if cacheable_metadata.r#type == CacheableSetPropertyMetadataType::ChangeOwnProperty
        && let Some(key) = cache_key
    {
        cache.update(PropertyLookupCacheEntryType::ChangeOwnProperty, |entry| {
            entry.key = key;
            entry.shape = Some(ShapeKey::of(base_obj.shape()));
            entry.property_offset = cacheable_metadata
                .property_offset
                .expect("cacheable metadata has an offset");
            entry.writes_data_property = cacheable_metadata.writes_data_property;
        });
    }
    SlowPathControl::continue_at(pc + op::PutPrivateById::LENGTH)
}

/// The running class constructor, whose code adds the instance elements of the class.
pub(super) fn running_class_constructor(vm: &Vm) -> Gc<EcmascriptFunctionObject> {
    vm.running_execution_context_ref()
        .function
        .get()
        .and_then(as_ecmascript_function_object)
        .expect("a class constructor is an ECMAScript function")
}

/// Steps 1 and 2 of InitializeInstanceElements.
pub fn add_private_methods(vm: &Vm, pc: u32, values: &mut op::AddPrivateMethodsValues) -> SlowPathControl {
    let object = values.object.as_object();

    // 7.3.34 InitializeInstanceElements ( O, constructor ), https://tc39.es/ecma262/#sec-initializeinstanceelements
    // 1. Let methods be the value of constructor.[[PrivateMethods]].
    let constructor = running_class_constructor(vm);

    // 2. For each PrivateElement method of methods, do
    for index in 0..constructor.private_methods_count() {
        // a. Perform ? PrivateMethodOrAccessorAdd(O, method).
        asm_try!(
            vm,
            pc,
            object.private_method_or_accessor_add(vm, &constructor.private_method(index))
        );
    }
    SlowPathControl::continue_at(pc + op::AddPrivateMethods::LENGTH)
}

/// Steps 5 to 7 of DefineField, for the field at an index of the running class constructor.
pub fn define_field(
    vm: &Vm,
    pc: u32,
    instruction: &op::DefineField,
    values: &mut op::DefineFieldValues,
) -> SlowPathControl {
    let receiver = values.object.as_object();
    let init_value = values.value;
    let constructor = running_class_constructor(vm);

    // OPTIMIZATION: Try the entries of the cache that the interpreter does not look at.
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let cache_key = if instruction.has_fixed_name {
        0
    } else {
        Value::with_cell_tag(nan_box::IS_CELL_BIT, constructor).0
    };
    if field_addition_is_cacheable(&receiver, cache_key)
        && let CachedPut::Done = put_through_cache(receiver, init_value, cache, cache_key, None)
    {
        return SlowPathControl::continue_at(pc + op::DefineField::LENGTH);
    }

    let field = constructor.field(instruction.index as usize);
    let property_key = field.name.storage_key();
    let from_shape = receiver.shape();
    let adds_named_property = !property_key.is_number() && from_shape.lookup(&property_key).is_none();

    // 7.3.33 DefineField ( receiver, fieldRecord ), https://tc39.es/ecma262/#sec-definefield
    asm_try!(vm, pc, receiver.define_field_with_value(vm, &field.name, init_value));

    let shape = receiver.shape();
    if adds_named_property && field_addition_is_cacheable(&receiver, cache_key) && !shape.is_dictionary() {
        cache.update(PropertyLookupCacheEntryType::AddOwnProperty, |entry| {
            entry.key = cache_key;
            entry.shape = Some(ShapeKey::of(from_shape));
            entry.new_shape = Some(shape);
            entry.property_offset = shape.lookup(&property_key).expect("the field was just added").offset;
        });
    }
    SlowPathControl::continue_at(pc + op::DefineField::LENGTH)
}

/// Whether the addition of a field to `receiver` can go through a cache with entries for `cache_key`, which is 0 if
/// the field has the same name for every evaluation of the class.
fn field_addition_is_cacheable(receiver: &Object, cache_key: u64) -> bool {
    // NB: The embedder has a say in what gets private elements.
    (cache_key == 0 || !receiver.is_platform_object())
        && !receiver.requires_slow_add_own_property()
        && property_addition_is_cacheable(receiver, None)
}

/// What a fast for-in snapshot is built from.
struct FastPropertyNameIteratorData<'vm> {
    properties: MarkedVec<'vm, PropertyKey>,
    indexed_property_count: u32,
    receiver_has_magical_length_property: bool,
    prototype_chain_needs_enumeration_check: bool,
    shape: Gc<Shape>,
    prototype_chain_validity: Option<Gc<WatchpointSet>>,
}

fn shape_has_enumerable_string_property(shape: &Shape) -> bool {
    let mut has_enumerable_string_property = false;
    shape.for_each_property_in_insertion_order(|property_key, metadata| {
        if property_key.is_string() && metadata.attributes.is_enumerable() {
            has_enumerable_string_property = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    has_enumerable_string_property
}

fn property_name_iterator_fast_path_is_still_eligible(
    object: Gc<Object>,
    cache: &ObjectPropertyIteratorCacheData,
) -> bool {
    if !object.eligible_for_own_property_enumeration_fast_path() {
        return false;
    }
    if cache.fast_path() == ObjectPropertyIteratorFastPath::PackedIndexed {
        if object.indexed_storage_kind() != IndexedStorageKind::Packed
            || object.indexed_array_like_size() != cache.indexed_property_count()
        {
            return false;
        }
    } else if object.indexed_array_like_size() != 0 {
        return false;
    }

    // A valid chain still has the same prototype objects, so their classes
    // still have the same enumeration hooks. Indexed properties can change
    // independently of the shape, even on objects without hooks.
    let mut prototype = object.prototype();
    while let Some(current) = prototype {
        if current.indexed_array_like_size() != 0
            || (cache.prototype_chain_needs_enumeration_check
                && !current.eligible_for_own_property_enumeration_fast_path())
        {
            return false;
        }
        prototype = current.prototype();
    }
    true
}

#[inline]
fn object_property_iterator_cache_matches(object: Gc<Object>, cache: &ObjectPropertyIteratorCacheData) -> bool {
    // A cache entry represents the fully flattened key snapshot for one bytecode
    // site. Reusing it is only valid while the receiver still has the same local
    // state and the prototype chain validity token says nothing above it changed.
    if object.has_magical_length_property() != cache.receiver_has_magical_length_property() {
        return false;
    }

    let shape = object.shape();
    if cache.shape_key() != Some(ShapeKey::of(shape)) {
        return false;
    }

    if cache
        .prototype_chain_validity()
        .is_some_and(|validity| !validity.is_valid())
    {
        return false;
    }

    property_name_iterator_fast_path_is_still_eligible(object, cache)
}

/// The keys a for-in has already decided about while it walks up the prototype chain.
struct ShadowingState {
    seen_non_enumerable_properties: HashSet<NonSymbolPropertyKey>,
    seen_properties: Option<HashSet<NonSymbolPropertyKey>>,
}

impl ShadowingState {
    fn new() -> Self {
        Self {
            seen_non_enumerable_properties: HashSet::new(),
            seen_properties: None,
        }
    }

    fn key(property_key: &PropertyKey) -> NonSymbolPropertyKey {
        NonSymbolPropertyKey::new(property_key.clone()).expect("a for-in visits no symbols")
    }

    fn ensure_seen_properties(
        &mut self,
        properties: &MarkedVec<'_, PropertyKey>,
    ) -> &mut HashSet<NonSymbolPropertyKey> {
        self.seen_properties.get_or_insert_with(|| {
            // Prototype shadowing ignores enumerability, so once we start looking
            // above the receiver we need an explicit visited set for names we have
            // already decided to expose from lower objects.
            let mut seen_properties = HashSet::with_capacity(properties.len());
            for index in 0..properties.len() {
                seen_properties.insert(Self::key(&properties.get(index).expect("the index is in bounds")));
            }
            seen_properties
        })
    }

    /// Decides about one key of an object in the chain, appending it to `properties` if the for-in visits it.
    fn visit(
        &mut self,
        properties: &MarkedVec<'_, PropertyKey>,
        property_key: &PropertyKey,
        enumerable: bool,
        in_prototype_chain: bool,
    ) {
        if !enumerable {
            self.seen_non_enumerable_properties.insert(Self::key(property_key));
        }
        if in_prototype_chain && enumerable {
            if self.seen_non_enumerable_properties.contains(property_key) {
                return;
            }
            if self.ensure_seen_properties(properties).contains(property_key) {
                return;
            }
        }
        if enumerable {
            properties.push(property_key.clone());
        }
        if let Some(seen_properties) = &mut self.seen_properties {
            seen_properties.insert(Self::key(property_key));
        }
    }
}

fn try_get_fast_property_name_iterator_data(
    vm: &Vm,
    object: Gc<Object>,
) -> ThrowCompletionOr<Option<FastPropertyNameIteratorData<'_>>> {
    let mut indexed_property_count = 0;
    let receiver_has_magical_length_property = object.has_magical_length_property();
    let shape = object.shape();

    let mut seen_objects = SeenObjects::new(vm);
    let mut estimated_properties_count = 0usize;
    let mut prototype_chain_has_enumerable_named_properties = false;
    let mut prototype_chain_needs_enumeration_check = false;
    let mut object_to_check = Some(object);
    while let Some(current) = object_to_check
        && seen_objects.insert(current)
    {
        if let Some(check) = current.own_property_enumeration_check() {
            if !check(&current) {
                return Ok(None);
            }
            prototype_chain_needs_enumeration_check |= current != object;
        }
        if current == object {
            if current.indexed_array_like_size() != 0 {
                if current.indexed_storage_kind() != IndexedStorageKind::Packed {
                    return Ok(None);
                }
                indexed_property_count = current.indexed_array_like_size();
            }
        } else if current.indexed_array_like_size() != 0 {
            // The fast path only knows how to synthesize a packed indexed prefix
            // for the receiver itself. As soon as indexed properties appear in
            // the prototype chain, we fall back to the generic enumeration path.
            return Ok(None);
        } else if !prototype_chain_has_enumerable_named_properties {
            prototype_chain_has_enumerable_named_properties = shape_has_enumerable_string_property(&current.shape());
        }
        estimated_properties_count += current.shape().property_count() as usize;
        object_to_check = current.internal_get_prototype_of(vm)?;
    }
    seen_objects.clear();

    // JIT code counts the keys of a snapshot with an int32.
    if indexed_property_count as usize + estimated_properties_count > i32::MAX as usize {
        return Ok(None);
    }

    let mut prototype_chain_validity = None;
    if let Some(prototype) = object.shape().prototype() {
        prototype_chain_validity = prototype.shape().prototype_chain_validity();
        if prototype_chain_validity.is_none() {
            return Ok(None);
        }
    }

    let make_result = |properties| FastPropertyNameIteratorData {
        properties,
        indexed_property_count,
        receiver_has_magical_length_property,
        prototype_chain_needs_enumeration_check,
        shape,
        prototype_chain_validity,
    };

    if !prototype_chain_has_enumerable_named_properties {
        // Common case: only the receiver contributes enumerable string keys, so
        // we can copy them straight from the shape without any shadowing work.
        let properties = MarkedVec::with_capacity(vm, object.shape().property_count() as usize);
        object
            .shape()
            .for_each_property_in_insertion_order(|property_key, metadata| {
                if property_key.is_string() && metadata.attributes.is_enumerable() {
                    properties.push(property_key.clone());
                }
                ControlFlow::Continue(())
            });
        return Ok(Some(make_result(properties)));
    }

    let properties = MarkedVec::with_capacity(vm, estimated_properties_count);
    let mut shadowing = ShadowingState::new();

    let mut in_prototype_chain = false;
    let mut object_to_check = Some(object);
    while let Some(current) = object_to_check
        && seen_objects.insert(current)
    {
        // Arrays keep a non-enumerable magical `length` property outside the shape
        // table, but it still shadows enumerable `length` properties higher up the
        // prototype chain during for-in.
        if current.has_magical_length_property() {
            shadowing
                .seen_non_enumerable_properties
                .insert(ShadowingState::key(&NAMES.length));
        }

        current
            .shape()
            .for_each_property_in_insertion_order(|property_key, metadata| {
                if !property_key.is_string() {
                    return ControlFlow::Continue(());
                }
                shadowing.visit(
                    &properties,
                    property_key,
                    metadata.attributes.is_enumerable(),
                    in_prototype_chain,
                );
                ControlFlow::Continue(())
            });
        in_prototype_chain = true;
        object_to_check = current.internal_get_prototype_of(vm)?;
    }

    Ok(Some(make_result(properties)))
}

pub(crate) fn cached_property_iterator_for_shape(object: Gc<Object>) -> Option<Gc<ObjectPropertyIteratorCacheData>> {
    object
        .shape()
        .property_iterator_cache()
        .filter(|cache| object_property_iterator_cache_matches(object, cache))
}

// 14.7.5.9 EnumerateObjectProperties ( O ), https://tc39.es/ecma262/#sec-enumerate-object-properties
fn get_object_property_iterator_impl(
    vm: &Vm,
    object: Gc<Object>,
    site: Option<(Gc<Executable>, u32)>,
) -> ThrowCompletionOr<Gc<ObjectPropertyIteratorCacheData>> {
    // While the spec does provide an algorithm, it allows us to implement it ourselves so long as we meet the following invariants:
    //    1- Returned property keys do not include keys that are Symbols
    //    2- Properties of the target object may be deleted during enumeration. A property that is deleted before it is processed by the iterator's next method is ignored
    //    3- If new properties are added to the target object during enumeration, the newly added properties are not guaranteed to be processed in the active enumeration
    //    4- A property name will be returned by the iterator's next method at most once in any enumeration.
    //    5- Enumerating the properties of the target object includes enumerating properties of its prototype, and the prototype of the prototype, and so on, recursively;
    //       but a property of a prototype is not processed if it has the same name as a property that has already been processed by the iterator's next method.
    //    6- The values of [[Enumerable]] attributes are not considered when determining if a property of a prototype object has already been processed.
    //    7- The enumerable property names of prototype objects must be obtained by invoking EnumerateObjectProperties passing the prototype object as the argument.
    //    8- EnumerateObjectProperties must obtain the own property keys of the target object by calling its [[OwnPropertyKeys]] internal method.
    //    9- Property attributes of the target object must be obtained by calling its [[GetOwnProperty]] internal method

    // Invariant 3 effectively allows the implementation to ignore newly added keys, and we do so (similar to other implementations).
    // Note: While the spec doesn't explicitly require these to be ordered, it says that the values should be retrieved via OwnPropertyKeys,
    //       so we just keep the order consistent anyway.

    if let Some((executable, cache_index)) = site
        && let Some(data) = executable.object_property_iterator_cache(cache_index).data.get()
    {
        // The flattened key snapshot for this site is still valid, so reuse it as-is. The per-loop
        // iteration state (the cursor) lives in a bytecode register, not in this cell.
        if object_property_iterator_cache_matches(object, &data) {
            return Ok(data);
        }
    }

    // Keep a snapshot on the shape so sites that alternate between shapes can reuse
    // previously collected keys instead of rebuilding the list each time.
    if let Some(shape_cache) = cached_property_iterator_for_shape(object) {
        if let Some((executable, cache_index)) = site {
            executable.set_object_property_iterator_cache(cache_index, shape_cache);
        }
        return Ok(shape_cache);
    }

    if let Some(fast_iterator_data) = try_get_fast_property_name_iterator_data(vm, object)? {
        let cache_data = ObjectPropertyIteratorCacheData::create_with_fast_path(
            vm,
            &fast_iterator_data.properties,
            fast_iterator_data.indexed_property_count,
            fast_iterator_data.receiver_has_magical_length_property,
            fast_iterator_data.prototype_chain_needs_enumeration_check,
            fast_iterator_data.shape,
            fast_iterator_data.prototype_chain_validity,
        );
        if let Some((executable, cache_index)) = site {
            executable.set_object_property_iterator_cache(cache_index, cache_data);
        }
        object.shape().set_property_iterator_cache(cache_data);
        return Ok(cache_data);
    }

    let mut estimated_properties_count = 0;
    let mut seen_objects = SeenObjects::new(vm);
    let mut object_to_check = Some(object);
    while let Some(current) = object_to_check
        && seen_objects.insert(current)
    {
        estimated_properties_count += current.own_properties_count();
        object_to_check = current.internal_get_prototype_of(vm)?;
    }
    seen_objects.clear();

    let properties = MarkedVec::with_capacity(vm, estimated_properties_count);
    let mut shadowing = ShadowingState::new();

    // Collect all keys immediately (invariant no. 5)
    let mut in_prototype_chain = false;
    let mut object_to_check = Some(object);
    while let Some(current) = object_to_check
        && seen_objects.insert(current)
    {
        current.for_each_own_property_with_enumerability(vm, |property_key, enumerable| {
            shadowing.visit(&properties, property_key, enumerable, in_prototype_chain);
            Ok(())
        })?;
        in_prototype_chain = true;
        object_to_check = current.internal_get_prototype_of(vm)?;
    }

    // These keys belong to this receiver. Each step checks the first descriptor along its prototype chain.
    Ok(ObjectPropertyIteratorCacheData::create(vm, &properties))
}

pub fn get_object_property_iterator(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetObjectPropertyIterator,
    values: &mut op::GetObjectPropertyIteratorValues,
) -> SlowPathControl {
    let executable = vm.current_executable();
    // Box the source once for the lifetime of this enumeration.
    let receiver = asm_try!(vm, pc, values.object.to_object(vm));
    let site = Some((executable, instruction.cache));
    let keys = asm_try!(vm, pc, get_object_property_iterator_impl(vm, receiver, site));
    values.dst_keys = Value::with_cell_tag(nan_box::IS_CELL_BIT, keys);
    values.dst_receiver = Value::from_object(receiver);
    SlowPathControl::continue_at(pc + op::GetObjectPropertyIterator::LENGTH)
}

// The interpreter uses this path for generic snapshots and when the snapshot's shape guards stop holding.
fn object_property_iterator_next_step(
    vm: &Vm,
    receiver: Gc<Object>,
    keys: Gc<ObjectPropertyIteratorCacheData>,
    cursor: &mut usize,
    done: &mut bool,
    value: &mut Value,
) -> ThrowCompletionOr<()> {
    let indexed_count = keys.indexed_property_count() as usize;
    let total = indexed_count
        .checked_add(keys.property_count())
        .expect("the key count fits in usize");

    while *cursor < total {
        let current = *cursor;
        *cursor += 1;
        let entry = if current < indexed_count {
            PropertyKey::from(current as u32)
        } else {
            keys.property(current - indexed_count)
        };

        // Invariant 2: a property deleted before the iterator reaches it is skipped.
        let mut object = Some(receiver);
        let mut visited: Option<SeenObjects> = None;
        let exists = loop {
            let Some(current) = object else { break false };
            // A prototype cycle passes through an object with its own [[GetPrototypeOf]].
            if !current.has_ordinary_get_prototype_of() {
                let visited = visited.get_or_insert_with(|| SeenObjects::new(vm));
                if !visited.insert(current) {
                    break false;
                }
            }
            if current
                .internal_get_own_property_with_parts(vm, &entry, WantedAccessorParts::Neither)?
                .is_some()
            {
                break true;
            }
            object = current.internal_get_prototype_of(vm)?;
        };
        if !exists {
            continue;
        }

        *done = false;
        *value = entry.to_value(vm);
        return Ok(());
    }

    *done = true;
    Ok(())
}

/// The key snapshot GetObjectPropertyIterator stored in a register, as a value holding a cell.
fn object_property_iterator_cache_data_of(value: Value) -> Gc<ObjectPropertyIteratorCacheData> {
    assert!(value.tag() == nan_box::IS_CELL_BIT);
    // SAFETY: The tag says the value holds a cell, whose class is checked next.
    let cell = unsafe { value.cell::<ObjectPropertyIteratorCacheData>() };
    assert!(class_of(cell).is_subclass_of(ObjectPropertyIteratorCacheData::CLASS));
    cell
}

pub fn object_property_iterator_next(
    vm: &Vm,
    pc: u32,
    values: &mut op::ObjectPropertyIteratorNextValues,
) -> SlowPathControl {
    let receiver = values.receiver.as_object();
    let keys = object_property_iterator_cache_data_of(values.keys);
    // The cursor is a Number that only for-in codegen and this op ever write: an int32 while it fits,
    // and a double once it does not. The fast path only handles the int32 case, so a snapshot larger
    // than the int32 range finishes here. Value(double) narrows back to int32 whenever possible.
    assert!(values.cursor.is_integral_number());
    let cursor_number = values.cursor.as_f64();
    assert!(cursor_number >= 0.0 && cursor_number <= usize::MAX as f64);
    let mut cursor = cursor_number as usize;
    let mut value = Value::UNDEFINED;
    let mut done = false;
    asm_try!(
        vm,
        pc,
        object_property_iterator_next_step(vm, receiver, keys, &mut cursor, &mut done, &mut value)
    );
    values.dst_done = Value::from_bool(done);
    values.dst_value = value;
    values.cursor = Value::from_f64(cursor as f64);
    SlowPathControl::continue_at(pc + op::ObjectPropertyIteratorNext::LENGTH)
}

/// The value that reading the element at `index` gives where indexed storage alone decides it: an element
/// that an ordinary object holds in packed or holey storage, or undefined for an element
/// that an array lacks while nothing above it in its default prototype chain can hold one.
pub(crate) fn try_get_indexed_element_without_lookup(object: Gc<Object>, index: u32) -> Option<Value> {
    if object.may_interfere_with_indexed_property_access()
        || object.indexed_storage_kind() == IndexedStorageKind::Dictionary
    {
        return None;
    }
    if let Some(element) = object.indexed_get(index) {
        return Some(element.value);
    }
    let array = object.downcast::<Array>()?;
    if array.is_proxy_target() || !array.default_prototype_chain_intact() {
        return None;
    }
    Some(Value::UNDEFINED)
}

pub fn try_put_by_value_holey_array(
    vm: &Vm,
    _pc: u32,
    instruction: &op::PutByValue,
    values: &op::PutByValueValues,
) -> bool {
    let handled = try_put_array_element(values);
    if handled {
        // NB: The interpreter only comes here for stores that fill a hole or need more storage, which its fast path
        //     does not handle. JIT code handles them itself where nothing can observe it.
        feedback::record_keyed_bits(
            vm,
            instruction.keyed_feedback,
            keyed_feedback_bits::INT32_INDEX | keyed_feedback_bits::HOLEY | keyed_feedback_bits::OUT_OF_BOUNDS,
        );
    }
    handled
}

fn try_put_array_element(values: &op::PutByValueValues) -> bool {
    let base = values.base;
    if !base.is_object() {
        return false;
    }

    let property = values.property;
    if !is_non_negative_int32(property) {
        return false;
    }

    let object = base.as_object();
    let Some(array) = object.downcast::<Array>() else {
        return false;
    };

    if array.is_proxy_target()
        || !array.default_prototype_chain_intact()
        || !array.extensible()
        || array.may_interfere_with_indexed_property_access()
        || array.indexed_storage_kind() == IndexedStorageKind::Dictionary
    {
        return false;
    }

    let index = property.as_i32() as u32;
    let length = array.indexed_array_like_size();
    if index == length && array.length_is_writable() {
        array.indexed_append(values.src, DEFAULT_ATTRIBUTES);
        return true;
    }
    if index < length && array.indexed_storage_kind() == IndexedStorageKind::Holey {
        array.indexed_put(index, values.src, DEFAULT_ATTRIBUTES);
        return true;
    }
    false
}

// Fast cache-only PutById. Returns whether the cache handled the put; if not, the caller uses the full slow path.
pub fn try_put_by_id_cache(vm: &Vm, _pc: u32, instruction: &op::PutById, values: &op::PutByIdValues) -> bool {
    let base = values.base;
    if !base.is_object() {
        return false;
    }
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let property_key = executable.get_property_key(&instruction.property);
    matches!(
        put_through_cache(base.as_object(), values.src, cache, 0, Some(property_key)),
        CachedPut::Done
    )
}

// Fast cache-only GetById. Returns the cached value on hit, or Empty on miss.
pub fn try_get_by_id_cache(base: Value, cache: &PropertyLookupCache) -> Value {
    if !base.is_object() {
        return Value::EMPTY;
    }
    match property_access::cached_property_slot(base.as_object(), cache, 0) {
        Some(value) if !value.is_accessor() => value,
        _ => Value::EMPTY,
    }
}

/// Fast cache-only GetById on a primitive base, whose named properties (other than the length of a string) are those
/// of the prototype of its kind, as get_by_id() caches them. Returns whether it stored the result in dst; if not, the
/// caller falls to the slow path.
pub fn try_get_by_id_cache_on_primitive(
    vm: &Vm,
    _pc: u32,
    instruction: &op::GetById,
    values: &mut op::GetByIdValues,
) -> bool {
    let base = values.base;
    if base.is_object() || base.is_nullish() {
        return false;
    }
    let executable = vm.current_executable();
    let property_key = executable.get_property_key(&instruction.property);
    // NB: Strings have own properties for their indices and their length.
    if base.is_string()
        && (property_key.is_number()
            || (property_key.is_string() && property_key.as_string() == NAMES.length.as_string()))
    {
        return false;
    }
    let Some(prototype) = property_access::base_object_for_get_impl(vm, base) else {
        return false;
    };
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let value = try_get_by_id_cache(Value::from_object(prototype), cache);
    if value.is_empty() {
        return false;
    }
    values.dst = value;
    feedback::record_cache_value_of_primitive(vm, instruction.cache, values.dst, cache);
    true
}

pub fn try_get_by_value_cache(
    vm: &Vm,
    _pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> bool {
    let Some(value) = cached_get_by_value_slot(vm, instruction, values.base, values.property) else {
        return false;
    };
    if value.is_accessor() {
        return false;
    }
    values.dst = value;
    feedback::record_get_by_value(vm, instruction, values);
    true
}

// The slot (possibly an accessor) of a GetByValue with a string or symbol key matched by identity.
#[inline(always)]
fn cached_get_by_value_slot(vm: &Vm, instruction: &op::GetByValue, base: Value, key: Value) -> Option<Value> {
    if !base.is_object() || (!key.is_string() && !key.is_symbol()) {
        return None;
    }
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    property_access::cached_property_slot(base.as_object(), cache, key.0).filter(|value| !value.is_empty())
}

pub fn try_put_by_value_cache(vm: &Vm, _pc: u32, instruction: &op::PutByValue, values: &op::PutByValueValues) -> bool {
    if !try_put_by_value_cache_impl(vm, instruction, values) {
        return false;
    }
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    true
}

// Fast cache-only PutByValue with a string or symbol key, which the cache's entries match by identity (see
// PropertyLookupCacheEntry::key). Returns whether it hit; on a miss, the caller falls to the slow path.
fn try_put_by_value_cache_impl(vm: &Vm, instruction: &op::PutByValue, values: &op::PutByValueValues) -> bool {
    matches!(put_by_value_through_cache(vm, instruction, values), CachedPut::Done)
}

/// The put of a PutByValue with a string or symbol key through the instruction's own cache (see
/// `put_through_cache()`), which misses for other keys and for primitive bases.
#[inline(always)]
fn put_by_value_through_cache(vm: &Vm, instruction: &op::PutByValue, values: &op::PutByValueValues) -> CachedPut {
    let base = values.base;
    let key = values.property;
    if !base.is_object() || (!key.is_string() && !key.is_symbol()) {
        return CachedPut::Miss;
    }
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    put_through_cache(base.as_object(), values.src, cache, key.0, None)
}

pub fn try_get_by_value_typed_array(
    vm: &Vm,
    _pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> bool {
    let Some(value) = get_by_value_from_typed_array(vm, values.base, values.property) else {
        return false;
    };
    values.dst = value;
    feedback::record_get_by_value(vm, instruction, values);
    true
}

// Fast path for GetByValue on typed arrays.
fn get_by_value_from_typed_array(vm: &Vm, base: Value, property: Value) -> Option<Value> {
    if !base.is_object() {
        return None;
    }

    if !is_non_negative_int32(property) {
        return None;
    }

    let object = base.as_object();
    if !object.is_typed_array() {
        return None;
    }

    let typed_array = typed_array_of_object(&object);
    let index = property.as_i32() as u32;

    // Fast path: fixed-length typed array with cached data pointer
    let array_length = typed_array.array_length();
    if array_length.is_auto() {
        return None;
    }

    let length = array_length.length();
    if index as usize >= length {
        return Some(Value::UNDEFINED);
    }

    if !is_valid_integer_index(typed_array, CanonicalIndex::new(CanonicalIndexType::Index, index)) {
        return Some(Value::UNDEFINED);
    }

    let buffer = typed_array.viewed_array_buffer();
    let byte_index = (index as usize)
        .checked_mul(typed_array.element_size())
        .and_then(|byte_index| byte_index.checked_add(typed_array.byte_offset()))?;

    let element_type = match typed_array.kind() {
        Kind::Uint8Array | Kind::Uint8ClampedArray => ElementType::Uint8,
        Kind::Int8Array => ElementType::Int8,
        Kind::Uint16Array => ElementType::Uint16,
        Kind::Int16Array => ElementType::Int16,
        Kind::Uint32Array => ElementType::Uint32,
        Kind::Int32Array => ElementType::Int32,
        Kind::Float32Array => ElementType::Float32,
        Kind::Float64Array => ElementType::Float64,
        _ => return None,
    };

    Some(buffer.get_value(vm, byte_index, element_type, true, Order::Unordered, true))
}

pub fn try_put_by_value_typed_array(
    vm: &Vm,
    _pc: u32,
    instruction: &op::PutByValue,
    values: &op::PutByValueValues,
) -> bool {
    let handled = try_put_by_value_typed_array_impl(vm, values);
    if handled {
        feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    }
    handled
}

// Fast path for PutByValue on typed arrays.
// Returns whether it stored the value; if not, the caller falls to the slow path.
fn try_put_by_value_typed_array_impl(vm: &Vm, values: &op::PutByValueValues) -> bool {
    let base = values.base;
    if !base.is_object() {
        return false;
    }

    let property = values.property;
    if !is_non_negative_int32(property) {
        return false;
    }

    let object = base.as_object();
    if !object.is_typed_array() {
        return false;
    }

    let typed_array = typed_array_of_object(&object);
    let index = property.as_i32() as u32;

    let array_length = typed_array.array_length();
    if array_length.is_auto() {
        return false;
    }

    // NB: An out-of-bounds write is not simply a no-op: TypedArraySetElement still
    //     evaluates ToNumber(value) for its side effects before discarding the store.
    //     Fall back to the slow path so those side effects happen.
    if index as usize >= array_length.length() {
        return false;
    }

    if !is_valid_integer_index(typed_array, CanonicalIndex::new(CanonicalIndexType::Index, index)) {
        return false;
    }

    let buffer = typed_array.viewed_array_buffer();
    let Some(byte_index) = (index as usize)
        .checked_mul(typed_array.element_size())
        .and_then(|byte_index| byte_index.checked_add(typed_array.byte_offset()))
    else {
        return false;
    };
    let value = values.src;

    if value.is_int32() {
        let int_value = value.as_i32();
        let (element_type, value) = match typed_array.kind() {
            Kind::Uint8Array => (ElementType::Uint8, value),
            Kind::Uint8ClampedArray => (ElementType::Uint8Clamped, Value::from_i32(int_value.clamp(0, 255))),
            Kind::Int8Array => (ElementType::Int8, value),
            Kind::Uint16Array => (ElementType::Uint16, value),
            Kind::Int16Array => (ElementType::Int16, value),
            Kind::Uint32Array => (ElementType::Uint32, value),
            Kind::Int32Array => (ElementType::Int32, value),
            _ => return false,
        };
        buffer.set_value(vm, byte_index, element_type, value, true, Order::Unordered, true);
        return true;
    }

    if value.is_double() {
        let double_value = value.as_f64();
        let element_type = match typed_array.kind() {
            Kind::Float32Array => ElementType::Float32,
            Kind::Float64Array => ElementType::Float64,
            _ => return false,
        };
        buffer.set_value(
            vm,
            byte_index,
            element_type,
            Value::from_f64(double_value),
            true,
            Order::Unordered,
            true,
        );
        return true;
    }

    false
}
