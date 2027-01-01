/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gc::class::GcCell;
use crate::gc::defer_gc::DeferGc;
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    PropertyKeyGroups, group_by, ordinary_create_from_constructor, require_object_coercible,
};
use crate::runtime::array::Array;
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::indexed_properties::ValueAndAttributes;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::add_entries_from_iterable;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::object::{
    CopyPropertiesWith, IndexedStorageKind, IntegrityLevel, MAX_PLAIN_OBJECT_INLINE_CAPACITY, NewElements,
    PropertyKind, ShouldThrowExceptions,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_descriptor::{DescriptorObjects, from_property_descriptor, to_property_descriptor};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::shape::ShapeKey;
use crate::runtime::static_properties::{length, method, prototype, static_property_table, string};
use crate::runtime::typed_array::{TypedArrayBase, typed_array_get_element};
use crate::runtime::value::same_value;

define_constructor!(ObjectConstructor, Object);

pub(crate) static IS_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is);
pub(crate) static KEYS_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::keys);
pub(crate) static VALUES_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::values);
pub(crate) static ENTRIES_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::entries);
pub(crate) static FROM_ENTRIES_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::from_entries);
pub(crate) static HAS_OWN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::has_own);
pub(crate) static GET_PROTOTYPE_OF_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_prototype_of);
pub(crate) static SET_PROTOTYPE_OF_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::set_prototype_of);
pub(crate) static CREATE_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::object_create);
pub(crate) static IS_EXTENSIBLE_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_extensible);
pub(crate) static FREEZE_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::freeze);
pub(crate) static SEAL_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::seal);
pub(crate) static PREVENT_EXTENSIONS_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::prevent_extensions);
pub(crate) static IS_FROZEN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_frozen);
pub(crate) static IS_SEALED_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_sealed);
pub(crate) static ASSIGN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::assign);
pub(crate) static DEFINE_PROPERTIES_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::define_properties);
pub(crate) static DEFINE_PROPERTY_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::define_property);
pub(crate) static GET_OWN_PROPERTY_NAMES_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_names);
pub(crate) static GET_OWN_PROPERTY_SYMBOLS_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_symbols);
pub(crate) static GET_OWN_PROPERTY_DESCRIPTOR_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_descriptor);

pub(crate) static GET_OWN_PROPERTY_DESCRIPTORS_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_descriptors);

impl ObjectConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 20.1.2.21 Object.prototype, https://tc39.es/ecma262/#sec-object.prototype
                prototype(|_vm, realm| { Value::from_object(realm.object_prototype()) }),
                method("defineProperty", DEFINE_PROPERTY_FUNCTION, 3),
                method("defineProperties", DEFINE_PROPERTIES_FUNCTION, 2),
                method("is", IS_FUNCTION, 2),
                method("getOwnPropertyDescriptor", GET_OWN_PROPERTY_DESCRIPTOR_FUNCTION, 2),
                method("getOwnPropertyDescriptors", GET_OWN_PROPERTY_DESCRIPTORS_FUNCTION, 1),
                method("getOwnPropertyNames", GET_OWN_PROPERTY_NAMES_FUNCTION, 1),
                method("getOwnPropertySymbols", GET_OWN_PROPERTY_SYMBOLS_FUNCTION, 1),
                method("getPrototypeOf", GET_PROTOTYPE_OF_FUNCTION, 1),
                method("groupBy", raw_native!(ObjectConstructor::group_by), 2),
                method("setPrototypeOf", SET_PROTOTYPE_OF_FUNCTION, 2),
                method("isExtensible", IS_EXTENSIBLE_FUNCTION, 1),
                method("isFrozen", IS_FROZEN_FUNCTION, 1),
                method("isSealed", IS_SEALED_FUNCTION, 1),
                method("preventExtensions", PREVENT_EXTENSIONS_FUNCTION, 1),
                method("freeze", FREEZE_FUNCTION, 1),
                method("fromEntries", FROM_ENTRIES_FUNCTION, 1),
                method("seal", SEAL_FUNCTION, 1),
                method("keys", KEYS_FUNCTION, 1),
                method("values", VALUES_FUNCTION, 1),
                method("entries", ENTRIES_FUNCTION, 1),
                method("create", CREATE_FUNCTION, 2),
                method("hasOwn", HAS_OWN_FUNCTION, 2),
                method("assign", ASSIGN_FUNCTION, 2),
                length(1),
                string("name", "Object"),
            ]),
        );
    }

    // 20.1.1.1 Object ( [ value ] ), https://tc39.es/ecma262/#sec-object-value
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(Self::construct(
            function,
            vm,
            function.as_function_object_gc(),
        )?))
    }

    // 20.1.1.1 Object ( [ value ] ), https://tc39.es/ecma262/#sec-object-value
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");
        let value = vm.argument(0);

        // 1. If NewTarget is neither undefined nor the active function object, then
        if new_target != function.as_function_object_gc() {
            // a. Return ? OrdinaryCreateFromConstructor(NewTarget, "%Object.prototype%").
            return ordinary_create_from_constructor(vm, realm, new_target, Intrinsics::object_prototype);
        }

        // 2. If value is either undefined or null, return OrdinaryObjectCreate(%Object.prototype%).
        if value.is_nullish() {
            return Ok(Object::create(vm, realm, Some(realm.object_prototype())));
        }

        // 3. Return ! ToObject(value).
        Ok(value.to_object(vm).must())
    }

    // 20.1.2.1 Object.assign ( target, ...sources ), https://tc39.es/ecma262/#sec-object.assign
    fn assign(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let to be ? ToObject(target).
        let to = vm.argument(0).to_object(vm)?;

        // 2. If only one argument was passed, return to.
        if vm.argument_count() == 1 {
            return Ok(Value::from_object(to));
        }

        // 3. For each element nextSource of sources, do
        for index in 1..vm.argument_count() {
            let next_source = vm.argument(index);

            // a. If nextSource is neither undefined nor null, then
            // OPTIMIZATION: Ignore sources with no properties and copy ordinary data in one go.
            if try_assign_source(vm, &to, next_source) {
                continue;
            }

            // i. Let from be ! ToObject(nextSource).
            let from = next_source.to_object(vm).must();

            // OPTIMIZATION: The properties of an ordinary source are read from its shape and its storage.
            if from.indexed_storage_kind() == IndexedStorageKind::None
                && from.own_named_properties_are_those_of_its_shape()
            {
                to.copy_named_properties_of(vm, &from, CopyPropertiesWith::Set, |_| false)?;
                continue;
            }

            // ii. Let keys be ? from.[[OwnPropertyKeys]]().
            let keys = from.internal_own_property_keys(vm)?;

            // iii. For each element nextKey of keys, do
            for key_index in 0..keys.len() {
                let next_key = keys.get(key_index).expect("the index is in bounds");
                let property_key = PropertyKey::from_value(vm, next_key).must();

                // 1. Let desc be ? from.[[GetOwnProperty]](nextKey).
                let descriptor = from.internal_get_own_property(vm, &property_key)?;

                // 2. If desc is not undefined and desc.[[Enumerable]] is true, then
                let Some(descriptor) = descriptor else {
                    continue;
                };
                if !descriptor.enumerable.expect("an own property descriptor is complete") {
                    continue;
                }

                // a. Let propValue be ? Get(from, nextKey).
                let property_value = from.get(vm, &property_key)?;

                // b. Perform ? Set(to, nextKey, propValue, true).
                to.set(vm, &property_key, property_value, ShouldThrowExceptions::Yes)?;
            }
        }

        // 4. Return to.
        Ok(Value::from_object(to))
    }

    // 20.1.2.2 Object.create ( O, Properties ), https://tc39.es/ecma262/#sec-object.create
    fn object_create(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        let prototype = vm.argument(0);
        let properties = vm.argument(1);

        // 1. If Type(O) is neither Object nor Null, throw a TypeError exception.
        if !prototype.is_object() && !prototype.is_null() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectPrototypeWrongType, &[]);
        }

        // 2. Let obj be OrdinaryObjectCreate(O).
        let object = Object::create(vm, realm, (!prototype.is_null()).then(|| prototype.as_object()));

        // 3. If Properties is not undefined, then
        if !properties.is_undefined() {
            // a. Return ? ObjectDefineProperties(obj, Properties).
            return Ok(Value::from_object(object.define_properties(vm, properties)?));
        }

        // 4. Return obj.
        Ok(Value::from_object(object))
    }

    // 20.1.2.3 Object.defineProperties ( O, Properties ), https://tc39.es/ecma262/#sec-object.defineproperties
    fn define_properties(vm: &Vm) -> ThrowCompletionOr<Value> {
        let object = vm.argument(0);
        let properties = vm.argument(1);

        // 1. If Type(O) is not Object, throw a TypeError exception.
        if !object.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&"Object argument"]);
        }

        // 2. Return ? ObjectDefineProperties(O, Properties).
        Ok(Value::from_object(
            object.as_object().define_properties(vm, properties)?,
        ))
    }

    // 20.1.2.4 Object.defineProperty ( O, P, Attributes ), https://tc39.es/ecma262/#sec-object.defineproperty
    fn define_property(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If O is not an Object, throw a TypeError exception.
        if !vm.argument(0).is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&vm.argument(0)]);
        }

        let object = vm.argument(0).to_object(vm).must();

        // 2. Let key be ? ToPropertyKey(P).
        let key = vm.argument(1).to_property_key(vm)?;

        // 3. Let desc be ? ToPropertyDescriptor(Attributes).
        let mut descriptor = to_property_descriptor(vm, vm.argument(2))?;

        // 4. Perform ? DefinePropertyOrThrow(O, key, desc).
        object.define_property_or_throw(vm, &key, &mut descriptor)?;

        // 5. Return O.
        Ok(Value::from_object(object))
    }

    // 20.1.2.5 Object.entries ( O ), https://tc39.es/ecma262/#sec-object.entries
    fn entries(vm: &Vm) -> ThrowCompletionOr<Value> {
        OwnPropertyList::Entries.create_array(vm, vm.argument(0))
    }

    /// Object.freeze, Object.seal and Object.preventExtensions have the same
    /// handling of primitives, failed changes and the result.
    fn change_integrity(
        vm: &Vm,
        error: ErrorType,
        apply: impl FnOnce(Gc<Object>) -> ThrowCompletionOr<bool>,
    ) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);
        // 1-3. Apply the operation to objects and throw a TypeError on false.
        if argument.is_object() && !apply(argument.as_object())? {
            return vm.throw_completion(ErrorKind::TypeError, error, &[]);
        }

        // 4. Return O.
        Ok(argument)
    }

    // 20.1.2.6 Object.freeze ( O ), https://tc39.es/ecma262/#sec-object.freeze
    fn freeze(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::change_integrity(vm, ErrorType::ObjectFreezeFailed, |object| {
            object.set_integrity_level(vm, IntegrityLevel::Frozen)
        })
    }

    // 20.1.2.7 Object.fromEntries ( iterable ), https://tc39.es/ecma262/#sec-object.fromentries
    fn from_entries(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Perform ? RequireObjectCoercible(iterable).
        let iterable = require_object_coercible(vm, vm.argument(0))?;

        if let Some(result) = try_from_entries(vm, realm, iterable) {
            return Ok(Value::from_object(result));
        }

        // 2. Let obj be OrdinaryObjectCreate(%Object.prototype%).
        let object = Object::create(vm, realm, Some(realm.object_prototype()));

        // 3. Assert: obj is an extensible ordinary object with no own properties.

        // 4. Let closure be a new Abstract Closure with parameters (key, value) that captures obj and performs the following steps when called:
        // 5. Let adder be CreateBuiltinFunction(closure, 2, "", « »).
        // 6. Return ? AddEntriesFromIterable(obj, iterable, adder).
        add_entries_from_iterable(vm, iterable, |key, value| {
            // a. Let propertyKey be ? ToPropertyKey(key).
            let property_key = key.to_property_key(vm)?;

            // b. Perform ! CreateDataPropertyOrThrow(obj, propertyKey, value).
            // The result is a fresh ordinary object. Even duplicate names can
            // only replace data properties with the same default attributes.
            object.define_direct_property(vm, &property_key, value, DEFAULT_ATTRIBUTES);

            // c. Return undefined.
            Ok(())
        })?;

        Ok(Value::from_object(object))
    }

    // 20.1.2.8 Object.getOwnPropertyDescriptor ( O, P ), https://tc39.es/ecma262/#sec-object.getownpropertydescriptor
    fn get_own_property_descriptor(vm: &Vm) -> ThrowCompletionOr<Value> {
        if !vm.argument(0).is_object()
            && let Some(result) = try_own_property_descriptor_without_running_code(vm, vm.argument(0), vm.argument(1))
        {
            return Ok(result);
        }
        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Let key be ? ToPropertyKey(P).
        let key = vm.argument(1).to_property_key(vm)?;

        // 3. Let desc be ? obj.[[GetOwnProperty]](key).
        let descriptor = object.internal_get_own_property(vm, &key)?;

        // 4. Return FromPropertyDescriptor(desc).
        Ok(from_property_descriptor(vm, &descriptor))
    }

    // 20.1.2.9 Object.getOwnPropertyDescriptors ( O ), https://tc39.es/ecma262/#sec-object.getownpropertydescriptors
    fn get_own_property_descriptors(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Let obj be ? ToObject(O).
        let value = vm.argument(0);
        if let Some(result) = try_property_descriptors(vm, realm, value) {
            return Ok(Value::from_object(result));
        }
        let object = value.to_object(vm)?;

        // 2. Let ownKeys be ? obj.[[OwnPropertyKeys]]().
        let own_keys = object.internal_own_property_keys(vm)?;

        // 3. Let descriptors be OrdinaryObjectCreate(%Object.prototype%).
        let descriptors = Object::create(vm, realm, Some(realm.object_prototype()));

        // 4. For each element key of ownKeys, do
        for index in 0..own_keys.len() {
            let key = own_keys.get(index).expect("the index is in bounds");
            let property_key = PropertyKey::from_value(vm, key).must();

            // a. Let desc be ? obj.[[GetOwnProperty]](key).
            let desc = object.internal_get_own_property(vm, &property_key)?;

            // b. Let descriptor be FromPropertyDescriptor(desc).
            let descriptor = from_property_descriptor(vm, &desc);

            // c. If descriptor is not undefined, perform ! CreateDataPropertyOrThrow(descriptors, key, descriptor).
            if !descriptor.is_undefined() {
                descriptors
                    .create_data_property_or_throw(vm, &property_key, descriptor)
                    .must();
            }
        }

        // 5. Return descriptors.
        Ok(Value::from_object(descriptors))
    }

    // 20.1.2.10 Object.getOwnPropertyNames ( O ), https://tc39.es/ecma262/#sec-object.getownpropertynames
    fn get_own_property_names(vm: &Vm) -> ThrowCompletionOr<Value> {
        OwnPropertyList::Names.create_array(vm, vm.argument(0))
    }

    // 20.1.2.11 Object.getOwnPropertySymbols ( O ), https://tc39.es/ecma262/#sec-object.getownpropertysymbols
    fn get_own_property_symbols(vm: &Vm) -> ThrowCompletionOr<Value> {
        OwnPropertyList::Symbols.create_array(vm, vm.argument(0))
    }

    // 20.1.2.12 Object.getPrototypeOf ( O ), https://tc39.es/ecma262/#sec-object.getprototypeof
    fn get_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let obj be ? ToObject(O).
        // 2. Return ? obj.[[GetPrototypeOf]]().
        vm.argument(0).prototype_of_to_object(vm)
    }

    // 20.1.2.13 Object.groupBy ( items, callbackfn ), https://tc39.es/ecma262/#sec-object.groupby
    fn group_by(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        let items = vm.argument(0);
        let callback_function = vm.argument(1);

        // 1. Let groups be ? GroupBy(items, callbackfn, property).
        let groups: PropertyKeyGroups = group_by(vm, items, callback_function)?;

        // 2. Let obj be OrdinaryObjectCreate(null).
        let object = Object::create(vm, realm, None);

        // 3. For each Record { [[Key]], [[Elements]] } g of groups, do
        for index in 0..groups.len() {
            // a. Let elements be CreateArrayFromList(g.[[Elements]]).
            let elements = Array::create_from_list(vm, realm, groups.elements(index));

            // b. Perform ! CreateDataPropertyOrThrow(obj, g.[[Key]], elements).
            // The result is a fresh ordinary object and each group key is unique.
            object.define_direct_property(vm, &groups.key(index), Value::from_object(elements), DEFAULT_ATTRIBUTES);
        }

        // 4. Return obj.
        Ok(Value::from_object(object))
    }

    // 20.1.2.14 Object.hasOwn ( O, P ), https://tc39.es/ecma262/#sec-object.hasown
    fn has_own(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let obj be ? ToObject(O).
        let value = vm.argument(0);
        if value.is_nullish() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ToObjectNullOrUndefined, &[]);
        }

        // 2. Let key be ? ToPropertyKey(P).
        let key = vm.argument(1).to_property_key(vm)?;

        // 3. Return ? HasOwnProperty(obj, key).
        value.test_own_property(vm, &key, false)
    }

    // 20.1.2.15 Object.is ( value1, value2 ), https://tc39.es/ecma262/#sec-object.is
    #[allow(clippy::unnecessary_wraps, reason = "native functions can throw")]
    fn is(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return SameValue(value1, value2).
        Ok(Value::from_bool(same_value(vm.argument(0), vm.argument(1))))
    }

    // 20.1.2.16 Object.isExtensible ( O ), https://tc39.es/ecma262/#sec-object.isextensible
    fn is_extensible(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return false.
        if !argument.is_object() {
            return Ok(Value::FALSE);
        }

        // 2. Return ? IsExtensible(O).
        Ok(Value::from_bool(argument.as_object().is_extensible(vm)?))
    }

    fn test_integrity_level(vm: &Vm, level: IntegrityLevel) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);
        // 1. If O is not an Object, return true.
        // 2. Return ? TestIntegrityLevel(O, level).
        Ok(Value::from_bool(
            !argument.is_object() || argument.as_object().test_integrity_level(vm, level)?,
        ))
    }

    // 20.1.2.17 Object.isFrozen ( O ), https://tc39.es/ecma262/#sec-object.isfrozen
    fn is_frozen(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::test_integrity_level(vm, IntegrityLevel::Frozen)
    }

    // 20.1.2.18 Object.isSealed ( O ), https://tc39.es/ecma262/#sec-object.issealed
    fn is_sealed(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::test_integrity_level(vm, IntegrityLevel::Sealed)
    }

    // 20.1.2.19 Object.keys ( O ), https://tc39.es/ecma262/#sec-object.keys
    fn keys(vm: &Vm) -> ThrowCompletionOr<Value> {
        OwnPropertyList::Keys.create_array(vm, vm.argument(0))
    }

    // 20.1.2.20 Object.preventExtensions ( O ), https://tc39.es/ecma262/#sec-object.preventextensions
    fn prevent_extensions(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::change_integrity(vm, ErrorType::ObjectPreventExtensionsReturnedFalse, |object| {
            object.internal_prevent_extensions(vm)
        })
    }

    // 20.1.2.22 Object.seal ( O ), https://tc39.es/ecma262/#sec-object.seal
    fn seal(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::change_integrity(vm, ErrorType::ObjectSealFailed, |object| {
            object.set_integrity_level(vm, IntegrityLevel::Sealed)
        })
    }

    // 20.1.2.23 Object.setPrototypeOf ( O, proto ), https://tc39.es/ecma262/#sec-object.setprototypeof
    fn set_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let prototype = vm.argument(1);

        // 1. Set O to ? RequireObjectCoercible(O).
        let object = require_object_coercible(vm, vm.argument(0))?;

        // 2. If Type(proto) is neither Object nor Null, throw a TypeError exception.
        if !prototype.is_object() && !prototype.is_null() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectPrototypeWrongType, &[]);
        }

        // 3. If Type(O) is not Object, return O.
        if !object.is_object() {
            return Ok(object);
        }

        // 4. Let status be ? O.[[SetPrototypeOf]](proto).
        let status = object
            .as_object()
            .internal_set_prototype_of(vm, (!prototype.is_null()).then(|| prototype.as_object()))?;

        // 5. If status is false, throw a TypeError exception.
        if !status {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectSetPrototypeOfReturnedFalse, &[]);
        }

        // 6. Return O.
        Ok(object)
    }

    // 20.1.2.24 Object.values ( O ), https://tc39.es/ecma262/#sec-object.values
    fn values(vm: &Vm) -> ThrowCompletionOr<Value> {
        OwnPropertyList::Values.create_array(vm, vm.argument(0))
    }
}

// 20.1.2.11.1 GetOwnPropertyKeys ( O, type ), https://tc39.es/ecma262/#sec-getownpropertykeys
fn get_own_property_keys(vm: &Vm, value: Value, key_type: OwnPropertyList) -> ThrowCompletionOr<MarkedVec<'_, Value>> {
    // 1. Let obj be ? ToObject(O).
    let object = value.to_object(vm)?;

    // 2. Let keys be ? obj.[[OwnPropertyKeys]]().
    let keys = object.internal_own_property_keys(vm)?;

    // 3. Let nameList be a new empty List.
    let name_list = MarkedVec::new(vm);

    // 4. For each element nextKey of keys, do
    for index in 0..keys.len() {
        let next_key = keys.get(index).expect("the index is in bounds");

        // a. If Type(nextKey) is Symbol and type is symbol or Type(nextKey) is String and type is string, then
        if (next_key.is_symbol() && key_type == OwnPropertyList::Symbols)
            || (next_key.is_string() && key_type == OwnPropertyList::Names)
        {
            // i. Append nextKey as the last element of nameList.
            name_list.push(next_key);
        }
    }

    // 5. Return nameList.
    Ok(name_list)
}

/// Which own properties to include in a list and whether to read their values.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnPropertyList {
    Keys,
    Values,
    Entries,
    Names,
    Symbols,
    AllKeys,
}

impl OwnPropertyList {
    #[inline]
    pub(super) fn create_array(self, vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");
        if let Some(array) = self.try_create_array(vm, realm, value) {
            return Ok(array);
        }

        // ToObject followed by EnumerableOwnProperties, GetOwnPropertyKeys or [[OwnPropertyKeys]].
        let enumerable = |kind| value.to_object(vm)?.enumerable_own_property_names(vm, kind);
        let list = match self {
            Self::Keys => enumerable(PropertyKind::Key)?,
            Self::Values => enumerable(PropertyKind::Value)?,
            Self::Entries => enumerable(PropertyKind::KeyAndValue)?,
            Self::Names | Self::Symbols => get_own_property_keys(vm, value, self)?,
            Self::AllKeys => value.as_object().internal_own_property_keys(vm)?,
        };
        Ok(Value::from_object(Array::create_from_list(vm, realm, &list)))
    }

    pub(super) fn enumerable_only(self) -> bool {
        matches!(self, Self::Keys | Self::Values | Self::Entries)
    }

    pub(crate) fn reads_values(self) -> bool {
        matches!(self, Self::Values | Self::Entries)
    }

    /// Only string wrappers contribute own keys. Reflect.ownKeys
    /// rejects all primitives before the conversion.
    #[inline]
    fn primitive_count(self, value: Value) -> Option<usize> {
        if value.is_nullish() || self == Self::AllKeys {
            return None;
        }
        if !value.is_string() || self == Self::Symbols {
            return Some(0);
        }
        Some(value.as_string().length_in_utf16_code_units() + usize::from(self == Self::Names))
    }

    /// The indices preceding the named properties in the shape. Even for a
    /// length-only query we must rule out getters, proxies and lazy values.
    #[inline(always)]
    fn indexed_prefix(self, object: &Object) -> Option<(usize, bool)> {
        let include_length = matches!(self, Self::Names | Self::AllKeys) && object.has_magical_length_property();
        let indices = match self {
            Self::Keys => object.enumerable_indices::<false>()?.0,
            Self::Values | Self::Entries => object.enumerable_indices::<true>()?.0,
            Self::Names | Self::AllKeys if object.has_ordinary_own_property_keys() => object.indexed_real_size(),
            Self::Symbols => {
                if !object.has_ordinary_own_property_keys() {
                    object.typed_array_for_enumeration()?;
                }
                0
            }
            _ => object.typed_array_for_enumeration()?.enumeration_length(),
        };
        Some((indices, include_length))
    }

    #[cfg(feature = "jit")]
    #[inline(always)]
    pub(crate) fn count(self, value: Value) -> Option<usize> {
        if !value.is_object() {
            return self.primitive_count(value);
        }
        let object = value.as_object();
        let (indices, length) = self.indexed_prefix(&object)?;
        Some(indices + usize::from(length) + object.shape().own_key_count(self))
    }

    /// The JIT calls this without a native frame. Decline before invoking any user code.
    #[inline(always)]
    pub(crate) fn try_create_array(self, vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Value> {
        if !value.is_object() {
            return self.primitive_array(vm, realm, value);
        }
        match self {
            Self::Values => return values_from_storage::<false>(vm, realm, value.as_object()),
            Self::Entries => {
                return values_from_storage::<true>(vm, realm, value.as_object());
            }
            _ => {}
        }
        let object = value.as_object();
        let (indices, include_length) = self.indexed_prefix(&object)?;
        let enumerable_only = self.enumerable_only();
        let array = Array::create_with_elements(vm, realm, |defer_gc| {
            if self == Self::Symbols && object.shape().has_default_string_properties_in_order() {
                return NewElements::packed(vm, defer_gc, &[]);
            }
            // NB: Copy out the named keys before allocating any strings. The array constructor defers
            //     collection until the result owns all of them.
            let prefix = indices + usize::from(include_length);
            let mut elements = object
                .shape()
                .with_own_keys(vm, |strings, enumerable, symbols| match self {
                    Self::Keys | Self::Values | Self::Entries => {
                        NewElements::packed_with_prefix(vm, defer_gc, prefix, &[enumerable])
                    }
                    Self::Names => NewElements::packed_with_prefix(vm, defer_gc, prefix, &[strings]),
                    Self::Symbols => NewElements::packed(vm, defer_gc, &[symbols]),
                    Self::AllKeys => NewElements::packed_with_prefix(vm, defer_gc, prefix, &[strings, symbols]),
                });
            if prefix == 0 {
                return elements;
            }
            let values = elements.values_mut(defer_gc);
            if include_length {
                values[indices] = NAMES.length.to_value(vm);
            }
            let keys = &mut values[..indices];
            if indices == object.indexed_array_like_size() as usize || object.is_typed_array() {
                fill_index_strings(vm, keys);
            } else if !keys.is_empty() {
                fill_sparse_indices(vm, realm, &object, keys, PropertyKind::Key, enumerable_only);
            }
            elements
        });
        Some(Value::from_object(array))
    }

    #[inline(always)]
    fn primitive_array(self, vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Value> {
        let count = self.primitive_count(value)?;
        let array = Array::create_with_elements(vm, realm, move |defer_gc| {
            if count == 0 {
                return NewElements::EMPTY;
            }
            let mut elements = NewElements::allocate(vm, defer_gc, count);
            let slots = elements.values_mut(defer_gc);
            if self.reads_values() {
                copy_string_indices(vm, &value.as_string(), slots, (self == Self::Entries).then_some(realm));
            } else if self == Self::Names {
                fill_index_strings(vm, &mut slots[..count - 1]);
                slots[count - 1] = NAMES.length.to_value(vm);
            } else {
                fill_index_strings(vm, slots);
            }
            elements
        });
        Some(Value::from_object(array))
    }
}

/// The property keys of indices are strings. Reuse the VM's small integer strings where available.
#[inline]
fn index_string(vm: &Vm, index: u32) -> Value {
    let string = vm
        .numeric_string_cache()
        .get(index as usize)
        .and_then(|slot| slot.get())
        .unwrap_or_else(|| PrimitiveString::create_from_unsigned_integer(vm, u64::from(index)));
    Value::from_string(string)
}

#[inline(always)]
fn cached_index_strings<const N: usize>(slots: &[core::cell::Cell<Option<Gc<PrimitiveString>>>; N]) -> [Value; N] {
    let mut strings = [Value::EMPTY; N];
    for (string, slot) in strings.iter_mut().zip(slots) {
        *string = slot.get().map_or(Value::EMPTY, Value::from_string);
    }
    strings
}

/// Fill a consecutive run of index strings. The cache is weak, so stop at the first incomplete batch.
fn fill_index_strings(vm: &Vm, keys: &mut [Value]) {
    use wide::u64x8;

    let cache = vm.numeric_string_cache().as_chunks::<8>().0;
    let mut filled = 0;
    for (slots, batch) in cache.iter().zip(keys.as_chunks_mut::<8>().0) {
        let strings = cached_index_strings(slots);
        let bits = u64x8::from_array(strings.map(Value::to_raw));
        if bits.simd_eq(Value::EMPTY.to_raw()).any() {
            break;
        }
        *batch = strings;
        filled += 8;
    }
    for (index, key) in keys[filled..].iter_mut().enumerate() {
        *key = index_string(vm, (filled + index) as u32);
    }
}

/// Copy one Object.assign source without running user code. The only primitives with
/// enumerable own properties are strings, whose wrappers have an index per UTF-16 code unit.
#[inline(always)]
pub(crate) fn try_assign_source(vm: &Vm, target: &Object, source: Value) -> bool {
    if source.is_object() {
        let from = source.as_object();
        if from.is_typed_array() {
            return try_assign_typed_array(vm, target, &from);
        }
        return target.copy_properties_in_one_go(vm, &from, CopyPropertiesWith::Set);
    }
    !source.is_string() || try_assign_string(vm, target, &source.as_string())
}

#[inline(never)]
fn try_assign_string(vm: &Vm, target: &Object, string: &PrimitiveString) -> bool {
    target.try_assign_all_indices(vm, string.length_in_utf16_code_units(), |_, indices| {
        copy_string_indices(vm, string, indices, None);
    })
}

#[inline(never)]
fn try_assign_typed_array(vm: &Vm, target: &Object, from: &Object) -> bool {
    if from.shape().property_count() != 0 {
        return false;
    }
    let Some(view) = from.typed_array_for_value_enumeration() else {
        return false;
    };
    target.try_assign_all_indices(vm, view.enumeration_length(), |defer_gc, indices| {
        view.copy_elements_to_values(vm, defer_gc, indices);
    })
}

/// Collection stays deferred while the UTF-16 view is live and the result is being built.
fn copy_string_indices(vm: &Vm, string: &PrimitiveString, indices: &mut [Value], pair_realm: Option<Gc<Realm>>) {
    let units = string.utf16_string_view();
    debug_assert_eq!(units.length_in_code_units(), indices.len());
    for (index, (slot, unit)) in indices.iter_mut().zip(units.code_units()).enumerate() {
        let character = Value::from_string(PrimitiveString::create_from_code_unit(vm, unit));
        *slot = if let Some(realm) = pair_realm {
            Value::from_object(Array::create_pair(vm, realm, index_string(vm, index as u32), character))
        } else {
            character
        };
    }
}

/// Object.defineProperty and Reflect.defineProperty for a stored property when
/// converting the key, reading the descriptor and defining it run no user code.
/// None leaves the operation to the builtin before anything changes.
#[cfg(feature = "jit")]
pub(crate) fn try_define_property_without_running_code(
    vm: &Vm,
    target: Gc<Object>,
    key: Value,
    attributes: Value,
) -> Option<bool> {
    if !attributes.is_object() {
        return None;
    }
    let key = PropertyKey::from_value_without_coercion(vm, key)?;
    if target.can_add_all_properties() {
        let (value, attributes) = vm
            .descriptor_field_cache()
            .read_new_property(vm, &attributes.as_object())?;
        target.storage_add(vm, &key, ValueAndAttributes::new(value, attributes));
        return Some(true);
    }
    if !target.can_define_own_property_in_storage(&key) {
        return None;
    }
    let mut descriptor = vm.descriptor_field_cache().read_descriptor(&attributes.as_object())?;
    target.try_define_own_property_in_storage(vm, &key, &mut descriptor)
}

/// Object.fromEntries on packed arrays, maps or sets. No part of the attempt may run
/// user code, so it is safe to start over with AddEntriesFromIterable.
pub(crate) fn try_from_entries(vm: &Vm, realm: Gc<Realm>, iterable: Value) -> Option<Gc<Object>> {
    if !iterable.is_object() {
        return None;
    }
    let Some(array) = iterable.as_object().downcast::<Array>() else {
        return from_collection_entries(vm, realm, iterable.as_object());
    };
    let count = array.indexed_array_like_size();
    if array.may_interfere_with_indexed_property_access() {
        return None;
    }
    if count == 0 {
        return realm_watchpoints::array_is_iterated_unobservably(vm, realm, &array)
            .then(|| Object::create_with_premade_shape(vm, realm.new_object_shape()));
    }
    if !array.indexed_storage_kind().is_packed() {
        return None;
    }
    DeferGc::scope(vm, |defer_gc| {
        // SAFETY: Collection is deferred. Reading packed pairs and checking
        // primitive keys cannot call out or change the input.
        let entries = unsafe { array.dense_indexed_values() };
        if entries.len() != count as usize {
            return None;
        }
        let (key, first) = packed_entry(entries[0])?;
        if key.is_object() || !realm_watchpoints::array_is_iterated_unobservably(vm, realm, &array) {
            return None;
        }
        from_direct_entries(
            vm,
            realm,
            defer_gc,
            count,
            (key, first),
            entries[1..].iter().copied().map(packed_entry),
        )
    })
}

/// Entries iterators produce the key and value directly. Keys and values
/// iterators produce objects that need the same two Gets as array entries.
fn from_collection_entries(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) -> Option<Gc<Object>> {
    if let Some(result) = MapIterator::try_consume(vm, realm, object, |map, kind, start| {
        DeferGc::scope(vm, |defer_gc| {
            let storage = map.borrow_storage(defer_gc);
            let (count, entries) = storage.live_entries_from(start);
            if kind == PropertyKind::KeyAndValue {
                return from_live_entries(vm, realm, defer_gc, count, entries.map(Some));
            }
            let pairs = entries.map(|(key, value)| packed_entry(if kind == PropertyKind::Key { key } else { value }));
            from_live_entries(vm, realm, defer_gc, count, pairs)
        })
    }) {
        return Some(result);
    }
    SetIterator::try_consume(vm, realm, object, |set, kind, start| {
        DeferGc::scope(vm, |defer_gc| {
            let storage = set.borrow_storage(defer_gc);
            let (count, entries) = storage.live_entries_from(start);
            if kind == PropertyKind::KeyAndValue {
                let pairs = entries.map(|(entry, _)| Some((entry, entry)));
                return from_live_entries(vm, realm, defer_gc, count, pairs);
            }
            let pairs = entries.map(|(entry, _)| packed_entry(entry));
            from_live_entries(vm, realm, defer_gc, count, pairs)
        })
    })
}

fn from_live_entries(
    vm: &Vm,
    realm: Gc<Realm>,
    defer_gc: &DeferGc<'_>,
    count: usize,
    mut entries: impl Iterator<Item = Option<(Value, Value)>> + Clone,
) -> Option<Gc<Object>> {
    if count > crate::runtime::value_storage::MAX_CAPACITY as usize {
        return None;
    }
    let Some(first) = entries.next() else {
        return Some(Object::create_with_premade_shape(vm, realm.new_object_shape()));
    };
    from_direct_entries(vm, realm, defer_gc, count as u32, first?, entries)
}

/// The entries after the first can be read again if the indices are
/// not consecutive or the keys do not match a cached shape.
fn from_direct_entries(
    vm: &Vm,
    realm: Gc<Realm>,
    defer_gc: &DeferGc<'_>,
    count: u32,
    (key, first): (Value, Value),
    entries: impl Iterator<Item = Option<(Value, Value)>> + Clone,
) -> Option<Gc<Object>> {
    let key = PropertyKey::from_value_without_coercion(vm, key)?;
    if key.is_number()
        && key.as_number() == 0
        && let Some(result) = from_consecutive_entries(vm, realm, count, first, entries.clone())
    {
        return Some(result);
    }
    let cache = vm.cached_from_entries_shape(&key, count);
    if let Some(cached) = cache.get()
        && cached.shape.property_count() == count
        && let Some(result) = from_cached_entries(vm, realm, defer_gc, cached, &key, first, entries.clone())
    {
        return Some(result);
    }

    let reserve = count.min(u32::from(MAX_PLAIN_OBJECT_INLINE_CAPACITY));
    let result = Object::create_with_premade_shape_and_reserve(vm, realm.new_object_shape(), reserve);
    result.define_direct_property(vm, &key, first, DEFAULT_ATTRIBUTES);
    for entry in entries {
        let (key, value) = entry?;
        let key = PropertyKey::from_value_without_coercion(vm, key)?;
        result.define_direct_property(vm, &key, value, DEFAULT_ATTRIBUTES);
    }
    // Exactly one named property per entry implies distinct names,
    // with no array indices and no reordering of the slots.
    if result.shape().property_count() == count {
        cache.set(Some(ShapeKey::of(result.shape())));
    }
    Some(result)
}

#[inline]
fn packed_entry(entry: Value) -> Option<(Value, Value)> {
    if !entry.is_object() {
        return None;
    }
    entry.as_object().packed_entry()
}

/// The first key is zero. If each following key is the next array
/// index, we can build the indexed storage in one pass.
fn from_consecutive_entries(
    vm: &Vm,
    realm: Gc<Realm>,
    count: u32,
    first: Value,
    mut entries: impl Iterator<Item = Option<(Value, Value)>>,
) -> Option<Gc<Object>> {
    // Check the stride before allocating storage for a potentially sparse result.
    let second = if count > 1 {
        Some(consecutive_entry(vm, entries.next()??, 1)?)
    } else {
        None
    };
    let result = Object::create_with_premade_shape_for_indexed_elements(vm, realm.new_object_shape());
    result.set_indexed_property_elements_to_undefined(count);
    // SAFETY: Collection is deferred, the result is still private, and
    // neither packed_entry nor primitive key conversion can call out.
    unsafe {
        result.change_indexed_dense_elements(|values| {
            values[0] = first;
            if let Some(second) = second {
                values[1] = second;
                for (offset, slot) in values[2..].iter_mut().enumerate() {
                    *slot = consecutive_entry(vm, entries.next()??, 2 + offset as u32)?;
                }
            }
            Some(result)
        })
    }
}

#[inline]
fn consecutive_entry(vm: &Vm, (key, value): (Value, Value), index: u32) -> Option<Value> {
    if key == Value::from_i32(index as i32)
        || (key.is_string()
            && vm
                .numeric_string_cache()
                .get(index as usize)
                .and_then(|slot| slot.get())
                == Some(key.as_string()))
    {
        return Some(value);
    }
    let key = PropertyKey::from_value_without_coercion(vm, key)?;
    (key.is_number() && key.as_number() == index).then_some(value)
}

/// A repeated sequence of names can go straight into the result slots.
/// Dictionary results share only the descriptors, and only until modified.
fn from_cached_entries(
    vm: &Vm,
    realm: Gc<Realm>,
    defer_gc: &DeferGc<'_>,
    cached: ShapeKey,
    first_key: &PropertyKey,
    first_value: Value,
    mut entries: impl Iterator<Item = Option<(Value, Value)>>,
) -> Option<Gc<Object>> {
    let shape = cached.shape;
    if shape.realm() != realm || shape.dictionary_generation() != cached.dictionary_generation {
        return None;
    }
    shape
        .descriptors
        .get()?
        .with_keys_in_slot_order(shape.property_count(), |keys| {
            if *first_key != keys[0] {
                return None;
            }
            let result = if shape.is_dictionary() {
                realm
                    .new_object_shape()
                    .create_dictionary_transition_with_properties_of(vm, &shape)
            } else {
                shape
            };
            Object::create_with_named_values(vm, defer_gc, result, |index| {
                if index == 0 {
                    return Some(first_value);
                }
                let (key, value) = entries.next()??;
                let matches = if key.is_string() {
                    key.as_string().matches_property_name(vm, &keys[index])
                } else {
                    key.is_symbol() && keys[index] == PropertyKey::from_symbol(key.as_symbol())
                };
                matches.then_some(value)
            })
        })
}

/// A string has one enumerable property for each UTF-16 code unit,
/// followed by the non-enumerable length.
fn descriptors_of_string(vm: &Vm, realm: Gc<Realm>, string: &PrimitiveString) -> Option<Gc<Object>> {
    let count = string.length_in_utf16_code_units();
    if count > crate::runtime::value_storage::MAX_CAPACITY as usize {
        return None;
    }
    let shape = realm
        .new_object_shape()
        .create_put_transition(vm, &NAMES.length, DEFAULT_ATTRIBUTES);
    let result = Object::create_with_premade_shape_for_indexed_elements(vm, shape);
    let descriptors = DescriptorObjects::data(vm, realm);
    if count != 0 {
        result.replace_indices(vm, count, IndexedStorageKind::Packed, |_, values| {
            copy_string_indices(vm, string, values, None);
            for slot in values {
                *slot = descriptors.create_data(*slot, PropertyAttributes::new(Attribute::ENUMERABLE));
            }
        });
    }
    result.initialize_direct(
        0,
        descriptors.create_data(Value::from_f64(count as f64), PropertyAttributes::default()),
    );
    Some(result)
}

/// Object.getOwnPropertyDescriptors when enumerating the keys and reading
/// their descriptors cannot call user code or throw.
pub(crate) fn try_property_descriptors(vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Gc<Object>> {
    if !value.is_object() {
        if value.is_nullish() {
            return None;
        }
        if value.is_string() {
            return descriptors_of_string(vm, realm, &value.as_string());
        }
        return Some(Object::create_with_premade_shape(vm, realm.new_object_shape()));
    }
    let object = value.as_object();
    if object.has_static_placeholders() {
        return None;
    }
    if object.own_property_keys_are_those_of_its_shape() {
        return descriptors_of_named_properties(vm, realm, &object);
    }
    if object.enumerable_own_properties_are_in_storage() {
        return descriptors_of_indices(vm, realm, &object);
    }
    descriptors_of_view(vm, realm, object.typed_array_for_enumeration()?)
}

/// Ordinary indexed objects and typed arrays can share the named property
/// path. Indices always enumerate before the named properties.
fn descriptors_before_indices(vm: &Vm, realm: Gc<Realm>, object: &Object) -> Option<Gc<Object>> {
    if object.shape().property_count() != 0 {
        return descriptors_of_named_properties(vm, realm, object);
    }
    Some(Object::create_with_premade_shape_for_indexed_elements(
        vm,
        realm.new_object_shape(),
    ))
}

/// Copy the values with the same bulk reads as Object.values, then wrap
/// them in place. The view is unshared, so its bounds cannot change.
fn descriptors_of_view(vm: &Vm, realm: Gc<Realm>, view: &TypedArrayBase) -> Option<Gc<Object>> {
    let count = view.enumeration_length();
    if count > crate::runtime::value_storage::MAX_CAPACITY as usize {
        return None;
    }
    let result = descriptors_before_indices(vm, realm, view)?;
    if count != 0 {
        let descriptors = DescriptorObjects::data(vm, realm);
        result.replace_indices(vm, count, IndexedStorageKind::Packed, |defer_gc, values| {
            view.copy_elements_to_values(vm, defer_gc, values);
            for slot in values {
                *slot = descriptors.create_data(*slot, DEFAULT_ATTRIBUTES);
            }
        });
    }
    Some(result)
}

/// An array stores the attributes of all its dense elements in the storage
/// kind. Preserve holes and add the separate length descriptor for arrays.
fn descriptors_of_indices(vm: &Vm, realm: Gc<Realm>, object: &Object) -> Option<Gc<Object>> {
    let descriptors = DescriptorObjects::data(vm, realm);
    let result = if object.has_magical_length_property() {
        let length = object.array_length_property()?;
        let shape = realm
            .new_object_shape()
            .create_put_transition(vm, &NAMES.length, DEFAULT_ATTRIBUTES);
        let result = Object::create_with_premade_shape_for_indexed_elements(vm, shape);
        result.initialize_direct(0, descriptors.create_data(length.value, length.attributes));
        // Length precedes any extra named properties of an array.
        if object.shape().property_count() != 0 {
            add_array_named_descriptors(vm, object, &result)?;
        }
        result
    } else {
        descriptors_before_indices(vm, realm, object)?
    };
    let kind = object.indexed_storage_kind();
    if kind == IndexedStorageKind::Dictionary {
        for (index, entry) in object.indexed_dictionary().entries_in_order(false) {
            let descriptor = crate::runtime::property_descriptor::from_stored_property(vm, entry)?;
            result.indexed_put(index, descriptor, DEFAULT_ATTRIBUTES);
        }
        return Some(result);
    }
    let attributes = kind.dense_attributes();
    let count = object.indexed_packed_element_count() as usize;
    if count != 0 {
        let result_kind = if kind.is_packed() {
            IndexedStorageKind::Packed
        } else {
            IndexedStorageKind::Holey
        };
        result.replace_indices(vm, count, result_kind, |_, slots| {
            // SAFETY: replace_indices defers collection and no code can change the input.
            let values = unsafe { object.dense_indexed_values() };
            for (slot, &value) in slots.iter_mut().zip(values) {
                *slot = if value.is_empty() {
                    Value::EMPTY
                } else {
                    descriptors.create_data(value, attributes)
                };
            }
        });
    }
    Some(result)
}

fn add_array_named_descriptors(vm: &Vm, array: &Object, result: &Object) -> Option<()> {
    DeferGc::scope(vm, |defer_gc| {
        let shape = array.shape();
        let mut properties = defer_gc.cover(Vec::with_capacity(shape.property_count() as usize));
        shape.for_each_property_in_insertion_order(|key, metadata| {
            if !key.is_private() {
                properties.push((key.clone(), metadata));
            }
            core::ops::ControlFlow::Continue(())
        });
        for (key, metadata) in properties.iter() {
            let entry = ValueAndAttributes::new(array.get_direct(metadata.offset), metadata.attributes);
            let descriptor = crate::runtime::property_descriptor::from_stored_property(vm, entry)?;
            result.storage_add(vm, key, ValueAndAttributes::new(descriptor, DEFAULT_ATTRIBUTES));
        }
        Some(())
    })
}

/// Make the result with matching property slots, so each descriptor goes
/// straight into its final position. This never invokes an accessor.
fn descriptors_of_named_properties(vm: &Vm, realm: Gc<Realm>, object: &Object) -> Option<Gc<Object>> {
    let source = object.shape();
    let count = source.property_count();
    if count == 0 {
        return Some(Object::create_with_premade_shape(vm, realm.new_object_shape()));
    }
    // A plain object of this realm can already have the desired shape.
    // A dictionary needs a shape of its own to support independent changes.
    let all_default = source.has_only_default_properties();
    let shape = if all_default && source.is_dictionary() {
        realm
            .new_object_shape()
            .create_dictionary_transition_with_properties_of(vm, &source)
    } else if all_default
        && core::ptr::eq(object.class(), Object::CLASS)
        && !source.is_prototype_shape()
        && !source.is_non_extensible()
        && source.realm() == realm
        && source.prototype() == Some(realm.object_prototype())
    {
        source
    } else {
        source.descriptor_map_shape(vm, realm)?
    };
    let descriptors = DescriptorObjects::data(vm, realm);
    DeferGc::scope(vm, |defer_gc| {
        // SAFETY: Collection is deferred and initialization only reads the input.
        let values = unsafe { object.named_property_values() };
        if all_default {
            // An accessor cannot have the default attributes since those include Writable.
            return Object::create_with_named_values(vm, defer_gc, shape, |offset| {
                Some(descriptors.create_data(values[offset], DEFAULT_ATTRIBUTES))
            });
        }
        let mut accessors = None;
        Object::create_with_named_values(vm, defer_gc, shape, |offset| {
            let value = values[offset];
            let attributes = source.attributes_at_offset(offset as u32)?;
            if value.is_accessor() {
                accessors
                    .get_or_insert_with(|| DescriptorObjects::accessor(vm, realm))
                    .create_accessor(value, attributes)
            } else {
                Some(descriptors.create_data(value, attributes))
            }
        })
    })
}

/// Object.getOwnPropertyDescriptor when looking up the property and making
/// its descriptor require no user code, lazy initialization or new shapes.
#[inline]
pub(crate) fn try_own_property_descriptor_without_running_code(vm: &Vm, receiver: Value, key: Value) -> Option<Value> {
    if key.is_object() || receiver.is_nullish() {
        return None;
    }
    if !receiver.is_object() && !receiver.is_string() {
        return Some(Value::UNDEFINED);
    }
    let key = match PropertyKey::from_value_without_coercion(vm, key) {
        Some(key) => key,
        None => key.to_property_key(vm).ok()?,
    };
    let entry = if receiver.is_object() {
        let object = receiver.as_object();
        if object.has_ordinary_get_own_property_for(&key) {
            // A static placeholder is a shared accessor, so from_stored_property
            // already declines it when it occupies the requested slot.
            let Some(entry) = object.stored_property(&key) else {
                return Some(Value::UNDEFINED);
            };
            entry
        } else if key == NAMES.length {
            object.array_length_property()?
        } else if key.is_number() {
            let view = object.typed_array_for_enumeration()?;
            let index = CanonicalIndex::new(CanonicalIndexType::Index, key.as_number());
            let value = typed_array_get_element(vm, view, index);
            if value.is_undefined() {
                return Some(Value::UNDEFINED);
            }
            ValueAndAttributes::new(value, DEFAULT_ATTRIBUTES)
        } else {
            return None;
        }
    } else {
        // Only a String wrapper has any own properties.
        if !receiver.primitive_has_own_property(&key, false) {
            return Some(Value::UNDEFINED);
        }
        let string = receiver.as_string();
        if key.is_number() {
            ValueAndAttributes::new(
                Value::from_string(PrimitiveString::create_from_code_unit(
                    vm,
                    string.code_unit_at(key.as_number() as usize),
                )),
                PropertyAttributes::new(Attribute::ENUMERABLE),
            )
        } else {
            ValueAndAttributes::new(
                Value::from_f64(string.length_in_utf16_code_units() as f64),
                PropertyAttributes::default(),
            )
        }
    };
    crate::runtime::property_descriptor::from_stored_property(vm, entry)
}

/// Object.values and Object.entries when the enumerable own properties are data properties in storage.
/// Both operations read the same properties. Specialize the copy loop
/// so Object.values can move contiguous runs without constructing pairs.
fn values_from_storage<const ENTRIES: bool>(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) -> Option<Value> {
    let (indices, view) = object.enumerable_indices::<true>()?;
    let shape = object.shape();
    if !ENTRIES
        && view.is_none()
        && (object.indexed_storage_kind() == IndexedStorageKind::None || object.indexed_storage_kind().is_packed())
        && shape.has_default_string_properties_in_order()
    {
        let array = Array::create_with_elements(vm, realm, |defer_gc| object.packed_property_values(vm, defer_gc));
        return Some(Value::from_object(array));
    }
    let pair = |key, value| Value::from_object(Array::create_pair(vm, realm, key, value));
    let array = Array::create_with_elements(vm, realm, |defer_gc| {
        let offsets = (!shape.has_default_string_properties_in_order()).then(|| shape.enumerable_string_offsets(vm));
        // Copy the named keys before allocating pairs. Collection stays deferred until
        // the result array owns all of them.
        let kind = if ENTRIES {
            PropertyKind::KeyAndValue
        } else {
            PropertyKind::Value
        };
        let mut elements = if ENTRIES {
            shape.with_own_keys(vm, |_, keys, _| {
                NewElements::packed_with_prefix(vm, defer_gc, indices, &[keys])
            })
        } else {
            let named = offsets
                .as_ref()
                .map_or(shape.property_count() as usize, |plan| plan.offsets.len());
            NewElements::allocate(vm, defer_gc, indices + named)
        };
        let (indexed, named) = elements.values_mut(defer_gc).split_at_mut(indices);
        if !indexed.is_empty() {
            if !copy_dense_values(vm, defer_gc, &object, view, indexed) {
                fill_sparse_indices(vm, realm, &object, indexed, kind, true);
            } else if ENTRIES {
                for (index, slot) in indexed.iter_mut().enumerate() {
                    *slot = pair(index_string(vm, index as u32), *slot);
                }
            }
        }
        if named.is_empty() {
            return elements;
        }
        // SAFETY: Collection is deferred, and the fresh pairs and result
        // array do not alias the object's named properties.
        let source = unsafe { object.named_property_values() };
        if let Some(plan) = offsets {
            debug_assert_eq!(named.len(), plan.offsets.len());
            for (slot, &offset) in named.iter_mut().zip(&plan.offsets) {
                let value = source[offset as usize];
                *slot = if ENTRIES { pair(*slot, value) } else { value };
            }
        } else if ENTRIES {
            debug_assert_eq!(named.len(), source.len());
            for (slot, &value) in named.iter_mut().zip(source) {
                *slot = pair(*slot, value);
            }
        } else {
            named.copy_from_slice(source);
        }
        elements
    });
    Some(Value::from_object(array))
}

/// Pack the keys or values of four slots into the start of a vector. Shuffle
/// both halves together so AVX2 can use a single variable permutation.
#[inline(always)]
fn copy_present_slots(vm: &Vm, mut values: &[Value], mut output: &mut [Value], kind: PropertyKind) {
    use wide::{u32x8, u64x4};

    // Each bit in the table index stands for one hole.
    const SHUFFLES: [u32x8; 16] = {
        let mut table = [u32x8::ZERO; 16];
        let mut holes = 0;
        while holes < table.len() {
            let mut indices = [0; 8];
            let mut source = 0;
            let mut destination = 0;
            while source < 4 {
                if holes & (1 << source) == 0 {
                    indices[destination] = 2 * source;
                    indices[destination + 1] = 2 * source + 1;
                    destination += 2;
                }
                source += 1;
            }
            table[holes] = u32x8::from_array(indices);
            holes += 1;
        }
        table
    };

    let length = values.len();
    // Store full vectors while there is room. The next store overwrites
    // any trailing lanes that did not correspond to a present element.
    while let Some((batch, rest)) = values.split_first_chunk::<4>()
        && let Some(destination) = output.first_chunk_mut::<4>()
    {
        let bits = u64x4::from_array(batch.map(Value::to_raw));
        let holes = bits.simd_eq(Value::EMPTY.to_raw()).to_bitmask();
        let candidates = if kind == PropertyKind::Key {
            // The cache is weak. Only the present indices need a cached string.
            if holes == 0xf {
                values = rest;
                continue;
            }
            let batch_index = (length - values.len()) / 4;
            let Some(slots) = vm.numeric_string_cache().as_chunks::<4>().0.get(batch_index) else {
                break;
            };
            let strings = cached_index_strings(slots);
            let strings = u64x4::from_array(strings.map(Value::to_raw));
            if strings.simd_eq(Value::EMPTY.to_raw()).to_bitmask() & !holes != 0 {
                break;
            }
            strings
        } else {
            bits
        };
        let halves = bytemuck::cast::<_, u32x8>(candidates);
        let packed = bytemuck::cast::<_, u64x4>(halves.shuffle(SHUFFLES[holes as usize]));
        *destination = packed.to_array().map(Value::from_bits);
        output = &mut output[4 - holes.count_ones() as usize..];
        values = rest;
    }
    let start = length - values.len();
    for (offset, &value) in values.iter().enumerate() {
        if output.is_empty() {
            break;
        }
        if kind == PropertyKind::Value {
            output[0] = value;
        } else if !value.is_empty() {
            output[0] = index_string(vm, (start + offset) as u32);
        }
        output = &mut output[usize::from(!value.is_empty())..];
    }
    debug_assert!(output.is_empty());
}

/// Fill the indexed prefix of a key, value or entry list with gaps in its indices.
#[inline(always)]
fn fill_sparse_indices(
    vm: &Vm,
    realm: Gc<Realm>,
    object: &Object,
    output: &mut [Value],
    kind: PropertyKind,
    enumerable_only: bool,
) {
    if kind != PropertyKind::KeyAndValue && object.indexed_storage_kind() != IndexedStorageKind::Dictionary {
        // SAFETY: Collection is deferred, and the fresh output storage is distinct from the source.
        let values = unsafe { object.dense_indexed_values() };
        copy_present_slots(vm, values, output, kind);
        return;
    }
    let mut slots = output.iter_mut();
    let mut emit = |index, value| {
        *slots.next().expect("counted the index") = match kind {
            PropertyKind::Key => index_string(vm, index),
            PropertyKind::Value => value,
            PropertyKind::KeyAndValue => {
                Value::from_object(Array::create_pair(vm, realm, index_string(vm, index), value))
            }
        };
    };
    if object.indexed_storage_kind() == IndexedStorageKind::Dictionary {
        for (index, entry) in object.indexed_dictionary().entries_in_order(enumerable_only) {
            emit(index, entry.value);
        }
    } else {
        // SAFETY: Array::create_with_elements defers collection and emitting keys and
        //         pairs cannot modify the source. All present elements are enumerable.
        let values = unsafe { object.dense_indexed_values() };
        let (batches, tail) = values.as_chunks::<8>();
        for (batch_number, batch) in batches.iter().enumerate() {
            let bits = wide::u64x8::from_array(batch.map(Value::to_raw));
            let mut present = !(bits.simd_eq(Value::EMPTY.to_raw()).to_bitmask() as u8);
            while present != 0 {
                let lane = present.trailing_zeros() as usize;
                emit((batch_number * 8 + lane) as u32, batch[lane]);
                present &= present - 1;
            }
        }
        for (index, &value) in tail.iter().enumerate() {
            if !value.is_empty() {
                emit((batches.len() * 8 + index) as u32, value);
            }
        }
    }
    debug_assert_eq!(slots.len(), 0);
}

fn copy_dense_values(
    vm: &Vm,
    defer_gc: &DeferGc<'_>,
    object: &Object,
    view: Option<&TypedArrayBase>,
    indexed: &mut [Value],
) -> bool {
    if let Some(view) = view {
        view.copy_elements_to_values(vm, defer_gc, indexed);
        true
    } else {
        object.copy_dense_indexed_values(indexed)
    }
}
