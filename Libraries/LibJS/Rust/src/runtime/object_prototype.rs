/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::class_id::ClassId;
use crate::interpreter::vm::Vm;
use crate::layout::accessor::AccessorPart;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{call, checked_js_string_length_sum, require_object_coercible};
use crate::runtime::accessor::Accessor;
use crate::runtime::big_int_object::BigIntObject;
use crate::runtime::boolean_object::BooleanObject;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::indexed_properties::ValueAndAttributes;
use crate::runtime::intrinsics::PrimitiveWrapper;
use crate::runtime::native_function::raw_native;
use crate::runtime::number_object::NumberObject;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, WantedAccessorParts, define_object_class,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::special_property_cache::{self, SpecialPropertyKey};
use crate::runtime::static_properties::{accessor, intrinsic, method, static_property_table};
use crate::runtime::string_object::StringObject;
use crate::runtime::symbol_object::SymbolObject;
use crate::utf16::{Utf16View, concatenate};

/// %Object.prototype.toString%, which is_to_string_function() looks for.
pub(crate) static TO_STRING_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::to_string);

/// %Object.prototype.toLocaleString%, which Array.prototype.toLocaleString looks for.
pub(crate) static TO_LOCALE_STRING_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::to_locale_string);

/// %Object.prototype.valueOf%, which is_value_of_function() looks for.
pub(crate) static VALUE_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::value_of);

/// %Object.prototype%, an immutable prototype exotic object.
#[repr(C)]
#[derive(Trace)]
pub struct ObjectPrototype {
    base: Object,
}

define_object_class!(ObjectPrototype, extends: [Object], methods: {
    initialize: ObjectPrototype::initialize,
    internal_set_prototype_of: Some(ObjectPrototype::internal_set_prototype_of),
    ..ORDINARY_OBJECT_METHODS
});

/// The longest tag whose Object.prototype.toString result is made without building a string first.
const SHORT_TAG_LENGTH: usize = 23;

/// Step 17 of Object.prototype.toString: the string-concatenation of "[object ", `tag`, and "]".
fn object_to_string_with_tag(vm: &Vm, tag: Utf16View<'_>) -> Gc<PrimitiveString> {
    // OPTIMIZATION: The VM already has the strings for some common tags.
    if tag == "Object" {
        return vm.cached_strings().object_Object;
    }
    if let Utf16View::Ascii(bytes) = tag {
        match bytes {
            b"String" => return vm.cached_strings().object_String,
            b"Number" => return vm.cached_strings().object_Number,
            b"Boolean" => return vm.cached_strings().object_Boolean,
            _ => {}
        }
    }
    // OPTIMIZATION: The result for a short ASCII tag is made from its characters without building a string first.
    if let Utf16View::Ascii(tag_characters) = tag
        && tag_characters.len() <= SHORT_TAG_LENGTH
    {
        let mut characters = [0; SHORT_TAG_LENGTH + 9];
        characters[..8].copy_from_slice(b"[object ");
        characters[8..8 + tag_characters.len()].copy_from_slice(tag_characters);
        characters[8 + tag_characters.len()] = b']';
        return PrimitiveString::create_from_ascii(vm, &characters[..tag_characters.len() + 9]);
    }
    PrimitiveString::create(
        vm,
        concatenate(&[Utf16View::Ascii(b"[object "), tag, Utf16View::Ascii(b"]")]),
    )
}

fn string_with_custom_tag(vm: &Vm, tag: Gc<PrimitiveString>) -> ThrowCompletionOr<Gc<PrimitiveString>> {
    let cached = vm.remembered_object_string(Value::from_string(tag));
    if !cached.is_empty() {
        return Ok(cached.as_string());
    }
    checked_js_string_length_sum(
        vm,
        tag.length_in_utf16_code_units(),
        "[object ]".len(),
        ErrorType::StringSizeMustNotOverflow,
    )?;
    let string = object_to_string_with_tag(vm, Utf16View::of_string(&tag.utf16_string()));
    vm.remember_object_string(tag, string);
    Ok(string)
}

/// Steps 5 to 14 of Object.prototype.toString: the builtinTag of `object`, given whether IsArray(object) is true.
pub fn builtin_tag(object: &Object, is_array: bool) -> &'static str {
    // 5. If isArray is true, let builtinTag be "Array".
    if is_array {
        "Array"
    }
    // 6. Else if O has a [[ParameterMap]] internal slot, let builtinTag be "Arguments".
    else if object.has_parameter_map() {
        "Arguments"
    }
    // 7. Else if O has a [[Call]] internal method, let builtinTag be "Function".
    else if object.is_function() {
        "Function"
    }
    // 8. Else if O has an [[ErrorData]] internal slot, let builtinTag be "Error".
    else if object.has_error_data() {
        "Error"
    }
    // 9. Else if O has a [[BooleanData]] internal slot, let builtinTag be "Boolean".
    else if object.is::<BooleanObject>() {
        "Boolean"
    }
    // 10. Else if O has a [[NumberData]] internal slot, let builtinTag be "Number".
    else if object.is::<NumberObject>() {
        "Number"
    }
    // 11. Else if O has a [[StringData]] internal slot, let builtinTag be "String".
    else if object.is::<StringObject>() {
        "String"
    }
    // 12. Else if O has a [[DateValue]] internal slot, let builtinTag be "Date".
    else if object.class().id == ClassId::Date {
        "Date"
    }
    // 13. Else if O has a [[RegExpMatcher]] internal slot, let builtinTag be "RegExp".
    else if object.class().id == ClassId::RegExpObject {
        "RegExp"
    }
    // 14. Else, let builtinTag be "Object".
    else {
        "Object"
    }
}

/// The native function of Object.prototype.hasOwnProperty, which JIT code knows.
pub(crate) static HAS_OWN_PROPERTY_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::has_own_property);
pub(crate) static PROPERTY_IS_ENUMERABLE_FUNCTION: RawNativeFunctionPointer =
    raw_native!(ObjectPrototype::property_is_enumerable);
pub(crate) static IS_PROTOTYPE_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::is_prototype_of);
pub(crate) static DEFINE_GETTER_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::define_getter);
pub(crate) static DEFINE_SETTER_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::define_setter);
pub(crate) static LOOKUP_GETTER_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::lookup_getter);
pub(crate) static LOOKUP_SETTER_FUNCTION: RawNativeFunctionPointer = raw_native!(ObjectPrototype::lookup_setter);
pub(crate) static PROTO_SETTER: RawNativeFunctionPointer = raw_native!(ObjectPrototype::proto_setter);
pub(crate) static PROTO_GETTER: RawNativeFunctionPointer = raw_native!(ObjectPrototype::proto_getter);

impl ObjectPrototype {
    pub fn new(vm: &Vm, realm: Gc<Realm>) -> ObjectPrototype {
        ObjectPrototype {
            base: Object::new_without_prototype(vm, Self::CLASS, realm, MayInterfereWithIndexedPropertyAccess::No),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ObjectPrototype> {
        realm.create_object(vm, |_| Self::new(vm, realm))
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("hasOwnProperty", HAS_OWN_PROPERTY_FUNCTION, 1),
                intrinsic("toString", |vm, realm| Value::from_object(
                    realm.intrinsics().object_prototype_to_string_function(vm)
                )),
                method("toLocaleString", TO_LOCALE_STRING_FUNCTION, 0),
                method("valueOf", VALUE_OF_FUNCTION, 0),
                method("propertyIsEnumerable", PROPERTY_IS_ENUMERABLE_FUNCTION, 1),
                method("isPrototypeOf", IS_PROTOTYPE_OF_FUNCTION, 1),
                // Annex B
                method("__defineGetter__", DEFINE_GETTER_FUNCTION, 2),
                method("__defineSetter__", DEFINE_SETTER_FUNCTION, 2),
                method("__lookupGetter__", LOOKUP_GETTER_FUNCTION, 1),
                method("__lookupSetter__", LOOKUP_SETTER_FUNCTION, 1),
                accessor("__proto__", PROTO_GETTER, PROTO_SETTER),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().object_constructor(vm))
                }),
            ]),
        );
    }

    // 10.4.7.1 [[SetPrototypeOf]] ( V ), https://tc39.es/ecma262/#sec-immutable-prototype-exotic-objects-setprototypeof-v
    fn internal_set_prototype_of(object: &Object, vm: &Vm, prototype: Option<Gc<Object>>) -> ThrowCompletionOr<bool> {
        // 1. Return ? SetImmutablePrototype(O, V).
        object.set_immutable_prototype(vm, prototype)
    }

    // 20.1.3.2 Object.prototype.hasOwnProperty ( V ), https://tc39.es/ecma262/#sec-object.prototype.hasownproperty
    fn has_own_property(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let P be ? ToPropertyKey(V).
        let property_key = vm.argument(0).to_property_key(vm)?;

        // 2. Let O be ? ToObject(this value).
        // 3. Return ? HasOwnProperty(O, P).
        vm.this_value().test_own_property(vm, &property_key, false)
    }

    // 20.1.3.3 Object.prototype.isPrototypeOf ( V ), https://tc39.es/ecma262/#sec-object.prototype.isprototypeof
    fn is_prototype_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let object_argument = vm.argument(0);

        // 1. If V is not an Object, return false.
        if !object_argument.is_object() {
            return Ok(Value::FALSE);
        }
        let mut object = object_argument.as_object();

        // 2. Let O be ? ToObject(this value).
        // NB: A fresh wrapper cannot be in the prototype chain, but we must still perform every
        //     [[GetPrototypeOf]] below. A proxy may throw or run user code.
        let receiver = vm.this_value();
        let this_object = if receiver.is_object() || receiver.is_nullish() {
            Some(receiver.to_object(vm)?)
        } else {
            None
        };

        // 3. Repeat,
        loop {
            // a. Set V to ? V.[[GetPrototypeOf]]().
            let prototype = object.internal_get_prototype_of(vm)?;

            // b. If V is null, return false.
            let Some(prototype) = prototype else {
                return Ok(Value::FALSE);
            };
            object = prototype;

            // c. If SameValue(O, V) is true, return true.
            if this_object == Some(object) {
                return Ok(Value::TRUE);
            }
        }
    }

    // 20.1.3.4 Object.prototype.propertyIsEnumerable ( V ), https://tc39.es/ecma262/#sec-object.prototype.propertyisenumerable
    fn property_is_enumerable(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let P be ? ToPropertyKey(V).
        let property_key = vm.argument(0).to_property_key(vm)?;

        // 2. Let O be ? ToObject(this value).
        // 3. Check the enumerable attribute of the own property, if present.
        vm.this_value().test_own_property(vm, &property_key, true)
    }

    // 20.1.3.5 Object.prototype.toLocaleString ( [ reserved1 [ , reserved2 ] ] ), https://tc39.es/ecma262/#sec-object.prototype.tolocalestring
    fn to_locale_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be the this value.
        let this_value = vm.this_value();

        // 2. Return ? Invoke(O, "toString").
        let function = if this_value.is_object() {
            let object = this_value.as_object();
            let result = special_property_cache::object_to_locale_string(vm, &object);
            if !result.is_empty() {
                return Ok(result);
            }
            special_property_cache::get(vm, &object, SpecialPropertyKey::ToString)?
        } else {
            this_value.get_with_cache(
                vm,
                &NAMES.toString,
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::ObjectPrototypeToLocaleStringToString),
            )?
        };
        call(vm, function, this_value, &[])
    }

    // 20.1.3.6 Object.prototype.toString ( ), https://tc39.es/ecma262/#sec-object.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_value = vm.this_value();

        // OPTIMIZATION: Steps 1 and 2, and the rest of the steps for a primitive whose wrapper's shape
        //               already knows the result.
        if !this_value.is_object() {
            let result = Self::primitive_to_string_without_running_code(vm, this_value);
            if !result.is_empty() {
                return Ok(result);
            }
        }

        // 3. Let O be ! ToObject(this value).
        let object = this_value.to_object(vm).must();

        // OPTIMIZATION: The special property cache of the shape of O may know what the steps below give.
        let result = special_property_cache::object_to_string(vm, &object);
        if !result.is_empty() {
            return Ok(result);
        }
        if let Some(tag) = special_property_cache::own_string_tag(&object) {
            return Ok(Value::from_string(string_with_custom_tag(vm, tag)?));
        }

        // 4. Let isArray be ? IsArray(O).
        let is_array = Value::from_object(object).is_array(vm)?;

        // NB: Steps 5 to 14 are in builtin_tag().
        let builtin_tag = builtin_tag(&object, is_array);

        // 15. Let tag be ? Get(O, @@toStringTag).
        let to_string_tag = special_property_cache::get(vm, &object, SpecialPropertyKey::ToStringTag)?;

        // 16. If Type(tag) is not String, set tag to builtinTag.
        // 17. Return the string-concatenation of "[object ", tag, and "]".
        let string = if !to_string_tag.is_string() {
            object_to_string_with_tag(vm, Utf16View::Ascii(builtin_tag.as_bytes()))
        } else {
            string_with_custom_tag(vm, to_string_tag.as_string())?
        };
        special_property_cache::note_object_to_string(&object, to_string_tag, string);
        Ok(Value::from_string(string))
    }

    /// The result for a primitive if known without running code or making a cell, or the empty value.
    #[inline(never)]
    pub fn primitive_to_string_without_running_code(vm: &Vm, this_value: Value) -> Value {
        // 1. If the this value is undefined, return "[object Undefined]".
        if this_value.is_undefined() {
            return Value::from_string(vm.cached_strings().object_Undefined);
        }

        // 2. If the this value is null, return "[object Null]".
        if this_value.is_null() {
            return Value::from_string(vm.cached_strings().object_Null);
        }

        // NB: ToObject always makes a fresh wrapper of the current realm. Its shape watches the prototype
        //     chain for changes, including replacements of Symbol.prototype and BigInt.prototype tags.
        let (wrapper, class) = if this_value.is_number() {
            (PrimitiveWrapper::Number, NumberObject::CLASS)
        } else if this_value.is_string() {
            (PrimitiveWrapper::String, StringObject::CLASS)
        } else if this_value.is_boolean() {
            (PrimitiveWrapper::Boolean, BooleanObject::CLASS)
        } else if this_value.is_symbol() {
            (PrimitiveWrapper::Symbol, SymbolObject::CLASS)
        } else {
            debug_assert!(this_value.is_bigint());
            (PrimitiveWrapper::BigInt, BigIntObject::CLASS)
        };
        let Some(realm) = vm.current_realm() else {
            return Value::EMPTY;
        };
        let Some(shape) = realm.intrinsics().wrapper_shape_if_created(wrapper) else {
            return Value::EMPTY;
        };
        special_property_cache::wrapper_to_string(&shape, class)
    }

    /// Whether `function` is %Object.prototype.toString% of some realm.
    pub fn is_to_string_function(vm: &Vm, function: Gc<FunctionObject>) -> bool {
        is_raw_native_function_running(vm, function, TO_STRING_FUNCTION)
    }

    /// Whether `function` is %Object.prototype.valueOf% of some realm.
    pub fn is_value_of_function(vm: &Vm, function: Gc<FunctionObject>) -> bool {
        is_raw_native_function_running(vm, function, VALUE_OF_FUNCTION)
    }

    // 20.1.3.7 Object.prototype.valueOf ( ), https://tc39.es/ecma262/#sec-object.prototype.valueof
    fn value_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? ToObject(this value).
        Ok(Value::from_object(vm.this_value().to_object(vm)?))
    }

    // 20.1.3.8.1 get Object.prototype.__proto__, https://tc39.es/ecma262/#sec-get-object.prototype.__proto__
    fn proto_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? ToObject(this value).
        // 2. Return ? O.[[GetPrototypeOf]]().
        vm.this_value().prototype_of_to_object(vm)
    }

    // 20.1.3.8.2 set Object.prototype.__proto__, https://tc39.es/ecma262/#sec-set-object.prototype.__proto__
    fn proto_setter(vm: &Vm) -> ThrowCompletionOr<Value> {
        let prototype = vm.argument(0);

        // 1. Let O be ? RequireObjectCoercible(this value).
        let object = require_object_coercible(vm, vm.this_value())?;

        // 2. If proto is not an Object and proto is not null, return undefined.
        if !prototype.is_object() && !prototype.is_null() {
            return Ok(Value::UNDEFINED);
        }

        // 3. If O is not an Object, return undefined.
        if !object.is_object() {
            return Ok(Value::UNDEFINED);
        }

        // 4. Let status be ? O.[[SetPrototypeOf]](proto).
        let status = object
            .as_object()
            .internal_set_prototype_of(vm, prototype.is_object().then(|| prototype.as_object()))?;

        // 5. If status is false, throw a TypeError exception.
        if !status {
            // FIXME: Improve/contextualize error message
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectSetPrototypeOfReturnedFalse, &[]);
        }

        // 6. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // 20.1.3.9.1 Object.prototype.__defineGetter__ ( P, getter ), https://tc39.es/ecma262/#sec-object.prototype.__defineGetter__
    fn define_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::define_accessor(vm, AccessorPart::Getter)
    }

    // 20.1.3.9.2 Object.prototype.__defineSetter__ ( P, setter ), https://tc39.es/ecma262/#sec-object.prototype.__defineSetter__
    fn define_setter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::define_accessor(vm, AccessorPart::Setter)
    }

    fn define_accessor(vm: &Vm, part: AccessorPart) -> ThrowCompletionOr<Value> {
        let property = vm.argument(0);
        let function = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. If IsCallable(getter or setter) is false, throw a TypeError exception.
        if !function.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&function]);
        }

        // 3. Let desc be an enumerable, configurable accessor with the requested field.
        let mut descriptor = PropertyDescriptor {
            enumerable: Some(true),
            configurable: Some(true),
            ..Default::default()
        };
        match part {
            AccessorPart::Getter => descriptor.get = Some(Some(function.as_function())),
            AccessorPart::Setter => descriptor.set = Some(Some(function.as_function())),
        }

        // 4. Let key be ? ToPropertyKey(P).
        let key = property.to_property_key(vm)?;

        // 5. Perform ? DefinePropertyOrThrow(O, key, desc).
        if !define_ordinary_accessor(vm, &object, &key, function.as_function(), part) {
            object.define_property_or_throw(vm, &key, &mut descriptor)?;
        }

        // 6. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // 20.1.3.9.3 Object.prototype.__lookupGetter__ ( P ), https://tc39.es/ecma262/#sec-object.prototype.__lookupGetter__
    fn lookup_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::lookup_accessor(vm, AccessorPart::Getter)
    }

    // 20.1.3.9.4 Object.prototype.__lookupSetter__ ( P ), https://tc39.es/ecma262/#sec-object.prototype.__lookupSetter__
    fn lookup_setter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Self::lookup_accessor(vm, AccessorPart::Setter)
    }

    fn lookup_accessor(vm: &Vm, part: AccessorPart) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? ToObject(this value).
        let receiver = vm.this_value();
        if receiver.is_nullish() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ToObjectNullOrUndefined, &[]);
        }

        // 2. Let key be ? ToPropertyKey(P).
        let key = vm.argument(0).to_property_key(vm)?;

        // 3. Repeat,
        let mut object = lookup_start(vm, receiver, &key);
        let parts = match part {
            AccessorPart::Getter => WantedAccessorParts::Getter,
            AccessorPart::Setter => WantedAccessorParts::Setter,
        };
        while let Some(current) = object {
            // a. Let desc be ? O.[[GetOwnProperty]](key).
            if let Some(descriptor) = current.internal_get_own_property_with_parts(vm, &key, parts)? {
                // b. If desc is not undefined, return the requested accessor function, or undefined.
                let function = match part {
                    AccessorPart::Getter => descriptor.get,
                    AccessorPart::Setter => descriptor.set,
                };
                return Ok(function.flatten().map_or(Value::UNDEFINED, Value::from_object));
            }

            // c. Set O to ? O.[[GetPrototypeOf]]().
            object = current.internal_get_prototype_of(vm)?;
        }

        // d. If O is null, return undefined.
        Ok(Value::UNDEFINED)
    }
}

/// __defineGetter__ and __defineSetter__ always request a configurable, enumerable property.
/// On ordinary objects we can install it directly if the property is new or configurable,
/// preserving the other half of an existing accessor.
pub(crate) fn define_ordinary_accessor(
    vm: &Vm,
    object: &Object,
    key: &PropertyKey,
    function: Gc<FunctionObject>,
    part: AccessorPart,
) -> bool {
    if object.has_static_placeholders() || !object.has_ordinary_own_property_methods_for(key) {
        return false;
    }
    let current = object.storage_get(vm, key);
    let mut getter = None;
    let mut setter = None;
    if let Some(entry) = current {
        if !entry.attributes.is_configurable() {
            return false;
        }
        if entry.value.is_accessor() {
            let accessor = entry.value.as_accessor();
            if accessor.has_unmade_functions() {
                return false;
            }
            getter = accessor.getter_if_made();
            setter = accessor.setter_if_made();
        }
    } else if !object.extensible() {
        return false;
    }

    match part {
        AccessorPart::Getter => getter = Some(function),
        AccessorPart::Setter => setter = Some(function),
    }
    let value = Value::from_accessor(Accessor::create(vm, getter, setter, None));
    let entry = ValueAndAttributes::new(
        value,
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
    );
    if current.is_some() {
        object.storage_set(vm, key, entry);
    } else {
        object.storage_add(vm, key, entry);
    }
    true
}

fn lookup_start(vm: &Vm, receiver: Value, key: &PropertyKey) -> Option<Gc<Object>> {
    if receiver.is_object() {
        Some(receiver.as_object())
    } else if receiver.primitive_has_own_property(key, false) {
        None
    } else {
        Some(receiver.primitive_prototype(vm))
    }
}

/// The ordinary lookup for __lookupGetter__ and __lookupSetter__. Reading a slot
/// suffices unless the requested function still has to be made.
#[cfg(feature = "jit")]
pub(crate) fn try_lookup_accessor(vm: &Vm, receiver: Value, property: Value, part: AccessorPart) -> Option<Value> {
    if receiver.is_nullish() {
        return None;
    }
    let key = PropertyKey::from_value_without_coercion(vm, property)?;
    let mut object = lookup_start(vm, receiver, &key);
    while let Some(current) = object {
        if !current.has_ordinary_get_own_property_for(&key) {
            return None;
        }
        let value = if key.is_number() {
            current.indexed_get(key.as_number()).map(|entry| entry.value)
        } else {
            current
                .shape()
                .lookup(&key)
                .map(|metadata| current.get_direct(metadata.offset))
        };
        if let Some(value) = value {
            // NB: Intrinsic properties whose values are not made yet are data properties too.
            if !value.is_accessor() {
                return Some(Value::UNDEFINED);
            }
            let accessor = value.as_accessor();
            let function = match part {
                AccessorPart::Getter => accessor.getter_if_made(),
                AccessorPart::Setter => accessor.setter_if_made(),
            };
            if function.is_none() && accessor.has_unmade_functions() {
                return None;
            }
            return Some(function.map_or(Value::UNDEFINED, Value::from_object));
        }
        if !current.has_ordinary_get_prototype_of() {
            return None;
        }
        object = current.prototype();
    }
    Some(Value::UNDEFINED)
}
