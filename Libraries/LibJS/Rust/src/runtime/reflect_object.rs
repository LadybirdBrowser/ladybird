/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::bytecode::property_access::get_by_value_with_keyed_cache;
use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::slow_paths::feedback::record_forwarded_call_from_native;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::feedback::CallFeedbackForwarding;
use crate::layout::function_object::RawNativeFunction;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{construct, length_of_array_like, throw_if_too_many_arguments};
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_prototype::{call_with_array_like, is_native_function, with_list_from_array_like};
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyLookupPhase, define_object_class,
};
use crate::runtime::object_constructor::{OwnPropertyKeyTypes, try_own_property_keys_without_running_code};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::{from_property_descriptor, to_property_descriptor};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;

#[repr(C)]
#[derive(Trace)]
pub struct ReflectObject {
    base: Object,
}

define_object_class!(ReflectObject, extends: [Object], methods: {
    initialize: ReflectObject::initialize,
    ..ORDINARY_OBJECT_METHODS
});

pub(crate) static APPLY_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::apply);
pub(crate) static CONSTRUCT_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::construct);
pub(crate) static GET_PROTOTYPE_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::get_prototype_of);
pub(crate) static HAS_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::has);
pub(crate) static GET_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::get);
pub(crate) static IS_EXTENSIBLE_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::is_extensible);
pub(crate) static DEFINE_PROPERTY_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::define_property);
pub(crate) static OWN_KEYS_FUNCTION: RawNativeFunctionPointer = raw_native!(ReflectObject::own_keys);

impl ReflectObject {
    /// Whether the function is Reflect.apply (of any realm).
    pub fn is_apply_function(vm: &Vm, function: &RawNativeFunction) -> bool {
        is_native_function(vm, function, APPLY_FUNCTION)
    }

    /// Whether the function is Reflect.construct (of any realm).
    pub fn is_construct_function(vm: &Vm, function: &RawNativeFunction) -> bool {
        is_native_function(vm, function, CONSTRUCT_FUNCTION)
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ReflectObject> {
        realm.create_object(vm, |_| ReflectObject {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        let define_native_function = |property_key: &PropertyKey, function, length| {
            object.define_native_function(vm, realm, property_key, function, length, attr, None);
        };
        define_native_function(&names.apply, APPLY_FUNCTION, 3);
        define_native_function(&names.construct, CONSTRUCT_FUNCTION, 2);
        define_native_function(&names.defineProperty, DEFINE_PROPERTY_FUNCTION, 3);
        define_native_function(&names.deleteProperty, raw_native!(ReflectObject::delete_property), 2);
        define_native_function(&names.get, GET_FUNCTION, 2);
        define_native_function(
            &names.getOwnPropertyDescriptor,
            raw_native!(ReflectObject::get_own_property_descriptor),
            2,
        );
        define_native_function(&names.getPrototypeOf, GET_PROTOTYPE_OF_FUNCTION, 1);
        define_native_function(&names.has, HAS_FUNCTION, 2);
        define_native_function(&names.isExtensible, IS_EXTENSIBLE_FUNCTION, 1);
        define_native_function(&names.ownKeys, OWN_KEYS_FUNCTION, 1);
        define_native_function(
            &names.preventExtensions,
            raw_native!(ReflectObject::prevent_extensions),
            1,
        );
        define_native_function(&names.set, raw_native!(ReflectObject::set), 3);
        define_native_function(&names.setPrototypeOf, raw_native!(ReflectObject::set_prototype_of), 2);

        // 28.1.14 Reflect [ @@toStringTag ], https://tc39.es/ecma262/#sec-reflect-@@tostringtag
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Value::from_string(PrimitiveString::create_from_fly_string(vm, names.Reflect.as_string())),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 28.1.1 Reflect.apply ( target, thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-reflect.apply
    fn apply(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let this_argument = vm.argument(1);
        let arguments_list = vm.argument(2);

        // 1. If IsCallable(target) is false, throw a TypeError exception.
        if !target.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&target]);
        }

        // 2. Let args be ? CreateListFromArrayLike(argumentsList).
        // 3. Perform PrepareForTailCall().
        // 4. Return ? Call(target, thisArgument, args).
        // NB: Function.prototype.apply takes the same steps for an argument list that is an object, and records the
        //     call it forwards for the JIT.
        call_with_array_like(vm, target, this_argument, arguments_list)
    }

    // 28.1.2 Reflect.construct ( target, argumentsList [ , newTarget ] ), https://tc39.es/ecma262/#sec-reflect.construct
    fn construct(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let arguments_list = vm.argument(1);
        let mut new_target = vm.argument(2);

        // 1. If IsConstructor(target) is false, throw a TypeError exception.
        if !target.is_constructor() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&target]);
        }

        // 2. If newTarget is not present, set newTarget to target.
        if vm.argument_count() < 3 {
            new_target = target;
        }
        // 3. Else if IsConstructor(newTarget) is false, throw a TypeError exception.
        else if !new_target.is_constructor() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&new_target]);
        }

        // 4. Let args be ? CreateListFromArrayLike(argumentsList).
        if !arguments_list.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&arguments_list]);
        }
        let array_like = arguments_list.as_object();
        let length = length_of_array_like(vm, &array_like)?;
        throw_if_too_many_arguments(vm, length)?;
        // NB: JIT code constructs ECMAScript functions through the runtime where the call feedback says the site
        //     forwards to one. Their flag is one load, so other constructs pay no walk of their classes for it.
        if new_target == target && target.as_object().is_ecmascript_function_object() {
            record_forwarded_call_from_native(
                vm,
                target.as_cell(),
                CallFeedbackForwarding::Construct,
                usize::try_from(length).unwrap_or(usize::MAX),
            );
        }

        // 5. Return ? Construct(target, args, newTarget).
        let object = with_list_from_array_like(vm, &array_like, length, |args| {
            construct(vm, target.as_function(), args, Some(new_target.as_function()))
        })??;
        Ok(Value::from_object(object))
    }

    // 28.1.3 Reflect.defineProperty ( target, propertyKey, attributes ), https://tc39.es/ecma262/#sec-reflect.defineproperty
    fn define_property(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);
        let attributes = vm.argument(2);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. Let desc be ? ToPropertyDescriptor(attributes).
        let mut descriptor = to_property_descriptor(vm, attributes)?;

        // 4. Return ? target.[[DefineOwnProperty]](key, desc).
        Ok(Value::from_bool(target.as_object().internal_define_own_property(
            vm,
            &key,
            &mut descriptor,
            None,
        )?))
    }

    // 28.1.4 Reflect.deleteProperty ( target, propertyKey ), https://tc39.es/ecma262/#sec-reflect.deleteproperty
    fn delete_property(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. Return ? target.[[Delete]](key).
        Ok(Value::from_bool(target.as_object().internal_delete(vm, &key)?))
    }

    // 28.1.5 Reflect.get ( target, propertyKey [ , receiver ] ), https://tc39.es/ecma262/#sec-reflect.get
    fn get(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);
        let mut receiver = vm.argument(2);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. If receiver is not present, then
        if vm.argument_count() < 3 {
            // a. Set receiver to target.
            receiver = target;
        }

        // 4. Return ? target.[[Get]](key, receiver).
        // A forwarding proxy often reads the same named properties on many objects of one shape.
        // As with GetByValueWithThis, look up the slot on the target and call getters with the receiver.
        get_by_value_with_keyed_cache(vm, target.as_object(), receiver, &key, None)
    }

    // 28.1.6 Reflect.getOwnPropertyDescriptor ( target, propertyKey ), https://tc39.es/ecma262/#sec-reflect.getownpropertydescriptor
    fn get_own_property_descriptor(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. Let desc be ? target.[[GetOwnProperty]](key).
        let descriptor = target.as_object().internal_get_own_property(vm, &key)?;

        // 4. Return FromPropertyDescriptor(desc).
        Ok(from_property_descriptor(vm, &descriptor))
    }

    // 28.1.7 Reflect.getPrototypeOf ( target ), https://tc39.es/ecma262/#sec-reflect.getprototypeof
    fn get_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Return ? target.[[GetPrototypeOf]]().
        Ok(target
            .as_object()
            .internal_get_prototype_of(vm)?
            .map_or(Value::NULL, Value::from_object))
    }

    // 28.1.8 Reflect.has ( target, propertyKey ), https://tc39.es/ecma262/#sec-reflect.has
    fn has(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. Return ? target.[[HasProperty]](key).
        Ok(Value::from_bool(target.as_object().internal_has_property(vm, &key)?))
    }

    // 28.1.9 Reflect.isExtensible ( target ), https://tc39.es/ecma262/#sec-reflect.isextensible
    fn is_extensible(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Return ? target.[[IsExtensible]]().
        Ok(Value::from_bool(target.as_object().internal_is_extensible(vm)?))
    }

    // 28.1.10 Reflect.ownKeys ( target ), https://tc39.es/ecma262/#sec-reflect.ownkeys
    fn own_keys(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a native function runs in a realm");

        let target = vm.argument(0);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let keys be ? target.[[OwnPropertyKeys]]().
        if let Some(keys) = try_own_property_keys_without_running_code(
            vm,
            realm,
            target.as_object(),
            OwnPropertyKeyTypes::StringAndSymbol,
        ) {
            return Ok(keys);
        }
        let keys = target.as_object().internal_own_property_keys(vm)?;

        // 3. Return CreateArrayFromList(keys).
        Ok(Value::from_object(Array::create_from_list(vm, realm, &keys)))
    }

    // 28.1.11 Reflect.preventExtensions ( target ), https://tc39.es/ecma262/#sec-reflect.preventextensions
    fn prevent_extensions(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Return ? target.[[PreventExtensions]]().
        Ok(Value::from_bool(target.as_object().internal_prevent_extensions(vm)?))
    }

    // 28.1.12 Reflect.set ( target, propertyKey, V [ , receiver ] ), https://tc39.es/ecma262/#sec-reflect.set
    fn set(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let property_key = vm.argument(1);
        let value = vm.argument(2);
        let mut receiver = vm.argument(3);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. Let key be ? ToPropertyKey(propertyKey).
        let key = property_key.to_property_key(vm)?;

        // 3. If receiver is not present, then
        if vm.argument_count() < 4 {
            // a. Set receiver to target.
            receiver = target;
        }

        // 4. Return ? target.[[Set]](key, V, receiver).
        let result =
            target
                .as_object()
                .internal_set(vm, &key, value, receiver, None, PropertyLookupPhase::OwnProperty)?;
        Ok(Value::from_bool(result.succeeded()))
    }

    // 28.1.13 Reflect.setPrototypeOf ( target, proto ), https://tc39.es/ecma262/#sec-reflect.setprototypeof
    fn set_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let target = vm.argument(0);
        let prototype = vm.argument(1);

        // 1. If Type(target) is not Object, throw a TypeError exception.
        if !target.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&target]);
        }

        // 2. If Type(proto) is not Object and proto is not null, throw a TypeError exception.
        if !prototype.is_object() && !prototype.is_null() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectPrototypeWrongType, &[]);
        }

        // 3. Return ? target.[[SetPrototypeOf]](proto).
        Ok(Value::from_bool(target.as_object().internal_set_prototype_of(
            vm,
            (!prototype.is_null()).then(|| prototype.as_object()),
        )?))
    }
}
