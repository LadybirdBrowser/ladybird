/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::length_of_array_like;
use crate::runtime::array::Array;
use crate::runtime::array_buffer::Order;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Throw, ThrowCompletionOr};
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::{IteratorRecordImpl, iterator_close};
use crate::runtime::object::{
    IndexedStorageKind, IterationKind, MayInterfereWithIndexedPropertyAccess, NewElements, PropertyKind,
};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::typed_array::{typed_array_of_object, typed_array_record_if_valid};
use crate::runtime::typed_array_prototype;
use crate::runtime::value_storage;
use crate::snapshot::expect;

pub(crate) fn uses_builtin_array_iterator(vm: &Vm, realm: Gc<Realm>, method: Gc<FunctionObject>) -> bool {
    method == realm.intrinsics().array_prototype_values_function(vm)
        && realm_watchpoints::array_iterators_have_builtin_next(vm, realm)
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
    IteratorRecordImpl::new(iterator.upcast(), next_method, false)
}

/// CloseArrayIteratorAndThrow ( arrayLike, steps, error ), for builtin files.
pub(crate) fn close_array_iterator_and_throw_abstract_operation(vm: &Vm) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("a builtin runs in a realm");
    let iterator = builtin_array_iterator_after_steps(vm, realm, vm.argument(0), vm.argument(1).as_f64() as u64);
    iterator_close(vm, &iterator, Throw::new(vm.argument(2)).into()).into_throw_completion_or()
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "ArrayIterator", after = ArrayIterator::check_loaded)]
pub struct ArrayIterator {
    base: Object,
    #[snapshot("[[IteratedArrayLike]]")]
    pub(crate) array: RecordedCell<Value>, // [[IteratedArrayLike]]
    #[gc(untraced)]
    #[snapshot("[[ArrayLikeIterationKind]]")]
    pub(crate) iteration_kind: IterationKind, // [[ArrayLikeIterationKind]]
    #[gc(untraced)]
    #[snapshot("[[ArrayLikeNextIndex]]")]
    pub(crate) index: Cell<u64>, // [[ArrayLikeNextIndex]]
}

define_cell!(ArrayIterator, Object, extends: [Object]);

impl ArrayIterator {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let array = self.array.get();
        expect(
            array.is_object() || array.is_undefined(),
            "an array iterator goes through no object",
        )
    }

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
            iteration_kind: IterationKind(iteration_kind),
            index: Cell::new(0),
        })
    }

    /// The length when reading elements cannot call user code or throw.
    #[inline]
    fn simple_length(source: &Object) -> Option<usize> {
        if source.is_typed_array() {
            let view = typed_array_of_object(source);
            // NB: Another agent can grow a length-tracking view between steps.
            if view.array_length().is_auto() && view.viewed_array_buffer().is_shared_array_buffer() {
                return None;
            }
            return view.length_if_in_bounds(Order::SeqCst);
        }
        (source.is_simple_dense_array() && !source.has_unallocated_holes())
            .then(|| source.indexed_array_like_size() as usize)
    }

    /// The JIT can omit the native call frame if the step cannot call JavaScript.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn try_step(&self, vm: &Vm) -> Option<Value> {
        use crate::runtime::completion::Must;

        let source = self.array.get();
        if source.is_undefined() {
            return None;
        }
        let array = source.as_object();
        let length = Self::simple_length(&array)?;
        self.step_at(vm, &array, self.index.get(), length as u64).must()
    }

    pub(super) fn try_collect_remaining(&self, vm: &Vm, array: &Object) -> bool {
        let source = self.array.get();
        if source.is_undefined() {
            return true;
        }
        if !Self::try_fill_array(vm, array, &source.as_object(), self.index.get(), self.iteration_kind.0) {
            return false;
        }
        self.array.set(Value::UNDEFINED);
        true
    }

    /// Fill an empty array when neither reading the length nor getting elements can run user code.
    #[inline]
    pub(crate) fn try_fill_array(vm: &Vm, array: &Object, source: &Object, index: u64, kind: PropertyKind) -> bool {
        if kind == PropertyKind::Value && source.is_simple_packed_array() {
            let length = source.indexed_array_like_size();
            let start = index.min(u64::from(length)) as u32;
            array.set_dense_slice(source, start, length - start);
            return true;
        }

        let Some(length) = Self::simple_length(source) else {
            return false;
        };

        let start = index.min(length as u64) as usize;
        let count = length - start;
        if count > value_storage::MAX_CAPACITY as usize {
            return false;
        }
        DeferGc::scope(vm, |defer_gc| {
            let elements = NewElements::dense_with(vm, defer_gc, count, |slots| {
                if kind == PropertyKind::Key {
                    for (slot, index) in slots.iter_mut().zip(start..length) {
                        *slot = Value::from_f64(index as f64);
                    }
                } else if source.is_typed_array() {
                    typed_array_of_object(source).copy_elements_to_values(vm, defer_gc, start, slots);
                } else {
                    for (slot, index) in slots.iter_mut().zip(start..length) {
                        *slot = source
                            .indexed_get(index as u32)
                            .map_or(Value::UNDEFINED, |entry| entry.value);
                    }
                }
                if kind == PropertyKind::KeyAndValue {
                    let realm = vm.current_realm().expect("an iterator steps in a realm");
                    for (slot, index) in slots.iter_mut().zip(start..length) {
                        *slot = Value::from_object(Array::create_pair(vm, realm, Value::from_f64(index as f64), *slot));
                    }
                }
                IndexedStorageKind::Packed
            });
            array.replace_indexed_elements(elements);
        });
        true
    }

    /// The value of the next step of %ArrayIteratorPrototype%.next ( ), or None where the iterator is done.
    pub fn step(&self, vm: &Vm) -> ThrowCompletionOr<Option<Value>> {
        // 1. Let O be the this value.
        // 2. If O is not an Object, throw a TypeError exception.
        // 3. If O does not have all of the internal slots of an Array Iterator Instance (23.1.5.3), throw a TypeError exception.

        // 4. Let array be O.[[IteratedArrayLike]].
        let target_array = self.array.get();

        // 5. If array is undefined, return CreateIteratorResultObject(undefined, true).
        if target_array.is_undefined() {
            return Ok(None);
        }

        assert!(target_array.is_object());
        let array = target_array.as_object();

        // 6. Let index be O.[[ArrayLikeNextIndex]].
        let index = self.index.get();

        // 7. Let kind be O.[[ArrayLikeIterationKind]].
        // 8. If array has a [[TypedArrayName]] internal slot, then
        // 9. Else,
        let length = iterated_array_like_length(vm, &array)?;
        self.step_at(vm, &array, index, length)
    }

    // NB: Reading length can reenter this iterator, so use the index from before
    //     the lookup. The iteration kind never changes.
    #[inline]
    fn step_at(&self, vm: &Vm, array: &Object, index: u64, length: u64) -> ThrowCompletionOr<Option<Value>> {
        let kind = self.iteration_kind.0;

        // 10. If index ≥ len, then
        if index >= length {
            // a. Set O.[[IteratedArrayLike]] to undefined.
            self.array.set(Value::UNDEFINED);

            // b. Return CreateIteratorResultObject(undefined, true).
            return Ok(None);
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
            let element_value = iterated_array_like_element(vm, array, index)?;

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
                Value::from_object(Array::create_pair(vm, realm, index_number, element_value))
            }
        };

        // 15. Return CreateIteratorResultObject(result, false).
        Ok(Some(result))
    }
}

/// Steps 8 and 9 of %ArrayIteratorPrototype%.next ( ): the length of the array-like that an array iterator iterates.
#[inline]
pub fn iterated_array_like_length(vm: &Vm, array: &Object) -> ThrowCompletionOr<u64> {
    // 8. If array has a [[TypedArrayName]] internal slot, then
    if array.is_typed_array() {
        return Ok(typed_array_of_object(array).validated_length(vm)? as u64);
    }

    // 9. Else,
    // a. Let len be ? LengthOfArrayLike(array).
    length_of_array_like(vm, array)
}

/// Steps 14.a and 14.b of %ArrayIteratorPrototype%.next ( ): the element at `index` of the array-like that an array
/// iterator iterates.
#[inline]
pub fn iterated_array_like_element(vm: &Vm, array: &Object, index: u64) -> ThrowCompletionOr<Value> {
    // a. Let elementKey be ! ToString(indexNumber).
    // b. Let elementValue be ? Get(array, elementKey).
    // OPTIMIZATION: [[Get]] of a typed array goes right to TypedArrayGetElement for an integer index.
    if array.is_typed_array() {
        return Ok(typed_array_of_object(array).get_element(vm, index as usize));
    }

    // OPTIMIZATION: Use the interpreter's indexed lookup for array indices. Keys from
    //               2^32 - 1 onwards are named properties on ordinary objects.
    if index < u64::from(u32::MAX)
        && let Some(value) = array.try_get_indexed_property(index as u32)
    {
        return Ok(value);
    }

    array.get(vm, &PropertyKey::from_number(index))
}
