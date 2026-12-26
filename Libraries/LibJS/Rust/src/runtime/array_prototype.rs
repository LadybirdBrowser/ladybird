/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::RefCell;
use std::collections::HashSet;

use ak::Utf16String;
use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::bytecode::executable::StaticPropertyLookupCacheSite;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::{IndexedStorageKind, Object};
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    call_function_object, checked_js_string_length_sum, construct, get_function_realm, length_of_array_like,
    max_js_string_length,
};
use crate::runtime::array::{ARRAY_OBJECT_METHODS, Array, Holes, compare_array_elements, sort_indexed_properties};
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::{AkDouble, ErrorType};
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::raw_native;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object::{PropertyKind, ShouldThrowExceptions, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::value::{PreferredType, append_number_to_string, is_strictly_equal, same_value_zero};
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;
use crate::utf16::{Utf16StringBuilder, Utf16View};

thread_local! {
    /// The objects Array.prototype.join and Array.prototype.toLocaleString are joining, by address. Each join keeps its
    /// object alive while it is in here.
    static ARRAY_JOIN_SEEN_OBJECTS: RefCell<HashSet<usize, foldhash::fast::RandomState>> =
        RefCell::new(HashSet::default());
}

/// Takes an object out of the seen objects of joins when its join returns.
struct UnseeObjectGuard {
    object_address: usize,
}

impl Drop for UnseeObjectGuard {
    fn drop(&mut self) {
        ARRAY_JOIN_SEEN_OBJECTS.with_borrow_mut(|seen_objects| seen_objects.remove(&self.object_address));
    }
}

/// Adds `object` to the seen objects of joins until the guard is dropped, unless a join already sees it.
fn see_object_unless_seen(object: Gc<Object>) -> Option<UnseeObjectGuard> {
    let object_address = object.as_ptr().addr();
    ARRAY_JOIN_SEEN_OBJECTS
        .with_borrow_mut(|seen_objects| seen_objects.insert(object_address))
        .then(|| UnseeObjectGuard { object_address })
}

/// Whether a join sees `object`: whether a join of it is running.
#[cfg(feature = "jit")]
fn is_object_seen(object: Gc<Object>) -> bool {
    let object_address = object.as_ptr().addr();
    ARRAY_JOIN_SEEN_OBJECTS.with_borrow(|seen_objects| seen_objects.contains(&object_address))
}

/// %Array.prototype%, which is an Array exotic object.
#[repr(C)]
#[derive(Trace)]
pub struct ArrayPrototype {
    base: Array,
}

define_object_class!(ArrayPrototype, extends: [Array, Object], methods: {
    initialize: ArrayPrototype::initialize,
    ..ARRAY_OBJECT_METHODS
});

/// The element at `index` of an object whose indexed storage nothing intercepts, if it has one there. Holes and
/// elements of dictionary storage, which may be accessors, are left to a [[Get]].
fn own_plain_indexed_element(object: &Object, index: u64) -> Option<Value> {
    if object.may_interfere_with_indexed_property_access() {
        return None;
    }
    if !matches!(
        object.indexed_storage_kind(),
        IndexedStorageKind::Packed | IndexedStorageKind::Holey
    ) {
        return None;
    }
    Some(object.indexed_get(u32::try_from(index).ok()?)?.value)
}

fn property_key(index: u64) -> PropertyKey {
    PropertyKey::from_number(index)
}

fn number(value: u64) -> Value {
    Value::from_f64(value as f64)
}

/// AK::max(a, b) for doubles.
fn max(a: f64, b: f64) -> f64 {
    if a < b { b } else { a }
}

/// AK::min(a, b) for doubles.
fn min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// AK::clamp(value, min, max) for doubles.
fn clamp(value: f64, min: f64, max: f64) -> f64 {
    assert!(max >= min);
    if value > max {
        return max;
    }
    if value < min {
        return min;
    }
    value
}

/// The native functions of Array.prototype.concat, includes, indexOf, join, pop, push, reverse, shift, slice, splice
/// and unshift, which JIT code knows.
pub(crate) static CONCAT_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::concat);
pub(crate) static INCLUDES_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::includes);
pub(crate) static INDEX_OF_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::index_of);
pub(crate) static JOIN_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::join);
pub(crate) static POP_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::pop);
pub(crate) static PUSH_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::push);
pub(crate) static REVERSE_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::reverse);
pub(crate) static SHIFT_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::shift);
pub(crate) static SLICE_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::slice);
pub(crate) static SPLICE_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::splice);
pub(crate) static UNSHIFT_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::unshift);
/// %Array.prototype.entries%, %Array.prototype.keys%, and %Array.prototype.values%, which is also
/// %Array.prototype%[@@iterator], which JIT code calls through runtime helpers.
pub(crate) static ENTRIES_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::entries);
pub(crate) static KEYS_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::keys);
pub(crate) static VALUES_FUNCTION: RawNativeFunctionPointer = raw_native!(ArrayPrototype::values);

impl ArrayPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ArrayPrototype> {
        realm.create_prototype_object(vm, |_| ArrayPrototype {
            base: Array::new_with_class(vm, Self::CLASS, realm, realm.object_prototype()),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        let define_native_function = |name: &PropertyKey, function: RawNativeFunctionPointer, length: i32| {
            object.define_native_function(vm, realm, name, function, length, attributes, None);
        };
        let intrinsics = realm.intrinsics();
        let define_native_javascript_backed_function =
            |name: &PropertyKey, function: Gc<NativeJavaScriptBackedFunction>| {
                object.define_native_javascript_backed_function(vm, name, function, 1, attributes);
            };

        object.define_native_function(
            vm,
            realm,
            &names.at,
            raw_native!(ArrayPrototype::at),
            1,
            attributes,
            Some(Builtin::ArrayPrototypeAt),
        );
        define_native_function(&names.concat, CONCAT_FUNCTION, 1);
        define_native_function(&names.copyWithin, raw_native!(ArrayPrototype::copy_within), 2);
        define_native_function(&names.entries, ENTRIES_FUNCTION, 0);
        define_native_javascript_backed_function(&names.every, intrinsics.every_array_prototype_function(vm));
        define_native_function(&names.fill, raw_native!(ArrayPrototype::fill), 1);
        define_native_javascript_backed_function(&names.filter, intrinsics.filter_array_prototype_function(vm));
        define_native_javascript_backed_function(&names.find, intrinsics.find_array_prototype_function(vm));
        define_native_javascript_backed_function(&names.findIndex, intrinsics.find_index_array_prototype_function(vm));
        define_native_javascript_backed_function(&names.findLast, intrinsics.find_last_array_prototype_function(vm));
        define_native_javascript_backed_function(
            &names.findLastIndex,
            intrinsics.find_last_index_array_prototype_function(vm),
        );
        define_native_function(&names.flat, raw_native!(ArrayPrototype::flat), 0);
        define_native_function(&names.flatMap, raw_native!(ArrayPrototype::flat_map), 1);
        define_native_javascript_backed_function(&names.forEach, intrinsics.for_each_array_prototype_function(vm));
        define_native_function(&names.includes, INCLUDES_FUNCTION, 1);
        define_native_function(&names.indexOf, INDEX_OF_FUNCTION, 1);
        define_native_function(&names.join, JOIN_FUNCTION, 1);
        define_native_function(&names.keys, KEYS_FUNCTION, 0);
        define_native_function(&names.lastIndexOf, raw_native!(ArrayPrototype::last_index_of), 1);
        define_native_javascript_backed_function(&names.map, intrinsics.map_array_prototype_function(vm));
        define_native_function(&names.pop, POP_FUNCTION, 0);
        define_native_function(&names.push, PUSH_FUNCTION, 1);
        define_native_javascript_backed_function(&names.reduce, intrinsics.reduce_array_prototype_function(vm));
        define_native_javascript_backed_function(
            &names.reduceRight,
            intrinsics.reduce_right_array_prototype_function(vm),
        );
        define_native_function(&names.reverse, REVERSE_FUNCTION, 0);
        define_native_function(&names.shift, SHIFT_FUNCTION, 0);
        define_native_function(&names.slice, SLICE_FUNCTION, 2);
        define_native_javascript_backed_function(&names.some, intrinsics.some_array_prototype_function(vm));
        define_native_function(&names.sort, raw_native!(ArrayPrototype::sort), 1);
        define_native_function(&names.splice, SPLICE_FUNCTION, 2);
        define_native_function(&names.toLocaleString, raw_native!(ArrayPrototype::to_locale_string), 0);
        define_native_function(&names.toReversed, raw_native!(ArrayPrototype::to_reversed), 0);
        define_native_function(&names.toSorted, raw_native!(ArrayPrototype::to_sorted), 1);
        define_native_function(&names.toSpliced, raw_native!(ArrayPrototype::to_spliced), 2);
        define_native_function(&names.toString, raw_native!(ArrayPrototype::to_string), 0);
        define_native_function(&names.unshift, UNSHIFT_FUNCTION, 1);
        define_native_function(&names.values, VALUES_FUNCTION, 0);
        define_native_function(&names.with, raw_native!(ArrayPrototype::with), 2);

        // Use define_direct_property here instead of define_native_function so that
        // Object.is(Array.prototype[Symbol.iterator], Array.prototype.values)
        // evaluates to true
        // 23.1.3.40 Array.prototype [ @@iterator ] ( ), https://tc39.es/ecma262/#sec-array.prototype-@@iterator
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().iterator),
            object.get_without_side_effects(vm, &names.values),
            attributes,
        );

        // 23.1.3.41 Array.prototype [ @@unscopables ], https://tc39.es/ecma262/#sec-array.prototype-@@unscopables
        let unscopable_list = Object::create(vm, realm, None);
        for name in [
            &names.at,
            &names.copyWithin,
            &names.entries,
            &names.fill,
            &names.find,
            &names.findIndex,
            &names.findLast,
            &names.findLastIndex,
            &names.flat,
            &names.flatMap,
            &names.includes,
            &names.keys,
            &names.toReversed,
            &names.toSorted,
            &names.toSpliced,
            &names.values,
        ] {
            unscopable_list
                .create_data_property_or_throw(vm, name, Value::TRUE)
                .must();
        }

        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().unscopables),
            Value::from_object(unscopable_list),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 23.1.3.1 Array.prototype.at ( index ), https://tc39.es/ecma262/#sec-array.prototype.at
    fn at(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        let length = length_of_array_like(vm, &this_object)?;
        let relative_index = vm.argument(0).to_integer_or_infinity(vm)?;
        if relative_index.is_infinite() {
            return Ok(Value::UNDEFINED);
        }
        let index = if relative_index >= 0.0 {
            relative_index
        } else {
            length as f64 + relative_index
        };
        if index < 0.0 || index >= length as f64 {
            return Ok(Value::UNDEFINED);
        }
        this_object.get(vm, &property_key(index as u64))
    }

    // 23.1.3.2 Array.prototype.concat ( ...items ), https://tc39.es/ecma262/#sec-array.prototype.concat
    fn concat(vm: &Vm) -> ThrowCompletionOr<Value> {
        if vm.argument_count() == 1
            && let Some(result) = try_concat_arrays(vm, vm.this_value(), vm.argument(0))
        {
            return Ok(result);
        }

        let this_object = vm.this_value().to_object(vm)?;

        let result = array_species_create_result(vm, &this_object, 0)?;
        let new_array = result.object();
        let concat_spreadable_key = PropertyKey::from(vm.well_known_symbols().is_concat_spreadable);

        // OPTIMIZATION: Fast path for packed or empty arrays when ArraySpeciesCreate produced an empty default Array and
        //               every object argument is a packed or empty Array without an own or inherited @@isConcatSpreadable,
        //               so every Array is spread and every other value is appended as a single element.
        //               The result must not be one of the inputs, since we copy input storage into it.
        if let Some(array) = this_object.downcast::<Array>()
            && can_spread_in_concat(vm, &array, &concat_spreadable_key)
            && let Some(result_array) = result.as_fast_array()
            && result_array != array
            && result_array.indexed_array_like_size() == 0
            && matches!(
                result_array.indexed_storage_kind(),
                IndexedStorageKind::None | IndexedStorageKind::Packed
            )
        {
            let mut all_fast_path_arguments = true;
            let mut total_length = u64::from(array.indexed_array_like_size());
            for i in 0..vm.argument_count() {
                let arg = vm.argument(i);
                if !arg.is_object() {
                    total_length += 1;
                    continue;
                }

                let Some(argument_array) = arg.as_object().downcast::<Array>().filter(|argument_array| {
                    *argument_array != result_array && can_spread_in_concat(vm, argument_array, &concat_spreadable_key)
                }) else {
                    all_fast_path_arguments = false;
                    break;
                };
                total_length += u64::from(argument_array.indexed_array_like_size());
            }

            if all_fast_path_arguments && let Ok(total_length) = u32::try_from(total_length) {
                result_array.reserve_packed_elements(total_length);
                let append_array = |source: &Array| {
                    if source.indexed_storage_kind() == IndexedStorageKind::Packed {
                        result_array.indexed_append_packed_elements_of(source);
                    }
                };

                append_array(&array);
                for argument_index in 0..vm.argument_count() {
                    let arg = vm.argument(argument_index);
                    if arg.is_object() {
                        append_array(
                            &arg.as_object()
                                .downcast::<Array>()
                                .expect("every object argument of the fast path is an Array"),
                        );
                    } else {
                        result_array.indexed_append(arg, DEFAULT_ATTRIBUTES);
                    }
                }
                return Ok(Value::from_object(result_array));
            }
        }

        let mut n: u64 = 0;

        // 23.1.3.2.1 IsConcatSpreadable ( O ), https://tc39.es/ecma262/#sec-isconcatspreadable
        let is_concat_spreadable = |val: Value| -> ThrowCompletionOr<bool> {
            if !val.is_object() {
                return Ok(false);
            }
            let object = val.as_object();
            let spreadable = object.get(vm, &concat_spreadable_key)?;
            if !spreadable.is_undefined() {
                return Ok(spreadable.to_boolean());
            }

            val.is_array(vm)
        };

        let mut append_to_new_array = |arg: Value| -> ThrowCompletionOr<()> {
            let spreadable = is_concat_spreadable(arg)?;
            if spreadable {
                assert!(arg.is_object());
                let obj = arg.as_object();
                let length = length_of_array_like(vm, &obj)?;

                if (n + length) as f64 > MAX_ARRAY_LIKE_INDEX {
                    return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
                }

                // Even when another argument needs the general path, a packed Array has only own data
                // properties to copy. Recheck the result here, after any spreadability and length getters:
                // a species constructor can expose it to those getters, or return an input itself.
                if n + length <= u64::from(u32::MAX)
                    && let Some(source) = obj.downcast::<Array>()
                    && source.is_simple_packed_array()
                    && let Some(result) = fast_array_species_result(new_array)
                    && result != source
                    && u64::from(result.indexed_array_like_size()) == n
                    && matches!(
                        result.indexed_storage_kind(),
                        IndexedStorageKind::None | IndexedStorageKind::Packed
                    )
                {
                    result.indexed_append_packed_elements_of(&source);
                    n += length;
                    return Ok(());
                }

                let mut k: u64 = 0;
                while k < length {
                    if let Some(k_value) = obj.get_if_present(vm, &property_key(k))? {
                        new_array.create_data_property_or_throw(vm, &property_key(n), k_value)?;
                    }
                    n += 1;
                    k += 1;
                }
            } else {
                if n as f64 >= MAX_ARRAY_LIKE_INDEX {
                    return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
                }
                new_array.create_data_property_or_throw(vm, &property_key(n), arg)?;
                n += 1;
            }
            Ok(())
        };

        append_to_new_array(Value::from_object(this_object))?;

        for i in 0..vm.argument_count() {
            append_to_new_array(vm.argument(i))?;
        }

        new_array.set(vm, &NAMES.length, number(n), ShouldThrowExceptions::Yes)?;
        Ok(Value::from_object(new_array))
    }

    // 23.1.3.4 Array.prototype.copyWithin ( target, start [ , end ] ), https://tc39.es/ecma262/#sec-array.prototype.copywithin
    fn copy_within(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        let length = length_of_array_like(vm, &this_object)? as f64;

        let relative_target = vm.argument(0).to_integer_or_infinity(vm)?;

        let mut to = if relative_target < 0.0 {
            max(length + relative_target, 0.0)
        } else {
            min(relative_target, length)
        };

        let relative_start = vm.argument(1).to_integer_or_infinity(vm)?;

        let mut from = if relative_start < 0.0 {
            max(length + relative_start, 0.0)
        } else {
            min(relative_start, length)
        };

        let relative_end = if vm.argument(2).is_undefined() {
            length
        } else {
            vm.argument(2).to_integer_or_infinity(vm)?
        };

        let final_ = if relative_end < 0.0 {
            max(length + relative_end, 0.0)
        } else {
            min(relative_end, length)
        };

        let count = min(final_ - from, length - to);

        let mut direction: i64 = 1;

        if from < to && to < from + count {
            direction = -1;
            from = from + count - 1.0;
            to = to + count - 1.0;
        }

        if count < 0.0 {
            return Ok(Value::from_object(this_object));
        }

        let mut from_i = from as u64;
        let mut to_i = to as u64;
        let mut count_i = count as u64;

        while count_i > 0 {
            if let Some(from_value) = this_object.get_if_present(vm, &property_key(from_i))? {
                this_object.set(vm, &property_key(to_i), from_value, ShouldThrowExceptions::Yes)?;
            } else {
                this_object.delete_property_or_throw(vm, &property_key(to_i))?;
            }

            from_i = from_i.wrapping_add_signed(direction);
            to_i = to_i.wrapping_add_signed(direction);
            count_i -= 1;
        }

        Ok(Value::from_object(this_object))
    }

    // 23.1.3.5 Array.prototype.entries ( ), https://tc39.es/ecma262/#sec-array.prototype.entries
    fn entries(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let this_object = vm.this_value().to_object(vm)?;

        Ok(Value::from_object(ArrayIterator::create(
            vm,
            realm,
            Value::from_object(this_object),
            PropertyKind::KeyAndValue,
        )))
    }

    // 23.1.3.7 Array.prototype.fill ( value [ , start [ , end ] ] ), https://tc39.es/ecma262/#sec-array.prototype.fill
    fn fill(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;

        let length = length_of_array_like(vm, &this_object)?;

        let mut relative_start = 0.0;
        let mut relative_end = length as f64;

        if vm.argument_count() >= 2 {
            relative_start = vm.argument(1).to_integer_or_infinity(vm)?;
            if relative_start == f64::NEG_INFINITY {
                relative_start = 0.0;
            }
        }

        // If end is undefined, let relativeEnd be len; else let relativeEnd be ? ToIntegerOrInfinity(end).
        if vm.argument_count() >= 3 && !vm.argument(2).is_undefined() {
            relative_end = vm.argument(2).to_integer_or_infinity(vm)?;
            if relative_end == f64::NEG_INFINITY {
                relative_end = 0.0;
            }
        }

        let from = if relative_start < 0.0 {
            max(length as f64 + relative_start, 0.0)
        } else {
            min(relative_start, length as f64)
        } as u64;

        let to = if relative_end < 0.0 {
            max(length as f64 + relative_end, 0.0)
        } else {
            min(relative_end, length as f64)
        } as u64;

        // OPTIMIZATION: A whole-array fill can allocate its final storage once and dirty the cards of
        //               existing storage in one go. Check after coercing the bounds, which can run JavaScript.
        // NB: A holey array can have billions of elements without any backing storage. Limit the amount
        //     we allocate up front for it to 128 MiB of values.
        const MAX_FILL_CAPACITY: u64 = 1 << 24;
        if from == 0
            && to == length
            && (1..=MAX_FILL_CAPACITY).contains(&length)
            && let Some(array) = this_object.downcast::<Array>()
            && u64::from(array.indexed_array_like_size()) == length
            && can_write_array_elements_directly(&array)
        {
            array.fill_indexed_elements(vm.argument(0));
            return Ok(Value::from_object(this_object));
        }

        for i in from..to {
            this_object.set(vm, &property_key(i), vm.argument(0), ShouldThrowExceptions::Yes)?;
        }

        Ok(Value::from_object(this_object))
    }

    // 23.1.3.13 Array.prototype.flat ( [ depth ] ), https://tc39.es/ecma262/#sec-array.prototype.flat
    fn flat(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;

        let length = length_of_array_like(vm, &this_object)?;

        let mut depth = 1.0;
        if !vm.argument(0).is_undefined() {
            let depth_num = vm.argument(0).to_integer_or_infinity(vm)?;
            depth = max(depth_num, 0.0);
        }

        let new_array = array_species_create(vm, &this_object, 0)?;

        flatten_into_array(vm, &new_array, &this_object, length, 0, depth, None, Value::UNDEFINED)?;
        Ok(Value::from_object(new_array))
    }

    // 23.1.3.14 Array.prototype.flatMap ( mapperFunction [ , thisArg ] ), https://tc39.es/ecma262/#sec-array.prototype.flatmap
    fn flat_map(vm: &Vm) -> ThrowCompletionOr<Value> {
        let mapper_function = vm.argument(0);
        let this_arg = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let sourceLen be ? LengthOfArrayLike(O).
        let source_length = length_of_array_like(vm, &object)?;

        // 3. If IsCallable(mapperFunction) is false, throw a TypeError exception.
        if !mapper_function.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&mapper_function]);
        }

        // 4. Let A be ? ArraySpeciesCreate(O, 0).
        let array = array_species_create(vm, &object, 0)?;

        // 5. Perform ? FlattenIntoArray(A, O, sourceLen, 0, 1, mapperFunction, thisArg).
        flatten_into_array(
            vm,
            &array,
            &object,
            source_length,
            0,
            1.0,
            Some(mapper_function.as_function()),
            this_arg,
        )?;

        // 6. Return A.
        Ok(Value::from_object(array))
    }

    // 23.1.3.16 Array.prototype.includes ( searchElement [ , fromIndex ] ), https://tc39.es/ecma262/#sec-array.prototype.includes
    fn includes(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        let length = length_of_array_like(vm, &this_object)?;
        if length == 0 {
            return Ok(Value::FALSE);
        }
        let from_argument = vm.argument(1).to_integer_or_infinity(vm)?;
        let Some(from_index) = search_start(length, from_argument) else {
            return Ok(Value::FALSE);
        };
        let value_to_find = vm.argument(0);
        if let Some(result) = packed_array_includes(this_object, length, value_to_find, from_index) {
            return Ok(result);
        }
        if let Some(index) = host_object_index_of(this_object, length, value_to_find, from_index) {
            return Ok(Value::from_bool(index != Value::from_i32(-1)));
        }
        for i in from_index..length {
            let element = this_object.get(vm, &property_key(i))?;
            if same_value_zero(element, value_to_find) {
                return Ok(Value::TRUE);
            }
        }
        Ok(Value::FALSE)
    }

    // 23.1.3.17 Array.prototype.indexOf ( searchElement [ , fromIndex ] ), https://tc39.es/ecma262/#sec-array.prototype.indexof
    fn index_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_element = vm.argument(0);
        let from_index = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 3. If len is 0, return -1𝔽.
        if length == 0 {
            return Ok(Value::from_i32(-1));
        }

        // 4. Let n be ? ToIntegerOrInfinity(fromIndex).
        let n = from_index.to_integer_or_infinity(vm)?;

        // 5. Assert: If fromIndex is undefined, then n is 0.
        if from_index.is_undefined() {
            assert!(n == 0.0);
        }

        let Some(mut k) = search_start(length, n) else {
            return Ok(Value::from_i32(-1));
        };

        if let Some(result) = packed_array_index_of(object, length, search_element, k) {
            return Ok(result);
        }
        if let Some(index) = host_object_index_of(object, length, search_element, k) {
            return Ok(index);
        }

        // 10. Repeat, while k < len,
        while k < length {
            let property_key = property_key(k);

            // a. Let kPresent be ? HasProperty(O, ! ToString(𝔽(k))).
            // b. If kPresent is true, then
            //    i. Let elementK be ? Get(O, ! ToString(𝔽(k))).
            if let Some(element_k) = object.get_if_present(vm, &property_key)? {
                // ii. Let same be IsStrictlyEqual(searchElement, elementK).
                let same = is_strictly_equal(search_element, element_k);

                // iii. If same is true, return 𝔽(k).
                if same {
                    return Ok(number(k));
                }
            }

            // c. Set k to k + 1.
            k += 1;
        }

        // 11. Return -1𝔽.
        Ok(Value::from_i32(-1))
    }

    // 23.1.3.18 Array.prototype.join ( separator ), https://tc39.es/ecma262/#sec-array.prototype.join
    fn join(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let obj be ? ToObject(this value).
        let this_object = vm.this_value().to_object(vm)?;

        // This is not part of the spec, but all major engines do some kind of circular reference checks.
        // FWIW: engine262, a "100% spec compliant" ECMA-262 impl, aborts with "too much recursion".
        // Same applies to Array.prototype.toLocaleString().
        let Some(_unsee_object_guard) = see_object_unless_seen(this_object) else {
            return Ok(Value::from_string(PrimitiveString::create(vm, Utf16String::default())));
        };

        // 2. Let length be ? LengthOfArrayLike(obj).
        let length = length_of_array_like(vm, &this_object)?;

        // 3. If separator is undefined, let sep be ",".
        // 4. Else, let sep be ? ToString(separator).
        let separator = if vm.argument(0).is_undefined() {
            None
        } else {
            Some(vm.argument(0).to_utf16_string(vm)?)
        };
        let separator = separator.as_ref().map_or(Utf16View::Ascii(b","), Utf16View::of_string);

        if let Some(result) = join_primitive_elements(this_object, length, separator) {
            return Ok(Value::from_string(PrimitiveString::create(vm, result)));
        }

        // 5. Let result be the empty String.
        let mut builder = join_builder(length, separator);
        let check_length = |length, additional| {
            checked_js_string_length_sum(vm, length, additional, ErrorType::StringSizeMustNotOverflow)
        };

        // 6. Let k be 0.
        // 7. Repeat, while k < length,
        for k in 0..length {
            // a. If k > 0, set result to the string-concatenation of result and sep.
            if k > 0 {
                check_length(builder.len(), separator.length_in_code_units())?;
                builder.append(separator);
            }

            // b. Let element be ? Get(obj, ! ToString(𝔽(k))).
            // OPTIMIZATION: Read the elements of objects whose indexed storage nothing intercepts directly. Converting
            //               an element may run code that changes the object, so this is checked for every element.
            let element = match own_plain_indexed_element(&this_object, k) {
                Some(element) => element,
                None => this_object.get(vm, &property_key(k))?,
            };

            // c. If element is neither undefined nor null, then
            if !element.is_nullish() {
                // i. Let elementString be ? ToString(element).
                // ii. Set result to the string-concatenation of result and elementString.
                // OPTIMIZATION: Strings and numbers are appended without making a string of their own first. ToString
                //               of an object is ToString of ? ToPrimitive(object, string), which is usually a string.
                let primitive = if element.is_object() {
                    element.to_primitive(vm, PreferredType::String)?
                } else {
                    element
                };
                if primitive.is_string() {
                    let string = primitive.as_string();
                    check_length(builder.len(), string.length_in_utf16_code_units())?;
                    builder.append(string.utf16_string_view());
                } else if primitive.is_number() {
                    append_number_to_string(&mut builder, primitive.as_f64());
                    check_length(builder.len(), 0)?;
                } else {
                    let element_string = primitive.to_utf16_string(vm)?;
                    check_length(builder.len(), element_string.length_in_code_units())?;
                    builder.append(Utf16View::of_string(&element_string));
                }
            }

            // d. Set k to k + 1.
        }

        // 8. Return result.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.to_utf16_string(),
        )))
    }

    // 23.1.3.19 Array.prototype.keys ( ), https://tc39.es/ecma262/#sec-array.prototype.keys
    fn keys(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let this_object = vm.this_value().to_object(vm)?;

        Ok(Value::from_object(ArrayIterator::create(
            vm,
            realm,
            Value::from_object(this_object),
            PropertyKind::Key,
        )))
    }

    // 23.1.3.20 Array.prototype.lastIndexOf ( searchElement [ , fromIndex ] ), https://tc39.es/ecma262/#sec-array.prototype.lastindexof
    fn last_index_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let search_element = vm.argument(0);
        let from_index = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 3. If len is 0, return -1𝔽.
        if length == 0 {
            return Ok(Value::from_i32(-1));
        }

        // 4. If fromIndex is present, let n be ? ToIntegerOrInfinity(fromIndex); else let n be len - 1.
        let n = if vm.argument_count() >= 2 {
            from_index.to_integer_or_infinity(vm)?
        } else {
            length as f64 - 1.0
        };

        // 5. If n is -∞, return -1𝔽.
        if n == f64::NEG_INFINITY {
            return Ok(Value::from_i32(-1));
        }

        let mut k: i64;

        // 6. If n ≥ 0, then
        if n >= 0.0 {
            // a. Let k be min(n, len - 1).
            k = min(n, length as f64 - 1.0) as i64;
        }
        // 7. Else,
        else {
            //  a. Let k be len + n.
            let relative_k = length as f64 + n;

            // AD-HOC: A large negative fromIndex visits nothing. Clamp k to -1 rather than converting an
            //         out-of-range value to a signed type.
            k = if relative_k < 0.0 { -1 } else { relative_k as i64 };
        }

        // 8. Repeat, while k ≥ 0,
        while k >= 0 {
            let property_key = property_key(k as u64);

            // a. Let kPresent be ? HasProperty(O, ! ToString(𝔽(k))).
            // b. If kPresent is true, then
            //    i. Let elementK be ? Get(O, ! ToString(𝔽(k))).
            if let Some(element_k) = object.get_if_present(vm, &property_key)? {
                // ii. Let same be IsStrictlyEqual(searchElement, elementK).
                let same = is_strictly_equal(search_element, element_k);

                // iii. If same is true, return 𝔽(k).
                if same {
                    return Ok(number(k as u64));
                }
            }

            // c. Set k to k - 1.
            k -= 1;
        }

        // 9. Return -1𝔽.
        Ok(Value::from_i32(-1))
    }

    // 23.1.3.22 Array.prototype.pop ( ), https://tc39.es/ecma262/#sec-array.prototype.pop
    fn pop(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;

        // OPTIMIZATION: Fast path for packed arrays.
        if let Some(array) = this_object.downcast::<Array>()
            && array.is_simple_packed_array()
            && array.length_is_writable()
        {
            if array.indexed_array_like_size() == 0 {
                return Ok(Value::UNDEFINED);
            }
            let last = array.indexed_take_last();
            if last.value.is_empty() {
                return Ok(Value::UNDEFINED);
            }
            return Ok(last.value);
        }

        let length = length_of_array_like(vm, &this_object)?;
        if length == 0 {
            this_object.set(vm, &NAMES.length, Value::from_i32(0), ShouldThrowExceptions::Yes)?;
            return Ok(Value::UNDEFINED);
        }
        let index = length - 1;
        let element = this_object.get(vm, &property_key(index))?;
        this_object.delete_property_or_throw(vm, &property_key(index))?;
        this_object.set(vm, &NAMES.length, number(index), ShouldThrowExceptions::Yes)?;
        Ok(element)
    }

    // 23.1.3.23 Array.prototype.push ( ...items ), https://tc39.es/ecma262/#sec-array.prototype.push
    fn push(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;

        if let Some(array) = this_object.downcast::<Array>()
            && has_unobservable_element_writes(&array)
        {
            let arguments = vm.running_execution_context_ref().arguments();
            // OPTIMIZATION: A first push of several values can allocate their storage in one go,
            //               just like the Array constructor. For a single value indexed_append()
            //               leaves room for the next one.
            if array.indexed_storage_kind() == IndexedStorageKind::None && arguments.len() > 1 {
                array.set_indexed_property_elements_from(arguments.iter().map(core::cell::Cell::get));
            } else {
                for argument in arguments {
                    array.indexed_append(argument.get(), DEFAULT_ATTRIBUTES);
                }
            }
            return Ok(Value::from_f64(f64::from(array.indexed_array_like_size())));
        }

        let length = length_of_array_like(vm, &this_object)?;
        let argument_count = vm.argument_count() as u64;
        let new_length = length + argument_count;
        if new_length as f64 > MAX_ARRAY_LIKE_INDEX {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
        }
        for i in 0..argument_count {
            this_object.set(
                vm,
                &property_key(length + i),
                vm.argument(i as usize),
                ShouldThrowExceptions::Yes,
            )?;
        }
        let new_length_value = number(new_length);
        this_object.set(vm, &NAMES.length, new_length_value, ShouldThrowExceptions::Yes)?;
        Ok(new_length_value)
    }

    // 23.1.3.26 Array.prototype.reverse ( ), https://tc39.es/ecma262/#sec-array.prototype.reverse
    fn reverse(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        if let Some(result) = try_reverse_array(this_object) {
            return Ok(result);
        }
        let length = length_of_array_like(vm, &this_object)?;

        let middle = length / 2;
        for lower in 0..middle {
            let upper = length - lower - 1;

            let lower_value = this_object.get_if_present(vm, &property_key(lower))?;
            let upper_value = this_object.get_if_present(vm, &property_key(upper))?;
            match (lower_value, upper_value) {
                (Some(lower_value), Some(upper_value)) => {
                    this_object.set(vm, &property_key(lower), upper_value, ShouldThrowExceptions::Yes)?;
                    this_object.set(vm, &property_key(upper), lower_value, ShouldThrowExceptions::Yes)?;
                }
                (None, Some(upper_value)) => {
                    this_object.set(vm, &property_key(lower), upper_value, ShouldThrowExceptions::Yes)?;
                    this_object.delete_property_or_throw(vm, &property_key(upper))?;
                }
                (Some(lower_value), None) => {
                    this_object.delete_property_or_throw(vm, &property_key(lower))?;
                    this_object.set(vm, &property_key(upper), lower_value, ShouldThrowExceptions::Yes)?;
                }
                (None, None) => {}
            }
        }

        Ok(Value::from_object(this_object))
    }

    // 23.1.3.27 Array.prototype.shift ( ), https://tc39.es/ecma262/#sec-array.prototype.shift
    fn shift(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        if let Some(first) = try_shift_array(this_object) {
            return Ok(first);
        }
        let length = length_of_array_like(vm, &this_object)?;
        if length == 0 {
            this_object.set(vm, &NAMES.length, Value::from_i32(0), ShouldThrowExceptions::Yes)?;
            return Ok(Value::UNDEFINED);
        }

        let first = this_object.get(vm, &property_key(0))?;
        for k in 1..length {
            let from = k;
            let to = k - 1;
            if let Some(from_value) = this_object.get_if_present(vm, &property_key(from))? {
                this_object.set(vm, &property_key(to), from_value, ShouldThrowExceptions::Yes)?;
            } else {
                this_object.delete_property_or_throw(vm, &property_key(to))?;
            }
        }

        this_object.delete_property_or_throw(vm, &property_key(length - 1))?;
        this_object.set(vm, &NAMES.length, number(length - 1), ShouldThrowExceptions::Yes)?;
        Ok(first)
    }

    // 23.1.3.28 Array.prototype.slice ( start, end ), https://tc39.es/ecma262/#sec-array.prototype.slice
    fn slice(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;

        let initial_length = length_of_array_like(vm, &this_object)?;

        let relative_start = vm.argument(0).to_integer_or_infinity(vm)?;

        let actual_start = slice_index(relative_start, initial_length as f64);

        let relative_end = if vm.argument(1).is_undefined() {
            initial_length as f64
        } else {
            vm.argument(1).to_integer_or_infinity(vm)?
        };

        let final_ = slice_index(relative_end, initial_length as f64);

        let count = max(final_ - actual_start, 0.0);

        let result = array_species_create_result(vm, &this_object, count as u64)?;
        let new_array = result.object();

        // OPTIMIZATION: Fast path for packed arrays when ArraySpeciesCreate
        // produced a default Array result.
        if let Some(array) = this_object.downcast::<Array>()
            && can_use_packed_array_fast_path(&array)
            && u64::from(array.indexed_array_like_size()) == initial_length
            && let Some(result_array) = result.as_fast_array()
            && result_array != array
        {
            let start = actual_start as u32;
            let end = final_ as u32;
            // NB: The result ends up with exactly the elements of the slice, as packed data properties with the
            //     default attributes: a species constructor can return an array with more elements, which setting
            //     the length at the end removes, and its storage holds no other attributes.
            result_array.set_packed_slice(&array, start, end.saturating_sub(start));
            return Ok(Value::from_object(result_array));
        }

        let mut index: u64 = 0;
        let mut k = actual_start as u64;

        while (k as f64) < final_ {
            if let Some(value) = this_object.get_if_present(vm, &property_key(k))? {
                new_array.create_data_property_or_throw(vm, &property_key(index), value)?;
            }

            k += 1;
            index += 1;
        }

        new_array.set(vm, &NAMES.length, number(index), ShouldThrowExceptions::Yes)?;
        Ok(Value::from_object(new_array))
    }

    // 23.1.3.30 Array.prototype.sort ( comparator ), https://tc39.es/ecma262/#sec-array.prototype.sort
    fn sort(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If comparator is not undefined and IsCallable(comparator) is false, throw a TypeError exception.
        let comparator = vm.argument(0);
        if !comparator.is_undefined() && !comparator.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&comparator]);
        }

        // 2. Let obj be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 3. Let length be ? LengthOfArrayLike(obj).
        let length = length_of_array_like(vm, &object)?;

        // 4. If length ≤ 1, return obj.
        if length <= 1 {
            return Ok(Value::from_object(object));
        }

        if comparator.is_undefined()
            && let Some(result) = sort_packed_strings(vm, object, length)
        {
            return Ok(result);
        }

        // 5. Let sortCompare be a new Abstract Closure with parameters (x, y) that captures comparator and performs the following steps when called:
        let comparator_function = (!comparator.is_undefined()).then(|| comparator.as_function());
        let sort_compare = |x: Value, y: Value| -> ThrowCompletionOr<f64> {
            // a. Return ? CompareArrayElements(x, y, comparator).
            compare_array_elements(vm, x, y, comparator_function)
        };

        // 6. Let sortedList be ? SortIndexedProperties(obj, length, sortCompare, skip-holes).
        let sorted_list = sort_indexed_properties(vm, &object, length, &sort_compare, Holes::SkipHoles)?;

        // 7. Let itemCount be the number of elements in sortedList.
        let item_count = sorted_list.len() as u64;

        // A comparator can change the receiver, so check the current storage before
        // writing back. Every target must still be a writable own data property.
        if item_count == length
            && let Some(array) = object.downcast::<Array>()
            && array.is_simple_packed_array()
            && u64::from(array.indexed_packed_elements_span_size()) == length
        {
            // SAFETY: Copying the values runs no code and collects no garbage.
            unsafe {
                array.change_indexed_packed_elements(|elements| elements.copy_from_slice(&sorted_list.values()));
            }
            return Ok(Value::from_object(object));
        }

        // 8. Let j be 0.
        let mut j: u64 = 0;

        // 9. Repeat, while j < itemCount,
        while j < item_count {
            // a. Perform ? Set(obj, ! ToString(𝔽(j)), sortedList[j], true).
            let sorted_value = sorted_list.get(j as usize).expect("j is below the item count");
            object.set(vm, &property_key(j), sorted_value, ShouldThrowExceptions::Yes)?;
            // b. Set j to j + 1.
            j += 1;
        }

        // 10. NOTE: The call to SortIndexedProperties in step 6 uses skip-holes. The remaining indices are deleted to preserve the number of holes that were detected and excluded from the sort.

        // 11. Repeat, while j < length,
        while j < length {
            // a. Perform ? DeletePropertyOrThrow(obj, ! ToString(𝔽(j))).
            object.delete_property_or_throw(vm, &property_key(j))?;
            // b. Set j to j + 1.
            j += 1;
        }

        // 12. Return obj.
        Ok(Value::from_object(object))
    }

    // 23.1.3.31 Array.prototype.splice ( start, deleteCount, ...items ), https://tc39.es/ecma262/#sec-array.prototype.splice
    fn splice(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let O be ? ToObject(this value).
        let this_object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let initial_length = length_of_array_like(vm, &this_object)?;

        // 3. Let relativeStart be ? ToIntegerOrInfinity(start).
        let relative_start = vm.argument(0).to_integer_or_infinity(vm)?;

        // 4. If relativeStart = -∞, let actualStart be 0.
        let actual_start = if relative_start == f64::NEG_INFINITY {
            0
        }
        // 5. Else if relativeStart < 0, let actualStart be max(len + relativeStart, 0).
        else if relative_start < 0.0 {
            max(initial_length as i64 as f64 + relative_start, 0.0) as u64
        }
        // 6. Else, let actualStart be min(relativeStart, len).
        else {
            min(relative_start, initial_length as f64) as u64
        };

        // 7. Let itemCount be the number of elements in items.
        let item_count: u64 = if vm.argument_count() >= 2 {
            vm.argument_count() as u64 - 2
        } else {
            0
        };

        // 8. If start is not present, then
        let actual_delete_count = if vm.argument_count() == 0 {
            // a. Let actualDeleteCount be 0.
            0
        }
        // 9. Else if deleteCount is not present, then
        else if vm.argument_count() == 1 {
            // a. Let actualDeleteCount be len - actualStart.
            initial_length - actual_start
        }
        // 10. Else,
        else {
            // a. Let dc be ? ToIntegerOrInfinity(deleteCount).
            let delete_count = vm.argument(1).to_integer_or_infinity(vm)?;

            // b. Let actualDeleteCount be the result of clamping dc between 0 and len - actualStart.
            clamp(delete_count, 0.0, (initial_length - actual_start) as f64) as u64
        };

        // 11. If len + itemCount - actualDeleteCount > 2^53 - 1, throw a TypeError exception.
        if (initial_length + item_count - actual_delete_count) as f64 > MAX_ARRAY_LIKE_INDEX {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
        }

        // 12. Let A be ? ArraySpeciesCreate(O, actualDeleteCount).
        let result = array_species_create_result(vm, &this_object, actual_delete_count)?;
        let removed_elements = result.object();

        // OPTIMIZATION: Fast path for packed arrays when ArraySpeciesCreate
        // produced a default Array result and the splice can mutate indexed
        // storage without going through observable accessors.
        if let Some(array) = this_object.downcast::<Array>()
            && array.is_simple_packed_array()
            && has_unobservable_element_writes(&array)
            && u64::from(array.indexed_array_like_size()) == initial_length
            && actual_start <= u64::from(u32::MAX)
            && actual_delete_count <= u64::from(u32::MAX)
            && item_count <= u64::from(u32::MAX)
            // NB: The removed elements array must not be this array, since we copy from it while shifting its elements.
            && let Some(removed_array) = result.as_fast_array()
            && removed_array != array
        {
            let element = |index: u32| {
                array
                    .indexed_get(index)
                    .expect("a packed array has every element below its size")
                    .value
            };
            let item = |index: u32| vm.argument(2 + index as usize);
            let start = actual_start as u32;
            let delete_count = actual_delete_count as u32;
            let item_count_u32 = item_count as u32;
            let len = array.indexed_array_like_size();

            for i in 0..delete_count {
                removed_array.indexed_put(i, element(start + i), DEFAULT_ATTRIBUTES);
            }

            // NB: A species constructor can return an array with more elements than were removed. The spec sets its
            //     length to actualDeleteCount, which removes them.
            if removed_array.indexed_array_like_size() != delete_count {
                assert!(removed_array.set_indexed_array_like_size(delete_count as usize));
            }

            if item_count_u32 == delete_count {
                for i in 0..item_count_u32 {
                    array.indexed_put(start + i, item(i), DEFAULT_ATTRIBUTES);
                }
            } else if item_count_u32 < delete_count {
                for i in 0..item_count_u32 {
                    array.indexed_put(start + i, item(i), DEFAULT_ATTRIBUTES);
                }

                let shift = delete_count - item_count_u32;
                for i in start + item_count_u32..len - shift {
                    array.indexed_put(i, element(i + shift), DEFAULT_ATTRIBUTES);
                }
                assert!(array.set_indexed_array_like_size((len - shift) as usize));
            } else {
                let growth = item_count_u32 - delete_count;
                let new_length = len + growth;
                assert!(array.set_indexed_array_like_size(new_length as usize));
                let mut i = new_length;
                while i > start + item_count_u32 {
                    array.indexed_put(i - 1, element(i - 1 - growth), DEFAULT_ATTRIBUTES);
                    i -= 1;
                }
                for i in 0..item_count_u32 {
                    array.indexed_put(start + i, item(i), DEFAULT_ATTRIBUTES);
                }

                if array.indexed_storage_kind() == IndexedStorageKind::Holey && array.indexed_array_like_size() != 0 {
                    let last_index = array.indexed_array_like_size() - 1;
                    let last_value = array
                        .indexed_get(last_index)
                        .expect("every index of the spliced array has an element");
                    array.indexed_put(last_index, last_value.value, DEFAULT_ATTRIBUTES);
                }
            }

            return Ok(Value::from_object(removed_array));
        }

        // 13. Let k be 0.
        // 14. Repeat, while k < actualDeleteCount,
        for k in 0..actual_delete_count {
            // a. Let from be ! ToString(𝔽(actualStart + k)).
            let from = property_key(actual_start + k);

            // b. If ? HasProperty(O, from) is true, then
            //    i. Let fromValue be ? Get(O, from).
            if let Some(from_value) = this_object.get_if_present(vm, &from)? {
                // ii. Perform ? CreateDataPropertyOrThrow(A, ! ToString(𝔽(k)), fromValue).
                removed_elements.create_data_property_or_throw(vm, &property_key(k), from_value)?;
            }

            // c. Set k to k + 1.
        }

        // 15. Perform ? Set(A, "length", 𝔽(actualDeleteCount), true).
        removed_elements.set(
            vm,
            &NAMES.length,
            number(actual_delete_count),
            ShouldThrowExceptions::Yes,
        )?;

        // 16. If itemCount < actualDeleteCount, then
        if item_count < actual_delete_count {
            // a. Set k to actualStart.
            // b. Repeat, while k < (len - actualDeleteCount),
            for k in actual_start..initial_length - actual_delete_count {
                // i. Let from be ! ToString(𝔽(k + actualDeleteCount)).
                let from = property_key(k + actual_delete_count);

                // ii. Let to be ! ToString(𝔽(k + itemCount)).
                let to = property_key(k + item_count);

                // iii. If ? HasProperty(O, from) is true, then
                //      1. Let fromValue be ? Get(O, from).
                if let Some(from_value) = this_object.get_if_present(vm, &from)? {
                    // 2. Perform ? Set(O, to, fromValue, true).
                    this_object.set(vm, &to, from_value, ShouldThrowExceptions::Yes)?;
                }
                // iv. Else,
                else {
                    // 1. Perform ? DeletePropertyOrThrow(O, to).
                    this_object.delete_property_or_throw(vm, &to)?;
                }

                // v. Set k to k + 1.
            }

            // c. Set k to len.
            // d. Repeat, while k > (len - actualDeleteCount + itemCount),
            let mut k = initial_length;
            while k > initial_length - actual_delete_count + item_count {
                // i. Perform ? DeletePropertyOrThrow(O, ! ToString(𝔽(k - 1))).
                this_object.delete_property_or_throw(vm, &property_key(k - 1))?;

                // ii. Set k to k - 1.
                k -= 1;
            }
        }
        // 17. Else if itemCount > actualDeleteCount, then
        else if item_count > actual_delete_count {
            // a. Set k to (len - actualDeleteCount).
            // b. Repeat, while k > actualStart,
            let mut k = initial_length - actual_delete_count;
            while k > actual_start {
                // i. Let from be ! ToString(𝔽(k + actualDeleteCount - 1)).
                let from = property_key(k + actual_delete_count - 1);

                // ii. Let to be ! ToString(𝔽(k + itemCount - 1)).
                let to = property_key(k + item_count - 1);

                // iii. If ? HasProperty(O, from) is true, then
                //      1. Let fromValue be ? Get(O, from).
                if let Some(from_value) = this_object.get_if_present(vm, &from)? {
                    // 2. Perform ? Set(O, to, fromValue, true).
                    this_object.set(vm, &to, from_value, ShouldThrowExceptions::Yes)?;
                }
                // iv. Else,
                else {
                    // 1. Perform ? DeletePropertyOrThrow(O, to).
                    this_object.delete_property_or_throw(vm, &to)?;
                }

                // v. Set k to k - 1.
                k -= 1;
            }
        }

        // 18. Set k to actualStart.
        // 19. For each element E of items, do
        for (k, element_index) in (actual_start..).zip(2..vm.argument_count()) {
            let element = vm.argument(element_index);

            // a. Perform ? Set(O, ! ToString(𝔽(k)), E, true).
            this_object.set(vm, &property_key(k), element, ShouldThrowExceptions::Yes)?;

            // b. Set k to k + 1.
        }

        // 20. Perform ? Set(O, "length", 𝔽(len - actualDeleteCount + itemCount), true).
        this_object.set(
            vm,
            &NAMES.length,
            number(initial_length - actual_delete_count + item_count),
            ShouldThrowExceptions::Yes,
        )?;

        // 21. Return A.
        Ok(Value::from_object(removed_elements))
    }

    // 23.1.3.32 Array.prototype.toLocaleString ( [ reserved1 [ , reserved2 ] ] ), https://tc39.es/ecma262/#sec-array.prototype.tolocalestring
    // 20.5.1 Array.prototype.toLocaleString ( [ locales [ , options ] ] ), https://tc39.es/ecma402/#sup-array.prototype.tolocalestring
    fn to_locale_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        let locales = vm.argument(0);
        let options = vm.argument(1);

        // 1. Let array be ? ToObject(this value).
        let this_object = vm.this_value().to_object(vm)?;

        let Some(_unsee_object_guard) = see_object_unless_seen(this_object) else {
            return Ok(Value::from_string(PrimitiveString::create(vm, Utf16String::default())));
        };

        // 2. Let len be ? ToLength(? Get(array, "length")).
        let length = length_of_array_like(vm, &this_object)?;

        // 3. Let separator be the implementation-defined list-separator String value appropriate for the host environment's current locale (such as ", ").
        let separator = Utf16View::Ascii(b",");

        // 4. Let R be the empty String.
        let mut builder = Utf16StringBuilder::new();

        // 5. Let k be 0.
        // 6. Repeat, while k < len,
        for i in 0..length {
            // a. If k > 0, then
            if i > 0 {
                // i. Set R to the string-concatenation of R and separator.
                checked_js_string_length_sum(
                    vm,
                    builder.len(),
                    separator.length_in_code_units(),
                    ErrorType::StringSizeMustNotOverflow,
                )?;
                builder.append(separator);
            }

            // b. Let nextElement be ? Get(array, ! ToString(k)).
            let value = this_object.get(vm, &property_key(i))?;

            // c. If nextElement is not undefined or null, then
            if !value.is_nullish() {
                // i. Let S be ? ToString(? Invoke(nextElement, "toLocaleString", « locales, options »)).
                let locale_string_result = value.invoke(vm, &NAMES.toLocaleString, &[locales, options])?;

                // ii. Set R to the string-concatenation of R and S.
                let string = locale_string_result.to_primitive_string(vm)?;
                checked_js_string_length_sum(
                    vm,
                    builder.len(),
                    string.length_in_utf16_code_units(),
                    ErrorType::StringSizeMustNotOverflow,
                )?;
                builder.append(string.utf16_string_view());
            }

            // d. Increase k by 1.
        }

        // 7. Return R.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.to_utf16_string(),
        )))
    }

    // 23.1.3.33 Array.prototype.toReversed ( ), https://tc39.es/ecma262/#sec-array.prototype.toreversed
    fn to_reversed(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 3. Let A be ? ArrayCreate(𝔽(len)).
        let array = Array::create(vm, realm, length, None)?;

        // 4. Let k be 0.
        // 5. Repeat, while k < len,
        for k in 0..length {
            // a. Let from be ! ToString(𝔽(len - k - 1)).
            let from = property_key(length - k - 1);

            // b. Let Pk be ! ToString(𝔽(k)).
            let property_key = property_key(k);

            // c. Let fromValue be ? Get(O, from).
            let from_value = object.get(vm, &from)?;

            // d. Perform ! CreateDataPropertyOrThrow(A, Pk, fromValue).
            array
                .create_data_property_or_throw(vm, &property_key, from_value)
                .must();

            // e. Set k to k + 1.
        }

        // 6. Return A.
        Ok(Value::from_object(array))
    }

    // 23.1.3.34 Array.prototype.toSorted ( comparefn ), https://tc39.es/ecma262/#sec-array.prototype.tosorted
    fn to_sorted(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let comparefn = vm.argument(0);

        // 1. If comparefn is not undefined and IsCallable(comparefn) is false, throw a TypeError exception.
        if !comparefn.is_undefined() && !comparefn.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&comparefn]);
        }

        // 2. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 3. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 4. Let A be ? ArrayCreate(𝔽(len)).
        let array = Array::create(vm, realm, length, None)?;

        // 5. Let SortCompare be a new Abstract Closure with parameters (x, y) that captures comparefn and performs the following steps when called:
        let comparefn_function = (!comparefn.is_undefined()).then(|| comparefn.as_function());
        let sort_compare = |x: Value, y: Value| -> ThrowCompletionOr<f64> {
            // a. Return ? CompareArrayElements(x, y, comparefn).
            compare_array_elements(vm, x, y, comparefn_function)
        };

        // 6. Let sortedList be ? SortIndexedProperties(obj, len, SortCompare, read-through-holes).
        let sorted_list = sort_indexed_properties(vm, &object, length, &sort_compare, Holes::ReadThroughHoles)?;

        // 7. Let j be 0.
        // 8. Repeat, while j < len,
        for j in 0..length {
            // a. Perform ! CreateDataPropertyOrThrow(A, ! ToString(𝔽(j)), sortedList[j]).
            let sorted_value = sorted_list
                .get(j as usize)
                .expect("reading through holes sorts every index");
            array
                .create_data_property_or_throw(vm, &property_key(j), sorted_value)
                .must();

            // b. Set j to j + 1.
        }

        // 9. Return A.
        Ok(Value::from_object(array))
    }

    // 23.1.3.35 Array.prototype.toSpliced ( start, skipCount, ...items ), https://tc39.es/ecma262/#sec-array.prototype.tospliced
    fn to_spliced(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let start = vm.argument(0);
        let skip_count = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 3. Let relativeStart be ? ToIntegerOrInfinity(start).
        let relative_start = start.to_integer_or_infinity(vm)?;

        // 4. If relativeStart is -∞, let actualStart be 0.
        let actual_start = if relative_start == f64::NEG_INFINITY {
            0
        }
        // 5. Else if relativeStart < 0, let actualStart be max(len + relativeStart, 0).
        else if relative_start < 0.0 {
            max(length as f64 + relative_start, 0.0) as u64
        }
        // 6. Else, let actualStart be min(relativeStart, len).
        else {
            min(relative_start, length as f64) as u64
        };

        // Sanity check
        assert!(actual_start <= length);

        // 7. Let insertCount be the number of elements in items.
        let insert_count = if vm.argument_count() >= 2 {
            vm.argument_count() - 2
        } else {
            0
        };

        // 8. If start is not present, then
        let actual_skip_count = if vm.argument_count() == 0 {
            // a. Let actualSkipCount be 0.
            0
        }
        // 9. Else if deleteCount is not present, then
        else if vm.argument_count() == 1 {
            // a. Let actualSkipCount be len - actualStart.
            length - actual_start
        }
        // 10. Else,
        else {
            // a. Let sc be ? ToIntegerOrInfinity(skipCount).
            let sc = skip_count.to_integer_or_infinity(vm)?;

            // b. Let actualSkipCount be the result of clamping sc between 0 and len - actualStart.
            clamp(sc, 0.0, (length - actual_start) as f64) as u64
        };

        // Sanity check
        assert!(actual_skip_count <= length - actual_start);

        // 11. Let newLen be len + insertCount - actualSkipCount.
        let new_length_double = length as f64 + insert_count as f64 - actual_skip_count as f64;

        // 12. If newLen > 2^53 - 1, throw a TypeError exception.
        if new_length_double > MAX_ARRAY_LIKE_INDEX {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
        }

        let new_length = new_length_double as u64;

        // 13. Let A be ? ArrayCreate(𝔽(newLen)).
        let array = Array::create(vm, realm, new_length, None)?;

        // 14. Let i be 0.
        let mut i: u64 = 0;

        // 15. Let r be actualStart + actualSkipCount.
        let mut r = actual_start + actual_skip_count;

        // 16. Repeat, while i < actualStart,
        while i < actual_start {
            // a. Let Pi be ! ToString(𝔽(i)).
            let property_key = property_key(i);

            // b. Let iValue be ? Get(O, Pi).
            let i_value = object.get(vm, &property_key)?;

            // c. Perform ! CreateDataPropertyOrThrow(A, Pi, iValue).
            array.create_data_property_or_throw(vm, &property_key, i_value).must();

            // d. Set i to i + 1.
            i += 1;
        }

        // 17. For each element E of items, do
        for element_index in 2..vm.argument_count() {
            let element = vm.argument(element_index);

            // a. Let Pi be ! ToString(𝔽(i)).
            let property_key = property_key(i);

            // b. Perform ! CreateDataPropertyOrThrow(A, Pi, E).
            array.create_data_property_or_throw(vm, &property_key, element).must();

            // c. Set i to i + 1.
            i += 1;
        }

        // 18. Repeat, while i < newLen,
        while i < new_length {
            // a. Let Pi be ! ToString(𝔽(i)).
            let property_key = property_key(i);

            // b. Let from be ! ToString(𝔽(r)).
            let from = self::property_key(r);

            // c. Let fromValue be ? Get(O, from).
            let from_value = object.get(vm, &from)?;

            // d. Perform ! CreateDataPropertyOrThrow(A, Pi, fromValue).
            array
                .create_data_property_or_throw(vm, &property_key, from_value)
                .must();

            // e. Set i to i + 1.
            i += 1;

            // f. Set r to r + 1.
            r += 1;
        }

        // 19. Return A.
        Ok(Value::from_object(array))
    }

    // 23.1.3.36 Array.prototype.toString ( ), https://tc39.es/ecma262/#sec-array.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let array be ? ToObject(this value).
        let array = vm.this_value().to_object(vm)?;

        // 2. Let func be ? Get(array, "join").
        let mut func = array.get(vm, &NAMES.join)?;

        // 3. If IsCallable(func) is false, set func to the intrinsic function %Object.prototype.toString%.
        if !func.is_function() {
            func = Value::from_object(realm.intrinsics().object_prototype_to_string_function());
        }

        // 4. Return ? Call(func, array).
        call_function_object(vm, func.as_function(), Value::from_object(array), &[])
    }

    // 23.1.3.37 Array.prototype.unshift ( ...items ), https://tc39.es/ecma262/#sec-array.prototype.unshift
    fn unshift(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_object = vm.this_value().to_object(vm)?;
        let arguments = vm.running_execution_context_ref().arguments();
        if let Some(new_length) = try_unshift_array(this_object, arguments.iter().map(core::cell::Cell::get)) {
            return Ok(new_length);
        }
        let length = length_of_array_like(vm, &this_object)?;
        let arg_count = vm.argument_count() as u64;
        let new_length = length + arg_count;
        if arg_count > 0 {
            if new_length as f64 > MAX_ARRAY_LIKE_INDEX {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
            }

            for k in (1..=length).rev() {
                let from = k - 1;
                let to = k + arg_count - 1;

                if let Some(from_value) = this_object.get_if_present(vm, &property_key(from))? {
                    this_object.set(vm, &property_key(to), from_value, ShouldThrowExceptions::Yes)?;
                } else {
                    this_object.delete_property_or_throw(vm, &property_key(to))?;
                }
            }

            for j in 0..arg_count {
                this_object.set(
                    vm,
                    &property_key(j),
                    vm.argument(j as usize),
                    ShouldThrowExceptions::Yes,
                )?;
            }
        }

        this_object.set(vm, &NAMES.length, number(new_length), ShouldThrowExceptions::Yes)?;
        Ok(number(new_length))
    }

    // 23.1.3.38 Array.prototype.values ( ), https://tc39.es/ecma262/#sec-array.prototype.values
    fn values(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let this_object = vm.this_value().to_object(vm)?;

        Ok(Value::from_object(ArrayIterator::create(
            vm,
            realm,
            Value::from_object(this_object),
            PropertyKind::Value,
        )))
    }

    // 23.1.3.39 Array.prototype.with ( index, value ), https://tc39.es/ecma262/#sec-array.prototype.with
    fn with(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let index = vm.argument(0);
        let value = vm.argument(1);

        // 1. Let O be ? ToObject(this value).
        let object = vm.this_value().to_object(vm)?;

        // 2. Let len be ? LengthOfArrayLike(O).
        let length = length_of_array_like(vm, &object)?;

        // 3. Let relativeIndex be ? ToIntegerOrInfinity(index).
        let relative_index = index.to_integer_or_infinity(vm)?;

        // 4. If relativeIndex ≥ 0, let actualIndex be relativeIndex.
        let actual_index = if relative_index >= 0.0 {
            relative_index
        }
        // 5. Else, let actualIndex be len + relativeIndex.
        else {
            length as f64 + relative_index
        };

        // 6. If actualIndex ≥ len or actualIndex < 0, throw a RangeError exception.
        if actual_index >= length as f64 || actual_index < 0.0 {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::IndexOutOfRange,
                &[&AkDouble(actual_index), &length],
            );
        }

        // 7. Let A be ? ArrayCreate(𝔽(len)).
        let array = Array::create(vm, realm, length, None)?;

        // 8. Let k be 0.
        // 9. Repeat, while k < len,
        for k in 0..length {
            // a. Let Pk be ! ToString(𝔽(k)).
            let property_key = property_key(k);

            // b. If k is actualIndex, let fromValue be value.
            let from_value = if k == actual_index as u64 {
                value
            }
            // c. Else, let fromValue be ? Get(O, Pk).
            else {
                object.get(vm, &property_key)?
            };

            // d. Perform ! CreateDataPropertyOrThrow(A, Pk, fromValue).
            array
                .create_data_property_or_throw(vm, &property_key, from_value)
                .must();

            // e. Set k to k + 1.
        }

        // 10. Return A.
        Ok(Value::from_object(array))
    }
}

#[derive(Clone, Copy)]
enum ArraySpeciesResult {
    Fresh(Gc<Array>),
    Constructed(Gc<Object>),
}

impl ArraySpeciesResult {
    fn object(self) -> Gc<Object> {
        match self {
            Self::Fresh(array) => array.upcast(),
            Self::Constructed(object) => object,
        }
    }

    /// Whether we can fill the result directly. Only use this before giving user code a chance
    /// to change the result.
    fn as_fast_array(self) -> Option<Gc<Array>> {
        match self {
            // ArrayCreate makes an extensible Array with a writable length and no indexed properties.
            Self::Fresh(array) => Some(array),
            Self::Constructed(object) => fast_array_species_result(object),
        }
    }
}

/// OPTIMIZATION: For an array of this realm without an own constructor, the steps of ArraySpeciesCreate Get %Array% as
///               the constructor and as its @@species, as long as the realm watches that they are, and
///               Construct(%Array%, « length ») is ArrayCreate(length). The first query of the realm may start watching
///               (see `realm_watchpoints`), which changes the shapes of %Array.prototype% and %Array%.
#[inline]
pub(crate) fn array_species_create_is_array_create(vm: &Vm, realm: Gc<Realm>, original_array: &Object) -> bool {
    original_array.is::<Array>()
        && original_array.shape().prototype() == Some(realm.array_prototype())
        && original_array.shape().lookup(&NAMES.constructor).is_none()
        && realm_watchpoints::array_species_is_unchanged(vm, realm)
}

// 10.4.2.3 ArraySpeciesCreate ( originalArray, length ), https://tc39.es/ecma262/#sec-arrayspeciescreate
pub(crate) fn array_species_create(vm: &Vm, original_array: &Object, length: u64) -> ThrowCompletionOr<Gc<Object>> {
    Ok(array_species_create_result(vm, original_array, length)?.object())
}

fn array_species_create_result(vm: &Vm, original_array: &Object, length: u64) -> ThrowCompletionOr<ArraySpeciesResult> {
    let realm = vm.current_realm().expect("a builtin runs in a realm");

    if array_species_create_is_array_create(vm, realm, original_array) {
        return Ok(ArraySpeciesResult::Fresh(Array::create(vm, realm, length, None)?));
    }

    let is_array = Value::from_object(original_array.as_gc()).is_array(vm)?;

    if !is_array {
        return Ok(ArraySpeciesResult::Fresh(Array::create(vm, realm, length, None)?));
    }

    let mut constructor = original_array.get_with_cache(
        vm,
        &NAMES.constructor,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::ArraySpeciesCreateConstructor),
    )?;
    if constructor.is_constructor() {
        let constructor_function = constructor.as_function();
        let this_realm = vm.current_realm();
        let constructor_realm = get_function_realm(vm, constructor_function)?;
        if Some(constructor_realm) != this_realm
            && constructor_function
                == constructor_realm
                    .intrinsics()
                    .array_constructor(vm)
                    .upcast::<FunctionObject>()
        {
            constructor = Value::UNDEFINED;
        }
    }

    // OPTIMIZATION: Get(%Array%, @@species) of the intrinsic getter returns %Array% itself, and Construct(%Array%,
    //               « length ») is ArrayCreate(length), since %Array%.prototype cannot change.
    if constructor.is_object()
        && let Some(realm) = vm.current_realm()
        && constructor.as_object() == realm.intrinsics().array_constructor(vm).upcast()
        && realm
            .intrinsics()
            .array_constructor(vm)
            .has_intrinsic_symbol_species_getter(vm)
    {
        return Ok(ArraySpeciesResult::Fresh(Array::create(vm, realm, length, None)?));
    }

    if constructor.is_object() {
        constructor = constructor.as_object().get_with_cache(
            vm,
            &PropertyKey::from(vm.well_known_symbols().species),
            vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::ArraySpeciesCreateSpecies),
        )?;
        if constructor.is_null() {
            constructor = Value::UNDEFINED;
        }
    }

    if constructor.is_undefined() {
        return Ok(ArraySpeciesResult::Fresh(Array::create(vm, realm, length, None)?));
    }

    if !constructor.is_constructor() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&constructor]);
    }

    construct(vm, constructor.as_function(), &[number(length)], None).map(ArraySpeciesResult::Constructed)
}

/// The index where Array.prototype.slice starts or ends, for a relative start or end and the length of the array.
fn slice_index(relative: f64, length: f64) -> f64 {
    if relative == f64::NEG_INFINITY {
        0.0
    } else if relative < 0.0 {
        max(length + relative, 0.0)
    } else {
        min(relative, length)
    }
}

/// OPTIMIZATION: Array.prototype.slice(start, end) of a simple packed array of the initial array shape, whose
///               ArraySpeciesCreate the realm already knows is ArrayCreate, for int32 values of start and end: the new
///               array with the elements of the slice, which the steps of the builtin make without running code or
///               throwing. Returns None, having
///               done nothing, otherwise. An end of i32::MAX is the length of every array this takes, as an absent
///               end is.
#[cfg(feature = "jit")]
pub(crate) fn try_slice_packed_array(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
    start: i32,
    end: i32,
) -> Option<Value> {
    let array = object.downcast::<Array>()?;
    // NB: Cheapest tests first. The initial array shape rules out an own constructor and gives the array the current
    //     realm's %Array.prototype%.
    let shape = realm.intrinsics().new_array_shape_if_created()?;
    if array.shape() != shape
        || !realm_watchpoints::array_species_is_known_unchanged(realm)
        || !can_use_packed_array_fast_path(&array)
    {
        return None;
    }
    let length = array.indexed_array_like_size();
    if length > i32::MAX as u32 {
        return None;
    }
    let start = slice_index(f64::from(start), f64::from(length)) as u32;
    let end = slice_index(f64::from(end), f64::from(length)) as u32;
    let count = end.saturating_sub(start);
    let result = Array::create(vm, realm, u64::from(count), None).ok()?;
    result.set_packed_slice(&array, start, count);
    Some(Value::from_object(result))
}

fn can_use_packed_array_fast_path(array: &Array) -> bool {
    array.is_simple_packed_array() && array.default_prototype_chain_intact()
}

/// Whether Sets of the elements of `array`, new ones past its end included, and of its length are writes of its
/// packed storage, without an observable step or a failure: it is a simple packed or empty array, which has an own
/// data property for every index below its length, it is extensible, its length is writable, and its prototype
/// chain is the realm's default one without indexed properties, so that new elements run no setter.
pub(crate) fn has_unobservable_element_writes(array: &Array) -> bool {
    is_simple_packed_or_empty_array(array)
        && array.extensible()
        && array.length_is_writable()
        && array.default_prototype_chain_intact()
}

/// An empty array doesn't need storage yet. Like a packed array, it has no holes.
fn is_simple_packed_or_empty_array(array: &Array) -> bool {
    if array.is_proxy_target() || array.may_interfere_with_indexed_property_access() {
        return false;
    }
    match array.indexed_storage_kind() {
        IndexedStorageKind::Packed => true,
        IndexedStorageKind::None => array.indexed_array_like_size() == 0,
        _ => false,
    }
}

/// Whether concat can copy the elements of `array` directly into its result.
fn can_spread_in_concat(vm: &Vm, array: &Array, concat_spreadable_key: &PropertyKey) -> bool {
    if !is_simple_packed_or_empty_array(array) {
        return false;
    }
    // A packed array supplies all its own elements, and an empty array has none to read.
    // The only property we need to rule out on the prototype chain is @@isConcatSpreadable.
    let realm = array.realm();
    let shape = array.shape();
    shape.prototype() == Some(realm.array_prototype())
        && realm_watchpoints::array_prototypes_have_no_is_concat_spreadable(vm, realm)
        && (shape.property_count() == 0 || shape.lookup(concat_spreadable_key).is_none())
}

/// Concatenate two packed or empty arrays without invoking user code. The initial shape
/// rules out own constructor and @@isConcatSpreadable properties and gives both arrays
/// the current realm's %Array.prototype%.
pub(crate) fn try_concat_arrays(vm: &Vm, receiver: Value, argument: Value) -> Option<Value> {
    if !receiver.is_object() || !argument.is_object() {
        return None;
    }
    let realm = vm.current_realm()?;
    let shape = realm.intrinsics().new_array_shape_if_created()?;
    let packed = |array: &Gc<Array>| array.shape() == shape && is_simple_packed_or_empty_array(array);
    let left = receiver.as_object().downcast::<Array>().filter(packed)?;
    let right = argument.as_object().downcast::<Array>().filter(packed)?;
    let total_length = left
        .indexed_array_like_size()
        .checked_add(right.indexed_array_like_size())?;
    if !realm_watchpoints::array_species_is_unchanged(vm, realm)
        || !realm_watchpoints::array_prototypes_have_no_is_concat_spreadable(vm, realm)
    {
        return None;
    }

    let result = Array::create(vm, realm, 0, None).must();
    result.reserve_packed_elements(total_length);
    for source in [left, right] {
        if source.indexed_storage_kind() == IndexedStorageKind::Packed {
            result.indexed_append_packed_elements_of(&source);
        }
    }
    Some(Value::from_object(result))
}

/// Where Array.prototype.indexOf and includes of an object of `length` elements start to search for a fromIndex
/// whose ToIntegerOrInfinity is `n`, or `None` where they search nothing.
fn search_start(length: u64, mut n: f64) -> Option<u64> {
    // 6. If n is +∞, return -1𝔽.
    if n == f64::INFINITY {
        return None;
    }

    // 7. Else if n is -∞, set n to 0.
    if n == f64::NEG_INFINITY {
        n = 0.0;
    }

    // 8. If n ≥ 0, then
    if n >= 0.0 {
        // AD-HOC: A fromIndex at or beyond len matches nothing. Return before converting it to an unsigned type.
        if n >= length as f64 {
            return None;
        }

        // a. Let k be n.
        return Some(n as u64);
    }

    // 9. Else,
    // a. Let k be len + n.
    // b. If k < 0, set k to 0.
    Some(max(length as f64 + n, 0.0) as u64)
}

/// The array that `object` is, if it is a simple packed array of `length` elements.
// OPTIMIZATION: Simple packed arrays have an own data property for every index below their length, so HasProperty
//               and Get cannot produce side effects or observe prototype indexed properties.
fn simple_packed_array(object: Gc<Object>, length: u64) -> Option<Gc<Array>> {
    let array = object.downcast::<Array>()?;
    (array.is_simple_packed_array() && u64::from(array.indexed_array_like_size()) == length).then_some(array)
}

/// Array.prototype.indexOf of a simple packed array of `length` elements from `k` on, or `None` for other objects.
fn packed_array_index_of(object: Gc<Object>, length: u64, search_element: Value, k: u64) -> Option<Value> {
    let array = simple_packed_array(object, length)?;
    Some(
        match array.indexed_packed_index_of(search_element, k as u32, is_strictly_equal) {
            Some(index) => number(u64::from(index)),
            None => Value::from_i32(-1),
        },
    )
}

/// Array.prototype.includes of a simple packed array of `length` elements from `k` on, or `None` for other objects.
fn packed_array_includes(object: Gc<Object>, length: u64, search_element: Value, k: u64) -> Option<Value> {
    let array = simple_packed_array(object, length)?;
    Some(Value::from_bool(
        array
            .indexed_packed_index_of(search_element, k as u32, same_value_zero)
            .is_some(),
    ))
}

/// Array.prototype.indexOf of a host object of `length` elements from `k` on, if it knows where it has the object
/// `search_element`, or `None` for other objects and values.
fn host_object_index_of(object: Gc<Object>, length: u64, search_element: Value, k: u64) -> Option<Value> {
    if !search_element.is_object() {
        return None;
    }
    let indices = u32::try_from(k).ok()?..u32::try_from(length).ok()?;
    object.index_of_object_without_reading(search_element.as_object(), indices)
}

/// `array.indexOf(search_element, from_index)` (with `includes` set, `array.includes(...)`) of an empty array or of a
/// simple packed array, which runs no code, or `None` for other objects.
#[cfg(feature = "jit")]
pub(crate) fn try_search_array(
    object: Gc<Object>,
    search_element: Value,
    from_index: i32,
    includes: bool,
) -> Option<Value> {
    let length = u64::from(object.downcast::<Array>()?.indexed_array_like_size());
    // NB: The steps get no element of an array of length 0, whatever storage it has, like an empty array that never
    //     had elements.
    if length == 0 {
        return Some(if includes { Value::FALSE } else { Value::from_i32(-1) });
    }
    simple_packed_array(object, length)?;
    let Some(k) = search_start(length, f64::from(from_index)) else {
        return Some(if includes { Value::FALSE } else { Value::from_i32(-1) });
    };
    if includes {
        packed_array_includes(object, length, search_element, k)
    } else {
        packed_array_index_of(object, length, search_element, k)
    }
}

/// The builder of the result of Array.prototype.join of `length` elements with `separator`.
fn join_builder(length: u64, separator: Utf16View) -> Utf16StringBuilder {
    // NB: Most joins are of short strings and numbers, so start with room for a few code units of each.
    let element_capacity = length.min(1024) as usize * 8;
    let separator_capacity = length.saturating_sub(1).min(1024) as usize * separator.length_in_code_units().min(8);
    Utf16StringBuilder::with_capacity(element_capacity + separator_capacity)
}

/// Array.prototype.join of `length` elements of an object with `separator`: the empty string if there are none, and
/// for a simple packed array whose elements are all strings, numbers, booleans, undefined or null, whose ToString runs
/// no code, the string of its elements, or `None` for other objects and elements, and for results longer than a
/// string can be, for which the builtin throws.
// OPTIMIZATION: The result is the same string the steps of the builtin make, without a Get of each element.
fn join_primitive_elements(object: Gc<Object>, length: u64, separator: Utf16View) -> Option<Utf16String> {
    // NB: The steps get no element of an object of length 0, whatever storage it has, like an empty array that never
    //     had elements.
    if length == 0 {
        return Some(Utf16String::default());
    }
    let array = simple_packed_array(object, length)?;
    // SAFETY: Nothing below runs code or collects garbage (resolving a rope does not), so nothing writes the elements.
    unsafe {
        array.with_indexed_packed_elements_from(0, |elements| {
            if elements.len() as u64 != length {
                return None;
            }
            // NB: Decline before copying anything where the result could pass the maximum length: the length of the
            //     separators and the strings is known, and a number or a boolean adds at most
            //     MAX_LENGTH_OF_NUMBER_OR_BOOLEAN code units. The builtin then throws for the results that are too long.
            const MAX_LENGTH_OF_NUMBER_OR_BOOLEAN: u64 = 32;
            let mut longest_result = length.saturating_sub(1) * separator.length_in_code_units() as u64;
            for element in elements {
                if element.is_string() {
                    longest_result += element.as_string().length_in_utf16_code_units() as u64;
                } else if element.is_number() || element.is_boolean() {
                    longest_result += MAX_LENGTH_OF_NUMBER_OR_BOOLEAN;
                } else if !element.is_nullish() {
                    return None;
                }
            }
            if longest_result > max_js_string_length() as u64 {
                return None;
            }
            let mut builder = join_builder(length, separator);
            for (k, element) in elements.iter().enumerate() {
                if k > 0 {
                    builder.append(separator);
                }
                if element.is_string() {
                    builder.append(element.as_string().utf16_string_view());
                } else if element.is_number() {
                    append_number_to_string(&mut builder, element.as_f64());
                } else if element.is_boolean() {
                    builder.append(Utf16View::Ascii(if element.as_bool() { b"true" } else { b"false" }));
                }
            }
            if builder.len() > max_js_string_length() {
                return None;
            }
            Some(builder.to_utf16_string())
        })
    }
}

/// `array.join(separator)` of an empty array, or of a simple packed array whose elements are strings, numbers,
/// booleans, undefined or null, for an undefined or string separator, which runs no code, or `None` for other calls.
#[cfg(feature = "jit")]
pub(crate) fn try_join_array(vm: &Vm, object: Gc<Object>, separator: Value) -> Option<Value> {
    let length = u64::from(object.downcast::<Array>()?.indexed_array_like_size());
    let separator_string = separator.is_string().then(|| separator.as_string());
    let separator = match &separator_string {
        Some(string) => string.utf16_string_view(),
        None if separator.is_undefined() => Utf16View::Ascii(b","),
        None => return None,
    };
    // NB: A join of the array while a join of it runs (through the conversion of one of its elements) returns the
    //     empty string, which the builtin makes. Since the join here runs no code, it need not see the array itself.
    if is_object_seen(object) {
        return None;
    }
    let result = join_primitive_elements(object, length, separator)?;
    Some(Value::from_string(PrimitiveString::create(vm, result)))
}

/// Array.prototype.sort without a comparator of a simple packed array of `length` strings, or `None` for other
/// objects and elements.
// OPTIMIZATION: CompareArrayElements of two strings compares their code units, which runs no code, throws nothing and
//               collects no garbage (resolving a rope puts its characters in memory outside the GC heap), so the
//               elements sort in their storage, stable like the steps sort them, and each Set of the steps writes an
//               element.
fn sort_packed_strings(vm: &Vm, object: Gc<Object>, length: u64) -> Option<Value> {
    let array = simple_packed_array(object, length)?;
    // SAFETY: The check runs no code.
    let all_strings = unsafe {
        array.with_indexed_packed_elements_from(0, |elements| {
            elements.len() as u64 == length && elements.iter().all(|element| element.is_string())
        })
    };
    if !all_strings {
        return None;
    }
    // SAFETY: Comparing strings runs no code and collects no garbage, see above.
    unsafe {
        array.change_indexed_packed_elements(|elements| {
            elements.sort_by(|x, y| {
                compare_array_elements(vm, *x, *y, None)
                    .must()
                    .partial_cmp(&0.0)
                    .expect("strings compare as -1, 0 or 1")
            });
        });
    }
    Some(Value::from_object(object))
}

/// Unshift `items` onto an array without invoking user code, or decline before changing anything. `items` must not
/// come from the storage of the array.
// OPTIMIZATION: Each Set of the steps writes an element, so the elements move as a whole.
pub(crate) fn try_unshift_array(object: Gc<Object>, items: impl ExactSizeIterator<Item = Value>) -> Option<Value> {
    let array = object.downcast::<Array>()?;
    if !has_unobservable_element_writes(&array) {
        return None;
    }
    let new_length = u64::from(array.indexed_array_like_size()) + items.len() as u64;
    // NB: Longer arrays throw, for lengths past 2^53 - 1 and for array lengths past 2^32 - 1.
    if new_length > u64::from(u32::MAX) {
        return None;
    }
    // NB: Without items, the steps only set the length to what it is.
    if items.len() > 0 {
        array.splice_packed_indexed_elements(0, 0, items);
    }
    Some(number(new_length))
}

/// Reverse a simple packed or empty array without invoking user code, or decline before changing anything.
// OPTIMIZATION: The elements of such an array are own writable data properties at every index below its length, so
//               every Get of the steps reads an element and every Set writes one, and no Delete runs.
pub(crate) fn try_reverse_array(object: Gc<Object>) -> Option<Value> {
    let array = object.downcast::<Array>()?;
    if !is_simple_packed_or_empty_array(&array) {
        return None;
    }
    if array.indexed_storage_kind() == IndexedStorageKind::Packed {
        // SAFETY: Reversing the elements runs no code and collects no garbage.
        unsafe { array.change_indexed_packed_elements(<[Value]>::reverse) };
    }
    Some(Value::from_object(object))
}

/// Shift an array without invoking user code, or decline before changing anything.
pub(crate) fn try_shift_array(object: Gc<Object>) -> Option<Value> {
    let array = object.downcast::<Array>()?;
    if !array.length_is_writable() || !can_write_array_elements_directly(&array) {
        return None;
    }
    if array.indexed_array_like_size() == 0 {
        return Some(Value::UNDEFINED);
    }
    let first = array.indexed_take_first().value;
    Some(if first.is_empty() { Value::UNDEFINED } else { first })
}

/// A packed array already has an own data property at every index below its length.
/// Writing into a hole can invoke an inherited setter or fail on a non-extensible array.
fn can_write_array_elements_directly(array: &Array) -> bool {
    array.is_simple_packed_array()
        || (array.indexed_storage_kind() == IndexedStorageKind::Holey
            && !array.is_proxy_target()
            && !array.may_interfere_with_indexed_property_access()
            && array.extensible()
            && array.default_prototype_chain_intact())
}

fn fast_array_species_result(object: Gc<Object>) -> Option<Gc<Array>> {
    let array = object.downcast::<Array>()?;
    if array.is_proxy_target()
        || array.may_interfere_with_indexed_property_access()
        || array.indexed_storage_kind() == IndexedStorageKind::Dictionary
        || !array.default_prototype_chain_intact()
        || !array.extensible()
        || !array.length_is_writable()
    {
        return None;
    }
    Some(array)
}

// 23.1.3.13.1 FlattenIntoArray ( target, source, sourceLen, start, depth [ , mapperFunction [ , thisArg ] ] ), https://tc39.es/ecma262/#sec-flattenintoarray
#[allow(clippy::too_many_arguments)]
fn flatten_into_array(
    vm: &Vm,
    new_array: &Object,
    array: &Object,
    array_length: u64,
    mut target_index: u64,
    depth: f64,
    mapper_func: Option<Gc<FunctionObject>>,
    this_arg: Value,
) -> ThrowCompletionOr<u64> {
    assert!(mapper_func.is_none() || (!this_arg.is_empty() && depth == 1.0));

    for j in 0..array_length {
        let Some(mut value) = array.get_if_present(vm, &property_key(j))? else {
            continue;
        };

        if let Some(mapper_func) = mapper_func {
            value = call_function_object(
                vm,
                mapper_func,
                this_arg,
                &[value, number(j), Value::from_object(array.as_gc())],
            )?;
        }

        if depth > 0.0 && value.is_array(vm)? {
            if vm.did_reach_stack_space_limit() {
                return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
            }

            let length = length_of_array_like(vm, &value.as_object())?;
            target_index = flatten_into_array(
                vm,
                new_array,
                &value.as_object(),
                length,
                target_index,
                depth - 1.0,
                None,
                Value::UNDEFINED,
            )?;
            continue;
        }

        if target_index as f64 >= MAX_ARRAY_LIKE_INDEX {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::InvalidIndex, &[]);
        }

        new_array.create_data_property_or_throw(vm, &property_key(target_index), value)?;

        target_index += 1;
    }
    Ok(target_index)
}

/// Sorts `arr_to_sort` in place with a stable merge sort, stopping at the first comparison that throws.
pub fn array_merge_sort(
    vm: &Vm,
    compare_func: &dyn Fn(Value, Value) -> ThrowCompletionOr<f64>,
    arr_to_sort: &MarkedVec<'_, Value>,
) -> ThrowCompletionOr<()> {
    let size = arr_to_sort.len();
    if size < 2 {
        return Ok(());
    }

    // A sorted collection often gets sorted again after an insertion. Find the first run
    // before allocating scratch space. Only reverse a strictly descending run, so elements
    // that compare equal stay in their original order.
    let mut sorted_prefix = 2;
    {
        let values = arr_to_sort.values();
        let descending = compare_func(values[1], values[0])? < 0.0;
        while sorted_prefix < size {
            let less = compare_func(values[sorted_prefix], values[sorted_prefix - 1])? < 0.0;
            if less != descending {
                break;
            }
            sorted_prefix += 1;
        }
        drop(values);
        if descending {
            arr_to_sort.values_mut()[..sorted_prefix].reverse();
        }
    }
    if sorted_prefix == size {
        return Ok(());
    }

    // Both buffers start with the same values, so single-element runs are already in place in either one.
    // Keep both rooted since comparison can run arbitrary JavaScript and collect garbage.
    let scratch = MarkedVec::new(vm);
    scratch.extend_from_slice(&arr_to_sort.values());
    merge_sort_range(&scratch, arr_to_sort, 0, size, sorted_prefix, compare_func)
}

fn merge_sort_range(
    source: &MarkedVec<'_, Value>,
    destination: &MarkedVec<'_, Value>,
    start: usize,
    end: usize,
    sorted_prefix: usize,
    compare: &dyn Fn(Value, Value) -> ThrowCompletionOr<f64>,
) -> ThrowCompletionOr<()> {
    // Swap the buffers at each level so the sorted halves are ready to merge without copying them back.
    let middle = start + (end - start) / 2;
    if middle - start > 1 && middle > sorted_prefix {
        merge_sort_range(destination, source, start, middle, sorted_prefix, compare)?;
    }
    if end - middle > 1 {
        merge_sort_range(destination, source, middle, end, sorted_prefix, compare)?;
    }

    let values = source.values();
    let mut left = start;
    let mut right = middle;
    let mut out = start;
    while left < middle && right < end {
        // INTEROP: Pass the later element first and keep the earlier one first unless it compares below it.
        //          Server-rendered pages depend on comparators such as () => 1 preserving the original order.
        if compare(values[right], values[left])? < 0.0 {
            destination.set(out, values[right]);
            right += 1;
        } else {
            destination.set(out, values[left]);
            left += 1;
        }
        out += 1;
    }

    let rest = if left < middle {
        &values[left..middle]
    } else {
        &values[right..end]
    };
    destination.values_mut()[out..end].copy_from_slice(rest);
    Ok(())
}
