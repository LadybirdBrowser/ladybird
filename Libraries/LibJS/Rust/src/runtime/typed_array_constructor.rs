/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{SYMBOL_SPECIES_GETTER, call_function_object, length_of_array_like};
use crate::runtime::array::Array;
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeFunction, define_native_function_class, raw_native};
use crate::runtime::object::ShouldThrowExceptions;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::typed_array::{
    iterable_to_list, set_elements_to_numbers_if_unobservable, typed_array_create, typed_array_set_element,
};

/// %TypedArray%.
#[repr(C)]
#[derive(Trace)]
pub struct TypedArrayConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    TypedArrayConstructor,
    initialize: TypedArrayConstructor::initialize,
    call: TypedArrayConstructor::call,
    construct: TypedArrayConstructor::construct
);

impl TypedArrayConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<TypedArrayConstructor> {
        realm.create_object(vm, |_| TypedArrayConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.TypedArray.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;

        // 23.2.2.3 %TypedArray%.prototype, https://tc39.es/ecma262/#sec-%typedarray%.prototype
        object.define_direct_property(
            vm,
            &names.prototype,
            Value::from_object(realm.intrinsics().typed_array_prototype(vm)),
            PropertyAttributes::new(0),
        );

        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(
            vm,
            realm,
            &names.from,
            raw_native!(TypedArrayConstructor::from),
            1,
            attr,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &names.of,
            raw_native!(TypedArrayConstructor::of),
            0,
            attr,
            None,
        );

        object.define_native_accessor(
            vm,
            realm,
            &PropertyKey::from(vm.well_known_symbols().species),
            SYMBOL_SPECIES_GETTER,
            None,
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        object.define_direct_property(
            vm,
            &names.length,
            Value::from_i32(0),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 23.2.1.1 %TypedArray% ( ), https://tc39.es/ecma262/#sec-%typedarray%
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(Self::construct(
            function,
            vm,
            function.as_function_object_gc(),
        )?))
    }

    // 23.2.1.1 %TypedArray% ( ), https://tc39.es/ecma262/#sec-%typedarray%
    fn construct(_: &NativeFunction, vm: &Vm, _: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. Throw a TypeError exception.
        vm.throw_completion(ErrorKind::TypeError, ErrorType::ClassIsAbstract, &[&"TypedArray"])
    }

    // 23.2.2.1 %TypedArray%.from ( source [ , mapfn [ , thisArg ] ] ), https://tc39.es/ecma262/#sec-%typedarray%.from
    fn from(vm: &Vm) -> ThrowCompletionOr<Value> {
        let source = vm.argument(0);
        let map_fn_value = vm.argument(1);
        let this_arg = vm.argument(2);

        // 1. Let C be the this value.
        let constructor = vm.this_value();

        // 2. If IsConstructor(C) is false, throw a TypeError exception.
        if !constructor.is_constructor() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor]);
        }

        // 3. If mapfn is undefined, let mapping be false.
        let mut map_fn = None;

        // 4. Else,
        if !map_fn_value.is_undefined() {
            // a. If IsCallable(mapfn) is false, throw a TypeError exception.
            if !map_fn_value.is_function() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&map_fn_value]);
            }

            // b. Let mapping be true.
            map_fn = Some(map_fn_value.as_function());
        }

        // 5. Let usingIterator be ? GetMethod(source, @@iterator).
        let using_iterator = source.get_method(vm, &PropertyKey::from(vm.well_known_symbols().iterator))?;

        let (elements, length, target_object) = if let Some(using_iterator) = using_iterator {
            // 6. If usingIterator is not undefined, then
            // a. Let values be ? IteratorToList(? GetIteratorFromMethod(source, usingIterator)).
            let values = iterable_to_list(vm, source, using_iterator)?;

            // b. Let length be the number of elements in values.
            let length = values.len() as u64;

            // c. Let targetObj be ? TypedArrayCreateFromConstructor(ctor, « 𝔽(length) »).
            let target_object = typed_array_create(vm, constructor.as_function(), &[Value::from_f64(length as f64)])?;

            if map_fn.is_none() && set_elements_to_numbers_if_unobservable(&target_object, &values.values()) {
                return Ok(Value::from_object(target_object));
            }

            // NB: An array of the values lets the same loop read them and the elements of an array-like object.
            let realm = vm.current_realm().expect("a builtin runs in a realm");
            let elements: Gc<Object> = Array::create_from(vm, realm, &values.values()).upcast();
            (elements, length, target_object)
        } else {
            // 7. NOTE: source is not an iterable object, so assume it is already an array-like object.
            // 8. Let arrayLike be ! ToObject(source).
            let array_like = source.to_object(vm).must();

            // 9. Let length be ? LengthOfArrayLike(arrayLike).
            let length = length_of_array_like(vm, &array_like)?;

            // 10. Let targetObj be ? TypedArrayCreateFromConstructor(ctor, « 𝔽(length) »).
            let target_object = typed_array_create(vm, constructor.as_function(), &[Value::from_f64(length as f64)])?;
            (array_like, length, target_object)
        };

        // OPTIMIZATION: The loop that calls the mapper is written in JavaScript, where the calls need no native frames.
        if let Some(map_fn) = map_fn {
            let realm = vm.current_realm().expect("a builtin runs in a realm");
            call_function_object(
                vm,
                realm
                    .intrinsics()
                    .map_to_typed_array_abstract_operation_function(vm)
                    .upcast(),
                Value::UNDEFINED,
                &[
                    Value::from_object(target_object),
                    Value::from_object(elements),
                    Value::from_f64(length as f64),
                    Value::from_object(map_fn),
                    this_arg,
                ],
            )?;
            return Ok(Value::from_object(target_object));
        }

        // 11. Let k be 0.
        // 12. Repeat, while k < length,
        for k in 0..length {
            // a. Let propertyKey be ! ToString(𝔽(k)).
            // b. Let kValue be ? Get(arrayLike, propertyKey).
            let k_value = elements.get(vm, &PropertyKey::from_number(k))?;

            // e. Perform ? TypedArraySetElement(targetObj, 𝔽(k), mappedValue).
            // NB: TypedArrayCreateFromConstructor made targetObj at least length elements long, which fits an index.
            let index = CanonicalIndex::new(CanonicalIndexType::Index, k as u32);
            typed_array_set_element(vm, &target_object, index, k_value)?;

            // f. Set k to k + 1.
        }

        // 13. Return targetObj.
        Ok(Value::from_object(target_object))
    }

    // 23.2.2.2 %TypedArray%.of ( ...items ), https://tc39.es/ecma262/#sec-%typedarray%.of
    fn of(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let len be the number of elements in items.
        let length = vm.argument_count();

        // 2. Let C be the this value.
        let constructor = vm.this_value();

        // 3. If IsConstructor(C) is false, throw a TypeError exception.
        if !constructor.is_constructor() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor]);
        }

        // 4. Let newObj be ? TypedArrayCreate(C, « 𝔽(len) »).
        let new_object = typed_array_create(vm, constructor.as_function(), &[Value::from_f64(length as f64)])?;

        // 5. Let k be 0.
        // 6. Repeat, while k < len,
        for k in 0..length {
            // a. Let kValue be items[k].
            let k_value = vm.argument(k);

            // b. Let Pk be ! ToString(𝔽(k)).
            let property_key = PropertyKey::from_number(k as u64);

            // c. Perform ? Set(newObj, Pk, kValue, true).
            new_object.set(vm, &property_key, k_value, ShouldThrowExceptions::Yes)?;

            // d. Set k to k + 1.
        }

        // 7. Return newObj.
        Ok(Value::from_object(new_object))
    }
}
