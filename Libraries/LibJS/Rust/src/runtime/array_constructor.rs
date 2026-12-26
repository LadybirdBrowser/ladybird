/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    SYMBOL_SPECIES_GETTER, call_function_object, construct, get_prototype_from_constructor, length_of_array_like,
};
use crate::runtime::array::Array;
use crate::runtime::array_iterator::{
    ArrayIterator, iterated_array_like_element, iterated_array_like_length, makes_builtin_array_iterator,
    packed_array_iteration_is_unobservable,
};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::{
    IteratorRecordImpl, get_iterator_from_method_impl, iterator_close, iterator_step_value, try_or_close_iterator,
};
use crate::runtime::map::Map;
use crate::runtime::map_iterator::map_iteration_is_unobservable;
use crate::runtime::native_function::{NativeFunction, define_native_function_class, raw_native};
use crate::runtime::object::{PropertyKind, ShouldThrowExceptions};
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::set::Set;
use crate::runtime::set_iterator::set_iteration_is_unobservable;
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;

pub(crate) static IS_ARRAY_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayConstructor::is_array);
/// %Array.of%, whose calls on the Array constructor JIT code makes as array literals.
pub(crate) static OF_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayConstructor::of);

// OPTIMIZATION: Without a mapper, unobservable collection iteration can copy storage directly.
fn array_from_array_set_or_map(
    vm: &Vm,
    realm: Gc<Realm>,
    items: Gc<Object>,
    using_iterator: Gc<FunctionObject>,
) -> Option<Gc<Array>> {
    if let Some(source) = items.downcast::<Array>() {
        if !packed_array_iteration_is_unobservable(vm, realm, &source, using_iterator) {
            return None;
        }

        let array = Array::create(vm, realm, 0, None).must();
        array.indexed_append_packed_elements_of(&source);
        return Some(array);
    }
    if let Some(set) = items.downcast::<Set>() {
        if !set_iteration_is_unobservable(vm, realm, using_iterator) || set.set_size() >= u32::MAX as usize {
            return None;
        }

        let array = Array::create(vm, realm, 0, None).must();
        array.set_indexed_property_elements_to_undefined(set.set_size() as u32);
        let mut index = 0;
        set.for_each_value(|value| {
            array.set_packed_indexed_element(index, value);
            index += 1;
        });
        return Some(array);
    }
    if let Some(map) = items.downcast::<Map>() {
        if !map_iteration_is_unobservable(vm, realm, using_iterator) || map.map_size() >= u32::MAX as usize {
            return None;
        }

        let array = Array::create(vm, realm, 0, None).must();
        array.set_indexed_property_elements_to_undefined(map.map_size() as u32);
        let mut index = 0;
        map.for_each_entry(|key, value| {
            let entry = Array::create_from(vm, realm, &[key, value]);
            array.set_packed_indexed_element(index, Value::from_object(entry));
            index += 1;
        });
        return Some(array);
    }
    None
}

#[repr(C)]
#[derive(Trace)]
pub struct ArrayConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    ArrayConstructor,
    initialize: ArrayConstructor::initialize,
    call: ArrayConstructor::call,
    construct: ArrayConstructor::construct
);

impl ArrayConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ArrayConstructor> {
        realm.create_object(vm, |_| ArrayConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.Array.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;

        // 23.1.2.4 Array.prototype, https://tc39.es/ecma262/#sec-array.prototype
        object.define_direct_property(
            vm,
            &names.prototype,
            Value::from_object(realm.intrinsics().array_prototype(vm)),
            PropertyAttributes::new(0),
        );

        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(
            vm,
            realm,
            &names.from,
            raw_native!(ArrayConstructor::from),
            1,
            attributes,
            None,
        );
        object.define_native_javascript_backed_function(
            vm,
            &names.fromAsync,
            realm.intrinsics().from_async_array_constructor_function(vm),
            1,
            attributes,
        );
        object.define_native_function(vm, realm, &names.isArray, IS_ARRAY_FUNCTION, 1, attributes, None);
        object.define_native_function(vm, realm, &names.of, OF_FUNCTION, 0, attributes, None);

        // 23.1.2.5 get Array [ @@species ], https://tc39.es/ecma262/#sec-get-array-@@species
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
            Value::from_i32(1),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 23.1.1.1 Array ( ...values ), https://tc39.es/ecma262/#sec-array
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If NewTarget is undefined, let newTarget be the active function object; else let newTarget be NewTarget.
        Ok(Value::from_object(Self::construct(
            function,
            vm,
            function.as_function_object_gc(),
        )?))
    }

    // 23.1.1.1 Array ( ...values ), https://tc39.es/ecma262/#sec-array
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");

        // 2. Let proto be ? GetPrototypeFromConstructor(newTarget, "%Array.prototype%").
        // OPTIMIZATION: The intrinsic Array constructor's "prototype" is a non-writable,
        //               non-configurable data property. ArrayCreate already uses it by default.
        let prototype = if new_target == function.as_function_object_gc() {
            None
        } else {
            Some(get_prototype_from_constructor(
                vm,
                new_target,
                Intrinsics::array_prototype,
            )?)
        };

        // 3. Let numberOfArgs be the number of elements in values.
        let values = vm.running_execution_context_ref().arguments();

        // 4-6. Create the array with the requested prototype.
        // OPTIMIZATION: The new array has a writable length and no indexed properties. We can
        //               initialize its own elements and length directly, even with a custom prototype.
        let array = Array::create(vm, realm, 0, prototype).must();
        match values {
            // 4. With no arguments the array is already complete.
            [] => {}
            // 5.d. A single number specifies a length.
            [length] if length.get().is_number() => {
                let length = length.get();
                // i. Let intLen be ! ToUint32(len).
                let int_length = length.to_u32(vm).must();

                // ii. If SameValueZero(intLen, len) is false, throw a RangeError exception.
                if f64::from(int_length) != length.as_f64() {
                    return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array"]);
                }

                // 5.e. Perform ! Set(array, "length", intLen, true).
                array.set_indexed_array_like_size(int_length as usize);
            }
            // 5.c, 6. Otherwise each argument becomes an element.
            _ => array.set_indexed_property_elements_from(values.iter().map(core::cell::Cell::get)),
        }

        // 5.f, 6.f. Return array.
        Ok(array.upcast())
    }

    // 23.1.2.1 Array.from ( items [ , mapfn [ , thisArg ] ] ), https://tc39.es/ecma262/#sec-array.from
    fn from(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let items = vm.argument(0);
        let mapfn_value = vm.argument(1);
        let this_arg = vm.argument(2);

        // 1. Let C be the this value.
        let constructor = vm.this_value();

        // 2. If mapfn is undefined, let mapping be false.
        let mut mapfn = None;

        // 3. Else,
        if !mapfn_value.is_undefined() {
            // a. If IsCallable(mapfn) is false, throw a TypeError exception.
            if !mapfn_value.is_function() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&mapfn_value]);
            }

            // b. Let mapping be true.
            mapfn = Some(mapfn_value.as_function());
        }

        // 4. Let usingIterator be ? GetMethod(items, @@iterator).
        let using_iterator = items.get_method_with_cache(
            vm,
            &PropertyKey::from(vm.well_known_symbols().iterator),
            vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::ArrayFromIteratorMethod),
        )?;

        // 5. If usingIterator is not undefined, then
        if let Some(using_iterator) = using_iterator {
            // OPTIMIZATION: If C is %Array%, then Construct(C) is ArrayCreate(0) with %Array.prototype%, which is not
            //               observable. The new array is also unreachable from user code until we return it, so
            //               appending to its indexed storage is equivalent to CreateDataPropertyOrThrow.
            let constructor_is_intrinsic_array = constructor.is_object()
                && constructor.as_object() == realm.intrinsics().array_constructor(vm).upcast::<Object>();

            if constructor_is_intrinsic_array
                && mapfn.is_none()
                && items.is_object()
                && let Some(array) = array_from_array_set_or_map(vm, realm, items.as_object(), using_iterator)
            {
                return Ok(Value::from_object(array));
            }

            // a. If IsConstructor(C) is true, then
            let array = if constructor.is_constructor() && !constructor_is_intrinsic_array {
                // i. Let A be ? Construct(C).
                construct(vm, constructor.as_function(), &[], None)?
            }
            // b. Else,
            else {
                // i. Let A be ! ArrayCreate(0).
                Array::create(vm, realm, 0, None).must().upcast()
            };

            // d. Let k be 0.
            let mut k: u64 = 0;

            // c. Let iteratorRecord be ? GetIteratorFromMethod(items, usingIterator).
            // OPTIMIZATION: The builtin array iterator reads the length of its array-like and then one element at each
            //               step. Nothing but that can be observed while nothing closes the iterator, so the steps
            //               run here without an iterator, for the elements that are appended to the intrinsic array.
            let iterator = if constructor_is_intrinsic_array
                && items.is_object()
                && makes_builtin_array_iterator(vm, realm, &items.as_object(), using_iterator)
            {
                let array_like = items.as_object();

                // NB: The iterator as it is after `steps` steps. GetIteratorFromMethod reads the next method before
                //     anything reads from items, so this is the builtin method that array iterators had then, also if
                //     a getter of items or mapfn has replaced it since.
                let iterator_after = |steps: u64| {
                    let iterator = ArrayIterator::create(vm, realm, items, PropertyKind::Value);
                    iterator.index.set(steps);
                    let next_method = Value::from_object(realm_watchpoints::array_iterator_builtin_next(realm));
                    IteratorRecordImpl::new(Some(iterator.upcast()), next_method, false)
                };

                while k < u64::from(u32::MAX) {
                    if k >= iterated_array_like_length(vm, &array_like)? {
                        // NB: The array has the k elements that were appended to it, so its length is k.
                        return Ok(Value::from_object(array));
                    }
                    let mut value = iterated_array_like_element(vm, &array_like, k)?;
                    if let Some(mapfn) = mapfn {
                        value = match call_function_object(vm, mapfn, this_arg, &[value, Value::from_f64(k as f64)]) {
                            Ok(mapped_value) => mapped_value,
                            Err(throw) => {
                                return iterator_close(vm, &iterator_after(k + 1), throw.into())
                                    .into_throw_completion_or();
                            }
                        };
                    }
                    array.indexed_append(value, DEFAULT_ATTRIBUTES);
                    k += 1;
                }

                // NB: The steps below take over.
                iterator_after(k)
            } else {
                get_iterator_from_method_impl(vm, items, using_iterator)?
            };

            // e. Repeat,
            loop {
                // i. If k ≥ 2^53 - 1, then
                if k as f64 >= MAX_ARRAY_LIKE_INDEX {
                    // 1. Let error be ThrowCompletion(a newly created TypeError object).
                    let error = vm
                        .throw_completion::<()>(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[])
                        .expect_err("throw_completion throws");

                    // 2. Return ? IteratorClose(iteratorRecord, error).
                    return iterator_close(vm, &iterator, error.into()).into_throw_completion_or();
                }

                // ii. Let Pk be ! ToString(𝔽(k)).
                let property_key = PropertyKey::from_number(k);

                // iii. Let next be ? IteratorStepValue(iteratorRecord).
                let next = iterator_step_value(vm, &iterator)?;

                // iv. If next is DONE, then
                let Some(next) = next else {
                    // 1. Perform ? Set(A, "length", 𝔽(k), true).
                    // OPTIMIZATION: The intrinsic result array has the k elements that were appended to it, so its
                    //               length is k already.
                    if !(constructor_is_intrinsic_array && k <= u64::from(u32::MAX)) {
                        array.set(vm, &NAMES.length, Value::from_f64(k as f64), ShouldThrowExceptions::Yes)?;
                    }

                    // 2. Return A.
                    return Ok(Value::from_object(array));
                };

                // v. If mapping is true, then
                let mapped_value = if let Some(mapfn) = mapfn {
                    // 1. Let mappedValue be Completion(Call(mapfn, thisArg, « nextValue, 𝔽(k) »)).
                    // 2. IfAbruptCloseIterator(mappedValue, iteratorRecord).
                    try_or_close_iterator!(
                        vm,
                        &iterator,
                        call_function_object(vm, mapfn, this_arg, &[next, Value::from_f64(k as f64)])
                    )
                }
                // vi. Else, let mappedValue be nextValue.
                else {
                    next
                };

                // vii. Let defineStatus be Completion(CreateDataPropertyOrThrow(A, Pk, mappedValue)).
                // viii. IfAbruptCloseIterator(defineStatus, iteratorRecord).
                // OPTIMIZATION: The intrinsic result array is unreachable by user code, so append directly.
                if constructor_is_intrinsic_array && k < u64::from(u32::MAX) {
                    array.indexed_append(mapped_value, DEFAULT_ATTRIBUTES);
                } else {
                    try_or_close_iterator!(
                        vm,
                        &iterator,
                        array.create_data_property_or_throw(vm, &property_key, mapped_value)
                    );
                }

                // ix. Set k to k + 1.
                k += 1;
            }
        }

        // 6. NOTE: items is not an Iterable so assume it is an array-like object.

        // 7. Let arrayLike be ! ToObject(items).
        let array_like = items.to_object(vm).must();

        // 8. Let len be ? LengthOfArrayLike(arrayLike).
        let length = length_of_array_like(vm, &array_like)?;

        // 9. If IsConstructor(C) is true, then
        let array = if constructor.is_constructor() {
            // a. Let A be ? Construct(C, « 𝔽(len) »).
            construct(vm, constructor.as_function(), &[Value::from_f64(length as f64)], None)?
        } else {
            // a. Let A be ? ArrayCreate(len).
            Array::create(vm, realm, length, None)?.upcast()
        };

        // 11. Let k be 0.
        // 12. Repeat, while k < len,
        for k in 0..length {
            // a. Let Pk be ! ToString(𝔽(k)).
            let property_key = PropertyKey::from_number(k);

            // b. Let kValue be ? Get(arrayLike, Pk).
            let k_value = array_like.get(vm, &property_key)?;

            // c. If mapping is true, then
            let mapped_value = if let Some(mapfn) = mapfn {
                // i. Let mappedValue be ? Call(mapfn, thisArg, « kValue, 𝔽(k) »).
                call_function_object(vm, mapfn, this_arg, &[k_value, Value::from_f64(k as f64)])?
            }
            // d. Else, let mappedValue be kValue.
            else {
                k_value
            };

            // e. Perform ? CreateDataPropertyOrThrow(A, Pk, mappedValue).
            array.create_data_property_or_throw(vm, &property_key, mapped_value)?;

            // f. Set k to k + 1.
        }

        // 13. Perform ? Set(A, "length", 𝔽(len), true).
        array.set(
            vm,
            &NAMES.length,
            Value::from_f64(length as f64),
            ShouldThrowExceptions::Yes,
        )?;

        // 14. Return A.
        Ok(Value::from_object(array))
    }

    // 23.1.2.2 Array.isArray ( arg ), https://tc39.es/ecma262/#sec-array.isarray
    fn is_array(vm: &Vm) -> ThrowCompletionOr<Value> {
        let arg = vm.argument(0);

        // 1. Return ? IsArray(arg).
        Ok(Value::from_bool(arg.is_array(vm)?))
    }

    // 23.1.2.3 Array.of ( ...items ), https://tc39.es/ecma262/#sec-array.of
    fn of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let len be the number of elements in items.
        let length = vm.argument_count();

        // 2. Let lenNumber be 𝔽(len).
        let length_number = Value::from_f64(length as f64);

        // 3. Let C be the this value.
        let constructor = vm.this_value();

        // 4. If IsConstructor(C) is true, then
        let array = if constructor.is_constructor() {
            // a. Let A be ? Construct(C, « lenNumber »).
            construct(
                vm,
                constructor.as_function(),
                &[Value::from_f64(vm.argument_count() as f64)],
                None,
            )?
        } else {
            // a. Let A be ? ArrayCreate(len).
            Array::create(vm, realm, length as u64, None)?.upcast()
        };

        // 6. Let k be 0.
        // 7. Repeat, while k < len,
        for k in 0..length {
            // a. Let kValue be items[k].
            let k_value = vm.argument(k);

            // b. Let Pk be ! ToString(𝔽(k)).
            let property_key = PropertyKey::from_number(k as u64);

            // c. Perform ? CreateDataPropertyOrThrow(A, Pk, kValue).
            array.create_data_property_or_throw(vm, &property_key, k_value)?;

            // d. Set k to k + 1.
        }

        // 8. Perform ? Set(A, "length", lenNumber, true).
        array.set(vm, &NAMES.length, length_number, ShouldThrowExceptions::Yes)?;

        // 9. Return A.
        Ok(Value::from_object(array))
    }

    /// Whether @@species still resolves to the intrinsic getter, which hands back its this value, so that an
    /// ArraySpeciesCreate that reaches this constructor observes nothing and constructs an Array.
    pub fn has_intrinsic_symbol_species_getter(&self, vm: &Vm) -> bool {
        let Some(species) = self.storage_get(vm, &PropertyKey::from(vm.well_known_symbols().species)) else {
            return false;
        };
        if !species.value.is_accessor() {
            return false;
        }
        let Some(getter) = species.value.as_accessor().getter(vm) else {
            return false;
        };
        is_raw_native_function_running(vm, getter, SYMBOL_SPECIES_GETTER)
    }
}
