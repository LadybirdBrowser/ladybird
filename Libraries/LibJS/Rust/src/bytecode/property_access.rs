/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The property gets and puts that consult and fill the inline caches the interpreter's fast paths read.

use ak::Utf16FlyString;
use libjs_abi::PutKind;

use crate::bytecode::executable::{
    KeyedPropertyLookup, KeyedPropertyLookupCache, PropertyLookupCache, PropertyLookupCacheEntry,
    PropertyLookupCacheEntryData, PropertyLookupCacheEntryType,
};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::FunctionObject;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call_function_object, call_getter};
use crate::runtime::accessor::Accessor;
use crate::runtime::class_field_definition::ClassElementName;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableGetPropertyMetadataType, CacheableSetPropertyMetadata,
    CacheableSetPropertyMetadataType, Object, PropertyLookupPhase, SetResult, accessor_this_value,
};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::shape::ShapeKey;
use crate::utf16::Utf16Display;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetByIdMode {
    Normal,
    Length,
    /// A get with a this value of its own, which is not always the base.
    WithThis,
}

/// Whether the code doing a property access is strict mode code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strict {
    No,
    Yes,
}

/// Whether `value`, which a property lookup cache led to, is a shared accessor (see NativeAccessor). The entry was made
/// by a lookup in another object of the same shape then, and this one's property has no accessor of its own yet, which
/// the lookup without the cache gives it. So the cache misses for such a value.
#[inline(always)]
pub fn is_shared_accessor(value: Value) -> bool {
    value.is_accessor() && value.as_accessor().is_shared()
}

// NB: Inlined into the cached gets, whose common case is a data property.
#[inline]
pub fn get_cached_property_value(vm: &Vm, value: Value, this_value: Value) -> ThrowCompletionOr<Value> {
    if !value.is_accessor() {
        return Ok(value);
    }

    call_cached_getter(vm, value.as_accessor().getter(vm), this_value)
}

#[inline]
pub(crate) fn call_cached_getter(
    vm: &Vm,
    getter: Option<Gc<FunctionObject>>,
    this_value: Value,
) -> ThrowCompletionOr<Value> {
    // https://tc39.es/ecma262/#sec-ordinaryget
    // If _getter_ is *undefined*, return *undefined*.
    let Some(getter) = getter else {
        return Ok(Value::UNDEFINED);
    };
    call_getter(vm, getter, accessor_this_value(&getter, this_value))
}

/// Has the embedder keep `object` from now on, where it drops objects without properties of their own that it can
/// recreate. Returns false where it wants to define each property of the object itself.
#[inline(always)]
pub(crate) fn lets_embedder_keep_object_for_added_property(object: &Object) -> bool {
    if object.requires_slow_add_own_property() {
        object.preserve_identity();
    }
    !object.requires_slow_add_own_property()
}

/// Whether an addition to `object` can go through a cache, if `lets_embedder_keep_object_for_added_property()` too.
/// Objects with a magical length need to know `property_key`.
pub fn property_addition_is_cacheable(object: &Object, property_key: Option<&PropertyKey>) -> bool {
    !object.may_interfere_with_indexed_property_access()
        && (!object.has_magical_length_property()
            || property_key.is_some_and(|key| !key.is_string() || key.as_string() != NAMES.length.as_string()))
}

/// Remembers a keyed lookup that the VM's keyed property lookup cache describes in the per-site cache of the
/// instruction that made it, keyed by the identity of the key Value (see PropertyLookupCacheEntry::key).
fn remember_keyed_lookup(site_cache: &PropertyLookupCache, site_cache_key: u64, entry: &KeyedPropertyLookup) {
    site_cache.update(entry.entry_type, |site_entry| {
        site_entry.key = site_cache_key;
        site_entry.property_offset = entry.property_offset;
        site_entry.shape = entry.shape_key();
        site_entry.prototype = entry.prototype;
        site_entry.prototype_chain_validity = entry.prototype_chain_validity;
    });
}

fn can_use_keyed_slot(value: Value) -> bool {
    !is_shared_accessor(value) && (!value.is_accessor() || value.as_accessor().cached_value_key().is_none())
}

/// Copies the entry of the VM's keyed property lookup cache for the shape of `object` and the name whose identity is
/// `name_identity` into `site_cache`, the megamorphic cache of a named get whose compiled code missed its tables and
/// then found that entry. The tables then have it inline the next time, unless the get sees more shapes than they
/// hold (see MAX_MEGAMORPHIC_VM_CACHE_LESSONS).
pub fn remember_vm_cache_get(vm: &Vm, object: Gc<Object>, site_cache: &PropertyLookupCache, name_identity: usize) {
    let shape = object.shape();
    let Some(entry) = vm
        .keyed_property_lookup_cache()
        .lookup_by_name_identity(shape, name_identity)
    else {
        return;
    };
    if entry.shape_key() != Some(ShapeKey::of(shape)) {
        return;
    }
    // The JIT found the slot, but another object of this shape may have a different accessor.
    // Apply the same restrictions as a keyed get before teaching the site about it.
    if entry.entry_type != PropertyLookupCacheEntryType::GetMissingProperty
        && !can_use_keyed_slot(entry.prototype.unwrap_or(object).get_direct(entry.property_offset))
    {
        return;
    }
    if site_cache.take_vm_cache_lesson() {
        remember_keyed_lookup(site_cache, 0, &entry);
    }
}

/// The value of the property that the VM's keyed property lookup cache knows for the shape of `base_object` and the
/// string key `property_name`, without running code, with the entry: the value of its slot, which may be an accessor
/// whose getter a get calls, or undefined for a missing property. None where the cache has no entry that applies.
#[inline(always)]
pub fn keyed_cache_property_value(
    vm: &Vm,
    base_object: Gc<Object>,
    property_key: &PropertyKey,
) -> Option<(Value, KeyedPropertyLookup)> {
    let property_name = property_key.as_string();
    let shape = base_object.shape();
    let keyed_property_lookup_cache = vm.keyed_property_lookup_cache();
    let entry_index = KeyedPropertyLookupCache::entry_index_for(shape, property_name);
    let entry = keyed_property_lookup_cache.lookup(entry_index, shape, property_name)?;
    if entry.shape_key() != Some(ShapeKey::of(shape)) {
        return None;
    }
    let prototype_chain_validity_is_valid = entry
        .prototype_chain_validity
        .is_some_and(|validity| validity.is_valid());
    match entry.entry_type {
        PropertyLookupCacheEntryType::GetOwnProperty => {
            let value = base_object.get_direct(entry.property_offset);
            can_use_keyed_slot(value).then_some((value, entry))
        }
        // NB: An exotic object can share a shape with an ordinary object but intercept
        //     a name before the lookup reaches the prototype, e.g. "-1" on a typed array.
        PropertyLookupCacheEntryType::GetPropertyInPrototypeChain
            if prototype_chain_validity_is_valid && base_object.is_cacheable_for_absence_of(vm, property_key) =>
        {
            let prototype = entry.prototype.expect("an inherited property has a holder");
            let value = prototype.get_direct(entry.property_offset);
            can_use_keyed_slot(value).then_some((value, entry))
        }
        PropertyLookupCacheEntryType::GetMissingProperty
            if base_object.is_cacheable_for_property_absence()
                && base_object.is_cacheable_for_absence_of(vm, property_key)
                && (shape.prototype().is_none() || prototype_chain_validity_is_valid) =>
        {
            Some((Value::UNDEFINED, entry))
        }
        _ => None,
    }
}

/// Whether `get_by_value_with_keyed_cache()` may look `property_key` up in the VM's keyed property lookup cache for
/// `base_object`.
pub fn keyed_cache_applies(base_object: &Object, property_key: &PropertyKey) -> bool {
    property_key.is_string() && base_object.is_cacheable_across_realms()
}

/// What a get or a put does with an accessor that a cache found for the property: it calls the getter or the setter
/// (`CallAccessors`), or gives it to its caller (`TakeAccessors`), which calls it in its own way, like the slow paths of
/// JIT code do.
pub trait AccessorCalls {
    type Get;
    type Put;
    fn value(value: Value) -> Self::Get;
    fn getter(vm: &Vm, accessor: Value, this_value: Value) -> ThrowCompletionOr<Self::Get>;
    fn done() -> Self::Put;
    fn setter(vm: &Vm, setter: Gc<FunctionObject>, this_value: Value, value: Value) -> ThrowCompletionOr<Self::Put>;
}

pub struct CallAccessors;

impl AccessorCalls for CallAccessors {
    type Get = Value;
    type Put = ();

    #[inline(always)]
    fn value(value: Value) -> Value {
        value
    }

    #[inline(always)]
    fn getter(vm: &Vm, accessor: Value, this_value: Value) -> ThrowCompletionOr<Value> {
        get_cached_property_value(vm, accessor, this_value)
    }

    #[inline(always)]
    fn done() {}

    #[inline(always)]
    fn setter(vm: &Vm, setter: Gc<FunctionObject>, this_value: Value, value: Value) -> ThrowCompletionOr<()> {
        call_function_object(vm, setter, accessor_this_value(&setter, this_value), &[value])?;
        Ok(())
    }
}

/// What a get gives to a caller that takes the accessors a cache finds: the value of the property, or the accessor
/// whose getter the caller calls with the this value of the get.
pub enum Got {
    Value(Value),
    CachedAccessor(Value),
}

/// What a put gives to a caller that takes the accessors a cache finds: nothing once it is done, or the setter that
/// the caller calls with the this value of the put and the value.
pub enum Put {
    Done,
    Setter(Gc<FunctionObject>),
}

pub struct TakeAccessors;

impl AccessorCalls for TakeAccessors {
    type Get = Got;
    type Put = Put;

    #[inline(always)]
    fn value(value: Value) -> Got {
        Got::Value(value)
    }

    #[inline(always)]
    fn getter(_vm: &Vm, accessor: Value, _this_value: Value) -> ThrowCompletionOr<Got> {
        Ok(Got::CachedAccessor(accessor))
    }

    #[inline(always)]
    fn done() -> Put {
        Put::Done
    }

    #[inline(always)]
    fn setter(_vm: &Vm, setter: Gc<FunctionObject>, _this_value: Value, _value: Value) -> ThrowCompletionOr<Put> {
        Ok(Put::Setter(setter))
    }
}

/// Gets a property by a key that is not known statically. Lookups of string keys are cached in the VM's keyed property
/// lookup cache, and also in `site_cache` under its key if one is given, so that the instruction can find them again
/// by the identity of its key Value.
#[inline(always)]
pub fn get_by_value_with_keyed_cache(
    vm: &Vm,
    base_object: Gc<Object>,
    this_value: Value,
    property_key: &PropertyKey,
    site_cache: Option<(&PropertyLookupCache, u64)>,
) -> ThrowCompletionOr<Value> {
    get_by_value_with_keyed_cache_as::<CallAccessors>(vm, base_object, this_value, property_key, site_cache)
}

/// Like `get_by_value_with_keyed_cache()`, with a getter that the VM's keyed property lookup cache finds handed over as
/// `A` says.
pub fn get_by_value_with_keyed_cache_as<A: AccessorCalls>(
    vm: &Vm,
    base_object: Gc<Object>,
    this_value: Value,
    property_key: &PropertyKey,
    site_cache: Option<(&PropertyLookupCache, u64)>,
) -> ThrowCompletionOr<A::Get> {
    if !keyed_cache_applies(&base_object, property_key) {
        return base_object
            .internal_get(vm, property_key, this_value, None, PropertyLookupPhase::OwnProperty)
            .map(A::value);
    }

    let property_name = property_key.as_string();
    let shape = base_object.shape();
    let keyed_property_lookup_cache = vm.keyed_property_lookup_cache();
    let entry_index = KeyedPropertyLookupCache::entry_index_for(shape, property_name);
    let remember = |entry: &KeyedPropertyLookup| {
        if let Some((site_cache, site_cache_key)) = site_cache {
            remember_keyed_lookup(site_cache, site_cache_key, entry);
        }
    };
    if let Some((value, entry)) = keyed_cache_property_value(vm, base_object, property_key) {
        remember(&entry);
        if value.is_accessor() {
            return A::getter(vm, value, this_value);
        }
        return Ok(A::value(value));
    }

    let prototype_chain_validity = shape
        .prototype()
        .and_then(|prototype| prototype.shape().prototype_chain_validity());

    let shape_key = ShapeKey::of(shape);
    let mut cacheable_metadata = CacheableGetPropertyMetadata {
        // NB: The same keyed entry can serve different receivers. Neither the accessor's slot nor
        //     the private slot holding its cached result captures that dependency.
        allow_cached_accessors: false,
        // NB: Indexed properties live outside the shape, so a shape can't vouch for the absence of one.
        property_absence_is_cacheable: !property_key.is_number()
            && base_object.is_cacheable_for_absence_of(vm, property_key),
        ..Default::default()
    };
    let value = base_object.internal_get(
        vm,
        property_key,
        this_value,
        Some(&mut cacheable_metadata),
        PropertyLookupPhase::OwnProperty,
    )?;

    // A getter may have changed the object's shape or the property storage of a dictionary shape, which
    // leaves the metadata describing a lookup that no longer applies.
    if ShapeKey::of(base_object.shape()) != shape_key
        || cacheable_metadata.r#type == CacheableGetPropertyMetadataType::NotCacheable
    {
        return Ok(A::value(value));
    }

    let mut entry = KeyedPropertyLookup::for_shape(shape_key);
    match cacheable_metadata.r#type {
        CacheableGetPropertyMetadataType::GetOwnProperty => {
            entry.entry_type = PropertyLookupCacheEntryType::GetOwnProperty;
            entry.property_offset = cacheable_metadata
                .property_offset
                .expect("cacheable metadata has an offset");
        }
        CacheableGetPropertyMetadataType::GetPropertyInPrototypeChain => {
            entry.entry_type = PropertyLookupCacheEntryType::GetPropertyInPrototypeChain;
            entry.property_offset = cacheable_metadata
                .property_offset
                .expect("cacheable metadata has an offset");
            entry.prototype = cacheable_metadata.prototype;
            entry.prototype_chain_validity = prototype_chain_validity;
        }
        CacheableGetPropertyMetadataType::GetMissingProperty => {
            entry.entry_type = PropertyLookupCacheEntryType::GetMissingProperty;
            entry.prototype_chain_validity = prototype_chain_validity;
        }
        CacheableGetPropertyMetadataType::NotCacheable => unreachable!("an uncacheable lookup returned above"),
    }
    remember(&entry);
    keyed_property_lookup_cache.set_entry(entry_index, entry, property_name);
    Ok(A::value(value))
}

// Non-standard
pub fn get_own_property_without_side_effects(
    object: &Object,
    property_key: &PropertyKey,
    cache: &PropertyLookupCache,
) -> Value {
    let shape = object.shape();

    if let Some(cache_entry) = cache.first_entry()
        && (cache_entry.entry_type == PropertyLookupCacheEntryType::GetOwnProperty
            || cache_entry.entry_type == PropertyLookupCacheEntryType::GetMissingProperty)
        && cache_entry.shape == Some(ShapeKey::of(shape))
    {
        if cache_entry.entry_type == PropertyLookupCacheEntryType::GetMissingProperty {
            return Value::EMPTY;
        }
        return object.get_direct(cache_entry.property_offset);
    }

    let metadata = shape.lookup(property_key);
    let cache_type = if metadata.is_some() {
        PropertyLookupCacheEntryType::GetOwnProperty
    } else {
        PropertyLookupCacheEntryType::GetMissingProperty
    };
    cache.update(cache_type, |entry| {
        entry.shape = Some(ShapeKey::of(shape));
        if let Some(metadata) = metadata {
            entry.property_offset = metadata.offset;
        }
    });

    let Some(metadata) = metadata else {
        return Value::EMPTY;
    };
    object.get_direct(metadata.offset)
}

pub fn base_object_for_get_impl(vm: &Vm, base_value: Value) -> Option<Gc<Object>> {
    if base_value.is_object() {
        return Some(base_value.as_object());
    }

    // OPTIMIZATION: For various primitives we can avoid actually creating a new object for them.
    if base_value.is_nullish() {
        return None;
    }
    let realm = vm
        .current_realm()
        .expect("there is a current realm to find the prototype of a primitive in");
    if base_value.is_string() {
        return Some(realm.string_prototype(vm));
    }
    if base_value.is_number() {
        return Some(realm.number_prototype(vm));
    }
    if base_value.is_boolean() {
        return Some(realm.boolean_prototype(vm));
    }
    if base_value.is_bigint() {
        return Some(realm.bigint_prototype(vm));
    }
    if base_value.is_symbol() {
        return Some(realm.symbol_prototype(vm));
    }

    None
}

/// The object a property get on `base_value` looks the property up in. `property_name` is the property as the error
/// for a null or undefined base names it: a key, or the value a key has yet to be computed from.
pub fn base_object_for_get(
    vm: &Vm,
    base_value: Value,
    get_base_identifier: impl FnOnce() -> Option<Utf16FlyString>,
    property_name: &dyn Utf16Display,
) -> ThrowCompletionOr<Gc<Object>> {
    if let Some(base_object) = base_object_for_get_impl(vm, base_value) {
        return Ok(base_object);
    }

    // NOTE: At this point this is guaranteed to throw (null or undefined).
    throw_null_or_undefined_property_access(vm, base_value, get_base_identifier(), property_name)
}

pub fn get_by_id(
    vm: &Vm,
    mode: GetByIdMode,
    get_base_identifier: impl FnOnce() -> Option<Utf16FlyString>,
    property_name: &PropertyKey,
    base_value: Value,
    this_value: Value,
    cache: &PropertyLookupCache,
) -> ThrowCompletionOr<Value> {
    if mode == GetByIdMode::Length && base_value.is_string() {
        return Ok(Value::from_f64(
            base_value.as_string().length_in_utf16_code_units() as f64
        ));
    }

    if base_value.is_string() {
        // https://tc39.es/ecma262/#sec-stringgetownproperty
        // String exotic objects expose virtual own properties for canonical string indexes.
        let string_value = base_value.as_string().get(vm, property_name)?;
        if let Some(string_value) = string_value {
            return Ok(string_value);
        }
    }

    let base_obj = base_object_for_get(vm, base_value, get_base_identifier, property_name)?;

    // OPTIMIZATION: Fast path for the magical "length" property on Array objects.
    if mode == GetByIdMode::Length && base_obj.has_magical_length_property() {
        return Ok(Value::from_f64(f64::from(base_obj.indexed_array_like_size())));
    }

    get_with_property_lookup_cache(
        vm,
        base_obj,
        property_name,
        this_value,
        cache,
        0,
        mode != GetByIdMode::WithThis,
    )
}

/// The slot an entry of `cache` for the shape of `object` points to, which may hold an accessor, or undefined for a
/// missing property.
#[inline(always)]
pub fn cached_property_slot(object: Gc<Object>, cache: &PropertyLookupCache, cache_key: u64) -> Option<Value> {
    let shape = object.shape();
    for entry in cache.entry_slots_for_shape(shape, cache_key) {
        let prototype_chain_is_valid = || {
            entry
                .prototype_chain_validity
                .get()
                .is_some_and(|validity| validity.is_valid())
        };
        match entry.entry_type.get() {
            PropertyLookupCacheEntryType::GetMissingProperty => {
                if !object.is_cacheable_for_property_absence()
                    || (shape.prototype().is_some() && !prototype_chain_is_valid())
                {
                    continue;
                }
                return Some(Value::UNDEFINED);
            }
            entry_type @ (PropertyLookupCacheEntryType::GetOwnProperty
            | PropertyLookupCacheEntryType::GetPropertyInPrototypeChain) => {
                // NB: An entry of the prototype chain without a prototype is for the value an accessor of the chain
                //     keeps on the object.
                let holder = if entry_type == PropertyLookupCacheEntryType::GetOwnProperty {
                    object
                } else {
                    if !prototype_chain_is_valid() {
                        continue;
                    }
                    entry.prototype.get().unwrap_or(object)
                };
                let value = holder.get_direct(entry.property_offset.get());
                if is_shared_accessor(value) {
                    continue;
                }
                debug_assert!(
                    !value.is_accessor() || value.as_accessor().cached_value_key().is_none(),
                    "no cache entry leads to the getter of an accessor with a cached value key"
                );
                return Some(value);
            }
            _ => continue,
        }
    }
    None
}

/// Gets the property from `base_obj` through `cache`, filling the cache on a miss. `cache_key` is the key the cache's
/// entries are for (see PropertyLookupCacheEntry::key). `this_is_base` tells that every access that uses the cache has
/// its base as this value.
#[inline(always)]
pub fn get_with_property_lookup_cache(
    vm: &Vm,
    base_obj: Gc<Object>,
    property_name: &PropertyKey,
    this_value: Value,
    cache: &PropertyLookupCache,
    cache_key: u64,
    this_is_base: bool,
) -> ThrowCompletionOr<Value> {
    // A proxy always runs [[Get]] and never supplies metadata for the caller's cache, even when it
    // forwards to its target. Avoid probing that cache and collecting prototype information on each read.
    if base_obj.is_proxy_object() {
        return base_obj.internal_get(vm, property_name, this_value, None, PropertyLookupPhase::OwnProperty);
    }
    if let Some(value) = cached_property_slot(base_obj, cache, cache_key) {
        return get_cached_property_value(vm, value, this_value);
    }
    get_after_property_cache_miss(vm, base_obj, property_name, this_value, cache, cache_key, this_is_base)
}

/// Look up a property of a non-proxy object and fill the cache after a miss in cached_property_slot().
#[inline(always)]
pub(crate) fn get_after_property_cache_miss(
    vm: &Vm,
    base_obj: Gc<Object>,
    property_name: &PropertyKey,
    this_value: Value,
    cache: &PropertyLookupCache,
    cache_key: u64,
    this_is_base: bool,
) -> ThrowCompletionOr<Value> {
    get_after_property_cache_miss_as::<CallAccessors>(
        vm,
        base_obj,
        property_name,
        this_value,
        cache,
        cache_key,
        this_is_base,
    )
}

/// Like `get_after_property_cache_miss()`, with a getter that the VM's keyed property lookup cache finds handed over as
/// `A` says.
#[inline(always)]
pub(crate) fn get_after_property_cache_miss_as<A: AccessorCalls>(
    vm: &Vm,
    base_obj: Gc<Object>,
    property_name: &PropertyKey,
    this_value: Value,
    cache: &PropertyLookupCache,
    cache_key: u64,
    this_is_base: bool,
) -> ThrowCompletionOr<A::Get> {
    debug_assert!(!base_obj.is_proxy_object());
    if vm.is_static_property_lookup_cache(cache) && !base_obj.is_cacheable_across_realms() {
        return base_obj
            .internal_get(vm, property_name, this_value, None, PropertyLookupPhase::OwnProperty)
            .map(A::value);
    }
    // NB: A megamorphic named access sees more shapes than its hash tables hold, so it also looks in the VM's keyed
    //     property lookup cache, which has room for many more.
    //     Objects the keyed cache does not take keep using the access's own cache.
    if cache_key == 0 && cache.is_megamorphic() && property_name.is_string() && base_obj.is_cacheable_across_realms() {
        return get_by_value_with_keyed_cache_as::<A>(vm, base_obj, this_value, property_name, Some((cache, 0)));
    }
    let shape = base_obj.shape();
    let prototype_chain_validity = shape
        .prototype()
        .and_then(|prototype| prototype.shape().prototype_chain_validity());

    let shape_key = ShapeKey::of(shape);
    let mut cacheable_metadata = CacheableGetPropertyMetadata {
        // NB: Indexed properties live outside the shape, so a shape can't vouch for the absence of one.
        property_absence_is_cacheable: !property_name.is_number()
            && base_obj.is_cacheable_for_absence_of(vm, property_name),
        // NB: An entry for a value an accessor keeps on the receiver loads it from the object the access is on. The
        //     probes of keyed accesses take an entry of a prototype chain without a prototype for one of an own
        //     property, and would miss the check for the prototype chain.
        receiver_values_are_cacheable: cache_key == 0 && this_is_base && this_value == Value::from_object(base_obj),
        ..Default::default()
    };
    let value = base_obj.internal_get(
        vm,
        property_name,
        this_value,
        Some(&mut cacheable_metadata),
        PropertyLookupPhase::OwnProperty,
    )?;

    // If internal_get() caused object's shape change, we can no longer be sure
    // that collected metadata is valid, e.g. if getter in prototype chain added
    // property with the same name into the object itself. The same applies when
    // a getter changed the property storage of a dictionary shape.
    if ShapeKey::of(base_obj.shape()) == shape_key {
        match cacheable_metadata.r#type {
            CacheableGetPropertyMetadataType::GetOwnProperty => {
                cache.update(PropertyLookupCacheEntryType::GetOwnProperty, |entry| {
                    entry.key = cache_key;
                    entry.shape = Some(shape_key);
                    entry.property_offset = cacheable_metadata
                        .property_offset
                        .expect("cacheable metadata has an offset");
                    entry.base_is_object = this_is_base
                        && this_value.is_object()
                        && !base_obj.get_direct(entry.property_offset).is_accessor();
                });
            }
            CacheableGetPropertyMetadataType::GetPropertyInPrototypeChain => {
                cache.update(PropertyLookupCacheEntryType::GetPropertyInPrototypeChain, |entry| {
                    entry.key = cache_key;
                    entry.shape = Some(shape_key);
                    entry.property_offset = cacheable_metadata
                        .property_offset
                        .expect("cacheable metadata has an offset");
                    entry.prototype = cacheable_metadata.prototype;
                    entry.prototype_chain_validity = prototype_chain_validity;
                });
            }
            CacheableGetPropertyMetadataType::GetMissingProperty => {
                cache.update(PropertyLookupCacheEntryType::GetMissingProperty, |entry| {
                    entry.key = cache_key;
                    entry.shape = Some(shape_key);
                    entry.prototype_chain_validity = prototype_chain_validity;
                });
            }
            _ => {}
        }
    }

    Ok(A::value(value))
}

#[cold]
fn throw_null_or_undefined_property_access<T>(
    vm: &Vm,
    base_value: Value,
    base_identifier: Option<Utf16FlyString>,
    property_identifier: &dyn Utf16Display,
) -> ThrowCompletionOr<T> {
    assert!(base_value.is_nullish());

    if let Some(base_identifier) = base_identifier {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ToObjectNullOrUndefinedWithPropertyAndName,
            &[property_identifier, &base_value, &base_identifier],
        );
    }
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::ToObjectNullOrUndefinedWithProperty,
        &[property_identifier, &base_value],
    )
}

/// Throw the TypeError of a put to `base` if it is null or undefined. ToObject converts the base before the key is
/// converted to a property key, so `property_name` is the property as the error names it: a key, or the value a key
/// has yet to be computed from.
pub fn throw_if_nullish_put_base(
    vm: &Vm,
    base: Value,
    get_base_identifier: impl FnOnce() -> Option<Utf16FlyString>,
    property_name: &dyn Utf16Display,
    strict: Strict,
) -> ThrowCompletionOr<()> {
    if !base.is_nullish() {
        return Ok(());
    }
    // Better error message than to_object would give
    if strict == Strict::Yes {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ReferenceNullishSetProperty,
            &[property_name, &base],
        );
    }
    throw_null_or_undefined_property_access(vm, base, get_base_identifier(), property_name)
}

/// The result of attempting a cached property write.
pub(crate) enum CachedPut {
    Done,
    /// The property is an accessor, whose setter is yet to be called.
    Accessor(Gc<Accessor>),
    Miss,
}

/// Apply the shape transition of an addition entry whose shape and generation match. The caller
/// initializes the new slot immediately, before the object can be observed.
#[inline(always)]
pub(crate) fn prepare_cached_property_addition(
    object: Gc<Object>,
    entry: &PropertyLookupCacheEntry,
    property_key: Option<&PropertyKey>,
) -> bool {
    debug_assert_eq!(entry.entry_type.get(), PropertyLookupCacheEntryType::AddOwnProperty);
    if !property_addition_is_cacheable(&object, property_key) {
        return false;
    }
    // NB: A mutation of the prototype chain could have added a setter for the property.
    if entry
        .prototype_chain_validity
        .get()
        .is_some_and(|validity| !validity.is_valid())
    {
        return false;
    }
    let Some(new_shape) = entry.new_shape.get() else {
        return false;
    };
    if !lets_embedder_keep_object_for_added_property(&object) {
        return false;
    }
    object.unsafe_set_shape(new_shape);
    true
}

/// Puts `value` into `object` if an entry of `cache` says how. `property_key` is as in
/// `property_addition_is_cacheable()`.
#[inline(always)]
pub(crate) fn put_through_cache(
    object: Gc<Object>,
    value: Value,
    cache: &PropertyLookupCache,
    cache_key: u64,
    property_key: Option<&PropertyKey>,
) -> CachedPut {
    let shape = object.shape();
    for entry in cache.entry_slots_for_shape(shape, cache_key) {
        let property_offset = entry.property_offset.get();
        match entry.entry_type.get() {
            PropertyLookupCacheEntryType::ChangeOwnProperty => {
                let current = object.get_direct(property_offset);
                if current.is_accessor() {
                    if is_shared_accessor(current) {
                        continue;
                    }
                    return CachedPut::Accessor(current.as_accessor());
                }
                if !entry.writes_data_property.get() {
                    continue;
                }
                object.put_direct_from_cache(property_offset, value);
                return CachedPut::Done;
            }
            PropertyLookupCacheEntryType::AddOwnProperty => {
                if !prepare_cached_property_addition(object, entry, property_key) {
                    continue;
                }
                object.initialize_direct(property_offset, value);
                return CachedPut::Done;
            }
            PropertyLookupCacheEntryType::ChangePropertyInPrototypeChain => {
                let Some(prototype) = entry.prototype.get() else {
                    continue;
                };
                if !entry
                    .prototype_chain_validity
                    .get()
                    .is_some_and(|validity| validity.is_valid())
                {
                    continue;
                }
                let inherited = prototype.get_direct(property_offset);
                if !inherited.is_accessor() || is_shared_accessor(inherited) {
                    continue;
                }
                return CachedPut::Accessor(inherited.as_accessor());
            }
            _ => continue,
        }
    }
    CachedPut::Miss
}

/// Puts `value` into `object` without a cache, and returns what a cache can remember to make such a put.
pub(crate) fn put_on_cache_miss(
    vm: &Vm,
    base: Value,
    object: Gc<Object>,
    this_value: Value,
    value: Value,
    name: &PropertyKey,
    strict: Strict,
) -> ThrowCompletionOr<Option<PropertyLookupCacheEntryData>> {
    let shape = object.shape();
    let from_shape = ShapeKey::of(shape);
    let prototype_chain_validity = shape
        .prototype()
        .and_then(|prototype| prototype.shape().prototype_chain_validity());
    let mut metadata = CacheableSetPropertyMetadata::default();
    let result = object.internal_set(
        vm,
        name,
        value,
        this_value,
        (this_value.is_object() && this_value.as_object() == object).then_some(&mut metadata),
        PropertyLookupPhase::OwnProperty,
    )?;
    if !result.succeeded() {
        if strict == Strict::No {
            return Ok(None);
        }
        if base.is_object() {
            let error_type = match result {
                SetResult::RefusedByProxyTrap => ErrorType::ReferenceSetRefusedByProxyTrap,
                SetResult::RefusedForGetterOnlyProperty => ErrorType::ReferenceSetGetterOnlyProperty,
                SetResult::RefusedForNonExtensibleObject => ErrorType::ReferenceSetNonExtensibleObject,
                SetResult::RefusedForReadOnlyProperty => ErrorType::ReferenceSetReadOnlyProperty,
                SetResult::Refused | SetResult::Succeeded => ErrorType::ReferenceNullishSetProperty,
            };
            return vm.throw_completion(ErrorKind::TypeError, error_type, &[name, &this_value]);
        }
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ReferencePrimitiveSetProperty,
            &[name, &base.typeof_(vm), &base],
        );
    }

    let mut entry = PropertyLookupCacheEntryData {
        shape: Some(from_shape),
        ..Default::default()
    };
    match metadata.r#type {
        CacheableSetPropertyMetadataType::NotCacheable => return Ok(None),
        CacheableSetPropertyMetadataType::AddOwnProperty => {
            debug_assert_ne!(ShapeKey::of(object.shape()), from_shape);
            entry.entry_type = PropertyLookupCacheEntryType::AddOwnProperty;
            entry.new_shape = Some(object.shape());
            entry.prototype_chain_validity = metadata
                .prototype
                .and_then(|prototype| prototype.shape().prototype_chain_validity());
        }
        // NB: A setter may have added the property to the object itself, or changed the storage of a dictionary shape.
        _ if ShapeKey::of(object.shape()) != from_shape => return Ok(None),
        CacheableSetPropertyMetadataType::ChangeOwnProperty => {
            entry.entry_type = PropertyLookupCacheEntryType::ChangeOwnProperty;
            entry.writes_data_property = metadata.writes_data_property;
        }
        CacheableSetPropertyMetadataType::ChangePropertyInPrototypeChain => {
            entry.entry_type = PropertyLookupCacheEntryType::ChangePropertyInPrototypeChain;
            entry.prototype = Some(
                metadata
                    .prototype
                    .expect("a property in the prototype chain has a holder"),
            );
            entry.prototype_chain_validity = prototype_chain_validity;
        }
    }
    entry.property_offset = metadata.property_offset.expect("cacheable metadata has an offset");
    Ok(Some(entry))
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub fn put_by_property_key(
    vm: &Vm,
    base: Value,
    this_value: Value,
    value: Value,
    get_base_identifier: impl FnOnce() -> Option<Utf16FlyString>,
    name: &PropertyKey,
    kind: PutKind,
    strict: Strict,
    caches: Option<&PropertyLookupCache>,
    cache_key: u64,
) -> ThrowCompletionOr<()> {
    put_by_property_key_as::<CallAccessors>(
        vm,
        base,
        this_value,
        value,
        get_base_identifier,
        name,
        kind,
        strict,
        caches,
        cache_key,
    )
}

/// Like `put_by_property_key()`, with a setter that a cache finds handed over as `A` says.
#[allow(clippy::too_many_arguments)]
#[inline]
pub fn put_by_property_key_as<A: AccessorCalls>(
    vm: &Vm,
    base: Value,
    this_value: Value,
    value: Value,
    get_base_identifier: impl FnOnce() -> Option<Utf16FlyString>,
    name: &PropertyKey,
    kind: PutKind,
    strict: Strict,
    caches: Option<&PropertyLookupCache>,
    cache_key: u64,
) -> ThrowCompletionOr<A::Put> {
    // a. Let baseObj be ? ToObject(V.[[Base]]).
    throw_if_nullish_put_base(vm, base, get_base_identifier, name, strict)?;
    let object = base.to_object(vm)?;

    if kind == PutKind::Getter || kind == PutKind::Setter {
        // The generator should only pass us functions for getters and setters.
        assert!(value.is_function());
    }
    match kind {
        PutKind::Getter | PutKind::Setter => {
            let function = value.as_function();
            if let Some(ecmascript_function) = as_ecmascript_function_object(function)
                && ecmascript_function.name().is_empty()
            {
                let prefix = if kind == PutKind::Getter { "get" } else { "set" };
                ecmascript_function.set_inferred_name(vm, &ClassElementName::PropertyKey(name.clone()), Some(prefix));
            }
            let attributes = PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::ENUMERABLE);
            if kind == PutKind::Getter {
                object.define_direct_accessor(vm, name, Some(function), None, attributes);
            } else {
                object.define_direct_accessor(vm, name, None, Some(function), attributes);
            }
        }
        PutKind::Normal => {
            // NB: The caches below only hold puts whose receiver is the object the lookup starts from, which the this
            //     value of a super property reference need not be.
            let caches = caches.filter(|_| this_value.is_object() && this_value.as_object() == object);
            if let Some(caches) = caches {
                match put_through_cache(object, value, caches, cache_key, Some(name)) {
                    CachedPut::Done => return Ok(A::done()),
                    CachedPut::Accessor(accessor) => {
                        if let Some(setter) = accessor.setter(vm) {
                            return A::setter(vm, setter, this_value, value);
                        }
                    }
                    CachedPut::Miss => {}
                }
            }

            let caches = caches
                .filter(|cache| !vm.is_static_property_lookup_cache(cache) || object.is_cacheable_across_realms());
            let entry = put_on_cache_miss(vm, base, object, this_value, value, name, strict)?;
            if let (Some(cache), Some(mut entry)) = (caches, entry) {
                entry.key = cache_key;
                cache.update(entry.entry_type, |slot| *slot = entry);
            }
        }
        PutKind::Own => {
            if let Some(caches) = caches
                && let CachedPut::Done = put_through_cache(object, value, caches, cache_key, Some(name))
            {
                return Ok(A::done());
            }

            let from_shape = object.shape();
            object.define_direct_property(
                vm,
                name,
                value,
                PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::WRITABLE | Attribute::CONFIGURABLE),
            );

            if let Some(caches) = caches
                && !object.shape().is_dictionary()
                && !object.has_global_object_flag()
                && let Some(property) = object.shape().lookup(name)
            {
                // NB: A property that kept the shape had the same attributes before. It was writable, so no object of
                //     the shape has an accessor in its place.
                let entry_type = if from_shape == object.shape() {
                    // NB: Nothing may rely on the value of a slot once a cache may write to it.
                    from_shape.note_slot_written_by_caches(vm, property.offset);
                    PropertyLookupCacheEntryType::ChangeOwnProperty
                } else {
                    PropertyLookupCacheEntryType::AddOwnProperty
                };
                caches.update(entry_type, |cache| {
                    cache.key = cache_key;
                    cache.shape = Some(ShapeKey::of(from_shape));
                    cache.property_offset = property.offset;
                    if entry_type == PropertyLookupCacheEntryType::AddOwnProperty {
                        cache.new_shape = Some(object.shape());
                    } else {
                        cache.writes_data_property = true;
                    }
                });
            }
        }
        PutKind::Prototype => {
            if value.is_object() || value.is_null() {
                object
                    .internal_set_prototype_of(vm, value.is_object().then(|| value.as_object()))
                    .must();
            }
        }
    }

    Ok(A::done())
}
