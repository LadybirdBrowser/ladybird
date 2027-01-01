/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{Class, GcCell, cast_ref, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    CanonicalIndexMode, canonical_numeric_index_string, is_compatible_property_descriptor,
};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::intrinsics::PrimitiveWrapper;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, ObjectMethods, allocate_object,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::PropertyAttributes;
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;

/// A String exotic object, whose [[StringData]] is `string`.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "StringObject")]
pub struct StringObject {
    base: Object,
    /// All String objects have an own "length".
    #[gc(untraced = "the object traces its inline named storage")]
    #[snapshot(made_again = "a loaded object has its properties outside of the cell", init = [const { Cell::new(Value::UNDEFINED) }; 1])]
    inline_named_storage: [Cell<Value>; 1],
    #[snapshot("[[StringData]]")]
    string: Gc<PrimitiveString>,
}

pub static STRING_OBJECT_METHODS: ObjectMethods = ObjectMethods {
    initialize: StringObject::initialize,
    internal_get_own_property: Some(StringObject::internal_get_own_property),
    // StringGetOwnProperty exposes one property per UTF-16 code unit. We don't need the
    // substring to know it's there. Higher indices can still be ordinary properties.
    has_own_index: Some(|object, key| {
        (key.as_number() as usize) < as_string_object(object).string.length_in_utf16_code_units()
            || object.storage_has(key)
    }),
    is_cacheable_for_absence_of: |_, _, property_key| !property_key.is_number(),
    internal_define_own_property: Some(StringObject::internal_define_own_property),
    internal_own_property_keys: Some(StringObject::internal_own_property_keys),
    eligible_for_own_property_enumeration_fast_path: Some(|_| false),
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(StringObject, Object, extends: [Object], methods: STRING_OBJECT_METHODS);

/// The String object an internal method of a String object was called on.
fn as_string_object(object: &Object) -> &StringObject {
    cast_ref(object)
}

impl StringObject {
    /// A StringObject with `prototype`, for `class`, which is StringObject or a class that extends it.
    pub fn new(
        vm: &Vm,
        realm: Gc<Realm>,
        class: &'static Class,
        string: Gc<PrimitiveString>,
        prototype: Gc<Object>,
    ) -> StringObject {
        Self::with_length_slot(
            Object::new_with_prototype(
                vm,
                class,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::Yes,
            ),
            string,
        )
    }

    fn with_length_slot(base: Object, string: Gc<PrimitiveString>) -> Self {
        base.inline_named_capacity.set(1);
        Self {
            base,
            inline_named_storage: [Cell::new(Value::from_f64(string.length_in_utf16_code_units() as f64))],
            string,
        }
    }

    pub(crate) fn wrap(vm: &Vm, realm: Gc<Realm>, string: Gc<PrimitiveString>) -> Gc<StringObject> {
        let shape = realm.intrinsics().wrapper_shape(vm, PrimitiveWrapper::String);
        allocate_object(vm, |_| {
            Self::with_length_slot(
                Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::Yes),
                string,
            )
        })
    }

    // 10.4.3.4 StringCreate ( value, prototype ), https://tc39.es/ecma262/#sec-stringcreate
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        primitive_string: Gc<PrimitiveString>,
        prototype: Gc<Object>,
    ) -> Gc<StringObject> {
        // 1. Let S be MakeBasicObject(« [[Prototype]], [[Extensible]], [[StringData]] »).
        // 2. Set S.[[Prototype]] to prototype.
        // 3. Set S.[[StringData]] to value.
        // 4. Set S.[[GetOwnProperty]] as specified in 10.4.3.1.
        // 5. Set S.[[DefineOwnProperty]] as specified in 10.4.3.2.
        // 6. Set S.[[OwnPropertyKeys]] as specified in 10.4.3.3.
        // 7. Let length be the length of value.
        // 8. Perform ! DefinePropertyOrThrow(S, "length", PropertyDescriptor { [[Value]]: 𝔽(length), [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: false }).
        // 9. Return S.
        if prototype == realm.string_prototype(vm) {
            return Self::wrap(vm, realm, primitive_string);
        }
        realm.create_object(vm, |_| {
            StringObject::new(vm, realm, Self::CLASS, primitive_string, prototype)
        })
    }

    pub fn primitive_string(&self) -> Gc<PrimitiveString> {
        self.string
    }

    /// The [[StringData]] of `object`, if it is a String object whose ToPrimitive gives that without running code: it
    /// inherits from %String.prototype% of the running realm, has no own `valueOf`, `toString` or @@toPrimitive, and
    /// the realm still has the builtin conversion methods (see `realm_watchpoints`).
    pub fn string_data_if_it_converts_to_it(vm: &Vm, object: &Object) -> Option<Gc<PrimitiveString>> {
        if !core::ptr::eq(object.class(), Self::CLASS) || object.has_unimplemented_properties() {
            return None;
        }
        let realm = vm.current_realm()?;
        let shape = object.shape();
        // NB: Every String object has an own "length", so one with no other own property has none of the others.
        let has_own_conversion_method = shape.property_count() > 1
            && (shape.lookup(&NAMES.valueOf).is_some()
                || shape.lookup(&NAMES.toString).is_some()
                || shape
                    .lookup(&PropertyKey::from(vm.well_known_symbols().to_primitive))
                    .is_some());
        if has_own_conversion_method
            || object.prototype() != Some(realm.string_prototype(vm))
            || !realm_watchpoints::string_objects_convert_to_their_string_data(vm, realm)
        {
            return None;
        }
        Some(as_string_object(object).string)
    }

    pub(crate) fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        let string_object = as_string_object(object);
        object.define_direct_property(
            vm,
            &NAMES.length,
            Value::from_f64(string_object.string.length_in_utf16_code_units() as f64),
            PropertyAttributes::new(0),
        );
    }

    // 10.4.3.5 StringGetOwnProperty ( S, P ), https://tc39.es/ecma262/#sec-stringgetownproperty
    fn string_get_own_property(&self, vm: &Vm, property_key: &PropertyKey) -> Option<PropertyDescriptor> {
        // 1. If P is not a String, return undefined.
        // NOTE: The spec only uses string and symbol keys, and later coerces to numbers -
        // this is not the case for PropertyKey, so '!property_key.is_string()' would be wrong.
        if property_key.is_symbol() {
            return None;
        }

        // 2. Let index be CanonicalNumericIndexString(P).
        let index = canonical_numeric_index_string(property_key, CanonicalIndexMode::IgnoreNumericRoundtrip);

        // 3. If index is undefined, return undefined.
        // 4. If index is not an integral Number, return undefined.
        // 5. If index is -0𝔽, return undefined.
        if !index.is_index() {
            return None;
        }

        // 6. Let str be S.[[StringData]].
        // 7. Assert: Type(str) is String.
        let primitive_string = self.string;

        // 8. Let len be the length of str.
        let length = primitive_string.length_in_utf16_code_units();

        // 9. If ℝ(index) < 0 or len ≤ ℝ(index), return undefined.
        let index = index.as_index() as usize;
        if length <= index {
            return None;
        }

        // 10. Let resultStr be the substring of str from ℝ(index) to ℝ(index) + 1.
        let result_str = PrimitiveString::create_from_substring(vm, primitive_string, index, 1);

        // 11. Return the PropertyDescriptor { [[Value]]: resultStr, [[Writable]]: false, [[Enumerable]]: true, [[Configurable]]: false }.
        Some(PropertyDescriptor {
            value: Some(Value::from_string(result_str)),
            writable: Some(false),
            enumerable: Some(true),
            configurable: Some(false),
            ..Default::default()
        })
    }

    // 10.4.3.1 [[GetOwnProperty]] ( P ), https://tc39.es/ecma262/#sec-string-exotic-objects-getownproperty-p
    fn internal_get_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
    ) -> ThrowCompletionOr<Option<PropertyDescriptor>> {
        // OPTIMIZATION: [[DefineOwnProperty]] only checks compatibility for a string's indices.
        //               It never installs an ordinary property for one, so the two lookups are disjoint.
        // 3. Return StringGetOwnProperty(S, P).
        if property_key.is_number()
            && let Some(descriptor) = as_string_object(object).string_get_own_property(vm, property_key)
        {
            return Ok(Some(descriptor));
        }

        // 1. Let desc be OrdinaryGetOwnProperty(S, P).
        // 2. If desc is not undefined, return desc.
        object.ordinary_get_own_property(vm, property_key)
    }

    // 10.4.3.2 [[DefineOwnProperty]] ( P, Desc ), https://tc39.es/ecma262/#sec-string-exotic-objects-defineownproperty-p-desc
    fn internal_define_own_property(
        object: &Object,
        vm: &Vm,
        property_key: &PropertyKey,
        property_descriptor: &mut PropertyDescriptor,
        precomputed_get_own_property: Option<&Option<PropertyDescriptor>>,
    ) -> ThrowCompletionOr<bool> {
        // 1. Let stringDesc be StringGetOwnProperty(S, P).
        let string_descriptor = as_string_object(object).string_get_own_property(vm, property_key);

        // 2. If stringDesc is not undefined, then
        if string_descriptor.is_some() {
            // a. Let extensible be S.[[Extensible]].
            let extensible = object.extensible();

            // b. Return IsCompatiblePropertyDescriptor(extensible, Desc, stringDesc).
            return Ok(is_compatible_property_descriptor(
                vm,
                extensible,
                property_descriptor,
                &string_descriptor,
            ));
        }

        // 3. Return ! OrdinaryDefineOwnProperty(S, P, Desc).
        object.ordinary_define_own_property(vm, property_key, property_descriptor, precomputed_get_own_property)
    }

    // 10.4.3.3 [[OwnPropertyKeys]] ( ), https://tc39.es/ecma262/#sec-string-exotic-objects-ownpropertykeys
    #[allow(
        clippy::unnecessary_wraps,
        reason = "[[OwnPropertyKeys]] can throw for other objects"
    )]
    fn internal_own_property_keys<'vm>(object: &Object, vm: &'vm Vm) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
        // 1. Let keys be a new empty List.
        let keys = MarkedVec::new(vm);

        // 2. Let str be O.[[StringData]].
        // 3. Assert: str is a String.
        // 4. Let len be the length of str.
        let length = as_string_object(object).string.length_in_utf16_code_units();

        // 5. For each integer i starting with 0 such that i < len, in ascending order, do
        for i in 0..length {
            // a. Add ! ToString(𝔽(i)) as the last element of keys.
            keys.push(Value::from_string(PrimitiveString::create_from_unsigned_integer(
                vm, i as u64,
            )));
        }

        // 6. For each own property key P of O such that P is an array index and ! ToIntegerOrInfinity(P) ≥ len, in ascending numeric index order, do
        {
            let indices = object.indexed_indices();
            for index in indices {
                if index as usize >= length {
                    // a. Add P as the last element of keys.
                    keys.push(Value::from_string(PrimitiveString::create_from_unsigned_integer(
                        vm,
                        u64::from(index),
                    )));
                }
            }
        }

        // 7. For each own property key P of O such that P is a String and P is not an array index, in ascending chronological order of property creation, do
        //     a. Add P as the last element of keys.
        // 8. For each own property key P of O such that P is a Symbol, in ascending chronological order of property creation, do
        //     a. Add P as the last element of keys.
        object.push_named_property_keys(vm, &keys);

        // 9. Return keys.
        Ok(keys)
    }
}
