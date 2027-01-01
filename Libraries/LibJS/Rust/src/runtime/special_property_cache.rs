/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The special property cache of a shape: what Get of the properties that conversions of objects to primitives and
//! JSON.stringify look up gives on the objects of the shape, for as long as that holds.
//!
//! The cache only knows what Get gives without running code: that no object on the prototype chain has the property,
//! or that a prototype has it as a data property with a value. For an own @@toStringTag it can also know where to
//! read the value, which may differ between objects. It relies on watchpoint sets for the inherited properties. The
//! shape of the prototype of the objects has one that fires when that prototype or one above it changes its
//! properties or its prototype (see `Shape::prototype_chain_validity`), and the prototype that has the property has
//! one that fires when the value of the property changes (see `Shape::watch_slot_for_replacements()`). The cache
//! forgets everything it knows when one of them fires, and learns it again from the next Get.

use core::cell::Cell;

use ak::{SmallGeneration, SmallGenerationAdvance, SmallGenerationCounter};
use libgc_api::Trace;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{Class, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::object_prototype::ObjectPrototype;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::string_object::StringObject;
use crate::runtime::string_prototype::StringPrototype;
use crate::runtime::value::PreferredType;
use crate::runtime::watchpoint_set::WatchpointSet;

/// The most prototypes the cache looks through for a property.
const MAX_PROTOTYPE_CHAIN_LENGTH: usize = 8;

/// The properties the cache knows Get of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum SpecialPropertyKey {
    ToPrimitive,
    ToString,
    ValueOf,
    ToStringTag,
    ToJson,
    Then,
    Constructor,
    Join,
}

const SPECIAL_PROPERTY_KEY_COUNT: usize = 8;

/// No own @@toStringTag is known. A shape has at most u32::MAX properties.
const NO_TAG_SLOT: u32 = u32::MAX;

impl SpecialPropertyKey {
    fn property_key(self, vm: &Vm) -> PropertyKey {
        match self {
            Self::ToPrimitive => PropertyKey::from(vm.well_known_symbols().to_primitive),
            Self::ToString => NAMES.toString.clone(),
            Self::ValueOf => NAMES.valueOf.clone(),
            Self::ToStringTag => PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Self::ToJson => NAMES.toJSON.clone(),
            Self::Then => NAMES.then.clone(),
            Self::Constructor => NAMES.constructor.clone(),
            Self::Join => NAMES.join.clone(),
        }
    }

    fn static_property_lookup_cache_site(self) -> StaticPropertyLookupCacheSite {
        match self {
            Self::ToPrimitive => StaticPropertyLookupCacheSite::ValueToPrimitive,
            Self::ToString => StaticPropertyLookupCacheSite::ObjectOrdinaryToPrimitiveToString,
            Self::ValueOf => StaticPropertyLookupCacheSite::ObjectOrdinaryToPrimitiveValueOf,
            Self::ToStringTag => StaticPropertyLookupCacheSite::ObjectPrototypeToStringToStringTag,
            Self::ToJson => StaticPropertyLookupCacheSite::JSONSerializeToJSON,
            Self::Then => StaticPropertyLookupCacheSite::PromiseResolveFunctionThen,
            Self::Constructor => StaticPropertyLookupCacheSite::PromiseResolveConstructor,
            Self::Join => StaticPropertyLookupCacheSite::ArrayPrototypeToStringJoin,
        }
    }
}

/// Whether ToPrimitive of the objects with one kind of preferred type gives what %Object.prototype.toString% gives for
/// them without running code, as far as the cache knows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DefaultConversion {
    Unknown,
    Yes,
    No,
}

#[repr(C)]
#[derive(Trace)]
pub struct SpecialPropertyCache {
    header: CellHeader,
    own_tag_slot: Cell<u32>,
    /// The class of the objects the cache knows of, since objects of different classes can have the same shape.
    #[gc(untraced)]
    class: Cell<Option<&'static Class>>,
    /// Whether objects of more than one class had the shape, which the cache gives up on.
    gave_up: Cell<bool>,
    /// Whether Get of "toString" gives %Object.prototype.toString%.
    has_default_to_string: Cell<bool>,
    /// Moves on whenever the cache forgets what it knew.
    #[gc(untraced)]
    generation: SmallGenerationCounter,
    /// The validity of the shape of the prototype of the objects that the cache watches in this generation, which it
    /// only watches once.
    watched_prototype_chain_validity: RecordedCell<Option<Gc<WatchpointSet>>>,
    /// What Get of each key gives, or empty while that is not known.
    values: [RecordedCell<Value>; SPECIAL_PROPERTY_KEY_COUNT],
    /// What %Object.prototype.toString% gives for the objects, while that is known.
    object_to_string: RecordedCell<Value>,
    /// Whether ToPrimitive gives object_to_string with the preferred type string, and with the others.
    #[gc(untraced)]
    default_conversions: [Cell<DefaultConversion>; 2],
}

define_cell!(SpecialPropertyCache, Other);

impl SpecialPropertyCache {
    fn create(vm: &Vm) -> Gc<SpecialPropertyCache> {
        vm.heap().allocate(|_| SpecialPropertyCache {
            header: CellHeader::for_class(Self::CLASS),
            own_tag_slot: Cell::new(NO_TAG_SLOT),
            class: Cell::new(None),
            gave_up: Cell::new(false),
            has_default_to_string: Cell::new(false),
            generation: SmallGenerationCounter::new(),
            watched_prototype_chain_validity: RecordedCell::new(None),
            values: core::array::from_fn(|_| RecordedCell::new(Value::EMPTY)),
            object_to_string: RecordedCell::new(Value::EMPTY),
            default_conversions: core::array::from_fn(|_| Cell::new(DefaultConversion::Unknown)),
        })
    }

    pub(crate) fn generation(&self) -> SmallGeneration {
        self.generation.current()
    }

    /// Forgets what the cache knows, if it still knows what it knew in its generation `generation`.
    pub(crate) fn forget(&self, generation: SmallGeneration) {
        if generation != self.generation.current() {
            return;
        }
        if self.generation.advance() == SmallGenerationAdvance::StartedOver {
            // NB: The sets that the cache watched in its earlier generations can still name those.
            self.gave_up.set(true);
        }
        self.class.set(None);
        self.own_tag_slot.set(NO_TAG_SLOT);
        self.watched_prototype_chain_validity.set(None);
        for value in &self.values {
            value.set(Value::EMPTY);
        }
        self.object_to_string.set(Value::EMPTY);
        self.has_default_to_string.set(false);
        for default_conversion in &self.default_conversions {
            default_conversion.set(DefaultConversion::Unknown);
        }
    }

    /// The string as a Value so a JIT lookup can return it directly. The empty value means the caller needs
    /// the builtin. Keep the extra work of looking up an own tag out of the usual path.
    #[inline]
    fn string_value(&self, vm: &Vm, object: &Object) -> Value {
        let result = self.object_to_string.get();
        if !result.is_empty() || self.own_tag_slot.get() == NO_TAG_SLOT {
            return result;
        }
        Self::string_for_own_tag(vm, object, self.own_tag_slot.get())
    }

    #[inline(never)]
    fn string_for_own_tag(vm: &Vm, object: &Object, offset: u32) -> Value {
        // NB: The shape fixes the slot, but neither the kind of property nor the value.
        let tag = object.get_direct(offset);
        if tag.is_string() {
            return vm.remembered_object_string(tag);
        }
        // Step 16 uses the builtin tag for a non-string value. Ordinary objects have the builtin tag "Object"
        // unless they have a [[ParameterMap]]. Leave accessors and other classes to the builtin.
        if !tag.is_accessor() && core::ptr::eq(object.class(), Object::CLASS) && !object.has_parameter_map() {
            return Value::from_string(vm.cached_strings().object_Object);
        }
        Value::EMPTY
    }

    /// Whether ToPrimitive of the objects gives object_to_string, if that is known yet.
    fn default_conversion(&self, vm: &Vm, preferred_type: PreferredType) -> DefaultConversion {
        let index = usize::from(preferred_type != PreferredType::String);
        let known = self.default_conversions[index].get();
        if known != DefaultConversion::Unknown {
            return known;
        }

        // NB: ToPrimitive calls neither @@toPrimitive if it is undefined or null, nor valueOf if the preferred type is
        //     string. It skips %Object.prototype.valueOf%, which gives the object, and %Object.prototype.toString%
        //     gives object_to_string.
        let value = |key: SpecialPropertyKey| self.values[key as usize].get();
        let to_primitive = value(SpecialPropertyKey::ToPrimitive);
        let to_string = value(SpecialPropertyKey::ToString);
        let value_of = value(SpecialPropertyKey::ValueOf);
        let checks_value_of = preferred_type != PreferredType::String;
        let definitely_not = (!to_primitive.is_empty() && !to_primitive.is_nullish())
            || (!to_string.is_empty() && !self.has_default_to_string.get())
            || (checks_value_of
                && !value_of.is_empty()
                && !(value_of.is_function() && ObjectPrototype::is_value_of_function(vm, value_of.as_function())));
        let known = if definitely_not {
            DefaultConversion::No
        } else if to_primitive.is_empty()
            || to_string.is_empty()
            || (checks_value_of && value_of.is_empty())
            || self.object_to_string.get().is_empty()
        {
            return DefaultConversion::Unknown;
        } else {
            DefaultConversion::Yes
        };
        self.default_conversions[index].set(known);
        known
    }
}

/// The cache of the shape of `object`, if it knows of objects like it.
#[inline]
fn cache_of(object: &Object) -> Option<Gc<SpecialPropertyCache>> {
    let cache = object.shape().special_property_cache()?;
    let class = cache.class.get()?;
    // NB: Objects with unimplemented properties cannot use what the cache knows of others of their class.
    (core::ptr::eq(class, object.class()) && !object.has_unimplemented_properties()).then_some(cache)
}

/// Tells for other objects whether what the cache knows of `object` also holds for them, because they have the same
/// shape and class.
#[inline]
pub fn knows_the_same_as_of(object: &Object) -> impl Fn(&Object) -> bool {
    // OPTIMIZATION: Callers compare many objects with one, so only read it once.
    let shape = object.shape();
    let class = object.class();
    let has_unimplemented_properties = object.has_unimplemented_properties();
    move |other| {
        other.shape() == shape
            && core::ptr::eq(other.class(), class)
            && other.has_unimplemented_properties() == has_unimplemented_properties
    }
}

/// OPTIMIZATION: ToPrimitive(object, preferred_type) when it gives what %Object.prototype.toString% gives for the
///               object without running code.
#[inline]
pub fn to_primitive_without_running_code(
    vm: &Vm,
    object: &Object,
    preferred_type: PreferredType,
) -> Option<Gc<PrimitiveString>> {
    let cache = cache_of(object)?;
    if cache.default_conversion(vm, preferred_type) != DefaultConversion::Yes {
        return None;
    }
    Some(cache.object_to_string.get().as_string())
}

/// What %Object.prototype.toString% would give for a new primitive wrapper, without making it. No wrapper
/// has its own @@toStringTag, so the common result of the shape applies. Check the class just as cache_of does.
#[inline]
pub(crate) fn wrapper_to_string(shape: &Shape, class: &'static Class) -> Value {
    if let Some(cache) = shape.special_property_cache()
        && cache.class.get().is_some_and(|known| core::ptr::eq(known, class))
    {
        return cache.object_to_string.get();
    }
    Value::EMPTY
}

/// What %Object.prototype.toString% gives for `object`, if the string is already made.
#[inline]
pub fn object_to_string(vm: &Vm, object: &Object) -> Value {
    cache_of(object).map_or(Value::EMPTY, |cache| cache.string_value(vm, object))
}

/// If the tag changes frequently, the builtin may need to make a new string for a known slot.
pub(crate) fn own_string_tag(object: &Object) -> Option<Gc<PrimitiveString>> {
    let slot = cache_of(object)?.own_tag_slot.get();
    if slot == NO_TAG_SLOT {
        return None;
    }
    let tag = object.get_direct(slot);
    tag.is_string().then(|| tag.as_string())
}

/// Object.prototype.toLocaleString invokes the object's "toString". Only
/// reuse the cached result while the lookup still gives the builtin.
#[inline]
pub(crate) fn object_to_locale_string(vm: &Vm, object: &Object) -> Value {
    let Some(cache) = cache_of(object) else {
        return Value::EMPTY;
    };
    if !cache.has_default_to_string.get() {
        return Value::EMPTY;
    }
    cache.string_value(vm, object)
}

/// Notes that %Object.prototype.toString% gave `string` for `object`, with `to_string_tag` from Get of @@toStringTag.
pub fn note_object_to_string(object: &Object, to_string_tag: Value, string: Gc<PrimitiveString>) {
    // NB: The string only depends on the class and the shape of the object, and on what Get of @@toStringTag gives,
    //     which the cache must know to be what the string was made from. A getter may have changed it since.
    if let Some(cache) = cache_of(object)
        && known(object, SpecialPropertyKey::ToStringTag) == Some(to_string_tag)
    {
        cache.object_to_string.set(Value::from_string(string));
    }
}

/// What Get(object, key) gives, if the cache knows.
#[inline]
pub fn known(object: &Object, key: SpecialPropertyKey) -> Option<Value> {
    let value = cache_of(object)?.values[key as usize].get();
    (!value.is_empty()).then_some(value)
}

/// Whether the cache knows that Get(object, key) gives a function that runs `native_function`.
pub fn is_known_to_run(
    vm: &Vm,
    object: &Object,
    key: SpecialPropertyKey,
    native_function: RawNativeFunctionPointer,
) -> bool {
    known(object, key).is_some_and(|value| {
        value.is_function() && is_raw_native_function_running(vm, value.as_function(), native_function)
    })
}

/// Get(object, key), from the cache if it knows what that gives.
pub fn get(vm: &Vm, object: &Object, key: SpecialPropertyKey) -> ThrowCompletionOr<Value> {
    if let Some(value) = known(object, key) {
        return Ok(value);
    }
    let property_key = key.property_key(vm);
    let value = object.get_with_cache(
        vm,
        &property_key,
        vm.static_property_lookup_cache(key.static_property_lookup_cache_site()),
    )?;
    learn(vm, object, key, &property_key, value);
    Ok(value)
}

fn can_cache_lookup(object: &Object, key: SpecialPropertyKey) -> bool {
    // NB: String exotic objects provide indexed characters, but handle symbols ordinarily.
    object.has_ordinary_named_property_lookup()
        || (key == SpecialPropertyKey::ToStringTag
            && !object.has_unimplemented_properties()
            && (core::ptr::eq(object.class(), StringObject::CLASS)
                || core::ptr::eq(object.class(), StringPrototype::CLASS)))
}

/// Has the cache of the shape of `object` know that Get(object, key) gives `value`, if that holds without running code
/// for as long as the watchpoint sets it relies on do not fire.
pub(crate) fn learn(vm: &Vm, object: &Object, key: SpecialPropertyKey, property_key: &PropertyKey, value: Value) {
    // NB: The objects of a dictionary shape or of a prototype shape change it in place.
    let shape = object.shape();
    if shape.is_dictionary() || shape.is_prototype_shape() || !can_cache_lookup(object, key) {
        return;
    }

    // NB: The cache gives up on a shape that objects of more than one class have.
    if let Some(cache) = shape.special_property_cache() {
        if cache.gave_up.get() {
            return;
        }
        if cache
            .class
            .get()
            .is_some_and(|class| !core::ptr::eq(class, object.class()))
        {
            cache.forget(cache.generation());
            cache.gave_up.set(true);
            return;
        }
    }

    let get_or_create_cache = || {
        let cache = match shape.special_property_cache() {
            Some(cache) => cache,
            None => {
                let cache = SpecialPropertyCache::create(vm);
                shape.set_special_property_cache(cache);
                cache
            }
        };
        if cache.class.get().is_none() {
            cache.class.set(Some(object.class()));
        }

        cache
    };

    // NB: An own property is not cached, since other objects with the same shape may have another value in it.
    //     For @@toStringTag, remember the offset alone. Leave values[ToStringTag] and object_to_string empty, as
    //     users of those fields rely on the same value applying to every object of this shape and class.
    if let Some(metadata) = shape.lookup(property_key) {
        if key == SpecialPropertyKey::ToStringTag && !object.get_direct(metadata.offset).is_accessor() {
            get_or_create_cache().own_tag_slot.set(metadata.offset);
        }
        return;
    }

    let mut holder = None;
    let first_prototype = shape.prototype();
    let object_prototype = vm.current_realm().map(|realm| realm.object_prototype());
    let mut current = first_prototype;
    let mut chain_length = 0;
    while let Some(prototype) = current {
        chain_length += 1;
        // NB: %Object.prototype% only has an exotic [[SetPrototypeOf]].
        let is_ordinary = Some(prototype) == object_prototype || can_cache_lookup(&prototype, key);
        if chain_length > MAX_PROTOTYPE_CHAIN_LENGTH || !is_ordinary || prototype.has_unimplemented_properties() {
            return;
        }
        if let Some(metadata) = prototype.shape().lookup(property_key) {
            // NB: The value must be the one Get just gave, which also leaves out accessors and intrinsics that have
            //     not computed their value yet.
            let slot_value = prototype.get_direct(metadata.offset);
            if slot_value.is_accessor() || slot_value != value {
                return;
            }
            holder = Some((prototype, metadata.offset));
            break;
        }
        current = prototype.shape().prototype();
    }
    if holder.is_none() && !value.is_undefined() {
        return;
    }

    let prototype_chain_validity = match first_prototype {
        Some(first_prototype) => {
            let Some(validity) = first_prototype.shape().prototype_chain_validity() else {
                return;
            };
            if !validity.is_valid() {
                return;
            }
            Some(validity)
        }
        None => None,
    };

    let cache = get_or_create_cache();
    let generation = cache.generation();
    if let Some((holder, offset)) = holder {
        let Some(replacement_watchpoint_set) = holder.shape().watch_slot_for_replacements(vm, offset) else {
            return;
        };
        replacement_watchpoint_set.add_watcher(vm, cache, generation);
    }
    if let Some(prototype_chain_validity) = prototype_chain_validity
        && cache.watched_prototype_chain_validity.get() != Some(prototype_chain_validity)
    {
        prototype_chain_validity.add_watcher(vm, cache, generation);
        cache
            .watched_prototype_chain_validity
            .set(Some(prototype_chain_validity));
    }
    cache.values[key as usize].set(value);
    if key == SpecialPropertyKey::ToString {
        cache
            .has_default_to_string
            .set(value.is_function() && ObjectPrototype::is_to_string_function(vm, value.as_function()));
    }
}
