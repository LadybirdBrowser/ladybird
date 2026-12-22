/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use core::ops::ControlFlow;

use crate::gc::class::{GcCell, define_cell};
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
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, Must, ThrowCompletionOr};
use crate::runtime::descriptor_array::PropertyMetadata;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::get_iterator_values;
use crate::runtime::native_function::{NativeFunction, define_native_function_class, raw_native};
use crate::runtime::object::{
    CopyPropertiesWith, IndexedStorageKind, IntegrityLevel, PropertyKind, ShouldThrowExceptions,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::{from_property_descriptor, to_property_descriptor};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::value::same_value;
use crate::utf16::utf16_formatted;

#[repr(C)]
#[derive(Trace)]
pub struct ObjectConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    ObjectConstructor,
    initialize: ObjectConstructor::initialize,
    call: ObjectConstructor::call,
    construct: ObjectConstructor::construct
);

pub(crate) static IS_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is);
pub(crate) static KEYS_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::keys);
pub(crate) static VALUES_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::values);
pub(crate) static ENTRIES_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::entries);
pub(crate) static HAS_OWN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::has_own);
pub(crate) static GET_PROTOTYPE_OF_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_prototype_of);
pub(crate) static CREATE_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::object_create);
pub(crate) static IS_EXTENSIBLE_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_extensible);
pub(crate) static IS_FROZEN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_frozen);
pub(crate) static IS_SEALED_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::is_sealed);
pub(crate) static ASSIGN_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::assign);
pub(crate) static DEFINE_PROPERTY_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectConstructor::define_property);
pub(crate) static GET_OWN_PROPERTY_NAMES_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_names);
pub(crate) static GET_OWN_PROPERTY_SYMBOLS_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_symbols);
pub(crate) static GET_OWN_PROPERTY_DESCRIPTOR_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectConstructor::get_own_property_descriptor);

impl ObjectConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ObjectConstructor> {
        realm.create_object(vm, |_| ObjectConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.Object.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;

        // 20.1.2.21 Object.prototype, https://tc39.es/ecma262/#sec-object.prototype
        object.define_direct_property(
            vm,
            &names.prototype,
            Value::from_object(realm.object_prototype()),
            PropertyAttributes::new(0),
        );

        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        let define_native_function = |property_key: &PropertyKey, function, length| {
            object.define_native_function(vm, realm, property_key, function, length, attr, None);
        };
        define_native_function(&names.defineProperty, DEFINE_PROPERTY_FUNCTION, 3);
        define_native_function(
            &names.defineProperties,
            raw_native!(ObjectConstructor::define_properties),
            2,
        );
        define_native_function(&names.is, IS_FUNCTION, 2);
        define_native_function(&names.getOwnPropertyDescriptor, GET_OWN_PROPERTY_DESCRIPTOR_FUNCTION, 2);
        define_native_function(
            &names.getOwnPropertyDescriptors,
            raw_native!(ObjectConstructor::get_own_property_descriptors),
            1,
        );
        define_native_function(&names.getOwnPropertyNames, GET_OWN_PROPERTY_NAMES_FUNCTION, 1);
        define_native_function(&names.getOwnPropertySymbols, GET_OWN_PROPERTY_SYMBOLS_FUNCTION, 1);
        define_native_function(&names.getPrototypeOf, GET_PROTOTYPE_OF_FUNCTION, 1);
        define_native_function(&names.groupBy, raw_native!(ObjectConstructor::group_by), 2);
        define_native_function(
            &names.setPrototypeOf,
            raw_native!(ObjectConstructor::set_prototype_of),
            2,
        );
        define_native_function(&names.isExtensible, IS_EXTENSIBLE_FUNCTION, 1);
        define_native_function(&names.isFrozen, IS_FROZEN_FUNCTION, 1);
        define_native_function(&names.isSealed, IS_SEALED_FUNCTION, 1);
        define_native_function(
            &names.preventExtensions,
            raw_native!(ObjectConstructor::prevent_extensions),
            1,
        );
        define_native_function(&names.freeze, raw_native!(ObjectConstructor::freeze), 1);
        define_native_function(&names.fromEntries, raw_native!(ObjectConstructor::from_entries), 1);
        define_native_function(&names.seal, raw_native!(ObjectConstructor::seal), 1);
        define_native_function(&names.keys, KEYS_FUNCTION, 1);
        define_native_function(&names.values, VALUES_FUNCTION, 1);
        define_native_function(&names.entries, ENTRIES_FUNCTION, 1);
        define_native_function(&names.create, CREATE_FUNCTION, 2);
        define_native_function(&names.hasOwn, HAS_OWN_FUNCTION, 2);
        define_native_function(&names.assign, ASSIGN_FUNCTION, 2);

        object.define_direct_property(
            vm,
            &names.length,
            Value::from_i32(1),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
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
            if next_source.is_nullish() {
                continue;
            }

            // i. Let from be ! ToObject(nextSource).
            let from = next_source.to_object(vm).must();

            // OPTIMIZATION: An ordinary object takes a copy of the properties of an ordinary source in one go.
            if to.copy_properties_in_one_go(vm, &from, CopyPropertiesWith::Set) {
                continue;
            }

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
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Let entryList be ? EnumerableOwnProperties(obj, key+value).
        if let Some(entries) = try_values_from_shape(vm, object, PropertyKind::KeyAndValue) {
            return Ok(entries);
        }
        let name_list = object.enumerable_own_property_names(vm, PropertyKind::KeyAndValue)?;

        // 3. Return CreateArrayFromList(entryList).
        Ok(Value::from_object(Array::create_from_list(vm, realm, &name_list)))
    }

    // 20.1.2.6 Object.freeze ( O ), https://tc39.es/ecma262/#sec-object.freeze
    fn freeze(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return O.
        if !argument.is_object() {
            return Ok(argument);
        }

        // 2. Let status be ? SetIntegrityLevel(O, frozen).
        let status = argument.as_object().set_integrity_level(vm, IntegrityLevel::Frozen)?;

        // 3. If status is false, throw a TypeError exception.
        if !status {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectFreezeFailed, &[]);
        }

        // 4. Return O.
        Ok(argument)
    }

    // 20.1.2.7 Object.fromEntries ( iterable ), https://tc39.es/ecma262/#sec-object.fromentries
    fn from_entries(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Perform ? RequireObjectCoercible(iterable).
        let iterable = require_object_coercible(vm, vm.argument(0))?;

        // 2. Let obj be OrdinaryObjectCreate(%Object.prototype%).
        let object = Object::create(vm, realm, Some(realm.object_prototype()));

        // 3. Assert: obj is an extensible ordinary object with no own properties.

        // 4. Let closure be a new Abstract Closure with parameters (key, value) that captures obj and performs the following steps when called:
        // 5. Let adder be CreateBuiltinFunction(closure, 2, "", « »).
        // 6. Return ? AddEntriesFromIterable(obj, iterable, adder).
        let add_entry = |iterator_value: Value| -> ThrowCompletionOr<()> {
            if !iterator_value.is_object() {
                return vm.throw_completion(
                    ErrorKind::TypeError,
                    ErrorType::NotAnObject,
                    &[&utf16_formatted("Iterator value {}", &[&iterator_value])],
                );
            }

            let key = iterator_value.as_object().get(vm, &PropertyKey::from(0))?;
            let value = iterator_value.as_object().get(vm, &PropertyKey::from(1))?;

            // a. Let propertyKey be ? ToPropertyKey(key).
            let property_key = key.to_property_key(vm)?;

            // b. Perform ! CreateDataPropertyOrThrow(obj, propertyKey, value).
            object.create_data_property_or_throw(vm, &property_key, value).must();

            // c. Return undefined.
            Ok(())
        };
        get_iterator_values(vm, iterable, |iterator_value| {
            add_entry(iterator_value).err().map(Completion::from)
        })
        .into_throw_completion_or()?;

        Ok(Value::from_object(object))
    }

    // 20.1.2.8 Object.getOwnPropertyDescriptor ( O, P ), https://tc39.es/ecma262/#sec-object.getownpropertydescriptor
    fn get_own_property_descriptor(vm: &Vm) -> ThrowCompletionOr<Value> {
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
        let object = vm.argument(0).to_object(vm)?;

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
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Return CreateArrayFromList(? GetOwnPropertyKeys(O, string)).
        if vm.argument(0).is_object()
            && let Some(names) = try_own_property_keys_without_running_code(
                vm,
                realm,
                vm.argument(0).as_object(),
                OwnPropertyKeyTypes::String,
            )
        {
            return Ok(names);
        }
        let keys = get_own_property_keys(vm, vm.argument(0), GetOwnPropertyKeysType::String)?;
        Ok(Value::from_object(Array::create_from_list(vm, realm, &keys)))
    }

    // 20.1.2.11 Object.getOwnPropertySymbols ( O ), https://tc39.es/ecma262/#sec-object.getownpropertysymbols
    fn get_own_property_symbols(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Return CreateArrayFromList(? GetOwnPropertyKeys(O, symbol)).
        if vm.argument(0).is_object()
            && let Some(symbols) = try_own_property_keys_without_running_code(
                vm,
                realm,
                vm.argument(0).as_object(),
                OwnPropertyKeyTypes::Symbol,
            )
        {
            return Ok(symbols);
        }
        let keys = get_own_property_keys(vm, vm.argument(0), GetOwnPropertyKeysType::Symbol)?;
        Ok(Value::from_object(Array::create_from_list(vm, realm, &keys)))
    }

    // 20.1.2.12 Object.getPrototypeOf ( O ), https://tc39.es/ecma262/#sec-object.getprototypeof
    fn get_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Return ? obj.[[GetPrototypeOf]]().
        Ok(object
            .internal_get_prototype_of(vm)?
            .map_or(Value::NULL, Value::from_object))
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
            object
                .create_data_property_or_throw(vm, &groups.key(index), Value::from_object(elements))
                .must();
        }

        // 4. Return obj.
        Ok(Value::from_object(object))
    }

    // 20.1.2.14 Object.hasOwn ( O, P ), https://tc39.es/ecma262/#sec-object.hasown
    fn has_own(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Let key be ? ToPropertyKey(P).
        let key = vm.argument(1).to_property_key(vm)?;

        // 3. Return ? HasOwnProperty(obj, key).
        Ok(Value::from_bool(object.has_own_property(vm, &key)?))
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

    // 20.1.2.17 Object.isFrozen ( O ), https://tc39.es/ecma262/#sec-object.isfrozen
    fn is_frozen(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return true.
        if !argument.is_object() {
            return Ok(Value::TRUE);
        }

        // 2. Return ? TestIntegrityLevel(O, frozen).
        Ok(Value::from_bool(
            argument.as_object().test_integrity_level(vm, IntegrityLevel::Frozen)?,
        ))
    }

    // 20.1.2.18 Object.isSealed ( O ), https://tc39.es/ecma262/#sec-object.issealed
    fn is_sealed(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return true.
        if !argument.is_object() {
            return Ok(Value::TRUE);
        }

        // 2. Return ? TestIntegrityLevel(O, sealed).
        Ok(Value::from_bool(
            argument.as_object().test_integrity_level(vm, IntegrityLevel::Sealed)?,
        ))
    }

    // 20.1.2.19 Object.keys ( O ), https://tc39.es/ecma262/#sec-object.keys
    fn keys(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Let keyList be ? EnumerableOwnProperties(obj, key).
        if let Some(keys) = try_keys_from_shape(vm, realm, object) {
            return Ok(keys);
        }
        let name_list = object.enumerable_own_property_names(vm, PropertyKind::Key)?;

        // 3. Return CreateArrayFromList(keyList).
        Ok(Value::from_object(Array::create_from_list(vm, realm, &name_list)))
    }

    // 20.1.2.20 Object.preventExtensions ( O ), https://tc39.es/ecma262/#sec-object.preventextensions
    fn prevent_extensions(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return O.
        if !argument.is_object() {
            return Ok(argument);
        }

        // 2. Let status be ? O.[[PreventExtensions]]().
        let status = argument.as_object().internal_prevent_extensions(vm)?;

        // 3. If status is false, throw a TypeError exception.
        if !status {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::ObjectPreventExtensionsReturnedFalse,
                &[],
            );
        }

        // 4. Return O.
        Ok(argument)
    }

    // 20.1.2.22 Object.seal ( O ), https://tc39.es/ecma262/#sec-object.seal
    fn seal(vm: &Vm) -> ThrowCompletionOr<Value> {
        let argument = vm.argument(0);

        // 1. If O is not an Object, return O.
        if !argument.is_object() {
            return Ok(argument);
        }

        // 2. Let status be ? SetIntegrityLevel(O, sealed).
        let status = argument.as_object().set_integrity_level(vm, IntegrityLevel::Sealed)?;

        // 3. If status is false, throw a TypeError exception.
        if !status {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectSealFailed, &[]);
        }

        // 4. Return O.
        Ok(argument)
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
        let realm = vm.current_realm().expect("a native function runs in a realm");

        // 1. Let obj be ? ToObject(O).
        let object = vm.argument(0).to_object(vm)?;

        // 2. Let valueList be ? EnumerableOwnProperties(obj, value).
        if let Some(values) = try_values_from_shape(vm, object, PropertyKind::Value) {
            return Ok(values);
        }
        let name_list = object.enumerable_own_property_names(vm, PropertyKind::Value)?;

        // 3. Return CreateArrayFromList(valueList).
        Ok(Value::from_object(Array::create_from_list(vm, realm, &name_list)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GetOwnPropertyKeysType {
    String,
    Symbol,
}

// 20.1.2.11.1 GetOwnPropertyKeys ( O, type ), https://tc39.es/ecma262/#sec-getownpropertykeys
fn get_own_property_keys(
    vm: &Vm,
    value: Value,
    key_type: GetOwnPropertyKeysType,
) -> ThrowCompletionOr<MarkedVec<'_, Value>> {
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
        if (next_key.is_symbol() && key_type == GetOwnPropertyKeysType::Symbol)
            || (next_key.is_string() && key_type == GetOwnPropertyKeysType::String)
        {
            // i. Append nextKey as the last element of nameList.
            name_list.push(next_key);
        }
    }

    // 5. Return nameList.
    Ok(name_list)
}

/// The types of the own property keys that try_own_property_keys_without_running_code() lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnPropertyKeyTypes {
    String,
    Symbol,
    StringAndSymbol,
}

/// OPTIMIZATION: The own property keys of an object with the ordinary [[OwnPropertyKeys]] are its array indices in
///               ascending order, then the string keys and then the symbol keys of its shape, which the shape keeps as
///               values. Those of an Array have "length" after its array indices. Returns a new array of those of the
///               types `types`, or None, having done nothing, for other objects. This runs no code, so JIT code calls it
///               without a native frame.
#[inline(always)]
pub(crate) fn try_own_property_keys_without_running_code(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
    types: OwnPropertyKeyTypes,
) -> Option<Value> {
    if !object.has_ordinary_own_property_keys() {
        // NB: Only Arrays have a magical length, which is the cheaper test of the two.
        if !(object.has_magical_length_property() && object.is_array_exotic_object()) {
            return None;
        }
        if types != OwnPropertyKeyTypes::Symbol {
            return Some(own_property_keys_with_index_keys(vm, realm, object, types));
        }
    } else if types != OwnPropertyKeyTypes::Symbol && object.indexed_storage_kind() != IndexedStorageKind::None {
        return Some(own_property_keys_with_index_keys(vm, realm, object, types));
    }
    let array = Array::create(vm, realm, 0, None).must();
    with_own_shape_keys(vm, object, types, |parts| {
        array.set_packed_indexed_property_elements_from_parts(parts);
    });
    Some(Value::from_object(array))
}

/// As above, for an object with indexed properties or an Array, whose keys come first.
#[inline(never)]
fn own_property_keys_with_index_keys(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
    types: OwnPropertyKeyTypes,
) -> Value {
    // NB: Making the index keys allocates, so they are made before the shape lends its keys.
    let push_index_key = |keys: &MarkedVec<Value>, index: u32| {
        keys.push(Value::from_string(PrimitiveString::create_from_unsigned_integer(
            vm,
            u64::from(index),
        )));
    };
    let keys;
    if object.indexed_storage_kind() == IndexedStorageKind::Packed {
        let count = object.indexed_packed_element_count();
        keys = MarkedVec::with_capacity(vm, count as usize + 1);
        for index in 0..count {
            push_index_key(&keys, index);
        }
    } else {
        keys = MarkedVec::new(vm);
        for index in object.indexed_indices() {
            push_index_key(&keys, index);
        }
    }
    // NB: The [[OwnPropertyKeys]] of an Array lists "length" after the array indices.
    if object.has_magical_length_property() && object.is_array_exotic_object() {
        keys.push(Value::from_string(PrimitiveString::create_from_fly_string(
            vm,
            NAMES.length.as_string(),
        )));
    }
    with_own_shape_keys(vm, object, types, |parts| {
        for part in parts {
            keys.extend_from_slice(part);
        }
    });
    let array = Array::create(vm, realm, 0, None).must();
    array.set_packed_indexed_property_elements(&keys.values());
    Value::from_object(array)
}

/// Calls `callback` with the keys of the types `types` of the shape of `object`, as lists one after the other. The
/// callback must not allocate cells.
#[inline(always)]
fn with_own_shape_keys<R>(
    vm: &Vm,
    object: Gc<Object>,
    types: OwnPropertyKeyTypes,
    callback: impl FnOnce(&[&[Value]]) -> R,
) -> R {
    object
        .shape()
        .with_own_keys(vm, |string_keys, _, symbol_keys| match types {
            OwnPropertyKeyTypes::String => callback(&[string_keys]),
            OwnPropertyKeyTypes::Symbol => callback(&[symbol_keys]),
            OwnPropertyKeyTypes::StringAndSymbol => callback(&[string_keys, symbol_keys]),
        })
}

/// The steps of Object.defineProperty(target, key, attributes) and Reflect.defineProperty(target, key, attributes) after
/// their check that the target is an object, where they run no code and throw nothing other than the TypeError of
/// Object.defineProperty for a property it cannot define: the key is a string or a symbol, and not an array index,
/// the fields of the attributes are found without running code (see to_property_descriptor_without_running_code()),
/// the target has the ordinary internal methods for the key (see has_ordinary_own_property_methods_for()) and no
/// intrinsic accessors, so they run no code, and the property is no accessor whose functions were not made yet, so
/// they make none. Returns whether [[DefineOwnProperty]]
/// defined the property, or None, having done nothing, where the steps need more. This runs no code, so JIT code calls
/// it without a native frame.
#[cfg(feature = "jit")]
pub(crate) fn try_define_property_without_running_code(
    vm: &Vm,
    target: Gc<Object>,
    key: Value,
    attributes: Value,
) -> Option<bool> {
    // NB: Properties that wait for their values, and intrinsic accessors, make their values when [[GetOwnProperty]]
    //     reads them.
    if !(key.is_string() || key.is_symbol()) || !attributes.is_object() || target.has_intrinsic_accessors() {
        return None;
    }
    // NB: ToPropertyKey of a string or a symbol runs no code.
    let key = key.to_property_key(vm).ok().filter(|key| !key.is_number())?;
    if !target.has_ordinary_own_property_methods_for(&key) {
        return None;
    }
    let mut descriptor =
        crate::runtime::property_descriptor::to_property_descriptor_without_running_code(&attributes.as_object())?;
    // NB: The storage of the target decides what its [[GetOwnProperty]] gives for the key. Making the functions of a
    //     native accessor is left to the builtin.
    let current = target.ordinary_get_own_property_making_nothing(vm, &key)?;
    // NB: The ordinary [[IsExtensible]] and [[DefineOwnProperty]] never throw, and ValidateAndApplyPropertyDescriptor
    //     changes nothing where it returns false.
    Some(
        target
            .internal_define_own_property(vm, &key, &mut descriptor, Some(&current))
            .must(),
    )
}

/// Object.getOwnPropertyDescriptor(object, key) for an object, where the steps run no code and make no shape: the key
/// is no object, the object has the ordinary internal methods for the key (see has_ordinary_own_property_methods_for())
/// and no intrinsic accessors, the property is no accessor whose functions were not made yet, and the current realm has
/// made the shape of the descriptor object (see from_property_descriptor_with_premade_shape()). None otherwise, having
/// done nothing. JIT code calls this without a native frame.
#[cfg(feature = "jit")]
pub(crate) fn try_own_property_descriptor_without_running_code(
    vm: &Vm,
    object: Gc<Object>,
    key: Value,
) -> Option<Value> {
    if key.is_object() || object.has_intrinsic_accessors() {
        return None;
    }
    // NB: ToPropertyKey of a primitive runs no code.
    let key = key.to_property_key(vm).ok()?;
    if !object.has_ordinary_own_property_methods_for(&key) {
        return None;
    }
    // NB: The storage of the object decides what its [[GetOwnProperty]] gives for the key. Making the functions of a
    //     native accessor is left to the builtin.
    let descriptor = object.ordinary_get_own_property_making_nothing(vm, &key)?;
    crate::runtime::property_descriptor::from_property_descriptor_with_premade_shape(vm, &descriptor)
}

/// Returns a fresh array of enumerable string keys when the shape supplies all own keys.
/// This path can also run without a native frame in JIT code since it never calls user code.
pub(crate) fn try_keys_from_shape(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) -> Option<Value> {
    if !object.own_property_keys_are_those_of_its_shape() {
        return None;
    }
    let array = Array::create(vm, realm, 0, None).must();
    object.shape().with_own_keys(vm, |_, enumerable_keys, _| {
        array.set_packed_indexed_property_elements(enumerable_keys);
    });
    Some(Value::from_object(array))
}

/// Returns a fresh array of the enumerable string-keyed values (for `PropertyKind::Value`) or of [key, value] entries
/// (for `PropertyKind::KeyAndValue`) when the shape supplies all own keys and the storage their values, none of which is
/// an accessor, so that Get of each of them reads its slot. Returns None, having done nothing, otherwise. This path can
/// also run without a native frame in JIT code since it never calls user code.
// NB: Inlined, so that the builtins that try it first decline at the cheapest tests without a call.
#[inline]
pub(crate) fn try_values_from_shape(vm: &Vm, object: Gc<Object>, kind: PropertyKind) -> Option<Value> {
    // NB: Only data properties are read without running code. Cheapest tests first: arrays and other objects with
    //     indexed properties fail the first, and objects with an accessor in a slot or a dictionary shape the second,
    //     as for the bulk copy of Object.assign.
    if object.indexed_storage_kind() != IndexedStorageKind::None || object.named_properties_may_have_accessor() {
        return None;
    }
    values_from_shape(vm, object, kind)
}

#[inline(never)]
fn values_from_shape(vm: &Vm, object: Gc<Object>, kind: PropertyKind) -> Option<Value> {
    debug_assert!(kind != PropertyKind::Key);
    if !object.own_property_values_are_in_storage() {
        return None;
    }
    let shape = object.shape();
    let realm = vm.current_realm().expect("a native function runs in a realm");
    let is_enumerable_string_key = |property_key: &PropertyKey, metadata: PropertyMetadata| {
        property_key.is_string() && metadata.attributes.is_enumerable()
    };

    // NB: Room for the values, and for Object.entries also for the keys after them.
    let capacity = shape.property_count() as usize * if kind == PropertyKind::KeyAndValue { 2 } else { 1 };
    let values = MarkedVec::with_capacity(vm, capacity);
    shape.for_each_property_in_insertion_order(|property_key, metadata| {
        if is_enumerable_string_key(property_key, metadata) {
            values.push(object.get_direct(metadata.offset));
        }
        ControlFlow::Continue(())
    });
    if kind == PropertyKind::KeyAndValue {
        // NB: The shape keeps its enumerable string keys in the same order. Its callback must not allocate cells, so
        //     copy the keys out first, after the values in the same list, which the collector visits and which has
        //     room for them, and make the entries after it returns.
        let count = values.len();
        shape.with_own_keys(vm, |_, enumerable_keys, _| values.extend_from_slice(enumerable_keys));
        assert_eq!(values.len(), 2 * count, "there is a value for every enumerable key");
        for index in 0..count {
            let key = values.get(count + index).expect("the keys follow the values");
            let value = values.get(index).expect("the index is within the values");
            values.set(index, Value::from_object(Array::create_from(vm, realm, &[key, value])));
        }
        values.resize(count, Value::UNDEFINED);
    }
    Some(Value::from_object(Array::create_from_list(vm, realm, &values)))
}
