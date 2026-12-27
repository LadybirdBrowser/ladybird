/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::{Object, TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID};
use crate::layout::value::Value;
use crate::runtime::abstract_operations::length_of_array_like;
use crate::runtime::array::Array;
use crate::runtime::array_buffer::Order;
use crate::runtime::canonical_index::{CanonicalIndex, CanonicalIndexType};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::{BuiltinIteratorNext, BuiltinIteratorStep, IteratorRecordImpl, iterator_close};
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyKind, define_object_class,
};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::typed_array::{
    is_typed_array_out_of_bounds, make_typed_array_with_buffer_witness_record, typed_array_get_element,
    typed_array_length, typed_array_of_object, typed_array_record_if_valid,
};
use crate::runtime::typed_array_prototype;

pub(crate) fn uses_builtin_array_iterator(vm: &Vm, realm: Gc<Realm>, method: Gc<FunctionObject>) -> bool {
    method == realm.array_prototype_values_function() && realm_watchpoints::array_iterators_have_builtin_next(vm, realm)
}

/// Whether calling `method`, the iterator method of `object`, cannot be observed, and makes an array iterator of the
/// values of `object` with the builtin next method: %Array.prototype.values% does for any object, and
/// %TypedArray%.prototype.values for a typed array that is in bounds.
pub(crate) fn makes_builtin_array_iterator(
    vm: &Vm,
    realm: Gc<Realm>,
    object: &Object,
    method: Gc<FunctionObject>,
) -> bool {
    uses_builtin_array_iterator(vm, realm, method)
        || (typed_array_record_if_valid(object, Order::SeqCst).is_some()
            && method.realm() == Some(realm)
            && is_raw_native_function_running(vm, method, typed_array_prototype::VALUES_FUNCTION)
            && realm_watchpoints::array_iterators_have_builtin_next(vm, realm))
}

/// Returns true if iterating `array` with `iterator_method` cannot be observed: `iterator_method` is this realm's
/// original Array.prototype.values, array iterators of the realm have the builtin next method, and the array is a
/// simple packed array. Its packed elements are then what the iterator protocol produces.
pub fn packed_array_iteration_is_unobservable(
    vm: &Vm,
    realm: Gc<Realm>,
    array: &Array,
    iterator_method: Gc<FunctionObject>,
) -> bool {
    array.is_simple_packed_array() && uses_builtin_array_iterator(vm, realm, iterator_method)
}

/// The iterator that a call of the iterator method of `items` made, where makes_builtin_array_iterator() was true of
/// it, as it is after `steps` steps.
///
/// NB: GetIteratorFromMethod reads the next method before anything reads from `items`, so this is the builtin method
///     that array iterators had then, also if the page has replaced it since.
pub(crate) fn builtin_array_iterator_after_steps(
    vm: &Vm,
    realm: Gc<Realm>,
    items: Value,
    steps: u64,
) -> IteratorRecordImpl {
    let iterator = ArrayIterator::create(vm, realm, items, PropertyKind::Value);
    iterator.index.set(steps);
    let next_method = Value::from_object(realm_watchpoints::array_iterator_builtin_next(realm));
    IteratorRecordImpl::new(Some(iterator.upcast()), next_method, false)
}

/// CloseArrayIteratorAndThrow ( arrayLike, steps, error ), for builtin files.
pub(crate) fn close_array_iterator_and_throw_abstract_operation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("a builtin runs in a realm");
    let iterator = builtin_array_iterator_after_steps(vm, realm, vm.argument(0), vm.argument(1).as_f64() as u64);
    iterator_close(vm, &iterator, Throw::new(vm.argument(2)).into()).into_throw_completion_or()
}

#[repr(C)]
#[derive(Trace)]
pub struct ArrayIterator {
    base: Object,
    pub(crate) array: RecordedCell<Value>, // [[IteratedArrayLike]]
    #[gc(untraced)]
    pub(crate) iteration_kind: PropertyKind, // [[ArrayLikeIterationKind]]
    #[gc(untraced)]
    pub(crate) index: Cell<u64>, // [[ArrayLikeNextIndex]]
}

define_object_class!(ArrayIterator, extends: [Object], methods: {
    as_builtin_iterator_if_next_is_not_redefined: ArrayIterator::as_builtin_iterator_if_next_is_not_redefined,
    ..ORDINARY_OBJECT_METHODS
});

impl ArrayIterator {
    /// The array iterator that GetIterator gets for `value` without running any code, whose next method is the builtin
    /// %ArrayIteratorPrototype%.next of `realm`: an array iterator that inherits from %ArrayIteratorPrototype% of the
    /// realm without an own @@iterator or `next`, which %IteratorPrototype%[@@iterator] returns (see
    /// `realm_watchpoints::array_iterators_are_iterated_as_themselves()`). None for other values.
    pub fn get_iterator_without_running_code(vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Gc<ArrayIterator>> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        let iterator = object.downcast::<ArrayIterator>()?;
        let iterator_key = PropertyKey::from(vm.well_known_symbols().iterator);
        (realm_watchpoints::inherits_without_own_properties(
            object,
            realm.array_iterator_prototype(),
            &[&iterator_key, &NAMES.next],
        ) && realm_watchpoints::array_iterators_are_iterated_as_themselves(vm, realm))
        .then_some(iterator)
    }

    // 23.1.5.1 CreateArrayIterator ( array, kind ), https://tc39.es/ecma262/#sec-createarrayiterator
    pub fn create(vm: &Vm, realm: Gc<Realm>, array: Value, iteration_kind: PropertyKind) -> Gc<ArrayIterator> {
        // 1. Let iterator be OrdinaryObjectCreate(%ArrayIteratorPrototype%, « [[IteratedArrayLike]], [[ArrayLikeNextIndex]], [[ArrayLikeIterationKind]] »).
        // 2. Set iterator.[[IteratedArrayLike]] to array.
        // 3. Set iterator.[[ArrayLikeNextIndex]] to 0.
        // 4. Set iterator.[[ArrayLikeIterationKind]] to kind.
        // 5. Return iterator.
        realm.create_object(vm, |_| ArrayIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().array_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            array: RecordedCell::new(array),
            iteration_kind,
            index: Cell::new(0),
        })
    }

    fn as_builtin_iterator_if_next_is_not_redefined(_: &Object, next_method: Value) -> Option<BuiltinIteratorNext> {
        // NB: Only functions are native functions, so this checks is_function() rather than is_object().
        if next_method.is_function() {
            let next_function = next_method.as_function();
            if next_function.as_native_function().is_some() && next_function.is_array_prototype_next_builtin() {
                return Some(ArrayIterator::builtin_next);
            }
        }
        None
    }

    fn builtin_next(object: &Object, vm: &Vm) -> ThrowCompletionOr<BuiltinIteratorStep> {
        let mut done = false;
        let mut value = Value::UNDEFINED;
        object
            .as_gc()
            .downcast::<ArrayIterator>()
            .expect("the builtin step of an ArrayIterator steps an ArrayIterator")
            .next(vm, &mut done, &mut value)?;
        Ok(BuiltinIteratorStep::from_done_and_value(done, value))
    }

    pub fn next(&self, vm: &Vm, done: &mut bool, value: &mut Value) -> ThrowCompletionOr<()> {
        // 1. Let O be the this value.
        // 2. If O is not an Object, throw a TypeError exception.
        // 3. If O does not have all of the internal slots of an Array Iterator Instance (23.1.5.3), throw a TypeError exception.

        // 4. Let array be O.[[IteratedArrayLike]].
        let target_array = self.array.get();

        // 5. If array is undefined, return CreateIteratorResultObject(undefined, true).
        if target_array.is_undefined() {
            *value = Value::UNDEFINED;
            *done = true;
            return Ok(());
        }

        assert!(target_array.is_object());
        let array = target_array.as_object();

        // 6. Let index be O.[[ArrayLikeNextIndex]].
        let index = self.index.get();

        // 7. Let kind be O.[[ArrayLikeIterationKind]].
        let kind = self.iteration_kind;

        // 8. If array has a [[TypedArrayName]] internal slot, then
        // 9. Else,
        let length = iterated_array_like_length(vm, &array)?;

        // 10. If index ≥ len, then
        if index >= length {
            // a. Set O.[[IteratedArrayLike]] to undefined.
            self.array.set(Value::UNDEFINED);

            // b. Return CreateIteratorResultObject(undefined, true).
            *value = Value::UNDEFINED;
            *done = true;
            return Ok(());
        }

        // 11. Set O.[[ArrayLikeNextIndex]] to index + 1.
        self.index.set(index + 1);

        // 12. Let indexNumber be 𝔽(index).
        let index_number = Value::from_f64(index as f64);

        // 13. If kind is KEY, then
        let result = if kind == PropertyKind::Key {
            // a. Let result be indexNumber.
            index_number
        }
        // 14. Else,
        else {
            // a. Let elementKey be ! ToString(indexNumber).
            // b. Let elementValue be ? Get(array, elementKey).
            let element_value = iterated_array_like_element(vm, &array, index)?;

            // c. If kind is VALUE, then
            if kind == PropertyKind::Value {
                // i. Let result be elementValue.
                element_value
            }
            // d. Else,
            else {
                // i. Assert: kind is KEY+VALUE.
                assert!(kind == PropertyKind::KeyAndValue);

                // ii. Let result be CreateArrayFromList(« indexNumber, elementValue »).
                let realm = vm.current_realm().expect("an iterator steps in a realm");
                Value::from_object(Array::create_from(vm, realm, &[index_number, element_value]))
            }
        };

        // 15. Return CreateIteratorResultObject(result, false).
        *value = result;
        Ok(())
    }
}

/// Steps 8 and 9 of %ArrayIteratorPrototype%.next ( ): the length of the array-like that an array iterator iterates.
pub fn iterated_array_like_length(vm: &Vm, array: &Object) -> ThrowCompletionOr<u64> {
    // 8. If array has a [[TypedArrayName]] internal slot, then
    if array.is_typed_array() {
        let typed_array = typed_array_of_object(array);

        // OPTIMIZATION: An array that caches the offset of its data is in bounds and has a fixed length.
        if typed_array.cached_data_offset() != TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID {
            return Ok(typed_array.array_length().length() as u64);
        }

        // a. Let taRecord be MakeTypedArrayWithBufferWitnessRecord(array, SEQ-CST).
        let typed_array_record = make_typed_array_with_buffer_witness_record(typed_array, Order::SeqCst);

        // b. If IsTypedArrayOutOfBounds(taRecord) is true, throw a TypeError exception.
        if is_typed_array_out_of_bounds(&typed_array_record) {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::BufferOutOfBounds, &[&"TypedArray"]);
        }

        // c. Let len be TypedArrayLength(taRecord).
        return Ok(typed_array_length(&typed_array_record) as u64);
    }

    // 9. Else,
    // a. Let len be ? LengthOfArrayLike(array).
    length_of_array_like(vm, array)
}

/// Steps 14.a and 14.b of %ArrayIteratorPrototype%.next ( ): the element at `index` of the array-like that an array
/// iterator iterates.
pub fn iterated_array_like_element(vm: &Vm, array: &Object, index: u64) -> ThrowCompletionOr<Value> {
    // a. Let elementKey be ! ToString(indexNumber).
    // b. Let elementValue be ? Get(array, elementKey).
    // OPTIMIZATION: For objects that don't interfere with indexed property access, we try looking directly at storage.
    // NB: The storage only has elements at indices of 32 bits. Properties past them have string keys.
    if !array.may_interfere_with_indexed_property_access()
        && let Ok(storage_index) = u32::try_from(index)
    {
        if let Some(element) = array.indexed_get(storage_index) {
            if !element.value.is_accessor() {
                return Ok(element.value);
            }
        }
        // OPTIMIZATION: A hole of an array whose prototype chain has no elements reads as undefined.
        else if array
            .as_gc()
            .downcast::<Array>()
            .is_some_and(|array| array.default_prototype_chain_intact())
        {
            return Ok(Value::UNDEFINED);
        }
    }

    // OPTIMIZATION: [[Get]] of a typed array goes right to TypedArrayGetElement for an integer index.
    if array.is_typed_array()
        && let Ok(index) = u32::try_from(index)
    {
        let index = CanonicalIndex::new(CanonicalIndexType::Index, index);
        return Ok(typed_array_get_element(vm, typed_array_of_object(array), index));
    }

    array.get(vm, &PropertyKey::from_number(index))
}
