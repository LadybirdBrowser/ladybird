/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The properties that a built-in object has in every realm, as constants of the executable.
//!
//! A StaticPropertyTable has the keys, the attributes and what the values are made from, with an index to find a
//! property by its key. A shape of an object that has the properties of a table refers to the table instead of keeping
//! descriptors of its own (see DescriptorArray), so all that a realm pays for the properties are the slots of the
//! object. An unused property holds a placeholder there, which is the same cell in
//! every realm of the VM, until the first lookup makes its value (see Object::storage_get()).
//!
//! The constants of a table hold no pointers, so loading the executable changes nothing in them and all the processes
//! that run it share their memory. What the values are made from, which has the addresses of functions and strings, comes
//! from a function of the table instead (see StaticPropertyTable::value), whose code has the addresses relative to itself.
//!
//! Script can change such an object like any other. Changing the value of a property only writes its slot, and the
//! descriptors of new properties come after those of the table. Only changing the attributes of a property of the table
//! or deleting one copies the table to the descriptors of the shape. The shape still remembers the table then, as the
//! slots that hold a placeholder keep needing it.

use core::num::NonZeroUsize;
use core::ops::ControlFlow;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use ak::utf16_constant_fly_string_raw;
use libjs_abi::Builtin;

use crate::interpreter::vm::Vm;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::accessor::NativeAccessorFunctions;
use crate::runtime::descriptor_array::PropertyMetadata;
use crate::runtime::object::NativeIntrinsicAccessor;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::symbol::WellKnownSymbol;

/// The key of a static property: the word of the PropertyKey of a constant string, or the number of a well-known
/// symbol, whose cell each VM has its own of, with the tag of a symbol.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StaticPropertyKey(NonZeroUsize);

impl StaticPropertyKey {
    /// The key that `name` names: that of a well-known symbol if it starts with "@@", like "@@iterator", and of the
    /// string otherwise.
    const fn new(name: &str) -> Self {
        let bytes = name.as_bytes();
        if bytes.len() > 2 && bytes[0] == b'@' && bytes[1] == b'@' {
            return Self::symbol(WellKnownSymbol::from_name(name));
        }
        Self::string(name)
    }

    /// The key of a string that is a static string or fits a short string. The string must not be an array index.
    const fn string(string: &str) -> Self {
        assert!(!string.is_empty() && !string.as_bytes()[0].is_ascii_digit());
        match utf16_constant_fly_string_raw(string) {
            Some(raw) => Self(NonZeroUsize::new(raw).expect("a raw AK string is never zero")),
            None => panic!("the string is not a static string, and does not fit a short string"),
        }
    }

    const fn symbol(symbol: WellKnownSymbol) -> Self {
        // NB: No symbol has an address this low.
        let word = (symbol as usize + 1) << 2 | PropertyKey::SYMBOL_FLAG;
        Self(NonZeroUsize::new(word).expect("the tag is not zero"))
    }

    const fn is_symbol(self) -> bool {
        self.0.get() & 3 == PropertyKey::SYMBOL_FLAG
    }

    /// The static key of a property key, if it can be the key of a static property.
    #[inline]
    fn of(property_key: &PropertyKey) -> Option<Self> {
        if property_key.is_string() {
            return NonZeroUsize::new(property_key.raw_bits()).map(Self);
        }
        if property_key.is_symbol() {
            return property_key.as_symbol().well_known_symbol().map(Self::symbol);
        }
        None
    }

    pub fn property_key(self, vm: &Vm) -> PropertyKey {
        if self.is_symbol() {
            let symbol = WellKnownSymbol::ALL[(self.0.get() >> 2) - 1];
            return PropertyKey::from(vm.well_known_symbols().get(symbol));
        }
        // SAFETY: The word is that of the key of a constant string, which owns no reference.
        unsafe { core::mem::transmute::<NonZeroUsize, PropertyKey>(self.0) }
    }
}

/// What the slot of a static property gets.
#[derive(Clone, Copy)]
pub enum StaticPropertyValue {
    /// Whoever gives the object its properties writes the slot right after that, with a value of the realm.
    Filled,
    Undefined,
    Number(f64),
    /// An ASCII string, which the first lookup makes.
    String(&'static str),
    /// A native method, which the first lookup makes.
    Method {
        function: RawNativeFunctionPointer,
        length: i32,
        builtin: Option<Builtin>,
    },
    /// A method declared under its own name in a builtin JavaScript file.
    JavaScriptMethod {
        source: &'static str,
        length: i32,
    },
    /// A native accessor. The first lookup makes the accessor, and the first use of a function of it that function.
    Accessor(NativeAccessorFunctions),
    /// A value that the function makes for the realm at the first lookup. It must not depend on anything that script
    /// can change, as script may have run before.
    Intrinsic(NativeIntrinsicAccessor),
    /// The same value as that of the earlier property with the name, which is no alias itself. The first lookup of any of
    /// them makes the value for all of them that nothing has changed.
    Alias(&'static str),
}

/// Under which condition a realm has a static property, by a number whose meaning is up to who asks for a variant of
/// the table (see StaticPropertyTable::variant()).
pub type StaticPropertyCondition = u16;

/// The condition of the properties that every realm has.
pub const ALWAYS: StaticPropertyCondition = 0;

/// A set of conditions. A table can use those below 256.
type ConditionSet = [u64; 4];

const fn condition_bit(condition: StaticPropertyCondition) -> (usize, u64) {
    (condition as usize / 64, 1 << (condition % 64))
}

/// How a property is written down. The executable has a StaticPropertyRecord of it and the code that gives its value.
// NB: That code runs what makes the StaticProperty, which the optimizer reduces to the value. Anything that takes work,
//     like finding the key of the name, belongs in record(), which only runs at compile time.
#[derive(Clone, Copy)]
pub struct StaticProperty {
    name: &'static str,
    pub value: StaticPropertyValue,
    attributes: PropertyAttributes,
    condition: StaticPropertyCondition,
}

impl StaticProperty {
    /// A name that starts with "@@" is that of a well-known symbol, like "@@iterator".
    #[inline(always)]
    pub const fn new(name: &'static str, value: StaticPropertyValue, attributes: PropertyAttributes) -> Self {
        Self {
            name,
            value,
            attributes,
            condition: ALWAYS,
        }
    }

    /// The property, for the realms that the condition holds for.
    #[must_use]
    #[inline(always)]
    pub const fn when(mut self, condition: StaticPropertyCondition) -> Self {
        self.condition = condition;
        self
    }

    /// The record of the property, which has the given number in its table.
    const fn record(&self, number: usize) -> StaticPropertyRecord {
        assert!(number < u16::MAX as usize);
        assert!((self.condition as usize) < size_of::<ConditionSet>() * 8);
        let (kind, number_bits) = match self.value {
            StaticPropertyValue::Filled | StaticPropertyValue::Undefined => (StaticPropertyKind::Undefined, 0),
            StaticPropertyValue::Number(value) => (StaticPropertyKind::Number, value.to_bits()),
            StaticPropertyValue::Alias(_) => (StaticPropertyKind::Alias, 0),
            _ => (StaticPropertyKind::Made, 0),
        };
        match self.value {
            StaticPropertyValue::String(string) => assert!(string.is_ascii()),
            // An accessor property has no [[Writable]] attribute (see attributes_for()).
            StaticPropertyValue::Accessor(_) => assert!(!self.attributes.is_writable()),
            _ => {}
        }
        StaticPropertyRecord {
            key: StaticPropertyKey::new(self.name),
            number_bits,
            value_number: number as u16,
            condition: self.condition,
            attributes: self.attributes,
            kind,
        }
    }

    #[must_use]
    #[inline(always)]
    pub const fn with_attributes(mut self, attributes: u8) -> Self {
        self.attributes = PropertyAttributes::new(attributes);
        self
    }

    /// The method, as one that `builtin` names for the JIT.
    #[must_use]
    #[inline(always)]
    pub const fn with_builtin(mut self, builtin: Builtin) -> Self {
        match self.value {
            StaticPropertyValue::Method { function, length, .. } => {
                self.value = StaticPropertyValue::Method {
                    function,
                    length,
                    builtin: Some(builtin),
                };
            }
            _ => panic!("only a method can be a builtin of the JIT"),
        }
        self
    }
}

const WRITABLE_CONFIGURABLE: PropertyAttributes =
    PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
const CONFIGURABLE: PropertyAttributes = PropertyAttributes::new(Attribute::CONFIGURABLE);

// The properties of built-in objects, with the attributes that ECMAScript Standard Built-in Objects gives them unless
// it says otherwise, https://tc39.es/ecma262/#sec-ecmascript-standard-built-in-objects. A name that starts with "@@" is
// that of a well-known symbol.

/// A method, which is writable and configurable.
#[inline(always)]
pub const fn method(name: &'static str, function: RawNativeFunctionPointer, length: i32) -> StaticProperty {
    let value = StaticPropertyValue::Method {
        function,
        length,
        builtin: None,
    };
    StaticProperty::new(name, value, WRITABLE_CONFIGURABLE)
}

/// A writable, configurable method declared as `name` in the builtin file `source`.
#[inline(always)]
pub const fn javascript_method(name: &'static str, source: &'static str, length: i32) -> StaticProperty {
    let value = StaticPropertyValue::JavaScriptMethod { source, length };
    StaticProperty::new(name, value, WRITABLE_CONFIGURABLE)
}

/// An accessor, which is configurable. A part without a function is undefined.
#[inline(always)]
pub const fn accessor(
    name: &'static str,
    getter: RawNativeFunctionPointer,
    setter: RawNativeFunctionPointer,
) -> StaticProperty {
    let functions = NativeAccessorFunctions::Raw { getter, setter };
    StaticProperty::new(name, StaticPropertyValue::Accessor(functions), CONFIGURABLE)
}

/// An accessor without a setter.
#[inline(always)]
pub const fn getter(name: &'static str, getter: RawNativeFunctionPointer) -> StaticProperty {
    accessor(name, getter, None)
}

/// A writable and configurable property with a value that `make` makes, see StaticPropertyValue::Intrinsic.
#[inline(always)]
pub const fn intrinsic(name: &'static str, make: NativeIntrinsicAccessor) -> StaticProperty {
    StaticProperty::new(name, StaticPropertyValue::Intrinsic(make), WRITABLE_CONFIGURABLE)
}

/// A writable and configurable property with the value of the property `target`, see StaticPropertyValue::Alias.
#[inline(always)]
pub const fn alias(name: &'static str, target: &'static str) -> StaticProperty {
    StaticProperty::new(name, StaticPropertyValue::Alias(target), WRITABLE_CONFIGURABLE)
}

/// A writable and configurable property whose value the caller of define_static_properties() writes.
#[inline(always)]
pub const fn filled(name: &'static str) -> StaticProperty {
    StaticProperty::new(name, StaticPropertyValue::Filled, WRITABLE_CONFIGURABLE)
}

/// A number that nothing can change.
#[inline(always)]
pub const fn number(name: &'static str, value: f64) -> StaticProperty {
    StaticProperty::new(name, StaticPropertyValue::Number(value), PropertyAttributes::new(0))
}

/// A string, which is configurable.
#[inline(always)]
pub const fn string(name: &'static str, value: &'static str) -> StaticProperty {
    StaticProperty::new(name, StaticPropertyValue::String(value), CONFIGURABLE)
}

/// The "length" of a constructor.
#[inline(always)]
pub const fn length(value: i32) -> StaticProperty {
    number("length", value as f64).with_attributes(Attribute::CONFIGURABLE)
}

/// The "prototype" of a constructor.
#[inline(always)]
pub const fn prototype(make: NativeIntrinsicAccessor) -> StaticProperty {
    intrinsic("prototype", make).with_attributes(0)
}

/// For a number that a table has no property of. That the functions of all the tables share this keeps the place of a
/// panic for each of them out of the executable.
#[cold]
#[inline(never)]
pub fn no_such_property() -> ! {
    unreachable!("a static property table has no property of the number")
}

/// What the slot of a property holds before the first lookup.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum StaticPropertyKind {
    Undefined,
    Number,
    /// The placeholder of a value to make.
    Made,
    /// The placeholder of a value to make for an earlier property.
    Alias,
}

/// A property as the executable has it. It holds no pointer, see the documentation of the module.
#[derive(Clone, Copy)]
pub struct StaticPropertyRecord {
    key: StaticPropertyKey,
    number_bits: u64,
    /// The number that the function of the table gives the value by: that of the property, or of the one that it is an
    /// alias of. In a variant of a table that is still the number in the whole table.
    value_number: u16,
    condition: StaticPropertyCondition,
    attributes: PropertyAttributes,
    kind: StaticPropertyKind,
}

const _: () = assert!(size_of::<StaticPropertyRecord>() == 24);

impl StaticPropertyRecord {
    pub fn key(&self) -> StaticPropertyKey {
        self.key
    }

    /// The value of the property that needs nothing made, or none for one that a lookup makes.
    pub(crate) fn immediate_value(&self) -> Option<Value> {
        match self.kind {
            StaticPropertyKind::Undefined => Some(Value::UNDEFINED),
            StaticPropertyKind::Number => Some(Value::from_f64(f64::from_bits(self.number_bits))),
            StaticPropertyKind::Made | StaticPropertyKind::Alias => None,
        }
    }

    /// Whether the properties, two of one table, have the same value.
    pub(crate) fn shares_value_with(&self, other: &Self) -> bool {
        self.value_number == other.value_number
    }
}

/// What is known of all the properties of a table.
pub struct StaticPropertyFacts {
    /// The conditions of the properties, without ALWAYS.
    conditions: ConditionSet,
    has_non_configurable_properties: bool,
    has_aliases: bool,
}

/// See the documentation of the module. static_property_table!() makes one.
pub struct StaticPropertyTable {
    /// The properties in the order of their creation. An object keeps the value of each in the slot of the same number.
    properties: &'static [StaticPropertyRecord],
    /// An open-addressed hash table of the numbers of the properties plus one, where 0 is an empty entry.
    index: &'static [u16],
    facts: &'static StaticPropertyFacts,
    /// Gives what the value of the property with the number is made from.
    value: fn(usize) -> StaticPropertyValue,
}

/// The size of the index of a table of `count` properties.
pub const fn index_size(count: usize) -> usize {
    assert!(count < u16::MAX as usize);
    (count * 2 + 2).next_power_of_two()
}

const fn first_index_entry(key: StaticPropertyKey, size: usize) -> usize {
    let hash = (key.0.get() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (hash >> (64 - size.trailing_zeros())) as usize
}

const fn fill_index(properties: &[StaticPropertyRecord], index: &mut [u16]) {
    let mut number = 0;
    while number < properties.len() {
        let key = properties[number].key;
        let mut entry = first_index_entry(key, index.len());
        while index[entry] != 0 {
            assert!(
                properties[index[entry] as usize - 1].key.0.get() != key.0.get(),
                "a static property table has a key twice"
            );
            entry = (entry + 1) & (index.len() - 1);
        }
        index[entry] = number as u16 + 1;
        number += 1;
    }
}

pub const fn build_index<const SIZE: usize>(properties: &[StaticPropertyRecord]) -> [u16; SIZE] {
    let mut index = [0; SIZE];
    fill_index(properties, &mut index);
    index
}

pub const fn build_records<const COUNT: usize>(definitions: &[StaticProperty]) -> [StaticPropertyRecord; COUNT] {
    assert!(definitions.len() == COUNT);
    let mut records = [number("length", 0.0).record(0); COUNT];
    let mut number = 0;
    while number < COUNT {
        records[number] = definitions[number].record(number);
        if let StaticPropertyValue::Alias(target) = definitions[number].value {
            records[number].value_number = alias_target(&records, number, StaticPropertyKey::new(target)) as u16;
        }
        number += 1;
    }
    records
}

/// The number of the property with the key `target` before the alias with the given number.
const fn alias_target(properties: &[StaticPropertyRecord], alias_number: usize, target: StaticPropertyKey) -> usize {
    let mut number = 0;
    while number < alias_number {
        let property = &properties[number];
        if property.key.0.get() == target.0.get() {
            assert!(matches!(property.kind, StaticPropertyKind::Made));
            // An alias is there whenever its target is.
            assert!(property.condition == ALWAYS || property.condition == properties[alias_number].condition);
            return number;
        }
        number += 1;
    }
    panic!("an alias comes after the property that it has the value of")
}

impl StaticPropertyFacts {
    pub const fn of(properties: &[StaticPropertyRecord]) -> Self {
        let mut conditions = [0; _];
        let mut has_non_configurable_properties = false;
        let mut has_aliases = false;
        let mut number = 0;
        while number < properties.len() {
            if properties[number].condition != ALWAYS {
                let (word, bit) = condition_bit(properties[number].condition);
                conditions[word] |= bit;
            }
            has_non_configurable_properties |= !properties[number].attributes.is_configurable();
            has_aliases |= matches!(properties[number].kind, StaticPropertyKind::Alias);
            number += 1;
        }
        Self {
            conditions,
            has_non_configurable_properties,
            has_aliases,
        }
    }
}

impl StaticPropertyTable {
    /// The table of the properties of this one whose conditions hold, in the same order. Asks once for each condition.
    /// Each set of conditions gets one table for as long as the process runs, which every realm that has it shares.
    pub fn variant(&'static self, holds: impl Fn(StaticPropertyCondition) -> bool) -> &'static StaticPropertyTable {
        if !self.has_conditions() {
            return self;
        }
        let mut holding: ConditionSet = [0; _];
        for (word, conditions) in self.facts.conditions.iter().enumerate() {
            let mut conditions = *conditions;
            while conditions != 0 {
                let bit = conditions.trailing_zeros();
                conditions &= conditions - 1;
                holding[word] |= u64::from(holds((word * 64) as StaticPropertyCondition + bit as u16)) << bit;
            }
        }

        type Variants = HashMap<(usize, ConditionSet), &'static StaticPropertyTable>;
        static VARIANTS: Mutex<Option<Variants>> = Mutex::new(None);
        let mut variants = VARIANTS.lock().unwrap_or_else(PoisonError::into_inner);
        variants
            .get_or_insert_default()
            .entry((core::ptr::from_ref(self).addr(), holding))
            .or_insert_with(|| {
                let has_property = |property: &&StaticPropertyRecord| {
                    let (word, bit) = condition_bit(property.condition);
                    property.condition == ALWAYS || holding[word] & bit != 0
                };
                let properties: Vec<_> = (self.properties.iter().filter(has_property))
                    .map(|property| StaticPropertyRecord {
                        condition: ALWAYS,
                        ..*property
                    })
                    .collect();
                let properties = Vec::leak(properties);
                let mut index = vec![0; index_size(properties.len())];
                fill_index(properties, &mut index);
                let facts = Box::leak(Box::new(StaticPropertyFacts::of(properties)));
                Box::leak(Box::new(StaticPropertyTable {
                    properties,
                    index: Vec::leak(index),
                    facts,
                    value: self.value,
                }))
            })
    }

    pub fn len(&self) -> u32 {
        self.properties.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.properties.is_empty()
    }

    pub fn has_conditions(&self) -> bool {
        self.facts.conditions != [0; _]
    }

    pub(crate) fn has_aliases(&self) -> bool {
        self.facts.has_aliases
    }

    pub(crate) fn has_non_configurable_properties(&self) -> bool {
        self.facts.has_non_configurable_properties
    }

    pub fn properties(&self) -> &'static [StaticPropertyRecord] {
        self.properties
    }

    /// The number of the property with the key.
    #[inline]
    pub(crate) fn find(&self, property_key: &PropertyKey) -> Option<u32> {
        let key = StaticPropertyKey::of(property_key)?;
        let mut entry = first_index_entry(key, self.index.len());
        // NB: At least one entry of the index is empty.
        while self.index[entry] != 0 {
            let number = self.index[entry] - 1;
            if self.properties[usize::from(number)].key == key {
                return Some(u32::from(number));
            }
            entry = (entry + 1) & (self.index.len() - 1);
        }
        None
    }

    /// The property with the key, or the one that it is an alias of.
    pub(crate) fn property_of_value(&self, property_key: &PropertyKey) -> Option<&StaticPropertyRecord> {
        let property = &self.properties[self.find(property_key)? as usize];
        if property.kind != StaticPropertyKind::Alias {
            return Some(property);
        }
        // NB: An alias comes after its target.
        self.properties.iter().find(|other| other.shares_value_with(property))
    }

    /// What the value of the property, which is one of the table, is made from.
    pub(crate) fn value_of(&self, property: &StaticPropertyRecord) -> StaticPropertyValue {
        (self.value)(usize::from(property.value_number))
    }

    /// Calls `callback` with the properties in order, until it breaks.
    pub(crate) fn for_each(
        &self,
        vm: &Vm,
        mut callback: impl FnMut(&PropertyKey, PropertyMetadata) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        for number in 0..self.len() {
            let property_key = self.properties[number as usize].key.property_key(vm);
            callback(&property_key, self.metadata(number))?;
        }
        ControlFlow::Continue(())
    }

    pub(crate) fn metadata(&self, number: u32) -> PropertyMetadata {
        PropertyMetadata {
            offset: number,
            attributes: self.properties[number as usize].attributes,
        }
    }
}

/// The place of a table that static_property_table!() makes, which the first use fills.
// NB: As a constant, the table would be a place with pointers.
pub struct StaticPropertyTablePlace(OnceLock<StaticPropertyTable>);

impl StaticPropertyTablePlace {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The table. All the arguments must be made from the same properties, and be the same at every call.
    // NB: One function for all the tables, as each closure of OnceLock::get_or_init() has a table of functions.
    pub fn get(
        &'static self,
        properties: &'static [StaticPropertyRecord],
        index: &'static [u16],
        facts: &'static StaticPropertyFacts,
        value: fn(usize) -> StaticPropertyValue,
    ) -> &'static StaticPropertyTable {
        assert!(index.len() == index_size(properties.len()));
        (self.0).get_or_init(|| StaticPropertyTable {
            properties,
            index,
            facts,
            value,
        })
    }
}

/// A static StaticPropertyTable of the properties, constant expressions of type StaticProperty, in the order in which
/// an object gets them.
#[macro_export]
macro_rules! static_property_table {
    ([$($property:expr),* $(,)?]) => {{
        const PROPERTIES: &[$crate::runtime::static_properties::StaticProperty] = &[$($property),*];
        const COUNT: usize = PROPERTIES.len();
        static RECORDS: [$crate::runtime::static_properties::StaticPropertyRecord; COUNT] =
            $crate::runtime::static_properties::build_records(PROPERTIES);
        static INDEX: [u16; $crate::runtime::static_properties::index_size(COUNT)] =
            $crate::runtime::static_properties::build_index(&RECORDS);
        static FACTS: $crate::runtime::static_properties::StaticPropertyFacts =
            $crate::runtime::static_properties::StaticPropertyFacts::of(&RECORDS);
        static TABLE: $crate::runtime::static_properties::StaticPropertyTablePlace =
            $crate::runtime::static_properties::StaticPropertyTablePlace::new();
        #[allow(unused_assignments, unused_mut, unused_variables)]
        fn value(number: usize) -> $crate::runtime::static_properties::StaticPropertyValue {
            let mut current = 0;
            $(
                if number == current {
                    return $property.value;
                }
                current += 1;
            )*
            $crate::runtime::static_properties::no_such_property()
        }
        TABLE.get(&RECORDS, &INDEX, &FACTS, value)
    }};
}

pub use crate::static_property_table;
