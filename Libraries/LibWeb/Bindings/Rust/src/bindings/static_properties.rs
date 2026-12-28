/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The properties of the interface objects, the interface prototype objects, the namespace objects and the global
//! objects, as the constants that the generated bindings put in static tables, one for each object. See
//! libjs_rust::api::static_properties for how an object has the properties of a table.

use libjs_rust::api::static_properties::{StaticProperty, StaticPropertyValue, intrinsic, string};
use libjs_rust::api::{
    Attribute, DirectGetter, DirectGetterFunction, Gc, NativeAccessorFunctions, Object, PropertyAttributes,
    PropertyKey, RawNativeFunctionPointer, Realm, Value, Vm,
};

use crate::bindings::interface::interface_prototype_object;

/// The attributes of an attribute of an interface, unless it is [LegacyUnforgeable].
pub(crate) const ATTRIBUTE: u8 = Attribute::ENUMERABLE | Attribute::CONFIGURABLE;

/// The attributes of an operation of an interface, unless it is [LegacyUnforgeable].
pub(crate) const OPERATION: u8 = Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE;

/// The attributes of a [LegacyUnforgeable] attribute, and those of a constant.
pub(crate) const UNFORGEABLE: u8 = Attribute::ENUMERABLE;

#[inline(always)]
const fn accessor(name: &'static str, functions: NativeAccessorFunctions) -> StaticProperty {
    StaticProperty::new(
        name,
        StaticPropertyValue::Accessor(functions),
        PropertyAttributes::new(ATTRIBUTE),
    )
}

/// A regular attribute, https://webidl.spec.whatwg.org/#es-attributes
#[inline(always)]
pub(crate) const fn attribute(
    name: &'static str,
    getter: RawNativeFunctionPointer,
    setter: RawNativeFunctionPointer,
) -> StaticProperty {
    accessor(name, NativeAccessorFunctions::Raw { getter, setter })
}

/// A [DirectGetter] attribute, with its ordinary setter if it has one.
#[inline(always)]
pub(crate) const fn direct_getter_attribute(
    name: &'static str,
    getter: fn() -> (RawNativeFunctionPointer, &'static DirectGetter),
    setter: RawNativeFunctionPointer,
) -> StaticProperty {
    accessor(name, NativeAccessorFunctions::Direct { getter, setter })
}

/// A regular operation, https://webidl.spec.whatwg.org/#es-operations
#[inline(always)]
pub(crate) const fn operation(name: &'static str, function: RawNativeFunctionPointer, length: i32) -> StaticProperty {
    let value = StaticPropertyValue::Method {
        function,
        length,
        builtin: None,
    };
    StaticProperty::new(name, value, PropertyAttributes::new(OPERATION))
}

/// The function of a [DirectGetter] operation, which has no arguments and reads a field like a direct getter.
pub(crate) fn direct_getter_operation_function(
    vm: &Vm,
    realm: Gc<Realm>,
    name: &'static str,
    behaviour: RawNativeFunctionPointer,
    descriptor: &'static DirectGetter,
) -> Value {
    let key = vm.static_property_key(name);
    Value::from_object(DirectGetterFunction::create(
        vm, realm, behaviour, 0, &key, descriptor, None,
    ))
}

/// A constant of an interface, https://webidl.spec.whatwg.org/#define-the-constants
#[inline(always)]
pub(crate) const fn constant(name: &'static str, value: f64) -> StaticProperty {
    // 2. Let value be the result of converting const's IDL value to a JavaScript value.
    // 3. Let desc be the PropertyDescriptor{[[Writable]]: false, [[Enumerable]]: true, [[Configurable]]: false,
    //    [[Value]]: value}.
    // 4. Let id be const's identifier.
    StaticProperty::new(
        name,
        StaticPropertyValue::Number(value),
        PropertyAttributes::new(UNFORGEABLE),
    )
}

/// The class string of an object, https://webidl.spec.whatwg.org/#es-interface-prototype-object
#[inline(always)]
pub(crate) const fn to_string_tag(class_string: &'static str) -> StaticProperty {
    string("@@toStringTag", class_string)
}

/// The "length" of an interface object, https://webidl.spec.whatwg.org/#interface-object
#[inline(always)]
pub(crate) const fn interface_object_length(length: i32) -> StaticProperty {
    constant("length", length as f64).with_attributes(Attribute::CONFIGURABLE)
}

/// The "name" of an interface object, https://webidl.spec.whatwg.org/#interface-object
#[inline(always)]
pub(crate) const fn interface_object_name(name: &'static str) -> StaticProperty {
    string("name", name)
}

/// The "prototype" of an interface object: the interface prototype object, which the first lookup creates.
#[inline(always)]
pub(crate) const fn interface_object_prototype<const INTERFACE_NAME: u16>() -> StaticProperty {
    intrinsic("prototype", |_, realm| {
        Value::from_object(interface_prototype_object(realm, INTERFACE_NAME))
    })
    .with_attributes(0)
}

/// The @@iterator property of the interface prototype object of an interface that supports indexed properties, which is
/// %Array.prototype.values%, https://webidl.spec.whatwg.org/#es-iterator
pub(crate) const INDEXED_PROPERTIES_ITERATOR: StaticProperty = intrinsic("@@iterator", |vm, realm| {
    Value::from_object(realm.intrinsics().array_prototype_values_function(vm))
});

/// The properties of a value iterator on the interface prototype object of an interface that supports indexed
/// properties, which are those of %Array.prototype%, https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) const VALUE_ITERATOR_ENTRIES: StaticProperty = intrinsic("entries", |vm, realm| {
    Value::from_object(realm.intrinsics().array_prototype_entries_function(vm))
})
.with_attributes(OPERATION);
pub(crate) const VALUE_ITERATOR_KEYS: StaticProperty = intrinsic("keys", |vm, realm| {
    Value::from_object(realm.intrinsics().array_prototype_keys_function(vm))
})
.with_attributes(OPERATION);
pub(crate) const VALUE_ITERATOR_VALUES: StaticProperty = intrinsic("values", |vm, realm| {
    Value::from_object(realm.intrinsics().array_prototype_values_function(vm))
})
.with_attributes(OPERATION);
pub(crate) const VALUE_ITERATOR_FOR_EACH: StaticProperty = intrinsic("forEach", |vm, realm| {
    Value::from_object(realm.intrinsics().for_each_array_prototype_function(vm))
})
.with_attributes(OPERATION);

/// The value of @@unscopables, an object with a property of the value true for each name,
/// https://webidl.spec.whatwg.org/#interface-prototype-object
pub(crate) fn unscopables(vm: &Vm, realm: Gc<Realm>, names: &[&str]) -> Value {
    let unscopable_object = Object::create(vm, realm, None);
    for name in names {
        unscopable_object
            .create_data_property(vm, &PropertyKey::from_utf8(name), Value::from_bool(true), None, None)
            .expect("an ordinary object without a prototype accepts new data properties");
    }
    Value::from_object(unscopable_object)
}

/// Whether the global object has the SharedArrayBuffer constructor, which the runtime decides when it gives the global
/// object of a new realm the properties of ECMAScript.
pub(crate) fn global_object_exposes_shared_array_buffer(global: Gc<Object>) -> bool {
    global.storage_has(const { &PropertyKey::from_constant_string("SharedArrayBuffer") })
}
