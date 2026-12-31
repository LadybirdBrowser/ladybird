/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::fmt;

use libgc_api::Trace;

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::FunctionObject;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::Object;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::utf16::Utf16Display;

// 6.2.5.4 FromPropertyDescriptor ( Desc ), https://tc39.es/ecma262/#sec-frompropertydescriptor
pub fn from_property_descriptor(vm: &Vm, property_descriptor: &Option<PropertyDescriptor>) -> Value {
    let Some(property_descriptor) = property_descriptor else {
        return Value::UNDEFINED;
    };
    let realm = vm
        .current_realm()
        .expect("there is a current realm to create the descriptor object in");
    from_property_descriptor_in_realm(vm, realm, property_descriptor)
}

/// FromPropertyDescriptor(Desc) where Desc isn't undefined, with the descriptor object created in the realm.
pub(crate) fn from_property_descriptor_in_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    property_descriptor: &PropertyDescriptor,
) -> Value {
    let function_or_undefined =
        |function: Option<Gc<FunctionObject>>| function.map_or(Value::UNDEFINED, Value::from_object);
    if let Some(object) = complete_descriptor_object(vm, property_descriptor, |is_accessor| {
        let intrinsics = realm.intrinsics();
        Some(match is_accessor {
            false => intrinsics.data_property_descriptor_shape(vm),
            true => intrinsics.accessor_property_descriptor_shape(vm),
        })
    }) {
        return object;
    }

    let object = Object::create(vm, realm, Some(realm.object_prototype()));
    // OPTIMIZATION: Defining a property that a new ordinary object lacks always succeeds and runs no code, so it needs
    //               none of the steps of CreateDataPropertyOrThrow that find that out.
    let create_data_property =
        |property_key, value| object.define_direct_property(vm, property_key, value, DEFAULT_ATTRIBUTES);
    if let Some(value) = property_descriptor.value {
        create_data_property(&NAMES.value, value);
    }
    if let Some(writable) = property_descriptor.writable {
        create_data_property(&NAMES.writable, Value::from_bool(writable));
    }
    if let Some(get) = property_descriptor.get {
        create_data_property(&NAMES.get, function_or_undefined(get));
    }
    if let Some(set) = property_descriptor.set {
        create_data_property(&NAMES.set, function_or_undefined(set));
    }
    if let Some(enumerable) = property_descriptor.enumerable {
        create_data_property(&NAMES.enumerable, Value::from_bool(enumerable));
    }
    if let Some(configurable) = property_descriptor.configurable {
        create_data_property(&NAMES.configurable, Value::from_bool(configurable));
    }
    Value::from_object(object)
}

/// FromPropertyDescriptor(Desc) where Desc is undefined or complete, and the current realm has made the shape of the
/// descriptor object; None otherwise, having made nothing. This makes no shape, so JIT code calls it without a native
/// frame.
pub fn from_property_descriptor_with_premade_shape(
    vm: &Vm,
    property_descriptor: &Option<PropertyDescriptor>,
) -> Option<Value> {
    let Some(property_descriptor) = property_descriptor else {
        return Some(Value::UNDEFINED);
    };
    let intrinsics = vm.current_realm()?.intrinsics();
    complete_descriptor_object(vm, property_descriptor, |is_accessor| match is_accessor {
        false => intrinsics.data_property_descriptor_shape_if_made(),
        true => intrinsics.accessor_property_descriptor_shape_if_made(),
    })
}

/// OPTIMIZATION: A complete descriptor always defines the same four properties in the same order. The object gets the
///               shape of such objects that `shape` gives for a data (false) or accessor (true) descriptor, and its
///               four slots are filled directly. A partial descriptor, such as a proxy trap can receive, must omit
///               absent fields, so it gets None, as does a descriptor for which `shape` gives none.
fn complete_descriptor_object(
    vm: &Vm,
    descriptor: &PropertyDescriptor,
    shape: impl FnOnce(bool) -> Option<Gc<Shape>>,
) -> Option<Value> {
    let function_or_undefined =
        |function: Option<Gc<FunctionObject>>| function.map_or(Value::UNDEFINED, Value::from_object);
    let (Some(enumerable), Some(configurable)) = (descriptor.enumerable, descriptor.configurable) else {
        return None;
    };
    let (shape, first, second) = match (descriptor.value, descriptor.writable, descriptor.get, descriptor.set) {
        (Some(value), Some(writable), None, None) => (shape(false)?, value, Value::from_bool(writable)),
        (None, None, Some(get), Some(set)) => (shape(true)?, function_or_undefined(get), function_or_undefined(set)),
        _ => return None,
    };
    let object = Object::create_with_premade_shape(vm, shape);
    object.initialize_direct_values(&[
        first,
        second,
        Value::from_bool(enumerable),
        Value::from_bool(configurable),
    ]);
    Some(Value::from_object(object))
}

// 6.2.5.5 ToPropertyDescriptor ( Obj ), https://tc39.es/ecma262/#sec-topropertydescriptor
pub fn to_property_descriptor(vm: &Vm, argument: Value) -> ThrowCompletionOr<PropertyDescriptor> {
    // 1. If Type(Obj) is not Object, throw a TypeError exception.
    if !argument.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&argument]);
    }

    let object = argument.as_object();
    property_descriptor_of_fields(
        |property_key| object.get_if_present(vm, property_key),
        |error_type, arguments| vm.throw_completion(ErrorKind::TypeError, error_type, arguments),
    )
}

/// ToPropertyDescriptor(Obj) of an object whose fields are data properties of it or of its prototypes, at most three of
/// them, or missing, where finding them runs no code (see `Object::prototype_chain_with_ordinary_lookups()`); None where
/// the steps would run code or throw.
pub fn to_property_descriptor_without_running_code(object: &Object) -> Option<PropertyDescriptor> {
    // NB: Of the keys, only "length", "name" and "prototype" have lookups of their own on some objects, so the objects
    //     that have the ordinary lookups for one field have them for all.
    let chain = object.prototype_chain_with_ordinary_lookups::<3>(&NAMES.enumerable)?;
    property_descriptor_of_fields(
        |property_key| {
            for object in chain.iter().map_while(|object| *object) {
                match object.own_data_property(property_key) {
                    Some(None) => continue,
                    Some(value) => return Ok(value),
                    None => return Err(()),
                }
            }
            Ok(None)
        },
        |_, _| Err(()),
    )
    .ok()
}

/// Steps 2 to 16 of ToPropertyDescriptor, which read the fields of Obj with `get_if_present` (HasProperty, then Get of
/// a property that is present), and fail with what `throw` makes of a TypeError.
#[inline(always)]
fn property_descriptor_of_fields<E>(
    mut get_if_present: impl FnMut(&PropertyKey) -> Result<Option<Value>, E>,
    throw: impl Fn(ErrorType, &[&dyn Utf16Display]) -> Result<PropertyDescriptor, E>,
) -> Result<PropertyDescriptor, E> {
    // 2. Let desc be a new Property Descriptor that initially has no fields.
    let mut descriptor = PropertyDescriptor::default();

    // 3. Let hasEnumerable be ? HasProperty(Obj, "enumerable").
    // 4. If hasEnumerable is true, then
    if let Some(enumerable) = get_if_present(&NAMES.enumerable)? {
        // a. Let enumerable be ToBoolean(? Get(Obj, "enumerable")).
        let enumerable = enumerable.to_boolean();

        // b. Set desc.[[Enumerable]] to enumerable.
        descriptor.enumerable = Some(enumerable);
    }

    // 5. Let hasConfigurable be ? HasProperty(Obj, "configurable").
    // 6. If hasConfigurable is true, then
    if let Some(configurable) = get_if_present(&NAMES.configurable)? {
        // a. Let configurable be ToBoolean(? Get(Obj, "configurable")).
        let configurable = configurable.to_boolean();

        // b. Set desc.[[Configurable]] to configurable.
        descriptor.configurable = Some(configurable);
    }

    // 7. Let hasValue be ? HasProperty(Obj, "value").
    // 8. If hasValue is true, then
    // a. Let value be ? Get(Obj, "value").
    if let Some(value) = get_if_present(&NAMES.value)? {
        // b. Set desc.[[Value]] to value.
        descriptor.value = Some(value);
    }

    // 9. Let hasWritable be ? HasProperty(Obj, "writable").
    // 10. If hasWritable is true, then
    if let Some(writable) = get_if_present(&NAMES.writable)? {
        // a. Let writable be ToBoolean(? Get(Obj, "writable")).
        let writable = writable.to_boolean();

        // b. Set desc.[[Writable]] to writable.
        descriptor.writable = Some(writable);
    }

    // 11. Let hasGet be ? HasProperty(Obj, "get").
    // 12. If hasGet is true, then
    // a. Let getter be ? Get(Obj, "get").
    if let Some(getter) = get_if_present(&NAMES.get)? {
        // b. If IsCallable(getter) is false and getter is not undefined, throw a TypeError exception.
        if !getter.is_function() && !getter.is_undefined() {
            return throw(ErrorType::AccessorBadField, &[&"get"]);
        }

        // c. Set desc.[[Get]] to getter.
        descriptor.get = Some(getter.is_function().then(|| getter.as_function()));
    }

    // 13. Let hasSet be ? HasProperty(Obj, "set").
    // 14. If hasSet is true, then
    // a. Let setter be ? Get(Obj, "set").
    if let Some(setter) = get_if_present(&NAMES.set)? {
        // b. If IsCallable(setter) is false and setter is not undefined, throw a TypeError exception.
        if !setter.is_function() && !setter.is_undefined() {
            return throw(ErrorType::AccessorBadField, &[&"set"]);
        }

        // c. Set desc.[[Set]] to setter.
        descriptor.set = Some(setter.is_function().then(|| setter.as_function()));
    }

    // 15. If desc has a [[Get]] field or desc has a [[Set]] field, then
    if descriptor.get.is_some() || descriptor.set.is_some() {
        // a. If desc has a [[Value]] field or desc has a [[Writable]] field, throw a TypeError exception.
        if descriptor.value.is_some() || descriptor.writable.is_some() {
            return throw(ErrorType::AccessorValueOrWritable, &[]);
        }
    }

    // 16. Return desc.
    Ok(descriptor)
}

// 6.2.5 The Property Descriptor Specification Type, https://tc39.es/ecma262/#sec-property-descriptor-specification-type
#[derive(Clone, Copy, Default, Trace)]
pub struct PropertyDescriptor {
    pub value: Option<Value>,
    pub get: Option<Option<Gc<FunctionObject>>>,
    pub set: Option<Option<Gc<FunctionObject>>>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
    pub property_offset: Option<u32>,
}

impl PropertyDescriptor {
    // 6.2.5.1 IsAccessorDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isaccessordescriptor
    pub fn is_accessor_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If Desc has a [[Get]] field, return true.
        if self.get.is_some() {
            return true;
        }

        // 3. If Desc has a [[Set]] field, return true.
        if self.set.is_some() {
            return true;
        }

        // 4. Return false.
        false
    }

    // 6.2.5.2 IsDataDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isdatadescriptor
    pub fn is_data_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If Desc has a [[Value]] field, return true.
        if self.value.is_some() {
            return true;
        }

        // 3. If Desc has a [[Writable]] field, return true.
        if self.writable.is_some() {
            return true;
        }

        // 4. Return false.
        false
    }

    // 6.2.5.3 IsGenericDescriptor ( Desc ), https://tc39.es/ecma262/#sec-isgenericdescriptor
    pub fn is_generic_descriptor(&self) -> bool {
        // 1. If Desc is undefined, return false.

        // 2. If IsAccessorDescriptor(Desc) is true, return false.
        if self.is_accessor_descriptor() {
            return false;
        }

        // 3. If IsDataDescriptor(Desc) is true, return false.
        if self.is_data_descriptor() {
            return false;
        }

        // 4. Return true.
        true
    }

    // 6.2.5.6 CompletePropertyDescriptor ( Desc ), https://tc39.es/ecma262/#sec-completepropertydescriptor
    pub fn complete(&mut self) {
        if self.is_generic_descriptor() || self.is_data_descriptor() {
            self.value.get_or_insert(Value::UNDEFINED);
            self.writable.get_or_insert(false);
        } else {
            self.get.get_or_insert(None);
            self.set.get_or_insert(None);
        }
        self.enumerable.get_or_insert(false);
        self.configurable.get_or_insert(false);
    }

    // Non-standard, just a convenient way to get from three Optional<bool> to PropertyAttributes.
    pub fn attributes(&self) -> PropertyAttributes {
        let mut attributes = 0;
        if self.writable.unwrap_or(false) {
            attributes |= Attribute::WRITABLE;
        }
        if self.enumerable.unwrap_or(false) {
            attributes |= Attribute::ENUMERABLE;
        }
        if self.configurable.unwrap_or(false) {
            attributes |= Attribute::CONFIGURABLE;
        }
        PropertyAttributes::new(attributes)
    }

    // Not a standard abstract operation, but "If every field in Desc is absent".
    pub fn is_empty(&self) -> bool {
        self.value.is_none()
            && self.get.is_none()
            && self.set.is_none()
            && self.writable.is_none()
            && self.enumerable.is_none()
            && self.configurable.is_none()
    }
}

impl fmt::Debug for PropertyDescriptor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let function_address =
            |function: Option<Gc<FunctionObject>>| function.map_or(core::ptr::null_mut(), |function| function.as_ptr());
        let mut parts = Vec::new();
        if let Some(value) = self.value {
            parts.push(format!("[[Value]]: {value:?}"));
        }
        if let Some(get) = self.get {
            parts.push(format!("[[Get]]: JS::Function* @ {:p}", function_address(get)));
        }
        if let Some(set) = self.set {
            parts.push(format!("[[Set]]: JS::Function* @ {:p}", function_address(set)));
        }
        if let Some(writable) = self.writable {
            parts.push(format!("[[Writable]]: {writable}"));
        }
        if let Some(enumerable) = self.enumerable {
            parts.push(format!("[[Enumerable]]: {enumerable}"));
        }
        if let Some(configurable) = self.configurable {
            parts.push(format!("[[Configurable]]: {configurable}"));
        }
        write!(formatter, "PropertyDescriptor {{ {} }}", parts.join(", "))
    }
}
