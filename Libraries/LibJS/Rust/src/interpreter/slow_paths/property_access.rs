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

use super::{feedback, strict_at, throw_error};
use crate::bytecode::executable::{
    KeyedPropertyLookup, KeyedPropertyLookupCache, ObjectPropertyIteratorCache, ObjectPropertyIteratorCacheData,
    ObjectPropertyIteratorFastPath, PropertyLookupCache, PropertyLookupCacheEntry, PropertyLookupCacheEntryType,
};
use crate::bytecode::feedback::keyed_feedback_bits;
use crate::bytecode::op;
use crate::bytecode::operand::UNCACHED_SITE;
use crate::bytecode::property_access::{
    self, GetByIdMode, Strict, base_object_for_get, get_by_value_with_keyed_cache, get_cached_property_value,
    get_with_property_lookup_cache, object_can_cache_property_additions, property_addition_is_cacheable,
    put_by_property_key, throw_if_nullish_put_base,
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
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableGetPropertyMetadataType, CacheableSetPropertyMetadata,
    CacheableSetPropertyMetadataType, IndexedStorageKind, Object, SeenObjects, WantedAccessorParts,
};
use crate::runtime::private_environment::PrivateEnvironment;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::{NonSymbolPropertyKey, PropertyKey};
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

pub fn get_by_id(vm: &Vm, pc: u32, instruction: &op::GetById, values: &mut op::GetByIdValues) -> SlowPathControl {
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
    let result = if property_access::is_shared_accessor(value) {
        get_by_id_impl(vm, instruction, values.base)
    } else {
        get_cached_property_value(vm, value, Value::from_object(object))
    };
    values.dst = asm_try!(vm, pc, result);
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
            GetByIdMode::Normal,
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
    let value = values.src;
    let base = values.base;
    let executable = vm.current_executable();
    let property_key = executable.get_property_key(&instruction.property);
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    // NB: A megamorphic put sees more shapes than its hash tables hold, so it goes through the VM's keyed property
    //     store cache, which has room for many more.
    if cache.is_megamorphic()
        && base.is_object()
        && base.as_object().is_cacheable_across_realms()
        && property_key.is_string()
        && put_kind_from_operand(instruction.kind) == PutKind::Normal
    {
        asm_try!(
            vm,
            pc,
            put_by_value_with_keyed_store_cache(vm, pc, base, 0, value, property_key, Some(cache))
        );
        return SlowPathControl::continue_at(pc + op::PutById::LENGTH);
    }
    asm_try!(
        vm,
        pc,
        put_by_property_key(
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
    );
    SlowPathControl::continue_at(pc + op::PutById::LENGTH)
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
            put_kind_from_operand(instruction.kind),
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
fn get_by_value_with_site_cache(
    vm: &Vm,
    object: Gc<Object>,
    base: Value,
    property_key: &PropertyKey,
    cache: &PropertyLookupCache,
    cache_key: u64,
) -> ThrowCompletionOr<Value> {
    if property_key.is_symbol() {
        return get_with_property_lookup_cache(vm, object, property_key, base, cache, cache_key);
    }
    get_by_value_with_keyed_cache(vm, object, base, property_key, Some((cache, cache_key)))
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
    feedback::record_cache_value(vm, instruction.cache, values.dst);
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
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetByValue::LENGTH)
}

pub fn get_by_value_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> SlowPathControl {
    values.dst = match get_by_value_from_cache(vm, instruction, values.base, values.property) {
        Some(value) => value,
        None => asm_try!(
            vm,
            pc,
            get_by_value_impl(vm, instruction, values.base, values.property, KeyedSiteCache::Use)
        ),
    };
    SlowPathControl::continue_at(pc + op::GetByValue::LENGTH)
}

fn get_by_value_impl(
    vm: &Vm,
    instruction: &op::GetByValue,
    base_value: Value,
    property_key_value: Value,
    site_cache: KeyedSiteCache,
) -> ThrowCompletionOr<Value> {
    // OPTIMIZATION: An index of a string reads a string of one code unit, and the VM has those of ASCII code units.
    if base_value.is_string()
        && property_key_value.is_int32()
        && let Some(value) = ascii_code_unit_string_at(vm, base_value, property_key_value.as_i32())
    {
        return Ok(value);
    }
    // A non-negative int32 is already an array index. Neither the keyed site cache nor the
    // VM's named property cache can answer it. Keep [[Get]] for exotic objects and holes.
    if base_value.is_object() && is_non_negative_int32(property_key_value) {
        let object = base_value.as_object();
        let index = property_key_value.as_i32() as u32;
        return match try_get_indexed_element_without_lookup(object, index) {
            Some(value) => Ok(value),
            None => object.get(vm, &PropertyKey::from(index)),
        };
    }
    let object = base_object_for_get(vm, base_value, || base_text(vm), &property_key_value)?;
    let property_key = property_key_value.to_property_key(vm)?;
    if base_value.is_string() {
        let string_value = base_value.as_string().get(vm, &property_key)?;
        if let Some(string_value) = string_value {
            return Ok(string_value);
        }
    }
    if site_cache == KeyedSiteCache::Use {
        let cache_key = keyed_property_lookup_cache_key(property_key_value, &property_key);
        let executable = vm.current_executable();
        let cache = executable.property_lookup_cache(instruction.cache as usize);
        if cache_key != 0 && !cache.is_keyed_generic() {
            return get_by_value_with_site_cache(vm, object, base_value, &property_key, cache, cache_key);
        }
    }
    get_by_value_with_keyed_cache(vm, object, base_value, &property_key, None)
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
            &vm.names.length,
            base_value,
            base_value,
            cache,
        )
    );
    values.dst = value;
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetLength::LENGTH)
}

pub fn get_length_with_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetLengthWithThis,
    values: &mut op::GetLengthWithThisValues,
) -> SlowPathControl {
    let base_value = values.base;
    let this_value = values.this_value;
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let value = asm_try!(
        vm,
        pc,
        property_access::get_by_id(
            vm,
            GetByIdMode::Length,
            || None,
            &vm.names.length,
            base_value,
            this_value,
            cache,
        )
    );
    values.dst = value;
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    SlowPathControl::continue_at(pc + op::GetLengthWithThis::LENGTH)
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
    if try_put_by_value_cache_impl(vm, instruction, values) {
        return SlowPathControl::continue_at(pc + op::PutByValue::LENGTH);
    }
    // NB: Stores that fill a hole of an array take the interpreter's quick way for them.
    if put_kind_from_operand(instruction.kind) == PutKind::Normal && try_put_by_value_holey_array_impl(values) {
        return SlowPathControl::continue_at(pc + op::PutByValue::LENGTH);
    }
    asm_try!(
        vm,
        pc,
        put_by_value_impl(vm, pc, instruction, values, KeyedSiteCache::Use)
    );
    SlowPathControl::continue_at(pc + op::PutByValue::LENGTH)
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
    // NB: PutValue converts the base to an object before it converts the key to a property key.
    throw_if_nullish_put_base(vm, base, || base_text(vm), &property, strict_at(vm, pc))?;
    let property_key = property.to_property_key(vm)?;
    let cache_key = match site_cache {
        KeyedSiteCache::Use => keyed_property_lookup_cache_key(property, &property_key),
        KeyedSiteCache::Skip => 0,
    };
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    if cache_key != 0 && !cache.is_keyed_generic() {
        return put_by_property_key(
            vm,
            base,
            base,
            value,
            || base_text(vm),
            &property_key,
            put_kind_from_operand(instruction.kind),
            strict_at(vm, pc),
            Some(cache),
            cache_key,
        );
    }
    if base.is_object()
        && base.as_object().is_cacheable_across_realms()
        && property_key.is_string()
        && put_kind_from_operand(instruction.kind) == PutKind::Normal
    {
        return put_by_value_with_keyed_store_cache(vm, pc, base, property.0, value, &property_key, None);
    }
    put_by_property_key(
        vm,
        base,
        base,
        value,
        || base_text(vm),
        &property_key,
        put_kind_from_operand(instruction.kind),
        strict_at(vm, pc),
        None,
        0,
    )
}

/// A plain string-keyed put into an object that the instruction's own cache does not take: through the VM's keyed
/// property store cache, which remembers the writable own data properties such puts change and the properties they
/// add by shape and name, like the keyed property lookup cache does for gets. A put it does not know is made with an
/// empty cache of its own, and remembered: as a change or an addition if that cache could have made it, or as a put
/// to make generically otherwise, so that other puts it cannot make only pay for the lookup. `cache_key` is the key the
/// entries of that cache are for (see PropertyLookupCacheEntry::key; 0 for named puts). The changes and additions it
/// makes or learns are also remembered in `site_cache`, the instruction's own cache, if one is given.
fn put_by_value_with_keyed_store_cache(
    vm: &Vm,
    pc: u32,
    base: Value,
    cache_key: u64,
    value: Value,
    property_key: &PropertyKey,
    site_cache: Option<&PropertyLookupCache>,
) -> ThrowCompletionOr<()> {
    let object = base.as_object();
    let name = property_key.as_string();
    let shape = object.shape();
    let store_cache = vm.keyed_property_store_cache();
    let index = KeyedPropertyLookupCache::entry_index_for(shape, name);
    let generic_put = |cache: Option<&PropertyLookupCache>, cache_key: u64| {
        put_by_property_key(
            vm,
            base,
            base,
            value,
            || base_text(vm),
            property_key,
            PutKind::Normal,
            strict_at(vm, pc),
            cache,
            cache_key,
        )
    };
    let shape_key = ShapeKey::of(shape);
    // NB: The instruction's own cache learns the puts this cache makes for it, like the caches of megamorphic gets do
    //     (see `get_by_value_with_keyed_cache()`), so that its compiled code finds the entry inline again.
    let remember = |entry: &KeyedPropertyLookup| {
        if let Some(site_cache) = site_cache {
            site_cache.update(entry.entry_type, |site_entry| {
                site_entry.shape = Some(shape_key);
                site_entry.property_offset = entry.property_offset;
                site_entry.writes_data_property = entry.entry_type == PropertyLookupCacheEntryType::ChangeOwnProperty;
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
                // NB: These are the checks of an addition through the cache of a put (see put_by_property_key()).
                let new_shape = entry.new_shape.expect("additions have a new shape");
                if property_addition_is_cacheable(vm, &object, property_key)
                    && entry
                        .prototype_chain_validity
                        .is_none_or(|validity| validity.is_valid())
                {
                    object.unsafe_set_shape(new_shape);
                    object.initialize_direct(entry.property_offset, value);
                    remember(&entry);
                    return Ok(());
                }
            }
            _ => return generic_put(None, 0),
        }
    }

    let scratch_cache = vm.keyed_property_store_scratch_cache();
    scratch_cache.forget_entries();
    generic_put(Some(scratch_cache), cache_key)?;
    let entry = scratch_cache.first_entry().unwrap_or_default();
    scratch_cache.forget_entries();
    // NB: Two names whose entries share a slot of this cache would otherwise miss both caches all the time.
    if let Some(site_cache) = site_cache
        && entry.entry_type != PropertyLookupCacheEntryType::Empty
    {
        site_cache.update(entry.entry_type, |site_entry| *site_entry = entry);
    }
    // NB: Puts the cache does not make are remembered with another type, for the shape they found.
    let mut lookup = KeyedPropertyLookup::for_shape(shape_key);
    match entry.entry_type {
        PropertyLookupCacheEntryType::ChangeOwnProperty
            if entry.writes_data_property && entry.shape == Some(shape_key) =>
        {
            lookup.entry_type = PropertyLookupCacheEntryType::ChangeOwnProperty;
            lookup.property_offset = entry.property_offset;
        }
        PropertyLookupCacheEntryType::AddOwnProperty if entry.shape == Some(shape_key) && entry.new_shape.is_some() => {
            lookup.entry_type = PropertyLookupCacheEntryType::AddOwnProperty;
            lookup.property_offset = entry.property_offset;
            lookup.prototype_chain_validity = entry.prototype_chain_validity;
            lookup.new_shape = entry.new_shape;
        }
        _ => {}
    }
    store_cache.set_entry(index, lookup, name);
    Ok(())
}

pub fn put_by_value_with_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::PutByValueWithThis,
    values: &mut op::PutByValueWithThisValues,
) -> SlowPathControl {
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
            put_kind_from_operand(instruction.kind),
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

    asm_try!(
        vm,
        pc,
        object.copy_data_properties(vm, value, &MarkedVec::new(vm), &MarkedVec::new(vm))
    );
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

    let excluded_name_keys = MarkedVec::with_capacity(vm, excluded_names.len());
    for &excluded_name in excluded_names {
        excluded_name_keys.push(asm_try!(vm, pc, excluded_name.to_property_key(vm)));
    }

    asm_try!(
        vm,
        pc,
        to_object.copy_data_properties(vm, from_object, &excluded_name_keys, &MarkedVec::new(vm))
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

    if u32::from(instruction.cache) != UNCACHED_SITE {
        let executable = vm.current_executable();
        let cache = executable.object_shape_cache(instruction.cache.into());
        if let Some(cached_shape) = cache.shape.get() {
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
    let property_slot = instruction.property_slot as usize;

    let cached_shape = cache.shape.get();
    let property_offsets = &cache.property_offsets;
    if let Some(cached_shape) = cached_shape
        && object.shape() == cached_shape
        && property_slot < property_offsets.size()
    {
        object.initialize_direct(property_offsets.get(property_slot), value);
        return SlowPathControl::continue_at(pc + op::InitObjectLiteralProperty::LENGTH);
    }

    let property_key = executable.get_property_key(&instruction.property);
    object.define_direct_property(
        vm,
        property_key,
        value,
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::WRITABLE | Attribute::CONFIGURABLE),
    );

    if !object.shape().is_dictionary()
        && let Some(metadata) = object.shape().lookup(property_key)
    {
        while property_offsets.size() <= property_slot {
            property_offsets.append(0);
        }
        property_offsets.set(property_slot, metadata.offset);

        // NB: The last property has slot 0. Sites without a cache of their own share an entry that stays empty.
        if property_slot == 0 && cached_shape.is_none() && u32::from(instruction.shape_cache_index) != UNCACHED_SITE {
            cache.shape.set(Some(object.shape()));
        }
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
        && try_put_by_property_lookup_cache(vm, values.base.as_object(), values.src, cache, key, None)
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
                .insert(ShadowingState::key(&vm.names.length));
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
    cache: Option<&ObjectPropertyIteratorCache>,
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

    if let Some(cache) = cache
        && let Some(data) = cache.data.get()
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
        if let Some(cache) = cache {
            cache.data.set(Some(shape_cache));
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
        if let Some(cache) = cache {
            cache.data.set(Some(cache_data));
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
    let cache = executable.object_property_iterator_cache(instruction.cache);
    // Box the source once for the lifetime of this enumeration.
    let receiver = asm_try!(vm, pc, values.object.to_object(vm));
    let keys = asm_try!(vm, pc, get_object_property_iterator_impl(vm, receiver, Some(cache)));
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
fn try_get_indexed_element_without_lookup(object: Gc<Object>, index: u32) -> Option<Value> {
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
    let handled = try_put_by_value_holey_array_impl(values);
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

fn try_put_by_value_holey_array_impl(values: &op::PutByValueValues) -> bool {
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
        || array.indexed_storage_kind() != IndexedStorageKind::Holey
    {
        return false;
    }

    let index = property.as_i32() as u32;
    if index >= array.indexed_array_like_size() {
        return false;
    }

    array.indexed_put(index, values.src, DEFAULT_ATTRIBUTES);
    true
}

pub fn try_inline_get_by_id_accessor(vm: &Vm, pc: u32, instruction: &op::GetById, values: &op::GetByIdValues) -> bool {
    let object = values.base.as_object();
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let entry = accessor_entry(cache, object)
        .expect("the interpreter found the accessor through the cache")
        .get();

    let holder = entry.prototype.unwrap_or(object);
    let value = holder.get_direct(entry.property_offset);
    assert!(value.is_accessor());
    if property_access::is_shared_accessor(value) {
        return false;
    }
    let Some(getter) = value.as_accessor().getter(vm) else {
        return false;
    };
    if entry.prototype.is_none()
        && let Some(slot) = accessor_entry(cache, object)
    {
        slot.getter.set(Some(getter));
    }

    let Some(getter_function) = as_ecmascript_function_object(getter) else {
        return false;
    };

    if !getter_function.can_inline_call() || !vm.is_in_current_realm(getter_function.as_function_object_gc()) {
        return false;
    }

    // NB: Stack traces show the caller at its program counter.
    vm.running_execution_context_ref().program_counter.set(pc);
    vm.push_inline_frame(
        getter_function,
        getter_function.inline_call_executable(),
        &[],
        pc + instruction.length(),
        instruction.dst.0.into(),
        Value::from_object(object),
        None,
        false,
    )
    .is_some()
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
    try_put_by_property_lookup_cache(vm, base.as_object(), values.src, cache, 0, Some(property_key))
}

// Fast cache-only GetById. Returns the cached value on hit, or Empty on miss.
pub fn try_get_by_id_cache(base: Value, cache: &PropertyLookupCache) -> Value {
    try_get_by_property_lookup_cache(base, cache, 0)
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
            || (property_key.is_string() && property_key.as_string() == vm.names.length.as_string()))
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
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    true
}

pub fn try_get_by_value_cache(
    vm: &Vm,
    _pc: u32,
    instruction: &op::GetByValue,
    values: &mut op::GetByValueValues,
) -> bool {
    let Some(value) = get_by_value_from_cache(vm, instruction, values.base, values.property) else {
        return false;
    };
    values.dst = value;
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    feedback::record_cache_value(vm, instruction.cache, values.dst);
    true
}

// Fast cache-only GetByValue with a string or symbol key, matched by identity.
fn get_by_value_from_cache(vm: &Vm, instruction: &op::GetByValue, base: Value, key: Value) -> Option<Value> {
    if !key.is_string() && !key.is_symbol() {
        return None;
    }
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let value = try_get_by_property_lookup_cache(base, cache, key.0);
    (!value.is_empty()).then_some(value)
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
    let base = values.base;
    let key = values.property;
    if !base.is_object() || (!key.is_string() && !key.is_symbol()) {
        return false;
    }
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    try_put_by_property_lookup_cache(vm, base.as_object(), values.src, cache, key.0, None)
}

/// Puts `value` into `object` through a ChangeOwnProperty or AddOwnProperty entry of `cache`, and returns whether one
/// applied. Additions to objects with a magical length need `property_key`.
fn try_put_by_property_lookup_cache(
    vm: &Vm,
    object: Gc<Object>,
    value: Value,
    cache: &PropertyLookupCache,
    cache_key: u64,
    property_key: Option<&PropertyKey>,
) -> bool {
    for entry in cache.entry_slots_for_shape(object.shape(), cache_key) {
        // NB: Only the caches of keyed accesses have keys, and named accesses pass a constant 0.
        if cache_key != 0 && entry.key.get() != cache_key {
            continue;
        }
        match entry.entry_type.get() {
            PropertyLookupCacheEntryType::ChangeOwnProperty => {
                if entry.shape_key() != Some(ShapeKey::of(object.shape())) {
                    continue;
                }
                let current = object.get_direct(entry.property_offset.get());
                if current.is_accessor() || !entry.writes_data_property.get() {
                    return false;
                }
                object.put_direct_from_cache(entry.property_offset.get(), value);
                return true;
            }
            PropertyLookupCacheEntryType::AddOwnProperty => {
                if entry.shape_key() != Some(ShapeKey::of(object.shape())) {
                    continue;
                }
                if !object_can_cache_property_additions(&object) {
                    continue;
                }
                if object.has_magical_length_property()
                    && !property_key
                        .is_some_and(|property_key| property_addition_is_cacheable(vm, &object, property_key))
                {
                    continue;
                }
                let Some(new_shape) = entry.new_shape.get() else {
                    continue;
                };
                if entry
                    .prototype_chain_validity
                    .get()
                    .is_some_and(|validity| !validity.is_valid())
                {
                    continue;
                }
                object.unsafe_set_shape(new_shape);
                object.initialize_direct(entry.property_offset.get(), value);
                return true;
            }
            _ => continue,
        }
    }
    false
}

// Fast cache-only property read. Tries the entries of `cache` for own-property, prototype chain and missing property
// lookups with the given cache key (see PropertyLookupCacheEntry::key). Returns the cached value on hit, or Empty on
// miss.
#[inline(always)]
fn try_get_by_property_lookup_cache(base: Value, cache: &PropertyLookupCache, cache_key: u64) -> Value {
    if !base.is_object() {
        return Value::EMPTY;
    }
    match property_access::cached_property_slot(base.as_object(), cache, cache_key) {
        Some(value) if !value.is_accessor() => value,
        _ => Value::EMPTY,
    }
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
    feedback::record_keyed(vm, instruction.keyed_feedback, values.base, values.property);
    feedback::record_cache_value(vm, instruction.cache, values.dst);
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
